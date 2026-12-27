// SPDX-License-Identifier: AGPL-3.0-or-later
//! The per-mob runtime: plans the archetype's tree and executes the plan (behavior-tree study,
//! section 5.3).
//!
//! Planning (Observed in the client, `FUN_1426355b0` and the composite handlers around
//! `FUN_142635140`..`FUN_142635c00`): a plan is made from the root by entry checks; a Selector
//! takes the first child that plans; a Sequencer plans every child; a UtilitySelector plans every
//! child, collects (child, utility) of those that plan, and picks the highest (`Top1`) or draws by
//! utility weight among the top `WeightedRandomN` (`WeightedRandom`); it keeps its executing
//! choice when `AlwaysPreserveExecutingPlan` is set, and its last choice when
//! `PreserveExecutingPlanIfNoChange` is set, it is in the executing plan and the candidates and
//! utilities did not change. A selector that is not in the executing plan draws again (the client
//! checks the executing plan for the selector before both keeps). A composite's utility is the
//! highest of its own and its planned children's.
//!
//! Re-planning: the plan of a mob that executes one is made again once a second, and at once when a
//! watched fact changes (Observed on retail, [`Ctx::clock_rings`] and [`Ctx::watch`]), with the
//! gates of the nodes that execute by their continuation conditions, not their entry (Observed in
//! the client); when it differs from the executing plan and every executing node is
//! `Interruptable`, the executing plan is cancelled and the new one starts. The plans differ when
//! a selector that executes would take another child; the choice of a selector that does not
//! execute yet is no difference (retail `12-5_survivors`: an idle sailor's `Move` is followed by
//! the next `Move` after 3.98 s at the least, 8.66 s in the middle; with every difference
//! counted, the weighted draw of the wander tree's `FidgetOrNothing`, the step after the walk,
//! cut each walk after one think). Evidence of the cut: the beach
//! boar's interruptable `Run` (mid band, 3 to 7 m) was cut after 470 ms when the target came
//! within the close band and the boar started `Attack_Gore` at 3.22 m; `Combat_Idle` entries of
//! the club sailors ended after 134 to 999 ms, when their attack cooldown ran out, although the
//! idle fragment loops. A plan that ends with a played move is followed by a new
//! plan a tick later ([`NEW_PLAN_MS`]), any other in the same tick. A mob for which nothing plans
//! waits for the clock or a watched fact, or for the end of its hit reaction.
//!
//! The runtime does not move, animate or damage anything: it emits [`Command`]s and reads the
//! world through [`World`].

use std::collections::HashMap;
use std::sync::Arc;

use crate::data::{
    AiData, Archetype, CageAction, CageCondition, FacingMode, FragmentLength, HitFacts, NAMED_CLIP,
    NAMED_CLIP_NAME, NO_FACING_RAD, TagActivity, TagCase, TagEffect, markers_of,
};
use crate::keys::{
    CAGE_TASK_PREFIX, CAGE_TASK_SUFFIX, EngineKey, KeySource, PLAYING_TASK_STATE,
    STATUS_CATEGORY_PREFIX, STATUS_EFFECT_PREFIX,
};
use crate::node::{
    EntityQueryParams, FactOp, Gates, NavigationParams, NodeId, NodeKind, PositionType,
    SelectPositionParams, SelectionMethod,
};
use crate::rng::Rng48;
use crate::value::{Blackboard, Condition, ConditionGroup, KeyId, NameId, Param, Value};

/// Plans made at most in one tick (our engineering limit: a tree whose plan finishes at once,
/// for example a lone `SetCooldownAction`, would otherwise plan forever).
pub const MAX_PLANS_PER_TICK: usize = 4;

/// Seconds between two plans of a running mob when its slice names none (every slice of the game
/// that names one says 1.0).
const EVALUATION_S: f32 = 1.0;

/// The plan's mark of a child of a `PermissiveSequencer` that did not plan (its entry gate
/// failed: a cooldown, a condition, a `RandomChance` roll): the sequence skips it when its
/// execution reaches it. Without the mark every child ran, so a `RandomChance` of 0.15 passed
/// every time (live 2026-11-26 00:08 to 00:10: a javelin thrower's `MoveToFarRange`, chance
/// 0.15, ran after 5 of 5 melee ends; retail: 1 dash back after about 22 such ends in 21
/// fights). No selector has this many children.
const SKIPPED_CHILD: u16 = u16::MAX;

/// The slot above the roots of a mob's trees.
const ROOT_SLOT: Slot = 0x9E37_79B9_7F4A_7C15;
/// Children a `Parallel` can track (the trees have 2).
const MAX_PARALLEL_CHILDREN: u32 = u64::BITS;
const MS_PER_S: f64 = 1000.0;
/// The task of a run at the target.
const COMBAT_RUN_TASK: &str = "Move_Combat_CAGE_Task";
/// `SelectPositionParams.Direction` from the anchor to the origin: a way off, as each `Flee`
/// config with a pick of its own has.
const ANCHOR_TO_ORIGIN: f64 = 1.0;

/// Whole milliseconds of `seconds` (rounded: `1.8 - 0.4` in `f32` is `1.39999`).
fn ms_of(seconds: f64) -> u64 {
    (seconds * MS_PER_S).round() as u64
}
/// How long after the end of a played move the tree makes a new plan, ms: a server tick. The next
/// step of a sequence does not wait.
///
/// observed (retail, the start ticks of the moves of one mob, read by hand):
/// - crawler, `Attack_Crawler_Slash_R`: `_Slash_L` of its sequence 31 ticks later (507 to 538,
///   600 to 631), a new plan 32 (694 to 726, 866 to 898, 898 to 930)
/// - acolyte, `Acolyte_Cast_One_Projectile`: the second one 34 ticks later (558 to 592, 690 to
///   724), a new plan 35 (592 to 627, 110 to 145, 1331 to 1366)
/// - naga minion, `Attack_Stretch_Swipe_L`: `_Swipe_R` 23 ticks later (436 to 459), an idle 24
///   (368 to 392)
///
/// the recordings: `2026-12-26-mob-trees-against-the-client.md`, section 31
const NEW_PLAN_MS: u64 = 33;
/// How long a task the tree waits for plays when the length of its entry is Unknown, seconds.
/// Design choice (no source has these lengths: build 25810808 leaves about 80 such tasks, for
/// example the Anubian brute's `Alert_Turn` and the naga's `Combat_Turn`): the middle of the
/// known alert and turn entries, which play 1.0 to 2.5 s.
const UNKNOWN_LENGTH_S: f32 = 1.5;
/// `Parallel.CompletionMode` (names Observed: AllCompleted, FirstCompleted, AnyCompleted; the
/// numbers 0, 1, 2 are Inferred from the name order; the trees use 0).
const COMPLETION_ALL: i64 = 0;
const COMPLETION_FIRST: i64 = 1;
const COMPLETION_ANY: i64 = 2;
/// splitmix64 constants for the slot of a child.
const MIX_A: u64 = 0xBF58_476D_1CE4_E5B9;
const MIX_B: u64 = 0x94D0_49BB_1331_11EB;
const MIX_SHIFT_A: u32 = 30;
const MIX_SHIFT_B: u32 = 27;
const MIX_SHIFT_C: u32 = 31;

/// The place of a node in the expanded tree: the same node can sit in several places (shared
/// sub-trees), each with its own state.
pub type Slot = u64;

fn slot_of(parent: Slot, index: usize) -> Slot {
    let mut value = parent ^ (index as u64 + 1).wrapping_mul(ROOT_SLOT);
    value = (value ^ (value >> MIX_SHIFT_A)).wrapping_mul(MIX_A);
    value = (value ^ (value >> MIX_SHIFT_B)).wrapping_mul(MIX_B);
    value ^ (value >> MIX_SHIFT_C)
}

/// Where a navigation action goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Destination {
    /// A point.
    Point([f32; 3]),
    /// The current target (or action target); the sim follows it.
    Target,
}

/// What the sim must do for a mob.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Play a CAGE task. `action` is the resolved grid action; `done_at_ms` is when the tree
    /// moves on (`None`: when the plan changes).
    PlayTask {
        /// The node's slot.
        slot: Slot,
        /// The node.
        node: NodeId,
        /// The CAGE task.
        task: NameId,
        /// Index in [`AiData::cage_actions`].
        action: u32,
        /// When the tree moves on.
        done_at_ms: Option<u64>,
        /// How far the mob must turn as the action starts, radians (`DesiredFacing`).
        turn_rad: f32,
    },
    /// The task of `slot` was cancelled before its end.
    EndTask {
        /// The node's slot.
        slot: Slot,
    },
    /// The task, move or strafe of `slot` that acts on the mob itself or on those it called
    /// ([`CageAction::acts_on_own`]) is over, at its end or cancelled.
    TaskOver {
        /// The node's slot.
        slot: Slot,
    },
    /// Move on the navmesh while playing `task`; report the result with
    /// [`Brain::report_motion`].
    Navigate {
        /// The node's slot.
        slot: Slot,
        /// The `NavigationAction` node (its fields hold the steering values).
        node: NodeId,
        /// The move task.
        task: NameId,
        /// Where to.
        destination: Destination,
        /// The slice navigation config the node names, by index in the archetype's
        /// `nav_configs`, when the slice has it (retail boar runs reached 6.96 m/s: the slice
        /// `RunToTarget` maximum 7.0, not the node's 5.0; Observed).
        config: Option<usize>,
    },
    /// Strafe around the target while playing `task`.
    Strafe {
        /// The node's slot.
        slot: Slot,
        /// The `StrafeAction` node.
        node: NodeId,
        /// The strafe task.
        task: NameId,
        /// The slice navigation config the node names, by index in the archetype's
        /// `nav_configs`.
        config: Option<usize>,
    },
    /// Stop the move of `slot`.
    StopMotion {
        /// The node's slot.
        slot: Slot,
    },
    /// A Mannequin tag of the mob changed.
    Tag {
        /// The tag.
        tag: NameId,
        /// Set or cleared.
        set: bool,
    },
    /// Apply or remove a status effect on the mob.
    StatusEffect {
        /// The status effect id.
        effect: NameId,
        /// Apply or remove.
        apply: bool,
        /// The `StatusEffectDecorator` node.
        node: NodeId,
    },
    /// Keep the current target (`LockTargetSelection`).
    LockTarget(bool),
    /// Target a position from the blackboard, or stop (`ManualTargeting`).
    ManualTarget(Option<[f32; 3]>),
    /// Track action targets with the node's targeting fields, or stop.
    TrackActionTargets(Option<NodeId>),
    /// Send an encounter event.
    EncounterEvent(NameId),
    /// A leaf that acts on other entities or spawns: the node holds its fields. `target_index`
    /// is the target of an enclosing `ForEachTargetDecorator`.
    Action {
        /// The node.
        node: NodeId,
        /// The target index, inside a `ForEachTargetDecorator`.
        target_index: Option<u32>,
    },
}

/// The result of a move the sim reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionOutcome {
    /// It arrived (or the strafe ended).
    Arrived,
    /// It could not go on.
    Failed,
}

/// What the runtime reads of the world.
pub trait World {
    /// Milliseconds on the sim clock.
    fn now_ms(&self) -> u64;
    /// An engine blackboard key ([`crate::keys`]).
    fn engine_value(&self, key: EngineKey) -> Option<Value>;
    /// How many stacks of the status effect with this id the mob holds; 0 without it.
    fn effect_stacks(&self, effect: &str) -> u32;
    /// How many stacks of the status effects of this category the mob holds, all together. The data
    /// needs the sum: the mammoth's `MammothEmpoweredCount` nodes ask for 1, 3 and 5 of
    /// `MammothEmpowered`, which are five effects of one stack each. So two roots are 2 for the
    /// `SECat_Root` = 1 of `Idle_If_Rooted`, on retail too (Inferred)
    fn category_stacks(&self, category: &str) -> u32;
    /// A position the trees name.
    fn position(&self, of: PositionType) -> Option<[f32; 3]>;
    /// The planner or the run enters a node with a targeting profile of its own
    /// ([`NodeKind::targeting`]; `Some`), or leaves the one it entered last (`None`). The targets
    /// of the innermost such node are the action targets: [`PositionType::ActionTarget`] and the
    /// `Action_Target_*` keys read them.
    fn scope_targets(&self, _node: Option<NodeId>) {}
    /// Whether the innermost node of [`Self::scope_targets`] finds the targets it needs.
    fn finds_targets(&self) -> bool;
    /// Whether an `EntityQueryCondition` passes: the sim counts the entities the query finds
    /// and holds the count against the node's entry conditions.
    fn entity_query(&self, params: &EntityQueryParams, board: &dyn Blackboard) -> bool;
    /// How many entities have the tag.
    fn entities_with_tag(&self, tag: &str) -> u32;
    /// Whether the sim runs the action leaf `kind` now (a leaf that acts on other entities or
    /// spawns, on target `target_index` of an enclosing `ForEachTargetDecorator`): a leaf it
    /// cannot run fails, so that no tree goes on as if it had run.
    fn can_act(&self, kind: &NodeKind, target_index: Option<u32>) -> bool;
    /// Whether the mob may start the CAGE action `action` now. One that already plays goes on.
    fn can_play(&self, _action: &CageAction) -> bool {
        true
    }
    /// Whether the mob follows a patrol path (`SelectWaypointAction` advances it; Inferred: the
    /// action cannot plan without one, or every mob's Patrol sub-tree would take it).
    fn has_patrol(&self) -> bool;
    /// Whether nothing blocks the line from `from` to `to`.
    fn line_of_sight(&self, from: [f32; 3], to: [f32; 3]) -> bool;
    /// Whether nothing blocks the way straight up from `from`, for `height_m`.
    fn open_above(&self, from: [f32; 3], height_m: f32) -> bool;
    /// Whether the navmesh has room for an action that moves `distance` metres at `direction`
    /// degrees from the facing, `from_wall` metres from walls.
    fn nav_clearance(&self, direction_deg: f64, distance: f64, from_wall: f64) -> bool;
    /// A navmesh point picked by the fields of `params` (resolve them with `board`).
    fn select_position(
        &self,
        params: &SelectPositionParams,
        board: &dyn Blackboard,
    ) -> Option<[f32; 3]>;
}

/// The shared part: the data and where each key's value comes from.
#[derive(Debug)]
pub struct Runtime {
    data: Arc<AiData>,
    /// Every name of the data, by text (the data's own lookup scans its whole name list).
    name_ids: HashMap<String, NameId>,
    sources: Vec<KeySource>,
    selected_pos: Option<KeyId>,
    /// `CAGE_<task>` keys by task, sorted by task.
    task_keys: Vec<(NameId, KeyId)>,
    /// The keys with a task's own name ([`CAGE_TASK_SUFFIX`]) by task, sorted by task.
    task_state_keys: Vec<(NameId, KeyId)>,
    /// For each name, the first name of the data with the same text in any letter case
    /// ([`Blackboard::text_of`]).
    one_case: Vec<NameId>,
    /// [`NAMED_CLIP`] and [`NAMED_CLIP_NAME`], when the data has them.
    marker_clip: Option<(NameId, NameId)>,
}

impl Runtime {
    /// The runtime of `data`.
    pub fn new(data: impl Into<Arc<AiData>>) -> Self {
        let data: Arc<AiData> = data.into();
        let name_ids: HashMap<String, NameId> = data
            .names
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(index, name)| Some((name.clone(), NameId::try_from(index).ok()?)))
            .collect();
        let name_id = |text: &str| name_ids.get(text).copied();
        let sources = (0..data.keys.len())
            .map(|key| {
                let name = data.key_name(KeyId::try_from(key).unwrap_or(KeyId::MAX));
                if let Some(engine) = EngineKey::of(name) {
                    KeySource::Engine(engine)
                } else if name.starts_with(STATUS_CATEGORY_PREFIX) {
                    KeySource::StatusCategory
                } else if name.starts_with(STATUS_EFFECT_PREFIX) {
                    KeySource::StatusEffect
                } else {
                    KeySource::Tree
                }
            })
            .collect();
        let mut task_keys: Vec<(NameId, KeyId)> = (0..data.keys.len())
            .filter_map(|key| {
                let key = KeyId::try_from(key).ok()?;
                let task = data.key_name(key).strip_prefix(CAGE_TASK_PREFIX)?;
                Some((name_id(task)?, key))
            })
            .collect();
        task_keys.sort_unstable();
        let mut task_state_keys: Vec<(NameId, KeyId)> = (0..data.keys.len())
            .filter_map(|key| {
                let key = KeyId::try_from(key).ok()?;
                let name = data.key_name(key);
                let own_name =
                    name.ends_with(CAGE_TASK_SUFFIX) && !name.starts_with(CAGE_TASK_PREFIX);
                Some((own_name.then(|| name_id(name)).flatten()?, key))
            })
            .collect();
        task_state_keys.sort_unstable();
        let mut first_of: HashMap<String, NameId> = HashMap::new();
        let one_case = data
            .names
            .iter()
            .enumerate()
            .filter_map(|(id, name)| Some((NameId::try_from(id).ok()?, name)))
            .map(|(id, name)| *first_of.entry(name.to_lowercase()).or_insert(id))
            .collect();
        let selected_pos = data.key(EngineKey::SelectedPos.name());
        let marker_clip = name_id(NAMED_CLIP).zip(name_id(NAMED_CLIP_NAME));
        Self {
            data,
            name_ids,
            sources,
            selected_pos,
            task_keys,
            task_state_keys,
            one_case,
            marker_clip,
        }
    }

    /// The id of name `text`, when the data has it (a hash lookup).
    pub fn name_id(&self, text: &str) -> Option<NameId> {
        self.name_ids.get(text).copied()
    }

    /// The keys a playing `task` sets, with their values, when a tree reads them: `CAGE_<task>`
    /// exists, and the key of the task's own name holds [`PLAYING_TASK_STATE`].
    fn running_task_facts(&self, task: NameId) -> impl Iterator<Item = (KeyId, Value)> {
        let key_of = |keys: &[(NameId, KeyId)]| {
            keys.binary_search_by_key(&task, |(known, _)| *known)
                .ok()
                .map(|index| keys[index].1)
        };
        [
            (key_of(&self.task_keys), Value::Bool(true)),
            (
                key_of(&self.task_state_keys),
                Value::Float(PLAYING_TASK_STATE),
            ),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key?, value)))
    }

    /// The data.
    pub fn data(&self) -> &AiData {
        &self.data
    }

    /// Where the value of `key` comes from.
    pub fn source(&self, key: KeyId) -> KeySource {
        self.sources
            .get(usize::from(key))
            .copied()
            .unwrap_or(KeySource::Tree)
    }
}

/// The node status of the client (`FUN_14263c780` success, `FUN_142638f20` failure,
/// `FUN_142634ef0` waiting).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Running,
    Success,
    Failure,
}

/// The state of an executing node.
#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// Entered; nothing else to keep.
    Entered,
    /// Composite: the child it runs.
    Index(u32),
    /// Parallel: children finished and children failed (bits).
    Parallel { finished: u64, failed: u64 },
    /// Delay: the end.
    Until(u64),
    /// Timer: the end, and the tick that counted last.
    Timer { until: u64, counted: u64 },
    /// Repeater: runs left and the end of the time limit.
    Repeat { left: i32, until: Deadline },
    /// VariableMonitor: the value when it started.
    Monitor(Option<Value>),
    /// A leaf that waits: when it is done and when it fails.
    Leaf {
        done_at: Deadline,
        fail_at: Deadline,
    },
}

/// A time in milliseconds, or none, in 8 bytes (the per-mob state budget, study section 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Deadline(u64);

impl Deadline {
    const NONE: u64 = u64::MAX;

    fn of(time_ms: Option<u64>) -> Self {
        Self(time_ms.unwrap_or(Self::NONE))
    }

    fn get(self) -> Option<u64> {
        (self.0 != Self::NONE).then_some(self.0)
    }

    /// Whether the time has come at `now`.
    fn reached(self, now: u64) -> bool {
        self.get().is_some_and(|at| now >= at)
    }
}

/// One executing node.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Active {
    slot: Slot,
    node: NodeId,
    state: State,
}

/// A tag change that waits for its `DelayTimer` or for a marker of the mob's fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DelayedTag {
    at_ms: u64,
    tag: NameId,
    set: bool,
    /// The node whose fragment sets the marker; `None` for a `DelayTimer`.
    marked_by: Option<Marked>,
}

/// What runs an action with tag activities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagOwner {
    /// A node of the tree.
    Leaf(Slot),
    /// The engine (index in [`AiData::cage_actions`]).
    Engine(u32),
}

/// The tag that a running tag activity took as it started ([`Ctx::tag_activity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EnteredTag {
    owner: TagOwner,
    /// Its place in [`CageAction::tags`].
    activity: usize,
    tag: NameId,
}

/// The node that a marker's tag change belongs to: the change is gone with it, but a branch
/// that is on then ends ([`Ctx::end_marked_tags`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Marked {
    slot: Slot,
    /// When the branch that this change ends began; `None` for the change of its start.
    ends_branch_of_ms: Option<u64>,
}

/// A child of a UtilitySelector that planned: its index, utility and own plan choices.
type Candidate = (u16, f32, Vec<(Slot, u16)>);

/// What a UtilitySelector chose last, for `PreserveExecutingPlanIfNoChange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Choice {
    slot: Slot,
    signature: u64,
    child: u16,
}

/// One tree of a mob that runs, with its own plan.
#[derive(Debug, Clone)]
struct TreeRun {
    root: NodeId,
    /// The slot of `root`: each tree of a mob has its own.
    slot: Slot,
    plan: Vec<(Slot, u16)>,
    active: Vec<Active>,
    motion: Option<(Slot, MotionOutcome)>,
    /// The auto-evaluated facts of the last plan ([`Ctx::watch`]).
    watched: Vec<Option<Value>>,
    /// The plan made now reads the entry conditions of running nodes too: a watched fact changed.
    anew: bool,
    /// The last ring of the evaluation clock ([`Ctx::clock_rings`]).
    evaluated_ms: Deadline,
    /// The last plan made found nothing to do: the next one waits for the clock or a fact. Not
    /// set during a hit reaction ([`Ctx::reacting`]).
    planless: bool,
    /// The tree makes its next plan from this time on ([`NEW_PLAN_MS`]).
    plans_from_ms: u64,
}

impl TreeRun {
    fn new(index: usize, root: NodeId) -> Self {
        Self {
            root,
            slot: slot_of(ROOT_SLOT, index),
            plan: Vec::new(),
            active: Vec::new(),
            motion: None,
            watched: Vec::new(),
            anew: false,
            evaluated_ms: Deadline::of(None),
            planless: false,
            plans_from_ms: 0,
        }
    }

    fn runs(&self, slot: Slot) -> bool {
        self.active.iter().any(|active| active.slot == slot)
    }

    fn heap_bytes(&self) -> usize {
        self.plan.capacity() * size_of::<(Slot, u16)>()
            + self.active.capacity() * size_of::<Active>()
            + self.watched.capacity() * size_of::<Option<Value>>()
    }
}

/// One mob's AI state.
#[derive(Debug, Clone)]
pub struct Brain {
    archetype: u32,
    /// Every tree of the slice that Server.pak has, in the slice's order. They run side by side
    /// and share the mob's facts, tags and cooldowns. Observed in the client:
    /// `BehaviorTreeComponent` keeps one instance for each entry of `m_behaviorTreeAssets`
    /// (`FUN_14260ea90`) and gives all of them one context (`FUN_1426040a0`).
    ///
    /// a boxed slice: most mobs have one tree, a collected `Vec` keeps room for four
    trees: Box<[TreeRun]>,
    /// The tree that plans and runs now (index in `trees`).
    running: usize,
    rng: Rng48,
    facts: Vec<(KeyId, Value)>,
    tags: Vec<NameId>,
    cooldowns: Vec<(NameId, u64)>,
    /// FrequencyLimiter: the time it opens again.
    limiters: Vec<(Slot, u64)>,
    /// CountLimiter runs and EncounterEvent sends.
    counts: Vec<(Slot, u32)>,
    choices: Vec<Choice>,
    delayed_tags: Vec<DelayedTag>,
    entered_tags: Vec<EnteredTag>,
    /// The reaction that plays (index in [`AiData::cage_actions`]) and the facts of its hit.
    reacting: Option<(u32, HitFacts)>,
    /// Cooldown times that replace the tree's (seconds): an override of the mob's spawn.
    cooldown_times: Vec<(NameId, f64, f64)>,
}

/// A mob that cannot get a brain.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BrainError {
    /// The archetype index is out of range.
    #[error("archetype {0} is not in the data")]
    NoArchetype(u32),
}

impl Brain {
    /// The brain of a mob of archetype `archetype`, with random numbers from `seed`. It runs
    /// every tree of the archetype that Server.pak has; without one the mob has no plan.
    ///
    /// # Errors
    ///
    /// Returns [`BrainError::NoArchetype`] when `archetype` is out of range.
    pub fn new(runtime: &Runtime, archetype: u32, seed: u64) -> Result<Self, BrainError> {
        let data = runtime.data();
        let arch = data
            .archetypes
            .get(archetype as usize)
            .ok_or(BrainError::NoArchetype(archetype))?;
        let trees = arch
            .trees
            .iter()
            .filter_map(|tree| data.trees.get(tree.tree? as usize)?.root)
            .enumerate()
            .map(|(index, root)| TreeRun::new(index, root))
            .collect();
        Ok(Self {
            archetype,
            trees,
            running: 0,
            rng: Rng48::new(seed),
            facts: Vec::new(),
            tags: arch.default_tags.clone(),
            cooldowns: Vec::new(),
            limiters: Vec::new(),
            counts: Vec::new(),
            choices: Vec::new(),
            delayed_tags: Vec::new(),
            entered_tags: Vec::new(),
            reacting: None,
            cooldown_times: Vec::new(),
        })
    }

    /// The mob's archetype index.
    pub fn archetype(&self) -> u32 {
        self.archetype
    }

    /// What the conditions of the reaction that plays read of its hit.
    fn hit_facts(&self) -> HitFacts {
        self.reacting.map(|(_, hit)| hit).unwrap_or_default()
    }

    /// Whether the mob has Mannequin tag `tag`.
    pub fn has_tag(&self, tag: NameId) -> bool {
        self.tags.contains(&tag)
    }

    /// The mob's Mannequin tags.
    pub fn tags(&self) -> &[NameId] {
        &self.tags
    }

    /// The tree's own value of `key` (facts the tree wrote).
    pub fn fact(&self, key: KeyId) -> Option<Value> {
        self.facts
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, value)| *value)
    }

    /// When cooldown `name` ends, while it runs at `now_ms`.
    pub fn cooldown_until(&self, name: NameId, now_ms: u64) -> Option<u64> {
        self.cooldowns
            .iter()
            .find(|(known, until)| *known == name && *until > now_ms)
            .map(|(_, until)| *until)
    }

    /// The leaves executing now.
    pub fn running_leaves<'a>(&'a self, data: &'a AiData) -> impl Iterator<Item = NodeId> + 'a {
        let active = self.trees.iter().flat_map(|tree| &tree.active);
        active.map(|active| active.node).filter(|node| {
            let kind = &data.node(*node).kind;
            kind.children().is_none()
                && !kind.is_decorator()
                && !matches!(kind, NodeKind::SubTree { .. })
        })
    }

    /// Sets the mob's own value of `key`, as a tree fact (a spawn's override of a slice config
    /// value: `m_configParams` are the blackboard's start values, study section 3.1).
    pub fn set_fact(&mut self, key: KeyId, value: Value) {
        match self.facts.iter_mut().find(|(known, _)| *known == key) {
            Some(entry) => entry.1 = value,
            None => self.facts.push((key, value)),
        }
    }

    /// sets or takes off the mob's own tag `tag`; whether that changed its tags
    pub fn set_tag(&mut self, tag: NameId, set: bool) -> bool {
        let has = self.tags.contains(&tag);
        if set && !has {
            self.tags.push(tag);
        } else if !set && has {
            self.tags.retain(|known| *known != tag);
        }
        set != has
    }

    /// Every cooldown `name` the tree starts lasts a random time from `min_s` to `max_s` from now
    /// on, in place of the node's times (a spawn's override).
    pub fn set_cooldown_times(&mut self, name: NameId, min_s: f64, max_s: f64) {
        self.cooldown_times.retain(|(known, _, _)| *known != name);
        self.cooldown_times.push((name, min_s, max_s));
    }

    /// Restarts the random numbers from `seed`.
    pub fn reseed(&mut self, seed: u64) {
        self.rng = Rng48::new(seed);
    }

    /// The sim started a CAGE action the engine plays itself (a grid action without a task: a
    /// hit `Reaction`, a `Death`; index in [`AiData::cage_actions`]): the executing plan is
    /// cancelled and the action's `SetMannequinTag` enter effects apply (Observed: the boar's
    /// `Reaction` sets `Alerted` on enter, `boar_reaction.actionlist`).
    pub fn engine_action(
        &mut self,
        runtime: &Runtime,
        world: &impl World,
        action: u32,
        out: &mut Vec<Command>,
    ) {
        self.engine_tags(runtime, world, action, true, out);
    }

    /// [`Self::engine_action`] of the reaction `action` to a hit with the facts `hit`, which the
    /// conditions of its tag activities read until it ends.
    pub fn engine_reaction(
        &mut self,
        runtime: &Runtime,
        world: &impl World,
        (action, hit): (u32, HitFacts),
        out: &mut Vec<Command>,
    ) {
        self.reacting = Some((action, hit));
        self.engine_tags(runtime, world, action, true, out);
    }

    /// The hit of the reaction that plays stuns the mob: the tag activities of the reaction that
    /// go by the stun start (`Reaction` of `baseai_reaction.actionlist`: `Stunned` at once and
    /// `BreakoutWindow` after the delay of the hit's power level). With both tags the sub-tree
    /// `BaseAI/Stun.behaviortree` plays its stun. Whether a reaction plays that the stun joins.
    pub fn stun_reaction(
        &mut self,
        runtime: &Runtime,
        world: &impl World,
        out: &mut Vec<Command>,
    ) -> bool {
        let data = runtime.data();
        let Some((action, before)) = self.reacting.filter(|(_, hit)| !hit.stunned) else {
            return false;
        };
        let (Some(arch), Some(cage)) = (
            data.archetypes.get(self.archetype as usize),
            data.cage_actions.get(action as usize),
        ) else {
            return false;
        };
        let stunned = HitFacts {
            stunned: true,
            ..before
        };
        let tags = self.tags.clone();
        let has_tag = |tag: NameId| tags.contains(&tag);
        self.reacting = Some((action, stunned));
        let mut ctx = Ctx {
            rt: runtime,
            arch,
            world,
            now: world.now_ms(),
            brain: self,
            out,
        };
        for (index, activity) in cage.tags.iter().enumerate() {
            let case_with = |hit: HitFacts| {
                activity
                    .condition
                    .holds_hit(&has_tag, hit)
                    .then(|| activity.case(|condition| condition.holds_hit(&has_tag, hit)))
                    .flatten()
            };
            let case = case_with(stunned);
            if case.is_some() && case != case_with(before) {
                ctx.tag_activity(TagOwner::Engine(action), index, activity, true);
            }
        }
        true
    }

    /// Whether the leaf of `slot` runs.
    pub fn runs(&self, slot: Slot) -> bool {
        self.trees.iter().any(|tree| tree.runs(slot))
    }

    /// The engine action `action` ended: its `SetMannequinTag` exit effects apply.
    pub fn engine_action_end(
        &mut self,
        runtime: &Runtime,
        world: &impl World,
        action: u32,
        out: &mut Vec<Command>,
    ) {
        self.engine_tags(runtime, world, action, false, out);
    }

    fn engine_tags(
        &mut self,
        runtime: &Runtime,
        world: &impl World,
        action: u32,
        enter: bool,
        out: &mut Vec<Command>,
    ) {
        let data = runtime.data();
        let (Some(arch), Some(cage)) = (
            data.archetypes.get(self.archetype as usize),
            data.cage_actions.get(action as usize),
        ) else {
            return;
        };
        let mut ctx = Ctx {
            rt: runtime,
            arch,
            world,
            now: world.now_ms(),
            brain: self,
            out,
        };
        if enter {
            ctx.cancel_every_tree();
        }
        ctx.engine_tags(action, cage, enter);
    }

    /// Tag activity `activity` of action `action`, which the engine runs, turns on (`enter`) or
    /// off as its branch condition starts or stops holding: its tag change applies, and the plan
    /// goes on (the `DisableBlock` branch of the mob block lists' `Block` action).
    pub fn engine_activity(
        &mut self,
        runtime: &Runtime,
        world: &impl World,
        (action, activity): (u32, usize),
        enter: bool,
        out: &mut Vec<Command>,
    ) {
        let data = runtime.data();
        let (Some(arch), Some(tags)) = (
            data.archetypes.get(self.archetype as usize),
            data.cage_actions
                .get(action as usize)
                .and_then(|cage| cage.tags.get(activity)),
        ) else {
            return;
        };
        let mut ctx = Ctx {
            rt: runtime,
            arch,
            world,
            now: world.now_ms(),
            brain: self,
            out,
        };
        ctx.tag_activity(TagOwner::Engine(action), activity, tags, enter);
    }

    /// The sim reports the end of the move of `slot`, or of a task of `slot` that has no end of
    /// its own (a looping fragment the engine ends, for example a waypoint task after its
    /// `Waypoint_Duration`; Inferred from the Patrol sub-tree, whose `POI_Waypoint_Loop` task
    /// loops and must end for the patrol to go on).
    pub fn report_motion(&mut self, slot: Slot, outcome: MotionOutcome) {
        if let Some(tree) = self.trees.iter_mut().find(|tree| tree.runs(slot)) {
            tree.motion = Some((slot, outcome));
        }
    }

    /// Cancels the executing plan (the sim interrupted the mob, for example a hit reaction); the
    /// next tick plans again.
    pub fn interrupt(&mut self, runtime: &Runtime, world: &impl World, out: &mut Vec<Command>) {
        let Some(arch) = runtime.data().archetypes.get(self.archetype as usize) else {
            return;
        };
        let mut ctx = Ctx {
            rt: runtime,
            arch,
            world,
            now: world.now_ms(),
            brain: self,
            out,
        };
        ctx.cancel_every_tree();
        for tree in &mut ctx.brain.trees {
            tree.planless = false;
        }
    }

    /// The value of a node parameter for this mob (the sim reads the fields of the nodes in
    /// [`Command`]s with it, for example a navigation node's `MaxSpeed`).
    pub fn resolve(&self, runtime: &Runtime, world: &impl World, param: &Param) -> Option<Value> {
        let arch = runtime.data().archetypes.get(self.archetype as usize)?;
        param.resolve(&board(runtime, arch, world, &self.facts))
    }

    /// Whether `condition` holds on the mob's blackboard.
    pub fn holds(&self, runtime: &Runtime, world: &impl World, condition: &Condition) -> bool {
        runtime
            .data()
            .archetypes
            .get(self.archetype as usize)
            .is_some_and(|arch| condition.holds(&board(runtime, arch, world, &self.facts)))
    }

    /// Bytes of the brain's state (inline and on the heap), for the memory budget.
    pub fn state_bytes(&self) -> usize {
        size_of::<Self>()
            + self.facts.capacity() * size_of::<(KeyId, Value)>()
            + self.tags.capacity() * size_of::<NameId>()
            + self.cooldowns.capacity() * size_of::<(NameId, u64)>()
            + self.limiters.capacity() * size_of::<(Slot, u64)>()
            + self.counts.capacity() * size_of::<(Slot, u32)>()
            + self.choices.capacity() * size_of::<Choice>()
            + self.delayed_tags.capacity() * size_of::<DelayedTag>()
            + self.entered_tags.capacity() * size_of::<EnteredTag>()
            + self.cooldown_times.capacity() * size_of::<(NameId, f64, f64)>()
            + self.trees.len() * size_of::<TreeRun>()
            + self.trees.iter().map(TreeRun::heap_bytes).sum::<usize>()
    }

    /// One AI tick: plan, then execute; commands go to `out`. `true` when a plan that sent a
    /// [`Command::Action`] out ended at once: the sim runs the commands and ticks again
    /// ([`MAX_PLANS_PER_TICK`] times at most), so that the next plan reads the world after the
    /// action. Planned again in the same tick it read the world before it: the Patrol sub-tree's
    /// `AdvanceWayPoint` went out four times for one arrival, which on a path of four or two
    /// points is the same point again (live 2026-11-23 23:15 to 23:17: a crawler of archetype
    /// 619 and a skeleton of archetype 608 stood 0.5 m from their first waypoint for minutes).
    pub fn tick(&mut self, runtime: &Runtime, world: &impl World, out: &mut Vec<Command>) -> bool {
        let Some(arch) = runtime.data().archetypes.get(self.archetype as usize) else {
            return false;
        };
        let now = world.now_ms();
        let mut ctx = Ctx {
            rt: runtime,
            arch,
            world,
            now,
            brain: self,
            out,
        };
        ctx.apply_delayed_tags();
        let mut again = false;
        for index in 0..ctx.brain.trees.len() {
            ctx.brain.running = index;
            again |= ctx.tick_tree();
        }
        again
    }
}

/// The blackboard of one mob as the conditions read it: the tree's facts, then the engine and
/// status effect keys, then the slice config.
struct Board<'a, W: World> {
    rt: &'a Runtime,
    arch: &'a Archetype,
    world: &'a W,
    facts: &'a [(KeyId, Value)],
}

impl<W: World> Board<'_, W> {
    /// The rest of the name of `key` after `prefix`: no other entry of the names has to hold it.
    fn after(&self, prefix: &str, key: KeyId) -> &str {
        &self.rt.data().key_name(key)[prefix.len()..]
    }
}

impl<W: World> Blackboard for Board<'_, W> {
    fn value(&self, key: KeyId) -> Option<Value> {
        if let Some((_, value)) = self.facts.iter().find(|(known, _)| *known == key) {
            return Some(*value);
        }
        let from_world = match self.rt.source(key) {
            KeySource::Tree => None,
            KeySource::Engine(engine) => self.world.engine_value(engine),
            // Inferred: the trees compare such a key with 2 to 17 only for an effect that stacks
            // so high (`AI_Gorilla_Boss_Dmg_*`, `StackMax` 20), and with 1 or `true` alone only
            // for one that does not stack.
            KeySource::StatusEffect => Some(Value::Int(i64::from(
                self.world
                    .effect_stacks(self.after(STATUS_EFFECT_PREFIX, key)),
            ))),
            KeySource::StatusCategory => Some(Value::Int(i64::from(
                self.world
                    .category_stacks(self.after(STATUS_CATEGORY_PREFIX, key)),
            ))),
        };
        from_world.or_else(|| self.arch.config_value(key))
    }

    fn text_of(&self, name: NameId) -> NameId {
        self.rt.one_case.get(name as usize).copied().unwrap_or(name)
    }

    fn dynamic_scale(&self) -> Option<f64> {
        self.world
            .engine_value(EngineKey::DynamicEntityScalar)
            .and_then(Value::as_number)
    }
}

/// One tick's working set.
struct Ctx<'a, 'b, W: World> {
    rt: &'a Runtime,
    arch: &'a Archetype,
    world: &'a W,
    now: u64,
    brain: &'b mut Brain,
    out: &'b mut Vec<Command>,
}

fn board<'a, W: World>(
    rt: &'a Runtime,
    arch: &'a Archetype,
    world: &'a W,
    facts: &'a [(KeyId, Value)],
) -> Board<'a, W> {
    Board {
        rt,
        arch,
        world,
        facts,
    }
}

impl<'a, W: World> Ctx<'a, '_, W> {
    fn data(&self) -> &'a AiData {
        self.rt.data()
    }

    /// The tree that plans and runs now.
    fn tree(&self) -> &TreeRun {
        &self.brain.trees[self.brain.running]
    }

    fn tree_mut(&mut self) -> &mut TreeRun {
        &mut self.brain.trees[self.brain.running]
    }

    /// One tick of the tree that runs now; `true` as [`Brain::tick`] says.
    fn tick_tree(&mut self) -> bool {
        let (slot, root) = (self.tree().slot, self.tree().root);
        let rings = self.clock_rings();
        for _ in 0..MAX_PLANS_PER_TICK {
            // A plan that cannot be cut is not planned against: no draw, no remembered choice
            // (Inferred; otherwise a UtilitySelector would fix its weighted pick while, for
            // example, the boar's Turn still runs).
            let idle = self.tree().active.is_empty();
            if idle && self.now < self.tree().plans_from_ms {
                return false;
            }
            if idle || self.interruptable() {
                self.watch();
                let finished = idle && (!self.tree().planless || self.reacting());
                if finished || rings || self.tree().anew {
                    let mut fresh = Vec::new();
                    let planned = self.plan(slot, root, &mut fresh).is_some();
                    let reacting = self.reacting();
                    self.tree_mut().planless = idle && !planned && !reacting;
                    if idle {
                        if !planned {
                            return false;
                        }
                        self.tree_mut().plan = fresh;
                    } else if planned && fresh != self.tree().plan {
                        if self.executing_differs(&fresh) {
                            self.cancel_plan();
                        }
                        self.tree_mut().plan = fresh;
                    }
                }
                if self.tree().planless {
                    return false;
                }
            }
            let sent = self.out.len();
            if self.exec(slot, root, None) == Status::Running {
                return false;
            }
            self.tree_mut().plan.clear();
            if self.out[sent..]
                .iter()
                .any(|command| matches!(command, Command::Action { .. }))
            {
                return true;
            }
        }
        false
    }

    /// Whether the mob plays a hit reaction or a move of its own, which its tree waits for.
    /// Observed on retail: the next move comes when it ends and not with the clock. Of 3,656 moves
    /// after a reaction, 77 % lie in the densest 0.1 s of their mob and reaction (28 % for attacks
    /// out of idle).
    fn reacting(&self) -> bool {
        self.world.engine_value(EngineKey::FullBodyReaction) == Some(Value::Bool(true))
    }

    /// Whether a running plan is made again now: once in each `m_autoEvaluationFrequency`. The
    /// clock runs free: no move, hit or new target starts it again, and the next second counts from
    /// the tick it rang in.
    ///
    /// Observed on 299 kinds of retail mobs, attacks that follow idle or strafe: whatever comes
    /// between two of them in a fight, 52 % of those 3 to 5 s apart and 49 % of those 6 to 10 s
    /// apart lie within 75 ms of a whole count of 1.018 s (15 % by chance). Inferred: the period is
    /// one second and the rest of a server tick.
    ///
    /// The first ring falls anywhere in the first period, as each retail mob has its own phase.
    fn clock_rings(&mut self) -> bool {
        let every = f64::from(self.arch.auto_evaluation_s.unwrap_or(EVALUATION_S));
        let last = match self.tree().evaluated_ms.get() {
            Some(last) => last,
            None => {
                let mut phase = self.brain.rng;
                self.now.saturating_sub(ms_of(phase.range(0.0, every)))
            }
        };
        let rings = self.now.saturating_sub(last) >= ms_of(every);
        self.tree_mut().evaluated_ms = Deadline(if rings { self.now } else { last });
        rings
    }

    /// Reads the facts whose change starts a plan from zero: `Has_Target`, and the slice's own
    /// (`m_autoEvaluateBlackboardVariables`). Inferred: without it a mob that lost its target
    /// stays in its fight, whose gate has no continuation. Observed: this does not wait for the
    /// clock ([`Self::clock_rings`]). 2,322 of 3,308 retail mobs that got a target started the next
    /// action within 0.1 s, and an idle mob whose slice names `Last_Damage_Pos` starts an attack 5
    /// times as often in the tick of a hit as later (3.3 against 0.65 a second); one whose slice
    /// does not name it, no more often.
    fn watch(&mut self) {
        let board = board(self.rt, self.arch, self.world, &self.brain.facts);
        let facts = std::iter::once(self.world.engine_value(EngineKey::HasTarget))
            .chain(self.arch.auto_evaluate.iter().map(|key| board.value(*key)));
        let watched: Vec<Option<Value>> = facts.collect();
        let tree = self.tree_mut();
        tree.anew = watched != tree.watched;
        tree.watched = watched;
    }

    fn holds(&self, group: &ConditionGroup) -> bool {
        group.holds(&board(self.rt, self.arch, self.world, &self.brain.facts))
    }

    fn number(&self, param: &Param) -> Option<f64> {
        param.number(&board(self.rt, self.arch, self.world, &self.brain.facts))
    }

    fn resolve(&self, param: &Param) -> Option<Value> {
        param.resolve(&board(self.rt, self.arch, self.world, &self.brain.facts))
    }

    /// Milliseconds from now after a random time between two parameters (seconds).
    fn random_end(&mut self, min: &Param, max: &Param) -> Option<u64> {
        let (min, max) = (self.number(min)?, self.number(max)?);
        Some(self.random_until(min, max))
    }

    /// Milliseconds from now after a random time between `min` and `max` seconds.
    fn random_until(&mut self, min: f64, max: f64) -> u64 {
        let seconds = self.brain.rng.range(min, max).max(0.0);
        // A whole number of milliseconds; the trees hold times below an hour.
        self.now + ms_of(seconds)
    }

    fn cooldown_active(&self, name: NameId) -> bool {
        self.brain.cooldown_until(name, self.now).is_some()
    }

    fn set_cooldown(&mut self, spec: &crate::node::CooldownSpec) {
        let overridden = self
            .brain
            .cooldown_times
            .iter()
            .find(|(name, _, _)| *name == spec.name)
            .map(|(_, min, max)| (*min, *max));
        let until = match overridden {
            Some((min, max)) => Some(self.random_until(min, max)),
            None => self.random_end(&spec.min, &spec.max),
        };
        let Some(until) = until else {
            return;
        };
        let running = self.brain.cooldown_until(spec.name, self.now);
        let until = match (spec.override_rule, running) {
            (crate::node::CooldownOverride::Never, Some(running)) => running,
            (crate::node::CooldownOverride::KeepLongest, Some(running)) => until.max(running),
            (crate::node::CooldownOverride::KeepShortest, Some(running)) => until.min(running),
            _ => until,
        };
        match self
            .brain
            .cooldowns
            .iter_mut()
            .find(|(known, _)| *known == spec.name)
        {
            Some(entry) => entry.1 = until,
            None => self.brain.cooldowns.push((spec.name, until)),
        }
    }

    fn count(&self, slot: Slot) -> u32 {
        self.brain
            .counts
            .iter()
            .find(|(known, _)| *known == slot)
            .map_or(0, |(_, count)| *count)
    }

    fn add_count(&mut self, slot: Slot) {
        match self
            .brain
            .counts
            .iter_mut()
            .find(|(known, _)| *known == slot)
        {
            Some(entry) => entry.1 += 1,
            None => self.brain.counts.push((slot, 1)),
        }
    }

    fn set_tag(&mut self, tag: NameId, set: bool) {
        if self.brain.set_tag(tag, set) {
            self.out.push(Command::Tag { tag, set });
        }
    }

    fn apply_delayed_tags(&mut self) {
        let now = self.now;
        let due: Vec<DelayedTag> = self
            .brain
            .delayed_tags
            .iter()
            .copied()
            .filter(|delayed| delayed.at_ms <= now)
            .collect();
        self.brain
            .delayed_tags
            .retain(|delayed| delayed.at_ms > now);
        for delayed in due {
            self.set_tag(delayed.tag, delayed.set);
        }
    }

    fn tag_effect(&mut self, tag: NameId, effect: TagEffect, delay_s: f32) {
        let Some(set) = effect.sets() else {
            return;
        };
        if delay_s > 0.0 {
            self.brain.delayed_tags.push(DelayedTag {
                at_ms: self.now + ms_of(f64::from(delay_s)),
                tag,
                set,
                marked_by: None,
            });
        } else {
            self.set_tag(tag, set);
        }
    }

    /// The tag activities of the engine's action `action` start (`enter`) or end; a reaction that
    /// ends takes its hit with it.
    fn engine_tags(&mut self, action: u32, cage: &CageAction, enter: bool) {
        let tags = self.brain.tags.clone();
        let has_tag = |tag: NameId| tags.contains(&tag);
        let hit = self.brain.hit_facts();
        for (index, activity) in cage.tags.iter().enumerate() {
            if activity.condition.holds_hit(&has_tag, hit) {
                self.tag_activity(TagOwner::Engine(action), index, activity, enter);
            }
        }
        if !enter {
            self.brain
                .reacting
                .take_if(|(reaction, _)| *reaction == action);
        }
    }

    /// Tag activity `index` of the action `owner` plays starts (`enter`) or ends. Observed (the
    /// client's `SetMannequinTag`): the start (`FUN_142b9ff30`) keeps the tag of the case that
    /// holds then and applies its `OnEnter`; the end (`FUN_142b9f380`) applies the `OnExit` of
    /// the case that holds at the end to that same tag. The cases read the tags as they are now,
    /// so an activity sees what the one before it set (Inferred: a boss `Reaction` sets `Phase2`,
    /// and its next activity clears `Phase1` only while the mob has `Phase2`).
    fn tag_activity(&mut self, owner: TagOwner, index: usize, activity: &TagActivity, enter: bool) {
        let tags = &self.brain.tags;
        let hit = match owner {
            TagOwner::Engine(_) => self.brain.hit_facts(),
            TagOwner::Leaf(_) => HitFacts::default(),
        };
        let Some(case) = activity
            .case(|condition| condition.holds_hit(&|tag| tags.contains(&tag), hit))
            .cloned()
        else {
            return;
        };
        let known = |entered: &EnteredTag| entered.owner == owner && entered.activity == index;
        if enter {
            self.brain.entered_tags.retain(|entered| !known(entered));
            let ends = |(_, case): &(CageCondition, TagCase)| case.on_exit != TagEffect::NoEffect;
            if activity.cases.iter().any(ends) {
                self.brain.entered_tags.push(EnteredTag {
                    owner,
                    activity: index,
                    tag: case.tag,
                });
            }
            self.tag_effect(case.tag, case.on_enter, case.delay_s);
        } else if let Some(at) = self.brain.entered_tags.iter().position(known) {
            let tag = self.brain.entered_tags.swap_remove(at).tag;
            // A tag of a reaction that ends before its delay does not come later.
            if matches!(owner, TagOwner::Engine(_)) && case.on_exit.sets() == Some(false) {
                self.brain
                    .delayed_tags
                    .retain(|delayed| delayed.tag != tag || delayed.marked_by.is_some());
            }
            self.tag_effect(tag, case.on_exit, 0.0);
        }
    }

    /// Lines up the tag activities of `action` in branches that wait for a marker of the
    /// fragment that node `slot` starts now: each turns on with its marker and off at the
    /// marker's end (`Light_Fuse` of `risen_combat.actionlist`: `LitFuse` at
    /// `LightFuseMarker`).
    fn mark_tags(&mut self, slot: Slot, action: &CageAction) {
        let Some(named) = self.rt.marker_clip else {
            return;
        };
        let data = self.data();
        let tags = &self.brain.tags;
        let has_tag = |tag: NameId| tags.contains(&tag);
        let after = |seconds: f32| self.now + ms_of(f64::from(seconds));
        let mut waiting = Vec::new();
        for activity in &action.tags {
            if activity.condition.holds(&has_tag) {
                continue;
            }
            let branches = markers_of(action, &has_tag, named).filter(|window| {
                let has_marker = |marker: NameId| data.same_text(marker, window.marker);
                activity.condition.holds_marked(&has_tag, &has_marker)
            });
            for window in branches {
                let has_marker = |marker: NameId| data.same_text(marker, window.marker);
                let Some(case) =
                    activity.case(|condition| condition.holds_marked(&has_tag, &has_marker))
                else {
                    continue;
                };
                let begin_ms = after(window.start_s);
                let changes = [
                    (case.on_enter, Some(window.start_s + case.delay_s), None),
                    (case.on_exit, window.end_s, Some(begin_ms)),
                ];
                waiting.extend(changes.into_iter().filter_map(
                    |(effect, at_s, ends_branch_of_ms)| {
                        Some(DelayedTag {
                            at_ms: at_s.map_or(u64::MAX, after),
                            tag: case.tag,
                            set: effect.sets()?,
                            marked_by: Some(Marked {
                                slot,
                                ends_branch_of_ms,
                            }),
                        })
                    },
                ));
            }
        }
        self.brain.delayed_tags.extend(waiting);
    }

    /// Node `slot` ends: its markers come no more, and its branches that are on turn off.
    fn end_marked_tags(&mut self, slot: Slot) {
        let now = self.now;
        let mut ended = Vec::new();
        self.brain.delayed_tags.retain(|delayed| {
            let Some(marked) = delayed.marked_by.filter(|marked| marked.slot == slot) else {
                return true;
            };
            if marked.ends_branch_of_ms.is_some_and(|began| began <= now) {
                ended.push((delayed.tag, delayed.set));
            }
            false
        });
        for (tag, set) in ended {
            self.set_tag(tag, set);
        }
    }

    fn cage_action(&self, task: NameId) -> Option<(u32, &'a CageAction)> {
        let data = self.data();
        let grid = data.grids.get(self.arch.grid? as usize)?;
        let index = grid.action(task)?;
        Some((index, data.cage_actions.get(index as usize)?))
    }

    /// The CAGE task a node's `ActionName` names for this mob.
    fn task(&self, task: &Param) -> Option<NameId> {
        match self.resolve(task)? {
            Value::Text(task) => Some(task),
            _ => None,
        }
    }

    fn nav_config(&self, kind: Option<NameId>) -> Option<usize> {
        self.arch.nav_config(kind?)
    }

    /// whether `nav` is a run at the target whose config picks a point toward the mob itself.
    /// only the crawler's `RunToTarget_Faster` (0.5 to 1.5 m) is one. its tree has a plain
    /// `RunToTarget` after it, and retail crawlers of that branch run in at that config's 1.5
    /// m/s and lunge from 4.0 m (376 lunges). so the run does not plan (Inferred: where the
    /// client drops it is Unknown). with it our crawler stood and lunged from 20 m
    fn runs_at_itself(&self, nav: &NavigationParams) -> bool {
        nav.nav_key.is_none()
            && nav.motion.select_position.is_none()
            && self
                .nav_config(nav.motion.nav_config)
                .and_then(|config| self.arch.nav_configs[config].select_position.as_ref())
                .is_some_and(|pick| {
                    pick.origin == PositionType::Own
                        && pick.anchor == PositionType::Own
                        && self.number(&pick.direction) != Some(ANCHOR_TO_ORIGIN)
                })
            && self
                .task(&nav.cage.task)
                .is_some_and(|task| self.rt.data().name(task) == COMBAT_RUN_TASK)
    }

    fn clearance(&self, ray: &crate::node::NavRayCast) -> bool {
        let distance = self.number(&ray.distance).unwrap_or(0.0);
        if distance <= 0.0 {
            return true;
        }
        let direction = self.number(&ray.direction).unwrap_or(0.0);
        let from_wall = self.number(&ray.distance_from_wall).unwrap_or(0.0);
        self.world.nav_clearance(direction, distance, from_wall)
    }

    // ---- planning ----

    /// Plans node `id` at `slot`; its choices go to `choices`. `None`: it does not plan.
    fn plan(&mut self, slot: Slot, id: NodeId, choices: &mut Vec<(Slot, u16)>) -> Option<f32> {
        let kind = &self.rt.data().node(id).kind;
        if kind.targeting().is_none() {
            return self.plan_node(slot, id, choices);
        }
        self.world.scope_targets(Some(id));
        // Inferred: a node whose profile picks nobody does not plan, so a throw at a target
        // beyond 10 m waits for one. An action that plays goes on.
        let plays = !kind.is_decorator() && self.state(slot).is_some();
        let planned = (plays || self.world.finds_targets())
            .then(|| self.plan_node(slot, id, choices))
            .flatten();
        self.world.scope_targets(None);
        planned
    }

    fn plan_node(&mut self, slot: Slot, id: NodeId, choices: &mut Vec<(Slot, u16)>) -> Option<f32> {
        let data = self.rt.data();
        let node = data.node(id);
        let utility = match &node.kind {
            NodeKind::Sequencer(_) | NodeKind::ForEachTarget { .. } | NodeKind::Parallel { .. } => {
                self.plan_all(slot, id, choices, false)
            }
            NodeKind::PermissiveSequencer(_) => self.plan_all(slot, id, choices, true),
            NodeKind::Selector(_) => self.plan_first(slot, id, choices),
            NodeKind::UtilitySelector { .. } => self.plan_utility(slot, id, choices),
            NodeKind::SubTree { root, .. } => {
                root.and_then(|root| self.plan(slot_of(slot, 0), root, choices))
            }
            kind if kind.is_decorator() => match kind.child() {
                Some(child) if self.gate_passes(slot, kind) => {
                    self.plan_child(slot, child, choices, kind)
                }
                _ => None,
            },
            leaf => self.gate_passes(slot, leaf).then_some(node.utility),
        };
        utility.map(|value| value.max(node.utility))
    }

    fn plan_child(
        &mut self,
        slot: Slot,
        child: NodeId,
        choices: &mut Vec<(Slot, u16)>,
        kind: &NodeKind,
    ) -> Option<f32> {
        let mark = choices.len();
        let planned = self.plan(slot_of(slot, 0), child, choices);
        if planned.is_none() {
            choices.truncate(mark);
            if let NodeKind::AlwaysSucceed {
                during_evaluation: true,
                ..
            } = kind
            {
                return Some(0.0);
            }
        }
        planned
    }

    fn plan_all(
        &mut self,
        slot: Slot,
        id: NodeId,
        choices: &mut Vec<(Slot, u16)>,
        permissive: bool,
    ) -> Option<f32> {
        let children = self.rt.data().children(id);
        let mut best: f32 = 0.0;
        let mut planned = !permissive;
        for (index, child) in children.iter().enumerate() {
            let mark = choices.len();
            match self.plan(slot_of(slot, index), *child, choices) {
                Some(utility) => {
                    planned = true;
                    best = best.max(utility);
                }
                None if permissive => {
                    choices.truncate(mark);
                    choices.push((slot_of(slot, index), SKIPPED_CHILD));
                }
                None => return None,
            }
        }
        planned.then_some(best)
    }

    fn plan_first(
        &mut self,
        slot: Slot,
        id: NodeId,
        choices: &mut Vec<(Slot, u16)>,
    ) -> Option<f32> {
        let children = self.rt.data().children(id);
        for (index, child) in children.iter().enumerate() {
            let mark = choices.len();
            if let Some(utility) = self.plan(slot_of(slot, index), *child, choices) {
                choices.insert(mark, (slot, u16::try_from(index).unwrap_or(u16::MAX)));
                return Some(utility);
            }
            choices.truncate(mark);
        }
        None
    }

    fn plan_utility(
        &mut self,
        slot: Slot,
        id: NodeId,
        choices: &mut Vec<(Slot, u16)>,
    ) -> Option<f32> {
        let data = self.rt.data();
        let NodeKind::UtilitySelector {
            method,
            top_n,
            preserve_if_no_change,
            always_preserve,
            ..
        } = data.node(id).kind
        else {
            return None;
        };
        let children = data.children(id);
        let mut candidates: Vec<Candidate> = Vec::new();
        for (index, child) in children.iter().enumerate() {
            let mut own = Vec::new();
            if let Some(utility) = self.plan(slot_of(slot, index), *child, &mut own) {
                candidates.push((u16::try_from(index).unwrap_or(u16::MAX), utility, own));
            }
        }
        if candidates.is_empty() {
            return None;
        }
        let signature = candidates
            .iter()
            .fold(ROOT_SLOT, |hash, (index, utility, _)| {
                slot_of(
                    slot_of(hash, usize::from(*index)),
                    utility.to_bits() as usize,
                )
            });
        let has = |child: u16| candidates.iter().any(|(index, _, _)| *index == child);
        let executing = self.tree().active.iter().any(|active| active.slot == slot);
        let current = self
            .tree()
            .plan
            .iter()
            .find(|(known, _)| *known == slot)
            .map(|(_, child)| *child);
        let remembered = self
            .brain
            .choices
            .iter()
            .find(|choice| choice.slot == slot)
            .copied();
        let chosen = if let Some(child) =
            current.filter(|child| always_preserve && executing && has(*child))
        {
            child
        } else if let Some(choice) = remembered.filter(|choice| {
            preserve_if_no_change && executing && choice.signature == signature && has(choice.child)
        }) {
            choice.child
        } else {
            self.draw(&candidates, method, top_n)
        };
        match self
            .brain
            .choices
            .iter_mut()
            .find(|choice| choice.slot == slot)
        {
            Some(choice) => {
                choice.signature = signature;
                choice.child = chosen;
            }
            None => self.brain.choices.push(Choice {
                slot,
                signature,
                child: chosen,
            }),
        }
        let (_, utility, own) = candidates
            .into_iter()
            .find(|(index, _, _)| *index == chosen)?;
        choices.push((slot, chosen));
        choices.extend(own);
        Some(utility)
    }

    /// The UtilitySelector pick (Observed, `FUN_1426355b0`): candidates sorted by utility;
    /// `Top1` takes the highest; `WeightedRandom` draws `r` in `[0, 1)` and walks down from the
    /// highest of the top `n`, adding utilities, until the sum passes `r` times their total.
    /// Equal utilities keep child order, so the last child wins a tie of `Top1`: the client sorts
    /// up to 32 candidates by insertion (Observed, `FUN_1426322f0`).
    fn draw(&mut self, candidates: &[Candidate], method: SelectionMethod, top_n: u64) -> u16 {
        let mut sorted: Vec<(u16, f32)> = candidates
            .iter()
            .map(|(index, utility, _)| (*index, *utility))
            .collect();
        sorted.sort_by(|left, right| left.1.total_cmp(&right.1));
        match method {
            SelectionMethod::Top => sorted.last().map_or(0, |(index, _)| *index),
            SelectionMethod::WeightedRandom => {
                let take = usize::try_from(top_n)
                    .unwrap_or(usize::MAX)
                    .min(sorted.len());
                let top = &sorted[sorted.len() - take..];
                let total: f32 = top.iter().map(|(_, utility)| utility).sum();
                let goal = self.brain.rng.unit() * total;
                let mut sum = 0.0;
                for (index, utility) in top.iter().rev() {
                    sum += utility;
                    if sum > goal {
                        return *index;
                    }
                }
                top.first().map_or(0, |(index, _)| *index)
            }
        }
    }

    /// Whether the conditions `group` picks from condition decorator `kind` hold; `None` when it
    /// has none.
    fn group_holds(&self, kind: &NodeKind, group: fn(&Gates) -> &ConditionGroup) -> Option<bool> {
        match kind {
            NodeKind::BlackboardCondition { gates, .. } => {
                let group = group(gates);
                (!group.is_empty()).then(|| self.holds(group))
            }
            NodeKind::EntityQuery { params, .. } => {
                let group = group(&params.gates);
                (!group.is_empty()).then(|| self.holds(group))
            }
            NodeKind::DistanceCondition {
                gates,
                vertical_offset,
                vertical_threshold,
                allow_dynamic_scaling,
                ..
            } => {
                let group = group(gates);
                (!group.is_empty()).then(|| {
                    self.distance_holds(
                        group,
                        vertical_offset,
                        vertical_threshold,
                        *allow_dynamic_scaling,
                    )
                })
            }
            _ => None,
        }
    }

    /// Whether a running condition decorator goes on: its continuation conditions hold.
    fn continues(&self, kind: &NodeKind) -> bool {
        self.group_holds(kind, |gates| &gates.continuation)
            .unwrap_or(true)
    }

    /// The plan-time check of a decorator or leaf class at `slot`.
    fn gate_passes(&mut self, slot: Slot, kind: &NodeKind) -> bool {
        // a condition that runs is planned again by its continuation, not its entry. Observed:
        // the client's plan check of all three condition nodes (`FUN_14264df10`) reads the entry
        // group (0x1c0) only when the node is not in the executing plan, else 0x1e8. a plan
        // from zero has no executing plan ([`Self::watch`])
        if is_condition(kind) && !self.tree().anew && self.state(slot).is_some() {
            return self.continues(kind);
        }
        match kind {
            NodeKind::BlackboardCondition { gates, .. } => self.holds(&gates.entry),
            NodeKind::DistanceCondition {
                gates,
                vertical_offset,
                vertical_threshold,
                allow_dynamic_scaling,
                ..
            } => self.distance_holds(
                &gates.entry,
                vertical_offset,
                vertical_threshold,
                *allow_dynamic_scaling,
            ),
            NodeKind::EntityQuery { params, .. } => {
                let board = board(self.rt, self.arch, self.world, &self.brain.facts);
                self.world.entity_query(params, &board)
            }
            NodeKind::Cooldown { cooldown, .. } => !self.cooldown_active(cooldown.name),
            NodeKind::IsCooldownActive { name, invert, .. } => {
                self.cooldown_active(*name) != *invert
            }
            NodeKind::MannequinTag { tag, invert, .. } => self.brain.has_tag(*tag) != *invert,
            NodeKind::FrequencyLimiter { .. } => self
                .brain
                .limiters
                .iter()
                .find(|(known, _)| *known == slot)
                .is_none_or(|(_, until)| self.now >= *until),
            NodeKind::CountLimiter { max, .. } => self
                .number(max)
                .is_some_and(|max| f64::from(self.count(slot)) < max),
            NodeKind::VariableExists { key, invert, .. } => {
                let board = board(self.rt, self.arch, self.world, &self.brain.facts);
                board.value(*key).is_some() != *invert
            }
            NodeKind::RandomChance { rate, .. } => {
                let Some(rate) = self.number(rate) else {
                    return false;
                };
                f64::from(self.brain.rng.unit()) < rate
            }
            NodeKind::VisibilityRaycast {
                start, end, offset, ..
            } => {
                let Some(from) = self.world.position(*start) else {
                    return false;
                };
                // The client reads `OffsetLength` for this end alone (`FUN_14265bdb0`).
                if *end == PositionType::AboveStartPosition {
                    return self
                        .number(offset)
                        .is_some_and(|height| self.world.open_above(from, height as f32));
                }
                self.world
                    .position(*end)
                    .is_some_and(|to| self.world.line_of_sight(from, to))
            }
            NodeKind::ManualTargeting { key, .. } => self
                .resolve(&Param::of_key(*key))
                .and_then(Value::as_vec3)
                .is_some(),
            NodeKind::Cage(cage) => {
                (cage.nav_ray_cast.check_at_execution || self.clearance(&cage.nav_ray_cast))
                    && (self.state(slot).is_some()
                        || self
                            .task(&cage.task)
                            .and_then(|task| self.cage_action(task))
                            .is_none_or(|(_, action)| self.world.can_play(action)))
            }
            NodeKind::Navigation(nav) => {
                !self.runs_at_itself(nav)
                    && (nav.cage.nav_ray_cast.check_at_execution
                        || self.clearance(&nav.cage.nav_ray_cast))
                    && (nav.motion.select_position.is_some()
                        || nav.nav_key.is_none_or(|key| {
                            self.resolve(&Param::of_key(key))
                                .and_then(Value::as_vec3)
                                .is_some()
                        }))
            }
            NodeKind::Strafe(strafe) => {
                strafe.cage.nav_ray_cast.check_at_execution
                    || self.clearance(&strafe.cage.nav_ray_cast)
            }
            NodeKind::SelectWaypoint => self.world.has_patrol(),
            _ => true,
        }
    }

    /// `DistanceCondition`: the left operand is a position, the right a distance; the distance
    /// is the horizontal one from the mob (the client logs "Left operand cannot resolve to
    /// Vector3" and "Right operand cannot resolve to float"). For a point whose height
    /// difference minus `VerticalOffset` is beyond `VerticalThreshold`, the distance counts the
    /// height too (Inferred). Evidence: no retail mob reset in 53 fights of three captures
    /// (newchar-retail, newchar-linux, general-other-01; the tutorial club sailor fought 3.7 m
    /// off its home's height 29 m away), and retail resets came 61 to 73 m from where the mob
    /// started, so a height gap alone does not pass a leash (live 2026-10-31: the earlier rule,
    /// "farther" always holds beyond the threshold, reset Janszoon 25 m from his waypoint and
    /// 2.1 m below it, his leash 45 m); and `ResetToHome`'s `Spawn_Pos GreaterThan 1.0` with a
    /// 2 m threshold must hold for Janszoon 37 m from his spawn and 2.3 m below it, so that he
    /// walks home (live 2026-10-29).
    fn distance_holds(
        &self,
        group: &ConditionGroup,
        vertical_offset: &Param,
        vertical_threshold: &Param,
        allow_dynamic_scaling: bool,
    ) -> bool {
        let Some(own) = self.world.position(PositionType::Own) else {
            return false;
        };
        let board = board(self.rt, self.arch, self.world, &self.brain.facts);
        let offset = vertical_offset.number(&board).unwrap_or(0.0);
        let threshold = vertical_threshold.number(&board);
        let check = |condition: &crate::value::Condition| {
            let Some(point) = condition.left.resolve(&board).and_then(Value::as_vec3) else {
                return false;
            };
            let Some(right) = condition.right.resolve(&board) else {
                return false;
            };
            let right = if allow_dynamic_scaling {
                condition.scaled(right, &board)
            } else {
                right
            };
            let dx = f64::from(point[0] - own[0]);
            let dy = f64::from(point[1] - own[1]);
            let rise = f64::from(point[2] - own[2]) - offset;
            let within = threshold.is_none_or(|limit| rise.abs() <= limit);
            let distance = if within {
                dx.hypot(dy)
            } else {
                dx.hypot(dy).hypot(rise)
            };
            // Distances of a few hundred metres.
            condition.op.compare(Value::Float(distance as f32), right)
        };
        if group.any {
            group.conditions.is_empty() || group.conditions.iter().any(check)
        } else {
            group.conditions.iter().all(check)
        }
    }

    // ---- execution ----

    fn state(&self, slot: Slot) -> Option<State> {
        self.tree()
            .active
            .iter()
            .find(|active| active.slot == slot)
            .map(|active| active.state)
    }

    fn set_state(&mut self, slot: Slot, node: NodeId, state: State) {
        match self
            .tree_mut()
            .active
            .iter_mut()
            .find(|active| active.slot == slot)
        {
            Some(active) => active.state = state,
            None => self.tree_mut().active.push(Active { slot, node, state }),
        }
    }

    fn remove(&mut self, slot: Slot) {
        self.tree_mut().active.retain(|active| active.slot != slot);
    }

    fn interruptable(&self) -> bool {
        let data = self.rt.data();
        self.tree()
            .active
            .iter()
            .all(|active| data.node(active.node).interruptable)
    }

    /// The child a selector chose when the plan was made.
    /// Whether plan `fresh` takes another child than the executing one at a selector that
    /// executes. A choice of a node that does not execute yet (a later step of a sequence) is no
    /// change of the executing plan: the weighted draw of such a UtilitySelector differs from
    /// tick to tick.
    fn executing_differs(&self, fresh: &[(Slot, u16)]) -> bool {
        let data = self.rt.data();
        self.tree().active.iter().any(|active| {
            let State::Index(index) = active.state else {
                return false;
            };
            matches!(
                data.node(active.node).kind,
                NodeKind::Selector(_) | NodeKind::UtilitySelector { .. }
            ) && !fresh
                .iter()
                .any(|(slot, child)| *slot == active.slot && u32::from(*child) == index)
        })
    }

    fn planned_choice(&self, slot: Slot) -> Option<u16> {
        self.tree()
            .plan
            .iter()
            .find(|(known, _)| *known == slot)
            .map(|(_, child)| *child)
    }

    fn exec(&mut self, slot: Slot, id: NodeId, target: Option<u32>) -> Status {
        if self.rt.data().node(id).kind.targeting().is_none() {
            return self.exec_node(slot, id, target);
        }
        self.world.scope_targets(Some(id));
        let status = self.exec_node(slot, id, target);
        self.world.scope_targets(None);
        status
    }

    fn exec_node(&mut self, slot: Slot, id: NodeId, target: Option<u32>) -> Status {
        let data = self.rt.data();
        let kind = &data.node(id).kind;
        match kind {
            NodeKind::Sequencer(_)
            | NodeKind::PermissiveSequencer(_)
            | NodeKind::ForEachTarget { .. } => {
                let permissive = matches!(kind, NodeKind::PermissiveSequencer(_));
                let each = matches!(kind, NodeKind::ForEachTarget { .. });
                let children = data.children(id);
                let (mut index, mut resumed) = match self.state(slot) {
                    Some(State::Index(index)) => (index as usize, true),
                    _ => (0, false),
                };
                loop {
                    let Some(child) = children.get(index) else {
                        self.remove(slot);
                        return Status::Success;
                    };
                    // A child the plan dropped does not run; one that runs already goes on.
                    let skipped = permissive
                        && !std::mem::take(&mut resumed)
                        && self.planned_choice(slot_of(slot, index)) == Some(SKIPPED_CHILD);
                    if skipped {
                        index += 1;
                        continue;
                    }
                    self.set_state(slot, id, State::Index(index as u32));
                    let target = if each {
                        u32::try_from(index).ok()
                    } else {
                        target
                    };
                    match self.exec(slot_of(slot, index), *child, target) {
                        Status::Running => return Status::Running,
                        Status::Failure => {
                            self.remove(slot);
                            return Status::Failure;
                        }
                        Status::Success => index += 1,
                    }
                }
            }
            NodeKind::Selector(_) | NodeKind::UtilitySelector { .. } => {
                let choice = match self.state(slot) {
                    Some(State::Index(index)) => Some(index),
                    _ => self.planned_choice(slot).map(u32::from),
                };
                let Some(child) =
                    choice.and_then(|index| data.children(id).get(index as usize).copied())
                else {
                    self.remove(slot);
                    return Status::Failure;
                };
                let index = choice.unwrap_or_default();
                self.set_state(slot, id, State::Index(index));
                let status = self.exec(slot_of(slot, index as usize), child, target);
                if status != Status::Running {
                    self.remove(slot);
                }
                status
            }
            NodeKind::Parallel {
                completion_mode, ..
            } => self.exec_parallel(slot, id, completion_mode, target),
            NodeKind::SubTree { root, .. } => {
                let recorded = !data.node(id).interruptable;
                if recorded {
                    self.set_state(slot, id, State::Entered);
                }
                let status = match root {
                    Some(root) => self.exec(slot_of(slot, 0), *root, target),
                    None => Status::Failure,
                };
                if status != Status::Running {
                    self.remove(slot);
                }
                status
            }
            kind if kind.is_decorator() => self.exec_decorator(slot, id, target),
            _ => self.exec_leaf(slot, id, target),
        }
    }

    fn exec_parallel(
        &mut self,
        slot: Slot,
        id: NodeId,
        mode: &Param,
        target: Option<u32>,
    ) -> Status {
        let data = self.rt.data();
        let children = data.children(id);
        let mode = self.number(mode).map_or(COMPLETION_ALL, |mode| mode as i64);
        if children.len() as u32 > MAX_PARALLEL_CHILDREN {
            return Status::Failure;
        }
        let (mut finished, mut failed) = match self.state(slot) {
            Some(State::Parallel { finished, failed }) => (finished, failed),
            _ => (0, 0),
        };
        self.set_state(slot, id, State::Parallel { finished, failed });
        for (index, child) in children.iter().enumerate() {
            let bit = 1 << index;
            if finished & bit != 0 {
                continue;
            }
            match self.exec(slot_of(slot, index), *child, target) {
                Status::Running => {}
                Status::Success => finished |= bit,
                Status::Failure => {
                    finished |= bit;
                    failed |= bit;
                }
            }
        }
        let all = if children.len() == u64::BITS as usize {
            u64::MAX
        } else {
            (1u64 << children.len()) - 1
        };
        let done = match mode {
            COMPLETION_FIRST if finished != 0 => Some(if failed != 0 {
                Status::Failure
            } else {
                Status::Success
            }),
            COMPLETION_ANY if finished & !failed != 0 => Some(Status::Success),
            COMPLETION_ALL | COMPLETION_FIRST | COMPLETION_ANY if finished == all => Some(
                if failed == 0 || (mode == COMPLETION_ANY && failed != all) {
                    Status::Success
                } else {
                    Status::Failure
                },
            ),
            _ => None,
        };
        match done {
            Some(status) => {
                for (index, child) in children.iter().enumerate() {
                    if finished & (1 << index) == 0 {
                        self.cancel_tree(slot_of(slot, index), *child);
                    }
                }
                self.remove(slot);
                status
            }
            None => {
                self.set_state(slot, id, State::Parallel { finished, failed });
                Status::Running
            }
        }
    }

    fn exec_decorator(&mut self, slot: Slot, id: NodeId, target: Option<u32>) -> Status {
        let data = self.rt.data();
        let node = data.node(id);
        let kind = &node.kind;
        let recorded = !node.interruptable || has_execution_state(kind) || is_condition(kind);
        let fresh = self.state(slot).is_none();
        if fresh {
            let state = self.enter(id, kind);
            if recorded {
                self.set_state(slot, id, state);
            }
        }
        let held = fresh || self.plays_to_its_end();
        if let Some(status) = self.stop_check(slot, kind, held) {
            if let Some(child) = kind.child() {
                self.cancel_tree(slot_of(slot, 0), child);
            }
            return self.leave(slot, id, status, true);
        }
        let Some(child) = kind.child() else {
            return self.leave(slot, id, Status::Failure, false);
        };
        let mut status = self.exec(slot_of(slot, 0), child, target);
        if status == Status::Success
            && let Some(State::Repeat { left, until }) = self.state(slot)
        {
            let more_time = until.get().is_some_and(|until| self.now < until);
            if left > 1 || more_time {
                self.set_state(
                    slot,
                    id,
                    State::Repeat {
                        left: left - 1,
                        until,
                    },
                );
                let mut fresh = Vec::new();
                if self.plan(slot_of(slot, 0), child, &mut fresh).is_none() {
                    return self.leave(slot, id, Status::Failure, false);
                }
                self.tree_mut()
                    .plan
                    .retain(|(known, _)| !fresh.iter().any(|(slot, _)| slot == known));
                self.tree_mut().plan.extend(fresh);
                status = Status::Running;
            }
        }
        if status == Status::Running {
            self.count_strafe(slot, id, child);
            return Status::Running;
        }
        self.leave(slot, id, status, false)
    }

    /// Counts the time since the last tick once more for a Timer whose child strafes: such a timer
    /// ends at half its time.
    ///
    /// Observed on 79 kinds of retail mobs: the longest strafes last 0.41 to 0.47 of the timer's
    /// maximum, those of a timer of one second 0.5 s; idle and navigation under a timer last its
    /// whole time. Observed in the client: a Timer adds the tick's time each time a node below it
    /// reports that it still runs (`FUN_14265c5e0`), so two reports in one tick count twice.
    /// Inferred: a `StrafeAction` reports for its CAGE base and for its own motion.
    fn count_strafe(&mut self, slot: Slot, id: NodeId, child: NodeId) {
        let Some(State::Timer { until, counted }) = self.state(slot) else {
            return;
        };
        let again = if self.strafes(slot_of(slot, 0), child) {
            self.now.saturating_sub(counted)
        } else {
            0
        };
        let state = State::Timer {
            until: until.saturating_sub(again),
            counted: self.now,
        };
        self.set_state(slot, id, state);
    }

    /// Whether the leaf that executes below node `id` at `slot` is a strafe.
    fn strafes(&self, slot: Slot, id: NodeId) -> bool {
        let data = self.rt.data();
        let (mut slot, mut id) = (slot, id);
        loop {
            let kind = &data.node(id).kind;
            let (index, child) = match (kind, self.state(slot)) {
                (NodeKind::Strafe(_), _) => return true,
                (NodeKind::SubTree { root, .. }, _) => (0, *root),
                (kind, _) if kind.is_decorator() => (0, kind.child()),
                (_, Some(State::Index(index))) => {
                    let index = index as usize;
                    (index, data.children(id).get(index).copied())
                }
                _ => return false,
            };
            let Some(child) = child else {
                return false;
            };
            (slot, id) = (slot_of(slot, index), child);
        }
    }

    /// The state a decorator starts with, and its start effects.
    fn enter(&mut self, id: NodeId, kind: &NodeKind) -> State {
        match kind {
            NodeKind::ActionTargetTracker { .. } => {
                self.out.push(Command::TrackActionTargets(Some(id)));
                State::Entered
            }
            NodeKind::Timer { min, max, .. } => {
                let until = self.random_end(min, max).unwrap_or(self.now);
                State::Timer {
                    until,
                    counted: self.now,
                }
            }
            NodeKind::Repeater {
                count_min,
                count_max,
                seconds_min,
                seconds_max,
                ..
            } => {
                let count = match (self.number(count_min), self.number(count_max)) {
                    (Some(min), Some(max)) => {
                        let count = self.brain.rng.whole(min as i64, max as i64);
                        i32::try_from(count).unwrap_or(i32::MAX)
                    }
                    _ => 1,
                };
                let seconds = match (self.number(seconds_min), self.number(seconds_max)) {
                    (Some(min), Some(max)) if max > 0.0 => Some(self.brain.rng.range(min, max)),
                    _ => None,
                };
                State::Repeat {
                    left: count,
                    until: Deadline::of(seconds.map(|seconds| self.now + ms_of(seconds))),
                }
            }
            NodeKind::VariableMonitor { key, .. } => {
                State::Monitor(self.resolve(&Param::of_key(*key)))
            }
            NodeKind::SetMannequinTag { tag, .. } => {
                self.set_tag(*tag, true);
                State::Entered
            }
            NodeKind::StatusEffect { effect, .. } => {
                self.out.push(Command::StatusEffect {
                    effect: *effect,
                    apply: true,
                    node: id,
                });
                State::Entered
            }
            NodeKind::LockTargetSelection { .. } => {
                self.out.push(Command::LockTarget(true));
                State::Entered
            }
            NodeKind::ManualTargeting {
                key, height_offset, ..
            } => {
                let point = self
                    .resolve(&Param::of_key(*key))
                    .and_then(Value::as_vec3)
                    .map(|mut point| {
                        point[2] += self.number(height_offset).unwrap_or(0.0) as f32;
                        point
                    });
                self.out.push(Command::ManualTarget(point));
                State::Entered
            }
            _ => State::Entered,
        }
    }

    /// Whether an action runs that cannot be cut (`Interruptable` false) and ends by itself (a
    /// fragment of a known length): an attack.
    fn plays_to_its_end(&self) -> bool {
        let data = self.rt.data();
        self.tree().active.iter().any(|active| {
            !data.node(active.node).interruptable
                && matches!(active.state, State::Leaf { done_at, .. } if done_at.get().is_some())
        })
    }

    /// The executing checks of a decorator: `Some(status)` stops its child with that status.
    /// A condition whose continuation no longer holds has finished, so a sequence goes on to its
    /// next child. Observed in the client: `FUN_14264b0f0` reports it with the call of a child
    /// that finished (`FUN_14263c780`, state 1), and only its other group with the call of a
    /// child that failed (`FUN_142638f20`, state 2).
    ///
    /// While `held`, its continuation conditions are not checked. That is on the tick it starts:
    /// they hold a running child, the entry conditions gate the start (Inferred from the risen's
    /// `AlertUntilClose`: entry `True Equal True`, continuation `Target_Dist > 4`; a check at
    /// the start would never let a mob whose target is already near play its alert, whose
    /// `Alerted` tag its fight needs). And it is while an action plays that cannot be cut and
    /// ends by itself ([`Self::plays_to_its_end`]; Inferred: the javelineer's `MidCombatBehavior`
    /// enters with `Target_Dist` under 9 and continues to 7, and its throws are not
    /// interruptable. Live 2026-11-24 00:09:06 to 00:09:31: with the player 7.1 to 8.1 m away
    /// the gate cut each throw on the tick after its start, and the mob of archetype 26 started
    /// 213 throws in 25 s and hit with one).
    fn stop_check(&mut self, slot: Slot, kind: &NodeKind, held: bool) -> Option<Status> {
        if is_condition(kind) {
            if self.group_holds(kind, |gates| &gates.interrupt) == Some(true) {
                return Some(Status::Failure);
            }
            return (!(held || self.continues(kind))).then_some(Status::Success);
        }
        match kind {
            NodeKind::Timer {
                succeed_on_timeout, ..
            } => match self.state(slot) {
                Some(State::Timer { until, .. }) if self.now >= until => {
                    Some(if *succeed_on_timeout {
                        Status::Success
                    } else {
                        Status::Failure
                    })
                }
                _ => None,
            },
            NodeKind::VariableMonitor { key, .. } => {
                let now = self.resolve(&Param::of_key(*key));
                match self.state(slot) {
                    Some(State::Monitor(started)) if started != now => Some(Status::Failure),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Ends a decorator: its end effects, its status mapping, and its state.
    fn leave(&mut self, slot: Slot, id: NodeId, status: Status, cancelled: bool) -> Status {
        let data = self.rt.data();
        let kind = &data.node(id).kind;
        let success = status == Status::Success;
        let status = match kind {
            NodeKind::AlwaysSucceed {
                during_execution: true,
                ..
            } => Status::Success,
            _ => status,
        };
        match kind {
            NodeKind::Cooldown {
                cooldown,
                omit_on_failure,
                ..
            } if success || !omit_on_failure => {
                self.set_cooldown(cooldown);
            }
            NodeKind::FrequencyLimiter {
                min,
                max,
                stamp_on_success,
                stamp_on_failure,
                ..
            } if (success && *stamp_on_success) || (!success && *stamp_on_failure) => {
                if let Some(until) = self.random_end(min, max) {
                    match self
                        .brain
                        .limiters
                        .iter_mut()
                        .find(|(known, _)| *known == slot)
                    {
                        Some(entry) => entry.1 = until,
                        None => self.brain.limiters.push((slot, until)),
                    }
                }
            }
            NodeKind::CountLimiter {
                count_on_success,
                count_on_failure,
                ..
            } if (success && *count_on_success) || (!success && *count_on_failure) => {
                self.add_count(slot);
            }
            NodeKind::SetMannequinTag { tag, .. } => self.set_tag(*tag, false),
            NodeKind::StatusEffect {
                effect,
                remove_on_end: true,
                ..
            } => self.out.push(Command::StatusEffect {
                effect: *effect,
                apply: false,
                node: id,
            }),
            NodeKind::LockTargetSelection { .. } => self.out.push(Command::LockTarget(false)),
            NodeKind::ManualTargeting { .. } => self.out.push(Command::ManualTarget(None)),
            NodeKind::ActionTargetTracker { .. } => {
                self.out.push(Command::TrackActionTargets(None))
            }
            NodeKind::EncounterEvent {
                event,
                max_count,
                on_success,
                on_failure,
                on_cancelled,
                ..
            } => {
                let send = if cancelled {
                    *on_cancelled
                } else if success {
                    *on_success
                } else {
                    *on_failure
                };
                // MaxCount 0: no limit (Inferred: 5 of the 140 uses hold 0).
                let limit = self.number(max_count).unwrap_or(0.0);
                if send && (limit <= 0.0 || f64::from(self.count(slot)) < limit) {
                    self.add_count(slot);
                    self.out.push(Command::EncounterEvent(*event));
                }
            }
            _ => {}
        }
        self.remove(slot);
        status
    }

    fn exec_leaf(&mut self, slot: Slot, id: NodeId, target: Option<u32>) -> Status {
        if self.state(slot).is_none() {
            match self.start_leaf(slot, id, target) {
                LeafStart::Wait(state) => self.set_state(slot, id, state),
                LeafStart::Done(status) => return status,
            }
        }
        self.poll_leaf(slot, id)
    }

    /// Starts a leaf: its commands, and the state it waits in, or its result when it is done at
    /// once.
    fn start_leaf(&mut self, slot: Slot, id: NodeId, target: Option<u32>) -> LeafStart {
        let data = self.rt.data();
        let kind = &data.node(id).kind;
        match kind {
            NodeKind::Cage(cage) => {
                if cage.nav_ray_cast.check_at_execution && !self.clearance(&cage.nav_ray_cast) {
                    return LeafStart::Done(Status::Failure);
                }
                let Some(task) = self.task(&cage.task) else {
                    return LeafStart::Done(Status::Failure);
                };
                let Some((action, cage_action)) = self.cage_action(task) else {
                    return LeafStart::Done(Status::Failure);
                };
                // The stun takes the body from the reaction that opened its window.
                if cage_action.is_stun()
                    && let Some((reaction, _)) = self.brain.reacting
                    && let Some(reaction_cage) = data.cage_actions.get(reaction as usize)
                {
                    self.engine_tags(reaction, reaction_cage, false);
                }
                let tags = self.brain.tags.clone();
                let has_tag = |tag: NameId| tags.contains(&tag);
                // A task the tree waits for must end. An entry whose length is Unknown gives
                // no end, so the mob stood in the task for good (live 2026-11-23, module test
                // `a_turn_of_a_facing_blend_space_ends_by_the_angle_to_the_target`): it then
                // ends after [`UNKNOWN_LENGTH_S`].
                let unknown = cage.wait_for_completion
                    && cage_action
                        .variant(&has_tag)
                        .is_some_and(|variant| variant.length == FragmentLength::Unknown);
                for (index, activity) in cage_action.tags.iter().enumerate() {
                    if activity.condition.holds(&has_tag) {
                        self.tag_activity(TagOwner::Leaf(slot), index, activity, true);
                    }
                }
                // The end goes by the tags the action itself just set. The wolf's last bite clears
                // `ChainAttack` as it starts; read before that it ended after 0.2 s, ahead of its
                // damage clip at 0.5 s. Observed: 1,094 retail `Attack_Bite_Combo` that no hit cut
                // short, half of them 1,070 ms long, 9 under 300 ms.
                let own_tags = self.brain.tags.clone();
                let turn_rad = self.facing_rad(cage_action.facing);
                let done_at = cage_action
                    .done_after_s(&|tag| own_tags.contains(&tag), turn_rad)
                    .or(unknown.then_some(UNKNOWN_LENGTH_S))
                    .map(|seconds| self.now + ms_of(f64::from(seconds)));
                if cage.wait_for_completion {
                    self.mark_tags(slot, cage_action);
                }
                self.out.push(Command::PlayTask {
                    slot,
                    node: id,
                    task,
                    action,
                    done_at_ms: done_at,
                    turn_rad,
                });
                self.task_running(task, cage.wait_for_completion);
                // An action with no entry for the mob's tags plays no fragment, so no
                // completion comes: it is done at once (Inferred: the engine's queue of a
                // fragment it cannot find ends the action). Live 2026-11-22 (sim 15:33:39): the
                // `09A_S17` prowlers (`dryad_prowler`, whose `Alert` entries all need a weapon
                // tag) took the player and stood in `Alerted` to the end of the run; retail
                // `09a_s17_establishdefenses` (116.8 s) shows them stand 1.4 to 1.7 s, then run.
                if !cage.wait_for_completion || cage_action.variant(&has_tag).is_none() {
                    self.task_running(task, false);
                    return LeafStart::Done(Status::Success);
                }
                LeafStart::Wait(State::Leaf {
                    done_at: Deadline::of(done_at),
                    fail_at: Deadline::of(self.fail_at(&cage.fail_timeout)),
                })
            }
            NodeKind::Navigation(nav) => {
                if nav.cage.nav_ray_cast.check_at_execution
                    && !self.clearance(&nav.cage.nav_ray_cast)
                {
                    return LeafStart::Done(Status::Failure);
                }
                let destination = if let Some(params) = &nav.motion.select_position {
                    let board = board(self.rt, self.arch, self.world, &self.brain.facts);
                    match self.world.select_position(params, &board) {
                        Some(point) => {
                            // each step with a pick of its own and a key has `Selected_Pos`: the
                            // charges of the boar, bear, elk and turkey and the sandworm's burrow.
                            // the pick fills it. retail: 11 elks and reindeer ran theirs at 11 to
                            // 14.5 m/s, the speed of the step (capture list 283 at 135.49 s)
                            if let Some(key) = nav.nav_key {
                                self.set_fact(key, Value::Vec3(point));
                            }
                            Destination::Point(point)
                        }
                        None => return LeafStart::Done(Status::Failure),
                    }
                } else if let Some(key) = nav.nav_key {
                    match self.resolve(&Param::of_key(key)).and_then(Value::as_vec3) {
                        Some(point) => Destination::Point(point),
                        None => return LeafStart::Done(Status::Failure),
                    }
                } else {
                    Destination::Target
                };
                let Some(task) = self.task(&nav.cage.task) else {
                    return LeafStart::Done(Status::Failure);
                };
                self.out.push(Command::Navigate {
                    slot,
                    node: id,
                    task,
                    destination,
                    config: self.nav_config(nav.motion.nav_config),
                });
                self.task_running(task, true);
                LeafStart::Wait(State::Leaf {
                    done_at: Deadline::of(None),
                    fail_at: Deadline::of(self.fail_at(&nav.cage.fail_timeout)),
                })
            }
            NodeKind::Strafe(strafe) => {
                let Some(task) = self.task(&strafe.cage.task) else {
                    return LeafStart::Done(Status::Failure);
                };
                self.out.push(Command::Strafe {
                    slot,
                    node: id,
                    task,
                    config: self.nav_config(strafe.motion.nav_config),
                });
                self.task_running(task, true);
                LeafStart::Wait(State::Leaf {
                    done_at: Deadline::of(None),
                    fail_at: Deadline::of(self.fail_at(&strafe.cage.fail_timeout)),
                })
            }
            NodeKind::SetCooldown(spec) => {
                self.set_cooldown(spec);
                LeafStart::Done(Status::Success)
            }
            NodeKind::SetFact { key, op, value } => {
                let Some(value) = self.resolve(value) else {
                    return LeafStart::Done(Status::Failure);
                };
                let value = match op {
                    FactOp::Assign => Some(value),
                    FactOp::Add | FactOp::Subtract => {
                        // A key not set yet counts as 0 (Inferred).
                        let current = self
                            .resolve(&Param::of_key(*key))
                            .and_then(Value::as_number)
                            .unwrap_or(0.0);
                        let step = value.as_number();
                        step.map(|step| {
                            let sum = if *op == FactOp::Add {
                                current + step
                            } else {
                                current - step
                            };
                            match value {
                                Value::Int(_) | Value::Bool(_) => Value::Int(sum as i64),
                                _ => Value::Float(sum as f32),
                            }
                        })
                    }
                };
                match value {
                    Some(value) => {
                        self.set_fact(*key, value);
                        LeafStart::Done(Status::Success)
                    }
                    None => LeafStart::Done(Status::Failure),
                }
            }
            NodeKind::SelectPosition {
                params, storage, ..
            } => {
                let board = board(self.rt, self.arch, self.world, &self.brain.facts);
                let point = self.world.select_position(params, &board);
                match (point, storage.or(self.rt.selected_pos)) {
                    (Some(point), Some(key)) => {
                        self.set_fact(key, Value::Vec3(point));
                        LeafStart::Done(Status::Success)
                    }
                    _ => LeafStart::Done(Status::Failure),
                }
            }
            NodeKind::CountEntitiesWithTag { tag, key } => {
                let count = self.world.entities_with_tag(data.name(*tag));
                self.set_fact(*key, Value::Int(i64::from(count)));
                LeafStart::Done(Status::Success)
            }
            NodeKind::Delay { min, max } => match self.random_end(min, max) {
                Some(until) => LeafStart::Wait(State::Until(until)),
                None => LeafStart::Done(Status::Failure),
            },
            NodeKind::Fake { indefinitely: true } => LeafStart::Wait(State::Leaf {
                done_at: Deadline::of(None),
                fail_at: Deadline::of(None),
            }),
            NodeKind::Fake {
                indefinitely: false,
            } => LeafStart::Done(Status::Success),
            NodeKind::SetRemoteFact { .. }
            | NodeKind::TriggerEntity { .. }
            | NodeKind::TriggerRemoteEntity { .. }
            | NodeKind::SetBeam { .. }
            | NodeKind::ExecuteSpawn { .. }
            | NodeKind::CompleteOrder
            | NodeKind::AssignOrder { .. }
            | NodeKind::SelectWaypoint
            | NodeKind::SpawnProjectile(_)
            | NodeKind::UpdateNwTags { .. } => {
                let unset_value = match kind {
                    NodeKind::SetRemoteFact { value, .. } => self.resolve(value).is_none(),
                    _ => false,
                };
                if unset_value || !self.world.can_act(kind, target) {
                    return LeafStart::Done(Status::Failure);
                }
                self.out.push(Command::Action {
                    node: id,
                    target_index: target,
                });
                LeafStart::Done(Status::Success)
            }
            _ => LeafStart::Done(Status::Failure),
        }
    }

    /// The turn an action of facing mode `facing` starts with, radians: the signed angle to its
    /// action target, else to the target, for `AngleToTarget` (`Target_Angle`); else none
    /// (Inferred: the angle to a destination is Unknown to the trees, and the two
    /// `AngleToDestination` actions play with a move that ends them).
    fn facing_rad(&self, facing: Option<FacingMode>) -> f32 {
        let angle = self
            .world
            .engine_value(EngineKey::ActionTargetAngle)
            .or_else(|| self.world.engine_value(EngineKey::TargetAngle));
        match (facing, angle) {
            (Some(FacingMode::AngleToTarget), Some(Value::Float(degrees))) => degrees.to_radians(),
            _ => NO_FACING_RAD,
        }
    }

    fn fail_at(&self, timeout: &Param) -> Option<u64> {
        self.number(timeout)
            .filter(|seconds| *seconds > 0.0)
            .map(|seconds| self.now + ms_of(seconds))
    }

    /// Marks `task` as running: `CAGE_<task>` exists while it runs (Inferred from the trees:
    /// Turn.behaviortree does not turn while `CAGE_Move_Combat_CAGE_Task` exists), and the key
    /// of the task's own name holds its playing state ([`PLAYING_TASK_STATE`]).
    fn task_running(&mut self, task: NameId, running: bool) {
        for (key, value) in self.rt.running_task_facts(task) {
            if running {
                self.set_fact(key, value);
            } else {
                self.brain.facts.retain(|(known, _)| *known != key);
            }
        }
    }

    fn set_fact(&mut self, key: KeyId, value: Value) {
        self.brain.set_fact(key, value);
    }

    fn poll_leaf(&mut self, slot: Slot, id: NodeId) -> Status {
        let data = self.rt.data();
        let status = match self.state(slot) {
            Some(State::Leaf { done_at, fail_at }) => {
                let reportable = matches!(
                    data.node(id).kind,
                    NodeKind::Navigation(_) | NodeKind::Strafe(_) | NodeKind::Cage(_)
                );
                let reported = self
                    .tree()
                    .motion
                    .filter(|(known, _)| reportable && *known == slot)
                    .map(|(_, outcome)| outcome);
                if let Some(outcome) = reported {
                    self.tree_mut().motion = None;
                    match outcome {
                        MotionOutcome::Arrived => Status::Success,
                        MotionOutcome::Failed => Status::Failure,
                    }
                } else if done_at.reached(self.now) {
                    self.tree_mut().plans_from_ms = self.now + NEW_PLAN_MS;
                    Status::Success
                } else if fail_at.reached(self.now) {
                    Status::Failure
                } else {
                    Status::Running
                }
            }
            Some(State::Until(until)) if self.now >= until => Status::Success,
            Some(State::Until(_)) => Status::Running,
            _ => Status::Failure,
        };
        if status != Status::Running {
            self.end_leaf(slot, id, false);
        }
        status
    }

    /// Ends a leaf: the CAGE tag exits, and the stop of a cancelled task or move.
    fn end_leaf(&mut self, slot: Slot, id: NodeId, cancelled: bool) {
        let data = self.rt.data();
        if let Some(task) = data.node(id).kind.task().and_then(|task| self.task(&task)) {
            self.task_running(task, false);
            if self
                .cage_action(task)
                .is_some_and(|(_, action)| action.acts_on_own())
            {
                self.out.push(Command::TaskOver { slot });
            }
        }
        match &data.node(id).kind {
            NodeKind::Cage(cage) => {
                if let Some((_, action)) = self
                    .task(&cage.task)
                    .and_then(|task| self.cage_action(task))
                {
                    let tags = self.brain.tags.clone();
                    let has_tag = |tag: NameId| tags.contains(&tag);
                    for (index, activity) in action.tags.iter().enumerate() {
                        if activity.condition.holds(&has_tag) {
                            self.tag_activity(TagOwner::Leaf(slot), index, activity, false);
                        }
                    }
                    self.brain
                        .entered_tags
                        .retain(|entered| entered.owner != TagOwner::Leaf(slot));
                    self.end_marked_tags(slot);
                }
                if cancelled {
                    self.out.push(Command::EndTask { slot });
                }
            }
            NodeKind::Navigation(_) | NodeKind::Strafe(_) if cancelled => {
                self.out.push(Command::StopMotion { slot });
            }
            _ => {}
        }
        self.remove(slot);
    }

    /// Cancels node `id` at `slot` and every executing node below it, deepest first: the
    /// executing path is followed by the composites' states.
    fn cancel_tree(&mut self, slot: Slot, id: NodeId) {
        let data = self.rt.data();
        let kind = &data.node(id).kind;
        if kind.children().is_some() {
            let children = data.children(id);
            match self.state(slot) {
                Some(State::Index(index)) => {
                    if let Some(child) = children.get(index as usize) {
                        self.cancel_tree(slot_of(slot, index as usize), *child);
                    }
                }
                Some(State::Parallel { finished, .. }) => {
                    for (index, child) in children.iter().enumerate() {
                        if finished & (1 << index) == 0 {
                            self.cancel_tree(slot_of(slot, index), *child);
                        }
                    }
                }
                _ => {}
            }
            self.remove(slot);
        } else if let NodeKind::SubTree { root, .. } = kind {
            if let Some(root) = root {
                self.cancel_tree(slot_of(slot, 0), *root);
            }
            self.remove(slot);
        } else if kind.is_decorator() {
            if let Some(child) = kind.child() {
                self.cancel_tree(slot_of(slot, 0), child);
            }
            if self.state(slot).is_some() {
                self.leave(slot, id, Status::Failure, true);
            }
        } else if self.state(slot).is_some() {
            self.end_leaf(slot, id, true);
        }
    }

    /// Cancels the whole executing plan of the tree that runs now.
    fn cancel_plan(&mut self) {
        let (slot, root) = (self.tree().slot, self.tree().root);
        self.cancel_tree(slot, root);
        let tree = self.tree_mut();
        tree.active.clear();
        tree.plan.clear();
        tree.motion = None;
    }

    /// Cancels the executing plan of each tree.
    fn cancel_every_tree(&mut self) {
        for index in 0..self.brain.trees.len() {
            self.brain.running = index;
            self.cancel_plan();
        }
    }
}

/// Whether a decorator keeps a state while its child runs: a time, a count, a value, or an
/// effect at its end. The others are recorded only when not `Interruptable` (the per-mob state
/// budget, study section 5.2).
fn has_execution_state(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Cooldown { .. }
            | NodeKind::FrequencyLimiter { .. }
            | NodeKind::CountLimiter { .. }
            | NodeKind::Timer { .. }
            | NodeKind::SetMannequinTag { .. }
            | NodeKind::StatusEffect { .. }
            | NodeKind::LockTargetSelection { .. }
            | NodeKind::EncounterEvent { .. }
            | NodeKind::VariableMonitor { .. }
            | NodeKind::Repeater { .. }
            | NodeKind::ManualTargeting { .. }
            | NodeKind::ActionTargetTracker { .. }
    )
}

/// Whether a decorator is a condition: it keeps a state while its child runs, so that its
/// continuation conditions are read then and not its entry conditions.
fn is_condition(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::BlackboardCondition { .. }
            | NodeKind::DistanceCondition { .. }
            | NodeKind::EntityQuery { .. }
    )
}

/// How a leaf starts.
enum LeafStart {
    /// It waits in this state.
    Wait(State),
    /// It is done.
    Done(Status),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::{Build, COMPLETION_OFFSET_S as GORE_OFFSET_S, EPSILON_UTILITY, GORE_S};
    use crate::data::{CageCondition, FragmentLength, TagActivity};
    use crate::node::{Children, CooldownOverride, CooldownSpec, Gates};
    use crate::value::CompareOp;

    const SEED: u64 = 7;
    const TICK_MS: u64 = 33;
    const NEAR_M: f32 = 3.0;
    const TIMER_S: f32 = 1.0;
    /// The evaluation clock in ticks of [`TICK_MS`]: the first one a second or more after the last.
    const PERIOD_MS: u64 = 1_000_u64.div_ceil(TICK_MS) * TICK_MS;

    #[derive(Default)]
    struct TestWorld {
        now: u64,
        engine: Vec<(EngineKey, Value)>,
        effects: Vec<String>,
        /// The sim runs no action leaf.
        refuses_actions: bool,
        /// The height of the roof over the mob.
        roof_m: Option<f32>,
    }

    impl TestWorld {
        fn set(&mut self, key: EngineKey, value: Value) {
            self.engine.retain(|(known, _)| *known != key);
            self.engine.push((key, value));
        }
    }

    impl World for TestWorld {
        fn now_ms(&self) -> u64 {
            self.now
        }

        fn engine_value(&self, key: EngineKey) -> Option<Value> {
            self.engine
                .iter()
                .find(|(known, _)| *known == key)
                .map(|(_, value)| *value)
        }

        /// One stack for each time that `effects` names it.
        fn effect_stacks(&self, effect: &str) -> u32 {
            let stacks = self.effects.iter().filter(|known| *known == effect);
            u32::try_from(stacks.count()).expect("a few stacks")
        }

        fn category_stacks(&self, _category: &str) -> u32 {
            0
        }

        fn position(&self, of: PositionType) -> Option<[f32; 3]> {
            match of {
                PositionType::Own => Some([0.0; 3]),
                _ => None,
            }
        }

        fn finds_targets(&self) -> bool {
            true
        }

        fn entity_query(&self, _params: &EntityQueryParams, _board: &dyn Blackboard) -> bool {
            true
        }

        fn entities_with_tag(&self, _tag: &str) -> u32 {
            2
        }

        fn can_act(&self, _kind: &NodeKind, _target_index: Option<u32>) -> bool {
            !self.refuses_actions
        }

        fn has_patrol(&self) -> bool {
            false
        }

        fn line_of_sight(&self, _from: [f32; 3], _to: [f32; 3]) -> bool {
            true
        }

        fn open_above(&self, _from: [f32; 3], height_m: f32) -> bool {
            self.roof_m.is_none_or(|roof_m| height_m < roof_m)
        }

        fn nav_clearance(&self, _direction_deg: f64, _distance: f64, _from_wall: f64) -> bool {
            true
        }

        fn select_position(
            &self,
            _params: &SelectPositionParams,
            _board: &dyn Blackboard,
        ) -> Option<[f32; 3]> {
            Some([1.0, 2.0, 3.0])
        }
    }

    fn played(out: &[Command], data: &AiData) -> Vec<String> {
        out.iter()
            .filter_map(|command| match command {
                Command::PlayTask { task, .. } => Some(data.name(*task).to_owned()),
                _ => None,
            })
            .collect()
    }

    /// Ticks every 33 ms until `until_ms`; returns the tasks started, in order.
    fn run(data: &AiData, brain: &mut Brain, world: &mut TestWorld, until_ms: u64) -> Vec<String> {
        let runtime = Runtime::new(data.clone());
        let mut tasks = Vec::new();
        while world.now <= until_ms {
            let mut out = Vec::new();
            brain.tick(&runtime, world, &mut out);
            tasks.extend(played(&out, data));
            world.now += TICK_MS;
        }
        tasks
    }

    fn brain(data: &AiData) -> Brain {
        Brain::new(&Runtime::new(data.clone()), 0, SEED).expect("brain")
    }

    #[test]
    fn a_selector_runs_the_first_child_that_plans_and_the_gore_lasts_its_fragment() {
        let mut build = Build::default();
        let gore = build.gore("Gore");
        let near = build.gate("Target_Dist", CompareOp::LessThanOrEqual, NEAR_M, gore);
        let idle = build.idle("Idle");
        let root = build.selector(&[near, idle]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetDist, Value::Float(2.0));
        let mut mob = brain(&data);
        let runtime = Runtime::new(data.clone());
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        let Command::PlayTask { done_at_ms, .. } = out[0] else {
            panic!("{out:?}");
        };
        assert_eq!(played(&out, &data), ["Gore"]);
        assert_eq!(done_at_ms, Some(ms_of(f64::from(GORE_S - GORE_OFFSET_S))));
        world.set(EngineKey::TargetDist, Value::Float(9.0));
        let later = run(&data, &mut mob, &mut world, 2_000);
        assert_eq!(
            later,
            ["Idle"],
            "an interruptable gore gives way to the new plan"
        );
    }

    /// Retail: the next step of a sequence starts with the end of the step before it, a new plan a
    /// tick later. Bug, 2026-12-26: the steps waited too.
    #[test]
    fn a_step_follows_at_once_and_a_new_plan_a_tick_later() {
        let mut build = Build::default();
        let first = build.gore("Gore");
        let second = build.gore("Bite");
        let root = build.sequence(&[first, second]);
        let data = build.finish(root);
        let runtime = Runtime::new(data.clone());
        let mut mob = brain(&data);
        let end_ms = ms_of(f64::from(GORE_S - GORE_OFFSET_S));
        let started = |now, mob: &mut Brain| {
            let world = TestWorld {
                now,
                ..TestWorld::default()
            };
            let mut out = Vec::new();
            mob.tick(&runtime, &world, &mut out);
            played(&out, &data)
        };
        assert_eq!(started(0, &mut mob), ["Gore"]);
        assert_eq!(started(end_ms, &mut mob), ["Bite"], "the next step");
        assert!(started(2 * end_ms, &mut mob).is_empty(), "the end of both");
        assert_eq!(started(2 * end_ms + TICK_MS, &mut mob), ["Gore"]);
    }

    /// The ms at which each task starts, over the ticks until `until_ms`.
    fn starts(
        data: &AiData,
        brain: &mut Brain,
        world: &mut TestWorld,
        until_ms: u64,
    ) -> Vec<(String, u64)> {
        let mut starts = Vec::new();
        while world.now <= until_ms {
            let now = world.now;
            let tasks = run(data, brain, world, now);
            starts.extend(tasks.into_iter().map(|task| (task, now)));
        }
        starts
    }

    /// The gore at a near target, which the next plan can cut or not, else the idle that never ends.
    fn gore_when_near(interruptable: bool) -> AiData {
        let mut build = Build::default();
        build.gore("Gore");
        let params = Box::new(build.cage_params("Gore"));
        let gore = build.node_with(NodeKind::Cage(params), EPSILON_UTILITY, interruptable);
        let near = build.gate("Target_Dist", CompareOp::LessThanOrEqual, NEAR_M, gore);
        let idle = build.idle("Idle");
        let root = build.selector(&[near, idle]);
        build.finish(root)
    }

    /// A running mob chooses again when its second is over, not in the tick its target comes near.
    #[test]
    fn a_running_plan_is_made_again_once_a_second() {
        const NEAR_FROM_MS: u64 = 1_200;
        let data = gore_when_near(true);
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetDist, Value::Float(9.0));
        let mut mob = brain(&data);
        let far = starts(&data, &mut mob, &mut world, NEAR_FROM_MS);
        assert_eq!(far, [("Idle".to_owned(), 0)]);
        world.set(EngineKey::TargetDist, Value::Float(2.0));
        let near = starts(&data, &mut mob, &mut world, 2 * PERIOD_MS);
        assert_eq!(near, [("Gore".to_owned(), 2 * PERIOD_MS)]);
    }

    /// A tree that waits for a hit reaction plans in the tick the reaction ends, not a second
    /// later. Observed: a retail beach boar, hit at 625,346 ms, starts its turn at 625,727 ms.
    #[test]
    fn the_end_of_a_hit_reaction_starts_a_plan_at_once() {
        const REACTION_TICKS: u64 = 12;
        let mut build = Build::default();
        let turn = build.gore("Combat_Turn");
        let root = build.gate("Full_Body_Reaction", CompareOp::Equal, 0.0, turn);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        world.set(EngineKey::FullBodyReaction, Value::Bool(true));
        let mut mob = brain(&data);
        let ends_ms = REACTION_TICKS * TICK_MS;
        assert_eq!(starts(&data, &mut mob, &mut world, ends_ms - TICK_MS), []);
        world.set(EngineKey::FullBodyReaction, Value::Bool(false));
        let turn = starts(&data, &mut mob, &mut world, ends_ms);
        assert_eq!(turn, [("Combat_Turn".to_owned(), ends_ms)]);
    }

    /// The end of a move starts a plan a tick later and leaves the clock alone.
    #[test]
    fn the_end_of_a_move_does_not_restart_the_second() {
        let data = gore_when_near(false);
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetDist, Value::Float(2.0));
        let mut mob = brain(&data);
        let gore = starts(&data, &mut mob, &mut world, TICK_MS);
        assert_eq!(gore, [("Gore".to_owned(), 0)]);
        world.set(EngineKey::TargetDist, Value::Float(9.0));
        let gore_ms = ms_of(f64::from(GORE_S - GORE_OFFSET_S));
        let plans_ms = gore_ms + NEW_PLAN_MS;
        let idle = starts(&data, &mut mob, &mut world, plans_ms + TICK_MS);
        let [(task, at_ms)] = idle.as_slice() else {
            panic!("{idle:?}");
        };
        assert_eq!(task, "Idle");
        assert!((plans_ms..plans_ms + TICK_MS).contains(at_ms), "{at_ms}");
        world.set(EngineKey::TargetDist, Value::Float(2.0));
        let again = starts(&data, &mut mob, &mut world, 2 * PERIOD_MS);
        assert_eq!(again, [("Gore".to_owned(), 2 * PERIOD_MS)]);
    }

    /// A new target does not wait for the second and does not start it again.
    #[test]
    fn a_new_target_starts_a_plan_at_once_and_leaves_the_second_alone() {
        const SEEN_MS: u64 = 1_485;
        let mut build = Build::default();
        let gore = build.gore("Gore");
        let near = build.gate("Target_Dist", CompareOp::LessThanOrEqual, NEAR_M, gore);
        let fights = build.idle("Combat_Idle");
        let fight = build.selector(&[near, fights]);
        let fight = build.gate("Has_Target", CompareOp::Equal, 1.0, fight);
        let idle = build.idle("Idle");
        let root = build.selector(&[fight, idle]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetDist, Value::Float(9.0));
        world.set(EngineKey::HasTarget, Value::Bool(false));
        let mut mob = brain(&data);
        starts(&data, &mut mob, &mut world, SEEN_MS - TICK_MS);
        world.set(EngineKey::HasTarget, Value::Bool(true));
        let seen = starts(&data, &mut mob, &mut world, SEEN_MS);
        assert_eq!(seen, [("Combat_Idle".to_owned(), SEEN_MS)]);
        world.set(EngineKey::TargetDist, Value::Float(2.0));
        let near = starts(&data, &mut mob, &mut world, 3_000);
        let at_ms = near.first().map(|(_, at_ms)| *at_ms);
        assert_eq!(at_ms, Some(2 * PERIOD_MS), "{near:?}");
    }

    /// A named fact that changes starts a plan at once, another waits for the second.
    #[test]
    fn a_watched_effect_starts_a_plan_at_once() {
        const CHANGE_MS: u64 = 495;
        let first_gore = |watched: bool| {
            let mut build = Build::default();
            let gore = build.gore("Gore");
            let freed = build.gate("SE_Cage", CompareOp::Equal, 0.0, gore);
            let idle = build.idle("Idle");
            let root = build.selector(&[freed, idle]);
            let cage = build.key("SE_Cage");
            let mut data = build.finish(root);
            data.archetypes[0]
                .auto_evaluate
                .extend(watched.then_some(cage));
            let mut world = TestWorld {
                effects: vec!["Cage".to_owned()],
                ..TestWorld::default()
            };
            let mut mob = brain(&data);
            starts(&data, &mut mob, &mut world, CHANGE_MS - TICK_MS);
            world.effects.clear();
            starts(&data, &mut mob, &mut world, 2 * PERIOD_MS)
        };
        assert_eq!(first_gore(true)[0], ("Gore".to_owned(), CHANGE_MS));
        assert_eq!(first_gore(false)[0], ("Gore".to_owned(), PERIOD_MS));
    }

    /// A tree asks for a number of stacks (`SE_AI_Gorilla_Boss_Dmg_Fire`, `StackMax` 20, against
    /// 5 and up).
    #[test]
    fn a_tree_reads_how_many_stacks_an_effect_has() {
        const WANTED: u8 = 5;
        let gores = |stacks: u8| {
            let mut build = Build::default();
            let gore = build.gore("Gore");
            let hot = build.gate(
                "SE_Fire",
                CompareOp::GreaterThanOrEqual,
                f32::from(WANTED),
                gore,
            );
            let idle = build.idle("Idle");
            let root = build.selector(&[hot, idle]);
            let data = build.finish(root);
            let mut world = TestWorld {
                effects: vec!["Fire".to_owned(); usize::from(stacks)],
                ..TestWorld::default()
            };
            let started = starts(&data, &mut brain(&data), &mut world, PERIOD_MS);
            started.iter().any(|(task, _)| task == "Gore")
        };
        assert!(gores(WANTED));
        assert!(!gores(WANTED - 1), "one stack short");
        assert!(!gores(0));
    }

    /// An action leaf the sim cannot run fails: its sequence does not go on, and no
    /// `Command::Action` goes out; one it runs goes out and the sequence goes on.
    #[test]
    fn an_action_the_sim_cannot_run_fails_its_sequence() {
        let mut build = Build::default();
        let order = build.node(NodeKind::CompleteOrder);
        let gore = build.gore("Gore");
        let root = build.sequence(&[order, gore]);
        let data = build.finish(root);
        let runtime = Runtime::new(data.clone());
        let acted = |out: &[Command]| {
            out.iter()
                .any(|command| matches!(command, Command::Action { node, .. } if *node == order))
        };
        let refusing = TestWorld {
            refuses_actions: true,
            ..TestWorld::default()
        };
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &refusing, &mut out);
        assert!(!acted(&out));
        assert!(played(&out, &data).is_empty(), "the sequence stops");
        let mut mob = brain(&data);
        out.clear();
        mob.tick(&runtime, &TestWorld::default(), &mut out);
        assert!(acted(&out));
        assert_eq!(played(&out, &data), ["Gore"]);
    }

    /// A plan that is one action of the sim ends the tick after it, and asks for a tick after
    /// the sim ran it: the action goes out once, not once for each plan of the tick. A plan that
    /// goes on to a task asks for none.
    #[test]
    fn a_plan_that_ends_with_an_action_waits_for_the_sim_to_run_it() {
        let mut build = Build::default();
        let order = build.node(NodeKind::CompleteOrder);
        let data = build.finish(order);
        let runtime = Runtime::new(data.clone());
        let mut mob = brain(&data);
        let mut out = Vec::new();
        assert!(mob.tick(&runtime, &TestWorld::default(), &mut out));
        let actions = out
            .iter()
            .filter(|command| matches!(command, Command::Action { .. }))
            .count();
        assert_eq!(actions, 1);

        let mut build = Build::default();
        let order = build.node(NodeKind::CompleteOrder);
        let gore = build.gore("Gore");
        let root = build.sequence(&[order, gore]);
        let data = build.finish(root);
        let runtime = Runtime::new(data.clone());
        let mut mob = brain(&data);
        out.clear();
        assert!(!mob.tick(&runtime, &TestWorld::default(), &mut out));
    }

    /// The `09A_S17` prowler: its `Alert` entries all need a weapon tag it has not, so the
    /// action plays no fragment and is done at once; the sequence goes on to its next task.
    #[test]
    fn an_action_without_an_entry_for_the_mob_s_tags_is_done_at_once() {
        const WEAPON_TAG: &str = "Sickle";
        let mut build = Build::default();
        let alert = build.gore("Alerted");
        let weapon = build.name(WEAPON_TAG);
        let action = build.data.cage_actions.len() - 1;
        build.data.cage_actions[action].variants[0].tags = vec![weapon];
        let run = build.gore("Run");
        let root = build.sequence(&[alert, run]);
        let data = build.finish(root);
        let runtime = Runtime::new(data.clone());
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &TestWorld::default(), &mut out);
        assert_eq!(played(&out, &data), ["Alerted", "Run"]);
    }

    #[test]
    fn a_reported_end_finishes_a_looping_task() {
        let mut build = Build::default();
        let idle = build.idle("Wait_Loop");
        let data = build.finish(idle);
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        let runtime = Runtime::new(data.clone());
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        let Command::PlayTask {
            slot, done_at_ms, ..
        } = out[0]
        else {
            panic!("{out:?}");
        };
        assert_eq!(done_at_ms, None, "a loop has no end of its own");
        world.now += TICK_MS;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(played(&out, &data).is_empty(), "it loops on");
        mob.report_motion(slot, MotionOutcome::Arrived);
        world.now += TICK_MS;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(
            played(&out, &data),
            ["Wait_Loop"],
            "done: the tree plans it again"
        );
    }

    #[test]
    fn a_non_interruptable_attack_finishes_before_the_plan_changes() {
        let mut build = Build::default();
        let params = build.cage_params("Gore");
        build.tasks.clear();
        let gore_leaf = build.gore("Gore");
        let gore = build.node_with(NodeKind::Cage(Box::new(params)), EPSILON_UTILITY, false);
        assert_ne!(gore, gore_leaf);
        let near = build.gate("Target_Dist", CompareOp::LessThanOrEqual, NEAR_M, gore);
        let idle = build.idle("Idle");
        let root = build.selector(&[near, idle]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetDist, Value::Float(2.0));
        let mut mob = brain(&data);
        assert_eq!(run(&data, &mut mob, &mut world, 0), ["Gore"]);
        world.set(EngineKey::TargetDist, Value::Float(9.0));
        let done_ms = ms_of(f64::from(GORE_S - GORE_OFFSET_S));
        assert!(run(&data, &mut mob, &mut world, done_ms - TICK_MS).is_empty());
        assert_eq!(
            run(&data, &mut mob, &mut world, done_ms + NEW_PLAN_MS + TICK_MS),
            ["Idle"]
        );
    }

    #[test]
    fn a_cooldown_blocks_until_its_random_time_ends() {
        let mut build = Build::default();
        let gore = build.gore("Gore");
        let spec = build.cooldown_spec("AttackCooldown", 2.0, 3.0);
        let cooled = build.node(NodeKind::Cooldown {
            child: Some(gore),
            cooldown: spec,
            omit_on_failure: false,
        });
        let idle = build.idle("Idle");
        let root = build.selector(&[cooled, idle]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        let tasks = run(&data, &mut mob, &mut world, 6_000);
        let attack = data.name_id("AttackCooldown").expect("name");
        assert_eq!(
            tasks.iter().filter(|task| *task == "Gore").count(),
            2,
            "{tasks:?}"
        );
        assert_eq!(tasks[..2], ["Gore", "Idle"]);
        let end = mob
            .cooldowns
            .iter()
            .find(|(name, _)| *name == attack)
            .map(|(_, until)| *until)
            .expect("set");
        assert!(end > 1_400, "set after the second gore");
    }

    #[test]
    fn cooldown_overrides_keep_the_right_end() {
        let mut build = Build::default();
        let leaf = build.node(NodeKind::Fake {
            indefinitely: false,
        });
        let data = build.finish(leaf);
        let runtime = Runtime::new(data.clone());
        let world = TestWorld::default();
        let mut mob = brain(&data);
        let mut out = Vec::new();
        let arch = &data.archetypes[0];
        let mut ctx = Ctx {
            rt: &runtime,
            arch,
            world: &world,
            now: 0,
            brain: &mut mob,
            out: &mut out,
        };
        let mut spec = CooldownSpec {
            name: 0,
            min: Param::literal(Value::Float(5.0)),
            max: Param::literal(Value::Float(5.0)),
            override_rule: CooldownOverride::Always,
        };
        ctx.set_cooldown(&spec);
        spec.min = Param::literal(Value::Float(1.0));
        spec.max = Param::literal(Value::Float(1.0));
        for (rule, expected) in [
            (CooldownOverride::Never, 5_000),
            (CooldownOverride::KeepLongest, 5_000),
            (CooldownOverride::KeepShortest, 1_000),
            (CooldownOverride::Always, 1_000),
        ] {
            spec.override_rule = rule;
            ctx.set_cooldown(&spec);
            assert_eq!(ctx.brain.cooldown_until(0, 0), Some(expected), "{rule:?}");
            spec.min = Param::literal(Value::Float(5.0));
            spec.max = Param::literal(Value::Float(5.0));
            spec.override_rule = CooldownOverride::Always;
            ctx.set_cooldown(&spec);
            spec.min = Param::literal(Value::Float(1.0));
            spec.max = Param::literal(Value::Float(1.0));
        }
    }

    /// The game's `POIOrAlert`: a mob that plays its place's task wakes with the alert of the
    /// place, any other mob with the plain alert (retail: `Alert_Sleep` after `POI_Sleep`; live
    /// 2026-11-30: this server played the plain `Alert` on a sleeping navigator and the game
    /// client failed about one second later, twice).
    #[test]
    fn a_mob_that_plays_its_place_task_wakes_with_the_alert_of_the_place() {
        const RESTING_MS: u64 = 1_000;
        const WAKING_MS: u64 = 500;
        let woken_from = |resting: &str| {
            let mut build = Build::default();
            let own = build.gore("Alert_Sleep");
            let playing = build.gate(
                crate::keys::PLACE_TASK_KEY,
                CompareOp::Equal,
                PLAYING_TASK_STATE,
                own,
            );
            let plain = build.gore("Alert");
            // The game's alert leaves cannot be interrupted (`Stand_Up`, `Alerted`).
            for leaf in [own, plain] {
                build.data.nodes[leaf as usize].interruptable = false;
            }
            let alert = build.selector(&[playing, plain]);
            let seen = build.gate("Target_Dist", CompareOp::LessThanOrEqual, NEAR_M, alert);
            let rest = build.idle(resting);
            let root = build.selector(&[seen, rest]);
            let data = build.finish(root);
            let mut world = TestWorld::default();
            let mut mob = brain(&data);
            let mut tasks = run(&data, &mut mob, &mut world, RESTING_MS);
            world.set(EngineKey::TargetDist, Value::Float(NEAR_M));
            // The first alert only: it has not ended yet.
            tasks.extend(run(&data, &mut mob, &mut world, RESTING_MS + WAKING_MS));
            tasks
        };
        assert_eq!(
            woken_from(crate::keys::PLACE_TASK_KEY),
            [crate::keys::PLACE_TASK_KEY, "Alert_Sleep"]
        );
        assert_eq!(woken_from("Idle"), ["Idle", "Alert"]);
    }

    /// A text compares equal to the same text in another letter case (the trees'
    /// `POI_Interact_LOW` against a spawner's `POI_Interact_Low`).
    #[test]
    fn a_condition_compares_texts_in_any_letter_case() {
        let woken_at = |place: &str| {
            let mut build = Build::default();
            let tree_text = build.name("POI_Interact_LOW");
            let own = build.gore("Alert_Interact_Low");
            let mut names_place =
                build.condition(EngineKey::WaypointTask.name(), CompareOp::Equal, 0.0);
            names_place.right = Param::literal(Value::Text(tree_text));
            let at_place = build.node(NodeKind::BlackboardCondition {
                child: Some(own),
                gates: Box::new(Gates {
                    entry: ConditionGroup {
                        any: false,
                        conditions: vec![names_place],
                    },
                    ..Gates::default()
                }),
            });
            let plain = build.gore("Alert");
            let root = build.selector(&[at_place, plain]);
            let level_text = build.name(place);
            let data = build.finish(root);
            let mut world = TestWorld::default();
            world.set(EngineKey::WaypointTask, Value::Text(level_text));
            let mut mob = brain(&data);
            run(&data, &mut mob, &mut world, 0)
        };
        assert_eq!(woken_at("POI_Interact_Low"), ["Alert_Interact_Low"]);
        assert_eq!(woken_at("POI_Sleep"), ["Alert"]);
    }

    #[test]
    fn a_frequency_limiter_and_a_count_limiter_gate_their_child() {
        let mut build = Build::default();
        let fidget = build.gore("Fidget");
        let limited = build.node(NodeKind::FrequencyLimiter {
            child: Some(fidget),
            min: Param::literal(Value::Float(5.0)),
            max: Param::literal(Value::Float(5.0)),
            stamp_on_success: true,
            stamp_on_failure: false,
        });
        let alert = build.gore("Alert");
        let once = build.node(NodeKind::CountLimiter {
            child: Some(alert),
            max: Param::literal(Value::Int(1)),
            count_on_success: true,
            count_on_failure: false,
        });
        let idle = build.idle("Idle");
        let root = build.selector(&[once, limited, idle]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        // Alert 0 to 1.4 s, Fidget to 2.8 s (open again at 7.8 s), Idle, Fidget to 9.2 s.
        let tasks = run(&data, &mut mob, &mut world, 10_000);
        assert_eq!(tasks, ["Alert", "Fidget", "Idle", "Fidget", "Idle"]);
    }

    /// The trial's empress calls her pedestals 1.17 s into the start of her wait: a start that is
    /// cut before that plays again, one that is cut after it does not.
    #[test]
    fn a_cut_call_plays_again_until_the_helpers_came() {
        const CUT_MS: u64 = 500;
        const PEDESTALS: i64 = 4;
        for came in [false, true] {
            let mut build = Build::default();
            let enter = build.gore("Enter");
            let once = build.node(NodeKind::CountLimiter {
                child: Some(enter),
                max: Param::literal(Value::Int(1)),
                count_on_success: true,
                count_on_failure: false,
            });
            let alone = build.gate("Minion_Count", CompareOp::Equal, 0.0, once);
            let hold = build.idle("Hold");
            let root = build.selector(&[alone, hold]);
            let data = build.finish(root);
            let mut world = TestWorld::default();
            world.set(EngineKey::MinionCount, Value::Int(0));
            let mut mob = brain(&data);
            assert_eq!(run(&data, &mut mob, &mut world, CUT_MS), ["Enter"]);
            if came {
                world.set(EngineKey::MinionCount, Value::Int(PEDESTALS));
            }
            mob.interrupt(&Runtime::new(data.clone()), &world, &mut Vec::new());
            let next = run(&data, &mut mob, &mut world, 5_000);
            let wanted: &[&str] = if came { &["Hold"] } else { &["Enter", "Hold"] };
            assert_eq!(next, wanted, "came: {came}");
        }
    }

    #[test]
    fn a_weighted_utility_selector_draws_by_weight_and_keeps_its_choice() {
        let mut build = Build::default();
        let a = build.cage("A", FragmentLength::Loops, Vec::new());
        let b = build.cage("B", FragmentLength::Loops, Vec::new());
        let low = build.node_with(
            NodeKind::Sequencer(Children { first: 0, count: 0 }),
            1.0,
            true,
        );
        let wrapped_a = build.sequence(&[a]);
        let wrapped_b = build.sequence(&[b]);
        data_set_utility(&mut build, wrapped_a, 3.0);
        data_set_utility(&mut build, wrapped_b, 1.0);
        let children = build.children(&[wrapped_a, wrapped_b]);
        let root = build.node(NodeKind::UtilitySelector {
            children,
            method: SelectionMethod::WeightedRandom,
            top_n: u64::MAX,
            preserve_if_no_change: true,
            always_preserve: true,
        });
        assert_ne!(low, root);
        let data = build.finish(root);
        let mut picks = [0usize; 2];
        for seed in 0..2_000 {
            let mut mob = Brain::new(&Runtime::new(data.clone()), 0, seed).expect("brain");
            let mut world = TestWorld::default();
            let tasks = run(&data, &mut mob, &mut world, 1_000);
            assert_eq!(
                tasks.len(),
                1,
                "the choice is kept while it runs: {tasks:?}"
            );
            picks[usize::from(tasks[0] == "B")] += 1;
        }
        let share_a = picks[0] as f64 / 2_000.0;
        assert!((share_a - 0.75).abs() < 0.04, "A drawn {share_a}");
    }

    #[test]
    fn the_draw_of_a_later_step_does_not_cut_the_running_step() {
        // The wander tree (`WanderThenFidget`): a walk, then the weighted `FidgetOrNothing`.
        const RUN_MS: u64 = 5_000;
        let mut build = Build::default();
        let walk = build.cage("Walk", FragmentLength::Loops, Vec::new());
        let fidget = build.idle("Fidget");
        let nothing = build.idle("Nothing");
        let wrapped_fidget = build.sequence(&[fidget]);
        let wrapped_nothing = build.sequence(&[nothing]);
        data_set_utility(&mut build, wrapped_fidget, 1.0);
        data_set_utility(&mut build, wrapped_nothing, 1.0);
        let children = build.children(&[wrapped_fidget, wrapped_nothing]);
        let later = build.node(NodeKind::UtilitySelector {
            children,
            method: SelectionMethod::WeightedRandom,
            top_n: u64::MAX,
            preserve_if_no_change: true,
            always_preserve: true,
        });
        let steps = build.sequence(&[walk, later]);
        let idle = build.idle("Idle");
        let root = build.selector(&[steps, idle]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        assert_eq!(run(&data, &mut brain(&data), &mut world, RUN_MS), ["Walk"]);
    }

    fn data_set_utility(build: &mut Build, node: NodeId, utility: f32) {
        build.data.nodes[node as usize].utility = utility;
    }

    #[test]
    fn a_top_utility_selector_takes_the_highest_utility() {
        let mut build = Build::default();
        let a = build.idle("A");
        let b = build.idle("B");
        data_set_utility(&mut build, b, 2.0);
        let children = build.children(&[a, b]);
        let root = build.node(NodeKind::UtilitySelector {
            children,
            method: SelectionMethod::Top,
            top_n: u64::MAX,
            preserve_if_no_change: true,
            always_preserve: false,
        });
        let data = build.finish(root);
        let mut world = TestWorld::default();
        assert_eq!(run(&data, &mut brain(&data), &mut world, 0), ["B"]);
    }

    #[test]
    fn a_failed_continuation_stops_the_running_task() {
        let mut build = Build::default();
        let idle = build.idle("Chase");
        let continuation = build.condition("Target_Visible", CompareOp::Equal, 1.0);
        let watched = build.node(NodeKind::BlackboardCondition {
            child: Some(idle),
            gates: Box::new(Gates {
                continuation: ConditionGroup {
                    any: false,
                    conditions: vec![continuation],
                },
                ..Gates::default()
            }),
        });
        let data = build.finish(watched);
        let runtime = Runtime::new(data.clone());
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetVisible, Value::Bool(true));
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["Chase"]);
        world.set(EngineKey::TargetVisible, Value::Bool(false));
        world.now = TICK_MS;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(
            out.iter()
                .any(|command| matches!(command, Command::EndTask { .. })),
            "{out:?}"
        );
    }

    /// A boss's `Phase 0 - Wait` goes on until its condition ends, then its sequence plays the
    /// intro in the same tick: an ended continuation has finished, not failed.
    #[test]
    fn a_sequence_goes_on_when_the_continuation_of_its_step_ends() {
        let mut build = Build::default();
        let wait = build.idle("Wait");
        let waits = build.condition("Target_Visible", CompareOp::Equal, 0.0);
        let step = build.node(NodeKind::BlackboardCondition {
            child: Some(wait),
            gates: Box::new(Gates {
                continuation: ConditionGroup {
                    any: false,
                    conditions: vec![waits],
                },
                ..Gates::default()
            }),
        });
        let intro = build.gore("Intro");
        let root = build.sequence(&[step, intro]);
        let data = build.finish(root);
        let mut mob = brain(&data);
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetVisible, Value::Bool(false));
        assert_eq!(run(&data, &mut mob, &mut world, 0), ["Wait"]);
        world.set(EngineKey::TargetVisible, Value::Bool(true));
        assert_eq!(run(&data, &mut mob, &mut world, TICK_MS), ["Intro"]);
    }

    #[test]
    fn a_continuation_holds_a_running_child_and_does_not_gate_its_start() {
        let mut build = Build::default();
        let gore = build.gore("Gore");
        let condition = build.condition("Target_Dist", CompareOp::GreaterThan, NEAR_M);
        let gated = build.node(NodeKind::BlackboardCondition {
            child: Some(gore),
            gates: Box::new(Gates {
                continuation: ConditionGroup {
                    any: false,
                    conditions: vec![condition],
                },
                ..Gates::default()
            }),
        });
        let data = build.finish(gated);
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetDist, Value::Float(NEAR_M));
        let mut mob = brain(&data);
        let runtime = Runtime::new(data.clone());
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["Gore"], "it starts: entry holds");
        world.now += TICK_MS;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(
            out.iter()
                .any(|command| matches!(command, Command::EndTask { .. })),
            "its continuation stops it on the next tick: {out:?}"
        );
    }

    /// The cats' `FarCombatRangeBehavior`: over 8 m run, then swipe; under 8 m, leap. the run goes on
    /// under 8 m and ends in the swipe
    #[test]
    fn a_running_branch_goes_on_when_its_entry_no_longer_holds() {
        let mut build = Build::default();
        let run = build.idle("Run");
        let swipe = build.gore("Swipe");
        let run_then_swipe = build.sequence(&[run, swipe]);
        let far = build.gate(
            "Target_Dist",
            CompareOp::GreaterThan,
            NEAR_M,
            run_then_swipe,
        );
        let leap = build.gore("Leap");
        let root = build.selector(&[far, leap]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetDist, Value::Float(2.0 * NEAR_M));
        let mut mob = brain(&data);
        let runtime = Runtime::new(data.clone());
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["Run"]);
        world.set(EngineKey::TargetDist, Value::Float(NEAR_M / 2.0));
        world.now += TICK_MS;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(out.is_empty(), "it runs on: {out:?}");
    }

    #[test]
    fn a_mob_that_loses_its_target_leaves_its_fight() {
        let mut build = Build::default();
        let fight = build.idle("Combat_Idle");
        let fight = build.gate("Has_Target", CompareOp::Equal, 1.0, fight);
        let rest = build.idle("Idle");
        let root = build.selector(&[fight, rest]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        world.set(EngineKey::HasTarget, Value::Bool(true));
        let mut mob = brain(&data);
        let runtime = Runtime::new(data.clone());
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["Combat_Idle"]);
        world.set(EngineKey::HasTarget, Value::Bool(false));
        world.now += TICK_MS;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["Idle"]);
    }

    #[test]
    fn a_timer_ends_a_strafe_at_half_its_time() {
        let mut build = Build::default();
        let strafe = build.strafe("Strafe");
        let subtree = build.sub_tree(strafe);
        let timer = build.timer(TIMER_S, subtree);
        let after = build.idle("After");
        let root = build.sequence(&[timer, after]);
        let data = build.finish(root);
        let half_ms = ms_of(TIMER_S.into()) / 2;
        let mut world = TestWorld::default();
        let mut brain = brain(&data);
        let before = half_ms - 2 * TICK_MS;
        assert!(run(&data, &mut brain, &mut world, before).is_empty());
        let end = half_ms + 2 * TICK_MS;
        assert_eq!(run(&data, &mut brain, &mut world, end), ["After"]);
    }

    #[test]
    fn a_timer_gives_an_idle_its_whole_time() {
        let mut build = Build::default();
        let idle = build.idle("Wait");
        let timer = build.timer(TIMER_S, idle);
        let after = build.idle("After");
        let root = build.sequence(&[timer, after]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        let mut brain = brain(&data);
        let before = ms_of(TIMER_S.into()) - TICK_MS;
        assert_eq!(run(&data, &mut brain, &mut world, before), ["Wait"]);
        let end = ms_of(TIMER_S.into()) + 2 * TICK_MS;
        assert_eq!(run(&data, &mut brain, &mut world, end), ["After"]);
    }

    /// Two trees of one mob, each with its own idle, and the leaves that run.
    #[test]
    fn a_mob_runs_every_tree_of_its_slice() {
        let mut build = Build::default();
        let first = build.idle("Combat_Idle");
        let second = build.idle("Idle");
        let data = build.finish_trees(&[first, second]);
        let runtime = Runtime::new(data.clone());
        let world = TestWorld::default();
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["Combat_Idle", "Idle"]);
        assert_eq!(mob.running_leaves(&data).count(), 2);
    }

    /// The move of the second tree ends by its own report, and the first tree goes on.
    #[test]
    fn a_move_report_goes_to_the_tree_that_plays_the_move() {
        let mut build = Build::default();
        let first = build.idle("Combat_Idle");
        let strafe = build.strafe("Strafe");
        let after = build.idle("After");
        let second = build.sequence(&[strafe, after]);
        let data = build.finish_trees(&[first, second]);
        let runtime = Runtime::new(data.clone());
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        let slot = out
            .iter()
            .find_map(|command| match command {
                Command::Strafe { slot, .. } => Some(*slot),
                _ => None,
            })
            .expect("the second tree strafes");
        mob.report_motion(slot, MotionOutcome::Arrived);
        world.now += TICK_MS;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["After"]);
    }

    /// A hit cuts the plans of all trees of the mob.
    #[test]
    fn an_interrupt_ends_the_plan_of_every_tree() {
        let mut build = Build::default();
        let first = build.idle("Combat_Idle");
        let second = build.idle("Idle");
        let data = build.finish_trees(&[first, second]);
        let runtime = Runtime::new(data.clone());
        let world = TestWorld::default();
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        out.clear();
        mob.interrupt(&runtime, &world, &mut out);
        let ended = |command: &&Command| matches!(command, Command::EndTask { .. });
        assert_eq!(out.iter().filter(ended).count(), 2);
        assert_eq!(mob.running_leaves(&data).count(), 0);
    }

    /// An attack that cannot be cut plays to its end when the continuation of its gate fails;
    /// one that can be cut stops ([`a_continuation_holds_a_running_child_and_does_not_gate_its_start`]).
    #[test]
    fn a_failed_continuation_does_not_cut_an_action_that_cannot_be_cut() {
        let mut build = Build::default();
        let gore = build.gore("Gore");
        let condition = build.condition("Target_Dist", CompareOp::GreaterThan, NEAR_M);
        let gated = build.node(NodeKind::BlackboardCondition {
            child: Some(gore),
            gates: Box::new(Gates {
                continuation: ConditionGroup {
                    any: false,
                    conditions: vec![condition],
                },
                ..Gates::default()
            }),
        });
        let mut data = build.finish(gated);
        data.nodes[gore as usize].interruptable = false;
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetDist, Value::Float(NEAR_M));
        let mut mob = brain(&data);
        let runtime = Runtime::new(data.clone());
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["Gore"]);
        world.now += TICK_MS;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(out.is_empty(), "it plays on: {out:?}");
    }

    #[test]
    fn a_timer_ends_its_child_with_its_result() {
        for (succeed, expected) in [(true, "After"), (false, "Fallback")] {
            let mut build = Build::default();
            let idle = build.idle("Wait");
            let timer = build.node(NodeKind::Timer {
                child: Some(idle),
                min: Param::literal(Value::Float(1.0)),
                max: Param::literal(Value::Float(1.0)),
                succeed_on_timeout: succeed,
            });
            let after = build.idle("After");
            let sequence = build.sequence(&[timer, after]);
            let fallback = build.idle("Fallback");
            let once = build.node(NodeKind::CountLimiter {
                child: Some(sequence),
                max: Param::literal(Value::Int(1)),
                count_on_success: true,
                count_on_failure: true,
            });
            let root = build.selector(&[once, fallback]);
            let data = build.finish(root);
            let mut world = TestWorld::default();
            let tasks = run(&data, &mut brain(&data), &mut world, 1_500);
            assert_eq!(tasks, ["Wait", expected], "succeed {succeed}");
        }
    }

    #[test]
    fn facts_tags_and_cage_tags_change_the_blackboard() {
        let mut build = Build::default();
        let counter = build.key("Hits");
        let add = build.node(NodeKind::SetFact {
            key: counter,
            op: FactOp::Add,
            value: Param::literal(Value::Int(2)),
        });
        let alerted = build.name("Alerted");
        let alert = build.cage(
            "Alert",
            FragmentLength::Seconds(GORE_S),
            vec![TagActivity {
                condition: CageCondition::True,
                cases: vec![(
                    CageCondition::True,
                    TagCase {
                        tag: alerted,
                        on_enter: TagEffect::Set,
                        on_exit: TagEffect::NoEffect,
                        delay_s: 0.0,
                    },
                )],
            }],
        );
        let chain = build.name("ChainAttack");
        let gore = build.gore("Gore");
        let chained = build.node(NodeKind::SetMannequinTag {
            child: Some(gore),
            tag: chain,
        });
        let root = build.sequence(&[add, alert, chained]);
        let data = build.finish(root);
        let runtime = Runtime::new(data.clone());
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(mob.fact(counter), Some(Value::Int(2)));
        assert!(mob.has_tag(alerted));
        world.now = 1_500;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(mob.has_tag(chain), "set while the gore runs");
        world.now = 3_000;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(!mob.has_tag(chain), "cleared after it");
        assert_eq!(
            mob.fact(counter),
            Some(Value::Int(2)),
            "the end of the plan"
        );
        world.now += NEW_PLAN_MS;
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(mob.fact(counter), Some(Value::Int(4)), "the plan ran again");
        assert_eq!(mob.archetype(), 0);
        assert!(mob.tags().contains(&alerted));
        assert_eq!(
            mob.resolve(&runtime, &world, &Param::of_key(counter)),
            Some(Value::Int(4))
        );
    }

    /// The case of a tag activity that holds while the mob has `when`.
    fn case_of(
        when: NameId,
        tag: NameId,
        on_enter: TagEffect,
        on_exit: TagEffect,
    ) -> (CageCondition, TagCase) {
        let case = TagCase {
            tag,
            on_enter,
            on_exit,
            delay_s: 0.0,
        };
        (CageCondition::Tag(when), case)
    }

    /// `wolf_combat.actionlist`, `Attack_Bite_Combo`: its case `StopChainAttack` clears
    /// `ChainAttack` as it starts, so the last bite of a chain plays to its own end, not to the
    /// short one of a chained bite (retail: 1,070 ms).
    #[test]
    fn the_last_bite_of_a_chain_ends_by_the_tags_it_sets_as_it_starts() {
        const CHAINED_OFFSET_S: f32 = 1.6;
        let done_at = |last: bool| {
            let mut build = Build::default();
            let (chain, stop) = (build.name("ChainAttack"), build.name("StopChainAttack"));
            let bite = build.cage(
                "Bite",
                FragmentLength::Seconds(GORE_S),
                vec![TagActivity {
                    condition: CageCondition::True,
                    cases: vec![case_of(stop, chain, TagEffect::Clear, TagEffect::NoEffect)],
                }],
            );
            build.data.cage_actions[0]
                .completion
                .as_mut()
                .expect("a completion")
                .conditional = vec![(CageCondition::Tag(chain), CHAINED_OFFSET_S)];
            let mut child = build.node(NodeKind::SetMannequinTag {
                child: Some(bite),
                tag: chain,
            });
            if last {
                child = build.node(NodeKind::SetMannequinTag {
                    child: Some(child),
                    tag: stop,
                });
            }
            let root = build.sequence(&[child]);
            let data = build.finish(root);
            let mut out = Vec::new();
            brain(&data).tick(&Runtime::new(data.clone()), &TestWorld::default(), &mut out);
            out.iter().find_map(|command| match command {
                Command::PlayTask { done_at_ms, .. } => *done_at_ms,
                _ => None,
            })
        };
        let after = |offset_s: f32| Some(ms_of(f64::from(GORE_S - offset_s)));
        assert_eq!(done_at(false), after(CHAINED_OFFSET_S));
        assert_eq!(done_at(true), after(GORE_OFFSET_S));
    }

    /// `catacombs_icegolem_reaction.actionlist`, `Reaction`: each one takes the boss on by one
    /// phase, and the phase before it goes as the reaction ends.
    #[test]
    fn a_boss_reaction_moves_the_boss_to_its_next_phase() {
        use TagEffect::{Clear, NoEffect, Set};
        let mut build = Build::default();
        let phases = ["Phase1", "Phase2", "Phase3"].map(|phase| build.name(phase));
        let [first, second, third] = phases;
        let on = |cases| TagActivity {
            condition: CageCondition::True,
            cases,
        };
        let reaction = build.cage(
            "Reaction",
            FragmentLength::Seconds(GORE_S),
            vec![
                on(vec![
                    case_of(second, third, Set, NoEffect),
                    case_of(first, second, Set, NoEffect),
                ]),
                on(vec![
                    case_of(third, second, NoEffect, Clear),
                    case_of(second, first, NoEffect, Clear),
                ]),
            ],
        );
        let root = build.sequence(&[reaction]);
        let data = build.finish(root);
        let (runtime, world) = (Runtime::new(data.clone()), TestWorld::default());
        let mut boss = brain(&data);
        boss.tags = vec![first];
        let has = |boss: &Brain| phases.map(|phase| boss.has_tag(phase));
        let react = |boss: &mut Brain| {
            boss.engine_action(&runtime, &world, 0, &mut Vec::new());
            boss.engine_action_end(&runtime, &world, 0, &mut Vec::new());
            has(boss)
        };
        assert_eq!(react(&mut boss), [false, true, false]);
        assert_eq!(react(&mut boss), [false, false, true]);
    }

    /// The action lists' `IfThenElse` on `IfMannequinMarker`: `Light_Fuse` of
    /// `risen_combat.actionlist` sets `LitFuse` at its marker, and the bomber's tree lights its
    /// fuse again and again without it.
    #[test]
    fn a_tag_behind_a_marker_changes_with_the_marker_while_its_action_plays() {
        use crate::data::ProcWindow;
        const MARKER_S: (f32, f32) = (0.5, 0.8);
        let mut build = Build::default();
        let (lit, held) = (build.name("LitFuse"), build.name("Held"));
        let marker = build.name("LightFuseMarker");
        let tag = |tag, on_exit| TagActivity {
            condition: CageCondition::Marker(marker),
            cases: vec![(
                CageCondition::True,
                TagCase {
                    tag,
                    on_enter: TagEffect::Set,
                    on_exit,
                    delay_s: 0.0,
                },
            )],
        };
        let fuse = build.cage(
            "Light_Fuse",
            FragmentLength::Seconds(GORE_S),
            vec![tag(lit, TagEffect::NoEffect), tag(held, TagEffect::Clear)],
        );
        let (clip, param) = (build.name(NAMED_CLIP), build.name(NAMED_CLIP_NAME));
        let shown = build.name("lightfusemarker");
        build.data.cage_actions[0].variants[0]
            .windows
            .push(ProcWindow {
                kind: clip,
                start_s: MARKER_S.0,
                end_s: Some(MARKER_S.1),
                params: vec![(param, shown)],
                shapes: Vec::new(),
            });
        let root = build.sequence(&[fuse]);
        let data = build.finish(root);
        let runtime = Runtime::new(data.clone());
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        let mut out = Vec::new();
        let mut tags_at = |mob: &mut Brain, now| {
            world.now = now;
            mob.tick(&runtime, &world, &mut out);
            (mob.has_tag(lit), mob.has_tag(held))
        };
        assert_eq!(tags_at(&mut mob, 0), (false, false), "before the marker");
        assert_eq!(tags_at(&mut mob, 400), (false, false));
        assert_eq!(tags_at(&mut mob, 600), (true, true), "at the marker");
        assert_eq!(tags_at(&mut mob, 900), (true, false), "after its end");

        let mut cut = brain(&data);
        assert_eq!(tags_at(&mut cut, 0), (false, false));
        let world = TestWorld::default();
        cut.engine_action(&runtime, &world, 0, &mut Vec::new());
        assert!(cut.delayed_tags.is_empty(), "a cut action sets no marker");
    }

    /// A turn whose entry is a blend space of clips of different lengths ends by the angle to
    /// the target. Live 2026-11-23 (sim 12:43:59): a skeleton of `skeleton_sword` took a player
    /// 11.3 m away by sight, started `Alert_Turn` (a `DesiredFacing` blend space; its length was
    /// Unknown) and stood in it for the rest of the run, the player 7 m from it.
    #[test]
    fn a_turn_of_a_facing_blend_space_ends_by_the_angle_to_the_target() {
        use crate::data::{FacingLength, FacingMode};
        const IDLE_S: f32 = 2.5;
        const QUARTER_S: f32 = 1.5;
        const QUARTER_DEG: f32 = 90.0;
        let mut build = Build::default();
        let turn = build.cage(
            "Alert_Turn",
            FragmentLength::ByFacing(vec![
                FacingLength {
                    facing_rad: 0.0,
                    seconds: IDLE_S,
                },
                FacingLength {
                    facing_rad: QUARTER_DEG.to_radians(),
                    seconds: QUARTER_S,
                },
            ]),
            Vec::new(),
        );
        let gore = build.gore("Gore");
        let root = build.sequence(&[turn, gore]);
        let mut data = build.finish(root);
        data.cage_actions[0].facing = Some(FacingMode::AngleToTarget);
        let runtime = Runtime::new(data.clone());
        let mut world = TestWorld::default();
        world.set(EngineKey::TargetAngle, Value::Float(QUARTER_DEG));
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        let turn_ends_ms = ms_of(f64::from(QUARTER_S - crate::build::COMPLETION_OFFSET_S));
        let played = |out: &[Command]| -> Vec<(u32, Option<u64>)> {
            out.iter()
                .filter_map(|command| match command {
                    Command::PlayTask {
                        action, done_at_ms, ..
                    } => Some((*action, *done_at_ms)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(played(&out), vec![(0, Some(turn_ends_ms))]);
        world.now = turn_ends_ms;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(
            played(&out).first().map(|(action, _)| *action),
            Some(1),
            "the gore follows the turn"
        );
    }

    /// A task the tree waits for ends when the length of its entry is Unknown (the Anubian
    /// brute's `Alert_Turn`, build 25810808).
    #[test]
    fn a_waited_task_of_unknown_length_ends() {
        let mut build = Build::default();
        let turn = build.cage("Alert_Turn", FragmentLength::Unknown, Vec::new());
        let gore = build.gore("Gore");
        let root = build.sequence(&[turn, gore]);
        let data = build.finish(root);
        let runtime = Runtime::new(data.clone());
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        let plays_gore = |out: &[Command]| {
            out.iter()
                .any(|command| matches!(command, Command::PlayTask { action: 1, .. }))
        };
        assert!(!plays_gore(&out), "the turn plays first");
        world.now = ms_of(f64::from(UNKNOWN_LENGTH_S));
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(plays_gore(&out), "the gore follows the turn");
    }

    #[test]
    fn a_navigation_waits_for_the_sim_and_uses_the_slice_config() {
        let mut build = Build::default();
        let nav = build.navigation("Move_Combat", Some("RunToTarget"));
        let run_config = build.name("RunToTarget");
        let gore = build.gore("Gore");
        let root = build.sequence(&[nav, gore]);
        let mut data = build.finish(root);
        data.archetypes[0]
            .nav_configs
            .push(crate::build::run_config(run_config));
        let runtime = Runtime::new(data.clone());
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &world, &mut out);
        let Some(Command::Navigate {
            slot,
            config,
            destination,
            ..
        }) = out.first().cloned()
        else {
            panic!("{out:?}");
        };
        assert_eq!(config, Some(0));
        assert_eq!(destination, Destination::Target);
        world.now = 500;
        out.clear();
        mob.tick(&runtime, &world, &mut out);
        assert!(out.is_empty(), "still moving");
        mob.report_motion(slot, MotionOutcome::Arrived);
        world.now = 533;
        mob.tick(&runtime, &world, &mut out);
        assert_eq!(played(&out, &data), ["Gore"]);
    }

    /// the boar's `ChargeCloseRange`: `NavKey` `Selected_Pos` and a pick of its own, and no
    /// `SelectPosition` step before it
    #[test]
    fn a_charge_picks_the_place_that_its_key_names() {
        const CHARGE: &str = "Attack_Charge_CAGE_Task";
        let mut build = Build::default();
        let root = build.navigation_to(CHARGE, None, PositionType::Target);
        let key = build.key(EngineKey::SelectedPos.name());
        let mut data = build.finish(root);
        let NodeKind::Navigation(nav) = &mut data.nodes[root as usize].kind else {
            panic!("a walk");
        };
        nav.nav_key = Some(key);
        let runtime = Runtime::new(data.clone());
        let mut mob = brain(&data);
        let mut out = Vec::new();
        mob.tick(&runtime, &TestWorld::default(), &mut out);
        let [
            Command::Navigate {
                destination: Destination::Point(place),
                ..
            },
        ] = out[..]
        else {
            panic!("{out:?}");
        };
        assert_eq!(mob.fact(key), Some(Value::Vec3(place)));
    }

    /// the crawler's tree: the run whose config picks a point at the mob itself does not plan,
    /// the plain run after it does
    #[test]
    fn a_run_at_the_mob_itself_leaves_its_place_to_the_next_run() {
        const AT_ITSELF: &str = "RunToTarget_Faster";
        const AT_TARGET: &str = "RunToTarget";
        let mut build = Build::default();
        let runs =
            [AT_ITSELF, AT_TARGET].map(|config| build.navigation(COMBAT_RUN_TASK, Some(config)));
        let kinds = [AT_ITSELF, AT_TARGET].map(|config| build.name(config));
        let root = build.selector(&runs);
        let mut data = build.finish(root);
        data.archetypes[0].nav_configs = [PositionType::Own, PositionType::Target]
            .into_iter()
            .zip(kinds)
            .map(|(origin, kind)| crate::data::NavConfig {
                select_position: Some(SelectPositionParams {
                    anchor: PositionType::Own,
                    ..crate::build::point_pick(origin)
                }),
                ..crate::build::run_config(kind)
            })
            .collect();
        let runtime = Runtime::new(data.clone());
        let mut out = Vec::new();
        brain(&data).tick(&runtime, &TestWorld::default(), &mut out);
        assert!(
            matches!(
                out[..],
                [Command::Navigate {
                    config: Some(1),
                    ..
                }]
            ),
            "{out:?}"
        );
    }

    #[test]
    fn a_move_into_the_air_needs_free_air_above() {
        const FLIGHT_M: f32 = 5.0;
        let mut build = Build::default();
        let take_flight = build.gore("Take_Flight");
        let fly = build.node(NodeKind::VisibilityRaycast {
            child: Some(take_flight),
            start: PositionType::Own,
            end: PositionType::AboveStartPosition,
            offset: Param::literal(Value::Float(FLIGHT_M)),
        });
        let swipe = build.gore("Swipe");
        let root = build.selector(&[fly, swipe]);
        let data = build.finish(root);
        for (roof_m, first) in [
            (None, "Take_Flight"),
            (Some(FLIGHT_M * 2.0), "Take_Flight"),
            (Some(FLIGHT_M / 2.0), "Swipe"),
        ] {
            let mut world = TestWorld {
                roof_m,
                ..TestWorld::default()
            };
            let mut mob = brain(&data);
            let tasks = run(&data, &mut mob, &mut world, TICK_MS);
            assert_eq!(tasks[0], first, "a roof at {roof_m:?}");
        }
    }

    #[test]
    fn permissive_sequences_parallels_and_always_succeed_finish_as_the_client_logs() {
        let mut build = Build::default();
        let never = build.gore("Never");
        let unplanned = build.node(NodeKind::RandomChance {
            child: Some(never),
            rate: Param::literal(Value::Float(0.0)),
        });
        let after = build.gore("After");
        let children = build.children(&[unplanned, after]);
        let permissive = build.node(NodeKind::PermissiveSequencer(children));
        let heal = build.gore("Heal");
        let spec = build.cooldown_spec("Heal", 30.0, 30.0);
        let set = build.node(NodeKind::SetCooldown(spec));
        let parallel_children = build.children(&[heal, set]);
        let parallel = build.node(NodeKind::Parallel {
            children: parallel_children,
            completion_mode: Param::literal(Value::Int(COMPLETION_ALL)),
        });
        let also_missing = build.cage_params("AlsoNotInGrid");
        let failing_again = build.node(NodeKind::Cage(Box::new(also_missing)));
        let forced = build.node(NodeKind::AlwaysSucceed {
            child: Some(failing_again),
            during_evaluation: false,
            during_execution: true,
        });
        let last = build.gore("Last");
        let root = build.sequence(&[permissive, parallel, forced, last]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        let tasks = run(&data, &mut mob, &mut world, 3_000);
        assert_eq!(tasks[..3], ["After", "Heal", "Last"], "{tasks:?}");
        assert!(
            mob.cooldown_until(data.name_id("Heal").expect("name"), 3_000)
                .is_some()
        );
    }

    /// Observed (client): `FUN_142635b20` fails a permissive sequence whose child fails while it
    /// runs, and `FUN_142635340` one of which no child plans.
    #[test]
    fn a_permissive_sequence_fails_with_a_running_child_or_with_no_child_planned() {
        let mut build = Build::default();
        let missing = build.cage_params("NotInGrid");
        let failing = build.node(NodeKind::Cage(Box::new(missing)));
        let never = build.gore("Never");
        let children = build.children(&[failing, never]);
        let stops = build.node(NodeKind::PermissiveSequencer(children));
        let forced = build.node(NodeKind::AlwaysSucceed {
            child: Some(stops),
            during_evaluation: false,
            during_execution: true,
        });
        let unlikely = build.gore("Unlikely");
        let chance = build.node(NodeKind::RandomChance {
            child: Some(unlikely),
            rate: Param::literal(Value::Float(0.0)),
        });
        let children = build.children(&[chance]);
        let empty = build.node(NodeKind::PermissiveSequencer(children));
        let idle = build.idle("Idle");
        let next = build.selector(&[empty, idle]);
        let root = build.sequence(&[forced, next]);
        let data = build.finish(root);
        assert_eq!(
            run(&data, &mut brain(&data), &mut TestWorld::default(), 0),
            ["Idle"]
        );
    }

    /// a plan is made whole as its order starts. a repeater plans its child again, so a selector in
    /// its second round takes the way of now (the hungry howl of `Hercyne_Typhon`)
    #[test]
    fn a_choice_in_the_second_round_of_a_repeater_goes_by_the_facts_of_then() {
        for (near_m, expected) in [(2.0, "Close"), (NEAR_M + 9.0, "Long")] {
            let mut build = Build::default();
            let lasting = |build: &mut Build, task: &str| {
                let params = Box::new(build.cage_params(task));
                build.gore(task);
                build.node_with(NodeKind::Cage(params), 0.0, false)
            };
            let prepare = lasting(&mut build, "Prepare");
            let close = lasting(&mut build, "Close");
            let long = lasting(&mut build, "Long");
            let spec = build.cooldown_spec("Turn", 1.0, 1.0);
            let set = build.node_with(NodeKind::SetCooldown(spec), 0.0, false);
            let turn = NodeKind::IsCooldownActive {
                child: Some(set),
                name: spec.name,
                invert: true,
            };
            let turn = build.node_with(turn, 0.0, false);
            let close = build.gate("Target_Dist", CompareOp::LessThanOrEqual, NEAR_M, close);
            let ways = build.selector(&[turn, close, long]);
            let twice = Param::literal(Value::Int(2));
            let unset = Param::literal(Value::Float(0.0));
            let end = NodeKind::Repeater {
                child: Some(ways),
                count_min: twice,
                count_max: twice,
                seconds_min: unset,
                seconds_max: unset,
            };
            let end = build.node_with(end, 0.0, false);
            let root = build.sequence(&[prepare, end]);
            let data = build.finish(root);
            let mut world = TestWorld::default();
            let mut mob = brain(&data);
            // at the start the other way is the right one
            let first_m = if near_m < NEAR_M { 30.0 } else { 0.5 };
            world.set(EngineKey::TargetDist, Value::Float(first_m));
            assert_eq!(run(&data, &mut mob, &mut world, 0), ["Prepare"]);
            world.set(EngineKey::TargetDist, Value::Float(near_m));
            let lasts_ms = ms_of(f64::from(GORE_S - GORE_OFFSET_S));
            let next = run(&data, &mut mob, &mut world, lasts_ms + 3 * TICK_MS);
            assert_eq!(next, [expected]);
        }
    }

    #[test]
    fn a_random_chance_of_zero_never_plans_and_of_one_always() {
        for (rate, expected) in [(0.0, "Idle"), (1.0, "Gore")] {
            let mut build = Build::default();
            let gore = build.gore("Gore");
            let chance = build.node(NodeKind::RandomChance {
                child: Some(gore),
                rate: Param::literal(Value::Float(rate)),
            });
            let idle = build.idle("Idle");
            let root = build.selector(&[chance, idle]);
            let data = build.finish(root);
            let mut world = TestWorld::default();
            assert_eq!(run(&data, &mut brain(&data), &mut world, 0), [expected]);
        }
    }

    #[test]
    fn a_permissive_sequence_skips_a_child_whose_chance_fails() {
        for (rate, expected) in [
            (0.0, vec!["First", "Last"]),
            (1.0, vec!["First", "Gore", "Last"]),
        ] {
            let mut build = Build::default();
            let first = build.gore("First");
            let gore = build.gore("Gore");
            let chance = build.node(NodeKind::RandomChance {
                child: Some(gore),
                rate: Param::literal(Value::Float(rate)),
            });
            let last = build.idle("Last");
            let children = build.children(&[first, chance, last]);
            let root = build.node(NodeKind::PermissiveSequencer(children));
            let data = build.finish(root);
            let mut world = TestWorld::default();
            assert_eq!(run(&data, &mut brain(&data), &mut world, 5_000), expected);
        }
    }

    #[test]
    fn a_repeater_runs_its_child_the_drawn_number_of_times() {
        let mut build = Build::default();
        let gore = build.gore("Gore");
        let repeat = build.node(NodeKind::Repeater {
            child: Some(gore),
            count_min: Param::literal(Value::Int(3)),
            count_max: Param::literal(Value::Int(3)),
            seconds_min: Param::literal(Value::Float(0.0)),
            seconds_max: Param::literal(Value::Float(0.0)),
        });
        let after = build.idle("After");
        let sequence = build.sequence(&[repeat, after]);
        let data = build.finish(sequence);
        let mut world = TestWorld::default();
        let tasks = run(&data, &mut brain(&data), &mut world, 5_000);
        assert_eq!(tasks, ["Gore", "Gore", "Gore", "After"]);
    }

    #[test]
    fn a_delay_waits_and_an_interrupt_cancels_the_plan() {
        let mut build = Build::default();
        let delay = build.node(NodeKind::Delay {
            min: Param::literal(Value::Float(1.0)),
            max: Param::literal(Value::Float(1.0)),
        });
        let gore = build.gore("Gore");
        let root = build.sequence(&[delay, gore]);
        let data = build.finish(root);
        let runtime = Runtime::new(data.clone());
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        assert!(run(&data, &mut mob, &mut world, 900).is_empty());
        assert_eq!(run(&data, &mut mob, &mut world, 1_100), ["Gore"]);
        let mut out = Vec::new();
        mob.interrupt(&runtime, &world, &mut out);
        assert!(
            out.iter()
                .any(|command| matches!(command, Command::EndTask { .. }))
        );
        assert_eq!(mob.running_leaves(&data).count(), 0);
    }

    #[test]
    fn a_variable_monitor_restarts_its_child_when_the_value_changes() {
        let mut build = Build::default();
        let objective = build.key("Attack_Objective_Pos");
        let walk = build.idle("Walk");
        let monitor = build.node(NodeKind::VariableMonitor {
            child: Some(walk),
            key: objective,
        });
        let data = build.finish(monitor);
        let mut world = TestWorld::default();
        world.set(EngineKey::AttackObjectivePos, Value::Vec3([1.0, 0.0, 0.0]));
        let mut mob = brain(&data);
        assert_eq!(run(&data, &mut mob, &mut world, 100), ["Walk"]);
        world.set(EngineKey::AttackObjectivePos, Value::Vec3([5.0, 0.0, 0.0]));
        assert_eq!(
            run(&data, &mut mob, &mut world, 200),
            ["Walk"],
            "started again"
        );
    }

    #[test]
    fn status_effect_keys_read_the_world() {
        let mut build = Build::default();
        let gore = build.gore("Gore");
        let rooted = build.gate("SE_Root_Effect", CompareOp::Equal, 1.0, gore);
        let idle = build.idle("Idle");
        let root = build.selector(&[rooted, idle]);
        let data = build.finish(root);
        let mut world = TestWorld::default();
        assert_eq!(run(&data, &mut brain(&data), &mut world, 0), ["Idle"]);
        world.effects.push("Root_Effect".to_owned());
        world.now = 0;
        assert_eq!(run(&data, &mut brain(&data), &mut world, 0), ["Gore"]);
    }

    #[test]
    fn the_brain_state_stays_small() {
        let mut build = Build::default();
        let gore = build.gore("Gore");
        let data = build.finish(gore);
        let mut world = TestWorld::default();
        let mut mob = brain(&data);
        run(&data, &mut mob, &mut world, 1_000);
        assert!(mob.state_bytes() < 1_024, "{} bytes", mob.state_bytes());
    }
}

#[cfg(all(test, feature = "local-data"))]
mod scale_tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Mobs ticked at once.
    const MOBS: usize = 100_000;
    /// Ticks before the measured one, so that every mob has a plan running.
    const WARM_UP_TICKS: u64 = 30;
    const TICK_MS: u64 = 33;
    /// Distances the mobs see their target at: 0.5 to 19.5 m (every band of the trees).
    const DISTANCE_STEPS: usize = 20;
    const DISTANCE_STEP_M: f32 = 1.0;
    const DISTANCE_START_M: f32 = 0.5;
    const ANGLE_STEPS: usize = 7;
    const ANGLE_STEP_DEG: f32 = 30.0;
    /// The budget of one tick of all mobs on one thread of this unoptimised test build (the
    /// sim ticks combat mobs at 30 Hz only near players, spread over its threads; study 5.3).
    const TICK_BUDGET: Duration = Duration::from_secs(2);
    /// The state budget per mob (study section 5.2: 0.5 to 1 KB).
    const STATE_BUDGET_BYTES: usize = 1_024;

    struct MobWorld {
        now: u64,
        distance: f32,
        angle: f32,
        has_target: bool,
    }

    impl World for MobWorld {
        fn now_ms(&self) -> u64 {
            self.now
        }

        fn engine_value(&self, key: EngineKey) -> Option<Value> {
            Some(match key {
                EngineKey::TargetDist => Value::Float(self.distance),
                EngineKey::TargetAngle => Value::Float(self.angle),
                EngineKey::HasTarget => Value::Bool(self.has_target),
                EngineKey::TargetVisible
                | EngineKey::TargetReachable
                | EngineKey::TargetDirectlyReachable => Value::Bool(self.has_target),
                EngineKey::SpawnPos | EngineKey::TargetPos => Value::Vec3([0.0; 3]),
                _ => return None,
            })
        }

        fn effect_stacks(&self, _effect: &str) -> u32 {
            0
        }

        fn category_stacks(&self, _category: &str) -> u32 {
            0
        }

        fn position(&self, _of: PositionType) -> Option<[f32; 3]> {
            Some([0.0; 3])
        }

        fn finds_targets(&self) -> bool {
            true
        }

        fn entity_query(&self, _params: &EntityQueryParams, _board: &dyn Blackboard) -> bool {
            false
        }

        fn entities_with_tag(&self, _tag: &str) -> u32 {
            0
        }

        fn can_act(&self, _kind: &NodeKind, _target_index: Option<u32>) -> bool {
            true
        }

        fn has_patrol(&self) -> bool {
            false
        }

        fn line_of_sight(&self, _from: [f32; 3], _to: [f32; 3]) -> bool {
            true
        }

        fn open_above(&self, _from: [f32; 3], _height_m: f32) -> bool {
            true
        }

        fn nav_clearance(&self, _direction_deg: f64, _distance: f64, _from_wall: f64) -> bool {
            true
        }

        fn select_position(
            &self,
            _params: &SelectPositionParams,
            _board: &dyn Blackboard,
        ) -> Option<[f32; 3]> {
            Some([1.0, 0.0, 0.0])
        }
    }

    #[test]
    fn a_hundred_thousand_mobs_tick_within_the_budget() {
        let data = AiData::load(&nw_content::layout::repo_layout())
            .expect("run `content-tool ai-data` first");

        let runtime = Runtime::new(data.clone());
        let with_tree: Vec<u32> = (0..data.archetypes.len() as u32)
            .filter(|index| {
                data.archetypes[*index as usize]
                    .trees
                    .iter()
                    .any(|tree| tree.tree.is_some())
            })
            .collect();
        let mut mobs: Vec<(Brain, MobWorld)> = (0..MOBS)
            .map(|index| {
                let archetype = with_tree[index % with_tree.len()];
                let brain = Brain::new(&runtime, archetype, index as u64).expect("brain");
                let world = MobWorld {
                    now: 0,
                    distance: DISTANCE_START_M + (index % DISTANCE_STEPS) as f32 * DISTANCE_STEP_M,
                    angle: (index % ANGLE_STEPS) as f32 * ANGLE_STEP_DEG,
                    has_target: index % 2 == 0,
                };
                (brain, world)
            })
            .collect();
        let mut out = Vec::new();
        for tick in 0..WARM_UP_TICKS {
            for (brain, world) in &mut mobs {
                world.now = tick * TICK_MS;
                out.clear();
                brain.tick(&runtime, world, &mut out);
            }
        }
        let started = Instant::now();
        for (brain, world) in &mut mobs {
            world.now = WARM_UP_TICKS * TICK_MS;
            out.clear();
            brain.tick(&runtime, world, &mut out);
        }
        let elapsed = started.elapsed();
        let state: usize = mobs.iter().map(|(brain, _)| brain.state_bytes()).sum();
        let per_mob = state / MOBS;
        assert!(elapsed < TICK_BUDGET, "{MOBS} mobs took {elapsed:?}");
        assert!(per_mob < STATE_BUDGET_BYTES, "{per_mob} bytes per mob");
        let running = mobs
            .iter()
            .filter(|(brain, _)| brain.running_leaves(&data).next().is_some())
            .count();
        assert!(running * 2 > MOBS, "only {running} mobs run a task");
    }
}
