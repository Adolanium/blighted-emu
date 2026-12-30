// SPDX-License-Identifier: AGPL-3.0-or-later
//! The encounters of the instance an instance sim runs (dungeon2 study, run 15): the stages of
//! each encounter of its game mode's level script ([`nw_world::dungeon_scripts`]), their spawn
//! timelines, objectives and actions, the encounter's reset at a wipe, and its end: the loot
//! of the loot containers it opens, and the instance's completion after the last one.
//!
//! The level script's own layout is data (encounter slices, `EncounterManagerComponent`,
//! `EncounterComponent`); how the server runs it is not in the client. The rules here follow
//! the class names, the fields and their values (Inferred, dungeon2 REPORT):
//!
//! - an encounter with `m_autoActivate` starts with the instance (after its delay); another
//!   starts when a living player comes within its volume's radius;
//! - its top stages run in order; a stage runs its spawn timeline and its start actions, then
//!   its child stages in order; it ends when its own objectives are done and (unless its
//!   children are optional) its children ended; a stage without objectives of its own ends with
//!   its children; a child whose objectives all wait for the parent runs beside the others and
//!   ends with the parent;
//! - an objective's time limit ends it (`m_succeedOnTimeout`) or fails its stage; a failed
//!   stage or a lost fight resets the encounter: its mobs go and it starts again. The level's own
//!   script says when a fight is lost ([`DungeonRun::follow_script`]): when the last body, living
//!   or dead, leaves the fight's area. A room that the script never resets keeps its state.
//!
//! The open world's encounters (its spawn groups: `WorldEvent_SpawnGroup_Single_Master` and
//! the others of [`nw_world::dungeon_scripts::OPEN_WORLD_LEVEL`]) run by the same stages, with
//! the open world's own start and end ([`OpenWorldRules`]; retail `12-8_demonstorm` and
//! `12-9_demonstorm2`: the storm priest shows `Spawn` when the player comes within 84 m, and
//! his swarmers come two at a time, 15 s apart, as his `Sub-Phase_01 - Spawn Swarmer Portals`
//! stage spawns them):
//!
//! - an encounter starts when a player comes within the sim's wake radius of it, not with the
//!   sim (Inferred: 329 encounters hold 1,875 mobs that would stand awake with no player near);
//! - when no player is that near for its grace period, it resets and waits again;
//! - an ended encounter starts again after its spawner's respawn time: a time in the spawn
//!   group's area spawner's `m_minRespawnRange` to `m_maxRespawnRange` (seconds), or the mob
//!   respawn time when its spawner has no range (Inferred);
//! - an encounter whose spawner does not spawn when it is enabled (`m_spawnOnEnable` 0: it
//!   waits for its trigger) does not start when a player comes near;
//! - a sim runs the encounters of its own cells.
//!
//! The corrupted breaches are the open world encounters of an alias spawner (breaches note
//! 2026-11-11): each `Darkness_SpawnGroup_Minor_Master` spawns one of four minor breach slices
//! (monolith, portal, grove, hive) at one of its seven spawn points, each
//! `Darkness_SpawnGroup_Major_Master` one of two major ones (portal, monolith) at its own place
//! (Observed: the slices, and the retail breaches stood at those places). The script holds one
//! encounter per slice and point, of one spawn group ([`Encounter::spawn_group`]):
//!
//! - one encounter of a group is its choice; the others wait idle and show no root. When the
//!   choice comes back after its respawn time, the group picks again (Inferred: `m_liveCount` 1,
//!   the alias' equal `Percent` weights; the retail pick is Unknown);
//! - a group chooses only encounters whose every objective can be met at their difficulty: each
//!   tracked target, and each spawn of a stage that counts its own spawns, has a slice of that
//!   difficulty that is a mob or a start object ([`completable`]). The carapaces, membranes and
//!   difficulty 5 and 6 cores have no retail entity table yet, so the breaches that need them
//!   never start (an encounter that cannot end would hold its place's mobs for nothing);
//! - a breach runs at the difficulty of its territory's level when it comes
//!   ([`DungeonRun::set_breach_levels`]): its spawns of a target with one slice per difficulty spawn that
//!   difficulty's slice and mob ([`TargetSlice::difficulty`], [`TargetSlice::difficulty_mobs`]);
//! - its success fires its difficulty's reward event ([`Encounter::rewards`]) for each player
//!   within the rewards' radius (Observed: each won retail breach gave the own player
//!   `Darkness_<Minor|Major>_DT<n>_T<k>` at the manager's succeeded status, 16 to 50 ms after
//!   it; the radius rule is Inferred from the slice's 500 m field). The list's
//!   `Darkness_Any_GlobalSuccess` goes to no player (Observed: none in the own game events of
//!   28 won breaches and 3 won Myrkgard events, batch E2 `breach_events.txt`).
//!
//! The hunts of First Light and the scenes of Weaver's Fen are the encounters of area spawners
//! that wait for players ([`area_groups`]).
//!
//! The darkness events of Myrkgard (findings `2026-11-13-catacomb-erosion.md` section E2) are
//! open world encounters of their spawn slices (`Enc_Darkness_Major_Portal_SM_01_Spawn` and four
//! more: two portals, three monoliths), at difficulty 6 (Observed: their portals' cores were
//! `darkness_core_major_portal_dt6`). Each one's reward list names one event, its key fragment,
//! given at any difficulty (Observed, `Playthrough_Part_18`: `Event_MyrkgardKeyFragment5` at the
//! north portal's success, unix 1793539616.726 s, 21 ms before its manager's succeeded status
//! reached the player; `Event_MyrkgardKeyFragment2` at the east monolith's, 1793539736.349 s).
//!
//! - A target of no mob (a hazard) of several difficulties spawns the slice of the highest one
//!   not above the encounter's (Inferred: the hazard aliases hold `_l1` to `_l4` only, and the
//!   difficulty 6 Myrkgard events gave `ApplyCurseL4`); a mob target keeps the slice of the
//!   encounter's own difficulty (above); a target of no mob spawns each of its slices once,
//!   though its alias names one more than once (Observed data: the minor hazard alias names
//!   `_l4` three times; retail players held one `ApplyCurseL4`, application 1).
//! - The effect areas of an encounter's slice and of the slices its stages spawn
//!   ([`nw_world::effect_areas::EffectAreas::slices`]) stand while their slice does
//!   ([`ScriptHost::open_slice_areas`]): an encounter's own from the time it is shown, a stage
//!   spawn's from its spawn; a reset takes the spawns' areas away, and both go
//!   [`AREAS_AFTER_SUCCESS_MS`] after the success (Observed: the own player lost the north
//!   portal's `ApplyCurseL4` 10.2 s after its manager's success, `Playthrough_Part_18`
//!   1427.3 s). Inferred: an encounter whose root another sim shows, or that its group did not
//!   choose, shows no areas here.

use bevy_ecs::entity::Entity;
use nw_bus::Point;
use nw_content::rewards::{EventGrant, Reward};
use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::slayer_script::levels::LevelAction;
use nw_sim_core::{Position, weighted};
use nw_world::catacomb_tiles::turned_point;
use nw_world::collision::Geometry;
use nw_world::dungeon_scripts::{
    Encounter, EncounterTasks, HazardObject, LevelScript, OPEN_WORLD_LEVEL, ObjectiveSpec,
    RandomizerChoice, Spawn, SpawnRandomizer, Stage, StageAction, StageObjective, Target,
    TargetMob, TargetSlice,
};
use nw_world::level_script::BossPhaseConfig;
use nw_world::records::PatrolPath;
use nw_world::slice_data::GUID_LEN;
use uuid::Uuid;

mod area_groups;
mod key_arena;
pub(super) use key_arena::holds as in_volume;

use super::day_night::holds;
use super::encounter_roots::{EncounterObjects, RootStep};
use super::gear::ItemReason;
use super::loot_bag::LimitsSent;
use super::tradeskill::ONE_FIRING;
use super::{Body, Player, SimWorld, Vitals, server_time_of};
use crate::mob_ai::{ObjectivePlace, script_mob_ai};
use crate::mobs::BroughtCreature;
use crate::objectives::Event;
use crate::random_encounters::throw_succeeds;

/// What the name of an encounter's intro stage holds, in lower case (`Intro 1 - Play`,
/// `01 - Intro - Brute Goliath`, `Stage1_Intro`; [`DungeonRun::boss_intro_over`]).
pub(super) const INTRO_STAGE_MARK: &str = "intro";

/// Milliseconds in a second.
const MS_PER_S: u64 = 1_000;
const MS_PER_S_F64: f64 = 1_000.0;
/// The SplitMix64 steps (Steele, Lea and Flood) that pick a respawn time in its range.
const SPLITMIX_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;
const SPLITMIX_MUL_A: u64 = 0xBF58_476D_1CE4_E5B9;
const SPLITMIX_MUL_B: u64 = 0x94D0_49BB_1331_11EB;
/// The high bits of a mixed value that make the share: 53, a double's mantissa.
const SHARE_BITS: u32 = 53;
const SHARE_SHIFT: u32 = u64::BITS - SHARE_BITS;
/// `EventType` values of an entity event (`slice_triggers`).
pub(super) const EVENT_TRIGGER: u32 = 0;
pub(super) const EVENT_ACTIVATE: u32 = 2;
pub(super) const EVENT_DEACTIVATE: u32 = 3;
/// The volume radius of an encounter whose slice has none: the most common sphere radius of the
/// encounter slices' detection volumes (Inferred).
const DEFAULT_VOLUME_RADIUS_M: f32 = 30.0;
/// How long the comeback of a group that shares a point waits for the group's bodies, from its
/// last death ([`refill_due`], with the retail times; Inferred). No body goes by this time: the
/// world buries it by its creature's own ([`SimWorld::bury_corpses`]).
const GROUP_REFILL_BODIES_MS: u64 = 7_000;
/// The blackboard key of a boss's phase (behavior-tree study, engine key table).
pub(super) const BOSS_PHASE_KEY: &str = "Boss_Phase";
/// A stage that ends when a living player comes into a trigger area of its level, in the
/// area's detection volume ([`AREA_STAGE_ENDS`]).
struct AreaStageEnd {
    /// The encounter slice.
    slice: &'static str,
    /// The stage's name.
    stage: &'static str,
    /// The trigger area ([`nw_world::dungeon_scripts::LevelScript::trigger_area`]), whose place
    /// the volume takes.
    area: &'static str,
    /// Half the volume's size along each axis of the area, metres.
    half_extents: [f32; 3],
}

/// The stages whose end is a player's arrival in an area, though their one objective waits for
/// their parent; the next child stage of the parent waits for them. In the Lost Legacy trial
/// (`QuestGawain`) `Intro Phase 0 - Wait` ended when the player came near the boss, after
/// 10.198, 7.1 and 7.6 s (`12a_msq_24_defeatgawain-Lost-Legacy` 150.103 s, `MSQ5-lv25`
/// 1520.468 s, `Playthrough_Part_02` 1914.458 s). In the axes of `AreaBossIGC` the player
/// crossed 14.14 m from its middle 0.35, 0.30 and 0.19 s before each end, and stood 13.5 m or
/// nearer at it. Observed: the area's detection volume is a box of 14.142, 14.142 and 10 m (its
/// slice `gawainscript`, the box shape beside it is 20 m). Inferred: the box lies along the
/// area's axes. Which entity ends the stage is Unknown: no client message came before the end.
const AREA_STAGE_ENDS: [AreaStageEnd; 1] = [AreaStageEnd {
    slice: "slices/encounters/msq/ai_mb_sirgawain_encounter_nointro.dynamicslice",
    stage: "Intro Phase 0 - Wait",
    area: "AreaBossIGC",
    half_extents: [14.142, 14.142, 10.0],
}];
/// The potency of a hazard object's area effects (Inferred: the effect's own potency; the
/// persistent area status effect names none).
const HAZARD_EFFECT_POTENCY: f64 = 1.0;
/// Spawns of one GM spawn call.
const ONE: u32 = 1;
/// How long an encounter's areas stand after its success (module text), ms.
const AREAS_AFTER_SUCCESS_MS: u64 = 10_200;
/// A reward list of one event gives it at every difficulty (module text).
const ONE_EVENT: usize = 1;
/// The radius around an encounter within which its success counts for a player's quests when
/// the encounter names no player volume, metres (Inferred: the 30 m volume of the retail quest
/// encounters `Enc_Quest_04A_Side02_ObeliskDefenders_01` and `WorldEvent_Enc_99B_MSQ_YonasRetreat`).
const DEFAULT_SUCCESS_RADIUS_M: f32 = 30.0;

/// What the script asks of the sim.
pub(super) trait ScriptHost {
    /// Spawns mob `mob` at `at` with the waypoints `waypoints` of its spawner slice; its
    /// entity, or `None` when it cannot spawn.
    fn spawn(
        &mut self,
        mob: &TargetMob,
        at: [f32; 3],
        waypoints: Option<&PatrolPath>,
    ) -> Option<u64>;
    /// Spawns a start object of slice `slice` (slice asset `asset`, when known) at `at`, turned
    /// `yaw_deg` (a target slice without a mob); its entity, or `None` when the slice is no
    /// start object.
    fn spawn_object(
        &mut self,
        slice: (&str, Option<[u8; GUID_LEN]>),
        at: [f32; 3],
        yaw_deg: f32,
    ) -> Option<u64>;
    /// Whether slice `slice` spawns as a start object, also where the mob prefab table names a mob
    /// of its slice: one that takes hits (the Preiddeu Farms supplies
    /// `DestructibleSupplies_A_12MB04`, whose break the object plays) or that the signals of a
    /// tree make spawn or play (Commander Loth's caster spawner).
    fn stands_as_object(&self, _slice: &str) -> bool {
        false
    }
    /// Whether slice `slice` is a start object that runs an encounter of its own: its card
    /// stands beside the mobs it spawns ([`NestedEncounter`]).
    fn is_encounter_object(&self, _slice: &str) -> bool {
        false
    }
    /// Removes encounter mob or start object `entity`.
    fn remove(&mut self, entity: u64);
    /// Gives status effects `effects`, from `source`, to the living players within `radius_m`
    /// of `at` but those of `skip`, now; the players it gave them to.
    fn afflict(
        &mut self,
        sphere: ([f32; 3], f32),
        effects: &[String],
        source: u64,
        skip: &[u64],
    ) -> Vec<u64>;
    /// Ends status effects `effects` of `source` on `players` now.
    fn end_effects(&mut self, players: &[u64], effects: &[String], source: u64);
    /// The health of mob `entity` (a standing start object has [`OBJECT_HEALTH`]); `None` when
    /// it is gone.
    fn health(&self, entity: u64) -> Option<u32>;
    /// The living creatures that the trees of mobs brought out; a host without trees has none.
    fn brought_creatures(&self) -> Vec<BroughtCreature> {
        Vec::new()
    }
    /// Whether the brought creature `entity` is dead by a player's kill; a host without trees has
    /// none.
    fn was_killed(&self, _entity: u64) -> bool {
        false
    }
    /// The boss phase of mob `entity` that a `BossPhase` objective waits for: how many of its
    /// `Boss_Phase` phases ended ([`super::boss_phases`]), else its card's phase, else its tree's
    /// `Boss_Phase` fact.
    fn boss_phase(&self, entity: u64) -> Option<u32>;
    /// Whether a player gathers start object `entity` now; a host where no one gathers says
    /// no.
    fn being_gathered(&self, _entity: u64) -> bool {
        false
    }
    /// A random number below `below`.
    fn pick(&mut self, below: u32) -> u32;
    /// Opens the effect areas of slice `slice` standing at `at`, turned `yaw_deg`: a handle for
    /// their close, or `None` when the slice has none. A host without effect areas opens none.
    fn open_slice_areas(&mut self, _slice: &str, _at: [f32; 3], _yaw_deg: f32) -> Option<u64> {
        None
    }
    /// Closes the effect areas of handle `handle`.
    fn close_slice_areas(&mut self, _handle: u64) {}
    /// Mob `mob`, just spawned by an open world encounter, takes the nearest living player for
    /// whom `in_volume` holds as its target. A host without players does nothing.
    fn engage(&mut self, _mob: u64, _in_volume: &dyn Fn(Position) -> bool) {}
    /// The place of start object `entity` while it is a defended object that has not broken
    /// ([`super::encounter_roots::EncounterObjects::defended_place`]); a host without defended
    /// objects has none.
    fn defended_place(&self, _entity: u64) -> Option<Position> {
        None
    }
    /// The living players of `fighters` go to `at` and face `yaw_deg` at `now_ms` (a key arena's
    /// fight). A host without players does nothing.
    fn teleport(&mut self, _fighters: &[u64], _at: [f32; 3], _yaw_deg: f32, _now_ms: u64) {}
    /// Mob `mob` takes the nearest of `objectives` (defended objects and their places) as its
    /// attack objective, or none when `objectives` is empty. A host without mob minds does
    /// nothing.
    fn aim(&mut self, _mob: u64, _objectives: &[(u64, Position)]) {}
}

/// The health a standing start object reports: it is not dead until it is gathered.
pub(super) const OBJECT_HEALTH: u32 = 1;

/// What the players of the instance are doing in one tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ScriptView {
    /// The places of the living players.
    pub(super) living: Vec<Position>,
    /// The places of every player, living or dead.
    pub(super) everyone: Vec<Position>,
    /// Each living player's entity number and place.
    pub(super) numbered: Vec<(u64, Position)>,
    /// Some player is in the instance (living or dead).
    pub(super) present: bool,
    /// The players at death's door, by entity number: no place in `living`, but not dead.
    pub(super) downed: Vec<u64>,
    /// The dead players, by entity number.
    pub(super) dead: Vec<u64>,
    /// The encounter events the mobs' trees sent: (mob, event id).
    pub(super) events: Vec<(u64, String)>,
    /// The client cutscenes the players ended since the last tick (6705), by id: the CRC-32 of
    /// the lower-case name ([`ObjectiveSpec::CutsceneFinished`]).
    pub(super) cutscenes_ended: Vec<u32>,
    /// The client cutscenes the players play now, by id.
    pub(super) cutscenes_playing: Vec<u32>,
}

/// Where a stage is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum StageStatus {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
}

/// One task of an encounter's objective as the encounter's run stands
/// ([`DungeonRun::objective_phase`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TaskRun {
    /// When its stage started, server time (ms since the server epoch, see
    /// [`super::server_time_of`]); `None` before it started.
    pub(super) started_ms: Option<u64>,
    /// The count it reached (deaths, spawns; [`objective_count`]); 0 for an objective that does
    /// not count.
    pub(super) count: u32,
    /// It counts (SliceDestroyed, SliceSpawned).
    pub(super) counts: bool,
    /// Its objective has a time limit.
    pub(super) timed: bool,
    /// It is done.
    pub(super) done: bool,
}

/// Where the objective of an encounter's root stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ObjectivePhase {
    /// The encounter runs: each task's run, in task order.
    Running(Vec<TaskRun>),
    /// The encounter ended.
    Ended,
}

/// The run of one stage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct StageRun {
    status: StageStatus,
    started_ms: u64,
    /// Spawns of its timeline not made yet: (due time, index in the stage's spawns).
    due: Vec<(u64, usize)>,
    /// The next child stage to run.
    child: usize,
    /// Which of its objectives are done.
    done: Vec<bool>,
    /// A living player came into its area end's volume ([`reach_stage_areas`]).
    area_reached: bool,
}

/// Where an encounter is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum EncounterStatus {
    #[default]
    Idle,
    /// Its first stage starts at this time.
    Due(u64),
    Running,
    Done,
}

/// The boss phases of one encounter mob ([`DungeonRun::boss_phase_data`]).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BossPhaseData {
    /// The mob.
    pub(super) mob: u64,
    /// Its creature's phases ([`TargetSlice::boss_phases`]).
    pub(super) phases: Vec<BossPhaseConfig>,
    /// Whether each user wave of its encounter ended, by wave number.
    pub(super) waves_ended: Vec<bool>,
    /// The names of its encounter's stages that run now.
    pub(super) running_stages: Vec<String>,
}

/// One mob an encounter spawned.
#[derive(Debug, Clone, PartialEq)]
struct EncounterMob {
    entity: u64,
    /// Its target and the slice of it.
    target: usize,
    slice: usize,
    /// The stage that spawned it.
    stage: usize,
    /// When it died.
    died_ms: Option<u64>,
    /// It is no more in the world: its body went, or its script took it away.
    gone: bool,
    /// The point of its area spawner it stands at, while its death has no comeback yet
    /// ([`nw_world::dungeon_scripts::AreaRefill`]); `None` for another mob.
    refill_at: Option<[f32; 3]>,
    /// When the slice spawn it came from ends and takes it along
    /// ([`nw_world::dungeon_scripts::TargetSlice::lifetime_s`]); `None` for a mob that stays.
    /// Such a mob is its slice's, not its stage's: the stage's `KillSpawns` leaves it. Observed:
    /// the lightning hazard's stage `Wave_02 - Begin Hazard` ends with `KillSpawns` at its 30 s
    /// limit, and its tornadoes went at the slice's 33 s `Destroy` (`CATACOMBS3` 480.6 s, 31 s
    /// after the first tornado, which came 2 s after the slice).
    ends_ms: Option<u64>,
    /// A start object's gathering timeline made it ([`GatherClock`]): it is its stage's mob,
    /// not one of its slice. Observed: the sun disk shield's stage (`Wave_02 - Objective: Kill
    /// AI`, its shield's destruction) went on after its first sulfur elemental died
    /// (`1624_0401_thedemonscauldron` 200.2 s) until the shield's gather ended (220.0 s).
    of_object: bool,
    /// The member of its spawner slice it is ([`TargetSlice::members`]); `None` for a mob of a
    /// slice of one mob kind.
    member: Option<usize>,
}

/// A mob that a slice spawn's own delayed event makes later
/// ([`nw_world::dungeon_scripts::TimedMob`], [`TargetSlice::mob_delays_s`]).
#[derive(Debug, Clone, PartialEq)]
struct TimedDue {
    /// When it spawns.
    due_ms: u64,
    mob: TargetMob,
    /// Its place in the world.
    at: [f32; 3],
    /// The target and the slice of the slice spawn that makes it, and that spawn's stage.
    target: usize,
    slice: usize,
    stage: usize,
    /// When its slice spawn ends ([`EncounterMob::ends_ms`]).
    ends_ms: Option<u64>,
    /// Its waypoints, the point it comes back at and its spawner of a slice of mixed mobs
    /// ([`EncounterMob`]).
    waypoints: Option<PatrolPath>,
    refill_at: Option<[f32; 3]>,
    member: Option<usize>,
}

/// An effect area of a standing hazard object ([`nw_world::dungeon_scripts::EffectArea`]).
#[derive(Debug, Clone, PartialEq)]
struct HazardArea {
    /// The hazard object, the source of its effects.
    object: u64,
    /// Its centre.
    at: [f32; 3],
    effects: Vec<String>,
    radius_m: f32,
    /// When it turns on and off.
    on_ms: u64,
    off_ms: u64,
    /// The players it gave its effects to. Observed: `m_reapplicationDelaySeconds` 10 s, longer
    /// than the debris's life, so each player takes them once per object.
    given: Vec<u64>,
}

/// The comeback of a dead mob of an area spawner ([`nw_world::dungeon_scripts::AreaRefill`]).
#[derive(Debug, Clone, PartialEq)]
struct Refill {
    /// When it comes back.
    due_ms: u64,
    /// Its target and the slice of it.
    target: usize,
    slice: usize,
    /// The stage that spawned it; it comes back only while that stage runs.
    stage: usize,
    /// Its point.
    at: [f32; 3],
}

/// A spawner a prefab spawn randomizer picked ([`SpawnRandomizer`]): it keeps one mob of its
/// choice and brings it back after each death, while the stage that spawned it runs, until a
/// detectable object reaches it ([`Deactivator`]).
#[derive(Debug, Clone, PartialEq)]
struct PickedSpawner {
    /// The target and the slice of the randomizer, and the stage that spawned it.
    target: usize,
    slice: usize,
    stage: usize,
    /// The index of its choice in [`SpawnRandomizer::choices`].
    choice: usize,
    /// Its place in the world.
    at: [f32; 3],
    /// Its mob, while one stands.
    mob: Option<u64>,
    /// When its next mob comes, after a death.
    due_ms: Option<u64>,
    /// A detectable object reached it: it is off and brings no mob back.
    off: bool,
    /// When its mob goes: the end of the detectable object that turned it off.
    leaves_ms: Option<u64>,
}

/// An area trigger slice that a stage spawned: a stage objective that tracks it (`SliceDestroyed`)
/// counts it once a living player came into it.
#[derive(Debug, Clone, PartialEq)]
struct AreaTrigger {
    /// Its target.
    target: usize,
    /// Its place.
    at: [f32; 3],
    /// When a player came into it.
    fired_ms: Option<u64>,
}

/// The file name start of an encounter's area trigger slice
/// (`slices/encounters/ai_encounter_area_trigger` and its named kinds `_20m`, `_sol`, `_yonas`):
/// a trigger volume with no mob, which a stage that waits for players spawns and tracks as
/// destroyed (`QuestMedusa`'s and `QuestDracula`'s `Wave 0 - Setup`, and 18 more encounters of
/// trials and the open world). Live 2026-11-24 05:44-05:52Z: the Medusa trial never left its
/// setup, as no mob of that target could die; 08:23Z: Dracula's `_20m` trigger was taken for a
/// slice of no mob, and Cecilia never came.
const AREA_TRIGGER_STEM: &str = "ai_encounter_area_trigger";

/// Whether slice `path` is an encounter's area trigger ([`AREA_TRIGGER_STEM`]).
pub(super) fn is_area_trigger(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|file| file.starts_with(AREA_TRIGGER_STEM) && file.ends_with(SLICE_END))
}

/// The radius of an area trigger slice, m (**Inferred**: its volume is in the slice, which the
/// content does not read; the retail trial starts came at 10 to 27 m: Isabella's `AreaBossStart`
/// box, Adiana's 27 m `AreaBossFightStart` sphere).
const AREA_TRIGGER_RADIUS_M: f32 = 20.0;

/// A detectable object an encounter spawned ([`TargetSlice::detectable_radius_m`]).
#[derive(Debug, Clone, PartialEq)]
struct Deactivator {
    /// Its place and the radius of its sphere.
    at: [f32; 3],
    radius_m: f32,
    /// When it ends ([`TargetSlice::lifetime_s`]); `None` for one that stays.
    ends_ms: Option<u64>,
}

/// The timeline of a standing start object that spawns mobs while a player gathers it
/// ([`TargetSlice::gather_mobs`]): it plays while the object is gathered and holds its place
/// between gathers.
#[derive(Debug, Clone, PartialEq)]
struct GatherClock {
    /// The start object.
    object: u64,
    /// Its target and slice, and the stage that spawned it.
    target: usize,
    slice: usize,
    stage: usize,
    /// Its place and turn in the world.
    at: [f32; 3],
    yaw_deg: f32,
    /// How far the timeline played, milliseconds.
    played_ms: u64,
    /// The server time of its last tick.
    last_ms: u64,
    /// The next of its mobs to spawn.
    next: usize,
}

/// The card of a mob target slice that runs an encounter of its own. Observed: a wave of the
/// corrupted priest's encounter spawns `dg_enc_restlessshores_01_corruptedpriest_monolith`,
/// whose root holds an encounter manager and the entities a client plays by itself (`Beam`,
/// `Audio_Monolith_Beam`). Inferred: the card goes with the last mob of its slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NestedEncounter {
    object: u64,
    /// The target, the slice and the stage of its mobs ([`EncounterMob`]).
    place: (usize, usize, usize),
}

/// The run of one encounter.
#[derive(Debug, Clone, Default, PartialEq)]
struct EncounterRun {
    status: EncounterStatus,
    /// The top stage running.
    top: usize,
    stages: Vec<StageRun>,
    mobs: Vec<EncounterMob>,
    /// The creatures that the trees of its mobs brought out, each with when a player killed it. An
    /// objective that waits for their slice or vitals row counts them; no stage owns them.
    brought: Vec<(BroughtCreature, Option<u64>)>,
    /// The standing cards of its mob slices that run an encounter of their own.
    nested: Vec<NestedEncounter>,
    /// The comebacks of its area spawners' dead mobs not made yet.
    refills: Vec<Refill>,
    /// The mobs its slice spawns' delayed events make later.
    timed: Vec<TimedDue>,
    /// The effect areas of its standing hazard objects ([`HazardObject`]).
    hazard_areas: Vec<HazardArea>,
    /// The spawners its slice spawns' randomizers picked.
    picked: Vec<PickedSpawner>,
    /// The detectable objects it spawned.
    deactivators: Vec<Deactivator>,
    /// The area trigger slices it spawned ([`is_area_trigger`]).
    area_triggers: Vec<AreaTrigger>,
    /// The gathering timelines of its standing start objects.
    gather_clocks: Vec<GatherClock>,
    /// The `Family` its mobs keep, once a spawn picked one
    /// ([`nw_world::dungeon_scripts::TargetSlice::family`]); `None` before its first spawn.
    family: Option<String>,
    /// Entity events its actions sent: (entity, event, time).
    entity_events: Vec<(u64, u32, u64)>,
    /// Tree events of its mobs: (event id, time).
    events: Vec<(String, u64)>,
    /// The client cutscenes the players ended: (id, time).
    cutscenes_ended: Vec<(u32, u64)>,
    /// The client cutscenes the players play now, by id.
    cutscenes_playing: Vec<u32>,
    /// A living player is within its volume.
    engaged: bool,
    /// The players who were in its volume while it ran ([`DungeonRun::note_event_players`]).
    took_part: std::collections::BTreeSet<u64>,
    /// Its participants ([`DungeonRun::note_event_players`]): each player with when it was last
    /// in its volume.
    participants: std::collections::BTreeMap<u64, u64>,
    /// Since when every player is dead ([`wipe_over`]).
    wiped_since_ms: Option<u64>,
    /// a wipe resets it after its grace period: no script of its level does (set at each tick)
    wiped_by_time: bool,
    /// the script of its fight ordered a reset ([`DungeonRun::follow_script`])
    reset_ordered: bool,
    /// The server time from which its clock stands still: its players are dead ([`time_waits`]).
    waits_since_ms: Option<u64>,
    /// How long its clock stood still in the waits that are over, ms ([`EncounterRun::clock`]).
    held_ms: u64,
    /// The server time of its last tick.
    ticked_ms: u64,
    /// it began while every player was dead, and they still are
    began_beside_the_dead: bool,
    /// Its end went out as an outcome.
    reported: bool,
    /// Open world: since when no player is near.
    left_since_ms: Option<u64>,
    /// Open world: when it ended.
    done_ms: Option<u64>,
    /// When its last top stage ended.
    ended_ms: Option<u64>,
    /// The handles of the effect areas its stage spawns opened.
    spawn_areas: Vec<u64>,
    /// The handle of its own slice's effect areas while they stand.
    own_areas: Option<u64>,
    /// Its slice has no effect areas of its own (a host gave no handle).
    no_own_areas: bool,
    /// It runs in the open world (set at each of its ticks there).
    open_world: bool,
    /// Its mobs took its defended objects as their attack objectives in its last tick
    /// ([`aim_at_defended`]).
    aimed: bool,
    /// The players of its key arena's fight ([`key_arena`]).
    fighters: std::collections::BTreeSet<u64>,
    /// A living fighter is in the arena's bounds.
    fighters_stand: bool,
    /// Its arena's fight ended with a reset, and the sim has not sent the players out yet.
    arena_ended: bool,
}

impl EncounterRun {
    /// The time on the encounter's own clock at server time `now_ms`: every time mark of its run
    /// is on it, but those of its wipe and of the open world. It stands still while the encounter
    /// waits ([`time_waits`]), so after a wait each stage and each spawn has the time left that it
    /// had when its players died.
    fn clock(&self, now_ms: u64) -> u64 {
        self.waits_since_ms
            .unwrap_or(now_ms)
            .saturating_sub(self.held_ms)
    }

    /// The server time of `at_ms` on its clock, without the time of a wait that goes on: a client
    /// gets one new start time after a wait, not one per tick.
    fn server_time(&self, at_ms: u64) -> u64 {
        at_ms.saturating_add(self.held_ms)
    }

    /// Its tick at server time `now_ms`: its clock `waits` from the tick before, or runs on.
    fn set_waits(&mut self, waits: bool, now_ms: u64) {
        match (waits, self.waits_since_ms) {
            (true, None) => self.waits_since_ms = Some(self.ticked_ms),
            (false, Some(since_ms)) => {
                self.held_ms = self.held_ms.saturating_add(now_ms.saturating_sub(since_ms));
                self.waits_since_ms = None;
            }
            _ => {}
        }
        self.ticked_ms = now_ms;
    }
}

/// How the encounters of the open world start and end (see the module text).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct OpenWorldRules {
    /// A player this near starts an encounter and keeps it.
    pub(super) near_m: f32,
    /// An ended encounter starts again after this time.
    pub(super) respawn_ms: u64,
}

/// What a tick of the script did that the sim acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScriptOutcome {
    /// The encounter of this index ended.
    EncounterDone(usize),
    /// Every encounter ended.
    Completed,
}

/// The script of the running instance.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DungeonRun {
    instance: Uuid,
    script: LevelScript,
    encounters: Vec<EncounterRun>,
    completed: bool,
    /// The rules of the open world; `None` for an instance.
    open_world: Option<OpenWorldRules>,
    /// The entity events the stages sent since the last take: (encounter, entity, event).
    sent_events: Vec<(usize, u64, u32)>,
    /// The spawn groups of the encounters ([`Encounter::spawn_group`]).
    groups: Vec<SpawnGroup>,
    /// The group of each encounter, by index.
    group_of: Vec<Option<usize>>,
    /// The groups that stand encounters only near players ([`Encounter::area_choice`]).
    area_groups: Vec<area_groups::AreaGroup>,
    /// Whether it runs the daily twin of each encounter that has one ([`trial_variant`]).
    daily: bool,
    /// The players who were at the end of each encounter that ended, by encounter index
    /// ([`DungeonRun::note_win`]); kept through its resets.
    wins: std::collections::BTreeSet<(usize, u64)>,
    /// For each encounter of a script with a wave order ([`wave_order`]), the encounter that
    /// must be done before it starts; empty for a script without one.
    held_by: Vec<Option<usize>>,
    /// The encounters of an instance's script that never start ([`never_starts`]): they stay
    /// idle and the run ends without them. All false in the open world.
    dormant: Vec<bool>,
    /// Where each encounter stands with the level's own script ([`Self::wait_for_script`]);
    /// empty for a run without one.
    spawned: Vec<Spawned>,
    /// The level's own script is in its last state.
    script_at_end: bool,
    /// a script orders the resets of lost fights ([`Self::follow_script`])
    resets_by_script: bool,
}

/// What the level's own script did with an encounter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spawned {
    /// The script did not spawn it, or took it away.
    No,
    Yes,
    /// The script took it away and spawned it again: it starts from new.
    Again,
}

/// Whether `encounter` never starts by itself: the first stage it runs (its first top stage, or
/// that stage's first child, and so on) spawns nothing and waits only for `InvasionWave`
/// objectives with no time limit. Nothing in the encounter ends such a stage: the level script
/// does ([`wave_order`] gives the Hatchery's stages their ends before this is asked).
/// Observed (retail `Break-Some-Eggs-SOUL-TRIAL`, the solo trial `TrialSeason02Q12`): the
/// `Wave_00 - Setup` of a fodder encounter and the `00 - IntroWait` of `EncounterBossIntro` ran
/// from the first state (5.7 s) to the last with no change while the boss's encounter was fought
/// two times; in `Soul-Trial---The-Winter-Rune-Forge` (`TrialSeason04Q05`) only the boss's
/// encounter had a root, and the trial was done with it (manager status 3 at 223.4 s). Bug
/// before: such an encounter kept the run from its end, and the plan sent the bots to it after
/// the boss (game VM 2026-11-29: "saw no mob there in 45 s" in `TrialSeason02Q12`).
fn never_starts(encounter: &Encounter) -> bool {
    let mut stage = encounter
        .top_stages
        .first()
        .and_then(|top| encounter.stages.get(*top));
    while let Some(child) = stage
        .and_then(|stage| stage.children.first())
        .and_then(|child| encounter.stages.get(*child))
    {
        stage = Some(child);
    }
    stage.is_some_and(|stage| {
        stage.spawns.is_empty()
            && !stage.objectives.is_empty()
            && stage.objectives.iter().all(|objective| {
                objective.kind == ObjectiveSpec::InvasionWave && objective.time_limit_s == 0
            })
    })
}

/// The level script slice of the season 1 group trial (`TrialSeason01`, the Hatchery).
const HATCHERY_SCRIPT: &str = "season_trial_01.dynamicslice";
/// The Hatchery's encounters in the order retail runs them. Observed (retail `Hatchery`, the
/// stage states 2133 and manager states 6786 of each encounter root): the first fodder wave's
/// kill stage ran 219.8 to 250.1 s and its encounter was done at 253.1 s; the root of the second
/// came at 253.2 s (kill stage 268.2 to 301.1 s, done 304.2 s), the third at 304.2 s (319.3 to
/// 367.9 s, done 370.9 s); the Gruntmaster's main phase ran 386.0 to 537.1 s (done 545.2 s); the
/// boss's root came at 545.2 s, its fight ran 561.6 to 785.3 s and the trial was done at
/// 786.3 s.
const HATCHERY_ORDER: [&str; 5] = [
    "EncounterFodder01",
    "EncounterFodder02",
    "EncounterFodder03",
    "EncounterMiniBoss",
    "EncounterBoss",
];
/// The first stage of each Hatchery encounter: it waits with no limit in the data.
const HATCHERY_WAIT_STAGES: [&str; 3] = ["Wave_00 - Setup", "Phase 00 - Setup", "00 - IntroWait"];
/// How long that first stage runs, seconds. Observed (retail `Hatchery`): 253.2 to 268.2 s,
/// 304.2 to 319.3 s, 370.9 to 386.0 s and 545.2 to 560.2 s, each from the end of the encounter
/// before. Inferred for the first wave: from the trial's start (its stage ended at 219.8 s; what
/// started the trial is not in the capture).
const HATCHERY_WAIT_S: u32 = 15;
/// The Hatchery's bark encounter, which runs beside the others.
const HATCHERY_BARKS: &str = "EncounterBossIntro";
/// The bark stages that end with another encounter. Observed (retail `Hatchery`):
/// `00 - IntroWait` ended at 371.0 s with the third fodder wave (370.9 s), `01 - IntroBark_01`
/// at 545.2 s with the Gruntmaster's encounter (545.2 s).
const HATCHERY_BARK_WAITS: [(&str, &str); 2] = [
    ("00 - IntroWait", "EncounterFodder03"),
    ("01 - IntroBark_01", "EncounterMiniBoss"),
];
/// The last bark stage with no limit in the data, and how long it ran on retail (`Hatchery`
/// 545.2 to 556.2 s).
const HATCHERY_LAST_BARK: (&str, u32) = ("02 - IntroBark_02", 11);
/// The end of the encounter event the sim sends to a script with a wave order when an encounter
/// is done: the encounter's name and this.
const DONE_EVENT_SUFFIX: &str = "_Done";

/// Gives `script` the wave order of its level script, which the content does not hold, and
/// returns for each encounter the one that must be done before it starts (empty for a script
/// without an order). Only the Hatchery has one: its level script starts each encounter when the
/// one before is done ([`HATCHERY_ORDER`]), the first stage of each runs [`HATCHERY_WAIT_S`],
/// and its bark stages end with the waves ([`HATCHERY_BARK_WAITS`]). Bug before: every
/// encounter started at once, the first stages never ended (they wait for nothing the sim
/// sends), and the boss's `00 - IntroWait`, which spawns the boss, ended only at the boss's
/// death, so `02 - Fight` could never count it (bots, game VM 2026-11-29 09:16Z to 09:46Z).
fn wave_order(script: &mut LevelScript) -> Vec<Option<usize>> {
    if !script.script_slice.ends_with(HATCHERY_SCRIPT) {
        return Vec::new();
    }
    let index_of = |script: &LevelScript, name: &str| {
        script
            .encounters
            .iter()
            .position(|encounter| encounter.name == name)
    };
    let mut held_by = vec![None; script.encounters.len()];
    for pair in HATCHERY_ORDER.windows(2) {
        if let (Some(before), Some(after)) = (index_of(script, pair[0]), index_of(script, pair[1]))
        {
            held_by[after] = Some(before);
        }
    }
    for encounter in &mut script.encounters {
        let ordered = HATCHERY_ORDER.contains(&encounter.name.as_str());
        let barks = encounter.name == HATCHERY_BARKS;
        for stage in &mut encounter.stages {
            let limit_s = if ordered && HATCHERY_WAIT_STAGES.contains(&stage.name.as_str()) {
                Some(HATCHERY_WAIT_S)
            } else if barks && stage.name == HATCHERY_LAST_BARK.0 {
                Some(HATCHERY_LAST_BARK.1)
            } else {
                None
            };
            let ends_with = HATCHERY_BARK_WAITS
                .iter()
                .find(|(name, _)| barks && stage.name == *name)
                .map(|(_, other)| format!("{other}{DONE_EVENT_SUFFIX}"));
            for objective in stage
                .objectives
                .iter_mut()
                .filter(|objective| objective.time_limit_s == 0)
            {
                if let Some(limit_s) = limit_s {
                    objective.time_limit_s = limit_s;
                    objective.succeed_on_timeout = true;
                }
                if let Some(event) = &ends_with {
                    objective.kind = ObjectiveSpec::EncounterEvent {
                        event: event.clone(),
                    };
                }
            }
        }
    }
    held_by
}

/// The encounters of one alias spawner: one of them is its choice at a time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SpawnGroup {
    /// Its encounters, by index.
    encounters: Vec<usize>,
    /// Its encounters whose objectives can be met.
    members: Vec<usize>,
    /// The member that is its choice (an index into `members`).
    chosen: usize,
    /// What its next choice is picked by.
    seed: u64,
    /// Its encounters take their difficulty from their territory's level
    /// ([`Encounter::level_difficulty`]).
    by_level: bool,
    /// It has no choice until [`DungeonRun::set_breach_levels`] gives its next breach the
    /// difficulty of its territory's level.
    awaits_level: bool,
}

impl SpawnGroup {
    /// Picks a member by [`Self::seed`] (a share of the members by [`mixed`]).
    fn pick(&mut self) {
        let count = u64::try_from(self.members.len()).unwrap_or(u64::MAX).max(1);
        self.chosen = usize::try_from(mixed(self.seed) % count).unwrap_or_default();
    }

    /// Its last choice ended and its respawn time is over: the next one is picked by `seed`.
    fn come_again(&mut self, seed: u64) {
        self.seed = seed;
        self.awaits_level = self.by_level;
        self.pick();
    }

    fn choice(&self) -> Option<usize> {
        (!self.awaits_level)
            .then(|| self.members.get(self.chosen).copied())
            .flatten()
    }
}

/// The end of the slice path of a daily solo trial encounter; the slice path without it (and
/// with [`SLICE_END`]) is its quest twin (`enc_quest_abominableliangboss_daily` and
/// `enc_quest_abominableliangboss` in the `QuestLiang` script, 12 trial game modes).
const DAILY_SLICE_END: &str = "_daily.dynamicslice";
/// The end of a slice path.
const SLICE_END: &str = ".dynamicslice";
/// The end of the name of a daily solo trial encounter (lowercase): `EncounterBossDaily` is the
/// daily twin of `EncounterBoss`.
const DAILY_NAME_END: &str = "daily";
/// The start of a game mode's daily trial flag (achievement `DailyTrialLiang`).
const DAILY_TRIAL_FLAG: &str = "DailyTrial";
/// The end of the flag that the daily trial was done (`DailyTrialLiangComplete`).
const DAILY_DONE_END: &str = "Complete";
/// The game mode id starts that the daily trial flag leaves out (`QuestLiang` ->
/// `DailyTrialLiang`, `TrialSeason04Q02` -> `DailyTrialSeason04Q02`).
const TRIAL_MODE_STARTS: [&str; 2] = ["Quest", "Trial"];

/// The daily trial flag of game mode `game_mode` and its done flag.
pub(super) fn daily_trial_flags(game_mode: &str) -> (String, String) {
    let name = TRIAL_MODE_STARTS
        .iter()
        .find_map(|start| game_mode.strip_prefix(start))
        .unwrap_or(game_mode);
    let flag = format!("{DAILY_TRIAL_FLAG}{name}");
    let done = format!("{flag}{DAILY_DONE_END}");
    (flag, done)
}

/// `script` with one encounter of each daily twin pair: the daily one when `daily`, else the
/// quest one; encounters with no twin stay. Observed: retail ran one of the two per run, the
/// quest one in the main story runs (`99f_msq_er_fightliang`, `MSQ19-lv65`,
/// `Playthrough_Part_07`: asset `5e64fa12...` of `enc_quest_abominableliangboss`;
/// `99g_msq_sm_destroyenemy`: `db197547...` of `enc_quest_isabella_msq2`) and the daily one in
/// the soul trial repeats (`soultrialhealervg`, `Soul-Trial---Tempest-Mind`: `2e8415ee...` of
/// `enc_quest_isabella_msq2_daily`). Both encounters' entities in the script slice are alike, so
/// the rule that picks one is Inferred from the trial doors' conditions
/// (`99F_Sun_Greet_FightLiang_00 || (DailyTrialLiang && !DailyTrialLiangComplete)`).
fn trial_variant(mut script: LevelScript, daily: bool) -> LevelScript {
    let slices: std::collections::HashSet<String> = script
        .encounters
        .iter()
        .map(|encounter| encounter.slice.to_lowercase())
        .collect();
    let names: std::collections::HashSet<String> = script
        .encounters
        .iter()
        .map(|encounter| encounter.name.to_lowercase())
        .collect();
    script.encounters.retain(|encounter| {
        // The twins by name (`EncounterBoss` and `EncounterBossDaily`): `QuestMorgaine`'s two
        // name one slice, `enc_morgaine` (live 2026-11-24 06:41:18Z and 06:41:22Z: both ran and
        // the bot fought two Morgaines).
        let name = encounter.name.to_lowercase();
        if let Some(stem) = name.strip_suffix(DAILY_NAME_END)
            && names.contains(stem)
        {
            return daily;
        }
        if names.contains(&format!("{name}{DAILY_NAME_END}")) {
            return !daily;
        }
        let slice = encounter.slice.to_lowercase();
        if let Some(stem) = slice.strip_suffix(DAILY_SLICE_END) {
            return daily || !slices.contains(&format!("{stem}{SLICE_END}"));
        }
        let has_daily = slice
            .strip_suffix(SLICE_END)
            .is_some_and(|stem| slices.contains(&format!("{stem}{DAILY_SLICE_END}")));
        !(daily && has_daily)
    });
    script
}

/// The spawn groups of `script`'s encounters and the group of each encounter whose objectives can
/// be met (`can_end`, by index); each group's first choice is picked by its index.
fn spawn_groups(script: &LevelScript, can_end: &[bool]) -> (Vec<SpawnGroup>, Vec<Option<usize>>) {
    let mut by_name: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    let mut groups: Vec<SpawnGroup> = Vec::new();
    let group_of = script
        .encounters
        .iter()
        .enumerate()
        .map(|(index, encounter)| {
            let name = encounter.spawn_group.as_deref()?;
            let group = *by_name.entry(name).or_insert_with(|| {
                groups.push(SpawnGroup::default());
                groups.len() - 1
            });
            let of = &mut groups[group];
            of.encounters.push(index);
            of.by_level |= encounter.level_difficulty.is_some();
            if can_end.get(index).copied().unwrap_or(true) {
                of.members.push(index);
            }
            Some(group)
        })
        .collect();
    for (index, group) in (0_u64..).zip(groups.iter_mut()) {
        group.come_again(index);
    }
    (groups, group_of)
}

impl DungeonRun {
    /// The run of `script` for instance `instance`: every encounter idle.
    pub(super) fn new(instance: Uuid, mut script: LevelScript) -> Self {
        let held_by = wave_order(&mut script);
        let dormant = script.encounters.iter().map(never_starts).collect();
        let encounters = script
            .encounters
            .iter()
            .map(|encounter| EncounterRun {
                stages: vec![StageRun::default(); encounter.stages.len()],
                ..EncounterRun::default()
            })
            .collect();
        let (groups, group_of) = spawn_groups(&script, &[]);
        Self {
            instance,
            script,
            encounters,
            completed: false,
            open_world: None,
            sent_events: Vec::new(),
            groups,
            group_of,
            area_groups: Vec::new(),
            daily: false,
            wins: std::collections::BTreeSet::new(),
            held_by,
            dormant,
            spawned: Vec::new(),
            script_at_end: false,
            resets_by_script: false,
        }
    }

    /// Every encounter waits until the level's own script spawns it. Observed: the spawner of
    /// each of the 309 encounters of the levels with a script has `m_spawnOnEnable` false, and
    /// the scripts name them in their calls of context entry 0x3b8.
    pub(super) fn wait_for_script(&mut self) {
        self.spawned = vec![Spawned::No; self.script.encounters.len()];
        self.reset_by_script();
    }

    /// No wipe resets an encounter by time: a script orders each reset.
    pub(super) fn reset_by_script(&mut self) {
        self.resets_by_script = true;
    }

    /// No script spawns the encounters any more: each one stands, and a wipe resets it after its
    /// grace period.
    pub(super) fn go_on_without_script(&mut self) {
        self.spawned.clear();
        self.resets_by_script = false;
    }

    /// The level's own script did `actions`: it spawns encounters, takes them away and starts them
    /// over. `at_end`: it is in its last state.
    ///
    /// Observed (retail, 11 recordings): an encounter came new and the run counted a team wipe
    /// within 0.1 s of the moment when the last body, living or dead, left the area that the script
    /// counts. A dead player holds the fight until he lives again at the shrine; one who waits
    /// outside holds nothing. The rooms that no script resets kept their state through every death.
    pub(super) fn follow_script(&mut self, actions: &[(usize, LevelAction)], at_end: bool) {
        self.script_at_end = at_end;
        for (_, action) in actions {
            let (name, comes, slice) = match *action {
                LevelAction::Spawn { object, slice, .. } => (object, true, slice),
                LevelAction::Despawn(object) => (object, false, None),
                LevelAction::ResetEncounter(encounter) => {
                    self.order_reset(encounter);
                    continue;
                }
                _ => continue,
            };
            for (index, spawned) in self.spawned.iter_mut().enumerate() {
                let own = &self.script.encounters[index];
                let encounter = &own.name;
                let other = comes && own.given.is_some() && own.given != slice;
                if lowercase_crc32(encounter) != name || other {
                    continue;
                }
                let idle = self.encounters[index].status == EncounterStatus::Idle;
                *spawned = match (comes, *spawned) {
                    (false, _) => Spawned::No,
                    (true, Spawned::No) if !idle => Spawned::Again,
                    (true, Spawned::No) => Spawned::Yes,
                    (true, stands) => stands,
                };
                tracing::debug!(%encounter, ?spawned, "the level script");
            }
        }
    }

    /// the encounters named `name` in the level start over at their next tick
    fn order_reset(&mut self, name: u32) {
        for index in 0..self.encounters.len() {
            let own = &self.script.encounters[index].name;
            if lowercase_crc32(own) == name && self.stands(index) {
                tracing::info!(encounter = %own, "the players lost the fight");
                self.encounters[index].reset_ordered = true;
            }
        }
    }

    /// Whether encounter `index` is in the level: its script spawned it, or there is none. One
    /// that only a script puts there never is without one.
    pub(super) fn stands(&self, index: usize) -> bool {
        self.spawned.get(index).map_or_else(
            || self.script.encounters[index].given.is_none(),
            |spawned| *spawned != Spawned::No,
        )
    }

    /// Whether encounter `index` does not run now: it waits for the encounter before it in its
    /// script's wave order ([`wave_order`]), or it never starts ([`never_starts`]).
    pub(super) fn held(&self, index: usize) -> bool {
        self.dormant.get(index).copied().unwrap_or_default()
            || self
                .held_by
                .get(index)
                .copied()
                .flatten()
                .and_then(|before| self.encounters.get(before))
                .is_some_and(|before| before.status != EncounterStatus::Done)
    }

    /// Players `players` were at the end of encounter `index`: it counts as won for them.
    pub(super) fn note_win(&mut self, index: usize, players: impl IntoIterator<Item = u64>) {
        self.wins
            .extend(players.into_iter().map(|player| (index, player)));
    }

    /// Whether player `number` was at an end of encounter `index` ([`Self::note_win`]).
    pub(super) fn won(&self, index: usize, number: u64) -> bool {
        self.wins.contains(&(index, number))
    }

    /// The run of solo trial `script` for instance `instance`: of each encounter with a daily
    /// twin, the daily one when `daily`, else the other ([`trial_variant`]).
    pub(super) fn of_trial(instance: Uuid, script: LevelScript, daily: bool) -> Self {
        Self {
            daily,
            ..Self::new(instance, trial_variant(script, daily))
        }
    }

    /// Whether it runs the daily trial.
    pub(super) const fn is_daily(&self) -> bool {
        self.daily
    }

    /// Whether encounter `index` may run: it is of no spawn group, or its group's choice.
    pub(super) fn chosen(&self, index: usize) -> bool {
        if self
            .script
            .encounters
            .get(index)
            .is_some_and(|encounter| encounter.area_choice.is_some())
        {
            return self.area_groups.iter().any(|group| group.stands(index));
        }
        self.group_of
            .get(index)
            .copied()
            .flatten()
            .and_then(|group| self.groups.get(group))
            .is_none_or(|group| group.choice() == Some(index))
    }

    /// Whether encounter `index` shows as a world map point and, if so, whether players fight
    /// at it (`Some(true)`): a breach (an encounter of a spawn group) shows from its group's pick
    /// until its end, another encounter while it runs (Inferred: retail breach points lived a
    /// median 5 to 6 min, the world event points 25 s to 40 min, findings 2026-11-11 player
    /// states; only the flag changed in place).
    pub(super) fn map_point(&self, index: usize) -> Option<bool> {
        let run = self.encounters.get(index)?;
        let grouped = self.group_of.get(index).copied().flatten().is_some();
        let running = run.status == EncounterStatus::Running;
        let shown = if grouped {
            self.chosen(index) && run.status != EncounterStatus::Done
        } else {
            running
        };
        shown.then_some(running)
    }

    /// The reward of encounter `index` at its difficulty: its place, the radius and its
    /// difficulty's game event, or the list's one event (module text).
    pub(super) fn rewards_of(&self, index: usize) -> Option<([f32; 3], f32, &str)> {
        let encounter = self.script.encounters.get(index)?;
        let rewards = encounter.rewards.as_ref()?;
        let difficulty = usize::try_from(encounter.difficulty?).ok()?;
        let event = difficulty
            .checked_sub(1)
            .and_then(|at| rewards.events.get(at))
            .or_else(|| {
                rewards
                    .events
                    .first()
                    .filter(|_| rewards.events.len() == ONE_EVENT)
            })
            .filter(|event| !event.is_empty())?;
        Some((encounter.position, rewards.radius_m, event.as_str()))
    }

    /// The success event of encounter `index` (its `m_universalSuccessGameEventId`), with its
    /// place and the radius of its player volume ([`DEFAULT_SUCCESS_RADIUS_M`] when it names
    /// none); `None` for an encounter without one.
    pub(super) fn success_event_of(&self, index: usize) -> Option<([f32; 3], f32, &str)> {
        let encounter = self.script.encounters.get(index)?;
        let event = encounter
            .rewards
            .as_ref()
            .map(|rewards| rewards.global_event.as_str())
            .filter(|event| !event.is_empty())?;
        let radius_m = encounter
            .detection_radius_m
            .unwrap_or(DEFAULT_SUCCESS_RADIUS_M);
        Some((encounter.position, radius_m, event))
    }

    /// The run of the open world's `script` by `rules`: every encounter idle; a spawn group
    /// chooses among its encounters that [`completable`] finds can end with the start object
    /// slices `is_object`.
    pub(super) fn of_open_world(
        script: LevelScript,
        rules: OpenWorldRules,
        is_object: &impl Fn(&str) -> bool,
    ) -> Self {
        let can_end: Vec<bool> = script
            .encounters
            .iter()
            .map(|encounter| encounter.spawn_group.is_none() || completable(encounter, is_object))
            .collect();
        let (groups, group_of) = spawn_groups(&script, &can_end);
        let dormant = vec![false; script.encounters.len()];
        Self {
            open_world: Some(rules),
            groups,
            group_of,
            area_groups: area_groups::area_groups(&script),
            dormant,
            ..Self::new(Uuid::nil(), script)
        }
    }

    /// Gives each group that waits for its territory's level the difficulty at `level_of` that
    /// territory (`None`: not known yet) and picks its breach among those that can end at it
    /// ([`completable`]). A breach keeps the difficulty of the time it came (Inferred: the number
    /// of a retail map point did not change in place, findings 2026-11-11 player states).
    pub(super) fn set_breach_levels(
        &mut self,
        level_of: &impl Fn(u16) -> Option<u32>,
        is_object: &impl Fn(&str) -> bool,
    ) {
        for group in self.groups.iter_mut().filter(|group| group.awaits_level) {
            let encounters = &mut self.script.encounters;
            let difficulties: Option<Vec<Option<u32>>> = group
                .encounters
                .iter()
                .map(|index| match &encounters[*index].level_difficulty {
                    Some(by_level) => Some(by_level.at(level_of(by_level.territory)?)),
                    None => Some(encounters[*index].difficulty),
                })
                .collect();
            let Some(difficulties) = difficulties else {
                continue;
            };
            for (index, difficulty) in group.encounters.iter().zip(difficulties) {
                encounters[*index].difficulty = difficulty;
            }
            group.members = group
                .encounters
                .iter()
                .copied()
                .filter(|index| completable(&encounters[*index], is_object))
                .collect();
            group.awaits_level = false;
            group.pick();
        }
    }

    /// Its level script.
    pub(super) fn script(&self) -> &LevelScript {
        &self.script
    }

    /// Whether its run ended (every encounter done, or its level script won it).
    pub(super) const fn completed(&self) -> bool {
        self.completed
    }

    /// Whether encounter `index` is done.
    pub(super) fn encounter_done(&self, index: usize) -> bool {
        self.encounters
            .get(index)
            .is_some_and(|run| run.status == EncounterStatus::Done)
    }

    /// The place in its top order of the top stage encounter `index` runs; `None` when it does
    /// not run.
    pub(super) fn running_top(&self, index: usize) -> Option<usize> {
        let run = self.encounters.get(index)?;
        (run.status == EncounterStatus::Running).then_some(run.top)
    }

    /// Where the encounters stand that run with a living player in them.
    pub(super) fn fought_at(&self) -> impl Iterator<Item = [f32; 3]> + '_ {
        self.script
            .encounters
            .iter()
            .zip(&self.encounters)
            .filter(|(_, run)| run.engaged && run.status == EncounterStatus::Running)
            .map(|(encounter, _)| encounter.position)
    }

    /// The entity events its stages sent since the last call: (encounter, entity, event).
    pub(super) fn take_entity_events(&mut self) -> Vec<(usize, u64, u32)> {
        std::mem::take(&mut self.sent_events)
    }

    /// Where the objective of encounter `index` with task tree `tasks` stands: `None` while it
    /// is idle or waits, or runs before any task's stage started (Observed: the objective is
    /// made when its first task's stage starts, encounter objectives note). `clock` is the sim
    /// time and the server time of one moment ([`server_time_of`]): the stage starts go out on
    /// the server clock, as the client sets a timed task's end against its server now.
    pub(super) fn objective_phase(
        &self,
        index: usize,
        tasks: &EncounterTasks,
        clock: (u64, u64),
    ) -> Option<ObjectivePhase> {
        let encounter = self.script.encounters.get(index)?;
        let run = self.encounters.get(index)?;
        match run.status {
            EncounterStatus::Idle | EncounterStatus::Due(_) => return None,
            EncounterStatus::Done => return Some(ObjectivePhase::Ended),
            EncounterStatus::Running => {}
        }
        let runs: Vec<TaskRun> = tasks
            .tasks
            .iter()
            .map(|task| {
                let stage = run.stages.get(task.stage);
                let objective = encounter
                    .stages
                    .get(task.stage)
                    .and_then(|def| def.objectives.get(task.objective));
                let started_ms = stage
                    .filter(|stage| stage.status != StageStatus::Pending)
                    .map(|stage| stage.started_ms);
                let count = objective.zip(started_ms).and_then(|(objective, started)| {
                    objective_count(encounter, run, task.stage, &objective.kind, started)
                });
                let required = objective.and_then(|objective| match objective.kind {
                    ObjectiveSpec::SliceDestroyed { required, .. }
                    | ObjectiveSpec::SliceSpawned { required, .. } => Some(required.max(ONE)),
                    _ => None,
                });
                TaskRun {
                    started_ms: started_ms
                        .map(|started| server_time_of(run.server_time(started), clock)),
                    count: count.unwrap_or_default().min(required.unwrap_or(u32::MAX)),
                    counts: required.is_some(),
                    timed: objective.is_some_and(|objective| objective.time_limit_s > 0),
                    done: stage.is_some_and(|stage| {
                        stage.done.get(task.objective).copied().unwrap_or_default()
                    }),
                }
            })
            .collect();
        runs.iter()
            .any(|task| task.started_ms.is_some())
            .then_some(ObjectivePhase::Running(runs))
    }

    /// The client statuses of encounter `index` ([`super::encounter_roots`]): its manager's,
    /// and each stage's in stage order. An idle or due encounter has not started; a done one
    /// succeeded.
    pub(super) fn client_status(&self, index: usize) -> Option<(u32, Vec<u32>)> {
        use nw_messages::encounter_state::{
            STATUS_FAILED, STATUS_IN_PROGRESS, STATUS_NOT_STARTED, STATUS_SUCCEEDED,
        };

        let run = self.encounters.get(index)?;
        let manager = match run.status {
            EncounterStatus::Idle | EncounterStatus::Due(_) => STATUS_NOT_STARTED,
            EncounterStatus::Running => STATUS_IN_PROGRESS,
            EncounterStatus::Done => STATUS_SUCCEEDED,
        };
        let stages = run
            .stages
            .iter()
            .map(|stage| match stage.status {
                StageStatus::Pending => STATUS_NOT_STARTED,
                StageStatus::Running => STATUS_IN_PROGRESS,
                StageStatus::Done => STATUS_SUCCEEDED,
                StageStatus::Failed => STATUS_FAILED,
            })
            .collect();
        Some((manager, stages))
    }

    /// The living mobs of encounter `index`: each one's entity and its target's index.
    pub(super) fn living_mobs_of(&self, index: usize) -> Vec<(u64, usize)> {
        self.encounters
            .get(index)
            .map(|run| {
                run.mobs
                    .iter()
                    .filter(|mob| !mob.gone && mob.died_ms.is_none())
                    .map(|mob| (mob.entity, mob.target))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether a mob of one of `targets` of encounter `index` died and no mob of the encounter
    /// stands (its start objects are no mobs): what is left of it runs without a fight.
    pub(super) fn fell(&self, index: usize, targets: &[usize]) -> bool {
        self.encounters.get(index).is_some_and(|run| {
            let mobs = || {
                run.mobs
                    .iter()
                    .filter(|mob| !EncounterObjects::is_object(mob.entity))
            };
            mobs().all(|mob| mob.gone || mob.died_ms.is_some())
                && mobs().any(|mob| mob.died_ms.is_some() && targets.contains(&mob.target))
        })
    }

    /// Whether start object `entity` starts its encounter's event and the event waits for it:
    /// the encounter's start stage ([`event_start_stage`]) spawned it, that stage runs, the top stages
    /// before it are done and no other stage has started (`Wave_01 - Objective: Interact` of
    /// `enc_worldevent_12mb01_ancientstonetablet_waveevent`, whose altar a player uses to call
    /// the navigator; the rubble a later wave spawns does not).
    ///
    /// Bug, game VM 2026-11-28 (`enc_worldevent_1624_diskatumwave`): the check before this one
    /// looked only at the stages with `m_userWave`. This event has none, so the five objects of
    /// its `Wave_03 - Hold` passed while `Wave_02` ran, and the event ended in 4 s for a player
    /// in the middle of it.
    pub(super) fn starts_its_event(&self, entity: u64) -> bool {
        self.script
            .encounters
            .iter()
            .zip(&self.encounters)
            .any(|(encounter, run)| {
                let Some(start) = event_start_stage(encounter) else {
                    return false;
                };
                let before_start: Vec<usize> = encounter
                    .top_stages
                    .iter()
                    .copied()
                    .take_while(|index| *index != start)
                    .collect();
                run.mobs
                    .iter()
                    .any(|mob| mob.entity == entity && !mob.gone && mob.stage == start)
                    && run.stages.iter().enumerate().all(|(index, stage)| {
                        if index == start {
                            stage.status == StageStatus::Running
                        } else if before_start.contains(&index) {
                            stage.status == StageStatus::Done
                        } else {
                            stage.status == StageStatus::Pending
                        }
                    })
            })
    }

    /// Whether the start stage of encounter `index` ([`event_start_stage`]) has yet to begin:
    /// its start object does not stand yet (the encounter is idle, or its setup stage runs).
    pub(super) fn start_stage_waits(&self, index: usize) -> bool {
        self.script
            .encounters
            .get(index)
            .and_then(event_start_stage)
            .and_then(|start| self.encounters.get(index)?.stages.get(start))
            .is_some_and(|stage| stage.status == StageStatus::Pending)
    }

    /// The players `near` finds (a place and a radius in metres give their numbers) in the
    /// volume of each encounter that runs at `now_ms`: they take part in one with a success
    /// event until its reset, and they become participants of one whose participant tracker
    /// names an added event until they stay out of its volume past the tracker's grace period.
    /// Each new participant, with that added event.
    ///
    /// Observed (`99b_msq_05_findingfort`, 127.894 s): the step that waits for the yonas
    /// retreat's added event (`99B_MSQ_05_YonasRetreatProx_Added`) went complete as the player
    /// came 29.9 m from the root in the ground plane (30.5 m in 3D) and the client sent no
    /// interaction; the root's detection sphere is 30 m.
    pub(super) fn note_event_players(
        &mut self,
        mut near: impl FnMut([f32; 3], f32) -> Vec<u64>,
        now_ms: u64,
    ) -> Vec<(u64, String)> {
        let mut added = Vec::new();
        for index in 0..self.encounters.len() {
            if self.encounters[index].status != EncounterStatus::Running {
                continue;
            }
            if let Some((at, radius_m, _)) = self.success_event_of(index) {
                self.encounters[index].took_part.extend(near(at, radius_m));
            }
            let encounter = &self.script.encounters[index];
            let Some(tracker) = encounter
                .participant_tracker
                .as_ref()
                .filter(|tracker| !tracker.added_event.is_empty())
            else {
                continue;
            };
            let middle = volume_middle(encounter);
            let inside = near([middle.x, middle.y, middle.z], volume_radius_m(encounter));
            let grace_ms = u64::from(tracker.grace_period_s) * MS_PER_S;
            let participants = &mut self.encounters[index].participants;
            participants.retain(|_, seen_ms| now_ms.saturating_sub(*seen_ms) <= grace_ms);
            for player in inside {
                if participants.insert(player, now_ms).is_none() {
                    added.push((player, tracker.added_event.clone()));
                }
            }
        }
        added
    }

    /// The players who were in the volume of encounter `index` while it ran
    /// ([`Self::note_event_players`]).
    pub(super) fn took_part(&self, index: usize) -> Vec<u64> {
        self.encounters
            .get(index)
            .map(|run| run.took_part.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The live mobs of every encounter.
    pub(super) fn mobs(&self) -> impl Iterator<Item = u64> + '_ {
        self.encounters
            .iter()
            .flat_map(|run| &run.mobs)
            .filter(|mob| !mob.gone)
            .map(|mob| mob.entity)
    }

    /// Where the intro of the encounter that spawned mob `mob` is, when `mob` is a boss of it
    /// (the mob of a target that an objective of one of its top stages tracks) and the
    /// encounter has intro stages (a stage whose name holds [`INTRO_STAGE_MARK`]): `false` while
    /// none of them has started or one runs, `true` once one started and none runs. `None` for
    /// another mob.
    pub(super) fn boss_intro_over(&self, mob: u64) -> Option<bool> {
        let (encounter, run, own) = self
            .script
            .encounters
            .iter()
            .zip(&self.encounters)
            .find_map(|(encounter, run)| {
                let own = run.mobs.iter().find(|known| known.entity == mob)?;
                Some((encounter, run, own))
            })?;
        let boss = encounter.top_stages.iter().any(|&top| {
            encounter.stages.get(top).is_some_and(|stage| {
                stage
                    .objectives
                    .iter()
                    .any(|objective| match objective.kind {
                        ObjectiveSpec::SliceDestroyed {
                            target: Some(target),
                            ..
                        } => is_of(encounter, own, target),
                        _ => false,
                    })
            })
        });
        let intros: Vec<StageStatus> = encounter
            .stages
            .iter()
            .zip(&run.stages)
            .filter(|(stage, _)| stage.name.to_lowercase().contains(INTRO_STAGE_MARK))
            .map(|(_, stage)| stage.status)
            .collect();
        if !boss || intros.is_empty() {
            return None;
        }
        let started = intros.iter().any(|status| *status != StageStatus::Pending);
        let running = intros.contains(&StageStatus::Running);
        Some(started && !running)
    }

    /// When the stage named `stage` of the encounter that spawned mob `mob` started, while it
    /// runs or after it ended; `None` before it started, or for a mob of no encounter.
    pub(super) fn stage_started_ms(&self, mob: u64, stage: &str) -> Option<u64> {
        let (encounter, run) = self.encounter_of_mob(mob)?;
        let index = encounter
            .stages
            .iter()
            .position(|known| known.name == stage)?;
        let stage = run.stages.get(index)?;
        matches!(stage.status, StageStatus::Running | StageStatus::Done)
            .then(|| run.server_time(stage.started_ms))
    }

    /// The encounter events that the running intro stages of the encounter that spawned mob `mob`
    /// wait for, each with its stage's start: what the boss sends at the end of its intro. The name
    /// of the stage or of the event holds [`INTRO_STAGE_MARK`] (Medusa's `Setup 1 - Play` waits for
    /// `Intro_Complete`).
    pub(super) fn awaited_intro_events(&self, mob: u64) -> Vec<(String, u64)> {
        let Some((encounter, run)) = self.encounter_of_mob(mob) else {
            return Vec::new();
        };
        encounter
            .stages
            .iter()
            .zip(&run.stages)
            .filter(|(_, state)| state.status == StageStatus::Running)
            .flat_map(|(stage, state)| {
                let is_intro = |name: &str| name.to_lowercase().contains(INTRO_STAGE_MARK);
                stage
                    .objectives
                    .iter()
                    .filter_map(move |objective| match &objective.kind {
                        ObjectiveSpec::EncounterEvent { event }
                            if is_intro(&stage.name) || is_intro(event) =>
                        {
                            Some((event.clone(), run.server_time(state.started_ms)))
                        }
                        _ => None,
                    })
            })
            .collect()
    }

    /// The encounter that spawned mob `mob`, with its run.
    /// The boss phases of each mob of its encounters whose creature has some
    /// ([`TargetSlice::boss_phases`]), until its body goes, with which of its encounter's user
    /// waves ended ([`Encounter::user_waves`]), by wave number.
    pub(super) fn boss_phase_data(&self) -> Vec<BossPhaseData> {
        self.script
            .encounters
            .iter()
            .zip(&self.encounters)
            .flat_map(|(encounter, run)| {
                let waves_ended: Vec<bool> = encounter
                    .user_waves()
                    .iter()
                    .map(|&stage| {
                        run.stages
                            .get(stage)
                            .is_some_and(|stage| stage.status == StageStatus::Done)
                    })
                    .collect();
                let running_stages: Vec<String> = encounter
                    .stages
                    .iter()
                    .zip(&run.stages)
                    .filter(|(_, stage)| stage.status == StageStatus::Running)
                    .map(|(stage, _)| stage.name.clone())
                    .collect();
                run.mobs
                    .iter()
                    .filter(|mob| !mob.gone)
                    .filter_map(move |mob| {
                        let phases = &encounter
                            .targets
                            .get(mob.target)?
                            .slices
                            .get(mob.slice)?
                            .boss_phases;
                        (!phases.is_empty()).then(|| BossPhaseData {
                            mob: mob.entity,
                            phases: phases.clone(),
                            waves_ended: waves_ended.clone(),
                            running_stages: running_stages.clone(),
                        })
                    })
            })
            .collect()
    }

    fn encounter_of_mob(&self, mob: u64) -> Option<(&Encounter, &EncounterRun)> {
        self.script
            .encounters
            .iter()
            .zip(&self.encounters)
            .find(|(_, run)| run.mobs.iter().any(|known| known.entity == mob))
    }

    /// One tick at `now_ms`. `owned` names the encounters this sim runs, by index (every one
    /// when it is empty): an encounter of another sim's cell resets here.
    pub(super) fn tick(
        &mut self,
        host: &mut impl ScriptHost,
        view: &ScriptView,
        owned: &[bool],
        now_ms: u64,
    ) -> Vec<ScriptOutcome> {
        let mut outcomes = Vec::new();
        let mut done_now: Vec<usize> = Vec::new();
        if let Some(rules) = self.open_world {
            for group in &mut self.area_groups {
                group.tick(&self.script, &self.encounters, view, rules, owned, now_ms);
            }
        }
        for (index, encounter) in self.script.encounters.iter().enumerate() {
            let group = self.group_of.get(index).copied().flatten();
            let chosen = self.chosen(index);
            let held = self.held(index) || !self.stands(index);
            let run = &mut self.encounters[index];
            let shown = owned.get(index).copied().unwrap_or(true) && chosen && !held;
            if let Some(spawned @ Spawned::Again) = self.spawned.get_mut(index) {
                *spawned = Spawned::Yes;
                reset(run, host);
            }
            // The state before the tick, for the debug lines of its changes (only when they
            // are written).
            let before = (self.open_world.is_some() && tracing::enabled!(tracing::Level::DEBUG))
                .then(|| EncounterState::of(run));
            'tick: {
                sync_own_areas(encounter, run, host, shown, now_ms);
                if !shown {
                    if run.status != EncounterStatus::Idle {
                        reset(run, host);
                    }
                    break 'tick;
                }
                if let Some(rules) = self.open_world {
                    let was_done = run.status == EncounterStatus::Done;
                    let runs = open_world_step(encounter, run, host, view, rules, now_ms);
                    if was_done
                        && run.status == EncounterStatus::Idle
                        && let Some(group) = group.and_then(|group| self.groups.get_mut(group))
                    {
                        // It came back after its respawn time: the group picks its next choice.
                        group.come_again(now_ms);
                    }
                    if !runs {
                        break 'tick;
                    }
                }
                let events_before = run.entity_events.len();
                let mobs_before = run.mobs.len();
                run.open_world = self.open_world.is_some();
                run.wiped_by_time = !self.resets_by_script;
                reach_stage_areas(encounter, run, &self.script, view);
                tick_encounter(encounter, run, host, view, now_ms);
                let defended = aim_at_defended(run, host);
                if let Some(rules) = self.open_world
                    && !defended
                {
                    // Observed (retail `09a_s17_establishdefenses`, 116.8 s): the two prowlers of
                    // `Wave_03` spawned 34 and 37 m from the player, 31 and 32 m from the centre (a
                    // 30 m sphere), and from 1.5 s on ran straight at the player at about 6 m/s.
                    // Inferred: every mob an open world encounter spawns takes the nearest player in
                    // its volume at once (the retail pick among several players is Unknown).
                    let in_volume = |at: Position| detects(encounter, at, rules.near_m);
                    for mob in run.mobs.get(mobs_before..).unwrap_or_default() {
                        if !mob.of_object {
                            host.engage(mob.entity, &in_volume);
                        }
                    }
                }
                for (entity, event, _) in run.entity_events.get(events_before..).unwrap_or_default()
                {
                    self.sent_events.push((index, *entity, *event));
                }
                if run.status == EncounterStatus::Done && !run.reported {
                    run.reported = true;
                    outcomes.push(ScriptOutcome::EncounterDone(index));
                    done_now.push(index);
                }
            }
            if let Some(before) = before {
                before.log_changes(&EncounterState::of(&self.encounters[index]), encounter);
            }
        }
        // A script with a wave order hears of each encounter's end ([`wave_order`]).
        if !self.held_by.is_empty() {
            for index in done_now {
                let event = format!("{}{DONE_EVENT_SUFFIX}", self.script.encounters[index].name);
                for run in &mut self.encounters {
                    let own_ms = run.clock(now_ms);
                    run.events.push((event.clone(), own_ms));
                }
            }
        }
        // The run ends with the encounters that start ([`never_starts`]). With a script of its own
        // it ends in the script's last state, when each encounter the script spawned is done: a
        // solo trial spawns its boss or its daily boss, never both.
        let mut counted = (0..self.encounters.len())
            .filter(|index| !self.dormant[*index] && self.stands(*index))
            .map(|index| self.encounters[index].status)
            .peekable();
        let script_ended = self.spawned.is_empty() || self.script_at_end;
        let all_done = script_ended
            && counted.peek().is_some()
            && counted.all(|status| status == EncounterStatus::Done);
        if all_done && !self.completed {
            self.completed = true;
            outcomes.push(ScriptOutcome::Completed);
        }
        outcomes
    }

    /// The loot containers whose nearest encounter is encounter `index` (Inferred: an
    /// encounter's end opens the containers beside it; the level script's own key and gate
    /// logic is server script that the client does not have).
    pub(super) fn chests_of(&self, index: usize) -> impl Iterator<Item = (&str, [f32; 3])> + '_ {
        self.script.chests.iter().filter_map(move |chest| {
            let nearest = self
                .script
                .encounters
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    distance(a.position, chest.position)
                        .total_cmp(&distance(b.position, chest.position))
                })
                .map(|(nearest, _)| nearest)?;
            (nearest == index).then_some((chest.loot_table.as_str(), chest.position))
        })
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f32>()
        .sqrt()
}

fn position([x, y, z]: [f32; 3]) -> Position {
    Position { x, y, z }
}

/// Whether a player at `at` is in `encounter`'s detection volume; an encounter without one
/// (or of a shape not read) detects within `radius_m` of its place.
///
/// A player is in a volume with its feet or with the middle of its body
/// ([`BODY_MIDDLE_M`]; **Inferred**: a volume detects a body, not a point).
fn detects(encounter: &Encounter, at: Position, radius_m: f32) -> bool {
    // A key arena waits for its group in the volume the group starts it from: its interact stands
    // outside its fight's bounds.
    let arena = encounter.arena.as_ref().map(|arena| &arena.activation);
    match arena.or(encounter.detector.as_ref()) {
        Some(detector) => {
            detector.contains([at.x, at.y, at.z])
                || detector.contains([at.x, at.y, at.z + BODY_MIDDLE_M])
        }
        None => at.horizontal_distance(position(encounter.position)) <= radius_m,
    }
}

/// An open world encounter's status and the status of each stage, for its debug lines.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EncounterState {
    status: EncounterStatus,
    stages: Vec<StageStatus>,
}

impl EncounterState {
    /// The state of `run`; an idle encounter's stages all wait, so it holds none (no copy for
    /// the many idle encounters of the open world).
    fn of(run: &EncounterRun) -> Self {
        Self {
            status: run.status,
            stages: if run.status == EncounterStatus::Idle {
                Vec::new()
            } else {
                run.stages.iter().map(|stage| stage.status).collect()
            },
        }
    }

    /// The status of stage `index`: a stage it holds none of waits.
    fn stage(&self, index: usize) -> StageStatus {
        self.stages.get(index).copied().unwrap_or_default()
    }

    /// One debug line for each change from `self` to `now` of `encounter` (live 2026-11-22
    /// 19:18:21: no start object stood at `Enc_WorldEvent_10A_Q3_SpectralTyrant` 90 s after
    /// its success, and no line told how the encounter stood).
    fn log_changes(&self, now: &Self, encounter: &Encounter) {
        if self.status != now.status {
            tracing::debug!(
                encounter = %encounter.name,
                from = ?self.status,
                to = ?now.status,
                "open world encounter status"
            );
        }
        for index in 0..self.stages.len().max(now.stages.len()) {
            let (before, after) = (self.stage(index), now.stage(index));
            if before != after {
                tracing::debug!(
                    encounter = %encounter.name,
                    stage = %encounter.stages.get(index).map_or("", |stage| stage.name.as_str()),
                    from = ?before,
                    to = ?after,
                    "open world encounter stage"
                );
            }
        }
    }
}

/// The open world's part of an encounter's tick: whether the encounter runs its stages in this
/// tick. It waits idle until a player is near, resets when every player left for its grace
/// period while a fight of it is still open ([`only_timed_stages_left`]), and starts again
/// [`OpenWorldRules::respawn_ms`] after its end.
///
/// The encounter of an area group ([`area_groups`]) runs from the time its group stands it until
/// the group takes it away, wherever the player is. Observed (retail): the mobs of two hunts of
/// First Light stood with the player 82 and 84 m away, out of the encounter's own volume (35 m at
/// most).
fn open_world_step(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    view: &ScriptView,
    rules: OpenWorldRules,
    now_ms: u64,
) -> bool {
    let grouped = encounter.area_choice.is_some();
    if grouped && run.status != EncounterStatus::Done {
        return true;
    }
    let near = view
        .everyone
        .iter()
        .any(|player| detects(encounter, *player, rules.near_m));
    match run.status {
        EncounterStatus::Idle => near && starts_when_enabled(encounter),
        EncounterStatus::Done => {
            note_deaths(run, host, now_ms);
            let done = *run.done_ms.get_or_insert(now_ms);
            if !grouped && now_ms.saturating_sub(done) >= respawn_ms(encounter, rules, done) {
                reset(run, host);
            }
            false
        }
        EncounterStatus::Due(_) | EncounterStatus::Running => {
            run.left_since_ms = (!near).then(|| run.left_since_ms.unwrap_or(now_ms));
            let grace_ms = u64::from(encounter.grace_period_s).saturating_mul(MS_PER_S);
            let left = run
                .left_since_ms
                .is_some_and(|since| now_ms.saturating_sub(since) >= grace_ms)
                && !only_timed_stages_left(encounter, run);
            if left {
                reset(run, host);
            }
            !left
        }
    }
}

/// Whether every top stage of `encounter` that is not done ends by itself: each of its
/// objectives has a time limit that completes it (`Wave_03 - Cleanup`, 3 s), and a stage before
/// it is done. The encounter is won then and only its end is left.
///
/// Bug, game VM 2026-11-28 (`WorldEvent_SpawnGroup_Enc_1625_LegionAttack`, grace 1 s): the last
/// kill ended `Wave_02 - Objective: Kill AI` while the player stood outside the volume. The
/// encounter reset 0.2 s later in its 3 s cleanup, its success event never went out, and the
/// quest `1625_0100_brimstoneundersiege` could not end.
fn only_timed_stages_left(encounter: &Encounter, run: &EncounterRun) -> bool {
    let open: Vec<usize> = encounter
        .top_stages
        .iter()
        .copied()
        .filter(|index| {
            run.stages
                .get(*index)
                .is_none_or(|stage| stage.status != StageStatus::Done)
        })
        .collect();
    open.len() < encounter.top_stages.len()
        && open.iter().all(|index| {
            encounter.stages.get(*index).is_some_and(|stage| {
                stage
                    .objectives
                    .iter()
                    .all(|objective| objective.succeed_on_timeout && objective.time_limit_s > 0)
            })
        })
}

/// Whether an open world encounter starts by itself when a player comes near: its manager
/// activates it, or its spawner spawns when it is enabled (or names no rules).
pub(super) fn starts_when_enabled(encounter: &Encounter) -> bool {
    encounter.auto_activate
        || encounter
            .spawner
            .is_none_or(|spawner| spawner.spawn_on_enable)
}

/// The radius around `encounter`'s place within which a player stays in its volume: the radius
/// of its detection sphere, the smaller horizontal half size of its detection box, else its
/// detection radius ([`DEFAULT_VOLUME_RADIUS_M`] without one). An open world encounter resets
/// when no player is in its volume for its grace period ([`open_world_step`]):
/// `WorldEvent_Enc_99B_MSQ_YonasRetreat` (a sphere of 30 m, a grace of 1 s) reset whenever a
/// fight took the player 50 m north to the fort's placed mobs.
pub(super) fn volume_radius_m(encounter: &Encounter) -> f32 {
    match encounter.detector.as_ref().map(|detector| &detector.shape) {
        Some(Geometry::Sphere { radius }) => *radius,
        Some(Geometry::Box { half_extents }) => half_extents[0].min(half_extents[1]),
        _ => encounter
            .detection_radius_m
            .unwrap_or(DEFAULT_VOLUME_RADIUS_M),
    }
}

/// The middle of `encounter`'s volume in the ground plane, at the height of its place: the
/// place of its detector, else its own place. A fight plan names it with the volume's radius
/// ([`volume_radius_m`]). Live 2026-11-25 14:46:48Z: the sphere of
/// `WorldEvent_09A_M5_WaveEvent` (45 m, grace 0 s) has its middle 10 m from the encounter's
/// place; a player 45 m from the place was out of it, and the encounter reset in its last
/// wave. Game VM 2026-11-29 04:07Z: the sphere of `WorldEvent_SpawnGroup_Enc_Grundy_and_Thorpe`
/// (55 m, grace 10 s) has its middle 20 m from the encounter's place;
/// `Damned_Rifleman_Male_Named_03GC06_MSQ` of its third wave spawns 44 m from the place and
/// 34 m from the middle, holds its range and shoots, and a fight in the 35 m around the place
/// never took it.
pub(super) fn volume_middle(encounter: &Encounter) -> Position {
    const PLACE: usize = 3;
    encounter
        .detector
        .as_ref()
        .map_or(position(encounter.position), |detector| Position {
            x: detector.place[0][PLACE],
            y: detector.place[1][PLACE],
            z: encounter.position[2],
        })
}

/// The height of the middle of a standing player body over its feet, m (half the standing
/// capsule of `slices/player.dynamicslice`, about 1.8 m high).
const BODY_MIDDLE_M: f32 = 0.9;

/// The lowest and the highest height of `encounter`'s detection volume when it is an upright
/// cylinder (its axis along z); `None` for another volume.
pub(super) fn volume_levels(encounter: &Encounter) -> Option<(f32, f32)> {
    const UP: usize = 2;
    const PLACE: usize = 3;
    let detector = encounter.detector.as_ref()?;
    let Geometry::Cylinder { from, to, .. } = &detector.shape else {
        return None;
    };
    let upright = from[0] == to[0] && from[1] == to[1] && detector.place[UP][UP] > 0.0;
    let base = detector.place[UP][PLACE];
    upright.then(|| (base + from[UP].min(to[UP]), base + from[UP].max(to[UP])))
}

/// How long after its end at `done_ms` an open world encounter starts again: a time in its
/// spawner's respawn range (picked by the end time, so that a run holds one time), else the
/// rules' mob respawn time. A range whose end is below its start is its start: the holdout's
/// spawner (`WorldEvent_Holdout`, range 10 to 0 s) took its one-way door away 10.05 s after the
/// end its stage times give (`99a_msq_01b_learnsoulwardens` 378.650 s; Inferred: the end
/// itself is out of the player's view).
fn respawn_ms(encounter: &Encounter, rules: OpenWorldRules, done_ms: u64) -> u64 {
    let Some([low_s, high_s]) = encounter
        .spawner
        .map(|spawner| spawner.respawn_s)
        .filter(|[low, high]| *high > 0.0 || *low > 0.0)
        .map(|[low, high]| [low, high.max(low)])
    else {
        return rules.respawn_ms;
    };
    // SplitMix64 of the end time: a share of the range.
    let mixed = mixed(done_ms);
    // A share of a range of minutes.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share of a range of minutes"
    )]
    let ms = {
        let share = (mixed >> SHARE_SHIFT) as f64 / (1_u64 << SHARE_BITS) as f64;
        let seconds = f64::from(low_s) + share * f64::from(high_s - low_s);
        (seconds * MS_PER_S_F64).round() as u64
    };
    ms
}

/// The SplitMix64 mix (Steele, Lea and Flood) of `seed`.
pub(super) const fn mixed(seed: u64) -> u64 {
    let mut mixed = seed.wrapping_add(SPLITMIX_GAMMA);
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(SPLITMIX_MUL_A);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(SPLITMIX_MUL_B);
    mixed ^ (mixed >> 31)
}

fn tick_encounter(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    view: &ScriptView,
    now_ms: u64,
) {
    let fights = matches!(
        run.status,
        EncounterStatus::Due(_) | EncounterStatus::Running
    );
    if std::mem::take(&mut run.reset_ordered) && fights {
        reset(run, host);
        return;
    }
    let own_ms = run.clock(now_ms);
    for (mob, event) in &view.events {
        if run.mobs.iter().any(|known| known.entity == *mob) {
            run.events.push((event.clone(), own_ms));
        }
    }
    run.cutscenes_ended.extend(
        view.cutscenes_ended
            .iter()
            .map(|cutscene| (*cutscene, own_ms)),
    );
    run.cutscenes_playing.clone_from(&view.cutscenes_playing);
    run.fighters_stand = encounter.arena.as_ref().is_some_and(|arena| {
        view.numbered.iter().any(|(number, at)| {
            run.fighters.contains(number) && key_arena::holds(&arena.bounds, *at)
        })
    });
    note_deaths(run, host, own_ms);
    nested_due(run, host);
    run.engaged = {
        let radius = encounter
            .detection_radius_m
            .unwrap_or(DEFAULT_VOLUME_RADIUS_M);
        let mut living = view.living.iter();
        living.any(|player| detects(encounter, *player, radius))
    };
    let nobody_lives = all_dead(view);
    run.began_beside_the_dead &= nobody_lives;
    let waits = time_waits(encounter, run, view);
    run.set_waits(waits, now_ms);
    let own_ms = run.clock(now_ms);
    timed_due(run, host, own_ms);
    hazard_areas_due(run, host, own_ms);
    gather_clocks_due(encounter, run, host, own_ms);
    deactivators_due(encounter, run, host, own_ms);
    for trigger in run
        .area_triggers
        .iter_mut()
        .filter(|trigger| trigger.fired_ms.is_none())
    {
        if view.living.iter().any(|player| {
            distance([player.x, player.y, player.z], trigger.at) <= AREA_TRIGGER_RADIUS_M
        }) {
            trigger.fired_ms = Some(own_ms);
        }
    }
    let reset_asked = !encounter.reset_event.is_empty()
        && run
            .events
            .iter()
            .any(|(event, _)| event.eq_ignore_ascii_case(&encounter.reset_event));
    // the grace period of a wipe resets it once: it does not stand again beside the dead
    let holds_off = run.wiped_by_time && !run.open_world && nobody_lives;
    if run.status == EncounterStatus::Idle {
        if encounter.auto_activate && !holds_off {
            run.status = EncounterStatus::Due(
                now_ms.saturating_add(u64::from(encounter.auto_activate_delay_ms)),
            );
        } else if run.engaged {
            run.status = EncounterStatus::Due(now_ms);
        }
    }
    if let EncounterStatus::Due(at_ms) = run.status
        && now_ms >= at_ms
    {
        run.status = EncounterStatus::Running;
        run.top = 0;
        run.began_beside_the_dead = nobody_lives;
    }
    if run.status != EncounterStatus::Running {
        return;
    }
    if wipe_over(encounter, run, nobody_lives, now_ms) || reset_asked {
        reset(run, host);
        return;
    }
    run_tops(encounter, run, host, own_ms);
}

/// Whether every player there is dead. One at death's door is not.
fn all_dead(view: &ScriptView) -> bool {
    view.present && view.living.is_empty() && view.downed.is_empty()
}

/// Whether the time of an instance's running encounter stands still at this tick: every player is
/// dead, or was at one time since, one is still dead or at death's door, and nobody living is in
/// the volume. Then its clock stands ([`EncounterRun::clock`]): no stage ends by its time, none
/// starts and no wave comes; a stage whose own objective is met still ends. It never lasts: a dead
/// player lives again or leaves, and then the time runs on with what was left of it, also in an
/// encounter that has no volume or whose players went another way.
///
/// Not for an encounter that began beside the dead (Observed: the scripts of `QuestMorgaine` and
/// five more reset at the death, and the new boss stood 0.1 s later), and not for one whose last
/// foe is dead ([`is_won`]).
///
/// This is our choice: none of the 11 recordings has a timed stage that ran while every player was
/// dead. Without it `EncounterDock1` of `DungeonEbonscale00` (three waves of 55 s, a success at the
/// time limit) would be won by the dead, or at once by the first one who comes back. The time that
/// the client shows runs on in the wait; after it the client gets the new start of the stage.
fn time_waits(encounter: &Encounter, run: &EncounterRun, view: &ScriptView) -> bool {
    let fallen = !view.dead.is_empty() || !view.downed.is_empty();
    run.status == EncounterStatus::Running
        && !run.open_world
        && !run.began_beside_the_dead
        && (all_dead(view) || run.waits_since_ms.is_some() && fallen && !run.engaged)
        && !is_won(encounter, run)
}

/// Whether every foe of the running `encounter` came and is dead: only its end is left.
fn is_won(encounter: &Encounter, run: &EncounterRun) -> bool {
    let mut open: Vec<usize> = encounter.top_stages.iter().skip(run.top).copied().collect();
    while let Some(stage) = open.pop() {
        let (Some(def), Some(own)) = (encounter.stages.get(stage), run.stages.get(stage)) else {
            continue;
        };
        if own.status == StageStatus::Done {
            continue;
        }
        let spawns_later = own.status == StageStatus::Pending && !def.spawns.is_empty();
        let refills = run.refills.iter().any(|refill| refill.stage == stage)
            || run
                .mobs
                .iter()
                .any(|mob| mob.stage == stage && mob.refill_at.is_some());
        if spawns_later || refills || !own.due.is_empty() {
            return false;
        }
        open.extend(&def.children);
    }
    let dead = |mob: &EncounterMob| mob.gone || mob.died_ms.is_some();
    !run.mobs.is_empty() && run.timed.is_empty() && run.mobs.iter().all(dead)
}

/// Whether every player was dead for the grace period of `encounter` at `now_ms`: the wipe of the
/// open world and of a level whose script does not run (Inferred: the period's name). An instance
/// with a script never resets by time (Observed: the boss of a solo trial stood with its old health
/// for 16.4 s after the fall, with a grace period of 10 s).
fn wipe_over(encounter: &Encounter, run: &mut EncounterRun, wiped: bool, now_ms: u64) -> bool {
    run.wiped_since_ms = wiped.then(|| run.wiped_since_ms.unwrap_or(now_ms));
    let grace_ms = u64::from(encounter.grace_period_s).saturating_mul(MS_PER_S);
    run.wiped_by_time
        && run
            .wiped_since_ms
            .is_some_and(|since| now_ms.saturating_sub(since) >= grace_ms)
}

/// Spawns the mobs of the slice spawns' delayed events that are due ([`TimedDue`]), and removes
/// every mob whose slice spawn ended ([`EncounterMob::ends_ms`]): it goes without a death of
/// its own and counts as destroyed.
fn timed_due(run: &mut EncounterRun, host: &mut impl ScriptHost, now_ms: u64) {
    let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut run.timed)
        .into_iter()
        .partition(|timed| timed.due_ms <= now_ms);
    run.timed = later;
    for timed in due {
        if timed.ends_ms.is_some_and(|ends| ends <= now_ms) {
            continue;
        }
        match host.spawn(&timed.mob, timed.at, timed.waypoints.as_ref()) {
            Some(entity) => run.mobs.push(EncounterMob {
                entity,
                target: timed.target,
                slice: timed.slice,
                stage: timed.stage,
                died_ms: None,
                gone: false,
                refill_at: timed.refill_at,
                ends_ms: timed.ends_ms,
                of_object: false,
                member: timed.member,
            }),
            None => tracing::warn!(vitals = %timed.mob.vitals_id, "a timed spawn cannot spawn"),
        }
    }
    for mob in run.mobs.iter_mut().filter(|mob| !mob.gone) {
        if mob.ends_ms.is_some_and(|ends| ends <= now_ms) {
            host.remove(mob.entity);
            mob.gone = true;
            mob.died_ms.get_or_insert(now_ms);
        }
    }
}

/// Runs the effect areas of the standing hazard objects: while one is on, each living player
/// within it takes its effects once; when it turns off, the players it gave them to lose them
/// (`m_removeOnExit`; Inferred: turning off ends them as leaving the volume would) and it goes.
fn hazard_areas_due(run: &mut EncounterRun, host: &mut impl ScriptHost, now_ms: u64) {
    let mut kept = Vec::with_capacity(run.hazard_areas.len());
    for mut area in std::mem::take(&mut run.hazard_areas) {
        if now_ms >= area.off_ms {
            host.end_effects(&area.given, &area.effects, area.object);
            continue;
        }
        if now_ms >= area.on_ms {
            let given = host.afflict(
                (area.at, area.radius_m),
                &area.effects,
                area.object,
                &area.given,
            );
            area.given.extend(given);
        }
        kept.push(area);
    }
    run.hazard_areas = kept;
}

/// Spawns hazard object `hazard` of slice `slice` of target `target` for stage `stage` at `at`,
/// turned `yaw_deg`, at server time `now_ms`: it stands for its life, comes back at its point
/// after its end like a dead area spawner mob ([`refill_due`]), and its effect areas run from
/// their on to their off times ([`hazard_areas_due`]).
fn spawn_hazard(
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    hazard: &HazardObject,
    (target, slice, stage): (usize, usize, usize),
    (at, yaw_deg, now_ms): ([f32; 3], f32, u64),
) {
    let Some(entity) = host.spawn_object((&hazard.slice, None), at, yaw_deg) else {
        tracing::debug!(slice = %hazard.slice, "a hazard object that is no start object");
        return;
    };
    run.mobs.push(EncounterMob {
        entity,
        target,
        slice,
        stage,
        died_ms: None,
        gone: false,
        refill_at: Some(at),
        ends_ms: Some(now_ms.saturating_add(seconds_to_ms(hazard.life_s))),
        of_object: false,
        member: None,
    });
    run.hazard_areas
        .extend(hazard.areas.iter().map(|area| HazardArea {
            object: entity,
            at,
            effects: area.effects.clone(),
            radius_m: area.radius_m,
            on_ms: now_ms.saturating_add(seconds_to_ms(area.on_s)),
            off_ms: now_ms.saturating_add(seconds_to_ms(area.off_s)),
            given: Vec::new(),
        }));
}

/// Runs the top stages in order. An area group must see a failed top stage before the
/// encounter resets, so it can release the location and start the member's cooldown.
fn run_tops(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    now_ms: u64,
) {
    while let Some(&stage) = encounter.top_stages.get(run.top) {
        if run.stages[stage].status == StageStatus::Pending {
            if run.waits_since_ms.is_some() {
                return;
            }
            start_stage(encounter, run, host, stage, now_ms);
        }
        match step_stage(encounter, run, host, stage, now_ms) {
            StageStatus::Done => run.top += 1,
            StageStatus::Failed => {
                if !run.open_world || encounter.area_choice.is_none() {
                    reset(run, host);
                }
                return;
            }
            StageStatus::Pending | StageStatus::Running => return,
        }
    }
    run.status = EncounterStatus::Done;
    run.ended_ms = Some(now_ms);
}

/// Whether the areas of `run`'s encounter and of its spawns still stand at `now_ms` on its clock:
/// not [`AREAS_AFTER_SUCCESS_MS`] after its success.
fn areas_stand(run: &EncounterRun, now_ms: u64) -> bool {
    run.status != EncounterStatus::Done
        || run
            .ended_ms
            .is_none_or(|ended| now_ms.saturating_sub(ended) < AREAS_AFTER_SUCCESS_MS)
}

/// The effect areas of `encounter`'s own slice stand while it is `shown` and its areas stand
/// ([`areas_stand`]), and those of its stage spawns go with its success's (module text).
fn sync_own_areas(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    shown: bool,
    now_ms: u64,
) {
    let stand = areas_stand(run, run.clock(now_ms));
    if !stand {
        for handle in std::mem::take(&mut run.spawn_areas) {
            host.close_slice_areas(handle);
        }
    }
    match run.own_areas {
        Some(handle) if !(shown && stand) => {
            host.close_slice_areas(handle);
            run.own_areas = None;
        }
        None if shown && stand && !run.no_own_areas => {
            run.own_areas =
                host.open_slice_areas(&encounter.slice, encounter.position, encounter.yaw_deg);
            run.no_own_areas = run.own_areas.is_none();
        }
        _ => {}
    }
}

/// The stage of `encounter` whose start object starts its event: its first top stage that
/// spawns something, when that stage waits for the end of what it spawns (`Wave_01: Interact
/// with IO` of `enc_worldevent_1656_0401_drusillabanner`: it spawns the banner and its
/// objective is the banner's `SliceDestroyed`). `None` for an encounter that starts with mobs.
fn event_start_stage(encounter: &Encounter) -> Option<usize> {
    let first = encounter.top_stages.iter().copied().find(|index| {
        encounter
            .stages
            .get(*index)
            .is_some_and(|stage| !stage.spawns.is_empty())
    })?;
    let stage = encounter.stages.get(first)?;
    stage
        .objectives
        .iter()
        .any(|objective| {
            matches!(
                objective.kind,
                ObjectiveSpec::SliceDestroyed { target: Some(target), .. }
                    if stage.spawns.iter().any(|spawn| spawn.target == target)
            )
        })
        .then_some(first)
}

/// The slice of the start object of `encounter`: the one its start stage
/// ([`event_start_stage`]) spawns and waits for the end of.
pub(super) fn start_object_slice(encounter: &Encounter) -> Option<&str> {
    let stage = encounter.stages.get(event_start_stage(encounter)?)?;
    stage
        .objectives
        .iter()
        .find_map(|objective| match &objective.kind {
            ObjectiveSpec::SliceDestroyed {
                target: Some(target),
                ..
            } if stage.spawns.iter().any(|spawn| spawn.target == *target) => encounter
                .targets
                .get(*target)?
                .slices
                .first()
                .map(|slice| slice.path.as_str()),
            _ => None,
        })
}

/// The encounter starts again: its mobs go, its stages wait, it is idle.
fn reset(run: &mut EncounterRun, host: &mut impl ScriptHost) {
    for mob in run.mobs.iter_mut().filter(|mob| !mob.gone) {
        host.remove(mob.entity);
        mob.gone = true;
    }
    for nested in &run.nested {
        host.remove(nested.object);
    }
    for area in &run.hazard_areas {
        host.end_effects(&area.given, &area.effects, area.object);
    }
    for handle in std::mem::take(&mut run.spawn_areas) {
        host.close_slice_areas(handle);
    }
    let stages = run.stages.len();
    *run = EncounterRun {
        stages: vec![StageRun::default(); stages],
        own_areas: run.own_areas,
        no_own_areas: run.no_own_areas,
        arena_ended: run.arena_ended || !run.fighters.is_empty(),
        ..EncounterRun::default()
    };
}

/// The mobs of `run` take the nearest of its standing defended objects as their attack
/// objective ([`ScriptHost::aim`]), and drop it when none stands; whether one stands. Its mobs
/// then take no player at their spawn ([`ScriptHost::engage`]): they go for the objects.
///
/// Observed (a shared retail capture of the Preiddeu Farms defence, record time 1781615888 s
/// on): two risen of `SubWave 1` spawned 10 s after the wave's start (585.5 s) at its point
/// (7540.0, 2996.0), 45.9 m from the nearest supply (7575.75, 2967.51; the others 54.9 and
/// 77 m), and that supply took its first hit at 597.105 s: a straight walk to it at about
/// 4 m/s. Inferred: each mob takes the nearest whole one (retail's choice among several is
/// Unknown); its tree goes for it while it has no target of its own
/// (`Base_ObjectiveBehaviors`).
fn aim_at_defended(run: &mut EncounterRun, host: &mut impl ScriptHost) -> bool {
    let objectives: Vec<(u64, Position)> = run
        .mobs
        .iter()
        .filter(|mob| !mob.gone)
        .filter_map(|mob| Some((mob.entity, host.defended_place(mob.entity)?)))
        .collect();
    if objectives.is_empty() && !run.aimed {
        return false;
    }
    run.aimed = !objectives.is_empty();
    for mob in run.mobs.iter().filter(|mob| {
        !mob.gone && mob.died_ms.is_none() && !EncounterObjects::is_object(mob.entity)
    }) {
        host.aim(mob.entity, &objectives);
    }
    run.aimed
}

/// Notes the deaths of the encounter's mobs, and the mobs that are no more in the world: the
/// world buries a body by its creature's own time ([`SimWorld::bury_corpses`]), and one without
/// a time stays until its stage's `KillSpawns` or the encounter's reset takes it.
fn note_deaths(run: &mut EncounterRun, host: &impl ScriptHost, now_ms: u64) {
    note_brought(run, host, now_ms);
    for mob in run.mobs.iter_mut().filter(|mob| !mob.gone) {
        let health = host.health(mob.entity);
        if health.is_some_and(|health| health > 0) {
            continue;
        }
        mob.gone = health.is_none();
        if mob.died_ms.is_none() {
            // The debug log of a run shows each death the script counts (the stage lines show
            // only status changes).
            tracing::debug!(
                mob = mob.entity,
                target = mob.target,
                stage = mob.stage,
                removed = mob.gone,
                "encounter mob died"
            );
            mob.died_ms = Some(now_ms);
        }
    }
}

/// Notes the kills of the creatures that the mobs of `run` brought out, and takes in the new
/// ones. One that was taken away or died by an order of its caller is no kill.
fn note_brought(run: &mut EncounterRun, host: &impl ScriptHost, now_ms: u64) {
    run.brought.retain_mut(|(creature, killed_ms)| {
        let lives = host
            .health(creature.entity)
            .is_some_and(|health| health > 0);
        if !lives && killed_ms.is_none() && host.was_killed(creature.entity) {
            *killed_ms = Some(now_ms);
        }
        lives || killed_ms.is_some()
    });
    for creature in host.brought_creatures() {
        let ours = run.mobs.iter().any(|mob| mob.entity == creature.owner);
        let known = run
            .brought
            .iter()
            .any(|(known, killed_ms)| known.entity == creature.entity && killed_ms.is_none());
        if ours && !known {
            run.brought.push((creature, None));
        }
    }
}

/// Whether the brought creature `creature` is one of target `target`: its creature slice is one of
/// the target's. Its vitals row counts when no target of the encounter names its slice.
fn is_brought_of(encounter: &Encounter, creature: &BroughtCreature, target: usize) -> bool {
    let named = encounter
        .targets
        .iter()
        .flat_map(|target| &target.slices)
        .any(|slice| slice.guid == creature.asset);
    encounter.targets.get(target).is_some_and(|wanted| {
        wanted.slices.iter().any(|slice| {
            if named {
                slice.guid == creature.asset
            } else {
                slice
                    .mob
                    .as_ref()
                    .is_some_and(|mob| lowercase_crc32(&mob.vitals_id) == creature.vitals_id)
            }
        })
    })
}

/// Takes away the nested encounter cards of `run` with no living mob left.
fn nested_due(run: &mut EncounterRun, host: &mut impl ScriptHost) {
    let (mobs, timed) = (&run.mobs, &run.timed);
    run.nested.retain(|nested| {
        let stands = mobs.iter().any(|mob| {
            !mob.gone && mob.died_ms.is_none() && (mob.target, mob.slice, mob.stage) == nested.place
        }) || timed
            .iter()
            .any(|timed| (timed.target, timed.slice, timed.stage) == nested.place);
        if !stands {
            host.remove(nested.object);
        }
        stands
    });
}

fn start_stage(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    stage: usize,
    now_ms: u64,
) {
    let Some(def) = encounter.stages.get(stage) else {
        return;
    };
    run.stages[stage] = StageRun {
        status: StageStatus::Running,
        started_ms: now_ms,
        due: def
            .spawns
            .iter()
            .enumerate()
            .map(|(index, spawn)| {
                (
                    now_ms.saturating_add(u64::from(spawn.delay_s).saturating_mul(MS_PER_S)),
                    index,
                )
            })
            .collect(),
        child: 0,
        done: vec![false; def.objectives.len()],
        area_reached: false,
    };
    run_actions(encounter, run, host, &def.start_actions, stage, now_ms);
}

/// The area end of stage `stage` of `encounter` ([`AREA_STAGE_ENDS`]); `None` for a stage that
/// its objectives end.
fn area_stage_end(encounter: &Encounter, stage: usize) -> Option<&'static AreaStageEnd> {
    let name = &encounter.stages.get(stage)?.name;
    AREA_STAGE_ENDS
        .iter()
        .find(|end| encounter.slice == end.slice && *name == end.stage)
}

/// Marks each running stage of `run` with an area end ([`area_stage_end`]) whose volume holds a
/// living player of `view`; the areas are those of `script`.
fn reach_stage_areas(
    encounter: &Encounter,
    run: &mut EncounterRun,
    script: &LevelScript,
    view: &ScriptView,
) {
    for (stage, stage_run) in run.stages.iter_mut().enumerate() {
        if stage_run.status != StageStatus::Running || stage_run.area_reached {
            continue;
        }
        let Some(end) = area_stage_end(encounter, stage) else {
            continue;
        };
        let Some(area) = script.trigger_area(end.area) else {
            continue;
        };
        let volume = nw_world::dungeon_scripts::Detector {
            shape: Geometry::Box {
                half_extents: end.half_extents,
            },
            place: area.place,
        };
        stage_run.area_reached = view
            .living
            .iter()
            .any(|at| volume.contains([at.x, at.y, at.z]));
    }
}

/// Whether every objective of `stage` waits for its parent, and no area end holds it
/// ([`area_stage_end`]).
fn waits_for_parent(encounter: &Encounter, stage: usize) -> bool {
    if area_stage_end(encounter, stage).is_some() {
        return false;
    }
    encounter.stages.get(stage).is_some_and(|def| {
        !def.objectives.is_empty()
            && def
                .objectives
                .iter()
                .all(|objective| objective.kind == ObjectiveSpec::WaitForParent)
    })
}

/// Whether failure objective `objective` holds stage `def` open until its time limit: a stage
/// whose child stages are optional and whose failure objective has a time is one to survive.
/// Observed: `Wave 01 - Defend Three Destructible Supplies` of the Preiddeu Farms defence
/// (`worldevent_ai_lakesidefarm_defense_encounter_02`: a failure objective of 180 s, three
/// supplies destroyed; optional Lost sub waves) ran 180 s in a shared retail capture of the event
/// (record time 1781615888 s on: the first sub wave's Lost at 31 s, 10 s after the wave's start,
/// and Farmer Sneed at his spawn point of `Wave 02 - Defeat Lost Brute` at 202 s, 1 s after it).
/// Without the hold the wave ended at once and failed at its time limit.
fn holds_its_stage(def: &Stage, objective: &StageObjective) -> bool {
    objective.failure && objective.time_limit_s > 0 && def.child_stages_optional
}

/// One step of running stage `stage`; its status after it.
fn step_stage(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    stage: usize,
    now_ms: u64,
) -> StageStatus {
    let Some(def) = encounter.stages.get(stage) else {
        return StageStatus::Done;
    };
    if run.stages[stage].status != StageStatus::Running {
        return run.stages[stage].status;
    }
    spawn_due(encounter, run, host, stage, now_ms);
    if area_stage_end(encounter, stage).is_some() {
        if !run.stages[stage].area_reached {
            return StageStatus::Running;
        }
        end_stage(encounter, run, host, stage, now_ms);
        return StageStatus::Done;
    }
    // Its children, in order; a child that waits for its parent runs beside the next ones.
    while let Some(&child) = def.children.get(run.stages[stage].child) {
        if run.stages[child].status == StageStatus::Pending {
            if run.waits_since_ms.is_some() {
                break;
            }
            start_stage(encounter, run, host, child, now_ms);
        }
        if waits_for_parent(encounter, child) {
            spawn_due(encounter, run, host, child, now_ms);
            run.stages[stage].child += 1;
            continue;
        }
        match step_stage(encounter, run, host, child, now_ms) {
            StageStatus::Done => run.stages[stage].child += 1,
            StageStatus::Failed => {
                run.stages[stage].status = StageStatus::Failed;
                return StageStatus::Failed;
            }
            StageStatus::Pending | StageStatus::Running => break,
        }
    }
    let children_ended = run.stages[stage].child >= def.children.len();
    let mut own = false;
    for (index, objective) in def.objectives.iter().enumerate() {
        if objective.kind == ObjectiveSpec::WaitForParent {
            continue;
        }
        own = true;
        if run.stages[stage].done[index] {
            continue;
        }
        let started = run.stages[stage].started_ms;
        let limit_ms = u64::from(objective.time_limit_s).saturating_mul(MS_PER_S);
        let timed_out = objective.time_limit_s > 0 && now_ms.saturating_sub(started) >= limit_ms;
        let met = objective_met(encounter, run, &*host, stage, &objective.kind, started);
        // A failure objective that runs out unmet is survived, never failed.
        let timed_out_unmet =
            timed_out && !objective.succeed_on_timeout && !met && !objective.failure;
        if (met && objective.failure) || timed_out_unmet {
            run.stages[stage].status = StageStatus::Failed;
            return StageStatus::Failed;
        }
        if met || timed_out {
            run.stages[stage].done[index] = true;
        }
    }
    let own_done = def
        .objectives
        .iter()
        .zip(&run.stages[stage].done)
        .all(|(objective, done)| {
            *done
                || (objective.failure && !holds_its_stage(def, objective))
                || objective.kind == ObjectiveSpec::WaitForParent
        });
    // Beside a failure condition (`01_TeamWipe` of a key arena) the wait for the parent holds the
    // stage.
    let waits = def
        .objectives
        .iter()
        .any(|objective| objective.kind == ObjectiveSpec::WaitForParent);
    let ended = if own {
        own_done && !waits && (children_ended || def.child_stages_optional)
    } else {
        children_ended
    };
    if ended {
        end_stage(encounter, run, host, stage, now_ms);
        return StageStatus::Done;
    }
    StageStatus::Running
}

/// Ends stage `stage` and every stage under it that still runs, with their end actions.
fn end_stage(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    stage: usize,
    now_ms: u64,
) {
    let Some(def) = encounter.stages.get(stage) else {
        return;
    };
    for child in &def.children {
        if run.stages[*child].status == StageStatus::Running {
            end_stage(encounter, run, host, *child, now_ms);
        }
    }
    run.stages[stage].status = StageStatus::Done;
    run.stages[stage].due.clear();
    run.refills.retain(|refill| refill.stage != stage);
    for picked in run.picked.iter_mut().filter(|picked| picked.stage == stage) {
        picked.due_ms = None;
    }
    run_actions(encounter, run, host, &def.end_actions, stage, now_ms);
}

/// Makes the spawns of `stage` that are due, and the comebacks of its area spawners' mobs.
fn spawn_due(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    stage: usize,
    now_ms: u64,
) {
    let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut run.stages[stage].due)
        .into_iter()
        .partition(|(at_ms, _)| *at_ms <= now_ms);
    run.stages[stage].due = later;
    for (_, index) in due {
        if let Some(spawn) = encounter.stages[stage].spawns.get(index) {
            spawn_one(encounter, run, host, (stage, now_ms), spawn);
        }
    }
    refill_due(encounter, run, host, stage, now_ms);
    picked_due(encounter, run, host, stage, now_ms);
}

/// Spawns `spawn.count` mobs of its target: each picks a slice of the target by its weight
/// (an alias) among those of the encounter's family ([`in_family`]) and takes the next location
/// (the encounter's place without one). A target of no mob spawns its slices as start objects,
/// and the mobs their own delayed events make come later ([`TimedDue`]).
fn spawn_one(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    (stage, now_ms): (usize, u64),
    spawn: &Spawn,
) {
    let Some(target) = encounter.targets.get(spawn.target) else {
        return;
    };
    let location_of = |number: u32| {
        usize::try_from(number)
            .ok()
            .map(|number| number % spawn.locations.len().max(1))
    };
    let at_of = |number: u32| {
        location_of(number)
            .and_then(|location| spawn.locations.get(location))
            .copied()
            .unwrap_or(encounter.position)
    };
    let yaw_of = |number: u32| spawn_yaw(encounter, spawn, location_of(number));
    let difficulty = encounter.difficulty;
    let mobs: Vec<(usize, &TargetMob, u32)> = target
        .slices
        .iter()
        .enumerate()
        .filter(|(_, slice)| of_difficulty(target, slice, difficulty))
        .filter_map(|(index, slice)| {
            if host.stands_as_object(&slice.path) {
                return None;
            }
            let mob = spawner_mob(encounter, slice, difficulty)?;
            Some((index, mob, slice.percent.max(ONE)))
        })
        .collect();
    let mobs = in_family(run, host, target, mobs);
    let per_spawn = |slice: usize| target.slices[slice].mobs_per_spawn.max(ONE);
    if mobs.is_empty() {
        for number in 0..spawn.count {
            // An alias that names one slice more than once (`darkness_hazard_corruption_minor_l4`
            // twice in `alias_darkness_corruption_hazard_minor`) spawns it once.
            let mut placed: Vec<&str> = Vec::new();
            for (slice, target_slice) in target
                .slices
                .iter()
                .enumerate()
                .filter(|(_, slice)| of_difficulty(target, slice, difficulty))
            {
                if placed.contains(&target_slice.path.as_str()) {
                    continue;
                }
                placed.push(&target_slice.path);
                let (at, yaw_deg) = (at_of(number), yaw_of(number));
                if let Some(randomizer) = &target_slice.randomizer {
                    let place = (spawn.target, slice, stage);
                    pick_spawners(encounter, run, host, randomizer, place, (at, yaw_deg));
                    continue;
                }
                if let Some(hazard) = &target_slice.hazard {
                    // An area spawner's hazard objects stand at its points, turned with the
                    // spawn.
                    let points = target_slice
                        .refill
                        .as_ref()
                        .map(|refill| refill.points.as_slice())
                        .unwrap_or_default();
                    for index in 0..target_slice.mobs_per_spawn.max(ONE) {
                        let point = usize::try_from(index)
                            .ok()
                            .and_then(|index| points.get(index % points.len().max(1)))
                            .map_or(at, |point| turned_point(*point, at, yaw_deg));
                        spawn_hazard(
                            run,
                            host,
                            hazard,
                            (spawn.target, slice, stage),
                            (point, yaw_deg, now_ms),
                        );
                    }
                    continue;
                }
                if let Some(handle) = host.open_slice_areas(&target_slice.path, at, yaw_deg) {
                    run.spawn_areas.push(handle);
                }
                let ends_ms = target_slice
                    .lifetime_s
                    .map(|lifetime_s| now_ms.saturating_add(seconds_to_ms(lifetime_s)));
                run.timed
                    .extend(target_slice.timed_mobs.iter().map(|timed| TimedDue {
                        due_ms: now_ms.saturating_add(seconds_to_ms(timed.delay_s)),
                        mob: timed.mob.clone(),
                        at: turned_point(timed.offset, at, yaw_deg),
                        target: spawn.target,
                        slice,
                        stage,
                        ends_ms,
                        waypoints: None,
                        refill_at: None,
                        member: None,
                    }));
                if let Some(radius_m) = target_slice.detectable_radius_m {
                    run.deactivators.push(Deactivator {
                        at,
                        radius_m,
                        ends_ms,
                    });
                }
                // An area trigger counts by the players in it, also where the level knows its
                // slice as an object (the open world's encounter objects hold
                // `ai_encounter_area_trigger`; live 2026-11-24 09:19-09:29Z and 2026-11-25
                // 14:00Z a player stood 1 m from the trigger of
                // `99C_WorldEvent_SpawnGroup_Brytmar` and its stage never ended).
                let area_trigger = is_area_trigger(&target_slice.path);
                if area_trigger {
                    run.area_triggers.push(AreaTrigger {
                        target: spawn.target,
                        at,
                        fired_ms: None,
                    });
                }
                match host.spawn_object((&target_slice.path, Some(target_slice.guid)), at, yaw_deg)
                {
                    Some(entity) => {
                        run.mobs.push(EncounterMob {
                            entity,
                            target: spawn.target,
                            slice,
                            stage,
                            died_ms: None,
                            gone: false,
                            refill_at: None,
                            ends_ms,
                            of_object: false,
                            member: None,
                        });
                        if !target_slice.gather_mobs.is_empty() {
                            run.gather_clocks.push(GatherClock {
                                object: entity,
                                target: spawn.target,
                                slice,
                                stage,
                                at,
                                yaw_deg,
                                played_ms: 0,
                                last_ms: now_ms,
                                next: 0,
                            });
                        }
                    }
                    None if area_trigger => {}
                    None => {
                        tracing::debug!(slice = %target_slice.path, "encounter spawn of no mob")
                    }
                }
            }
        }
        return;
    }
    for number in 0..spawn.count {
        let Some(&(slice, mob, _)) =
            weighted(|total| host.pick(total), &mobs, |(_, _, weight)| *weight)
        else {
            continue;
        };
        let at = at_of(number);
        spawn_nested_objects(host, &target.slices[slice], at, yaw_of(number));
        let own = &target.slices[slice];
        if host.is_encounter_object(&own.path)
            && let Some(object) = host.spawn_object((&own.path, Some(own.guid)), at, yaw_of(number))
        {
            run.nested.push(NestedEncounter {
                object,
                place: (spawn.target, slice, stage),
            });
        }
        let members = &target.slices[slice].members;
        if !members.is_empty() {
            // A spawner slice of mixed mobs makes each point spawner's mob at its own place.
            for (index, member) in members.iter().enumerate() {
                let place = turned_point(member.offset, at, yaw_of(number));
                mob_comes(
                    run,
                    host,
                    &member.mob,
                    (spawn.target, slice, stage),
                    (place, None),
                    target,
                    (index, Some(index), now_ms),
                );
            }
            continue;
        }
        let refill = target.slices[slice].refill.as_ref();
        for index in 0..per_spawn(slice) as usize {
            // An area spawner's mobs stand at its points, turned with the spawn.
            let point = refill.and_then(|refill| {
                let points = &refill.points;
                points
                    .get(index % points.len().max(1))
                    .map(|point| turned_point(*point, at, yaw_of(number)))
            });
            let place = point.unwrap_or(at);
            let refill_at = refill.map(|_| place);
            let mob = alias_rolled(host, &target.slices[slice], mob, difficulty);
            mob_comes(
                run,
                host,
                mob,
                (spawn.target, slice, stage),
                (place, refill_at),
                target,
                (index, None, now_ms),
            );
        }
    }
}

/// The mobs of `mobs` of the encounter's family ([`EncounterRun::family`]). A target whose mobs
/// are of more than one family keeps the encounter's family when it has mobs of it, else it
/// picks one by the summed weights of its mobs of each family and the encounter keeps it; the
/// first target of one family gives the encounter that family. A target with no mob of the
/// encounter's family spawns from all its mobs (a room's named mob or boss of another family).
/// Observed: each catacomb room showed mobs of one family (about 100 rooms of the 10 catacomb
/// ledgers; [`TargetSlice::family`]). Inferred: the pick by summed weights (the retail rule is
/// a server script no capture or client function shows) and one pick per run of the encounter.
fn in_family<'a>(
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    target: &'a Target,
    mobs: Vec<(usize, &'a TargetMob, u32)>,
) -> Vec<(usize, &'a TargetMob, u32)> {
    let mut families: Vec<(&str, u32)> = Vec::new();
    for (slice, _, weight) in &mobs {
        let family = target.slices[*slice].family.as_str();
        if family.is_empty() {
            continue;
        }
        match families.iter_mut().find(|(known, _)| *known == family) {
            Some((_, total)) => *total = total.saturating_add(*weight),
            None => families.push((family, *weight)),
        }
    }
    if families.is_empty() {
        return mobs;
    }
    let family = match run.family.as_deref() {
        Some(kept) if families.iter().any(|(known, _)| *known == kept) => kept.to_owned(),
        // A target only of another family than the encounter's: all its mobs.
        Some(_) if families.len() == 1 => return mobs,
        kept => {
            let Some((picked, _)) =
                weighted(|total| host.pick(total), &families, |(_, weight)| *weight)
            else {
                return mobs;
            };
            let picked = (*picked).to_owned();
            if kept.is_none() {
                run.family = Some(picked.clone());
            }
            picked
        }
    };
    mobs.into_iter()
        .filter(|(slice, _, _)| target.slices[*slice].family == family)
        .collect()
}

/// Spawns mob `mob` as [`spawn_mob`] does, the one of number `index` of its spawn: at once, or when
/// its own delayed event is due ([`TargetSlice::mob_delays_s`]).
fn mob_comes(
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    mob: &TargetMob,
    (target_index, slice, stage): (usize, usize, usize),
    (at, refill_at): ([f32; 3], Option<[f32; 3]>),
    target: &Target,
    (index, member, now_ms): (usize, Option<usize>, u64),
) {
    let own = &target.slices[slice];
    let delay_s = own.mob_delays_s.get(index).copied().unwrap_or_default();
    if delay_s <= 0.0 {
        let place = (target_index, slice, stage);
        spawn_mob(run, host, mob, place, (at, refill_at), target, member);
        return;
    }
    run.timed.push(TimedDue {
        due_ms: now_ms.saturating_add(seconds_to_ms(delay_s)),
        mob: mob.clone(),
        at,
        target: target_index,
        slice,
        stage,
        ends_ms: None,
        waypoints: waypoints_of(own, member).cloned(),
        refill_at,
        member,
    });
}

/// The waypoints of a mob of `slice`: those of its spawner `member` of a slice of mixed mobs, else
/// the slice's own.
fn waypoints_of(slice: &TargetSlice, member: Option<usize>) -> Option<&PatrolPath> {
    match member {
        Some(index) => slice
            .members
            .get(index)
            .and_then(|member| member.waypoints.as_ref()),
        None => slice.waypoints.as_ref(),
    }
}

/// Spawns mob `mob` of slice `slice` of target `target_index` for stage `stage` at `at`; an
/// area spawner's mob keeps `refill_at`, the point it comes back at; a member of a spawner
/// slice of mixed mobs (`member`, [`TargetSlice::members`]) walks its own waypoints. Its entity,
/// or `None` when it cannot spawn.
fn spawn_mob(
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    mob: &TargetMob,
    (target_index, slice, stage): (usize, usize, usize),
    (at, refill_at): ([f32; 3], Option<[f32; 3]>),
    target: &Target,
    member: Option<usize>,
) -> Option<u64> {
    let entity = host.spawn(mob, at, waypoints_of(&target.slices[slice], member));
    match entity {
        Some(entity) => run.mobs.push(EncounterMob {
            entity,
            target: target_index,
            slice,
            stage,
            died_ms: None,
            gone: false,
            refill_at,
            ends_ms: None,
            of_object: false,
            member,
        }),
        None => tracing::warn!(
            vitals = %mob.vitals_id,
            level = mob.level,
            "an encounter mob cannot spawn"
        ),
    }
    entity
}

/// Picks the spawners of randomizer `randomizer` (slice `slice` of target `target`, spawned by
/// stage `stage` at `at`, turned `yaw_deg`): a count in its range of different choices, each
/// count and choice equally likely (Inferred), and spawns each picked one's mob at its place
/// ([`PickedSpawner`]).
fn pick_spawners(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    randomizer: &SpawnRandomizer,
    (target, slice, stage): (usize, usize, usize),
    (at, yaw_deg): ([f32; 3], f32),
) {
    let [fewest, most] = randomizer.picks;
    let count = fewest.saturating_add(host.pick(most.saturating_sub(fewest).saturating_add(ONE)));
    let mut left: Vec<usize> = (0..randomizer.choices.len()).collect();
    for _ in 0..count {
        let Some(last) = left.len().checked_sub(1) else {
            break;
        };
        let below = u32::try_from(left.len()).unwrap_or(u32::MAX);
        let index = usize::try_from(host.pick(below)).map_or(last, |index| index.min(last));
        let choice = left.remove(index);
        let mut picked = PickedSpawner {
            target,
            slice,
            stage,
            choice,
            at: turned_point(randomizer.choices[choice].offset, at, yaw_deg),
            mob: None,
            due_ms: None,
            off: false,
            leaves_ms: None,
        };
        picked.mob = spawn_picked(encounter, run, host, &picked);
        run.picked.push(picked);
    }
}

/// The choice of randomizer that picked spawner `picked` is.
fn choice_of<'a>(encounter: &'a Encounter, picked: &PickedSpawner) -> Option<&'a RandomizerChoice> {
    encounter
        .targets
        .get(picked.target)?
        .slices
        .get(picked.slice)?
        .randomizer
        .as_ref()?
        .choices
        .get(picked.choice)
}

/// Spawns the mob of picked spawner `picked` at its place; its entity.
fn spawn_picked(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    picked: &PickedSpawner,
) -> Option<u64> {
    let target = encounter.targets.get(picked.target)?;
    let mob = &choice_of(encounter, picked)?.mob;
    let place = (picked.target, picked.slice, picked.stage);
    spawn_mob(run, host, mob, place, (picked.at, None), target, None)
}

/// The comebacks of the spawners stage `stage` picked ([`PickedSpawner`]): the dead mob of a
/// spawner that is on comes back its choice's respawn time after its death, as the same mob
/// (Observed: the Reekwater closet's seven crawlers, [`SpawnRandomizer`]); a choice without a
/// respawn time brings none back.
fn picked_due(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    stage: usize,
    now_ms: u64,
) {
    for index in 0..run.picked.len() {
        let picked = &run.picked[index];
        if picked.stage != stage || picked.off {
            continue;
        }
        if let Some(entity) = picked.mob {
            let Some(died_ms) = run
                .mobs
                .iter()
                .find(|mob| mob.entity == entity)
                .and_then(|mob| mob.died_ms)
            else {
                continue;
            };
            let respawn_s = choice_of(encounter, picked).and_then(|choice| choice.respawn_s);
            run.picked[index].mob = None;
            run.picked[index].due_ms =
                respawn_s.map(|respawn_s| died_ms.saturating_add(seconds_to_ms(respawn_s)));
        }
        if run.picked[index]
            .due_ms
            .is_some_and(|due_ms| due_ms <= now_ms)
        {
            run.picked[index].due_ms = None;
            let picked = run.picked[index].clone();
            run.picked[index].mob = spawn_picked(encounter, run, host, &picked);
        }
    }
}

/// Turns off each picked spawner that a detectable object of the encounter reaches (the
/// spawner's detection volume and the object's sphere meet): it brings no mob back, and its mob
/// goes at the object's end ([`RandomizerChoice::stop_radius_m`]); the objects that ended are
/// dropped.
fn deactivators_due(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    now_ms: u64,
) {
    for deactivator in &run.deactivators {
        for picked in run.picked.iter_mut().filter(|picked| !picked.off) {
            let Some(volume_m) =
                choice_of(encounter, picked).and_then(|choice| choice.stop_radius_m)
            else {
                continue;
            };
            if distance(picked.at, deactivator.at) <= volume_m + deactivator.radius_m {
                picked.off = true;
                picked.due_ms = None;
                picked.leaves_ms = deactivator.ends_ms;
            }
        }
    }
    run.deactivators
        .retain(|deactivator| deactivator.ends_ms.is_none_or(|ends_ms| ends_ms > now_ms));
    for picked in &mut run.picked {
        if picked.leaves_ms.is_none_or(|leaves_ms| leaves_ms > now_ms) {
            continue;
        }
        picked.leaves_ms = None;
        let Some(entity) = picked.mob.take() else {
            continue;
        };
        if let Some(mob) = run
            .mobs
            .iter_mut()
            .find(|mob| mob.entity == entity && !mob.gone)
        {
            host.remove(entity);
            mob.gone = true;
            mob.died_ms.get_or_insert(now_ms);
        }
    }
}

/// Plays the gathering timelines of the standing start objects ([`GatherClock`]): while a player
/// gathers its object, a timeline runs on and spawns each of its mobs whose time on it came, at
/// the mob's spawner turned with the object; between gathers it holds its place; it ends with
/// its object.
fn gather_clocks_due(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    now_ms: u64,
) {
    let mut kept = Vec::with_capacity(run.gather_clocks.len());
    for mut clock in std::mem::take(&mut run.gather_clocks) {
        if host.health(clock.object).is_none() {
            continue;
        }
        if host.being_gathered(clock.object) {
            clock.played_ms = clock
                .played_ms
                .saturating_add(now_ms.saturating_sub(clock.last_ms));
        }
        clock.last_ms = now_ms;
        let mobs = encounter
            .targets
            .get(clock.target)
            .and_then(|target| target.slices.get(clock.slice))
            .map(|slice| slice.gather_mobs.as_slice())
            .unwrap_or_default();
        while let Some(timed) = mobs
            .get(clock.next)
            .filter(|timed| seconds_to_ms(timed.delay_s) <= clock.played_ms)
        {
            clock.next += 1;
            let at = turned_point(timed.offset, clock.at, clock.yaw_deg);
            match host.spawn(&timed.mob, at, None) {
                Some(entity) => run.mobs.push(EncounterMob {
                    entity,
                    target: clock.target,
                    slice: clock.slice,
                    stage: clock.stage,
                    died_ms: None,
                    gone: false,
                    refill_at: None,
                    ends_ms: None,
                    of_object: true,
                    member: None,
                }),
                None => {
                    tracing::warn!(vitals = %timed.mob.vitals_id, "a gather spawn cannot spawn")
                }
            }
        }
        kept.push(clock);
    }
    run.gather_clocks = kept;
}

/// The comebacks of stage `stage`: each dead area spawner mob of the stage gets one, a time in
/// its spawner's respawn range after its death ([`nw_world::dungeon_scripts::AreaRefill`]);
/// those that are due come back at their points.
///
/// The mobs of one spawn that share a point ([`shares_refill_point`]: the mobs of a nested
/// slice its area spawner spawns there) come back together, once all of them are dead: their
/// bodies' time ([`GROUP_REFILL_BODIES_MS`]) and then the respawn time runs. Observed (Valoth's
/// swarmer portals,
/// `damned_cultist_chaplain_spawn_minionspawn`, respawn 3 to 8 s, two swarmers per portal): no
/// swarmer came back alone in the retail fights (`own/Valoth Retail Fight`: the first portal's
/// swarmers died 58.394 s and 61.009 s and none came back by Valoth's death at 77.876 s;
/// `12-9_demonstorm2`: 566.711 s and 567.800 s, none by 579.728 s); the first portal opened
/// again at 76.459 s, 15.45 s after its last swarmer's death. Inferred: the wait from the last
/// death (bodies, then the respawn time: 10 to 15 s); the retail portal opened 0.45 s later than
/// that range. Each swarmer comes 1.5 s and 2.8 s after its portal ([`mob_comes`]).
fn refill_due(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    stage: usize,
    now_ms: u64,
) {
    for index in 0..run.mobs.len() {
        let mob = &run.mobs[index];
        let (Some(died_ms), Some(at)) = (mob.died_ms, mob.refill_at) else {
            continue;
        };
        if mob.stage != stage {
            continue;
        }
        let (target, slice) = (mob.target, mob.slice);
        let Some(refill) = encounter
            .targets
            .get(target)
            .and_then(|target| target.slices.get(slice))
            .and_then(|slice| slice.refill.as_ref())
        else {
            continue;
        };
        let group: Vec<usize> = (0..run.mobs.len())
            .filter(|other| shares_refill_point(&run.mobs[*other], &run.mobs[index]))
            .collect();
        let own = (target, slice, stage);
        let comes = run.timed.iter().any(|timed| {
            (timed.target, timed.slice, timed.stage) == own && timed.refill_at == Some(at)
        });
        if comes || group.iter().any(|other| run.mobs[*other].died_ms.is_none()) {
            continue;
        }
        let last_death_ms = group
            .iter()
            .filter_map(|other| run.mobs[*other].died_ms)
            .max()
            .unwrap_or(died_ms);
        let bodies_ms = if group.len() > ONE as usize {
            GROUP_REFILL_BODIES_MS
        } else {
            0
        };
        let [shortest, longest] = refill.respawn_s.map(seconds_to_ms);
        let spread = u32::try_from(longest.saturating_sub(shortest)).unwrap_or(u32::MAX);
        let wait_ms = shortest + u64::from(host.pick(spread.saturating_add(ONE)));
        for other in group {
            run.mobs[other].refill_at = None;
            run.refills.push(Refill {
                due_ms: last_death_ms.saturating_add(bodies_ms + wait_ms),
                target,
                slice,
                stage,
                at,
            });
        }
    }
    let (due, later): (Vec<Refill>, Vec<Refill>) = std::mem::take(&mut run.refills)
        .into_iter()
        .partition(|refill| refill.stage == stage && refill.due_ms <= now_ms);
    run.refills = later;
    let difficulty = encounter.difficulty;
    // The points whose nested objects came back in this tick: one for the mobs of one point.
    // Each with the number of its mobs that came back.
    let mut points_back = Vec::new();
    for refill in due {
        let Some(target) = encounter.targets.get(refill.target) else {
            continue;
        };
        if let Some(hazard) = target
            .slices
            .get(refill.slice)
            .and_then(|slice| slice.hazard.as_ref())
        {
            let place = (refill.target, refill.slice, refill.stage);
            spawn_hazard(
                run,
                host,
                hazard,
                place,
                (refill.at, encounter.yaw_deg, now_ms),
            );
            continue;
        }
        let Some((slice, mob)) = target
            .slices
            .get(refill.slice)
            .and_then(|slice| Some((slice, spawner_mob(encounter, slice, difficulty)?)))
        else {
            continue;
        };
        let point = (refill.target, refill.slice, refill.at);
        let index = match points_back.iter_mut().find(|(back, _)| *back == point) {
            Some((_, came)) => {
                *came += 1;
                *came
            }
            None => {
                points_back.push((point, 0_usize));
                spawn_nested_objects(host, slice, refill.at, refill_yaw(encounter, &refill));
                0
            }
        };
        let mob = alias_rolled(host, slice, mob, difficulty);
        let place = (refill.target, refill.slice, refill.stage);
        mob_comes(
            run,
            host,
            mob,
            place,
            (refill.at, Some(refill.at)),
            target,
            (index, None, now_ms),
        );
    }
}

/// The turn of spawn `spawn` at its location `location`: the encounter's yaw and the location's
/// turn ([`Spawn::turns_deg`]).
fn spawn_yaw(encounter: &Encounter, spawn: &Spawn, location: Option<usize>) -> f32 {
    encounter.yaw_deg
        + location
            .and_then(|location| spawn.turns_deg.get(location))
            .copied()
            .unwrap_or_default()
}

/// The turn of the spawn of `refill`'s stage and target whose location is the refill's point;
/// the encounter's yaw when no location is that point (a point of an area spawner's own list).
fn refill_yaw(encounter: &Encounter, refill: &Refill) -> f32 {
    encounter
        .stages
        .get(refill.stage)
        .and_then(|stage| {
            stage
                .spawns
                .iter()
                .filter(|spawn| spawn.target == refill.target)
                .find_map(|spawn| {
                    let location = spawn
                        .locations
                        .iter()
                        .position(|location| *location == refill.at)?;
                    Some(spawn_yaw(encounter, spawn, Some(location)))
                })
        })
        .unwrap_or(encounter.yaw_deg)
}

/// A part of a nested encounter slice that is no mob: it comes with each spawn of the spawner
/// slice that spawns the nested slice ([`TargetSlice::spawned_slices`]), as a start object of
/// its own at the spawn's place and turn.
struct NestedObject {
    /// The nested encounter slice.
    nested: &'static str,
    /// The start object slice.
    object: &'static str,
}

/// The nested objects. Observed (own capture of the Windsward Demon Storm quests, 2026-11-30):
/// each spawn of the storm priest's `damned_cultist_chaplain_spawn_minionspawn` (its card at
/// 574.946, 589.948 and 599.947 s) brought its nested `damned_cultist_chaplain_minionspawn`
/// (575.181 s) and with it the card of the swarmer portal `damned_cultist_chaplain_portal` at the
/// same place and turn (575.247, 590.148, 600.246 s); the refill of the first portal's swarmers
/// brought the nested slice and the portal again (608.678 and 608.713 s). Inferred: the portal
/// comes with the swarmers' spawn (retail: 0.2 to 0.3 s after the spawner's card); it is no mob
/// of the encounter, and its own script ends it (`encounter_roots::object_scripts`).
const NESTED_OBJECTS: [NestedObject; 1] = [NestedObject {
    nested: "slices/encounters/msq/damned_cultist_chaplain_minionspawn.dynamicslice",
    object: "slices/encounters/msq/damned_cultist_chaplain_portal.dynamicslice",
}];

/// Spawns the nested objects ([`NESTED_OBJECTS`]) of a spawn of spawner slice `slice` at `at`,
/// turned `yaw_deg`.
fn spawn_nested_objects(
    host: &mut impl ScriptHost,
    slice: &TargetSlice,
    at: [f32; 3],
    yaw_deg: f32,
) {
    for nested in NESTED_OBJECTS.iter().filter(|nested| {
        slice
            .spawned_slices
            .iter()
            .any(|path| path == nested.nested)
    }) {
        if host
            .spawn_object((nested.object, None), at, yaw_deg)
            .is_none()
        {
            tracing::debug!(
                slice = nested.object,
                "a nested object that is no start object"
            );
        }
    }
}

/// Whether encounter mobs `mob` and `other` wait for their comeback at the same point of the
/// same spawner slice of the same stage ([`EncounterMob::refill_at`]).
fn shares_refill_point(mob: &EncounterMob, other: &EncounterMob) -> bool {
    mob.refill_at.is_some()
        && mob.refill_at == other.refill_at
        && (mob.target, mob.slice, mob.stage) == (other.target, other.slice, other.stage)
}

/// Whole milliseconds of `seconds` (0 for a negative time).
pub(super) fn seconds_to_ms(seconds: f32) -> u64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a respawn time of seconds"
    )]
    let ms = (f64::from(seconds.max(0.0)) * MS_PER_S_F64).round() as u64;
    ms
}

/// Whether every objective of `encounter` can be met at its difficulty: each target a stage
/// objective tracks, and each spawn under a stage that counts its own spawns, has a slice of the
/// difficulty that spawns a mob or a start object (`is_object`).
fn completable(encounter: &Encounter, is_object: &impl Fn(&str) -> bool) -> bool {
    let difficulty = encounter.difficulty;
    let spawnable = |target: usize| {
        encounter.targets.get(target).is_some_and(|target| {
            target
                .slices
                .iter()
                .filter(|slice| of_difficulty(target, slice, difficulty))
                .any(|slice| {
                    mob_at(slice, difficulty).is_some()
                        || slice.randomizer.is_some()
                        || is_object(&slice.path)
                })
        })
    };
    encounter.stages.iter().enumerate().all(|(index, stage)| {
        stage
            .objectives
            .iter()
            .all(|objective| match objective.kind {
                ObjectiveSpec::SliceDestroyed {
                    target: Some(target),
                    ..
                } => spawnable(target),
                ObjectiveSpec::SliceDestroyed { target: None, .. } => encounter
                    .stages
                    .iter()
                    .enumerate()
                    .filter(|(under, _)| is_under(encounter, *under, index))
                    .flat_map(|(_, stage)| &stage.spawns)
                    .all(|spawn| spawnable(spawn.target)),
                _ => true,
            })
    })
}

/// Whether `slice` of `target` spawns at `difficulty`: the target holds no slice of one
/// difficulty, or the encounter has none, or the slice is of it; for a target of no mob (a
/// hazard), the slice of the highest difficulty of the target's slices not above it (module
/// text).
fn of_difficulty(target: &Target, slice: &TargetSlice, difficulty: Option<u32>) -> bool {
    let by_difficulty = target.slices.iter().any(|slice| slice.difficulty.is_some());
    let of_mobs = target.slices.iter().any(|slice| slice.mob.is_some());
    match difficulty {
        Some(difficulty) if by_difficulty && of_mobs => slice.difficulty == Some(difficulty),
        Some(difficulty) if by_difficulty => {
            let nearest = target
                .slices
                .iter()
                .filter_map(|slice| slice.difficulty)
                .filter(|of| *of <= difficulty)
                .max();
            nearest.is_some() && slice.difficulty == nearest
        }
        _ => true,
    }
}

/// The mob one spawned mob of `slice` is: one of its spawner alias's mobs rolled by weight
/// ([`nw_world::dungeon_scripts::TargetSlice::alias_mobs`]), else `mob` (also for a slice with
/// a mob of its own at `difficulty`).
fn alias_rolled<'a>(
    host: &mut impl ScriptHost,
    slice: &'a TargetSlice,
    mob: &'a TargetMob,
    difficulty: Option<u32>,
) -> &'a TargetMob {
    let own_difficulty =
        difficulty.is_some_and(|difficulty| slice.difficulty_mobs.contains_key(&difficulty));
    if own_difficulty {
        return mob;
    }
    weighted(
        |total| host.pick(total),
        &slice.alias_mobs,
        |entry| entry.percent.max(ONE),
    )
    .map_or(mob, |entry| &entry.mob)
}

/// The mob `slice` spawns at `difficulty`: its nested slices' mob of that difficulty, else its
/// own.
fn mob_at(slice: &TargetSlice, difficulty: Option<u32>) -> Option<&TargetMob> {
    difficulty
        .and_then(|difficulty| slice.difficulty_mobs.get(&difficulty))
        .or(slice.mob.as_ref())
}

/// The mob a spawn of `slice` of `encounter` makes at `difficulty` ([`mob_at`]). A point spawner
/// whose own mob names no vitals row spawns the creature of the slice it spawns
/// ([`TargetSlice::spawned_slices`]): the mob of the encounter's target slice of that path.
/// Observed (content bundle 25810808, `TrialBrimstoneSandworm`): the stage spawns
/// `pointspawner_1wp_angryearth_sandworm_00`, whose mob has an empty `vitals_id` and which
/// spawns `slices/characters/sandworm.dynamicslice`; the encounter's alias target has that
/// slice with `Sandworm`, level 75, and the stage's objective tracks it. Bug before: the spawn
/// of the empty row failed, the trial had no Sandworm of its own and never ended (bots,
/// game VM 2026-11-29 09:05Z to 09:25Z).
fn spawner_mob<'a>(
    encounter: &'a Encounter,
    slice: &'a TargetSlice,
    difficulty: Option<u32>,
) -> Option<&'a TargetMob> {
    let own = mob_at(slice, difficulty)?;
    if !own.vitals_id.is_empty() {
        return Some(own);
    }
    let spawned = encounter
        .targets
        .iter()
        .flat_map(|target| &target.slices)
        .filter(|other| slice.spawned_slices.contains(&other.path))
        .find_map(|other| mob_at(other, difficulty).filter(|mob| !mob.vitals_id.is_empty()));
    Some(spawned.unwrap_or(own))
}

/// Whether encounter mob `mob` is one of target `target`: its slice, a slice its spawner slice
/// spawns ([`TargetSlice::spawned_slices`]) or its vitals row is one of the target's.
fn is_of(encounter: &Encounter, mob: &EncounterMob, target: usize) -> bool {
    !mob.of_object && comes_from(encounter, (mob.target, mob.slice, mob.member), target)
}

/// Whether a mob of slice `slice` of target `of`, its spawner `member` of a slice of mixed mobs, is
/// one of target `target` ([`is_of`]).
fn comes_from(
    encounter: &Encounter,
    (of, slice, member): (usize, usize, Option<usize>),
    target: usize,
) -> bool {
    let Some(own) = encounter
        .targets
        .get(of)
        .and_then(|own| own.slices.get(slice))
    else {
        return false;
    };
    if let Some(member) = member.and_then(|index| own.members.get(index)) {
        // A member of a spawner slice of mixed mobs is its spawner slice's, its own creature
        // slice's and its own row's mob: the cave summoner ends the wave that tracks it.
        return encounter.targets.get(target).is_some_and(|wanted| {
            wanted.slices.iter().any(|slice| {
                slice.path == own.path
                    || member.slices.contains(&slice.path)
                    || slice.mob.as_ref().is_some_and(|wanted| {
                        wanted.vitals_id.eq_ignore_ascii_case(&member.mob.vitals_id)
                    })
            })
        });
    }
    encounter.targets.get(target).is_some_and(|wanted| {
        wanted.slices.iter().any(|slice| {
            slice.path == own.path
                || own.spawned_slices.contains(&slice.path)
                || slice
                    .mob
                    .as_ref()
                    .zip(own.mob.as_ref())
                    .is_some_and(|(a, b)| a.vitals_id.eq_ignore_ascii_case(&b.vitals_id))
        })
    })
}

/// Whether stage `stage` is `ancestor` or under it.
fn is_under(encounter: &Encounter, stage: usize, ancestor: usize) -> bool {
    stage == ancestor
        || encounter.stages.get(ancestor).is_some_and(|def| {
            def.children
                .iter()
                .any(|child| is_under(encounter, stage, *child))
        })
}

/// The mobs an objective of stage `stage` tracks: those of `target` (Inferred: when no mob
/// of the encounter is of it, the target is a creature the stage's spawner slices pick by
/// their own alias, so the stage's own mobs), or the stage's own mobs without a target.
fn tracked<'a>(
    encounter: &'a Encounter,
    run: &'a EncounterRun,
    stage: usize,
    target: Option<usize>,
) -> Vec<&'a EncounterMob> {
    let own: Vec<&EncounterMob> = run
        .mobs
        .iter()
        .filter(|mob| is_under(encounter, mob.stage, stage))
        .collect();
    match target {
        Some(target) => {
            let of_target: Vec<&EncounterMob> = run
                .mobs
                .iter()
                .filter(|mob| is_of(encounter, mob, target))
                .collect();
            if of_target.is_empty() { own } else { of_target }
        }
        None => own,
    }
}

/// Whether encounter mob `mob` is a spawn of `target` (by its slice's path), or of stage
/// `stage` when the objective names no target, whose own spawner spawns a slice
/// ([`TargetSlice::spawned_slices`]).
fn spawns_for(
    encounter: &Encounter,
    mob: &EncounterMob,
    stage: usize,
    target: Option<usize>,
) -> bool {
    let Some(own) = encounter
        .targets
        .get(mob.target)
        .and_then(|own| own.slices.get(mob.slice))
    else {
        return false;
    };
    if mob.of_object {
        return false;
    }
    let same_slice = |target: usize| {
        encounter
            .targets
            .get(target)
            .is_some_and(|wanted| wanted.slices.iter().any(|slice| slice.path == own.path))
    };
    // A creature slice that the target names and the stage spawns itself, with no spawner in
    // it, is its own spawn. Observed: `QuestAdiana`'s `00 - Setup` (SliceSpawned of target 0,
    // `ai_fl_adiana_archer`) ended at 264.542 s, 12 ms after Adiana's card (264.530 s,
    // `09a_m15_fightartemis`).
    if own.spawned_slices.is_empty() {
        return own.mob.is_some() && target.is_some_and(same_slice);
    }
    match target {
        Some(target) => same_slice(target),
        None => is_under(encounter, mob.stage, stage),
    }
}

/// The count a counting objective of stage `stage` reached since `started_ms`: the deaths of
/// its tracked mobs (SliceDestroyed), or the slices the spawners of its tracked spawns made
/// (SliceSpawned); `None` for an objective that does not count.
///
/// A spawn whose slice has no mob is a start object: its spawner spawns its slice when a
/// player's gather of it ends (Observed: the stronghold siren's cannonball gatherables, see
/// [`ObjectiveSpec::SliceSpawned`]). A spawn of a spawner slice with a mob is the mob its
/// spawner made: it counts when a stage under the objective's stage spawned it (Inferred: the
/// setup stages that track the boss slice they spawn, `Wave_00 - Setup` of overseerzane, count
/// their own spawn; no capture shows the moment).
fn objective_count(
    encounter: &Encounter,
    run: &EncounterRun,
    stage: usize,
    kind: &ObjectiveSpec,
    started_ms: u64,
) -> Option<u32> {
    let count = match kind {
        ObjectiveSpec::SliceDestroyed { target, .. } => {
            let triggers = run
                .area_triggers
                .iter()
                .filter(|trigger| {
                    Some(trigger.target) == *target
                        && trigger.fired_ms.is_some_and(|fired| fired >= started_ms)
                })
                .count();
            let brought = run
                .brought
                .iter()
                .filter(|(creature, killed_ms)| {
                    killed_ms.is_some_and(|killed| killed >= started_ms)
                        && target.is_some_and(|target| is_brought_of(encounter, creature, target))
                })
                .count();
            tracked(encounter, run, stage, *target)
                .into_iter()
                .filter(|mob| mob.died_ms.is_some_and(|died| died >= started_ms))
                .count()
                + triggers
                + brought
        }
        ObjectiveSpec::SliceSpawned { target, .. } => run
            .mobs
            .iter()
            .filter(|mob| spawns_for(encounter, mob, stage, *target))
            .filter(|mob| {
                let object = encounter
                    .targets
                    .get(mob.target)
                    .and_then(|own| own.slices.get(mob.slice))
                    .is_some_and(|own| mob_at(own, encounter.difficulty).is_none());
                if object {
                    mob.died_ms.is_some_and(|died| died >= started_ms)
                } else {
                    is_under(encounter, mob.stage, stage)
                }
            })
            .count(),
        _ => return None,
    };
    Some(u32::try_from(count).unwrap_or(u32::MAX))
}

fn objective_met(
    encounter: &Encounter,
    run: &EncounterRun,
    host: &impl ScriptHost,
    stage: usize,
    kind: &ObjectiveSpec,
    started_ms: u64,
) -> bool {
    match kind {
        ObjectiveSpec::SliceDestroyed { required, .. }
        | ObjectiveSpec::SliceSpawned { required, .. } => {
            objective_count(encounter, run, stage, kind, started_ms)
                .is_some_and(|count| count >= (*required).max(ONE))
        }
        ObjectiveSpec::BossPhase { target, phase } => {
            let candidates: Vec<&EncounterMob> = match target {
                Some(target) => tracked(encounter, run, stage, Some(*target)),
                None => run.mobs.iter().collect(),
            };
            // Inferred: the boss's death also ends its phases.
            candidates.into_iter().any(|mob| {
                mob.died_ms.is_some()
                    || host
                        .boss_phase(mob.entity)
                        .is_some_and(|reached| reached >= *phase)
            })
        }
        ObjectiveSpec::EncounterEvent { event } => run
            .events
            .iter()
            .any(|(sent, at)| *at >= started_ms && sent.eq_ignore_ascii_case(event)),
        ObjectiveSpec::EntityActiveState {
            entity,
            on_activated,
            on_deactivated,
        } => {
            let sent = |wanted: u32| {
                run.entity_events
                    .iter()
                    .any(|(to, event, at)| to == entity && *event == wanted && *at >= started_ms)
            };
            if *on_activated || *on_deactivated {
                (*on_activated && sent(EVENT_ACTIVATE))
                    || (*on_deactivated && sent(EVENT_DEACTIVATE))
                    || (run.open_world
                        && run.engaged
                        && encounter.arena.is_none()
                        && !changed_by_a_stage(encounter, *entity, *on_activated, *on_deactivated))
            } else {
                // Inferred: the entity is a timeline that the encounter's trigger area starts
                // when a player comes in; a player's arrival ends the stage only once its own
                // spawns are made (retail `quest_18018-The-Wolf-s-Den`: `_Wave 0 - Wait` ran
                // 19.4 s and spawned Asena 5 s in; live 2026-11-25 15:52Z the stage ended at
                // once and dropped her spawn, so the trial had no boss).
                sent(EVENT_TRIGGER) || (run.engaged && run.stages[stage].due.is_empty())
            }
        }
        // The player ended it, and does not play it now. All 12 cutscene objectives of build
        // 25810808 are in solo trials (`IsSoloTrial`, one player: `SOLO_CAPACITY`), so no
        // second player can still play it.
        ObjectiveSpec::CutsceneFinished { cutscene } => {
            let id = lowercase_crc32(cutscene);
            run.cutscenes_ended
                .iter()
                .any(|(ended, at)| *ended == id && *at >= started_ms)
                && !run.cutscenes_playing.contains(&id)
        }
        ObjectiveSpec::WaitForParent => false,
        ObjectiveSpec::TeamWipe => !run.fighters.is_empty() && !run.fighters_stand,
        ObjectiveSpec::InvasionWave => {
            let spawned_all = run.stages[stage].due.is_empty()
                && !run.refills.iter().any(|refill| refill.stage == stage)
                && !run
                    .timed
                    .iter()
                    .any(|timed| timed.stage == stage && timed.ends_ms.is_none())
                && !run
                    .picked
                    .iter()
                    .any(|picked| picked.stage == stage && picked.due_ms.is_some());
            let own: Vec<&EncounterMob> =
                run.mobs.iter().filter(|mob| mob.stage == stage).collect();
            spawned_all && !own.is_empty() && own.iter().all(|mob| mob.died_ms.is_some())
        }
    }
}

/// Whether an action of a stage of `encounter` activates (`activated`) or deactivates
/// (`deactivated`) its slice entity `entity`.
///
/// In build 25810808, 203 of the 207 open world stage objectives that wait for such a change
/// wait for an entity that no stage action changes: a trigger volume of the encounter's slice
/// (`Wave_00 - Setup - Wait for Enter Area`, `Trigger the Statue`) or an object the player uses
/// (the horn of `Enc_Defense_09A_M5_WaveEvent`: its `Start_Trigger_Event` entity goes off when
/// the horn is blown; a console). The content reads neither those volumes nor those objects.
/// **Inferred**: in the open world such an objective is met while a living player is in the
/// encounter's volume ([`objective_met`]). Not built: the trigger's own volume and the use of
/// the horn. Live 2026-11-25 14:24-14:28Z: `WorldEvent_09A_M5_WaveEvent` stood in
/// `Wave_00 - Wait for Players` with a player in it until that player left.
fn changed_by_a_stage(
    encounter: &Encounter,
    entity: u64,
    activated: bool,
    deactivated: bool,
) -> bool {
    encounter
        .stages
        .iter()
        .flat_map(|stage| stage.start_actions.iter().chain(&stage.end_actions))
        .any(|action| {
            matches!(action, StageAction::EntityEvent { entity: to, event, .. }
                if *to == entity
                    && ((activated && *event == EVENT_ACTIVATE)
                        || (deactivated && *event == EVENT_DEACTIVATE)))
        })
}

/// Runs `actions` of stage `stage`.
fn run_actions(
    encounter: &Encounter,
    run: &mut EncounterRun,
    host: &mut impl ScriptHost,
    actions: &[StageAction],
    stage: usize,
    now_ms: u64,
) {
    for action in actions {
        match action {
            StageAction::EntityEvent { entity, event, .. } => {
                // The event counts for the stage objectives that wait for it
                // (`EntityActiveStateChanged`), and the sim sends its effect on the entity of the
                // encounter slice it names on the encounter's root group
                // ([`super::encounter_roots::EncounterRoots::entity_event`]; dungeon gates note,
                // Observed). The gates and doors are no targets of these events: they are entities
                // of the level script ([`super::gates`]).
                run.entity_events.push((*entity, *event, now_ms));
            }
            StageAction::DestroySlice { target } => {
                run.timed.retain(|timed| {
                    let own = (timed.target, timed.slice, timed.member);
                    target.is_some_and(|target| !comes_from(encounter, own, target))
                });
                for index in 0..run.mobs.len() {
                    let matches =
                        target.is_none_or(|target| is_of(encounter, &run.mobs[index], target));
                    if matches && !run.mobs[index].gone {
                        host.remove(run.mobs[index].entity);
                        run.mobs[index].gone = true;
                    }
                }
            }
            // A child stage's `KillSpawns` takes its own spawns and those under it; a top
            // stage's takes every spawn of the encounter. Observed (a shared retail capture of
            // the Preiddeu Farms defence, record time 1781615888 s on): the `KillSpawns` at the
            // end of `SubWave 3`, a child of `Wave 01` (201.3 s), left the three supplies that
            // `Wave 01` spawned; at the end of the top stage `Wave 02 - Defeat Lost Brute` and
            // the start of the top stage `Wave 03 - Cleanup`, both with `KillSpawns` (Farmer
            // Sneed's death, 206.573 s), the supplies went to 0 (206.589 s). Inferred: the top
            // stage's action took them. In build 25810808 no later stage of the 1,219 top stages
            // with `KillSpawns` tracks a spawn of an earlier top stage.
            StageAction::KillSpawns => {
                let top = encounter.top_stages.contains(&stage);
                run.timed.retain(|timed| {
                    timed.ends_ms.is_some() || !(top || is_under(encounter, timed.stage, stage))
                });
                for index in 0..run.mobs.len() {
                    let mob = &run.mobs[index];
                    if !mob.gone
                        && mob.ends_ms.is_none()
                        && (top || is_under(encounter, mob.stage, stage))
                    {
                        host.remove(mob.entity);
                        run.mobs[index].gone = true;
                    }
                }
            }
            StageAction::Teleport { at, yaw_deg } => {
                let fighters: Vec<u64> = run.fighters.iter().copied().collect();
                host.teleport(&fighters, *at, *yaw_deg, now_ms);
            }
        }
    }
}

/// The sim as the host of its instance's script.
struct SimHost<'a> {
    world: &'a mut SimWorld,
    /// The mobs take the instance's mutation (an instance's script).
    mutated: bool,
}

impl ScriptHost for SimHost<'_> {
    fn spawn(
        &mut self,
        mob: &TargetMob,
        at: [f32; 3],
        waypoints: Option<&PatrolPath>,
    ) -> Option<u64> {
        let [x, y, z] = at;
        let ai =
            waypoints.map(|path| script_mob_ai(path, Position { x, y, z }, self.world.mobs.ai()));
        let category = Some(mob.category_id.as_str()).filter(|category| !category.is_empty());
        match self.world.spawn_held(
            &mob.vitals_id,
            category,
            mob.level,
            Point { x, y, z },
            ONE,
            ai.as_ref(),
        ) {
            Ok(entities) => {
                let entity = entities.first().copied()?;
                if let Some(buckets) = &mob.buckets {
                    self.world.mobs.set_gm_buckets(entity, buckets.clone());
                }
                if self.mutated {
                    self.world.mutate_mob(entity);
                }
                Some(entity)
            }
            Err(reason) => {
                tracing::warn!(vitals = %mob.vitals_id, %reason, "encounter spawn");
                None
            }
        }
    }

    fn engage(&mut self, mob: u64, in_volume: &dyn Fn(Position) -> bool) {
        let Some((at, _)) = self.world.mobs.places(mob) else {
            return;
        };
        let mut query = self.world.world.query::<(&Player, &Body, &Vitals)>();
        let nearest = query
            .iter(&self.world.world)
            .filter(|(_, body, vitals)| {
                !vitals.health.is_dead() && in_volume(body.motion.position())
            })
            .map(|(player, body, _)| (player.number, body.motion.position().distance(at)))
            .min_by(|(_, a), (_, b)| a.total_cmp(b));
        if let Some((number, _)) = nearest {
            let now_ms = self.world.last_now_ms;
            self.world.mobs.provoke(mob, number, now_ms);
        }
    }

    fn teleport(&mut self, fighters: &[u64], at: [f32; 3], yaw_deg: f32, now_ms: u64) {
        self.world.place_fighters(fighters, (at, yaw_deg), now_ms);
    }

    fn spawn_object(
        &mut self,
        (slice, asset): (&str, Option<[u8; GUID_LEN]>),
        at: [f32; 3],
        yaw_deg: f32,
    ) -> Option<u64> {
        // An encounter turret (the Isle of Night ballista) stands on the level turret holder.
        if let Some(number) = self.world.spawn_encounter_turret(slice, at, yaw_deg) {
            return Some(number);
        }
        if !self.world.encounter_objects.is_kind(slice)
            && let Some(look) = asset.and_then(|asset| self.world.content.mob_looks.object(asset))
        {
            self.world.encounter_objects.add_object_look(slice, look);
        }
        self.world.spawn_tree_object(slice, at, yaw_deg, None)
    }

    fn stands_as_object(&self, slice: &str) -> bool {
        self.world.encounter_objects.stands_as_object(slice)
    }

    fn is_encounter_object(&self, slice: &str) -> bool {
        self.world.encounter_objects.is_encounter(slice)
    }

    fn remove(&mut self, entity: u64) {
        if self.world.remove_encounter_turret(entity) {
            return;
        }
        if EncounterObjects::is_object(entity) {
            let now_ms = self.world.last_now_ms;
            self.world.encounter_objects.take_down(entity, now_ms);
        } else {
            self.world.mobs.dismiss(entity);
        }
    }

    fn defended_place(&self, entity: u64) -> Option<Position> {
        self.world.encounter_objects.defended_place(entity)
    }

    fn aim(&mut self, mob: u64, objectives: &[(u64, Position)]) {
        let Some((at, _)) = self.world.mobs.places(mob) else {
            return;
        };
        let nearest = objectives
            .iter()
            .min_by(|(_, a), (_, b)| a.distance(at).total_cmp(&b.distance(at)))
            .map(|(entity, place)| (*entity, ObjectivePlace::at(*place)));
        if let Some(mind) = self.world.mobs.tree_mut(mob) {
            mind.set_attack_objective(nearest);
        }
    }

    fn afflict(
        &mut self,
        (at, radius_m): ([f32; 3], f32),
        effects: &[String],
        source: u64,
        skip: &[u64],
    ) -> Vec<u64> {
        let server_ms = self.world.server_ms;
        let content = std::sync::Arc::clone(&self.world.content);
        let [x, y, z] = at;
        let mut given = Vec::new();
        for entity in self.world.players_within(Position { x, y, z }, radius_m) {
            let number = entity.to_bits();
            if skip.contains(&number) {
                continue;
            }
            let Some(mut player) = self.world.world.get_mut::<Player>(entity) else {
                continue;
            };
            for effect in effects {
                player.status_effects.add_by_id(
                    &content.status_effects,
                    effect,
                    HAZARD_EFFECT_POTENCY,
                    source,
                    server_ms,
                );
            }
            given.push(number);
        }
        given
    }

    fn end_effects(&mut self, players: &[u64], effects: &[String], source: u64) {
        let server_ms = self.world.server_ms;
        let content = std::sync::Arc::clone(&self.world.content);
        for number in players {
            let Some(mut player) = self
                .world
                .world
                .get_mut::<Player>(Entity::from_bits(*number))
            else {
                continue;
            };
            for effect in effects {
                player.status_effects.end(
                    &content.status_effects,
                    nw_formats::objectstream::lowercase_crc32(effect),
                    source,
                    server_ms,
                );
            }
        }
    }

    fn health(&self, entity: u64) -> Option<u32> {
        if EncounterObjects::is_object(entity) {
            return self
                .world
                .encounter_objects
                .stands(entity)
                .then_some(OBJECT_HEALTH);
        }
        // one at death's door is not dead yet
        let least = u32::from(self.world.mobs.at_door(entity));
        Some(self.world.mobs.health(entity)?.max(least))
    }

    fn brought_creatures(&self) -> Vec<BroughtCreature> {
        self.world.mobs.brought_creatures()
    }

    fn was_killed(&self, entity: u64) -> bool {
        self.world.mobs.was_killed(entity)
    }

    fn boss_phase(&self, entity: u64) -> Option<u32> {
        if let Some(phase) = self
            .world
            .boss_fight_phases
            .get(&entity)
            .or_else(|| self.world.boss_phases.get(&entity))
        {
            return Some(*phase);
        }
        let key = self.world.mobs.ai().data().key(BOSS_PHASE_KEY)?;
        let value = self
            .world
            .mobs
            .tree(entity)?
            .brain()
            .fact(key)?
            .as_number()?;
        // A phase is a small whole number.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a phase"
        )]
        Some(value.max(0.0) as u32)
    }

    fn being_gathered(&self, entity: u64) -> bool {
        self.world
            .open_gathers
            .iter()
            .any(|gather| gather.object() == Some(entity))
    }

    fn pick(&mut self, below: u32) -> u32 {
        self.world.dice.below(below.max(ONE))
    }

    fn open_slice_areas(&mut self, slice: &str, at: [f32; 3], yaw_deg: f32) -> Option<u64> {
        self.world.open_slice_areas(slice, at, yaw_deg)
    }

    fn close_slice_areas(&mut self, handle: u64) {
        self.world.close_slice_areas(handle);
    }
}

impl SimWorld {
    /// The encounters part of the tick at `now_ms`: the script of the running instance starts
    /// with it and ends with it; its encounters run; an ended one opens its loot containers,
    /// and the last one completes the instance.
    pub(super) fn tick_dungeon_script(&mut self, now_ms: u64) {
        let mut events = self.mobs.take_encounter_events();
        // The scripted bosses' events ([`super::boss_scripts`]).
        events.extend(self.boss_fights.take_events());
        // The intro ends of the expedition bosses ([`super::linked_bosses`]).
        events.extend(self.linked_bosses.take_events());
        events.extend(self.palatine_fights.take_events());
        events.extend(self.relic_fights.take_events());
        self.show_bars_of_intro_ends(&events);
        if !self.instance_sim {
            self.tick_world_events(events, now_ms);
            return;
        }
        let running = self
            .instance_run
            .as_ref()
            .map(|run| (run.id(), run.game_mode().to_owned()));
        let daily = running
            .as_ref()
            .is_some_and(|(_, game_mode)| self.daily_trial_player(game_mode));
        let wanted = running.as_ref().map(|(instance, _)| (*instance, daily));
        if self.dungeon_started != wanted {
            if let Some(old) = self.dungeon_run.take() {
                let mobs: Vec<u64> = old.mobs().collect();
                self.remove_gm(&mobs);
            }
            let salt = running
                .as_ref()
                .map_or(0, |(instance, _)| instance.as_u64_pair().0);
            self.start_gates(running.as_ref().map(|(_, mode)| mode.as_str()), salt);
            self.fresh_instance_nodes(running.as_ref().map(|(instance, _)| *instance));
            // The script's start objects (the talisman piles of `QuestLiang`) are slices of the
            // start objects table; a catacombs run builds its own ([`super::catacombs`]), and an
            // instance sim runs no open world encounters that hold one.
            if running.is_some() && self.catacomb_run().is_none() && self.world_events.is_none() {
                self.encounter_objects = self.open_world_objects();
            }
            self.dungeon_run = running.and_then(|(instance, game_mode)| {
                // A catacombs run's script is made from its layout ([`super::catacombs`]).
                let script = match self.catacomb_run() {
                    Some(catacomb) => catacomb.script().clone(),
                    None => {
                        let Some(script) = self.content.dungeon_scripts.game_mode(&game_mode)
                        else {
                            tracing::warn!(%instance, game_mode = %game_mode, "no dungeon script");
                            return None;
                        };
                        script.clone()
                    }
                };
                tracing::info!(
                    %instance,
                    game_mode = %game_mode,
                    encounters = script.encounters.len(),
                    chests = script.chests.len(),
                    "dungeon script"
                );
                let mut run = DungeonRun::of_trial(instance, script, daily);
                if self.has_level_script() {
                    run.wait_for_script();
                } else if self.has_area_fights() {
                    run.reset_by_script();
                }
                Some(run)
            });
            self.encounter_roots = self.dungeon_run.as_ref().map_or_else(
                super::encounter_roots::EncounterRoots::default,
                |run| {
                    super::encounter_roots::EncounterRoots::build(
                        &self.content.encounter_roots,
                        &run.script.encounters,
                    )
                },
            );
        }
        self.dungeon_started = wanted;
        let Some(mut run) = self.dungeon_run.take() else {
            return;
        };
        let mut view = ScriptView {
            events,
            ..ScriptView::default()
        };
        self.see_players(&mut view);
        self.note_event_players(&mut run, now_ms);
        // A catacombs run holds its extractions until they open ([`super::catacombs`]).
        let owned = self
            .catacomb_run()
            .map(super::catacombs::CatacombRun::owned_encounters)
            .unwrap_or_default();
        let host = &mut SimHost {
            world: self,
            mutated: true,
        };
        let outcomes = run.tick(host, &view, &owned, now_ms);
        let owned = vec![true; run.script.encounters.len()];
        self.show_encounters(&mut run, &owned, now_ms);
        self.tick_gates(&mut run, now_ms);
        // A level script can win its run before every encounter is done
        // ([`SimWorld::expedition_reached_end`]).
        if !run.completed && self.expedition_reached_end() {
            run.completed = true;
            self.instance_run_ended(&run, "the level script won it", now_ms);
        }
        for outcome in outcomes {
            match outcome {
                ScriptOutcome::EncounterDone(index) => {
                    self.catacomb_encounter_done(index);
                    if let Some((at, radius_m, event)) = run.success_event_of(index) {
                        let event = event.to_owned();
                        self.encounter_succeeded(position(at), radius_m, &[], &event, now_ms);
                    }
                    let chests: Vec<(String, [f32; 3])> = run
                        .chests_of(index)
                        .map(|(table, at)| (table.to_owned(), at))
                        .collect();
                    tracing::info!(
                        encounter = %run.script.encounters[index].name,
                        chests = chests.len(),
                        "encounter done"
                    );
                    for (table, _) in chests {
                        self.open_dungeon_chest(&table, now_ms);
                    }
                }
                // A catacombs run ends by its extraction, not by its encounters.
                ScriptOutcome::Completed if self.catacomb_run().is_some() => {}
                ScriptOutcome::Completed => {
                    self.instance_run_ended(&run, "every encounter done", now_ms);
                }
            }
        }
        self.dungeon_run = Some(run);
    }

    /// The instance's run ended for `why`: a mutated run's rewards, the expedition's end time
    /// and score, every player's finish of the game mode (`TaskCompleteDungeon`) and a soul
    /// trial's daily end ([`super::soul_trials`]).
    fn instance_run_ended(&mut self, run: &DungeonRun, why: &str, now_ms: u64) {
        tracing::info!(instance = %run.instance, why, "instance run ended");
        if let Some(instance_run) = self.instance_run.as_mut() {
            instance_run.mark_run_ended();
        }
        self.complete_mutated_instance(now_ms);
        self.complete_expedition_run();
        self.game_mode_completed(now_ms);
        self.soul_trial_ended(now_ms);
    }

    /// The players in the volumes of `run`'s encounters at `now_ms`
    /// ([`DungeonRun::note_event_players`]): each new participant counts its encounter's added
    /// event for its quests (`TaskGameEvent`), as the success event does
    /// ([`Self::encounter_succeeded`]).
    fn note_event_players(&mut self, run: &mut DungeonRun, now_ms: u64) {
        let added = run.note_event_players(
            |at, radius_m| self.player_numbers_within(position(at), radius_m),
            now_ms,
        );
        for (number, event) in added {
            self.quest_event(number, Event::GameEvent(&event), now_ms);
        }
    }

    /// Whether a player in this sim plays game mode `game_mode`'s daily trial: it holds the
    /// mode's daily trial flag and not its done flag ([`daily_trial_flags`]).
    fn daily_trial_player(&mut self, game_mode: &str) -> bool {
        let (flag, done) = daily_trial_flags(game_mode);
        let rules = &self.achievement_rules;
        let mut query = self.world.query::<&Player>();
        query.iter(&self.world).any(|player| {
            player.flow.has_achievement(rules, &flag) && !player.flow.has_achievement(rules, &done)
        })
    }

    /// The places of the players, for a script's view.
    fn see_players(&mut self, view: &mut ScriptView) {
        view.cutscenes_ended = std::mem::take(&mut self.cutscenes_ended);
        let mut query = self.world.query::<(&Player, &Body, &Vitals)>();
        for (player, body, vitals) in query.iter(&self.world) {
            view.cutscenes_playing.extend(player.flow.cutscene());
            let at = body.motion.position();
            view.present = true;
            view.everyone.push(at);
            if vitals.downed() {
                view.downed.push(player.number);
            } else if vitals.health.is_dead() {
                view.dead.push(player.number);
            } else {
                view.living.push(at);
                view.numbered.push((player.number, at));
            }
        }
    }

    /// The open world's encounters at `now_ms`, with the encounter events `events` of the mobs'
    /// trees: the script of this sim's level, when the dungeon script file holds one.
    fn tick_world_events(&mut self, events: Vec<(u64, String)>, now_ms: u64) {
        if self.world_events.is_none() {
            let Some(script) = self
                .settings
                .world_events
                .then(|| self.content.dungeon_scripts.game_mode(OPEN_WORLD_LEVEL))
                .flatten()
                .cloned()
            else {
                return;
            };
            tracing::info!(
                encounters = script.encounters.len(),
                "open world encounters"
            );
            let rules = OpenWorldRules {
                near_m: self.combat.wake_radius_m,
                respawn_ms: self.combat.mob_respawn_ms,
            };
            self.encounter_roots = super::encounter_roots::EncounterRoots::build(
                &self.content.encounter_roots,
                &script.encounters,
            );
            tracing::info!(
                roots = self.encounter_roots.len(),
                "open world encounter roots"
            );
            self.encounter_objects = self.open_world_objects();
            let objects = &self.encounter_objects;
            let run = DungeonRun::of_open_world(script, rules, &|slice| objects.is_kind(slice));
            self.world_events = Some(run);
        }
        let Some(mut run) = self.world_events.take() else {
            return;
        };
        run.set_breach_levels(&|territory| self.territories.level(territory), &|slice| {
            self.encounter_objects.is_kind(slice)
        });
        let mut view = ScriptView {
            events,
            ..ScriptView::default()
        };
        self.see_players(&mut view);
        let owned = self.runs_here(&run, self.unix_now_ms());
        self.note_event_players(&mut run, now_ms);
        let host = &mut SimHost {
            world: self,
            mutated: false,
        };
        for outcome in run.tick(host, &view, &owned, now_ms) {
            if let ScriptOutcome::EncounterDone(index) = outcome {
                tracing::debug!(
                    encounter = %run.script.encounters[index].name,
                    "open world encounter done"
                );
                if let Some((at, radius_m, event)) = run.rewards_of(index) {
                    let event = event.to_owned();
                    self.reward_encounter(position(at), radius_m, &event, now_ms);
                }
                self.reward_fighters(&run, index, now_ms);
                if let Some((at, radius_m, event)) = run.success_event_of(index) {
                    let event = event.to_owned();
                    let took_part = run.took_part(index);
                    self.encounter_succeeded(position(at), radius_m, &took_part, &event, now_ms);
                }
                let encounter = &run.script.encounters[index];
                let at_end = self
                    .player_numbers_within(volume_middle(encounter), volume_radius_m(encounter));
                let took_part = run.took_part(index);
                run.note_win(index, at_end.into_iter().chain(took_part));
            }
        }
        self.show_encounters(&mut run, &owned, now_ms);
        self.show_event_goals(&run, now_ms);
        self.end_arena_fights(&mut run, now_ms);
        self.show_key_arenas(&run, now_ms);
        self.world_events = Some(run);
    }

    /// The start objects of the open world's encounters table.
    pub(super) fn open_world_objects(&self) -> EncounterObjects {
        EncounterObjects::build(&self.content.encounter_objects)
    }

    /// Which open world encounters of `run` this sim runs at `unix_ms`, by index: those of its
    /// own cells in their time of day (that of their slice, [`super::day_night::TimedPlaces`], and
    /// that of their spawner), in their schedule ([`super::schedule_gate`]) and with a throw of
    /// their spawner's luck that succeeds ([`throw_succeeds`]). An encounter out of its time or its
    /// schedule resets as one of another sim's cell does; one that runs keeps running.
    fn runs_here(&self, run: &DungeonRun, unix_ms: u64) -> Vec<bool> {
        let phase = self.day_phase();
        run.script
            .encounters
            .iter()
            .zip(&run.encounters)
            .zip(0_u64..)
            .map(|((encounter, state), index)| {
                let [x, y, z] = encounter.position;
                let running = state.status != EncounterStatus::Idle;
                self.owns(Point { x, y, z })
                    && self
                        .content
                        .time_of_day
                        .slice_holds(&encounter.slice, phase, running)
                    && holds(encounter.time_of_day.as_ref(), phase, running)
                    && (running
                        || (self.schedule_allows(encounter.schedule.as_ref(), unix_ms)
                            && encounter
                                .luck
                                .is_none_or(|luck| throw_succeeds(luck, index, unix_ms))))
            })
            .collect()
    }

    /// The encounter roots after a step of `run` at `now_ms`: each root shows its encounter's
    /// statuses when this sim owns it (`owned`, by encounter), and the stages' entity events go
    /// out on it.
    fn show_encounters(&mut self, run: &mut DungeonRun, owned: &[bool], now_ms: u64) {
        let clock = (self.server_ms_at, self.server_ms);
        for (index, owned) in owned.iter().enumerate() {
            if let Some((manager, stages)) = run.client_status(index) {
                let shown = *owned && run.chosen(index) && run.stands(index);
                match self.encounter_roots.set(index, shown, manager, &stages) {
                    RootStep::Came => {
                        self.add_root_tags(index);
                        self.stand_marks(index, &run.script.encounters[index].marks);
                        self.start_stages(index, now_ms);
                    }
                    RootStep::Anew => self.start_stages(index, now_ms),
                    RootStep::Same if !shown => self.take_marks(index),
                    RootStep::Same => {}
                }
                if let Some(difficulty) = run.script.encounters[index].difficulty {
                    self.encounter_roots.set_difficulty(index, difficulty);
                }
                self.encounter_roots
                    .set_objective(index, |tasks| run.objective_phase(index, tasks, clock));
            }
        }
        for (index, entity, event) in run.take_entity_events() {
            let Some(encounter) = run.script.encounters.get(index) else {
                continue;
            };
            let components = self
                .content
                .dungeon_gates
                .slice_entities(&encounter.slice)
                .iter()
                .find(|known| known.entity == entity)
                .map_or(&[][..], |known| known.components.as_slice());
            self.encounter_roots
                .entity_event(index, components, event, now_ms);
            self.stage_sends(index, entity, event, now_ms);
        }
        self.encounter_roots.tick(now_ms);
    }

    /// Lists in each player's journal the events of `run` whose ring they stand in: the client
    /// shows the goal of a listed event.
    fn show_event_goals(&mut self, run: &DungeonRun, now_ms: u64) {
        let rings: Vec<(Position, f32, u64)> = self
            .encounter_roots
            .goal_ids()
            .filter_map(|(index, id)| {
                let encounter = run.script.encounters.get(index)?;
                Some((volume_middle(encounter), volume_radius_m(encounter), id))
            })
            .collect();
        let mut players = self.world.query::<(&mut Player, &Body)>();
        for (mut player, body) in players.iter_mut(&mut self.world) {
            let at = body.motion.position();
            let inside: Vec<u64> = rings
                .iter()
                .filter(|(middle, radius_m, _)| at.horizontal_distance(*middle) <= *radius_m)
                .map(|(.., id)| *id)
                .collect();
            if let Some(quest) = player.quest.as_mut() {
                quest.sense_pois(&inside, now_ms);
            } else if !inside.is_empty() {
                Self::journal_of(&mut player).sense_pois(&inside, now_ms);
            }
        }
    }

    /// Each player within `radius_m` of `at`, and each player of `took_part`, gets the
    /// encounter's success event `event` ([`Self::give_encounter_reward`]): the step
    /// `04A_Side02_02_01a_Task_Encounter_01` waits for `04A_Side02_02_Encounter_01_Success`, the
    /// success event of its encounter's slice. Retail logs a success event that pays as a game
    /// event of the player (`17_MSQ_UpyrArchive_GlobalSuccess`, capture NH-MSQ-9).
    ///
    /// Bug, game VM 2026-11-28 (`1602_0401_headofsnake`): a player used the banner, killed its
    /// wave and stood outside the 30 m volume when the event ended 3 s after the last kill. The
    /// event went to nobody, the banner was closed to the player and the quest could not end.
    /// Inferred: a player who was in the volume while the event ran gets its success; what
    /// retail does for a player who left the volume is Unknown.
    fn encounter_succeeded(
        &mut self,
        at: Position,
        radius_m: f32,
        took_part: &[u64],
        event: &str,
        now_ms: u64,
    ) {
        let mut numbers = self.player_numbers_within(at, radius_m);
        numbers.extend(took_part);
        numbers.sort_unstable();
        numbers.dedup();
        for number in numbers {
            self.give_encounter_reward(number, event, now_ms);
        }
    }

    /// The numbers of the players within `radius_m` of `at`, horizontally, the dead too.
    fn player_numbers_within(&mut self, at: Position, radius_m: f32) -> Vec<u64> {
        let mut query = self.world.query::<(&Player, &Body)>();
        query
            .iter(&self.world)
            .filter(|(_, body)| body.motion.position().horizontal_distance(at) <= radius_m)
            .map(|(player, _)| player.number)
            .collect()
    }

    /// Each player within `radius_m` of `at` gets the game event `event` (a won breach's
    /// reward, see the module text).
    fn reward_encounter(&mut self, at: Position, radius_m: f32, event: &str, now_ms: u64) {
        for number in self.player_numbers_within(at, radius_m) {
            self.give_encounter_reward(number, event, now_ms);
        }
    }

    /// player `number` gets the encounter's game event `event` as retail gives it: its reward,
    /// progression, achievement and one game event log entry. an event whose row pays nothing
    /// (`Darkness_Any_GlobalSuccess`) only counts for the quests
    fn give_encounter_reward(&mut self, number: u64, event: &str, now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let grant = content.event_grants.get(event);
        let pays = content
            .rewards
            .reward_of(event)
            .is_some_and(|reward| *reward != Reward::default())
            || grant.is_some_and(|grant| {
                *grant
                    != EventGrant {
                        loot_limit: grant.loot_limit.clone(),
                        limit_reached: grant.limit_reached.clone(),
                        ..EventGrant::default()
                    }
            });
        if !pays {
            self.quest_event(number, Event::GameEvent(event), now_ms);
            return;
        }
        if let Some(limit) = grant.and_then(|grant| grant.loot_limit.as_deref())
            && self.limited_firings(number, limit, ONE_FIRING) == 0
        {
            if let Some(reached) = grant.and_then(|grant| grant.limit_reached.as_deref()) {
                self.fire_game_event(number, reached, now_ms);
            }
            self.quest_event(number, Event::GameEvent(event), now_ms);
            return;
        }
        let granted = self.fire_game_event(number, event, now_ms);
        self.grant_event_progression(number, event, now_ms);
        self.log_game_event(number, &granted);
    }

    /// Every player of the instance finished its game mode (`TaskCompleteDungeon`).
    fn game_mode_completed(&mut self, now_ms: u64) {
        let Some(mode) = self
            .instance_run
            .as_ref()
            .map(|run| run.game_mode().to_owned())
        else {
            return;
        };
        let numbers: Vec<u64> = {
            let mut query = self.world.query::<&Player>();
            query
                .iter(&self.world)
                .map(|player| player.number)
                .collect()
        };
        for number in numbers {
            self.quest_event(number, Event::GameModeCompleted(&mode), now_ms);
            self.update_quest_tracker(number);
        }
    }

    /// Every player of the instance gets the loot of loot table `table` (each its own roll, as
    /// an instanced loot container; needs live check: retail players open the container).
    fn open_dungeon_chest(&mut self, table: &str, now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let numbers: Vec<u64> = {
            let mut query = self.world.query::<&Player>();
            query
                .iter(&self.world)
                .map(|player| player.number)
                .collect()
        };
        for number in numbers {
            let reached = self.reached_loot_limits(number);
            let context = self.loot_context(number, None, &reached);
            let dice = &mut self.dice;
            let rolled = content
                .loot
                .roll(table, context, &mut |below| dice.below(below));
            let hints = rolled.gear_scores.clone();
            let loot = self.limit_loot(number, rolled);
            self.send_loot_limits(number, LimitsSent::Changed);
            let (items, rolls) = self.roll_drops(number, None, loot, &hints);
            self.give_drops(
                number,
                items.into_iter().zip(rolls).collect(),
                (nw_messages::items::SYNC_MOVED, ItemReason::Instance),
                now_ms,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use nw_world::dungeon_scripts::{LevelDifficulty, SpawnerMember, Target, TargetSlice};

    use super::*;

    const BOSS: usize = 0;
    const ADDS: usize = 1;
    const PLACE: [f32; 3] = [886.0, 906.0, 141.0];
    const RADIUS_M: f32 = 30.0;
    const INTRO_S: u32 = 20;
    const GRACE_S: u32 = 20;
    const BOSS_VITALS: &str = "Withered_Brute_Named_08";
    /// The name part of the test host's start object slices.
    const START_OBJECT: &str = "io_worldevent_";
    /// The part of a hazard object's slice path that the test host spawns as an object.
    const HAZARD_OBJECT: &str = "falling_debris";
    /// The start object of the Preiddeu Farms defence: its cart, a start object of the
    /// encounter objects table.
    const LAKESIDE_CART: &str = "io_preddieuencounter_lakeside_cart";
    /// The storm priest's swarmer portal, a nested object ([`NESTED_OBJECTS`]).
    const CHAPLAIN_PORTAL: &str = "damned_cultist_chaplain_portal";
    /// A mob slice that runs an encounter of its own ([`NestedEncounter`]).
    const NESTED_ENCOUNTER: &str = "corruptedpriest_monolith";
    /// The start object of `WorldEvent_Enc_99B_MSQ_YonasRetreat` (`The Gates of Great Cleave`).
    const YONAS_RETREAT_OBJECT: &str = "io_99b_msq_05_yonasretreatprox";
    const ADD_VITALS: &str = "Risen_DG_Windsward_00";
    const LEVEL: u32 = 25;
    const T0: u64 = 1_000;
    /// A clock pair ([`server_time_of`]) on which the sim time is the server time.
    const SIM_CLOCK_IS_SERVER_CLOCK: (u64, u64) = (0, 0);

    /// A test host: spawned mobs by entity with their health and phase.
    #[derive(Default)]
    struct Host {
        next: u64,
        /// The last slice area handle: apart from the entity numbers, which `kill` reads as the
        /// order of `spawned`.
        next_area: u64,
        health: HashMap<u64, u32>,
        phase: HashMap<u64, u32>,
        spawned: Vec<(String, [f32; 3])>,
        /// The yaw of each start object spawned, in order.
        object_yaws: Vec<f32>,
        removed: Vec<u64>,
        /// The rolls `pick` gives, in order; 0 once they are used up.
        rolls: std::collections::VecDeque<u32>,
        /// The living players and their places, for `afflict`.
        players: Vec<(u64, [f32; 3])>,
        /// Each player `afflict` gave effects to.
        afflicted: Vec<u64>,
        /// Each player whose effects `end_effects` ended.
        ended: Vec<u64>,
        /// The start objects a player gathers now.
        gathered: std::collections::HashSet<u64>,
        /// The slices that have effect areas ([`ScriptHost::open_slice_areas`]).
        area_slices: Vec<String>,
        /// The open slice areas: handle and slice.
        open_areas: Vec<(u64, String)>,
        /// Each mob `engage` gave a target, with that player.
        engaged: Vec<(u64, u64)>,
        /// The creatures the trees of the mobs brought out.
        brought: Vec<BroughtCreature>,
        /// The brought creatures that a player killed.
        killed: std::collections::HashSet<u64>,
    }

    impl ScriptHost for Host {
        fn spawn(
            &mut self,
            mob: &TargetMob,
            at: [f32; 3],
            _waypoints: Option<&PatrolPath>,
        ) -> Option<u64> {
            self.next += 1;
            self.health.insert(self.next, 100);
            self.spawned.push((mob.vitals_id.clone(), at));
            Some(self.next)
        }
        fn brought_creatures(&self) -> Vec<BroughtCreature> {
            let lives = |creature: &&BroughtCreature| {
                self.health
                    .get(&creature.entity)
                    .is_some_and(|health| *health > 0)
            };
            self.brought.iter().filter(lives).copied().collect()
        }
        fn was_killed(&self, entity: u64) -> bool {
            self.killed.contains(&entity)
        }
        fn spawn_object(
            &mut self,
            (slice, _): (&str, Option<[u8; GUID_LEN]>),
            at: [f32; 3],
            yaw_deg: f32,
        ) -> Option<u64> {
            let object = [
                START_OBJECT,
                HAZARD_OBJECT,
                LAKESIDE_CART,
                CHAPLAIN_PORTAL,
                YONAS_RETREAT_OBJECT,
                NESTED_ENCOUNTER,
            ]
            .iter()
            .any(|part| slice.contains(part));
            object.then(|| {
                self.next += 1;
                self.health.insert(self.next, OBJECT_HEALTH);
                self.spawned.push((slice.to_owned(), at));
                self.object_yaws.push(yaw_deg);
                self.next
            })
        }
        fn is_encounter_object(&self, slice: &str) -> bool {
            slice.contains(NESTED_ENCOUNTER)
        }
        fn remove(&mut self, entity: u64) {
            self.health.remove(&entity);
            self.removed.push(entity);
        }
        fn afflict(
            &mut self,
            (at, radius_m): ([f32; 3], f32),
            _effects: &[String],
            _source: u64,
            skip: &[u64],
        ) -> Vec<u64> {
            let given: Vec<u64> = self
                .players
                .iter()
                .filter(|(player, place)| {
                    !skip.contains(player) && (place[0] - at[0]).hypot(place[1] - at[1]) <= radius_m
                })
                .map(|(player, _)| *player)
                .collect();
            self.afflicted.extend(&given);
            given
        }
        fn end_effects(&mut self, players: &[u64], _effects: &[String], _source: u64) {
            self.ended.extend(players);
        }
        fn health(&self, entity: u64) -> Option<u32> {
            self.health.get(&entity).copied()
        }
        fn boss_phase(&self, entity: u64) -> Option<u32> {
            self.phase.get(&entity).copied()
        }
        fn being_gathered(&self, entity: u64) -> bool {
            self.gathered.contains(&entity)
        }
        fn pick(&mut self, _below: u32) -> u32 {
            self.rolls.pop_front().unwrap_or_default()
        }
        fn open_slice_areas(&mut self, slice: &str, _at: [f32; 3], _yaw_deg: f32) -> Option<u64> {
            self.area_slices
                .iter()
                .any(|known| known == slice)
                .then(|| {
                    self.next_area += 1;
                    self.open_areas.push((self.next_area, slice.to_owned()));
                    self.next_area
                })
        }
        fn close_slice_areas(&mut self, handle: u64) {
            self.open_areas.retain(|(open, _)| *open != handle);
        }

        fn engage(&mut self, mob: u64, in_volume: &dyn Fn(Position) -> bool) {
            if let Some((number, _)) = self.players.iter().find(|(_, at)| in_volume(position(*at)))
            {
                self.engaged.push((mob, *number));
            }
        }
    }

    impl Host {
        /// The slices whose areas stand now, in their opening order.
        fn open_area_slices(&self) -> Vec<&str> {
            self.open_areas
                .iter()
                .map(|(_, slice)| slice.as_str())
                .collect()
        }

        fn kill(&mut self, vitals: &str) {
            let entities: Vec<u64> = self
                .spawned
                .iter()
                .enumerate()
                .filter(|(_, (id, _))| id == vitals)
                .map(|(index, _)| u64::try_from(index).expect("index") + 1)
                .collect();
            for entity in entities {
                if let Some(health) = self.health.get_mut(&entity) {
                    *health = 0;
                }
            }
        }
    }

    fn target(vitals: &str) -> Target {
        Target {
            name: vitals.to_owned(),
            slices: vec![TargetSlice {
                path: format!("slices/{vitals}.dynamicslice"),
                mob: Some(TargetMob {
                    vitals_id: vitals.to_owned(),
                    category_id: String::new(),
                    level: LEVEL,
                    buckets: None,
                }),
                ..TargetSlice::default()
            }],
        }
    }

    fn objective(kind: ObjectiveSpec, time_limit_s: u32, succeed: bool) -> StageObjective {
        StageObjective {
            time_limit_s,
            succeed_on_timeout: succeed,
            failure: false,
            kind,
        }
    }

    /// The Amrine boss encounter's shape: a wave that spawns the boss and ends with its death,
    /// with optional children: wait for a player, a 20 s intro, the fight.
    fn boss_encounter() -> Encounter {
        let wave = Stage {
            name: "Wave_01".to_owned(),
            child_stages_optional: true,
            children: vec![1, 2, 3],
            spawns: vec![Spawn {
                target: BOSS,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(BOSS),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let wait = Stage {
            name: "Phase 0 Wait".to_owned(),
            objectives: vec![objective(
                ObjectiveSpec::EntityActiveState {
                    entity: 0xa8,
                    on_activated: false,
                    on_deactivated: false,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let intro = Stage {
            name: "Phase 1 Intro".to_owned(),
            objectives: vec![objective(
                ObjectiveSpec::EncounterEvent {
                    event: "Intro2_Complete".to_owned(),
                },
                INTRO_S,
                true,
            )],
            ..Stage::default()
        };
        let fight = Stage {
            name: "Phase 2 Fight".to_owned(),
            objectives: vec![objective(
                ObjectiveSpec::BossPhase {
                    target: None,
                    phase: 3,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        Encounter {
            name: "EncounterBoss".to_owned(),
            position: PLACE,
            auto_activate: true,
            grace_period_s: GRACE_S,
            detection_radius_m: Some(RADIUS_M),
            top_stages: vec![0],
            stages: vec![wave, wait, intro, fight],
            targets: vec![target(BOSS_VITALS), target(ADD_VITALS)],
            ..Encounter::default()
        }
    }

    /// `Enc_Quest_Empress_Zhou`: the empress brings 2 pedestals of each of two slices with one
    /// vitals row, and its stage `Phase_2` waits for 2 destroyed of each slice.
    #[test]
    fn destroyed_creatures_that_a_boss_brought_end_the_stage_that_waits_for_them() {
        const PEDESTAL_VITALS: &str = "Dynasty_Empress_Solo_Pedestal";
        const GUIDS: [u8; 2] = [0x57, 0xfd];
        const PHASE_2: usize = 1;
        const REQUIRED: u32 = 2;
        const BOSS_ENTITY: u64 = 90;
        const STARTED_MS: u64 = T0;

        let mut encounter = boss_encounter();
        for (number, guid) in GUIDS.into_iter().enumerate() {
            let mut pedestals = target(PEDESTAL_VITALS);
            pedestals.slices[0].path = format!("slices/pedestal_{number}.dynamicslice");
            pedestals.slices[0].guid = [guid; GUID_LEN];
            encounter.targets.push(pedestals);
        }
        let objectives = [2, 3].map(|target| ObjectiveSpec::SliceDestroyed {
            target: Some(target),
            required: REQUIRED,
        });
        let mut run = EncounterRun::default();
        run.mobs.push(EncounterMob {
            entity: BOSS_ENTITY,
            target: BOSS,
            slice: 0,
            stage: 0,
            died_ms: None,
            gone: false,
            refill_at: None,
            ends_ms: None,
            of_object: false,
            member: None,
        });
        let mut host = Host::default();
        for (entity, guid) in (1_u64..).zip([GUIDS[0], GUIDS[0], GUIDS[1], GUIDS[1]]) {
            host.health.insert(entity, 100);
            host.brought.push(BroughtCreature {
                owner: BOSS_ENTITY,
                entity,
                asset: [guid; GUID_LEN],
                vitals_id: lowercase_crc32(PEDESTAL_VITALS),
            });
        }
        host.health.insert(BOSS_ENTITY, 100);
        note_deaths(&mut run, &host, STARTED_MS);
        let counts = |run: &EncounterRun| {
            objectives
                .each_ref()
                .map(|kind| objective_count(&encounter, run, PHASE_2, kind, STARTED_MS))
        };
        assert_eq!(counts(&run), [Some(0); 2]);

        // one dies by the order of its caller, one is taken away
        host.health.insert(1, 0);
        host.health.remove(&2);
        note_deaths(&mut run, &host, STARTED_MS);
        assert_eq!(counts(&run), [Some(0); 2], "only a kill counts");
        assert_eq!(run.brought.len(), 2, "the two others");

        // she brings two again
        for entity in [5, 6] {
            host.health.insert(entity, 100);
            host.brought.push(BroughtCreature {
                entity,
                ..host.brought[0]
            });
        }
        note_deaths(&mut run, &host, STARTED_MS);
        let kill = |host: &mut Host, entity: u64| {
            host.health.insert(entity, 0);
            host.killed.insert(entity);
        };
        for entity in [5, 6] {
            kill(&mut host, entity);
        }
        note_deaths(&mut run, &host, STARTED_MS);
        note_deaths(&mut run, &host, STARTED_MS);
        assert_eq!(
            counts(&run),
            [Some(REQUIRED), Some(0)],
            "one slice's pedestals are not the other's"
        );

        for entity in [3, 4] {
            kill(&mut host, entity);
        }
        note_deaths(&mut run, &host, STARTED_MS);
        assert_eq!(counts(&run), [Some(REQUIRED); 2]);

        reset(&mut run, &mut host);
        note_deaths(&mut run, &host, STARTED_MS);
        assert!(run.brought.is_empty(), "the next try starts with none");
    }

    /// The level script of the encounter hears its wave and its mob once, and again when it starts
    /// the encounter over. It hears of a destroyed one only when it took it away.
    #[test]
    fn a_level_script_hears_the_waves_of_an_encounter_and_its_start_over() {
        use nw_formats::objectstream::lowercase_crc32;
        use nw_sim_core::slayer_script::levels::LevelEvent;

        use super::super::level_scripts::EncounterWatch;

        let mut encounter = boss_encounter();
        encounter.stages[0].user_wave = true;
        let name = lowercase_crc32(&encounter.name);
        let stage = lowercase_crc32(&encounter.stages[0].name);
        let over = starts_over(&encounter);
        let mut run = scripted(encounter);
        let mut watch = EncounterWatch::default();
        assert_eq!(watch.events(&run), [], "nobody is there yet");
        let mut host = Host::default();
        let near = view(&[PLACE]);
        let mut heard = Vec::new();
        for tick in 0..3 {
            run.tick(&mut host, &near, &[], T0 + tick);
            heard.extend(watch.events(&run));
        }
        let count = |event: LevelEvent| heard.iter().filter(|other| **other == event).count();
        assert_eq!(count(LevelEvent::BossSpawned(name)), 1);
        assert_eq!(
            count(LevelEvent::WaveStart {
                encounter: name,
                wave: 0
            }),
            1
        );
        assert_eq!(
            count(LevelEvent::StageStart {
                encounter: name,
                stage
            }),
            1
        );
        let mut later = Vec::new();
        run.follow_script(&[over], false);
        for tick in 0..3 {
            run.tick(&mut host, &near, &[], T0 + 10 + tick);
            later.extend(watch.events(&run));
        }
        let of =
            |heard: &[LevelEvent], event| heard.iter().filter(|other| **other == event).count();
        assert_eq!(of(&later, LevelEvent::BossSpawned(name)), 1, "{later:?}");
        assert_eq!(of(&later, LevelEvent::Destroyed(name)), 0, "{later:?}");
        run.follow_script(&[(0, LevelAction::Despawn(name))], false);
        let gone = [watch.events(&run), watch.events(&run)].concat();
        assert_eq!(of(&gone, LevelEvent::Destroyed(name)), 1, "{gone:?}");
    }

    /// `QuestMorgaine`: `EncounterBoss` and `EncounterBossDaily` name one slice; the run keeps
    /// the twin of its kind by the encounters' names.
    #[test]
    fn twins_by_name_of_one_slice_run_one_of_them() {
        const SLICE: &str = "slices/dunwood/soultrial/morgaine/enc_morgaine.dynamicslice";
        let named = |name: &str| Encounter {
            name: name.to_owned(),
            slice: SLICE.to_owned(),
            ..boss_encounter()
        };
        let both = script(vec![named("EncounterBoss"), named("EncounterBossDaily")]);
        let names = |daily: bool| -> Vec<String> {
            trial_variant(both.clone(), daily)
                .encounters
                .into_iter()
                .map(|encounter| encounter.name)
                .collect()
        };
        assert_eq!(names(false), ["EncounterBoss"]);
        assert_eq!(names(true), ["EncounterBossDaily"]);
    }

    #[test]
    fn a_solo_trial_runs_the_quest_or_the_daily_twin_of_an_encounter_never_both() {
        const QUEST: &str = "slices/dungeon/liang/enc_quest_boss.dynamicslice";
        const DAILY: &str = "slices/dungeon/liang/enc_quest_boss_daily.dynamicslice";
        const LONE: &str = "slices/dungeon/liang/enc_side.dynamicslice";
        let with_slice = |slice: &str| Encounter {
            slice: slice.to_owned(),
            ..boss_encounter()
        };
        let both = script(vec![with_slice(QUEST), with_slice(DAILY), with_slice(LONE)]);
        let slices = |daily: bool| -> Vec<String> {
            trial_variant(both.clone(), daily)
                .encounters
                .into_iter()
                .map(|encounter| encounter.slice)
                .collect()
        };
        assert_eq!(slices(false), [QUEST, LONE], "the quest's run");
        assert_eq!(slices(true), [DAILY, LONE], "the daily trial's run");
        assert_eq!(
            daily_trial_flags("QuestLiang"),
            (
                "DailyTrialLiang".to_owned(),
                "DailyTrialLiangComplete".to_owned()
            )
        );
        assert_eq!(
            daily_trial_flags("TrialSeason04Q02").0,
            "DailyTrialSeason04Q02"
        );
        let run = DungeonRun::of_trial(Uuid::nil(), both.clone(), false);
        assert_eq!(run.script().encounters.len(), 2);
        assert!(!run.daily);
    }

    fn script(encounters: Vec<Encounter>) -> LevelScript {
        LevelScript {
            level: "nw_dungeon_windsward_00".to_owned(),
            encounters,
            chests: vec![nw_world::dungeon_scripts::Chest {
                name: "LockedChest_Simon".to_owned(),
                position: [PLACE[0] - 16.0, PLACE[1] - 21.0, PLACE[2]],
                loot_table: "ChestLootElite".to_owned(),
                ..Default::default()
            }],
            ..LevelScript::default()
        }
    }

    /// The number of the first player of [`view`].
    const FIRST_PLAYER: u64 = 1_000;

    /// Living players at `players`, by number from [`FIRST_PLAYER`] on; the first one is dead when
    /// there are none.
    fn view(players: &[[f32; 3]]) -> ScriptView {
        let dead = players.is_empty().then_some(FIRST_PLAYER);
        ScriptView {
            living: players.iter().map(|at| position(*at)).collect(),
            everyone: players.iter().map(|at| position(*at)).collect(),
            numbered: (FIRST_PLAYER..)
                .zip(players.iter().map(|at| position(*at)))
                .collect(),
            dead: dead.into_iter().collect(),
            present: true,
            ..ScriptView::default()
        }
    }

    fn stage_status(run: &DungeonRun, stage: usize) -> StageStatus {
        run.encounters[0].stages[stage].status
    }

    #[test]
    fn a_detection_volume_detects_inside_its_shape_and_no_volume_within_the_radius() {
        // A long box along x: 40 m by 4 m, at the encounter's place.
        let boxed = Encounter {
            position: PLACE,
            detector: Some(nw_world::dungeon_scripts::Detector {
                shape: nw_world::collision::Geometry::Box {
                    half_extents: [20.0, 2.0, 10.0],
                },
                place: nw_world::collision::place_of([0.0, 0.0, 0.0, 1.0], 1.0, PLACE),
            }),
            ..Encounter::default()
        };
        let at = |dx: f32, dy: f32| position([PLACE[0] + dx, PLACE[1] + dy, PLACE[2]]);
        assert!(
            detects(&boxed, at(18.0, 0.0), RADIUS_M),
            "far along the box"
        );
        assert!(
            !detects(&boxed, at(0.0, 5.0), RADIUS_M),
            "beside the box, near its middle"
        );
        let plain = Encounter {
            position: PLACE,
            ..Encounter::default()
        };
        assert!(detects(&plain, at(0.0, 5.0), RADIUS_M));
        assert!(!detects(&plain, at(RADIUS_M + 1.0, 0.0), RADIUS_M));
    }

    /// The fight radius of an encounter: its sphere's radius (`YonasRetreat`: 30 m), its box's
    /// smaller horizontal half size, else its detection radius.
    #[test]
    fn the_volume_radius_is_the_sphere_radius_or_the_narrow_half_of_the_box() {
        const SPHERE_RADIUS_M: f32 = 15.0;
        const DETECTION_RADIUS_M: f32 = 12.0;
        let detector = |shape| nw_world::dungeon_scripts::Detector {
            shape,
            place: nw_world::collision::place_of([0.0, 0.0, 0.0, 1.0], 1.0, PLACE),
        };
        let sphere = Encounter {
            detector: Some(detector(Geometry::Sphere {
                radius: SPHERE_RADIUS_M,
            })),
            detection_radius_m: Some(DETECTION_RADIUS_M),
            ..Encounter::default()
        };
        assert!((volume_radius_m(&sphere) - SPHERE_RADIUS_M).abs() < f32::EPSILON);
        let boxed = Encounter {
            detector: Some(detector(Geometry::Box {
                half_extents: [20.0, 2.0, 10.0],
            })),
            ..Encounter::default()
        };
        assert!((volume_radius_m(&boxed) - 2.0).abs() < f32::EPSILON);
        let plain = Encounter {
            detection_radius_m: Some(DETECTION_RADIUS_M),
            ..Encounter::default()
        };
        assert!((volume_radius_m(&plain) - DETECTION_RADIUS_M).abs() < f32::EPSILON);
        assert!(
            (volume_radius_m(&Encounter::default()) - DEFAULT_VOLUME_RADIUS_M).abs() < f32::EPSILON
        );
    }

    /// The debug lines of an open world encounter's state: an idle encounter holds no stage
    /// copy, and its stages read as waiting, so its start shows each stage that began.
    #[test]
    fn an_idle_encounter_s_state_holds_no_stages_and_reads_them_as_waiting() {
        let mut run =
            DungeonRun::of_open_world(script(vec![boss_encounter()]), open_rules(), &|_| false);
        let idle = EncounterState::of(&run.encounters[0]);
        assert!(idle.stages.is_empty());
        assert_eq!(idle.stage(0), StageStatus::Pending);
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let running = EncounterState::of(&run.encounters[0]);
        assert_eq!(running.status, EncounterStatus::Running);
        assert_eq!(running.stage(0), StageStatus::Running);
        assert_ne!(idle, running);
        idle.log_changes(&running, &boss_encounter());
    }

    #[test]
    fn a_start_object_stands_until_it_is_gathered_and_then_its_stage_ends() {
        // The encounter's yaw and its location's turn: the object faces their sum.
        const ENCOUNTER_YAW_DEG: f32 = 90.0;
        const TURN_DEG: f32 = -52.0;
        let object = Target {
            name: "StartObject".to_owned(),
            slices: vec![TargetSlice {
                path: format!("slices/quest/{START_OBJECT}encstart.dynamicslice"),
                ..TargetSlice::default()
            }],
        };
        let interact = Stage {
            name: "Wave_01 - Objective: Interact IO".to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                locations: vec![PLACE],
                turns_deg: vec![TURN_DEG],
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(0),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![interact],
            targets: vec![object],
            yaw_deg: ENCOUNTER_YAW_DEG,
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(host.spawned.len(), 1, "the start object stands");
        assert!(host.spawned[0].0.contains(START_OBJECT));
        assert!(
            run.starts_its_event(host.next),
            "no other wave of its encounter has started"
        );
        assert_eq!(host.object_yaws, [ENCOUNTER_YAW_DEG + TURN_DEG]);
        assert_eq!(stage_status(&run, 0), StageStatus::Running);
        assert_eq!(
            run.client_status(0),
            Some((
                nw_messages::encounter_state::STATUS_IN_PROGRESS,
                vec![nw_messages::encounter_state::STATUS_IN_PROGRESS]
            ))
        );
        // The gather ends the object.
        host.health.clear();
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3);
        assert_eq!(stage_status(&run, 0), StageStatus::Done);
        assert!(!run.starts_its_event(host.next), "the object is gone");
    }

    /// Game VM 2026-11-28 (`enc_worldevent_1624_diskatumwave`, no stage with `m_userWave`):
    /// the objects of its later hold stage are not the event's start object.
    #[test]
    fn only_the_object_of_the_first_spawning_stage_starts_its_event_and_only_while_it_waits() {
        const HOLD_OBJECTS: u32 = 2;
        let object = Target {
            name: "StartObject".to_owned(),
            slices: vec![TargetSlice {
                path: format!("slices/quest/{START_OBJECT}encstart.dynamicslice"),
                ..TargetSlice::default()
            }],
        };
        let stage_of = |name: &str, count: u32| Stage {
            name: name.to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count,
                locations: vec![PLACE],
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(0),
                    required: count,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let setup = Stage {
            name: "Wave_00 - Setup".to_owned(),
            objectives: vec![objective(ObjectiveSpec::InvasionWave, 1, true)],
            ..Stage::default()
        };
        let encounter = Encounter {
            position: PLACE,
            auto_activate: true,
            top_stages: vec![2, 0, 1],
            stages: vec![
                stage_of("Wave_01: Interact with IO", 1),
                stage_of("Wave_03 - Hold", HOLD_OBJECTS),
                setup,
            ],
            targets: vec![object],
            ..Encounter::default()
        };
        assert_eq!(event_start_stage(&encounter), Some(0));
        assert_eq!(
            start_object_slice(&encounter),
            Some(format!("slices/quest/{START_OBJECT}encstart.dynamicslice").as_str())
        );
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        assert!(run.start_stage_waits(0), "idle: the object has yet to come");
        let mut host = Host::default();
        const SETUP_MS: u64 = 1_000;
        for now_ms in [T0, T0 + 1, T0 + SETUP_MS + 2, T0 + SETUP_MS + 3] {
            run.tick(&mut host, &view(&[PLACE]), &[], now_ms);
        }
        assert_eq!(stage_status(&run, 0), StageStatus::Running);
        assert!(!run.start_stage_waits(0), "the object stands");
        let start = host.next;
        assert!(run.starts_its_event(start), "the event waits for it");
        // The gather ends the start object; the hold stage spawns its objects.
        host.health.clear();
        for now_ms in [T0 + SETUP_MS + 4, T0 + SETUP_MS + 5, T0 + SETUP_MS + 6] {
            run.tick(&mut host, &view(&[PLACE]), &[], now_ms);
        }
        assert_eq!(stage_status(&run, 1), StageStatus::Running);
        let standing: Vec<u64> = run.encounters[0]
            .mobs
            .iter()
            .filter(|mob| !mob.gone)
            .map(|mob| mob.entity)
            .collect();
        assert_eq!(standing.len(), HOLD_OBJECTS as usize);
        for entity in standing {
            assert!(!run.starts_its_event(entity), "an object of a later stage");
        }
    }

    /// Game VM 2026-11-28 (`1602_0401_headofsnake`): the player stood outside the volume at the
    /// event's end and got no success event.
    #[test]
    fn the_players_in_a_running_encounter_s_volume_take_part_until_its_reset() {
        const PLAYER: u64 = 7;
        const SUCCESS: &str = "1656_0401_Banner_WaveComplete";
        let encounter = Encounter {
            rewards: Some(nw_world::level_script::DifficultyRewards {
                radius_m: 0.0,
                events: Vec::new(),
                global_event: SUCCESS.to_owned(),
            }),
            ..boss_encounter()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        run.note_event_players(|_, _| vec![PLAYER], T0);
        assert!(
            run.took_part(0).is_empty(),
            "an idle encounter has no players"
        );
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        run.note_event_players(
            |at, _| {
                if at == PLACE {
                    vec![PLAYER]
                } else {
                    Vec::new()
                }
            },
            T0 + 1,
        );
        run.note_event_players(|_, _| Vec::new(), T0 + 1);
        assert_eq!(run.took_part(0), [PLAYER], "it stays after the player left");
        reset(&mut run.encounters[0], &mut host);
        assert!(run.took_part(0).is_empty());
    }

    /// The yonas retreat's participant tracker (`m_gracePeriodSec` 10,
    /// `99B_MSQ_05_YonasRetreatProx_Added`): a player in the running encounter's volume becomes
    /// a participant once and gets the added event then; one out of the volume for the grace
    /// period stops being one, and gets the event again when it comes back; none comes while
    /// the encounter is idle.
    #[test]
    fn a_player_in_a_running_encounter_s_volume_gets_its_participant_added_event_once() {
        const PLAYER: u64 = 7;
        const OTHER: u64 = 8;
        const GRACE_S: u32 = 10;
        const ADDED: &str = "99B_MSQ_05_YonasRetreatProx_Added";
        let encounter = Encounter {
            participant_tracker: Some(nw_world::level_script::ParticipantTracker {
                grace_period_s: GRACE_S,
                added_event: ADDED.to_owned(),
            }),
            ..boss_encounter()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        assert!(
            run.note_event_players(|_, _| vec![PLAYER], T0).is_empty(),
            "an idle encounter has no participants"
        );
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let inside = |players: Vec<u64>| {
            move |at: [f32; 3], radius_m: f32| {
                assert_eq!((at, radius_m), (PLACE, RADIUS_M), "the encounter's volume");
                players.clone()
            }
        };
        let grace_ms = u64::from(GRACE_S) * MS_PER_S;
        let start = T0 + 1;
        assert_eq!(
            run.note_event_players(inside(vec![PLAYER]), start),
            [(PLAYER, ADDED.to_owned())]
        );
        assert!(
            run.note_event_players(inside(vec![PLAYER]), start + 1)
                .is_empty(),
            "a participant gets it once"
        );
        assert_eq!(
            run.note_event_players(inside(vec![PLAYER, OTHER]), start + 2),
            [(OTHER, ADDED.to_owned())]
        );
        // The player leaves; the other stays.
        let left = start + 2;
        assert!(
            run.note_event_players(inside(vec![OTHER]), left + grace_ms)
                .is_empty(),
            "a player out of the volume stays a participant for the grace period"
        );
        assert!(
            run.note_event_players(inside(vec![PLAYER, OTHER]), left + grace_ms)
                .is_empty()
        );
        let left = left + grace_ms;
        assert!(
            run.note_event_players(inside(vec![OTHER]), left + 1)
                .is_empty()
        );
        assert!(
            run.note_event_players(inside(vec![OTHER]), left + 1 + grace_ms)
                .is_empty()
        );
        assert_eq!(
            run.note_event_players(inside(vec![PLAYER, OTHER]), left + 1 + grace_ms),
            [(PLAYER, ADDED.to_owned())],
            "past the grace period it is a new participant"
        );
    }

    /// The stronghold siren's `Wave_02 - Objective: Stop Cannons` (`Playthrough_Part_18`
    /// 5183.635 to 5217.065 s): the stage spawns three cannonball gatherables and its slice
    /// spawned objective counts each gather's end (the gatherable's spawner spawns its trigger
    /// then), not the spawns; the third ends the stage. The objective's task shows the count
    /// from the stage's start.
    #[test]
    fn a_slice_spawned_objective_counts_the_ends_of_its_gatherables_gathers() {
        const CANNONS: u32 = 3;
        let gatherable = Target {
            name: "Cannonball".to_owned(),
            slices: vec![TargetSlice {
                path: format!("slices/worldevents/{START_OBJECT}cannonball.dynamicslice"),
                spawned_slices: vec![
                    "slices/worldevents/rw_cannonball_trigger.dynamicslice".into(),
                ],
                ..TargetSlice::default()
            }],
        };
        let wave = Stage {
            name: "Wave_02 - Objective: Stop Cannons".to_owned(),
            user_wave: true,
            spawns: vec![Spawn {
                target: 0,
                count: CANNONS,
                locations: vec![PLACE],
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceSpawned {
                    target: Some(0),
                    required: CANNONS,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![wave],
            targets: vec![gatherable],
            ..Encounter::default()
        };
        let tasks = encounter.objective_tasks().expect("tasks");
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        assert_eq!(
            run.objective_phase(0, &tasks, SIM_CLOCK_IS_SERVER_CLOCK),
            None,
            "idle"
        );
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(host.spawned.len(), 3, "the three gatherables stand");
        let running = |count, done| {
            Some(ObjectivePhase::Running(vec![TaskRun {
                started_ms: Some(T0),
                count,
                counts: true,
                timed: false,
                done,
            }]))
        };
        assert_eq!(
            run.objective_phase(0, &tasks, SIM_CLOCK_IS_SERVER_CLOCK),
            running(0, false),
            "spawns do not count"
        );
        let mut objects: Vec<u64> = host.health.keys().copied().collect();
        objects.sort_unstable();
        let mut now_ms = T0 + 1;
        for (count, object) in (1..CANNONS).zip(&objects) {
            host.health.remove(object);
            now_ms += 1;
            run.tick(&mut host, &view(&[PLACE]), &[], now_ms);
            assert_eq!(
                run.objective_phase(0, &tasks, SIM_CLOCK_IS_SERVER_CLOCK),
                running(count, false)
            );
            assert_eq!(stage_status(&run, 0), StageStatus::Running);
        }
        host.health.remove(&objects[2]);
        run.tick(&mut host, &view(&[PLACE]), &[], now_ms + 1);
        run.tick(&mut host, &view(&[PLACE]), &[], now_ms + 2);
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Done,
            "the third gather ends it"
        );
        assert_eq!(
            run.objective_phase(0, &tasks, SIM_CLOCK_IS_SERVER_CLOCK),
            Some(ObjectivePhase::Ended)
        );
    }

    /// A timed task's start goes out on the server clock, not on the sim's own clock (which
    /// starts at the sim's start). Retail (`99a_msq_01b_learnsoulwardens`, encounter objectives
    /// note): the holdout's timed task 3 started at the ledger's wall clock plus 245.585 s, the
    /// start of its `Wave_02 - Holdout`. The client draws the time left as that start plus the
    /// task's `TimeLimit` less its server now, never below 0
    /// (`lyshineui/objectives/hud/pinnedobjectivetask.lua`). Bug before: the sim time went out
    /// as server time, a start long in the past, and the holdout's timer stood at 00:00 (game VM
    /// 2026-12-29, Discord thread 1587462594745082068).
    #[test]
    fn a_timed_task_s_start_goes_out_on_the_server_clock() {
        /// The holdout's limit (`WorldEvent_Holdout`, `Wave_02 - Holdout`), seconds.
        const HOLDOUT_S: u32 = 60;
        /// The server time at the sim time [`T0`]: a server that ran for days before this sim
        /// started.
        const SERVER_AT_T0_MS: u64 = 851_000_000_000;
        let holdout = Stage {
            name: "Wave_02 - Holdout".to_owned(),
            user_wave: true,
            objectives: vec![objective(ObjectiveSpec::InvasionWave, HOLDOUT_S, true)],
            ..Stage::default()
        };
        let encounter = Encounter {
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![holdout],
            ..Encounter::default()
        };
        let tasks = encounter.objective_tasks().expect("tasks");
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let clock = (T0 + 1, SERVER_AT_T0_MS + 1);
        let Some(ObjectivePhase::Running(runs)) = run.objective_phase(0, &tasks, clock) else {
            panic!("the holdout runs");
        };
        assert!(runs[0].timed, "the holdout is a timed task");
        assert_eq!(runs[0].started_ms, Some(SERVER_AT_T0_MS));
    }

    #[test]
    fn the_boss_spawns_waits_for_a_player_and_its_death_ends_the_encounter() {
        const LONG_AFTER_MS: u64 = 600_000;
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter()]));
        let mut host = Host::default();
        let far = [0.0, 0.0, 0.0];
        run.tick(&mut host, &view(&[far]), &[], T0);
        run.tick(&mut host, &view(&[far]), &[], T0 + 1);
        assert_eq!(host.spawned, [(BOSS_VITALS.to_owned(), PLACE)]);
        assert_eq!(
            stage_status(&run, 1),
            StageStatus::Running,
            "waits for a player"
        );
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(stage_status(&run, 1), StageStatus::Done);
        assert_eq!(stage_status(&run, 2), StageStatus::Running, "the intro");
        let mut events = view(&[PLACE]);
        events.events.push((1, "Intro2_Complete".to_owned()));
        run.tick(&mut host, &events, &[], T0 + 3);
        assert_eq!(stage_status(&run, 2), StageStatus::Done);
        assert_eq!(stage_status(&run, 3), StageStatus::Running, "the fight");
        host.kill(BOSS_VITALS);
        let outcomes = run.tick(&mut host, &view(&[PLACE]), &[], T0 + 4);
        assert_eq!(
            outcomes,
            [ScriptOutcome::EncounterDone(0), ScriptOutcome::Completed]
        );
        assert_eq!(run.chests_of(0).count(), 1);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + LONG_AFTER_MS);
        assert!(host.removed.is_empty(), "the script takes no body away");
    }

    /// Retail `quest_18018-The-Wolf-s-Den`: the trial's wait spawns Asena 5 s in; a player who
    /// is there at the start ends the wait only once she is spawned.
    #[test]
    fn a_wait_for_a_player_ends_once_its_own_spawns_are_made() {
        const DELAY_S: u32 = 5;
        let mut encounter = boss_encounter();
        encounter.stages[1].spawns = vec![Spawn {
            target: ADDS,
            delay_s: DELAY_S,
            count: 1,
            ..Spawn::default()
        }];
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(
            stage_status(&run, 1),
            StageStatus::Running,
            "its spawn is not made yet"
        );
        let spawned_at = T0 + 1 + u64::from(DELAY_S) * MS_PER_S;
        run.tick(&mut host, &view(&[PLACE]), &[], spawned_at);
        assert!(host.spawned.iter().any(|(vitals, _)| vitals == ADD_VITALS));
        run.tick(&mut host, &view(&[PLACE]), &[], spawned_at + 1);
        assert_eq!(stage_status(&run, 1), StageStatus::Done);
    }

    /// Retail `09a_m15_fightartemis`: Adiana spawns 1 s into her setup (263.141 -> 264.542 s),
    /// and her intro stage, beside the wait that waits for its parent, starts with her fight.
    #[test]
    fn the_adiana_trial_s_intro_starts_after_her_spawn() {
        use nw_content::layout::repo_layout;
        use nw_world::dungeon_scripts::DungeonScripts;
        let scripts = DungeonScripts::load(&repo_layout()).expect("dungeon scripts file");
        let script = scripts
            .game_mode("QuestAdiana")
            .expect("QuestAdiana")
            .clone();
        let at = script.encounters[0].position;
        let mut run = DungeonRun::of_trial(Uuid::nil(), script, false);
        let mut host = Host::default();
        for tick in 0..30 {
            run.tick(&mut host, &view(&[at]), &[], T0 + tick * 100);
        }
        let boss = host
            .spawned
            .iter()
            .position(|(vitals, _)| vitals == "FL_AI_Adiana_Bow");
        let boss = u64::try_from(boss.expect("the boss spawned") + 1).expect("entity");
        assert!(run.stage_started_ms(boss, "01 - Intro").is_some());
    }

    /// A boss script times its events from its encounter's stages ([`super::boss_scripts`]).
    #[test]
    fn a_boss_s_stage_start_is_known_while_it_runs_and_after_it() {
        const BOSS: u64 = 1;
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter()]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[[0.0, 0.0, 0.0]]), &[], T0);
        run.tick(&mut host, &view(&[[0.0, 0.0, 0.0]]), &[], T0 + 1);
        assert_eq!(run.stage_started_ms(BOSS, "Phase 1 Intro"), None, "not yet");
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(run.stage_started_ms(BOSS, "Phase 1 Intro"), Some(T0 + 2));
        let mut events = view(&[PLACE]);
        events.events.push((BOSS, "Intro2_Complete".to_owned()));
        run.tick(&mut host, &events, &[], T0 + 3);
        assert_eq!(
            run.stage_started_ms(BOSS, "Phase 1 Intro"),
            Some(T0 + 2),
            "done"
        );
        assert_eq!(run.stage_started_ms(BOSS, "No such stage"), None);
        assert_eq!(
            run.stage_started_ms(BOSS + 100, "Phase 1 Intro"),
            None,
            "no mob of it"
        );
    }

    /// A boss's intro is over once an intro stage started and none runs; a mob that no top
    /// stage tracks has none.
    #[test]
    fn a_boss_intro_is_over_once_its_intro_stages_ran() {
        const BOSS_MOB: u64 = 1;
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter()]));
        let mut host = Host::default();
        let far = [0.0, 0.0, 0.0];
        run.tick(&mut host, &view(&[far]), &[], T0);
        run.tick(&mut host, &view(&[far]), &[], T0 + 1);
        assert_eq!(run.boss_intro_over(BOSS_MOB), Some(false), "no intro yet");
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(run.boss_intro_over(BOSS_MOB), Some(false), "the intro runs");
        let mut events = view(&[PLACE]);
        events.events.push((BOSS_MOB, "Intro2_Complete".to_owned()));
        run.tick(&mut host, &events, &[], T0 + 3);
        assert_eq!(run.boss_intro_over(BOSS_MOB), Some(true));
        assert_eq!(run.boss_intro_over(BOSS_MOB + 100), None, "no mob of it");
    }

    /// Retail `DungeonFirstLight01` `Encounter_SecondBoss`: the main wave ends with the
    /// mammoth's death only after its children ran: the wait, the intro that waits for
    /// `Intro_Complete` with no time limit (2.7 s in both retail runs), and the fight. The
    /// running intro names the event it waits for, and the event ends it.
    #[test]
    fn a_running_intro_names_the_event_it_waits_for_and_the_wave_waits_for_it() {
        const BOSS_MOB: u64 = 1;
        const INTRO_EVENT: &str = "Intro_Complete";
        let mut encounter = boss_encounter();
        encounter.stages[0].child_stages_optional = false;
        encounter.stages[2].objectives = vec![objective(
            ObjectiveSpec::EncounterEvent {
                event: INTRO_EVENT.to_owned(),
            },
            0,
            false,
        )];
        encounter.stages[3].objectives.clear();
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(
            run.awaited_intro_events(BOSS_MOB),
            [(INTRO_EVENT.to_owned(), T0)],
            "a player at the encounter ended the wait at its start"
        );
        host.kill(BOSS_VITALS);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3);
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Running,
            "the dead boss's wave waits for its intro"
        );
        let mut events = view(&[PLACE]);
        events.events.push((BOSS_MOB, INTRO_EVENT.to_owned()));
        run.tick(&mut host, &events, &[], T0 + 4);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 5);
        assert!(run.awaited_intro_events(BOSS_MOB).is_empty());
        assert_eq!(stage_status(&run, 0), StageStatus::Done);
    }

    /// Retail Medusa (`09a_m12_fightmedusa-Garden-of-the-Gorgon`): `Setup 1 - Play` waits for her
    /// `Intro_Complete`, 238.158 -> 251.907 s. An event of another name is no intro end.
    #[test]
    fn a_stage_with_no_intro_in_its_name_can_wait_for_an_intro_end() {
        const BOSS_MOB: u64 = 1;
        let awaited = |event: &str| {
            let mut encounter = boss_encounter();
            encounter.stages[2].name = "Setup 1 - Play".to_owned();
            encounter.stages[2].objectives = vec![objective(
                ObjectiveSpec::EncounterEvent {
                    event: event.to_owned(),
                },
                0,
                false,
            )];
            let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
            let mut host = Host::default();
            for now_ms in T0..=T0 + 2 {
                run.tick(&mut host, &view(&[PLACE]), &[], now_ms);
            }
            assert_eq!(stage_status(&run, 2), StageStatus::Running);
            run.awaited_intro_events(BOSS_MOB)
        };
        assert_eq!(
            awaited("Intro_Complete"),
            [("Intro_Complete".to_owned(), T0)]
        );
        assert!(awaited("Start_Phase_2_Tornado").is_empty());
    }

    /// The Lost Legacy trial's slice ([`AREA_STAGE_ENDS`]).
    const GAWAIN_SLICE: &str =
        "slices/encounters/msq/ai_mb_sirgawain_encounter_nointro.dynamicslice";
    /// Its intro stages: the wait, the IGC and the intro, children of its fight stage.
    const GAWAIN_WAIT: usize = 1;
    const GAWAIN_IGC: usize = 2;
    const GAWAIN_INTRO: usize = 3;
    /// Its IGC's cutscene and the IGC stage's time limit, seconds.
    const GAWAIN_CUTSCENE: &str = "12A_MSQ_24_GawainLochnirPreFight_IGC";
    const GAWAIN_IGC_S: u32 = 56;
    /// Places along the axis of the trial's `AreaBossIGC` (at [`PLACE`]): outside its detection
    /// volume, and inside it but outside its 10 m box.
    const OUTSIDE_IGC_AREA_M: f32 = 20.0;
    const INSIDE_IGC_AREA_M: f32 = 14.0;

    /// The Lost Legacy trial's boss encounter (`QuestGawain`), its `AreaBossIGC` at [`PLACE`],
    /// and the boss's first phase entry.
    fn gawain_script() -> (LevelScript, BossPhaseConfig) {
        let first_intro_phase = BossPhaseConfig {
            key: "Intro_Phase".to_owned(),
            end: nw_world::level_script::BossPhaseEnd::WaveEnded(0),
        };
        let mut boss = target(BOSS_VITALS);
        boss.slices[0].boss_phases = vec![first_intro_phase.clone()];
        let fight = Stage {
            name: "Phase01 - Kill Sir Gawain".to_owned(),
            children: vec![GAWAIN_WAIT, GAWAIN_IGC, GAWAIN_INTRO],
            spawns: vec![Spawn {
                target: BOSS,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(BOSS),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let wait = Stage {
            name: "Intro Phase 0 - Wait".to_owned(),
            user_wave: true,
            objectives: vec![objective(ObjectiveSpec::WaitForParent, 0, false)],
            ..Stage::default()
        };
        let igc = Stage {
            name: "Intro Phase 1 - Play Intro IGC".to_owned(),
            user_wave: true,
            objectives: vec![objective(
                ObjectiveSpec::CutsceneFinished {
                    cutscene: GAWAIN_CUTSCENE.to_owned(),
                },
                GAWAIN_IGC_S,
                true,
            )],
            ..Stage::default()
        };
        let intro = Stage {
            name: "Intro Phase 2 - Intro".to_owned(),
            user_wave: true,
            objectives: vec![objective(
                ObjectiveSpec::EncounterEvent {
                    event: "Intro_Complete".to_owned(),
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            name: "EncounterBoss".to_owned(),
            slice: GAWAIN_SLICE.to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![fight, wait, igc, intro],
            targets: vec![boss],
            ..Encounter::default()
        };
        let mut level = script(vec![encounter]);
        level.trigger_areas = vec![nw_world::dungeon_scripts::TriggerArea {
            name: "AreaBossIGC".to_owned(),
            volume: nw_world::dungeon_scripts::Detector {
                shape: Geometry::Box {
                    half_extents: [10.0, 10.0, 10.0],
                },
                place: nw_world::collision::place_of([0.0, 0.0, 0.0, 1.0], 1.0, PLACE),
            },
            off: false,
            script: 0,
            struck: false,
        }];
        (level, first_intro_phase)
    }

    /// Players at `along` metres along the trial's `AreaBossIGC` axis from its middle.
    fn along_igc_area(along: &[f32]) -> ScriptView {
        let places: Vec<[f32; 3]> = along
            .iter()
            .map(|metres| [PLACE[0] + metres, PLACE[1], PLACE[2]])
            .collect();
        view(&places)
    }

    /// A run of the Lost Legacy trial whose wait ended at `T0 + 1` and whose IGC stage
    /// started then, with its host.
    fn gawain_run_in_its_igc() -> (DungeonRun, Host) {
        let (level, _) = gawain_script();
        let mut run = DungeonRun::new(Uuid::nil(), level);
        let mut host = Host::default();
        run.tick(&mut host, &along_igc_area(&[OUTSIDE_IGC_AREA_M]), &[], T0);
        run.tick(
            &mut host,
            &along_igc_area(&[INSIDE_IGC_AREA_M]),
            &[],
            T0 + 1,
        );
        assert_eq!(stage_status(&run, GAWAIN_IGC), StageStatus::Running);
        (run, host)
    }

    /// Players at `along` (as [`along_igc_area`]) who play the trial's IGC (`playing`) or just
    /// ended it (`ended`).
    fn in_cutscene(along: &[f32], playing: usize, ended: usize) -> ScriptView {
        let id = lowercase_crc32(GAWAIN_CUTSCENE);
        ScriptView {
            cutscenes_playing: vec![id; playing],
            cutscenes_ended: vec![id; ended],
            ..along_igc_area(along)
        }
    }

    /// Retail `QuestGawain`: `Intro Phase 0 - Wait` ran until the player came into the
    /// detection volume of `AreaBossIGC`, after 10.198, 7.1 and 7.6 s in three runs
    /// ([`AREA_STAGE_ENDS`]); its IGC stage started then. The same stage of another encounter
    /// waits for its parent.
    #[test]
    fn the_lost_legacy_wait_ends_when_a_player_comes_into_the_igc_area() {
        const LONG_WAIT_MS: u64 = 60_000;
        let (level, first_intro_phase) = gawain_script();
        let mut other_level = level.clone();
        other_level.encounters[0].slice = "slices/encounters/other.dynamicslice".to_owned();
        let mut run = DungeonRun::new(Uuid::nil(), level);
        let mut host = Host::default();
        let far = along_igc_area(&[OUTSIDE_IGC_AREA_M]);
        run.tick(&mut host, &far, &[], T0);
        assert_eq!(stage_status(&run, GAWAIN_WAIT), StageStatus::Running);
        assert_eq!(stage_status(&run, GAWAIN_IGC), StageStatus::Pending);
        let waves = |run: &DungeonRun| -> Vec<bool> {
            let data = run.boss_phase_data();
            assert_eq!(data.len(), 1, "the boss has phase data");
            assert_eq!(data[0].phases, std::slice::from_ref(&first_intro_phase));
            data[0].waves_ended.clone()
        };
        run.tick(&mut host, &far, &[], T0 + LONG_WAIT_MS);
        assert_eq!(
            stage_status(&run, GAWAIN_WAIT),
            StageStatus::Running,
            "no time ends the wait"
        );
        assert_eq!(waves(&run), [false, false, false]);
        let arrived = T0 + LONG_WAIT_MS + 1;
        let near = along_igc_area(&[INSIDE_IGC_AREA_M]);
        run.tick(&mut host, &near, &[], arrived);
        assert_eq!(stage_status(&run, GAWAIN_WAIT), StageStatus::Done);
        assert_eq!(waves(&run), [true, false, false], "wave 0 is the wait");
        assert_eq!(stage_status(&run, GAWAIN_IGC), StageStatus::Running);
        assert_eq!(run.encounters[0].stages[GAWAIN_IGC].started_ms, arrived);

        let mut other_run = DungeonRun::new(Uuid::nil(), other_level);
        other_run.tick(&mut host, &near, &[], T0);
        other_run.tick(&mut host, &near, &[], T0 + 1);
        assert_eq!(
            stage_status(&other_run, GAWAIN_WAIT),
            StageStatus::Running,
            "another encounter's wait waits for its parent"
        );
    }

    /// Retail `QuestGawain`: a skip of the IGC (the client's 6705 5.23 and 12.83 s in) ended its
    /// stage at once, and `Intro Phase 2 - Intro` started ([`ObjectiveSpec::CutsceneFinished`]).
    /// With two players the stage waits for the second one (Inferred).
    #[test]
    fn a_skipped_igc_ends_its_stage_at_once() {
        const SKIP_MS: u64 = 5_230;
        let (mut run, mut host) = gawain_run_in_its_igc();
        let igc_started = run.encounters[0].stages[GAWAIN_IGC].started_ms;
        let one = [INSIDE_IGC_AREA_M];
        run.tick(&mut host, &in_cutscene(&one, 1, 0), &[], igc_started + 1);
        assert_eq!(stage_status(&run, GAWAIN_IGC), StageStatus::Running);
        let skipped = igc_started + SKIP_MS;
        run.tick(&mut host, &in_cutscene(&one, 0, 1), &[], skipped);
        assert_eq!(stage_status(&run, GAWAIN_IGC), StageStatus::Done);
        assert_eq!(stage_status(&run, GAWAIN_INTRO), StageStatus::Running);
        assert_eq!(
            run.stage_started_ms(1, "Intro Phase 2 - Intro"),
            Some(skipped),
            "the intro event's clock starts at the skip"
        );

        let (mut pair, mut host) = gawain_run_in_its_igc();
        let two = [INSIDE_IGC_AREA_M, INSIDE_IGC_AREA_M];
        pair.tick(&mut host, &in_cutscene(&two, 1, 1), &[], skipped);
        assert_eq!(
            stage_status(&pair, GAWAIN_IGC),
            StageStatus::Running,
            "the other player still plays it"
        );
        pair.tick(&mut host, &in_cutscene(&two, 0, 1), &[], skipped + 1);
        assert_eq!(stage_status(&pair, GAWAIN_IGC), StageStatus::Done);
    }

    /// Retail `QuestGawain`: a player who watched the IGC to its end (6705 at 206.87 s) saw its
    /// stage end at its 56 s limit (150.103 -> 206.103 s).
    #[test]
    fn a_watched_igc_ends_its_stage_at_its_time_limit() {
        let (mut run, mut host) = gawain_run_in_its_igc();
        let igc_started = run.encounters[0].stages[GAWAIN_IGC].started_ms;
        let limit = igc_started + u64::from(GAWAIN_IGC_S) * MS_PER_S;
        let watching = in_cutscene(&[INSIDE_IGC_AREA_M], 1, 0);
        run.tick(&mut host, &watching, &[], limit - 1);
        assert_eq!(stage_status(&run, GAWAIN_IGC), StageStatus::Running);
        assert_eq!(stage_status(&run, GAWAIN_INTRO), StageStatus::Pending);
        run.tick(&mut host, &watching, &[], limit);
        assert_eq!(stage_status(&run, GAWAIN_IGC), StageStatus::Done);
        assert_eq!(stage_status(&run, GAWAIN_INTRO), StageStatus::Running);
    }

    /// A spawner slice of mixed mobs makes each member at its own place, and a wave that tracks
    /// one member's creature slice ends with that member's death only (the Shipyard cave's
    /// `Wave_01` ends when its summoner dies, not its swarmers).
    /// Retail `QuestMedusa`: its `Wave 0 - Setup` spawns an area trigger slice at the arena and
    /// waits for it to be destroyed; a player who comes into it ends the setup, one far from it
    /// does not.
    #[test]
    fn a_player_in_a_spawned_area_trigger_ends_the_stage_that_tracks_it() {
        // The second slice is one the level knows as an object (the open world's encounter
        // objects hold the trigger slice): the host spawns it, and the trigger counts all the
        // same.
        for trigger in [
            "slices/encounters/ai_encounter_area_trigger_20m.dynamicslice".to_owned(),
            format!("slices/encounters/ai_encounter_area_trigger_{START_OBJECT}.dynamicslice"),
        ] {
            a_player_in_the_trigger_ends_its_stage(&trigger);
        }
    }

    fn a_player_in_the_trigger_ends_its_stage(trigger: &str) {
        let trigger_at = [PLACE[0] + 10.0, PLACE[1], PLACE[2]];
        let setup = Stage {
            name: "Wave 0 - Setup".to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                locations: vec![trigger_at],
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(0),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            name: "EncounterBoss".to_owned(),
            position: PLACE,
            auto_activate: true,
            grace_period_s: GRACE_S,
            detection_radius_m: Some(RADIUS_M),
            top_stages: vec![0],
            stages: vec![setup],
            targets: vec![Target {
                name: trigger.to_owned(),
                slices: vec![TargetSlice {
                    path: trigger.to_owned(),
                    ..TargetSlice::default()
                }],
            }],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        let far = [PLACE[0] - RADIUS_M + 1.0, PLACE[1], PLACE[2]];
        run.tick(&mut host, &view(&[far]), &[], T0);
        run.tick(&mut host, &view(&[far]), &[], T0 + 1);
        run.tick(&mut host, &view(&[far]), &[], T0 + 2);
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Running,
            "no player in it"
        );
        run.tick(&mut host, &view(&[trigger_at]), &[], T0 + 3);
        run.tick(&mut host, &view(&[trigger_at]), &[], T0 + 4);
        assert_eq!(stage_status(&run, 0), StageStatus::Done);
    }

    #[test]
    fn a_mixed_spawner_slice_spawns_each_member_and_only_its_tracked_member_ends_the_wave() {
        const SWARMER: &str = "Corruption_Swarmer_DG_Ebonscale_00";
        const SUMMONER: &str = "Dynasty_Summoner_Named_DG_Ebonscale_00";
        const SUMMONER_SLICE: &str = "slices/characters/corrupted_dynasty_summoner.dynamicslice";
        const SUMMONER_AT: [f32; 3] = [-1.0, 9.0, 0.0];
        const SPAWNER: usize = 0;
        const TRACKED: usize = 1;
        let member = |vitals: &str, offset: [f32; 3], slice: &str| SpawnerMember {
            mob: TargetMob {
                vitals_id: vitals.to_owned(),
                category_id: String::new(),
                level: LEVEL,
                buckets: None,
            },
            offset,
            slices: vec![slice.to_owned()],
            waypoints: None,
        };
        let mut spawner = target(SWARMER);
        spawner.slices[0].members = vec![
            member(
                SWARMER,
                [0.0; 3],
                "slices/characters/corruption_swarmer.dynamicslice",
            ),
            member(SUMMONER, SUMMONER_AT, SUMMONER_SLICE),
        ];
        let tracked = Target {
            name: SUMMONER_SLICE.to_owned(),
            slices: vec![TargetSlice {
                path: SUMMONER_SLICE.to_owned(),
                ..TargetSlice::default()
            }],
        };
        let wave = Stage {
            name: "Wave_01 - Objective: Kill Enemies".to_owned(),
            spawns: vec![Spawn {
                target: SPAWNER,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(TRACKED),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let cave = Encounter {
            name: "EncounterCave".to_owned(),
            position: PLACE,
            auto_activate: true,
            grace_period_s: GRACE_S,
            detection_radius_m: Some(RADIUS_M),
            top_stages: vec![0],
            stages: vec![wave],
            targets: vec![spawner, tracked],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![cave]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let summoner_at = [
            PLACE[0] + SUMMONER_AT[0],
            PLACE[1] + SUMMONER_AT[1],
            PLACE[2] + SUMMONER_AT[2],
        ];
        assert_eq!(
            host.spawned,
            [
                (SWARMER.to_owned(), PLACE),
                (SUMMONER.to_owned(), summoner_at)
            ]
        );
        host.kill(SWARMER);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Running,
            "a swarmer died"
        );
        host.kill(SUMMONER);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 4);
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Done,
            "the summoner died"
        );
    }

    /// A spawn group's area spawner gives the respawn range of its encounter, and one that does
    /// not spawn when enabled keeps its encounter from starting by itself.
    #[test]
    fn an_encounter_respawns_in_its_spawner_s_range_and_starts_by_its_spawner() {
        use nw_world::level_script::{SpawnerKind, SpawnerRules};
        const RESPAWN_MS: u64 = 60_000;
        let rules = OpenWorldRules {
            near_m: 100.0,
            respawn_ms: RESPAWN_MS,
        };
        let area = SpawnerRules {
            kind: SpawnerKind::Area,
            live_count: 1,
            respawn_s: [900.0, 1_200.0],
            spawn_on_enable: true,
            respawn_after_death: true,
            maintain_population: false,
        };
        let plain = boss_encounter();
        assert_eq!(respawn_ms(&plain, rules, T0), RESPAWN_MS, "no rules");
        let grouped = Encounter {
            spawner: Some(area),
            ..boss_encounter()
        };
        for done in [T0, T0 + 1, T0 + 77_777] {
            let ms = respawn_ms(&grouped, rules, done);
            assert!((900_000..=1_200_000).contains(&ms), "{ms}");
            assert_eq!(ms, respawn_ms(&grouped, rules, done), "one time per end");
        }
        // The holdout's spawner range (Observed, `WorldEvent_Holdout`).
        const HOLDOUT_RANGE_S: [f32; 2] = [10.0, 0.0];
        const HOLDOUT_RESPAWN_MS: u64 = 10_000;
        let holdout = Encounter {
            spawner: Some(SpawnerRules {
                respawn_s: HOLDOUT_RANGE_S,
                ..area
            }),
            ..boss_encounter()
        };
        assert_eq!(
            respawn_ms(&holdout, rules, T0),
            HOLDOUT_RESPAWN_MS,
            "an end below the start"
        );
        assert!(starts_when_enabled(&grouped));
        let triggered = Encounter {
            spawner: Some(SpawnerRules {
                spawn_on_enable: false,
                ..area
            }),
            auto_activate: false,
            ..boss_encounter()
        };
        assert!(!starts_when_enabled(&triggered), "it waits for its trigger");
    }

    /// Retail `09a_s17_establishdefenses` (116.8 s): the prowlers spawned 31 and 32 m from the
    /// centre and ran at the player. Each mob an open world encounter spawns takes a player in
    /// its volume; a player out of it is no target.
    #[test]
    fn an_open_world_encounter_s_mobs_engage_a_player_in_its_volume() {
        const PLAYER: u64 = 42;
        const OUTSIDE: u64 = 43;
        let rules = OpenWorldRules {
            near_m: RADIUS_M,
            respawn_ms: open_rules().respawn_ms,
        };
        let far = [PLACE[0] + RADIUS_M * 3.0, PLACE[1], PLACE[2]];
        let mut run = DungeonRun::of_open_world(script(vec![boss_encounter()]), rules, &|_| false);
        let mut host = Host {
            players: vec![(OUTSIDE, far), (PLAYER, PLACE)],
            ..Host::default()
        };
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(host.spawned.len(), 1);
        assert_eq!(host.engaged, [(1, PLAYER)]);
        let mut instance = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter()]));
        let mut inside = Host {
            players: vec![(PLAYER, PLACE)],
            ..Host::default()
        };
        instance.tick(&mut inside, &view(&[PLACE]), &[], T0);
        instance.tick(&mut inside, &view(&[PLACE]), &[], T0 + 1);
        assert!(
            inside.engaged.is_empty(),
            "an instance's encounter picks by its own script"
        );
    }

    /// Build 25810808 `99A_Enc_MSQ_09_Torment`: an upright cylinder 10 m high with its middle on
    /// the tower top's floor (z 153.84). The plan of its fight names its heights.
    #[test]
    fn an_upright_cylinder_volume_has_levels_and_detects_a_body_between_them() {
        const FLOOR_M: f32 = 153.844;
        const HALF_HEIGHT_M: f32 = 5.0;
        const RING_M: f32 = 151.5;
        const UNDER_M: f32 = 147.0;
        let at = |z: f32| Position {
            x: PLACE[0],
            y: PLACE[1],
            z,
        };
        let mut place = nw_world::collision::IDENTITY_AFFINE;
        place[0][3] = PLACE[0];
        place[1][3] = PLACE[1];
        place[2][3] = FLOOR_M;
        let encounter = Encounter {
            position: [PLACE[0], PLACE[1], FLOOR_M],
            detector: Some(nw_world::dungeon_scripts::Detector {
                shape: Geometry::Cylinder {
                    from: [0.0, 0.0, -HALF_HEIGHT_M],
                    to: [0.0, 0.0, HALF_HEIGHT_M],
                    radius: RADIUS_M,
                },
                place,
            }),
            ..Encounter::default()
        };
        let (low, high) = volume_levels(&encounter).expect("levels");
        assert!(
            (low + HALF_HEIGHT_M - FLOOR_M).abs() < 1e-3
                && (high - HALF_HEIGHT_M - FLOOR_M).abs() < 1e-3
        );
        assert!(
            detects(&encounter, at(RING_M), RADIUS_M),
            "on the ring under the floor"
        );
        assert!(!detects(&encounter, at(UNDER_M), RADIUS_M), "under it");
        assert_eq!(volume_levels(&boss_encounter()), None, "no cylinder");
    }

    #[test]
    fn a_volume_s_middle_is_its_detector_s_place_else_the_encounter_s_place() {
        const OFF_MIDDLE_M: f32 = 10.0;
        let mut place = nw_world::collision::IDENTITY_AFFINE;
        place[0][3] = PLACE[0] + OFF_MIDDLE_M;
        place[1][3] = PLACE[1];
        place[2][3] = PLACE[2];
        let encounter = Encounter {
            position: PLACE,
            detector: Some(nw_world::dungeon_scripts::Detector {
                shape: Geometry::Sphere { radius: RADIUS_M },
                place,
            }),
            ..Encounter::default()
        };
        let middle = volume_middle(&encounter);
        assert!(
            (middle.x - PLACE[0] - OFF_MIDDLE_M).abs() < 1e-3,
            "{middle:?}"
        );
        assert!((middle.horizontal_distance(position(PLACE)) - OFF_MIDDLE_M).abs() < 1e-3);
        let centred = Encounter {
            position: PLACE,
            detection_radius_m: Some(RADIUS_M),
            ..Encounter::default()
        };
        assert_eq!(volume_middle(&centred), position(PLACE));
    }

    /// Build 25810808 `WorldEvent_09A_M5_WaveEvent`: `Wave_00 - Wait for Players` waits for
    /// a slice entity to go off, which no stage action does. In the open world a player in the
    /// volume ends the wait; an instance's script still waits.
    #[test]
    fn an_open_world_wait_for_an_entity_no_stage_changes_ends_with_a_player_in_the_volume() {
        const START_TRIGGER: u64 = 23_997_448_385_935;
        let wait = Stage {
            name: "Wave_00 - Wait for Players".to_owned(),
            objectives: vec![objective(
                ObjectiveSpec::EntityActiveState {
                    entity: START_TRIGGER,
                    on_activated: false,
                    on_deactivated: true,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            name: "WorldEvent_WaveEvent".to_owned(),
            position: PLACE,
            auto_activate: true,
            grace_period_s: GRACE_S,
            detection_radius_m: Some(RADIUS_M),
            top_stages: vec![0],
            stages: vec![wait],
            ..Encounter::default()
        };
        let mut host = Host::default();
        let mut instance = DungeonRun::new(Uuid::nil(), script(vec![encounter.clone()]));
        let mut open = DungeonRun::of_open_world(script(vec![encounter]), open_rules(), &|_| false);
        for tick in 0..4 {
            instance.tick(&mut host, &view(&[PLACE]), &[], T0 + tick);
            open.tick(&mut host, &view(&[PLACE]), &[], T0 + tick);
        }
        assert_eq!(stage_status(&instance, 0), StageStatus::Running);
        assert_eq!(stage_status(&open, 0), StageStatus::Done);
    }

    #[test]
    fn an_open_world_encounter_runs_while_a_player_is_near_and_comes_back_after_its_end() {
        // Retail `12-8_demonstorm`: the storm priest shows `Spawn` when the player comes
        // within 84 m of him.
        const NEAR_M: f32 = 100.0;
        const RESPAWN_MS: u64 = 60_000;
        let rules = OpenWorldRules {
            near_m: NEAR_M,
            respawn_ms: RESPAWN_MS,
        };
        let far = [PLACE[0] + NEAR_M * 3.0, PLACE[1], PLACE[2]];
        let mut run = DungeonRun::of_open_world(script(vec![boss_encounter()]), rules, &|_| false);
        let mut host = Host::default();
        run.tick(&mut host, &view(&[far]), &[], T0);
        run.tick(&mut host, &view(&[far]), &[], T0 + 1);
        assert!(host.spawned.is_empty(), "no player is near");
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3);
        assert_eq!(host.spawned, [(BOSS_VITALS.to_owned(), PLACE)]);
        // Every player leaves for the grace period: its mobs go and it waits again.
        let left = T0 + 4;
        run.tick(&mut host, &view(&[far]), &[], left);
        assert!(host.removed.is_empty(), "the grace period runs");
        run.tick(
            &mut host,
            &view(&[far]),
            &[],
            left + u64::from(GRACE_S) * MS_PER_S,
        );
        assert_eq!(host.removed, [1]);
        // A player comes back: it starts again; another sim's cell takes it away.
        let back = left + u64::from(GRACE_S) * MS_PER_S + 1;
        run.tick(&mut host, &view(&[PLACE]), &[], back);
        run.tick(&mut host, &view(&[PLACE]), &[], back + 1);
        assert_eq!(host.spawned.len(), 2);
        run.tick(&mut host, &view(&[PLACE]), &[false], back + 2);
        assert_eq!(host.removed, [1, 2], "an encounter of another sim's cell");
        // It runs to its end, and starts again after the respawn time.
        run.tick(&mut host, &view(&[PLACE]), &[], back + 3);
        run.tick(&mut host, &view(&[PLACE]), &[], back + 4);
        let mut events = view(&[PLACE]);
        events.events.push((3, "Intro2_Complete".to_owned()));
        run.tick(&mut host, &events, &[], back + 5);
        host.kill(BOSS_VITALS);
        let outcomes = run.tick(&mut host, &view(&[PLACE]), &[], back + 6);
        assert!(outcomes.contains(&ScriptOutcome::EncounterDone(0)));
        let spawned = host.spawned.len();
        run.tick(&mut host, &view(&[PLACE]), &[], back + 7);
        assert_eq!(host.spawned.len(), spawned, "it waits for its respawn time");
        run.tick(&mut host, &view(&[PLACE]), &[], back + 7 + RESPAWN_MS);
        run.tick(&mut host, &view(&[PLACE]), &[], back + 8 + RESPAWN_MS);
        run.tick(&mut host, &view(&[PLACE]), &[], back + 9 + RESPAWN_MS);
        assert_eq!(host.spawned.len(), spawned + 1, "it starts again");
    }

    /// Game VM 2026-11-28 (`WorldEvent_SpawnGroup_Enc_1625_LegionAttack`): the encounter reset
    /// in its clean-up stage, after its fight was won, because the player stood outside.
    #[test]
    fn a_won_open_world_encounter_ends_though_every_player_left_in_its_clean_up() {
        const NEAR_M: f32 = 100.0;
        const CLEANUP_S: u32 = 3;
        let rules = OpenWorldRules {
            near_m: NEAR_M,
            respawn_ms: 60_000,
        };
        let far = [PLACE[0] + NEAR_M * 3.0, PLACE[1], PLACE[2]];
        let fight = Stage {
            name: "Wave_01: Interact with IO".to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                locations: vec![PLACE],
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(0),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let cleanup = Stage {
            name: "Wave_03 - Cleanup".to_owned(),
            objectives: vec![objective(ObjectiveSpec::InvasionWave, CLEANUP_S, true)],
            ..Stage::default()
        };
        let encounter = Encounter {
            position: PLACE,
            auto_activate: true,
            grace_period_s: GRACE_S,
            top_stages: vec![0, 1],
            stages: vec![fight, cleanup],
            targets: vec![Target {
                name: "StartObject".to_owned(),
                slices: vec![TargetSlice {
                    path: format!("slices/quest/{START_OBJECT}encstart.dynamicslice"),
                    ..TargetSlice::default()
                }],
            }],
            ..Encounter::default()
        };
        assert!(!only_timed_stages_left(
            &encounter,
            &EncounterRun {
                stages: vec![StageRun::default(); 2],
                ..EncounterRun::default()
            }
        ));
        let mut run = DungeonRun::of_open_world(script(vec![encounter]), rules, &|slice| {
            slice.contains(START_OBJECT)
        });
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(stage_status(&run, 0), StageStatus::Running);
        host.health.clear();
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3);
        assert_eq!(stage_status(&run, 0), StageStatus::Done);
        // Every player leaves for longer than the grace period: the clean-up runs on.
        let left = T0 + 4;
        let grace_ms = u64::from(GRACE_S) * MS_PER_S;
        let cleanup_ms = u64::from(CLEANUP_S) * MS_PER_S;
        run.tick(&mut host, &view(&[far]), &[], left);
        let mut outcomes = run.tick(&mut host, &view(&[far]), &[], left + grace_ms);
        assert_ne!(run.encounters[0].status, EncounterStatus::Idle, "no reset");
        outcomes.extend(run.tick(&mut host, &view(&[far]), &[], left + grace_ms + cleanup_ms));
        outcomes.extend(run.tick(
            &mut host,
            &view(&[far]),
            &[],
            left + grace_ms + cleanup_ms + 1,
        ));
        assert!(outcomes.contains(&ScriptOutcome::EncounterDone(0)));
    }

    #[test]
    fn a_mob_slice_with_its_own_encounter_shows_a_card_until_its_mobs_are_dead() {
        const CARD: u64 = 1;
        let path = format!("slices/dg_enc_{NESTED_ENCOUNTER}.dynamicslice");
        let mut encounter = boss_encounter();
        encounter.targets[BOSS].slices[0].path.clone_from(&path);
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(
            host.spawned,
            [(path, PLACE), (BOSS_VITALS.to_owned(), PLACE)]
        );
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert!(host.removed.is_empty(), "its mob lives");
        host.kill(BOSS_VITALS);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3);
        assert_eq!(host.removed, [CARD]);
    }

    #[test]
    fn a_spawn_of_a_nested_encounter_slice_makes_each_of_its_mobs() {
        // The storm priest's minion portal: one spawn of the nested encounter slice makes its
        // two swarmers (retail `12-9_demonstorm2`: two `Corruption_Swarmer_Chaplain_Minion` at
        // 121.0 s and 122.3 s, two more 15 s later).
        const PER_PORTAL: u32 = 2;
        let mut encounter = boss_encounter();
        for target in &mut encounter.targets {
            for slice in &mut target.slices {
                slice.mobs_per_spawn = PER_PORTAL;
            }
        }
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(host.spawned.len(), PER_PORTAL as usize);
    }

    /// The extraction's survive stage: its area spawner's mobs stand at its points turned with
    /// the encounter, a dead one comes back at its point after the shortest respawn time while
    /// the stage runs (its wave is never "all dead"), and none comes back after the stage's 60 s.
    #[test]
    fn an_area_spawner_refills_its_points_while_its_stage_runs() {
        const LIVE: u32 = 2;
        const SURVIVE_S: u32 = 60;
        const SHORTEST_S: f32 = 2.0;
        const TURN_DEG: f32 = 90.0;
        let survive = Stage {
            name: "Wave_02 - Survive".to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                locations: vec![PLACE],
                ..Spawn::default()
            }],
            objectives: vec![objective(ObjectiveSpec::InvasionWave, SURVIVE_S, true)],
            ..Stage::default()
        };
        let mut fodder = target(ADD_VITALS);
        fodder.slices[0].mobs_per_spawn = LIVE;
        fodder.slices[0].refill = Some(nw_world::dungeon_scripts::AreaRefill {
            respawn_s: [SHORTEST_S, 7.0],
            points: vec![[1.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
        });
        let encounter = Encounter {
            name: "EncounterExtraction".to_owned(),
            position: PLACE,
            yaw_deg: TURN_DEG,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![survive],
            targets: vec![fodder],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(host.spawned.len(), LIVE as usize);
        let first = host.spawned[0].1;
        let expected = turned_point([1.0, 0.0, 0.0], PLACE, TURN_DEG);
        assert!(
            (first[0] - expected[0]).abs() < 1e-3 && (first[1] - expected[1]).abs() < 1e-3,
            "a point turns with the encounter: {first:?} against {expected:?}"
        );
        host.kill(ADD_VITALS);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Running,
            "never all dead"
        );
        let comeback = T0 + 2 + seconds_to_ms(SHORTEST_S);
        run.tick(&mut host, &view(&[PLACE]), &[], comeback - 1);
        assert_eq!(host.spawned.len(), LIVE as usize, "not before its time");
        run.tick(&mut host, &view(&[PLACE]), &[], comeback);
        assert_eq!(host.spawned.len(), 2 * LIVE as usize, "both come back");
        assert_eq!(host.spawned[LIVE as usize].1, first, "at their points");
        let end = T0 + 1 + u64::from(SURVIVE_S) * MS_PER_S;
        host.kill(ADD_VITALS);
        run.tick(&mut host, &view(&[PLACE]), &[], end);
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Done,
            "it ends at its time"
        );
        run.tick(&mut host, &view(&[PLACE]), &[], end + 10 * MS_PER_S);
        assert_eq!(
            host.spawned.len(),
            2 * LIVE as usize,
            "no comeback after the stage"
        );
    }

    /// The extraction's falling debris: the survive stage's hazard spawner keeps three debris
    /// objects at its points; each gives its stun to a player in its 1.2 m sphere once between
    /// 4.0 and 4.6 s, ends it at 4.6 s, goes at 6.5 s and comes back after its respawn time.
    #[test]
    fn a_hazard_spawner_keeps_its_objects_and_stuns_once_while_their_area_is_on() {
        use nw_world::dungeon_scripts::{AreaRefill, EffectArea, HazardObject};
        const LIVE: u32 = 3;
        const SURVIVE_S: u32 = 60;
        const SHORTEST_S: f32 = 0.1;
        const PLAYER: u64 = 7_000;
        const ON_MS: u64 = 4_000;
        const OFF_MS: u64 = 4_600;
        const LIFE_MS: u64 = 6_500;
        let survive = Stage {
            name: "Wave_02 - Survive".to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                locations: vec![PLACE],
                ..Spawn::default()
            }],
            objectives: vec![objective(ObjectiveSpec::InvasionWave, SURVIVE_S, true)],
            ..Stage::default()
        };
        let points = vec![[1.0, 0.0, 0.0], [0.0, 5.0, 0.0], [-5.0, 0.0, 0.0]];
        let spawner = Target {
            name: "slices/catacombs/test_sustainwave_hazard.dynamicslice".to_owned(),
            slices: vec![TargetSlice {
                path: "slices/catacombs/test_sustainwave_hazard.dynamicslice".to_owned(),
                mobs_per_spawn: LIVE,
                refill: Some(AreaRefill {
                    respawn_s: [SHORTEST_S, 7.0],
                    points: points.clone(),
                }),
                hazard: Some(HazardObject {
                    slice: format!("slices/catacombs/test_{HAZARD_OBJECT}.dynamicslice"),
                    life_s: 6.5,
                    areas: vec![EffectArea {
                        effects: vec!["Stunned_Afflict".to_owned()],
                        radius_m: 1.2,
                        on_s: 4.0,
                        off_s: 4.6,
                    }],
                }),
                ..TargetSlice::default()
            }],
        };
        let encounter = Encounter {
            name: "EncounterExtraction".to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![survive],
            targets: vec![spawner],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        let first_point = turned_point(points[0], PLACE, 0.0);
        host.players = vec![(PLAYER, first_point)];
        let mut now = T0;
        while host.spawned.is_empty() && now < T0 + MS_PER_S {
            run.tick(&mut host, &view(&[PLACE]), &[], now);
            now += 1;
        }
        let spawned_ms = now - 1;
        assert_eq!(host.spawned.len(), LIVE as usize, "three debris at once");
        assert!(
            host.spawned
                .iter()
                .all(|(slice, _)| slice.contains(HAZARD_OBJECT)),
            "{:?}",
            host.spawned
        );
        let at = |offset_ms: u64| spawned_ms + offset_ms;
        run.tick(&mut host, &view(&[PLACE]), &[], at(ON_MS - 1));
        assert!(host.afflicted.is_empty(), "not before the area is on");
        run.tick(&mut host, &view(&[PLACE]), &[], at(ON_MS));
        assert_eq!(
            host.afflicted,
            [PLAYER],
            "by the one debris over the player"
        );
        run.tick(&mut host, &view(&[PLACE]), &[], at(ON_MS + 300));
        assert_eq!(host.afflicted, [PLAYER], "once");
        assert!(host.ended.is_empty(), "not before the area is off");
        run.tick(&mut host, &view(&[PLACE]), &[], at(OFF_MS));
        assert_eq!(host.ended, [PLAYER], "the stun ends with the area");
        run.tick(&mut host, &view(&[PLACE]), &[], at(LIFE_MS));
        assert_eq!(
            host.removed.len(),
            LIVE as usize,
            "the debris goes at its end"
        );
        let comeback = at(LIFE_MS) + seconds_to_ms(SHORTEST_S);
        run.tick(&mut host, &view(&[PLACE]), &[], comeback - 1);
        assert_eq!(
            host.spawned.len(),
            LIVE as usize,
            "not before its respawn time"
        );
        run.tick(&mut host, &view(&[PLACE]), &[], comeback);
        assert_eq!(
            host.spawned.len(),
            2 * LIVE as usize,
            "each comes back at its point"
        );
        assert_eq!(host.spawned[LIVE as usize].1, host.spawned[0].1);
    }

    /// A slice whose area spawner names a mixed alias rolls each of its mobs, and each comeback,
    /// over the alias's mobs by their weights (the survive wave's six kinds).
    #[test]
    fn an_area_spawner_rolls_each_mob_over_its_alias_by_weight() {
        use nw_world::dungeon_scripts::AliasMob;
        const LIVE: u32 = 2;
        const GHOUL: &str = "Lost_FeralGhoul_Catacombs";
        const BLOODBEAST_PERCENT: u32 = 80;
        const GHOUL_PERCENT: u32 = 60;
        let alias_mob = |vitals: &str, percent: u32| AliasMob {
            mob: TargetMob {
                vitals_id: vitals.to_owned(),
                category_id: String::new(),
                level: LEVEL,
                buckets: None,
            },
            percent,
        };
        let mut fodder = target(ADD_VITALS);
        fodder.slices[0].mobs_per_spawn = LIVE;
        fodder.slices[0].refill = Some(nw_world::dungeon_scripts::AreaRefill {
            respawn_s: [2.0, 2.0],
            points: vec![[1.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
        });
        fodder.slices[0].alias_mobs = vec![
            alias_mob(ADD_VITALS, BLOODBEAST_PERCENT),
            alias_mob(GHOUL, GHOUL_PERCENT),
        ];
        let encounter = Encounter {
            name: "EncounterExtraction".to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![Stage {
                spawns: vec![Spawn {
                    target: 0,
                    count: 1,
                    locations: vec![PLACE],
                    ..Spawn::default()
                }],
                objectives: vec![objective(ObjectiveSpec::InvasionWave, 60, true)],
                ..Stage::default()
            }],
            targets: vec![fodder],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        // The slice roll, then one alias roll per mob: below 80 the first kind, else the second.
        let mut host = Host {
            rolls: [0, BLOODBEAST_PERCENT - 1, BLOODBEAST_PERCENT].into(),
            ..Host::default()
        };
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let kinds: Vec<&str> = host.spawned.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(kinds, [ADD_VITALS, GHOUL]);
        host.kill(ADD_VITALS);
        host.kill(GHOUL);
        // Two waits, then the comebacks' alias rolls.
        host.rolls = [0, 0, BLOODBEAST_PERCENT + GHOUL_PERCENT - 1, 0].into();
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2 + seconds_to_ms(2.0));
        let comebacks: Vec<&str> = host.spawned[LIVE as usize..]
            .iter()
            .map(|(id, _)| id.as_str())
            .collect();
        assert_eq!(
            comebacks,
            [GHOUL, ADD_VITALS],
            "each comeback rolls its own kind"
        );
    }

    #[test]
    fn the_intro_ends_at_its_time_limit_without_its_event() {
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter()]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(stage_status(&run, 2), StageStatus::Running);
        let limit = u64::from(INTRO_S) * MS_PER_S;
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2 + limit);
        assert_eq!(stage_status(&run, 2), StageStatus::Done);
        host.phase.insert(1, 3);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3 + limit);
        assert_eq!(
            stage_status(&run, 3),
            StageStatus::Done,
            "phase 3 ends the fight"
        );
    }

    /// What a level script does when it brings `encounter`.
    fn brings(encounter: &Encounter) -> (usize, LevelAction) {
        const HEALTHY: u32 = 1;
        let brought = LevelAction::Spawn {
            object: lowercase_crc32(&encounter.name),
            state: HEALTHY,
            slice: None,
        };
        (0, brought)
    }

    /// What it does when the players lost the fight of `encounter`.
    fn starts_over(encounter: &Encounter) -> (usize, LevelAction) {
        let name = lowercase_crc32(&encounter.name);
        (0, LevelAction::ResetEncounter(name))
    }

    /// A run of `encounter` in a level whose script brought it.
    fn scripted(encounter: Encounter) -> DungeonRun {
        let brought = brings(&encounter);
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        run.wait_for_script();
        run.follow_script(&[brought], false);
        run
    }

    /// Retail: a boss stands by the dead with its old health until its script resets it, and a room
    /// that no script resets keeps its state.
    #[test]
    fn only_its_script_starts_a_lost_fight_over() {
        let boss = boss_encounter();
        let over = starts_over(&boss);
        let mut run = scripted(boss);
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(host.spawned.len(), 1);
        let long = 2 * u64::from(GRACE_S) * MS_PER_S;
        run.tick(&mut host, &view(&[]), &[], T0 + 2);
        run.tick(&mut host, &view(&[]), &[], T0 + 2 + long);
        run.tick(&mut host, &view(&[SHRINE]), &[], T0 + 3 + long);
        assert!(host.removed.is_empty(), "the boss stands by the dead");
        run.follow_script(&[over], false);
        run.tick(&mut host, &view(&[SHRINE]), &[], T0 + 4 + long);
        assert_eq!(host.removed, [1], "the boss goes");
        assert_eq!(run.encounters[0].status, EncounterStatus::Idle);
        assert!(run.stands(0), "the encounter stays in the level");
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 5 + long);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 6 + long);
        assert_eq!(host.spawned.len(), 2, "it starts again");
        assert_eq!(host.removed, [1], "one time");
    }

    /// A level whose script does not run: the grace period resets a wipe once, and nothing stands
    /// again beside the dead.
    #[test]
    fn without_a_script_the_grace_period_resets_a_wipe() {
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter()]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let grace = u64::from(GRACE_S) * MS_PER_S;
        run.tick(&mut host, &view(&[]), &[], T0 + 2);
        run.tick(&mut host, &view(&[]), &[], T0 + 1 + grace);
        assert!(host.removed.is_empty(), "not before its time");
        for later in [2, 3, 4 + grace] {
            run.tick(&mut host, &view(&[]), &[], T0 + later + grace);
        }
        assert_eq!((host.spawned.len(), host.removed.len()), (1, 1));
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 5 + 2 * grace);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 6 + 2 * grace);
        assert_eq!((host.spawned.len(), host.removed.len()), (2, 1));
    }

    /// A place out of the volume of [`boss_encounter`].
    const SHRINE: [f32; 3] = [PLACE[0] + 200.0, PLACE[1], PLACE[2]];
    const BEN: u64 = 2;

    /// The three waves of `EncounterDock1` of `DungeonEbonscale00`: 55 s each, a success at the
    /// time limit.
    #[test]
    fn the_dead_win_no_timed_stage() {
        const WAVE_S: u32 = 55;
        let wave = |name: &str| Stage {
            name: name.to_owned(),
            spawns: vec![Spawn {
                target: BOSS,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![objective(ObjectiveSpec::InvasionWave, WAVE_S, true)],
            ..Stage::default()
        };
        let encounter = Encounter {
            stages: ["Wave_1", "Wave_2", "Wave_3"].map(wave).to_vec(),
            top_stages: vec![0, 1, 2],
            ..boss_encounter()
        };
        let mut run = scripted(encounter);
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(host.spawned.len(), 1, "the first wave");
        let all_waves_ms = 4 * u64::from(WAVE_S) * MS_PER_S;
        let one_back = |at| ScriptView {
            dead: vec![BEN],
            ..view(&[at])
        };
        for (seen, at) in [
            (view(&[]), T0 + 2),
            (view(&[]), T0 + all_waves_ms),
            (one_back(SHRINE), T0 + all_waves_ms + 1),
        ] {
            assert!(run.tick(&mut host, &seen, &[], at).is_empty(), "no win");
            assert_eq!(run.encounters[0].top, 0, "the wave stands by the dead");
        }
        assert_eq!(host.spawned.len(), 1, "no wave comes");
        // the last tick before the fall was 1 ms after the start of the wave
        let back = T0 + all_waves_ms + 2;
        let ends = back + u64::from(WAVE_S) * MS_PER_S - 1;
        for (seen, name) in [
            (one_back(PLACE), "one fights on"),
            (view(&[SHRINE]), "nobody is dead any more"),
        ] {
            let mut run = run.clone();
            let mut host = Host {
                health: host.health.clone(),
                ..Host::default()
            };
            run.tick(&mut host, &seen, &[], back);
            assert_eq!(run.encounters[0].top, 0, "{name}: the wave goes on");
            let started = run.stage_started_ms(1, "Wave_1");
            assert_eq!(started, Some(back - 1), "{name}: the new start");
            run.tick(&mut host, &seen, &[], ends - 1);
            assert_eq!(run.encounters[0].top, 0, "{name}: it has its time left");
            run.tick(&mut host, &seen, &[], ends);
            assert_eq!(run.encounters[0].top, 1, "{name}: the time is over");
            assert!(host.removed.is_empty());
        }
    }

    /// a script that counts a lost fight leaves the encounters alone that the players won
    #[test]
    fn a_won_encounter_hears_no_reset() {
        let kill = Stage {
            spawns: vec![Spawn {
                target: BOSS,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(BOSS),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            stages: vec![kill],
            top_stages: vec![0],
            ..boss_encounter()
        };
        let over = starts_over(&encounter);
        let mut run = scripted(encounter);
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let boss = host.spawned[0].0.clone();
        host.kill(&boss);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(run.encounters[0].status, EncounterStatus::Done);
        run.follow_script(&[over], false);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3);
        assert_eq!(run.encounters[0].status, EncounterStatus::Done);
        assert_eq!(host.spawned.len(), 1, "no second boss");
    }

    /// The boss dies of its poison a second after the last player: the fight is won, and what comes
    /// after it does not wait for a player.
    #[test]
    fn a_boss_that_dies_after_the_last_player_is_won() {
        let kill = Stage {
            name: "Boss".to_owned(),
            spawns: vec![Spawn {
                target: BOSS,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(BOSS),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let reward = Stage {
            name: "Reward".to_owned(),
            objectives: vec![objective(
                ObjectiveSpec::EncounterEvent {
                    event: "Reward_Taken".to_owned(),
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            stages: vec![kill, reward],
            top_stages: vec![0, 1],
            ..boss_encounter()
        };
        let mut run = scripted(encounter);
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let boss = host.spawned[0].0.clone();
        run.tick(&mut host, &view(&[]), &[], T0 + 2);
        host.kill(&boss);
        run.tick(&mut host, &view(&[]), &[], T0 + 2 + MS_PER_S);
        assert_eq!(
            [stage_status(&run, 0), stage_status(&run, 1)],
            [StageStatus::Done, StageStatus::Running],
            "won by the poison"
        );
        assert!(host.removed.is_empty(), "no reset");
    }

    /// `upyr_morgaine` came new within 0.1 s of the death: her script counts the living only.
    #[test]
    fn an_encounter_reset_at_the_death_stands_again_beside_the_dead() {
        let event = |encounter: &Encounter| ScriptView {
            events: vec![(1, encounter.reset_event.clone())],
            ..view(&[])
        };
        for by_event in [false, true] {
            let encounter = Encounter {
                reset_event: "Reset_Encounter".to_owned(),
                ..boss_encounter()
            };
            let (over, sent) = (starts_over(&encounter), event(&encounter));
            let mut run = scripted(encounter);
            let mut host = Host::default();
            run.tick(&mut host, &view(&[PLACE]), &[], T0);
            run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
            let death = if by_event {
                sent
            } else {
                run.follow_script(&[over], false);
                view(&[])
            };
            run.tick(&mut host, &death, &[], T0 + 2);
            assert_eq!(host.removed, [1], "at the death");
            for at in 3..6 {
                run.tick(&mut host, &view(&[]), &[], T0 + at);
            }
            run.tick(&mut host, &view(&[PLACE]), &[], T0 + 6);
            assert_eq!(host.spawned.len(), 2, "it stands again beside the dead");
            assert_eq!(host.removed, [1], "one time");
        }
    }

    /// A lone player goes down, and a potion or a friend gets him up again: the fight goes on.
    #[test]
    fn a_downed_player_resets_no_encounter() {
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter()]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let down = ScriptView {
            downed: vec![FIRST_PLAYER],
            dead: Vec::new(),
            ..view(&[])
        };
        run.tick(&mut host, &down, &[], T0 + 2);
        let long = 2 * u64::from(GRACE_S) * MS_PER_S;
        run.tick(&mut host, &down, &[], T0 + 2 + long);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3 + long);
        assert!(host.removed.is_empty());
    }

    #[test]
    fn a_kill_wave_counts_its_own_mobs_when_its_target_names_other_slices() {
        let wave = Stage {
            name: "Wave_01 - Objective: Kill Wave".to_owned(),
            spawns: vec![Spawn {
                target: ADDS,
                count: 2,
                delay_s: 1,
                locations: vec![[1.0, 2.0, 3.0]],
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(BOSS),
                    required: 2,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let cleanup = Stage {
            name: "Wave_03 - Cleanup".to_owned(),
            objectives: vec![objective(ObjectiveSpec::InvasionWave, 3, true)],
            ..Stage::default()
        };
        let encounter = Encounter {
            auto_activate: false,
            top_stages: vec![0, 1],
            stages: vec![wave, cleanup],
            ..boss_encounter()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[[0.0; 3]]), &[], T0);
        assert_eq!(
            run.encounters[0].status,
            EncounterStatus::Idle,
            "no player near"
        );
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert!(host.spawned.is_empty(), "the spawn waits for its delay");
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2 + MS_PER_S);
        assert_eq!(host.spawned.len(), 2);
        assert!(host.spawned.iter().all(|(_, at)| *at == [1.0, 2.0, 3.0]));
        host.kill(ADD_VITALS);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3 + MS_PER_S);
        assert_eq!(stage_status(&run, 0), StageStatus::Done);
        assert_eq!(stage_status(&run, 1), StageStatus::Running);
        let outcomes = run.tick(&mut host, &view(&[PLACE]), &[], T0 + 4 + 4 * MS_PER_S);
        assert!(outcomes.contains(&ScriptOutcome::Completed));
    }

    #[test]
    fn a_failure_objective_fails_its_stage_and_resets_the_encounter() {
        let mut encounter = boss_encounter();
        encounter.stages[0].objectives.push(StageObjective {
            time_limit_s: 0,
            succeed_on_timeout: false,
            failure: true,
            kind: ObjectiveSpec::EncounterEvent {
                event: "Defeat".to_owned(),
            },
        });
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let mut events = view(&[PLACE]);
        events.events.push((1, "Defeat".to_owned()));
        run.tick(&mut host, &events, &[], T0 + 2);
        assert_eq!(run.encounters[0].status, EncounterStatus::Idle);
        assert_eq!(host.removed, [1]);
    }

    #[test]
    fn end_actions_remove_the_stages_mobs_and_note_entity_events() {
        let mut encounter = boss_encounter();
        encounter.stages[0].end_actions = vec![
            StageAction::KillSpawns,
            StageAction::EntityEvent {
                entity: 7,
                event: EVENT_ACTIVATE,
                recursive: false,
                local_player_only: false,
            },
        ];
        encounter.stages[0].objectives = vec![objective(
            ObjectiveSpec::EncounterEvent {
                event: "Fight_Complete".to_owned(),
            },
            0,
            false,
        )];
        encounter.stages[0].child_stages_optional = true;
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let mut events = view(&[PLACE]);
        events.events.push((1, "Fight_Complete".to_owned()));
        run.tick(&mut host, &events, &[], T0 + 2);
        assert_eq!(host.removed, [1], "the living boss goes with its stage");
        assert!(
            run.encounters[0]
                .entity_events
                .contains(&(7, EVENT_ACTIVATE, T0 + 2))
        );
    }

    /// The mobs of a breach-like target: one slice per difficulty (`_dt1` twice, `_dt2`), as the
    /// corrupted breaches' aliases list them, and a wave slice with a mob per difficulty.
    fn breach_targets() -> Vec<Target> {
        let tier = |difficulty: u32, vitals: &str| TargetSlice {
            path: format!("slices/characters/corruption_swarmer_dt{difficulty}.dynamicslice"),
            percent: 100,
            difficulty: Some(difficulty),
            mob: Some(TargetMob {
                vitals_id: vitals.to_owned(),
                category_id: String::new(),
                level: LEVEL,
                buckets: None,
            }),
            ..TargetSlice::default()
        };
        let wave = TargetSlice {
            path: "slices/darkness/events/general/darkness_ai_swarmer_wander_00.dynamicslice"
                .to_owned(),
            mob: Some(TargetMob {
                vitals_id: SWARMER_DT1.to_owned(),
                category_id: String::new(),
                level: LEVEL,
                buckets: None,
            }),
            difficulty_mobs: [(2, SWARMER_DT2), (3, SWARMER_DT3)]
                .into_iter()
                .map(|(difficulty, vitals)| {
                    (
                        difficulty,
                        TargetMob {
                            vitals_id: vitals.to_owned(),
                            category_id: String::new(),
                            level: LEVEL,
                            buckets: None,
                        },
                    )
                })
                .collect(),
            ..TargetSlice::default()
        };
        vec![
            Target {
                name: "alias_darkness_corruption_swarmer.aliasasset".to_owned(),
                slices: vec![
                    tier(1, SWARMER_DT1),
                    tier(1, SWARMER_DT1),
                    tier(2, SWARMER_DT2),
                ],
            },
            Target {
                name: "darkness_ai_swarmer_wander_00.dynamicslice".to_owned(),
                slices: vec![wave],
            },
        ]
    }

    const SWARMER_DT1: &str = "Corruption_Swarmer_DT1";
    const SWARMER_DT2: &str = "Corruption_Swarmer_DT2";
    const SWARMER_DT3: &str = "Corruption_Swarmer_DT3";
    const GROUP: &str = "coatgen/test/darkness_spawngroup_minor_master_1.dynamicslice#7";
    const DT2_EVENT: &str = "Darkness_Minor_DT2_T1";
    const GLOBAL_EVENT: &str = "Darkness_Any_GlobalSuccess";

    /// A breach of the group at `place` and `difficulty`: its one stage spawns one of each
    /// target and ends when the first target's mob dies.
    fn breach(place: [f32; 3], difficulty: u32) -> Encounter {
        Encounter {
            name: "Darkness_SpawnGroup_Minor_Master".to_owned(),
            position: place,
            auto_activate: true,
            grace_period_s: GRACE_S,
            detection_radius_m: Some(RADIUS_M),
            top_stages: vec![0],
            stages: vec![Stage {
                name: "Wave_01 - Objective".to_owned(),
                spawns: [0, 1]
                    .into_iter()
                    .map(|target| Spawn {
                        target,
                        count: 1,
                        ..Spawn::default()
                    })
                    .collect(),
                objectives: vec![objective(
                    ObjectiveSpec::SliceDestroyed {
                        target: Some(0),
                        required: 1,
                    },
                    0,
                    false,
                )],
                ..Stage::default()
            }],
            targets: breach_targets(),
            spawn_group: Some(GROUP.to_owned()),
            difficulty: Some(difficulty),
            rewards: Some(nw_world::level_script::DifficultyRewards {
                radius_m: 500.0,
                events: vec!["Darkness_Minor_DT1_T1".to_owned(), DT2_EVENT.to_owned()],
                global_event: GLOBAL_EVENT.to_owned(),
            }),
            ..Encounter::default()
        }
    }

    fn open_rules() -> OpenWorldRules {
        OpenWorldRules {
            near_m: 100.0,
            respawn_ms: 60_000,
        }
    }

    #[test]
    fn an_encounter_runs_only_in_its_time_of_day() {
        use nw_world::time_of_day::{TimeOfDayPoints, TimedSlicePath};

        use crate::world::day_night::TimedPlaces;
        use crate::world::day_night::tests::{DAY_MS, NIGHT_MS, NIGHT_ONLY};
        use crate::world::tests::{table, world_with_spawns};
        const HAUNT: &str =
            "slices/worldevents/brightwood/enc_worldevent_brightwood_walshamhaunt_00.dynamicslice";
        let haunt = Encounter {
            slice: HAUNT.to_owned(),
            ..boss_encounter()
        };
        let run =
            DungeonRun::of_open_world(script(vec![boss_encounter(), haunt]), open_rules(), &|_| {
                false
            });
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a"])).expect("table");
        world.ids.time_change_time = 0;
        let level = nw_world::WorldFile {
            time_of_day: TimeOfDayPoints {
                slices: vec![TimedSlicePath {
                    slice: HAUNT.to_owned(),
                    window: NIGHT_ONLY,
                }],
                ..TimeOfDayPoints::default()
            },
            ..nw_world::WorldFile::default()
        };
        world.content = std::sync::Arc::new(crate::player_content::PlayerContent {
            time_of_day: TimedPlaces::of(&level),
            ..(*world.content).clone()
        });
        world.server_ms = DAY_MS;
        assert_eq!(
            world.runs_here(&run, DAY_MS),
            [true, false],
            "the haunt waits for the night"
        );
        world.server_ms = NIGHT_MS;
        assert_eq!(world.runs_here(&run, NIGHT_MS), [true, true]);
    }

    /// A world boss encounter whose spawner names a schedule waits while the schedule is
    /// closed (the 12 bosses of one Brightwood point ran at once before); a game master's
    /// opening lets it run, and one that runs keeps running once the schedule closes.
    #[test]
    fn a_world_boss_runs_only_in_its_schedule() {
        use crate::world::tests::{table, world_with_spawns};
        const NOW_MS: u64 = 1_800_000_000_000;
        const ONE_HOUR: u64 = 1;
        const SCHEDULE: &str = "Admiral2";
        let admiral = Encounter {
            name: "WorldBoss_SpawnGroup_BRIGHTWOOD_Admiral2".to_owned(),
            schedule: Some(nw_world::level_script::ScheduleConstraint {
                schedule: SCHEDULE.to_owned(),
                invert: false,
            }),
            ..boss_encounter()
        };
        let mut run = DungeonRun::of_open_world(
            script(vec![boss_encounter(), admiral]),
            open_rules(),
            &|_| false,
        );
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a"])).expect("table");
        assert_eq!(world.runs_here(&run, NOW_MS), [true, false]);
        world.open_schedule(SCHEDULE, ONE_HOUR, NOW_MS);
        assert_eq!(world.runs_here(&run, NOW_MS), [true, true]);
        run.encounters[1].status = EncounterStatus::Running;
        world.open_schedule(SCHEDULE, 0, NOW_MS);
        assert_eq!(
            world.runs_here(&run, NOW_MS),
            [true, true],
            "a running boss fight goes on"
        );
    }

    /// `WorldEvent_Stinky_Spawner` and `WorldEvent_Stinky_Spawner_Night` spawn one encounter
    /// slice: by day the one runs, by night the other, and a running one goes when its time ends
    /// (`m_despawnOnTimeEnd`). Retail showed Stinky on the night spawner's location (11626.5 4570.9)
    /// in the night phase (`MOUNT-cap3`).
    #[test]
    fn an_encounter_runs_only_in_the_time_of_day_of_its_spawner() {
        use crate::world::tests::{table, world_with_spawns};
        const NOW_MS: u64 = 1_800_000_000_000;
        let window = |day| {
            Some(nw_world::time_of_day::TimeOfDay {
                day,
                night: !day,
                despawn_on_end: true,
                ..nw_world::time_of_day::TimeOfDay::default()
            })
        };
        let stinky = |day| Encounter {
            time_of_day: window(day),
            ..boss_encounter()
        };
        let mut run = DungeonRun::of_open_world(
            script(vec![stinky(true), stinky(false)]),
            open_rules(),
            &|_| false,
        );
        for encounter in &mut run.encounters {
            encounter.status = EncounterStatus::Running;
        }
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a"])).expect("table");
        let day = world.day_phase() == nw_messages::DAY_PHASE;

        assert_eq!(world.runs_here(&run, NOW_MS), [day, !day]);
    }

    /// The master `WorldEvent_SpawnGroup_Single_Master_JumpScareGhost_00` has a luck of 1 %.
    #[test]
    fn an_encounter_starts_only_by_a_throw_that_succeeds() {
        use crate::world::tests::{table, world_with_spawns};
        const NOW_MS: u64 = 1_800_000_000_000;
        let scare = |percent| Encounter {
            luck: Some(nw_world::level_script::SpawnLuck {
                percent,
                again_s: 300.0,
            }),
            ..boss_encounter()
        };
        let mut run = DungeonRun::of_open_world(
            script(vec![boss_encounter(), scare(0.0), scare(100.0)]),
            open_rules(),
            &|_| false,
        );
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a"])).expect("table");
        assert_eq!(world.runs_here(&run, NOW_MS), [true, false, true]);
        run.encounters[1].status = EncounterStatus::Running;
        assert_eq!(
            world.runs_here(&run, NOW_MS),
            [true; 3],
            "one that runs goes on"
        );
    }

    /// The tick step and the mobs of [`wave_world`].
    const WAVE_STEP_MS: u64 = 500;
    const WAVE_MOBS: u32 = 2;

    /// A world with a player in an open world encounter whose one stage waits for the deaths of
    /// its [`WAVE_MOBS`] mobs, and those mobs; their bodies stand `body_s` (`None`: no time).
    fn wave_world(body_s: Option<f32>) -> (SimWorld, Vec<u64>) {
        wave_world_of(crate::combat::tests::test_combat(), body_s)
    }

    /// [`wave_world`] with the combat settings `combat`.
    fn wave_world_of(
        combat: crate::combat::CombatSettings,
        body_s: Option<f32>,
    ) -> (SimWorld, Vec<u64>) {
        use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
        use crate::world::tests::{
            MANY, MAX_PLAYERS, NOW, SERVER_TIME, admit_at, looks_with_body, settings, table,
            world_with_combat,
        };
        const PLAYER: u64 = 1;
        let mut world = world_with_combat(settings(MANY, MAX_PLAYERS), combat);
        world.set_table(&table(&["sim-a"])).expect("table");
        world
            .admit(&admit_at(PLAYER, 100.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let entity = world.player_by_number(PLAYER).expect("player");
        let at = world
            .world
            .get::<crate::world::Body>(entity)
            .expect("body")
            .motion
            .position();
        let wave = Encounter {
            name: "WorldEvent_Test_KillWave".to_owned(),
            position: [at.x, at.y, at.z],
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![Stage {
                name: "Wave_00 - Setup".to_owned(),
                spawns: vec![Spawn {
                    target: 0,
                    count: WAVE_MOBS,
                    ..Spawn::default()
                }],
                objectives: vec![objective(
                    ObjectiveSpec::SliceDestroyed {
                        target: Some(0),
                        required: WAVE_MOBS,
                    },
                    0,
                    false,
                )],
                ..Stage::default()
            }],
            targets: vec![Target {
                name: "test_wave".to_owned(),
                slices: vec![TargetSlice {
                    path: "slices/characters/test_wave_mob.dynamicslice".to_owned(),
                    percent: 100,
                    mob: Some(TargetMob {
                        vitals_id: TEST_MOB.to_owned(),
                        category_id: String::new(),
                        level: TEST_LEVEL,
                        buckets: None,
                    }),
                    ..TargetSlice::default()
                }],
            }],
            ..Encounter::default()
        };
        let script = script(vec![wave]);
        world.settings.world_events = true;
        world.content = std::sync::Arc::new(crate::player_content::PlayerContent {
            dungeon_scripts: nw_world::dungeon_scripts::DungeonScripts {
                game_modes: [(OPEN_WORLD_LEVEL.to_owned(), script.clone())]
                    .into_iter()
                    .collect(),
            },
            mob_looks: body_s.map_or_else(Default::default, |body_s| {
                looks_with_body(lowercase_crc32(TEST_MOB), body_s, body_s)
            }),
            ..(*world.content).clone()
        });
        world.world_events = Some(DungeonRun::of_open_world(script, open_rules(), &|_| false));
        world.last_now_ms = NOW;
        run_wave(&mut world, 3 * WAVE_STEP_MS);
        let mobs = wave_living(&world);
        assert_eq!(mobs.len(), WAVE_MOBS as usize, "the wave's mobs stand");
        (world, mobs)
    }

    /// as `enc_gruntmaster`, which sets up `gm_land` and the marks around it
    #[test]
    fn the_marks_of_an_encounter_stand_while_its_root_shows() {
        use nw_content::town_props::TownProps;
        use nw_world::dungeon_scripts::StandingMark;

        use crate::world::encounter_roots::{EncounterRoots, tests as roots};
        use crate::world::tests::{NOW, world_with_spawns};
        const MARK: &str = "slices/test/gm_land.dynamicslice";
        const OFF_M: f32 = 15.0;
        const HERE_M: f32 = 1.0;
        let mut fight = roots::encounter(roots::STAGES);
        let [x, y, z] = fight.position;
        let places = [[x, y, z], [x + OFF_M, y, z]];
        fight.marks = places
            .map(|position| StandingMark {
                slice: MARK.to_owned(),
                position,
                yaw_deg: 0.0,
            })
            .to_vec();
        let script = script(vec![fight]);
        let mut world = world_with_spawns(Vec::new());
        world.encounter_roots = EncounterRoots::build(&roots::table(), &script.encounters);
        world.encounter_objects = EncounterObjects::build(
            &TownProps::parse(&format!(
                r#"{{"props": [{{"asset": "{}", "slice": "{MARK}", "members": []}}]}}"#,
                "6e".repeat(16)
            ))
            .expect("a table"),
        );
        let mut run = DungeonRun::of_open_world(script, open_rules(), &|_| false);
        let mut standing = |shown: bool| {
            world.show_encounters(&mut run, &[shown], NOW);
            places.map(|at| {
                let near = world.encounter_objects.numbers_near(position(at), HERE_M);
                near.collect::<Vec<_>>()
            })
        };
        let none: [Vec<u64>; 2] = [Vec::new(), Vec::new()];
        assert_eq!(standing(false), none);
        let came = standing(true);
        assert!(came.iter().all(|here| here.len() == 1), "{came:?}");
        assert_eq!(standing(true), came, "they stay");
        assert_eq!(standing(false), none, "they go with the root");
        let again = standing(true);
        assert!(again.iter().all(|here| here.len() == 1), "{again:?}");
    }

    /// `world` ticks on for `ms`.
    fn run_wave(world: &mut SimWorld, ms: u64) {
        for _ in 0..ms / WAVE_STEP_MS {
            let now = world.last_now_ms + WAVE_STEP_MS;
            world
                .tick(now, crate::world::tests::SERVER_TIME + now)
                .expect("tick");
        }
    }

    fn wave_living(world: &SimWorld) -> Vec<u64> {
        let run = world.world_events.as_ref().expect("run");
        let living = run.living_mobs_of(0);
        living.into_iter().map(|(mob, _)| mob).collect()
    }

    fn wave_status(world: &SimWorld) -> StageStatus {
        world.world_events.as_ref().expect("run").encounters[0].stages[0].status
    }

    fn kill_mob(world: &mut SimWorld, mob: u64) {
        world.mobs.get_mut(mob).expect("mob").health.take(u32::MAX);
        world.mobs.died(mob, world.last_now_ms);
    }

    fn shows_body(world: &SimWorld, mob: u64) -> bool {
        world.mobs.corpses().any(|(dead, _)| dead == mob)
    }

    /// A killed mob of the script stays dead through the mobs' own respawn time, its death counts
    /// once, and the wave ends with the last death. The bodies have no time here, so they stay
    /// until the encounter resets.
    #[test]
    fn a_killed_encounter_mob_without_a_body_time_stays_dead_until_its_encounter_resets() {
        let (mut world, mobs) = wave_world(None);
        kill_mob(&mut world, mobs[0]);
        let respawn_ms = crate::combat::tests::test_combat().mob_respawn_ms;
        run_wave(&mut world, respawn_ms + 4 * WAVE_STEP_MS);
        assert_eq!(world.mobs.health(mobs[0]), Some(0), "it stays dead");
        assert!(shows_body(&world, mobs[0]), "its body stays");
        assert_eq!(wave_living(&world), [mobs[1]]);
        assert_eq!(
            wave_status(&world),
            StageStatus::Running,
            "one death of two"
        );
        kill_mob(&mut world, mobs[1]);
        run_wave(&mut world, 2 * WAVE_STEP_MS);
        assert_eq!(wave_status(&world), StageStatus::Done);
        assert!(mobs.iter().all(|mob| shows_body(&world, *mob)));
        run_wave(&mut world, open_rules().respawn_ms);
        for mob in mobs {
            assert_eq!(world.mobs.health(mob), None, "the reset takes the body");
        }
    }

    /// The wave's mobs see no player, and a move of theirs kills them. A death that credits
    /// nobody is their end after a failed way home: they stand at their spawns again and the
    /// wave goes on. Another death counts.
    #[test]
    fn an_encounter_mob_that_finds_no_way_home_stands_again_and_its_wave_goes_on() {
        use crate::combat::test_support::TEST_MOB;
        use crate::mob_ai::test_support::{TEST_IDLE_TASK, test_ai_data, test_ai_with};
        const DIES_AFTER_S: f32 = 5.0;
        const DEATHS_MS: u64 = 6_000;
        const AWAY_M: f32 = 3.0;
        const PLAYER: u64 = 1;
        for (clears_credit, status) in [(true, StageStatus::Running), (false, StageStatus::Done)] {
            let mut data = test_ai_data();
            let task = data.name_id(TEST_IDLE_TASK).expect("the idle task");
            let action = data.grids[0].action(task).expect("its action") as usize;
            data.cage_actions[action].death = Some(nw_formats::mannequin::DeathActivity {
                after_s: Some(DIES_AFTER_S),
                clears_credit,
            });
            data.archetypes[0].ambient_vision = None;
            let mut combat = crate::combat::tests::test_combat();
            combat.ai = std::sync::Arc::new(test_ai_with(data, &[TEST_MOB]));
            let (mut world, mobs) = wave_world_of(combat, None);
            let homes: Vec<Position> = mobs
                .iter()
                .map(|mob| {
                    let mob = world.mobs.get_mut(*mob).expect("mob");
                    let home = mob.position;
                    mob.position.x += AWAY_M;
                    home
                })
                .collect();
            // the mobs of an event take the nearest player as they come
            world.mobs.forget(PLAYER);
            run_wave(&mut world, DEATHS_MS);
            assert_eq!(wave_status(&world), status, "clears {clears_credit}");
            for (mob, home) in mobs.iter().zip(homes) {
                let stands = world.mobs.health(*mob).is_some_and(|health| health > 0);
                assert_eq!(stands, clears_credit);
                assert_eq!(shows_body(&world, *mob), !clears_credit);
                if clears_credit {
                    let at = world.mobs.get(*mob).expect("mob").position;
                    assert!(at.distance(home) < AWAY_M, "at its spawn: {at:?}");
                }
            }
            if clears_credit {
                assert_eq!(wave_living(&world), mobs);
            }
        }
    }

    #[test]
    fn an_encounter_mob_s_body_goes_at_its_own_time_and_its_stage_ends_at_the_death() {
        const BODY_S: f32 = 20.0;
        const BEFORE_MS: u64 = 19_000;
        let (mut world, mobs) = wave_world(Some(BODY_S));
        for mob in &mobs {
            kill_mob(&mut world, *mob);
        }
        run_wave(&mut world, 2 * WAVE_STEP_MS);
        assert_eq!(
            wave_status(&world),
            StageStatus::Done,
            "the deaths end the stage"
        );
        run_wave(&mut world, BEFORE_MS - 2 * WAVE_STEP_MS);
        assert!(mobs.iter().all(|mob| shows_body(&world, *mob)));
        run_wave(&mut world, 2 * WAVE_STEP_MS);
        for mob in mobs {
            assert_eq!(world.mobs.health(mob), None, "it goes with its body");
        }
        assert_eq!(wave_status(&world), StageStatus::Done);
    }

    /// The real Admiral world boss encounter: the mobs its setup wave spawns die, and the wave
    /// ends; then the boss comes.
    #[test]
    fn the_real_admiral_world_boss_setup_ends_when_its_mobs_die() {
        use nw_content::layout::repo_layout;
        use nw_world::dungeon_scripts::{DungeonScripts, OPEN_WORLD_LEVEL};
        const ADMIRAL: &str = "WorldBoss_SpawnGroup_BRIGHTWOOD_Admiral2";
        const SETUP: &str = "Wave_00 - Setup";
        const BOSS_WAVE: &str = "Wave_01 - Objective: Kill the Boss";
        const STEP_MS: u64 = 1_000;
        let scripts = DungeonScripts::load(&repo_layout()).expect("dungeon scripts file");
        let admiral = scripts
            .game_mode(OPEN_WORLD_LEVEL)
            .expect("open world")
            .encounters
            .iter()
            .find(|encounter| encounter.name == ADMIRAL)
            .expect("the Admiral")
            .clone();
        let at = admiral.position;
        let stage_named = |name: &str| {
            admiral
                .stages
                .iter()
                .position(|stage| stage.name == name)
                .expect("stage")
        };
        let (setup, boss_wave) = (stage_named(SETUP), stage_named(BOSS_WAVE));
        let mut run = DungeonRun::of_open_world(script(vec![admiral]), open_rules(), &|_| false);
        let mut host = Host::default();
        let mut now = T0;
        let mut seen = 0;
        for _ in 0..120 {
            now += STEP_MS;
            run.tick(&mut host, &view(&[at]), &[], now);
            if run.encounters[0].stages[setup].status == StageStatus::Done {
                break;
            }
            // A player kills each mob the tick after it came.
            for mob in seen + 1..=host.next {
                host.health.insert(mob, 0);
            }
            seen = host.next;
        }
        let spawned: Vec<&str> = host
            .spawned
            .iter()
            .map(|(vitals, _)| vitals.as_str())
            .collect();
        assert_eq!(
            run.encounters[0].stages[setup].status,
            StageStatus::Done,
            "the setup wave ends; spawned {spawned:?}; mobs {:?}",
            run.encounters[0]
                .mobs
                .iter()
                .map(|mob| (mob.target, mob.stage, mob.died_ms.is_some(), mob.of_object))
                .collect::<Vec<_>>()
        );
        now += STEP_MS;
        run.tick(&mut host, &view(&[at]), &[], now);
        assert_eq!(
            run.encounters[0].stages[boss_wave].status,
            StageStatus::Running
        );
    }

    /// The real encounter of Valoth, Tempest High Priest, at the place of the retail fight of
    /// 2026-11-30 (findings `2026-11-30-valoth-retail-fight.md`): no swarmer while he is in boss
    /// phase 0; in phase 1 his portals open at his `Sub-Phase_01` places, two swarmers each, at
    /// 0, 15 and 25 s (retail 47.727, 62.693 and 72.695 s); a portal's swarmers come back
    /// together, never alone; his death takes his swarmers (retail: both living swarmers went to
    /// 0 health at his death, 77.876 s).
    #[test]
    fn mobs_of_a_spawner_slice_come_at_their_delayed_events() {
        use nw_world::dungeon_scripts::AreaRefill;
        const VITALS: &str = "Corruption_Swarmer_Chaplain_Minion";
        const DELAYS_S: [f32; 2] = [1.5, 2.8];
        const DELAYS_MS: [u64; 2] = [1_500, 2_800];
        const RESPAWN_MS: u64 = 3_000;
        let wave = Stage {
            name: "Wave_01 - Portal".to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                locations: vec![PLACE],
                ..Spawn::default()
            }],
            objectives: vec![objective(ObjectiveSpec::InvasionWave, 0, false)],
            ..Stage::default()
        };
        let portal = Target {
            name: "Portal".to_owned(),
            slices: vec![TargetSlice {
                path: "slices/test_minionspawn.dynamicslice".to_owned(),
                mob: Some(TargetMob {
                    vitals_id: VITALS.to_owned(),
                    level: 5,
                    ..TargetMob::default()
                }),
                mobs_per_spawn: 2,
                mob_delays_s: DELAYS_S.to_vec(),
                refill: Some(AreaRefill {
                    respawn_s: [3.0, 3.0],
                    points: Vec::new(),
                }),
                ..TargetSlice::default()
            }],
        };
        let encounter = Encounter {
            name: "Portal".to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![wave],
            targets: vec![portal],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        let mut came = Vec::new();
        let mut run_to = |run: &mut DungeonRun, host: &mut Host, from: u64, to: u64| {
            for now in from..to {
                let before = host.spawned.len();
                run.tick(host, &view(&[PLACE]), &[], now);
                came.extend((before..host.spawned.len()).map(|_| now));
            }
            came.clone()
        };
        let first = run_to(&mut run, &mut host, T0, T0 + 4_000);
        assert_eq!(first.len(), 2, "{first:?}");
        assert_eq!(first[1] - first[0], DELAYS_MS[1] - DELAYS_MS[0]);
        assert!(first[0] >= T0 + DELAYS_MS[0], "not with the portal");
        assert_eq!(stage_status(&run, 0), StageStatus::Running);

        // Both die: the portal is back after the bodies and the respawn time, and its mobs come at
        // the same delays.
        host.health.insert(1, 0);
        host.health.insert(2, 0);
        let died = T0 + 4_000;
        let back = died + GROUP_REFILL_BODIES_MS + RESPAWN_MS;
        let all = run_to(&mut run, &mut host, died, back + DELAYS_MS[1] + 10);
        assert_eq!(all.len(), 4, "{all:?}");
        assert!((back + DELAYS_MS[0]..back + DELAYS_MS[0] + 10).contains(&all[2]));
        assert_eq!(all[3] - all[2], DELAYS_MS[1] - DELAYS_MS[0]);
    }

    #[test]
    fn the_real_valoth_encounter_opens_his_portals_in_his_phase_one() {
        use nw_content::layout::repo_layout;
        use nw_world::dungeon_scripts::{DungeonScripts, OPEN_WORLD_LEVEL};
        const NAME: &str = "WorldEvent_SpawnGroup_Chaplain_Encounter";
        const RETAIL_PLACE: [f32; 3] = [9706.0, 2542.8, 59.4];
        const VALOTH: &str = "Damned_Cultist_Named_03";
        const SWARMER: &str = "Corruption_Swarmer_Chaplain_Minion";
        /// The retail portal places (the minion spawner cards), in their order.
        const PORTALS: [[f32; 2]; 3] = [[9706.0, 2552.8], [9707.2, 2539.9], [9715.3, 2549.0]];
        const PORTAL_AFTER_S: [u64; 3] = [0, 15, 25];
        /// The turns of the retail portal cards (own capture 2026-11-30, Windsward: rotation z
        /// 61789 at 575.247 s, 63668 with `w` below 0 at 590.148 s, 36721 at 600.246 s; the
        /// refilled first portal 61789 at 608.713 s).
        const PORTAL_YAWS_DEG: [f32; 3] = [124.67, -141.14, 13.86];
        const YAW_NEAR_DEG: f32 = 0.1;
        const PORTAL_SLICE: &str =
            "slices/encounters/msq/damned_cultist_chaplain_portal.dynamicslice";
        const PER_PORTAL: usize = 2;
        /// The delayed events of the minion spawner (retail: 1,533 to 1,535 ms and 2,798 to
        /// 2,800 ms after its card in all four portals).
        const SWARMER_AFTER_MS: [u64; PER_PORTAL] = [1_500, 2_800];
        const NEAR_M: f32 = 0.2;
        const STEP_MS: u64 = 100;
        const PHASE_0_MS: u64 = 30_000;
        /// The shortest wait of a portal's swarmers: their bodies, then the shortest respawn time
        /// of the minion spawner (3 s; the test host picks the shortest).
        const COMEBACK_MS: u64 = GROUP_REFILL_BODIES_MS + 3_000;
        let scripts = DungeonScripts::load(&repo_layout()).expect("dungeon scripts file");
        let distance = |encounter: &Encounter| {
            (encounter.position[0] - RETAIL_PLACE[0]).hypot(encounter.position[1] - RETAIL_PLACE[1])
        };
        let valoth_encounter = scripts
            .game_mode(OPEN_WORLD_LEVEL)
            .expect("open world")
            .encounters
            .iter()
            .filter(|encounter| encounter.name == NAME)
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .expect("Valoth's encounter")
            .clone();
        let at = valoth_encounter.position;
        let mut run =
            DungeonRun::of_open_world(script(vec![valoth_encounter]), open_rules(), &|_| false);
        let mut host = Host::default();
        let mut now = T0;
        let mut run_for = |run: &mut DungeonRun, host: &mut Host, ms: u64| {
            for _ in 0..ms / STEP_MS {
                now += STEP_MS;
                run.tick(host, &view(&[at]), &[], now);
            }
            now
        };
        // The host numbers its spawns from 1 in their order.
        let spawned_of = |host: &Host, vitals: &str| -> Vec<(u64, [f32; 3])> {
            (1..)
                .zip(&host.spawned)
                .filter(|(_, (id, _))| id == vitals)
                .map(|(entity, (_, place))| (entity, *place))
                .collect()
        };
        run_for(&mut run, &mut host, PHASE_0_MS);
        let valoth = spawned_of(&host, VALOTH);
        assert_eq!(valoth.len(), 1, "{:?}", host.spawned);
        let valoth = valoth[0].0;
        assert!(
            spawned_of(&host, SWARMER).is_empty(),
            "no swarmer in phase 0"
        );

        host.phase.insert(valoth, 1);
        let phase_ms = run_for(&mut run, &mut host, 0);
        let mut seen = 0;
        let mut came: Vec<(u64, [f32; 3])> = Vec::new();
        for _ in 0..(PORTAL_AFTER_S[2] * MS_PER_S + SWARMER_AFTER_MS[1] + MS_PER_S) / STEP_MS {
            let tick_ms = run_for(&mut run, &mut host, STEP_MS);
            let swarmers = spawned_of(&host, SWARMER);
            came.extend(
                swarmers[seen..]
                    .iter()
                    .map(|(_, place)| (tick_ms - phase_ms, *place)),
            );
            seen = swarmers.len();
        }
        assert_eq!(came.len(), PORTALS.len() * PER_PORTAL, "{came:?}");
        for (index, (after_ms, place)) in came.iter().enumerate() {
            let portal = index / PER_PORTAL;
            let due_ms = PORTAL_AFTER_S[portal] * MS_PER_S + SWARMER_AFTER_MS[index % PER_PORTAL];
            assert!(
                (due_ms..due_ms + MS_PER_S).contains(after_ms),
                "swarmer {index} at {after_ms} ms"
            );
            let [x, y] = PORTALS[portal];
            assert!(
                (place[0] - x).hypot(place[1] - y) < NEAR_M,
                "swarmer {index} at {place:?}"
            );
        }

        // Each portal's swarmers come at its place and turn.
        let portals = spawned_of(&host, PORTAL_SLICE);
        assert_eq!(portals.len(), PORTALS.len(), "{:?}", host.spawned);
        for ((_, place), [x, y]) in portals.iter().zip(PORTALS) {
            assert!(
                (place[0] - x).hypot(place[1] - y) < NEAR_M,
                "portal at {place:?}"
            );
        }
        let turned_as = |yaw_deg: f32, retail_deg: f32| {
            (yaw_deg - retail_deg)
                .rem_euclid(360.0)
                .min((retail_deg - yaw_deg).rem_euclid(360.0))
                < YAW_NEAR_DEG
        };
        for (yaw_deg, retail_deg) in host.object_yaws.iter().zip(PORTAL_YAWS_DEG) {
            assert!(turned_as(*yaw_deg, retail_deg), "portal turned {yaw_deg}");
        }

        // One swarmer of the first portal dies: it does not come back alone.
        let first_pair: Vec<u64> = spawned_of(&host, SWARMER)
            .iter()
            .take(PER_PORTAL)
            .map(|(entity, _)| *entity)
            .collect();
        host.health.insert(first_pair[0], 0);
        run_for(&mut run, &mut host, COMEBACK_MS * 2);
        assert_eq!(
            spawned_of(&host, SWARMER).len(),
            came.len(),
            "none came back alone"
        );
        // Its partner dies: the pair comes back together after the bodies and the respawn time.
        host.health.insert(first_pair[1], 0);
        run_for(&mut run, &mut host, COMEBACK_MS - STEP_MS);
        assert_eq!(spawned_of(&host, SWARMER).len(), came.len(), "not yet");
        run_for(&mut run, &mut host, 2 * STEP_MS + SWARMER_AFTER_MS[1]);
        assert_eq!(
            spawned_of(&host, SWARMER).len(),
            came.len() + PER_PORTAL,
            "the pair came back"
        );
        // With one new portal at its point and turn.
        let portals = spawned_of(&host, PORTAL_SLICE);
        assert_eq!(portals.len(), PORTALS.len() + 1, "one portal came back");
        let [x, y] = PORTALS[0];
        let place = portals[PORTALS.len()].1;
        assert!(
            (place[0] - x).hypot(place[1] - y) < NEAR_M,
            "portal back at {place:?}"
        );
        let back_yaw = host.object_yaws[PORTALS.len()];
        assert!(
            turned_as(back_yaw, PORTAL_YAWS_DEG[0]),
            "portal back turned {back_yaw}"
        );

        // His death takes his living swarmers.
        host.health.insert(valoth, 0);
        run_for(&mut run, &mut host, 3 * MS_PER_S);
        let living: Vec<u64> = spawned_of(&host, SWARMER)
            .iter()
            .map(|(entity, _)| *entity)
            .filter(|entity| host.health.get(entity).is_some_and(|health| *health > 0))
            .collect();
        assert!(living.is_empty(), "living swarmers {living:?}");
    }

    /// The Remnant's tomb fight (`ai_ef_the_remnant_encounter`, spawned by its point spawner
    /// capital): the boss and its seven `Inert_Remnant` guards each come at their own retail place,
    /// none on the boss's place, and the boss's death takes the guards. Observed (recording 629,
    /// unix ms 1790527705156): the eight cards at these places; the guards died 66 to 183 ms after
    /// the boss (1790527899382).
    #[test]
    fn the_real_remnant_encounter_spawns_its_guards_apart_and_his_death_takes_them() {
        use nw_content::layout::repo_layout;
        use nw_world::dungeon_scripts::{DungeonScripts, OPEN_WORLD_LEVEL};
        const NAME: &str = "PointSpawner_1wp_Stand_Named_Remnant";
        const BOSS_PLACE: [f32; 2] = [8598.09, 4282.11];
        const BOSS: &str = "Ancient_Amalgam_Remnant";
        const GUARD: &str = "Inert_Remnant";
        const GUARD_PLACES: [[f32; 2]; 7] = [
            [8581.91, 4281.24],
            [8602.80, 4270.24],
            [8606.74, 4262.70],
            [8602.04, 4295.27],
            [8607.00, 4307.33],
            [8596.53, 4263.13],
            [8592.90, 4302.74],
        ];
        /// The nearest retail guard to the boss (12.8 m).
        const GUARD_MIN_FROM_BOSS_M: f32 = 12.0;
        const NEAR_M: f32 = 0.2;
        const STEP_MS: u64 = 100;
        const SETUP_MS: u64 = 5_000;
        /// The latest retail guard death after the boss's (183 ms), to the next whole step.
        const GUARDS_GONE_MS: u64 = 200;
        let scripts = DungeonScripts::load(&repo_layout()).expect("dungeon scripts file");
        let remnant_encounter = scripts
            .game_mode(OPEN_WORLD_LEVEL)
            .expect("open world")
            .encounters
            .iter()
            .find(|encounter| encounter.name == NAME)
            .expect("the Remnant's encounter")
            .clone();
        let at = remnant_encounter.position;
        let mut run =
            DungeonRun::of_open_world(script(vec![remnant_encounter]), open_rules(), &|_| false);
        let mut host = Host::default();
        let mut now = T0;
        let mut run_for = |run: &mut DungeonRun, host: &mut Host, ms: u64| {
            for _ in 0..ms / STEP_MS {
                now += STEP_MS;
                run.tick(host, &view(&[at]), &[], now);
            }
        };
        // The host numbers its spawns from 1 in their order.
        let spawned_of = |host: &Host, vitals: &str| -> Vec<(u64, [f32; 3])> {
            (1..)
                .zip(&host.spawned)
                .filter(|(_, (id, _))| id == vitals)
                .map(|(entity, (_, place))| (entity, *place))
                .collect()
        };
        let near = |place: [f32; 3], [x, y]: [f32; 2]| (place[0] - x).hypot(place[1] - y);
        run_for(&mut run, &mut host, SETUP_MS);
        let boss = spawned_of(&host, BOSS);
        assert_eq!(boss.len(), 1, "{:?}", host.spawned);
        assert!(
            near(boss[0].1, BOSS_PLACE) < NEAR_M,
            "boss at {:?}",
            boss[0].1
        );
        let guards = spawned_of(&host, GUARD);
        assert_eq!(guards.len(), GUARD_PLACES.len(), "{:?}", host.spawned);
        for retail in GUARD_PLACES {
            assert!(
                guards
                    .iter()
                    .any(|(_, place)| near(*place, retail) < NEAR_M),
                "no guard at {retail:?}: {guards:?}"
            );
        }
        assert!(
            guards
                .iter()
                .all(|(_, place)| near(*place, BOSS_PLACE) > GUARD_MIN_FROM_BOSS_M),
            "a guard on the boss's place: {guards:?}"
        );

        host.health.insert(boss[0].0, 0);
        run_for(&mut run, &mut host, GUARDS_GONE_MS);
        for (guard, _) in &guards {
            assert!(host.removed.contains(guard), "guard {guard} stays");
        }
    }

    /// An encounter mob keeps its spawner slice's vitals category as its spawn category, which a
    /// kill task counts (the C10A_Q3 tyrant: category `CK_Spectral_Lost_Fire_Q3_WaveEvent`); a
    /// slice without one gives none.
    #[test]
    fn an_encounter_mob_keeps_its_slice_s_vitals_category() {
        use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
        use crate::world::tests::world_with_spawns;
        const CATEGORY: &str = "CK_Spectral_Lost_Fire_Q3_WaveEvent";
        let mut world = world_with_spawns(Vec::new());
        let mob = |category: &str| TargetMob {
            vitals_id: TEST_MOB.to_owned(),
            category_id: category.to_owned(),
            level: TEST_LEVEL,
            buckets: None,
        };
        let mut host = SimHost {
            world: &mut world,
            mutated: false,
        };
        let tyrant = host.spawn(&mob(CATEGORY), PLACE, None).expect("tyrant");
        let plain = host.spawn(&mob(""), PLACE, None).expect("plain");
        assert_eq!(
            world.mobs.category_of(tyrant),
            Some(nw_formats::objectstream::lowercase_crc32(CATEGORY))
        );
        assert_eq!(world.mobs.category_of(plain), None);
    }

    #[test]
    fn a_breach_spawns_its_difficulty_s_slice_and_nested_mob() {
        let mut run =
            DungeonRun::of_open_world(script(vec![breach(PLACE, 2)]), open_rules(), &|_| false);
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let spawned: Vec<&str> = host.spawned.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            spawned,
            [SWARMER_DT2, SWARMER_DT2],
            "the alias slice, the wave's mob"
        );
        let mut low =
            DungeonRun::of_open_world(script(vec![breach(PLACE, 1)]), open_rules(), &|_| false);
        let mut host = Host::default();
        low.tick(&mut host, &view(&[PLACE]), &[], T0);
        low.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        let spawned: Vec<&str> = host.spawned.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            spawned,
            [SWARMER_DT1, SWARMER_DT1],
            "a wave without a mob of the difficulty spawns its own"
        );
    }

    /// Live 2026-11-24 04:22:32Z: `FM_corruption_breach` waits for the global success of any
    /// breach; the plan named the first breach of the list, which its group had not chosen, and
    /// the bot saw no mob there. The plan names the group's choice.
    #[test]
    fn a_breach_event_step_is_the_fight_at_the_breach_its_group_runs() {
        let other = [PLACE[0] + 150.0, PLACE[1], PLACE[2]];
        let script = script(vec![breach(PLACE, 2), breach(other, 2)]);
        let run = DungeonRun::of_open_world(script.clone(), open_rules(), &|_| false);
        let chosen = if run.chosen(0) { PLACE } else { other };
        let mut world = crate::world::tests::world_with_spawns(Vec::new());
        world.settings.world_events = true;
        world.content = std::sync::Arc::new(crate::player_content::PlayerContent {
            dungeon_scripts: nw_world::dungeon_scripts::DungeonScripts {
                game_modes: [(OPEN_WORLD_LEVEL.to_owned(), script)]
                    .into_iter()
                    .collect(),
            },
            ..crate::player_content::PlayerContent::default()
        });
        world.world_events = Some(run);
        let encounter = world.encounter_firing(GLOBAL_EVENT).expect("a breach");
        assert_eq!(encounter.position, chosen);
        assert_eq!(
            world.encounter_mob_now(usize::from(chosen != PLACE)),
            None,
            "no wave lives yet: the plan takes its first mob at the breach"
        );
    }

    #[test]
    fn one_breach_of_a_group_runs_and_the_group_picks_again_after_its_respawn() {
        let other = [PLACE[0] + 150.0, PLACE[1], PLACE[2]];
        let mut run = DungeonRun::of_open_world(
            script(vec![breach(PLACE, 2), breach(other, 2)]),
            open_rules(),
            &|_| false,
        );
        let chosen: Vec<bool> = (0..2).map(|index| run.chosen(index)).collect();
        assert_eq!(chosen.iter().filter(|chosen| **chosen).count(), 1);
        let (at, away) = if chosen[0] {
            (PLACE, other)
        } else {
            (other, PLACE)
        };
        let mut host = Host::default();
        run.tick(&mut host, &view(&[away]), &[], T0);
        run.tick(&mut host, &view(&[away]), &[], T0 + 1);
        assert!(host.spawned.is_empty(), "the other point waits");
        run.tick(&mut host, &view(&[at]), &[], T0 + 2);
        run.tick(&mut host, &view(&[at]), &[], T0 + 3);
        assert_eq!(host.spawned.len(), 2);
        host.kill(SWARMER_DT2);
        let outcomes = run.tick(&mut host, &view(&[at]), &[], T0 + 4);
        let done = usize::from(!chosen[0]);
        assert!(outcomes.contains(&ScriptOutcome::EncounterDone(done)));
        let (_, radius_m, event) = run.rewards_of(done).expect("rewards");
        assert!((radius_m - 500.0).abs() < f32::EPSILON);
        assert_eq!(event, DT2_EVENT, "its difficulty's event, no global one");
        // The area spawner's respawn time (no rules here: the mob respawn time).
        let back = T0 + 5 + open_rules().respawn_ms;
        run.tick(&mut host, &view(&[at]), &[], T0 + 5);
        run.tick(&mut host, &view(&[at]), &[], back);
        assert_eq!(
            (0..2).filter(|index| run.chosen(*index)).count(),
            1,
            "the group picked its next choice"
        );
    }

    /// A breach shows on the world map from its group's pick to its end, flagged while it is
    /// fought; the group's other breach and an encounter of no group that does not run show
    /// none.
    #[test]
    fn a_breach_is_a_map_point_from_its_pick_to_its_end() {
        let other = [PLACE[0] + 150.0, PLACE[1], PLACE[2]];
        let mut run = DungeonRun::of_open_world(
            script(vec![breach(PLACE, 2), breach(other, 2), boss_encounter()]),
            open_rules(),
            &|_| false,
        );
        let picked = usize::from(!run.chosen(0));
        let at = if picked == 0 { PLACE } else { other };
        assert_eq!(run.map_point(picked), Some(false), "picked, not fought");
        assert_eq!(run.map_point(1 - picked), None, "not picked");
        assert_eq!(run.map_point(2), None, "no group and not running");
        let mut host = Host::default();
        run.tick(&mut host, &view(&[at]), &[], T0);
        run.tick(&mut host, &view(&[at]), &[], T0 + 1);
        assert_eq!(run.map_point(picked), Some(true), "fought");
        host.kill(SWARMER_DT2);
        run.tick(&mut host, &view(&[at]), &[], T0 + 2);
        assert_eq!(run.map_point(picked), None, "ended");
    }

    #[test]
    fn a_breach_takes_the_difficulty_of_its_territory_s_level_when_it_comes() {
        const TERRITORY: u16 = 4;
        let by_level = Encounter {
            difficulty: None,
            level_difficulty: Some(LevelDifficulty {
                territory: TERRITORY,
                steps: vec![1, 2],
            }),
            ..breach(PLACE, 1)
        };
        let mut run = DungeonRun::of_open_world(script(vec![by_level]), open_rules(), &|_| false);
        run.set_breach_levels(&|_| None, &|_| false);
        assert!(!run.chosen(0), "no breach before the level is known");
        let level = |level: u32| move |territory| (territory == TERRITORY).then_some(level);
        run.set_breach_levels(&level(1), &|_| false);
        assert!(run.chosen(0));
        assert_eq!(run.script().encounters[0].difficulty, Some(2));
        run.set_breach_levels(&level(0), &|_| false);
        assert_eq!(
            run.script().encounters[0].difficulty,
            Some(2),
            "it keeps the difficulty of the time it came"
        );
        run.groups[0].come_again(T0);
        run.set_breach_levels(&level(0), &|_| false);
        assert_eq!(run.script().encounters[0].difficulty, Some(1));
        run.groups[0].come_again(T0);
        run.set_breach_levels(&level(30), &|_| false);
        assert_eq!(
            run.script().encounters[0].difficulty,
            Some(2),
            "a level past the last step has the last one's"
        );
    }

    #[test]
    fn a_breach_that_cannot_end_at_its_difficulty_is_never_chosen() {
        // Difficulty 3: the tracked alias has no slice of it, so its objective cannot be met.
        let run =
            DungeonRun::of_open_world(script(vec![breach(PLACE, 3)]), open_rules(), &|_| false);
        assert!(!run.chosen(0));
        let object = Encounter {
            targets: vec![Target {
                name: "alias_darkness_minor_portal_core.aliasasset".to_owned(),
                slices: vec![TargetSlice {
                    path: "slices/darkness/events/general/core/darkness_core_minor_portal_dt3.dynamicslice"
                        .to_owned(),
                    difficulty: Some(3),
                    ..TargetSlice::default()
                }],
            }],
            ..breach(PLACE, 3)
        };
        let is_core = |slice: &str| slice.contains("darkness_core_");
        assert!(
            completable(&object, &is_core),
            "a start object of the difficulty"
        );
        assert!(!completable(&object, &|_| false));
        let plain =
            DungeonRun::of_open_world(script(vec![boss_encounter()]), open_rules(), &|_| false);
        assert!(plain.chosen(0), "an encounter of no group always may run");
    }

    /// [`breach`] as the only choice of an area spawner of a First Light hunt.
    fn hunt(place: [f32; 3]) -> Encounter {
        Encounter {
            spawn_group: None,
            difficulty: Some(1),
            grace_period_s: HUNT_GRACE_S,
            spawner: Some(nw_world::level_script::SpawnerRules {
                kind: nw_world::level_script::SpawnerKind::Area,
                live_count: 1,
                respawn_s: [120.0, 120.0],
                spawn_on_enable: true,
                respawn_after_death: false,
                maintain_population: true,
            }),
            area_choice: Some(nw_world::dungeon_scripts::AreaChoice {
                spawner: "worldevent_randomencounter_spawner_master_1#2".to_owned(),
                location: 0,
                location_share: 0.2,
                percent: 20,
                radius_m: 100.0,
                empty_s: HUNT_GRACE_S,
            }),
            ..breach(place, 1)
        }
    }

    /// `m_gracePeriod` and `m_despawnOnEmptyDelay` of the First Light hunts, seconds.
    const HUNT_GRACE_S: u32 = 10;

    /// Retail stood the mobs of two First Light hunts with the player 82 and 84 m away; the
    /// hunt's own volume has 35 m.
    #[test]
    fn a_hunt_stands_its_mob_with_the_player_out_of_its_own_volume() {
        const AWAY_M: f32 = 82.0;
        let hunter = [PLACE[0] + AWAY_M, PLACE[1], PLACE[2]];
        let far = [PLACE[0] + 101.0, PLACE[1], PLACE[2]];
        let mut run =
            DungeonRun::of_open_world(script(vec![hunt(PLACE)]), open_rules(), &|_| false);
        let mut host = Host::default();

        run.tick(&mut host, &view(&[far]), &[], T0);
        assert!(!run.chosen(0));
        run.tick(&mut host, &view(&[hunter]), &[], T0 + 1);
        run.tick(&mut host, &view(&[hunter]), &[], T0 + 2);
        assert!(run.chosen(0));
        assert_eq!(host.spawned.len(), 2);

        run.tick(&mut host, &view(&[far]), &[], T0 + 3);
        let gone = T0 + 3 + u64::from(HUNT_GRACE_S) * MS_PER_S;
        run.tick(&mut host, &view(&[far]), &[], gone - 1);
        assert!(host.removed.is_empty());
        run.tick(&mut host, &view(&[far]), &[], gone);
        assert!(!run.chosen(0));
        assert_eq!(host.removed.len(), 2, "its mobs go with it");
    }

    /// `MSQ11-lv45`: an encounter of Weaver's Fen ended at 722.253 s and its root went at
    /// 732.260 s.
    #[test]
    fn an_ended_hunt_goes_after_its_grace_period_and_comes_after_its_cooldown() {
        const COOLDOWN_MS: u64 = 120_000;
        let mut run =
            DungeonRun::of_open_world(script(vec![hunt(PLACE)]), open_rules(), &|_| false);
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        host.kill(SWARMER_DT1);
        let outcomes = run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert!(outcomes.contains(&ScriptOutcome::EncounterDone(0)));
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 3);

        let gone = T0 + 3 + u64::from(HUNT_GRACE_S) * MS_PER_S;
        run.tick(&mut host, &view(&[PLACE]), &[], gone - 1);
        assert!(run.chosen(0));
        run.tick(&mut host, &view(&[PLACE]), &[], gone);
        assert!(!run.chosen(0));
        run.tick(&mut host, &view(&[PLACE]), &[], gone + COOLDOWN_MS - 1);
        assert!(!run.chosen(0));
        run.tick(&mut host, &view(&[PLACE]), &[], gone + COOLDOWN_MS);
        assert!(run.chosen(0));
    }

    /// Build 25810808: Enc_WorldEvent_LootGoblin_00 ends with an empty three-second
    /// InvasionWave with succeed_on_timeout off. Its area spawner waits one to three hours.
    const GOBLIN_CLEANUP_S: u32 = 3;
    const GOBLIN_STARTUP_S: u64 = 5;
    const GOBLIN_RESPAWN_S: [u16; 2] = [3_600, 10_800];

    #[test]
    fn a_failed_cleanup_releases_the_area_member_for_its_respawn_delay() {
        let [respawn_min_s, respawn_max_s] = GOBLIN_RESPAWN_S.map(u64::from);
        let mut encounter = hunt(PLACE);
        encounter.spawner.as_mut().expect("area spawner").respawn_s =
            GOBLIN_RESPAWN_S.map(f32::from);
        encounter.stages.push(Stage {
            objectives: vec![objective(
                ObjectiveSpec::InvasionWave,
                GOBLIN_CLEANUP_S,
                false,
            )],
            ..Stage::default()
        });
        encounter.top_stages.push(1);
        let mut run = DungeonRun::of_open_world(script(vec![encounter]), open_rules(), &|_| false);
        let mut host = Host::default();
        let here = view(&[PLACE]);
        run.tick(&mut host, &here, &[], T0);
        run.tick(&mut host, &here, &[], T0 + 1);
        host.kill(SWARMER_DT1);
        let killed = T0 + 2;
        run.tick(&mut host, &here, &[], killed);
        let timeout = killed + u64::from(GOBLIN_CLEANUP_S) * MS_PER_S;
        for now in [
            timeout,
            timeout + 1,
            timeout + GOBLIN_STARTUP_S * MS_PER_S,
            timeout + respawn_min_s * MS_PER_S - 1,
        ] {
            let outcomes = run.tick(&mut host, &here, &[], now);
            assert!(!outcomes.contains(&ScriptOutcome::EncounterDone(0)));
        }
        assert_eq!(host.spawned.len(), 2, "no second wave during cooldown");
        assert!(!run.chosen(0));
        run.tick(
            &mut host,
            &here,
            &[],
            timeout + (respawn_max_s + 1) * MS_PER_S,
        );
        assert!(run.chosen(0));
    }

    #[test]
    #[ignore = "needs the build 25810808 content files in NW_CONTENT_DIR"]
    fn windsward_rafflebones_does_not_restart_while_the_player_stays() {
        let scripts =
            nw_world::dungeon_scripts::DungeonScripts::load(&nw_content::layout::repo_layout())
                .expect("scripts");
        let choices: Vec<_> = scripts
            .game_mode(nw_world::dungeon_scripts::OPEN_WORLD_LEVEL)
            .expect("open world")
            .encounters
            .iter()
            .filter(|e| e.name == "WorldEvent_LootGoblin_Spawner_06SW")
            .cloned()
            .collect();
        let here = view(&[choices.first().expect("Windsward").position]);
        let mut run = DungeonRun::of_open_world(script(choices), open_rules(), &|_| false);
        let mut host = Host::default();
        // The goblin stands after its startup; the player kills it a few seconds later.
        const KILLED_S: u64 = 2 * GOBLIN_STARTUP_S;
        // The cleanup fails a few ticks after the kill; watch it for some time.
        const WATCHED_S: u64 = 4 * KILLED_S;
        let [respawn_min_s, respawn_max_s] = GOBLIN_RESPAWN_S.map(u64::from);
        // A tick after the latest respawn of the failed cleanup, then the next startup.
        let picked_s = respawn_max_s + WATCHED_S;
        let respawned_s = picked_s + GOBLIN_STARTUP_S + 1;
        for second in 0..=KILLED_S {
            run.tick(&mut host, &here, &[], T0 + second * MS_PER_S);
        }
        assert_eq!(host.spawned.len(), 1);
        host.kill("Loot_Goblin");
        for second in (KILLED_S + 1..=WATCHED_S).chain([
            respawn_min_s,
            picked_s,
            respawned_s,
            respawned_s + 1,
        ]) {
            run.tick(&mut host, &here, &[], T0 + second * MS_PER_S);
            if second <= respawn_min_s {
                assert_eq!(host.spawned.len(), 1);
            }
        }
        assert_eq!(host.spawned.len(), 2);
    }

    /// The groups near players leave a breach's group as it was: the same choices at the same
    /// times, one at a time.
    #[test]
    fn a_breach_group_chooses_the_same_with_and_without_a_hunt() {
        const HOUR_MS: u64 = 3_600_000;
        const TICK_MS: usize = 10_000;
        let other = [PLACE[0] + 150.0, PLACE[1], PLACE[2]];
        let breaches = || vec![breach(PLACE, 2), breach(other, 2)];
        let mut with_hunt = breaches();
        with_hunt.push(hunt(PLACE));
        let mut picks = [breaches(), with_hunt].map(|encounters| {
            let mut run = DungeonRun::of_open_world(script(encounters), open_rules(), &|_| false);
            let mut host = Host::default();
            (T0..T0 + HOUR_MS)
                .step_by(TICK_MS)
                .map(|now_ms| {
                    run.tick(&mut host, &view(&[PLACE, other]), &[], now_ms);
                    host.kill(SWARMER_DT2);
                    [run.chosen(0), run.chosen(1)]
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(picks[0], picks[1]);
        assert!(picks[0].iter().all(|[first, second]| first != second));
        picks[0].dedup();
        assert!(picks[0].len() > 1, "the group picked again");
    }

    /// A target slice of `family` whose spawner slice spawns `spawned` (the point spawner of a
    /// catacomb alias).
    fn family_slice(vitals: &str, family: &str, spawned: &str) -> TargetSlice {
        TargetSlice {
            path: format!("slices/spawners/{vitals}.dynamicslice"),
            percent: 100,
            mob: Some(TargetMob {
                vitals_id: vitals.to_owned(),
                category_id: String::new(),
                level: LEVEL,
                buckets: None,
            }),
            spawned_slices: vec![spawned.to_owned()],
            family: family.to_owned(),
            ..TargetSlice::default()
        }
    }

    /// A room of two waves of two families' point spawners: every mob is of one family, and the
    /// second wave's objective, which names the creature slices the spawners spawn (with other
    /// vitals rows), counts a first wave mob that died after it started.
    #[test]
    fn an_encounter_keeps_one_family_and_counts_the_creatures_its_spawners_spawn() {
        const KNIGHT: &str = "slices/characters/evil_knight_spear.dynamicslice";
        const GHOUL: &str = "slices/characters/lost_feral_ghoul.dynamicslice";
        let spawners = Target {
            name: "catacombs_enemies_pointspawners".to_owned(),
            slices: vec![
                family_slice("Lost_FeralGhoul_Catacombs", "Lost", GHOUL),
                family_slice("Evil_Knight_Spear_Catacombs", "Human", KNIGHT),
            ],
        };
        let creatures = Target {
            name: "catacombs_enemies_slices".to_owned(),
            slices: [GHOUL, KNIGHT]
                .iter()
                .map(|path| TargetSlice {
                    path: (*path).to_owned(),
                    percent: 100,
                    ..TargetSlice::default()
                })
                .collect(),
        };
        let wave = |name: &str, count: u32, required: u32| Stage {
            name: name.to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count,
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(1),
                    required,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            name: "Hallway".to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0, 1],
            stages: vec![wave("Wave 1", 2, 1), wave("Wave 2", 2, 2)],
            targets: vec![spawners, creatures],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        // The family roll lands on the second family's weight (Human).
        let mut host = Host {
            rolls: [150].into(),
            ..Host::default()
        };
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        assert_eq!(host.spawned.len(), 2);
        let kill = |host: &mut Host, entity: u64| {
            host.health.insert(entity, 0);
        };
        kill(&mut host, 1);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(
            stage_status(&run, 1),
            StageStatus::Running,
            "wave 2 after one death"
        );
        assert_eq!(host.spawned.len(), 4);
        // The first wave's second mob and one of the second wave: two deaths since wave 2 began.
        kill(&mut host, 2);
        kill(&mut host, 3);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 2);
        assert_eq!(stage_status(&run, 1), StageStatus::Done);
        assert!(
            host.spawned
                .iter()
                .all(|(vitals, _)| vitals == "Evil_Knight_Spear_Catacombs"),
            "{:?}",
            host.spawned
        );
        assert_eq!(run.encounters[0].family.as_deref(), Some("Human"));
    }

    /// The real Hatchery script gets its order: each encounter after the first wave waits, each
    /// first stage and every bark stage has an end, and no other script changes.
    #[test]
    fn the_real_hatchery_script_gets_its_wave_order() {
        use nw_content::layout::repo_layout;
        use nw_world::dungeon_scripts::DungeonScripts;
        let scripts = DungeonScripts::load(&repo_layout()).expect("dungeon scripts file");
        let hatchery = scripts
            .game_mode("TrialSeason01")
            .expect("Hatchery")
            .clone();
        let names: Vec<String> = hatchery
            .encounters
            .iter()
            .map(|encounter| encounter.name.clone())
            .collect();
        let run = DungeonRun::new(Uuid::nil(), hatchery);
        let held: Vec<&str> = names
            .iter()
            .enumerate()
            .filter(|(index, _)| run.held(*index))
            .map(|(_, name)| name.as_str())
            .collect();
        assert_eq!(
            held,
            [
                "EncounterBoss",
                "EncounterMiniBoss",
                "EncounterFodder02",
                "EncounterFodder03"
            ]
        );
        let endless: Vec<(&str, &str)> = run
            .script
            .encounters
            .iter()
            .flat_map(|encounter| {
                encounter
                    .stages
                    .iter()
                    .map(move |stage| (encounter.name.as_str(), stage))
            })
            .filter(|(_, stage)| {
                stage.objectives.iter().any(|objective| {
                    objective.time_limit_s == 0 && objective.kind == ObjectiveSpec::InvasionWave
                })
            })
            .map(|(encounter, stage)| (encounter, stage.name.as_str()))
            .collect();
        assert_eq!(endless, [], "no wave stage without an end is left");
        let solo = scripts.game_mode("TrialSeason02Q12").expect("solo").clone();
        let solo_run = DungeonRun::new(Uuid::nil(), solo.clone());
        let never: Vec<&str> = solo
            .encounters
            .iter()
            .filter(|encounter| never_starts(encounter))
            .map(|encounter| encounter.name.as_str())
            .collect();
        assert_eq!(
            never,
            [
                "EncounterBossIntro",
                "EncounterFodder01",
                "EncounterFodder02"
            ]
        );
        assert_eq!(
            solo_run.script, solo,
            "the solo trial's script is not changed"
        );
        assert!(!solo_run.held(0), "the boss's encounter runs");
    }

    /// The Hatchery's order (retail `Hatchery`): the Gruntmaster's encounter starts when the
    /// third wave is done, each first stage runs 15 s, and the bark stages end with the waves.
    #[test]
    fn the_hatchery_runs_its_encounters_in_order_and_its_first_stages_fifteen_seconds() {
        const WAIT_MS: u64 = 15_000;
        const STEP_MS: u64 = 100;
        const FODDER: usize = 0;
        const MINI_BOSS: usize = 1;
        const BARKS: usize = 2;
        let mob_target = |vitals: &str| Target {
            name: vitals.to_owned(),
            slices: vec![TargetSlice {
                path: format!("slices/characters/{vitals}.dynamicslice"),
                percent: 100,
                mob: Some(TargetMob {
                    vitals_id: vitals.to_owned(),
                    category_id: String::new(),
                    level: LEVEL,
                    buckets: None,
                }),
                ..TargetSlice::default()
            }],
        };
        let wait = |name: &str, kind: ObjectiveSpec| Stage {
            name: name.to_owned(),
            objectives: vec![objective(kind, 0, false)],
            ..Stage::default()
        };
        let kill = |name: &str| Stage {
            name: name.to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(0),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = |name: &str, stages: Vec<Stage>, vitals: &str| Encounter {
            name: name.to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: (0..stages.len()).collect(),
            stages,
            targets: vec![mob_target(vitals)],
            ..Encounter::default()
        };
        let intro_event = || ObjectiveSpec::EncounterEvent {
            event: "Intro_Complete".to_owned(),
        };
        let hatchery = LevelScript {
            script_slice: format!("slices/dungeon/levelscripts/{HATCHERY_SCRIPT}"),
            ..script(vec![
                encounter(
                    "EncounterFodder03",
                    vec![
                        wait("Wave_00 - Setup", ObjectiveSpec::InvasionWave),
                        kill("Wave_01 - Objective: Kill enemies"),
                    ],
                    "Dunewalker_Wanderer_Rapier_Trial_Named",
                ),
                encounter(
                    "EncounterMiniBoss",
                    vec![
                        wait("Phase 00 - Setup", intro_event()),
                        kill("Phase 01 - Main Phase"),
                    ],
                    "Evil_Knight_Gruntmaster",
                ),
                encounter(
                    HATCHERY_BARKS,
                    vec![
                        wait("00 - IntroWait", ObjectiveSpec::InvasionWave),
                        wait("01 - IntroBark_01", ObjectiveSpec::InvasionWave),
                    ],
                    "Unused",
                ),
            ])
        };
        let mut run = DungeonRun::new(Uuid::nil(), hatchery);
        let mut host = Host::default();
        let mut now = T0;
        let mut tick = |run: &mut DungeonRun, host: &mut Host, ms: u64| {
            now += ms;
            run.tick(host, &view(&[PLACE]), &[], now)
        };
        let stage = |run: &DungeonRun, encounter: usize, stage: usize| {
            run.encounters[encounter].stages[stage].status
        };
        tick(&mut run, &mut host, 0);
        tick(&mut run, &mut host, STEP_MS);
        assert_eq!(stage(&run, FODDER, 0), StageStatus::Running);
        assert!(run.held(MINI_BOSS), "the Gruntmaster waits for the wave");
        assert_eq!(run.encounters[MINI_BOSS].status, EncounterStatus::Idle);
        assert_eq!(stage(&run, BARKS, 0), StageStatus::Running);
        assert!(host.spawned.is_empty(), "the setup spawns nothing");
        tick(&mut run, &mut host, WAIT_MS);
        tick(&mut run, &mut host, STEP_MS);
        assert_eq!(stage(&run, FODDER, 0), StageStatus::Done, "15 s of setup");
        assert_eq!(host.spawned.len(), 1, "the wave's mob");
        host.health.insert(1, 0);
        tick(&mut run, &mut host, STEP_MS);
        tick(&mut run, &mut host, STEP_MS);
        assert!(run.encounter_done(FODDER));
        assert!(!run.held(MINI_BOSS));
        assert_eq!(
            stage(&run, BARKS, 0),
            StageStatus::Done,
            "the first bark wait ends with the third wave"
        );
        tick(&mut run, &mut host, STEP_MS);
        assert_eq!(stage(&run, BARKS, 1), StageStatus::Running);
        assert_eq!(stage(&run, MINI_BOSS, 0), StageStatus::Running);
        tick(&mut run, &mut host, WAIT_MS);
        tick(&mut run, &mut host, STEP_MS);
        assert_eq!(host.spawned.len(), 2, "the Gruntmaster comes 15 s later");
        host.health.insert(2, 0);
        tick(&mut run, &mut host, STEP_MS);
        tick(&mut run, &mut host, STEP_MS);
        tick(&mut run, &mut host, STEP_MS);
        assert!(run.encounter_done(MINI_BOSS));
        assert!(
            run.completed(),
            "the bark encounter ended with the Gruntmaster"
        );
        // Another script keeps its encounters free.
        let free = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter()]));
        assert!(!free.held(0));
    }

    /// The encounters of a level with a script of its own wait for it: one starts when the script
    /// spawns it, begins again when the script takes it away and spawns it once more, and the run
    /// ends in the script's last state without the ones the script never spawned. When the script
    /// fails, all of them start.
    #[test]
    fn the_encounters_of_a_level_with_a_script_wait_for_it() {
        const DAILY: &str = "EncounterBossDaily";
        const TICK_MS: u64 = 100;
        const HEALTHY: u32 = 1;
        let twin = Encounter {
            name: DAILY.to_owned(),
            ..boss_encounter()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter(), twin]));
        run.wait_for_script();
        let boss = lowercase_crc32(&run.script.encounters[BOSS].name);
        let spawn = (
            0,
            LevelAction::Spawn {
                object: boss,
                state: HEALTHY,
                slice: None,
            },
        );
        let gone = (0, LevelAction::Despawn(boss));
        let mut host = Host::default();
        let mut now = T0;
        let mut tick = |run: &mut DungeonRun, host: &mut Host| {
            now += TICK_MS;
            run.tick(host, &view(&[PLACE]), &[], now)
        };
        tick(&mut run, &mut host);
        assert_eq!(run.encounters[BOSS].status, EncounterStatus::Idle);
        run.follow_script(&[spawn], false);
        tick(&mut run, &mut host);
        assert_eq!(run.encounters[BOSS].status, EncounterStatus::Running);
        assert_eq!(run.encounters[ADDS].status, EncounterStatus::Idle);

        run.encounters[BOSS].status = EncounterStatus::Done;
        assert!(tick(&mut run, &mut host).is_empty() || !run.completed());
        run.follow_script(&[gone, spawn], false);
        tick(&mut run, &mut host);
        assert_eq!(
            run.encounters[BOSS].status,
            EncounterStatus::Running,
            "the script brought it again"
        );
        run.encounters[BOSS].status = EncounterStatus::Done;
        tick(&mut run, &mut host);
        assert!(!run.completed(), "the script goes on");
        run.follow_script(&[], true);
        assert!(tick(&mut run, &mut host).contains(&ScriptOutcome::Completed));

        let mut failed = DungeonRun::new(Uuid::nil(), run.script.clone());
        failed.wait_for_script();
        assert!(!failed.stands(BOSS));
        failed.go_on_without_script();
        tick(&mut failed, &mut host);
        assert_eq!(failed.encounters[ADDS].status, EncounterStatus::Running);
    }

    /// A spawner without a slice of its own holds an encounter for each slice the script can give
    /// it: only the one of the slice given is there, and none without a script.
    #[test]
    fn a_script_gives_a_spawner_one_encounter() {
        const GIVEN: [u8; 16] = [1; 16];
        const OTHER: [u8; 16] = [2; 16];
        const HEALTHY: u32 = 1;
        let of = |given| Encounter {
            given: Some(given),
            ..boss_encounter()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![of(GIVEN), of(OTHER)]));
        assert!(!run.stands(0) && !run.stands(1), "no script gives one");
        run.wait_for_script();
        let object = lowercase_crc32(&run.script.encounters[0].name);
        let spawn = |slice| LevelAction::Spawn {
            object,
            state: HEALTHY,
            slice,
        };
        run.follow_script(&[(0, spawn(None))], false);
        assert!(!run.stands(0) && !run.stands(1));
        run.follow_script(&[(0, spawn(Some(GIVEN)))], false);
        assert!(run.stands(0) && !run.stands(1));
        run.follow_script(&[(0, LevelAction::Despawn(object))], false);
        assert!(!run.stands(0));
    }

    /// The solo trial `TrialSeason02Q12` (retail `Break-Some-Eggs-SOUL-TRIAL`): the fodder
    /// encounter's setup has no end, so the encounter never starts, and the trial ends with its
    /// boss.
    #[test]
    fn an_encounter_whose_first_stage_has_no_end_never_starts_and_the_run_ends_without_it() {
        const BOSS: usize = 0;
        const FODDER: usize = 1;
        let fodder = Encounter {
            name: "EncounterFodder01".to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0, 1],
            stages: vec![
                Stage {
                    name: "Wave_00 - Setup".to_owned(),
                    objectives: vec![objective(ObjectiveSpec::InvasionWave, 0, false)],
                    ..Stage::default()
                },
                Stage {
                    name: "Wave_02 - Cleanup".to_owned(),
                    objectives: vec![objective(ObjectiveSpec::InvasionWave, 3, true)],
                    ..Stage::default()
                },
            ],
            ..Encounter::default()
        };
        assert!(never_starts(&fodder));
        assert!(!never_starts(&boss_encounter()));
        let timed = Encounter {
            top_stages: vec![1, 0],
            ..fodder.clone()
        };
        assert!(
            !never_starts(&timed),
            "a first stage with a time limit ends"
        );
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![boss_encounter(), fodder.clone()]));
        assert!(run.held(FODDER));
        assert!(!run.held(BOSS));
        let mut host = Host::default();
        let mut now = T0;
        let mut completed = false;
        for _ in 0..200 {
            now += 500;
            for mob in 1..=host.next {
                host.health.insert(mob, 0);
            }
            let outcomes = run.tick(&mut host, &view(&[PLACE]), &[], now);
            completed |= outcomes.contains(&ScriptOutcome::Completed);
        }
        assert!(run.encounter_done(BOSS));
        assert_eq!(run.encounters[FODDER].status, EncounterStatus::Idle);
        assert!(completed && run.completed(), "the run ends with its boss");
        let open = DungeonRun::of_open_world(script(vec![fodder]), open_rules(), &|_| false);
        assert!(
            !open.held(0),
            "the open world keeps its encounters as they are"
        );
    }

    /// Content bundle 25810808, `TrialBrimstoneSandworm`, stage `Stage1_Sandworm`: the point
    /// spawner's mob row is empty, it spawns the Sandworm's creature slice, and the objective
    /// tracks the alias target of that slice.
    #[test]
    fn a_point_spawner_with_no_vitals_row_spawns_the_creature_of_the_slice_it_spawns() {
        const SANDWORM_SLICE: &str = "slices/characters/sandworm.dynamicslice";
        const SANDWORM: &str = "Sandworm";
        const SANDWORM_LEVEL: u32 = 75;
        let spawner = Target {
            name: "pointspawner_1wp_angryearth_sandworm_00".to_owned(),
            slices: vec![TargetSlice {
                path: "slices/arenas/events/sandworm/pointspawner_1wp_angryearth_sandworm_00.dynamicslice"
                    .to_owned(),
                mob: Some(TargetMob::default()),
                spawned_slices: vec![SANDWORM_SLICE.to_owned()],
                ..TargetSlice::default()
            }],
        };
        let creature = Target {
            name: "alias_angryearth_sandworm".to_owned(),
            slices: vec![TargetSlice {
                path: SANDWORM_SLICE.to_owned(),
                percent: 100,
                mob: Some(TargetMob {
                    vitals_id: SANDWORM.to_owned(),
                    category_id: String::new(),
                    level: SANDWORM_LEVEL,
                    buckets: None,
                }),
                ..TargetSlice::default()
            }],
        };
        let encounter = Encounter {
            name: SANDWORM.to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![Stage {
                name: "Stage1_Sandworm".to_owned(),
                spawns: vec![Spawn {
                    target: 0,
                    count: 1,
                    ..Spawn::default()
                }],
                objectives: vec![objective(
                    ObjectiveSpec::SliceDestroyed {
                        target: Some(1),
                        required: 1,
                    },
                    0,
                    false,
                )],
                ..Stage::default()
            }],
            targets: vec![spawner, creature],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        run.tick(&mut host, &view(&[PLACE]), &[], T0);
        assert_eq!(host.spawned, [(SANDWORM.to_owned(), PLACE)]);
        assert_eq!(stage_status(&run, 0), StageStatus::Running);
        host.health.insert(1, 0);
        run.tick(&mut host, &view(&[PLACE]), &[], T0 + 1);
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Done,
            "its death ends the stage"
        );
    }

    /// The lightning hazard's slice spawn: its delayed events bring its tornadoes 2, 12 and 22 s
    /// after it, its stage's `KillSpawns` at the 30 s limit leaves them, and its own 33 s end
    /// takes them (`CATACOMBS3` 449.6, 459.6, 469.6 and 480.6 s).
    #[test]
    fn a_slice_spawn_brings_its_timed_mobs_and_its_end_takes_them() {
        const TORNADO: &str = "AngryEarth_Dryad_Siren_Tornado_Catacombs";
        const HAZARD_S: u32 = 30;
        const LIFETIME_S: f32 = 33.0;
        let tornado = |delay_s: f32| nw_world::dungeon_scripts::TimedMob {
            delay_s,
            offset: [1.0, 0.0, 0.0],
            mob: TargetMob {
                vitals_id: TORNADO.to_owned(),
                category_id: String::new(),
                level: LEVEL,
                buckets: None,
            },
        };
        let hazard = Target {
            name: "dg_enc_catacombs_hazard_lightning".to_owned(),
            slices: vec![TargetSlice {
                path: "slices/catacombs/hazard/dg_enc_catacombs_hazard_lightning.dynamicslice"
                    .to_owned(),
                timed_mobs: vec![tornado(2.0), tornado(12.0), tornado(22.0)],
                lifetime_s: Some(LIFETIME_S),
                ..TargetSlice::default()
            }],
        };
        let stage = Stage {
            name: "Wave_02 - Begin Hazard".to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                ..Spawn::default()
            }],
            objectives: vec![objective(ObjectiveSpec::InvasionWave, HAZARD_S, true)],
            end_actions: vec![StageAction::KillSpawns],
            ..Stage::default()
        };
        let encounter = Encounter {
            name: "EncounterHazard".to_owned(),
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![stage],
            targets: vec![hazard],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        let at = |seconds: u64| T0 + seconds * MS_PER_S;
        let mut tick = |host: &mut Host, seconds: u64| {
            run.tick(host, &view(&[PLACE]), &[], at(seconds));
        };
        tick(&mut host, 0);
        tick(&mut host, 1);
        assert!(host.spawned.is_empty());
        tick(&mut host, 2);
        assert_eq!(host.spawned.len(), 1);
        assert_eq!(host.spawned[0].1, [PLACE[0] + 1.0, PLACE[1], PLACE[2]]);
        tick(&mut host, 12);
        tick(&mut host, 22);
        assert_eq!(host.spawned.len(), 3);
        tick(&mut host, u64::from(HAZARD_S));
        assert!(
            host.removed.is_empty(),
            "the stage's KillSpawns leaves them"
        );
        tick(&mut host, 32);
        assert!(host.removed.is_empty());
        tick(&mut host, 33);
        assert_eq!(host.removed, [1, 2, 3], "the slice's end takes them");
    }

    /// Every cutscene objective of the level scripts is in a solo trial, which takes one player
    /// ([`ObjectiveSpec::CutsceneFinished`]): no second player can still play the cutscene.
    #[cfg(feature = "local-data")]
    #[test]
    fn every_cutscene_objective_is_in_a_one_player_trial() {
        use nw_content::ContentBundle;
        use nw_content::instances::{InstanceCatalog, InstanceKind};
        use nw_world::dungeon_scripts::DungeonScripts;
        /// The cutscene objectives of build 25810808.
        const CUTSCENE_OBJECTIVES: usize = 12;
        let layout = nw_content::layout::repo_layout();
        let scripts = DungeonScripts::load(&layout).expect("dungeon scripts file");
        let bundle = ContentBundle::load(&layout).expect("bundle");
        let catalog = InstanceCatalog::from_tables(&bundle.tables);
        let mut found = 0;
        for (mode, level) in &scripts.game_modes {
            let objectives = level
                .encounters
                .iter()
                .flat_map(|encounter| &encounter.stages)
                .flat_map(|stage| &stage.objectives)
                .filter(|objective| {
                    matches!(objective.kind, ObjectiveSpec::CutsceneFinished { .. })
                })
                .count();
            if objectives > 0 {
                let instance = catalog.by_id(mode).expect(mode);
                assert_eq!(instance.kind, InstanceKind::SoloTrial, "{mode}");
                assert_eq!(instance.capacity, 1, "{mode}");
                found += objectives;
            }
        }
        assert_eq!(found, CUTSCENE_OBJECTIVES);
    }

    /// The retail hallway waves room (`dg_enc_catacombs_hallway_waves` of the tile file): four
    /// waves of 2, 2, 2 and 3 of one family, each 3 s after the kill that ends the one before:
    /// one death since the first wave, then two since each later wave began, as in `CATACOMBS5`
    /// (waves 81.0, 127.5, 143.0, 155.4 s after the deaths at 124.5, 127.9 and 140.0, 148.7 and
    /// 152.3 s) and `CATACOMBS3` (303.8, 311.0, 327.1, 335.6 s); the room's portal came at the
    /// last wave's end (`CATACOMBS3` 342.579 s at 448.00, 448.56).
    #[cfg(feature = "local-data")]
    #[test]
    fn the_hallway_waves_room_spawns_its_retail_waves() {
        use nw_world::catacomb_tiles::CatacombTiles;
        const WAVES: &str =
            "slices/catacombs/gameplay/hallwaygameplay/dg_enc_catacombs_hallway_waves.dynamicslice";
        const TRANSITION_MS: u64 = 3_000;
        let tiles =
            CatacombTiles::load(&nw_content::layout::repo_layout()).expect("catacomb tile file");
        let encounter = tiles
            .by_variation
            .values()
            .flat_map(|tile| &tile.encounters)
            .map(|entry| entry.encounter.clone())
            .find(|encounter| encounter.slice == WAVES)
            .expect("the hallway waves room");
        let families: HashMap<String, String> = encounter
            .targets
            .iter()
            .flat_map(|target| &target.slices)
            .filter_map(|slice| Some((slice.mob.as_ref()?.vitals_id.clone(), slice.family.clone())))
            .collect();
        let at = encounter.position;
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        let mut now = T0;
        let mut waves = Vec::new();
        let mut seen = 0;
        // Each step: kill the mobs it names (oldest first), then wait out the transition.
        for kills in [1_usize, 2, 2, 3] {
            run.tick(&mut host, &view(&[at]), &[], now);
            waves.push(host.spawned.len() - seen);
            seen = host.spawned.len();
            let alive: Vec<u64> = (1..=u64::try_from(seen).expect("count"))
                .filter(|entity| host.health.get(entity).is_some_and(|health| *health > 0))
                .take(kills)
                .collect();
            for entity in alive {
                host.health.insert(entity, 0);
            }
            now += 1;
            run.tick(&mut host, &view(&[at]), &[], now);
            assert_eq!(
                host.spawned.len(),
                seen,
                "no wave before its 3 s transition"
            );
            now += TRANSITION_MS;
        }
        assert_eq!(waves, [2, 2, 2, 3]);
        let kinds: std::collections::BTreeSet<&str> = host
            .spawned
            .iter()
            .filter_map(|(vitals, _)| families.get(vitals).map(String::as_str))
            .collect();
        assert_eq!(kinds.len(), 1, "one family: {kinds:?}");
    }

    /// Ticks `run` every 100 ms from `from_ms` to `to_ms` (both included) with a player at
    /// [`PLACE`].
    fn tick_through(run: &mut DungeonRun, host: &mut Host, from_ms: u64, to_ms: u64) {
        const TICK_MS: usize = 100;
        for now_ms in (from_ms..=to_ms).step_by(TICK_MS) {
            run.tick(host, &view(&[PLACE]), &[], now_ms);
        }
    }

    /// The Reekwater skeleton closet: its randomizer picks one spawner once, the picked crawler
    /// comes back 8 s after each death and keeps the wave open while it does, the wave's 120 s
    /// limit ends the comebacks, and the cleanup stage's deactivator turns the closet off and
    /// takes its living crawler at its 3 s end (`EXP-Lazarus-Instrumentality` 570.8 to 693.6 s).
    #[test]
    fn a_randomizer_keeps_its_pick_brings_it_back_and_a_deactivator_ends_it() {
        use nw_world::dungeon_scripts::{RandomizerChoice, SpawnRandomizer};
        const CRAWLER: &str = "Skeleton_Crawler_DG_Reekwater_00_Spawn";
        const ARCHER: &str = "Skeleton_Archer_DG_Reekwater_00_Spawn";
        const COMEBACK_S: f32 = 8.0;
        const COMEBACK_MS: u64 = 8_000;
        const VOLUME_M: f32 = 5.0;
        const WAVE_S: u32 = 120;
        const WAVE_MS: u64 = 120_000;
        const DEACTIVATOR_LIFE_S: f32 = 3.0;
        const DEACTIVATOR_LIFE_MS: u64 = 3_000;
        const DEATH_MS: u64 = 10_000;
        const TICK_MS: u64 = 100;
        let choice = |vitals: &str, respawn_s: Option<f32>| RandomizerChoice {
            mob: TargetMob {
                vitals_id: vitals.to_owned(),
                category_id: String::new(),
                level: 60,
                buckets: None,
            },
            offset: [0.0; 3],
            respawn_s,
            stop_radius_m: Some(VOLUME_M),
        };
        let closet = Target {
            name: "closet".to_owned(),
            slices: vec![TargetSlice {
                path: "slices/dungeon/reekwater/dungeon_reekwater_monster_closet_skeleton_randomizer.dynamicslice"
                    .to_owned(),
                randomizer: Some(SpawnRandomizer {
                    picks: [1, 1],
                    choices: vec![choice(CRAWLER, Some(COMEBACK_S)), choice(ARCHER, None)],
                }),
                ..TargetSlice::default()
            }],
        };
        let deactivator = Target {
            name: "deactivator".to_owned(),
            slices: vec![TargetSlice {
                path: "slices/dungeon/reekwater/dungeon_reekwater_deactivate_closet.dynamicslice"
                    .to_owned(),
                detectable_radius_m: Some(1.0),
                lifetime_s: Some(DEACTIVATOR_LIFE_S),
                ..TargetSlice::default()
            }],
        };
        let spawn = |target: usize| Spawn {
            target,
            count: 1,
            locations: vec![PLACE],
            ..Spawn::default()
        };
        let wave = Stage {
            name: "Wave_01".to_owned(),
            spawns: vec![spawn(0)],
            objectives: vec![objective(ObjectiveSpec::InvasionWave, WAVE_S, true)],
            ..Stage::default()
        };
        let cleanup = Stage {
            name: "Cleanup".to_owned(),
            spawns: vec![spawn(1)],
            objectives: vec![objective(ObjectiveSpec::WaitForParent, 0, false)],
            ..Stage::default()
        };
        let encounter = Encounter {
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0, 1],
            stages: vec![wave, cleanup],
            targets: vec![closet, deactivator],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        // The count roll, then the choice roll: the crawler.
        let mut host = Host {
            rolls: [0, 0].into(),
            ..Host::default()
        };
        tick_through(&mut run, &mut host, T0, T0 + DEATH_MS - TICK_MS);
        assert_eq!(host.spawned.len(), 1, "one spawner picked, one mob");
        assert_eq!(host.spawned[0].0, CRAWLER);
        host.kill(CRAWLER);
        let died_ms = T0 + DEATH_MS;
        tick_through(
            &mut run,
            &mut host,
            died_ms,
            died_ms + COMEBACK_MS - TICK_MS,
        );
        assert_eq!(host.spawned.len(), 1, "no comeback before its 8 s");
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Running,
            "a comeback keeps the wave"
        );
        tick_through(
            &mut run,
            &mut host,
            died_ms + COMEBACK_MS,
            died_ms + COMEBACK_MS,
        );
        assert_eq!(
            host.spawned.len(),
            2,
            "the crawler comes back 8 s after its death"
        );
        assert_eq!(host.spawned[1].0, CRAWLER, "the pick is kept");
        let second = 2;
        tick_through(
            &mut run,
            &mut host,
            died_ms + COMEBACK_MS + TICK_MS,
            T0 + WAVE_MS,
        );
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Done,
            "the wave's limit ends it"
        );
        let cleanup_ms = T0 + WAVE_MS;
        tick_through(
            &mut run,
            &mut host,
            cleanup_ms + TICK_MS,
            cleanup_ms + DEACTIVATOR_LIFE_MS - TICK_MS,
        );
        assert!(
            !host.removed.contains(&second),
            "the crawler stands until the deactivator ends"
        );
        tick_through(
            &mut run,
            &mut host,
            cleanup_ms + DEACTIVATOR_LIFE_MS,
            cleanup_ms + DEACTIVATOR_LIFE_MS + TICK_MS,
        );
        assert!(
            host.removed.contains(&second),
            "the deactivator's end takes the crawler"
        );
        assert_eq!(
            host.spawned.len(),
            2,
            "the closet brings no crawler back once it is off"
        );
    }

    /// The sun disk shield: its timeline plays while a player gathers it and holds its place
    /// between gathers, so gathers of 7.5, 6.4 and 2.4 s (retail: 7.5, 6.4 and 2.6 s, the first
    /// sights 0.2 to 0.3 s after the clip times) spawn two, then two, then two elementals at
    /// their spawners; an elemental's death does not end the shield's stage, the shield's
    /// gather does (`1624_0401_thedemonscauldron` 187.7 to 220.0 s).
    #[test]
    fn a_gathered_start_object_plays_its_timeline_and_holds_it_between_gathers() {
        use nw_world::dungeon_scripts::TimedMob;
        const ELEMENTAL: &str = "Sulfur_Elemental_Entity_Spawn";
        const CLIPS: [(f32, [f32; 3]); 8] = [
            (3.172, [-2.0, 0.0, 0.0]),
            (3.683, [2.0, 0.0, 0.0]),
            (9.570, [-2.0, -2.0, 0.0]),
            (10.108, [2.0, -2.0, 0.0]),
            (15.403, [-2.0, 0.0, 0.0]),
            (15.941, [2.0, 0.0, 0.0]),
            (16.425, [-2.0, -2.0, 0.0]),
            (16.989, [2.0, -2.0, 0.0]),
        ];
        // The retail gathers: (start, end) from the shield's spawn, milliseconds.
        const GATHERS: [(u64, u64); 3] = [(1_000, 8_500), (15_900, 22_300), (30_600, 33_000)];
        const SPAWNED_AFTER: [usize; 3] = [2, 4, 6];
        let shield = Target {
            name: "shield".to_owned(),
            slices: vec![TargetSlice {
                path: format!(
                    "slices/worldevents/brimstonesands/interact/{START_OBJECT}1624_diskatumshield.dynamicslice"
                ),
                gather_mobs: CLIPS
                    .iter()
                    .map(|(delay_s, offset)| TimedMob {
                        delay_s: *delay_s,
                        offset: *offset,
                        mob: TargetMob {
                            vitals_id: ELEMENTAL.to_owned(),
                            category_id: String::new(),
                            level: 60,
                            buckets: None,
                        },
                    })
                    .collect(),
                ..TargetSlice::default()
            }],
        };
        let kill_ai = Stage {
            name: "Wave_02 - Objective: Kill AI".to_owned(),
            spawns: vec![Spawn {
                target: 0,
                count: 1,
                locations: vec![PLACE],
                ..Spawn::default()
            }],
            objectives: vec![objective(
                ObjectiveSpec::SliceDestroyed {
                    target: Some(0),
                    required: 1,
                },
                0,
                false,
            )],
            ..Stage::default()
        };
        let encounter = Encounter {
            position: PLACE,
            auto_activate: true,
            top_stages: vec![0],
            stages: vec![kill_ai],
            targets: vec![shield],
            ..Encounter::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![encounter]));
        let mut host = Host::default();
        tick_through(&mut run, &mut host, T0, T0);
        assert_eq!(host.spawned.len(), 1, "the shield stands");
        let shield_entity = 1;
        let elementals = |host: &Host| {
            host.spawned
                .iter()
                .filter(|(id, _)| id == ELEMENTAL)
                .count()
        };
        let mut idle_from = T0;
        for ((start, end), spawned) in GATHERS.into_iter().zip(SPAWNED_AFTER) {
            tick_through(&mut run, &mut host, idle_from, T0 + start);
            host.gathered.insert(shield_entity);
            tick_through(&mut run, &mut host, T0 + start, T0 + end);
            host.gathered.remove(&shield_entity);
            assert_eq!(elementals(&host), spawned, "the timeline held its place");
            host.kill(ELEMENTAL);
            idle_from = T0 + end;
        }
        let places: Vec<[f32; 3]> = host.spawned[1..].iter().map(|(_, at)| *at).collect();
        let expected: Vec<[f32; 3]> = CLIPS[..6]
            .iter()
            .map(|(_, offset)| turned_point(*offset, PLACE, 0.0))
            .collect();
        assert_eq!(places, expected, "each elemental at its spawner");
        assert_eq!(
            stage_status(&run, 0),
            StageStatus::Running,
            "the elementals' deaths do not end it"
        );
        // The gather's end takes the shield away.
        host.health.remove(&shield_entity);
        tick_through(&mut run, &mut host, idle_from, idle_from + 200);
        assert_eq!(stage_status(&run, 0), StageStatus::Done);
        assert_eq!(elementals(&host), 6, "no timeline without its shield");
    }

    /// The open world trigger chains in the content files: the Reekwater closet's randomizer
    /// (one of three closet spawners, the crawler's 8 s comeback and 5 m volume) and its
    /// deactivator (a 1 m detectable sphere that ends after 3 s); the sun disk shield's eight
    /// timeline spawns; and the start object rows of the lighthouse lure, both powder kegs and
    /// the shield, so their `Interact with IO` and `Kill AI` stages can end.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_trigger_chains_hold_their_retail_sources_in_the_content_files() {
        use nw_content::layout::{ENCOUNTER_OBJECTS, repo_layout};
        use nw_content::town_props::TownProps;
        use nw_world::dungeon_scripts::DungeonScripts;
        const CLOSET: &str = "/dungeon_reekwater_monster_closet_skeleton_randomizer.dynamicslice";
        const DEACTIVATOR: &str = "/dungeon_reekwater_deactivate_closet.dynamicslice";
        const SHIELD: &str = "/io_worldevent_1624_diskatumshield.dynamicslice";
        const CRAWLER: &str = "Skeleton_Crawler_DG_Reekwater_00_Spawn";
        const ELEMENTAL: &str = "Sulfur_Elemental_Entity_Spawn";
        const CLOSET_SPAWNERS: usize = 3;
        const SHIELD_SPAWNS: usize = 8;
        const FIRST_CLIP_S: f32 = 3.172;
        const COMEBACK_S: f32 = 8.0;
        const VOLUME_M: f32 = 5.0;
        const DETECTABLE_M: f32 = 1.0;
        const DEACTIVATOR_LIFE_S: f32 = 3.0;
        const START_OBJECTS: [&str; 4] = [
            "slices/worldevents/reekwater/interact/lighthouselure/io_worldevent_0513_lighthouselure_01.dynamicslice",
            "slices/worldevents/reekwater/interact/powderkega/io_worldevent_0511_powderkega_01.dynamicslice",
            "slices/worldevents/reekwater/interact/powderkegb/io_worldevent_0511_powderkegb_01.dynamicslice",
            "slices/worldevents/brimstonesands/interact/io_worldevent_1624_diskatumshield.dynamicslice",
        ];
        let layout = repo_layout();
        let scripts = DungeonScripts::load(&layout).expect("dungeon scripts file");
        let slices_of = |path: &str| -> Vec<TargetSlice> {
            scripts
                .game_modes
                .values()
                .flat_map(|mode| &mode.encounters)
                .flat_map(|encounter| &encounter.targets)
                .flat_map(|target| &target.slices)
                .filter(|slice| slice.path.ends_with(path))
                .cloned()
                .collect()
        };
        let closets = slices_of(CLOSET);
        assert!(!closets.is_empty());
        for closet in &closets {
            let randomizer = closet.randomizer.as_ref().expect("the closet's randomizer");
            assert_eq!(randomizer.picks, [1, 1]);
            assert_eq!(randomizer.choices.len(), CLOSET_SPAWNERS);
            let crawler = randomizer
                .choices
                .iter()
                .find(|choice| choice.mob.vitals_id == CRAWLER)
                .expect("the crawler spawner");
            assert_eq!(crawler.respawn_s, Some(COMEBACK_S));
            assert_eq!(crawler.stop_radius_m, Some(VOLUME_M));
        }
        let deactivators = slices_of(DEACTIVATOR);
        assert!(!deactivators.is_empty());
        for deactivator in &deactivators {
            assert_eq!(deactivator.detectable_radius_m, Some(DETECTABLE_M));
            assert_eq!(deactivator.lifetime_s, Some(DEACTIVATOR_LIFE_S));
        }
        let shields = slices_of(SHIELD);
        assert!(!shields.is_empty());
        for shield in &shields {
            assert_eq!(shield.gather_mobs.len(), SHIELD_SPAWNS);
            assert!(
                shield
                    .gather_mobs
                    .iter()
                    .all(|timed| timed.mob.vitals_id == ELEMENTAL)
            );
            assert!((shield.gather_mobs[0].delay_s - FIRST_CLIP_S).abs() < 1e-3);
        }
        let objects = EncounterObjects::build(
            &TownProps::load(&layout, ENCOUNTER_OBJECTS).expect("objects table"),
        );
        for slice in START_OBJECTS {
            assert!(objects.is_kind(slice), "{slice} stands as a start object");
        }
    }

    /// Standing prefabs come as retail shows them (mob prefab table, retail captures of
    /// 2026-11-30): the siren boss's tornado (`dryad_siren_spawn_tornado_phase2`, a card with no
    /// ALC and no damage receiver that carries the boss's vitals, never hurt) is a start object
    /// with that card, no mob; the Ennead obelisk (`ai_goliaths_obelisk`,
    /// `Torso_Boss_Arcane_Conduit`, hurt 8 times through its damage receiver) and the totem of
    /// `0716_0101_malevolentofferings` (`Lost_Totem_60`, hurt 15 times) are mobs that stand: their
    /// look has no ALC state and they run no tree; a moving boss keeps its tree.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_real_standing_prefabs_spawn_as_retail_shows_them() {
        use nw_content::layout::repo_layout;
        use nw_content::mob_prefabs::{MobPrefabs, PrefabPlace};
        use nw_messages::MemberState;
        use nw_world::dungeon_scripts::DungeonScripts;

        use crate::mob_ai::{AiRates, LookAssets, MobAi};
        use crate::player_content::MobLooks;
        use crate::world::slots::Slot;

        const TORNADO: &str = "/dryad_siren_spawn_tornado_phase2.dynamicslice";
        const OBELISK: &str = "/ai_goliaths_obelisk.dynamicslice";
        const OBELISK_MOB: &str = "Torso_Boss_Arcane_Conduit";
        const TOTEM: &str = "Lost_Totem_60";
        const SIREN: &str = "Dryad_Siren";
        const AT: [f32; 3] = [10.0, 20.0, 30.0];
        const INTEREST: u16 = 5;
        let layout = repo_layout();
        let scripts = DungeonScripts::load(&layout).expect("dungeon scripts file");
        let slices_of = |path: &str| -> Vec<TargetSlice> {
            scripts
                .game_modes
                .values()
                .flat_map(|mode| &mode.encounters)
                .flat_map(|encounter| &encounter.targets)
                .flat_map(|target| &target.slices)
                .filter(|slice| slice.path.ends_with(path))
                .cloned()
                .collect()
        };
        let tornadoes = slices_of(TORNADO);
        assert!(!tornadoes.is_empty());
        assert!(tornadoes.iter().all(|slice| slice.mob.is_none()), "no mob");
        let obelisks = slices_of(OBELISK);
        assert!(!obelisks.is_empty());
        assert!(obelisks.iter().all(|slice| {
            slice
                .mob
                .as_ref()
                .is_some_and(|mob| mob.vitals_id == OBELISK_MOB)
        }));
        let prefabs = MobPrefabs::load(&layout).expect("mob prefab table");
        let (looks, _) = MobLooks::of(&prefabs);
        let tornado = looks
            .object(tornadoes[0].guid)
            .expect("the tornado's retail object card");
        assert!(tornado.alc.is_none() && matches!(tornado.place, PrefabPlace::Position(_)));
        let mut objects = EncounterObjects::default();
        objects.add_object_look(&tornadoes[0].path, tornado);
        let number = objects
            .spawn(&tornadoes[0].path, AT, 0.0)
            .expect("the tornado stands");
        let group = objects
            .group(
                number,
                Slot {
                    interest: INTEREST,
                    new: true,
                },
                &mut HashMap::new(),
            )
            .expect("its card");
        let card = group
            .members
            .iter()
            .find_map(|member| match &member.state {
                MemberState::GdeMetadata(card) => card.asset,
                _ => None,
            })
            .expect("card");
        assert_eq!(card.id, tornadoes[0].guid);
        assert!(
            group
                .members
                .iter()
                .all(|member| !matches!(member.state, MemberState::Alc(_)))
        );
        let vitals = group
            .members
            .iter()
            .find_map(|member| match &member.state {
                MemberState::Vitals(vitals) => vitals.slot_0.and_then(|slot| slot.vitals_id),
                _ => None,
            })
            .expect("the boss's vitals");
        assert_eq!(vitals, lowercase_crc32(SIREN));
        let place = group
            .members
            .iter()
            .find_map(|member| match &member.state {
                MemberState::Position(place) => place.position,
                _ => None,
            })
            .expect("its place");
        assert_eq!(
            place,
            nw_messages::position::WorldPosition::from_metres(AT[0], AT[1], AT[2]).expect("place")
        );
        let defaults: LookAssets = prefabs.default_assets().collect();
        let standing = prefabs
            .iter()
            .filter(|(_, prefab)| prefab.stands())
            .map(|((_, asset), _)| asset);
        let ai = MobAi::load(&layout, std::iter::empty(), AiRates::default(), defaults)
            .expect("AI data")
            .with_standing(standing);
        for vitals in [OBELISK_MOB, TOTEM] {
            let look = looks.look(lowercase_crc32(vitals), None).expect(vitals);
            assert!(
                look.alc.is_none() && !look.object,
                "{vitals} stands as a mob"
            );
            assert_eq!(
                ai.archetype_for(lowercase_crc32(vitals), None),
                None,
                "{vitals} runs no tree"
            );
        }
        let siren = looks.look(lowercase_crc32(SIREN), None).expect("the boss");
        assert!(siren.alc.is_some(), "the boss moves");
        assert!(
            ai.archetype_for(lowercase_crc32(SIREN), None).is_some(),
            "the boss runs its tree"
        );
    }

    /// The Preiddeu Farms defence "Sneed's Revenge" runs as retail: a player unloads its cart,
    /// the supplies' wave holds 180 s while the Lost sub waves come, and Farmer Sneed comes to his
    /// spawn point 1 s after it (a shared retail capture of the event, record time 1781615888 s
    /// on: the first sub wave's Lost at 31 s, Sneed at 202 s at 7622.3, 2986.0). His death ends
    /// the event, and it comes back after its spawner's respawn time (180 to 300 s in the game
    /// data; no capture shows a second run: Inferred). Before, the content tool left the spawn
    /// group out, and its encounter spawns stood as plain mobs: Sneed came back 62 s after each
    /// kill (game VM 2026-11-29 21:42:20 and 21:43:22).
    #[cfg(feature = "local-data")]
    #[test]
    fn the_real_preiddeu_farms_defence_brings_farmer_sneed_after_its_supplies_wave() {
        use nw_content::layout::ENCOUNTER_OBJECTS;
        use nw_content::layout::repo_layout;
        use nw_content::town_props::TownProps;
        use nw_world::dungeon_scripts::DungeonScripts;
        const LAKESIDE: &str = "Enc_WorldEvent_LakesideFarm_LostAttack_Spawngroup";
        const SNEED: &str = "Withered_Brute_Named_00";
        const SNEED_AT: [f32; 2] = [7622.302, 2986.004];
        const AT_M: f32 = 0.1;
        /// The supplies' wave and Sneed's delay after it (retail: 21 s to 202 s).
        const DEFEND_MS: u64 = 181_000;
        const SLACK_MS: u64 = 2_000;
        const RESPAWN_S: [f32; 2] = [180.0, 300.0];
        const STEP_MS: u64 = 1_000;
        const RUN_MS: u64 = 900_000;
        /// The spawn group's encounter spawns of the world file at its place: Sneed, five risen,
        /// two withered grunts and the supplies.
        const GROUP_SPAWNS: usize = 9;
        let layout = repo_layout();
        let scripts = DungeonScripts::load(&layout).expect("dungeon scripts file");
        let lakeside = scripts
            .game_mode(OPEN_WORLD_LEVEL)
            .expect("open world")
            .encounters
            .iter()
            .find(|encounter| encounter.name == LAKESIDE)
            .expect("the Preiddeu Farms defence")
            .clone();
        assert_eq!(
            lakeside.spawner.map(|spawner| spawner.respawn_s),
            Some(RESPAWN_S)
        );
        let cart = start_object_slice(&lakeside)
            .expect("its start object")
            .to_owned();
        assert!(cart.contains(LAKESIDE_CART));
        let objects = EncounterObjects::build(
            &TownProps::load(&layout, ENCOUNTER_OBJECTS).expect("objects table"),
        );
        assert!(objects.is_kind(&cart), "the cart stands as a start object");
        let at = lakeside.position;
        // The open map leaves the spawn group's encounter spawns to the event.
        let world = nw_world::WorldFile::load(&layout, OPEN_WORLD_LEVEL).expect("world file");
        let left_out = world
            .vitals
            .iter()
            .filter(|spawn| crate::mobs::in_scripted_group(spawn, &[at]))
            .count();
        assert_eq!(left_out, GROUP_SPAWNS);
        let mut run = DungeonRun::of_open_world(script(vec![lakeside]), open_rules(), &|_| false);
        let mut host = Host::default();
        let (mut carts, mut unloaded_ms, mut sneed) = (Vec::new(), None, None);
        let mut now = T0;
        while now < T0 + RUN_MS {
            now += STEP_MS;
            run.tick(&mut host, &view(&[at]), &[], now);
            for (index, (spawned, place)) in host.spawned.iter().enumerate() {
                let entity = u64::try_from(index).expect("an index") + 1;
                if spawned.contains(LAKESIDE_CART) && !carts.contains(&entity) {
                    // A player unloads the cart the moment it stands.
                    carts.push(entity);
                    host.health.insert(entity, 0);
                    unloaded_ms.get_or_insert(now);
                }
                if spawned == SNEED && sneed.is_none() {
                    sneed = Some((entity, *place, now));
                }
            }
            if let Some((entity, _, _)) = sneed
                && carts.len() == 1
            {
                // The player kills Sneed; the event ends.
                host.health.insert(entity, 0);
            }
        }
        let unloaded_ms = unloaded_ms.expect("the cart stood");
        let (_, place, came_ms) = sneed.expect("Farmer Sneed came");
        assert!(
            (place[0] - SNEED_AT[0]).hypot(place[1] - SNEED_AT[1]) < AT_M,
            "at his spawn point: {place:?}"
        );
        let after_ms = came_ms - unloaded_ms;
        assert!(
            after_ms.abs_diff(DEFEND_MS) <= SLACK_MS,
            "{after_ms} ms after the cart"
        );
        assert!(carts.len() >= 2, "the event comes back after its end");
    }

    /// `99B_MSQ_05_findingfort` (`The Gates of Great Cleave`) waits for the added event of
    /// `WorldEvent_Enc_99B_MSQ_YonasRetreat`'s participant tracker, then for its success event.
    /// A player who comes into its volume gets the added event; the player uses its start
    /// object, then kills every mob its waves spawn: the encounter ends, so its success event
    /// goes out. A Discord report: the quest stayed at that step after the waves were cleared
    /// (the added event never went out, so the step before the success event never ended).
    #[cfg(feature = "local-data")]
    #[test]
    fn the_real_yonas_retreat_ends_when_its_waves_are_killed() {
        use nw_content::layout::repo_layout;
        use nw_world::dungeon_scripts::DungeonScripts;
        const YONAS_RETREAT: &str = "WorldEvent_Enc_99B_MSQ_YonasRetreat";
        const SUCCESS: &str = "99B_MSQ_05_YonasRetreat_WaveComplete";
        const ADDED: &str = "99B_MSQ_05_YonasRetreatProx_Added";
        const PLAYER: u64 = 7;
        /// The waves' spawns: six swarmers, two hounds, a cultist and a swordsman.
        const WAVE_MOBS: usize = 10;
        const STEP_MS: u64 = 500;
        /// Past the last wave's last spawn (25 s) and its 30 s wave time.
        const RUN_MS: u64 = 120_000;
        let scripts = DungeonScripts::load(&repo_layout()).expect("dungeon scripts file");
        let retreat = scripts
            .game_mode(OPEN_WORLD_LEVEL)
            .expect("open world")
            .encounters
            .iter()
            .find(|encounter| encounter.name == YONAS_RETREAT)
            .expect("the Yonas retreat")
            .clone();
        let at = retreat.position;
        let mut run = DungeonRun::of_open_world(script(vec![retreat]), open_rules(), &|_| false);
        assert_eq!(
            run.success_event_of(0).map(|(_, _, event)| event),
            Some(SUCCESS)
        );
        let mut host = Host::default();
        let mut done_ms = None;
        let mut added = Vec::new();
        let mut now = T0;
        while now < T0 + RUN_MS && done_ms.is_none() {
            now += STEP_MS;
            let outcomes = run.tick(&mut host, &view(&[at]), &[], now);
            if outcomes.contains(&ScriptOutcome::EncounterDone(0)) {
                done_ms = Some(now);
            }
            added.extend(run.note_event_players(|_, _| vec![PLAYER], now));
            // The player uses the start object and kills each mob as it comes.
            for entity in 1..=host.next {
                host.health.entry(entity).and_modify(|health| *health = 0);
            }
        }
        let mobs = host
            .spawned
            .iter()
            .filter(|(spawned, _)| !spawned.contains(YONAS_RETREAT_OBJECT))
            .count();
        assert_eq!(mobs, WAVE_MOBS, "{:?}", host.spawned);
        assert!(done_ms.is_some(), "the encounter ended: {:?}", host.spawned);
        assert_eq!(
            added,
            [(PLAYER, ADDED.to_owned())],
            "the player became a participant once"
        );
    }

    /// The open world script file keeps the spawn counts and comebacks the retail ledgers show:
    /// the festering hive's sustain swarmer is one that comes back 7 s after its death
    /// (`Corrupted-Breaches-Festering-Hive-lvl45` 58.0 -> 65.1 s, `-lvl55` 30.4 -> 37.5 s); the
    /// infested grove's sustain spawner makes three at once (`Corrupted-Breaches-Infested-Grove-
    /// lvl25` 23.7 to 24.1 s); the holdout's swordsman spawner makes three that never come back
    /// (`99a_msq_01b_learnsoulwardens` 246.0, 260.8 and 275.8 s, nine in all); a place marker
    /// (`stag_spawn_loc`) spawns no mob.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_open_world_scripts_keep_the_retail_spawn_counts_and_comebacks() {
        use nw_world::dungeon_scripts::DungeonScripts;
        const OPEN_WORLD: &str = "newworld_vitaeeterna";
        const HIVE_SUSTAIN: &str = "/darkness_ai_minor_hive_sustain_00.dynamicslice";
        const GROVE_SUSTAIN: &str = "/darkness_ai_swarmers_sustain_00.dynamicslice";
        const HOLDOUT_SWORDSMEN: &str = "/holdout_areaspawner_swordsman.dynamicslice";
        const STAG_MARKER: &str = "/stag_spawn_loc.dynamicslice";
        const HIVE_RESPAWN_S: f32 = 7.0;
        const GROVE_LIVE: u32 = 3;
        const HOLDOUT_LIVE: u32 = 3;
        let scripts =
            DungeonScripts::load(&nw_content::layout::repo_layout()).expect("dungeon scripts file");

        let slices_of = |level: Option<&str>, path: &str| -> Vec<TargetSlice> {
            scripts
                .game_modes
                .iter()
                .filter(|(name, _)| level.is_none_or(|level| level == name.as_str()))
                .flat_map(|(_, mode)| &mode.encounters)
                .flat_map(|encounter| &encounter.targets)
                .flat_map(|target| &target.slices)
                .filter(|slice| slice.path.ends_with(path))
                .cloned()
                .collect()
        };
        let hive = slices_of(Some(OPEN_WORLD), HIVE_SUSTAIN);
        assert!(!hive.is_empty());
        for slice in &hive {
            assert_eq!(slice.mobs_per_spawn, 1);
            let refill = slice.refill.as_ref().expect("the hive swarmer comes back");
            assert!((refill.respawn_s[0] - HIVE_RESPAWN_S).abs() < f32::EPSILON);
        }
        let grove = slices_of(Some(OPEN_WORLD), GROVE_SUSTAIN);
        assert!(!grove.is_empty());
        assert!(grove.iter().all(|slice| slice.mobs_per_spawn == GROVE_LIVE));
        let holdout = slices_of(Some(OPEN_WORLD), HOLDOUT_SWORDSMEN);
        assert!(!holdout.is_empty());
        for slice in &holdout {
            assert_eq!(slice.mobs_per_spawn, HOLDOUT_LIVE);
            assert!(slice.refill.is_none(), "no holdout swordsman came back");
        }
        let markers = slices_of(None, STAG_MARKER);
        assert!(!markers.is_empty());
        assert!(markers.iter().all(|slice| slice.mob.is_none()));
    }

    /// The Myrkgard north portal (`enc_darkness_major_portal_sm_01`) and its hazard.
    const PORTAL_SLICE: &str =
        "slices/darkness/events/pois/enc_darkness_major_portal_sm_01.dynamicslice";
    const HAZARD_SLICE: &str =
        "slices/darkness/events/general/hazards/darkness_hazard_corruption_major_l4.dynamicslice";

    /// A Myrkgard event: its stage spawns the hazard and a mob and ends with the mob's death;
    /// difficulty 6 and its one reward event (`Playthrough_Part_18`).
    fn myrkgard_event() -> Encounter {
        Encounter {
            name: "Enc_Darkness_Major_Portal_SM_01_Spawn.slice".to_owned(),
            slice: PORTAL_SLICE.to_owned(),
            position: PLACE,
            auto_activate: true,
            grace_period_s: GRACE_S,
            detection_radius_m: Some(RADIUS_M),
            top_stages: vec![0],
            stages: vec![Stage {
                name: "Wave_00 - Setup".to_owned(),
                spawns: [0, 1]
                    .into_iter()
                    .map(|target| Spawn {
                        target,
                        count: 1,
                        ..Spawn::default()
                    })
                    .collect(),
                objectives: vec![objective(
                    ObjectiveSpec::SliceDestroyed {
                        target: Some(0),
                        required: 1,
                    },
                    0,
                    false,
                )],
                ..Stage::default()
            }],
            targets: vec![
                target(ADD_VITALS),
                Target {
                    name: HAZARD_SLICE.to_owned(),
                    slices: vec![TargetSlice {
                        path: HAZARD_SLICE.to_owned(),
                        difficulty: Some(4),
                        ..TargetSlice::default()
                    }],
                },
            ],
            difficulty: Some(6),
            rewards: Some(nw_world::level_script::DifficultyRewards {
                radius_m: 500.0,
                events: vec!["Event_MyrkgardKeyFragment5".to_owned()],
                global_event: GLOBAL_EVENT.to_owned(),
            }),
            ..Encounter::default()
        }
    }

    /// The quest encounter `Enc_Quest_04A_Side02_ObeliskDefenders_01`: no reward list, its
    /// success event `04A_Side02_02_Encounter_01_Success` for the players in its 30 m volume.
    #[test]
    fn an_encounter_s_success_event_counts_within_its_volume() {
        const SUCCESS: &str = "04A_Side02_02_Encounter_01_Success";
        let quest_encounter = Encounter {
            rewards: Some(nw_world::level_script::DifficultyRewards {
                radius_m: 0.0,
                events: Vec::new(),
                global_event: SUCCESS.to_owned(),
            }),
            detection_radius_m: Some(DEFAULT_SUCCESS_RADIUS_M),
            ..myrkgard_event()
        };
        let plain = Encounter {
            rewards: None,
            ..myrkgard_event()
        };
        let no_volume = Encounter {
            detection_radius_m: None,
            ..quest_encounter.clone()
        };
        let run = DungeonRun::new(Uuid::nil(), script(vec![quest_encounter, plain, no_volume]));
        assert_eq!(
            run.success_event_of(0),
            Some((PLACE, DEFAULT_SUCCESS_RADIUS_M, SUCCESS))
        );
        assert_eq!(run.rewards_of(0), None, "no reward event");
        assert_eq!(run.success_event_of(1), None);
        assert_eq!(
            run.success_event_of(2).map(|(_, radius_m, _)| radius_m),
            Some(DEFAULT_SUCCESS_RADIUS_M)
        );
    }

    /// Retail `Playthrough_Part_18` (the north Myrkgard portal): its success gives its one
    /// event, the key fragment, at difficulty 6, and no global success event.
    #[test]
    fn a_myrkgard_event_gives_its_one_event_at_its_difficulty() {
        let run = DungeonRun::new(Uuid::nil(), script(vec![myrkgard_event()]));
        let (_, _, event) = run.rewards_of(0).expect("reward");
        assert_eq!(event, "Event_MyrkgardKeyFragment5");
    }

    /// A hazard target of several difficulties spawns its highest one not above the
    /// encounter's: the hazard alias (`_l1` to `_l4`) its `_l4` at difficulty 6 and its `_l2`
    /// at 2, a lone `_l4` hazard at 6, nothing of `_l2` to `_l4` at 1.
    #[test]
    fn a_target_spawns_its_highest_difficulty_not_above_the_encounters() {
        let slice = |difficulty: u32| TargetSlice {
            path: format!("darkness_hazard_corruption_major_l{difficulty}.dynamicslice"),
            difficulty: Some(difficulty),
            ..TargetSlice::default()
        };
        let alias = Target {
            name: "alias_darkness_corruption_hazard_major.aliasasset".to_owned(),
            slices: (1..=4).map(slice).collect(),
        };
        let spawned = |target: &Target, difficulty: u32| -> Vec<u32> {
            target
                .slices
                .iter()
                .filter(|slice| of_difficulty(target, slice, Some(difficulty)))
                .filter_map(|slice| slice.difficulty)
                .collect()
        };
        assert_eq!(spawned(&alias, 6), [4]);
        assert_eq!(spawned(&alias, 2), [2]);
        let lone = Target {
            name: HAZARD_SLICE.to_owned(),
            slices: vec![slice(4)],
        };
        assert_eq!(spawned(&lone, 6), [4]);
        let high = Target {
            name: "high".to_owned(),
            slices: (2..=4).map(slice).collect(),
        };
        assert!(spawned(&high, 1).is_empty());
    }

    /// Retail `Playthrough_Part_18`: the north portal's `ApplyCurseL4` stood while the portal
    /// ran and went 10.2 s after its success. The event's own areas open as it is shown, its
    /// hazard's at the stage's spawn; a reset takes the spawn's away and keeps its own; both go
    /// 10.2 s after the success.
    #[test]
    fn an_events_areas_stand_until_shortly_after_its_success() {
        let mut host = Host {
            area_slices: vec![PORTAL_SLICE.to_owned(), HAZARD_SLICE.to_owned()],
            ..Host::default()
        };
        let mut run = DungeonRun::new(Uuid::nil(), script(vec![myrkgard_event()]));
        let here = view(&[PLACE]);
        run.tick(&mut host, &here, &[], T0);
        assert_eq!(host.open_area_slices(), [PORTAL_SLICE, HAZARD_SLICE]);
        run.order_reset(lowercase_crc32(&myrkgard_event().name));
        run.tick(&mut host, &here, &[], T0 + 2);
        assert_eq!(
            host.open_area_slices(),
            [PORTAL_SLICE],
            "the reset keeps the event's own"
        );
        let start = T0 + 3;
        run.tick(&mut host, &here, &[], start);
        assert_eq!(host.open_area_slices(), [PORTAL_SLICE, HAZARD_SLICE]);
        host.kill(ADD_VITALS);
        let outcomes = run.tick(&mut host, &here, &[], start + 1);
        assert!(outcomes.contains(&ScriptOutcome::EncounterDone(0)));
        run.tick(&mut host, &here, &[], start + AREAS_AFTER_SUCCESS_MS);
        assert_eq!(host.open_area_slices().len(), 2, "they stand 10.2 s");
        run.tick(&mut host, &here, &[], start + 1 + AREAS_AFTER_SUCCESS_MS);
        assert!(host.open_area_slices().is_empty());
    }

    /// The real `QuestLiang` script (retail `99f_msq_er_fightliang`): Liang's phase events take
    /// the boss encounter through its stages, his death with `Phase4_started` ends it, and its
    /// success is the quest step's game event.
    #[test]
    fn the_real_liang_script_ends_with_his_death() {
        use nw_content::layout::repo_layout;
        use nw_world::dungeon_scripts::DungeonScripts;
        const LIANG: &str = "Abominable_Liang_MSQ";
        const SOUL_EVENT: &str = "99F_MSQ_08_Liang_Soul_Separation_interact";
        const PHASES: [&str; 3] = ["Phase1_started", "Phase2_started", "Phase3_started"];
        const DEATH_EVENT: &str = "Phase4_started";
        const STEP_MS: u64 = 1_000;
        const CLEANUP_STEPS: u32 = 5;
        let scripts = DungeonScripts::load(&repo_layout()).expect("dungeon scripts file");
        let liang_script = scripts.game_mode("QuestLiang").expect("Liang").clone();
        let mut run = DungeonRun::of_trial(Uuid::nil(), liang_script, false);
        assert_eq!(run.script.encounters.len(), 1, "the quest twin alone");
        let at = run.script.encounters[0].position;
        let mut host = Host::default();
        let mut now = T0;
        let mut outcomes = Vec::new();
        let mut tick = |run: &mut DungeonRun, host: &mut Host, events: Vec<(u64, String)>| {
            now += STEP_MS;
            let seen = ScriptView {
                events,
                ..view(&[at])
            };
            run.tick(host, &seen, &[], now)
        };
        tick(&mut run, &mut host, Vec::new());
        tick(&mut run, &mut host, Vec::new());
        let liang = host
            .spawned
            .iter()
            .position(|(vitals, _)| vitals == LIANG)
            .map(|index| u64::try_from(index).expect("index") + 1)
            .expect("Liang spawned");
        for phase in PHASES {
            tick(&mut run, &mut host, vec![(liang, phase.to_owned())]);
            tick(&mut run, &mut host, Vec::new());
        }
        assert!(!run.encounter_done(0), "he lives");
        host.health.insert(liang, 0);
        outcomes.extend(tick(
            &mut run,
            &mut host,
            vec![(liang, DEATH_EVENT.to_owned())],
        ));
        for _ in 0..CLEANUP_STEPS {
            outcomes.extend(tick(&mut run, &mut host, Vec::new()));
        }
        let stages: Vec<(&str, StageStatus)> = run.script.encounters[0]
            .stages
            .iter()
            .zip(&run.encounters[0].stages)
            .map(|(stage, state)| (stage.name.as_str(), state.status))
            .collect();
        assert!(
            outcomes.contains(&ScriptOutcome::EncounterDone(0)),
            "stages {stages:?}"
        );
        assert!(outcomes.contains(&ScriptOutcome::Completed));
        assert_eq!(
            run.success_event_of(0).map(|(_, _, event)| event),
            Some(SOUL_EVENT)
        );
    }

    /// Live 2026-12-20 01:05Z: the Lost Legacy run had ended (every encounter done), and the
    /// next entry stood in the ended run. The run's end goes to the director in the instance
    /// beat, which then gives the next entry a new run.
    #[test]
    fn an_ended_run_tells_the_director_in_the_instance_beat() {
        use super::super::instances::tests::{content, instance_sim, trial};
        use crate::world::tests::NOW;
        const INSTANCE: Uuid = Uuid::from_u128(7);
        const PHASE: u64 = 1;
        let mode = trial();
        let mut world = instance_sim(&mode, content());
        assert_eq!(
            world.open_instance(INSTANCE, &mode.id, PHASE, Vec::new(), None, NOW),
            nw_bus::InstanceOpened::Opened
        );
        let run_ended = |world: &mut SimWorld| {
            world
                .instance_beat(NOW)
                .and_then(|beat| beat.running)
                .expect("running")
                .run_ended
        };
        assert!(!run_ended(&mut world), "the run goes on");
        let run = DungeonRun::new(INSTANCE, script(vec![boss_encounter()]));
        world.instance_run_ended(&run, "every encounter done", NOW);
        assert!(run_ended(&mut world), "the run ended");
    }

    /// a success event that pays gives its experience and one log entry; one that pays nothing
    /// only counts for the quests
    #[test]
    fn a_paying_success_event_pays_and_is_logged() {
        use nw_content::rewards::Rewards;

        use crate::world::tests::{NOW, SERVER_TIME, admit_at, world_with_spawns};
        const PLAYER: u64 = 1;
        const HUNT: &str = "FL_DarknessHunt_GlobalSuccess";
        const BREACH: &str = "Darkness_Any_GlobalSuccess";
        const HUNT_XP: u32 = 370;
        let mut world = world_with_spawns(Vec::new());
        std::sync::Arc::make_mut(&mut world.content).rewards = Rewards::build([
            (
                HUNT.to_owned(),
                Reward {
                    experience: HUNT_XP,
                    ..Reward::default()
                },
            ),
            (BREACH.to_owned(), Reward::default()),
        ]);
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let entity = world.player_by_number(PLAYER).expect("player");
        world.give_encounter_reward(PLAYER, BREACH, NOW);
        let player = world.world.get::<Player>(entity).expect("player");
        assert!(!player.game_events.has_change());
        world.give_encounter_reward(PLAYER, HUNT, NOW);
        let player = world.world.get::<Player>(entity).expect("player");
        assert_eq!(player.experience, HUNT_XP);
        assert!(player.game_events.has_change());
    }
}
