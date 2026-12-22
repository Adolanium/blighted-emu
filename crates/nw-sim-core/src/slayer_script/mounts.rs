// SPDX-License-Identifier: AGPL-3.0-or-later
//! The mount under a player, as the player's script reads it from the `MountComponent`.
//!
//! The script asks the component's interface for the mount's id, for the row of its type
//! (`MountTypeData`), whose map gives the rider's sequence of each part of the ride, and for the
//! row of its movement (`MountMovementData`), whose speeds and turn rates move the body
//! (`FUN_144890640`, `FUN_144894b60`). The server fills both rows as the client's readers do
//! and answers the rest from its own mount.
//!
//! **Observed** (build 25810808, C text of the named functions) unless an item says otherwise.

use std::collections::BTreeMap;

use nw_content::generated::MountTypeData;
use nw_content::mounts::MountSurface;
use nw_formats::objectstream::lowercase_crc32;

use super::MachineError;
use super::components::flag;
use super::extras::tell;
use super::machine::{Arguments, Machine, Returned};
use super::player::PlayerHost;
use super::steps::StepAction;
use super::value::{Address, DWORD, QWORD, Region, Value};
use crate::character::MountNow;

/// Slot `0x10` of the interface: it rides (ctx `0x1580` `FUN_14489ee20`).
const RIDING: (i64, u64) = (0x10, 0x1_40ca_6c90);
/// Slot `0x20`: the player summons its mount (ctx `0x1560` `FUN_1448ac2d0`).
const SUMMON: (i64, u64) = (0x20, 0x1_4390_1b70);
/// Slot `0x28`: (interface, reason, ..): the player gets off or stops to summon (ctx `0x1560`).
/// The reasons are those of the dismount message: `FUN_14232ec00` gives 2 with combat and 11 in
/// deep water, `FUN_14248ade0` 8 with an interaction.
const LEAVE: (i64, u64) = (0x28, 0x1_438e_7920);
/// Slot `0x68`: (interface, id out): the mount's id (`+0x340`), 0 for none.
const ID: (i64, u64) = (0x68, 0x1_438e_c2b0);
/// Slot `0x78`: (interface, type out): the CRC of the mount's type, 0 for none.
const KIND: (i64, u64) = (0x78, 0x1_438e_c770);
/// Slot `0xa0`: it dashes (bit 0 of `+0x2e8`, which the replicated state sets,
/// `FUN_1438edeb0`).
const DASHING: (i64, u64) = (0xa0, 0x1_438e_f080);
/// Slot `0xa8`: (interface, on): the script starts or ends the dash (ctx `0x1658`
/// `FUN_1448a00a0`). The server's mount dashes by the same rule of its own, the dash key and the
/// stamina, and [`DASHING`] reads that back.
const SET_DASH: (i64, u64) = (0xa8, 0x1_438f_f350);
/// Slot `0xb0`: it walks.
const WALKING: (i64, u64) = (0xb0, 0x1_438e_f2f0);
/// Slot `0xb8`: it walks by the second kind of `MountSetWalking` (bit 2 of `+0x2e8`). The server
/// walks a mount by its rider's key alone.
const MADE_TO_WALK: (i64, u64) = (0xb8, 0x1_438e_f2d0);
/// Slot `0xc0`: an area makes it walk (`+0x283`, or a flag of what is under it, with the
/// setting `javelin.mount-enable-force-walk-areas`; ctx `0x1650` `FUN_144897fe0`). The server
/// knows no such area.
const AREA_WALK: (i64, u64) = (0xc0, 0x1_438e_f0a0);
/// Slot `0xe0`: the row of the mount's type, 0 for none.
const TYPE_ROW: (i64, u64) = (0xe0, 0x1_438e_8f80);
/// Slot `0xe8`: (interface, out): the surface under the mount ([`SURFACE_BYTES`]).
const SURFACE: (i64, u64) = (0xe8, 0x1_438e_8f70);
/// Slot `0xf0`: the speeds of the mount on its surface, a part of the movement row; 0 for none.
const SURFACE_ROW: (i64, u64) = (0xf0, 0x1_438e_8e80);
/// Slot `0xf8`: the row of the mount's movement, 0 for none.
const MOVEMENT_ROW: (i64, u64) = (0xf8, 0x1_438e_8e60);
/// Slot `0x108`: it summons a mount (`+0x249`; Inferred: ctx `0x1560` summons only when the
/// player neither rides nor has this byte on, and leaves the mount when it has).
const SUMMONING: (i64, u64) = (0x108, 0x1_438e_f2e0);
/// Slot `0x150`: the time to get on is over (`+0x268` with a time `+0x270` before now; ctx
/// `0x1570` `FUN_14489a200`).
const SUMMON_OVER: (i64, u64) = (0x150, 0x1_438e_e5e0);
/// Slot `0x170`: the dash key toggles the dash and it is on (`+0x285`). The script plays the
/// ability `AutoMountDash` for it (`FUN_14248ade0`).
const AUTO_DASH: (i64, u64) = (0x170, 0x1_438e_9010);
/// Slot `0x178`: the walk key gives the slow walk (`+0x286`; `FUN_144890640` then takes
/// `<Surface>SlowWalkSpeed`).
const SLOW_WALK: (i64, u64) = (0x178, 0x1_438e_d220);
/// Slot `0x1b8`: the mount's stamina, a float (ctx `0x1640` `FUN_144894b30`).
const STAMINA: (i64, u64) = (0x1b8, 0x1_406e_2590);

/// The slots of the interface the server answers.
pub(super) const METHODS: &[(i64, u64)] = &[
    RIDING,
    SUMMON,
    LEAVE,
    ID,
    KIND,
    DASHING,
    SET_DASH,
    WALKING,
    MADE_TO_WALK,
    AREA_WALK,
    TYPE_ROW,
    SURFACE,
    SURFACE_ROW,
    MOVEMENT_ROW,
    SUMMONING,
    SUMMON_OVER,
    AUTO_DASH,
    SLOW_WALK,
    STAMINA,
];

/// The argument of [`LEAVE`] with the reason.
const LEAVE_REASON: usize = 1;

/// The map from a column's name to its value in a type row (ctx `0x1548` `FUN_144894eb0`): the
/// mask of the buckets, and the buckets (each a count and its first node). The server's rows
/// have one bucket.
const TYPE_ROW_MASK: i64 = 0xe8;
const TYPE_ROW_BUCKETS: i64 = 0xf0;
const BUCKET_FIRST: i64 = 0x8;
/// A node of the map: the next node, the lowercase CRC-32 of the column's name and the value, a
/// string: its text's address, as the capacity says ([`LONG_TEXT`]).
const NODE_NEXT: i64 = 0x0;
const NODE_COLUMN: i64 = 0x10;
const NODE_TEXT: i64 = 0x18;
const NODE_CAPACITY: i64 = 0x30;
/// The least capacity of a string whose text is not in the string itself.
const LONG_TEXT: u128 = 0x10;

/// The speeds of each surface in a movement row (the reader `FUN_143915e50`), in
/// [`MountSurface`] order.
const MOVEMENT_SURFACES: i64 = 0x8;
/// The bytes of one surface's speeds.
const SURFACE_STRIDE: i64 = 0x54;
/// The rest of a movement row: `GravityMod`, then for the dash (speed, acceleration) the scale
/// less 1, and for the ways up and down a slope the angle, and the scale less 1.
const MOVEMENT_REST: i64 = 0x1ac;
/// The bytes the surface method writes: the surface, the surface it left, and from byte 4 the
/// seconds since. The client eases a mount that left a road for off the roads
/// (`FUN_145c50570`); the server's speeds are eased already, so it names the surface under the
/// mount for both.
const SURFACE_BYTES: u32 = QWORD;
const LEFT_SHIFT: u32 = u8::BITS;

/// The mount a player rides or summons, or the one it chose, on foot: the client's component keeps
/// its id and type after a dismount (`FUN_1438e7920` clears neither), and the dismount
/// (`FUN_1423f9720`) takes its sequence from the type's row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiddenMount {
    /// Its id: the lowercase CRC-32 of its `MountId`.
    pub id: u32,
    /// The lowercase CRC-32 of its type (`MountType`).
    pub kind: u32,
    /// The player summons it.
    pub summoning: bool,
    /// How it moves; `None` before the rider sits on it.
    pub now: Option<MountNow>,
    /// The rider's walk key is on.
    pub walking: bool,
    /// The time to get on the summoned mount is over.
    pub summon_over: bool,
    /// The dash key toggles the dash, and it is on.
    pub auto_dash: bool,
    /// The stamina.
    pub stamina: f32,
}

/// The rider's sequences of each mount type.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RiderSequences(BTreeMap<u32, Vec<(u32, String)>>);

impl RiderSequences {
    /// The `PlayerFragment` columns of the rows `rows`, by the lowercase CRC-32 of the type's id.
    #[must_use]
    pub fn from_rows<'r>(rows: impl IntoIterator<Item = &'r MountTypeData>) -> Self {
        Self(
            rows.into_iter()
                .map(|row| {
                    let columns = rider_columns(row)
                        .into_iter()
                        .filter(|(_, sequence)| !sequence.is_empty())
                        .map(|(column, sequence)| (lowercase_crc32(column), sequence.clone()))
                        .collect();
                    (lowercase_crc32(&row.mount_id), columns)
                })
                .collect(),
        )
    }
}

/// The rider's sequence of each part of a ride, with the column's name.
fn rider_columns(row: &MountTypeData) -> [(&'static str, &String); 23] {
    [
        ("PlayerFragmentAbility1", &row.player_fragment_ability1),
        ("PlayerFragmentAbility2", &row.player_fragment_ability2),
        ("PlayerFragmentAbility3", &row.player_fragment_ability3),
        ("PlayerFragmentDisMount", &row.player_fragment_dis_mount),
        ("PlayerFragmentFall", &row.player_fragment_fall),
        ("PlayerFragmentFallLand", &row.player_fragment_fall_land),
        ("PlayerFragmentFidget1", &row.player_fragment_fidget1),
        ("PlayerFragmentFidget2", &row.player_fragment_fidget2),
        ("PlayerFragmentFidget3", &row.player_fragment_fidget3),
        ("PlayerFragmentIdle", &row.player_fragment_idle),
        (
            "PlayerFragmentInventoryExit",
            &row.player_fragment_inventory_exit,
        ),
        (
            "PlayerFragmentInventoryIdle",
            &row.player_fragment_inventory_idle,
        ),
        (
            "PlayerFragmentInventoryTurn",
            &row.player_fragment_inventory_turn,
        ),
        ("PlayerFragmentJump", &row.player_fragment_jump),
        ("PlayerFragmentLand", &row.player_fragment_land),
        ("PlayerFragmentMountUp", &row.player_fragment_mount_up),
        ("PlayerFragmentNavBack", &row.player_fragment_nav_back),
        ("PlayerFragmentNavCanter", &row.player_fragment_nav_canter),
        ("PlayerFragmentNavGallop", &row.player_fragment_nav_gallop),
        ("PlayerFragmentNavWalk", &row.player_fragment_nav_walk),
        ("PlayerFragmentPet", &row.player_fragment_pet),
        ("PlayerFragmentStop", &row.player_fragment_stop),
        ("PlayerFragmentUseIdle", &row.player_fragment_use_idle),
    ]
}

/// The rows of a player's mount on the host.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct MountRows {
    /// Each type's row, once the script asked for it.
    types: BTreeMap<u32, Address>,
    /// The movement row.
    movement: Option<Address>,
}

/// Writes the movement of `mount` to its row.
pub(super) fn set(host: &mut PlayerHost, mount: Option<&RiddenMount>) -> Result<(), MachineError> {
    let Some(now) = mount.and_then(|mount| mount.now) else {
        return Ok(());
    };
    let row = match host.components.mount_rows.movement {
        Some(row) => row,
        None => host.object(),
    };
    host.components.mount_rows.movement = Some(row);
    for (at, value) in (0_i64..).zip(surface_row(&now)) {
        let offset = surface_offset(now.surface) + at * i64::from(DWORD);
        host.fill(row.at(offset), DWORD, Value::of_float(value))?;
    }
    for (at, value) in (0_i64..).zip([
        now.paces.gravity,
        now.paces.dash_speed_scale - 1.0,
        now.paces.dash_acceleration_scale - 1.0,
        now.paces.uphill.angle_deg,
        now.paces.uphill.scale - 1.0,
        now.paces.downhill.angle_deg,
        now.paces.downhill.scale - 1.0,
    ]) {
        host.fill(
            row.at(MOVEMENT_REST + at * i64::from(DWORD)),
            DWORD,
            Value::of_float(value),
        )?;
    }
    Ok(())
}

/// The client's switch setting `javelin.mount-road-following-feature-enabled`, which a ride asks
/// each update (`FUN_14489fb70`), and the function that reads a switch setting the first time it
/// is asked. It has no default text, so it is off (no value of it is in the retail config;
/// Inferred: retail had it off), and the object holds the off already.
const ROAD_FOLLOWING: i64 = 0x1_49f2_5f68;
const SETTING_IS_READ: u64 = 0x1_407c_f3b0;
/// The function that reads a number setting the first time it is asked, and where a setting
/// holds its value.
const NUMBER_IS_READ: u64 = 0x1_40fa_4570;
const SETTING_VALUE: i64 = 0xc;
/// The client's number settings of a ride. The retail config names none of them; an unset one
/// reads 0.
/// - `javelin.mount-speed-max-speed-scale` caps the speed a mount keeps in a sharp turn
///   (`FUN_14488f510`). Retail's value is **Unknown**: 0 would stop the mount in each sharp
///   turn, so the server sets no cap;
/// - `javelin.mount-override-max-speed` takes the place of a higher run speed when it is over 0
///   (`FUN_144890640`);
/// - `javelin.mount-force-walk-area-speed-bonus` adds to the walk speed in an area that makes a
///   mount walk (`FUN_144890640`).
const NUMBERS: [(i64, f32); 3] = [
    (0x1_49f2_5bd0, f32::MAX),
    (0x1_49f2_5b18, 0.0),
    (0x1_49f2_5c88, 0.0),
];

const fn surface_offset(surface: MountSurface) -> i64 {
    MOVEMENT_SURFACES + surface as i64 * SURFACE_STRIDE
}

/// The speeds of the mount on its surface, in the row's order.
fn surface_row(now: &MountNow) -> [f32; 21] {
    let pace = &now.pace;
    let [min, mid, max] = pace.turn.speeds_mps;
    let [pad_min, pad_mid, pad_max] = pace.turn_gamepad.speeds_mps;
    let [at_min, at_mid, at_max] = pace.turn.rates;
    let [pad_at_min, pad_at_mid, pad_at_max] = pace.turn_gamepad.rates;
    [
        pace.run_mps,
        pace.min_mps,
        min,
        pad_min,
        mid,
        pad_mid,
        max,
        pad_max,
        at_min,
        pad_at_min,
        at_mid,
        pad_at_mid,
        at_max,
        pad_at_max,
        pace.acceleration_mps2,
        pace.deceleration_mps2,
        pace.walk_mps,
        pace.slow_walk_mps,
        pace.walk_acceleration_mps2,
        pace.walk_deceleration_mps2,
        pace.walk_turn_rate,
    ]
}

/// The answer to a call of [`METHODS`]; `None` for any other function.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    function: u64,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    if function == SETTING_IS_READ {
        let road = Address {
            region: Region::Program,
            offset: ROAD_FOLLOWING,
        };
        return (arguments.integers[0] == Value::Address(road)).then(|| Ok(flag(false)));
    }
    if function == NUMBER_IS_READ {
        let Value::Address(setting) = arguments.integers[0] else {
            return None;
        };
        let (_, number) = *NUMBERS
            .iter()
            .find(|(at, _)| setting.region == Region::Program && setting.offset == *at)?;
        return Some(
            machine
                .write(setting.at(SETTING_VALUE), DWORD, Value::of_float(number))
                .map(|()| Returned::integer(Value::Bits(0))),
        );
    }
    if !METHODS.iter().any(|(_, method)| *method == function) {
        return None;
    }
    let state = &machine.host.components.state;
    let (riding, mount) = (state.riding, state.mount);
    let now = mount.and_then(|mount| mount.now);
    let answered = match function {
        _ if function == RIDING.1 => flag(riding),
        _ if function == SUMMON.1 => tell(machine, StepAction::SummonMount),
        _ if function == LEAVE.1 => {
            return Some(
                arguments.integers[LEAVE_REASON]
                    .bits()
                    .map(|reason| tell(machine, StepAction::LeaveMount(reason as u8))),
            );
        }
        _ if function == ID.1 => {
            return Some(write_out(
                machine,
                arguments,
                DWORD,
                mount.map(|mount| mount.id),
            ));
        }
        _ if function == KIND.1 => {
            return Some(write_out(
                machine,
                arguments,
                DWORD,
                mount.map(|mount| mount.kind),
            ));
        }
        _ if function == DASHING.1 => flag(now.is_some_and(|now| now.dashing)),
        _ if function == SET_DASH.1 => Returned::integer(Value::Bits(0)),
        _ if function == WALKING.1 => flag(mount.is_some_and(|mount| mount.walking)),
        _ if function == MADE_TO_WALK.1 || function == AREA_WALK.1 => flag(false),
        _ if function == TYPE_ROW.1 => {
            return Some(type_row(&mut machine.host, mount).map(pointer));
        }
        _ if function == SURFACE.1 => {
            let surface = now.map(|now| {
                let under = now.surface as u32;
                under | under << LEFT_SHIFT
            });
            return Some(write_out(machine, arguments, SURFACE_BYTES, surface));
        }
        _ if function == SURFACE_ROW.1 => pointer(now.and_then(|now| {
            let row = machine.host.components.mount_rows.movement?;
            Some(row.at(surface_offset(now.surface)))
        })),
        _ if function == MOVEMENT_ROW.1 => {
            pointer(now.and(machine.host.components.mount_rows.movement))
        }
        _ if function == SUMMONING.1 => flag(mount.is_some_and(|mount| mount.summoning)),
        _ if function == SUMMON_OVER.1 => flag(mount.is_some_and(|mount| mount.summon_over)),
        _ if function == AUTO_DASH.1 => flag(mount.is_some_and(|mount| mount.auto_dash)),
        _ if function == SLOW_WALK.1 => flag(now.is_some_and(|now| now.slow_walk)),
        _ => super::components::float(mount.map_or(0.0, |mount| mount.stamina)),
    };
    Some(Ok(answered))
}

/// An address or 0 (rax).
fn pointer(address: Option<Address>) -> Returned {
    Returned::integer(address.map_or(Value::Bits(0), Value::Address))
}

/// Writes `value`, or 0, to the out argument and gives its address.
fn write_out(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
    size: u32,
    value: Option<u32>,
) -> Result<Returned, MachineError> {
    let out = arguments.integers[1].memory()?;
    machine.write(out, size, Value::Bits(u128::from(value.unwrap_or(0))))?;
    Ok(Returned::integer(Value::Address(out)))
}

/// The row of the type of `mount`, made when the script first asks for it.
fn type_row(
    host: &mut PlayerHost,
    mount: Option<RiddenMount>,
) -> Result<Option<Address>, MachineError> {
    let Some(kind) = mount.map(|mount| mount.kind) else {
        return Ok(None);
    };
    if let Some(row) = host.components.mount_rows.types.get(&kind) {
        return Ok(Some(*row));
    }
    let tables = std::sync::Arc::clone(&host.components.tables);
    let Some(columns) = tables.rider_sequences.0.get(&kind) else {
        return Ok(None);
    };
    let row = host.object();
    let bucket = host.object();
    let mut first = Value::Bits(0);
    for (column, sequence) in columns {
        let node = host.object();
        let text = host.text(sequence)?;
        for (field, size, value) in [
            (NODE_NEXT, QWORD, first),
            (NODE_COLUMN, DWORD, Value::Bits(u128::from(*column))),
            (NODE_TEXT, QWORD, text),
            (NODE_CAPACITY, QWORD, Value::Bits(LONG_TEXT)),
        ] {
            host.fill(node.at(field), size, value)?;
        }
        first = Value::Address(node);
    }
    host.fill(bucket, QWORD, Value::Bits(columns.len() as u128))?;
    host.fill(bucket.at(BUCKET_FIRST), QWORD, first)?;
    host.fill(row.at(TYPE_ROW_MASK), QWORD, Value::Bits(0))?;
    host.fill(row.at(TYPE_ROW_BUCKETS), QWORD, Value::Address(bucket))?;
    host.components.mount_rows.types.insert(kind, row);
    Ok(Some(row))
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use std::sync::Arc;

    use super::super::components::local_data_tests::{call, give, holds, mount, name_of};
    use super::super::components::{
        CACHE_MOUNT, ComponentTables, MOUNT_INTERFACE, PlayerState, set_tables,
    };
    use super::super::layers::local_data_tests::player;
    use super::super::machine::Target;
    use super::super::player::PlayerObjects;
    use super::super::steps::take_steps;
    use super::*;
    use crate::character::{MountPace, MountPaces, MountTurn};

    const CTX_MOUNT_SEQUENCE: i64 = 0x1548;
    const CTX_MOUNT_KIND: i64 = 0x1588;
    const CTX_AUTO_DASH: i64 = 0x15a0;
    /// The client's index of no sequence.
    const NO_SEQUENCE: u128 = 0xffff_ffff;

    fn paces() -> MountPaces {
        MountPaces {
            on_road: MountPace {
                run_mps: 9.0,
                min_mps: 1.0,
                walk_mps: 6.0,
                walk_turn_rate: 2.5,
                turn: MountTurn {
                    speeds_mps: [2.0, 4.0, 8.0],
                    rates: [3.0, 2.0, 1.0],
                },
                ..MountPace::default()
            },
            dash_speed_scale: 1.5,
            gravity: 1.25,
            ..MountPaces::default()
        }
    }

    fn ridden() -> RiddenMount {
        let paces = paces();
        RiddenMount {
            summoning: false,
            now: Some(MountNow {
                paces,
                pace: paces.on_road,
                surface: MountSurface::OffRoad,
                dashing: true,
                slow_walk: false,
            }),
            ..mount()
        }
    }

    /// Calls the slot `slot` of the mount's interface.
    fn asks(machine: &mut Machine<'_, PlayerHost>, objects: &PlayerObjects, slot: i64) -> Value {
        let component = machine
            .read(
                objects
                    .alc
                    .at(super::super::components::ALC_COMPONENTS + CACHE_MOUNT),
                QWORD,
            )
            .unwrap()
            .address()
            .unwrap();
        let interface = component.at(MOUNT_INTERFACE);
        let table = machine.read(interface, QWORD).unwrap().address().unwrap();
        let out = machine.host.object();
        machine.host.fill(out, QWORD, Value::Bits(0)).unwrap();
        let arguments = Arguments::integers(&[Value::Address(interface), Value::Address(out)]);
        let returned = machine
            .call(Target::Slot { table, slot }, &arguments)
            .unwrap();
        match returned.integer {
            Value::Address(at) if at == out => machine.read(out, QWORD).unwrap(),
            other => other,
        }
    }

    /// The row the script reads holds the mount's speeds at the columns the client's reader
    /// writes them to.
    #[test]
    fn the_movement_row_holds_the_speeds_of_the_surface_under_the_mount() {
        let (mut machine, objects) = player();
        let state = PlayerState {
            riding: true,
            mount: Some(ridden()),
            ..PlayerState::default()
        };
        give(&mut machine, &objects, state);
        let row = asks(&mut machine, &objects, SURFACE_ROW.0)
            .address()
            .unwrap();
        let mut reads = |offset| {
            machine
                .read(row.at(offset), DWORD)
                .unwrap()
                .float()
                .unwrap()
        };
        for (offset, value) in [
            (0x0, 9.0),
            (0x4, 1.0),
            (0x8, 2.0),
            (0x10, 4.0),
            (0x18, 8.0),
            (0x20, 3.0),
            (0x28, 2.0),
            (0x30, 1.0),
            (0x40, 6.0),
            (0x50, 2.5),
        ] {
            assert_eq!(reads(offset), value, "surface row +{offset:#x}");
        }
        let movement = asks(&mut machine, &objects, MOVEMENT_ROW.0)
            .address()
            .unwrap();
        assert_eq!(movement.at(surface_offset(MountSurface::OffRoad)), row);
        for (offset, value) in [(0x1ac, 1.25), (0x1b0, 0.5)] {
            let read = machine.read(movement.at(offset), DWORD).unwrap();
            assert_eq!(read.float().unwrap(), value, "movement row +{offset:#x}");
        }
        let under = asks(&mut machine, &objects, SURFACE.0).bits().unwrap();
        assert_eq!(under, 0x0101, "off the roads, and no surface to ease from");
        assert_ne!(
            asks(&mut machine, &objects, DASHING.0).bits().unwrap(),
            0,
            "it dashes"
        );
    }

    /// With no mount every read is empty.
    #[test]
    fn a_player_with_no_mount_reads_none() {
        let (mut machine, objects) = player();
        give(&mut machine, &objects, PlayerState::default());
        let not_read = [STAMINA.0, SUMMON.0, LEAVE.0];
        for (slot, _) in METHODS.iter().filter(|(slot, _)| !not_read.contains(slot)) {
            assert_eq!(
                asks(&mut machine, &objects, *slot).bits().unwrap(),
                0,
                "slot {slot:#x}"
            );
        }
    }

    /// Ctx `0x1560` (ctx, what, reason) with 2 for what: a player on foot summons; one that
    /// summons or rides leaves the mount, for the reason.
    #[test]
    fn the_script_summons_on_foot_and_leaves_a_mount() {
        const CTX_MOUNT: i64 = 0x1560;
        const TOGGLE: u128 = 2;
        const INTERACT: u8 = 8;
        let (mut machine, objects) = player();
        for (riding, ridden, asked) in [
            (false, None, StepAction::SummonMount),
            (
                false,
                Some(RiddenMount {
                    summoning: false,
                    ..mount()
                }),
                StepAction::SummonMount,
            ),
            (false, Some(mount()), StepAction::LeaveMount(INTERACT)),
            (true, Some(ridden()), StepAction::LeaveMount(INTERACT)),
        ] {
            let state = PlayerState {
                riding,
                mount: ridden,
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            take_steps(&mut machine.host);
            let given = [
                (1, Value::Bits(TOGGLE)),
                (2, Value::Bits(u128::from(INTERACT))),
            ];
            call(&mut machine, objects.ctx, CTX_MOUNT, &given, &[]);
            let told: Vec<StepAction> = take_steps(&mut machine.host)
                .into_iter()
                .map(|event| event.action)
                .collect();
            assert_eq!(told, [asked]);
        }
    }

    /// The client finds each sequence of the game's own mount types by its column in the type's
    /// row, and no sequence for a column the row leaves empty.
    #[test]
    fn the_script_finds_the_rider_s_sequence_by_its_column() {
        use nw_content::ContentBundle;
        use nw_content::layout::repo_layout;
        let (mut machine, objects) = player();
        let bundle = ContentBundle::load(&repo_layout()).unwrap();
        let tables = ComponentTables::from_tables(&bundle.tables);
        let types = tables.rider_sequences.clone();
        assert!(!types.0.is_empty());
        set_tables(&mut machine.host, Arc::new(tables));
        let every: Vec<&MountTypeData> = bundle
            .tables
            .mount_type_data
            .iter()
            .flat_map(|table| &table.rows)
            .collect();
        for row in every {
            let kind = lowercase_crc32(&row.mount_id);
            let state = PlayerState {
                mount: Some(RiddenMount { kind, ..mount() }),
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            let of_type = asks(&mut machine, &objects, TYPE_ROW.0);
            assert_eq!(asks(&mut machine, &objects, TYPE_ROW.0), of_type);
            for (column, sequence) in rider_columns(row) {
                let name = name_of(&mut machine, lowercase_crc32(column));
                let found = call(
                    &mut machine,
                    objects.ctx,
                    CTX_MOUNT_SEQUENCE,
                    &[(1, name)],
                    &[],
                );
                // The player's script has no ability of a mount.
                let known = !sequence.is_empty() && !column.contains("Ability");
                assert_eq!(
                    found.integer.bits().unwrap() & NO_SEQUENCE != NO_SEQUENCE,
                    known,
                    "{} {column} {sequence:?}",
                    row.mount_id
                );
            }
            let name = name_of(&mut machine, kind);
            assert!(holds(&mut machine, &objects, CTX_MOUNT_KIND, &[name]));
        }
    }

    /// The dash the key toggled is on until the mount stops it.
    #[test]
    fn the_script_reads_the_dash_the_key_toggled() {
        let (mut machine, objects) = player();
        for auto_dash in [false, true] {
            let state = PlayerState {
                mount: Some(RiddenMount {
                    auto_dash,
                    ..mount()
                }),
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            assert_eq!(holds(&mut machine, &objects, CTX_AUTO_DASH, &[]), auto_dash);
        }
    }
}
