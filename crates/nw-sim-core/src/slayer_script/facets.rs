// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the player's script reads of the obstacles ahead, the player's settings, its house, its
//! music, its emotes, its stealth and its tutorial.
//!
//! The client keeps these in parts of the player's components that the network fills. The server
//! fills the same parts from its own state of the player, so the client's own code reads them.
//!
//! **Observed** (build 25810808, C text of the named functions) unless an item says otherwise.

use nw_formats::objectstream::lowercase_crc32;

use super::MachineError;
use super::components::{self, flag};
use super::machine::{Arguments, Machine, Returned};
use super::player::{PlayerHost, PlayerObjects};
use super::steps::{StepAction, StepEvent, low_dword};
use super::value::{Address, BYTE, DWORD, QWORD, Value};

/// The client facet of a component (`FUN_141619050`).
pub(super) const FACET: i64 = 0x80;

/// The cache field of the `TraversalComponent` (ctor `FUN_14416f780`).
pub(super) const CACHE_TRAVERSAL: i64 = 0x40;
/// Its pointer to the ALC's interface, whose input record says what kinds of traversal the
/// client allows (ctx `0x1168` `FUN_144896bf0`, `FUN_14415c800`).
const TRAVERSAL_ALC: i64 = 0x198;
/// Its point for a kind that has none ahead (`FUN_144162fe0`).
const TRAVERSAL_NO_POINT: i64 = 0xc0;
/// The points in its facet, from the first to the end.
const TRAVERSAL_POINTS: i64 = 0x11c0;
const TRAVERSAL_POINTS_END: i64 = 0x11c8;
/// A point (ctx `0x13f0` `FUN_14489a430`): its kind ([`POINT_NONE`] or the index in
/// [`PlayerState::points`](super::components::PlayerState)), its move, its place, a vector of
/// four floats whose last is not read, the length of its top, the turn to its face and the height
/// of its landing.
const POINT_KIND: i64 = 0x0;
const POINT_MOVE: i64 = 0x1;
const POINT_PLACE: i64 = 0x10;
const POINT_LENGTH: i64 = 0x20;
const POINT_TURN: i64 = 0x24;
const POINT_LANDING: i64 = 0x28;
const POINT_BYTES: i64 = 0x30;
const POINT_NONE: u128 = 3;
/// The move of a point no climb took yet, one past the last of the script's
/// (`FUN_144165c50`).
const MOVE_NONE: u128 = 8;
/// Where the input record holds the point of the climb that starts in it (on the wire
/// `FUN_14416fc40`). On the server the script reads the move there (ctx `0x13f8`
/// `FUN_14489a5b0`) and moves and turns the body by it (ctx `0xa38` `FUN_1448ac9b0`).
const RECORD_CLIMB: i64 = 0x110;
/// The ctx's entry `0xa30`: (ctx, kind, move) copies the point of the kind ahead, if there is
/// one, to the input record with the move.
const CHOOSE_CLIMB: u64 = 0x1_448a_8ef0;
/// The kinds of traversal with a point: step up, vault and mantle, in the client's order.
pub const TRAVERSAL_KINDS: usize = 3;

/// The cache field of the `PlayerSettingsComponent`, and its interface at `+0x98` (table
/// `0x148103f70`; ctx `0x13a8` `FUN_144899950`).
pub(super) const CACHE_SETTINGS: i64 = 0xb0;
pub(super) const SETTINGS_INTERFACE: i64 = 0x98;
/// Slot `0x10`: (interface, name): the index of the setting of the name's CRC, -1 for none.
pub(super) const SETTING_INDEX: (i64, u64) = (0x10, 0x1_42a6_33f0);
/// Slot `0x18`: (interface, index): the setting is on.
pub(super) const SETTING_ON: (i64, u64) = (0x18, 0x1_42a6_3dd0);
/// The index of no setting.
const NO_SETTING: u64 = u64::MAX;
/// The setting that makes a pad's stick strafe the body.
const STICK_STRAFE_SETTING: &str = "LockedStrafeMovement_Alternate";
/// the setting that makes attacks face with the body and not with the keys
const ATTACK_FACING_SETTING: &str = "AttackFacing";
/// The player's settings (`slices/player.dynamicslice`), each at its bit of the mask the client
/// sends (message 2515; research repository `notes/findings/2026-12-03-player-settings.md`).
const SETTINGS: [&str; 20] = [
    "Sprint_InputMode_PressAndHold",
    "CameraLock_InputMode_PressAndHold",
    "Combat_WIP",
    "Swimming",
    "Mantle",
    "Vault",
    "Sliding",
    "WeightInventory",
    "LockedStrafeMovement",
    "AttackFacing",
    "SprintStrafeMovement",
    "EnableHipFire",
    "AttackFacingNew",
    "Death_Sacrifice",
    "Death_Revive",
    "TargetLockStrafe",
    "AttackFacing_Alternate",
    "LockedStrafeMovement_Alternate",
    "SmartcastEnabled",
    "QuickcastEnabled",
];

/// The cache field of the `PlayerHousingComponent` (ctor `FUN_143569b30`).
pub(super) const CACHE_HOUSING: i64 = 0x130;
/// Its facet's byte that says a fast travel channels: `FUN_14359a7a0` sets it as it raises the
/// `FastTravel` HUD bar, `FUN_143572d90` clears it (ctx `0x1418` `FUN_144899a30`).
const HOUSING_FAST_TRAVEL: i64 = 0x1cc;

/// The cache field of the `MusicalPerformancePlayerComponent` (ctor `FUN_14393dfe0`).
pub(super) const CACHE_MUSIC: i64 = 0x158;
/// The interface of its facet (table `0x1482453b0`; ctx `0x1508` `FUN_144899520`,
/// `FUN_14394e270`).
pub(super) const MUSIC_INTERFACE: i64 = 0x50;
/// Slot `0x38`: the stage of the player's performance, 0 for none.
pub(super) const MUSIC_STAGE: (i64, u64) = (0x38, 0x1_4394_e3a0);

/// The cache field of the `EmoteControllerComponent`, and its interface at `+0x98`.
pub(super) const CACHE_EMOTES: i64 = 0xc0;
pub(super) const EMOTES_INTERFACE: i64 = 0x98;
/// Slot `0x18`: (interface, emote): the player may play the emote (ctx `0x12e8`
/// `FUN_14489c7d0`).
pub(super) const EMOTE_ALLOWED: (i64, u64) = (0x18, 0x1_4304_0700);
/// Its emote that plays, 0 for none (ctx `0x12e0` `FUN_14489c840`), and its byte that blocks
/// every emote, which the script sets ([`super::extras`]).
pub(super) const EMOTE_PLAYS: i64 = 0xd8;
pub(super) const EMOTES_BLOCKED: i64 = 0xde;
/// The ctx's `EmoteControllerComponent`.
const CTX_EMOTES: i64 = 0xf0;
/// The ctx's entries that start an emote (`0x1300`; the emote) and end it (`0x1308`). Both tell
/// the emote's own components and the network, so the server answers them.
const EMOTE_STARTS: u64 = 0x1_448a_0550;
const EMOTE_ENDS: u64 = 0x1_448a_0680;
/// The ctx's entry `0x12f8` (`FUN_144891b90`): (ctx, name out, emote); the name of the emote's
/// `FragmentName` (`FUN_1430396a0`: the row's text `+0x30`), which picks its sequence.
const EMOTE_NAME: u64 = 0x1_4489_1b90;
/// The emote of [`EMOTE_NAME`].
const NAMED_EMOTE: usize = 2;
/// The emote's argument.
const EMOTE: usize = 1;

/// The cache field of the `StealthInvisibilityComponent` (ctor `FUN_144015f10`), and its
/// interface at `+0x98` (table `0x1482f9c50`).
pub(super) const CACHE_STEALTH: i64 = 0x190;
pub(super) const STEALTH_INTERFACE: i64 = 0x98;
/// Slot `0x8`: it is stealthed (`m_isStealthed`; ctx `0x1818` `FUN_144898520`).
pub(super) const STEALTHED: (i64, u64) = (0x8, 0x1_406d_d0d0);
/// Its facet's look (`FUN_144045970`; ctx `0x1820`): 0, or 1 for a stealthed player on its own
/// client, whose ALC says it is the local one (slot `0x1c0`); 2 is another player's.
pub(super) const STEALTH_LOOK: i64 = 0x82;
pub(super) const OWN_LOOK: u128 = 1;

/// Slot `0xf0` of the `PlayerComponent`'s interface: the player is in the tutorial (ctx `0x1698`
/// `FUN_144841600`).
pub(super) const IN_TUTORIAL: (i64, u64) = (0xf0, 0x1_4684_cd80);

/// The ALC's fields the server has nothing for: the byte that makes every player a tutorial one
/// (`FUN_144841600`), and the animation player whose layers the drawn poses blend
/// (`FUN_14483c0c0`).
const ALC_INTERFACE: i64 = 0x98;
const ALC_ALWAYS_TUTORIAL: i64 = ALC_INTERFACE + 0x1759;
const ALC_ANIMATIONS: i64 = ALC_INTERFACE + 0xa48;
/// The reference of a component to its own entity, and its bytes. The `BuilderComponent` has the
/// player's.
const OWN_ENTITY: i64 = 0x38;
const OWN_ENTITY_BYTES: i64 = 0x28;
const OWN_ENTITY_POINTER: i64 = OWN_ENTITY + 0x8;
pub(super) const CACHE_BUILDER: i64 = 0xb8;
/// The first and the end of an entity's components. The script looks there for the one that draws
/// a weapon's effects (`FUN_14489c970`), which the server has not.
const ENTITY_COMPONENTS: [i64; 2] = [0x10, 0x18];

/// A place ahead where a traversal can start.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TraversalPoint {
    /// The obstacle's edge.
    pub place: [f32; 3],
    /// How far its top runs along the way, m; 0 for a kind that has none.
    pub length_m: f32,
    /// The turn from the body's front to the way into the face, rad, counter-clockwise seen
    /// from above. The body makes it as the climb starts.
    pub turn_rad: f32,
    /// How high the landing past it lies over the feet, m; 0 for a kind that has none.
    pub landing_m: f32,
}

/// The parts of the components the server writes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct FacetObjects {
    traversal: Address,
    points: Address,
    housing: Address,
    stealth: Address,
}

/// Gives the components `component` finds by their cache field the facets this module writes to.
pub(super) fn make(
    host: &mut PlayerHost,
    component: impl Fn(i64) -> Result<Address, MachineError>,
) -> Result<FacetObjects, MachineError> {
    let mut facet_of = |field| {
        let facet = host.object();
        host.fill(component(field)?.at(FACET), QWORD, Value::Address(facet))?;
        Ok(facet)
    };
    let traversal = facet_of(CACHE_TRAVERSAL)?;
    let housing = facet_of(CACHE_HOUSING)?;
    let stealth = facet_of(CACHE_STEALTH)?;
    let music = facet_of(CACHE_MUSIC)?;
    components::make_table(host, music.at(MUSIC_INTERFACE), &[MUSIC_STAGE])?;
    let points = host.object();
    host.fill(
        traversal.at(TRAVERSAL_POINTS),
        QWORD,
        Value::Address(points),
    )?;
    host.fill(
        component(CACHE_TRAVERSAL)?.at(TRAVERSAL_NO_POINT + POINT_KIND),
        BYTE,
        Value::Bits(POINT_NONE),
    )?;
    let emotes = component(CACHE_EMOTES)?;
    host.fill(emotes.at(EMOTES_BLOCKED), BYTE, Value::Bits(0))?;
    set_emote(host, emotes, None)?;
    Ok(FacetObjects {
        traversal,
        points,
        housing,
        stealth,
    })
}

/// Connects the components of the player `objects` to its ALC.
///
/// # Errors
///
/// Returns [`MachineError`] when an object cannot be read or filled.
pub(super) fn connect(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
) -> Result<(), MachineError> {
    let alc = objects.alc;
    let mut component = |field: i64| {
        machine
            .read(alc.at(components::ALC_COMPONENTS + field), QWORD)?
            .address()
    };
    let traversal = component(CACHE_TRAVERSAL)?;
    let music = component(CACHE_MUSIC)?;
    let homing = component(components::CACHE_HOMING)?;
    let builder = component(CACHE_BUILDER)?;
    let entity = machine
        .read(builder.at(OWN_ENTITY_POINTER), QWORD)?
        .address()?;
    for field in (OWN_ENTITY..OWN_ENTITY + OWN_ENTITY_BYTES).step_by(QWORD as usize) {
        let value = machine.read(builder.at(field), QWORD)?;
        for component in [alc, music, homing] {
            machine.host.fill(component.at(field), QWORD, value)?;
        }
    }
    let host = &mut machine.host;
    for field in ENTITY_COMPONENTS {
        host.fill(entity.at(field), QWORD, Value::Bits(0))?;
    }
    host.fill(
        traversal.at(TRAVERSAL_ALC),
        QWORD,
        Value::Address(alc.at(ALC_INTERFACE)),
    )?;
    host.fill(alc.at(ALC_ALWAYS_TUTORIAL), BYTE, Value::Bits(0))?;
    host.fill(alc.at(ALC_ANIMATIONS), QWORD, Value::Bits(0))
}

/// Writes the state of the host's player to its facets.
pub(super) fn set(host: &mut PlayerHost, facets: FacetObjects) -> Result<(), MachineError> {
    let state = &host.components.state;
    let points = state.points;
    let (fast_travel, stealthed) = (state.fast_travel, state.stealthed);
    let mut at = facets.points;
    for (kind, point) in (0_u128..).zip(points) {
        let Some(point) = point else {
            continue;
        };
        host.fill(at.at(POINT_KIND), BYTE, Value::Bits(kind))?;
        host.fill(at.at(POINT_MOVE), BYTE, Value::Bits(MOVE_NONE))?;
        for (axis, value) in (0_i64..).zip(point.place.into_iter().chain([0.0])) {
            let axis = at.at(POINT_PLACE + axis * i64::from(DWORD));
            host.fill(axis, DWORD, Value::of_float(value))?;
        }
        for (field, value) in [
            (POINT_LENGTH, point.length_m),
            (POINT_TURN, point.turn_rad),
            (POINT_LANDING, point.landing_m),
        ] {
            host.fill(at.at(field), DWORD, Value::of_float(value))?;
        }
        at = at.at(POINT_BYTES);
    }
    host.fill(
        facets.traversal.at(TRAVERSAL_POINTS_END),
        QWORD,
        Value::Address(at),
    )?;
    components::write_flag(host, facets.housing.at(HOUSING_FAST_TRAVEL), fast_travel)?;
    let look = if stealthed { OWN_LOOK } else { 0 };
    host.fill(facets.stealth.at(STEALTH_LOOK), BYTE, Value::Bits(look))
}

/// Gives the climb of the input record of `objects` the server's own point of its kind, or no
/// kind when the server has none: the client says which climb it starts and with which move, never
/// where it is.
///
/// # Errors
///
/// Returns [`MachineError`] when the record cannot be read or the client's code fails.
pub(super) fn place_climb(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
) -> Result<(), MachineError> {
    let climb = objects.record.at(RECORD_CLIMB);
    let kind = machine.read(climb.at(POINT_KIND), BYTE)?.bits()?;
    if kind == POINT_NONE {
        return Ok(());
    }
    let chosen = machine.read(climb.at(POINT_MOVE), BYTE)?;
    machine.write(climb.at(POINT_KIND), BYTE, Value::Bits(POINT_NONE))?;
    machine.write(climb.at(POINT_MOVE), BYTE, Value::Bits(MOVE_NONE))?;
    machine.run(
        CHOOSE_CLIMB,
        &Arguments::integers(&[Value::Address(objects.ctx), Value::Bits(kind), chosen]),
    )?;
    Ok(())
}

fn set_emote(
    host: &mut PlayerHost,
    emotes: Address,
    emote: Option<u32>,
) -> Result<(), MachineError> {
    let id = Value::Bits(u128::from(emote.unwrap_or(0)));
    host.fill(emotes.at(EMOTE_PLAYS), DWORD, id)
}

/// Whether the server answers the client function `address` of this module: the table leaves it
/// out.
pub(super) const fn is_host_entry(address: u64) -> bool {
    matches!(address, EMOTE_STARTS | EMOTE_ENDS | EMOTE_NAME)
}

/// The answer to a call of this module; `None` for any other function.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    function: u64,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let state = &machine.host.components.state;
    let answered = match function {
        _ if function == SETTING_INDEX.1 => return Some(setting_index(machine, arguments)),
        _ if function == SETTING_ON.1 => setting_on(state.settings, arguments.integers[1]),
        _ if function == MUSIC_STAGE.1 => Ok(Returned::integer(Value::Bits(u128::from(
            state.performance_stage,
        )))),
        _ if function == EMOTE_ALLOWED.1 => low_dword(arguments.integers[EMOTE])
            .map(|emote| flag(state.emote_allowed == Some(emote))),
        _ if function == STEALTHED.1 => Ok(flag(state.stealthed)),
        _ if function == IN_TUTORIAL.1 => Ok(flag(state.in_tutorial)),
        EMOTE_STARTS => {
            return Some(
                low_dword(arguments.integers[EMOTE])
                    .and_then(|emote| play_emote(machine, arguments, Some(emote))),
            );
        }
        EMOTE_ENDS => return Some(play_emote(machine, arguments, None)),
        EMOTE_NAME => {
            return Some(
                low_dword(arguments.integers[NAMED_EMOTE]).and_then(|emote| {
                    let fragments = &machine.host.components.tables.emote_fragments;
                    let fragment = fragments.get(&emote).copied();
                    super::extras::give_name(machine, arguments, fragment)
                }),
            );
        }
        _ => return None,
    };
    Some(answered)
}

fn setting_index(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let name = low_dword(machine.read(arguments.integers[1].memory()?, DWORD)?)?;
    let index = SETTINGS
        .iter()
        .position(|setting| lowercase_crc32(setting) == name)
        .map_or(NO_SETTING, |index| index as u64);
    Ok(Returned::integer(Value::Bits(u128::from(index))))
}

fn setting_on(settings: u32, index: Value) -> Result<Returned, MachineError> {
    Ok(flag(bit_on(settings, index.bits()?)))
}

/// Whether the settings mask `settings` has the setting at `index` on.
const fn bit_on(settings: u32, index: u128) -> bool {
    index < SETTINGS.len() as u128 && settings >> index & 1 != 0
}

/// Whether the settings mask `settings` makes a pad's stick strafe the body while a weapon is
/// drawn.
#[must_use]
pub fn stick_strafes(settings: u32) -> bool {
    named_on(settings, STICK_STRAFE_SETTING)
}

/// whether the settings mask `settings` makes attacks face with the body: a homing then looks for
/// its target along the body, on a pad too (`FUN_144604e50`)
#[must_use]
pub fn attacks_face_with_body(settings: u32) -> bool {
    named_on(settings, ATTACK_FACING_SETTING)
}

fn named_on(settings: u32, name: &str) -> bool {
    SETTINGS
        .iter()
        .position(|setting| *setting == name)
        .is_some_and(|index| bit_on(settings, index as u128))
}

/// Lets `emote` play, or none, and tells the server.
fn play_emote(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
    emote: Option<u32>,
) -> Result<Returned, MachineError> {
    let ctx = arguments.integers[0].memory()?;
    let emotes = machine.read(ctx.at(CTX_EMOTES), QWORD)?.address()?;
    set_emote(&mut machine.host, emotes, emote)?;
    components::steps(&mut machine.host).push(StepEvent {
        step: None,
        action: StepAction::Emote(emote),
    });
    Ok(Returned::integer(Value::Bits(0)))
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use super::super::abilities;
    use super::super::components::PlayerState;
    use super::super::components::local_data_tests::{call, give, holds, name_of};
    use super::super::layers::local_data_tests::player;
    use super::*;

    const CTX_EMOTE_PLAYS: i64 = 0x12e0;
    const CTX_EMOTE_ALLOWED: i64 = 0x12e8;
    const CTX_SETTING: i64 = 0x13a8;
    const CTX_TRAVERSAL_POINT: i64 = 0x13f0;
    const CTX_FAST_TRAVEL: i64 = 0x1418;
    const CTX_PERFORMANCE_STAGE: i64 = 0x1508;
    const CTX_IN_TUTORIAL: i64 = 0x1698;
    const CTX_STEALTHED: i64 = 0x1818;
    const CTX_STEALTH_LOOK: i64 = 0x1820;
    /// The emote id of the input record.
    const RECORD_EMOTE: i64 = 0x474;
    const EMOTE_ID: u32 = 0x1234;
    const PLAYING: u8 = 5;

    fn connected() -> (Machine<'static, PlayerHost>, PlayerObjects) {
        let (mut machine, objects) = player();
        abilities::make(&mut machine, &objects).unwrap();
        (machine, objects)
    }

    /// Each entry of the client reads its own part of the server's state.
    #[test]
    fn each_facet_of_the_script_reads_its_own_value() {
        type Change = fn(&mut PlayerState);
        let stage = Value::Bits(u128::from(PLAYING));
        let tests: [(i64, Option<Value>, Change); 5] = [
            (CTX_FAST_TRAVEL, None, |state| state.fast_travel = true),
            (CTX_PERFORMANCE_STAGE, Some(stage), |state| {
                state.performance_stage = PLAYING;
            }),
            (CTX_IN_TUTORIAL, None, |state| state.in_tutorial = true),
            (CTX_STEALTHED, None, |state| state.stealthed = true),
            (CTX_EMOTE_ALLOWED, None, |state| {
                state.emote_allowed = Some(EMOTE_ID);
            }),
        ];
        let (mut machine, objects) = connected();
        machine
            .host
            .fill(
                objects.record.at(RECORD_EMOTE),
                DWORD,
                Value::Bits(u128::from(EMOTE_ID)),
            )
            .unwrap();
        for (changed, (_, _, change)) in tests.iter().enumerate() {
            let mut state = PlayerState::default();
            change(&mut state);
            give(&mut machine, &objects, state);
            for (asked, (slot, argument, _)) in tests.iter().enumerate() {
                assert_eq!(
                    holds(&mut machine, &objects, *slot, argument.as_slice()),
                    asked == changed,
                    "ctx {slot:#x} with the state of test {changed}"
                );
            }
        }
    }

    /// The client's look of a stealthed player on its own client is 2.
    #[test]
    fn a_stealthed_player_has_the_look_of_its_own_client() {
        let (mut machine, objects) = connected();
        for (stealthed, look) in [(false, 0), (true, OWN_LOOK)] {
            let state = PlayerState {
                stealthed,
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            let returned = call(&mut machine, objects.ctx, CTX_STEALTH_LOOK, &[], &[]);
            assert_eq!(returned.integer.bits().unwrap() & 0xff, look);
        }
    }

    #[test]
    fn an_unchanged_client_s_attacks_face_with_the_body() {
        const UNCHANGED: u32 = 0x97c9;
        assert!(attacks_face_with_body(UNCHANGED));
        assert!(!attacks_face_with_body(0));
        assert!(!stick_strafes(UNCHANGED));
    }

    /// The client asks for a setting by name; a name it does not know is off.
    #[test]
    fn the_script_reads_each_setting_by_its_name() {
        let (mut machine, objects) = connected();
        for (bit, asked) in SETTINGS.iter().enumerate() {
            let state = PlayerState {
                settings: 1 << bit,
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            for name in SETTINGS {
                let setting = name_of(&mut machine, lowercase_crc32(name));
                assert_eq!(
                    holds(&mut machine, &objects, CTX_SETTING, &[setting, setting]),
                    name == *asked,
                    "{name} with only {asked} on"
                );
            }
        }
        let every = PlayerState {
            settings: u32::MAX,
            ..PlayerState::default()
        };
        give(&mut machine, &objects, every);
        let unknown = name_of(&mut machine, lowercase_crc32("NoSuchSetting"));
        assert!(!holds(
            &mut machine,
            &objects,
            CTX_SETTING,
            &[unknown, unknown]
        ));
    }

    /// The client finds a point only for the kind the server has one for.
    #[test]
    fn the_script_finds_the_points_ahead_by_their_kind() {
        /// The kind is the entry's last argument, after its three checks.
        const KIND: usize = 9;
        const CHECKS: [usize; 3] = [1, 3, 6];
        let (mut machine, objects) = connected();
        for ahead in 0..TRAVERSAL_KINDS {
            let mut points = [None; TRAVERSAL_KINDS];
            points[ahead] = Some(TraversalPoint {
                place: [1.0, 2.0, 3.0],
                length_m: 0.5,
                ..TraversalPoint::default()
            });
            let state = PlayerState {
                points,
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            for asked in 0..TRAVERSAL_KINDS {
                let mut integers: Vec<_> = CHECKS
                    .iter()
                    .map(|check| (*check, Value::Bits(0)))
                    .collect();
                integers.push((KIND, Value::Bits(asked as u128)));
                let found = call(
                    &mut machine,
                    objects.ctx,
                    CTX_TRAVERSAL_POINT,
                    &integers,
                    &[],
                );
                assert_eq!(
                    found.integer.bits().unwrap() & 0xff != 0,
                    asked == ahead,
                    "kind {asked} with a point of kind {ahead}"
                );
            }
        }
    }

    /// The climb of a record keeps the client's kind and move and takes the server's own place
    /// for the one the client sends; a kind the server has no point for is no climb.
    #[test]
    fn a_climb_of_a_record_starts_at_the_servers_own_point() {
        const MANTLE: usize = 2;
        const MANTLE_LOW: u128 = 7;
        const SENT: [f32; 2] = [900.0, 901.0];
        const OWN: TraversalPoint = TraversalPoint {
            place: [10.0, 20.0, 30.0],
            length_m: 0.0,
            turn_rad: 0.25,
            landing_m: 0.0,
        };
        /// A height and an angle travel as 16 bits.
        const WIRE_STEP: f32 = 0.02;
        let (mut machine, objects) = connected();
        let climb = objects.record.at(RECORD_CLIMB);
        for own in [true, false] {
            let mut points = [None; TRAVERSAL_KINDS];
            points[MANTLE] = own.then_some(OWN);
            let state = PlayerState {
                points,
                ..PlayerState::default()
            };
            give(&mut machine, &objects, state);
            let sent = [(POINT_KIND, MANTLE as u128), (POINT_MOVE, MANTLE_LOW)];
            for (field, value) in sent {
                machine
                    .write(climb.at(field), BYTE, Value::Bits(value))
                    .unwrap();
            }
            for (axis, value) in (0_i64..).zip(SENT) {
                let axis = climb.at(POINT_PLACE + axis * i64::from(DWORD));
                machine.write(axis, DWORD, Value::of_float(value)).unwrap();
            }
            place_climb(&mut machine, &objects).unwrap();
            let byte = |machine: &mut Machine<'_, PlayerHost>, field| {
                machine.read(climb.at(field), BYTE).unwrap().bits().unwrap()
            };
            let took = [
                byte(&mut machine, POINT_KIND),
                byte(&mut machine, POINT_MOVE),
            ];
            if !own {
                assert_eq!(took, [POINT_NONE, MOVE_NONE]);
                continue;
            }
            assert_eq!(took, [MANTLE as u128, MANTLE_LOW]);
            let [x, y, z] = OWN.place;
            for (field, value) in [
                (POINT_PLACE, x),
                (POINT_PLACE + i64::from(DWORD), y),
                (POINT_PLACE + 2 * i64::from(DWORD), z),
                (POINT_TURN, OWN.turn_rad),
            ] {
                let read = machine
                    .read(climb.at(field), DWORD)
                    .unwrap()
                    .float()
                    .unwrap();
                assert!((read - value).abs() < WIRE_STEP, "{field:#x}: {read}");
            }
        }
    }

    /// The start and the end of an emote reach the server, and the script then reads the emote.
    #[test]
    fn an_emote_the_script_starts_plays_until_it_ends_it() {
        let (mut machine, objects) = connected();
        give(&mut machine, &objects, PlayerState::default());
        let asks = |machine: &mut Machine<'_, PlayerHost>, entry, emote| {
            let arguments = Arguments::integers(&[Value::Address(objects.ctx), emote]);
            answer(machine, entry, &arguments).unwrap().unwrap();
            holds(machine, &objects, CTX_EMOTE_PLAYS, &[])
        };
        let emote = Value::Bits(u128::from(EMOTE_ID));
        assert!(asks(&mut machine, EMOTE_STARTS, emote));
        assert!(!asks(&mut machine, EMOTE_ENDS, Value::Bits(0)));
        assert!(is_host_entry(EMOTE_STARTS) && is_host_entry(EMOTE_ENDS));
        let events: Vec<_> = super::super::steps::take_steps(&mut machine.host)
            .into_iter()
            .map(|event| event.action)
            .collect();
        assert_eq!(
            events,
            [StepAction::Emote(Some(EMOTE_ID)), StepAction::Emote(None)]
        );
    }
}
