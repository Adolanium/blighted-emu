// SPDX-License-Identifier: AGPL-3.0-or-later
//! The game mode entity of an expedition (`InstanceKind::Expedition`) and of a trial (module
//! text): its state, its objective, the run's score and times, and the mutation curse meter on
//! it (findings
//! `2026-11-11-dungeon-gates-and-game-mode-state.md` section 5, `2026-11-13-catacomb-erosion.md`
//! sections C11 to C15). The shared game mode entity code is [`super::game_mode_entity`]; the
//! script values of each expedition are [`super::expedition_scripts`]; the meter runs on the
//! shared affliction runtime ([`super::afflictions::AfflictionMeters`]).
//!
//! **Observed** (44 retail expedition ledgers of 12 expeditions; seconds from each ledger's first
//! record):
//!
//! - The instance has one game mode entity: a card with a `GdeRef` and no asset, the game mode
//!   state (2343) on component 2 and the objectives (3857) on component 3 (Starstone 7.282 s).
//! - Its first state: script state 0, an empty spawner list, the mode's CRC as mode and map,
//!   the participant lists, empty raid ids, 19 values ([`ENTRY_VALUES`]: `timeToBeat` and its
//!   twin `d7e74d93` hold the expedition's time to beat), the timers `GameModeTimeout` (the
//!   opening + 3 h) and `TimeLimit` (the opening + 600 s, every dungeon's
//!   `TimerThresholdDefault`), the empty global affliction data and linked mode 0. Its
//!   objectives: tracked empty, the active record of the expedition's objective (id and
//!   instance the same in every run of one expedition, accept time the opening, POI) and no
//!   task; all three lists at the version of the state's lists (one counter for both members).
//! - A participant's status is a set of bits (the client's
//!   `eGameModeParticipantStatus_ActiveFlag`, `_DeadFlag`, `_DeathsDoorFlag`): 2 while its
//!   client loads (Starstone 7.282 s: `3, 2, 3`), 3 once in the game (11.852 s), 7 dead
//!   (178.243 s), 11 at death's door (Barnacles 285.941 s, 10 to 30 s; then 3, revived, 148
//!   times, or 7, 61 times), and with the bit 16 while in combat in a Fiendish run only (757
//!   changes in `20261002-184508-050`, none in the 43 other ledgers; the curse script's rise
//!   tests it). Inferred: bit 1 is the client in the game ([`Vitals::spawned`]).
//! - The bit 2 is the player online (Observed: 173 of 183 changes of it in 11 ledgers come within
//!   0.21 s before to 0.26 s after the social service's `OnPlayerOnlineStateChange` (4128) about
//!   that participant's character, state 0 with the bit off and 1 with it on; the other 10 are dead
//!   or death's door changes of an offline player, 1 to 5 or 9). A player whose connection ends
//!   stays in the lists without it and gets it back when its character comes again
//!   ([`SimWorld::expedition_went_offline`]); the 20 to 36 s drops every 2 to 3 minutes of two
//!   players are their clients' own social connection drops. Inferred: an offline participant is
//!   never down for a team wipe, and stays until the instance closes.
//! - Its participant state names the entity with the flags `11 00 07` and the mutation context:
//!   empty in a normal run, the run's mutation in a mutated one.
//! - The script state is the count of the objective's done tasks, which end in the script's
//!   order (Starstone 360.171 s: 6 to 12, its ampitheater exit and the five mutation tasks of a
//!   normal run at once; the Depths, which has no task 1: state 1 with task 2 done). A task of
//!   [`ExpeditionScript::area_tasks`] ends when an online participant stands in its trigger
//!   area. **Inferred**: retail ends each task in turn (every step is +1 but the mutation one);
//!   the tasks before an area task whose own end the sim does not see (encounter ends,
//!   interactions) end with it, and standing in the area counts, not only the entry. The task
//!   list holds the done tasks and the root (`ConsecutiveTask`, progress the done count, state
//!   active), in the order they first came: the first task, the root, then the others.
//! - `startTimeSeconds` (`9e97fe15`): the Unix second of its setting, when the first player
//!   enters the level script's `AreaMutatorStart` trigger area
//!   ([`START_AREA_ENTITY`] of [`nw_world::dungeon_scripts::LevelScript::trigger_areas`];
//!   Observed, scratch
//!   `c16-expedition/startcheck.py`: in 26 of 26 runs whose capture shows a player cross it,
//!   the value is set between the first player place reported inside the area grown by the place
//!   resolution of 2 m and the first one inside it, -0.75 to +0.37 s, e.g. Starstone 20.818 s;
//!   the line `MutatorStartLine` is its visible edge). A level without one starts no clock.
//! - The run's end (24 runs: the script state of the last boss task, then one more task after
//!   the expedition's delay) sets `endTimeSeconds` (`e2100965`), the score `0b688bb2` to
//!   score + 5 x (time to beat - run seconds) (`pointsPerSecondUnder` 5; Starstone 7230, Depths 8745,
//!   Dynasty 9345 exact), `de23d4d2` to that times the multiplier `bc29d952`, and `MutatorRank`
//!   (`9a03db12`) to the rank of that product (`rankSilverPts` 25,000, `rankGoldPts` 50,000:
//!   0, 1 or 2 in all 26 ends). The score is `0b688bb2` with the sign flag `376e740b`.
//! - A mutated run scores its kills (Observed: runs 16, 20 and 34; no normal run changes
//!   `f963dc0c` or `4f6a27d3`): a normal kill the script's points
//!   ([`nw_content::measured::ExpeditionRun::kill_points`], Empyrean 24, Tempest 20) up to its kills for bonus (85 and 100; later kills
//!   count `f963dc0c` with 0), the last one sets `6974d92c` and the multiplier +1; a named kill
//!   500 up to 12 (`namedEnemiesKilled` `4f6a27d3`), the 12th sets `d15dc70a` and the multiplier
//!   +1 (Empyrean 151.752 s: the named fire knight's death, 4f6a27d3 1, +500). A death -500
//!   (`pointsLostForIndividualDeath`) and counts `1fa74921`; past 3 deaths
//!   (`individualDeathsForBonus`) `2f999238` goes 1 to 0 (runs 30, 33, 40, 41) and the
//!   multiplier stays; a team wipe -500 (`pointsLostForTeamWipe`), counts `95b5c8e9`, and the
//!   first one sets `7690bdb7` 1 to 0 and the multiplier 3 to 2 (`maxTeamWipesForBonus` 0; runs
//!   15, 37, 40, 41); the run past its time to beat sets `5f770ef6` 1 to 0 and the multiplier -1
//!   (run 40, 2400.009 s after the start). **Inferred**: a named kill is a kill of a mob of the
//!   creature type `DungeonBoss` or `DungeonMiniBoss` (the client's score data names them; no
//!   capture holds the named list's ids); a team wipe is every participant dead or at death's
//!   door at once.
//! - `gatherablesCollected` (`8f3d2f0e`, its lower-case CRC) counts the resource nodes any
//!   player of the run gathered, in normal and mutated runs, and each adds the expedition's
//!   points ([`nw_content::measured::ExpeditionRun::gatherable_points`]: Depths, Lazarus, Ennead, Genesis, Glacial,
//!   Empyrean 400; Dynasty, Barnacles, Savage 350; Tempest 225; Starstone none). Each rise came
//!   0.00 to 0.04 s after a `slices/gatherables/master_*` node went depleted (the Depths 90.603
//!   and 513.603 s, its rises 90.635 and 513.635 s; 14 runs, scratch `batch-e/E2/gathertie.py`),
//!   with no cap (run 18: eleven, each +350) and no multiplier change
//!   ([`SimWorld::expedition_node_gathered`]).
//! - The `TimeLimit` timer goes at its end: the timers list again with `GameModeTimeout` alone
//!   (Starstone 606.379 s, Depths 604.364 s, Dynasty 607.784 s).
//! - Retail sends the changed values and tasks alone; the sim sends each list whole at its new
//!   version (Inferred: a full list replaces the client's).
//!
//! **The curse meter** (retail `20261002-184508-050`, a Fiendish run; the client's copy of the
//! server's curse script, [`nw_content::mutations::CurseMeter`]): child 22 holds the run's one
//! meter of the curse's `GlobalAffliction` ([`nw_messages::GlobalAffliction`]). Each second the
//! rise effect's gain comes once, or tick / 10 + 1 times for Fiendish, when a run player is
//! alive, in the game and (Fiendish) in combat. An ability a run player performs fires the minor
//! curse's `OnPerform` ability ([`SimWorld::ability_performed`]). At the top it is full: it falls
//! over the row's `AfflictedDrainTime` and takes no gain (`IgnoreWhenAfflicted`), and the curse's
//! fill acts ([`nw_content::mutations::CurseFill`]): the Fiendish Weary zone is cast on each
//! living run player (103 of 103 fills: `Mut_Curse2_Minor_SlowRend` on 3 to 5 players within
//! 0.7 s); Desiccated marks the living run player with the lowest health share, which explodes
//! when the fall ends: a chain from it to the nearest living target within the spell's radius,
//! a few times (Inferred: the chain's target order and that it hits mobs too, `TargetTypes`
//! `All`; no capture holds a Desiccated run).
//!
//! - The curse script's tick timers (`72959eca` Fiendish, `b9c94d6f` Desiccated: the client's
//!   copy adds them with 1.0 s and the flag 0, `FUN_1461f1790`, and removes them, `FUN_1461f2730`,
//!   `FUN_1461f1ab0`) are server timers the client never gets: the 254 changes of `72959eca` in
//!   the only Fiendish ledger are all removals of a key the list never held (none adds it), so the
//!   client's timers list is the same without them and the sim sends none.
//!
//! - A task of [`ExpeditionScript::event_tasks`] ends at its event: an encounter of the level
//!   script succeeds or starts, or one of its stages succeeds (the managers' and stages'
//!   statuses after the script's step, [`SimWorld::expedition_encounter_events`]) or a player's
//!   gather of an object of its slice
//!   ends ([`SimWorld::expedition_object_used`]); the tasks before it end with it, and a tie at
//!   the next count with the same event ends that task too (Savage Divide's `hub2return` start
//!   ends tasks 19 and 20 together, as retail did within 0.04 s).
//!
//! **Not built**: the spawner list and the level script's timer (`66281118`): no capture shows
//! what fills them. The tasks that meet no event in every run (talks, cutscenes) end with the
//! next task that ends, and the run's end does the rest at once.
//!
//! **Trials** (`InstanceKind::SoloTrial` and `RaidTrial`) run a slayer script game mode too
//! (Observed, scratch `local-data/scratch-work/bug-1579834367860023417/tm/`, `trialmode` on 30
//! retail trial ledgers of 17 trials; Lost Legacy 138.692 s): the same game mode entity, first
//! state (its `GameModeTimeout` the mode's `TimeoutSeconds`, 1800 s for `QuestGawain`; its
//! `TimeLimit` the opening + 600 s), objectives, statuses `2` then `3`, and the participant
//! state's empty mode list at the exit (347.550 s). A solo trial's state holds no value (17 of
//! 17 solo trials); a raid trial's holds the expedition's 19 values (`RaidCutlassKeys00`, 5
//! ledgers: time to beat 2400). A trial's player joins with the flags `11 00 00`
//! (`DisableItemDurabilityLoss` and `AutoReviveOnExitedGameMode`, the client's flag list
//! `FUN_1432d1d20`), and the third byte holds the script's listen flags ([`TRIAL_LISTEN_FLAGS`]:
//! `TrialSeason04Q06` `02` from 3.868 s of `Eternal-Frost---SOUL-TRIAL`, `RaidCutlassKeys00` `03`
//! from 589.870 s of `Hive gorgon raid first boss`; Inferred: they come at the join, retail sets
//! them 0.2 s later, and a trial no ledger holds listens to none).
//!
//! - **A dead or downed player who leaves** comes back to life with full health, so its exit
//!   goes on (the flag `AutoReviveOnExitedGameMode` every trial and expedition player holds).
//!   Inferred: no ledger shows a player leave while dead (the Dracula trial's player respawned at
//!   1586.911 s and left at 1593.467 s); the flag `RestoreVitalsOnExitedGameMode` (bit 5) is off,
//!   so the revive is a respawn's full health, not the vitals at the entry.
//!
//! - **The objective id** is the lower case CRC-32 of `SlayerScript ` and its instance, the game
//!   mode entity's facet entity ([`slayer_objective`]; the client's objective maker
//!   `FUN_143248d10` builds the name from `SlayerScript` and the entity id, `FUN_145ce6140`, and
//!   takes its CRC, `FUN_1412f49b0`). Observed: it gives the objective of all 12 expeditions'
//!   ledgers and of the 17 trials (Lost Legacy: entity `1b8e268f4cc3e384...`, instance
//!   9575711966306405915, objective 1335203499). The client makes the objective from its own copy
//!   of the entity, so the sim's objective follows the sim's entity.

use bevy_ecs::entity::Entity;
use nw_content::afflictions::AfflictionGain;
use nw_content::buff_buckets::AppliedEffect;
use nw_content::instances::InstanceKind;
use nw_content::mutations::{CurseExplosion, CurseFill, CurseMeter};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::game_mode_participant::{
    GameModeParticipantState, MutationContextWire, PARTICIPANT_FLAGS_LEN,
};
use nw_messages::game_mode_state::{GameModeState, Keyed};
use nw_messages::list_delta::{ListChange, ReplicatedList};
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{
    BundleMember, MemberState, ObjectiveRecord, ObjectivesState, TaskEntry, TaskWireState,
};
use nw_sim_core::Position;
use nw_world::dungeon_scripts::{Detector, START_AREA_ENTITY};

use super::afflictions::{AfflictionMeters, Change};
use super::dungeon_script::DungeonRun;
use super::encounter_roots::EncounterObjects;
use super::expedition_scripts::{
    AreaTask, ExpeditionScript, ScriptObjective, TaskEvent, expedition_script,
};
use super::game_mode_entity::{
    FIRST_LIST_VERSION, GAME_MODE_COMPONENT, MatchEntry, MatchParticipant, ModeId, full,
    left_state, match_joined_state, mode_facet, participant_lists,
};
use super::gates::merge_members;
use super::spell_areas::SpellArea;
use super::trial_scripts::{BossFight, TrialScript, quest_twin, trial_script};
use super::{Body, Player, SimWorld, Vitals, unix_ns};
use nw_messages::encounter_state::{
    STATUS_IN_PROGRESS, STATUS_NOT_STARTED, STATUS_SUCCEEDED, STATUS_UNINITIALIZED,
};

/// The namespace of the `GdeRef` of an expedition's game mode entity ("expemode").
const NAMESPACE: u64 = 0x6578_7065_6d6f_6465;
/// The component of the objectives on the game mode entity (Observed: 3 in every run).
const OBJECTIVES_COMPONENT: u64 = 3;
/// The script state of the first state (Observed: 0 in every expedition entry).
const FIRST_SCRIPT_STATE: u8 = 0;
/// The linked mode of an expedition (Observed: 0).
const LINKED_MODE: u8 = 0;
/// The participant flags of an expedition's player (Observed: `11 00 07`, Starstone 7.141 s).
const JOINED_FLAGS: [u8; PARTICIPANT_FLAGS_LEN] = [0x11, 0x00, 0x07, 0x00, 0x00, 0x00];
/// The participant flags of a trial's player (module text).
const TRIAL_JOINED_FLAGS: [u8; PARTICIPANT_FLAGS_LEN] = [0x11, 0x00, 0x00, 0x00, 0x00, 0x00];
/// The participant flag `AutoReviveOnExitedGameMode` in the first byte (bit 4, the client's
/// flag list `FUN_1432d1d20`).
const AUTO_REVIVE_ON_EXIT: u8 = 0x10;
/// The byte of the participant flags that holds the flag `IsInBossFight` (bit 13).
const BOSS_FIGHT_BYTE: usize = 1;
/// The participant flag `IsInBossFight` in its byte (bit 13, the client's flag list
/// `FUN_1432d1d20`; [`super::trial_scripts`]).
const IS_IN_BOSS_FIGHT: u8 = 0x20;
/// The byte of the participant flags that holds the event listen flags (bits 16 to 23).
const LISTEN_FLAGS_BYTE: usize = 2;
/// The trials whose script listens to events, and the listen flags byte it sets (module text).
const TRIAL_LISTEN_FLAGS: [(&str, u8); 2] =
    [("TrialSeason04Q06", 0x02), ("RaidCutlassKeys00", 0x03)];
/// The start of the name whose CRC is a slayer script objective's id (module text).
const SLAYER_OBJECTIVE_PREFIX: &str = "SlayerScript ";
/// The status bit of a participant whose client is in the game (module text).
const LOADED_BIT: u8 = 0x01;
/// `eGameModeParticipantStatus_ActiveFlag`.
const ACTIVE_BIT: u8 = 0x02;
/// `eGameModeParticipantStatus_DeadFlag`.
const DEAD_BIT: u8 = 0x04;
/// `eGameModeParticipantStatus_DeathsDoorFlag`.
const DEATHS_DOOR_BIT: u8 = 0x08;
/// The status bit of a participant in combat (module text).
const IN_COMBAT_BIT: u8 = 0x10;
/// The team of every expedition participant (Observed: 0).
const TEAM: u8 = 0;
/// `GameModeTimeout`: the instance's end, 3 h after its opening (Observed in 30 entries:
/// 10,799 s after the first state, which came about 1 s after the opening).
const GAME_MODE_TIMEOUT: u32 = 0xd815_d620;
/// The instance's time when its game mode names no `OverrideDungeonTimeout`, ms.
const DUNGEON_TIMEOUT_MS: u64 = 10_800_000;
/// `TimeLimit`: the end of every dungeon's `TimerThresholdDefault` (600 s) from the opening
/// (Observed: 599 s after the first state, gone at its end).
const TIME_LIMIT: u32 = 0x8f0e_9156;
/// `TimerThresholdDefault` of every dungeon of build 25810808, ms.
const TIME_LIMIT_MS: u64 = 600_000;
/// `timeToBeat` (the client's `mprogress.luac` names it).
const TIME_TO_BEAT: u32 = 0x01e4_da88;
/// The value that holds the time to beat with `timeToBeat` at the entry (name Unknown).
const TIME_TO_BEAT_TWIN: u32 = 0xd7e7_4d93;
/// `namedEnemiesKilled` (`mprogress.luac`): the named kills of a mutated run.
const NAMED_ENEMIES_KILLED: u32 = 0x4f6a_27d3;
/// 1 once a mutated run's named kills reach [`NAMED_FOR_BONUS`] (name Unknown).
const NAMED_BONUS: u32 = 0xd15d_c70a;
/// The normal kills of a mutated run (name Unknown).
const NORMAL_KILLS: u32 = 0xf963_dc0c;
/// 1 once a mutated run's normal kills reach its script's kills for bonus (name Unknown).
const KILL_BONUS: u32 = 0x6974_d92c;
/// `gatherablesCollected` (its lower-case CRC; module text).
const GATHERABLES: u32 = 0x8f3d_2f0e;
/// `endTimeSeconds` (`mprogress.luac`).
const END_TIME: u32 = 0xe210_0965;
/// 1 while the score is below 0 (name Unknown).
const SCORE_NEGATIVE: u32 = 0x376e_740b;
/// 1 until the first team wipe (name Unknown).
const WIPE_BONUS: u32 = 0x7690_bdb7;
/// The score's size (name Unknown).
const SCORE: u32 = 0x0b68_8bb2;
/// The end score times the multiplier (name Unknown).
const FINAL_SCORE: u32 = 0xde23_d4d2;
/// 1 until the run passes its time to beat (name Unknown).
const TIME_BONUS: u32 = 0x5f77_0ef6;
/// `startTimeSeconds` (`mprogress.luac`).
const START_TIME: u32 = 0x9e97_fe15;
/// `MutatorRank`.
const MUTATOR_RANK: u32 = 0x9a03_db12;
/// The multiplier: the bonuses still met (name Unknown).
const MULTIPLIER: u32 = 0xbc29_d952;
/// 1 until the deaths pass `individualDeathsForBonus` (name Unknown).
const DEATH_BONUS: u32 = 0x2f99_9238;
/// `TeamWipe`: the team wipes.
const TEAM_WIPES: u32 = 0x95b5_c8e9;
/// The deaths (name Unknown).
const DEATHS: u32 = 0x1fa7_4921;
/// The multiplier of the first state (Observed: 3).
const FIRST_MULTIPLIER: u64 = 3;
/// A bonus flag that holds (Observed: 1).
const BONUS_MET: u64 = 1;
/// A bonus flag that is lost (Observed: 0).
const BONUS_LOST: u64 = 0;
/// The values of the first state in retail order, the time to beat left 0 ([`TIME_TO_BEAT`],
/// [`TIME_TO_BEAT_TWIN`]).
const ENTRY_VALUES: [Keyed; 19] = [
    (TIME_TO_BEAT_TWIN, 0),
    (NAMED_ENEMIES_KILLED, 0),
    (END_TIME, 0),
    (SCORE_NEGATIVE, 0),
    (NAMED_BONUS, 0),
    (WIPE_BONUS, BONUS_MET),
    (SCORE, 0),
    (FINAL_SCORE, 0),
    (TIME_BONUS, BONUS_MET),
    (GATHERABLES, 0),
    (START_TIME, 0),
    (TIME_TO_BEAT, 0),
    (MUTATOR_RANK, 3),
    (NORMAL_KILLS, 0),
    (MULTIPLIER, FIRST_MULTIPLIER),
    (DEATH_BONUS, BONUS_MET),
    (TEAM_WIPES, 0),
    (KILL_BONUS, 0),
    (DEATHS, 0),
];
/// The time to beat of a game mode the script table lacks (Inferred: the most common observed
/// value, 5 of the 12 expeditions).
const DEFAULT_TIME_TO_BEAT_S: u64 = 2_400;
/// `pointsLostForIndividualDeath` (Observed: -500 a death in every run).
const DEATH_POINTS: i64 = -500;
/// `pointsLostForTeamWipe` (Observed: -500 a wipe, runs 15, 37, 40).
const TEAM_WIPE_POINTS: i64 = -500;
/// `pointsPerSecondUnder` and, below 0, `pointsPerSecondOver` (Observed).
const POINTS_PER_SECOND_UNDER: i64 = 5;
/// `individualDeathsForBonus` (Observed: the bonus goes at the 4th death).
const DEATHS_FOR_BONUS: u64 = 3;
/// `rankSilverPts` and `rankGoldPts` (client `DAT_149f38eec`, `DAT_149f38ef0`): the final score
/// of rank 1 and of rank 2.
const RANK_POINTS: [i64; 2] = [25_000, 50_000];
/// The creature types of a named kill (module text).
const NAMED_CREATURE_TYPES: [&str; 2] = ["DungeonBoss", "DungeonMiniBoss"];
/// The points of a mutated run's named kill (Observed: +500 at each `4f6a27d3` step of runs 16,
/// 20 and 34, Empyrean and Tempest).
const NAMED_KILL_POINTS: u64 = 500;
/// The named kills that score; the last sets [`NAMED_BONUS`] and the multiplier +1 (Observed:
/// the 12th in runs 16, 20 and 34; the 13th and 14th scored 0).
const NAMED_FOR_BONUS: u64 = 12;
/// The id of the objective's root task, `ConsecutiveTask` (Observed: `91d8155f` in every run).
const ROOT_TASK: u32 = 0x91d8_155f;
/// The progress of a done task (Observed: 1).
const DONE_PROGRESS: u32 = 1;
/// The mark of a task key of a mutated run only (Observed: Starstone's
/// `@dungeon_everfall_task_mut_*`, tasks 8 to 12).
const MUTATION_TASK_MARK: &str = "_task_mut_";
/// How often the curse meter rises, ms (Observed: the script's 1.0 s timer, `DAT_147eff940`).
const RISE_PERIOD_MS: u64 = 1_000;
/// The rise ticks per extra Fiendish gain (Observed: `FUN_1461f2730`, tick / 10).
const TICKS_PER_ESCALATION: u32 = 10;
/// The potency of an effect the curse puts on a player.
const CURSE_POTENCY: f64 = 1.0;
/// Milliseconds in a second.
const MS_PER_S: u64 = 1_000;

/// The chain of a marked player's explosion that runs ([`CurseExplosion`]).
#[derive(Debug, Clone, PartialEq)]
struct CurseChain {
    explosion: CurseExplosion,
    /// The entity numbers it hit, the marked player's first (the spell ignores its caster).
    hit: Vec<u64>,
    /// Where it jumps from.
    from: Position,
    /// The jumps left.
    jumps_left: u32,
    /// When it jumps next (server ms).
    next_ms: u64,
}

/// The curse meter of a mutated expedition.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RunCurse {
    /// The curse's meter rules.
    rule: CurseMeter,
    /// CRC-32 of the lowercase `GlobalAffliction`.
    kind: u32,
    /// CRC-32 of the lowercase minor curse: the holder of the run players' `OnPerform` ability.
    minor: u32,
    /// The meter.
    meters: AfflictionMeters,
    /// When the meter rises next (server ms); `None` while the Fiendish timer stops (from the
    /// fill to the fall's end).
    next_rise_ms: Option<u64>,
    /// The rise ticks since the start or the last fill.
    rise_ticks: u32,
    /// The marked player of a Desiccated fill, until its explosion.
    marked: Option<Entity>,
    /// The explosion's chain while it runs.
    chain: Option<CurseChain>,
}

/// The run's score and times (module text).
#[derive(Debug, Clone, PartialEq, Eq)]
struct RunScore {
    /// The points, below 0 after a death before any gain.
    points: i64,
    /// The start, Unix seconds.
    start_s: Option<u64>,
    /// The run ended.
    ended: bool,
    deaths: u64,
    team_wipes: u64,
    /// The named kills of a mutated run.
    named: u64,
    /// The normal kills of a mutated run.
    kills: u64,
    /// The resource nodes gathered.
    gathered: u64,
    /// The bonuses still met.
    multiplier: u64,
    /// Every participant is down now (a team wipe counted).
    wiped: bool,
}

impl Default for RunScore {
    fn default() -> Self {
        Self {
            points: 0,
            start_s: None,
            ended: false,
            deaths: 0,
            team_wipes: 0,
            named: 0,
            kills: 0,
            gathered: 0,
            multiplier: FIRST_MULTIPLIER,
            wiped: false,
        }
    }
}

/// The game mode entity of an expedition or a trial.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExpeditionMode {
    /// Its slot key and raw id.
    entity: (u64, [u8; RAW_ID_LEN]),
    /// The instance of its objective and of its task entries: its facet entity.
    instance: u64,
    /// The participant flags of a player who joins it.
    flags: [u8; PARTICIPANT_FLAGS_LEN],
    /// The CRC of the game mode (and of its map).
    mode_crc: u32,
    /// The expedition's script values; `None` for a game mode the table lacks.
    script: Option<&'static ExpeditionScript>,
    /// The trial's script values; `None` for an expedition or a trial the table lacks.
    trial: Option<&'static TrialScript>,
    /// The objective's tasks and what ends them: the expedition's or the trial's script.
    objective: Option<ScriptObjective>,
    /// Its players, in arrival order.
    participants: Vec<MatchParticipant>,
    /// The characters of the participants that are offline (module text).
    offline: Vec<[u8; RAW_ID_LEN]>,
    /// The level script's start area ([`START_AREA_ENTITY`]).
    start_area: Option<Detector>,
    /// The tasks that end in a trigger area, with the area's volume.
    task_areas: Vec<(AreaTask, Detector)>,
    /// The players (by number) whose participant flags hold `IsInBossFight`.
    boss_fighters: Vec<u64>,
    /// The manager status of each encounter of the level script at the last script step.
    managers: Vec<u32>,
    /// The status of each stage of each encounter of the level script at the last script step.
    stages: Vec<Vec<u32>>,
    /// The version of its lists, its objectives' too.
    version: u64,
    /// The timers of its first state.
    timers: Vec<Keyed>,
    /// When the `TimeLimit` timer ends (server ms), while it runs.
    time_limit_ends_ms: Option<u64>,
    /// Its values as they stand.
    values: Vec<Keyed>,
    /// The run's score and times.
    score: RunScore,
    /// The objective's done tasks: the script state.
    done: u8,
    /// The objective's task entries in their first order.
    tasks: Vec<TaskEntry>,
    /// When the task after the run's end ends (server ms), while it waits.
    victory_due_ms: Option<u64>,
    /// The curse meter of a mutated run.
    curse: Option<RunCurse>,
    /// The players (by number) who opened the run's end chest
    /// ([`super::run_plan`]).
    end_chest_openers: Vec<u64>,
}

impl ExpeditionMode {
    /// Its slot key.
    pub(super) const fn entity(&self) -> u64 {
        self.entity.0
    }

    /// The next version of its lists.
    fn next_version(&mut self) -> u64 {
        self.version += 1;
        self.version
    }

    /// The participant lists at a new version.
    fn lists(&mut self) -> GameModeState {
        let version = self.next_version();
        participant_lists(&self.participants, version, true)
    }

    /// Sets the values `changes`, each one in place.
    fn set_values(&mut self, changes: &[Keyed]) {
        for &(key, value) in changes {
            if let Some(held) = self.values.iter_mut().find(|(held, _)| *held == key) {
                held.1 = value;
            }
        }
    }

    /// The value of `key`.
    fn value(&self, key: u32) -> u64 {
        self.values
            .iter()
            .find(|(held, _)| *held == key)
            .map_or(0, |(_, value)| *value)
    }

    /// The score's values: its size and the sign flag.
    fn score_values(&self) -> [Keyed; 2] {
        let points = self.score.points;
        [
            (SCORE, points.unsigned_abs()),
            (SCORE_NEGATIVE, u64::from(points < 0)),
        ]
    }

    /// `done`, and past the mutation tasks that follow it: a normal run ends them with the
    /// task before them (Observed: Starstone runs 3 and 30, 360.171 s, the state 6 to 12, its
    /// `ampitheaterexit` and the five `_task_mut_` tasks).
    fn past_mutation_tasks(&self, done: u8) -> u8 {
        let Some(objective) = self.objective else {
            return done;
        };
        let skipped = objective
            .tasks
            .iter()
            .skip(usize::from(done))
            .take_while(|(_, key)| key.contains(MUTATION_TASK_MARK))
            .count();
        done.saturating_add(u8::try_from(skipped).unwrap_or(u8::MAX))
    }

    /// The objective's entries with the first `done` tasks done (module text).
    fn tasks_done(&mut self, done: u8) {
        let Some(objective) = self.objective else {
            return;
        };
        let instance = self.instance;
        let entry = |index, task, progress| TaskEntry {
            instance,
            index,
            task,
            progress,
            state: TaskWireState::Complete,
        };
        let new = objective
            .tasks
            .iter()
            .take(usize::from(done))
            .skip(usize::from(self.done));
        for &(index, key) in new {
            self.tasks
                .push(entry(index, lowercase_crc32(key), DONE_PROGRESS));
        }
        let root = TaskEntry {
            state: TaskWireState::Active,
            ..entry(objective.root_index, ROOT_TASK, u32::from(done))
        };
        match self
            .tasks
            .iter_mut()
            .find(|task| task.index == objective.root_index)
        {
            Some(held) => *held = root,
            // The root comes after the first task (Observed: `[1, 27, 2, ...]`).
            None => self.tasks.insert(self.tasks.len().min(1), root),
        }
        self.done = done;
    }

    /// The participant flags of player `number`: the joined flags, with `IsInBossFight` while
    /// it is in the boss fight.
    fn flags_of(&self, number: u64) -> [u8; PARTICIPANT_FLAGS_LEN] {
        let mut flags = self.flags;
        if self.boss_fighters.contains(&number) {
            flags[BOSS_FIGHT_BYTE] |= IS_IN_BOSS_FIGHT;
        }
        flags
    }
}

/// The time to beat of an expedition with the script values `script`, seconds.
fn time_to_beat_s(script: Option<&ExpeditionScript>) -> u64 {
    script.map_or(DEFAULT_TIME_TO_BEAT_S, |script| {
        script.measured.time_to_beat_s
    })
}

/// The values of the first state of an expedition with the script values `script` (module
/// text).
fn entry_values(script: Option<&ExpeditionScript>) -> Vec<Keyed> {
    let time_to_beat = time_to_beat_s(script);
    ENTRY_VALUES
        .iter()
        .map(|&(key, value)| match key {
            TIME_TO_BEAT | TIME_TO_BEAT_TWIN => (key, time_to_beat),
            _ => (key, value),
        })
        .collect()
}

/// The first state of an expedition of mode `mode_crc` with the values `values` and the timers
/// `timers`.
fn first_state(mode_crc: u32, values: &[Keyed], timers: &[Keyed]) -> GameModeState {
    GameModeState {
        script_state: Some(FIRST_SCRIPT_STATE),
        spawned: Some(full(FIRST_LIST_VERSION, Vec::new())),
        mode: Some(mode_crc),
        map: Some(mode_crc),
        raids: Some(ReplicatedList::Full(full(FIRST_LIST_VERSION, Vec::new()))),
        values: Some(full(FIRST_LIST_VERSION, values.to_vec())),
        timers: Some(full(FIRST_LIST_VERSION, timers.to_vec())),
        no_affliction: true,
        linked_mode: Some(LINKED_MODE),
        ..participant_lists(&[], FIRST_LIST_VERSION, true)
    }
}

/// The objective id of the slayer script game mode whose entity's facet entity is `instance`
/// (module text).
pub(super) fn slayer_objective(instance: u64) -> u32 {
    lowercase_crc32(&format!("{SLAYER_OBJECTIVE_PREFIX}{instance}"))
}

/// The participant flags of a player who joins a game mode of kind `kind` and id `game_mode`
/// (module text).
fn joined_flags(kind: InstanceKind, game_mode: &str) -> [u8; PARTICIPANT_FLAGS_LEN] {
    if kind == InstanceKind::Expedition {
        return JOINED_FLAGS;
    }
    let mut flags = TRIAL_JOINED_FLAGS;
    if let Some((_, listen)) = TRIAL_LISTEN_FLAGS
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(game_mode))
    {
        flags[LISTEN_FLAGS_BYTE] = *listen;
    }
    flags
}

/// The first objectives of the game mode whose entity's facet entity is `instance`, opened at
/// server ms `opened_ms`: no tracked objective, the active record, no task (module text).
fn first_objectives(instance: u64, opened_ms: u64) -> ObjectivesState {
    let mut record = ObjectiveRecord::available(slayer_objective(instance), instance);
    record.accept_time = unix_ns(opened_ms);
    record.poi = true;
    ObjectivesState {
        tracked: Some(full(FIRST_LIST_VERSION, Vec::new())),
        active: Some(full(FIRST_LIST_VERSION, vec![record])),
        tasks: Some(full(FIRST_LIST_VERSION, Vec::new())),
        ..ObjectivesState::default()
    }
}

/// A kill of creature type `kind` is a named kill ([`NAMED_CREATURE_TYPES`]).
fn named_creature(kind: &str) -> bool {
    NAMED_CREATURE_TYPES
        .iter()
        .any(|named| named.eq_ignore_ascii_case(kind))
}

/// The straight distance from `from` to `to`, m.
fn reach_m(from: Position, to: Position) -> f32 {
    let (east, north, up) = (to.x - from.x, to.y - from.y, to.z - from.z);
    (east * east + north * north + up * up).sqrt()
}

/// What one script step did to the encounters of a trial's boss fight
/// ([`super::trial_scripts::BossFight`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct BossFightStep {
    /// A living mob of a running one fights.
    fighting: bool,
    /// One was reset (its manager back to not started).
    reset: bool,
    /// One succeeded.
    won: bool,
}

/// A change of the level script's encounters at a script step that may end an event task.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RunEvent {
    /// The encounter of this slice stem succeeded (`true`) or started (`false`).
    Encounter(String, bool),
    /// The stage of this index of the encounter of this slice stem succeeded.
    StageSucceeded(String, usize),
}

/// The file name of slice path `path` without its folder and extension: the name an event
/// task gives ([`TaskEvent`]).
pub(super) fn slice_stem(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.split('.').next().unwrap_or(file)
}

/// The rank of the final score `score` ([`RANK_POINTS`]).
fn rank_of(score: i64) -> u64 {
    RANK_POINTS
        .iter()
        .filter(|&&points| score >= points)
        .count() as u64
}

impl SimWorld {
    /// Whether a cutscene in this sim shields its player: in the open world, an expedition and
    /// every trial but the four of [`super::trial_scripts`]'s no-shield list
    /// ([`super::cutscene_shield`]).
    pub(super) fn mode_shields_cutscenes(&self) -> bool {
        self.expedition()
            .and_then(|expedition| expedition.trial)
            .is_none_or(|trial| trial.shields_cutscenes())
    }

    /// The game mode entity of this sim's expedition.
    fn expedition(&self) -> Option<&ExpeditionMode> {
        self.instance_run.as_ref()?.expedition()
    }

    /// The game mode entity of this sim's expedition, to change.
    fn expedition_mut(&mut self) -> Option<&mut ExpeditionMode> {
        self.instance_run
            .as_mut()
            .and_then(super::instances::InstanceRun::expedition_mut)
    }

    /// Places the game mode entity of the expedition or trial this sim opened (module text), at
    /// the map's first teleport; nothing for another kind of instance.
    pub(super) fn place_expedition_mode(&mut self) {
        let content = std::sync::Arc::clone(&self.content);
        let Some(mode) = self
            .instance_run
            .as_ref()
            .and_then(|run| content.instances.by_id(run.game_mode()))
            .filter(|mode| {
                matches!(
                    mode.kind,
                    InstanceKind::Expedition | InstanceKind::SoloTrial | InstanceKind::RaidTrial
                )
            })
        else {
            return;
        };
        let opened_ms = self.server_ms;
        let timeout_ms = mode.timeout_seconds.map_or(DUNGEON_TIMEOUT_MS, |seconds| {
            seconds.saturating_mul(MS_PER_S)
        });
        let time_limit_ends_ms = opened_ms.saturating_add(TIME_LIMIT_MS);
        let timers = vec![
            (GAME_MODE_TIMEOUT, opened_ms.saturating_add(timeout_ms)),
            (TIME_LIMIT, time_limit_ends_ms),
        ];
        let [x, y, z] = mode
            .map
            .teleports
            .first()
            .map(|teleport| teleport.position)
            .unwrap_or_default();
        let script = expedition_script(&mode.id);
        let trial = trial_script(&mode.id);
        let objective = script
            .map(ExpeditionScript::objective)
            .or_else(|| trial.map(|trial| trial.objective));
        let level = content.dungeon_scripts.game_mode(&mode.id);
        let start_area = level
            .and_then(|level| level.trigger_area(START_AREA_ENTITY))
            .cloned();
        if start_area.is_none() && script.is_some_and(|script| script.scored) {
            tracing::warn!(game_mode = %mode.id, "a scored expedition without a start area");
        }
        let task_areas: Vec<(AreaTask, Detector)> = objective
            .map_or(&[][..], |objective| objective.area_tasks)
            .iter()
            .filter_map(|task| {
                let volume = level.and_then(|level| level.trigger_area(task.area)).cloned();
                if volume.is_none() {
                    tracing::warn!(game_mode = %mode.id, area = task.area, "a task area is missing");
                }
                Some((*task, volume?))
            })
            .collect();
        let values = if mode.kind == InstanceKind::SoloTrial {
            Vec::new()
        } else {
            entry_values(script)
        };
        let state = first_state(mode.crc, &values, &timers);
        let capital = content
            .dungeon_gates
            .of_mode(&mode.id)
            .map(|gates| gates.capital)
            .filter(|capital| *capital != 0);
        let entity = self.place_game_mode_entity_with(
            GAME_MODE_COMPONENT,
            capital.map_or(ModeId::Made(NAMESPACE), ModeId::Capital),
            None,
            Position { x, y, z },
            state,
            |gde_ref| {
                vec![BundleMember {
                    component: OBJECTIVES_COMPONENT,
                    state: MemberState::Objectives(first_objectives(
                        mode_facet(gde_ref),
                        opened_ms,
                    )),
                }]
            },
        );
        tracing::info!(game_mode = %mode.id, "slayer script game mode entity placed");
        if let Some(run) = self.instance_run.as_mut() {
            run.set_expedition(ExpeditionMode {
                entity,
                instance: mode_facet(&entity.1),
                flags: joined_flags(mode.kind, &mode.id),
                mode_crc: mode.crc,
                script,
                trial,
                objective,
                participants: Vec::new(),
                offline: Vec::new(),
                start_area,
                task_areas,
                boss_fighters: Vec::new(),
                managers: Vec::new(),
                stages: Vec::new(),
                version: FIRST_LIST_VERSION,
                timers,
                time_limit_ends_ms: Some(time_limit_ends_ms),
                values,
                score: RunScore::default(),
                done: 0,
                tasks: Vec::new(),
                victory_due_ms: None,
                curse: None,
                end_chest_openers: Vec::new(),
            });
        }
    }

    /// The raw id of the level's own object, the game mode entity: it carries the states of the
    /// scripts under the level's main one ([`super::level_scripts`]).
    pub(super) fn level_object_ref(&self) -> Option<[u8; RAW_ID_LEN]> {
        Some(self.expedition()?.entity.1)
    }

    /// The states `changed` of the level's own object go to its viewers, now and later.
    pub(super) fn change_level_object(&mut self, changed: Vec<BundleMember>) {
        if let Some(entity) = self.expedition().map(|expedition| expedition.entity.0)
            && !changed.is_empty()
        {
            let merge = |members: &mut Vec<BundleMember>| merge_members(members, &changed);
            self.stations.change_camp(entity, merge, changed.clone());
        }
    }

    /// The mutation context of this sim's run for a participant state: the empty one in a
    /// normal run (module text).
    fn run_mutation_context(&self) -> MutationContextWire {
        self.instance_mutation()
            .map_or(MutationContextWire::NONE, |context| MutationContextWire {
                elemental: lowercase_crc32(&context.set.elemental),
                promotion: lowercase_crc32(&context.set.promotion),
                curse: lowercase_crc32(&context.set.curse),
                difficulty: context.difficulty,
            })
    }

    /// The status of participant `entity` (module text): `combat` adds the in-combat bit.
    fn participant_status(&self, entity: Entity, combat: bool) -> u8 {
        let mut status = ACTIVE_BIT;
        if let Some(vitals) = self.world.get::<Vitals>(entity) {
            if vitals.spawned {
                status |= LOADED_BIT;
            }
            if vitals.downed() {
                status |= DEATHS_DOOR_BIT;
            } else if vitals.health.is_dead() {
                status |= DEAD_BIT;
            }
        }
        let fighting = self
            .world
            .get::<Player>(entity)
            .is_some_and(|player| player.combat.in_combat());
        if combat && fighting {
            status |= IN_COMBAT_BIT;
        }
        status
    }

    /// The run's curse needs the in-combat bit (its rise does).
    fn curse_counts_combat(&self) -> bool {
        self.expedition()
            .and_then(|expedition| expedition.curse.as_ref())
            .is_some_and(|curse| curse.rule.rise_needs_combat)
    }

    /// Player `entity` arrived in this sim's expedition: it joins the lists with its status, and
    /// its participant state names the entity with the joined flags and the run's mutation
    /// (module text).
    pub(super) fn join_expedition_mode(&mut self, entity: Entity) {
        let Some((number, character, eligible)) = self.world.get::<Player>(entity).map(|player| {
            (
                player.number,
                *player.character.as_bytes(),
                player.arena.queue_eligible().to_vec(),
            )
        }) else {
            return;
        };
        let phase = self.instance_run.as_ref().map_or(0, |run| run.phase());
        let server_ms = self.server_ms;
        let status = self.participant_status(entity, self.curse_counts_combat());
        let mutation_context = self.run_mutation_context();
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        if let Some(index) = expedition
            .offline
            .iter()
            .position(|held| *held == character)
        {
            // Back online: its place in the lists, the bit 2 set again (module text).
            expedition.offline.remove(index);
            if let Some(held) = expedition
                .participants
                .iter_mut()
                .find(|participant| participant.character == character)
            {
                held.number = number;
                held.entity = entity;
                held.status = status;
            }
        } else if expedition
            .participants
            .iter()
            .any(|participant| participant.number == number)
        {
            return;
        } else {
            expedition.participants.push(MatchParticipant {
                number,
                entity,
                character,
                team: TEAM,
                place: 0,
                status,
            });
        }
        let lists = expedition.lists();
        let (slot, gde_ref) = expedition.entity;
        let entry = MatchEntry {
            gde_ref,
            mode: expedition.mode_crc,
            map: expedition.mode_crc,
            phase,
            flags: expedition.flags_of(number),
            team: TEAM,
            list_version: expedition.version,
            eligible,
        };
        self.change_game_mode_state(slot, lists);
        let mut joined = match_joined_state(entry, server_ms);
        joined.mutation_context = Some(mutation_context);
        self.put_participant_state(entity, joined);
    }

    /// Player `entity` leaves this sim's expedition or trial (its exit): it goes from the lists,
    /// a dead or downed one comes back to life (module text), and its participant state names
    /// no mode (Observed: Starstone 913.618 s).
    pub(super) fn leave_expedition_mode(&mut self, entity: Entity) {
        let revives = self
            .expedition()
            .is_some_and(|expedition| expedition.flags[0] & AUTO_REVIVE_ON_EXIT != 0);
        if let Some(version) = self.drop_expedition_participant(entity) {
            if revives {
                self.revive_on_exit(entity);
            }
            self.put_participant_state(entity, left_state(version));
        }
    }

    /// Player `entity`, dead or downed, leaves a game mode that revives on exit: it comes back
    /// with full health, as a respawn does (module text).
    fn revive_on_exit(&mut self, entity: Entity) {
        let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) else {
            return;
        };
        if !vitals.fallen() {
            return;
        }
        vitals.health.refill();
        vitals.rise();
        tracing::info!(?entity, "player revived on its game mode exit");
    }

    /// A participant of this sim's expedition leaves the sim to another place (a handoff): it
    /// goes from the lists. An offline participant stays.
    pub(super) fn expedition_left_sim(&mut self, entity: Entity) {
        self.drop_expedition_participant(entity);
    }

    /// The connection of participant `entity` ended (a logout or a lost connection): it goes
    /// offline, its place kept with the bit 2 off, until its character comes again (module
    /// text).
    pub(super) fn expedition_went_offline(&mut self, entity: Entity) {
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        let Some((index, character, status)) = expedition
            .participants
            .iter()
            .enumerate()
            .find(|(_, participant)| participant.entity == entity)
            .map(|(index, participant)| (index, participant.character, participant.status))
        else {
            return;
        };
        if expedition.offline.contains(&character) {
            return;
        }
        expedition.offline.push(character);
        let offline = status & !ACTIVE_BIT;
        expedition.participants[index].status = offline;
        let version = expedition.next_version();
        let slot = expedition.entity.0;
        self.change_game_mode_state(
            slot,
            GameModeState {
                statuses: Some(ReplicatedList::Changes(vec![ListChange {
                    // A run holds a handful of players.
                    index: u32::try_from(index).unwrap_or(u32::MAX),
                    version,
                    value: offline,
                }])),
                ..GameModeState::default()
            },
        );
    }

    /// Takes player `entity` out of the expedition's lists, unless it is offline; the new list
    /// version.
    fn drop_expedition_participant(&mut self, entity: Entity) -> Option<u64> {
        let expedition = self.expedition_mut()?;
        let index = expedition.participants.iter().position(|participant| {
            participant.entity == entity && !expedition.offline.contains(&participant.character)
        })?;
        let number = expedition.participants.remove(index).number;
        expedition.boss_fighters.retain(|held| *held != number);
        let lists = expedition.lists();
        let (version, slot) = (expedition.version, expedition.entity.0);
        self.change_game_mode_state(slot, lists);
        Some(version)
    }

    /// One tick of this sim's expedition: the participants' statuses and what they count, the
    /// run's clock, the `TimeLimit` timer, the task after the end, and the curse meter (module
    /// text).
    pub(super) fn tick_expedition_mode(&mut self) {
        if self.expedition().is_none() {
            return;
        }
        let died = self.sync_expedition_statuses();
        for _ in 0..died {
            self.score_run(DEATH_POINTS, |score| score.deaths += 1);
        }
        self.count_team_wipe();
        self.run_clock();
        self.end_area_tasks();
        self.end_time_limit();
        self.victory_step();
        self.tick_run_curse();
        self.tick_curse_chain();
    }

    /// Sets each participant's status ([`Self::participant_status`]); the count of participants
    /// that died now.
    fn sync_expedition_statuses(&mut self) -> usize {
        let Some(participants) = self
            .expedition()
            .map(|expedition| expedition.participants.clone())
        else {
            return 0;
        };
        let combat = self.curse_counts_combat();
        let offline = self
            .expedition()
            .map(|expedition| expedition.offline.clone())
            .unwrap_or_default();
        let now: Vec<u8> = participants
            .iter()
            .map(|participant| {
                if offline.contains(&participant.character) {
                    participant.status
                } else {
                    self.participant_status(participant.entity, combat)
                }
            })
            .collect();
        let Some(expedition) = self.expedition_mut() else {
            return 0;
        };
        let changed: Vec<(usize, u8)> = expedition
            .participants
            .iter()
            .zip(&now)
            .enumerate()
            .filter(|(_, (participant, status))| participant.status != **status)
            .map(|(index, (_, status))| (index, *status))
            .collect();
        if changed.is_empty() {
            return 0;
        }
        let died = changed
            .iter()
            .filter(|(index, status)| {
                status & DEAD_BIT != 0 && expedition.participants[*index].status & DEAD_BIT == 0
            })
            .count();
        let version = expedition.next_version();
        let mut changes = Vec::new();
        for (order, (index, status)) in changed.into_iter().enumerate() {
            expedition.participants[index].status = status;
            changes.push(ListChange {
                // A run holds a handful of players.
                index: u32::try_from(index).unwrap_or(u32::MAX),
                // Retail: the first change carries the version, the others 0.
                version: if order == 0 { version } else { 0 },
                value: status,
            });
        }
        let slot = expedition.entity.0;
        self.change_game_mode_state(
            slot,
            GameModeState {
                statuses: Some(ReplicatedList::Changes(changes)),
                ..GameModeState::default()
            },
        );
        died
    }

    /// The scored run's points change by `points` and `count` counts it (module text); the
    /// changed values go out. Nothing in a run whose script keeps no score or that ended.
    fn score_run(&mut self, points: i64, count: impl FnOnce(&mut RunScore)) {
        let Some(expedition) = self
            .expedition_mut()
            .filter(|expedition| expedition.script.is_some_and(|script| script.scored))
            .filter(|expedition| !expedition.score.ended)
        else {
            return;
        };
        expedition.score.points = expedition.score.points.saturating_add(points);
        count(&mut expedition.score);
        let kills_for_bonus = expedition
            .script
            .map_or(u64::MAX, |script| script.measured.kills_for_bonus);
        let score = &expedition.score;
        let mut changes = expedition.score_values().to_vec();
        changes.extend([
            (DEATHS, score.deaths),
            (TEAM_WIPES, score.team_wipes),
            (NAMED_ENEMIES_KILLED, score.named),
            (NORMAL_KILLS, score.kills),
            (GATHERABLES, score.gathered),
            (MULTIPLIER, score.multiplier),
        ]);
        if score.deaths > DEATHS_FOR_BONUS {
            changes.push((DEATH_BONUS, BONUS_LOST));
        }
        if score.team_wipes > 0 {
            changes.push((WIPE_BONUS, BONUS_LOST));
        }
        if score.named >= NAMED_FOR_BONUS {
            changes.push((NAMED_BONUS, BONUS_MET));
        }
        if score.kills >= kills_for_bonus {
            changes.push((KILL_BONUS, BONUS_MET));
        }
        expedition.set_values(&changes);
        self.send_expedition_values();
    }

    /// Sends the expedition's values at a new version.
    fn send_expedition_values(&mut self) {
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        let version = expedition.next_version();
        let change = GameModeState {
            values: Some(full(version, expedition.values.clone())),
            ..GameModeState::default()
        };
        let slot = expedition.entity.0;
        self.change_game_mode_state(slot, change);
    }

    /// A team wipe counts when every participant is dead or at death's door, once until one of
    /// them stands again; the first one costs the multiplier its wipe bonus (module text).
    fn count_team_wipe(&mut self) {
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        let down = !expedition.participants.is_empty()
            && expedition
                .participants
                .iter()
                .all(|participant| participant.status & (DEAD_BIT | DEATHS_DOOR_BIT) != 0);
        if !down {
            expedition.score.wiped = false;
            return;
        }
        if expedition.score.wiped {
            return;
        }
        expedition.score.wiped = true;
        self.score_run(TEAM_WIPE_POINTS, |score| {
            if score.team_wipes == 0 {
                score.multiplier = score.multiplier.saturating_sub(1);
            }
            score.team_wipes += 1;
        });
    }

    /// Whether an online participant of this sim's expedition stands in `area`.
    fn participant_in(&self, area: &Detector) -> bool {
        let Some(expedition) = self.expedition() else {
            return false;
        };
        expedition
            .participants
            .iter()
            .filter(|participant| !expedition.offline.contains(&participant.character))
            .filter_map(|participant| self.world.get::<Body>(participant.entity))
            .map(|body| body.motion.position())
            .any(|at| area.contains([at.x, at.y, at.z]))
    }

    /// The trial's boss fight after one script step ([`super::trial_scripts`]): a fight of its
    /// boss fight encounters' mobs puts every online participant in it (participant flag
    /// `IsInBossFight`); their reset ends it, and their success in a daily run or a raid; a
    /// raid's also ends when their mobs stop their fight.
    fn step_boss_fight(&mut self, step: BossFightStep, daily: bool) {
        let Some((trial, any_fighter)) = self
            .expedition()
            .and_then(|expedition| Some((expedition.trial?, !expedition.boss_fighters.is_empty())))
            .filter(|(trial, _)| trial.boss_fight != BossFight::NoFlag)
        else {
            return;
        };
        let chapters = matches!(trial.boss_fight, BossFight::Chapters(_));
        let fight_over = chapters && !step.fighting && any_fighter;
        if step.reset || (step.won && (daily || chapters)) || fight_over {
            self.end_boss_fights();
            return;
        }
        if !step.fighting {
            return;
        }
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        let joined: Vec<(u64, Entity)> = expedition
            .participants
            .iter()
            .filter(|participant| !expedition.offline.contains(&participant.character))
            .filter(|participant| !expedition.boss_fighters.contains(&participant.number))
            .map(|participant| (participant.number, participant.entity))
            .collect();
        expedition
            .boss_fighters
            .extend(joined.iter().map(|(number, _)| *number));
        for (number, entity) in joined {
            self.send_participant_flags(number, entity);
        }
    }

    /// The trial's boss fight ends for every participant in it: its participant flags lose
    /// `IsInBossFight` ([`super::trial_scripts`]).
    fn end_boss_fights(&mut self) {
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        let fighters = std::mem::take(&mut expedition.boss_fighters);
        let online: Vec<(u64, Entity)> = expedition
            .participants
            .iter()
            .filter(|participant| fighters.contains(&participant.number))
            .filter(|participant| !expedition.offline.contains(&participant.character))
            .map(|participant| (participant.number, participant.entity))
            .collect();
        for (number, entity) in online {
            self.send_participant_flags(number, entity);
        }
    }

    /// The participant flags of player `number` go to its participant state.
    fn send_participant_flags(&mut self, number: u64, entity: Entity) {
        let Some(flags) = self
            .expedition()
            .map(|expedition| expedition.flags_of(number))
        else {
            return;
        };
        self.put_participant_state(
            entity,
            GameModeParticipantState {
                flags: Some(flags),
                ..GameModeParticipantState::default()
            },
        );
    }

    /// Whether a participant stands in the level's start area.
    fn participant_in_start_area(&self) -> bool {
        self.expedition()
            .and_then(|expedition| expedition.start_area.as_ref())
            .is_some_and(|area| self.participant_in(area))
    }

    /// A task of a trigger area that is not done ends, with the tasks before it, when a
    /// participant stands in its area (module text).
    fn end_area_tasks(&mut self) {
        let Some(expedition) = self
            .expedition()
            .filter(|expedition| !expedition.score.ended)
        else {
            return;
        };
        let done = expedition.done;
        let reached = expedition
            .task_areas
            .iter()
            .filter(|(task, area)| task.done >= done && self.participant_in(area))
            .map(|(task, _)| task.done)
            .max();
        if let Some(waiting) = reached {
            self.advance_expedition_tasks(waiting.saturating_add(1));
        }
    }

    /// The run's clock: it starts when the first participant enters the level's start area
    /// (module text), and the run past its time to beat loses the time bonus of the multiplier.
    fn run_clock(&mut self) {
        let unix_s = self.unix_s();
        let entered = self.participant_in_start_area();
        let Some(expedition) = self
            .expedition_mut()
            .filter(|expedition| expedition.script.is_some_and(|script| script.scored))
            .filter(|expedition| !expedition.score.ended)
        else {
            return;
        };
        let Some(start_s) = expedition.score.start_s else {
            if entered {
                expedition.score.start_s = Some(unix_s);
                expedition.set_values(&[(START_TIME, unix_s)]);
                self.send_expedition_values();
            }
            return;
        };
        let late = unix_s.saturating_sub(start_s) > time_to_beat_s(expedition.script);
        if late && expedition.value(TIME_BONUS) == BONUS_MET {
            expedition.score.multiplier = expedition.score.multiplier.saturating_sub(1);
            let multiplier = expedition.score.multiplier;
            expedition.set_values(&[(TIME_BONUS, BONUS_LOST), (MULTIPLIER, multiplier)]);
            self.send_expedition_values();
        }
    }

    /// Mob `mob` died by a player's hit: a mutated run scores it ([`Self::score_expedition_kill`]).
    pub(super) fn expedition_mob_killed(&mut self, mob: u64) {
        let named = self
            .mobs
            .vitals_of(mob)
            .and_then(|vitals| self.content.kill_rewards.creature_type(vitals))
            .is_some_and(named_creature);
        self.score_expedition_kill(named);
    }

    /// A mutated run's kill, `named` or normal, counts; it adds its points while the count is
    /// at most its kills for bonus, and the kill that reaches that count sets its bonus and the
    /// multiplier +1 (module text). Nothing in a normal run.
    fn score_expedition_kill(&mut self, named: bool) {
        if self.instance_mutation().is_none() {
            return;
        }
        let Some((counted, points, for_bonus)) = self.expedition().and_then(|expedition| {
            let script = expedition.script?;
            Some(if named {
                (expedition.score.named, NAMED_KILL_POINTS, NAMED_FOR_BONUS)
            } else {
                (
                    expedition.score.kills,
                    script.measured.kill_points,
                    script.measured.kills_for_bonus,
                )
            })
        }) else {
            return;
        };
        let count = counted.saturating_add(1);
        let scored = if count <= for_bonus { points } else { 0 };
        self.score_run(i64::try_from(scored).unwrap_or(i64::MAX), |score| {
            if named {
                score.named = count;
            } else {
                score.kills = count;
            }
            if count == for_bonus {
                score.multiplier = score.multiplier.saturating_add(1);
            }
        });
    }

    /// A player's gather of a resource node ended: the run counts it in `gatherablesCollected`
    /// and scores the script's points (module text); nothing in a script without them.
    pub(super) fn expedition_node_gathered(&mut self) {
        let Some(points) = self
            .expedition()
            .and_then(|expedition| expedition.script)
            .map(|script| script.measured.gatherable_points)
            .filter(|points| *points > 0)
        else {
            return;
        };
        self.score_run(i64::try_from(points).unwrap_or(i64::MAX), |score| {
            score.gathered += 1;
        });
    }

    /// The encounters of the instance's script `run` after its step: each stage that succeeded
    /// and each encounter that succeeded or started since the last step ends its event tasks
    /// (module text).
    /// A boss encounter of a trial ([`TrialScript::bosses`]) that succeeds ends the trial's tasks
    /// up to [`TrialScript::end_done`]; the boss fight encounters' mobs, resets and successes
    /// step the boss fight ([`Self::step_boss_fight`]).
    pub(super) fn expedition_encounter_events(&mut self, run: &DungeonRun) {
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        let trial = expedition.trial;
        let encounters = &run.script().encounters;
        expedition
            .managers
            .resize(encounters.len(), STATUS_UNINITIALIZED);
        expedition.stages.resize_with(encounters.len(), Vec::new);
        let mut events = Vec::new();
        let mut boss_won = false;
        let mut fight = BossFightStep::default();
        let mut fight_mobs = Vec::new();
        for (index, encounter) in encounters.iter().enumerate() {
            let Some((manager, stages)) = run.client_status(index) else {
                continue;
            };
            let stem = quest_twin(slice_stem(&encounter.slice));
            let boss = trial.is_some_and(|trial| trial.is_boss(stem));
            let fought = trial.is_some_and(|trial| trial.is_boss_fight(stem));
            if fought && manager == STATUS_IN_PROGRESS {
                fight_mobs.extend(run.living_mobs_of(index).into_iter().map(|(mob, _)| mob));
            }
            let shown = &mut expedition.stages[index];
            shown.resize(stages.len(), STATUS_UNINITIALIZED);
            for (stage, (status, before)) in stages.into_iter().zip(shown.iter_mut()).enumerate() {
                if status != *before {
                    *before = status;
                    if status == STATUS_SUCCEEDED {
                        events.push(RunEvent::StageSucceeded(stem.to_owned(), stage));
                    }
                }
            }
            if manager == expedition.managers[index] {
                continue;
            }
            expedition.managers[index] = manager;
            match manager {
                STATUS_SUCCEEDED => {
                    boss_won |= boss;
                    fight.won |= fought;
                    events.push(RunEvent::Encounter(stem.to_owned(), true));
                }
                STATUS_IN_PROGRESS => events.push(RunEvent::Encounter(stem.to_owned(), false)),
                STATUS_NOT_STARTED => fight.reset |= fought,
                _ => {}
            }
        }
        fight.fighting = fight_mobs
            .iter()
            .any(|mob| self.mobs.fighting(*mob) == Some(true));
        for seen in events {
            self.end_event_tasks(|event| match (&seen, event) {
                (RunEvent::Encounter(stem, succeeded), TaskEvent::EncounterSucceeded(slice)) => {
                    *succeeded && slice == stem
                }
                (RunEvent::Encounter(stem, succeeded), TaskEvent::EncounterStarted(slice)) => {
                    !*succeeded && slice == stem
                }
                (RunEvent::StageSucceeded(stem, stage), TaskEvent::StageSucceeded(slice, at)) => {
                    slice == stem && at == *stage
                }
                _ => false,
            });
        }
        if let Some(trial) = trial.filter(|_| boss_won) {
            self.advance_expedition_tasks(trial.end_done(run.daily()));
        }
        self.step_boss_fight(fight, run.daily());
    }

    /// A player's gather of a node with the game event `event` ended: it ends the event tasks
    /// of that event (module text).
    pub(super) fn expedition_gathered_event(&mut self, event: &str) {
        self.end_event_tasks(
            |task| matches!(task, TaskEvent::Gathered(gathered) if gathered.eq_ignore_ascii_case(event)),
        );
    }

    /// A player's gather of object `object` (a start object of an encounter or a gate of the
    /// level) ended: it ends the event tasks of its slice (module text).
    pub(super) fn expedition_object_used(&mut self, object: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let slice = if EncounterObjects::is_object(object) {
            self.encounter_objects.slice_of(object).map(str::to_owned)
        } else {
            let gates = self.dungeon_gates.as_ref();
            let level = self
                .instance_run
                .as_ref()
                .and_then(|run| content.dungeon_gates.of_mode(run.game_mode()));
            level.and_then(|level| {
                level
                    .gates
                    .iter()
                    .enumerate()
                    .find(|(index, _)| gates.and_then(|gates| gates.number(*index)) == Some(object))
                    .map(|(_, gate)| gate.slice.clone())
            })
        };
        let Some(slice) = slice else {
            return;
        };
        let stem = quest_twin(slice_stem(&slice)).to_owned();
        self.end_event_tasks(|event| matches!(event, TaskEvent::ObjectUsed(used) if used == stem));
    }

    /// The first event task at or after the done count that `meets` matches ends, with the
    /// tasks before it; then a tie of the new count that `meets` matches ends its task too, and
    /// so on (module text).
    fn end_event_tasks(&mut self, meets: impl Fn(TaskEvent) -> bool) {
        let mut first = true;
        loop {
            let Some(expedition) = self
                .expedition()
                .filter(|expedition| !expedition.score.ended)
            else {
                return;
            };
            let done = expedition.done;
            let Some(waiting) = expedition
                .objective
                .map_or(&[][..], |objective| objective.event_tasks)
                .iter()
                .filter(|task| {
                    let due = if first {
                        task.done >= done
                    } else {
                        task.done == done
                    };
                    due && meets(task.event)
                })
                .map(|task| task.done)
                .min()
            else {
                return;
            };
            first = false;
            self.advance_expedition_tasks(waiting.saturating_add(1));
            let moved = self
                .expedition()
                .is_some_and(|expedition| expedition.done > done);
            if !moved {
                return;
            }
        }
    }

    /// The expedition's tasks up to `done` end: the script state and the objective's task list
    /// change (module text).
    fn advance_expedition_tasks(&mut self, done: u8) {
        let normal = self.instance_mutation().is_none();
        let Some(expedition) = self
            .expedition_mut()
            .filter(|expedition| expedition.objective.is_some())
        else {
            return;
        };
        let done = if normal {
            expedition.past_mutation_tasks(done)
        } else {
            done
        };
        if done <= expedition.done {
            return;
        }
        expedition.tasks_done(done);
        let version = expedition.next_version();
        let tasks = expedition.tasks.clone();
        let slot = expedition.entity.0;
        self.change_game_mode_state(
            slot,
            GameModeState {
                script_state: Some(done),
                ..GameModeState::default()
            },
        );
        self.change_game_mode_objectives(
            slot,
            ObjectivesState {
                tasks: Some(full(version, tasks)),
                ..ObjectivesState::default()
            },
        );
    }

    /// Whether the run's last boss task ended and the run has not ended yet: the objective's
    /// done tasks reached [`ExpeditionScript::end_done`] (Observed, module text: retail ends
    /// the run at the last boss's task, 24 runs, while optional encounters still stand; our
    /// run of 2026-11-23 09:14:25Z killed the Dynasty empress and never ended, as the sim
    /// waited for every encounter of the level script).
    pub(super) fn expedition_reached_end(&self) -> bool {
        self.expedition().is_some_and(|expedition| {
            !expedition.score.ended
                && expedition
                    .script
                    .is_some_and(|script| expedition.done >= script.end_done)
        })
    }

    /// The script values of this sim's expedition and whether its run ended; `None` outside
    /// an expedition the script table holds.
    pub(super) fn expedition_run(&self) -> Option<(&'static ExpeditionScript, bool)> {
        let expedition = self.expedition()?;
        Some((expedition.script?, expedition.score.ended))
    }

    /// Whether player `number` opened the end chest of this sim's expedition run.
    pub(super) fn opened_end_chest(&self, number: u64) -> bool {
        self.expedition()
            .is_some_and(|expedition| expedition.end_chest_openers.contains(&number))
    }

    /// Player `number` opened the end chest of this sim's expedition run.
    pub(super) fn note_end_chest_opened(&mut self, number: u64) {
        if let Some(expedition) = self.expedition_mut()
            && !expedition.end_chest_openers.contains(&number)
        {
            expedition.end_chest_openers.push(number);
        }
    }

    /// The run ended (its last boss task, or the dungeon script's completion): the tasks up to
    /// the last boss end, the end time and the final score go out, and the task after it waits
    /// for the expedition's delay (module text).
    pub(super) fn complete_expedition_run(&mut self, now_ms: u64) {
        let unix_s = self.unix_s();
        let Some(script) = self
            .expedition()
            .filter(|expedition| !expedition.score.ended)
            .and_then(|expedition| expedition.script)
        else {
            return;
        };
        self.advance_expedition_tasks(script.end_done);
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        expedition.victory_due_ms = script
            .measured
            .victory_delay_ms
            .map(|delay_ms| now_ms.saturating_add(delay_ms));
        if !script.scored {
            expedition.score.ended = true;
            return;
        }
        let start_s = *expedition.score.start_s.get_or_insert(unix_s);
        let run_s = i64::try_from(unix_s.saturating_sub(start_s)).unwrap_or(i64::MAX);
        let to_beat = i64::try_from(script.measured.time_to_beat_s).unwrap_or(i64::MAX);
        let score = &mut expedition.score;
        score.points = score
            .points
            .saturating_add(POINTS_PER_SECOND_UNDER.saturating_mul(to_beat.saturating_sub(run_s)));
        score.ended = true;
        let multiplier = i64::try_from(score.multiplier).unwrap_or(i64::MAX);
        let final_score = score.points.saturating_mul(multiplier);
        let mut changes = vec![
            (START_TIME, start_s),
            (END_TIME, unix_s),
            (FINAL_SCORE, final_score.unsigned_abs()),
            (MUTATOR_RANK, rank_of(final_score)),
        ];
        changes.extend(expedition.score_values());
        expedition.set_values(&changes);
        self.send_expedition_values();
    }

    /// The task after the run's end ends at its delay.
    fn victory_step(&mut self) {
        let now_ms = self.server_ms;
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        if expedition
            .victory_due_ms
            .is_none_or(|due_ms| now_ms < due_ms)
        {
            return;
        }
        expedition.victory_due_ms = None;
        let done = expedition.done.saturating_add(1);
        self.advance_expedition_tasks(done);
    }

    /// At the end of the `TimeLimit` timer the timers go again without it (module text).
    fn end_time_limit(&mut self) {
        let server_ms = self.server_ms;
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        if expedition
            .time_limit_ends_ms
            .is_none_or(|ends_ms| server_ms < ends_ms)
        {
            return;
        }
        expedition.time_limit_ends_ms = None;
        expedition.timers.retain(|(key, _)| *key != TIME_LIMIT);
        let version = expedition.next_version();
        let change = GameModeState {
            timers: Some(full(version, expedition.timers.clone())),
            ..GameModeState::default()
        };
        let slot = expedition.entity.0;
        self.change_game_mode_state(slot, change);
    }

    /// The run's curse meter starts with the rules `rule` (the first player's mutation,
    /// [`SimWorld::adopt_mutation`]); a curse whose kind the affliction rules lack has none.
    pub(super) fn start_run_curse(&mut self, rule: CurseMeter) {
        let kind = lowercase_crc32(&rule.kind);
        if self.content.afflictions.global_kind(kind).is_none() {
            tracing::warn!(kind = %rule.kind, "the curse's global affliction has no row");
            return;
        }
        let next_rise_ms = self.server_ms.saturating_add(RISE_PERIOD_MS);
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        if expedition.curse.is_some() {
            return;
        }
        expedition.curse = Some(RunCurse {
            minor: lowercase_crc32(&rule.minor),
            rule,
            kind,
            meters: AfflictionMeters::default(),
            next_rise_ms: Some(next_rise_ms),
            rise_ticks: 0,
            marked: None,
            chain: None,
        });
    }

    /// The minor curse of the run when player `entity` is one of its players: the holder of
    /// the `OnPerform` ability the run equips on them (module text).
    pub(super) fn run_minor_curse(&self, entity: Entity) -> Option<u32> {
        let expedition = self.expedition()?;
        let curse = expedition.curse.as_ref()?;
        expedition
            .participants
            .iter()
            .any(|participant| participant.entity == entity)
            .then_some(curse.minor)
    }

    /// A participant may take the rise: alive, not at death's door, in the game and, when the
    /// rise needs it, in combat (Observed: the curse script's tests of the status bits).
    fn rise_holder(&self, needs_combat: bool) -> bool {
        let wanted = LOADED_BIT | ACTIVE_BIT | if needs_combat { IN_COMBAT_BIT } else { 0 };
        self.expedition().is_some_and(|expedition| {
            expedition.participants.iter().any(|participant| {
                participant.status & wanted == wanted
                    && participant.status & (DEAD_BIT | DEATHS_DOOR_BIT) == 0
            })
        })
    }

    /// The curse meter's rise each second (module text), then its move on: a fall that ended
    /// acts.
    fn tick_run_curse(&mut self) {
        let content = std::sync::Arc::clone(&self.content);
        let rules = &content.afflictions;
        let now_ms = self.server_ms;
        let (needs_combat, escalates) = match self
            .expedition()
            .and_then(|expedition| expedition.curse.as_ref())
        {
            Some(curse) => (curse.rule.rise_needs_combat, curse.rule.rise_escalates),
            None => return,
        };
        let holder = self.rise_holder(needs_combat);
        let Some(curse) = self
            .expedition_mut()
            .and_then(|expedition| expedition.curse.as_mut())
        else {
            return;
        };
        let Some(kind) = rules.global_kind(curse.kind) else {
            return;
        };
        let mut rise = None;
        if curse.next_rise_ms.is_some_and(|due_ms| now_ms >= due_ms) {
            curse.next_rise_ms = Some(now_ms.saturating_add(RISE_PERIOD_MS));
            let times = if escalates {
                curse.rise_ticks / TICKS_PER_ESCALATION + 1
            } else {
                1
            };
            curse.rise_ticks = curse.rise_ticks.saturating_add(1);
            let per_time: f32 = curse
                .rule
                .rise
                .as_deref()
                .filter(|_| kind.timer)
                .and_then(|effect| rules.tick(lowercase_crc32(effect)))
                .map_or(0.0, |tick| {
                    tick.gains
                        .iter()
                        .filter(|gain| gain.kind == kind.crc)
                        .map(|gain| gain.amount)
                        .sum()
                });
            // A few gains a second.
            let amount = per_time * times as f32;
            if holder && amount != 0.0 {
                rise = Some(AfflictionGain {
                    kind: kind.crc,
                    amount,
                });
            }
        }
        let ended = curse.meters.advance(rules, now_ms);
        if let Some(gain) = rise {
            self.run_curse_gain(gain, now_ms);
        }
        if !ended.is_empty() {
            self.run_curse_fall_ended(now_ms);
        }
        self.send_run_curse();
    }

    /// The run's curse meter changes by `gain` at `at_ms` (a player's effect tick or the rise):
    /// a full meter's curse acts (module text).
    pub(super) fn run_curse_gain(&mut self, gain: AfflictionGain, at_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let Some(kind) = content.afflictions.global_kind(gain.kind) else {
            return;
        };
        let Some(curse) = self
            .expedition_mut()
            .and_then(|expedition| expedition.curse.as_mut())
            .filter(|curse| curse.kind == kind.crc)
        else {
            return;
        };
        let change = curse.meters.change_global(kind, gain.amount, at_ms);
        let fill = curse.rule.fill.clone();
        if change == Change::Filled {
            curse.rise_ticks = 0;
            if curse.rule.rise_escalates {
                // The Fiendish timer stops until the fall ends (`FUN_1461f2370`).
                curse.next_rise_ms = None;
            }
            if let Some(fill) = fill {
                self.fill_run_curse(&fill);
            }
        }
        self.send_run_curse();
    }

    /// The full meter's fall ended (module text): the Fiendish timer starts again, the marked
    /// Desiccated player explodes and loses its mark.
    fn run_curse_fall_ended(&mut self, now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let Some(curse) = self
            .expedition_mut()
            .and_then(|expedition| expedition.curse.as_mut())
        else {
            return;
        };
        if curse.next_rise_ms.is_none() {
            curse.next_rise_ms = Some(now_ms.saturating_add(RISE_PERIOD_MS));
        }
        let Some(CurseFill::MarkLowestHealth {
            mark,
            explosion: Some(explosion),
            ..
        }) = curse.rule.fill.clone()
        else {
            return;
        };
        let Some(marked) = curse.marked.take() else {
            return;
        };
        let Some(from) = self
            .world
            .get::<Body>(marked)
            .map(|body| body.motion.position())
        else {
            return;
        };
        let server_ms = self.server_ms;
        let Some(number) = self.world.get_mut::<Player>(marked).map(|mut player| {
            let number = player.number;
            player.status_effects.remove(lowercase_crc32(&mark));
            player.status_effects.add_by_id(
                &content.status_effects,
                &explosion.cast,
                CURSE_POTENCY,
                number,
                server_ms,
            );
            number
        }) else {
            return;
        };
        if let Some(curse) = self
            .expedition_mut()
            .and_then(|expedition| expedition.curse.as_mut())
        {
            curse.chain = Some(CurseChain {
                jumps_left: explosion.jumps,
                explosion,
                hit: vec![number],
                from,
                next_ms: now_ms,
            });
        }
    }

    /// The explosion's chain jumps when due: to the nearest living player or mob within the
    /// spell's radius that it did not hit yet, which gets the spell's effects (module text).
    fn tick_curse_chain(&mut self) {
        let now_ms = self.server_ms;
        let Some(chain) = self
            .expedition()
            .and_then(|expedition| expedition.curse.as_ref())
            .and_then(|curse| curse.chain.clone())
            .filter(|chain| now_ms >= chain.next_ms)
        else {
            return;
        };
        let radius_m = chain.explosion.radius_m;
        let mut targets: Vec<(u64, Position)> = Vec::new();
        {
            let mut query = self.world.query::<(&Player, &Body, &Vitals)>();
            for (player, body, vitals) in query.iter(&self.world) {
                if !vitals.fallen() {
                    targets.push((player.number, body.motion.position()));
                }
            }
        }
        targets.extend(self.mobs.live_entities().into_iter().filter_map(|entity| {
            let mob = self.mobs.get(entity)?;
            (!mob.health.is_dead()).then_some((entity, mob.position))
        }));
        let next = targets
            .into_iter()
            .filter(|(number, _)| !chain.hit.contains(number))
            .map(|(number, at)| (number, at, reach_m(at, chain.from)))
            .filter(|(_, _, distance)| *distance <= radius_m)
            .min_by(|one, other| one.2.total_cmp(&other.2));
        let Some(curse) = self
            .expedition_mut()
            .and_then(|expedition| expedition.curse.as_mut())
        else {
            return;
        };
        let Some((number, at, _)) = next.filter(|_| chain.jumps_left > 0) else {
            curse.chain = None;
            return;
        };
        let mut chain = chain;
        chain.hit.push(number);
        chain.from = at;
        chain.jumps_left -= 1;
        chain.next_ms = now_ms.saturating_add(chain.explosion.delay_ms);
        let effects: Vec<(u64, AppliedEffect)> = chain
            .explosion
            .effects
            .iter()
            .map(|status_id| {
                (
                    number,
                    AppliedEffect {
                        status_id: status_id.clone(),
                        potency: CURSE_POTENCY,
                    },
                )
            })
            .collect();
        curse.chain = (chain.jumps_left > 0).then_some(chain);
        self.queue_mutation_effects(effects);
    }

    /// Sends the curse meter's data when it changed since the last send.
    fn send_run_curse(&mut self) {
        let content = std::sync::Arc::clone(&self.content);
        let now_ms = self.server_ms;
        let Some(expedition) = self.expedition_mut() else {
            return;
        };
        let slot = expedition.entity.0;
        let Some(curse) = expedition.curse.as_mut() else {
            return;
        };
        let Some(kind) = content.afflictions.global_kind(curse.kind) else {
            return;
        };
        if !curse.meters.take_changed() {
            return;
        }
        let data = curse.meters.global_data(kind, now_ms);
        self.change_game_mode_state(
            slot,
            GameModeState {
                affliction: Some(data),
                ..GameModeState::default()
            },
        );
    }

    /// The full curse meter acts: `fill` on the living run players (module text).
    fn fill_run_curse(&mut self, fill: &CurseFill) {
        let living: Vec<(Entity, u64, Position, f64)> = self
            .expedition()
            .map(|expedition| expedition.participants.clone())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|participant| {
                let vitals = self.world.get::<Vitals>(participant.entity)?;
                if vitals.fallen() {
                    return None;
                }
                let share =
                    f64::from(vitals.health.current()) / f64::from(vitals.health.max().max(1));
                let at = self
                    .world
                    .get::<Body>(participant.entity)?
                    .motion
                    .position();
                Some((participant.entity, participant.number, at, share))
            })
            .collect();
        match fill {
            CurseFill::CastOnEach { spell, lasting_ms } => {
                let Some(row) = self
                    .combat
                    .data
                    .spell_by_id(spell)
                    .map(|spell| spell.row.clone())
                else {
                    tracing::warn!(spell = %spell, "the curse's spell has no row");
                    return;
                };
                let now_ms = self.last_now_ms;
                for (_, number, at, _) in living {
                    self.open_spell_area(SpellArea::of_game_mode(
                        number,
                        &row,
                        at,
                        now_ms,
                        *lasting_ms,
                    ));
                }
            }
            CurseFill::MarkLowestHealth { mark, weaken, .. } => {
                let content = std::sync::Arc::clone(&self.content);
                let server_ms = self.server_ms;
                let marked = living
                    .iter()
                    .min_by(|one, other| one.3.total_cmp(&other.3))
                    .map(|(entity, number, _, _)| (*entity, *number));
                let Some((entity, number)) = marked else {
                    return;
                };
                if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                    player.status_effects.add_by_id(
                        &content.status_effects,
                        mark,
                        CURSE_POTENCY,
                        number,
                        server_ms,
                    );
                }
                if let Some(weaken) = weaken {
                    for (entity, number, _, _) in &living {
                        if let Some(mut player) = self.world.get_mut::<Player>(*entity) {
                            player.status_effects.add_by_id(
                                &content.status_effects,
                                weaken,
                                CURSE_POTENCY,
                                *number,
                                server_ms,
                            );
                        }
                    }
                }
                if let Some(curse) = self
                    .expedition_mut()
                    .and_then(|expedition| expedition.curse.as_mut())
                {
                    curse.marked = Some(entity);
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use nw_bus::{InstanceOpened, InstanceStay, StoredPoint};
    use nw_content::afflictions::AfflictionRules;
    use nw_content::instances::{InstanceCatalog, InstanceMode};
    use nw_content::status_effects::StatusEffectRules;
    use nw_messages::GlobalAffliction;
    use nw_messages::{LevelSpec, MemberState};
    use uuid::Uuid;

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::afflictions::tests::effect_row;
    use crate::world::catacombs::tests::held_state;
    use crate::world::game_mode_entity::PLAYING_STATUS;
    use crate::world::tests::{NOW, SERVER_TIME, admit_at, settings, slot};

    const PLAYER: u64 = 61;
    const OTHER: u64 = 62;
    const INSTANCE: u128 = 0x14;
    const PHASE: u64 = 0x5e;
    const STARSTONE: &str = "DungeonShatteredObelisk";
    const CURSE2: &str = "AfflictionCurse2";
    const RISE: &str = "Mut_Curse2_Affliction";
    const TICK: &str = "Mut_Curse2_Affliction_Tick";
    const MINOR: &str = "Mut_Curse2_Minor_Buff";
    const WEARY_SPELL: &str = "Mut_Curse2_Minor";
    const WEARY: &str = "Mut_Curse2_Minor_SlowRend";
    const BLOOD_BUFF: &str = "Mut_Curse2_Fir_Major_Buff";
    const BLOOD_OFFERING: &str = "Mut_Curse2_Fir_Major_Damage";
    const MORTAR_FIRED: &str = "Blunderbuss_MortarShotFired";
    const EXHAUST_BUFF: &str = "Mut_Curse4_Major_Buff";
    const EXHAUST: &str = "Mut_Curse4_Major_Exhaust";
    /// `AfflictionCurse2`: `IntID` 11, `Max` 45, `AfflictedDrainTime` 8 s, `DrainDelay` 9,999 s.
    const CURSE_ID: u8 = 11;
    /// The status of a dead participant (Observed: Starstone 178.243 s, Ennead 179.702 s).
    const DEAD_STATUS: u8 = LOADED_BIT | ACTIVE_BIT | DEAD_BIT;
    /// The `Max` cell of `AfflictionCurse2`, a whole number in the data.
    const CURSE_MAX_CELL: i64 = 45;
    const CURSE_MAX: f32 = CURSE_MAX_CELL as f32;
    const HOLD_MS: u64 = 9_999_000;
    const NS_PER_MS: u64 = 1_000_000;

    /// Starstone with its CRC and one teleport.
    fn starstone() -> InstanceMode {
        let mut mode = crate::world::instances::tests::mode(
            STARSTONE,
            "NW_Dungeon_Everfall_00",
            InstanceKind::Expedition,
        );
        mode.crc = lowercase_crc32(STARSTONE);
        mode
    }

    /// The rows of build 25810808 the curse reads, cut to their cells: `AfflictionCurse2`, the
    /// Fiendish effects and abilities, the majors of Blood Offering and Exhaust.
    fn content() -> PlayerContent {
        let affliction: nw_content::generated::AfflictionData =
            serde_json::from_value(serde_json::json!({
                "affliction_id": CURSE2, "int_id": CURSE_ID, "max": CURSE_MAX_CELL,
                "afflicted_drain_time": 8.0, "drain_delay": 9999.0, "drain_rate": 9999.0,
                "ignore_when_afflicted": true, "is_global_affliction": true,
                "is_timer_affliction": true, "afflicted_tooltip_text": "",
                "affliction_tooltip_text": "", "color_hex": "", "filling_color_hex": "",
                "icon": "", "localized_text": "", "localized_text_afflicted": ""
            }))
            .expect("affliction row");
        let equipping = |id: &str, ability: &str| {
            let mut row = effect_row(id, -1.0);
            row.equip_ability = Some(ability.to_owned());
            row
        };
        let mut rise = effect_row(RISE, 0.0);
        rise.afflictions = Some(format!("{CURSE2}=1"));
        let mut tick = effect_row(TICK, 0.9);
        tick.afflictions = Some(format!("{CURSE2}=-1"));
        tick.tick_rate = Some(1.0);
        let effects = vec![
            rise,
            tick,
            equipping(MINOR, "Mut_Curse2_Minor"),
            equipping(BLOOD_BUFF, "Mut_Curse2_Fir_Major"),
            equipping(EXHAUST_BUFF, "Mut_Curse4_Major"),
            effect_row(BLOOD_OFFERING, 3.0),
            effect_row(EXHAUST, 3.0),
            effect_row(MORTAR_FIRED, 5.0),
            effect_row(WEARY, 8.0),
        ];
        let ability = |value: serde_json::Value| -> nw_content::generated::AbilityData {
            serde_json::from_value(value).expect("ability row")
        };
        let abilities = vec![
            ability(serde_json::json!({
                "ability_id": "Mut_Curse2_Minor", "ability_trigger": "OnPerform",
                "self_apply_status_effect": TICK
            })),
            ability(serde_json::json!({
                "ability_id": "Mut_Curse2_Fir_Major", "ability_trigger": "OnPerform",
                "dont_have_status_effect": MORTAR_FIRED,
                "self_apply_status_effect": BLOOD_OFFERING
            })),
            ability(serde_json::json!({
                "ability_id": "Mut_Curse4_Major", "ability_trigger": "OnPerform",
                "self_apply_status_effect": EXHAUST
            })),
        ];
        let curse = |id: &str, minor: &str, major: &str| {
            serde_json::from_value::<nw_content::generated::CurseMutationStaticData>(
                serde_json::json!({
                    "curse_major": major, "curse_minor": minor, "curse_mutation_id": id,
                    "description": "", "global_affliction": null, "icon_path": "", "name": ""
                }),
            )
            .expect("curse row")
        };
        let tables = nw_content::Tables {
            affliction_data: table(vec![affliction]),
            status_effect_data: table(effects),
            ability_data: table(abilities),
            curse_mutation_static_data: table(vec![
                curse("Fiendish", MINOR, BLOOD_BUFF),
                curse("Censored", MINOR, EXHAUST_BUFF),
            ]),
            ..nw_content::Tables::default()
        };
        PlayerContent {
            instances: InstanceCatalog::build([starstone()]),
            afflictions: AfflictionRules::of_tables(&tables),
            status_effects: StatusEffectRules::from_tables(&tables),
            ..PlayerContent::default()
        }
    }

    fn table<T>(rows: Vec<T>) -> Vec<nw_content::table::Table<T>> {
        vec![nw_content::table::Table {
            source_path: String::new(),
            unique_id: String::new(),
            rows,
        }]
    }

    /// The Fiendish meter's rules (Observed: the Weary zone lasts the cast effect's 10 s).
    fn fiendish() -> CurseMeter {
        CurseMeter {
            kind: CURSE2.to_owned(),
            minor: MINOR.to_owned(),
            rise: Some(RISE.to_owned()),
            rise_needs_combat: true,
            rise_escalates: true,
            fill: Some(CurseFill::CastOnEach {
                spell: WEARY_SPELL.to_owned(),
                lasting_ms: 10_000,
            }),
        }
    }

    /// An instance sim that opened Starstone, with the Weary spell row.
    fn opened() -> SimWorld {
        opened_with(starstone(), content())
    }

    /// A mutable expedition of [`nw_content::mutations::test_catalog`], Fiendish in its last
    /// observed week (Barnacles and Black Powder).
    const CUTLASS_KEYS: &str = "DungeonCutlassKeys00";

    /// The one mutation difficulty of [`nw_content::mutations::test_catalog`]: an arrival at a
    /// difficulty the catalog lacks brings no mutation.
    const CATALOG_DIFFICULTY: u8 = 3;

    /// An instance sim that opened Barnacles and Black Powder with the retail mutation catalog cut
    /// for the tests ([`nw_content::mutations::test_catalog::catalog`]), for a mutated run.
    pub(in crate::world) fn opened_mutated() -> SimWorld {
        let mut mode = crate::world::instances::tests::mode(
            CUTLASS_KEYS,
            "NW_Dungeon_CutlassKeys_00",
            InstanceKind::Expedition,
        );
        mode.crc = lowercase_crc32(CUTLASS_KEYS);
        mode.mutable = true;
        let content = PlayerContent {
            instances: InstanceCatalog::build([mode.clone()]),
            mutations: nw_content::mutations::test_catalog::catalog(),
            ..content()
        };
        opened_with(mode, content)
    }

    /// Player `number` arrives in the run of [`opened_mutated`] at mutation difficulty
    /// `difficulty`, activated inside the catalog's last observed week.
    pub(in crate::world) fn arrive_mutated(
        world: &mut SimWorld,
        number: u64,
        difficulty: u8,
    ) -> Entity {
        const NS_PER_SECOND: u64 = 1_000_000_000;
        arrive_in(
            world,
            number,
            InstanceStay {
                game_mode: CUTLASS_KEYS.to_owned(),
                activated_ns: nw_content::mutations::test_catalog::LAST_OBSERVED_DAY
                    * NS_PER_SECOND,
                mutation_difficulty: Some(difficulty),
                ..stay()
            },
        )
    }

    /// An instance sim of the instance role on `mode`'s level that opened `mode` with `content`
    /// and the Weary spell row.
    fn opened_with(mode: InstanceMode, content: PlayerContent) -> SimWorld {
        let mut settings = settings(4, 4);
        settings.instance_role = true;
        settings.level = LevelSpec::instance(
            &mode.map.folder,
            &mode.map.map_name,
            &mode.map.coatlicue_path,
            mode.map.frame,
        );
        let mut source = crate::combat::test_support::test_source();
        source.mob_spells.push(nw_content::combat::MobSpell {
            row: nw_content::player_abilities::SpellRow {
                id: WEARY_SPELL.to_owned(),
                types: None,
                shape: Some("Sphere".to_owned()),
                radius_m: Some(4.0),
                cast_distance_m: None,
                duration_ms: Some(-1),
                damage_row: None,
                status_effects: vec![WEARY.to_owned()],
                target_types: Some("All".to_owned()),
                mana_cost: None,
                projectile: None,
                clear_on_exit: true,
                clear_on_end: true,
                secondary: None,
                tertiary: None,
                slice_lasting_ms: None,
                attach_to_owner: false,
                blasts: Vec::new(),
                ahead_box: None,
            },
            flies: false,
            table: None,
            channel_s: None,
        });
        let mut combat = crate::combat::tests::test_combat();
        combat.data = std::sync::Arc::new(crate::combat::test_support::with_runner_tables(
            nw_content::combat::CombatData::build(
                source,
                &nw_content::combat::CombatRows::default(),
            )
            .expect("data")
            .with_player_attacks(crate::combat::test_support::test_player_attacks()),
        ));
        let mut world = SimWorld::new(
            settings,
            crate::login::WorldIds::random(0).expect("ids"),
            std::sync::Arc::new(nw_sim_core::test_support::NoGround),
            slot("inst-1"),
            combat,
            std::sync::Arc::new(content),
        );
        assert_eq!(
            world.open_instance(
                Uuid::from_u128(INSTANCE),
                &mode.id,
                PHASE,
                Vec::new(),
                None,
                NOW
            ),
            InstanceOpened::Opened
        );
        world
    }

    /// The stay of a normal Starstone run.
    fn stay() -> InstanceStay {
        InstanceStay {
            instance: Uuid::from_u128(INSTANCE),
            game_mode: STARSTONE.to_owned(),
            phase: PHASE,
            return_level: "newworld_vitaeeterna".to_owned(),
            return_position: StoredPoint::default(),
            activated_ns: 1,
            mutation_difficulty: None,
            seat: None,
        }
    }

    /// Player `number` arrives in the expedition of [`opened`].
    fn arrive(world: &mut SimWorld, number: u64) -> Entity {
        arrive_in(world, number, stay())
    }

    /// Player `number` arrives in the opened instance with `stay`.
    fn arrive_in(world: &mut SimWorld, number: u64, stay: InstanceStay) -> Entity {
        let mut admit = admit_at(number, 1.0, false);
        admit.progression.arena.stay = Some(stay);
        world.add_instance_member(Uuid::from_u128(INSTANCE), admit.character);
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        world.player_by_number(number).expect("player")
    }

    fn mode_entity(world: &SimWorld) -> u64 {
        world.expedition().expect("expedition").entity()
    }

    fn participant_states(world: &mut SimWorld, entity: Entity) -> Vec<GameModeParticipantState> {
        let Some(mut player) = world.world.get_mut::<Player>(entity) else {
            return Vec::new();
        };
        std::mem::take(&mut player.extra_members)
            .into_iter()
            .filter_map(|member| match member.state {
                MemberState::GameModeParticipant(state) => Some(state),
                _ => None,
            })
            .collect()
    }

    fn statuses(world: &SimWorld) -> Vec<u8> {
        held_state(world, mode_entity(world))
            .statuses
            .as_ref()
            .and_then(ReplicatedList::full)
            .map(|list| list.elements.clone())
            .unwrap_or_default()
    }

    fn curse_data(world: &SimWorld) -> Option<GlobalAffliction> {
        held_state(world, mode_entity(world)).affliction
    }

    /// The held objectives of the game mode entity.
    fn objectives_of(world: &SimWorld) -> ObjectivesState {
        world
            .stations
            .members(mode_entity(world))
            .expect("entity")
            .iter()
            .find_map(|member| match &member.state {
                MemberState::Objectives(state) if member.component == OBJECTIVES_COMPONENT => {
                    Some(state.clone())
                }
                _ => None,
            })
            .expect("the objectives")
    }

    /// The held value `key` of the game mode state.
    fn value_of(world: &SimWorld, key: u32) -> u64 {
        held_state(world, mode_entity(world))
            .values
            .expect("values")
            .elements
            .iter()
            .find(|(held, _)| *held == key)
            .map_or(0, |(_, value)| *value)
    }

    /// The held script state and task entries (index, task, progress, state).
    fn tasks_of(world: &SimWorld) -> (u8, Vec<(u8, u32, u32, TaskWireState)>) {
        let state = held_state(world, mode_entity(world))
            .script_state
            .expect("state");
        let tasks = objectives_of(world)
            .tasks
            .expect("tasks")
            .elements
            .iter()
            .map(|task| (task.index, task.task, task.progress, task.state))
            .collect();
        (state, tasks)
    }

    /// Kills (`health` 0) or raises player `entity`.
    fn set_dead(world: &mut SimWorld, entity: Entity, dead: bool) {
        let mut vitals = world.world.get_mut::<Vitals>(entity).expect("vitals");
        if dead {
            let max = vitals.health.max();
            vitals.health = nw_sim_core::Health::at(0, max);
        } else {
            vitals.health.refill();
        }
    }

    fn in_combat(world: &mut SimWorld, entity: Entity) {
        let now = world.last_now_ms;
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .combat
            .hit(now, false);
    }

    fn holds(world: &SimWorld, entity: Entity, id: &str) -> bool {
        world
            .world
            .get::<Player>(entity)
            .is_some_and(|player| player.status_effects.holds(lowercase_crc32(id)))
    }

    fn hold(world: &mut SimWorld, entity: Entity, id: &str) {
        let content = std::sync::Arc::clone(&world.content);
        let now = world.server_ms;
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .status_effects
            .add_by_id(&content.status_effects, id, CURSE_POTENCY, PLAYER, now);
    }

    /// Retail Starstone 7.282 s: the opening places the card with no asset and the first state
    /// (state 0, the mode's CRC twice, empty lists, the 19 values with the time to beat 2400,
    /// the timeout 3 h and the time limit 600 s after the opening, no affliction, linked 0).
    #[test]
    fn an_opened_expedition_places_its_game_mode_entity_with_the_retail_first_state() {
        let world = opened();
        let entity = mode_entity(&world);
        let members = world.stations.members(entity).expect("entity");
        assert!(matches!(
            &members[0].state,
            MemberState::GdeMetadata(card) if card.asset.is_none() && card.gde_ref.is_some()
        ));
        let state = held_state(&world, entity);
        let crc = lowercase_crc32(STARSTONE);
        assert_eq!(state.script_state, Some(FIRST_SCRIPT_STATE));
        assert_eq!((state.mode, state.map), (Some(crc), Some(crc)));
        assert_eq!(state.linked_mode, Some(LINKED_MODE));
        assert!(state.no_affliction && state.affliction.is_none());
        let values = state.values.expect("values").elements;
        assert_eq!(values.len(), ENTRY_VALUES.len());
        assert_eq!(values[0], (TIME_TO_BEAT_TWIN, 2_400));
        assert_eq!(values[11], (TIME_TO_BEAT, 2_400));
        assert_eq!(values[12], (0x9a03_db12, 3), "MutatorRank");
        let opened_ms = world.server_ms;
        assert_eq!(
            state.timers.expect("timers").elements,
            [
                (GAME_MODE_TIMEOUT, opened_ms + DUNGEON_TIMEOUT_MS),
                (TIME_LIMIT, opened_ms + TIME_LIMIT_MS),
            ]
        );
        assert_eq!(
            time_to_beat_s(expedition_script("DungeonShatterMtn00")),
            3_600
        );
        assert_eq!(
            time_to_beat_s(expedition_script("DungeonDunwood02")),
            DEFAULT_TIME_TO_BEAT_S,
            "no capture"
        );
        let objectives = objectives_of(&world);
        let record = &objectives.active.expect("active").elements[0];
        let (_, gde_ref) = world.expedition().expect("expedition").entity;
        assert_eq!(
            record.instance,
            mode_facet(&gde_ref),
            "the entity's own facet"
        );
        assert_eq!(record.objective, slayer_objective(record.instance));
        assert_eq!(record.accept_time, unix_ns(opened_ms));
        assert!(record.poi && record.available);
        assert!(objectives.tracked.expect("tracked").elements.is_empty());
        assert_eq!(
            objectives.tasks.expect("tasks"),
            full(FIRST_LIST_VERSION, Vec::new())
        );
    }

    /// The objective ids of retail ledgers come from their instances: Starstone and Amrine (all
    /// 12 expeditions match), Lost Legacy, the Dracula trial and the Gorgon raid trial.
    #[test]
    fn a_slayer_objective_is_the_crc_of_its_instance() {
        for (instance, objective) in [
            (3_812_856_275_804_359_371, 650_374_807),
            (483_597_892_780_232_859, 3_960_058_765),
            (9_575_711_966_306_405_915, 1_335_203_499),
            (3_476_047_567_743_448_651, 1_169_973_173),
            (1_559_853_485_782_713_595, 447_133_955),
        ] {
            assert_eq!(slayer_objective(instance), objective, "{instance}");
        }
    }

    /// An instance sim that opened the trial `id` of kind `kind`.
    fn opened_trial(id: &str, kind: InstanceKind) -> SimWorld {
        let mut mode = crate::world::instances::tests::mode(id, "NW_Trial_DW_Dracula", kind);
        mode.crc = lowercase_crc32(id);
        mode.timeout_seconds = Some(TRIAL_TIMEOUT_S);
        let content = PlayerContent {
            instances: InstanceCatalog::build([mode.clone()]),
            ..content()
        };
        opened_with(mode, content)
    }

    /// The `TimeoutSeconds` of the retail solo trials (`QuestGawain`, `QuestDracula`).
    const TRIAL_TIMEOUT_S: u64 = 1_800;

    /// Retail Lost Legacy 138.692 s: a solo trial's game mode entity has the first state with no
    /// value, the timeout of its mode, the time limit and the objective of its own instance; its
    /// player joins with `11 00 00` and leaves with no mode.
    #[test]
    fn an_opened_solo_trial_places_its_game_mode_entity_and_its_player_joins_it() {
        let mut world = opened_trial("QuestDracula", InstanceKind::SoloTrial);
        let entity = mode_entity(&world);
        let state = held_state(&world, entity);
        let crc = lowercase_crc32("QuestDracula");
        assert_eq!((state.mode, state.map), (Some(crc), Some(crc)));
        assert_eq!(state.script_state, Some(FIRST_SCRIPT_STATE));
        assert!(state.values.expect("values").elements.is_empty());
        let opened_ms = world.server_ms;
        assert_eq!(
            state.timers.expect("timers").elements,
            [
                (GAME_MODE_TIMEOUT, opened_ms + TRIAL_TIMEOUT_S * MS_PER_S),
                (TIME_LIMIT, opened_ms + TIME_LIMIT_MS),
            ]
        );
        let record = objectives_of(&world).active.expect("active").elements[0].clone();
        let (_, gde_ref) = world.expedition().expect("expedition").entity;
        assert_eq!(record.instance, mode_facet(&gde_ref));
        assert_eq!(record.objective, slayer_objective(record.instance));
        let player = arrive(&mut world, PLAYER);
        assert_eq!(statuses(&world), [PLAYING_STATUS]);
        let joined = participant_states(&mut world, player)
            .into_iter()
            .find(|state| state.active.is_some())
            .expect("the joined state");
        assert_eq!(joined.flags, Some(TRIAL_JOINED_FLAGS));
        assert_eq!(joined.active.expect("active").elements[0].raw_id, gde_ref);
        world.leave_expedition_mode(player);
        assert!(statuses(&world).is_empty());
        let left = participant_states(&mut world, player);
        assert!(
            left.iter()
                .any(|state| state.flags == Some([0; PARTICIPANT_FLAGS_LEN]))
        );
    }

    /// A dead player who leaves a trial comes back to life with full health (module text).
    #[test]
    fn a_dead_player_who_leaves_a_trial_comes_back_to_life() {
        let mut world = opened_trial("QuestGawain", InstanceKind::SoloTrial);
        let player = arrive(&mut world, PLAYER);
        let mut vitals = world.world.get_mut::<Vitals>(player).expect("vitals");
        let max = vitals.health.max();
        vitals.health = nw_sim_core::Health::at(0, max);
        vitals.dead_since_ms = Some(world.server_ms);
        world.leave_expedition_mode(player);
        let vitals = world.world.get::<Vitals>(player).expect("vitals");
        assert!(!vitals.fallen());
        assert_eq!(vitals.health.current(), max);
    }

    /// Retail Gorgon raid (`Hive gorgon raid first boss` 589.639 to 589.870 s): a raid trial's
    /// state holds the expedition's values, and its script's listen flags join the player's.
    #[test]
    fn a_raid_trial_holds_the_expedition_values_and_its_listen_flags() {
        let mut world = opened_trial("RaidCutlassKeys00", InstanceKind::RaidTrial);
        let state = held_state(&world, mode_entity(&world));
        let values = state.values.expect("values").elements;
        assert_eq!(values.len(), ENTRY_VALUES.len());
        assert_eq!(values[0], (TIME_TO_BEAT_TWIN, DEFAULT_TIME_TO_BEAT_S));
        let player = arrive(&mut world, PLAYER);
        let joined = participant_states(&mut world, player)
            .into_iter()
            .find(|state| state.active.is_some())
            .expect("the joined state");
        assert_eq!(joined.flags, Some([0x11, 0x00, 0x03, 0x00, 0x00, 0x00]));
    }

    /// Retail Starstone: an arriving player joins the lists with status 3 and its participant
    /// state names the entity with `11 00 07`; a death sets 7, the respawn 3; the exit takes it
    /// out with the participant state of no mode.
    #[test]
    fn a_player_joins_dies_respawns_and_leaves_the_lists() {
        let mut world = opened();
        let entity = arrive(&mut world, PLAYER);
        assert_eq!(statuses(&world), [PLAYING_STATUS]);
        let joined = participant_states(&mut world, entity)
            .into_iter()
            .find(|state| state.active.is_some())
            .expect("the joined state");
        assert_eq!(joined.flags, Some(JOINED_FLAGS));
        let (_, gde_ref) = world.expedition().expect("expedition").entity;
        let active = joined.active.expect("active").elements;
        assert_eq!(active[0].raw_id, gde_ref);
        assert_eq!(active[0].phase, PHASE);
        let max = world
            .world
            .get::<Vitals>(entity)
            .expect("vitals")
            .health
            .max();
        world
            .world
            .get_mut::<Vitals>(entity)
            .expect("vitals")
            .health = nw_sim_core::Health::at(0, max);
        world.tick_expedition_mode();
        assert_eq!(statuses(&world), [DEAD_STATUS]);
        world
            .world
            .get_mut::<Vitals>(entity)
            .expect("vitals")
            .health
            .refill();
        world.tick_expedition_mode();
        assert_eq!(statuses(&world), [PLAYING_STATUS]);
        world.leave_expedition_mode(entity);
        assert!(statuses(&world).is_empty());
        let left = participant_states(&mut world, entity);
        assert!(
            left.iter()
                .any(|state| state.mutation_context == Some(MutationContextWire::NONE))
        );
    }

    /// Retail Starstone 606.379 s: at the end of the time limit the timers go again with the
    /// timeout alone.
    #[test]
    fn the_time_limit_goes_at_its_end() {
        let mut world = opened();
        let opened_ms = world.server_ms;
        world.server_ms = opened_ms + TIME_LIMIT_MS;
        world.tick_expedition_mode();
        let timers = held_state(&world, mode_entity(&world))
            .timers
            .expect("timers")
            .elements;
        assert_eq!(
            timers,
            [(GAME_MODE_TIMEOUT, opened_ms + DUNGEON_TIMEOUT_MS)]
        );
    }

    /// Client `FUN_1461f2730` (retail `20261002-184508-050`: +1 to +5 a second): each second
    /// the Fiendish meter gains its rise once while a run player is in combat (two in combat
    /// still once), tick / 10 + 1 times from the 11th tick, nothing with no player in combat;
    /// it holds its value for 9,999 s; an ability takes 1 off (`Mut_Curse2_Minor`'s
    /// `Mut_Curse2_Affliction_Tick`).
    #[test]
    fn the_curse_meter_rises_once_a_second_with_a_player_in_combat_and_escalates() {
        let mut world = opened();
        let first = arrive(&mut world, PLAYER);
        let second = arrive(&mut world, OTHER);
        world.start_run_curse(fiendish());
        let rise = |world: &mut SimWorld| {
            world.server_ms += RISE_PERIOD_MS;
            world.tick_expedition_mode();
        };
        rise(&mut world);
        assert_eq!(curse_data(&world), None, "no player in combat");
        in_combat(&mut world, first);
        in_combat(&mut world, second);
        rise(&mut world);
        assert_eq!(
            statuses(&world),
            [PLAYING_STATUS | IN_COMBAT_BIT; 2],
            "a Fiendish run shows the combat bit"
        );
        let line = |value: f32, at_ms: u64| {
            GlobalAffliction::of(
                nw_messages::MeterLine {
                    last: value,
                    last_ns: at_ms * NS_PER_MS,
                    target: value,
                    target_ns: (at_ms + HOLD_MS) * NS_PER_MS,
                },
                CURSE_MAX,
                CURSE_ID,
                false,
            )
        };
        assert_eq!(
            curse_data(&world),
            Some(line(1.0, world.server_ms)),
            "once for two players in combat"
        );
        for _ in 0..8 {
            in_combat(&mut world, first);
            rise(&mut world);
        }
        assert_eq!(
            curse_data(&world),
            Some(line(9.0, world.server_ms)),
            "ticks 2 to 9"
        );
        in_combat(&mut world, first);
        rise(&mut world);
        assert_eq!(
            curse_data(&world),
            Some(line(11.0, world.server_ms)),
            "the 11th tick gains twice"
        );
        world.ability_performed(first);
        assert!(holds(&world, first, TICK));
        assert_eq!(curse_data(&world), Some(line(10.0, world.server_ms)));
        assert!(
            world.run_minor_curse(first).is_some(),
            "a run player performs through the minor curse"
        );
    }

    /// The meter fills at its top: it falls over 8 s with the flag, and the Weary zone opens on
    /// each living run player for 10 s (Observed: 103 of 103 fills).
    #[test]
    fn a_full_curse_meter_casts_the_weary_zone_on_each_living_player() {
        let mut world = opened();
        let first = arrive(&mut world, PLAYER);
        arrive(&mut world, OTHER);
        world.start_run_curse(fiendish());
        world.run_curse_gain(
            AfflictionGain {
                kind: lowercase_crc32(CURSE2),
                amount: CURSE_MAX,
            },
            world.server_ms,
        );
        let data = curse_data(&world).expect("data");
        assert!(data.afflicted);
        assert_eq!(data.last_bits, CURSE_MAX.to_bits());
        assert_eq!(data.target_bits, 0.0_f32.to_bits());
        assert_eq!(data.target_ns - data.last_ns, 8_000 * NS_PER_MS);
        assert_eq!(world.spell_areas.len(), 2, "one zone on each player");
        let now = world.last_now_ms;
        world.tick_spell_areas(now);
        assert!(holds(&world, first, WEARY));
        world.ability_performed(first);
        assert_eq!(
            curse_data(&world).map(|data| data.afflicted),
            Some(true),
            "a full meter takes the -1 as a cut of its fall"
        );
    }

    /// A curse that marks: the living run player with the lowest health share gets the mark
    /// (Desiccated's Combustible, Inferred from its tooltip).
    #[test]
    fn a_marking_curse_marks_the_player_with_the_lowest_health_share() {
        let mut world = opened();
        let first = arrive(&mut world, PLAYER);
        let second = arrive(&mut world, OTHER);
        world.start_run_curse(CurseMeter {
            fill: Some(CurseFill::MarkLowestHealth {
                mark: WEARY.to_owned(),
                weaken: None,
                explosion: None,
            }),
            ..fiendish()
        });
        let max = world
            .world
            .get::<Vitals>(second)
            .expect("vitals")
            .health
            .max();
        world
            .world
            .get_mut::<Vitals>(second)
            .expect("vitals")
            .health = nw_sim_core::Health::at(max / 2, max);
        world.run_curse_gain(
            AfflictionGain {
                kind: lowercase_crc32(CURSE2),
                amount: CURSE_MAX,
            },
            world.server_ms,
        );
        assert!(holds(&world, second, WEARY));
        assert!(!holds(&world, first, WEARY));
    }

    /// Item 3: a held major curse's `OnPerform` ability fires on each ability: Blood Offering
    /// unless the player holds `Blunderbuss_MortarShotFired`, Exhaust always; a player outside a
    /// run with no curse effect gets nothing.
    #[test]
    fn the_major_curses_fire_their_effects_when_a_player_performs_an_ability() {
        let mut world = opened();
        let entity = arrive(&mut world, PLAYER);
        world.ability_performed(entity);
        assert!(!holds(&world, entity, BLOOD_OFFERING), "no curse held");
        hold(&mut world, entity, BLOOD_BUFF);
        hold(&mut world, entity, MORTAR_FIRED);
        world.ability_performed(entity);
        assert!(
            !holds(&world, entity, BLOOD_OFFERING),
            "barred by the mortar"
        );
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .status_effects
            .remove(lowercase_crc32(MORTAR_FIRED));
        world.ability_performed(entity);
        assert!(holds(&world, entity, BLOOD_OFFERING));
        hold(&mut world, entity, EXHAUST_BUFF);
        world.ability_performed(entity);
        assert!(holds(&world, entity, EXHAUST));
    }

    /// Player `number` arrives in the expedition of [`opened`] with its client still loading
    /// (a fresh login).
    fn arrive_loading(world: &mut SimWorld, number: u64) -> Entity {
        let mut admit = admit_at(number, 1.0, true);
        admit.progression.arena.stay = Some(stay());
        world.add_instance_member(Uuid::from_u128(INSTANCE), admit.character);
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        world.player_by_number(number).expect("player")
    }

    /// Retail Starstone 7.282 s and 11.852 s: a participant whose client loads is 2, then 3;
    /// Barnacles 285.941 s: at death's door 11.
    #[test]
    fn a_loading_player_is_2_then_3_and_at_deaths_door_11() {
        let mut world = opened();
        let entity = arrive_loading(&mut world, PLAYER);
        assert_eq!(statuses(&world), [ACTIVE_BIT]);
        world
            .world
            .get_mut::<Vitals>(entity)
            .expect("vitals")
            .spawned = true;
        world.tick_expedition_mode();
        assert_eq!(statuses(&world), [PLAYING_STATUS]);
        let now = world.server_ms;
        world
            .world
            .get_mut::<Vitals>(entity)
            .expect("vitals")
            .deaths_door_since_ms = Some(now);
        world.tick_expedition_mode();
        assert_eq!(statuses(&world), [PLAYING_STATUS | DEATHS_DOOR_BIT]);
        assert_eq!(statuses(&world), [11]);
    }

    /// Retail `M2-TEMPEST-HEART` 443.560 s: a mutated run's join carries the run's mutation
    /// (the lowercase ids' CRCs and the difficulty); Starstone 7.141 s: a normal run's the
    /// empty context.
    #[test]
    fn a_join_carries_the_runs_mutation_context() {
        let mut world = opened_mutated();
        let entity = arrive_mutated(&mut world, PLAYER, CATALOG_DIFFICULTY);
        let context = world.instance_mutation().cloned().expect("mutated");
        let joined = participant_states(&mut world, entity)
            .into_iter()
            .find(|state| state.active.is_some())
            .expect("the joined state");
        assert_eq!(
            joined.mutation_context,
            Some(MutationContextWire {
                elemental: lowercase_crc32(&context.set.elemental),
                promotion: lowercase_crc32(&context.set.promotion),
                curse: lowercase_crc32(&context.set.curse),
                difficulty: 3,
            })
        );
        let mut normal = opened();
        let entity = arrive(&mut normal, PLAYER);
        let joined = participant_states(&mut normal, entity)
            .into_iter()
            .find(|state| state.active.is_some())
            .expect("the joined state");
        assert_eq!(joined.mutation_context, Some(MutationContextWire::NONE));
    }

    /// Retail Starstone (runs 3 and 30): the run's end leaves the script state 24 with the
    /// tasks 1 to 24 done, listed as the first task, the root (`ConsecutiveTask`, progress 24,
    /// active), then 2 to 24; 1.02 s later task 25 ends (state 25).
    #[test]
    fn the_run_end_does_the_tasks_up_to_the_last_boss_then_the_victory_task() {
        let mut world = opened();
        arrive(&mut world, PLAYER);
        let script = expedition_script(STARSTONE).expect("Starstone");
        let id = |index: u8| {
            script
                .tasks
                .iter()
                .find(|(task, _)| *task == index)
                .map(|(_, key)| lowercase_crc32(key))
                .expect("task")
        };
        let now = world.server_ms;
        world.complete_expedition_run(now);
        let (state, tasks) = tasks_of(&world);
        assert_eq!(state, 24);
        assert_eq!(tasks.len(), 25);
        assert_eq!(tasks[0], (1, id(1), DONE_PROGRESS, TaskWireState::Complete));
        assert_eq!(tasks[1], (27, ROOT_TASK, 24, TaskWireState::Active));
        assert_eq!(
            tasks[24],
            (24, id(24), DONE_PROGRESS, TaskWireState::Complete)
        );
        world.server_ms += 1_019;
        world.tick_expedition_mode();
        assert_eq!(tasks_of(&world).0, 24, "not yet");
        world.server_ms += 1;
        world.tick_expedition_mode();
        let (state, tasks) = tasks_of(&world);
        assert_eq!(state, 25);
        assert_eq!(tasks[1], (27, ROOT_TASK, 25, TaskWireState::Active));
        assert_eq!(
            tasks[25],
            (25, id(25), DONE_PROGRESS, TaskWireState::Complete)
        );
        world.complete_expedition_run(now);
        assert_eq!(tasks_of(&world).0, 25, "one end");
    }

    /// The Starstone start area: `AreaMutatorStart`'s 3 x 20 x 20 box at (942, 577, 317).
    const START_AT: [f32; 3] = [942.0, 577.0, 317.0];
    /// The Starstone arrival place (retail run 3, 7.141 s).
    const SPAWN_AT: [f32; 3] = [966.2, 577.26, 317.0];

    /// A box of half size `half_extents` at `at`.
    fn box_at(at: [f32; 3], half_extents: [f32; 3]) -> Detector {
        let mut place = nw_world::collision::IDENTITY_AFFINE;
        for (row, value) in place.iter_mut().zip(at) {
            row[3] = value;
        }
        Detector {
            shape: nw_world::collision::Geometry::Box { half_extents },
            place,
        }
    }

    /// Gives the run of `world` the Starstone start area.
    fn with_start_area(world: &mut SimWorld) {
        world.expedition_mut().expect("expedition").start_area =
            Some(box_at(START_AT, [1.5, 10.0, 10.0]));
    }

    /// Retail Starstone runs 3, 30 and 43: a player in `AreaSealedChamber` ends task 1
    /// (82.914 s, the area 83.030 s); in `AreaObelisk` the tasks up to the ampitheater exit
    /// (Inferred: with the ones before it the sim does not see end) and, in a normal run, the
    /// five mutation tasks after it (state 12, 360.171 s); an area task that is done waits no
    /// more.
    #[test]
    fn a_player_in_a_task_area_ends_the_task_and_the_ones_before_it() {
        const CHAMBER_AT: [f32; 3] = [900.0, 600.0, 317.0];
        const OBELISK_AT: [f32; 3] = [800.0, 500.0, 330.0];
        const HALF: [f32; 3] = [4.0, 4.0, 4.0];
        let mut world = opened();
        let first = arrive(&mut world, PLAYER);
        world.expedition_mut().expect("expedition").task_areas = vec![
            (
                AreaTask {
                    done: 0,
                    area: "AreaSealedChamber",
                },
                box_at(CHAMBER_AT, HALF),
            ),
            (
                AreaTask {
                    done: 6,
                    area: "AreaObelisk",
                },
                box_at(OBELISK_AT, HALF),
            ),
        ];
        stand_at(&mut world, first, SPAWN_AT);
        world.tick_expedition_mode();
        assert_eq!(tasks_of(&world).0, 0);
        stand_at(&mut world, first, CHAMBER_AT);
        world.tick_expedition_mode();
        assert_eq!(tasks_of(&world).0, 1);
        stand_at(&mut world, first, OBELISK_AT);
        world.tick_expedition_mode();
        let (state, tasks) = tasks_of(&world);
        assert_eq!(state, 12, "task 7 and the five mutation tasks");
        assert_eq!(tasks[1], (27, ROOT_TASK, 12, TaskWireState::Active));
        stand_at(&mut world, first, CHAMBER_AT);
        world.tick_expedition_mode();
        assert_eq!(tasks_of(&world).0, 12, "a done area task waits no more");
    }

    /// Puts player `entity` at `at`.
    fn stand_at(world: &mut SimWorld, entity: Entity, [x, y, z]: [f32; 3]) {
        let limits = world.settings.limits;
        world.world.get_mut::<Body>(entity).expect("body").motion =
            super::super::Motion::new(Position { x, y, z }, NOW, &limits);
    }

    /// Starts the clock of `world`: its start area, `entity` in it, a tick.
    fn start_clock(world: &mut SimWorld, entity: Entity) {
        with_start_area(world);
        stand_at(world, entity, START_AT);
        world.tick_expedition_mode();
    }

    /// Retail Starstone run 3: the clock starts when the first player enters
    /// `AreaMutatorStart` (20.818 s), not at the arrivals (7.141 and 11.852 s); a run without a
    /// start area starts none.
    #[test]
    fn the_clock_starts_when_a_player_enters_the_start_area() {
        let mut world = opened();
        let first = arrive(&mut world, PLAYER);
        world.tick_expedition_mode();
        assert_eq!(value_of(&world, START_TIME), 0, "no start area");
        with_start_area(&mut world);
        stand_at(&mut world, first, SPAWN_AT);
        world.tick_expedition_mode();
        assert_eq!(value_of(&world, START_TIME), 0, "at the spawn");
        stand_at(&mut world, first, START_AT);
        world.tick_expedition_mode();
        assert_eq!(value_of(&world, START_TIME), world.unix_s());
    }

    /// Retail Starstone (run 3): the clock starts at the start area; a death costs 500 and
    /// shows the sign; the end 854 s after the start scores -500 + 5 x (2400 - 854) = 7230,
    /// times the multiplier 3 = 21690, rank 0.
    #[test]
    fn the_clock_starts_and_the_end_scores_the_time_under_the_time_to_beat() {
        let mut world = opened();
        let first = arrive(&mut world, PLAYER);
        arrive(&mut world, OTHER);
        start_clock(&mut world, first);
        let start_s = world.unix_s();
        assert_eq!(value_of(&world, START_TIME), start_s);
        set_dead(&mut world, first, true);
        world.tick_expedition_mode();
        assert_eq!(statuses(&world), [DEAD_STATUS, PLAYING_STATUS]);
        assert_eq!(value_of(&world, SCORE), 500);
        assert_eq!(value_of(&world, SCORE_NEGATIVE), 1);
        assert_eq!(value_of(&world, DEATHS), 1);
        assert_eq!(value_of(&world, TEAM_WIPES), 0, "one player stands");
        set_dead(&mut world, first, false);
        world.server_ms += 854 * MS_PER_S;
        let now = world.server_ms;
        world.complete_expedition_run(now);
        assert_eq!(value_of(&world, END_TIME), start_s + 854);
        assert_eq!(value_of(&world, SCORE), 7_230);
        assert_eq!(value_of(&world, SCORE_NEGATIVE), 0);
        assert_eq!(value_of(&world, FINAL_SCORE), 21_690);
        assert_eq!(value_of(&world, MUTATOR_RANK), 0);
        assert_eq!(
            (rank_of(26_235), rank_of(81_520)),
            (1, 2),
            "Depths, Fiendish run"
        );
    }

    /// Retail runs 15, 30, 37 and 40: a team wipe costs 500, counts, and the first one sets the
    /// wipe bonus and the multiplier (3 to 2) once; past 3 deaths the death bonus goes and the
    /// multiplier stays; past the time to beat the time bonus goes and the multiplier -1.
    #[test]
    fn wipes_deaths_and_the_time_to_beat_cost_their_bonuses() {
        let mut world = opened();
        let first = arrive(&mut world, PLAYER);
        let second = arrive(&mut world, OTHER);
        start_clock(&mut world, first);
        let wipe = |world: &mut SimWorld| {
            set_dead(world, first, true);
            set_dead(world, second, true);
            world.tick_expedition_mode();
            set_dead(world, first, false);
            set_dead(world, second, false);
            world.tick_expedition_mode();
        };
        wipe(&mut world);
        assert_eq!(value_of(&world, TEAM_WIPES), 1);
        assert_eq!(value_of(&world, WIPE_BONUS), BONUS_LOST);
        assert_eq!(value_of(&world, MULTIPLIER), 2);
        assert_eq!(value_of(&world, DEATHS), 2);
        assert_eq!(value_of(&world, SCORE), 1_500, "two deaths and a wipe");
        assert_eq!(value_of(&world, DEATH_BONUS), BONUS_MET);
        wipe(&mut world);
        assert_eq!(value_of(&world, TEAM_WIPES), 2);
        assert_eq!(value_of(&world, MULTIPLIER), 2, "the bonus goes once");
        assert_eq!(value_of(&world, DEATH_BONUS), BONUS_LOST, "4 deaths");
        world.server_ms += 2_401 * MS_PER_S;
        world.tick_expedition_mode();
        assert_eq!(value_of(&world, TIME_BONUS), BONUS_LOST);
        assert_eq!(value_of(&world, MULTIPLIER), 1);
    }

    /// Retail runs 16, 20 and 34: a mutated run's normal kill adds the script's points and
    /// counts `f963dc0c` up to its kills for bonus, the last sets `6974d92c` and the multiplier
    /// +1, later kills count with 0; a named kill adds 500 and counts `4f6a27d3` up to 12, the
    /// 12th sets `d15dc70a` and the multiplier +1; a normal run scores no kill (runs 3 to 15);
    /// no kill moves `gatherablesCollected`.
    #[test]
    fn a_mutated_run_scores_its_kills_up_to_their_bonus() {
        assert!(named_creature("DungeonBoss") && named_creature("dungeonminiboss"));
        assert!(!named_creature("Dungeon+") && !named_creature("Named_Solo+"));
        let mut normal = opened();
        arrive(&mut normal, PLAYER);
        normal.score_expedition_kill(false);
        normal.score_expedition_kill(true);
        assert_eq!(
            [NORMAL_KILLS, NAMED_ENEMIES_KILLED, SCORE].map(|key| value_of(&normal, key)),
            [0, 0, 0],
            "a normal run"
        );
        let mut world = opened_mutated();
        arrive_mutated(&mut world, PLAYER, CATALOG_DIFFICULTY);
        let script = expedition_script(CUTLASS_KEYS).expect("Barnacles");
        for _ in 1..script.measured.kills_for_bonus {
            world.score_expedition_kill(false);
        }
        assert_eq!(value_of(&world, KILL_BONUS), 0);
        world.score_expedition_kill(false);
        assert_eq!(
            value_of(&world, NORMAL_KILLS),
            script.measured.kills_for_bonus
        );
        assert_eq!(value_of(&world, KILL_BONUS), BONUS_MET);
        assert_eq!(value_of(&world, MULTIPLIER), FIRST_MULTIPLIER + 1);
        let kills = script.measured.kill_points * script.measured.kills_for_bonus;
        assert_eq!(value_of(&world, SCORE), kills);
        world.score_expedition_kill(false);
        assert_eq!(
            value_of(&world, NORMAL_KILLS),
            script.measured.kills_for_bonus + 1
        );
        assert_eq!(
            value_of(&world, SCORE),
            kills,
            "past the bonus a kill scores 0"
        );
        for _ in 0..NAMED_FOR_BONUS {
            world.score_expedition_kill(true);
        }
        assert_eq!(value_of(&world, NAMED_ENEMIES_KILLED), NAMED_FOR_BONUS);
        assert_eq!(value_of(&world, NAMED_BONUS), BONUS_MET);
        assert_eq!(value_of(&world, MULTIPLIER), FIRST_MULTIPLIER + 2);
        let named = NAMED_KILL_POINTS * NAMED_FOR_BONUS;
        world.score_expedition_kill(true);
        assert_eq!(value_of(&world, SCORE), kills + named, "the 13th scores 0");
        assert_eq!(value_of(&world, GATHERABLES), 0);
    }

    /// Retail run 45: the social service's offline (88.659 s) and the participant's status 1
    /// (88.685 s), its online (116.328 s) and 3 again (116.150 s): a player whose connection
    /// ends keeps its place without the bit 2, and has it again when its character comes back;
    /// an exit still takes a player out of the lists.
    #[test]
    fn an_offline_player_keeps_its_place_without_the_active_bit() {
        let mut world = opened();
        let mut admit = admit_at(PLAYER, 1.0, false);
        admit.progression.arena.stay = Some(stay());
        world.add_instance_member(Uuid::from_u128(INSTANCE), admit.character);
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        arrive(&mut world, OTHER);
        world.tick_expedition_mode();
        assert_eq!(statuses(&world), [PLAYING_STATUS, PLAYING_STATUS]);
        world.leave(&admit.connection).expect("left");
        world.tick_expedition_mode();
        assert_eq!(statuses(&world), [LOADED_BIT, PLAYING_STATUS]);
        world.add_instance_member(Uuid::from_u128(INSTANCE), admit.character);
        world.admit(&admit, NOW, SERVER_TIME).expect("back");
        world.tick_expedition_mode();
        assert_eq!(statuses(&world), [PLAYING_STATUS, PLAYING_STATUS]);
        let other = world.player_by_number(OTHER).expect("other");
        world.leave_expedition_mode(other);
        assert_eq!(
            statuses(&world),
            [PLAYING_STATUS],
            "an exit still leaves the lists"
        );
    }

    /// Retail `gatherablesCollected`: each resource node gathered counts and adds the script's
    /// points (Barnacles 350, run 13), with no cap; Starstone counts none (runs 3 and 30).
    #[test]
    fn a_gathered_node_counts_and_scores_the_scripts_points() {
        let mut normal = opened();
        arrive(&mut normal, PLAYER);
        normal.expedition_node_gathered();
        assert_eq!(
            [GATHERABLES, SCORE].map(|key| value_of(&normal, key)),
            [0, 0],
            "Starstone"
        );
        let mut world = opened_mutated();
        arrive_mutated(&mut world, PLAYER, CATALOG_DIFFICULTY);
        let points = expedition_script(CUTLASS_KEYS)
            .expect("Barnacles")
            .measured
            .gatherable_points;
        const NODES: u64 = 11;
        for _ in 0..NODES {
            world.expedition_node_gathered();
        }
        assert_eq!(value_of(&world, GATHERABLES), NODES);
        assert_eq!(value_of(&world, SCORE), points * NODES, "no cap at 10");
        assert_eq!(value_of(&world, MULTIPLIER), FIRST_MULTIPLIER, "no bonus");
    }

    /// The opened expedition of game mode `game_mode` (its CRC, one teleport) with one player.
    fn opened_expedition(game_mode: &str) -> SimWorld {
        let mut mode = crate::world::instances::tests::mode(
            game_mode,
            "NW_Dungeon_Test",
            InstanceKind::Expedition,
        );
        mode.crc = lowercase_crc32(game_mode);
        let content = PlayerContent {
            instances: InstanceCatalog::build([mode.clone()]),
            ..content()
        };
        let mut world = opened_with(mode, content);
        arrive_in(
            &mut world,
            PLAYER,
            InstanceStay {
                game_mode: game_mode.to_owned(),
                ..stay()
            },
        );
        world
    }

    /// Retail Starstone (runs 3, 30, 43): the ancient shrine encounter's success ends task 17
    /// with the ones before it, the azoth shrine's use task 20; an event of a task already done
    /// or of no tie changes nothing.
    #[test]
    fn an_encounter_end_or_an_object_use_ends_its_task_and_the_ones_before() {
        let mut world = opened();
        arrive(&mut world, PLAYER);
        world.end_event_tasks(|event| {
            event == TaskEvent::EncounterSucceeded("dg_enc_everfall_00_ancientshrine")
        });
        assert_eq!(tasks_of(&world).0, 17);
        world.end_event_tasks(|event| event == TaskEvent::ObjectUsed("shattered_monolith"));
        assert_eq!(tasks_of(&world).0, 17, "a done task's event");
        world.end_event_tasks(|event| event == TaskEvent::ObjectUsed("an_unknown_object"));
        assert_eq!(tasks_of(&world).0, 17);
        world.end_event_tasks(|event| {
            event == TaskEvent::ObjectUsed("dungeon_everfall_00_azoth_shrine")
        });
        assert_eq!(tasks_of(&world).0, 20);
    }

    /// Live 2026-11-24 04:43:54Z: a group's end chest went `Depleted` for the other players
    /// after the first open. An expedition's loot container is each player's own (Inferred);
    /// another gatherable, and a container outside an expedition, are not.
    #[test]
    fn an_expedition_s_loot_container_is_each_player_s_own() {
        let chest = nw_content::gathering::Gatherable {
            id: "LootLargeT3".to_owned(),
            gather_ms: 5_000,
            respawn_ms: (0, 0),
            loot_table: Some("Empty".to_owned()),
            loot_container: true,
            tradeskill: None,
            tool_required: false,
            gathering_type: None,
            game_event: None,
            action: None,
            fragment: None,
        };
        let node = nw_content::gathering::Gatherable {
            loot_container: false,
            ..chest.clone()
        };
        let world = opened();
        assert!(world.run_container(&chest));
        assert!(!world.run_container(&node));
        let open = crate::world::tests::world_with_spawns(Vec::new());
        assert!(!open.run_container(&chest), "the open world");
    }

    /// Retail Starstone (runs 3 and 30): the regent's encounter success ends task 24, the last
    /// boss task, and the run ends then, with encounters of the level script still open; the
    /// run's end is once.
    #[test]
    fn the_last_boss_task_ends_the_run() {
        const REGENT: TaskEvent =
            TaskEvent::EncounterSucceeded("dg_enc_everfall_00_ancientheavyboss");
        let mut world = opened();
        arrive(&mut world, PLAYER);
        world.end_event_tasks(|event| {
            event == TaskEvent::EncounterSucceeded("dg_enc_everfall_00_ancientshrine")
        });
        assert!(!world.expedition_reached_end(), "an earlier task");
        world.end_event_tasks(|event| event == REGENT);
        assert_eq!(tasks_of(&world).0, 24);
        assert!(world.expedition_reached_end());
        let now = world.server_ms;
        world.complete_expedition_run(now);
        assert!(!world.expedition_reached_end(), "the run ended");
    }

    /// Retail Glacial Tarn (runs 19 and 40): the first locked azoth seal switch ends task 4,
    /// the second task 9; one use ends one of them. Retail Savage Divide (runs 18 and 36): the
    /// `hub2return` start ends tasks 19 and 20 at once.
    #[test]
    fn one_event_ends_the_next_tie_and_a_tie_right_after_it() {
        const SWITCH: TaskEvent = TaskEvent::ObjectUsed("interactobject_switch_azothseal_locked");
        let mut glacial = opened_expedition("DungeonGreatCleave00");
        glacial.end_event_tasks(|event| event == SWITCH);
        assert_eq!(tasks_of(&glacial).0, 4);
        glacial.end_event_tasks(|event| event == SWITCH);
        assert_eq!(tasks_of(&glacial).0, 9);
        let mut savage = opened_expedition("DungeonFirstLight01");
        savage.advance_expedition_tasks(18);
        savage.end_event_tasks(|event| {
            event == TaskEvent::EncounterStarted("dg_enc_firstlight_01_hub2return")
        });
        assert_eq!(tasks_of(&savage).0, 20);
    }

    /// Retail Starstone (runs 3, 30, 43): a player's gather of the azoth shrine (a start object
    /// of its slice) ends task 20; a gather of an object that is neither a start object nor a
    /// gate changes nothing.
    #[test]
    fn a_used_objects_slice_ends_its_task() {
        const SHRINE: &str =
            "slices/dungeon/everfall/dungeon_everfall_00_azoth_shrine.dynamicslice";
        /// A gate's slot key in no gate list.
        const NO_GATE: u64 = 1;
        let mut world = opened();
        arrive(&mut world, PLAYER);
        world.advance_expedition_tasks(19);
        let table = nw_content::town_props::TownProps::parse(&format!(
            r#"{{"props": [{{"asset": "11223344556677889900aabbccddeeff", "slice": "{SHRINE}",
            "members": ["030c010104"]}}]}}"#
        ))
        .expect("table");
        world.encounter_objects = EncounterObjects::build(&table);
        world.expedition_object_used(NO_GATE);
        assert_eq!(tasks_of(&world).0, 19);
        let shrine = world
            .encounter_objects
            .spawn(SHRINE, [0.0; 3], 0.0)
            .expect("start object");
        world.expedition_object_used(shrine);
        assert_eq!(tasks_of(&world).0, 20);
    }

    /// A minimal script host: nothing spawns, every mob is gone.
    struct NoHost;

    impl crate::world::dungeon_script::ScriptHost for NoHost {
        fn spawn(
            &mut self,
            _mob: &nw_world::dungeon_scripts::TargetMob,
            _at: [f32; 3],
            _waypoints: Option<&nw_world::records::PatrolPath>,
        ) -> Option<u64> {
            None
        }
        fn spawn_object(
            &mut self,
            _slice: (&str, Option<[u8; nw_world::slice_data::GUID_LEN]>),
            _at: [f32; 3],
            _yaw_deg: f32,
        ) -> Option<u64> {
            None
        }
        fn remove(&mut self, _entity: u64) {}
        fn afflict(
            &mut self,
            _sphere: ([f32; 3], f32),
            _effects: &[String],
            _source: u64,
            _skip: &[u64],
        ) -> Vec<u64> {
            Vec::new()
        }
        fn end_effects(&mut self, _players: &[u64], _effects: &[String], _source: u64) {}
        fn health(&self, _entity: u64) -> Option<u32> {
            None
        }
        fn boss_phase(&self, _entity: u64) -> Option<u32> {
            None
        }
        fn pick(&mut self, _below: u32) -> u32 {
            0
        }
    }

    /// The instance script's encounter `dg_enc_everfall_00_ancientshrine` succeeds in its first
    /// step (one stage without objectives): the managers after the step end task 17.
    #[test]
    fn the_instance_scripts_encounter_success_ends_its_task() {
        use nw_world::dungeon_scripts::{Encounter, LevelScript, Stage};
        let mut world = opened();
        arrive(&mut world, PLAYER);
        let script = LevelScript {
            encounters: vec![Encounter {
                name: "Shrine".to_owned(),
                slice: "slices/dungeon/everfall/dg_enc_everfall_00_ancientshrine.dynamicslice"
                    .to_owned(),
                auto_activate: true,
                top_stages: vec![0],
                stages: vec![Stage::default()],
                ..Encounter::default()
            }],
            ..LevelScript::default()
        };
        let mut run = DungeonRun::new(Uuid::from_u128(INSTANCE), script);
        world.expedition_encounter_events(&run);
        assert_eq!(tasks_of(&world).0, 0, "not started");
        let now = world.server_ms;
        run.tick(
            &mut NoHost,
            &crate::world::dungeon_script::ScriptView::default(),
            &[],
            now,
        );
        world.expedition_encounter_events(&run);
        assert_eq!(tasks_of(&world).0, 17);
    }

    /// Retail Amrine (runs 2, 29 and 38): the boss encounter's stage 3 (`Phase 0 Wait`)
    /// succeeds while the encounter still runs, and that ends task 12; the boss stage that
    /// waits on goes on.
    #[test]
    fn a_stage_success_ends_its_task() {
        use nw_world::dungeon_scripts::{
            Encounter, LevelScript, ObjectiveSpec, Stage, StageObjective,
        };
        const AMRINE: &str = "DungeonAmrine";
        /// An encounter event no mob of the test sends.
        const NO_EVENT: &str = "an_event_no_tree_sends";
        let mut mode = crate::world::instances::tests::mode(
            AMRINE,
            "NW_Dungeon_Windsward_00",
            InstanceKind::Expedition,
        );
        mode.crc = lowercase_crc32(AMRINE);
        let content = PlayerContent {
            instances: InstanceCatalog::build([mode.clone()]),
            ..content()
        };
        let mut world = opened_with(mode, content);
        arrive_in(
            &mut world,
            PLAYER,
            InstanceStay {
                game_mode: AMRINE.to_owned(),
                ..stay()
            },
        );
        world.advance_expedition_tasks(11);
        let boss_fight = Stage {
            objectives: vec![StageObjective {
                time_limit_s: 0,
                succeed_on_timeout: false,
                failure: false,
                kind: ObjectiveSpec::EncounterEvent {
                    event: NO_EVENT.to_owned(),
                },
            }],
            ..Stage::default()
        };
        let script = LevelScript {
            encounters: vec![Encounter {
                name: "EncounterBoss".to_owned(),
                slice:
                    "slices/dungeon_eventmanager/encounters/dg_enc_windsward_00_boss.dynamicslice"
                        .to_owned(),
                auto_activate: true,
                top_stages: vec![3, 0],
                stages: vec![
                    boss_fight,
                    Stage::default(),
                    Stage::default(),
                    Stage::default(),
                ],
                ..Encounter::default()
            }],
            ..LevelScript::default()
        };
        let mut run = DungeonRun::new(Uuid::from_u128(INSTANCE), script);
        world.expedition_encounter_events(&run);
        assert_eq!(tasks_of(&world).0, 11, "not started");
        let now = world.server_ms;
        run.tick(
            &mut NoHost,
            &crate::world::dungeon_script::ScriptView::default(),
            &[],
            now,
        );
        assert_eq!(
            run.client_status(0).map(|(manager, _)| manager),
            Some(STATUS_IN_PROGRESS),
            "the boss fight goes on"
        );
        world.expedition_encounter_events(&run);
        assert_eq!(tasks_of(&world).0, 12);
        world.expedition_encounter_events(&run);
        assert_eq!(tasks_of(&world).0, 12, "a stage ends its task once");
    }

    /// Retail Amrine (4 runs): its script keeps no score, so no value changes; its end leaves
    /// the script state 13 with no task after it.
    #[test]
    fn amrine_keeps_no_score() {
        const AMRINE: &str = "DungeonAmrine";
        let mut mode = crate::world::instances::tests::mode(
            AMRINE,
            "NW_Dungeon_Windsward_00",
            InstanceKind::Expedition,
        );
        mode.crc = lowercase_crc32(AMRINE);
        let content = PlayerContent {
            instances: InstanceCatalog::build([mode.clone()]),
            ..content()
        };
        let mut world = opened_with(mode, content);
        arrive_in(
            &mut world,
            PLAYER,
            InstanceStay {
                game_mode: AMRINE.to_owned(),
                ..stay()
            },
        );
        world.tick_expedition_mode();
        assert_eq!(value_of(&world, START_TIME), 0);
        let now = world.server_ms;
        world.complete_expedition_run(now);
        assert_eq!(value_of(&world, END_TIME), 0);
        assert_eq!(tasks_of(&world).0, 13);
        world.server_ms += 60 * MS_PER_S;
        world.tick_expedition_mode();
        assert_eq!(tasks_of(&world).0, 13, "no task after the end");
    }

    /// Client `FUN_1461f2370` and `FUN_1461f2170`: a full Desiccated meter marks the living
    /// player with the lowest health share and weakens every player (the major curse); when the
    /// fall ends the marked player gets the cast effect, loses its mark, and the chain hits the
    /// nearest other target within its radius.
    #[test]
    fn a_marked_player_explodes_when_the_fall_ends() {
        let mut world = opened_mutated();
        let first = arrive_mutated(&mut world, PLAYER, CATALOG_DIFFICULTY);
        arrive_mutated(&mut world, OTHER, CATALOG_DIFFICULTY);
        if let Some(expedition) = world.expedition_mut() {
            expedition.curse = None;
        }
        world.start_run_curse(CurseMeter {
            fill: Some(CurseFill::MarkLowestHealth {
                mark: WEARY.to_owned(),
                weaken: Some(EXHAUST.to_owned()),
                explosion: Some(CurseExplosion {
                    cast: BLOOD_OFFERING.to_owned(),
                    effects: vec![MORTAR_FIRED.to_owned()],
                    radius_m: 4.0,
                    jumps: 4,
                    delay_ms: 250,
                }),
            }),
            rise_needs_combat: false,
            rise_escalates: false,
            ..fiendish()
        });
        let max = world
            .world
            .get::<Vitals>(first)
            .expect("vitals")
            .health
            .max();
        world.world.get_mut::<Vitals>(first).expect("vitals").health =
            nw_sim_core::Health::at(max / 2, max);
        world.run_curse_gain(
            AfflictionGain {
                kind: lowercase_crc32(CURSE2),
                amount: CURSE_MAX,
            },
            world.server_ms,
        );
        assert!(holds(&world, first, WEARY), "the lowest health share");
        let second = world.player_by_number(OTHER).expect("player");
        assert!(holds(&world, first, EXHAUST) && holds(&world, second, EXHAUST));
        world.take_mutation_effects();
        world.server_ms += 8_000;
        world.tick_expedition_mode();
        assert!(!holds(&world, first, WEARY), "the mark goes");
        assert!(holds(&world, first, BLOOD_OFFERING), "the cast effect");
        let hits: Vec<(u64, String)> = world
            .take_mutation_effects()
            .into_iter()
            .map(|(number, effect)| (number, effect.status_id))
            .collect();
        assert_eq!(hits, [(OTHER, MORTAR_FIRED.to_owned())]);
        world.server_ms += 250;
        world.tick_expedition_mode();
        assert!(world.take_mutation_effects().is_empty(), "no target left");
    }

    /// A level script of one boss encounter of slice name `stem` that succeeds in its first
    /// step (one stage without objectives).
    fn one_boss(stem: &str) -> nw_world::dungeon_scripts::LevelScript {
        use nw_world::dungeon_scripts::{Encounter, LevelScript, Stage};
        LevelScript {
            encounters: vec![Encounter {
                name: "EncounterBoss".to_owned(),
                slice: format!("slices/encounters/{stem}.dynamicslice"),
                auto_activate: true,
                top_stages: vec![0],
                stages: vec![Stage::default()],
                ..Encounter::default()
            }],
            ..LevelScript::default()
        }
    }

    /// One script step of `run` in `world`, then its encounter events.
    fn step(world: &mut SimWorld, run: &mut DungeonRun) {
        let now = world.server_ms;
        run.tick(
            &mut NoHost,
            &crate::world::dungeon_script::ScriptView::default(),
            &[],
            now,
        );
        world.expedition_encounter_events(run);
    }

    /// The flags byte that holds `IsInBossFight` of each participant state of `entity`.
    fn boss_fight_bytes(world: &mut SimWorld, entity: Entity) -> Vec<u8> {
        participant_states(world, entity)
            .iter()
            .filter_map(|state| state.flags)
            .map(|flags| flags[BOSS_FIGHT_BYTE])
            .collect()
    }

    /// Retail To Face the End (381.494 s, both quest runs): the player's entry into `AreaBoss`
    /// ends the first task; the objective is the trial's, root 5 and task 1 the first key.
    #[test]
    fn a_trial_area_tie_ends_its_task() {
        const BOSS_AT: [f32; 3] = [900.0, 600.0, 317.0];
        const HALF: [f32; 3] = [4.0, 4.0, 4.0];
        let mut world = opened_trial("QuestDracula", InstanceKind::SoloTrial);
        let player = arrive(&mut world, PLAYER);
        let trial = trial_script("QuestDracula").expect("Dracula");
        world.expedition_mut().expect("expedition").task_areas =
            vec![(trial.objective.area_tasks[0], box_at(BOSS_AT, HALF))];
        world.tick_expedition_mode();
        assert_eq!(tasks_of(&world).0, 0);
        stand_at(&mut world, player, BOSS_AT);
        world.tick_expedition_mode();
        let (state, tasks) = tasks_of(&world);
        assert_eq!(state, 1);
        let first = lowercase_crc32(trial.objective.tasks[0].1);
        assert_eq!(
            tasks,
            [
                (1, first, DONE_PROGRESS, TaskWireState::Complete),
                (5, ROOT_TASK, 1, TaskWireState::Active),
            ]
        );
    }

    /// Retail Lost Legacy (309.432 s, the main story run): the boss's success ends the tasks up
    /// to the boss's own (4 of 7); the crown's gather then ends the crown task (340.630 s).
    #[test]
    fn a_main_story_trial_boss_ends_the_tasks_to_its_own() {
        const CROWN_EVENT: &str = "MB_MSQ2_DefeatGawain_Crown_interact";
        let mut world = opened_trial("QuestGawain", InstanceKind::SoloTrial);
        arrive(&mut world, PLAYER);
        let script = one_boss("ai_mb_sirgawain_encounter_nointro");
        let mut run = DungeonRun::of_trial(Uuid::from_u128(INSTANCE), script, false);
        world.expedition_encounter_events(&run);
        assert_eq!(tasks_of(&world).0, 0, "not started");
        step(&mut world, &mut run);
        assert_eq!(tasks_of(&world).0, 4);
        world.expedition_gathered_event(CROWN_EVENT);
        assert_eq!(tasks_of(&world).0, 5);
    }

    /// Retail Beyond the Gates (154.166 s, a daily run): the boss's daily twin's success ends
    /// every task but the exit; Lost Legacy's daily twin ends 6 of 7.
    #[test]
    fn a_daily_trial_boss_ends_every_task_but_the_exit() {
        let mut world = opened_trial("QuestGawain", InstanceKind::SoloTrial);
        arrive(&mut world, PLAYER);
        let script = one_boss("ai_mb_sirgawain_encounter_nointro_daily");
        let mut run = DungeonRun::of_trial(Uuid::from_u128(INSTANCE), script, true);
        step(&mut world, &mut run);
        assert_eq!(tasks_of(&world).0, 6);
    }

    /// A boss fight step: its encounters' mobs fight (`fighting`), one was `reset`, one `won`.
    fn fight_step(fighting: bool, reset: bool, won: bool) -> BossFightStep {
        BossFightStep {
            fighting,
            reset,
            won,
        }
    }

    /// Retail Eternal Frost (19.176 s, with the player's combat start; 115.225 s, 0.034 s after
    /// the boss's success): the boss's fight sets `IsInBossFight` once, and the success of a
    /// daily run clears it; the daily boss's success itself goes through the script step.
    #[test]
    fn the_boss_fight_sets_the_flag_and_a_daily_success_ends_it() {
        let mut world = opened_trial("TrialSeason04Q06", InstanceKind::SoloTrial);
        let player = arrive(&mut world, PLAYER);
        participant_states(&mut world, player);
        world.step_boss_fight(fight_step(false, false, false), true);
        assert!(
            boss_fight_bytes(&mut world, player).is_empty(),
            "no fight yet"
        );
        world.step_boss_fight(fight_step(true, false, false), true);
        world.step_boss_fight(fight_step(true, false, false), true);
        assert_eq!(boss_fight_bytes(&mut world, player), [IS_IN_BOSS_FIGHT]);
        let script = one_boss("enc_quest_season_04_mordred_daily");
        let mut run = DungeonRun::of_trial(Uuid::from_u128(INSTANCE), script, true);
        step(&mut world, &mut run);
        assert_eq!(boss_fight_bytes(&mut world, player), [0]);
        assert_eq!(tasks_of(&world).0, 2, "every task but the exit");
    }

    /// Retail Garden of the Gorgon (432.503 s) and To Face the End (522.003 s): a main story
    /// run keeps `IsInBossFight` after the boss's success; Break Some Eggs (69.240 s, four
    /// more): a reset of the boss encounter clears it, and the next fight sets it again.
    #[test]
    fn a_main_story_success_keeps_the_boss_fight_and_a_reset_ends_it() {
        let mut world = opened_trial("TrialSeason04Q06", InstanceKind::SoloTrial);
        let player = arrive(&mut world, PLAYER);
        participant_states(&mut world, player);
        world.step_boss_fight(fight_step(true, false, false), false);
        assert_eq!(boss_fight_bytes(&mut world, player), [IS_IN_BOSS_FIGHT]);
        world.step_boss_fight(fight_step(false, true, false), false);
        assert_eq!(boss_fight_bytes(&mut world, player), [0], "the reset");
        world.step_boss_fight(fight_step(true, false, false), false);
        assert_eq!(boss_fight_bytes(&mut world, player), [IS_IN_BOSS_FIGHT]);
        world.step_boss_fight(fight_step(false, false, true), false);
        assert!(boss_fight_bytes(&mut world, player).is_empty(), "kept");
        world.leave_expedition_mode(player);
        assert_eq!(boss_fight_bytes(&mut world, player), [0], "the exit");
    }

    /// Retail Gorgon raid: a chapter boss's fight sets `IsInBossFight` (308.862 s), the end of
    /// its fight clears it (752.610 s, set again 754.078 s) and so does its success (490.170 s,
    /// a run that is no daily one).
    #[test]
    fn a_raid_chapter_boss_fight_ends_with_its_fight() {
        let mut world = opened_trial("RaidCutlassKeys00", InstanceKind::RaidTrial);
        let player = arrive(&mut world, PLAYER);
        participant_states(&mut world, player);
        world.step_boss_fight(fight_step(true, false, false), false);
        world.step_boss_fight(fight_step(false, false, false), false);
        world.step_boss_fight(fight_step(true, false, false), false);
        world.step_boss_fight(fight_step(false, false, true), false);
        assert_eq!(
            boss_fight_bytes(&mut world, player),
            [IS_IN_BOSS_FIGHT, 0, IS_IN_BOSS_FIGHT, 0]
        );
    }

    /// Retail Lost Legacy (one run, with combat): its boss's fight sets no flag.
    #[test]
    fn a_trial_without_the_boss_fight_flag_sets_none() {
        let mut world = opened_trial("QuestGawain", InstanceKind::SoloTrial);
        let player = arrive(&mut world, PLAYER);
        participant_states(&mut world, player);
        world.step_boss_fight(fight_step(true, false, false), true);
        assert!(boss_fight_bytes(&mut world, player).is_empty());
    }

    /// Retail: a cutscene in `QuestDracula` gives no shield (14 starts), one in `QuestGawain`
    /// does (151.218 s); an expedition's does (`DungeonEbonscale00`).
    #[test]
    fn a_dracula_cutscene_gives_no_shield_and_a_lost_legacy_one_does() {
        for (id, kind, shields) in [
            ("QuestDracula", InstanceKind::SoloTrial, false),
            ("QuestGawain", InstanceKind::SoloTrial, true),
            ("DungeonEbonscale00", InstanceKind::Expedition, true),
        ] {
            let world = opened_trial(id, kind);
            assert_eq!(world.mode_shields_cutscenes(), shields, "{id}");
        }
    }
}
