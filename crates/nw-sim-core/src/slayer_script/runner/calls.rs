// SPDX-License-Identifier: AGPL-3.0-or-later
//! Every call the player's script can make of the server ([`calls_of`]), and whether the server
//! answers them ([`check`]). A player whose script makes one with no answer stands still, so
//! the table's maker refuses such a table, and the sim refuses to start on one.
//!
//! The script is run, not read: each of its states and sequences starts on a player, and each
//! function the client's code comes to runs through all its blocks ([`Cover`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use nw_content::player_script::{HostCall, PlayerScript};
use nw_messages::client_input::{Bit8, GATHER_KIND, InputPosition, InteractionRequest};
use nw_messages::client_keys::{ClientControls, InputDevice};
use nw_messages::paperdoll::SlotBits;
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{BUILDER_IDLE, InputRecord};

use super::{PlayerRunner, RunnerFacts, RunnerTemplate};
use crate::slayer_script::MachineError;
use crate::slayer_script::buses::{Interaction, PlayerBuses};
use crate::slayer_script::components::{
    GatheringWork, Gauge, PlayerCooldowns, PlayerHit, PlayerState, PlayerVitals, SpellPlace,
};
use crate::slayer_script::items::{AmmoType, ItemFacts, ItemUse};
use crate::slayer_script::machine::{Arguments, Cover, Target};
use crate::slayer_script::player::{CONTROL_FREE, PlayerBody, PlayerGear, WornItem};
use crate::slayer_script::value::{Code, QWORD, Value};

/// The entity the player interacts with, and the id of the player.
const ENTITY: u64 = 1;
/// The seconds of a record, as the client sends them.
const FRAME_S: f32 = 1.0 / 30.0;
const ORIGIN: InputPosition = InputPosition {
    x: 0.0,
    y: 0.0,
    z_raw: 0,
};
const FULL: Gauge = Gauge {
    now: 100.0,
    most: 100.0,
};
/// The room for the calls inside calls of a function that runs through all its blocks.
const STACK_BYTES: usize = 1 << 30;
/// How many states and sequences run at one time, and how long the whole run may take.
const THREADS: usize = 4;
const MOST_TIME: Duration = Duration::from_mins(5);

/// Functions that a forced path alone comes to, or alone makes a call without an answer in: no
/// player's script does.
const NOT_REACHED: [(u64, &str); 9] = [
    (
        0x1_4483_fd40,
        "the ctx's entry 0x1140 asks it by its 4th argument, which every caller leaves 0",
    ),
    (
        0x1_4483_fd50,
        "the ctx's entry 0x1140 asks it by its 2nd or 4th argument, which every caller leaves 0",
    ),
    (
        0x1_467e_b890,
        "the ctx's entry 0xfb8 walks a list that only the client's paperdoll notices fill",
    ),
    (
        0x1_4100_a430,
        "the search for a component a reference (FUN_1417db510) did not find yet; the host makes \
         each reference with its component",
    ),
    (
        0x1_417d_b510,
        "the same search, on the path where there is no list of components to look in",
    ),
    (
        0x1_448a_17d0,
        "the push asks it only while the client has no camera shakes, which the template gives",
    ),
    (
        0x1_4252_9330,
        "the ctx's entry 0x13e8 asks it for the structure the player places, and the server's \
         script has no placement",
    ),
    (0x1_4087_df00, "the text of a system error of the runtime"),
    (0x1_47c1_4250, "the runtime's check of a call's target"),
];

/// Why a script cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum CallsError {
    /// The player of the script cannot be made.
    #[error("the player of the script: {0}")]
    Player(#[from] MachineError),
    /// The server has no answer to some calls.
    #[error("the server has no answer to {} calls of the player's script: {}", .0.len(), .0.join(", "))]
    Unanswered(Vec<String>),
    /// The script reads settings of the client the server does not name.
    #[error("the server names no setting of the client at {}", .0.iter().map(|at| format!("{at:#x}")).collect::<Vec<_>>().join(", "))]
    Settings(Vec<i64>),
    /// The time was over first.
    #[error("the script did not run through in {MOST_TIME:?}; not started: {}", .0.join(", "))]
    Late(Vec<String>),
}

/// A player that stands on flat ground at height 0.
pub(in crate::slayer_script) const STANDING: PlayerBody = PlayerBody {
    state_number: 1,
    time_anchor_us: 1_000_000,
    time_offset_ms: 0,
    place: [0.0, 0.0, 0.0],
    data_bits: 0,
    more_data_bits: 0,
    extra_network_data: 0,
    water_depth: 0,
    ground_distance_m: 0.0,
    ground_normal: [0.0, 0.0, 1.0],
    on_character: false,
    velocity: [0.0, 0.0, 0.0],
    output_velocity: [0.0, 0.0, 0.0],
    moved_velocity: [0.0, 0.0, 0.0],
    terrain_height_m: Some(0.0),
    yaw: 0.0,
};

/// A state or a sequence of the script, by its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Start {
    State(u32),
    Sequence(u32),
}

impl Start {
    /// Starts it on the base layer of `runner` with the functions the client's own code
    /// starts them with: `FUN_14608c480` (instance, layer, state, again) and
    /// `FUN_14608d770` (instance, layer, sequence, blend, first frame).
    pub(super) fn on(self, runner: &mut PlayerRunner) -> Result<(), MachineError> {
        const START_STATE: u64 = 0x1_4608_c480;
        const START_SEQUENCE: u64 = 0x1_4608_d770;
        const BASE_LAYER: Value = Value::Bits(0);
        const AGAIN: Value = Value::Bits(1);
        /// The sequence's own blend.
        const OWN_BLEND: f32 = -1.0;
        const BLEND_ARGUMENT: usize = 3;
        let instance = Value::Address(runner.objects.instance);
        let number = |number: u32| Value::Bits(u128::from(number));
        let (function, arguments) = match self {
            Self::State(state) => (
                START_STATE,
                Arguments::integers(&[instance, BASE_LAYER, number(state), AGAIN]),
            ),
            Self::Sequence(sequence) => {
                let mut arguments = Arguments::integers(&[instance, BASE_LAYER, number(sequence)]);
                arguments.floats[BLEND_ARGUMENT] = Value::of_float(OWN_BLEND);
                arguments.stack = vec![Value::of_float(0.0)];
                (START_SEQUENCE, arguments)
            }
        };
        runner.machine.run(function, &arguments).map(drop)
    }

    /// Every state and sequence of the script of `runner`: the lists `+0xd0` and `+0x180` of
    /// its template.
    pub(super) fn all(runner: &mut PlayerRunner) -> Result<Vec<Self>, MachineError> {
        const TEMPLATE: i64 = 0x8;
        const STATES: i64 = 0xd0;
        const SEQUENCES: i64 = 0x180;
        let instance = runner.objects.instance;
        let machine = &mut runner.machine;
        let script = machine.read(instance.at(TEMPLATE), QWORD)?.address()?;
        let mut count = |field| {
            let start = machine.read(script.at(field), QWORD)?.address()?;
            let end = machine
                .read(script.at(field + i64::from(QWORD)), QWORD)?
                .address()?;
            let bytes = end.offset - start.offset;
            u32::try_from(bytes / i64::from(QWORD)).map_err(|_| MachineError::Offset(bytes))
        };
        let (states, sequences) = (count(STATES)?, count(SEQUENCES)?);
        Ok((0..states)
            .map(Self::State)
            .chain((0..sequences).map(Self::Sequence))
            .collect())
    }
}

/// The calls the script of `template` can make of the server, in order. `started` hears of each
/// state and sequence that starts: its name, its number from 1 and how many there are.
///
/// # Errors
///
/// Returns [`CallsError`] when the player of the script cannot be made, the time is over first,
/// the script reads a setting the server does not name, or the server has no answer to a call.
pub fn calls_of(
    template: &RunnerTemplate,
    started: &(dyn Fn(&str, usize, usize) + Sync),
) -> Result<Vec<HostCall>, CallsError> {
    let cover = Arc::new(Cover::new(Instant::now() + MOST_TIME));
    let gear = full_gear(template.machine.script());
    let mut first = template.player(ENTITY, &STANDING, &gear)?;
    let starts = Start::all(&mut first)?;
    // A step gives the body its place and its turn, which each start reads.
    first.step(&record(false), FRAME_S, facts(&gear, false))?;
    first.machine.share();
    let next = AtomicUsize::new(0);
    let run = || {
        while !cover.is_over() {
            let number = next.fetch_add(1, Ordering::Relaxed);
            let Some(start) = starts.get(number) else {
                break;
            };
            started(&format!("{start:?}"), number + 1, starts.len());
            let mut runner = first.clone();
            runner.machine.cover = Some(Arc::clone(&cover));
            // The cover keeps why a path stops.
            let _ = start.on(&mut runner);
            for busy in [false, true] {
                let _ = runner.step(&record(busy), FRAME_S, facts(&gear, busy));
            }
        }
    };
    thread::scope(|scope| {
        for _ in 0..THREADS {
            thread::Builder::new()
                .stack_size(STACK_BYTES)
                .spawn_scoped(scope, run)
                .expect("a thread");
        }
    });
    if cover.ended() {
        let left = starts.iter().skip(next.into_inner());
        return Err(CallsError::Late(
            left.map(|start| format!("{start:?}")).collect(),
        ));
    }
    let settings = cover.unnamed_settings();
    if !settings.is_empty() {
        return Err(CallsError::Settings(settings.into_iter().collect()));
    }
    let mut calls = cover.calls();
    calls.retain(|call, askers| {
        !matches!(call, HostCall::Function(address) if is_not_reached(address))
            && (askers.is_empty() || !askers.iter().all(is_not_reached))
    });
    let missing = without_answer(template, calls.keys())?;
    if !missing.is_empty() {
        let asked = missing.into_iter().map(|call| {
            let askers = calls[call].iter().map(|asker| format!("{asker:#x}"));
            format!("{call} (from {})", askers.collect::<Vec<_>>().join(" "))
        });
        return Err(CallsError::Unanswered(asked.collect()));
    }
    Ok(calls.into_keys().collect())
}

/// Whether the server of `template` answers each of `calls`.
///
/// # Errors
///
/// Returns [`CallsError::Unanswered`] with those it does not answer.
pub fn check(template: &RunnerTemplate, calls: &[HostCall]) -> Result<(), CallsError> {
    let missing = without_answer(template, calls)?;
    if missing.is_empty() {
        Ok(())
    } else {
        let missing = missing.into_iter().map(ToString::to_string);
        Err(CallsError::Unanswered(missing.collect()))
    }
}

/// Those of `calls` the server of `template` does not answer.
fn without_answer<'a>(
    template: &RunnerTemplate,
    calls: impl IntoIterator<Item = &'a HostCall>,
) -> Result<Vec<&'a HostCall>, CallsError> {
    let player = template.player(ENTITY, &STANDING, &PlayerGear::default())?;
    let texts = &player.machine.script().texts;
    let has_no_answer = |call: &&HostCall| {
        let code = match call {
            HostCall::Function(address) => Code::Function(*address),
            HostCall::Import(name) => {
                let text = texts.iter().position(|text| text == name);
                let Some(text) = text.and_then(|text| u32::try_from(text).ok()) else {
                    return true;
                };
                Code::Import(text)
            }
        };
        let asked = Target::Code(code);
        let answer = player
            .clone()
            .machine
            .call(asked, &Arguments::integers(&[]));
        matches!(answer, Err(MachineError::NoCall(target)) if target == asked)
    };
    Ok(calls.into_iter().filter(has_no_answer).collect())
}

fn is_not_reached(function: &u64) -> bool {
    NOT_REACHED.iter().any(|(address, _)| address == function)
}

/// An item in every slot of the paperdoll, so that each test of an item finds one.
fn full_gear(script: &PlayerScript) -> PlayerGear {
    let slots = || script.paperdoll_slots.iter().map(|slot| slot.slot);
    PlayerGear {
        active: SlotBits::of(slots()),
        attached: SlotBits::of(slots()),
        worn: slots()
            .map(|slot| WornItem {
                slot,
                facts: ItemFacts {
                    weapon: true,
                    equippable: true,
                    usable: ItemUse {
                        now: true,
                        combat: true,
                        mount: true,
                        loot_limit: true,
                    },
                    ammo: AmmoType::Arrow,
                    consumable: Some(1),
                    ..ItemFacts::default()
                },
                loaded_ammo: 1,
                ..WornItem::default()
            })
            .collect(),
        ..PlayerGear::default()
    }
}

/// A record of a player that holds no key; a `busy` one gathers from an entity.
pub(super) fn record(busy: bool) -> InputRecord {
    let controls = ClientControls::new(InputDevice::Keys);
    let mut record = InputRecord::frame(1, FRAME_S, [0.0; 2], ORIGIN, &controls, &controls);
    if busy {
        let request = InteractionRequest {
            target: [1; RAW_ID_LEN],
            target_entity: ENTITY,
            interaction: ENTITY,
            kind: GATHER_KIND,
            gatherable: None,
        };
        record.bit_8 = Bit8::of_interaction(request, &[]).ok();
    }
    record
}

/// The server's values of a player with `gear`; a `busy` one fights, takes a hit and has a
/// spell and an interaction.
pub(super) fn facts(gear: &PlayerGear, busy: bool) -> RunnerFacts<'_> {
    static HIT: PlayerHit = PlayerHit {
        reactions: 1,
        power_level: 1,
        blocked: false,
        depleted_stamina: false,
        deflected: false,
        no_reaction: false,
        critical: false,
        ranged: false,
        forced: false,
        hit_volume: None,
        angle_deg: 0.0,
        no_push: false,
        way: [0.0, 1.0, 0.0],
        push_m: [0.0, 1.0, 0.0],
        push_decay: 1.0,
        stun_frames: 1.0,
    };
    RunnerFacts {
        control: CONTROL_FREE,
        body: STANDING,
        gear,
        state: PlayerState {
            vitals: PlayerVitals {
                health: FULL.now,
                max_health: FULL.most,
                ..PlayerVitals::default()
            },
            stamina: FULL,
            mana: FULL,
            in_combat: busy,
            ..PlayerState::default()
        },
        spell_place: busy.then_some(SpellPlace::Passed),
        gathering: GatheringWork::default(),
        cooldowns: PlayerCooldowns::default(),
        buses: PlayerBuses {
            interaction: if busy {
                Interaction::Entity
            } else {
                Interaction::None
            },
            ..PlayerBuses::default()
        },
        status_effects: Vec::new(),
        hit: busy.then_some(&HIT),
        builder: BUILDER_IDLE,
    }
}
