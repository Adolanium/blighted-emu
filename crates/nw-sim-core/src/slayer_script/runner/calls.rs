// SPDX-License-Identifier: AGPL-3.0-or-later
//! Every call the player's script can make of the server ([`calls_of`]), and whether the server
//! answers them ([`check`]). A player whose script makes one with no answer stands still, so
//! the table's maker refuses such a table, and the sim refuses to start on one.
//!
//! The script is run, not read: each of its states and sequences starts on a player, a sequence
//! at each time one of its steps starts, and each function the client's code comes to runs
//! through all its blocks ([`Cover`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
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
use crate::slayer_script::machine::{Arguments, Cover, CoverRun, Target};
use crate::slayer_script::player::{CONTROL_FREE, PlayerBody, PlayerGear, WornItem};
use crate::slayer_script::value::{Address, Code, DWORD, QWORD, Value};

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
const MOST_TIME: Duration = Duration::from_mins(30);

/// Functions that a forced path alone comes to, or alone makes a call without an answer in: no
/// player's script does.
const NOT_REACHED: [(u64, &str); 12] = [
    (0x1_402a_76f0, NAME_CLASS),
    (0x1_402a_7860, NAME_CLASS),
    (0x1_402a_7ce0, NAME_CLASS),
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

/// The class tests of a name object (table `0x147ef9d90`).
const NAME_CLASS: &str =
    "the script asks no name for its class: a forced path takes one for a component";

/// Fields that a forced path alone reads where the host's object has none: (the function that
/// reads it, the field, why no player's script does).
const FIELDS_NOT_REACHED: [(u64, i64, &str); 15] = [
    (0x1_4488_e990, 0x80, POINTED_PART),
    (0x1_448a_6db0, 0x80, POINTED_PART),
    (0x1_4416_2fc0, 0xd0, NO_THIRD_KIND),
    (0x1_4416_2f50, 0xd0, NO_THIRD_KIND),
    (0x1_4489_a430, 0xe0, NO_THIRD_KIND),
    (0x1_4416_2fe0, 0x0, NO_THIRD_KIND),
    (
        0x1_4171_3140,
        0x278,
        "the list of colliders it walks is empty",
    ),
    (0x1_447c_aeb0, 0xe8, "the server's script has no placement"),
    (0x1_4489_fb70, 0x80, "the road following is off"),
    (0x1_4489_9900, 0x48, "it asks a player that is logged on"),
    (
        0x1_464f_e290,
        -0x20,
        "the history has no entry before its first",
    ),
    (0x1_4650_2b30, -0x1, "no input has the number -1"),
    (0x1_4489_4680, 0x18, PAST_THE_TAGS),
    (0x1_4029_9220, 0x20, PAST_THE_TAGS),
    (
        0x1_4608_d970,
        0x78,
        "the play of a clip, for the client's own animation",
    ),
];
const POINTED_PART: &str =
    "the player has no such part on the server, which the gate before it asks";
const PAST_THE_TAGS: &str = "it reads past the end of a list of tags";
const NO_THIRD_KIND: &str = "no traversal point has the kind 3";

/// Why a script cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum CallsError {
    /// The player of the script cannot be made.
    #[error("the player of the script: {0}")]
    Player(#[from] MachineError),
    /// The server has no answer to some things the script asks.
    #[error("the server has no answer to {} things the player's script asks: {}", .0.len(), .0.join(", "))]
    Unanswered(Vec<String>),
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
    fall_mps: 0.0,
    output_velocity: [0.0, 0.0, 0.0],
    moved_velocity: [0.0, 0.0, 0.0],
    water_height_m: None,
    yaw: 0.0,
    rotation: None,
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
    /// `FUN_14608d770` (instance, layer, sequence, blend, first frame). A sequence starts at
    /// `frame`, and it is the sequence itself that plays, not another in its place.
    pub(super) fn on(self, runner: &mut PlayerRunner, frame: f32) -> Result<(), MachineError> {
        const START_STATE: u64 = 0x1_4608_c480;
        const START_SEQUENCE: u64 = 0x1_4608_d770;
        const BASE_LAYER: Value = Value::Bits(0);
        const AGAIN: Value = Value::Bits(1);
        /// The sequence's own blend.
        const OWN_BLEND: f32 = -1.0;
        const BLEND_ARGUMENT: usize = 3;
        /// The instance's list of the sequence that plays in place of each (`FUN_14608d770`),
        /// a number each, [`NO_OTHER`] for none.
        const OTHERS: i64 = 0xe0;
        const NO_OTHER: Value = Value::Bits(u32::MAX as u128);
        let instance = Value::Address(runner.objects.instance);
        let number = |number: u32| Value::Bits(u128::from(number));
        let (function, arguments) = match self {
            Self::State(state) => (
                START_STATE,
                Arguments::integers(&[instance, BASE_LAYER, number(state), AGAIN]),
            ),
            Self::Sequence(sequence) => {
                let machine = &mut runner.machine;
                let others = machine.read(runner.objects.instance.at(OTHERS), QWORD)?;
                let other = i64::from(sequence) * i64::from(DWORD);
                machine.write(others.address()?.at(other), DWORD, NO_OTHER)?;
                let mut arguments = Arguments::integers(&[instance, BASE_LAYER, number(sequence)]);
                arguments.floats[BLEND_ARGUMENT] = Value::of_float(OWN_BLEND);
                arguments.stack = vec![Value::of_float(frame)];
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

/// The tests of a step's time: (host, start in seconds as a float, ..). A sequence asks one for
/// each of its steps, every frame: whether its window is open (the host's entry `0x510`), or
/// whether its one moment is now (`0x508`). A start before 0 is the end of the sequence.
const STEP_TIMES: &[u64] = &[0x1_4608_8ad0, 0x1_4608_44e0];

/// Where the instance holds its layers; the base layer is the first.
const LAYERS: i64 = 0x190;

/// How long the sequence on the base layer of `runner` is, seconds.
fn sequence_length(runner: &mut PlayerRunner) -> Result<f32, MachineError> {
    const SEQUENCE: i64 = 0x58;
    const LENGTH: i64 = 0x6c;
    let machine = &mut runner.machine;
    let instance = runner.objects.instance;
    let layer = machine.read(instance.at(LAYERS), QWORD)?.address()?;
    let sequence = machine.read(layer.at(SEQUENCE), QWORD)?.address()?;
    machine.read(sequence.at(LENGTH), DWORD)?.float()
}

/// The steps of the state or the sequence on the base layer of `runner` whose window is open.
fn open_steps(runner: &mut PlayerRunner) -> Result<Vec<Address>, MachineError> {
    /// The layer's steps, a tree: its head and each node hold the links to the root or the
    /// parent (with a mark in the lowest bit), to the left and to the right.
    const STEPS: i64 = 0x1a8;
    const PARENT: i64 = 0x0;
    const LEFT: i64 = 0x8;
    const RIGHT: i64 = 0x10;
    const MARK: i64 = 1;
    const NODE_STEP: i64 = 0x20;
    let machine = &mut runner.machine;
    let mut link = |at: Address| {
        Ok(match machine.read(at, QWORD)? {
            Value::Bits(0) => None,
            to => {
                let to = to.address()?;
                Some(Address {
                    offset: to.offset & !MARK,
                    ..to
                })
            }
        })
    };
    let layer = link(runner.objects.instance.at(LAYERS))?;
    let Some(head) = layer
        .map(|layer| link(layer.at(STEPS)))
        .transpose()?
        .flatten()
    else {
        return Ok(Vec::new());
    };
    let mut steps = Vec::new();
    let mut todo = vec![link(head.at(PARENT))?];
    while let Some(node) = todo.pop() {
        let Some(node) = node.filter(|node| *node != head) else {
            continue;
        };
        todo.extend([link(node.at(RIGHT))?, link(node.at(LEFT))?]);
        steps.extend(link(node.at(NODE_STEP))?);
    }
    Ok(steps)
}

/// The number of the `step` in the script.
fn step_number(runner: &mut PlayerRunner, step: Address) -> Result<usize, MachineError> {
    const NUMBER: i64 = 0x18;
    let number = runner.machine.read(step.at(NUMBER), DWORD)?.bits()?;
    usize::try_from(number).map_err(|_| MachineError::Offset(step.offset))
}

/// Runs the `step` by itself on `runner`, whatever the other steps did: its start, a frame and
/// its end, as `FUN_14608fdd0` calls them.
fn run_step(runner: &mut PlayerRunner, step: Address) -> Result<(), MachineError> {
    const START: i64 = 0x40;
    const FRAME: i64 = 0x48;
    const END: i64 = 0x50;
    let mut arguments = Arguments::integers(&[Value::Address(step)]);
    arguments.floats[1] = Value::of_float(FRAME_S);
    let table = runner.machine.read(step, QWORD)?.address()?;
    for slot in [START, FRAME, END] {
        runner
            .machine
            .call(Target::Slot { table, slot }, &arguments)?;
    }
    Ok(())
}

/// What a script asked of the server while it ran through.
#[derive(Debug)]
pub struct ScriptRun {
    /// Its calls of the server, in order.
    pub calls: Vec<HostCall>,
    /// What the server has no answer to: a call, a field, a setting, or a start that stopped.
    pub gaps: Vec<String>,
    /// For each function of the script and each call of the server, the numbers of the starts
    /// that really came to it, on no forced path. The states come first, then the sequences.
    pub came_to: BTreeMap<HostCall, Vec<usize>>,
    /// The numbers of the steps that ran by themselves.
    pub steps: BTreeSet<usize>,
    /// How many states started.
    pub states: usize,
    /// How many sequences started.
    pub sequences: usize,
}

impl ScriptRun {
    /// The calls, when the server has an answer to all the script asked.
    ///
    /// # Errors
    ///
    /// Returns [`CallsError::Unanswered`] with what it has no answer to.
    pub fn answered(self) -> Result<Vec<HostCall>, CallsError> {
        if self.gaps.is_empty() {
            Ok(self.calls)
        } else {
            Err(CallsError::Unanswered(self.gaps))
        }
    }

    /// A line for each call of the server, then for each function of the script: how many states
    /// and sequences really came to it, and which. A call that none came to was made on a forced
    /// path alone. The last line has the numbers of the steps that ran by themselves.
    #[must_use]
    pub fn listing(&self) -> String {
        let mut text =
            String::from("asked\tkind\tstates\tsequences\twhich states\twhich sequences\n");
        let functions = self.came_to.keys().filter(|key| !self.calls.contains(key));
        let calls = self.calls.iter().map(|call| (call, "server"));
        for (asked, kind) in calls.chain(functions.map(|function| (function, "script"))) {
            let starts = self.came_to.get(asked).map_or(&[][..], Vec::as_slice);
            let (states, sequences) = starts.split_at(starts.partition_point(|n| *n < self.states));
            let _ = writeln!(
                text,
                "{asked}\t{kind}\t{}/{}\t{}/{}\t{}\t{}",
                states.len(),
                self.states,
                sequences.len(),
                self.sequences,
                spans(states, 0),
                spans(sequences, self.states)
            );
        }
        let steps: Vec<_> = self.steps.iter().copied().collect();
        let _ = writeln!(
            text,
            "steps\talone\t\t{}\t\t{}",
            steps.len(),
            spans(&steps, 0)
        );
        text
    }
}

/// The numbers `sorted` less `first`, as spans.
fn spans(sorted: &[usize], first: usize) -> String {
    let spans = sorted.chunk_by(|before, after| before + 1 == *after);
    let spans = spans.filter_map(|span| Some((span.first()? - first, span.last()? - first)));
    let texts: Vec<_> = spans
        .map(|(from, to)| {
            if from == to {
                from.to_string()
            } else {
                format!("{from}-{to}")
            }
        })
        .collect();
    texts.join(",")
}

/// Runs a start of the script, at first and at each time a step of it starts, and each of its
/// steps by itself once. The numbers of these steps, and where it stopped.
fn run_start(
    first: &PlayerRunner,
    start: Start,
    gear: &PlayerGear,
    run: &Arc<CoverRun>,
) -> (BTreeSet<usize>, Vec<String>) {
    /// A step that started in the last frame runs, whatever its end (`FUN_14608fdd0`).
    const LATE: f32 = 0.5;
    let mut stops = Vec::new();
    let mut steps_run = BTreeSet::new();
    let mut play = |frame: f32| {
        let mut stop = |part: &str, done: Result<(), MachineError>| {
            if let Err(error) = done {
                stops.push(format!("{start:?} at frame {frame} ({part}): {error}"));
            }
        };
        let mut runner = first.clone();
        runner.machine.cover = Some(Arc::clone(run));
        stop("start", start.on(&mut runner, frame));
        for step in open_steps(&mut runner).unwrap_or_else(|error| {
            stop("steps", Err(error));
            Vec::new()
        }) {
            let mut runner = runner.clone();
            let done = step_number(&mut runner, step).and_then(|number| {
                if steps_run.insert(number) {
                    run_step(&mut runner, step)?;
                }
                Ok(())
            });
            stop("a step", done);
        }
        for busy in [false, true] {
            let step = runner.step(&record(busy), FRAME_S, facts(gear, busy));
            stop(if busy { "busy" } else { "idle" }, step.map(drop));
        }
        // another start ends the steps that still run
        stop("end", start.on(&mut runner, 0.0));
    };
    play(0.0);
    if let Start::Sequence(_) = start {
        let mut runner = first.clone();
        let length = start
            .on(&mut runner, 0.0)
            .and_then(|()| sequence_length(&mut runner));
        let mut starts = run.watched();
        starts.retain(|start| *start != 0.0);
        for start in starts {
            let start = if start < 0.0 {
                *length.as_ref().unwrap_or(&0.0)
            } else {
                start
            };
            play(start / FRAME_S + LATE);
        }
        if let Err(error) = length {
            stops.push(format!("{start:?} (length): {error}"));
        }
    }
    (steps_run, stops)
}

/// What the script of `template` asks of the server. `started` hears of each state and sequence
/// that starts: its name, its number from 1 and how many there are.
///
/// # Errors
///
/// Returns [`CallsError`] when the player of the script cannot be made, or the time is over
/// first.
pub fn run_through(
    template: &RunnerTemplate,
    started: &(dyn Fn(&str, usize, usize) + Sync),
) -> Result<ScriptRun, CallsError> {
    let cover = Arc::new(Cover::new(Instant::now() + MOST_TIME));
    let gear = full_gear(template.machine.script());
    let mut first = template.player(ENTITY, &STANDING, &gear)?;
    let starts = Start::all(&mut first)?;
    // A step gives the body its place and its turn, which each start reads.
    first.step(&record(false), FRAME_S, facts(&gear, false))?;
    first.machine.share();
    let next = AtomicUsize::new(0);
    let came_to = BTreeMap::<HostCall, Vec<usize>>::new();
    let seen = Mutex::new((Vec::new(), came_to, BTreeSet::new()));
    let run = || {
        while !cover.is_over() {
            let number = next.fetch_add(1, Ordering::Relaxed);
            let Some(start) = starts.get(number) else {
                break;
            };
            started(&format!("{start:?}"), number + 1, starts.len());
            let run = Arc::new(CoverRun::new(Arc::clone(&cover), STEP_TIMES));
            let (steps, stops) = run_start(&first, *start, &gear, &run);
            let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
            seen.0.extend(stops);
            seen.2.extend(steps);
            for asked in run.came_to() {
                seen.1.entry(asked).or_default().push(number);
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
    let (mut gaps, mut came_to, steps) = seen.into_inner().unwrap_or_else(PoisonError::into_inner);
    gaps.sort_unstable();
    for numbers in came_to.values_mut() {
        numbers.sort_unstable();
    }
    let settings = cover.unnamed_settings().into_iter();
    gaps.extend(settings.map(|at| format!("the client's setting at {at:#x}")));
    let fields = cover.no_fields().into_iter().filter(|no| {
        !FIELDS_NOT_REACHED
            .iter()
            .any(|(function, offset, _)| (no.function, no.offset) == (*function, *offset))
    });
    gaps.extend(fields.map(|no| {
        format!(
            "field {:#x} of object {} (in {:#x})",
            no.offset, no.object, no.function
        )
    }));
    let mut calls = cover.calls();
    calls.retain(|call, askers| {
        !matches!(call, HostCall::Function(address) if is_not_reached(address))
            && (askers.is_empty() || !askers.iter().all(is_not_reached))
    });
    gaps.extend(
        without_answer(template, calls.keys())?
            .into_iter()
            .map(|call| {
                let askers = calls[call].iter().map(|asker| format!("{asker:#x}"));
                format!("{call} (from {})", askers.collect::<Vec<_>>().join(" "))
            }),
    );
    let states = starts
        .iter()
        .filter(|start| matches!(start, Start::State(_)));
    let states = states.count();
    Ok(ScriptRun {
        calls: calls.into_keys().collect(),
        gaps,
        came_to,
        steps,
        states,
        sequences: starts.len() - states,
    })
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
        breakout: 1.0,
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
        round_trip: Duration::ZERO,
    }
}
