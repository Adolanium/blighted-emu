// SPDX-License-Identifier: AGPL-3.0-or-later
//! The script of a dungeon, trial or raid level as the server runs it.
//!
//! The game program holds the script itself: its states, its event handlers and what each asks
//! of its context and in which order. The context of the client is empty (its functions return
//! at once), so what an entry does is server code. [`LevelHost`] gives each entry its meaning
//! and keeps what the script reads back: the objects it spawned with their states, its timers
//! and who stands in its volumes. What the script changes comes out as [`LevelAction`]s.
//!
//! **Observed** (build 25810808, C text of the named functions): `FUN_14608b930` gives an event
//! to its handler (the event's name CRC-32 at [`EVENT_NAME`]); `FUN_14608b2b0` runs the states,
//! and its first run sends `OnStart`; the context's table is [`CONTEXT_TABLE`], of which the
//! [`CONTEXT_OWN_ENTRIES`] have code and ask entry 0x580 for the script. The meanings of the
//! other entries are **Inferred** from the names and values the scripts give them; an entry with
//! no meaning here does nothing and is logged once ([`LevelRunner::unknown_entries`]).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use nw_content::dungeon_gates::GateLevel;
use nw_content::level_scripts::{
    CONTEXT_OWN_ENTRIES, CONTEXT_TABLE, LevelModule, LevelScripts, ListKind, READ_SETTING,
    SCRIPT_LISTS,
};
use nw_content::player_script::TextId;
use nw_content::town_props::ASSET_ID_LEN;
use nw_formats::objectstream::lowercase_crc32;

use super::MachineError;
use super::components::flag;
use super::layers::update;
use super::machine::{Arguments, Host, Machine, Returned, Target};
use super::step_classes;
use super::template::instance_of;
use super::value::{Address, BYTE, Code, DWORD, ObjectId, QWORD, Region, Value};

/// The CRC-32 of a lower-case name: how a script names an object, a state or an event.
pub type Name = u32;

/// The script's context and its function table.
const CONTEXT: ObjectId = 1;
const CONTEXT_FUNCTIONS: ObjectId = 2;
/// An entry the host answers reads as the function of its own offset; the offsets end here, far
/// below the program.
const CONTEXT_ENTRIES_END: u64 = 0x1000;
/// The entry of a module's class table that builds its template.
const BUILD_TEMPLATE: i64 = 0x8;
/// The template of a module object.
const MODULE_TEMPLATE: i64 = 0x20;
/// The script's data object in its instance (Observed: `0x146087200`, the instance's entry 0x70,
/// which every handler asks for the data).
const INSTANCE_DATA: i64 = 0x1C0;
/// Gives an event to the handler of its name: (instance, event).
const HANDLE_EVENT: u64 = 0x1_4608_B930;
/// The class table of a name object, whose CRC-32 lies at [`NAME_CRC`].
const NAME_TABLE: i64 = 0x1_47EF_9D90;
const NAME_CRC: i64 = 0x8;
/// The template of an instance, and the list of its states: each entry has the next one, the
/// CRC-32 of its state's name and the state's number (Observed: `FUN_1460877e0`, which finds the
/// number of a name).
const INSTANCE_TEMPLATE: i64 = 0x8;
const TEMPLATE_STATES: i64 = 0x48;
const STATE_CRC: i64 = 0x10;
const STATE_INDEX: i64 = 0x18;
/// The most states a script has (the longest of build 25810808 has 34).
const MOST_STATES: usize = 256;

/// The bytes of an empty list the host gives: its begin, its end and its capacity.
const LIST_FIELDS: [i64; 3] = [0x0, 0x8, 0x10];
/// A text object: its bytes in place, its length and the most it holds in place.
const TEXT_LENGTH: i64 = 0x10;
const TEXT_CAPACITY: i64 = 0x18;
const TEXT_IN_PLACE: u32 = 15;
/// The bytes of a text object in a list.
const TEXT_BYTES: usize = 0x28;
/// The bytes of a slice reference in a list: its asset id, then the text of its path, which no
/// script reads.
const SLICE_BYTES: usize = 0x70;
const SLICE_PATH: i64 = 0x40;
/// Where the parameters of a spawn name a slice (Observed: `FUN_1461ff0a0`).
const SPAWN_SLICE: i64 = 0x10;

/// A game setting: whether it was read, its value and its default value (Observed:
/// `FUN_140fa5530` and `FUN_1407cf3b0`).
const SETTING_READ: i64 = 0x8;
const SETTING_VALUE: i64 = 0xC;
const SETTING_DEFAULT: i64 = 0x10;
/// The end of the name of the import that compares bytes.
const MEMORY_COMPARE: &str = "!memcmp";
/// The end of the name of the import that gives a random number of the system
/// (`std::_Random_device`).
const RANDOM_DEVICE: &str = "_Random_device@std@@YAIXZ";

/// The size of an event, and its fields: its own name, the object it is about, the second name
/// (a volume, a stage), the participant and what else the handlers read.
const EVENT_BYTES: i64 = 0x80;
const EVENT_NAME: i64 = 0x8;
const EVENT_OBJECT: i64 = 0x20;
const EVENT_SECOND: i64 = 0x38;
const EVENT_THIRD: i64 = 0x68;
/// `OnParticipantStatusChange`: the participant, the status and whether it has it now.
const EVENT_STATUS_PARTICIPANT: i64 = 0x20;
const EVENT_STATUS: i64 = 0x24;
const EVENT_STATUS_ON: i64 = 0x28;
/// `OnDetectionVolumeEntered` and `...Exited`: who, and that it is a participant.
const EVENT_VOLUME_PARTICIPANT: i64 = 0x50;
const EVENT_VOLUME_IS_PARTICIPANT: i64 = 0x70;
/// `OnExecuteInteract` and `OnEndInteract`: who.
const EVENT_INTERACT_PARTICIPANT: i64 = 0x6C;

/// `OnEncounterWaveStarted`: the wave's number (`FUN_146136b70`, `FUN_14648cd10`).
const EVENT_WAVE: i64 = 0x38;

/// The names of the events, the lower-case CRC-32 of the text beside each.
mod event_name {
    /// `OnEntityStateChanged`
    pub(super) const ENTITY_STATE_CHANGED: u32 = 0x4B27_B5AD;
    /// `OnSpawnReady`
    pub(super) const SPAWN_READY: u32 = 0x27AB_277E;
    /// `OnTimerComplete`
    pub(super) const TIMER_COMPLETE: u32 = 0x1C0B_EFA9;
    /// `OnDetectionVolumeEntered`
    pub(super) const VOLUME_ENTERED: u32 = 0x284E_B0D9;
    /// `OnDetectionVolumeExited`
    pub(super) const VOLUME_EXITED: u32 = 0x61D1_A75D;
    /// `OnParticipantStatusChange`
    pub(super) const PARTICIPANT_STATUS: u32 = 0x51B6_F6E7;
    /// `OnExecuteInteract`
    pub(super) const INTERACT: u32 = 0xA320_0FDF;
    /// `OnEndInteract`
    pub(super) const INTERACT_END: u32 = 0x4C61_576D;
    /// `OnEncounterComplete`
    pub(super) const ENCOUNTER_COMPLETE: u32 = 0xFDE2_B172;
    /// `OnEncounterBossSpawned`
    pub(super) const BOSS_SPAWNED: u32 = 0xB06C_1CDC;
    /// `OnEncounterWaveStarted`
    pub(super) const WAVE_START: u32 = 0x3CB9_AD87;
    /// `OnSpawnKilled`
    pub(super) const SPAWN_KILLED: u32 = 0xD460_D7BA;
    /// `OnSpawnDestroyed`
    pub(super) const SPAWN_DESTROYED: u32 = 0x4EF2_8320;
    /// `OnEncounterStageStart`
    pub(super) const STAGE_START: u32 = 0x999C_A85F;
}

/// `Healthy`, `Depleted` and `Locked`: the states of a gate.
pub const HEALTHY: Name = 0x7FAB_BDE8;
/// See [`HEALTHY`].
pub const DEPLETED: Name = 0xB2B8_78F9;
/// See [`HEALTHY`].
pub const LOCKED: Name = 0xEAD2_C891;
/// `Entity_Disabled`: the state of an entity that is switched off.
const SWITCHED_OFF: Name = 0x260A_D2A3;
/// `Enc_Completed` and `Enc_Failed`: the states of an encounter that ended.
pub const ENCOUNTER_COMPLETED: Name = 0x8013_F5E5;
/// See [`ENCOUNTER_COMPLETED`].
pub const ENCOUNTER_FAILED: Name = 0xE455_C1A6;
/// The child that stands for the object itself in the entries that name a child of a spawned
/// slice (its word is Unknown; Observed: the child of every call for a gate of one part).
pub const WHOLE: Name = 0xBF83_FB18;

/// The entries of the context, by their offset.
mod entry {
    pub(super) const STATE_NUMBER: i64 = 0x50;
    pub(super) const GO_TO_STATE: i64 = 0xD8;
    pub(super) const OBJECT_INSTANCE_ID: i64 = 0x348;
    pub(super) const OWN_NAME: i64 = 0x350;
    pub(super) const SET_WHOLE_STATE: i64 = 0x358;
    pub(super) const SET_STATE: i64 = 0x360;
    pub(super) const STATE: i64 = 0x390;
    /// Switches an entity of the script's slice on (0) or off (1). Observed: the entities the
    /// scripts call it on with 0 have `IsRuntimeActive` 0 in the slices, and a state waits for a
    /// player in such an area right after (`DungeonShatterMtn00`, `FUN_1461f62f0`).
    pub(super) const SWITCH: i64 = 0x398;
    pub(super) const ANY_IN_VOLUME: i64 = 0x3B0;
    pub(super) const SPAWN: i64 = 0x3B8;
    pub(super) const DESPAWN: i64 = 0x3C8;
    pub(super) const IS_SPAWNED: i64 = 0x3D0;
    pub(super) const FRAME_SECONDS: i64 = 0x428;
    pub(super) const RANDOM: i64 = 0x568;
    pub(super) const SCRIPT_OF_CONTEXT: i64 = 0x580;
    pub(super) const START_TIMER: i64 = 0x608;
    pub(super) const TIMER_RUNS: i64 = 0x618;
    pub(super) const STOP_TIMER: i64 = 0x628;
    /// Whether the players may use an object: (name, yes). Observed: the module of the dial
    /// puzzle (`FUN_146094740`) calls it with 0 for its three pieces when it is complete, and
    /// that of a pylon encounter with 1 for its switch at the encounter's end.
    pub(super) const SET_USABLE: i64 = 0x678;
    /// Turns an object: (name, part of its turn, seconds). Observed: a piece of the dial puzzle
    /// calls it in the state its use brings (0.5 s), and takes the next use only when
    /// [`IS_TURNING`] says no (`FUN_1408e7fb0`).
    pub(super) const TURN: i64 = 0x5A8;
    /// See [`TURN`].
    pub(super) const IS_TURNING: i64 = 0x5B8;
    pub(super) const PARTICIPANT_COUNT: i64 = 0x788;
    pub(super) const SET_FLAG: i64 = 0x7A8;
    pub(super) const HAS_STATUS: i64 = 0x7B8;
    pub(super) const CHARACTER_OF: i64 = 0x858;
    pub(super) const PARTICIPANT_OF: i64 = 0x860;
    pub(super) const STATE_DONE: i64 = 0x9E0;
    pub(super) const COUNT_IN_VOLUME: i64 = 0x9F8;
    pub(super) const EFFECTS_OF: i64 = 0xA78;
    pub(super) const IS_DAILY: i64 = 0xAE8;
    pub(super) const IS_MUTATED: i64 = 0xC18;
    pub(super) const MUTATION: i64 = 0xC48;
}

/// What [`entry::SWITCH`] does with its entity: an event of the slice data (`Activate`,
/// `Deactivate`).
const SWITCH_ON: u32 = 0;
/// See [`SWITCH_ON`].
const SWITCH_OFF: u32 = 1;
/// The participant number that names nobody.
const NOBODY: u32 = u32::MAX;
/// The most rounds of `OnSpawnReady` and `OnEntityStateChanged` one step runs: an event's
/// handler can spawn or change the next object.
const EVENT_ROUNDS: usize = 32;

/// A status of a participant (`GameModeParticipantStatus`, `FUN_1432d1d20`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Status {
    /// It is in the run.
    Active = 0,
    /// Its client is connected.
    Connected = 1,
    /// It is dead.
    Dead = 2,
    /// It is at death's door.
    DeathsDoor = 3,
    /// It fights.
    InCombat = 4,
}

/// A player of the run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Participant {
    /// Its character's number.
    pub character: u64,
    /// The statuses it has.
    pub statuses: BTreeSet<Status>,
}

/// What the script reads of the run: the sim fills it before each step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LevelView {
    /// The players, by participant number.
    pub participants: Vec<Participant>,
    /// The state of each encounter that ended ([`ENCOUNTER_COMPLETED`], [`ENCOUNTER_FAILED`]).
    pub encounters: BTreeMap<Name, Name>,
    /// The participants in each volume.
    pub volumes: BTreeMap<Name, BTreeSet<u32>>,
    /// The entities that are off until a script switches them on ([`entry::SWITCH`]).
    pub off: BTreeSet<Name>,
    /// Whether each entity a script switched is on.
    pub switched: BTreeMap<Name, bool>,
    /// The state each script under this one is in.
    pub scripts: BTreeMap<Name, Name>,
    /// The state an object spawns in, for each that does not spawn [`HEALTHY`].
    pub first_states: BTreeMap<Name, Name>,
    /// The name of the run's mutation; `None` for a run without one.
    pub mutation: Option<Name>,
    /// The run is a daily solo trial.
    pub daily: bool,
}

/// Something that happened in the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelEvent {
    /// The state of an object's child changed by itself (a player used it, it came back).
    StateChanged {
        /// The object.
        object: Name,
        /// Its child ([`WHOLE`] for the object itself).
        child: Name,
        /// The new state.
        state: Name,
    },
    /// A player started to use an object.
    Interact {
        /// The object.
        object: Name,
        /// The player.
        participant: u32,
    },
    /// A player's use of an object ended.
    InteractEnd {
        /// The object.
        object: Name,
        /// The player.
        participant: u32,
    },
    /// An encounter succeeded.
    EncounterComplete(Name),
    /// The boss of an encounter spawned.
    BossSpawned(Name),
    /// A wave of an encounter started: its number in the encounter's order of user waves.
    WaveStart {
        /// The encounter.
        encounter: Name,
        /// The wave.
        wave: u32,
    },
    /// The players destroyed an object (a lever they strike, an ice block).
    Killed(Name),
    /// An object the script spawned is gone without the script (an encounter that starts over
    /// after a wipe).
    Destroyed(Name),
    /// A stage of an encounter started.
    StageStart {
        /// The encounter.
        encounter: Name,
        /// The stage.
        stage: Name,
    },
}

/// Something the script does to the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelAction {
    /// An object comes, in a state.
    Spawn {
        /// The object.
        object: Name,
        /// Its state.
        state: Name,
        /// The slice the script gives it in place of its spawner's.
        slice: Option<SliceId>,
    },
    /// An object goes.
    Despawn(Name),
    /// An object's child takes a state.
    SetState {
        /// The object.
        object: Name,
        /// Its child ([`WHOLE`] for the object itself).
        child: Name,
        /// The new state.
        state: Name,
    },
    /// The players may use an object, or no longer.
    SetUsable {
        /// The object.
        object: Name,
        /// They may.
        on: bool,
    },
    /// An entity of the level is switched on or off.
    Switch {
        /// The entity.
        object: Name,
        /// It is on.
        on: bool,
    },
}

/// The asset id of a slice.
pub type SliceId = [u8; ASSET_ID_LEN];

/// The host of a level script: what it reads and what it did.
#[derive(Clone, Default)]
pub struct LevelHost {
    view: LevelView,
    /// The name of the entity that runs the script.
    own: Name,
    /// The objects the script spawned: the state of each child it named, and of [`WHOLE`].
    objects: BTreeMap<Name, BTreeMap<Name, Name>>,
    /// The seconds each running timer has left.
    timers: BTreeMap<Name, f32>,
    /// The seconds each turning object still turns.
    turning: BTreeMap<Name, f32>,
    /// The flags the script put on participants: (participant, flag).
    flags: BTreeSet<(u32, u32)>,
    actions: Vec<LevelAction>,
    /// The events of the script's own actions, for its handlers.
    pending: Vec<LevelEvent>,
    spawned: Vec<(Name, Option<SliceId>)>,
    instance: Option<Address>,
    /// The state ended: the next one comes at the end of the step.
    state_done: bool,
    frame_s: f32,
    /// The state of the random numbers ([`LevelHost::random`]).
    seed: u64,
    /// The import the script asks for a random number of the system.
    random_device: Option<TextId>,
    /// The import that compares bytes.
    compare: Option<TextId>,
    unknown: BTreeSet<i64>,
}

const fn object(id: ObjectId) -> Address {
    Address {
        region: Region::Object(id),
        offset: 0,
    }
}

const fn program(at: u64) -> Address {
    #[allow(
        clippy::cast_possible_wrap,
        reason = "a program address is far below 2^63"
    )]
    Address {
        region: Region::Program,
        offset: at as i64,
    }
}

fn number(value: Value) -> Result<u32, MachineError> {
    #[allow(clippy::cast_possible_truncation, reason = "a 32-bit argument")]
    Ok(value.bits()? as u32)
}

const fn bits(value: u32) -> Value {
    Value::Bits(value as u128)
}

fn float(value: Value) -> Result<f32, MachineError> {
    Ok(f32::from_bits(number(value)?))
}

/// Whether the `bool` argument `value` is set: only its low byte counts.
fn is_set(value: Value) -> Result<bool, MachineError> {
    Ok(number(value)? & u32::from(u8::MAX) != 0)
}

fn offset_of(bytes: usize) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

/// The CRC-32 of the name object `argument`.
fn name_of(machine: &mut Machine<'_, LevelHost>, argument: Value) -> Result<Name, MachineError> {
    number(machine.read(argument.memory()?.at(NAME_CRC), DWORD)?)
}

/// Writes the name `name` into the name object `out`.
fn write_name(
    machine: &mut Machine<'_, LevelHost>,
    out: Address,
    name: Name,
) -> Result<(), MachineError> {
    machine.write(out, QWORD, Value::Address(program(NAME_TABLE as u64)))?;
    machine.write(out.at(NAME_CRC), QWORD, bits(name))
}

impl LevelHost {
    fn spawn(&mut self, name: Name, slice: Option<SliceId>) {
        if self.objects.contains_key(&name) {
            return;
        }
        let state = self.view.first_states.get(&name).copied();
        let states = BTreeMap::from([(WHOLE, state.unwrap_or(HEALTHY))]);
        self.objects.insert(name, states);
        self.spawned.push((name, slice));
    }

    fn despawn(&mut self, name: Name) {
        if self.objects.remove(&name).is_some() {
            self.spawned.retain(|(spawned, _)| *spawned != name);
            self.actions.push(LevelAction::Despawn(name));
        }
    }

    fn set_state(&mut self, name: Name, child: Name, state: Name) {
        let Some(states) = self.objects.get_mut(&name) else {
            return;
        };
        if states.insert(child, state) == Some(state) {
            return;
        }
        self.pending.push(LevelEvent::StateChanged {
            object: name,
            child,
            state,
        });
        self.actions.push(LevelAction::SetState {
            object: name,
            child,
            state,
        });
    }

    /// The state of the encounter, object or script `name`, or that it is switched off; 0 for
    /// one that has none.
    fn state(&self, name: Name) -> Name {
        let object = || self.objects.get(&name)?.get(&WHOLE);
        let view = &self.view;
        view.encounters
            .get(&name)
            .or_else(object)
            .or_else(|| view.scripts.get(&name))
            .copied()
            .unwrap_or(if self.is_on(name) { 0 } else { SWITCHED_OFF })
    }

    /// Whether the entity `name` of the level is on.
    fn is_on(&self, name: Name) -> bool {
        let switched = self.view.switched.get(&name).copied();
        switched.unwrap_or(!self.view.off.contains(&name))
    }

    /// The next random number (`SplitMix64`).
    fn random(&mut self) -> u32 {
        const STEP: u64 = 0x9E37_79B9_7F4A_7C15;
        const MIX: [(u32, u64); 2] = [(30, 0xBF58_476D_1CE4_E5B9), (27, 0x94D0_49BB_1331_11EB)];
        const LAST_SHIFT: u32 = 31;
        const HIGH_HALF: u32 = 32;
        self.seed = self.seed.wrapping_add(STEP);
        let mixed = MIX.iter().fold(self.seed, |mixed, (shift, factor)| {
            (mixed ^ (mixed >> shift)).wrapping_mul(*factor)
        });
        #[allow(clippy::cast_possible_truncation, reason = "the high half")]
        let high = ((mixed ^ (mixed >> LAST_SHIFT)) >> HIGH_HALF) as u32;
        high
    }

    fn in_volume(&mut self, name: Name) -> u32 {
        u32::try_from(self.standing(name).len()).unwrap_or(u32::MAX)
    }

    /// The participants that stand in the volume `name`; nobody while it is off.
    fn standing(&self, name: Name) -> BTreeSet<u32> {
        if !self.is_on(name) {
            return BTreeSet::new();
        }
        self.view.volumes.get(&name).cloned().unwrap_or_default()
    }
}

/// `memcmp`: how the bytes at the first two arguments compare.
fn compare(
    machine: &mut Machine<'_, LevelHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let [left, right, length, ..] = arguments.integers;
    let (left, right) = (left.memory()?, right.memory()?);
    for at in 0..i64::from(number(length)?) {
        let one = number(machine.read(left.at(at), BYTE)?)?;
        let other = number(machine.read(right.at(at), BYTE)?)?;
        match one.cmp(&other) {
            Ordering::Less => return Ok(Returned::integer(bits(u32::MAX))),
            Ordering::Equal => {}
            Ordering::Greater => return Ok(Returned::integer(bits(1))),
        }
    }
    Ok(Returned::integer(bits(0)))
}

/// The slice of the spawn parameters `value`; `None` when they name none.
fn slice_of(
    machine: &mut Machine<'_, LevelHost>,
    value: Value,
) -> Result<Option<SliceId>, MachineError> {
    if value == Value::Bits(0) {
        return Ok(None);
    }
    let at = value.memory()?.at(SPAWN_SLICE);
    let mut slice = SliceId::default();
    for (step, byte) in slice.iter_mut().enumerate() {
        let read = number(machine.read(at.at(offset_of(step)), BYTE)?)?;
        *byte = u8::try_from(read).unwrap_or_default();
    }
    Ok((slice != SliceId::default()).then_some(slice))
}

/// Gives entry `slot` of the context, called with `arguments`, its meaning.
fn context_entry(
    machine: &mut Machine<'_, LevelHost>,
    slot: i64,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let [_, first, second, third, ..] = arguments.integers;
    let nothing = Returned::integer(Value::Bits(0));
    Ok(match slot {
        entry::SCRIPT_OF_CONTEXT => {
            let instance = machine
                .host
                .instance
                .ok_or(MachineError::NoCall(Target::Slot {
                    table: object(CONTEXT_FUNCTIONS),
                    slot,
                }))?;
            Returned::integer(Value::Address(instance))
        }
        entry::SPAWN => {
            let name = name_of(machine, first)?;
            let slice = slice_of(machine, second)?;
            machine.host.spawn(name, slice);
            nothing
        }
        entry::DESPAWN => {
            let name = name_of(machine, first)?;
            machine.host.despawn(name);
            nothing
        }
        entry::IS_SPAWNED => {
            let name = name_of(machine, first)?;
            flag(machine.host.objects.contains_key(&name))
        }
        entry::SET_WHOLE_STATE => {
            let name = name_of(machine, first)?;
            let state = name_of(machine, second)?;
            machine.host.set_state(name, WHOLE, state);
            nothing
        }
        entry::SET_STATE => {
            let name = name_of(machine, first)?;
            let child = name_of(machine, second)?;
            let state = name_of(machine, third)?;
            machine.host.set_state(name, child, state);
            nothing
        }
        entry::SET_USABLE => {
            let object = name_of(machine, first)?;
            let on = is_set(second)?;
            let usable = LevelAction::SetUsable { object, on };
            machine.host.actions.push(usable);
            nothing
        }
        entry::TURN => {
            let name = name_of(machine, first)?;
            let seconds = float(arguments.floats[3])?;
            machine.host.turning.insert(name, seconds);
            nothing
        }
        entry::IS_TURNING => {
            let name = name_of(machine, first)?;
            flag(machine.host.turning.contains_key(&name))
        }
        entry::STATE => {
            let name = name_of(machine, second)?;
            let state = machine.host.state(name);
            write_name(machine, first.memory()?, state)?;
            Returned::integer(first)
        }
        entry::SWITCH => {
            let name = name_of(machine, first)?;
            let on = match number(machine.read(second.memory()?, DWORD)?)? {
                SWITCH_ON => true,
                SWITCH_OFF => false,
                _ => return Ok(nothing),
            };
            machine.host.view.switched.insert(name, on);
            let switch = LevelAction::Switch { object: name, on };
            machine.host.actions.push(switch);
            nothing
        }
        entry::ANY_IN_VOLUME => {
            let name = name_of(machine, first)?;
            flag(machine.host.in_volume(name) > 0)
        }
        entry::COUNT_IN_VOLUME => {
            let name = name_of(machine, first)?;
            Returned::integer(bits(machine.host.in_volume(name)))
        }
        entry::START_TIMER => {
            let name = name_of(machine, first)?;
            let seconds = float(arguments.floats[2])?;
            machine.host.timers.insert(name, seconds);
            nothing
        }
        entry::STOP_TIMER => {
            let name = name_of(machine, first)?;
            machine.host.timers.remove(&name);
            nothing
        }
        entry::TIMER_RUNS => {
            let name = name_of(machine, first)?;
            flag(machine.host.timers.contains_key(&name))
        }
        entry::PARTICIPANT_COUNT => {
            let count = machine.host.view.participants.len();
            Returned::integer(Value::Bits(count as u128))
        }
        entry::SET_FLAG => {
            let held = (number(first)?, number(second)?);
            if is_set(third)? {
                machine.host.flags.insert(held);
            } else {
                machine.host.flags.remove(&held);
            }
            nothing
        }
        entry::HAS_STATUS => {
            let (participant, status) = (number(first)?, number(second)?);
            let participants = &machine.host.view.participants;
            flag(
                participants
                    .get(participant as usize)
                    .is_some_and(|held| held.statuses.iter().any(|own| *own as u32 == status)),
            )
        }
        entry::CHARACTER_OF => {
            let participants = &machine.host.view.participants;
            let character = participants
                .get(number(second)? as usize)
                .map_or(0, |held| held.character);
            let out = first.memory()?;
            machine.write(out, QWORD, Value::Bits(u128::from(character)))?;
            let length = if character == 0 { 0 } else { QWORD };
            machine.write(out.at(TEXT_LENGTH), QWORD, bits(length))?;
            machine.write(out.at(TEXT_CAPACITY), QWORD, bits(TEXT_IN_PLACE))?;
            Returned::integer(first)
        }
        entry::PARTICIPANT_OF => {
            let text = first.memory()?;
            let length = number(machine.read(text.at(TEXT_LENGTH), QWORD)?)?;
            let character = machine.read(text, QWORD)?;
            let participants = &machine.host.view.participants;
            let found = participants.iter().position(|held| {
                length == QWORD && character == Value::Bits(u128::from(held.character))
            });
            Returned::integer(bits(
                found.map_or(NOBODY, |index| u32::try_from(index).unwrap_or(NOBODY)),
            ))
        }
        entry::EFFECTS_OF => {
            let out = first.memory()?;
            for field in LIST_FIELDS {
                machine.write(out.at(field), QWORD, Value::Bits(0))?;
            }
            Returned::integer(first)
        }
        entry::OWN_NAME => {
            let own = machine.host.own;
            write_name(machine, first.memory()?, own)?;
            Returned::integer(first)
        }
        entry::MUTATION => {
            let mutation = machine.host.view.mutation.unwrap_or_default();
            write_name(machine, first.memory()?, mutation)?;
            Returned::integer(first)
        }
        entry::IS_MUTATED => flag(machine.host.view.mutation.is_some()),
        entry::IS_DAILY => flag(machine.host.view.daily),
        entry::RANDOM => Returned::integer(bits(machine.host.random())),
        entry::FRAME_SECONDS => Returned {
            float: bits(machine.host.frame_s.to_bits()),
            ..nothing
        },
        entry::STATE_DONE => {
            machine.host.state_done = true;
            nothing
        }
        entry::OBJECT_INSTANCE_ID => nothing,
        unknown => {
            machine.host.unknown.insert(unknown);
            nothing
        }
    })
}

impl Host for LevelHost {
    fn read(
        machine: &mut Machine<'_, Self>,
        read: ObjectId,
        offset: i64,
        size: u32,
    ) -> Result<Value, MachineError> {
        match read {
            CONTEXT if offset == 0 => Ok(Value::Address(object(CONTEXT_FUNCTIONS))),
            CONTEXT_FUNCTIONS if CONTEXT_OWN_ENTRIES.contains(&offset) => {
                machine.read(program(CONTEXT_TABLE).at(offset), size)
            }
            CONTEXT_FUNCTIONS => Ok(Value::Code(Code::Function(offset.unsigned_abs()))),
            _ => Err(MachineError::NoField {
                object: read,
                offset,
            }),
        }
    }

    fn write(
        _: &mut Machine<'_, Self>,
        object: ObjectId,
        offset: i64,
        _: u32,
        _: Value,
    ) -> Result<(), MachineError> {
        Err(MachineError::NoField { object, offset })
    }

    fn call(
        machine: &mut Machine<'_, Self>,
        target: Target,
        arguments: &Arguments,
    ) -> Result<Returned, MachineError> {
        if let Some(answer) = step_classes::answer(machine, target, arguments) {
            return answer;
        }
        match target {
            Target::Slot { table, slot } if table == object(CONTEXT_FUNCTIONS) => {
                let code = machine.code_at(table.at(slot))?;
                machine.call(Target::Code(code), arguments)
            }
            Target::Code(Code::Function(entry)) if entry < CONTEXT_ENTRIES_END => {
                context_entry(machine, i64::try_from(entry).unwrap_or(i64::MAX), arguments)
            }
            Target::Code(Code::Import(name)) if Some(name) == machine.host.compare => {
                compare(machine, arguments)
            }
            Target::Code(Code::Import(name)) if Some(name) == machine.host.random_device => {
                Ok(Returned::integer(bits(machine.host.random())))
            }
            // A setting that no server changes has its default value.
            Target::Code(Code::Function(READ_SETTING)) => {
                let setting = arguments.integers[0].address()?;
                let value = machine.read(setting.at(SETTING_DEFAULT), BYTE)?;
                machine.write(setting.at(SETTING_VALUE), BYTE, value)?;
                machine.write(setting.at(SETTING_READ), BYTE, bits(1))?;
                Ok(Returned::integer(value))
            }
            _ => Err(MachineError::NoCall(target)),
        }
    }
}

/// A level script that runs.
#[derive(Clone)]
pub struct LevelRunner<'s> {
    machine: Machine<'s, LevelHost>,
    instance: Address,
    /// The name of each state by its number.
    states: BTreeMap<u32, Name>,
    /// Who stood in each volume at the last step.
    stood: BTreeMap<Name, BTreeSet<u32>>,
}

/// The names of the states of `instance`'s template, by number.
fn state_names(
    machine: &mut Machine<'_, LevelHost>,
    instance: Address,
) -> Result<BTreeMap<u32, Name>, MachineError> {
    let template = machine
        .read(instance.at(INSTANCE_TEMPLATE), QWORD)?
        .memory()?;
    let list = template.at(TEMPLATE_STATES);
    let mut names = BTreeMap::new();
    let mut entry = machine.read(list, QWORD)?.memory()?;
    while entry != list && names.len() < MOST_STATES {
        let name = number(machine.read(entry.at(STATE_CRC), DWORD)?)?;
        names.insert(number(machine.read(entry.at(STATE_INDEX), DWORD)?)?, name);
        entry = machine.read(entry, QWORD)?.memory()?;
    }
    Ok(names)
}

impl<'s> LevelRunner<'s> {
    /// A run of `module` of `scripts` on the level's entity `own`, with the lists the slice of
    /// `level` gives it ([`SCRIPT_LISTS`]); `seed` starts its random numbers.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the module does not build.
    pub fn new(
        scripts: &'s LevelScripts,
        module: &LevelModule,
        own: &str,
        level: &GateLevel,
        seed: u64,
    ) -> Result<Self, MachineError> {
        let import = |name: &str| {
            let texts = &scripts.program.texts;
            let text = texts.iter().position(|text| text.ends_with(name))?;
            TextId::try_from(text).ok()
        };
        let host = LevelHost {
            own: lowercase_crc32(own),
            seed,
            random_device: import(RANDOM_DEVICE),
            compare: import(MEMORY_COMPARE),
            ..LevelHost::default()
        };
        let mut machine = Machine::new(&scripts.program, host)?;
        let made = program(module.object);
        machine.run(module.initializer, &Arguments::integers(&[]))?;
        let table = machine.read(made, QWORD)?.address()?;
        machine.call(
            Target::Slot {
                table,
                slot: BUILD_TEMPLATE,
            },
            &Arguments::integers(&[Value::Address(made)]),
        )?;
        let template = machine.read(made.at(MODULE_TEMPLATE), QWORD)?;
        let context = object(CONTEXT);
        let instance = instance_of(
            &mut machine,
            template,
            bits(module.name),
            context,
            Value::Bits(0),
        )?;
        machine.host.instance = Some(instance);
        let mut runner = Self {
            states: state_names(&mut machine, instance)?,
            machine,
            instance,
            stood: BTreeMap::new(),
        };
        for list in SCRIPT_LISTS {
            if lowercase_crc32(list.script) != module.name {
                continue;
            }
            match list.kind {
                ListKind::Names => {
                    if let Some(names) = level.script_names.get(list.field) {
                        runner.fill_list(list.place, TEXT_BYTES, names, |runner, at, name| {
                            runner.write_text(at, name)
                        })?;
                    }
                }
                ListKind::Slices => {
                    if let Some(slices) = level.script_slices.get(list.field) {
                        runner.fill_list(list.place, SLICE_BYTES, slices, |runner, at, gate| {
                            runner.write_slice(at, &gate.asset)
                        })?;
                    }
                }
            }
        }
        Ok(runner)
    }

    /// Puts `items` of `size` bytes each in the list at `place` of the script's data.
    fn fill_list<T>(
        &mut self,
        place: i64,
        size: usize,
        items: &[T],
        write: impl Fn(&mut Self, Address, &T) -> Result<(), MachineError>,
    ) -> Result<(), MachineError> {
        let data = self
            .machine
            .read(self.instance.at(INSTANCE_DATA), QWORD)?
            .address()?;
        let list = self.machine.allocate();
        for (index, item) in items.iter().enumerate() {
            write(self, list.at(offset_of(index * size)), item)?;
        }
        let end = Value::Address(list.at(offset_of(items.len() * size)));
        for (field, value) in LIST_FIELDS
            .into_iter()
            .zip([Value::Address(list), end, end])
        {
            self.machine.write(data.at(place + field), QWORD, value)?;
        }
        Ok(())
    }

    /// Writes `bytes` at `at`.
    fn write_bytes(
        &mut self,
        at: Address,
        bytes: impl IntoIterator<Item = u8>,
    ) -> Result<(), MachineError> {
        for (step, byte) in bytes.into_iter().enumerate() {
            let to = at.at(offset_of(step));
            self.machine.write(to, BYTE, bits(u32::from(byte)))?;
        }
        Ok(())
    }

    /// Writes the text object of `text` at `at`.
    fn write_text(&mut self, at: Address, text: &str) -> Result<(), MachineError> {
        let length = u32::try_from(text.len()).unwrap_or(u32::MAX);
        let bytes = if length > TEXT_IN_PLACE {
            let bytes = self.machine.allocate();
            self.machine.write(at, QWORD, Value::Address(bytes))?;
            bytes
        } else {
            at
        };
        self.write_bytes(bytes, text.bytes().chain([0]))?;
        self.machine
            .write(at.at(TEXT_LENGTH), QWORD, bits(length))?;
        let capacity = bits(length.max(TEXT_IN_PLACE));
        self.machine.write(at.at(TEXT_CAPACITY), QWORD, capacity)
    }

    /// Writes the reference to `slice` at `at`.
    fn write_slice(&mut self, at: Address, slice: &SliceId) -> Result<(), MachineError> {
        self.write_bytes(
            at,
            slice.iter().copied().chain([0; SLICE_BYTES - ASSET_ID_LEN]),
        )?;
        self.write_text(at.at(SLICE_PATH), &String::new())
    }

    /// Runs `seconds` of the script with what happened, `events`, in the level as `view` shows
    /// it. Gives what the script did, in order; an object that comes in this step comes in the
    /// state its handler gave it (Observed: a gate whose `OnSpawnReady` handler sets a state is
    /// never seen in another).
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the script asks for something the machine does not have.
    pub fn step(
        &mut self,
        view: LevelView,
        events: &[LevelEvent],
        seconds: f32,
    ) -> Result<Vec<LevelAction>, MachineError> {
        let before = std::mem::replace(&mut self.machine.host.view, view);
        self.machine.host.frame_s = seconds;
        update(&mut self.machine, self.instance, seconds)?;
        self.people_events(&before)?;
        for event in events {
            self.happened(*event)?;
        }
        self.timers(seconds)?;
        if std::mem::take(&mut self.machine.host.state_done) {
            self.next_state()?;
        }
        self.own_events()?;
        let host = &mut self.machine.host;
        let fresh = std::mem::take(&mut host.spawned);
        let mut actions = std::mem::take(&mut host.actions);
        actions.retain(|action| {
            !matches!(action, LevelAction::SetState { object, child: WHOLE, .. }
                if fresh.iter().any(|(name, _)| name == object))
        });
        let spawns = fresh.iter().filter_map(|(object, slice)| {
            let state = *host.objects.get(object)?.get(&WHOLE)?;
            Some(LevelAction::Spawn {
                object: *object,
                state,
                slice: *slice,
            })
        });
        // The despawns of the step come first: an object that goes and comes again stands.
        let (gone, rest): (Vec<_>, Vec<_>) = actions
            .into_iter()
            .partition(|action| matches!(action, LevelAction::Despawn(_)));
        Ok(gone.into_iter().chain(spawns).chain(rest).collect())
    }

    /// The number and the name of the state that runs; `None` before the first step.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the script's instance cannot be read.
    pub fn state(&mut self) -> Result<Option<(u32, Name)>, MachineError> {
        let now = self.state_number()?;
        Ok(self.states.get(&now).map(|name| (now, *name)))
    }

    /// The entries the script called that have no meaning here.
    pub fn unknown_entries(&self) -> &BTreeSet<i64> {
        &self.machine.host.unknown
    }

    /// The events of the people: who came into or left a volume, and whose status changed.
    fn people_events(&mut self, before: &LevelView) -> Result<(), MachineError> {
        let view = self.machine.host.view.clone();
        let volumes: BTreeSet<Name> = before
            .volumes
            .keys()
            .chain(view.volumes.keys())
            .copied()
            .collect();
        for volume in volumes {
            let is = &self.machine.host.standing(volume);
            let stood = self.stood.insert(volume, is.clone());
            let was = &stood.unwrap_or_default();
            for participant in was.difference(is) {
                self.volume_event(event_name::VOLUME_EXITED, volume, *participant)?;
            }
            for participant in is.difference(was) {
                self.volume_event(event_name::VOLUME_ENTERED, volume, *participant)?;
            }
        }
        for (index, now) in view.participants.iter().enumerate() {
            let was = before
                .participants
                .get(index)
                .filter(|was| was.character == now.character)
                .map_or(&BTreeSet::new(), |was| &was.statuses)
                .clone();
            let participant = u32::try_from(index).unwrap_or(NOBODY);
            for status in was.symmetric_difference(&now.statuses) {
                let on = now.statuses.contains(status);
                self.send(
                    event_name::PARTICIPANT_STATUS,
                    &[
                        (EVENT_STATUS_PARTICIPANT, participant),
                        (EVENT_STATUS, *status as u32),
                        (EVENT_STATUS_ON, u32::from(on)),
                    ],
                )?;
            }
        }
        Ok(())
    }

    fn volume_event(
        &mut self,
        name: Name,
        volume: Name,
        participant: u32,
    ) -> Result<(), MachineError> {
        self.send(
            name,
            &[
                (EVENT_SECOND + NAME_CRC, volume),
                (EVENT_VOLUME_PARTICIPANT, participant),
                (EVENT_VOLUME_IS_PARTICIPANT, 1),
            ],
        )
    }

    /// Takes `event` into what the script reads, and gives it to its handler.
    fn happened(&mut self, event: LevelEvent) -> Result<(), MachineError> {
        const OBJECT: i64 = EVENT_OBJECT + NAME_CRC;
        match event {
            LevelEvent::StateChanged {
                object,
                child,
                state,
            } => {
                let Some(states) = self.machine.host.objects.get_mut(&object) else {
                    return Ok(());
                };
                states.insert(child, state);
                self.send(
                    event_name::ENTITY_STATE_CHANGED,
                    &[
                        (OBJECT, object),
                        (EVENT_SECOND + NAME_CRC, child),
                        (EVENT_THIRD + NAME_CRC, state),
                    ],
                )
            }
            LevelEvent::Interact {
                object,
                participant,
            } => self.send(
                event_name::INTERACT,
                &[(OBJECT, object), (EVENT_INTERACT_PARTICIPANT, participant)],
            ),
            LevelEvent::InteractEnd {
                object,
                participant,
            } => self.send(
                event_name::INTERACT_END,
                &[(OBJECT, object), (EVENT_INTERACT_PARTICIPANT, participant)],
            ),
            LevelEvent::EncounterComplete(encounter) => {
                self.send(event_name::ENCOUNTER_COMPLETE, &[(OBJECT, encounter)])
            }
            LevelEvent::BossSpawned(encounter) => {
                self.send(event_name::BOSS_SPAWNED, &[(OBJECT, encounter)])
            }
            LevelEvent::WaveStart { encounter, wave } => self.send(
                event_name::WAVE_START,
                &[(OBJECT, encounter), (EVENT_WAVE, wave)],
            ),
            LevelEvent::Killed(object) => self.send(event_name::SPAWN_KILLED, &[(OBJECT, object)]),
            LevelEvent::Destroyed(object) => {
                self.machine.host.objects.remove(&object);
                self.send(event_name::SPAWN_DESTROYED, &[(OBJECT, object)])
            }
            LevelEvent::StageStart { encounter, stage } => self.send(
                event_name::STAGE_START,
                &[(OBJECT, encounter), (EVENT_SECOND + NAME_CRC, stage)],
            ),
        }
    }

    /// Runs the timers `seconds` on; each that ends sends its event. What turns, turns on.
    fn timers(&mut self, seconds: f32) -> Result<(), MachineError> {
        self.machine.host.turning.retain(|_, left| {
            *left -= seconds;
            *left > 0.0
        });
        let mut done = Vec::new();
        self.machine.host.timers.retain(|name, left| {
            *left -= seconds;
            let runs = *left > 0.0;
            if !runs {
                done.push(*name);
            }
            runs
        });
        for name in done {
            self.send(
                event_name::TIMER_COMPLETE,
                &[(EVENT_OBJECT + NAME_CRC, name)],
            )?;
        }
        Ok(())
    }

    /// The events of what the script itself did: an object it spawned stands, a state it set
    /// changed. A handler can do more of both; the rounds end at [`EVENT_ROUNDS`].
    fn own_events(&mut self) -> Result<(), MachineError> {
        let mut ready = 0;
        for _ in 0..EVENT_ROUNDS {
            let host = &mut self.machine.host;
            let changed = std::mem::take(&mut host.pending);
            let spawned: Vec<Name> = host
                .spawned
                .iter()
                .skip(ready)
                .map(|(name, _)| *name)
                .collect();
            if changed.is_empty() && spawned.is_empty() {
                return Ok(());
            }
            ready += spawned.len();
            for name in spawned {
                self.send(event_name::SPAWN_READY, &[(EVENT_OBJECT + NAME_CRC, name)])?;
            }
            for event in changed {
                self.happened(event)?;
            }
        }
        Ok(())
    }

    /// The number of the state that runs.
    fn state_number(&mut self) -> Result<u32, MachineError> {
        let number_of = Target::Slot {
            table: program(CONTEXT_TABLE),
            slot: entry::STATE_NUMBER,
        };
        let context = Value::Address(object(CONTEXT));
        let now = self
            .machine
            .call(number_of, &Arguments::integers(&[context]))?;
        number(now.integer)
    }

    /// The state after the one that ended starts (**Inferred**: the states lie in the order of
    /// the run's tasks, and the script itself never names the next one).
    fn next_state(&mut self) -> Result<(), MachineError> {
        let next = self.state_number()?.wrapping_add(1);
        let context = Value::Address(object(CONTEXT));
        let go = Target::Slot {
            table: program(CONTEXT_TABLE),
            slot: entry::GO_TO_STATE,
        };
        self.machine.call(
            go,
            &Arguments::integers(&[context, bits(next), Value::Bits(0)]),
        )?;
        Ok(())
    }

    /// Gives the event `name` with `fields` (offset, value) to its handler.
    fn send(&mut self, name: Name, fields: &[(i64, u32)]) -> Result<(), MachineError> {
        let event = self.machine.allocate();
        #[allow(clippy::cast_sign_loss, reason = "both sizes are positive")]
        for at in (0..EVENT_BYTES).step_by(QWORD as usize) {
            self.machine.write(event.at(at), QWORD, Value::Bits(0))?;
        }
        write_name(&mut self.machine, event.at(EVENT_NAME), name)?;
        for part in [EVENT_OBJECT, EVENT_SECOND, EVENT_THIRD] {
            write_name(&mut self.machine, event.at(part), 0)?;
        }
        for (offset, value) in fields {
            self.machine.write(event.at(*offset), DWORD, bits(*value))?;
        }
        self.machine.run(
            HANDLE_EVENT,
            &Arguments::integers(&[Value::Address(self.instance), Value::Address(event)]),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use nw_content::player_script::PlayerScript;

    use super::*;

    const DOOR: Name = 0xD00D;
    const TRIGGER: Name = 0x7216;
    const PLATE: Name = 0x91A7E;
    const PIECE: Name = 0x91EC;
    const OWN: Name = 0x0ABC;
    const COMPLETE: Name = 0xC0C0;
    const SEED: u64 = 1;
    const TURN_S: f32 = 0.5;

    /// Entry `slot` of the context with `arguments` (after the context) and `floats`.
    fn call(
        machine: &mut Machine<'_, LevelHost>,
        slot: i64,
        [first, second, third]: [Value; 3],
        floats: [f32; 4],
    ) -> Returned {
        let context = Value::Address(object(CONTEXT));
        let arguments = Arguments {
            floats: floats.map(|value| bits(value.to_bits())),
            ..Arguments::integers(&[context, first, second, third])
        };
        context_entry(machine, slot, &arguments).expect("the entry")
    }

    const NONE: Value = Value::Bits(0);
    const STILL: [f32; 4] = [0.0; 4];

    /// A name object of `name`.
    fn name(machine: &mut Machine<'_, LevelHost>, name: Name) -> Value {
        let at = machine.allocate();
        write_name(machine, at, name).expect("a name");
        Value::Address(at)
    }

    /// The state of `object` as the script reads it.
    fn state_of(machine: &mut Machine<'_, LevelHost>, object: Name) -> Name {
        let out = Value::Address(machine.allocate());
        let object = name(machine, object);
        call(machine, entry::STATE, [out, object, NONE], STILL);
        name_of(machine, out).expect("a name")
    }

    /// Runs `test` on a machine without a script whose host sees `view`.
    fn with_view(view: LevelView, test: impl FnOnce(&mut Machine<'_, LevelHost>)) {
        let script = PlayerScript::default();
        let host = LevelHost {
            view,
            own: OWN,
            seed: SEED,
            ..LevelHost::default()
        };
        test(&mut Machine::new(&script, host).expect("a machine"));
    }

    #[test]
    fn a_spawned_object_has_its_first_state_until_the_script_sets_another() {
        let view = LevelView {
            first_states: BTreeMap::from([(PLATE, LOCKED)]),
            ..LevelView::default()
        };
        with_view(view, |machine| {
            assert_eq!(state_of(machine, DOOR), 0, "it does not stand");
            for object in [DOOR, PLATE] {
                let object = name(machine, object);
                call(machine, entry::SPAWN, [object, NONE, NONE], STILL);
            }
            assert_eq!(state_of(machine, DOOR), HEALTHY);
            assert_eq!(state_of(machine, PLATE), LOCKED);
            let (door, open) = (name(machine, DOOR), name(machine, DEPLETED));
            call(machine, entry::SET_WHOLE_STATE, [door, open, NONE], STILL);
            assert_eq!(state_of(machine, DOOR), DEPLETED);
            call(machine, entry::DESPAWN, [door, NONE, NONE], STILL);
            assert_eq!(state_of(machine, DOOR), 0);
            assert_eq!(
                machine.host.actions.last(),
                Some(&LevelAction::Despawn(DOOR))
            );
        });
    }

    #[test]
    fn a_script_reads_the_states_of_the_scripts_under_it_and_what_is_switched_off() {
        let view = LevelView {
            scripts: BTreeMap::from([(PIECE, COMPLETE)]),
            volumes: BTreeMap::from([(TRIGGER, BTreeSet::from([0, 1]))]),
            off: BTreeSet::from([TRIGGER]),
            ..LevelView::default()
        };
        with_view(view, |machine| {
            assert_eq!(state_of(machine, PIECE), COMPLETE);
            assert_eq!(
                state_of(machine, TRIGGER),
                lowercase_crc32("Entity_Disabled")
            );
            let trigger = name(machine, TRIGGER);
            let count = |machine: &mut Machine<'_, LevelHost>| {
                call(
                    machine,
                    entry::COUNT_IN_VOLUME,
                    [trigger, NONE, NONE],
                    STILL,
                )
                .integer
            };
            assert_eq!(count(machine), bits(0), "a volume that is off holds nobody");
            let word = machine.allocate();
            for (value, on, held) in [(SWITCH_ON, true, 2), (SWITCH_OFF, false, 0)] {
                machine.write(word, DWORD, bits(value)).expect("a word");
                let order = [trigger, Value::Address(word), NONE];
                call(machine, entry::SWITCH, order, STILL);
                assert_eq!(count(machine), bits(held));
                let switch = LevelAction::Switch {
                    object: TRIGGER,
                    on,
                };
                assert_eq!(machine.host.actions.last(), Some(&switch));
            }
        });
    }

    #[test]
    fn a_script_knows_its_own_entity_turns_it_and_closes_it_to_the_players() {
        with_view(LevelView::default(), |machine| {
            let own = Value::Address(machine.allocate());
            call(machine, entry::OWN_NAME, [own, NONE, NONE], STILL);
            assert_eq!(name_of(machine, own), Ok(OWN));
            let turning = |machine: &mut Machine<'_, LevelHost>| {
                call(machine, entry::IS_TURNING, [own, NONE, NONE], STILL).integer
            };
            assert_eq!(turning(machine), bits(0));
            call(
                machine,
                entry::TURN,
                [own, NONE, NONE],
                [0.0, 0.0, 1.0, TURN_S],
            );
            assert_eq!(turning(machine), bits(1));
            // The low byte alone is the `bool`.
            for (value, on) in [(0xebc7_9401, true), (0xebc7_9400, false)] {
                call(machine, entry::SET_USABLE, [own, bits(value), NONE], STILL);
                let usable = LevelAction::SetUsable { object: OWN, on };
                assert_eq!(machine.host.actions.last(), Some(&usable));
            }
        });
    }

    #[test]
    fn an_entry_without_a_meaning_is_noted() {
        const UNKNOWN: i64 = 0xFF0;
        with_view(LevelView::default(), |machine| {
            assert_eq!(call(machine, UNKNOWN, [NONE; 3], STILL).integer, NONE);
            assert!(machine.host.unknown.contains(&UNKNOWN));
        });
    }
}
