// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's components that the script reads through the ALC's component cache (ALC
//! `+0xf00`, tools repository `slayer-ctx/cache-components.tsv`), answered from the server's
//! state of the player.
//!
//! The script calls a component through one of its interfaces: a field of the component that
//! holds a function table. The server gives each such interface a table of its own (a host
//! object) whose slots hold the client's own methods of that table, so a call of a slot comes
//! to the server by the method's address, and the server answers it from its state. A slot the
//! server does not fill fails the read ([`MachineError::NoField`]).
//!
//! **Observed** (build 25810808) unless a constant says otherwise; the proof of each method is
//! on its constant.

use super::MachineError;
use super::machine::{Arguments, Machine, Returned, Target};
use super::player::PlayerHost;
use nw_formats::objectstream::lowercase_crc32;

use super::value::{Address, BYTE, Code, DWORD, QWORD, Value};

/// The bytes of a pointer.
const POINTER_BYTES: i64 = 8;

/// The cache field of the `VitalsComponent` (`FUN_1408759f0` reads it at cache `+0x28`).
const CACHE_VITALS: i64 = 0x28;
/// The field of the `VitalsComponent` that holds the interface the script calls
/// (`FUN_1448978d0`, `FUN_144897930`, `FUN_1448986b0` call through `component + 0xe8`). The
/// component's constructor `FUN_14671cd70` writes the table `0x14853f058` there; slot 8 of the
/// table it writes at `+0`, `0x14853ec58`, gives the name `VitalsComponent`.
const VITALS_INTERFACE: i64 = 0xe8;
/// Slot `0x20` of the interface: the current health, a float (`FUN_1448986b0` divides it by
/// [`VITALS_MAX_HEALTH`] for the health fraction of ctx `0x1370`).
const VITALS_HEALTH: (i64, u64) = (0x20, 0x1_467f_5680);
/// Slot `0x28` of the interface: the most health, a float (`FUN_1448986b0`).
const VITALS_MAX_HEALTH: (i64, u64) = (0x28, 0x1_467f_e090);
/// Slot `0xc0` of the interface: dead, bit 0 of `+0xd78` (the same call as
/// `ActionConditionIfDead` `FUN_142c08db0`; ctx `0x1320` `FUN_1448978d0`).
const VITALS_DEAD: (i64, u64) = (0xc0, 0x1_4684_bf40);
/// Slot `0xc8` of the interface: on death's door, bit 1 of `+0xd78` (the same call as
/// `ActionConditionIfDeathsDoor` `FUN_142c08e00`; ctx `0x1328` `FUN_144897930`).
const VITALS_DEATHS_DOOR: (i64, u64) = (0xc8, 0x1_4684_bf50);

/// The cache field of the `ReactionTrackingComponent` (`FUN_145c53b60` reads it at cache
/// `+0xe0`; research repository `notes/findings/2026-12-03-cage-engine.md` 6.15: constructor
/// `FUN_1467182d0`, slot 8 of its table `0x14854d3e0` gives the name).
const CACHE_REACTION_TRACKING: i64 = 0xe0;
/// The live hit record of the `ReactionTrackingComponent`: the record the damage tests read
/// (`FUN_142c08a20`, `FUN_142c08ce0`, `FUN_142c08b20`) and the client's own copy
/// `FUN_14673d630` copies. Its fields below are offsets in the record.
const REACTION_LIVE_RECORD: i64 = 0xb0;
/// The record's count of the hits it saw, a 32-bit number: a hit window is open while it is
/// less than [`RECORD_HITS`] (`FUN_145c26520`). The client facet `FUN_14683ebe0` sets it to
/// the live record's [`RECORD_HITS`], which the end of each Mannequin update
/// (`FUN_144838490`, slot `0x118` `0x146917860`) sets to 0 after it copied it here.
const RECORD_SEEN: i64 = 0x10;
/// The record's count of hits, a 32-bit number: the network's `reactionRefCount` (the client
/// facet `FUN_14683ebe0`, the chunk `FUN_146718530`).
const RECORD_HITS: i64 = 0x14;
/// The record's facts of the hit, a byte of bits ([`HIT_BLOCKED`] and on): the network's
/// `reactionFlags`.
const RECORD_FLAGS: i64 = 0x44;
/// The record's side of the hit: radians clockwise of the character's facing, a float (the
/// test `FUN_142c08b20` multiplies it by `DAT_147fbe078`, 57.29578, for degrees).
const RECORD_ANGLE: i64 = 0x60;
/// The record's hit volume: the lowercase CRC-32 of its name (`FUN_142c08a20` compares it with
/// `RequireHitVolumeName`, which the reader `FUN_142c09c90` turns into a CRC with
/// `FUN_1412f49b0`). 0 when the hit struck no named volume (Inferred: the test passes any
/// volume for a name CRC of 0, and the client facet starts the record at 0).
const RECORD_HIT_VOLUME: i64 = 0x64;
/// The record's power level, a 32-bit number (`FUN_142c08ce0`).
const RECORD_POWER_LEVEL: i64 = 0x68;
/// The record's byte that the ctx entry `FUN_1448975c0` gives when a hit window is open: the
/// damage row's `ForceAttackToHit` (Inferred: the client facet `FUN_14683ebe0` sets this byte
/// of its record to bit 19 of the row's flags, the bit the damage table reader
/// `FUN_14677e190` sets from `ForceAttackToHit`).
const RECORD_FORCED: i64 = 0x90;

/// The bits of [`RECORD_FLAGS`], in the order of the damage test's settings: the reader
/// `FUN_142c09c90` reads `RequireDamageWasBlocked`, `RequireCriticalHit`,
/// `RequireDamageDepletedStamina`, `RequireDeflectDamage`, `FailOnNoReactionDamage`,
/// `IgnoreDeflectDamage` and `RequireRanged` into the test's bytes `+0x18` to `+0x1e`, and the
/// test `FUN_142c08a20` asks each byte for the bit here (`IgnoreDeflectDamage` for no
/// [`HIT_DEFLECTED`]).
const HIT_BLOCKED: u8 = 0x01;
/// The hit took the blocker's last stamina (a guard break).
const HIT_DEPLETED_STAMINA: u8 = 0x02;
/// The hit was deflected.
const HIT_DEFLECTED: u8 = 0x04;
/// The hit plays no reaction (`FailOnNoReactionDamage`; `FUN_142c08ce0` also skips it).
const HIT_NO_REACTION: u8 = 0x08;
/// The hit was critical.
const HIT_CRITICAL: u8 = 0x20;
/// The hit came from a ranged attack.
const HIT_RANGED: u8 = 0x40;

/// The cache field of the `InteractorComponent` (tools repository
/// `slayer-ctx/cache-components.tsv`; the ctx constructor `FUN_144889e30` puts it at ctx
/// `+0xd0`).
const CACHE_INTERACTOR: i64 = 0x68;
/// The `InteractorComponent`'s byte that says it has a valid interaction (ctx `0x1248`
/// `FUN_144896ba0` reads it with `FUN_1406cb420`). Inferred: the same read as
/// `ActionConditionIfHasValidInteraction` (`FUN_142c1e050`).
const INTERACTOR_VALID: i64 = 0xb0;

/// The server's vitals of a player that the script reads.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PlayerVitals {
    /// The current health.
    pub health: f32,
    /// The most health.
    pub max_health: f32,
    /// Dead.
    pub dead: bool,
    /// On death's door.
    pub deaths_door: bool,
}

/// A hit the player takes in a frame, as the client's hit record holds it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerHit {
    /// The hits of the reaction so far, this one included (the network's `reactionRefCount`;
    /// at least 1).
    pub reactions: u8,
    /// Its power level.
    pub power_level: i32,
    /// A block met it.
    pub blocked: bool,
    /// It took the blocker's last stamina.
    pub depleted_stamina: bool,
    /// It was deflected.
    pub deflected: bool,
    /// It plays no reaction.
    pub no_reaction: bool,
    /// It was critical.
    pub critical: bool,
    /// It came from a ranged attack.
    pub ranged: bool,
    /// Its damage row forces it to hit.
    pub forced: bool,
    /// The hit volume it struck (`Head`), any case.
    pub hit_volume: Option<String>,
    /// The side it came from: degrees clockwise of the character's facing, -180 to 180.
    pub angle_deg: f32,
}

impl PlayerHit {
    /// Its byte of facts ([`RECORD_FLAGS`]).
    fn flags(&self) -> u8 {
        [
            (self.blocked, HIT_BLOCKED),
            (self.depleted_stamina, HIT_DEPLETED_STAMINA),
            (self.deflected, HIT_DEFLECTED),
            (self.no_reaction, HIT_NO_REACTION),
            (self.critical, HIT_CRITICAL),
            (self.ranged, HIT_RANGED),
        ]
        .into_iter()
        .filter(|(fact, _)| *fact)
        .fold(0, |flags, (_, bit)| flags | bit)
    }
}

/// The server's values of a player's components that the script calls for.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Components {
    /// The vitals ([`set_vitals`]).
    vitals: PlayerVitals,
}

/// The components of a player the server writes its values to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentObjects {
    /// The live hit record of the `ReactionTrackingComponent`.
    hit_record: Address,
    /// The `InteractorComponent`.
    interactor: Address,
}

/// Fills the components of the ALC's component cache `cache` (the cache's values, one per
/// pointer field) with no hit and no interaction, and gives each component interface the
/// script calls a table of its own.
///
/// # Errors
///
/// Returns [`MachineError`] when the cache has no such component.
pub(super) fn make(
    host: &mut PlayerHost,
    cache: &[Value],
) -> Result<ComponentObjects, MachineError> {
    let component = |field: i64| {
        let index =
            usize::try_from(field / POINTER_BYTES).map_err(|_| MachineError::Offset(field))?;
        cache
            .get(index)
            .ok_or(MachineError::Offset(field))?
            .address()
    };
    let vitals = component(CACHE_VITALS)?;
    let table = host.object();
    for (slot, method) in [
        VITALS_HEALTH,
        VITALS_MAX_HEALTH,
        VITALS_DEAD,
        VITALS_DEATHS_DOOR,
    ] {
        host.fill(table.at(slot), QWORD, Value::Code(Code::Function(method)))?;
    }
    host.fill(vitals.at(VITALS_INTERFACE), QWORD, Value::Address(table))?;
    let objects = ComponentObjects {
        hit_record: component(CACHE_REACTION_TRACKING)?.at(REACTION_LIVE_RECORD),
        interactor: component(CACHE_INTERACTOR)?,
    };
    set_hit(host, &objects, None)?;
    set_interaction(host, &objects, false)?;
    Ok(objects)
}

/// Sets the vitals the script reads.
pub const fn set_vitals(host: &mut PlayerHost, vitals: PlayerVitals) {
    host.components.vitals = vitals;
}

/// Sets the hit the player takes in the next update; `None` for none. The client puts a hit
/// live for one Mannequin update and takes it at that update's end, so the server sets it
/// before each update (research repository `notes/findings/2026-12-03-cage-engine.md` 6.15).
///
/// # Errors
///
/// Returns [`MachineError`] when the record cannot be written.
pub fn set_hit(
    host: &mut PlayerHost,
    objects: &ComponentObjects,
    hit: Option<&PlayerHit>,
) -> Result<(), MachineError> {
    write_hit(host, objects.hit_record, hit)
}

/// Sets whether the player has a valid interaction.
///
/// # Errors
///
/// Returns [`MachineError`] when the component cannot be written.
pub fn set_interaction(
    host: &mut PlayerHost,
    objects: &ComponentObjects,
    valid: bool,
) -> Result<(), MachineError> {
    write_flag(host, objects.interactor.at(INTERACTOR_VALID), valid)
}

/// Writes `hit` to the hit record `record`: a window of the hit open, or closed with no hit.
fn write_hit(
    host: &mut PlayerHost,
    record: Address,
    hit: Option<&PlayerHit>,
) -> Result<(), MachineError> {
    let none = PlayerHit::default();
    let shown = hit.unwrap_or(&none);
    let volume = shown.hit_volume.as_deref().map_or(0, lowercase_crc32);
    let dword = |value: u32| Value::Bits(u128::from(value));
    host.fill(record.at(RECORD_SEEN), DWORD, dword(0))?;
    host.fill(
        record.at(RECORD_HITS),
        DWORD,
        dword(u32::from(shown.reactions)),
    )?;
    host.fill(
        record.at(RECORD_FLAGS),
        BYTE,
        Value::Bits(u128::from(shown.flags())),
    )?;
    host.fill(
        record.at(RECORD_ANGLE),
        DWORD,
        Value::of_float(shown.angle_deg.to_radians()),
    )?;
    host.fill(record.at(RECORD_HIT_VOLUME), DWORD, dword(volume))?;
    host.fill(
        record.at(RECORD_POWER_LEVEL),
        DWORD,
        dword(shown.power_level.cast_unsigned()),
    )?;
    write_flag(host, record.at(RECORD_FORCED), shown.forced)
}

/// Writes the byte `flag` at `at`.
fn write_flag(host: &mut PlayerHost, at: Address, flag: bool) -> Result<(), MachineError> {
    host.fill(at, BYTE, Value::Bits(u128::from(flag)))
}

/// The answer to a call of a method [`make`] put in a table; `None` for any other call.
pub(super) fn answer(
    machine: &Machine<'_, PlayerHost>,
    target: Target,
    _arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(method)) = target else {
        return None;
    };
    let vitals = machine.host.components.vitals;
    let returned = match method {
        _ if method == VITALS_HEALTH.1 => float(vitals.health),
        _ if method == VITALS_MAX_HEALTH.1 => float(vitals.max_health),
        _ if method == VITALS_DEAD.1 => flag(vitals.dead),
        _ if method == VITALS_DEATHS_DOOR.1 => flag(vitals.deaths_door),
        _ => return None,
    };
    Some(Ok(returned))
}

/// A float result (xmm0).
fn float(value: f32) -> Returned {
    Returned {
        integer: Value::Bits(0),
        float: Value::of_float(value),
    }
}

/// A bool result (al).
fn flag(value: bool) -> Returned {
    Returned::integer(Value::Bits(u128::from(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each fact of a hit is the bit of it the damage test asks for.
    #[test]
    fn a_hit_s_facts_are_the_damage_test_s_bits() {
        let hit = |change: fn(&mut PlayerHit)| {
            let mut hit = PlayerHit::default();
            change(&mut hit);
            hit.flags()
        };
        assert_eq!(hit(|_| ()), 0);
        assert_eq!(hit(|hit| hit.blocked = true), HIT_BLOCKED);
        assert_eq!(hit(|hit| hit.depleted_stamina = true), HIT_DEPLETED_STAMINA);
        assert_eq!(hit(|hit| hit.deflected = true), HIT_DEFLECTED);
        assert_eq!(hit(|hit| hit.no_reaction = true), HIT_NO_REACTION);
        assert_eq!(hit(|hit| hit.critical = true), HIT_CRITICAL);
        assert_eq!(hit(|hit| hit.ranged = true), HIT_RANGED);
        assert_eq!(
            hit(|hit| {
                hit.blocked = true;
                hit.ranged = true;
            }),
            HIT_BLOCKED | HIT_RANGED
        );
    }
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use super::*;
    use crate::slayer_script::layers::call_method;
    use crate::slayer_script::layers::local_data_tests::player;
    use crate::slayer_script::{Address, PlayerObjects};

    /// The ctx entries the tests call (tools repository `slayer-ctx/slots.tsv`).
    const CTX_DEAD: i64 = 0x1320;
    const CTX_DEATHS_DOOR: i64 = 0x1328;
    const CTX_HEALTH_SHARE: i64 = 0x1370;
    const CTX_HIT_FORCED: i64 = 0x11a0;
    const CTX_VALID_INTERACTION: i64 = 0x1248;
    /// The compare kinds of ctx `0x1370`: below and above.
    const BELOW: u128 = 1;
    const ABOVE: u128 = 3;
    /// The float argument register of the health share's number (xmm2).
    const NUMBER_ARGUMENT: usize = 2;
    const FULL_HEALTH: f32 = 1000.0;

    /// Whether the ctx entry `slot` of `objects` is true, with `arguments` after the ctx.
    fn holds(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
        slot: i64,
        arguments: &[Value],
    ) -> bool {
        let returned = call_method(machine, objects.ctx, slot, arguments).unwrap();
        returned.integer.bits().unwrap() & 0xff != 0
    }

    /// Whether the health share compares with `number` as `compare` says (ctx `0x1370`).
    fn health_share(
        machine: &mut Machine<'_, PlayerHost>,
        ctx: Address,
        compare: u128,
        number: f32,
    ) -> bool {
        let mut arguments = Arguments::integers(&[Value::Address(ctx), Value::Bits(compare)]);
        arguments.floats[NUMBER_ARGUMENT] = Value::of_float(number);
        let table = machine.read(ctx, QWORD).unwrap().address().unwrap();
        let target = Target::Slot {
            table,
            slot: CTX_HEALTH_SHARE,
        };
        machine
            .call(target, &arguments)
            .unwrap()
            .integer
            .bits()
            .unwrap()
            & 0xff
            != 0
    }

    /// The client's own dead and death's door tests read the server's vitals.
    #[test]
    fn the_script_reads_dead_and_deaths_door_from_the_vitals() {
        let (mut machine, objects) = player();
        let alive = [Value::Bits(0)];
        assert!(!holds(&mut machine, &objects, CTX_DEAD, &alive));
        assert!(!holds(&mut machine, &objects, CTX_DEATHS_DOOR, &alive));
        set_vitals(
            &mut machine.host,
            PlayerVitals {
                deaths_door: true,
                ..PlayerVitals::default()
            },
        );
        assert!(!holds(&mut machine, &objects, CTX_DEAD, &alive));
        assert!(holds(&mut machine, &objects, CTX_DEATHS_DOOR, &alive));
        set_vitals(
            &mut machine.host,
            PlayerVitals {
                dead: true,
                ..PlayerVitals::default()
            },
        );
        assert!(holds(&mut machine, &objects, CTX_DEAD, &alive));
    }

    /// The client's own health share is the server's health over its most health.
    #[test]
    fn the_script_reads_the_health_share_from_the_vitals() {
        let (mut machine, objects) = player();
        set_vitals(
            &mut machine.host,
            PlayerVitals {
                health: FULL_HEALTH / 4.0,
                max_health: FULL_HEALTH,
                ..PlayerVitals::default()
            },
        );
        assert!(health_share(&mut machine, objects.ctx, BELOW, 0.3));
        assert!(!health_share(&mut machine, objects.ctx, BELOW, 0.2));
        assert!(health_share(&mut machine, objects.ctx, ABOVE, 0.2));
        assert!(!health_share(&mut machine, objects.ctx, ABOVE, 0.3));
    }

    /// A hit opens the window the client's own hit reads need, for one update, and closes
    /// with none.
    #[test]
    fn a_hit_opens_the_hit_window_the_script_reads() {
        let (mut machine, objects) = player();
        assert!(!holds(&mut machine, &objects, CTX_HIT_FORCED, &[]));
        let forced = PlayerHit {
            reactions: 1,
            forced: true,
            ..PlayerHit::default()
        };
        set_hit(&mut machine.host, &objects.components, Some(&forced)).unwrap();
        assert!(holds(&mut machine, &objects, CTX_HIT_FORCED, &[]));
        let closed = PlayerHit {
            reactions: 0,
            ..forced.clone()
        };
        set_hit(&mut machine.host, &objects.components, Some(&closed)).unwrap();
        assert!(!holds(&mut machine, &objects, CTX_HIT_FORCED, &[]));
        set_hit(&mut machine.host, &objects.components, Some(&forced)).unwrap();
        set_hit(&mut machine.host, &objects.components, None).unwrap();
        assert!(!holds(&mut machine, &objects, CTX_HIT_FORCED, &[]));
    }

    /// The client's own interaction read gives the server's value.
    #[test]
    fn the_script_reads_a_valid_interaction() {
        let (mut machine, objects) = player();
        assert!(!holds(&mut machine, &objects, CTX_VALID_INTERACTION, &[]));
        set_interaction(&mut machine.host, &objects.components, true).unwrap();
        assert!(holds(&mut machine, &objects, CTX_VALID_INTERACTION, &[]));
    }
}
