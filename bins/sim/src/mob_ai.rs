// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mob AI from the game's own data (behavior-tree study 2026-09-18, sections 3 and 5): each mob
//! of a creature slice whose tree Server.pak has runs that tree (`nw_ai::Brain`), with the slice's
//! config values, vision, navigation configs and CAGE grid from the AI data file
//! (`mobs/ai-data.bin`, `content-tool ai-data`). This module holds the shared data, the design
//! files' overrides of a spawn, and one mob's mind: what it perceives, what the engine keys of
//! its tree read, and how its tree's commands move and animate it.
//!
//! Marks: **Observed** (read in the data or the capture), **Inferred** (follows from them, not
//! seen run), **Unknown** (not found).
//!
//! What the engine keys are (the writers in the client are Unknown, study section 3.1):
//! - `Has_Target`, `Target_Pos`: the mob's target (see [`TreeMind::perceive`]).
//! - `Target_Dist`: horizontal metres (Inferred: the boar's 3 m and 7 m bands fit the retail
//!   attack starts at 1.69 to 5.30 m; `content-tool` `ai_replay`).
//! - `Target_Angle`: signed degrees from the facing to the target, positive on the mob's left
//!   (the trace rule; Inferred from the Turn sub-tree's `< -30 Or > 30`).
//! - `Target_Visible`: the target is within the combat vision distance (Inferred: the retail
//!   boar turned to a player at 77 to 107 degrees, so its combat cone of 180 degrees to each
//!   side does not hide the target in a fight; trace finding a). It does not end the chase
//!   (see [`MindState::perceive`]).
//! - `Target_Reachable`, `Target_Directly_Reachable`: the straight line to the target stands on
//!   floor within the slice's `m_maxSlope` (Inferred: the server has no navigation mesh, see
//!   [`floor_line`]).
//! - `Time_Since_Target_Reachable`: seconds since the target was last reachable, or since the
//!   mob took it (Inferred from the name and `TargetUnreachableResetTime` 5 s: a mob gets that
//!   long to reach a new target before `UnreachableTargetLeash` sends it home). It stands still
//!   while no search gave an answer ([`MindState::unreached_ms`]).
//! - `Target_Score`: [`HELD_TARGET_SCORE`] while it has a target.
//! - `Target_Vitals_State`: 4 alive, 1 at death's door, 3 dead (game data: the trees name their tests
//!   "HasAliveTarget" 4, "HasDownedTarget" 1 and "HasDeadOrDownedTarget" 1 or 3). `Vitals_State`:
//!   always 4.
//! - `Health_Percent`: 0 to 100 (Observed: the trees compare it with 5 to 100, and 33.33 and
//!   66.67 for thirds).
//! - `Spawn_Pos`, `Last_Damage_Pos`, `Full_Body_Reaction`, `Waypoint_Pos`, `Waypoint_Duration`.
//! - `Passive`: the slice's `Is_Passive` (Inferred: the boar's `IsPassive?` branch reads
//!   `Passive`, its slice sets `Is_Passive`).
//! - `Orientation_Delta`: the turn from the mob's facing to the target's, in degrees (0: both face
//!   the same way).
//! - `Minion_Count`: the living mobs that its own tree called.
//! - Every other engine key is not set: its value is Unknown, and the trees then read their
//!   fallback or the slice config (for example `Leash_Time_Limit`: the cvar values are Unknown,
//!   so the leash takes the branch without a time limit).

mod action_targets;
mod aimed_shot;
mod beams;
mod called_beetle;
mod walk_start;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use nw_content::player_attacks::ShapePath;

use nw_ai::brain::{
    Brain, Command, Destination, MAX_PLANS_PER_TICK, MotionOutcome, Runtime, Slot, World,
};
use nw_ai::data::{
    AiData, AmmoPlace, Archetype, BEAM_BONE_CLIP, BEAM_NAME, BroughtPlace, BroughtThings,
    CageAction, EffectRemoval, FragmentLength, FragmentVariant, Hearing, HitFacts, MobCage,
    NAMED_CLIP, NAMED_CLIP_NAME, NO_FACING_RAD, NavConfig, OutOfReach, ProcWindow,
    SPAWN_SLICE_AREA, SPAWN_SLICE_BREAKS, SPAWN_SLICE_CLIP, SPAWN_SLICE_CONDITION,
    SPAWN_SLICE_COUNT, SPAWN_SLICE_ENDS, SPAWN_SLICE_ON_CLIENTS, SPAWN_SLICE_PARAM,
    SPAWN_SLICE_PLACE, SPAWN_SLICE_TARGET, SliceTriggerRef, markers_of,
};
use nw_ai::keys::{EngineKey, PLACE_TASK_KEY, PLAYING_TASK_STATE};
use nw_ai::node::{
    EntityQueryParams, NodeId, NodeKind, PositionType, SelectPositionParams, TagOperation,
};
use nw_ai::rng::Rng48;
use nw_ai::value::{Blackboard, Condition as FactTest, KeyId, NameId, Param, Value};
use nw_content::combat::{MobGuard, PLAIN_SCALE, StealthSenses};
use nw_content::container::ContainerError;
use nw_content::layout::ContentLayout;
use nw_content::mob_prefabs::ASSET_ID_LEN;
use nw_content::passive_abilities::runs_on_mob_events;
use nw_content::status_effects::Control;
use nw_content::tree_things::comes_as_a_thing;
use nw_formats::mannequin::{DeathActivity, PARAM_LIST_SEPARATOR, pak_path};
use nw_sim_core::character::{CapsuleShape, PLAYER_RADIUS_M};
use nw_sim_core::movement::FLOOR_RAY_ABOVE_M;
use nw_sim_core::steering::StrafeFacing;
use nw_sim_core::walk_map::{KindBody, MOB_BODY, OffMap, RING_STEP_M, SizedGround};
use nw_sim_core::way_search::{
    FLOOR_STEP_M, GOAL_HEIGHT_M, GOAL_REACH_M, Leg, MAX_STEP_DOWN_M, MOB_SEARCH, PATH_GOAL_SLACK_M,
    PathAnswer, PathPlan, PathPool, SEARCH_RADIUS_M, SearchEnd, WAYPOINT_REACHED_M, floor_line,
    height_after_move, stand_after_move, walled, way_and_end,
};
use nw_sim_core::{Ground, Mover, Position, Seen, Steering, Threat, yaw_gap, yaw_toward};
use nw_world::WorldFile;
use nw_world::collision_index::{Bounds, FLOOR_SEARCH_ABOVE_M};
use nw_world::records::{AiBehaviour, AiProfile, PathMode, PatrolPath};
use serde::Deserialize;

use self::action_targets::{ActedOn, Aim, NodePick, picking_node};
use self::beams::BeamBones;
pub use self::beams::{BeamAim, BeamOrder};
use self::walk_start::{WalkStart, WalkStep};
use crate::mob_homing::{self, Body, HOMING_CLIP, HomingClip, HomingRun, PARAM_TRUE, RootRun};
use crate::mob_leap::{LeapCurve, LeapRun};
use crate::mobs::{
    CreatureBody, DEFAULT_MOB_BODY, DEFAULT_MOB_CAPSULE, WornBody, body_centre, to_world,
    turned_off,
};
use nw_sim_core::among::{first_touch_m, nearest_on_line, segments_apart_m};

/// how many a spawn clip with no `SpawnCount` brings
const ONE_SPAWN: usize = 1;
/// a clip that starts this near to the end of another starts where that one ends, s
const SAME_CLIP_S: f32 = 0.01;

/// A mob that sees notices a player this near at any bearing: the perception profile's
/// `m_radiusOfImmediateVicinity` (Inferred value, mobs note 2026-10-31: three beach sailors
/// alerted 0.3 to 0.65 s after the player stood 3.2 to 3.8 m away beside or behind them, two of
/// them at -113 and -115 deg, out of their cone of 90 deg to each side; the client default is
/// 2.5 m and the server profile is Unknown).
pub(crate) const IMMEDIATE_VICINITY_M: f32 = 3.8;
/// A player this fast makes the noise of one that moves, m/s. Observed (retail, passes outside
/// the sight cone of a mob, up to 3.5 m from it): one at 0.5 to 3 m/s woke it 93 times of 95, as
/// one at a run did.
const HEARD_SPEED_MPS: f32 = 0.5;
/// where a clip brings a slice to
#[derive(Debug, Clone, Copy, PartialEq)]
enum ComesTo {
    /// a place in the slice of the creature
    Place(BroughtPlace),
    /// where its target stands as it comes (`target_pos`, both roots of the mammoth)
    Target,
}

/// the place of the creature in itself
const AT_ITSELF: ComesTo = ComesTo::Place(BroughtPlace {
    at: [0.0; 3],
    yaw_rad: 0.0,
});

/// A player this fast makes the noise of a sprint, m/s. Inferred: the middle between the run of
/// `playeractions_nav.actionlist` (4.0) and the sprint of `playeractions_sprint.actionlist` (5.5).
const SPRINT_NOISE_MPS: f32 = 4.75;
/// The least time between two looks at how far a player moved, ms (our engineering limit: a
/// speed over a shorter time is a single input step).
const HEARING_SAMPLE_MS: u64 = 500;
/// A target this near is reachable whatever the floor check between the two says: the mob
/// stands at it. Live 2026-11-22 (sim 15:33:03-15:33:10): the encounter dryad of `1434_0103`
/// fought the bot 0.28 to 1.76 m away while its floor check said unreachable, and
/// `UnreachableTargetLeash` (`Time_Since_Target_Reachable` > 6) took it home 6.7 s after its
/// last reachable answer; the player rule (memory "mob chase fallback") is never to drop a close
/// player. Design choice: the immediate vicinity ([`IMMEDIATE_VICINITY_M`]).
const CLOSE_TARGET_M: f32 = IMMEDIATE_VICINITY_M;
/// How late a mob knows its target's place, ms: its tree reads the distance and the angle to the
/// place the target had this long ago. Observed (23 kinds of retail mobs whose tree runs beyond a
/// limit and fights within it, 2,271 choices after an attack): a player who had stepped over the
/// limit less than 0.25 s before was never run after (0 of 46, then 2 of 60), one who had done so
/// 0.6 s before was, as often as one farther out. The age that sorts the choices best is 0.3 s, in
/// each half of the recordings, and for the player who recorded as for the others (findings
/// `2026-12-26-mob-trees-against-the-client.md`, section 17). Unknown: how retail does it.
///
/// its runs go to that place too. observed (the way of the mob against the line to a player who
/// moves sideways, 9,134 places in retail runs): 0.26 s old, in each half of the recordings; our
/// own runs, which went to the place of now, measure 0.00 s
const SEEN_LATE_MS: u64 = 300;
/// Longest time one AI step may move a mob, so a stalled tick never makes it jump (our
/// engineering limit).
const MAX_STEP_MS: u64 = 1_000;
/// A smaller step of a root motion is no move (our engineering limit).
const ROOT_STEP_EPSILON_M: f32 = 1e-4;
/// The turns, nearest first, a mob tries when its straight way meets a wall, a climb or an edge:
/// it walks around the solid (Inferred: retail mobs follow the level's navigation mesh around
/// rocks and crates; ours has none, live 2026-10-29: Janszoon stood blocked by a rock 2 m from
/// his spawn and never reached the player).
const DETOUR_TURNS_DEG: [f64; 6] = [30.0, -30.0, 60.0, -60.0, 90.0, -90.0];
/// The longest first leg of a way around a solid (our engineering limit: about a rock's size).
const DETOUR_LEG_M: f32 = 4.0;
/// A reach check's answer holds while the mob and its target each stay this near where it ran
/// (our engineering limit: the check's own floor step). Live 2026-11-01: with a check on every
/// step, half of the mob time of a sim of 366 players went to the checks (mob part 11.1 ms, 5.5
/// ms without them).
const REACH_RECHECK_M: f32 = FLOOR_STEP_M;
/// A reach answer that took a way search holds while the mob and its target stay this near
/// where it ran (our engineering limit: a search costs as much as hundreds of checks).
const PATH_RECHECK_M: f32 = 3.0;
/// The least time between two way searches of one mob, ms (our engineering limit).
const PATH_RETRY_MS: u64 = 1_000;
/// Each way search in a row that finds no whole way to about the same goal doubles the wait of
/// its mob before the next one, at most this many times (our engineering limit: 8 s at the
/// most, so a mob still finds a way soon after one opens). Measured on the game VM 2026-11-28:
/// 287 mobs that could not walk home asked once a second each, a search with no way walks all
/// its cells, and the searches held 7.9 of 8 cores with no player online.
const PATH_BACKOFF_DOUBLINGS: u32 = 3;
/// the longest wait between two way searches of one mob, ms
const LONGEST_PATH_WAIT_MS: u64 = PATH_RETRY_MS << PATH_BACKOFF_DOUBLINGS;
/// a mob this near its spawn does not walk home (the `Spawn_Pos > 1` of the trees' `ResetToHome`), m
const AT_HOME_M: f32 = 1.0;
/// A mob with a goal that stays within [`STALL_REACH_M`] of one place this long has stalled, ms
/// (our engineering limit: twice the way search's retry time).
const STALL_MS: u64 = 2_000;
/// How far a moving mob gets in [`STALL_MS`] at the least, m (our engineering limit: a floor
/// step; the slowest walk of the slices, 1 m/s, covers four in that time).
const STALL_REACH_M: f32 = FLOOR_STEP_M;
/// How long an ask of a way search off the tick lives ([`PathPool`]): its mob asks again after
/// [`PATH_RETRY_MS`].
pub const PATH_ASK_LIFE: Duration = Duration::from_millis(PATH_RETRY_MS);
/// A mob in a fight keeps a place of its way out each this far, for its way home when no search
/// finds one, m (our engineering limit).
const TRAIL_STEP_M: f32 = 2.0;
/// The most places of a trail; a longer trail keeps every second place (our engineering limit).
const TRAIL_MAX: usize = 256;
/// The slice config param that gives the engine key `Difficulty_Tier` (Inferred: Janszoon's
/// slice, `corrupted_sailor_starterbeach_named_00`, sets `DifficultyTier` 1 and no
/// `Difficulty_Tier`; his great axeman trees attack only at a tier, and tier 1 picks the
/// `Damned_GreatAxeman_Medium_AttackTree`, which holds the two attacks he used in the retail
/// newchar run, `Attack_Close_2H_Axe_04` and `Attack_Far_2H_Axe_01`. Without it he only strafed,
/// live 2026-10-29).
const DIFFICULTY_TIER_PARAM: &str = "DifficultyTier";
/// The tree fact that turns on `DistanceLeash` (with `Leash_Opt_Out` 0). Neither the client's
/// engine key table nor a slice sets it; the server engine does (Inferred: every retail reset of
/// the beach and Steal the Boat captures plays `DistanceLeash`'s `Combat_Fidget` then
/// `Reset_Move`, the dynasty mobs 61 to 73 m from where they started, past their
/// `CombatLeashDistance`). A mob starts with it true unless its slice config sets it. Without it
/// no tree mob ever walked home (live 2026-10-29: Janszoon stood 51 m from his spawn, past his
/// 45 m leash).
const DOES_LEASH_KEY: &str = "DoesLeash";
/// How near its spawn a route point is to be the point the mob spawns at, m.
const ROUTE_POINT_AT_SPAWN_M: f32 = 1.0;
/// The slice config param that gives the engine key `Leash_Opt_Out` (a dungeon mob's opt-out of
/// the leash); 0 without one.
const LEASH_OPT_OUT_PARAM: &str = "Leash_Opt_Out";
/// `Target_Vitals_State` and `Vitals_State` of a living entity (see the module notes).
const ALIVE_VITALS_STATE: i64 = 4;
/// `Target_Vitals_State` of a player at death's door (game data: `HasDownedTarget` of the leash
/// wants it before the finisher).
const DOWNED_VITALS_STATE: i64 = 1;
/// `Target_Vitals_State` of a dead player (game data: `HasDeadOrDownedTarget` wants 1 or 3).
const DEAD_VITALS_STATE: i64 = 3;
/// The vitals state filter of an `EntityQueryCondition` that filters nothing (Inferred: "Check
/// For Players" holds it in `MatchingVitalsState` and in `NotMatchingVitalsState` at once).
const NO_VITALS_STATE_FILTER: i64 = 6;
/// The largest `Radius` of an `EntityQueryCondition` (Observed: the client logs "Invalid (> 200)
/// radius specified in EntityQueryCondition").
const ENTITY_QUERY_MAX_RADIUS_M: f32 = 200.0;
/// `Health_Percent` is 0 to 100 (module notes).
const PERCENT: f32 = 100.0;
const MS_PER_S: f32 = 1_000.0;
const MS_PER_S_F64: f64 = 1_000.0;
const HALF: f32 = 0.5;
const FULL_TURN_DEG: f64 = 360.0;
/// the middle of an arc, as a share of it
const ARC_MIDDLE: f64 = 0.5;
/// `SelectPositionParams.Direction` (study section 1.4: `AnchorToOrigin` 1, `OriginOrientation`
/// 2 Observed; `OriginToAnchor` 0 Inferred).
const ANCHOR_TO_ORIGIN: i64 = 1;
const ORIGIN_ORIENTATION: i64 = 2;
/// The grid aliases of the actions the engine starts (Observed: `<AliasMap>` of the creature
/// grids, `Reaction` and `Death`).
const REACTION_ALIAS: &str = "Reaction";
const DEATH_ALIAS: &str = "Death";
/// The action list test that holds while the mob has a target.
///
/// Observed: `damned_global.actionlist` and `baseai_global.actionlist` `DeactivateEnraged`
/// (`Empowered` and `Berserker` and not `IfHasAttackTarget`) clears `Empowered`, the tag the
/// berserker trees read as "it rages". Retail (own capture of 2026-11-30, 3648224.7 s): the
/// named berserker at (6771.84, 2284.26) played `Berserk_Rage_On` once and then its enraged
/// attacks to its death 22 s later. Live 2026-12-01 13:10:44 UTC: with this test read as false
/// the tag fell one tick after `Berserk_Rage_On` set it, and that mob played `Berserk_Rage_On`
/// again and again for 57 s.
const HAS_ATTACK_TARGET_TEST: &str = "IfHasAttackTarget";
/// The test that starts a fall.
const DEAD_TEST: &str = "IfDead";
/// the test of a move that a mob at death's door makes (`Revive` of `broken_reaction.actionlist`)
const DEATHS_DOOR_TEST: &str = "IfDeathsDoor";
/// the grid action a mob plays as it spawns
const SPAWN_ACTION: &str = "Spawn";
/// The blackboard key of the ring of a mob's place around its target, and the value a mob of
/// this server holds: a place in the ring next to its target.
///
/// Observed: the trees read `Ticket`, no tree node writes it and the client's table of engine
/// keys does not hold it (the game has a `PositionalTicketingComponent`). The hard berserker tree runs
/// to its target between 3 m and 5 m only while `Ticket` is not 4
/// (`EnragedMediumDistanceRunToTarget`); other trees hold a mob 6 to 10 m away while it is 4
/// (`OuterTicket`) and test 1 to 3 for a mob that goes in (`ApproachAttackObstructed`). Retail
/// (own capture of 2026-11-30, 3648226.3 s and 3648240.7 s): the named berserker at
/// (6771.84, 2284.26), alone on its target, ran in with `Move_Combat` and played
/// `Berserk_Run_Sword_Attack`, the attack of that branch. Live 2026-12-01 and module test
/// `the_camp_captain_rages_once_and_then_fights`: with no `Ticket` that mob stood in
/// `Combat_Idle` 4.7 m from its target.
/// Own rule: this server has no ticket rings, so every mob holds the first inner ticket.
/// Unknown: which of 1 to 3 retail gives, and when retail gives 4.
const TICKET_KEY: &str = "Ticket";
const INNER_TICKET: i64 = 1;
/// The reaction action of a broken guard (`baseai_reaction.actionlist` and the creature
/// reaction lists: fragment `BrokenGuard` or `r_BlockBroken`, tags `Alerted` and `BlockBroken`).
const BROKEN_GUARD_ACTION: &str = "BrokenGuard";
/// How long a broken guard's reaction lasts when the table has no length of its fragment. Observed:
/// 2.76 to 2.83 s for most kinds of mob in the retail ledgers.
const BROKEN_GUARD_MS: u64 = 2_800;
/// The stagger of a mob whose grit took its last stamina (`baseai_stagger.actionlist` and the
/// other `*_stagger` lists: fragment `r_Stagger`, started by the server).
const STAGGER_ACTION: &str = "Reaction_Staggered";
/// The status effect a mob's slice gives it to have the stagger (`m_initialStatusEffects`; the
/// list: "Add this into your character's initial status effects to enable the Stagger
/// mechanic on them").
const ENABLE_STAGGER_EFFECT: &str = "AI_Enable_Stagger";
/// The markers that keep the stagger from starting (`DisableStagger`: "Fully disables Stagger
/// during specific fragments"; `DisableStaggerReaction`: grit stays on, the stagger waits for
/// the next hit after the marker).
const DISABLE_STAGGER_MARKERS: [&str; 2] = ["DisableStagger", "DisableStaggerReaction"];
/// the fact that starts `Meatbag_Consume_Intro` when it is not 0. no node of a tree and no action
/// sets it (`baseai_reset_communication` clears it), so the engine does: here while the mob holds
/// [`CALLED_EFFECT`]. Observed (retail, 37 calls): the move starts in the frame of the call
const COMMUNICATOR_FACT: &str = "Communicator_ID";
/// the effect that the spell of a vampire's call gives (`AI_Upyr_Call_Meatbag`)
const CALLED_EFFECT: &str = "AI_Upyr_Meatbag_HasBeenCalled";
/// How long before its fragment's end the stagger ends and its `ResetStamina` fills the
/// stamina: its deactivation `IfFragmentDone ExitOffsetSeconds="0.1"` (Observed: the ledgers'
/// child 44 was full 5.80 s after the zero state on the dynasty, corruption and sand heavies,
/// whose `r_Stagger` lasts 6.0 s, and 5.13 s after it on the Motherwell stag, 5.33 s; the other
/// 0.1 s lie within the state delay, `zero44` 2026-11-13).
const STAGGER_EXIT_OFFSET_MS: u64 = 100;
/// Milliseconds per second of a fragment length.
const MS_PER_SECOND_F32: f32 = 1_000.0;
const MICROS_PER_MS: u128 = 1_000;
/// The procedural clips of a fragment and their parameters (Observed in `npc_boar_anims.adb`).
const DAMAGE_CLIP: &str = "CAGE-Damage";
const DAMAGE_ROW_PARAM: &str = "DamageTableRow";
const COLLISION_OFF_CLIP: &str = "DisableCollision";
/// the clip of a leap to a place, and the param of how it goes there ([`crate::mob_leap`])
const LEAP_CLIP: &str = "NavLinkTraversal";
const LEAP_LERP_PARAM: &str = "LerpType";
/// turns the collision with other characters off
const ACTOR_COLLISION_PARAM: &str = "ModifyActorCollision";
/// Puts the body that it names in the place of the mob's body, at its start. Observed: the client
/// changes the body where the clip starts (`FUN_142551580`), and its end changes nothing back
/// (`FUN_142551620`): the body stays past the end of the action, whole or cut off, until the next
/// such clip. With `ChangeOnEnter` false the change is at the clip's end; no clip of the build is.
const BODY_CLIP: &str = "ChangeCharacterCollider";
const BODY_NAME_PARAM: &str = "ConfigId";
/// The `CAGE-Damage` parameter that names a clip's hit: the clips of one key are one hit.
const DAMAGE_KEY_PARAM: &str = "DamageKey";
/// the clip hits the mob that plays it, and nobody else. retail: 250 fiends lost their last health
/// 966 ms into their self destruct, its clip starts at 933 ms
const DAMAGE_SELF_PARAM: &str = "DamageSelf";
/// A ranged attack clip and its parameters (Observed: Janszoon's `Officer_AnchorToss` in
/// `npc_damned_anims.adb`).
const RANGED_CLIP: &str = "CAGE-RangedAttack";
const RANGED_ATTACK_PARAM: &str = "RangedAttackName";
const SLICE_OVERRIDE_PARAM: &str = "SliceOverride";
/// whether the clip takes ammo from a slot, whether from the slot of the weapon in the hand, and
/// the other slot (the client's `CAGE-RangedAttack`, `FUN_14256ccc0`)
const USE_AMMO_PARAM: &str = "UseAmmo";
const USE_HELD_AMMO_PARAM: &str = "UseActiveWeaponSlotAmmo";
const AMMO_SLOT_PARAM: &str = "AmmoSlot";
const LEAD_TARGET_PARAM: &str = "AILeadTarget";
const LEAD_MAX_ANGLE_PARAM: &str = "AILeadTargetMaxAngle";
/// A spell clip and its parameters (Observed: 2,667 `CAGE-CastSpell` clips of the creature
/// databases, every one with `SpellName`, `AIAimAtTarget` and `ProjectileSpeed`).
const CAST_CLIP: &str = "CAGE-CastSpell";
const SPELL_NAME_PARAM: &str = "SpellName";
const AIM_AT_TARGET_PARAM: &str = "AIAimAtTarget";
const PROJECTILE_SPEED_PARAM: &str = "ProjectileSpeed";
const NO_VERTICAL_PARAM: &str = "AINoVerticalLaunchVelocity";
const TARGET_OFFSET_PARAM: &str = "AITargetOffsetInMeters";
/// The navigation config of a run (Observed: the boar's `Run` nodes name `RunToTarget`; retail
/// boar runs reached 6.96 m/s, its maximum 7.0).
const RUN_CONFIG: &str = "RunToTarget";
/// The navigation config of a flight (Observed: the prey trees' `FleeFromTarget`,
/// `FleeAnyTowardHome`, `FleeAnyDirection` and `FleeFromDamage` name `Flee`; no slice has a
/// navigation config of that kind for the turkey; the bison's slice has one, which picks its
/// point). A flight with the config's picked point runs to it ([`MotionKind::Flight`]); one
/// without runs from its target ([`MotionKind::Away`]).
const FLEE_CONFIG: &str = "Flee";
/// How far ahead of a fleeing mob it steers, straight away from what it flees (our engineering
/// limit: the first leg of a way around a solid).
const FLEE_AHEAD_M: f32 = DETOUR_LEG_M;
/// `Target_Score` of the target a mob holds. The points of its targeting profile do not name the
/// target retail picks ([`MindState::perceive`]), so the score itself is Unknown; Inferred: a mob
/// holds only a target it picked, whose score is above 0, and 1 is the top of a utility. Only the
/// prey and goat trees read the key (Observed: `Target_Score > 0` and `>= 0.05`, four times each).
/// Without it no prey fled and no goat fought: the live goat `sheep_churro_8` (archetype 748) held
/// a player 35 s with no move (sim log 2026-11-12 14:32:52 to 14:33:27): its `HighTargetScore`
/// (node 18123) failed, so the tree fell to its ambient wander.
const HELD_TARGET_SCORE: f32 = 1.0;
/// The status effects of a leash reset (Observed: `ResetToHome` and `DistanceLeash` apply
/// `ResetAI` or `ResetAINoHeal` while the mob walks home).
const RESET_EFFECT: &str = "ResetAI";
const RESET_NO_HEAL_EFFECT: &str = "ResetAINoHeal";
/// the blackboard key that trees read their own vitals state by
const VITALS_STATE_KEY: &str = "Vitals_State";
/// Observed (game data): `Target_Vitals_State` is 4 alive, 1 at death's door, 3 dead.
const VITALS_AT_DOOR: i64 = 1;
const VITALS_ALIVE: i64 = 4;
/// Slice config keys the design overrides set (Observed names in the slices and the trees).
const IS_PASSIVE_KEY: &str = "Is_Passive";
const ENABLE_WANDER_KEY: &str = "Enable_Wander";
const WANDER_MAX_KEY: &str = "WanderDistanceMax";
const AMBIENT_LEASH_KEY: &str = "AmbientLeashDistance";
/// The combat leash (Observed: DistanceLeash reads it).
pub(crate) const COMBAT_LEASH_KEY: &str = "CombatLeashDistance";
/// The attack cooldown of the base trees (Observed: `AttackCooldown` in boar_base and the
/// legion and damned trees).
const ATTACK_COOLDOWN: &str = "AttackCooldown";
/// The networked tag of the players (Observed: 12 `TargetTagFilter`s of the Server.pak trees
/// name it; Inferred: every player carries it, so a filter of it takes the players the mob sees).
const PLAYER_TAG: &str = "Player";

/// `[mob_ai]`: how often a mob's tree runs, by what it does and how near the nearest player is
/// (trace finding c: the retail ALC state rate, Inferred equal to the AI tick rate; the cvars
/// `javelin-server.ai-update-rate-*` hold the retail values, which are Unknown).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiRates {
    /// A mob with a target, at every distance (retail 33 to 34 ms).
    pub combat_interval_ms: u64,
    /// A moving mob without a target: near, middle and far (retail 98, 218 and 333 ms).
    pub moving_interval_ms: [u64; 3],
    /// Where the middle and far bands of a moving mob start (retail 20 m and 40 m).
    pub moving_range_m: [f32; 2],
    /// A mob that stands without a target, at every distance (retail 333 ms).
    pub idle_interval_ms: u64,
}

/// The retail rates of trace finding c.
pub const RETAIL_AI_RATES: AiRates = AiRates {
    combat_interval_ms: 33,
    moving_interval_ms: [98, 218, 333],
    moving_range_m: [20.0, 40.0],
    idle_interval_ms: 333,
};

impl Default for AiRates {
    fn default() -> Self {
        RETAIL_AI_RATES
    }
}

/// What a mob does, for its tick rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// It has a target.
    Combat,
    /// It moves without a target.
    Moving,
    /// It stands without a target.
    Idle,
}

impl AiRates {
    /// Whether every interval is above 0 and the bands rise.
    pub fn is_valid(&self) -> bool {
        self.combat_interval_ms > 0
            && self.idle_interval_ms > 0
            && self.moving_interval_ms.iter().all(|ms| *ms > 0)
            && self.moving_range_m[0].is_finite()
            && self.moving_range_m[0] > 0.0
            && self.moving_range_m[1].is_finite()
            && self.moving_range_m[1] > self.moving_range_m[0]
    }

    /// The time to the next tick of a mob doing `activity` with the nearest player
    /// `nearest_m` away.
    pub fn interval_ms(&self, activity: Activity, nearest_m: f32) -> u64 {
        match activity {
            Activity::Combat => self.combat_interval_ms,
            Activity::Idle => self.idle_interval_ms,
            Activity::Moving => {
                let band = self
                    .moving_range_m
                    .iter()
                    .take_while(|start| nearest_m >= **start)
                    .count();
                self.moving_interval_ms[band]
            }
        }
    }
}

/// The names the sim looks for in the data, resolved once.
#[derive(Debug, Clone, Copy, Default)]
struct Names {
    reaction: Option<NameId>,
    death: Option<NameId>,
    named_clip: Option<NameId>,
    named_clip_name: Option<NameId>,
    has_attack_target: Option<NameId>,
    /// [`DEAD_TEST`].
    dead_test: Option<NameId>,
    deaths_door: Option<NameId>,
    spawn: Option<NameId>,
    broken_guard: Option<NameId>,
    stagger: Option<NameId>,
    enable_stagger: Option<NameId>,
    disable_stagger: [Option<NameId>; 2],
    /// The fact that a mob answers the call of another ([`COMMUNICATOR_FACT`]).
    communicator: Option<KeyId>,
    damage_clip: Option<NameId>,
    beam_bone_clip: Option<NameId>,
    beam_name: Option<NameId>,
    homing_clip: Option<NameId>,
    collision_off_clip: Option<NameId>,
    leap_clip: Option<NameId>,
    leap_lerp: Option<NameId>,
    /// the fact of the place a tree picked for a leap
    leap_place: Option<KeyId>,
    actor_collision: Option<NameId>,
    body_clip: Option<NameId>,
    body_name: Option<NameId>,
    damage_row: Option<NameId>,
    damage_key: Option<NameId>,
    damage_self: Option<NameId>,
    ranged_clip: Option<NameId>,
    ranged_attack: Option<NameId>,
    slice_override: Option<NameId>,
    use_ammo: Option<NameId>,
    use_held_ammo: Option<NameId>,
    ammo_slot: Option<NameId>,
    lead_target: Option<NameId>,
    lead_max_angle: Option<NameId>,
    cast_clip: Option<NameId>,
    spell_name: Option<NameId>,
    aim_at_target: Option<NameId>,
    projectile_speed: Option<NameId>,
    no_vertical: Option<NameId>,
    target_offset: Option<NameId>,
    spawn_clip: Option<NameId>,
    spawn_slice: Option<NameId>,
    spawn_place: Option<NameId>,
    spawn_on_clients: Option<NameId>,
    spawn_count: Option<NameId>,
    spawn_area: Option<NameId>,
    spawn_ends: Option<NameId>,
    spawn_target: Option<NameId>,
    spawn_breaks: Option<NameId>,
    spawn_condition: Option<NameId>,
    run_config: Option<NameId>,
    flee_config: Option<NameId>,
    reset: Option<NameId>,
    reset_no_heal: Option<NameId>,
    attack_cooldown: Option<NameId>,
    is_passive: Option<KeyId>,
    enable_wander: Option<KeyId>,
    wander_max: Option<KeyId>,
    ambient_leash: Option<KeyId>,
    combat_leash: Option<KeyId>,
}

/// The slice asset of each vitals id's default look (the mob prefab table's).
pub type LookAssets = HashMap<u32, [u8; ASSET_ID_LEN]>;

/// What a tree's `ExecuteSpawn` of a creature slice spawns ([`SliceVitals::summoned`]).
#[derive(Debug, Clone, Default)]
pub struct SliceVitals {
    /// The vitals id of each slice asset: its own row, else the lowest it shows.
    own: HashMap<[u8; ASSET_ID_LEN], u32>,
    /// The vitals ids and slice assets with a prefab.
    shown: HashSet<(u32, [u8; ASSET_ID_LEN])>,
    /// The vitals id of the minions of each caster's.
    minions: HashMap<u32, u32>,
}

impl SliceVitals {
    /// The summons of `mobs`, the vitals id and slice asset of each prefab that is a mob and
    /// whether the row is the slice's own, by casters with the minion rows `minions`
    /// ([`nw_content::mob_prefabs::minion_vitals`]).
    pub fn of(
        mobs: impl IntoIterator<Item = (u32, [u8; ASSET_ID_LEN], bool)>,
        minions: HashMap<u32, u32>,
    ) -> Self {
        let mut own: HashMap<[u8; ASSET_ID_LEN], (bool, u32)> = HashMap::new();
        let mut shown = HashSet::new();
        for (vitals_id, asset, own_row) in mobs {
            shown.insert((vitals_id, asset));
            let rank = (!own_row, vitals_id);
            own.entry(asset)
                .and_modify(|best| *best = rank.min(*best))
                .or_insert(rank);
        }
        Self {
            own: own
                .into_iter()
                .map(|(asset, (_, vitals_id))| (asset, vitals_id))
                .collect(),
            shown,
            minions,
        }
    }

    /// The vitals id of slice `asset` that a mob of `caster` summons: the caster's minion row
    /// when that slice shows it, else the slice's own. Observed (retail): the skeleton slice that
    /// the ancient guardian mage summons, whose own row is `Skeleton_Minion`, stood 25 times with
    /// the row `AncientGuardian_Mage_Minion_61`. Inferred: from the `MinionVitalsId` of the mage.
    fn summoned(&self, asset: &[u8; ASSET_ID_LEN], caster: u32) -> Option<u32> {
        self.minions
            .get(&caster)
            .copied()
            .filter(|minion| self.shown.contains(&(*minion, *asset)))
            .or_else(|| self.own.get(asset).copied())
    }
}

/// The shared AI of a sim: the data, its runtime, the tick rates, and the slice of each vitals
/// id's look.
#[derive(Debug)]
pub struct MobAi {
    runtime: Runtime,
    names: Names,
    rates: AiRates,
    looks: LookAssets,
    slice_vitals: SliceVitals,
    /// The creature slice assets whose retail cards stand ([`MobAi::with_standing`]).
    standing: HashSet<[u8; ASSET_ID_LEN]>,
    /// For each archetype, whether the data gives its chase distance: its slice's
    /// `CombatLeashDistance`, or a literal of its trees' conditions on that key
    /// ([`chase_from_data`]).
    chase_data: Vec<bool>,
    /// For each archetype, the body radius of its walk map: the smallest of its creature slices'
    /// ([`nw_sim_core::walk_map::kind_radius_m`]).
    body_radii: Vec<f32>,
    /// The orders that the named clips call ([`called_orders`]).
    called_orders: HashMap<NameId, u32>,
    /// For each archetype, the moves of its own of its grid ([`CageAction::own_move`]), in the
    /// grid's order.
    own_moves: Vec<Vec<u32>>,
    /// For each archetype, the moves of its grid that a hit starts ([`CageAction::hit_move`]).
    hit_moves: Vec<Vec<u32>>,
}

impl MobAi {
    /// The AI of `data` with tick rates `rates`; a mob of a vitals id shows the slice `looks`
    /// gives, unless its spawn names its own.
    pub fn new(data: impl Into<Arc<AiData>>, rates: AiRates, looks: LookAssets) -> Self {
        let runtime = Runtime::new(data);
        let name = |text: &str| runtime.name_id(text);
        let key = |text: &str| runtime.data().key(text);
        let names = Names {
            reaction: name(REACTION_ALIAS),
            death: name(DEATH_ALIAS),
            dead_test: name(DEAD_TEST),
            named_clip: name(NAMED_CLIP),
            named_clip_name: name(NAMED_CLIP_NAME),
            has_attack_target: name(HAS_ATTACK_TARGET_TEST),
            deaths_door: name(DEATHS_DOOR_TEST),
            spawn: name(SPAWN_ACTION),
            broken_guard: name(BROKEN_GUARD_ACTION),
            stagger: name(STAGGER_ACTION),
            enable_stagger: name(ENABLE_STAGGER_EFFECT),
            disable_stagger: DISABLE_STAGGER_MARKERS.map(name),
            communicator: key(COMMUNICATOR_FACT),
            damage_clip: name(DAMAGE_CLIP),
            beam_bone_clip: name(BEAM_BONE_CLIP),
            beam_name: name(BEAM_NAME),
            homing_clip: name(HOMING_CLIP),
            collision_off_clip: name(COLLISION_OFF_CLIP),
            leap_clip: name(LEAP_CLIP),
            leap_lerp: name(LEAP_LERP_PARAM),
            leap_place: key(EngineKey::NavLinkEndPos.name()),
            actor_collision: name(ACTOR_COLLISION_PARAM),
            body_clip: name(BODY_CLIP),
            body_name: name(BODY_NAME_PARAM),
            damage_row: name(DAMAGE_ROW_PARAM),
            damage_key: name(DAMAGE_KEY_PARAM),
            damage_self: name(DAMAGE_SELF_PARAM),
            ranged_clip: name(RANGED_CLIP),
            ranged_attack: name(RANGED_ATTACK_PARAM),
            slice_override: name(SLICE_OVERRIDE_PARAM),
            use_ammo: name(USE_AMMO_PARAM),
            use_held_ammo: name(USE_HELD_AMMO_PARAM),
            ammo_slot: name(AMMO_SLOT_PARAM),
            lead_target: name(LEAD_TARGET_PARAM),
            lead_max_angle: name(LEAD_MAX_ANGLE_PARAM),
            cast_clip: name(CAST_CLIP),
            spell_name: name(SPELL_NAME_PARAM),
            aim_at_target: name(AIM_AT_TARGET_PARAM),
            projectile_speed: name(PROJECTILE_SPEED_PARAM),
            no_vertical: name(NO_VERTICAL_PARAM),
            target_offset: name(TARGET_OFFSET_PARAM),
            spawn_clip: name(SPAWN_SLICE_CLIP),
            spawn_slice: name(SPAWN_SLICE_PARAM),
            spawn_place: name(SPAWN_SLICE_PLACE),
            spawn_on_clients: name(SPAWN_SLICE_ON_CLIENTS),
            spawn_count: name(SPAWN_SLICE_COUNT),
            spawn_area: name(SPAWN_SLICE_AREA),
            spawn_ends: name(SPAWN_SLICE_ENDS),
            spawn_target: name(SPAWN_SLICE_TARGET),
            spawn_breaks: name(SPAWN_SLICE_BREAKS),
            spawn_condition: name(SPAWN_SLICE_CONDITION),
            run_config: name(RUN_CONFIG),
            flee_config: name(FLEE_CONFIG),
            reset: name(RESET_EFFECT),
            reset_no_heal: name(RESET_NO_HEAL_EFFECT),
            attack_cooldown: name(ATTACK_COOLDOWN),
            is_passive: key(IS_PASSIVE_KEY),
            enable_wander: key(ENABLE_WANDER_KEY),
            wander_max: key(WANDER_MAX_KEY),
            ambient_leash: key(AMBIENT_LEASH_KEY),
            combat_leash: key(COMBAT_LEASH_KEY),
        };
        let chase_data = runtime
            .data()
            .archetypes
            .iter()
            .map(|arch| chase_from_data(runtime.data(), arch, names.combat_leash))
            .collect();
        let called_orders = called_orders(runtime.data(), &names);
        let mut body_radii: Vec<Option<f32>> = vec![None; runtime.data().archetypes.len()];
        for creature in &runtime.data().creatures {
            if let Some(radius) = body_radii.get_mut(creature.archetype as usize) {
                let kind = nw_sim_core::walk_map::kind_radius_m(&creature.asset);
                *radius = Some(radius.map_or(kind, |known| known.min(kind)));
            }
        }
        let moves_by_kind = |is_one: fn(&CageAction) -> bool| -> Vec<Vec<u32>> {
            let archetypes = runtime.data().archetypes.iter();
            archetypes
                .map(|arch| grid_moves(runtime.data(), arch, is_one))
                .collect()
        };
        let own_moves = moves_by_kind(|cage| cage.own_move);
        let hit_moves = moves_by_kind(|cage| cage.hit_move);
        Self {
            runtime,
            names,
            rates,
            looks,
            slice_vitals: SliceVitals::default(),
            standing: HashSet::new(),
            chase_data,
            called_orders,
            body_radii: body_radii
                .into_iter()
                .map(|radius| radius.unwrap_or(MOB_BODY.radius_m))
                .collect(),
            own_moves,
            hit_moves,
        }
    }

    /// The body that a mob of archetype `archetype` has on its ground.
    pub fn kind_body(&self, archetype: u32) -> KindBody {
        let radius_m = self
            .body_radii
            .get(archetype as usize)
            .copied()
            .unwrap_or(MOB_BODY.radius_m);
        KindBody {
            radius_m,
            swims: self.arch(archetype).is_none_or(|arch| arch.swims),
        }
    }

    /// How far a mob of archetype `archetype` and vitals `CreatureType` `creature_type` chases
    /// from its spawn when the data gives no value ([`chase_fallback_m`]); `None` when its slice
    /// or its trees give one.
    pub fn chase_fallback(&self, archetype: u32, creature_type: Option<&str>) -> Option<f32> {
        (!self
            .chase_data
            .get(archetype as usize)
            .copied()
            .unwrap_or(false))
        .then(|| chase_fallback_m(creature_type))
    }

    /// The AI whose trees' `ExecuteSpawn` nodes spawn the creatures of `slice_vitals`.
    #[must_use]
    pub fn with_slice_vitals(mut self, slice_vitals: SliceVitals) -> Self {
        self.slice_vitals = slice_vitals;
        self
    }

    /// The AI whose mobs shown with a slice asset of `standing` run no tree: retail sends such a
    /// mob with no ALC state, its place in its position state alone, so it neither moves nor
    /// plays an action (mob prefab table: none of the 287 standing prefabs has an ALC state;
    /// 4 ever sent a second place). Retail's hits by some of them (a hazard's, a cannon's) come
    /// from their objects, not from a creature tree. What a shot leaves where it lands, as the eggs
    /// of the broodmother, keeps its tree: that hatches it and ends it.
    #[must_use]
    pub fn with_standing(mut self, standing: impl IntoIterator<Item = [u8; ASSET_ID_LEN]>) -> Self {
        let shots = self.data().projectile_entities.iter();
        let left: HashSet<_> = shots
            .filter_map(|shot| Some(shot.lands.as_ref()?.asset))
            .collect();
        self.standing = standing
            .into_iter()
            .filter(|asset| !left.contains(asset))
            .collect();
        self
    }

    /// The vitals id of the mobs that a mob of vitals id `caster` summons with creature slice
    /// asset `asset`.
    pub fn summoned_vitals(&self, asset: &[u8; ASSET_ID_LEN], caster: u32) -> Option<u32> {
        self.slice_vitals.summoned(asset, caster)
    }

    /// The AI data file of `layout` with the waypoint task names `tasks` (the level's and the
    /// scripts': [`with_task_names`]), tick rates `rates` and the looks `looks`.
    ///
    /// # Errors
    ///
    /// Returns [`ContainerError`] when the file is missing, from another build or bad.
    pub fn load<'a>(
        layout: &ContentLayout,
        tasks: impl IntoIterator<Item = &'a str>,
        rates: AiRates,
        looks: LookAssets,
    ) -> Result<Self, ContainerError> {
        let data = with_task_names(AiData::load(layout)?, tasks);
        Ok(Self::new(data, rates, looks))
    }

    /// No data: every mob is without a tree.
    pub fn empty() -> Self {
        Self::new(AiData::default(), AiRates::default(), LookAssets::new())
    }

    /// The archetype of a mob of `vitals_id` shown with slice asset `asset`, else with its
    /// vitals id's look; `None` for a look that stands ([`MobAi::with_standing`]).
    pub fn archetype_for(&self, vitals_id: u32, asset: Option<[u8; ASSET_ID_LEN]>) -> Option<u32> {
        let asset = asset.or_else(|| self.looks.get(&vitals_id).copied())?;
        if self.standing.contains(&asset) {
            return None;
        }
        self.archetype_of(&asset)
    }

    /// The data.
    pub fn data(&self) -> &AiData {
        self.runtime.data()
    }

    /// The archetype index of the creature slice asset `asset`.
    pub fn archetype_of(&self, asset: &[u8; ASSET_ID_LEN]) -> Option<u32> {
        let data = self.data();
        let index = data
            .creatures
            .binary_search_by(|creature| creature.asset.cmp(asset))
            .ok()?;
        Some(data.creatures[index].archetype)
    }

    /// Whether a tree of archetype `archetype` reads its vitals state: its data asks for death's
    /// door.
    pub fn asks_for_door(&self, archetype: u32) -> bool {
        let data = self.data();
        let (Some(key), Some(arch)) = (data.key(VITALS_STATE_KEY), self.arch(archetype)) else {
            return false;
        };
        let roots = arch.trees.iter().filter_map(|tree| tree.tree);
        let mut open: Vec<_> = roots
            .filter_map(|tree| data.trees[tree as usize].root)
            .collect();
        while let Some(id) = open.pop() {
            let kind = &data.node(id).kind;
            let reads = kind.gates().is_some_and(|gates| {
                [&gates.entry, &gates.continuation, &gates.interrupt]
                    .into_iter()
                    .flat_map(|group| &group.conditions)
                    .any(|condition| condition.left.key == Some(key))
            });
            if reads {
                return true;
            }
            open.extend_from_slice(data.children(id));
            open.extend(kind.child());
        }
        false
    }

    /// Whether archetype `archetype` has a tree Server.pak holds.
    pub fn has_tree(&self, archetype: u32) -> bool {
        self.arch(archetype)
            .is_some_and(|arch| arch.trees.iter().any(|tree| tree.tree.is_some()))
    }

    /// Archetype `archetype`.
    pub fn arch(&self, archetype: u32) -> Option<&Archetype> {
        self.data().archetypes.get(archetype as usize)
    }

    /// An action of archetype `archetype`'s grid that plays fragment `fragment` and that
    /// `numbered` accepts, the first by name: the action a mob shows in place of one that the
    /// client has no number for (`SimWorld`'s mob poses). Inferred: the client plays the
    /// fragment, and the action's number only names the entry; the knife mob whose run went
    /// to the unnumbered `Move_Combat_Blocking` shows `Move_Combat` by this rule, as retail
    /// (`Playthrough_Part_01`, interest 52, record ms 1792338599733: `355/182/45`).
    pub fn action_of_fragment(
        &self,
        archetype: u32,
        fragment: &str,
        numbered: impl Fn(&str) -> bool,
    ) -> Option<&str> {
        let data = self.data();
        let grid = data.grids.get(self.arch(archetype)?.grid? as usize)?;
        grid.actions
            .iter()
            .filter_map(|(name, index)| {
                Some((data.name(*name), data.cage_actions.get(*index as usize)?))
            })
            .find(|(name, action)| data.name(action.fragment) == fragment && numbered(name))
            .map(|(name, _)| name)
    }

    /// The config value of `key` of archetype `archetype` as a number.
    pub fn config_number(&self, archetype: u32, key: &str) -> Option<f64> {
        let key = self.data().key(key)?;
        self.arch(archetype)?.config_value(key)?.as_number()
    }

    /// The action of archetype `archetype`'s grid named `name`.
    fn named(&self, archetype: u32, name: Option<NameId>) -> Option<u32> {
        let data = self.data();
        data.grids
            .get(self.arch(archetype)?.grid? as usize)?
            .named(name?)
    }

    /// The actions of archetype `archetype`'s grid that the engine starts by their condition, but
    /// its own moves ([`Self::own_moves`]).
    fn engine_started(&self, archetype: u32) -> Vec<u32> {
        let data = self.data();
        self.arch(archetype)
            .and_then(|arch| data.grids.get(arch.grid? as usize))
            .map_or_else(Vec::new, |grid| {
                grid.actions
                    .iter()
                    .map(|(_, action)| *action)
                    .filter(|action| {
                        data.cage_actions
                            .get(*action as usize)
                            .is_some_and(|cage| cage.activation.is_some() && !cage.own_move)
                    })
                    .collect()
            })
    }

    /// The moves of its own ([`CageAction::own_move`]) of archetype `archetype`, in the order of
    /// its grid.
    fn own_moves(&self, archetype: u32) -> &[u32] {
        self.own_moves
            .get(archetype as usize)
            .map_or(&[], Vec::as_slice)
    }

    /// The moves that a hit starts ([`CageAction::hit_move`]) of archetype `archetype`.
    fn hit_moves(&self, archetype: u32) -> &[u32] {
        self.hit_moves
            .get(archetype as usize)
            .map_or(&[], Vec::as_slice)
    }

    /// The action of archetype `archetype`'s grid whose alias is `alias`: the first by its name.
    ///
    /// Observed (retail): a kind with `Death_KillMinions` alone under the alias `Death` played it
    /// in 245 of 245 deaths, one with `Death_FB` alone that in 6,122 of 6,122, and one with more
    /// than one played `Death` in 4,183 of 4,183.
    fn aliased(&self, archetype: u32, alias: Option<NameId>) -> Option<u32> {
        let data = self.data();
        let alias = alias?;
        let grid = data.grids.get(self.arch(archetype)?.grid? as usize)?;
        grid.actions
            .iter()
            .find(|(name, _)| grid.alias(*name) == Some(alias))
            .map(|(_, action)| *action)
    }

    /// The CAGE action `action`.
    pub fn cage_action(&self, action: u32) -> Option<&CageAction> {
        self.data().cage_actions.get(action as usize)
    }

    /// The action that task `task` plays for a mob of archetype `archetype`, and its index.
    fn action_of_task(&self, archetype: u32, task: NameId) -> Option<(u32, &CageAction)> {
        let grid = self
            .data()
            .grids
            .get(self.arch(archetype)?.grid? as usize)?;
        let action = grid.action(task)?;
        Some((action, self.cage_action(action)?))
    }

    /// The text of name `id`.
    pub fn name(&self, id: NameId) -> &str {
        self.data().name(id)
    }
}

/// How a patrol goes on after a point.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RouteMode {
    /// On to the next point, and from the last back to the first.
    #[default]
    Loop,
    /// Back along the points, then forward again.
    BackAndForth,
    /// It stays at the last point.
    Once,
    /// To a random point other than the one it is at (`AIPathTraversalPolicy` `RANDOM`: retail
    /// lynx never went to the point they were at and went back to the point before at times).
    /// Each other point is as likely (Inferred: the engine's draw is Unknown).
    Random,
}

/// The waypoints a patrolling mob walks (admin studio spec section 6.4): the `Waypoint_Pos` and
/// `Waypoint_Duration` its tree's Patrol sub-tree reads, advanced by its `SelectWaypointAction`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Route {
    /// The points, in order.
    pub points: Vec<Position>,
    /// The wait at each point (missing: no wait).
    pub waits_ms: Vec<u64>,
    /// What comes after the last point.
    pub mode: RouteMode,
    /// The task at each point (missing: none).
    pub tasks: Vec<Option<RouteTask>>,
}

/// What a mob does at a point of its route: a spawner waypoint's `AIWaypointComponent`
/// ([`nw_world::records::WaypointTask`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RouteTask {
    /// `Waypoint_Task`: the fragment it plays there.
    pub task: NameId,
    /// `Waypoint_Duration_Min` and `Waypoint_Duration_Max`, seconds (negative: none).
    pub duration_s: [f32; 2],
    /// `Waypoint_Align`.
    pub align: bool,
}

impl RouteTask {
    /// The `Waypoint_Duration` of one visit for the random draw `unit` in `[0, 1)`: uniform
    /// between the minimum and the maximum (Inferred: the engine's rule is Unknown; retail boars
    /// grazed for times between them), the minimum as it is when that is not above 0 (the
    /// Patrol sub-tree then plays the task once, `POI_Waypoint`).
    fn duration_s(&self, unit: f32) -> f32 {
        let [min, max] = self.duration_s;
        if min <= 0.0 {
            min
        } else {
            min + unit * (max - min).max(0.0)
        }
    }
}

/// Where a mob is on its route.
#[derive(Debug, Clone, PartialEq)]
struct RouteWalk {
    route: Arc<Route>,
    next: usize,
    backwards: bool,
    /// The `Waypoint_Duration` of this visit of a point with a task.
    task_s: f32,
    /// Where its move to its point arrived short of the point: at the reachable place nearest
    /// it, the end of a partial way ([`PathPlan::walked_to_nearest`]), or as near as the walk
    /// map lets its body come to a point that the map closes. Its tree takes that place for
    /// the point until it goes on ([`Self::waypoint_pos`]). Retail mobs go on from such a
    /// place after a stop as short as at a point they reach: a lynx of a five point spawner at
    /// (8347.27, 3777.97) turned 1.62 to 1.89 m north of its point p4 after 0 to 0.37 s in 4
    /// ledgers (0.33 to 0.35 s at p1 and p3), and a rat of the four point spawner at
    /// (8838.90, 1034.53) turned 1.39 to 1.93 m from its p0 with no still sample. Ours stood
    /// for good, 1.94 and 0.73 m from those points, in `PatrolMove` (patrol test 2026-12-07).
    reached: Option<Position>,
}

impl RouteWalk {
    fn point(&self) -> Option<Position> {
        self.route.points.get(self.next).copied()
    }

    /// The `Waypoint_Pos` of its tree: the place where its move arrived short of its point
    /// ([`Self::reached`]), else the point.
    fn waypoint_pos(&self) -> Option<Position> {
        self.reached.or_else(|| self.point())
    }

    fn task(&self) -> Option<&RouteTask> {
        self.route.tasks.get(self.next)?.as_ref()
    }

    /// Whether its point has a task that plays once (a visit with no duration: the Patrol
    /// sub-tree's `POI_Waypoint`) and is at `place`.
    fn plays_once_at(&self, place: Position) -> bool {
        self.task().is_some()
            && self.task_s <= 0.0
            && self.point().is_some_and(|point| {
                (point.x - place.x).hypot(point.y - place.y) <= ROUTE_POINT_AT_SPAWN_M
            })
    }

    fn wait_s(&self) -> f32 {
        if self.task().is_some() {
            return self.task_s;
        }
        // A wait of minutes at most.
        #[allow(clippy::cast_precision_loss, reason = "a wait of minutes")]
        let ms = self.route.waits_ms.get(self.next).copied().unwrap_or(0) as f32;
        ms / MS_PER_S
    }

    /// Draws the duration of the visit of its point from `unit`.
    fn visit(&mut self, unit: f32) {
        self.task_s = self.task().map_or(0.0, |task| task.duration_s(unit));
    }

    /// Goes on to the point after `next`, as the mode says; a random mode draws from `picks`.
    fn advance(&mut self, picks: &mut Rng48) {
        self.reached = None;
        let last = self.route.points.len().saturating_sub(1);
        match self.route.mode {
            RouteMode::Loop => self.next = if self.next >= last { 0 } else { self.next + 1 },
            RouteMode::Once => self.next = (self.next + 1).min(last),
            RouteMode::Random => {
                // One of the `last` points other than `next`.
                let Some(highest) = last
                    .checked_sub(1)
                    .and_then(|highest| i64::try_from(highest).ok())
                else {
                    return;
                };
                let pick = usize::try_from(picks.whole(0, highest)).unwrap_or(0);
                self.next = if pick >= self.next { pick + 1 } else { pick };
            }
            RouteMode::BackAndForth => {
                if last == 0 {
                    return;
                }
                if (self.backwards && self.next == 0) || (!self.backwards && self.next >= last) {
                    self.backwards = !self.backwards;
                }
                self.next = if self.backwards {
                    self.next - 1
                } else {
                    self.next + 1
                };
            }
        }
    }
}

/// What a design file changes of a spawn (admin studio spec section 6.5): the slice config
/// values it overrides (they become the mob's own blackboard values), its attack cooldown, its
/// run speed, its sight, its route and its respawn time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnAi {
    /// Blackboard values over the slice's.
    pub facts: Vec<(KeyId, Value)>,
    /// The attack cooldown, seconds.
    pub attack_cooldown_s: Option<f64>,
    /// The top speed of its run (`RunToTarget`).
    pub run_speed_mps: Option<f32>,
    /// The distance of its ambient vision.
    pub sight_m: Option<f32>,
    /// The route it patrols.
    pub route: Option<Arc<Route>>,
    /// Its respawn time.
    pub respawn_ms: Option<u64>,
    /// The place it guards: the engine key `Guard_Objective_Pos` and the position type
    /// `GuardObjectivePosition` of its trees (an Outpost Rush summon guards its summoning
    /// circle, [`crate::world`]'s `outpost_rush_summons`); `None` for a mob with no objective.
    pub guard_objective: Option<[f32; 3]>,
}

/// The overrides of each vitals spawn of `world`, in spawn order; `None` keeps the slice's AI.
///
/// The design fields map onto the trees' own values:
/// - `behaviour`: `guard` sets `Enable_Wander` false (the Wander sub-tree runs only while it is
///   true, Observed); `idle` also sets `Is_Passive` true (a passive mob takes only its attackers
///   as targets, see [`TreeMind::perceive`]); `patrol` walks the spawn's path.
/// - `leash_radius_m`: `AmbientLeashDistance` and `CombatLeashDistance` (DistanceLeash reads
///   them, Observed).
/// - `wander_radius_m`: `WanderDistanceMax` (the Wander sub-tree picks points up to it).
/// - `attack_interval_ms`: the times of the `AttackCooldown` cooldown.
/// - `speed_mps`: the top speed of the `RunToTarget` navigation config.
/// - `sight_m`: the distance of the ambient vision profile.
/// - `respawn_ms`: the respawn time.
///
/// `wake_radius_m`, `wander_pause_ms` and `attack_reach_m` have no value in the trees: the wake
/// radius is the sim's, the wander pause and the attack bands are node literals (the boar's
/// `LimitFidgetAndWander` 2-7 s, its 3 m and 7 m bands). They are left out with a warning.
pub fn resolve_ai(world: &WorldFile, ai: &MobAi) -> Arc<[Option<SpawnAi>]> {
    world
        .vitals_ai
        .iter()
        .map(|spawn| resolve_spawn_ai(world, spawn, ai))
        .collect()
}

/// The overrides of one spawn of `world` with the design AI `spawn` ([`resolve_ai`]).
pub fn resolve_spawn_ai(
    world: &WorldFile,
    spawn: &nw_world::records::SpawnAi,
    ai: &MobAi,
) -> Option<SpawnAi> {
    let names = &ai.names;
    if spawn.profile.is_none() && spawn.path.is_none() {
        return None;
    }
    let id = spawn.profile.as_deref().unwrap_or_default();
    let profile = spawn
        .profile
        .as_ref()
        .and_then(|id| world.ai_profiles.get(id))
        .cloned()
        .unwrap_or_default();
    warn_unmapped(id, &profile);
    let route = spawn
        .path
        .as_ref()
        .and_then(|id| world.paths.get(id))
        .map(|path| Arc::new(route_of(path, ai)));
    let mut facts = Vec::new();
    let mut set = |key: Option<KeyId>, value: Value| {
        if let Some(key) = key {
            facts.push((key, value));
        }
    };
    match profile.behaviour {
        AiBehaviour::Wander | AiBehaviour::Patrol => {}
        AiBehaviour::Guard => set(names.enable_wander, Value::Bool(false)),
        AiBehaviour::Idle => {
            set(names.enable_wander, Value::Bool(false));
            set(names.is_passive, Value::Bool(true));
        }
    }
    if let Some(leash) = profile.leash_radius_m {
        set(names.ambient_leash, Value::Float(leash));
        set(names.combat_leash, Value::Float(leash));
    }
    if let Some(wander) = profile.wander_radius_m {
        set(names.wander_max, Value::Float(wander));
    }
    Some(SpawnAi {
        facts,
        // A cooldown of seconds.
        #[allow(clippy::cast_precision_loss, reason = "a cooldown of seconds")]
        attack_cooldown_s: profile
            .attack_interval_ms
            .map(|ms| ms as f64 / MS_PER_S_F64),
        run_speed_mps: profile.speed_mps,
        sight_m: profile.sight_m,
        route: route
            .filter(|_| matches!(profile.behaviour, AiBehaviour::Patrol | AiBehaviour::Wander)),
        respawn_ms: profile.respawn_ms,
        guard_objective: None,
    })
}

fn warn_unmapped(id: &str, profile: &AiProfile) {
    let unmapped = [
        ("wake_radius_m", profile.wake_radius_m.is_some()),
        ("wander_pause_ms", profile.wander_pause_ms.is_some()),
        ("attack_reach_m", profile.attack_reach_m.is_some()),
    ];
    for (field, set) in unmapped {
        if set {
            tracing::warn!(
                profile = id,
                field,
                "AI profile field has no value in the behavior trees: left out"
            );
        }
    }
}

/// `data` with the waypoint task names `tasks` (a level's: [`WorldFile::waypoint_tasks`]; the
/// scripts': `DungeonScripts::waypoint_tasks`). A waypoint task names the fragment that the
/// mob plays at its waypoint; the trees name only some of them (the open world: 34 of its 148
/// task names, 6,764 of its 18,264 waypoint tasks), and a route keeps a task only by its name id
/// ([`route_of`]). Retail `12-6_pillageship`: three beach boars play
/// `POI_Lay_Down_On_Side_LOOP`, a name of no tree.
pub fn with_task_names<'a>(mut data: AiData, tasks: impl IntoIterator<Item = &'a str>) -> AiData {
    for task in tasks {
        data.intern(task);
    }
    data
}

/// The overrides of a script mob that spawns at `at` with the waypoints `path` of its spawner
/// slice (points from the spawner's own place).
pub fn script_mob_ai(path: &PatrolPath, at: Position, ai: &MobAi) -> SpawnAi {
    let placed = PatrolPath {
        points: path
            .points
            .iter()
            .map(|point| [point[0] + at.x, point[1] + at.y, point[2] + at.z])
            .collect(),
        ..path.clone()
    };
    SpawnAi {
        route: Some(Arc::new(route_of(&placed, ai))),
        ..SpawnAi::default()
    }
}

fn route_of(path: &PatrolPath, ai: &MobAi) -> Route {
    Route {
        points: path
            .points
            .iter()
            .map(|&[x, y, z]| Position { x, y, z })
            .collect(),
        waits_ms: path.waits_ms.clone(),
        mode: match path.mode {
            PathMode::Loop => RouteMode::Loop,
            PathMode::BackAndForth => RouteMode::BackAndForth,
            PathMode::Once => RouteMode::Once,
            PathMode::Random => RouteMode::Random,
        },
        tasks: path
            .tasks
            .iter()
            .map(|task| {
                let task = task.as_ref()?;
                Some(RouteTask {
                    task: ai.data().name_id(&task.task)?,
                    duration_s: task.duration_s,
                    align: task.align,
                })
            })
            .collect(),
    }
}

/// The end of a mob's step from `from` to `to` with its target's body on the line of centre
/// `target` and half line `half_line_m` (ground plane; zero for a point): `to`, unless the step
/// comes nearer that line than `stop_m` and nearer than `from` is; then the first place of the
/// step at that distance, or `from` when it already stands nearer. A step away from the target,
/// or past it out of reach, is kept.
fn short_of_target(
    from: Position,
    to: Position,
    target: Position,
    half_line_m: [f32; 2],
    stop_m: f32,
) -> Position {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let length_m = dx.hypot(dy);
    if length_m <= f32::EPSILON {
        return to;
    }
    let ends = [
        [target.x - half_line_m[0], target.y - half_line_m[1]],
        [target.x + half_line_m[0], target.y + half_line_m[1]],
    ];
    let near = nearest_on_line([target.x, target.y], half_line_m, [from.x, from.y]);
    let from_m = (from.x - near[0]).hypot(from.y - near[1]);
    let nearest_m = segments_apart_m([from.x, from.y], [to.x, to.y], ends[0], ends[1]);
    if nearest_m >= stop_m || nearest_m >= from_m {
        return to;
    }
    if from_m <= stop_m {
        return from;
    }
    let way = [dx / length_m, dy / length_m];
    let share = first_touch_m([from.x, from.y], way, length_m, ends, stop_m)
        .map_or(1.0, |along_m| along_m / length_m);
    Position {
        x: from.x + dx * share,
        y: from.y + dy * share,
        z: from.z + (to.z - from.z) * share,
    }
}

/// The end of a mob's step over the floors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FloorStep {
    pub end: Position,
    /// Whether the floor did not turn it aside.
    pub straight: bool,
    /// The open place beyond the closed cells of the walk map that it ends in.
    beyond: Option<Position>,
}

/// A mob's step from `from` to `to` over the floors ([`floor_line`]): straight over the map, else
/// over closed cells of a free `leg` of its way ([`step_on_leg`]), else a step of the same length
/// along the nearest turn of [`DETOUR_TURNS_DEG`] that is free.
pub(crate) fn floor_move(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    leg: Option<&mut Leg>,
    max_slope_deg: Option<f32>,
) -> Option<FloorStep> {
    let over_the_map = |to: Position| {
        let end = floor_line(ground, from, to, max_slope_deg)?;
        // A line into a ring of the map ends beyond it, up to half a metre past the step: the mob
        // walks through the ring at its own speed ([`Crossing`]).
        let in_the_ring = (from.horizontal_distance(end) > from.horizontal_distance(to))
            .then(|| floor_line(&OffMap(ground), from, to, max_slope_deg))
            .flatten();
        Some(FloorStep {
            end: in_the_ring.unwrap_or(end),
            straight: true,
            beyond: in_the_ring.map(|_| end),
        })
    };
    let straight = || {
        over_the_map(to)
            .or_else(|| leg.and_then(|leg| step_on_leg(ground, leg, from, to, max_slope_deg)))
    };
    let turned_aside = || {
        let length = from.horizontal_distance(to);
        let toward = yaw_toward(from, to);
        DETOUR_TURNS_DEG
            .iter()
            .find_map(|degrees| over_the_map(ahead(from, turned(toward, *degrees), length)))
    };
    straight().or_else(|| {
        turned_aside().map(|step| FloorStep {
            straight: false,
            ..step
        })
    })
}

/// The end of a step from `from` to `to` that the walk map refuses on `leg`, a part of a way
/// that is free as a whole ([`PathPlan::leg`]): the step goes over the closed cells there. The
/// places that a line is checked at lie up to [`FLOOR_STEP_M`] apart from its start on, so a
/// shorter line can meet a closed cell that the whole one steps over: a bloated corpse at
/// (10418.54, 3305.83) failed 67 steps of 0.33 and 0.36 m on its way (play of 2026-12-26).
/// `None` for a step more than [`WAYPOINT_REACHED_M`] beside the leg (a mob begins a leg up to
/// that far from its start), and when the leg is not free any more (a gate that closed). The mob
/// looks at the whole leg one time ([`Leg::free`]) and at the solids before it on each step.
/// `None` too when the leg has no open place on from a step that ends in a closed cell.
fn step_on_leg(
    ground: &dyn Ground,
    leg: &mut Leg,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
) -> Option<FloorStep> {
    let [start, end] = leg.ends;
    let flat = |at: Position| [at.x, at.y];
    let beside_m = |at| segments_apart_m(flat(at), flat(at), flat(start), flat(end));
    if beside_m(from).max(beside_m(to)) > WAYPOINT_REACHED_M {
        return None;
    }
    // The short line first: a wall before the mob costs no look at the whole leg.
    let step = floor_line(&OffMap(ground), from, to, max_slope_deg)?;
    let free = *leg
        .free
        .get_or_insert_with(|| floor_line(ground, start, end, max_slope_deg).is_some());
    if !free {
        return None;
    }
    let beyond = if ground.closed_by_walk_map(step) {
        Some(open_place_toward(ground, step, end, max_slope_deg)?)
    } else {
        None
    };
    Some(FloorStep {
        end: step,
        straight: true,
        beyond,
    })
}

/// The first open place on the straight line from `from`, a closed place of the walk map, to `to`.
fn open_place_toward(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
) -> Option<Position> {
    let length_m = from.horizontal_distance(to);
    let mut last = from;
    let mut on_m = 0.0;
    while on_m < length_m {
        on_m = (on_m + RING_STEP_M).min(length_m);
        let next = part_of_the_way(from, to, on_m / length_m);
        last = floor_line(&OffMap(ground), last, next, max_slope_deg)?;
        if !ground.no_stand(last) {
            return Some(last);
        }
    }
    None
}

/// The place at `share` of the ground line from `from` to `to`, at the height of `from`.
fn part_of_the_way(from: Position, to: Position, share: f32) -> Position {
    Position {
        x: from.x + (to.x - from.x) * share,
        y: from.y + (to.y - from.y) * share,
        z: from.z,
    }
}

/// Whether a mob at `from` reaches `to` over the floors: straight, or around one solid through a
/// side point along a turn of [`DETOUR_TURNS_DEG`] at most [`DETOUR_LEG_M`] away.
fn reaches(ground: &dyn Ground, from: Position, to: Position, max_slope_deg: Option<f32>) -> bool {
    floor_line(ground, from, to, max_slope_deg).is_some() || {
        let leg = from.horizontal_distance(to).min(DETOUR_LEG_M);
        let toward = yaw_toward(from, to);
        DETOUR_TURNS_DEG.iter().any(|degrees| {
            let side = ahead(from, turned(toward, *degrees), leg);
            floor_line(ground, from, side, max_slope_deg)
                .and_then(|side| floor_line(ground, side, to, max_slope_deg))
                .is_some()
        })
    }
}

/// Steers `mover` toward `goal` over `dt_s` along the way `path` when it serves that goal (a
/// way searched for a goal more than [`PATH_GOAL_SLACK_M`] away is dropped): to the way's next
/// place, then on. Whether it arrived at `goal`. At the end of a way that does not reach its
/// goal (the place nearest it) the mob stands; with `off_map`, a mob that walks home without the
/// walk map, at the end of a way off the map too.
fn steer_along(
    path: &mut Option<PathPlan>,
    off_map: bool,
    mover: &mut Mover,
    goal: Position,
    steering: &Steering,
    dt_s: f32,
) -> bool {
    if path
        .as_ref()
        .is_some_and(|plan| plan.goal.horizontal_distance(goal) > PATH_GOAL_SLACK_M)
    {
        *path = None;
    }
    let Some(plan) = path.as_mut() else {
        return mover.steer_to(goal, steering, dt_s);
    };
    match plan.next_point() {
        Some(point) => {
            // The move's own arrival distance is for its goal, not for the places on the way.
            let to_point = Steering {
                arrival_m: 0.0,
                ..*steering
            };
            if mover.steer_to(point, &to_point, dt_s)
                || mover.position.horizontal_distance(point) <= WAYPOINT_REACHED_M
            {
                plan.advance();
            }
            // On the last place of its way it is at its goal: without this it stood there for one
            // think more, which with the wait for the next move was 0.66 s at a patrol's point
            // (retail 0 to 0.37 s).
            plan.complete
                && plan.walked()
                && mover.position.horizontal_distance(goal) <= steering.arrival_m
        }
        // A way off the walk map ends where the mob is back on the map: it goes on from there
        // over the map (`way_search::find_path`).
        None if plan.complete || plan.off_map && (!off_map || plan.held_by_radius) => {
            *path = None;
            mover.steer_to(goal, steering, dt_s)
        }
        None => {
            mover.speed_mps = 0.0;
            false
        }
    }
}

/// The yaw of `facing` turned by `degrees` (a positive angle turns west, as the yaw does).
fn turned(facing: f32, degrees: f64) -> f32 {
    // An angle of a turn.
    #[allow(clippy::cast_possible_truncation, reason = "an angle of a turn")]
    let radians = degrees.to_radians() as f32;
    facing + radians
}

/// The clips of `windows`, each written once: a clip written again in the same entry, with the
/// same times and parameters, is the same hit or shot (Observed: the damned bowman's
/// `Fire_Bow_SpreadShot` holds three equal `CAGE-RangedAttack` clips at 1.47 s and hit the
/// retail player once, MSQ13-lv56 ledger 770,029 ms; the damned bear's `Attack_Lunge_L_Quad`
/// holds two equal `CAGE-Damage` clips and hit once, 1,342,703 ms). The undead pistoleer's
/// `Shoot_Pistol_BreakGuard` holds five equal shots at 0.93 s, which hit a live player five times
/// in one millisecond (sim log 2026-11-12 14:32:02.032).
fn once_each(windows: &[ProcWindow]) -> impl Iterator<Item = &ProcWindow> {
    windows
        .iter()
        .enumerate()
        .filter(|(index, window)| !windows[..*index].contains(window))
        .map(|(_, window)| window)
}

/// The point `distance` from `from` along yaw `yaw`.
pub(crate) fn ahead(from: Position, yaw: f32, distance: f32) -> Position {
    Position {
        x: from.x - yaw.sin() * distance,
        y: from.y + yaw.cos() * distance,
        z: from.z,
    }
}

/// Which body of its creature a mob wears ([`BODY_CLIP`]): its own from its spawn.
#[derive(Debug, Clone, Default, PartialEq)]
struct WornBodies {
    /// The changes to come in the action it plays, in time order, ms.
    due: VecDeque<(u64, WornBody)>,
    now: WornBody,
    /// Since when, ms.
    since_ms: u64,
    before: WornBody,
}

impl WornBodies {
    /// What it wore at `at_ms`, now or a moment ago.
    fn at(&self, at_ms: u64) -> WornBody {
        if at_ms < self.since_ms {
            self.before
        } else {
            self.now
        }
    }

    /// Its changes up to `now_ms` are made.
    fn settle(&mut self, now_ms: u64) {
        while let Some((at_ms, worn)) = self.due.pop_front_if(|(at_ms, _)| *at_ms <= now_ms) {
            if worn != self.now {
                self.before = std::mem::replace(&mut self.now, worn);
                self.since_ms = at_ms;
            }
        }
    }
}

/// A walk over closed cells of the walk map to the open place `beyond` them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Crossing {
    came_from: Position,
    beyond: Position,
    /// How far that is from where its last step ended, m.
    left_m: f32,
    /// The steering of the move that began it, and the speed it has.
    steering: Steering,
    speed_mps: f32,
}

/// The mob has come to the open place beyond this near, m (our engineering limit).
const CROSSED_M: f32 = 0.01;

/// How a mob moves now: its tree's navigation or strafe.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Motion {
    slot: Slot,
    kind: MotionKind,
    steering: Steering,
    /// A move to the point of its route: a navigation whose select position starts at the
    /// waypoint (the Patrol sub-tree's `PatrolMove`). It arrives where it ends short of the
    /// point ([`RouteWalk::reached`]).
    to_waypoint: bool,
    /// The turn and start moves that come before it.
    start: Option<WalkStart>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MotionKind {
    /// To a point.
    To(Position),
    /// To the target: to a point that `around` picks around the place the mob knows of it (`goal`:
    /// the point, and that place then), picked again when that place moved more than `repath_m`
    /// (`m_targetRepathDistance`).
    Follow {
        goal: Option<(Position, Position)>,
        repath_m: f32,
        around: Option<Around>,
    },
    /// Around the target until `until_ms`, turning to face it by `facing`.
    Strafe {
        ideal_m: (f32, f32),
        left: bool,
        until_ms: u64,
        facing: StrafeFacing,
    },
    /// Away from its target, else from where it was last hit, until that point lies beyond the
    /// distance of its ambient vision: a `Flee` navigation without a picked point (of the 59
    /// archetypes with a `Flee` navigation only the stag's slice has no `Flee` config with a pick;
    /// the turkeys' slices do, [`Self::Flight`]) (Observed:
    /// MSQ13-lv56 ledger, 1,388,400 to 1,694,300 ms: nine retail turkeys ran `Move_Combat` from
    /// a player 3.4 to 15.3 m away, for 8.5 to 53.5 m at 1.7 to 4.2 m/s, six of them within 70
    /// degrees of straight away, and eight ended with the player beyond the turkey's 15 m
    /// ambient vision; Inferred: the end rule, as the engine's rule is Unknown).
    Away,
    /// To the point that `around` picks once around the target (`goal`): a `Flee` navigation
    /// whose slice config has `m_selectPositionParams` (Observed: the bison's `Flee` config,
    /// origin itself, anchor its target, toward the anchor 330 to 30 degrees, 40 to 50 m; in
    /// 1,221 retail ledgers bison ran `Move_Combat` legs of 37 to 46 m one after the other,
    /// with `Combat_Turn_ToNav` and `Combat_Run_Start` between them, often past the player:
    /// Playthrough_Part_19 bison 95 went from 15.3 to 34.2 m of the player in a 44.4 m leg).
    /// Without the pick, the bison's 0 m ambient vision ended its flight at once and it stood.
    Flight {
        goal: Option<Position>,
        around: Around,
    },
}

/// Whose `m_selectPositionParams` pick the point around the target that a mob runs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Around {
    /// The archetype's navigation config of this index.
    Config(usize),
    /// The navigation node.
    Node(NodeId),
}

impl Around {
    fn params(self, ai: &MobAi, archetype: u32) -> Option<&SelectPositionParams> {
        match self {
            Self::Config(index) => ai
                .arch(archetype)?
                .nav_configs
                .get(index)?
                .select_position
                .as_ref(),
            Self::Node(node) => match &ai.data().node(node).kind {
                NodeKind::Navigation(nav) => nav.motion.select_position.as_ref(),
                _ => None,
            },
        }
    }
}

/// Whether the move of node `node` ends a player at death's door (`CanKillDeathsDoor`).
///
/// Observed (build 25810808): 6 nodes of all trees: `DeathsDoorFinisher` (1,094 creatures), two
/// `KillPlayer`, `OozeFling` and two `Acid Spit`
fn ends_downed(ai: &MobAi, node: NodeId) -> bool {
    matches!(&ai.data().node(node).kind, NodeKind::Cage(cage) if cage.can_kill_deaths_door)
}

/// The CAGE action a mob plays, as its replicated animation shows it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    /// The CAGE action (index in the data's `cage_actions`).
    pub action: u32,
    /// When it started (sim ms).
    pub started_ms: u64,
    /// Counts the starts, so that a start of the same action again is a new entry.
    pub serial: u32,
    /// How far a facing action turns the mob, radians; `None` for any other.
    pub turn_rad: Option<f32>,
}

/// A moment of the action a mob plays: a damage window (`CAGE-Damage` of its fragment entry),
/// the moment its `CAGE-RangedAttack` clip fires, or the moment its `CAGE-CastSpell` clip casts.
#[derive(Debug, Clone, PartialEq)]
struct Window {
    at_ms: u64,
    act: WindowAct,
}

/// a thing that a clip brings
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClipThing {
    asset: [u8; ASSET_ID_LEN],
    /// the move of the mob as a hit breaks the thing while the clip holds it
    breaks: Option<NameId>,
}

/// What a [`Window`] does when it comes.
#[derive(Debug, Clone, PartialEq)]
enum WindowAct {
    /// it hits itself with its damage row ([`DAMAGE_SELF_PARAM`])
    StrikeSelf(NameId),
    /// It strikes the target with its damage row.
    Strike {
        row: NameId,
        /// The shape of a damage clip; `None` for one without a shape and for a ranged clip.
        shape: Option<StrikeShape>,
        ranged: Option<RangedWindow>,
        /// Until when the clip is open; `None`: a ranged clip.
        open_until_ms: Option<u64>,
        /// The hit of its swing ([`MindState::swings`]); `None`: a ranged clip.
        hit: Option<SwingHit>,
    },
    /// It casts its spell.
    Cast(CastWindow),
    /// It calls an order to those it spawned.
    Call(u32),
    /// it brings a thing to a place of its slice; `held`: that goes with the clip
    Bring {
        thing: ClipThing,
        place: ComesTo,
        held: bool,
    },
    /// the clip that holds a thing of this slice asset ends
    LetGo([u8; ASSET_ID_LEN]),
    /// it brings a creature of this slice asset to a place of its slice
    BringCreature([u8; ASSET_ID_LEN], ComesTo),
}

/// The parameters of a `CAGE-CastSpell` clip.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CastWindow {
    spell: NameId,
    /// `AIAimAtTarget`.
    aim: bool,
    throw: ThrowAim,
}

/// how a `CAGE-CastSpell` clip aims a spell that its mob throws
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ThrowAim {
    /// `AILeadTargetMaxAngle` of a clip with `AILeadTarget`, rad: it aims where the target will be
    pub lead_max_rad: Option<f32>,
    /// `AINoVerticalLaunchVelocity`: it goes level
    pub level: bool,
    /// `AITargetOffsetInMeters`, seen from the mob: to the right of its target, behind it, up.
    /// Observed (client data): 0 but for the sticky bombs of Crassus, `3,-6,0` and `-3,-9,0`
    pub offset_m: [f32; 3],
}

/// A spell a mob's `CAGE-CastSpell` clip casts ([`nw_content::combat::MobSpell`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SpellCast {
    /// `SpellName`.
    pub spell: String,
    /// The mob's target and where it was, when it has one.
    pub target: Option<(u64, Position)>,
    /// `AIAimAtTarget`: it opens on the target, not on the mob.
    pub aim: bool,
    /// how it aims when the mob throws it
    pub throw: ThrowAim,
    /// the mob's weapon item, which a thrown spell can show
    pub weapon: Option<String>,
    /// The unique id of the creature's damage table, for the spell's damage row.
    pub table: Option<String>,
}

/// The parameters of a `CAGE-RangedAttack` clip.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RangedWindow {
    attack: NameId,
    slice: Option<NameId>,
    ammo: Option<AmmoPlace>,
    lead: bool,
    lead_max_rad: f32,
    speed_mps: Option<f32>,
}

/// the three numbers of a clip parameter that is a list
fn list_of(text: &str) -> Option<[f32; 3]> {
    let numbers = text.split(PARAM_LIST_SEPARATOR);
    let numbers: Vec<f32> = numbers
        .map(|number| number.trim().parse().ok())
        .collect::<Option<_>>()?;
    numbers.try_into().ok()
}

/// The projectile of a `CAGE-RangedAttack` clip, which the mob fires at its target.
#[derive(Debug, Clone, PartialEq)]
pub struct RangedClip {
    /// `RangedAttackName`: the attack of the main-hand weapon's ranged profile.
    pub attack: String,
    /// `SliceOverride`: the projectile slice (lower-case pak path), else the slice of its ammo;
    /// `None` when neither names one.
    pub slice: Option<String>,
    /// the ammo item of the clip ([`ammo_place`]), whose damage factor the shot takes and whose
    /// number its projectile sends
    pub ammo: Option<String>,
    /// `AILeadTarget`: it aims where the target will be when it gets there.
    pub lead: bool,
    /// `AILeadTargetMaxAngle`: how far from the target the lead may turn the aim (radians).
    pub lead_max_rad: f32,
    /// `ProjectileSpeed` (m/s): the speed its aim leads with; `None` when the clip names none.
    pub speed_mps: Option<f32>,
}

/// The hit of a damage window: its damage table row and how far it reaches.
#[derive(Debug, Clone, PartialEq)]
pub struct Strike {
    /// The unique id of the creature's damage table (`#DamageData` header).
    pub table: String,
    /// The `DamageTableRow` of the window.
    pub row: String,
    /// The creature's weapon item (main hand, else mouth slot), whose weapon row a block's
    /// stamina and a ranged clip's profile come from.
    pub weapon: Option<String>,
    /// The shape it swings; `None`: it lands by its projectile or its area, or a clip without a
    /// shape, which touches nobody.
    pub shape: Option<StrikeShape>,
    /// The projectile of a ranged clip; `None` for a damage window.
    pub ranged: Option<RangedClip>,
    /// Until when (sim ms) its damage window is open, while its action plays
    /// ([`TreeMind::plays_swing`]): a swing that does not reach its target yet is judged again
    /// until then (`SimWorld::mob_hits`). `None`: it is judged once.
    pub open_until_ms: Option<u64>,
    /// The hit its clip belongs to: the damage windows of one swing with one `DamageKey` are
    /// one hit, and a target takes it once (`SimWorld::mob_hits`). `None`: no damage window.
    pub hit: Option<SwingHit>,
    /// For the hit of a thing that a machine shot (`m_baseDamage`): its base damage, in place of
    /// the mob's.
    pub base_damage: Option<u32>,
    /// For a beam's hit: the stamina a block of it takes (`m_blockStaminaDamage`), in place of
    /// its weapon's.
    pub beam_block: Option<f32>,
    /// it does nothing to a player at death's door: the move's node has no `CanKillDeathsDoor`,
    /// the volume, shot or beam has `m_doNotKillOnDeathsDoor`.
    ///
    /// Observed (retail, 144 recordings): of 371 stays at death's door 27 ended by the attacker's
    /// finisher and 13 by `AI_Boss_Victory_Wipe`; of 72 other swings that reached a still downed
    /// player after the delay none hit, where 60 % of 833 hit a standing one
    pub spares_downed: bool,
}

/// The swing of the action a mob plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpenSwing {
    /// Its number ([`SwingHit::swing`]).
    number: u32,
    /// Whether a move plays the action: it ends with the move.
    moving: bool,
    /// [`Strike::spares_downed`]
    spares_downed: bool,
}

/// The hit shape of a damage window, in the root space of its mob.
#[derive(Debug, Clone, PartialEq)]
pub struct StrikeShape {
    /// Its path over the window ([`ProcWindow::shapes`]).
    pub path: Arc<ShapePath>,
    /// When its window opens (sim ms).
    pub opens_ms: u64,
    /// How much bigger the mob's model is than its slice's ([`TreeMind::set_scale`]).
    pub scale: f32,
}

/// The hit of a damage window: the swing it belongs to and its clip's `DamageKey`, in lower case
/// (the player's rule, `nw_content::player_attacks::MeleeShape::same_hit`: the databases write
/// `atk1` and `Atk1` for one key). Observed: each stab of the thunderous phantom
/// (`ghost_shipwrecked`, `Attack_Stab_R` and `Attack_Stab_L`) holds two `CAGE-Damage` clips of
/// key `atk1` with the same times and row, one capsule each along the arm; both landed, so each
/// stab hit twice in one tick (live 2026-12-11 21:35); retail gave one hit per swing (findings
/// table of the mob recheck).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SwingHit {
    /// The mob's swing number.
    pub swing: u32,
    /// The `DamageKey`, lower case; a clip without one is a hit of its own, by its place among
    /// the entry's clips.
    pub key: String,
}

/// A hit of a damage window on the mob's target.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowHit {
    /// The target.
    pub target: u64,
    /// Where the target was.
    pub target_at: Position,
    /// The hit.
    pub strike: Strike,
}

/// What a mob's think step did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Thought {
    /// the hits on itself whose windows came: (damage table, row)
    pub self_hits: Vec<(String, String)>,
    /// The hits whose damage windows came.
    pub hits: Vec<WindowHit>,
    /// The spells whose clips came.
    pub casts: Vec<SpellCast>,
    /// The target it took this step, when it had none and its group did not give it.
    pub acquired: Option<u64>,
    /// A reset that heals ended: refill its health (Inferred: the `ResetAI` row of
    /// `javelindata_statuseffects_ai` has health columns that `ResetAINoHeal` lacks).
    pub healed: bool,
    /// Its tree ran this step (its tick was due).
    pub ticked: bool,
    /// The encounter events its tree sent (`EncounterEventDecorator`), for the encounter that
    /// spawned it (dungeon scripts).
    pub encounter_events: Vec<NameId>,
    /// The mobs its tree spawned (`ExecuteSpawn`).
    pub summons: Vec<Summon>,
    /// The slice triggers its tree and its CAGE actions ran (`TriggerEntity`): each goes to
    /// its clients as a 3135 (oquests triggers note, section 1.3).
    pub triggers: Vec<SliceTriggerRef>,
    /// The triggers its tree ran on other mobs (`TriggerRemoteEntity`): (mob, trigger name).
    pub remote_triggers: Vec<(u64, NameId)>,
    /// The facts its tree set on other mobs (`SetBlackboardFactOnRemoteEntityAction`).
    pub remote_facts: Vec<RemoteFact>,
    /// The beams its tree switched (`SetBeamAttackActive`).
    pub beams: Vec<BeamOrder>,
    /// The places its tree shot at (`SpawnProjectile`).
    pub launches: Vec<Position>,
    /// The orders that its clips called ([`called_orders`]) and its tree gave (`AssignOrder`) to
    /// those it spawned, as CRC32.
    pub calls: Vec<u32>,
    /// what its clips brought and that is no creature
    pub things: Vec<BroughtThing>,
    /// the slice asset of each thing whose clip ended, and that goes with it
    pub let_go: Vec<[u8; ASSET_ID_LEN]>,
    /// the creatures that its clips brought
    pub creatures: Vec<BroughtThing>,
}

/// the places of `count` spawns: each on place `named` of `places`, else on a random one that no
/// other of them has, while there is one
fn spawn_places(
    places: &[BroughtPlace],
    named: Option<usize>,
    count: usize,
    picks: &mut Rng48,
) -> Vec<BroughtPlace> {
    if let Some(number) = named {
        return places
            .get(number)
            .map_or_else(Vec::new, |place| vec![*place; count]);
    }
    let mut free: Vec<BroughtPlace> = Vec::new();
    let mut taken = Vec::new();
    while taken.len() < count && !places.is_empty() {
        if free.is_empty() {
            free = places.to_vec();
        }
        // a share of the places left
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a few places"
        )]
        let pick = (picks.unit() * free.len() as f32) as usize;
        taken.push(free.swap_remove(pick.min(free.len() - 1)));
    }
    taken
}

/// a thing or a creature that a clip of a mob brings
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BroughtThing {
    /// the asset of its slice
    pub asset: [u8; ASSET_ID_LEN],
    /// where it stands
    pub at: Position,
    /// radians
    pub yaw_rad: f32,
}

/// what the death of a mob does at a time of its `Death` action
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeathDeed {
    /// it runs a trigger of its slice
    Trigger(SliceTriggerRef),
    /// it brings a thing
    Thing(BroughtThing),
    /// it brings a creature
    Creature(BroughtThing),
}

/// A fact a mob's tree sets on another mob's tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RemoteFact {
    /// The mob.
    pub mob: u64,
    /// The fact.
    pub key: KeyId,
    /// Its value.
    pub value: Value,
    /// `OverwriteTargetFact`: it replaces a value the mob already has (else only a fact the mob
    /// does not have is set; Inferred from the name).
    pub overwrite: bool,
}

/// A living mob as the other mobs' trees see it in one tick.
#[derive(Debug, Clone, PartialEq)]
pub struct NearMob {
    /// The mob.
    pub entity: u64,
    /// Where it is.
    pub position: Position,
    /// Its networked tags: its slice's, as its tree changed them (`UpdateNWTags`).
    pub tags: Vec<NameId>,
    /// It is an object of an encounter: a tree finds it by its tag alone.
    pub is_object: bool,
    /// It has a target.
    pub in_combat: bool,
    /// Its health, 0 to 1.
    pub health_share: f32,
}

/// The status effects the sim holds on a mob (put there by players, by its tree and by the
/// instance's mutation), as its tree and its body read them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeldEffects {
    /// The effect ids, each with its stacks.
    pub effects: Vec<(String, u32)>,
    /// Their `EffectCategories` (lower case), each with the stacks of its effect.
    pub categories: Vec<(String, u32)>,
    /// What they keep the mob from doing.
    pub control: Control,
    /// The sum of their `StaminaRate`: its guard's regen is `1 +` this times the plain one
    /// ([`MobGuard::regen_with`]).
    pub stamina_rate: f32,
    /// The sum of the `StaggerDamageReduction` of their equip abilities: the share of a hit's
    /// stagger its grit does not take ([`MobGuard::grit_loss`]).
    pub stagger_reduction: f32,
    /// The sum of their `MoveSpeedMod`: its speeds are `1 +` this times the plain ones
    /// ([`HeldEffects::speed_scale`]).
    pub move_speed_mod: f32,
    /// The sum of their `MaxHealthMod`: the share they add to its max health.
    pub max_health_mod: f64,
}

impl HeldEffects {
    /// Whether `effect` is among them.
    pub fn has_effect(&self, effect: &str) -> bool {
        self.effect_stacks(effect) > 0
    }

    /// How many stacks of `effect` they are; 0 without it.
    pub fn effect_stacks(&self, effect: &str) -> u32 {
        stacks_in(&self.effects, effect)
    }

    /// How many stacks the effects of `category` have together.
    pub fn category_stacks(&self, category: &str) -> u32 {
        stacks_in(&self.categories, category)
    }

    /// The multiple of a mob's move speeds: one plus the held `MoveSpeedMod`s, at least 0
    /// (`Musket_Sticky_Slow` -0.15: "Slow reduces target's movement speed"; Inferred: the shares
    /// of two effects add, as the `StaminaRate`s do).
    pub fn speed_scale(held: Option<&Self>) -> f32 {
        held.map_or(1.0, |held| (1.0 + held.move_speed_mod).max(0.0))
    }
}

/// The stacks of `name` in `held`, in any letter case.
fn stacks_in(held: &[(String, u32)], name: &str) -> u32 {
    held.iter()
        .filter(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, stacks)| stacks)
        .sum()
}

/// What a tree or a move of a mob does to a status effect on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectChange {
    /// It puts the effect on: one more stack.
    On,
    /// It takes the effect off.
    Off(EffectRemoval),
}

/// Those a mob's tree can act on in one step, the mob's own entity and the ground under them.
#[derive(Clone, Copy)]
struct Others<'a> {
    entity: u64,
    /// The living players near it ([`Surroundings::seen`]).
    seen: &'a [Seen],
    /// The living mobs ([`Surroundings::mobs`]).
    mobs: &'a [NearMob],
    /// The level's ground; `None` in a step of the engine's own actions.
    ground: Option<&'a (dyn Ground + Sync)>,
    /// The status effects it holds ([`Surroundings::held`]).
    held: Option<&'a HeldEffects>,
}

impl Others<'_> {
    /// Nobody (a step of the engine's own actions, the reaction and the death).
    const NONE: Others<'static> = Others {
        entity: 0,
        seen: &[],
        mobs: &[],
        ground: None,
        held: None,
    };
}

/// A tree's `ExecuteSpawn`: `count` mobs of creature slice `asset` at `at` (the
/// node's `TargetPosBlackboardKey`), else at the summoner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summon {
    /// The creature slice asset (`Slice`).
    pub asset: [u8; ASSET_ID_LEN],
    /// `Count`.
    pub count: u32,
    /// Where they spawn; `None`: at the summoner.
    pub at: Option<Position>,
}

impl Summon {
    /// The summon with its place on the floor of `ground` there.
    #[must_use]
    pub fn on_the_floor(self, ground: &dyn Ground) -> Self {
        Self {
            at: self.at.map(|at| Position {
                z: ground.floor_at(at.x, at.y, at.z).unwrap_or(at.z),
                ..at
            }),
            ..self
        }
    }
}

/// The surroundings of a mob in one step.
pub struct Surroundings<'a> {
    /// The sim time.
    pub now_ms: u64,
    /// The players it may take as targets, and its own dead target ([`TreeMind::set_dead_target`]).
    pub seen: &'a [Seen],
    /// The level's ground: the terrain and the level collision's structures.
    pub ground: &'a (dyn Ground + Sync),
    /// Its health, 0 to 1.
    pub health_share: f32,
    /// Its own entity.
    pub entity: u64,
    /// The living mobs of the sim that are awake.
    pub mobs: &'a [NearMob],
    /// The status effects the sim holds on it.
    pub held: Option<&'a HeldEffects>,
    /// The way searches off the tick; `None`: a search runs in the step that asks it.
    pub paths: Option<&'a PathPool>,
}

/// moves that a fight's script calls ([`TreeMind::call_moves`])
#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    /// the actions that have not started, the next one first
    moves: VecDeque<u32>,
    /// whom they act on; `None`: the mob's target
    at: Option<u64>,
    /// the first one starts after the attack that plays, not in its place
    waits: bool,
    /// the tree goes on after the last one
    frees: bool,
}

/// One mob's mind: its tree's brain and what the engine keeps for it.
#[derive(Debug, Clone)]
pub struct TreeMind {
    brain: Brain,
    state: MindState,
}

/// What the engine keeps for a mob's tree: the parts its world view reads, apart from the brain
/// so that the brain can think while the view reads them.
#[derive(Debug, Clone)]
struct MindState {
    archetype: u32,
    /// How many of the mobs its tree spawned still live.
    minions: u32,
    /// Its body on the ground ([`MobAi::kind_body`]).
    kind_body: KindBody,
    spawn: Position,
    yaw: f32,
    /// Its facing is not north: its spawner faces another way, or it turned or moved.
    turned: bool,
    speed_mps: f32,
    motion: Option<Motion>,
    shown: Option<Shown>,
    serial: u32,
    task_slot: Option<Slot>,
    /// The turn of a facing task: its start, its end and its start yaw.
    turn: Option<(u64, u64, f32)>,
    windows: Vec<Window>,
    /// the things that clips of its move hold
    held_things: Vec<ClipThing>,
    /// those whose clip or move ended since its last step
    let_go: Vec<[u8; ASSET_ID_LEN]>,
    /// How many actions opened damage windows: the number of the swing of its windows.
    swings: u32,
    /// The swing of the action it plays.
    open_swing: Option<OpenSwing>,
    /// The `Homing` clips of the attack it plays.
    homing: Vec<HomingRun>,
    /// The bones of its beams in the action it plays.
    beam_bones: BeamBones,
    /// when its action's clips turn its collision with characters off, from and to, ms
    collision_off_ms: Vec<(u64, u64)>,
    /// the last time that its collision with characters was off, first and last step, ms
    passed_ms: Option<(u64, u64)>,
    /// The root motion of the CAGE action it plays, when the action's animation moves it.
    root: Option<RootRun>,
    /// its leap to the place its tree picked
    leap: Option<LeapRun>,
    /// The way it walks around solids to its motion's goal ([`nw_sim_core::way_search`]).
    path: Option<PathPlan>,
    /// The closed cells of the walk map that it walks over now.
    crossing: Option<Crossing>,
    /// When it may search for a way again.
    next_path_ms: u64,
    /// Its way searches in a row that found no whole way to about `missed_goal`
    /// ([`PATH_BACKOFF_DOUBLINGS`]).
    path_misses: u32,
    /// The goal of its last way search that found no whole way.
    missed_goal: Option<Position>,
    /// The goal of its move to which a way search ended with no whole way: only then the move
    /// may fail for want of a way ([`Self::stalled`]).
    no_way_to: Option<Position>,
    /// The way search it asked off the tick and waits for.
    pending_path: Option<PendingPath>,
    /// its last way search was for its reach: the next one is for its move, when it wants one
    reach_asked_last: bool,
    /// Its places of the way out of a fight, for its way home ([`TRAIL_STEP_M`]).
    trail: Vec<Position>,
    target: Option<u64>,
    target_at: Option<Position>,
    /// the place of its target that it knows now ([`SEEN_LATE_MS`])
    target_known_at: Option<Position>,
    /// Where its target stood when, back to the place it knows now ([`SEEN_LATE_MS`]).
    target_places: VecDeque<(u64, Position)>,
    threat: Threat,
    /// Its group gave it a target to take ([`TreeMind::share_target`]): a target taken so is
    /// not shared on ([`Thought::acquired`]).
    shared: bool,
    locked: bool,
    manual: Option<Position>,
    last_damage: Option<Position>,
    reachable_ms: Option<u64>,
    /// since when it does not know whether its target can be reached ([`Reach::Unknown`])
    unsure_ms: Option<u64>,
    /// what its tree does when its target is out of reach for long
    out_of_reach: OutOfReach,
    /// Its home and its route's points are fitted to the walk map ([`Self::fit_to_map`]).
    fitted: bool,
    /// On its way home the walk map gave it no way: it searches and walks without the map
    /// ([`OffMap`]) until its reset ends ([`Self::way_found`]).
    off_map: bool,
    /// Where and since when its motion to a goal makes no way ([`Self::stalled`]).
    stall: Option<(Position, u64)>,
    /// The size of its model against the slice's own ([`TreeMind::set_scale`]).
    scale: f32,
    /// Its creature's bodies at the slice's size ([`TreeMind::set_body`]).
    body: CreatureBody,
    /// Which of them counts.
    worn: WornBodies,
    /// Where and when it last placed each player near enough to hear ([`Self::hears`]).
    heard: Vec<(u64, Position, u64)>,
    reach: Option<ReachCheck>,
    statuses: Vec<NameId>,
    /// While a hit reaction plays: until when.
    reaction_until_ms: Option<u64>,
    route: Option<RouteWalk>,
    next_tick_ms: u64,
    last_step_ms: Option<u64>,
    picks: Rng48,
    run_speed_mps: Option<f32>,
    sight_m: Option<f32>,
    /// Its networked tags ([`NearMob::tags`]).
    nw_tags: Vec<NameId>,
    /// The order another mob gave it (`AssignOrder`), the CRC32 the engine key `AI_Order`
    /// holds until it completes it (`CompleteOrder`; Inferred from the trees, which test
    /// `AI_Order` against the CRC of the order an `AssignOrder` gives).
    order: Option<u32>,
    /// The action target trackers it runs, the innermost last (`ActionTargetTrackerDecorator`).
    trackers: Vec<NodeId>,
    /// The last picks of the nodes with a targeting profile.
    node_picks: Vec<NodePick>,
    /// Its action or move that acts on a node's pick; `None`: it acts on its target.
    aim: Option<Aim>,
    /// The status effects its tree put on it (`true`) or took off it since the last
    /// [`TreeMind::take_status_changes`] (`StatusEffectDecorator`).
    status_changes: Vec<(NameId, EffectChange)>,
    /// The death that a move gave it since the last [`TreeMind::take_death`].
    death: Option<DeathActivity>,
    /// The health share that a move revived it to since the last [`TreeMind::take_revive`].
    revive: Option<f32>,
    /// The orders that its moves gave to those it called since the last
    /// [`TreeMind::take_orders`].
    orders: Vec<u32>,
    /// The actions the engine runs by their condition.
    engine_runs: Vec<EngineRun>,
    /// The action of the reaction that plays (the grid's `Reaction`, or a broken guard's).
    reaction_action: Option<u32>,
    /// The move the engine plays in place of the tree's, as its replicated animation shows it,
    /// with its fragment: the stagger (the fragment its `ChangeActionFragment` chose by the side
    /// of the hit, [`TreeMind::stagger`]) or a move of its own ([`TreeMind::start_own_move`]).
    engine_move: Option<(Shown, NameId)>,
    /// The move of its own, or that a hit started, that plays ([`CageAction::own_move`],
    /// [`CageAction::hit_move`]).
    own_move: Option<u32>,
    /// It is dead and its fall waits for the move that plays ([`TreeMind::death_waits`]).
    last_move: bool,
    /// The moves with status effect activities that play.
    effect_runs: Vec<EffectRun>,
    /// what plays on it with triggers of its slice
    trigger_runs: Vec<TriggerRun>,
    /// Its own moves that played and whose tests have held since.
    own_moves_done: Vec<u32>,
    /// the newest call of a fight's script, until it starts
    called: Option<Call>,
    /// the call that plays: while it stands the tree starts nothing
    call: Option<Call>,
    /// Its share of its health, as of its last step.
    health_share: f32,
    /// The node that plays its stun ([`CageAction::is_stun`]).
    stun_slot: Option<Slot>,
    /// The end of that stun: the fragment that plays in place of the loop and when the tree goes
    /// on.
    stun_end: Option<(NameId, u64)>,
    /// Its guard, for a mob type that can block.
    guard: Option<GuardState>,
    /// Its block is up (after its last step).
    blocking: bool,
    /// The node and CAGE task of the action or move it started last ([`TreeMind::log_decision`]).
    decision: Option<(NodeId, NameId)>,
    /// Why its target changed in its last step ([`TargetReason`]).
    target_reason: Option<TargetReason>,
    /// Its chase distance where the data gives none ([`MobAi::chase_fallback`]): the engine key
    /// `CombatLeashDistance`.
    chase_fallback_m: Option<f32>,
    /// What stealth takes off its senses ([`TreeMind::set_stealth_senses`]).
    stealth_senses: Option<StealthSenses>,
    /// The stealthed players near it ([`TreeMind::set_stealthed`]).
    stealthed: Vec<u64>,
    /// the players near it at death's door ([`TreeMind::set_downed`])
    downed: Vec<u64>,
    /// its target, when that player is dead ([`TreeMind::set_dead_target`])
    dead: Option<u64>,
    /// Its vitals row's difficulty tier ([`TreeMind::set_difficulty_tier`]).
    difficulty_tier: Option<u32>,
    /// The place it guards ([`SpawnAi::guard_objective`]).
    guard_objective: Option<ObjectivePlace>,
    /// The structure it attacks and its place ([`TreeMind::set_attack_objective`]).
    attack_objective: Option<(u64, ObjectivePlace)>,
    /// The players it never takes as targets ([`TreeMind::spare`]).
    spared: Vec<u64>,
}

/// Where an objective of a mob is.
///
/// Inferred from the trees: a mob walks to `*_Objective_Pos` and strikes from there, and a mob
/// that shoots aims at `*_Objective_Root_Pos` plus a height (`invasion_sniper_behavior`, its
/// `ManualTargeting`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectivePlace {
    /// Where the mob stands: `*_Objective_Pos`.
    pub stand: Position,
    /// The objective's own place: `*_Objective_Root_Pos`.
    pub root: Position,
}

impl ObjectivePlace {
    /// An objective whose mobs stand at its own place.
    pub const fn at(place: Position) -> Self {
        Self {
            stand: place,
            root: place,
        }
    }
}

/// Why a mob's target changed, for the log of its decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetReason {
    /// The target left the players the mob may see (the wake radius), or the mob walks home in
    /// a leash reset.
    OutOfSight,
    /// It took the player that put the most threat on it.
    Threat,
    /// It saw a player in its ambient vision.
    Sight,
    /// It heard a player move near it, out of its sight ([`Hearing`]).
    Hearing,
}

/// An action the engine runs by its activation condition (`Block`, `BlockBroken`,
/// `Attack_Cooldown` of the mob block lists), and which of its tag activities are on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EngineRun {
    action: u32,
    tags_on: Vec<bool>,
    /// When its fragment ends it ([`CageAction::end_offset_s`]).
    ends_ms: Option<u64>,
}

/// Whose move gives the mob status effects ([`CageAction::effects`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveOf {
    /// The move of its own ([`CageAction::own_move`]) or the reaction that plays.
    Body,
    /// This action, which the engine runs beside the others.
    Engine(u32),
    /// The task of a node of its tree; `waited`: the tree waits for its end.
    Tree { slot: Slot, waited: bool },
}

/// A move that acts on the mob itself or on those it called ([`CageAction::acts_on_own`]) and
/// plays, and which of its status effect activities, then of its orders, are on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EffectRun {
    of: MoveOf,
    action: u32,
    started_ms: u64,
    on: Vec<bool>,
}

/// when the fragment of `cage`, which starts at `now_ms` on a mob with the tags `tags`, sets each
/// of its markers
fn marker_starts_ms(ai: &MobAi, tags: &[NameId], cage: &CageAction, now_ms: u64) -> Vec<u64> {
    let has_tag = |tag: NameId| tags.contains(&tag);
    let Some(named) = ai.names.named_clip.zip(ai.names.named_clip_name) else {
        return Vec::new();
    };
    markers_of(cage, &has_tag, named)
        .filter_map(|marker| Duration::try_from_secs_f32(marker.start_s).ok())
        .filter_map(|start| u64::try_from(start.as_micros().div_ceil(MICROS_PER_MS)).ok())
        .map(|after_ms| now_ms.saturating_add(after_ms))
        .collect()
}

/// what plays an action on a mob
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriggerOf {
    /// its tree
    Tree,
    /// a hit, a break of its guard, or a move of its own
    Reaction,
    /// the condition of the action, beside the others ([`EngineRun`])
    Engine,
}

/// an action that plays and has triggers of the slice ([`CageAction::triggers`])
#[derive(Debug, Clone, PartialEq)]
struct TriggerRun {
    of: TriggerOf,
    action: u32,
    started_ms: u64,
    /// when its branches were looked at last
    looked_ms: u64,
    /// the starts of its markers to come
    markers_ms: Vec<u64>,
    /// which of its branches are on
    on: Vec<bool>,
}

/// an action that plays, whose markers count from `from_ms` on
#[derive(Debug, Clone, Copy)]
struct MarkedPlay {
    action: u32,
    started_ms: u64,
    from_ms: u64,
}

/// A mob's guard stamina.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GuardState {
    rules: MobGuard,
    stamina: f32,
    /// When its regen last ran.
    regen_ms: Option<u64>,
}

/// What a hit did to a mob whose grit is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GritHit {
    /// The stamina took the hit.
    Held,
    /// The hit left no stamina: the stagger started.
    Staggered,
}

/// What a blocked hit did to a mob's guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardHit {
    /// The guard holds.
    Held,
    /// The hit took the last stamina: the guard broke.
    Broken,
}

/// One change to the engine runs of a mob, found before any is made.
enum EngineStep {
    /// The action starts with these tag activities on.
    Start(u32, Vec<bool>),
    /// The action ends with these tag activities on; `true`: its stamina reset runs.
    Stop(u32, Vec<bool>, bool),
    /// A tag activity of a running action turns on or off.
    Toggle(u32, usize, bool),
}

/// What a mob searches a way for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathPurpose {
    /// Whether its target can be reached ([`MindState::search_reach`]).
    Reach,
    /// the same for a target in the air: the way to the floor under it
    ReachFloor,
    /// A way around the solid its move ran into ([`MindState::plan_way`]).
    Way,
}

/// A way search a mob asked off the tick: the ask's id, when it asked, what for, and from and
/// to where.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PendingPath {
    id: u64,
    asked_ms: u64,
    purpose: PathPurpose,
    from: Position,
    to: Position,
}

/// whether a mob can reach its target
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Yes,
    No,
    /// no search proved a way or that there is none: the time out of reach stands still
    Unknown,
}

/// what the last look for a way to the target gave
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    /// a free line, or one around a single solid ([`reaches`])
    Straight,
    /// a way search ended
    Search(SearchEnd),
    /// a whole way to the floor under a target in the air
    UnderTarget,
    /// no search ran for this place yet; whether the look before it found a way
    Waits(bool),
    /// the level has no floor under the target
    NoFloor,
}

/// The last reach check of a mob: where it and its target stood, and what it found.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ReachCheck {
    from: Position,
    to: Position,
    look: Look,
    /// How far the mob and its target may move before the answer is checked again
    /// ([`REACH_RECHECK_M`], or [`PATH_RECHECK_M`] for an answer of a way search).
    recheck_m: f32,
}

impl ReachCheck {
    /// Whether it holds for a mob at `from` and its target at `to`: both stay within the
    /// check's `recheck_m` of the places of the check.
    fn holds(self, from: Position, to: Position) -> bool {
        let near = |checked: Position, now: Position| {
            checked.horizontal_distance(now) < self.recheck_m
                && (checked.z - now.z).abs() < self.recheck_m
        };
        near(self.from, from) && near(self.to, to)
    }

    /// Whether a target at `to` can be reached. A search that stopped at its limits is a "no", but
    /// not where the time out of reach ends in a wipe (`is_strict`): there only a proved "no" counts.
    /// No search looks past [`SEARCH_RADIUS_M`], so a target out there is a "no" with no wait
    fn reach(self, to: Position, is_strict: bool) -> Reach {
        let has_landed = (to.z - self.to.z).abs() <= GOAL_HEIGHT_M;
        let is_far = self.from.horizontal_distance(to) > SEARCH_RADIUS_M;
        match self.look {
            Look::Straight | Look::Search(SearchEnd::Whole) | Look::Waits(true) => Reach::Yes,
            Look::UnderTarget if has_landed => Reach::Yes,
            Look::Search(SearchEnd::NoWay) => Reach::No,
            Look::Search(SearchEnd::Limit) | Look::NoFloor if !is_strict => Reach::No,
            _ if is_far && !is_strict => Reach::No,
            Look::Search(SearchEnd::Limit | SearchEnd::Pocket)
            | Look::NoFloor
            | Look::UnderTarget
            | Look::Waits(false) => Reach::Unknown,
        }
    }

    /// whether a later search from the same places can find something else
    const fn is_open(self) -> bool {
        !matches!(
            self.look,
            Look::Straight | Look::Search(SearchEnd::Whole) | Look::NoFloor
        )
    }
}

/// What a mob perceives in one step.
struct Perceived {
    target: Option<TargetView>,
    nearest_m: f32,
}

#[derive(Debug, Clone, Copy)]
struct TargetView {
    /// Where it stands now.
    position: Position,
    /// How far off and at which angle the mob knows it ([`SEEN_LATE_MS`]).
    distance_m: f32,
    angle_deg: f32,
    visible: bool,
    reachable: bool,
    /// Where it faces (yaw), when known.
    facing: Option<f32>,
}

/// The step of the search for the place of the walk map nearest a point (the map's own cell).
const FIT_STEP_M: f32 = RING_STEP_M;
/// The directions of that search, degrees.
const FIT_TURNS_DEG: [f64; 8] = [0.0, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0];

/// A level spawn place or route point `at` on the floor under it ([`on_floor`]), or when a mob
/// may not stand there ([`Ground::no_stand`]: in a rock, on a navigation mark, off the walk map,
/// or in deep water when it does not swim), the nearest place within [`GOAL_REACH_M`] where it may
/// ([`stand_near`]): the retail mesh did not hold it either (3,622 of the 115,965 open world
/// spawns and 1,380 of the 50,921 patrol points are off the map, findings
/// `2026-11-24-walk-map-phase0.md`, section 8), and the trees' arrival checks need a place the
/// mob can stand on.
/// A spawn whose floor is the terrain inside a rock put the mob's body in the rock, where it
/// stayed until it walked; the walk map's own closed places were the only ones moved.
pub(crate) fn placed(ground: &dyn Ground, at: Position) -> Position {
    on_surface(ground, at).map_or_else(
        || placed_below(ground, at),
        |surface| stand_near(ground, surface),
    )
}

/// [`placed`] on the floor under `at` only: a mob whose deck went does not go up onto the
/// terrain over it, also not at a place near a closed one
pub(crate) fn placed_below(ground: &dyn Ground, at: Position) -> Position {
    let floor = on_floor(ground, at);
    let top = floor.z + FLOOR_SEARCH_ABOVE_M;
    stand_near_where(ground, floor, |place| place.z <= top)
}

/// the terrain over `at` when it is nearer than the floor below; none through a solid or onto
/// a closed spot
// retail: on terrain 1.37, 1.60, 1.75 m up; not on it with the floor 1.3 m down and the
// terrain 1.42 m up, or the terrain 45 m up. Inferred over 1.75 m
fn on_surface(ground: &dyn Ground, at: Position) -> Option<Position> {
    let below = at.z - on_floor(ground, at).z;
    let terrain = ground
        .height_at(at.x, at.y)
        .filter(|terrain| *terrain > at.z && *terrain - at.z < below)?;
    let surface = Position { z: terrain, ..at };
    let is_open = !ground.no_stand(surface) && ground.first_solid(at, surface).is_none();
    is_open.then_some(surface)
}

/// a route point goes up by the rule of its spawner, and only for a `lifted` one
fn route_place(ground: &dyn Ground, point: Position, lifted: bool) -> Position {
    if lifted {
        placed(ground, point)
    } else {
        placed_below(ground, point)
    }
}

/// `at`, or when no mob may stand there ([`Ground::no_stand`] of a body there,
/// [`height_after_move`]), the nearest place within [`GOAL_REACH_M`] where one may, searched in
/// rings of the walk map's cell; `at` when none is near.
pub(crate) fn stand_near(ground: &dyn Ground, at: Position) -> Position {
    stand_near_where(ground, at, |_| true)
}

/// [`stand_near`] among the places `is_wanted` takes
fn stand_near_where(
    ground: &dyn Ground,
    at: Position,
    is_wanted: impl Fn(&Position) -> bool,
) -> Position {
    let stand = |place: Position| Position {
        z: height_after_move(ground, place),
        ..place
    };
    if !ground.no_stand(stand(at)) {
        return at;
    }
    // A handful of search steps.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a handful of search steps"
    )]
    let rings = (GOAL_REACH_M / FIT_STEP_M) as u32;
    (1..=rings)
        .flat_map(|ring| {
            #[allow(clippy::cast_precision_loss, reason = "a handful of search steps")]
            let reach = ring as f32 * FIT_STEP_M;
            FIT_TURNS_DEG
                .iter()
                .map(move |degrees| stand(ahead(at, turned(0.0, *degrees), reach)))
        })
        .find(|place| is_wanted(place) && !ground.no_stand(*place))
        .unwrap_or(at)
}

/// `at` on the floor of `ground` under it, or at its own height where the level has no floor
/// there. A level spawn and the route points of its spawner keep the spawner's height, and the
/// mob's body stands on the floor under it ([`placed`]).
pub(crate) fn on_floor(ground: &dyn Ground, at: Position) -> Position {
    Position {
        z: ground.floor_at(at.x, at.y, at.z).unwrap_or(at.z),
        ..at
    }
}

/// `at` on the floor nearest its height: the one under it ([`on_floor`]), or a nearer one over it
/// where a body also stands on the lower one (a bridge that climbs from the mob's height: the
/// lower floor is the ground under its deck). Where no body stands on the lower one, the upper
/// one is the top of a rock.
fn near_floor(ground: &dyn Ground, at: Position) -> Position {
    let under = on_floor(ground, at);
    let raised = Position {
        z: at.z + MAX_STEP_DOWN_M,
        ..at
    };
    let over = on_floor(ground, raised);
    if over.z - at.z < at.z - under.z && !ground.no_stand(under) {
        over
    } else {
        under
    }
}

/// Whether feet at `at` are in the solids of `area` or on them.
pub(crate) fn stood_on(at: Position, area: &Bounds) -> bool {
    area.ground_distance([at.x, at.y]) <= 0.0
        && (area.min()[2]..=area.max()[2] + FLOOR_STEP_M).contains(&at.z)
}

impl MindState {
    /// Puts its home and the points of its route on the floor where a mob may stand
    /// ([`placed`]), once. The trees' distance checks count the height of a
    /// point more than their `VerticalThreshold` over the mob: a point at its spawner's height
    /// far over the floor is never reached. Observed (live 2026-12-10, sim-3): a timber wolf of
    /// a three point spawner stood 0.39 m from its route point and 3.55 m under it, and its
    /// `ResetToHome` (Waypoint_Pos over 0.5 m, threshold 2 m) started again every 2.4 s for
    /// minutes, and a mob in its reset takes no hits (`Mobs::hurt`).
    fn fit_to_map(&mut self, ground: &dyn Ground) {
        if self.fitted {
            return;
        }
        self.fitted = true;
        let lifted = on_surface(ground, self.spawn).is_some();
        self.spawn = placed(ground, self.spawn);
        if let Some(walk) = &mut self.route {
            let fitted: Vec<Position> = walk
                .route
                .points
                .iter()
                .map(|point| route_place(ground, *point, lifted))
                .collect();
            if fitted != walk.route.points {
                walk.route = Arc::new(Route {
                    points: fitted,
                    ..(*walk.route).clone()
                });
            }
        }
    }

    /// Whether its home or a point of its route stands in `area`.
    fn lives_in(&self, area: &Bounds) -> bool {
        stood_on(self.spawn, area)
            || self
                .route
                .as_ref()
                .is_some_and(|walk| walk.route.points.iter().any(|point| stood_on(*point, area)))
    }

    /// The vision of the archetype: ambient without a target, combat with one (the slice's
    /// `m_ambientVisionProfile` and `m_combatVisionProfile`; `-1` is none). A design override of
    /// the sight replaces the ambient distance.
    fn vision(&self, ai: &MobAi, combat: bool) -> Option<(f32, f32)> {
        let arch = ai.arch(self.archetype)?;
        let profile = if combat {
            arch.combat_vision.or(arch.ambient_vision)
        } else {
            arch.ambient_vision
        }?;
        let distance = if combat {
            profile.distance_m
        } else {
            self.sight_m.unwrap_or(profile.distance_m)
        };
        (profile.angle_deg >= 0.0 && distance >= 0.0).then_some((profile.angle_deg, distance))
    }

    fn stop_moving(&mut self) {
        let motion = self.motion.take();
        if motion.is_some_and(|motion| motion.start.is_some_and(|start| start.plays())) {
            self.turn = None;
            self.root = None;
        }
        // A move's action ends with the move.
        self.open_swing = self.open_swing.filter(|swing| !swing.moving);
        self.speed_mps = 0.0;
        self.stall = None;
        self.no_way_to = None;
    }

    /// Whether `motion`, a move to its route's point, ends where the mob stands: at the end of
    /// its way to the reachable place nearest the point ([`PathPlan::walked_to_nearest`]). It
    /// takes that way, so that a next move to a point near this one searches anew.
    fn short_of_point(&mut self, motion: &Motion) -> bool {
        motion.to_waypoint && self.path.take_if(|plan| plan.walked_to_nearest()).is_some()
    }

    /// Whether its motion to `goal` has failed because it makes no way: a mob that stays within
    /// [`STALL_REACH_M`] of one place for [`STALL_MS`] searches a new way from where it stands,
    /// and a move to a place (`to_a_place`: a waypoint, its home) that stands at the end of a
    /// way that does not reach it has failed, so that its tree picks again (a move to its
    /// route's point arrives at the end of a way to the reachable place nearest the point
    /// before that, [`RouteWalk::reached`]). A move to or from its target has failed when the
    /// searches find no whole way: each retail walk node that says so has `GiveUpBehavior`
    /// `Fail`. Observed in the retail fights: 59 of 23,598 walks stood within 0.5 m for a second
    /// or longer, half of them for 1.4 s at the most, and 32 of the 59 then began a new walk.
    /// The retail server's own time is Unknown (the client has the names of its settings,
    /// `javelin-server.ai-stuck-detection-*`, and no values). Without it a move
    /// whose every step found a free side step never searched a way and went on against the
    /// solid, and a patrol mob at the end of a partial way stood for good (live 2026-11-26
    /// 01:49:18 to 01:54:40: a patrol mob of a beach camp in `PatrolMove` for 322 s with no
    /// waypoint reached and no failed move, seen walking in place against a tree). A move to a
    /// place without a way stays where it gets no nearer the place: a mob whose home is in a
    /// rock walked around the rock for good, each step a free side step, and took no hits. It
    /// fails only when a search to this place ended with no way ([`Self::no_way_to`]). A mob
    /// that a body holds on a way it has not walked keeps the way and searches again, until its
    /// searches wait the longest: a failed walk home ends the reset where the mob stands, and
    /// the retail trees start it again only past the leash (`DistanceLeash`).
    fn stalled(
        &mut self,
        ai: &MobAi,
        around: &Surroundings<'_>,
        at: Position,
        goal: Option<Position>,
        to_a_place: bool,
    ) -> bool {
        let Some(goal) = goal else {
            self.stall = None;
            return false;
        };
        let now_ms = around.now_ms;
        let straight = to_a_place && self.path.is_none();
        let stays = |from: Position| {
            let on_m = if straight {
                from.horizontal_distance(goal) - at.horizontal_distance(goal)
            } else {
                from.horizontal_distance(at)
            };
            on_m < STALL_REACH_M
        };
        match self.stall {
            Some((from, since_ms)) if stays(from) => {
                if now_ms.saturating_sub(since_ms) < STALL_MS {
                    return false;
                }
            }
            _ => {
                self.stall = Some((at, now_ms));
                return false;
            }
        }
        self.stall = Some((at, now_ms));
        tracing::debug!(x = at.x, y = at.y, z = at.z, "mob move stalled");
        let way = self.path.take();
        if to_a_place
            && way
                .as_ref()
                .is_some_and(|plan| !plan.complete && plan.walked())
        {
            return true;
        }
        if to_a_place && self.no_way_to == Some(goal) {
            let held_on = way.filter(|plan| !plan.walked());
            if held_on.is_some() && self.path_misses <= PATH_BACKOFF_DOUBLINGS {
                self.plan_way(ai, around, at, goal);
                self.path = self.path.take().or(held_on);
                return false;
            }
            self.path = self
                .resetting(ai)
                .then(|| self.trail_back(ai, around.ground, at, goal))
                .flatten();
            return self.path.is_none();
        }
        // A stall asks for a new way at once, but not while the searches find none.
        if self.path_misses == 0 {
            self.next_path_ms = 0;
        }
        let has_way = self.plan_way(ai, around, at, goal);
        if to_a_place {
            !has_way && self.no_way_to == Some(goal)
        } else {
            self.path_misses > 0
        }
    }

    /// Ends the longer wait that searches to a place far from `goal` made (a chase before the
    /// walk home).
    fn forget_other_goals(&mut self, goal: Position) {
        if self
            .missed_goal
            .is_some_and(|missed| missed.horizontal_distance(goal) > PATH_RECHECK_M)
        {
            self.path_misses = 0;
            self.missed_goal = None;
            self.next_path_ms = 0;
        }
    }

    /// A way search from `from` to `to` for `purpose`: in this step without a pool of
    /// `around` (its way), else off the tick (`None`: the answer comes in a later tick,
    /// [`TreeMind::path_answered`]). The mob's next search waits [`PATH_RETRY_MS`], longer after
    /// searches that found no whole way to about the same goal ([`Self::search_ended`]). An ask
    /// that got no answer in its life ([`PATH_ASK_LIFE`]: a full pool dropped it) counts as a
    /// search that found no way, so a full pool gets fewer asks.
    fn ask_path(
        &mut self,
        around: &Surroundings<'_>,
        purpose: PathPurpose,
        from: Position,
        to: Position,
        max_slope: Option<f32>,
    ) -> Option<Option<PathPlan>> {
        if let Some(lost) = self
            .pending_path
            .take_if(|ask| around.now_ms.saturating_sub(ask.asked_ms) >= PATH_RETRY_MS)
        {
            self.search_ended(lost.to, false);
        }
        self.forget_other_goals(to);
        let wait_ms = PATH_RETRY_MS << self.path_misses.min(PATH_BACKOFF_DOUBLINGS);
        self.next_path_ms = around.now_ms
            + if self.target.is_some() && self.wipes_out_of_reach(from) {
                // the few that end the fight by the answer do not wait longer for it
                PATH_RETRY_MS
            } else {
                wait_ms
            };
        self.reach_asked_last = purpose != PathPurpose::Way;
        let Some(paths) = around.paths else {
            let (way, end) = way_and_end(
                around.ground,
                from,
                to,
                max_slope,
                self.kind_body,
                self.off_map,
                MOB_SEARCH,
            );
            self.looked(purpose, (from, to), end);
            return Some(way);
        };
        self.pending_path = Some(PendingPath {
            id: paths.ask(
                around.entity,
                from,
                to,
                max_slope,
                self.kind_body,
                self.off_map,
            ),
            asked_ms: around.now_ms,
            purpose,
            from,
            to,
        });
        None
    }

    /// Whether its target at `to` can be reached from `at`: the last look while it holds, else a
    /// new one. A look without a way is taken again when the next search is due, also when nobody
    /// moves.
    fn reach_of(
        &mut self,
        around: &Surroundings<'_>,
        at: Position,
        to: Position,
        max_slope: Option<f32>,
    ) -> Reach {
        let is_strict = self.wipes_out_of_reach(at);
        let held = self.reach.filter(|check| check.holds(at, to));
        let looks_again =
            |check: ReachCheck| check.is_open() && self.reach_search_is_due(around.now_ms);
        if held.is_none_or(looks_again) {
            let was_reached = self
                .reach
                .is_some_and(|check| check.reach(to, is_strict) == Reach::Yes);
            let look = if reaches(around.ground, at, to, max_slope) {
                Some(Look::Straight)
            } else if self.search_reach(around, at, to, max_slope) || held.is_some() {
                None
            } else {
                Some(Look::Waits(was_reached))
            };
            if let Some(look) = look {
                self.reach = Some(ReachCheck {
                    from: at,
                    to,
                    look,
                    recheck_m: REACH_RECHECK_M,
                });
            }
        }
        self.reach
            .map_or(Reach::Unknown, |check| check.reach(to, is_strict))
    }

    /// whether it may search again for a reach that it looked for. after one for its reach the next
    /// search is for its move, which gets [`PATH_RETRY_MS`] to ask for it
    const fn reach_search_is_due(&self, now_ms: u64) -> bool {
        let move_goes_first_ms = if self.reach_asked_last {
            PATH_RETRY_MS
        } else {
            0
        };
        now_ms >= self.next_path_ms + move_goes_first_ms
    }

    /// Searches a way from `at` to its target at `to`, or to the floor under it when it is in the
    /// air: a way that ends there serves the mob's next move to it. Whether it has an answer: `false`
    /// while the last search is not [`PATH_RETRY_MS`] old or the search runs off the tick.
    fn search_reach(
        &mut self,
        around: &Surroundings<'_>,
        at: Position,
        to: Position,
        max_slope: Option<f32>,
    ) -> bool {
        let Some(floor) = around.ground.floor_at(to.x, to.y, to.z) else {
            self.reach = Some(ReachCheck {
                from: at,
                to,
                look: Look::NoFloor,
                recheck_m: REACH_RECHECK_M,
            });
            return true;
        };
        if around.now_ms < self.next_path_ms {
            return false;
        }
        let (purpose, goal) = if to.z - floor > GOAL_HEIGHT_M {
            (PathPurpose::ReachFloor, Position { z: floor, ..to })
        } else {
            (PathPurpose::Reach, to)
        };
        match self.ask_path(around, purpose, at, goal, max_slope) {
            Some(plan) => {
                self.reach_found(goal, plan);
                true
            }
            None => false,
        }
    }

    /// a way search over `from` and `to` ended: one for its reach is its new check
    fn looked(&mut self, purpose: PathPurpose, (from, to): (Position, Position), end: SearchEnd) {
        let look = match (purpose, end) {
            (PathPurpose::Way, _) => return,
            (PathPurpose::ReachFloor, SearchEnd::Whole) => Look::UnderTarget,
            _ => Look::Search(end),
        };
        self.reach = Some(ReachCheck {
            from,
            to,
            look,
            recheck_m: PATH_RECHECK_M,
        });
    }

    /// Takes the way of a reach search to `to`: one that ends at the target is the way to walk.
    fn reach_found(&mut self, to: Position, plan: Option<PathPlan>) {
        let plan = plan.filter(|plan| plan.complete);
        self.search_ended(to, plan.is_some());
        self.path = plan.or_else(|| self.path.take());
    }

    /// whether its tree ends the fight for all when its target is out of reach for long
    fn wipes_out_of_reach(&self, at: Position) -> bool {
        match self.out_of_reach {
            OutOfReach::NoWipe => false,
            OutOfReach::Wipe => true,
            OutOfReach::WipeAtHome => at.horizontal_distance(self.spawn) <= AT_HOME_M,
        }
    }

    /// Counts the time out of reach after a look with the answer `reach`.
    fn count_reach(&mut self, reach: Reach, at: Position, now_ms: u64) {
        match reach {
            Reach::Yes => {
                self.reachable_ms = Some(now_ms);
                self.unsure_ms = None;
            }
            Reach::Unknown => {
                self.unsure_ms.get_or_insert(now_ms);
            }
            Reach::No => {
                if let Some(from_ms) = self.unsure_ms.take()
                    && self.wipes_out_of_reach(at)
                {
                    let unsure_ms = now_ms.saturating_sub(from_ms);
                    self.reachable_ms = self.reachable_ms.map(|last_ms| last_ms + unsure_ms);
                }
            }
        }
    }

    /// How long its target is out of reach. The time stands still while it does not know; a mob that
    /// starts no wipe counts it later, after [`LONGEST_PATH_WAIT_MS`] at the latest, so that it chases
    /// no longer than one wait for a search.
    fn unreached_ms(&self, at: Position, now_ms: u64) -> Option<u64> {
        let stands_from_ms = self.unsure_ms.filter(|from_ms| {
            self.wipes_out_of_reach(at) || now_ms.saturating_sub(*from_ms) < LONGEST_PATH_WAIT_MS
        });
        let until_ms = stands_from_ms.unwrap_or(now_ms);
        self.reachable_ms
            .map(|last_ms| until_ms.saturating_sub(last_ms))
    }

    /// A way search to `goal` ended: one that `found` a whole way ends the longer waits, one
    /// that found none makes the next wait longer ([`PATH_BACKOFF_DOUBLINGS`]).
    fn search_ended(&mut self, goal: Position, found: bool) {
        if found {
            self.path_misses = 0;
            self.missed_goal = None;
        } else {
            self.path_misses = self.path_misses.saturating_add(1);
            self.missed_goal = Some(goal);
        }
    }

    /// A way from `at` to `goal` when the straight move failed ([`Self::way_found`]). `false`
    /// when no way is found or the last search is not [`PATH_RETRY_MS`] old; `true` too while
    /// the mob waits for its search off the tick.
    fn plan_way(
        &mut self,
        ai: &MobAi,
        around: &Surroundings<'_>,
        at: Position,
        goal: Position,
    ) -> bool {
        if around.now_ms < self.next_path_ms {
            return self
                .pending_path
                .is_some_and(|pending| pending.purpose == PathPurpose::Way);
        }
        let max_slope = ai.arch(self.archetype).and_then(|arch| arch.max_slope_deg);
        match self.ask_path(around, PathPurpose::Way, at, goal, max_slope) {
            Some(plan) => self.way_found(ai, around.ground, at, goal, plan),
            None => true,
        }
    }

    /// Takes the way a search from `from` found to `goal`. A mob on its way home with no way
    /// found over the walk map goes off the map: its next search and its moves are without the
    /// map until its reset ends (the map never holds a mob away from its home). With no way found
    /// without the map either, it walks its trail of the way out back. A move to its route's
    /// point whose search found no step nearer the point stands at the reachable place nearest
    /// it ([`PathPlan::standing`]): the search found that the lynx of the five point spawner at
    /// (8347.27, 3777.97) stood there, 1.9 to 2.2 m from its p4, on each of its rounds (real
    /// level test 2026-12-07). Whether it has a way, or searches on.
    fn way_found(
        &mut self,
        ai: &MobAi,
        ground: &dyn Ground,
        from: Position,
        goal: Position,
        plan: Option<PathPlan>,
    ) -> bool {
        let complete = plan.as_ref().is_some_and(|plan| plan.complete);
        self.search_ended(goal, complete);
        if !complete && !self.off_map && self.resetting(ai) {
            self.off_map = true;
            self.next_path_ms = 0;
            self.path = None;
            return true;
        }
        let trail = (!complete && self.resetting(ai))
            .then(|| self.trail_back(ai, ground, from, goal))
            .flatten();
        self.no_way_to = (!complete).then_some(goal);
        let plan = trail.or(plan);
        let to_waypoint = self.motion.is_some_and(|motion| motion.to_waypoint);
        self.path = plan.or_else(|| to_waypoint.then(|| PathPlan::standing(from, goal)));
        self.path.is_some()
    }

    /// The way of a mob at `from` back over its trail and on to `goal`, without the walk map. It
    /// starts at the earliest place of the trail within [`DETOUR_LEG_M`] that a straight line
    /// over the floors reaches at the height of the place, not at one behind a wall or on another
    /// floor. The places it passes leave the trail ([`Self::keep_trail`]), so a walk that a body
    /// stopped goes on where it was. With no such place it goes to the last one, once. `None`
    /// without a trail.
    fn trail_back(
        &mut self,
        ai: &MobAi,
        ground: &dyn Ground,
        from: Position,
        goal: Position,
    ) -> Option<PathPlan> {
        let max_slope = ai.arch(self.archetype).and_then(|arch| arch.max_slope_deg);
        let ground = OffMap(ground);
        let reached = |place: &Position| {
            place.horizontal_distance(from) <= DETOUR_LEG_M
                && floor_line(&ground, from, *place, max_slope)
                    .is_some_and(|end| (end.z - place.z).abs() < FLOOR_STEP_M)
        };
        let back = if let Some(first) = self.trail.iter().position(reached) {
            self.trail.truncate(first + 1);
            self.trail.clone()
        } else {
            std::mem::take(&mut self.trail)
        };
        if back.is_empty() {
            return None;
        }
        Some(PathPlan {
            goal,
            from,
            points: back.into_iter().rev().chain([goal]).collect(),
            next: 0,
            complete: true,
            held_by_radius: false,
            off_map: self.off_map,
            narrow: false,
            leg_look: None,
        })
    }

    /// What the stealth of `player` takes off the mob's senses; `None` when it has none.
    fn stealth_of(&self, player: u64) -> Option<StealthSenses> {
        self.stealth_senses
            .filter(|_| self.stealthed.contains(&player))
    }

    /// How near `player` is noticed at any bearing, and in the sight cone of `distance_m`.
    /// Inferred: a stealthed one is not noticed at any bearing from farther than in the cone
    /// (the least distance of the server's `ai-perception-vision-distance-minimum-for-stealth`
    /// is Unknown).
    fn sight_of(&self, player: u64, distance_m: f32) -> (f32, f32) {
        self.stealth_of(player)
            .map_or((IMMEDIATE_VICINITY_M, distance_m), |senses| {
                let sight_m = distance_m + senses.sight_m;
                (sight_m.min(IMMEDIATE_VICINITY_M), sight_m)
            })
    }

    /// The players of `seen` that the mob at `at` hears at `now_ms`: those that moved
    /// ([`HEARD_SPEED_MPS`]) or sprinted ([`SPRINT_NOISE_MPS`]) within the radius of that noise
    /// in `hearing`, since it last placed them at least [`HEARING_SAMPLE_MS`] ago. A player it
    /// places for the first time is not heard yet. Observed (retail): outside the sight cone 95 to
    /// 100 % of the moving players up to 3.75 m woke a plain mob (radii 3 and 4 m), 20 to 40 %
    /// farther out, with no step at 6 m; spring stags (10 and 20 m) woke at 14 to 18 m.
    fn hears(&mut self, hearing: Hearing, at: Position, seen: &[Seen], now_ms: u64) -> Vec<u64> {
        let farthest_m = hearing.moving_m.max(hearing.sprinting_m);
        // a player so near is noticed anyway
        if farthest_m <= IMMEDIATE_VICINITY_M {
            return Vec::new();
        }
        let near = |player: &&Seen| player.position.horizontal_distance(at) <= farthest_m;
        self.heard
            .retain(|(entity, ..)| seen.iter().filter(near).any(|p| p.entity == *entity));
        let mut heard = Vec::new();
        for player in seen.iter().filter(near) {
            let Some(place) = self
                .heard
                .iter()
                .position(|(entity, ..)| *entity == player.entity)
            else {
                self.heard.push((player.entity, player.position, now_ms));
                continue;
            };
            let (_, from, since_ms) = self.heard[place];
            let elapsed_ms = now_ms.saturating_sub(since_ms);
            if elapsed_ms < HEARING_SAMPLE_MS {
                continue;
            }
            // A time of about half a second.
            #[allow(clippy::cast_precision_loss, reason = "a time of about half a second")]
            let speed_mps =
                from.horizontal_distance(player.position) / (elapsed_ms as f32 / MS_PER_S);
            let stealth = self.stealth_of(player.entity);
            let radius_m = stealth.map_or(0.0, |senses| senses.hearing_m)
                + if speed_mps >= SPRINT_NOISE_MPS {
                    hearing.sprinting_m
                } else {
                    hearing.moving_m
                };
            if speed_mps >= HEARD_SPEED_MPS && player.position.horizontal_distance(at) <= radius_m {
                heard.push(player.entity);
            }
            self.heard[place] = (player.entity, player.position, now_ms);
        }
        heard
    }

    /// Keeps the mob's place `at` in its trail while it fights (each [`TRAIL_STEP_M`]). On its
    /// way home the trail ends before the place it stands at.
    fn keep_trail(&mut self, ai: &MobAi, at: Position) {
        if self.resetting(ai) {
            if let Some(stands) = self.trail.iter().position(|place| {
                place.horizontal_distance(at) <= WAYPOINT_REACHED_M
                    && (place.z - at.z).abs() < FLOOR_STEP_M
            }) {
                self.trail.truncate(stands);
            }
            return;
        }
        if self.target.is_none() {
            return;
        }
        if self
            .trail
            .last()
            .is_some_and(|last| last.horizontal_distance(at) < TRAIL_STEP_M)
        {
            return;
        }
        self.trail.push(at);
        if self.trail.len() > TRAIL_MAX {
            let mut keep = false;
            self.trail.retain(|_| {
                keep = !keep;
                keep
            });
        }
    }

    /// whether its collision with characters is off at `now_ms`
    fn passes_bodies(&self, now_ms: u64) -> bool {
        self.body.passes_players
            || self
                .collision_off_ms
                .iter()
                .any(|(from, to)| (*from..*to).contains(&now_ms))
    }

    /// keeps when its collision with characters was off, for the clients show it later
    fn note_passing(&mut self, now_ms: u64, last_ms: u64) {
        if self.passes_bodies(now_ms) {
            let from = self
                .passed_ms
                .filter(|(_, to)| *to >= last_ms)
                .map_or(now_ms, |(from, _)| from);
            self.passed_ms = Some((from, now_ms));
        }
    }

    /// An action puts status effect `effect` on the mob, for the world to hold, or takes it off,
    /// also when its slice gave it (`AI_Enable_Stagger`).
    fn change_effect(&mut self, effect: NameId, change: EffectChange) {
        if matches!(change, EffectChange::Off(_)) {
            self.statuses.retain(|known| *known != effect);
        }
        self.status_changes.push((effect, change));
    }

    /// The move that a dead mob plays is over: it falls.
    fn end_last_move(&mut self, now_ms: u64) {
        self.last_move = false;
        self.engine_move = None;
        self.end_attack(now_ms);
        self.shown = None;
        self.own_move = None;
    }

    /// The attack it plays ends at `now_ms`: its damage windows, its homing clips, its root motion,
    /// the things that its clips hold and the changes of its body that are still to come with it.
    /// The body it wears stays, and a move that the engine plays goes on (a stun does not end a
    /// stagger) and keeps its changes.
    fn end_attack(&mut self, now_ms: u64) {
        self.end_triggers(TriggerOf::Tree);
        self.worn.settle(now_ms);
        if self.engine_move.is_none() {
            self.worn.due.clear();
        }
        self.windows.clear();
        let held = self.held_things.drain(..);
        self.let_go.extend(held.map(|thing| thing.asset));
        self.open_swing = None;
        self.collision_off_ms.clear();
        self.homing.clear();
        self.root = None;
        self.cancel_leap(now_ms);
        self.rest_beam_bones();
    }

    /// a leap that has not left the ground never does; one in the air still lands
    fn cancel_leap(&mut self, now_ms: u64) {
        self.leap = self.leap.filter(|leap| now_ms >= leap.takeoff_ms());
    }

    /// the move that a walk shows runs its triggers; one that goes on starts none anew
    fn begin_shown_triggers(&mut self, ai: &MobAi, tags: &[NameId], now_ms: u64) {
        let Some(action) = self.shown.map(|shown| shown.action) else {
            return;
        };
        let goes_on = |run: &TriggerRun| run.of == TriggerOf::Tree && run.action == action;
        if !self.trigger_runs.iter().any(goes_on) {
            self.begin_triggers(ai, tags, (TriggerOf::Tree, action), now_ms);
        }
    }

    /// what `of` plays ends: no branch of its triggers comes on any more
    fn end_triggers(&mut self, of: TriggerOf) {
        self.trigger_runs.retain(|run| run.of != of);
    }

    /// `of` starts `action` at `now_ms` on a mob with the tags `tags`: from now on its triggers run
    /// ([`TreeMind::follow_triggers`]). a tree and a reaction play one action at a time
    fn begin_triggers(
        &mut self,
        ai: &MobAi,
        tags: &[NameId],
        (of, action): (TriggerOf, u32),
        now_ms: u64,
    ) {
        if of != TriggerOf::Engine {
            self.end_triggers(of);
        }
        let cage = ai.cage_action(action);
        let Some(cage) = cage.filter(|cage| !cage.triggers.is_empty()) else {
            return;
        };
        self.trigger_runs.push(TriggerRun {
            of,
            action,
            started_ms: now_ms,
            looked_ms: now_ms,
            markers_ms: marker_starts_ms(ai, tags, cage, now_ms),
            on: vec![false; cage.triggers.len()],
        });
    }

    /// One step at `now_ms` of the homing clips and the root motion of the action it plays, for
    /// a mob at `at` whose target stands at `target`; a `rooted` mob only turns. A mob that its
    /// tree moves is neither homed nor moved by its root (the move steers it).
    ///
    /// The root moves the mob in the steps that no homing clip moves it, by the same floor rule
    /// (`floor_line` on its ground: no solid, no ledge, no place the walk map closes); a step the
    /// floor stops ends the root motion, and a step stops where its body meets its target's or a
    /// near player's ([`Self::clear_of`]), as a homing clip's does. Live 2026-12-25 02:09:10: a hound's
    /// homing bite went from 2.93 to 0.12 m of the player's middle. Inferred from the retail knife attacks of the chaplain
    /// (`Playthrough_Part_01`, `Attack_Close_1H_Knife_01`): in 3 of its 5 starts the body went
    /// 1.06 to 2.08 m in its homing clip's move (from 0.15 s, over 0.33 to 0.5 s), then drifted
    /// 0.5 to 0.8 m more at the slow pace of its root up to 0.8 to 1.3 s; a homing move that also
    /// took the root's step would overshoot the clip's `MoveToDistance`.
    #[allow(
        clippy::too_many_arguments,
        reason = "the mob, its target, the players near it and the step"
    )]
    fn home_in(
        &mut self,
        ai: &MobAi,
        at: &mut Position,
        target: Option<Position>,
        players: &[Seen],
        ground: &dyn Ground,
        now_ms: u64,
        rooted: bool,
    ) {
        // a rooted mob does not take off
        if rooted {
            self.cancel_leap(now_ms);
        }
        // in the air the leap carries the body, over every floor, solid and closed place
        if let Some(leap) = self.leap
            && let Some(place) = leap.place(now_ms)
        {
            self.homing.clear();
            self.root = None;
            (*at, self.yaw) = (place, leap.yaw());
            self.turned = true;
            if leap.landed(now_ms) {
                self.leap = None;
            }
            return;
        }
        // The start of a walk moves by its root ([`walk_start`]).
        if self.motion.is_some_and(|motion| motion.start.is_none()) {
            // The steps that the move takes pass by the root.
            if let Some(run) = self.root.as_mut() {
                run.step(now_ms, self.yaw);
            }
            return;
        }
        let max_slope = ai.arch(self.archetype).and_then(|arch| arch.max_slope_deg);
        let crosses = self.crossing.is_some();
        let floor = |from: Position, to: Position| {
            let end = stand_after_move(ground, floor_line(ground, from, to, max_slope)?);
            // A lunge takes it out of the closed cells that it walks over, not further in.
            let stays_in = crosses && ground.closed_by_walk_map(end);
            Some(if stays_in { from } else { end })
        };
        let mut body = Body {
            position: *at,
            yaw: self.yaw,
        };
        let mut homing = std::mem::take(&mut self.homing);
        mob_homing::step(
            &mut homing,
            now_ms,
            &mut body,
            target,
            rooted,
            |from, to| {
                let goal = self.clear_of(from.position, to, target, players, from.yaw, now_ms);
                floor(from.position, goal)
            },
        );
        self.homing = homing;
        let homed = body.position != *at;
        if let Some(run) = self.root.as_mut() {
            let [east, north] = run.step(now_ms, body.yaw);
            let step = Position {
                x: body.position.x + east,
                y: body.position.y + north,
                z: body.position.z,
            };
            let goal = self.clear_of(body.position, step, target, players, body.yaw, now_ms);
            let moves = goal.horizontal_distance(body.position) > ROOT_STEP_EPSILON_M;
            if !rooted && !homed && moves {
                match floor(body.position, goal) {
                    Some(end) => body.position = end,
                    None => self.root = None,
                }
            }
        }
        if body
            != (Body {
                position: *at,
                yaw: self.yaw,
            })
        {
            *at = body.position;
            self.yaw = body.yaw;
            self.turned = true;
        }
    }

    /// The end of its step from `from` to `to`, facing `yaw` after it, with its target at
    /// `target`: its body stops where it meets the target's ([`short_of_target`] of its body's
    /// middle, [`body_centre`], and its middle line when it lies along it, at its body's radius
    /// at its model's scale plus the player's).
    /// Observed: over 699 retail attack starts within 3 m of the own player (13 ledgers,
    /// 2026-11-26), the least distance between the mob and the player in the attack was p1 0.67,
    /// p5 0.79, p10 0.82 and p50 1.01 m (the sailors' collider radius is 0.41 m, the player's
    /// 0.41 m); in 1,221 retail ledgers the own player stood 0.35 to 0.43 m (p1) beyond the
    /// body of the wolf, the stag and the alligators at their scale (findings 2026-12-11, mob
    /// recheck); live 2026-12-11 (section 18) an alligator of 1 m came to 0.79 m of the player's
    /// middle, inside its body. Live 2026-11-30 16:55:54 to 16:56:03: our beach boar ended its
    /// charge 0.04 m from the player, went on 5 m past it and gored from 0.21 and 0.34 m.
    fn short_of(&self, from: Position, to: Position, target: Position, yaw: f32) -> Position {
        let scale = self.scale;
        let body = self.body.worn(self.worn.now);
        let middle_to_place = body.offset_m.map(|metres| -metres * scale);
        short_of_target(
            from,
            to,
            body_centre(target, yaw, middle_to_place),
            to_world(yaw, body.half_line_m.map(|metres| metres * scale)),
            body.radius_m * scale + PLAYER_RADIUS_M,
        )
    }

    /// The end of its step from `from` to `to`, facing `yaw` after it, with its target at
    /// `target` and the players `players` near it: its body stops where it meets its target's
    /// ([`Self::short_of`]) and where it meets the body of each player whose capsule its own
    /// reaches in height. Observed: the creature filter `AICharacterCollider` collides with
    /// `Character`, the player's filter (`sharedassets/physics/default.collisionfilters`); in
    /// 29,150 retail samples of the damned swordsman standing still the own player stood p1
    /// 0.34 m beyond its body and inside it 0.3% of the time (findings 2026-12-11, mob
    /// recheck). Live 2026-12-12 02:46:37 and 02:46:47 our swordsmen strafed to 0.75 and 0.30 m
    /// of the player's middle, and 397 of the 477 pull-backs of 0.3 m or more of that fight put
    /// the player nearer the swordsman than its client had it: the client kept its player out
    /// of the body that the server had walked into it.
    ///
    /// no body stops it while a `DisableCollision` clip has its collision with characters off.
    /// Observed (retail, 1,030 ledgers): attacks with the clip end 0.3 m or more in the player in
    /// 19.6% of 443 cases, the others in 2.5% of 15,814 (findings 2026-12-24, mob body collision)
    ///
    /// no body stops a flight to its picked point either. Observed: in 1,476 retail recordings 78
    /// of 94 walks that met a player kept 80% or more of their speed, and an elk at 9.8 m/s ran
    /// straight through a player that stood still. one kind of bison picks its point on the
    /// player's side, and would stand against the player for good. other walks still stop
    fn clear_of(
        &self,
        from: Position,
        to: Position,
        target: Option<Position>,
        players: &[Seen],
        yaw: f32,
        now_ms: u64,
    ) -> Position {
        let flees = self
            .motion
            .is_some_and(|motion| matches!(motion.kind, MotionKind::Flight { .. }));
        if flees || self.passes_bodies(now_ms) {
            return to;
        }
        let reached = players
            .iter()
            .map(|player| player.position)
            .filter(|place| self.reaches_in_height(from, *place));
        target
            .into_iter()
            .chain(reached)
            .fold(to, |end, body| self.short_of(from, end, body, yaw))
    }

    /// Whether its capsule at `at` reaches the height of a player's body at `place`.
    fn reaches_in_height(&self, at: Position, place: Position) -> bool {
        place.z <= at.z + DEFAULT_MOB_CAPSULE.height_m
            && place.z + CapsuleShape::Default.height_m() >= at.z
    }

    fn motion_goal(&self) -> Option<Position> {
        match self.motion?.kind {
            MotionKind::To(goal) => Some(goal),
            MotionKind::Follow { goal, .. } => goal.map(|(point, _)| point),
            MotionKind::Flight { goal, .. } => goal,
            MotionKind::Strafe { .. } | MotionKind::Away => None,
        }
    }

    /// Where a mob at `at` that flees its target at `target_at`, else where it was last hit,
    /// steers to ([`MotionKind::Away`]): [`FLEE_AHEAD_M`] on, straight away from it. `None` when
    /// it has fled past the distance of its ambient vision (none: at once), or has nothing to
    /// flee.
    fn flight_goal(
        &self,
        ai: &MobAi,
        at: Position,
        target_at: Option<Position>,
    ) -> Option<Position> {
        let from = target_at.or(self.last_damage)?;
        let far_m = self.vision(ai, false).map_or(0.0, |(_, distance)| distance);
        (at.horizontal_distance(from) < far_m)
            .then(|| ahead(at, yaw_toward(from, at), FLEE_AHEAD_M))
    }

    /// How many stacks of `effect` it holds: those of the world's effects `held`, or one that its
    /// slice or its tree put on before the world held it.
    fn effect_stacks(&self, ai: &MobAi, held: Option<&HeldEffects>, effect: &str) -> u32 {
        let own = self
            .statuses
            .iter()
            .any(|status| ai.name(*status).eq_ignore_ascii_case(effect));
        held.map_or(0, |held| held.effect_stacks(effect))
            .max(u32::from(own))
    }

    /// Whether the mob is in a leash reset (it walks home and sees no player).
    fn resetting(&self, ai: &MobAi) -> bool {
        self.statuses.iter().any(|status| {
            Some(*status) == ai.names.reset || Some(*status) == ai.names.reset_no_heal
        })
    }

    /// the `Target_Vitals_State` of `player`
    fn life_of(&self, player: u64) -> i64 {
        if self.dead == Some(player) {
            DEAD_VITALS_STATE
        } else if self.downed.contains(&player) {
            DOWNED_VITALS_STATE
        } else {
            ALIVE_VITALS_STATE
        }
    }

    /// Picks the target by a rule of our own (Inferred), not by the points of the slice's
    /// targeting profile: where the two differ, this rule names the retail target far more often
    /// (first picks with no damage done: 708 of 1,037 against 117 for the points multiplied and
    /// 147 summed; `default_ranged` would take the farthest player and retail took the nearest;
    /// findings `2026-12-24-mob-target-choice.md`). A mob in a leash reset has none (it walks
    /// home); a target is kept while the mob may see it (the sim's wake radius), and while locked
    /// (`LockTargetSelection`); else the top threat that it may see; else, for a mob that is not
    /// `passive`, the nearest player in its ambient vision cone (the slice profile: the angle from
    /// its facing to each side, and its distance).
    ///
    /// a target who falls (down or dead) is kept while there is nobody else, or while the tree
    /// locks it, and nobody picks a fallen player anew. Observed (`fallen.py`, 651 falls of the
    /// recorded player): with no other player near, 394 of 453 drops came in the last second
    /// before that player was back, up to 30 s after the fall; with others near, 91 of 174 came
    /// within 3 s, and the 9 of them with a known time of death all came before it. New picks of
    /// him (`fallenpicks.py`): 21 in 8,158 s fallen, 24,603 in 174,368 s alive
    ///
    /// The combat vision distance does not end a chase (Observed, `aggro/chase.py` over the 19
    /// MSQ ledgers, 2026-11-12: of 147 retail mobs that walked home alive, half still ran at the
    /// player when it was 28.6 m or more away, a quarter at 40.1 m or more, for example a
    /// skeleton at 70.5 m in MSQ13-lv56 before its walk home at 1,211,901 ms and a boar at 56 m
    /// in MSQ5-lv25 before 1,343,598 ms; both slices have a 30 m combat vision). The walk home
    /// came 60 to 80 m from the mob's first place in 76 of the 147 (median 66.7 m): the tree's
    /// `DistanceLeash` on `CombatLeashDistance` (70 m on most slices) ends the chase, so the
    /// held target is kept to it.
    ///
    /// The cone's angle is the slice's `m_visionAngle` from the facing to each side, not the
    /// cone's full width (Observed, `aggro/hazard.py`, 2026-11-12: the mobs of a 75 deg / 12 m
    /// profile alerted 3.8 to 12 m away at 37.5 to 75 deg from their facing 7 times in 193 s of
    /// exposure there, at 75 to 120 deg once in 269 s and at 120 to 180 deg never in 318 s (with
    /// the full-width reading, a cone of 37.5 deg to each side, the 7 could not be); the
    /// 50 deg / 18 m mobs alerted
    /// at 37.5 to 60 deg 3 times and never at 60 to 180 deg within 18 m).
    fn perceive(
        &mut self,
        ai: &MobAi,
        at: Position,
        passive: bool,
        around: &Surroundings<'_>,
    ) -> Perceived {
        let combat = self.vision(ai, true);
        let open: Vec<Seen> = around
            .seen
            .iter()
            .filter(|player| !self.spared.contains(&player.entity))
            .copied()
            .collect();
        let open = if self.resetting(ai) { Vec::new() } else { open };
        let (fallen, seen): (Vec<Seen>, Vec<Seen>) = open
            .into_iter()
            .partition(|player| self.life_of(player.entity) != ALIVE_VITALS_STATE);
        let seen = seen.as_slice();
        let near = |entity: u64| seen.iter().find(|player| player.entity == entity).copied();
        let (had, had_reason) = (self.target, self.target_reason);
        let kept = fallen.into_iter().find(|player| had == Some(player.entity));
        if self.target.is_some_and(|target| near(target).is_none())
            && !(self.locked && kept.is_some())
        {
            self.target = None;
            self.target_reason = Some(TargetReason::OutOfSight);
        }
        if !(self.locked && self.target.is_some()) {
            while let Some(top) = self.threat.top(around.now_ms) {
                if near(top).is_some() {
                    if self.target != Some(top) {
                        self.target_reason = Some(TargetReason::Threat);
                    }
                    self.target = Some(top);
                    break;
                }
                self.threat.forget(top);
            }
        }
        if self.target.is_none()
            && !passive
            && let Some((angle_deg, distance_m)) = self.vision(ai, false)
        {
            let heard = ai
                .arch(self.archetype)
                .and_then(|arch| arch.hearing)
                .map(|hearing| self.hears(hearing, at, seen, around.now_ms))
                .unwrap_or_default();
            let yaw = self.yaw;
            let in_sight = |player: &Seen| {
                let distance = player.position.horizontal_distance(at);
                let bearing = yaw_gap(yaw, yaw_toward(at, player.position)).abs();
                let (vicinity_m, distance_m) = self.sight_of(player.entity, distance_m);
                distance <= vicinity_m
                    || (distance <= distance_m && bearing.to_degrees() <= angle_deg)
            };
            let noticed = seen
                .iter()
                .filter(|player| in_sight(player) || heard.contains(&player.entity))
                .min_by(|a, b| {
                    let da = a.position.horizontal_distance(at);
                    let db = b.position.horizontal_distance(at);
                    da.total_cmp(&db).then(a.entity.cmp(&b.entity))
                });
            let noticed = noticed.map(|player| (player.entity, in_sight(player)));
            self.target = noticed.map(|(player, _)| player);
            self.target_reason = noticed
                .map(|(_, seen)| {
                    if seen {
                        TargetReason::Sight
                    } else {
                        TargetReason::Hearing
                    }
                })
                .or(self.target_reason);
        }
        let kept = kept.filter(|_| self.target.is_none() || self.target == had);
        if kept.is_some() {
            (self.target, self.target_reason) = (had, had_reason);
        }
        if self.target.is_some() && had.is_none() {
            // The fight takes over from the damage reaction (Inferred).
            self.last_damage = None;
        }
        if self.target != had {
            // The time since the target was reachable counts from its pick (module notes).
            // Counted from the sim's start, a target out of reach at its first sight sent the
            // mob home at once: `UnreachableTargetLeash` (node 239, `Time_Since_Target_Reachable
            // > 6`) took the risen of archetype 530 home 4.47 m from its spawn by `LeashOrDie`
            // (node 219) again and again, `since_reachable_ms=None` (live 2026-11-12 13:23:58).
            self.reachable_ms = self.target.map(|_| around.now_ms);
            self.target_places.clear();
            self.unsure_ms = None;
        }
        let max_slope = ai.arch(self.archetype).and_then(|arch| arch.max_slope_deg);
        let target = kept.or_else(|| self.target.and_then(near)).map(|player| {
            let position = self.manual.unwrap_or(player.position);
            let known = self.known_place(around.now_ms, position);
            self.target_known_at = Some(known);
            let distance_m = known.horizontal_distance(at);
            let gap = yaw_gap(self.yaw, yaw_toward(at, known));
            let reach = if position.horizontal_distance(at) <= CLOSE_TARGET_M {
                Reach::Yes
            } else {
                self.reach_of(around, at, position, max_slope)
            };
            self.count_reach(reach, at, around.now_ms);
            TargetView {
                position,
                distance_m,
                angle_deg: gap.to_degrees(),
                visible: combat.is_none_or(|(_, distance)| distance_m <= distance),
                reachable: reach == Reach::Yes,
                facing: player.facing,
            }
        });
        self.target_at = target.map(|target| target.position);
        if target.is_none() {
            self.target_known_at = None;
            self.reachable_ms = None;
            self.unsure_ms = None;
        }
        let nearest_m = around
            .seen
            .iter()
            .map(|player| player.position.horizontal_distance(at))
            .fold(f32::INFINITY, f32::min);
        Perceived { target, nearest_m }
    }

    /// The place its target had [`SEEN_LATE_MS`] ago, straight between two steps; a new target's
    /// first place until then. `position` is where it stands now.
    fn known_place(&mut self, now_ms: u64, position: Position) -> Position {
        self.target_places.push_back((now_ms, position));
        let then = now_ms.saturating_sub(SEEN_LATE_MS);
        while self.target_places.get(1).is_some_and(|next| next.0 <= then) {
            self.target_places.pop_front();
        }
        match (self.target_places.front(), self.target_places.get(1)) {
            (Some(&(from_ms, from)), Some(&(to_ms, to))) if from_ms < then => {
                // Milliseconds between two steps.
                #[allow(clippy::cast_precision_loss, reason = "milliseconds between two steps")]
                let share = (then - from_ms) as f32 / (to_ms - from_ms) as f32;
                Position {
                    x: from.x + (to.x - from.x) * share,
                    y: from.y + (to.y - from.y) * share,
                    z: from.z + (to.z - from.z) * share,
                }
            }
            (Some(&(_, first)), _) => first,
            (None, _) => position,
        }
    }

    /// The world view of this state.
    fn view<'a>(&'a self, ai: &'a MobAi, at: Position, now_ms: u64, passive: bool) -> View<'a> {
        View {
            ai,
            state: self,
            at,
            now_ms,
            passive,
            target: None,
            health_share: self.health_share,
            ground: None,
            picks: Cell::new(self.picks),
            node_picks: RefCell::new(self.node_picks.clone()),
            scope: RefCell::new(self.trackers.clone()),
            others: Others::NONE,
            held: None,
        }
    }

    /// Whom its action or move acts on now, when that is a node's pick and not its target.
    fn acted_on(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        others: Others<'_>,
    ) -> Option<Vec<ActedOn>> {
        if let Some(called_at) = self.call.as_ref().and_then(|call| call.at) {
            let player = others.seen.iter().find(|seen| seen.entity == called_at);
            let foe = player.map(|player| (player.position, false));
            let mob = || others.mobs.iter().find(|mob| mob.entity == called_at);
            let (position, ally) = foe.or_else(|| mob().map(|mob| (mob.position, true)))?;
            return Some(vec![ActedOn {
                entity: called_at,
                position,
                ally,
            }]);
        }
        let aim = self.aim?;
        self.picked_by(ai, at, now_ms, (aim.node, others))
    }

    /// whom the pick of `node` gives now; `None`: the mob's own target
    fn picked_by(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        (node, others): (NodeId, Others<'_>),
    ) -> Option<Vec<ActedOn>> {
        let mut view = self.view(ai, at, now_ms, false);
        view.others = others;
        let targets = view.acted_on(node);
        let (picks, node_picks) = (view.picks.get(), view.node_picks.into_inner());
        self.picks = picks;
        self.node_picks = node_picks;
        targets
    }

    /// The tags after `operations` (`UpdateNWTags`: add or remove each tag); `None` when a
    /// strict operation changes nothing (Inferred from `PerformStrictOperation`: a strict add of a
    /// tag the mob has, or a strict remove of one it lacks, fails the node).
    fn tags_after<'a>(
        &self,
        operations: impl IntoIterator<Item = &'a TagOperation>,
    ) -> Option<Vec<NameId>> {
        let mut tags = self.nw_tags.clone();
        for operation in operations {
            let has = tags.contains(&operation.tag);
            if operation.strict && has == operation.add {
                return None;
            }
            if operation.add && !has {
                tags.push(operation.tag);
            } else if !operation.add {
                tags.retain(|tag| *tag != operation.tag);
            }
        }
        Some(tags)
    }

    /// what a clip of slice asset `asset` brings to `place` of the mob at `at`
    fn brought(&self, at: Position, asset: [u8; ASSET_ID_LEN], place: ComesTo) -> BroughtThing {
        let (at, yaw_rad) = match place {
            ComesTo::Place(place) => (
                turned_off(at, self.yaw, place.at.map(|along| along * self.scale)),
                self.yaw + place.yaw_rad,
            ),
            ComesTo::Target => (self.target_at.unwrap_or(at), self.yaw),
        };
        BroughtThing { asset, at, yaw_rad }
    }

    /// Fires the damage, ranged and spell windows of mob `entity` at `at` that are due at
    /// `now_ms`: each at every one of `acted_on`, else at its target. A damage window hits no
    /// ally: an action that acts on one (a leap to the middle of the arena) strikes the mob's
    /// target.
    fn fire_windows(
        &mut self,
        ai: &MobAi,
        (entity, at): (u64, Position),
        now_ms: u64,
        acted_on: Option<&[ActedOn]>,
        thought: &mut Thought,
    ) {
        let (due, later): (Vec<Window>, Vec<Window>) = self
            .windows
            .drain(..)
            .partition(|window| now_ms >= window.at_ms);
        self.windows = later;
        let Some(arch) = ai.arch(self.archetype) else {
            return;
        };
        let table = arch.damage_table_id.map(|table| ai.name(table).to_owned());
        let weapon = arch.weapon_item.map(|item| ai.name(item).to_owned());
        let own = self.target.zip(self.target_at);
        let placed = |targets: &[ActedOn]| -> Vec<(u64, Position)> {
            targets
                .iter()
                .map(|target| (target.entity, target.position))
                .collect()
        };
        let cast_at = acted_on.map_or_else(|| own.into_iter().collect(), placed);
        let foes = acted_on.filter(|targets| !targets.iter().any(|target| target.ally));
        // With no target of its own, its structure attack strikes its objective.
        let struck = foes.map_or_else(
            || {
                own.or_else(|| {
                    self.attack_objective
                        .map(|(objective, place)| (objective, place.root))
                })
                .into_iter()
                .collect()
            },
            placed,
        );
        for window in due {
            match window.act {
                WindowAct::Call(order) => thought.calls.push(order),
                WindowAct::Bring { thing, place, held } => {
                    thought.things.push(self.brought(at, thing.asset, place));
                    self.held_things.extend(held.then_some(thing));
                }
                WindowAct::LetGo(asset) => {
                    let mut held = self.held_things.iter();
                    if let Some(index) = held.position(|own| own.asset == asset) {
                        self.held_things.remove(index);
                        thought.let_go.push(asset);
                    }
                }
                WindowAct::BringCreature(asset, place) => {
                    thought.creatures.push(self.brought(at, asset, place));
                }
                WindowAct::StrikeSelf(row) => thought
                    .self_hits
                    .extend(table.clone().map(|table| (table, ai.name(row).to_owned()))),
                WindowAct::Cast(cast) => {
                    let spell = |target| SpellCast {
                        spell: ai.name(cast.spell).to_owned(),
                        target,
                        aim: cast.aim,
                        throw: cast.throw,
                        weapon: weapon.clone(),
                        table: table.clone(),
                    };
                    // A spell that opens on the mob opens once.
                    let aimed_at = if cast.aim { cast_at.len() } else { 1 };
                    if cast_at.is_empty() {
                        thought.casts.push(spell(None));
                    }
                    thought.casts.extend(
                        cast_at
                            .iter()
                            .take(aimed_at)
                            .map(|target| spell(Some(*target))),
                    );
                }
                WindowAct::Strike {
                    row,
                    shape,
                    ranged,
                    open_until_ms,
                    hit,
                } => {
                    let Some(table) = table.as_ref().filter(|_| !struck.is_empty()) else {
                        tracing::debug!(
                            mob = entity,
                            attack = ai.name(row),
                            reason = if struck.is_empty() {
                                "no target"
                            } else {
                                "no damage table"
                            },
                            "mob attack not started"
                        );
                        continue;
                    };
                    let ammo = ranged
                        .and_then(|ranged| ranged.ammo)
                        .and_then(|place| ai.data().ammo_of(arch.slice, place));
                    let strike = Strike {
                        table: table.clone(),
                        row: ai.name(row).to_owned(),
                        weapon: weapon.clone(),
                        shape,
                        ranged: ranged.map(|ranged| RangedClip {
                            attack: ai.name(ranged.attack).to_owned(),
                            slice: ranged
                                .slice
                                .or(ammo.map(|ammo| ammo.slice))
                                .map(|slice| pak_path(ai.name(slice).trim())),
                            ammo: ammo.map(|ammo| ai.name(ammo.item).to_owned()),
                            lead: ranged.lead,
                            lead_max_rad: ranged.lead_max_rad,
                            speed_mps: ranged.speed_mps,
                        }),
                        open_until_ms,
                        hit,
                        base_damage: None,
                        beam_block: None,
                        spares_downed: self.open_swing.is_none_or(|swing| swing.spares_downed),
                    };
                    thought
                        .hits
                        .extend(struck.iter().map(|(target, target_at)| WindowHit {
                            target: *target,
                            target_at: *target_at,
                            strike: strike.clone(),
                        }));
                }
            }
        }
    }

    /// The task `task` of `slot` starts playing: the root motion of the action before it ends.
    fn show(&mut self, ai: &MobAi, slot: Slot, task: NameId, now_ms: u64) {
        self.root = None;
        let Some((action, _)) = ai.action_of_task(self.archetype, task) else {
            return;
        };
        self.serial = self.serial.wrapping_add(1);
        self.shown = Some(Shown {
            action,
            started_ms: now_ms,
            serial: self.serial,
            turn_rad: None,
        });
        self.task_slot = Some(slot);
        self.stun_slot = ai
            .cage_action(action)
            .filter(|cage| cage.is_stun())
            .map(|_| slot);
        self.stun_end = None;
    }

    /// A CAGE task starts: what it shows, its turn, and the damage windows of the fragment entries
    /// the mob plays, its body's and its weapon's (their `CAGE-Damage` clips: times,
    /// `DamageTableRow` and shape path, [`shape_of_clip`]).
    #[allow(
        clippy::too_many_arguments,
        reason = "the fields of a PlayTask command"
    )]
    fn play(
        &mut self,
        ai: &MobAi,
        tags: &[NameId],
        slot: Slot,
        task: NameId,
        action: u32,
        done_at_ms: Option<u64>,
        turn_rad: f32,
        now_ms: u64,
    ) {
        self.show(ai, slot, task, now_ms);
        self.end_attack(now_ms);
        self.begin_triggers(ai, tags, (TriggerOf::Tree, action), now_ms);
        self.turn = None;
        let Some(cage) = ai.cage_action(action) else {
            return;
        };
        if cage.facing.is_some() {
            // Inferred: the animation turns the body over the action (retail `Combat_Turn` 1632
            // and 1683 ms for 77 to 107 degrees, trace finding a).
            self.turn = done_at_ms.map(|end| (now_ms, end, self.yaw));
            if let Some(shown) = &mut self.shown {
                shown.turn_rad = Some(turn_rad);
            }
        }
        self.open_body(ai, tags, cage, now_ms, done_at_ms);
    }

    /// The damage windows of `cage`, which starts at `now_ms` and ends at `ends_ms`, open, and
    /// its animation moves the body.
    fn open_body(
        &mut self,
        ai: &MobAi,
        tags: &[NameId],
        cage: &CageAction,
        now_ms: u64,
        ends_ms: Option<u64>,
    ) {
        self.open_windows(ai, tags, cage, now_ms, ends_ms, false);
        // The body entry it plays, as its windows ([`Self::open_windows`]).
        self.root = cage.motion_multiplier.and_then(|multiplier| {
            let motion = cage
                .variant(&|tag| tags.contains(&tag))?
                .root_motion
                .clone()?;
            Some(RootRun::new(motion, multiplier * self.scale, now_ms))
        });
    }

    /// `action` starts a leap from `from` to `to`, when the body's entry has a leap clip that
    /// retail showed the path of ([`LeapCurve`])
    fn start_leap(
        &mut self,
        ai: &MobAi,
        tags: &[NameId],
        action: u32,
        (from, to): (Position, Position),
        now_ms: u64,
    ) {
        let Some(cage) = ai.cage_action(action) else {
            return;
        };
        let has_tag = |tag| tags.contains(&tag);
        let clip = cage.variant(&has_tag).and_then(|entry| {
            entry
                .windows
                .iter()
                .find(|window| Some(window.kind) == ai.names.leap_clip)
        });
        let (Some(clip), Some(adb)) = (
            clip,
            ai.arch(self.archetype)
                .and_then(|arch| arch.animation_database),
        ) else {
            return;
        };
        let lerp = param_of(clip, ai.names.leap_lerp).map_or("", |name| ai.name(name));
        let Some(curve) = LeapCurve::of(ai.name(adb), ai.name(cage.fragment), lerp) else {
            return;
        };
        self.leap = Some(LeapRun::new(curve, from, to, now_ms));
        self.turn = None;
    }

    /// The changes of its body in the clips `windows` of an action that starts at `now_ms`
    /// ([`BODY_CLIP`]).
    fn open_body_changes<'w>(
        &mut self,
        ai: &MobAi,
        windows: impl Iterator<Item = &'w ProcWindow>,
        now_ms: u64,
    ) {
        self.worn.settle(now_ms);
        let mut due: Vec<(u64, WornBody)> = windows
            .filter(|window| Some(window.kind) == ai.names.body_clip)
            .filter_map(|window| {
                let name = param_of(window, ai.names.body_name)?;
                // Seconds of a fragment.
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "seconds of a fragment"
                )]
                let at_ms = now_ms + (window.start_s * MS_PER_S).round() as u64;
                Some((at_ms, self.body.called(ai.name(name))?))
            })
            .collect();
        due.sort_by_key(|(at_ms, _)| *at_ms);
        self.worn.due = due.into();
    }

    /// The damage windows, ranged clips and homing clips of `cage`, which starts at `now_ms`
    /// and ends at `ends_ms` (`None`: Unknown), for a mob with the tags `tags`. A damage clip
    /// without an end is open while the action plays: an action that a move plays (`moving`, a
    /// `NavigationAction`: the boar's `Attack_Charge`) strikes what its shape meets on the run.
    #[allow(
        clippy::too_many_arguments,
        reason = "the action, its times and how it plays"
    )]
    fn open_windows(
        &mut self,
        ai: &MobAi,
        tags: &[NameId],
        cage: &CageAction,
        now_ms: u64,
        ends_ms: Option<u64>,
        moving: bool,
    ) {
        let has_tag = |tag| tags.contains(&tag);
        // The weapon's `WeaponContext` scope plays the fragment from the weapon's database
        // beside the body. Its windows count only when the body's entry has no `CAGE-Damage`
        // clip (Inferred: 449 tasks hold damage clips in both, mostly the same count, as one hit
        // written twice; Janszoon's axe hits are only in the weapon's database).
        let entry = cage.variant(&has_tag);
        let body = entry.map_or(&[][..], |variant| &variant.windows[..]);
        self.beam_bones = BeamBones::of(ai, body, now_ms);
        // a move with orders of its own gives those, not the ones its clips are named after
        for window in body
            .iter()
            .filter(|window| Some(window.kind) == ai.names.named_clip && cage.orders.is_empty())
        {
            let called = param_of(window, ai.names.named_clip_name)
                .and_then(|name| ai.called_orders.get(&name));
            if let Some(order) = called {
                self.windows.push(Window {
                    // Seconds of a fragment.
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "seconds of a fragment"
                    )]
                    at_ms: now_ms + (window.start_s * MS_PER_S).round() as u64,
                    act: WindowAct::Call(*order),
                });
            }
        }
        // The place of the body's entry, which the paths of the weapon's clips go by.
        let entry = entry
            .and_then(|entry| {
                cage.variants
                    .iter()
                    .position(|variant| std::ptr::eq(variant, entry))
            })
            .unwrap_or(0);
        let weapon = cage
            .weapon_variant(&has_tag)
            .map_or(&[][..], |variant| &variant.windows[..]);
        let is_damage = |window: &&ProcWindow| Some(window.kind) == ai.names.damage_clip;
        let windows = if body.iter().any(|window| is_damage(&window)) {
            body
        } else {
            weapon
        };
        // The homing clips of one database, as the damage clips (the body's first).
        let is_homing = |window: &&ProcWindow| Some(window.kind) == ai.names.homing_clip;
        let homing_windows = if body.iter().any(|window| is_homing(&window)) {
            body
        } else {
            weapon
        };
        let clips: Vec<HomingClip> = homing_windows
            .iter()
            .filter(is_homing)
            .map(|window| {
                HomingClip::from_params(
                    window.start_s,
                    window.end_s,
                    window
                        .params
                        .iter()
                        .map(|(name, value)| (ai.name(*name), ai.name(*value))),
                )
            })
            .collect();
        self.homing = clips
            .iter()
            .map(|clip| HomingRun::new(*clip, now_ms, ends_ms))
            .collect();
        // Seconds of a fragment.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "seconds of a fragment"
        )]
        let at_ms = |seconds: f32| now_ms + (seconds * MS_PER_S).round() as u64;
        self.collision_off_ms = body
            .iter()
            .chain(weapon)
            .filter(|window| {
                Some(window.kind) == ai.names.collision_off_clip
                    && param_of(window, ai.names.actor_collision)
                        .is_some_and(|value| ai.name(value) == PARAM_TRUE)
            })
            .map(|window| {
                let ends_ms = window.end_s.map_or(u64::MAX, at_ms);
                (at_ms(window.start_s), ends_ms)
            })
            .collect();
        self.open_body_changes(ai, body.iter().chain(weapon), now_ms);
        self.swings = self.swings.wrapping_add(1);
        let swing = self.swings;
        self.open_swing = Some(OpenSwing {
            number: swing,
            moving,
            spares_downed: true,
        });
        for (index, window) in once_each(windows).filter(is_damage).enumerate() {
            let Some(row) = param_of(window, ai.names.damage_row) else {
                continue;
            };
            let opens_ms = at_ms(window.start_s);
            if param_of(window, ai.names.damage_self)
                .is_some_and(|value| ai.name(value) == PARAM_TRUE)
            {
                self.windows.push(Window {
                    at_ms: opens_ms,
                    act: WindowAct::StrikeSelf(row),
                });
                continue;
            }
            let key = param_of(window, ai.names.damage_key)
                .map(|key| ai.name(key).to_lowercase())
                .filter(|key| !key.is_empty());
            self.windows.push(Window {
                at_ms: opens_ms,
                act: WindowAct::Strike {
                    row,
                    shape: shape_of_clip(ai, window, weapon, entry).map(|path| StrikeShape {
                        path: Arc::clone(path),
                        opens_ms,
                        scale: self.scale,
                    }),
                    ranged: None,
                    open_until_ms: Some(window.end_s.map_or(u64::MAX, at_ms)),
                    hit: Some(SwingHit {
                        swing,
                        key: key.unwrap_or_else(|| index.to_string()),
                    }),
                },
            });
        }
        // A ranged clip written in both databases is one shot, as a damage clip.
        let is_ranged = |window: &&ProcWindow| Some(window.kind) == ai.names.ranged_clip;
        let ranged_windows = if body.iter().any(|window| is_ranged(&window)) {
            body
        } else {
            weapon
        };
        for window in once_each(ranged_windows).filter(is_ranged) {
            let (Some(row), Some(attack)) = (
                param_of(window, ai.names.damage_row),
                param_of(window, ai.names.ranged_attack),
            ) else {
                continue;
            };
            let text = |name| param_of(window, name).map(|value| ai.name(value).trim());
            // Seconds of a fragment.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "seconds of a fragment"
            )]
            let at_ms = now_ms + (window.start_s * MS_PER_S).round() as u64;
            let slice = param_of(window, ai.names.slice_override)
                .filter(|slice| !ai.name(*slice).trim().is_empty());
            // nothing flies, the slice comes at the mob. Observed (retail): 20 waves of wereravens
            // within 0.3 m of the middle line of their mob
            if let Some(asset) = slice.and_then(|slice| self.brought_slice(ai, slice)) {
                self.windows.push(Window {
                    at_ms,
                    act: WindowAct::Bring {
                        thing: ClipThing {
                            asset,
                            breaks: None,
                        },
                        place: AT_ITSELF,
                        held: false,
                    },
                });
                continue;
            }
            self.windows.push(Window {
                at_ms,
                act: WindowAct::Strike {
                    row,
                    shape: None,
                    ranged: Some(RangedWindow {
                        attack,
                        slice,
                        ammo: ammo_place(ai, window),
                        lead: text(ai.names.lead_target) == Some(PARAM_TRUE),
                        lead_max_rad: text(ai.names.lead_max_angle)
                            .and_then(|degrees| degrees.parse::<f32>().ok())
                            .unwrap_or(0.0)
                            .to_radians(),
                        speed_mps: text(ai.names.projectile_speed)
                            .and_then(|speed| speed.parse::<f32>().ok())
                            .filter(|speed| *speed > 0.0),
                    }),
                    open_until_ms: None,
                    hit: None,
                },
            });
        }
        self.open_spawns(ai, (body, weapon), now_ms);
        // A spell clip written in both databases is one cast, as a damage clip.
        let is_cast = |window: &&ProcWindow| Some(window.kind) == ai.names.cast_clip;
        let cast_windows = if body.iter().any(|window| is_cast(&window)) {
            body
        } else {
            weapon
        };
        for window in cast_windows.iter().filter(is_cast) {
            let Some(spell) = param_of(window, ai.names.spell_name) else {
                continue;
            };
            let text = |name| param_of(window, name).map(|value| ai.name(value).trim());
            let is_on = |name| text(name) == Some(PARAM_TRUE);
            let offset_m = text(ai.names.target_offset).and_then(list_of);
            // Seconds of a fragment.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "seconds of a fragment"
            )]
            let at_ms = now_ms + (window.start_s * MS_PER_S).round() as u64;
            self.windows.push(Window {
                at_ms,
                act: WindowAct::Cast(CastWindow {
                    spell,
                    aim: is_on(ai.names.aim_at_target),
                    throw: ThrowAim {
                        lead_max_rad: text(ai.names.lead_max_angle)
                            .and_then(|degrees| degrees.parse::<f32>().ok())
                            .filter(|_| is_on(ai.names.lead_target))
                            .map(f32::to_radians),
                        level: is_on(ai.names.no_vertical),
                        offset_m: offset_m.unwrap_or_default(),
                    },
                }),
            });
        }
    }

    /// what the clips of this creature bring
    fn brings<'ai>(&self, ai: &'ai MobAi) -> Option<&'ai BroughtThings> {
        let mut creatures = ai.data().brought_things.iter();
        creatures.find(|own| own.archetype == self.archetype)
    }

    /// the asset of the slice of clip text `slice`, when it is one that this creature brings
    fn brought_slice(&self, ai: &MobAi, slice: NameId) -> Option<[u8; ASSET_ID_LEN]> {
        let mut slices = self.brings(ai)?.slices.iter();
        slices.find(|(name, _)| *name == slice).map(|own| own.1)
    }

    /// the things and creatures that the clips of the body, or else of the weapon, bring, each at
    /// its time, for an action that starts at `now_ms`; a clip for the clients alone brings none.
    /// `SpawnCount` of them come, on the place that the clip names, else each on its own place of
    /// the slice until none is left (Observed: the 3 fiends of Fulgoris stand on its one place, the
    /// 2 hounds of a priest on 2 of its 4). a clip without the area spawner brings to the creature
    /// itself (Observed: 53 shields of the invasion priest within 0.01 m). a thing of a clip with
    /// `DespawnOnExit` goes with the clip, or with the move (Observed: the shield of the arcane
    /// mage stood 2.55 to 2.60 s in a clip of 2.6 s, the spikes of the dryad 2.42 and 4.75 s in
    /// clips of 2.40 and 4.75 s)
    fn open_spawns(
        &mut self,
        ai: &MobAi,
        (body, weapon): (&[ProcWindow], &[ProcWindow]),
        now_ms: u64,
    ) {
        // one written in both databases brings one, as a damage clip
        let is_spawn = |window: &ProcWindow| Some(window.kind) == ai.names.spawn_clip;
        let windows = if body.iter().any(is_spawn) {
            body
        } else {
            weapon
        };
        let Some(own) = self.brings(ai) else {
            return;
        };
        for clip in windows.iter().filter(|window| is_spawn(window)) {
            // Observed (recordings 901 and 1027): the dryad beast writes the call of its 5 fiends
            // as a clip of 2.3 to 6.63 s and the same clip again at 6.63 s, and 5 came, at 2.3 s
            let goes_on = windows.iter().any(|open| {
                open.kind == clip.kind
                    && open.params == clip.params
                    && open
                        .end_s
                        .is_some_and(|end_s| (end_s - clip.start_s).abs() < SAME_CLIP_S)
            });
            if goes_on {
                continue;
            }
            let text = |name| param_of(clip, name).map(|value| ai.name(value).trim());
            if text(ai.names.spawn_on_clients) == Some(PARAM_TRUE) {
                continue;
            }
            let slice = param_of(clip, ai.names.spawn_slice);
            let Some((name, asset)) = own.slices.iter().find(|(name, _)| Some(*name) == slice)
            else {
                let slice = slice.map(|slice| ai.name(slice));
                tracing::warn!(
                    archetype = self.archetype,
                    slice,
                    "a move brings no such slice"
                );
                continue;
            };
            let is_thing = comes_as_a_thing(&pak_path(ai.name(*name)));
            let held = is_thing && text(ai.names.spawn_ends) == Some(PARAM_TRUE);
            let breaks = param_of(clip, ai.names.spawn_breaks);
            let breaks = breaks.filter(|move_name| !ai.name(*move_name).is_empty());
            let count = text(ai.names.spawn_count)
                .and_then(|count| count.parse::<usize>().ok())
                .unwrap_or(ONE_SPAWN);
            // `-1` names no place
            let named = text(ai.names.spawn_place).and_then(|number| number.parse::<usize>().ok());
            // seconds of a fragment
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "seconds of a fragment"
            )]
            let at_ms = |at_s: f32| now_ms + (at_s * MS_PER_S).round() as u64;
            let at_itself = text(ai.names.spawn_area).is_some_and(|area| area != PARAM_TRUE);
            let at_target = text(ai.names.spawn_target).is_some_and(|key| !key.is_empty());
            let places = if at_target {
                vec![ComesTo::Target; count]
            } else if at_itself {
                vec![AT_ITSELF; count]
            } else {
                spawn_places(&own.places, named, count, &mut self.picks)
                    .into_iter()
                    .map(ComesTo::Place)
                    .collect()
            };
            if places.is_empty() {
                let (archetype, slice) = (self.archetype, ai.name(*name));
                tracing::warn!(archetype, slice, ?named, count, "a move brings to no place");
            }
            for place in places {
                let asset = *asset;
                let act = if is_thing {
                    let thing = ClipThing { asset, breaks };
                    WindowAct::Bring { thing, place, held }
                } else {
                    WindowAct::BringCreature(asset, place)
                };
                self.windows.push(Window {
                    at_ms: at_ms(clip.start_s),
                    act,
                });
                self.windows
                    .extend(clip.end_s.filter(|_| held).map(|end_s| Window {
                        at_ms: at_ms(end_s),
                        act: WindowAct::LetGo(asset),
                    }));
            }
        }
    }

    /// The moves of the motion and the turn of a facing task over `dt_s`; the end of a motion
    /// goes to `brain`.
    fn move_and_turn(
        &mut self,
        ai: &MobAi,
        brain: &mut Brain,
        at: &mut Position,
        target_at: Option<Position>,
        around: &Surroundings<'_>,
        dt_s: f32,
    ) {
        let now_ms = around.now_ms;
        self.off_map &= self.resetting(ai);
        // A way found without the walk map is walked without it, a way found on the plain
        // body's map ([`PathPlan::narrow`]) on that map.
        let off_map = self.off_map || self.path.as_ref().is_some_and(|plan| plan.off_map);
        let narrow = self.path.as_ref().is_some_and(|plan| plan.narrow);
        let plain = OffMap(around.ground);
        let plain_body = SizedGround::new(around.ground, MOB_BODY.radius_m);
        let ground: &dyn Ground = if off_map {
            &plain
        } else if narrow {
            &plain_body
        } else {
            around.ground
        };
        if let Some((start_ms, end_ms, from_yaw)) = self.turn {
            let facing = self
                .shown
                .and_then(|shown| ai.cage_action(shown.action))
                .and_then(|action| action.facing);
            if let Some(toward) = self.faces(facing, *at, target_at) {
                // A share of a turn of a second or two.
                #[allow(clippy::cast_precision_loss, reason = "a turn of a second or two")]
                let share = (now_ms.saturating_sub(start_ms) as f32
                    / end_ms.saturating_sub(start_ms).max(1) as f32)
                    .min(1.0);
                self.yaw = from_yaw + yaw_gap(from_yaw, toward) * share;
                self.turned = true;
            }
        }
        if self.goes_on_crossing(ai, at, target_at, around, ground, dt_s) {
            return;
        }
        // A body keeps it in closed cells: its move may end there, but takes it nowhere.
        let held = self.crossing.is_some();
        let Some(mut motion) = self.motion else {
            return;
        };
        self.pick_goal(ai, &mut motion.kind, *at, target_at, around.ground);
        let flight = self.flight_goal(ai, *at, target_at);
        let goal = match motion.kind {
            MotionKind::To(goal) => Some(goal),
            MotionKind::Follow { goal, .. } => {
                goal.filter(|_| target_at.is_some()).map(|(point, _)| point)
            }
            MotionKind::Flight { goal, .. } => goal.filter(|_| target_at.is_some()),
            MotionKind::Strafe { .. } => None,
            MotionKind::Away => flight,
        };
        if let Some(goal) = goal {
            let tags = brain.tags();
            let step =
                self.step_walk_start(ai, tags, &mut motion, *at, goal, target_at, now_ms, dt_s);
            match step {
                WalkStep::Starts => {
                    self.motion = Some(motion);
                    return;
                }
                WalkStep::Arrived => {
                    if let Some(route) = self.route.as_mut().filter(|_| motion.to_waypoint) {
                        route.reached = Some(*at);
                    }
                    self.end_motion(brain, motion.slot, MotionOutcome::Arrived);
                    return;
                }
                WalkStep::Walks => {}
            }
        }
        let mut mover = Mover {
            position: *at,
            yaw: self.yaw,
            speed_mps: self.speed_mps,
        };
        let max_slope = ai.arch(self.archetype).and_then(|arch| arch.max_slope_deg);
        // A move to its route's point that arrives short of the point ([`RouteWalk::reached`]).
        let mut short_of_point = false;
        // The part of its way that it walks in this step, also when the step reaches the part's
        // end and the way goes on from there; a strafe looks at no way.
        let mut leg = self
            .path
            .as_ref()
            .filter(|_| !matches!(motion.kind, MotionKind::Strafe { .. }))
            .and_then(|way| way.leg(*at));
        let outcome = match motion.kind {
            MotionKind::To(goal) => {
                let arrived = steer_along(
                    &mut self.path,
                    self.off_map,
                    &mut mover,
                    goal,
                    &motion.steering,
                    dt_s,
                );
                short_of_point = !arrived && self.short_of_point(&motion);
                (arrived || short_of_point).then_some(MotionOutcome::Arrived)
            }
            MotionKind::Follow { .. } | MotionKind::Flight { .. } => match goal {
                None => Some(MotionOutcome::Failed),
                Some(point) => steer_along(
                    &mut self.path,
                    self.off_map,
                    &mut mover,
                    point,
                    &motion.steering,
                    dt_s,
                )
                .then_some(MotionOutcome::Arrived),
            },
            MotionKind::Strafe {
                ideal_m,
                left,
                until_ms,
                facing,
            } => match target_at {
                None => Some(MotionOutcome::Failed),
                Some(_) if now_ms >= until_ms => Some(MotionOutcome::Arrived),
                Some(target_at) => {
                    mover.strafe_around(target_at, ideal_m, left, (&motion.steering, facing), dt_s);
                    None
                }
            },
            MotionKind::Away => match (target_at, self.last_damage) {
                (None, None) => Some(MotionOutcome::Failed),
                _ => match flight {
                    None => Some(MotionOutcome::Arrived),
                    Some(point) => {
                        steer_along(
                            &mut self.path,
                            self.off_map,
                            &mut mover,
                            point,
                            &motion.steering,
                            dt_s,
                        );
                        None
                    }
                },
            },
        };
        // A move stops at its target's body and at the players' bodies: a run to the target
        // arrives there.
        let stop = self.clear_of(
            *at,
            mover.position,
            target_at,
            around.seen,
            mover.yaw,
            now_ms,
        );
        let outcome = if stop == mover.position {
            outcome
        } else {
            mover.position = stop;
            mover.speed_mps = 0.0;
            match motion.kind {
                MotionKind::Follow { .. } => Some(MotionOutcome::Arrived),
                _ => outcome,
            }
        };
        if held {
            self.turn_back_toward(*at, mover.position, ground);
            mover.position = *at;
            mover.speed_mps = 0.0;
        }
        // Its goal is a place that only the walk map closes, and it stands at `place` as near as
        // the map lets a body come: it has arrived there (a player beside a wall).
        let at_closed_goal = |place: Position| {
            goal.is_some_and(|goal| {
                place.horizontal_distance(goal) <= GOAL_REACH_M && ground.closed_by_walk_map(goal)
            })
        };
        // Not in a fight: there its searches to its target would lose their longer waits.
        if let MotionKind::To(goal) = motion.kind
            && (motion.to_waypoint || self.resetting(ai))
        {
            self.forget_other_goals(goal);
        }
        let leg_walked = leg.as_mut().filter(|_| self.path.is_some());
        let moved =
            floor_move(ground, *at, mover.position, leg_walked, max_slope).map(|step| FloorStep {
                end: stand_after_move(ground, step.end),
                ..step
            });
        if let (Some(way), Some(leg)) = (&mut self.path, leg) {
            way.keep_look(leg, moved.map_or(*at, |step| step.end));
        }
        if !held {
            let came_from = *at;
            self.crossing = moved.and_then(|step| {
                step.beyond.map(|beyond| Crossing {
                    came_from,
                    beyond,
                    left_m: step.end.horizontal_distance(beyond),
                    steering: motion.steering,
                    speed_mps: mover.speed_mps,
                })
            });
        }
        let outcome = match moved {
            Some(FloorStep {
                end: stand,
                straight,
                ..
            }) => {
                *at = stand;
                self.keep_trail(ai, *at);
                // A step that the floor turned aside did not take the mob where its steering
                // arrived, or near the point where its steering went: a move to its route's
                // point arrives there only at a closed goal or where its search finds no step
                // nearer the point, and walks on otherwise (the way the search found). Without
                // it the rat of the four point spawner at (8838.90, 1034.53) arrived 0.75 to
                // 0.85 m from its p1, a ledge of the walk map, and its tree sent it to the point
                // again, for good (real level test 2026-12-07); with the 0.1 m arrival of its
                // `PatrolMove` its steering came 0.12 to 0.35 m near the point, each step was
                // turned back 0.75 m out, and it walked in place for good.
                let steered_near = |goal: Position| {
                    matches!(outcome, Some(MotionOutcome::Arrived))
                        || mover.position.horizontal_distance(goal) <= GOAL_REACH_M
                };
                match (outcome, goal) {
                    (_, Some(goal))
                        if motion.to_waypoint
                            && !short_of_point
                            && !straight
                            && steered_near(goal) =>
                    {
                        short_of_point = at_closed_goal(*at)
                            || (self.plan_way(ai, around, *at, goal)
                                && self.short_of_point(&motion));
                        short_of_point.then_some(MotionOutcome::Arrived)
                    }
                    _ => outcome,
                }
            }
            None if at_closed_goal(*at) => {
                mover.speed_mps = 0.0;
                short_of_point = motion.to_waypoint;
                Some(MotionOutcome::Arrived)
            }
            // The straight move is closed: it searches a way around and walks it from its next
            // step. A move to its route's point whose search found no step nearer the point
            // arrives in this step ([`PathPlan::standing`]).
            None if goal.is_some_and(|goal| self.plan_way(ai, around, *at, goal)) => {
                mover.speed_mps = 0.0;
                if self.short_of_point(&motion) {
                    short_of_point = true;
                    Some(MotionOutcome::Arrived)
                } else {
                    outcome
                }
            }
            // It cannot go on: no floor ahead within its slope, and no way around.
            None => {
                tracing::debug!(
                    x = at.x,
                    y = at.y,
                    z = at.z,
                    step_x = mover.position.x,
                    step_y = mover.position.y,
                    "mob move failed: no floor ahead"
                );
                Some(MotionOutcome::Failed)
            }
        };
        let to_a_place = matches!(motion.kind, MotionKind::To(_));
        let outcome = outcome.or_else(|| {
            self.stalled(ai, around, *at, goal, to_a_place)
                .then_some(MotionOutcome::Failed)
        });
        self.yaw = mover.yaw;
        self.turned = true;
        self.speed_mps = mover.speed_mps;
        match outcome {
            Some(outcome) => {
                if let MotionKind::To(goal) = motion.kind
                    && at.horizontal_distance(goal) > motion.steering.arrival_m
                {
                    tracing::debug!(
                        mob = around.entity,
                        ?outcome,
                        short_of_point,
                        to_waypoint = motion.to_waypoint,
                        off_map,
                        narrow,
                        from_goal_m = at.horizontal_distance(goal),
                        goal_rise_m = goal.z - at.z,
                        arrival_m = motion.steering.arrival_m,
                        x = at.x,
                        y = at.y,
                        z = at.z,
                        "mob move ended short of its goal"
                    );
                }
                if outcome == MotionOutcome::Arrived
                    && short_of_point
                    && let Some(route) = &mut self.route
                {
                    route.reached = Some(*at);
                }
                self.end_motion(brain, motion.slot, outcome);
            }
            None => self.motion = Some(motion),
        }
    }

    /// Goes on over the closed cells that it walks over to the open place beyond them, before
    /// anything else that it does; whether it did. From a closed place a step may go anywhere, so
    /// a mob that turned there walked on in the closed cells: 1.0 s behind the platform's edge at
    /// (8133.7, 3563.8), and into the gate's wall at (7664.4, 2979.1). A body in its way holds
    /// it there, and a push away from there ends the crossing.
    fn goes_on_crossing(
        &mut self,
        ai: &MobAi,
        at: &mut Position,
        target_at: Option<Position>,
        around: &Surroundings<'_>,
        ground: &dyn Ground,
        dt_s: f32,
    ) -> bool {
        let Some(mut crossing) = self.crossing.take() else {
            return false;
        };
        let left_m = at.horizontal_distance(crossing.beyond);
        if !ground.closed_by_walk_map(*at) || left_m > crossing.left_m + WAYPOINT_REACHED_M {
            return false;
        }
        let mut mover = Mover {
            position: *at,
            yaw: self.yaw,
            speed_mps: crossing.speed_mps,
        };
        let steering = Steering {
            arrival_m: CROSSED_M,
            ..crossing.steering
        };
        mover.steer_to(crossing.beyond, &steering, dt_s);
        let to = mover.position;
        if self.clear_of(*at, to, target_at, around.seen, self.yaw, around.now_ms) != to {
            crossing.speed_mps = 0.0;
            self.crossing = Some(crossing);
            return false;
        }
        let max_slope = ai.arch(self.archetype).and_then(|arch| arch.max_slope_deg);
        let Some(end) = floor_line(&OffMap(ground), *at, to, max_slope) else {
            return false;
        };
        *at = stand_after_move(ground, end);
        self.keep_trail(ai, *at);
        crossing.left_m = at.horizontal_distance(crossing.beyond);
        crossing.speed_mps = mover.speed_mps;
        self.crossing = Some(crossing).filter(|crossing| crossing.left_m > CROSSED_M);
        true
    }

    /// A mob at `at` that a body holds in closed cells goes back to the open place it came from
    /// when its move wants to go to `wanted`, nearer that place.
    fn turn_back_toward(&mut self, at: Position, wanted: Position, ground: &dyn Ground) {
        if let Some(crossing) = &mut self.crossing {
            let back = crossing.came_from;
            let back_m = at.horizontal_distance(back);
            if wanted.horizontal_distance(back) < back_m && !ground.no_stand(back) {
                *crossing = Crossing {
                    came_from: crossing.beyond,
                    beyond: back,
                    left_m: back_m,
                    ..*crossing
                };
            }
        }
    }

    /// The motion of node `slot` ends with `outcome`; the tree learns of it at once.
    fn end_motion(&mut self, brain: &mut Brain, slot: Slot, outcome: MotionOutcome) {
        brain.report_motion(slot, outcome);
        self.stop_moving();
        self.next_tick_ms = 0;
    }

    /// Picks the point that `kind`, a move of the mob at `at`, goes to around its target at
    /// `target_at`: a move to the target again when the target has moved on, a flight once. A move
    /// to the mob's own target goes to the place it knows ([`SEEN_LATE_MS`]).
    fn pick_goal(
        &mut self,
        ai: &MobAi,
        kind: &mut MotionKind,
        at: Position,
        target_at: Option<Position>,
        ground: &(dyn Ground + Sync),
    ) {
        let Some(target_at) = target_at else {
            return;
        };
        let known_at = self
            .target_known_at
            .filter(|_| self.target_at == Some(target_at))
            .unwrap_or(target_at);
        match kind {
            MotionKind::Follow {
                goal,
                repath_m,
                around,
            } if goal.is_none_or(|(_, picked_at)| {
                picked_at.horizontal_distance(known_at) > *repath_m
            }) =>
            {
                let picked = around
                    .and_then(|around| around.params(ai, self.archetype))
                    .and_then(|params| self.pick_around(ai, at, known_at, params, ground))
                    .unwrap_or(known_at);
                *goal = Some((picked, known_at));
            }
            MotionKind::Flight { goal, around } if goal.is_none() => {
                *goal = around
                    .params(ai, self.archetype)
                    .and_then(|params| self.pick_around(ai, at, target_at, params, ground));
            }
            _ => {}
        }
    }

    /// Whether the mob at `at` stands where a run to its target ends: within `arrival_m` of the
    /// distances from it at which the run picks its place, or of where the two bodies meet
    /// ([`Self::short_of`]). A boss as wide as the ice golem meets the player over 2 m away, farther
    /// than its run picks its place: it began its run again in every tick. The target's place is
    /// the one the run would go to ([`SEEN_LATE_MS`]).
    ///
    /// Not at a target on a ledge over it or behind a wall: that run may have a way to walk.
    fn stands_at_target(
        &self,
        ai: &MobAi,
        (at, target_at): (Position, Position),
        around: Option<Around>,
        arrival_m: f32,
        ground: &dyn Ground,
    ) -> bool {
        if !self.reaches_in_height(at, target_at) || walled(ground, at, target_at) {
            return false;
        }
        let (nearest_m, farthest_m) = around
            .and_then(|around| around.params(ai, self.archetype))
            .map_or((0.0, 0.0), |params| pick_range(params, &NoBoard));
        let (away_m, arrival_m) = (
            f64::from(at.horizontal_distance(target_at)),
            f64::from(arrival_m),
        );
        (nearest_m - arrival_m..=farthest_m + arrival_m).contains(&away_m) || {
            let met = self.short_of(at, target_at, target_at, yaw_toward(at, target_at));
            f64::from(met.horizontal_distance(at)) <= arrival_m
        }
    }

    /// A point around `anchor` that `params` pick (a navigation config's
    /// `m_selectPositionParams`: the boar's `RunToTarget` picks 1.5 to 2 m from its target), with
    /// the mob at `at`; the pick reads only the params' own values.
    fn pick_around(
        &mut self,
        ai: &MobAi,
        at: Position,
        anchor: Position,
        params: &SelectPositionParams,
        ground: &(dyn Ground + Sync),
    ) -> Option<Position> {
        let (picked, picks) = {
            let mut view = self.view(ai, at, 0, false);
            view.ground = Some(ground);
            view.target = Some(TargetView {
                position: anchor,
                distance_m: anchor.horizontal_distance(at),
                angle_deg: 0.0,
                visible: true,
                reachable: true,
                facing: None,
            });
            let picked = view.select_position(params, &NoBoard).map(position_of);
            (picked, view.picks.get())
        };
        self.picks = picks;
        picked
    }
}

impl TreeMind {
    /// The mind of a mob of archetype `archetype` at `spawn` facing `yaw`, with random numbers
    /// from `seed` and the design overrides `spawn_ai`; `None` without a tree.
    pub fn new(
        ai: &MobAi,
        archetype: u32,
        spawn: Position,
        yaw: f32,
        seed: u64,
        spawn_ai: Option<&SpawnAi>,
    ) -> Option<Self> {
        if !ai.has_tree(archetype) {
            return None;
        }
        let mut brain = Brain::new(&ai.runtime, archetype, seed).ok()?;
        if let Some(key) = ai.data().key(DOES_LEASH_KEY)
            && ai
                .arch(archetype)
                .is_none_or(|arch| arch.config_value(key).is_none())
        {
            brain.set_fact(key, Value::Bool(true));
        }
        if let Some(key) = ai.data().key(TICKET_KEY) {
            brain.set_fact(key, Value::Int(INNER_TICKET));
        }
        if let Some(overrides) = spawn_ai {
            for (key, value) in &overrides.facts {
                brain.set_fact(*key, *value);
            }
            if let (Some(seconds), Some(name)) =
                (overrides.attack_cooldown_s, ai.names.attack_cooldown)
            {
                brain.set_cooldown_times(name, seconds, seconds);
            }
        }
        let route = spawn_ai
            .and_then(|overrides| overrides.route.clone())
            .filter(|route| !route.points.is_empty())
            .map(|route| {
                let mut walk = RouteWalk {
                    route,
                    next: 0,
                    backwards: false,
                    task_s: 0.0,
                    reached: None,
                };
                walk.visit(Rng48::new(seed).unit());
                walk
            });
        // A mob that spawns at a point with a task it plays once is at that task from its
        // spawn (Observed, own retail capture of 2026-11-30: the sleeper of a camp lay asleep
        // when the player first saw it). Without this, a mob that saw a player in its first
        // tick played the plain alert (live 2026-12-01 02:00:25 UTC, a teleport into a camp
        // that no player had been near since the start of the sim).
        if let Some(key) = ai.data().key(PLACE_TASK_KEY)
            && route.as_ref().is_some_and(|walk| walk.plays_once_at(spawn))
        {
            brain.set_fact(key, Value::Float(PLAYING_TASK_STATE));
        }
        let (statuses, status_changes) = start_statuses(ai, archetype);
        Some(Self {
            brain,
            state: MindState {
                archetype,
                minions: 0,
                kind_body: ai.kind_body(archetype),
                spawn,
                yaw,
                turned: yaw.abs() > f32::EPSILON,
                speed_mps: 0.0,
                motion: None,
                shown: None,
                serial: 0,
                task_slot: None,
                turn: None,
                windows: Vec::new(),
                held_things: Vec::new(),
                let_go: Vec::new(),
                swings: 0,
                open_swing: None,
                homing: Vec::new(),
                beam_bones: BeamBones::default(),
                collision_off_ms: Vec::new(),
                passed_ms: None,
                worn: WornBodies::default(),
                root: None,
                leap: None,
                path: None,
                crossing: None,
                next_path_ms: 0,
                path_misses: 0,
                missed_goal: None,
                no_way_to: None,
                pending_path: None,
                reach_asked_last: false,
                trail: Vec::new(),
                target: None,
                target_at: None,
                target_known_at: None,
                target_places: VecDeque::new(),
                threat: Threat::default(),
                shared: false,
                locked: false,
                manual: None,
                last_damage: None,
                reachable_ms: None,
                unsure_ms: None,
                out_of_reach: ai
                    .arch(archetype)
                    .map_or(OutOfReach::NoWipe, |arch| arch.out_of_reach),
                fitted: false,
                off_map: false,
                stall: None,
                scale: PLAIN_SCALE,
                body: DEFAULT_MOB_BODY.into(),
                heard: Vec::new(),
                reach: None,
                statuses,
                reaction_until_ms: None,
                route,
                next_tick_ms: 0,
                last_step_ms: None,
                picks: Rng48::new(seed.rotate_left(1)),
                run_speed_mps: spawn_ai.and_then(|overrides| overrides.run_speed_mps),
                sight_m: spawn_ai.and_then(|overrides| overrides.sight_m),
                nw_tags: ai
                    .arch(archetype)
                    .map(|arch| arch.nw_tags.clone())
                    .unwrap_or_default(),
                order: None,
                trackers: Vec::new(),
                node_picks: Vec::new(),
                aim: None,
                status_changes,
                death: None,
                revive: None,
                orders: Vec::new(),
                engine_runs: Vec::new(),
                reaction_action: None,
                engine_move: None,
                own_move: None,
                last_move: false,
                effect_runs: Vec::new(),
                trigger_runs: Vec::new(),
                own_moves_done: Vec::new(),
                called: None,
                call: None,
                health_share: 1.0,
                stun_slot: None,
                stun_end: None,
                guard: None,
                blocking: false,
                decision: None,
                target_reason: None,
                chase_fallback_m: None,
                stealth_senses: None,
                stealthed: Vec::new(),
                downed: Vec::new(),
                dead: None,
                difficulty_tier: None,
                guard_objective: spawn_ai
                    .and_then(|overrides| overrides.guard_objective)
                    .map(|place| ObjectivePlace::at(position_of(place))),
                attack_objective: None,
                spared: Vec::new(),
            },
        })
    }

    /// It chases `chase_m` from its spawn: the chase distance of a mob whose data gives none.
    pub const fn set_chase_fallback(&mut self, chase_m: f32) {
        self.state.chase_fallback_m = Some(chase_m);
    }

    /// Its trees read `tier` as the engine key `Difficulty_Tier` (its vitals row's
    /// `DifficultyTierOverride`), over its slice's config.
    ///
    /// Observed: Valoth (`Damned_Cultist_Named_03`, override 1) never played
    /// `Cultist_CorruptingLight` in the retail fights `12-9_demonstorm2` (23 s) and
    /// `own/Valoth Retail Fight` (34 s: his hits on the player were his knife's thrust and slash
    /// and his mark, rows of 0.3, 0.25 and 0.7 only); his attack tree plays it only at
    /// `Difficulty_Tier` 2 or more (`DT2+`), and his slice's config sets `Difficulty_Tier` 3. With
    /// the slice's tier our Valoth played it every 20 to 25 s. Inferred: the row's override is the
    /// one value that gives him a tier below 2.
    pub const fn set_difficulty_tier(&mut self, tier: u32) {
        self.state.difficulty_tier = Some(tier);
    }

    /// Its model is `scale` times the size of its slice's (its vitals row's `CharacterScale`).
    /// The whole body grows with it, so its legs carry it that much farther in a step, its
    /// fragments move it that much farther, and the shapes on its joints reach that much
    /// farther: its move speeds, its root motion and the reach of its damage windows are
    /// multiplied by it.
    ///
    /// Observed for the speeds: the first mate of the starting beach has `CharacterScale` 1.45,
    /// and retail moved it 1.42 times as fast as its navigation configs say (`Strafe` p50 1.77
    /// m/s against 1.25, 21 state pairs of `newchar-retail-2026-09-18`; patrol `Move` 1.21 m/s
    /// against 0.85, 324 pairs of that ledger and `Playthrough_Part_01`); a knife mob with
    /// `CharacterScale` 1.4 ran 7.3 m/s in `Playthrough_Part_01` (interest 52) against the 4.0
    /// to 5.2 m/s of its config; a grenadier of the beach camp, with no `CharacterScale`,
    /// walked 2.72 m/s against its 2.75. For the root motion: a javelin thrower of scale 1.15
    /// dashed back 4.53 m in retail, its clip gives 4.14 m (4.76 scaled; one case). Inferred for
    /// the reach (the same body): the first mate's slam sphere of radius 1.5 reaches 2.4 m between
    /// the bodies' middles unscaled and 3.1 m scaled, and the tree he takes the slam from picks
    /// it up to 3.0 m. For the body: [`crate::mobs::Mobs::capsule`]. Not scaled (Unknown): the
    /// homing clips' distances, a spawn's measured run speed.
    pub fn set_scale(&mut self, scale: f32) {
        self.state.scale = scale;
    }

    /// The scale of its model ([`Self::set_scale`]).
    pub fn scale(&self) -> f32 {
        self.state.scale
    }

    /// Its creature's bodies at the slice's size: its moves and root motions stop where the one it
    /// wears meets its target's ([`MindState::short_of`]).
    pub fn set_body(&mut self, body: impl Into<CreatureBody>) {
        self.state.body = body.into();
    }

    /// Which body of its creature it wore at `at_ms`, now or a moment ago.
    pub fn worn_body(&self, at_ms: u64) -> WornBody {
        self.state.worn.at(at_ms)
    }

    /// It wears `worn` from `at_ms` on.
    #[cfg(test)]
    pub fn wear(&mut self, worn: WornBody, at_ms: u64) {
        self.state.worn.due = [(at_ms, worn)].into();
        self.state.worn.settle(at_ms);
    }

    /// It can block with guard `guard` (its mob type's): its stamina starts at the guard's
    /// initial stamina.
    pub fn set_guard(&mut self, guard: MobGuard) {
        self.state.guard = Some(GuardState {
            rules: guard,
            stamina: guard.stamina_initial,
            regen_ms: None,
        });
    }

    /// Its guard, when it can block.
    pub fn guard(&self) -> Option<MobGuard> {
        self.state.guard.map(|guard| guard.rules)
    }

    /// Its guard stamina now, when it can block: blocked hits lower it, its regen and the end of
    /// `BlockBroken` raise it.
    pub fn guard_stamina(&self) -> Option<f32> {
        self.state.guard.map(|guard| guard.stamina)
    }

    /// Its block is up: a task action it plays raises one (`Block_On`), or an action the engine
    /// runs does (`Block`, while no `DisableBlock` marker of its fragment is on), as of its last
    /// step. A mob without a guard never blocks.
    pub const fn blocking(&self) -> bool {
        self.state.blocking
    }

    /// A blocked hit of block stamina `loss` takes its guard share ([`MobGuard::blocked_loss`])
    /// from the mob at `at` at `now_ms`; the hit that takes the last breaks its guard: the
    /// `BrokenGuard`
    /// reaction plays and sets `BlockBroken`, whose engine action holds the regen and fills the
    /// stamina at its end. `None` for a mob without a guard.
    pub fn guard_hit(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        loss: f32,
    ) -> Option<GuardHit> {
        let guard = self.state.guard.as_mut()?;
        guard.stamina = (guard.stamina - MobGuard::blocked_loss(loss)).max(0.0);
        if guard.stamina > 0.0 {
            return Some(GuardHit::Held);
        }
        self.break_guard(ai, at, now_ms);
        Some(GuardHit::Broken)
    }

    /// The length of the entry of reaction action `action` the mob plays with its tags now;
    /// `None` when it loops or is Unknown.
    fn reaction_length_ms(&self, ai: &MobAi, action: u32) -> Option<u64> {
        self.entry_length_ms(&ai.data().cage_actions.get(action as usize)?.variants)
    }

    /// The entry of `variants` the mob plays with its tags now.
    fn entry<'v>(&self, variants: &'v [FragmentVariant]) -> Option<&'v FragmentVariant> {
        let tags = self.brain.tags();
        CageAction::variant_of(variants, &|tag: NameId| tags.contains(&tag))
    }

    /// The length of the entry of `variants` the mob plays with its tags now; `None` when it
    /// loops or is Unknown.
    fn entry_length_ms(&self, variants: &[FragmentVariant]) -> Option<u64> {
        // A reaction of a few seconds.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a reaction of a few seconds"
        )]
        self.entry(variants)
            .and_then(|variant| variant.length.seconds_at(NO_FACING_RAD))
            .map(|seconds| (seconds * MS_PER_SECOND_F32).round() as u64)
    }

    /// Its grit is on at `now_ms` while it holds the effects `held`: its slice's grit is its
    /// stamina (`m_useStaminaAsValue`) and a running engine action's `ActivateGrit` branch
    /// holds (the stagger lists' `ActivateGrit`: while it holds `AI_Enable_Stagger`, no
    /// `DisableStagger` marker is on and `r_Stagger` does not play).
    pub fn grit_on(&self, ai: &MobAi, now_ms: u64, held: Option<&HeldEffects>) -> bool {
        if !ai
            .arch(self.state.archetype)
            .is_some_and(|arch| arch.grit_uses_stamina)
        {
            return false;
        }
        let data = ai.data();
        self.with_cage(ai, now_ms, held, |mob| {
            self.state
                .engine_runs
                .iter()
                .filter_map(|run| data.cage_actions.get(run.action as usize))
                .any(|cage| {
                    cage.grit_on
                        .as_ref()
                        .is_some_and(|condition| condition.holds_with(mob))
                })
        })
    }

    /// It holds `AI_Enable_Stagger` at `now_ms` while it holds the effects `held`: no hit starts
    /// a full-body reaction on it, also not the one that staggers it or a later one during the
    /// stagger (Observed: 173 of 174 retail hits that started `Reaction_Staggered` started no
    /// `Reaction`; 63 of 67 later ones did not). Nor does one while it plays a move of its own:
    /// the reaction table of that move is empty ([`CageAction::own_move`]). Nor on a dead one.
    pub fn holds_stagger(&self, ai: &MobAi, now_ms: u64, held: Option<&HeldEffects>) -> bool {
        self.state.own_move.is_some()
            || self.state.last_move
            || self.state.call.is_some()
            || self.with_cage(ai, now_ms, held, |mob| {
                ai.names
                    .enable_stagger
                    .is_some_and(|effect| (mob.effect_stacks)(effect) > 0)
            })
    }

    /// An unblocked hit of stagger `stagger` from `from` (the attacker's position, when known)
    /// lands on the mob at `at` at `now_ms` while it holds the effects `held`: with its grit
    /// on, its stamina loses [`MobGuard::grit_loss`] of it (Observed: 3,427 of 40,765 own
    /// direct hits of the ledgers lowered a mob's child 44, on the slices that hold
    /// `AI_Enable_Stagger`), and a hit that leaves none starts its stagger
    /// ([`Self::stagger`]). `None`: it has no stamina, or its grit is off.
    pub fn grit_hit(
        &mut self,
        ai: &MobAi,
        (at, from): (Position, Option<Position>),
        now_ms: u64,
        stagger: f32,
        held: Option<&HeldEffects>,
    ) -> Option<GritHit> {
        if !self.grit_on(ai, now_ms, held) {
            return None;
        }
        let reduction = held.map_or(0.0, |held| held.stagger_reduction);
        let side = from.map(|from| self.hit_angle_deg(at, from));
        let large_status_effects_fx = ai
            .arch(self.state.archetype)
            .is_some_and(|arch| arch.large_status_effects_fx);
        let guard = self.state.guard.as_mut()?;
        let body = guard.rules.grit_body(large_status_effects_fx);
        guard.stamina = (guard.stamina - MobGuard::grit_loss(stagger, reduction, body)).max(0.0);
        if guard.stamina > 0.0 || !self.stagger(ai, at, now_ms, held, side) {
            return Some(GritHit::Held);
        }
        Some(GritHit::Staggered)
    }

    /// The hit from `from` starts the first move of the mob at `at` that it can start
    /// ([`CageAction::hit_move`]) at `now_ms`, with the effects `held`; a stun and a move of its
    /// own hold it back, and its grit takes the hit instead ([`Self::grit_hit`]). Observed (retail):
    /// also the hit that kills it (its health was 0 before the move in 37 of 96 plays).
    pub fn start_hit_move(
        &mut self,
        ai: &MobAi,
        (at, from): (Position, Position),
        now_ms: u64,
        held: Option<&HeldEffects>,
    ) {
        let moves = ai.hit_moves(self.state.archetype);
        let stunned = held.is_some_and(|held| !held.control.may_fight());
        if moves.is_empty()
            || stunned
            || self.state.own_move.is_some()
            || self.grit_on(ai, now_ms, held)
        {
            return;
        }
        let side = self.hit_angle_deg(at, from);
        let started = self.with_cage_hit(ai, now_ms, held, Some(side), |mob| {
            moves.iter().copied().find(|action| {
                ai.cage_action(*action)
                    .and_then(|cage| cage.activation.as_ref())
                    .is_some_and(|condition| condition.holds_with(mob))
            })
        });
        if let Some(action) = started {
            // none of these moves runs a trigger
            self.start_own_move(ai, at, now_ms, action);
            self.follow_effects(ai, now_ms, held);
        }
    }

    /// The side a hit from `from` comes from for the mob at `at`, in degrees from its facing
    /// (-180 to 180), positive to its right (Inferred: the lists name 45 to 135 degrees
    /// `damaged_right`; the stagger's front and back need only the size).
    fn hit_angle_deg(&self, at: Position, from: Position) -> f32 {
        -yaw_gap(self.state.yaw, yaw_toward(at, from)).to_degrees()
    }

    /// The stagger (`Reaction_Staggered`) of the mob at `at` starts at `now_ms` after a hit
    /// from `side` degrees of its facing (`None`: Unknown), when its grid has one whose
    /// fragment length is known and its activation holds: the mob holds `AI_Enable_Stagger`
    /// (and not `ResetAI`), no `DisableStagger` or `DisableStaggerReaction` marker is on, it is
    /// not stunned and no stagger plays. The fragment its `ChangeActionFragment` picks by the
    /// side plays (`r_Stagger_F` from ahead, `r_Stagger_B` from behind, else `r_Stagger`) and
    /// shows (Observed: retail Blind Seraph cards played `r_Stagger_F`), with its `Stunned`
    /// tag; the tree's plan stops, and its end
    /// ([`STAGGER_EXIT_OFFSET_MS`] before the fragment's) fills the stamina. Whether it started.
    fn stagger(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        held: Option<&HeldEffects>,
        side: Option<f32>,
    ) -> bool {
        let names = ai.names;
        let Some(action) = ai.named(self.state.archetype, names.stagger) else {
            return false;
        };
        let Some(cage) = ai.data().cage_actions.get(action as usize) else {
            return false;
        };
        let (fragment, variants) =
            self.with_cage_hit(ai, now_ms, held, side, |mob| cage.starting_fragment(mob));
        let Some(length_ms) = self.entry_length_ms(variants) else {
            return false;
        };
        let windows = self
            .entry(variants)
            .map_or(&[][..], |entry| &entry.windows[..]);
        let free = self.with_cage(ai, now_ms, held, |mob| {
            let holds = |effect: Option<NameId>| {
                effect.is_some_and(|effect| (mob.effect_stacks)(effect) > 0)
            };
            holds(names.enable_stagger)
                && !holds(names.reset)
                && !names
                    .disable_stagger
                    .iter()
                    .flatten()
                    .any(|marker| (mob.has_marker)(*marker))
        });
        let stunned = held.is_some_and(|held| !held.control.may_fight());
        if !free || stunned || self.state.engine_move.is_some() {
            return false;
        }
        self.state.reaction_until_ms =
            Some(now_ms + length_ms.saturating_sub(STAGGER_EXIT_OFFSET_MS));
        self.reaction(ai, at, now_ms, action, Some(HitFacts::default()));
        self.state.serial = self.state.serial.wrapping_add(1);
        self.state.engine_move = Some((
            Shown {
                action,
                started_ms: now_ms,
                serial: self.state.serial,
                turn_rad: None,
            },
            fragment,
        ));
        self.state.stop_moving();
        self.state.end_attack(now_ms);
        // a mammoth sinks to the ground in it, 1.5 s to 5.1 s
        self.state.open_body_changes(ai, windows.iter(), now_ms);
        true
    }

    /// The guard of the mob at `at` breaks at `now_ms`: its `BrokenGuard` reaction plays.
    fn break_guard(&mut self, ai: &MobAi, at: Position, now_ms: u64) {
        self.state.blocking = false;
        let Some(action) = ai.named(self.state.archetype, ai.names.broken_guard) else {
            return;
        };
        let length_ms = self
            .reaction_length_ms(ai, action)
            .unwrap_or(BROKEN_GUARD_MS);
        self.state.reaction_until_ms = Some(now_ms + length_ms);
        self.reaction(ai, at, now_ms, action, Some(HitFacts::default()));
        self.state.stop_moving();
        self.state.end_attack(now_ms);
    }

    /// The tags, markers and status effects its CAGE conditions read at `now_ms`, with the
    /// effects `held` the world holds on it, given to `with`; no hit is tested.
    fn with_cage<R>(
        &self,
        ai: &MobAi,
        now_ms: u64,
        held: Option<&HeldEffects>,
        with: impl FnOnce(&MobCage<'_>) -> R,
    ) -> R {
        self.with_cage_hit(ai, now_ms, held, None, with)
    }

    /// [`Self::with_cage`] testing a hit from `hit_angle_deg` degrees of its facing.
    fn with_cage_hit<R>(
        &self,
        ai: &MobAi,
        now_ms: u64,
        held: Option<&HeldEffects>,
        hit_angle_deg: Option<f32>,
        with: impl FnOnce(&MobCage<'_>) -> R,
    ) -> R {
        let shown = self.shown_play(now_ms);
        self.with_plays(ai, now_ms, held, (hit_angle_deg, shown.as_slice()), with)
    }

    /// the action it shows, with its markers from `from_ms` on
    fn shown_play(&self, from_ms: u64) -> Option<MarkedPlay> {
        self.shown().map(|shown| MarkedPlay {
            action: shown.action,
            started_ms: shown.started_ms,
            from_ms,
        })
    }

    /// [`Self::with_cage_hit`] with the markers that `plays` set
    fn with_plays<R>(
        &self,
        ai: &MobAi,
        now_ms: u64,
        held: Option<&HeldEffects>,
        (hit_angle_deg, plays): (Option<f32>, &[MarkedPlay]),
        with: impl FnOnce(&MobCage<'_>) -> R,
    ) -> R {
        let data = ai.data();
        let tags = self.brain.tags();
        let has_tag = |tag: NameId| tags.contains(&tag);
        let has_marker = |marker: NameId| {
            let (Some(clip), Some(param)) = (ai.names.named_clip, ai.names.named_clip_name) else {
                return false;
            };
            plays.iter().any(|play| {
                // Seconds into a fragment of a few seconds.
                #[allow(clippy::cast_precision_loss, reason = "seconds into a fragment")]
                let into_s =
                    |at_ms: u64| at_ms.saturating_sub(play.started_ms) as f32 / MS_PER_SECOND_F32;
                let span_s = [into_s(play.from_ms), into_s(now_ms)];
                ai.cage_action(play.action).is_some_and(|cage| {
                    data.sets_marker_between(cage, &has_tag, (span_s, marker), (clip, param))
                })
            })
        };
        let effect_stacks = |effect: NameId| self.state.effect_stacks(ai, held, ai.name(effect));
        let has_category =
            |category: NameId| held.is_some_and(|held| held.category_stacks(ai.name(category)) > 0);
        let playing = [
            self.state.shown.map(|shown| shown.action),
            self.state.reaction_action,
        ];
        let plays_fragment = |fragment: NameId| {
            playing
                .iter()
                .flatten()
                .filter_map(|action| data.cage_actions.get(*action as usize))
                .any(|cage| cage.fragment == fragment)
        };
        let has_target = self.state.target.is_some();
        let at_door = ai
            .data()
            .key(VITALS_STATE_KEY)
            .is_some_and(|key| self.brain.fact(key) == Some(Value::Int(VITALS_AT_DOOR)));
        let holds_test = |test: NameId| {
            has_target && Some(test) == ai.names.has_attack_target
                || at_door && Some(test) == ai.names.deaths_door
        };
        let hit = HitFacts {
            stunned: held.is_some_and(|held| held.control.stunned),
            power_level: None,
        };
        // The facts of the action lists are its own keys, none of them a distance.
        let holds_fact = |condition: &FactTest| {
            let view = self
                .state
                .view(ai, self.state.spawn, now_ms, self.passive(ai));
            self.brain.holds(&ai.runtime, &view, condition)
        };
        with(&MobCage {
            has_tag: &has_tag,
            has_marker: &has_marker,
            effect_stacks: &effect_stacks,
            has_category: &has_category,
            plays_fragment: &plays_fragment,
            holds_test: &holds_test,
            hit,
            health_share: Some(self.state.health_share),
            holds_fact: &holds_fact,
            hit_angle_deg,
        })
    }

    /// Runs the actions the engine starts by their condition, for the mob at `at` at `now_ms`
    /// with the effects `held`: an action starts while its activation holds and ends when its
    /// deactivation holds (or, without one, when its activation stops holding) or its fragment is
    /// done; each of its tag activities is on while its branch holds. The status effects, the
    /// orders and the deaths of all moves that play follow. Then its regen runs unless a running action
    /// holds it, and its block state follows ([`Self::blocking`]).
    fn run_engine_actions(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        held: Option<&HeldEffects>,
    ) {
        let engine = ai.engine_started(self.state.archetype);
        let data = ai.data();
        let steps: Vec<EngineStep> = self.with_cage(ai, now_ms, held, |mob| {
            let mut steps = Vec::new();
            for action in &engine {
                let Some(cage) = data.cage_actions.get(*action as usize) else {
                    continue;
                };
                let active = cage
                    .activation
                    .as_ref()
                    .is_some_and(|condition| condition.holds_with(mob));
                let on: Vec<bool> = cage
                    .tags
                    .iter()
                    .map(|tag| tag.condition.holds_with(mob))
                    .collect();
                match self
                    .state
                    .engine_runs
                    .iter()
                    .find(|run| run.action == *action)
                {
                    None if active => steps.push(EngineStep::Start(*action, on)),
                    None => {}
                    Some(run) => {
                        let stop = run.ends_ms.is_some_and(|ends_ms| now_ms >= ends_ms)
                            || cage
                                .deactivation
                                .as_ref()
                                .map_or(!active, |condition| condition.holds_with(mob));
                        if stop {
                            let reset = cage
                                .stamina_reset
                                .as_ref()
                                .is_some_and(|condition| condition.holds_with(mob));
                            steps.push(EngineStep::Stop(*action, run.tags_on.clone(), reset));
                        } else {
                            for (index, (was, now)) in run.tags_on.iter().zip(&on).enumerate() {
                                if was != now {
                                    steps.push(EngineStep::Toggle(*action, index, *now));
                                }
                            }
                        }
                    }
                }
            }
            steps
        });
        if !steps.is_empty() {
            let passive = self.passive(ai);
            let mut out = Vec::new();
            {
                let view = self.state.view(ai, at, now_ms, passive);
                for step in &steps {
                    match step {
                        EngineStep::Start(action, on) | EngineStep::Stop(action, on, _) => {
                            let enter = matches!(step, EngineStep::Start(..));
                            for (index, _) in on.iter().enumerate().filter(|(_, on)| **on) {
                                self.brain.engine_activity(
                                    &ai.runtime,
                                    &view,
                                    (*action, index),
                                    enter,
                                    &mut out,
                                );
                            }
                        }
                        EngineStep::Toggle(action, index, on) => self.brain.engine_activity(
                            &ai.runtime,
                            &view,
                            (*action, *index),
                            *on,
                            &mut out,
                        ),
                    }
                }
            }
            for step in steps {
                match step {
                    EngineStep::Start(action, tags_on) => {
                        let ends_ms = ai
                            .cage_action(action)
                            .and_then(|cage| self.fragment_ends_ms(cage, now_ms));
                        self.state.engine_runs.push(EngineRun {
                            action,
                            tags_on,
                            ends_ms,
                        });
                        self.start_effects(ai, (MoveOf::Engine(action), action), now_ms);
                        let run = (TriggerOf::Engine, action);
                        self.state
                            .begin_triggers(ai, self.brain.tags(), run, now_ms);
                    }
                    EngineStep::Stop(action, _, reset) => {
                        self.state.engine_runs.retain(|run| run.action != action);
                        self.end_effects(ai, |of| of == MoveOf::Engine(action));
                        self.state
                            .trigger_runs
                            .retain(|run| (run.of, run.action) != (TriggerOf::Engine, action));
                        if let Some(guard) = self.state.guard.as_mut().filter(|_| reset) {
                            guard.stamina = guard.rules.stamina_max;
                        }
                    }
                    EngineStep::Toggle(action, index, on) => {
                        if let Some(flag) = self
                            .state
                            .engine_runs
                            .iter_mut()
                            .find(|run| run.action == action)
                            .and_then(|run| run.tags_on.get_mut(index))
                        {
                            *flag = on;
                        }
                    }
                }
            }
            self.apply(ai, at, now_ms, out, &mut Thought::default(), Others::NONE);
        }
        self.follow_effects(ai, now_ms, held);
        self.guard_step(ai, now_ms, held);
    }

    /// When the fragment of `cage`, started at `now_ms`, ends the action by itself; `None`: it
    /// does not, or its length is Unknown.
    fn fragment_ends_ms(&self, cage: &CageAction, now_ms: u64) -> Option<u64> {
        let length_ms = self.entry_length_ms(&cage.variants)?;
        Some(ends_after(now_ms, length_ms, cage.end_offset_s?))
    }

    /// The moves of its own ([`CageAction::own_move`]) of the mob at `at` at `now_ms`, with the
    /// effects `held`: while none plays, the
    /// first of its grid whose tests hold starts. A move starts once for each time its tests come
    /// to hold (Observed: retail mobs played each at most once in a fight for each share it names;
    /// ours: `Kneeling_Start` of the Palatine guards also waits for a `Phase2` that the encounter
    /// sets). A stun holds the start back; a move that plays goes on in it.
    fn run_own_moves(&mut self, ai: &MobAi, at: Position, now_ms: u64, held: Option<&HeldEffects>) {
        self.follow_call(ai, at, now_ms);
        if self.state.own_move.is_some() {
            return;
        }
        if self.state.call.is_some() {
            return;
        }
        let own_moves = ai.own_moves(self.state.archetype);
        if own_moves.is_empty() || self.state.engine_move.is_some() {
            return;
        }
        if let Some(communicator) = ai.names.communicator {
            let called = held.is_some_and(|held| held.has_effect(CALLED_EFFECT));
            self.brain
                .set_fact(communicator, Value::Int(i64::from(called)));
        }
        let ready: Vec<u32> = self.with_cage(ai, now_ms, held, |mob| {
            own_moves
                .iter()
                .copied()
                .filter(|action| {
                    ai.cage_action(*action)
                        .and_then(|cage| cage.activation.as_ref())
                        .is_some_and(|condition| condition.holds_with(mob))
                })
                .collect()
        });
        self.state
            .own_moves_done
            .retain(|action| ready.contains(action));
        if held.is_some_and(|held| !held.control.may_fight()) {
            return;
        }
        let next = ready
            .into_iter()
            .find(|action| !self.state.own_moves_done.contains(action));
        if let Some(action) = next {
            self.state.own_moves_done.push(action);
            if ai.cage_action(action).is_some_and(|cage| cage.gives_way) {
                self.pass_own_move(ai, at, now_ms, action);
                self.start_effects(ai, (MoveOf::Engine(action), action), now_ms);
                self.follow_effects(ai, now_ms, held);
                self.end_effects(ai, |of| of == MoveOf::Engine(action));
                return;
            }
            self.start_own_move(ai, at, now_ms, action);
            self.follow_effects(ai, now_ms, held);
        }
    }

    /// The move of its own `action` of the mob at `at` that gives way ([`CageAction::gives_way`])
    /// starts at `now_ms`: it cuts the tree's action and shows until the tree's next one, which
    /// the tree picks in the next step.
    fn pass_own_move(&mut self, ai: &MobAi, at: Position, now_ms: u64, action: u32) {
        let passive = self.passive(ai);
        let mut out = Vec::new();
        {
            let view = self.state.view(ai, at, now_ms, passive);
            self.brain
                .engine_action(&ai.runtime, &view, action, &mut out);
        }
        self.apply(ai, at, now_ms, out, &mut Thought::default(), Others::NONE);
        self.end_effects(ai, |of| matches!(of, MoveOf::Tree { waited: false, .. }));
        self.state.stop_moving();
        self.state.end_attack(now_ms);
        self.state.turn = None;
        self.state.serial = self.state.serial.wrapping_add(1);
        self.state.shown = Some(Shown {
            action,
            started_ms: now_ms,
            serial: self.state.serial,
            turn_rad: None,
        });
        // the tree goes on in the next step, so the players get to see the move
        self.state.next_tick_ms = now_ms + 1;
    }

    /// the script of a fight calls the moves `names`, one after the other, on `at` (`None`: its
    /// target). the first starts in the next step in the place of all that plays, or when it
    /// `waits` after the attack that plays. each ends with its fragment, a loop at the next call.
    /// after the last one the tree goes on when the call `frees` it, else the mob stands and waits
    /// for the next call. no names and `frees` ends the loop that plays. `false`: a name is not in
    /// its grid.
    ///
    /// a mob that a call holds does not plan, so it neither runs nor walks home by its leash, and it
    /// stands where it stood. its death ends the call, a script that stops frees its mobs, and an
    /// encounter that starts again takes them away. a call comes through in a stun or a stagger
    /// too: it stands for an order that retail's encounter gives
    pub fn call_moves(
        &mut self,
        ai: &MobAi,
        names: &[&str],
        at: Option<u64>,
        (waits, frees): (bool, bool),
    ) -> bool {
        let moves: Option<VecDeque<u32>> = names
            .iter()
            .map(|name| ai.named(self.state.archetype, ai.data().name_id(name)))
            .collect();
        let Some(moves) = moves else {
            return false;
        };
        if let Some(late) = self.state.called.take()
            && !late.moves.is_empty()
        {
            let names = late
                .moves
                .iter()
                .filter_map(|action| ai.cage_action(*action));
            let names: Vec<&str> = names.map(|cage| ai.name(cage.action)).collect();
            let archetype = self.state.archetype;
            tracing::info!(archetype, ?names, "a newer call: these moves never started");
        }
        self.state.called = Some(Call {
            moves,
            at,
            waits,
            frees,
        });
        self.state.next_tick_ms = 0;
        true
    }

    /// a hit broke the thing of slice asset `asset` that a clip of its move holds: that goes as its
    /// slice says, and the mob plays what the clip names. game data: the shield of the forest
    /// spriggan names `Heal_Shield_Breakout`, 1.63 s
    pub fn thing_broke(&mut self, ai: &MobAi, asset: &[u8; ASSET_ID_LEN]) {
        let mut held = self.state.held_things.iter();
        if let Some(index) = held.position(|own| own.asset == *asset)
            && let Some(breaks) = self.state.held_things.remove(index).breaks
        {
            self.call_moves(ai, &[ai.name(breaks)], None, (false, true));
        }
    }

    /// whether the newest call has not started
    pub fn call_waits(&self) -> bool {
        self.state.called.is_some()
    }

    /// the script of a fight sets or takes off the mob's tag `name`
    pub fn set_tag(&mut self, ai: &MobAi, name: &str, on: bool) {
        if let Some(tag) = ai.data().name_id(name) {
            self.brain.set_tag(tag, on);
        }
    }

    /// whether an attack of its tree plays
    fn attacks(&self, ai: &MobAi) -> bool {
        let data = ai.data();
        self.brain
            .running_leaves(data)
            .any(|leaf| !data.node(leaf).interruptable)
    }

    /// whether `cage`, a called move that has no length, is the loop that its call ends with
    fn ends_its_call(&self, cage: &CageAction) -> bool {
        let tags = self.brain.tags();
        let variant = CageAction::variant_of(&cage.variants, &|tag| tags.contains(&tag));
        let call = self.state.call.as_ref();
        variant.is_some_and(|variant| variant.length == FragmentLength::Loops)
            && call.is_some_and(|call| call.moves.is_empty() && !call.frees)
    }

    /// the newest call takes the place of the one that plays, and the next move of the call that
    /// plays starts when none does
    fn follow_call(&mut self, ai: &MobAi, at: Position, now_ms: u64) {
        let ready = self.state.called.as_ref().is_some_and(|called| {
            !called.waits || self.state.own_move.is_some() || !self.attacks(ai)
        });
        if ready {
            if let Some(playing) = self.state.own_move {
                self.reaction(ai, at, now_ms, playing, None);
            }
            self.state.call = self.state.called.take();
        }
        if self.state.own_move.is_some() {
            return;
        }
        let Some(call) = self.state.call.as_mut() else {
            return;
        };
        match call.moves.pop_front() {
            Some(action) => self.start_own_move(ai, at, now_ms, action),
            None if call.frees => self.state.call = None,
            None => {}
        }
    }

    /// The move of its own `action` of the mob at `at` starts at `now_ms`, when the length of its
    /// fragment is known or a fight's script called it ([`Self::call_moves`]): a reaction that
    /// plays ends, the tree's plan stops, its tags apply, its triggers start, its damage windows open
    /// and its animation moves the body, until its fragment is done
    /// ([`CageAction::end_offset_s`]).
    fn start_own_move(&mut self, ai: &MobAi, at: Position, now_ms: u64, action: u32) {
        let archetype = self.state.archetype;
        let Some(cage) = ai.cage_action(action) else {
            tracing::warn!(archetype, action, "a move of its own has no data");
            return;
        };
        let length_ms = self.entry_length_ms(&cage.variants);
        let called = self.state.call.is_some();
        if !called && (length_ms.is_none() || cage.end_offset_s.is_none()) {
            return;
        }
        if length_ms.is_none() && !self.ends_its_call(cage) {
            let name = ai.name(cage.action);
            tracing::warn!(
                archetype,
                name,
                "a called move without an end holds the mob"
            );
        }
        let offset_s = cage.end_offset_s.unwrap_or_else(|| {
            let completion = cage.completion.as_ref();
            completion.map_or(0.0, |completion| completion.default_offset_s)
        });
        if let Some(reaction) = self.state.reaction_action {
            self.reaction(ai, at, now_ms, reaction, None);
        }
        let ends_ms = length_ms.map(|length_ms| ends_after(now_ms, length_ms, offset_s));
        self.reaction(ai, at, now_ms, action, Some(HitFacts::default()));
        self.state.reaction_until_ms = ends_ms;
        self.state.own_move = Some(action);
        self.state.serial = self.state.serial.wrapping_add(1);
        self.state.engine_move = Some((
            Shown {
                action,
                started_ms: now_ms,
                serial: self.state.serial,
                turn_rad: None,
            },
            cage.fragment,
        ));
        self.state.stop_moving();
        self.state.end_attack(now_ms);
        self.state.turn = None;
        self.state
            .open_body(ai, self.brain.tags(), cage, now_ms, ends_ms);
        tracing::debug!(
            archetype = self.state.archetype,
            action = ai.name(cage.action),
            called,
            "mob move of its own"
        );
    }

    /// The move `action` of `of` starts: [`Self::follow_effects`] gives its status effects, its
    /// orders and its death. Observed (retail): the effects of a move that the engine starts come
    /// on too (`AnubianGuardian_SolarSpirit_Buff`, which only such a move gives, on 292 mobs of 36
    /// recordings).
    fn start_effects(&mut self, ai: &MobAi, (of, action): (MoveOf, u32), now_ms: u64) {
        let Some(cage) = ai.cage_action(action).filter(|cage| cage.acts_on_own()) else {
            return;
        };
        self.state.effect_runs.push(EffectRun {
            of,
            action,
            started_ms: now_ms,
            on: vec![false; cage.effects.len() + cage.orders.len()],
        });
    }

    /// The deaths of the moves that play come when they are due, and their status effect branches
    /// follow their conditions: one that comes on applies its changes on enter, one that goes off
    /// those on exit. An order goes out as its branch comes on.
    fn follow_effects(&mut self, ai: &MobAi, now_ms: u64, held: Option<&HeldEffects>) {
        if self.state.effect_runs.is_empty() {
            return;
        }
        let due = |run: &EffectRun| {
            let death = ai.cage_action(run.action)?.death?;
            let after = Duration::try_from_secs_f32(death.after_s?).ok()?;
            (Duration::from_millis(now_ms.saturating_sub(run.started_ms)) >= after).then_some(death)
        };
        if let Some(death) = self.state.effect_runs.iter().find_map(due) {
            self.state.death = Some(death);
        }
        let revived = |run: &EffectRun| {
            let revive = ai.cage_action(run.action)?.revive?;
            let after = Duration::try_from_secs_f32(revive.after_s?).ok()?;
            (Duration::from_millis(now_ms.saturating_sub(run.started_ms)) >= after)
                .then_some(revive.health_share)
        };
        if let Some(share) = self.state.effect_runs.iter().find_map(revived) {
            self.state.revive = Some(share);
        }
        let on: Vec<Vec<bool>> = self.with_cage(ai, now_ms, held, |mob| {
            self.state
                .effect_runs
                .iter()
                .filter_map(|run| ai.cage_action(run.action))
                .map(|cage| {
                    let effects = cage.effects.iter().map(|activity| &activity.condition);
                    let orders = cage.orders.iter().map(|(condition, _)| condition);
                    effects
                        .chain(orders)
                        .map(|condition| condition.holds_with(mob))
                        .collect()
                })
                .collect()
        });
        for (index, on) in on.into_iter().enumerate() {
            let run = &mut self.state.effect_runs[index];
            let (action, was) = (run.action, std::mem::replace(&mut run.on, on.clone()));
            self.change_effects(ai, action, &was, &on);
            if let Some(cage) = ai.cage_action(action) {
                let edges = was.iter().zip(&on).skip(cage.effects.len());
                let given = cage.orders.iter().zip(edges);
                self.state.orders.extend(
                    given
                        .filter(|(_, (was, on))| !**was && **on)
                        .map(|((_, order), _)| *order),
                );
            }
        }
    }

    /// The moves that `ends` names are over: their status effect branches that are on go off, and
    /// a death that waits for the end comes, also when something cut the move. Observed (client):
    /// an action has one exit (`FUN_142a60900`), which does not tell its activities why. Observed
    /// (retail): of 22 plague rats whose `Attack_PlagueBurst` a stagger or another move cut while
    /// they had health, 20 died in the same or the next step and 2 within 0.12 s.
    fn end_effects(&mut self, ai: &MobAi, ends: impl Fn(MoveOf) -> bool) {
        let ended: Vec<EffectRun> = self
            .state
            .effect_runs
            .extract_if(.., |run| ends(run.of))
            .collect();
        for run in ended {
            let death = ai.cage_action(run.action).and_then(|cage| cage.death);
            if let Some(death) = death.filter(|death| death.after_s.is_none()) {
                self.state.death = Some(death);
            }
            let revive = ai.cage_action(run.action).and_then(|cage| cage.revive);
            if let Some(revive) = revive.filter(|revive| revive.after_s.is_none()) {
                self.state.revive = Some(revive.health_share);
            }
            self.change_effects(ai, run.action, &run.on, &vec![false; run.on.len()]);
        }
    }

    /// The status effect branches of `action` go from `was` to `now`. The leash reset's effects
    /// (`ResetAI`, `ResetAINoHeal`) are the tree's: its `StatusEffectDecorator` over the reset
    /// moves holds them for the whole way home (1,074 of the 1,083 kinds that have one).
    fn change_effects(&mut self, ai: &MobAi, action: u32, was: &[bool], now: &[bool]) {
        let Some(cage) = ai.cage_action(action) else {
            return;
        };
        let resets = [ai.names.reset, ai.names.reset_no_heal];
        for ((activity, was), now) in cage.effects.iter().zip(was).zip(now) {
            if was == now {
                continue;
            }
            let changes = if *now {
                &activity.on_enter
            } else {
                &activity.on_exit
            };
            for (effect, on) in changes {
                if !resets.contains(&Some(*effect)) {
                    let change = if *on {
                        EffectChange::On
                    } else {
                        EffectChange::Off(activity.removal)
                    };
                    self.state.change_effect(*effect, change);
                }
            }
        }
    }

    /// The task of the tree's node `node` at `slot` starts `action`: a move before it that the
    /// tree did not wait for is over, and its status effects start. Observed: of the retail plays
    /// of a move with an effect that a client is told of, 92 had it come on within half a second
    /// and none three seconds before (`Frenzy` with `GruntFrenzy`: 16 of 16).
    fn start_task_effects(
        &mut self,
        ai: &MobAi,
        (slot, node): (Slot, NodeId),
        action: u32,
        now_ms: u64,
        held: Option<&HeldEffects>,
    ) {
        self.end_effects(ai, |of| match of {
            MoveOf::Body | MoveOf::Engine(_) => false,
            MoveOf::Tree {
                slot: before,
                waited,
            } => !waited || before == slot,
        });
        let waited = match &ai.data().node(node).kind {
            NodeKind::Cage(cage) => cage.wait_for_completion,
            _ => true,
        };
        self.start_effects(ai, (MoveOf::Tree { slot, waited }, action), now_ms);
        self.follow_effects(ai, now_ms, held);
    }

    /// the `TriggerEntity` activities of what plays run, each as its branch comes on: at the start,
    /// with a marker of the animation, or as a tag or a status effect changes.
    ///
    /// Observed (retail 3135s, oquests triggers note 1.3): `LightFuse` of the bomber and
    /// `WaterShieldON` of the undead officer hang on a marker alone, `WaterShield1OFF` on a tag that
    /// changes, `Reborn` of the skeletons on a reaction
    fn follow_triggers(
        &mut self,
        ai: &MobAi,
        now_ms: u64,
        held: Option<&HeldEffects>,
        thought: &mut Thought,
    ) {
        let mut runs = std::mem::take(&mut self.state.trigger_runs);
        for run in &mut runs {
            let Some(cage) = ai.cage_action(run.action) else {
                continue;
            };
            let own = MarkedPlay {
                action: run.action,
                started_ms: run.started_ms,
                from_ms: run.looked_ms,
            };
            // one beside the others reads the markers of the body too
            let body = self
                .shown_play(run.looked_ms)
                .filter(|_| run.of == TriggerOf::Engine);
            let plays: Vec<MarkedPlay> = std::iter::once(own).chain(body).collect();
            let on: Vec<bool> = self.with_plays(ai, now_ms, held, (None, &plays), |mob| {
                let branches = cage.triggers.iter();
                branches
                    .map(|trigger| trigger.condition.holds_with(mob))
                    .collect()
            });
            for (trigger, (was, on)) in cage.triggers.iter().zip(run.on.iter().zip(&on)) {
                if *on && !*was {
                    self.trigger(ai, trigger.trigger, thought);
                }
            }
            run.on = on;
            run.looked_ms = now_ms;
            run.markers_ms.retain(|at_ms| *at_ms > now_ms);
        }
        self.state.trigger_runs = runs;
    }

    /// The guard's regen at `now_ms` (none while a running engine action holds it; faster by
    /// the `StaminaRate` of the status effects `held`, [`MobGuard::regen_with`]) and the block
    /// state.
    fn guard_step(&mut self, ai: &MobAi, now_ms: u64, held: Option<&HeldEffects>) {
        if self.state.guard.is_none() {
            return;
        }
        let data = ai.data();
        let (regen_off, shown_blocks, blocking) = self.with_cage(ai, now_ms, held, |mob| {
            let runs = || {
                self.state
                    .engine_runs
                    .iter()
                    .filter_map(|run| data.cage_actions.get(run.action as usize))
            };
            let regen_off = runs().any(|cage| {
                cage.regen_off
                    .as_ref()
                    .is_some_and(|condition| condition.holds_with(mob))
            });
            let shown = self
                .state
                .shown
                .and_then(|shown| data.cage_actions.get(shown.action as usize))
                .is_some_and(|cage| cage.raises_block(mob));
            (
                regen_off,
                shown,
                shown || runs().any(|cage| cage.raises_block(mob)),
            )
        });
        // A mob actively firing a ranged attack cannot simultaneously hold a 100%-mitigation front
        // block from a background engine run (`live-20261205j` 04:47:24..04:47:48:
        // `UndeadPistoleer` blocked hits for `amount=0` while actively firing its pistol).
        let firing_ranged = self.state.windows.iter().any(|window| {
            matches!(
                window.act,
                WindowAct::Strike {
                    ranged: Some(_),
                    ..
                }
            )
        });
        self.state.blocking = shown_blocks || (blocking && !firing_ranged);
        if let Some(guard) = self.state.guard.as_mut() {
            let from = guard.regen_ms.unwrap_or(now_ms);
            guard.regen_ms = Some(now_ms);
            if !regen_off {
                // A step of a second or less.
                #[allow(clippy::cast_precision_loss, reason = "a step of a second or less")]
                let seconds = now_ms.saturating_sub(from) as f32 / MS_PER_SECOND_F32;
                let rate = held.map_or(0.0, |held| held.stamina_rate);
                guard.stamina = (guard.stamina + guard.rules.regen_with(rate) * seconds)
                    .min(guard.rules.stamina_max);
            }
        }
    }

    /// Its archetype.
    pub const fn archetype(&self) -> u32 {
        self.state.archetype
    }

    /// whether its collision with characters was off at `at_ms`, a moment ago
    pub fn passed_bodies(&self, at_ms: u64) -> bool {
        self.state
            .passed_ms
            .is_some_and(|(from, to)| (from..=to).contains(&at_ms))
    }

    /// Whether the action of its swing number `swing` still plays.
    pub fn plays_swing(&self, swing: u32) -> bool {
        self.state
            .open_swing
            .is_some_and(|open| open.number == swing)
    }

    /// Where it faces.
    pub const fn yaw(&self) -> f32 {
        self.state.yaw
    }

    /// It turned to `yaw`.
    pub const fn face(&mut self, yaw: f32) {
        self.state.yaw = yaw;
        self.state.turned = true;
    }

    /// its owner carried it: its home is at `home` and it faces `yaw`
    pub const fn carried(&mut self, home: Position, yaw: f32) {
        self.state.spawn = home;
        self.face(yaw);
    }

    /// Whether it faces another way than north: its spawner does, or it turned or moved since its
    /// spawn.
    pub const fn turned(&self) -> bool {
        self.state.turned
    }

    /// Its target.
    pub const fn target(&self) -> Option<u64> {
        self.state.target
    }

    /// The action it plays: the engine's while one plays, else its tree's action.
    pub fn shown(&self) -> Option<Shown> {
        self.state
            .engine_move
            .map(|(shown, _)| shown)
            .or(self.state.shown)
    }

    /// The fragment that plays in place of its action's own: that of the move the engine plays
    /// ([`Self::stagger`], [`Self::start_own_move`]) or the end of its stun ([`Self::end_stun`]).
    pub fn engine_fragment(&self) -> Option<NameId> {
        self.state
            .engine_move
            .map(|(_, fragment)| fragment)
            .or(self.state.stun_end.map(|(fragment, _)| fragment))
    }

    /// Whether its tree plays its stun.
    pub fn plays_stun(&self) -> bool {
        self.state
            .stun_slot
            .is_some_and(|slot| self.brain.runs(slot))
    }

    /// The stun of the mob goes to its end at `now_ms` when no effect of `held` stuns it: the
    /// fragment of its `ChangeActionFragment` plays (`r_Stun_End`), and as it is done, less the
    /// offset of its completion, the tree goes on.
    fn end_stun(&mut self, ai: &MobAi, now_ms: u64, held: Option<&HeldEffects>) {
        let Some(slot) = self.state.stun_slot.filter(|_| self.plays_stun()) else {
            return;
        };
        if let Some((_, done_ms)) = self.state.stun_end {
            if now_ms >= done_ms {
                self.state.stun_slot = None;
                self.brain.report_motion(slot, MotionOutcome::Arrived);
                self.state.next_tick_ms = 0;
            }
            return;
        }
        let Some(cage) = self
            .state
            .shown
            .and_then(|shown| ai.data().cage_actions.get(shown.action as usize))
        else {
            return;
        };
        let (fragment, variants) =
            self.with_cage(ai, now_ms, held, |mob| cage.starting_fragment(mob));
        if fragment == cage.fragment {
            return;
        }
        let offset_ms = cage.completion.as_ref().map_or(0, |completion| {
            // An offset of a fraction of a second.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an offset of a fraction of a second"
            )]
            let offset_ms = (completion.default_offset_s * MS_PER_SECOND_F32).round() as u64;
            offset_ms
        });
        let length_ms = self.entry_length_ms(variants).unwrap_or(0);
        self.state.serial = self.state.serial.wrapping_add(1);
        if let Some(shown) = &mut self.state.shown {
            shown.started_ms = now_ms;
            shown.serial = self.state.serial;
        }
        self.state.stun_end = Some((fragment, now_ms + length_ms.saturating_sub(offset_ms)));
    }

    /// The hit of the reaction it plays stuns it ([`Brain::stun_reaction`]).
    fn stun_reaction(&mut self, ai: &MobAi, at: Position, now_ms: u64) {
        let passive = self.passive(ai);
        let mut out = Vec::new();
        let joined = {
            let view = self.state.view(ai, at, now_ms, passive);
            self.brain.stun_reaction(&ai.runtime, &view, &mut out)
        };
        if joined {
            self.state.next_tick_ms = 0;
            self.apply(ai, at, now_ms, out, &mut Thought::default(), Others::NONE);
        }
    }

    /// The task of the route point it is at, when the point has one.
    pub fn waypoint_task(&self) -> Option<NameId> {
        Some(self.state.route.as_ref()?.task()?.task)
    }

    /// Its Mannequin tags.
    pub fn tags(&self) -> &[NameId] {
        self.brain.tags()
    }

    /// The brain.
    pub const fn brain(&self) -> &Brain {
        &self.brain
    }

    /// Its networked tags ([`NearMob::tags`]).
    pub fn nw_tags(&self) -> &[NameId] {
        &self.state.nw_tags
    }

    /// The answer of its way search off the tick ([`PathPool`]); an answer to an ask it gave up
    /// is dropped.
    pub fn path_answered(&mut self, ai: &MobAi, ground: &dyn Ground, answer: PathAnswer) {
        let state = &mut self.state;
        let Some(pending) = state
            .pending_path
            .take_if(|pending| pending.id == answer.id)
        else {
            return;
        };
        state.looked(pending.purpose, (pending.from, pending.to), answer.end);
        match pending.purpose {
            PathPurpose::Reach | PathPurpose::ReachFloor => {
                state.reach_found(pending.to, answer.plan);
            }
            PathPurpose::Way => {
                state.way_found(ai, ground, pending.from, pending.to, answer.plan);
            }
        }
    }

    /// Another mob's tree sets `fact` on its tree ([`RemoteFact`]); its tree runs at once.
    pub fn set_remote_fact(&mut self, fact: &RemoteFact) {
        if fact.overwrite || self.brain.fact(fact.key).is_none() {
            self.brain.set_fact(fact.key, fact.value);
            self.state.next_tick_ms = 0;
        }
    }

    /// The status effects its tree put on it or took off it since the last call, by id: the sim
    /// holds them with the effects players put on it, so that they change its damage and show to
    /// the clients.
    pub fn take_status_changes(&mut self) -> Vec<(NameId, EffectChange)> {
        std::mem::take(&mut self.state.status_changes)
    }

    /// The tags that the `Spawn` action of its grid sets as it spawns. The action plays one of
    /// the entries that fit the mob, picked by `draw` (0 to 1), and that entry's markers hold:
    /// a skeleton gets `CanRevive` with the entry that sets `EnableRevive`
    /// (`skeleton_spawn.actionlist`).
    pub fn spawn(&mut self, ai: &MobAi, draw: f32) {
        let Some(action) = ai.named(self.state.archetype, ai.names.spawn) else {
            return;
        };
        let Some(cage) = ai.cage_action(action) else {
            return;
        };
        let tags = self.brain.tags().to_vec();
        let options = cage.options(&|tag| tags.contains(&tag));
        // A draw below 1 of a handful of entries.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            clippy::cast_sign_loss,
            reason = "a draw below 1 of a handful of entries"
        )]
        let Some(entry) = options.get((draw * options.len() as f32) as usize) else {
            return;
        };
        let named = ai.names.named_clip.zip(ai.names.named_clip_name);
        let marked = |marker: NameId| {
            named.is_some_and(|named| {
                entry.markers(named).any(|window| {
                    window.start_s <= 0.0 && ai.data().same_text(window.marker, marker)
                })
            })
        };
        let on: Vec<usize> = self.with_cage(ai, 0, None, |mob| {
            let spawning = MobCage {
                has_marker: &marked,
                ..*mob
            };
            let holds = |index: &usize| cage.tags[*index].condition.holds_with(&spawning);
            (0..cage.tags.len()).filter(holds).collect()
        });
        let at = self.state.spawn;
        let passive = self.passive(ai);
        let mut out = Vec::new();
        {
            let view = self.state.view(ai, at, 0, passive);
            for index in on {
                self.brain
                    .engine_activity(&ai.runtime, &view, (action, index), true, &mut out);
            }
        }
        self.apply(ai, at, 0, out, &mut Thought::default(), Others::NONE);
    }

    /// The health share that a move revived it to since the last call.
    pub fn take_revive(&mut self) -> Option<f32> {
        self.state.revive.take()
    }

    /// The mob at `at` is at death's door: its plan ends, and its tree reads the door from now.
    pub fn enter_door(&mut self, ai: &MobAi, at: Position, now_ms: u64) {
        self.set_vitals_state(ai, VITALS_AT_DOOR);
        self.state.stop_moving();
        self.state.engine_move = None;
        self.state.end_attack(now_ms);
        self.state.own_move = None;
        let passive = self.passive(ai);
        let mut out = Vec::new();
        let view = self.state.view(ai, at, now_ms, passive);
        self.brain.interrupt(&ai.runtime, &view, &mut out);
        self.apply(ai, at, now_ms, out, &mut Thought::default(), Others::NONE);
    }

    /// It stands up from death's door.
    pub fn leave_door(&mut self, ai: &MobAi) {
        self.set_vitals_state(ai, VITALS_ALIVE);
    }

    fn set_vitals_state(&mut self, ai: &MobAi, state: i64) {
        if let Some(key) = ai.data().key(VITALS_STATE_KEY) {
            self.brain.set_fact(key, Value::Int(state));
        }
    }

    /// The death that a move gave it since the last call.
    pub fn take_death(&mut self) -> Option<DeathActivity> {
        self.state.death.take()
    }

    /// The orders that its moves gave to those it called since the last call, as CRC32.
    pub fn take_orders(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.state.orders)
    }

    /// The orders of the death action `action` go out.
    fn give_orders(&mut self, ai: &MobAi, action: u32, now_ms: u64, held: Option<&HeldEffects>) {
        let Some(cage) = ai
            .cage_action(action)
            .filter(|cage| !cage.orders.is_empty())
        else {
            return;
        };
        let given: Vec<u32> = self.with_cage(ai, now_ms, held, |mob| {
            cage.orders
                .iter()
                .filter(|(condition, _)| condition.holds_with(mob))
                .map(|(_, order)| *order)
                .collect()
        });
        self.state.orders.extend(given);
    }

    /// Another mob's tree gives it `order` (`AssignOrder`); its tree runs at once.
    pub const fn assign_order(&mut self, order: u32) {
        self.state.order = Some(order);
        self.state.next_tick_ms = 0;
    }

    /// Whether it walks home in a leash reset: the tree applied `ResetAI` or `ResetAINoHeal`
    /// (it takes no damage then; Inferred, as the old return state).
    pub fn returning(&self, ai: &MobAi) -> bool {
        self.state.statuses.iter().any(|status| {
            Some(*status) == ai.names.reset || Some(*status) == ai.names.reset_no_heal
        })
    }

    /// Whether it plays an action with a damage window still to come.
    pub fn attacking(&self) -> bool {
        !self.state.windows.is_empty()
    }

    /// Whether its slice (or its spawn's override) makes it passive.
    fn passive(&self, ai: &MobAi) -> bool {
        ai.names
            .is_passive
            .and_then(|key| {
                self.brain
                    .fact(key)
                    .or_else(|| ai.arch(self.state.archetype)?.config_value(key))
            })
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// `attacker` at `from` hit the mob, adding `threat`: whether the hit counts (a mob in a
    /// leash reset takes none).
    pub fn hurt(&mut self, ai: &MobAi, attacker: u64, from: Position, threat: u64) -> bool {
        if self.returning(ai) {
            return false;
        }
        self.state.threat.add(attacker, threat);
        self.state.last_damage = Some(from);
        // A hit wakes a waiting tree at once.
        self.state.next_tick_ms = 0;
        true
    }

    /// `attacker` taunts the mob ([`Threat::taunt`]).
    pub fn taunt(&mut self, attacker: u64, threat: (u64, f64), until_ms: u64) {
        self.state.threat.taunt(attacker, threat, until_ms);
        self.state.next_tick_ms = 0;
    }

    /// The mob never takes the players `players` as targets, and drops its target and their
    /// threat when they are among them (an Outpost Rush summon spares its own team; Inferred
    /// from the summons' cards, which carry the summoning team's temporary affiliations).
    pub fn spare(&mut self, players: Vec<u64>) {
        for player in &players {
            self.forget(*player);
        }
        self.state.spared = players;
    }

    /// Whether it spares player `player` ([`Self::spare`]): the player's hits on it are
    /// refused (Inferred: the summon's card carries the temporary affiliations of the player's
    /// team, which make it a friend of that team; no capture shows a hit on an own summon).
    pub fn spares(&self, player: u64) -> bool {
        self.state.spared.contains(&player)
    }

    /// What a stealthed player takes off the distances at which it notices one (its creature
    /// type's row of `AITargetingData`); `None`: it notices a stealthed player as any other.
    pub const fn set_stealth_senses(&mut self, senses: Option<StealthSenses>) {
        self.state.stealth_senses = senses;
    }

    /// Whether solids that turned in `area` may change a way of the mob at `at`, its home or its
    /// route. No search looks past [`SEARCH_RADIUS_M`] of its start, and the straight look at its
    /// target ends there.
    pub fn is_near_turn(&self, at: Position, area: &Bounds) -> bool {
        let state = &self.state;
        let reach_m = SEARCH_RADIUS_M + state.kind_body.radius_m;
        let way_from = state.path.as_ref().map(|way| way.from);
        let target_at = state.reach.map(|check| check.to);
        [Some(at), way_from, target_at]
            .into_iter()
            .flatten()
            .any(|place| area.ground_distance([place.x, place.y]) <= reach_m)
            || state.lives_in(area)
    }

    /// Solids in `area` near it turned: the next step looks at the whole leg of its way again, no
    /// answer or wait from before the turn holds, and a home or route point there is fitted again.
    pub fn look_at_way_again(&mut self, area: &Bounds) {
        let state = &mut self.state;
        if let Some(way) = &mut state.path {
            way.look_again();
        }
        if let Some(check) = &mut state.reach {
            check.recheck_m = 0.0;
        }
        state.pending_path = None;
        state.missed_goal = None;
        state.no_way_to = None;
        state.off_map = false;
        state.path_misses = 0;
        // The reach that is asked for again waits for its search alone: a wipe's time out of reach
        // stands still for no longer.
        state.reach_asked_last = false;
        state.next_path_ms = 0;
        state.fitted &= !state.lives_in(area);
    }

    /// It was put on another floor: its way and its trail do not go on from there.
    pub fn leave_way(&mut self) {
        self.state.path = None;
        self.state.trail.clear();
        self.state.crossing = None;
        self.state.stall = None;
    }

    /// The players near it that are stealthed now.
    pub fn set_stealthed(&mut self, players: Vec<u64>) {
        self.state.stealthed = players;
    }

    /// the players near it that are at death's door now
    pub fn set_downed(&mut self, players: Vec<u64>) {
        self.state.downed = players;
    }

    /// its target, when that player is dead and among the seen ([`Surroundings::seen`]): it keeps
    /// the player while it finds nobody else
    pub const fn set_dead_target(&mut self, player: Option<u64>) {
        self.state.dead = player;
    }

    /// a look over the leg it walks
    #[cfg(test)]
    pub fn walk_a_looked_leg(&mut self, at: Position) {
        let mut way = PathPlan::standing(at, at);
        way.points = vec![at];
        let leg = way.leg(at).expect("a leg");
        way.keep_look(
            Leg {
                free: Some(true),
                ..leg
            },
            at,
        );
        self.state.path = Some(way);
    }

    /// whether it keeps a look over a leg
    #[cfg(test)]
    pub fn has_look_over_leg(&self) -> bool {
        self.state
            .path
            .as_ref()
            .is_some_and(|way| way.leg_look.is_some())
    }

    /// The players it spares ([`Self::spare`]).
    #[cfg(test)]
    pub fn spared(&self) -> &[u64] {
        &self.state.spared
    }

    /// The place it guards ([`SpawnAi::guard_objective`]).
    #[cfg(test)]
    pub const fn guard_objective(&self) -> Option<[f32; 3]> {
        match self.state.guard_objective {
            Some(ObjectivePlace { stand, .. }) => Some(point_of(stand)),
            None => None,
        }
    }

    /// The place it guards from now on ([`SpawnAi::guard_objective`]); `None`: it guards none.
    pub const fn set_guard_objective(&mut self, place: Option<ObjectivePlace>) {
        self.state.guard_objective = place;
    }

    /// The structure the mob attacks, with its place: the engine key `Attack_Objective_Pos` and
    /// the position type `AttackObjectivePosition` of its tree's `Base_ObjectiveBehaviors`
    /// (with no target, or one it cannot reach, it walks to the place and plays
    /// `Attack_Structure_CAGE_Task` within 2.25 m of it), and the target of the damage windows
    /// it opens while it has no target of its own. `None`: it has none.
    pub const fn set_attack_objective(&mut self, objective: Option<(u64, ObjectivePlace)>) {
        self.state.attack_objective = objective;
    }

    /// The structure it attacks ([`Self::set_attack_objective`]).
    #[cfg(test)]
    pub const fn attack_objective(&self) -> Option<(u64, ObjectivePlace)> {
        self.state.attack_objective
    }

    /// The mob takes `target` as its target when it has none (group aggro).
    pub fn share_target(&mut self, target: u64) {
        if self.state.target.is_none() {
            self.state.threat.add(target, 0);
            self.state.shared = true;
            self.state.next_tick_ms = 0;
        }
    }

    /// The mob forgets `entity`.
    pub fn forget(&mut self, entity: u64) {
        self.state.threat.forget(entity);
        if self.state.target == Some(entity) {
            self.state.target = None;
        }
    }

    /// A hit reaction of `length_ms` starts at `now_ms` on the mob at `at`: the engine's
    /// `Reaction` action reaches the tree (it cancels the plan and sets the action's tags, for
    /// example the boar's `Alerted`; Observed in `boar_reaction.actionlist`), and
    /// `Full_Body_Reaction` is true while it plays. A swing in progress is lost (retail dropped a
    /// creature's swing when a hit made it reel; swing note). `power_level` is the hit's.
    pub fn react(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        (length_ms, power_level): (u64, u32),
    ) {
        self.state.reaction_until_ms = Some(now_ms + length_ms);
        if let Some(action) = ai.aliased(self.state.archetype, ai.names.reaction) {
            let hit = HitFacts {
                stunned: false,
                power_level: i32::try_from(power_level).ok(),
            };
            self.reaction(ai, at, now_ms, action, Some(hit));
        }
        self.state.stop_moving();
        self.state.end_attack(now_ms);
    }

    /// The engine's reaction action `action` (the grid's `Reaction`, or a broken guard's)
    /// starts, to a hit with the facts `hit`, or ends (`None`).
    fn reaction(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        action: u32,
        hit: Option<HitFacts>,
    ) {
        let playing = hit.is_some();
        if playing {
            if let Some(own) = self.state.own_move {
                self.reaction(ai, at, now_ms, own, None);
            }
            // The brain cancels the tasks its tree waits for ([`Command::TaskOver`]).
            self.end_effects(ai, |of| matches!(of, MoveOf::Tree { waited: false, .. }));
        }
        self.state.next_tick_ms = 0;
        self.state.reaction_action = playing.then_some(action);
        self.end_effects(ai, |of| of == MoveOf::Body);
        if playing {
            self.start_effects(ai, (MoveOf::Body, action), now_ms);
            let run = (TriggerOf::Reaction, action);
            self.state
                .begin_triggers(ai, self.brain.tags(), run, now_ms);
        } else {
            self.state.end_triggers(TriggerOf::Reaction);
            self.state.engine_move = None;
            self.state.own_move = None;
            // `ResetStamina` of the stagger.
            if Some(action) == ai.named(self.state.archetype, ai.names.stagger)
                && let Some(guard) = &mut self.state.guard
            {
                guard.stamina = guard.rules.stamina_max;
            }
        }
        let passive = self.passive(ai);
        let mut out = Vec::new();
        {
            let view = self.state.view(ai, at, now_ms, passive);
            if let Some(hit) = hit {
                self.brain
                    .engine_reaction(&ai.runtime, &view, (action, hit), &mut out);
            } else {
                self.brain
                    .engine_action_end(&ai.runtime, &view, action, &mut out);
            }
        }
        self.apply(ai, at, now_ms, out, &mut Thought::default(), Others::NONE);
    }

    /// Whether the fall `death` of the mob waits for the end of the fragment that plays: its
    /// activation holds for a dead mob, but not while that fragment plays (`Death` of
    /// `bomber_reaction.actionlist`: `r_Explosive_B`, `Spell_Bomber_Self_Destruct`). Observed
    /// (retail): in none of 95 plays of its own blast did a bomber fall, and after 96 of 96
    /// `ExplosiveReaction` it fell 1.30 to 1.46 s after the start of the move.
    fn death_waits(&self, ai: &MobAi, death: &CageAction, now_ms: u64) -> bool {
        let (Some(activation), Some(shown)) = (&death.activation, self.shown()) else {
            return false;
        };
        let fragment = self
            .engine_fragment()
            .or_else(|| Some(ai.cage_action(shown.action)?.fragment));
        self.with_cage(ai, now_ms, None, |mob| {
            let holds_while = |playing: Option<NameId>| {
                activation.holds_with(&MobCage {
                    holds_test: &|test| Some(test) == ai.names.dead_test,
                    plays_fragment: &|name| Some(name) == playing,
                    ..*mob
                })
            };
            holds_while(None) && !holds_while(fragment)
        })
    }

    /// Whether it is dead and its fall waits for the move that plays.
    pub const fn plays_last_move(&self) -> bool {
        self.state.last_move
    }

    /// The move that the fall of dead mob `entity` waits for goes on at `now_ms` over `ground`: its
    /// animation moves the body at `at` and its clips cast. A hit's move ends with its fragment; an
    /// action of the tree stays until the body goes, as no tree runs to end it. Observed (retail): a
    /// bomber went 1.4 to 5.5 m in its `ExplosiveReaction`, most of it dead; 91 that died in their own
    /// blast, 15 of them by a hit before its time, showed no other action until their body went (85 of
    /// them 6.7 to 7.6 s after the death, the slice says 7 s).
    pub fn step_last_move(
        &mut self,
        ai: &MobAi,
        (entity, at): (u64, &mut Position),
        ground: &(dyn Ground + Sync),
        now_ms: u64,
    ) -> Vec<SpellCast> {
        let mut thought = Thought::default();
        let ground = SizedGround::new(ground, self.state.kind_body);
        self.state
            .fire_windows(ai, (entity, *at), now_ms, None, &mut thought);
        self.state
            .home_in(ai, at, None, &[], &ground, now_ms, false);
        let over = |until: u64| now_ms >= until;
        if self.state.own_move.is_some() && self.state.reaction_until_ms.is_none_or(over) {
            self.state.end_last_move(now_ms);
        }
        thought.casts
    }

    /// The mob died at `at`: the engine's `Death` action cancels the plan. The move that plays goes
    /// on when the fall waits for it ([`Self::death_waits`]).
    pub fn died(&mut self, ai: &MobAi, at: Position, now_ms: u64) {
        let death = ai.aliased(self.state.archetype, ai.names.death);
        self.state.last_move = death
            .and_then(|action| ai.cage_action(action))
            .is_some_and(|death| self.death_waits(ai, death, now_ms));
        if let Some(action) = death {
            self.give_orders(ai, action, now_ms, None);
            let passive = self.passive(ai);
            let mut out = Vec::new();
            let view = self.state.view(ai, at, now_ms, passive);
            self.brain
                .engine_action(&ai.runtime, &view, action, &mut out);
        }
        let state = &mut self.state;
        state.stop_moving();
        // the dead do not take off
        state.cancel_leap(now_ms);
        if !state.last_move {
            state.end_last_move(now_ms);
        }
        state.called = None;
        state.call = None;
        state.effect_runs.clear();
        state.trigger_runs.clear();
        state.engine_runs.clear();
        state.blocking = false;
        state.target = None;
        state.threat.clear();
        state.trackers.clear();
        state.node_picks.clear();
        state.aim = None;
    }

    /// Whether the mind has work at `now_ms`: its tick, a damage window, a change of its body or
    /// the end of a reaction is due (between its ticks a mob neither perceives nor moves: the retail state
    /// rate, trace finding c).
    pub fn due(&self, now_ms: u64) -> bool {
        let state = &self.state;
        now_ms >= state.next_tick_ms
            || state.windows.iter().any(|window| now_ms >= window.at_ms)
            || !state.let_go.is_empty()
            || state
                .trigger_runs
                .iter()
                .any(|run| run.markers_ms.iter().any(|at_ms| now_ms >= *at_ms))
            || state
                .worn
                .due
                .front()
                .is_some_and(|(at_ms, _)| now_ms >= *at_ms)
            || state.reaction_until_ms.is_some_and(|until| now_ms >= until)
    }

    /// Whether it steps at `now_ms` in a fight, or takes one of its attackers as its target: it
    /// then looks at the way to its target ([`reaches`]) and moves over the floors.
    pub fn fights_now(&self, now_ms: u64) -> bool {
        self.due(now_ms) && (self.state.target.is_some() || self.state.threat.top(now_ms).is_some())
    }

    /// `minions` of the mobs its tree spawned still live.
    pub fn count_minions(&mut self, minions: u32) {
        self.state.minions = minions;
    }

    /// One step at `around.now_ms` of the mob at `at`: it perceives, its damage windows hit,
    /// and when its tick is due it moves, turns and its tree thinks.
    pub fn step(&mut self, ai: &MobAi, at: &mut Position, around: &Surroundings<'_>) -> Thought {
        // It walks the ground of its kind's body.
        let sized = SizedGround::new(around.ground, self.state.kind_body);
        let around = &Surroundings {
            ground: &sized,
            ..*around
        };
        let now_ms = around.now_ms;
        let mut thought = Thought {
            let_go: std::mem::take(&mut self.state.let_go),
            ..Thought::default()
        };
        self.state.worn.settle(now_ms);
        self.state.health_share = around.health_share;
        self.state.fit_to_map(around.ground);
        if self
            .state
            .reaction_until_ms
            .is_some_and(|until| now_ms >= until)
        {
            self.state.reaction_until_ms = None;
            if let Some(action) = self.state.reaction_action {
                self.reaction(ai, *at, now_ms, action, None);
            }
        }
        self.run_engine_actions(ai, *at, now_ms, around.held);
        self.follow_triggers(ai, now_ms, around.held, &mut thought);
        // A stun that the tree dropped leaves the body.
        if self.state.stun_slot.is_some() && !self.plays_stun() {
            self.state.stun_slot = None;
            self.state.stun_end = None;
        }
        let control = around
            .held
            .map_or_else(Control::default, |held| held.control);
        if !control.may_fight() {
            // A stunned mob stands and its swing is lost. Observed (retail): 345 mobs went from
            // 1.79 to 0.23 m/s in a stun, and 73 to 89 % of the player's stuns started the
            // fragment `Stun` 0.43 to 0.63 s after the hit: the tree plays it in the reaction to
            // that hit. Inferred: with no reaction (its grit took the hit) the tree waits.
            self.stun_reaction(ai, *at, now_ms);
            self.state.stop_moving();
            self.state.end_attack(now_ms);
            if self.state.reaction_action.is_none() && !self.plays_stun() {
                return thought;
            }
        }
        self.end_stun(ai, now_ms, around.held);
        self.run_own_moves(ai, *at, now_ms, around.held);
        self.follow_triggers(ai, now_ms, around.held, &mut thought);
        let had = self.state.target;
        let passive = self.passive(ai);
        let perceived = self.state.perceive(ai, *at, passive, around);
        self.log_target_change(ai, had, *at);
        let perceived_target = self.state.target;
        // Out of the fight and home: the trail of its way out is done with.
        if self.state.target.is_none() && !self.state.resetting(ai) {
            self.state.trail.clear();
        }
        // A target its group gave it is not shared on: one mob's aggro reaches its own group
        // only (Inferred from the slice's share distance and cap, which bound one share).
        // Observed: live 2026-11-30 16:55:28.98 to 16:55:29.22 one hit gave 15 beach boars up to
        // 98 m away the player, each boar's share reaching the next; in nine retail starts of a
        // beach boar's fight with a player (newchar 2026-09-18, Windsward 2026-11-30) no other
        // boar went into combat within 20 m in the 3 s after.
        let shared = std::mem::take(&mut self.state.shared);
        if had.is_none() && !shared {
            thought.acquired = self.state.target;
        }
        let others = Others {
            entity: around.entity,
            seen: around.seen,
            mobs: around.mobs,
            ground: Some(around.ground),
            held: around.held,
        };
        self.state.drop_old_picks(now_ms);
        let acted_on = self.state.acted_on(ai, *at, now_ms, others);
        self.state.fire_windows(
            ai,
            (around.entity, *at),
            now_ms,
            acted_on.as_deref(),
            &mut thought,
        );
        if now_ms < self.state.next_tick_ms {
            return thought;
        }
        let last_ms = self.state.last_step_ms.unwrap_or(now_ms);
        let dt_ms = now_ms.saturating_sub(last_ms).min(MAX_STEP_MS);
        self.state.last_step_ms = Some(now_ms);
        self.state.note_passing(now_ms, last_ms);
        // A step below a second.
        #[allow(clippy::cast_precision_loss, reason = "a step below a second")]
        let dt_s = dt_ms as f32 / MS_PER_S;
        // A root (`NoNav`) holds the mob where it stands; it still turns and attacks. Observed
        // (retail): 848 mobs went from 1.94 to 0.15 m/s while such an effect held them, with 0.20
        // attacks per second against 0.24 before. The player's roots have no `NoDodge`.
        let target_at = match &acted_on {
            Some(targets) => targets.first().map(|target| target.position),
            None => perceived.target.map(|target| target.position),
        };
        if control.may_walk() {
            self.state
                .move_and_turn(ai, &mut self.brain, at, target_at, around, dt_s);
            self.state
                .home_in(ai, at, target_at, around.seen, around.ground, now_ms, false);
            // A run that got to its target strikes now: the tree's next action starts in this
            // step and takes the windows of the run away.
            self.state.fire_windows(
                ai,
                (around.entity, *at),
                now_ms,
                acted_on.as_deref(),
                &mut thought,
            );
        } else {
            self.state.speed_mps = 0.0;
            self.state
                .home_in(ai, at, target_at, around.seen, around.ground, now_ms, true);
        }
        // A plan that ends at once after an action of the sim is planned again after the
        // action ([`Brain::tick`]). A move of its own keeps the tree still
        // ([`CageAction::own_move`]), and so does a fight's script.
        let plans = if self.state.own_move.is_some() || self.state.call.is_some() {
            0
        } else {
            MAX_PLANS_PER_TICK
        };
        for _ in 0..plans {
            let mut out = Vec::new();
            let (picks, node_picks, again) = {
                let mut view = self.state.view(ai, *at, now_ms, passive);
                view.scope = RefCell::default();
                view.target = perceived.target;
                view.ground = Some(around.ground);
                view.others = others;
                view.held = around.held;
                let again = self.brain.tick(&ai.runtime, &view, &mut out);
                (view.picks.get(), view.node_picks.into_inner(), again)
            };
            self.state.picks = picks;
            self.state.node_picks = node_picks;
            self.apply(ai, *at, now_ms, out, &mut thought, others);
            if !again {
                break;
            }
        }
        thought.ticked = true;
        self.log_target_change(ai, perceived_target, *at);
        let activity = if self.state.target.is_some() {
            Activity::Combat
        } else if self.state.motion.is_some() {
            Activity::Moving
        } else {
            Activity::Idle
        };
        self.state.next_tick_ms = now_ms + ai.rates.interval_ms(activity, perceived.nearest_m);
        thought
    }

    /// Logs the start of an action or move by node `node` playing `task`, when it differs from
    /// the one the mob at `at` started last (the live check of a mob's decisions: one line per
    /// change, not per tick).
    fn log_decision(&mut self, ai: &MobAi, entity: u64, at: Position, node: NodeId, task: NameId) {
        if self.state.decision == Some((node, task)) {
            return;
        }
        self.state.decision = Some((node, task));
        let data = ai.data();
        tracing::debug!(
            mob = entity,
            archetype = self.state.archetype,
            node,
            node_name = ai.name(data.node(node).name),
            task = ai.name(task),
            target = ?self.state.target,
            target_m = ?self.state.target_at.map(|target| target.horizontal_distance(at)),
            reachable = ?self.state.reach.map(|check| check.look),
            x = at.x,
            y = at.y,
            z = at.z,
            "mob decision"
        );
    }

    /// Logs a change of the target from `from` and its reason (the live check of aggro and
    /// leash).
    fn log_target_change(&self, ai: &MobAi, from: Option<u64>, at: Position) {
        if self.state.target != from {
            tracing::debug!(
                archetype = self.state.archetype,
                from = ?from,
                to = ?self.state.target,
                reason = ?self.state.target_reason,
                resetting = self.state.resetting(ai),
                x = at.x,
                y = at.y,
                z = at.z,
                "mob target changed"
            );
        }
    }

    /// How far the target of a move may go from where it was before the move's point is picked
    /// again: the `m_targetRepathDistance` of the navigation config, or the node's own.
    #[allow(clippy::cast_possible_truncation, reason = "a node field of metres")]
    fn repath_m(
        &self,
        ai: &MobAi,
        node: NodeId,
        config: Option<&NavConfig>,
        view: &View<'_>,
    ) -> f32 {
        if let Some(config) = config {
            return config.target_repath_distance;
        }
        let NodeKind::Navigation(nav) = &ai.data().node(node).kind else {
            return 0.0;
        };
        self.brain
            .resolve(&ai.runtime, view, &nav.motion.target_repath_distance)
            .and_then(Value::as_number)
            .map_or(0.0, |value| value as f32)
    }

    /// The steering of a navigation config of the archetype, or of the node's own fields. The
    /// node's own `ArrivalThreshold` is its arrival also under a config: under one config the
    /// trees set it per node, from 0.1 to 8 m (`MoveToTarget` 2, 2.5, 4, 6 and 8 m with the
    /// `RunToTarget` config). With the config's 0.5 m a ghost 0.51 m from its route point
    /// reached every `ResetToHome` pick (up to 0.5 m from the point toward it) at once, never
    /// moved, and its reset started again for good (live 2026-12-10, 18 resets at one spot); the
    /// node's 0.2 m walks it in. Its speeds go by the held effects' `MoveSpeedMod`s
    /// ([`HeldEffects::speed_scale`]).
    ///
    /// A navigation node that sets its `MaxSpeed` runs at it, also under a config (Observed: of
    /// the retail walks where the two differ, 460 go at the node's speed and 2 at the config's).
    /// The blight fiend runs at its node's 4.5 m/s times its scale; the swamp fiend has the same
    /// tree with the default on its run nodes and runs at its config's 5.5 m/s.
    fn steering(
        &self,
        ai: &MobAi,
        node: NodeId,
        config: Option<&NavConfig>,
        view: &View<'_>,
    ) -> Steering {
        let scale = self.state.scale;
        let speed_scale = scale * HeldEffects::speed_scale(view.held);
        let resolved = |param: &Param| {
            self.brain
                .resolve(&ai.runtime, view, param)
                .and_then(Value::as_number)
                // Node fields of metres and seconds.
                .map(|value| value as f32)
        };
        let number = |param: &Param| resolved(param).unwrap_or(0.0);
        let own = match &ai.data().node(node).kind {
            NodeKind::Navigation(nav) => Some((&nav.motion, &nav.turn_rate)),
            // Inferred: `DirectionChangeRateDegs` (360 on every strafe node) is the turn rate of a
            // strafe without a config; its facing converges by `FacingConvergenceRate`, a time
            // in seconds ([`StrafeFacing`]).
            NodeKind::Strafe(strafe) => Some((&strafe.motion, &strafe.direction_change_rate)),
            _ => None,
        };
        let own_arrival_m = own.and_then(|(motion, _)| resolved(&motion.arrival_threshold));
        if let Some(config) = config {
            let run = Some(config.kind) == ai.names.run_config;
            let max_speed_mps = match &ai.data().node(node).kind {
                NodeKind::Navigation(nav) if nav.motion.sets_max_speed => {
                    resolved(&nav.motion.max_speed)
                }
                _ => None,
            }
            .unwrap_or(config.max_speed);
            return Steering {
                max_speed_mps: self
                    .state
                    .run_speed_mps
                    .filter(|_| run)
                    .map_or(max_speed_mps * speed_scale, |run_mps| {
                        run_mps * HeldEffects::speed_scale(view.held)
                    }),
                min_speed_mps: config.min_speed * speed_scale,
                acceleration_mps2: config.linear_acceleration * scale,
                deceleration_mps2: config.linear_deceleration * scale,
                turn_rate_deg_s: config.turn_rate_deg,
                arrival_m: own_arrival_m.unwrap_or(config.arrival_threshold),
            };
        }
        let Some((motion, turn_rate)) = own else {
            return STANDING;
        };
        Steering {
            max_speed_mps: number(&motion.max_speed) * speed_scale,
            min_speed_mps: number(&motion.min_speed) * speed_scale,
            acceleration_mps2: number(&motion.linear_acceleration) * scale,
            deceleration_mps2: number(&motion.linear_deceleration) * scale,
            turn_rate_deg_s: number(turn_rate),
            arrival_m: own_arrival_m.unwrap_or(0.0),
        }
    }

    /// Applies the tree's commands at `now_ms` to the mob at `at`; its remote actions reach
    /// `others`.
    fn apply(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        out: Vec<Command>,
        thought: &mut Thought,
        others: Others<'_>,
    ) {
        let passive = self.passive(ai);
        for command in out {
            match command {
                Command::PlayTask {
                    slot,
                    node,
                    task,
                    action,
                    done_at_ms,
                    turn_rad,
                } => {
                    self.log_decision(ai, others.entity, at, node, task);
                    let tags = self.brain.tags();
                    self.state.start_aim(ai.data(), slot, node);
                    self.state
                        .play(ai, tags, slot, task, action, done_at_ms, turn_rad, now_ms);
                    let picked = ai.names.leap_place.and_then(|key| self.brain.fact(key));
                    if let Some(Value::Vec3(spot)) = picked {
                        self.state
                            .start_leap(ai, tags, action, (at, position_of(spot)), now_ms);
                    }
                    if let Some(swing) = &mut self.state.open_swing {
                        swing.spares_downed = !ends_downed(ai, node);
                    }
                    if self.state.stun_slot == Some(slot) {
                        // The stun takes the body from the reaction.
                        self.state.reaction_until_ms = None;
                        self.state.reaction_action = None;
                        self.end_effects(ai, |of| of == MoveOf::Body);
                        self.state.end_triggers(TriggerOf::Reaction);
                    }
                    self.start_task_effects(ai, (slot, node), action, now_ms, others.held);
                    self.follow_triggers(ai, now_ms, others.held, thought);
                }
                Command::EndTask { slot } => {
                    self.state.end_aim(slot);
                    if self.state.task_slot == Some(slot) {
                        self.state.end_attack(now_ms);
                        self.state.turn = None;
                    }
                }
                Command::TaskOver { slot } => self.end_effects(
                    ai,
                    |of| matches!(of, MoveOf::Tree { slot: over, .. } if over == slot),
                ),
                Command::Navigate {
                    slot,
                    node,
                    task,
                    destination,
                    config,
                } => {
                    let config_index = config;
                    let config = config
                        .and_then(|index| ai.arch(self.state.archetype)?.nav_configs.get(index));
                    let steering = {
                        let view = self.state.view(ai, at, now_ms, passive);
                        self.steering(ai, node, config, &view)
                    };
                    // A move to where the mob stands is done at once and shows no move: retail
                    // ends a navigation at its arrival (Inferred), and the live pistoleer of
                    // archetype 678 played `Move_CAGE_Task` 1,190 times on its own waypoint at
                    // (7773.8, 3565.8), its Patrol sub-tree's `PatrolMove` (node 1173) before
                    // each waypoint task: it walked in place (sim log 2026-11-12 14:28 to 14:35).
                    if let Destination::Point(point) = destination
                        && at.horizontal_distance(position_of(point)) <= steering.arrival_m
                    {
                        self.state.stop_moving();
                        self.brain.report_motion(slot, MotionOutcome::Arrived);
                        continue;
                    }
                    let flees = match &ai.data().node(node).kind {
                        NodeKind::Navigation(nav) => {
                            nav.motion.nav_config.is_some()
                                && nav.motion.nav_config == ai.names.flee_config
                        }
                        _ => false,
                    };
                    // A run to a target that the mob already stands at is done at once too.
                    // Observed: with the player under 1.75 m away (the runs pick a place up to
                    // 1.5 m from it) 52 of 1,392 retail attacks were followed by a run and 1,340
                    // by the next attack, and from 3 m on 260 of 835 by a run; of 29,299 attacks
                    // 133 were followed by a run of under 0.35 s and an attack.
                    let picks = picking_node(ai.data(), node, &self.state.trackers);
                    let runs_to = match picks {
                        // a run under a pick goes to the picked one, not to the mob's own target
                        Some(picks) => self
                            .state
                            .picked_by(ai, at, now_ms, (picks, others))
                            .map(|picked| picked.first().map(|first| first.position)),
                        None => None,
                    }
                    .unwrap_or(self.state.target_known_at);
                    if matches!(destination, Destination::Target)
                        && !flees
                        && others.ground.zip(runs_to).is_some_and(|(ground, runs_to)| {
                            self.state.stands_at_target(
                                ai,
                                (at, runs_to),
                                config_index.map(Around::Config),
                                steering.arrival_m,
                                ground,
                            )
                        })
                    {
                        self.state.stop_moving();
                        self.brain.report_motion(slot, MotionOutcome::Arrived);
                        continue;
                    }
                    // A point the node picked around the target is picked again as the target
                    // moves, as the config's point of a move to the target is. Kept as it was
                    // picked, the mob ran to where the player had been and hit the air (live
                    // 2026-11-23 23:17:33 to 23:17:40: a skeleton of archetype 617 ran
                    // `RunToTarget_TicketPosition`, node 574, to the player's place of 3 s
                    // before and played `Attack_2H_Flurry` 11.35 m from the player).
                    let picks_around = |origin: PositionType| match &ai.data().node(node).kind {
                        NodeKind::Navigation(nav) => {
                            nav.nav_key.is_none()
                                && nav
                                    .motion
                                    .select_position
                                    .as_ref()
                                    .is_some_and(|params| params.origin == origin)
                        }
                        _ => false,
                    };
                    let around_target = picks_around(PositionType::Target);
                    let to_waypoint = picks_around(PositionType::WaypointPosition);
                    let repath_m = {
                        let view = self.state.view(ai, at, now_ms, passive);
                        self.repath_m(ai, node, config, &view)
                    };
                    let kind = match (destination, self.state.target_at) {
                        (Destination::Point(point), Some(target_at)) if around_target => {
                            MotionKind::Follow {
                                goal: Some((position_of(point), target_at)),
                                repath_m,
                                around: Some(Around::Node(node)),
                            }
                        }
                        (Destination::Point(point), _) => MotionKind::To(position_of(point)),
                        (Destination::Target, _) if flees => match config_index.map(Around::Config)
                        {
                            Some(around) if around.params(ai, self.state.archetype).is_some() => {
                                MotionKind::Flight { goal: None, around }
                            }
                            _ => MotionKind::Away,
                        },
                        (Destination::Target, _) => MotionKind::Follow {
                            goal: None,
                            repath_m,
                            around: config_index.map(Around::Config),
                        },
                    };
                    let mut motion = Motion {
                        slot,
                        kind,
                        steering,
                        to_waypoint,
                        start: None,
                    };
                    // A point around the target (`PositionType::Target`) follows the mob's own.
                    if around_target {
                        self.state.aim = None;
                    } else {
                        self.state.start_aim(ai.data(), slot, node);
                    }
                    self.log_decision(ai, others.entity, at, node, task);
                    let tags = self.brain.tags();
                    self.state.turn = None;
                    motion.start =
                        WalkStart::of(ai, self.state.archetype, tags, node, config, task);
                    if motion.start.is_none() {
                        self.state.show_walk(ai, tags, &motion, task, now_ms);
                    }
                    self.state.motion = Some(motion);
                    if let Some((action, _)) = ai.action_of_task(self.state.archetype, task) {
                        self.start_task_effects(ai, (slot, node), action, now_ms, others.held);
                    }
                }
                Command::Strafe {
                    slot,
                    node,
                    task,
                    config,
                } => {
                    let NodeKind::Strafe(strafe) = &ai.data().node(node).kind else {
                        continue;
                    };
                    self.log_decision(ai, others.entity, at, node, task);
                    let config = config
                        .and_then(|index| ai.arch(self.state.archetype)?.nav_configs.get(index));
                    let (steering, ideal, lateral, convergence_s) = {
                        let view = self.state.view(ai, at, now_ms, passive);
                        // A field the node leaves unset comes from the slice's strafe config
                        // ([`strafe_config_number`]).
                        let number = |param: &Param, field: &str| {
                            self.brain
                                .resolve(&ai.runtime, &view, param)
                                .and_then(Value::as_number)
                                .or_else(|| strafe_config_number(config, field))
                        };
                        (
                            self.steering(ai, node, config, &view),
                            (
                                number(&strafe.ideal_distance_min, IDEAL_MIN_FIELD).unwrap_or(0.0),
                                number(&strafe.ideal_distance_max, IDEAL_MAX_FIELD).unwrap_or(0.0),
                            ),
                            number(&strafe.lateral_frequency_min, LATERAL_MIN_FIELD)
                                .zip(number(&strafe.lateral_frequency_max, LATERAL_MAX_FIELD)),
                            number(&strafe.facing_convergence_rate, FACING_CONVERGENCE_FIELD),
                        )
                    };
                    // Seconds of the node.
                    #[allow(clippy::cast_possible_truncation, reason = "seconds of the node")]
                    let facing = convergence_s.filter(|time_s| *time_s > 0.0).map_or(
                        StrafeFacing::TurnRate,
                        |time_s| StrafeFacing::Converge {
                            time_s: time_s as f32,
                        },
                    );
                    // Inferred: one sideways move lasts a random time of its lateral move
                    // frequency (seconds); retail strafes of 31 to 1303 ms were cut earlier by the
                    // next plan (trace finding b).
                    let lateral_s =
                        lateral.map_or(0.0, |(min, max)| self.state.picks.range(min, max));
                    let left = self.state.picks.unit() < HALF;
                    // Metres and seconds of the node.
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "metres and seconds of the node"
                    )]
                    let (ideal_m, until_ms) = (
                        (ideal.0 as f32, ideal.1 as f32),
                        now_ms + (lateral_s * MS_PER_S_F64) as u64,
                    );
                    self.state.motion = Some(Motion {
                        slot,
                        kind: MotionKind::Strafe {
                            ideal_m,
                            left,
                            until_ms,
                            facing,
                        },
                        steering,
                        to_waypoint: false,
                        start: None,
                    });
                    self.state.start_aim(ai.data(), slot, node);
                    self.state.show(ai, slot, task, now_ms);
                    if let Some((action, _)) = ai.action_of_task(self.state.archetype, task) {
                        self.start_task_effects(ai, (slot, node), action, now_ms, others.held);
                    }
                    self.state
                        .begin_shown_triggers(ai, self.brain.tags(), now_ms);
                }
                Command::StopMotion { slot } => {
                    self.state.end_aim(slot);
                    if self.state.motion.is_some_and(|motion| motion.slot == slot) {
                        self.state.end_triggers(TriggerOf::Tree);
                        self.state.stop_moving();
                    }
                }
                Command::StatusEffect {
                    effect,
                    apply,
                    node,
                } => {
                    self.status_effect(ai, effect, apply, thought);
                    self.log_reset(ai, others.entity, (effect, apply), node, at, now_ms);
                }
                Command::LockTarget(locked) => self.state.locked = locked,
                Command::ManualTarget(point) => self.state.manual = point.map(position_of),
                Command::Action { node, target_index } => match &ai.data().node(node).kind {
                    NodeKind::ExecuteSpawn {
                        slice,
                        count,
                        position_key,
                        ..
                    } => {
                        let view = self.acting_view(ai, at, now_ms, others, node);
                        let count = self
                            .brain
                            .resolve(&ai.runtime, &view, count)
                            .and_then(Value::as_number)
                            // A handful of adds.
                            .map_or(0, |count| count.max(0.0).round() as u32);
                        // a fact, or the place of its tracker's target (`Action_Target_Pos`)
                        let at = position_key
                            .and_then(|key| {
                                let point = Param::of_key(key);
                                self.brain.resolve(&ai.runtime, &view, &point)
                            })
                            .and_then(Value::as_vec3)
                            .map(position_of);
                        thought.summons.push(Summon {
                            asset: slice.guid,
                            count,
                            at,
                        });
                    }
                    NodeKind::SelectWaypoint => {
                        if let Some(route) = &mut self.state.route {
                            route.advance(&mut self.state.picks);
                            route.visit(self.state.picks.unit());
                        }
                    }
                    NodeKind::TriggerEntity { trigger } => self.trigger(ai, *trigger, thought),
                    NodeKind::TriggerRemoteEntity {
                        trigger,
                        all_targets,
                        ..
                    } => {
                        let view = self.acting_view(ai, at, now_ms, others, node);
                        let targets = view.remote_targets(*all_targets, target_index);
                        thought
                            .remote_triggers
                            .extend(targets.into_iter().map(|mob| (mob, *trigger)));
                    }
                    NodeKind::SetRemoteFact {
                        fact,
                        value,
                        overwrite,
                        ..
                    } => {
                        let view = self.acting_view(ai, at, now_ms, others, node);
                        let value = self.brain.resolve(&ai.runtime, &view, value);
                        let (Some(key), Some(value)) = (ai.data().key(ai.name(*fact)), value)
                        else {
                            continue;
                        };
                        // Inferred: the node names no `UseAllAvailableTargets`; it sets the fact
                        // on every target.
                        let targets = view.remote_targets(true, target_index);
                        thought
                            .remote_facts
                            .extend(targets.into_iter().map(|mob| RemoteFact {
                                mob,
                                key,
                                value,
                                overwrite: *overwrite,
                            }));
                    }
                    // Observed: the node names no target, and each of the orders that the trees
                    // of the game give is read by the tree of a slice that the giver spawned.
                    // Six stand under a tracker, and it picks a place (`Horus_Teleport_Location`)
                    NodeKind::AssignOrder { order } => thought.calls.push(*order),
                    NodeKind::CompleteOrder => self.state.order = None,
                    NodeKind::SetBeam {
                        beam,
                        active,
                        aim_mode,
                        lock_target,
                    } => {
                        let view = self.acting_view(ai, at, now_ms, others, node);
                        let mode = self
                            .brain
                            .resolve(&ai.runtime, &view, aim_mode)
                            .and_then(Value::as_number)
                            // A small enum value.
                            .map_or(0, |mode| mode.max(0.0) as u32);
                        // The target of the node's tracker, else the mob's own.
                        let target = view
                            .action_targets()
                            .and_then(|targets| Some(targets.first()?.entity))
                            .or(self.state.target);
                        thought.beams.push(BeamOrder {
                            beam: *beam,
                            aim: active.then_some(BeamAim {
                                mode,
                                target,
                                locked: *lock_target,
                            }),
                        });
                    }
                    NodeKind::SpawnProjectile(params) => {
                        let view = self.acting_view(ai, at, now_ms, others, node);
                        let named = self
                            .brain
                            .resolve(&ai.runtime, &view, &params.target_pos)
                            .and_then(Value::as_vec3);
                        match named {
                            Some([x, y, z]) => thought.launches.push(Position { x, y, z }),
                            None => thought.launches.extend(
                                view.action_targets()
                                    .into_iter()
                                    .flatten()
                                    .map(|target| target.position),
                            ),
                        }
                    }
                    NodeKind::UpdateNwTags { main, operations } => {
                        if let Some(tags) = self
                            .state
                            .tags_after(std::iter::once(main).chain(operations))
                        {
                            self.state.nw_tags = tags;
                        }
                    }
                    other => tracing::warn!(
                        archetype = self.state.archetype,
                        node = ?std::mem::discriminant(other),
                        "tree action the sim does not run went out"
                    ),
                },
                Command::EncounterEvent(event) => {
                    tracing::debug!(
                        archetype = self.state.archetype,
                        event = ai.name(event),
                        "tree encounter event"
                    );
                    thought.encounter_events.push(event);
                }
                Command::TrackActionTargets(Some(tracker)) => self.state.start_tracker(tracker),
                Command::TrackActionTargets(None) => {
                    self.state.trackers.pop();
                }
                // The tags stay in the brain (the replicated tag state reads them).
                Command::Tag { .. } => {}
            }
        }
    }

    /// The world as the remote action `node` reads it: its targets are those of the node, else of
    /// its tracker.
    fn acting_view<'a>(
        &'a self,
        ai: &'a MobAi,
        at: Position,
        now_ms: u64,
        others: Others<'a>,
        node: NodeId,
    ) -> View<'a> {
        let mut view = self.state.view(ai, at, now_ms, self.passive(ai));
        view.others = others;
        view.scope = RefCell::new(
            picking_node(ai.data(), node, &self.state.trackers)
                .into_iter()
                .collect(),
        );
        view
    }

    /// Runs the slice triggers named `trigger` of the mob's archetype: each joins `thought`.
    fn trigger(&self, ai: &MobAi, trigger: NameId, thought: &mut Thought) {
        thought.triggers.extend(self.slice_triggers(ai, trigger));
    }

    /// the components of its slice that `trigger` names
    fn slice_triggers(&self, ai: &MobAi, trigger: NameId) -> Vec<SliceTriggerRef> {
        let name = ai.name(trigger);
        let arch = ai.arch(self.state.archetype);
        let named: Vec<SliceTriggerRef> = arch
            .into_iter()
            .flat_map(|arch| arch.triggers_named(name, |id| ai.name(id)))
            .copied()
            .collect();
        if named.is_empty() {
            tracing::debug!(
                archetype = self.state.archetype,
                trigger = name,
                "trigger of no slice component"
            );
        }
        named
    }

    /// what its `Death` action does when it dies at `at` at `now_ms`, each with its time: the
    /// triggers of its slice, at once or with the first marker of the action that turns their
    /// branch on, and what its clips bring. a mob that plays its death already goes on with it.
    ///
    /// Observed (game data): `Reunion` of the brothers of Umberto and `Check_Death` of the jester
    /// clones hang on `Death` alone. Observed (retail): 14 clear areas of Medusa, each 3.0 s, 6 of
    /// the hercyne broodmother and 9 orbs of the ice trial came with a death
    pub fn death_deeds(
        &mut self,
        ai: &MobAi,
        at: Position,
        now_ms: u64,
        held: Option<&HeldEffects>,
    ) -> Vec<(u64, DeathDeed)> {
        let aliased = ai.aliased(self.state.archetype, ai.names.death);
        let Some((action, cage)) =
            aliased.and_then(|action| Some((action, ai.cage_action(action)?)))
        else {
            return Vec::new();
        };
        let plays = self.state.shown.filter(|shown| shown.action == action);
        let started_ms = plays.map_or(now_ms, |shown| shown.started_ms);
        let mut looks_ms = vec![started_ms];
        looks_ms.extend(marker_starts_ms(ai, self.brain.tags(), cage, started_ms));
        looks_ms.sort_unstable();
        let mut deeds = Vec::new();
        for trigger in &cage.triggers {
            let holds = |at_ms: &u64| {
                let dies = MarkedPlay {
                    action,
                    started_ms,
                    from_ms: *at_ms,
                };
                self.with_plays(ai, *at_ms, held, (None, &[dies]), |mob| {
                    trigger.condition.holds_with(mob)
                })
            };
            let looks = looks_ms.iter().copied().find(holds);
            if let Some(at_ms) = looks.filter(|at_ms| plays.is_none() || *at_ms > now_ms) {
                let named = self.slice_triggers(ai, trigger.trigger);
                deeds.extend(
                    named
                        .into_iter()
                        .map(|own| (at_ms, DeathDeed::Trigger(own))),
                );
            }
        }
        // a move that goes on after the death keeps its own
        let held_windows = plays
            .is_none()
            .then(|| std::mem::take(&mut self.state.windows));
        if held_windows.is_some() {
            let has_tag = |tag: NameId| self.brain.tags().contains(&tag);
            let comes = |clip: &&ProcWindow| self.clip_holds(ai, clip, now_ms, held);
            let windows = |variant: &'_ FragmentVariant| -> Vec<ProcWindow> {
                variant.windows.iter().filter(&comes).cloned().collect()
            };
            let body = cage.variant(&has_tag).map(windows).unwrap_or_default();
            let weapon = cage
                .weapon_variant(&has_tag)
                .map(windows)
                .unwrap_or_default();
            self.state.open_spawns(ai, (&body, &weapon), now_ms);
        }
        let state = &self.state;
        deeds.extend(state.windows.iter().filter_map(|window| {
            let deed = match window.act {
                WindowAct::Bring { thing, place, .. } => {
                    DeathDeed::Thing(state.brought(at, thing.asset, place))
                }
                WindowAct::BringCreature(asset, place) => {
                    DeathDeed::Creature(state.brought(at, asset, place))
                }
                _ => return None,
            };
            Some((window.at_ms, deed))
        }));
        if let Some(windows) = held_windows {
            self.state.windows = windows;
        }
        deeds
    }

    /// whether the named condition of the spawn clip `clip` holds. Observed (game data): only the
    /// deaths of the admiral's world boss barrel have one, its fire or no fire
    fn clip_holds(
        &self,
        ai: &MobAi,
        clip: &ProcWindow,
        now_ms: u64,
        held: Option<&HeldEffects>,
    ) -> bool {
        if Some(clip.kind) != ai.names.spawn_clip {
            return true;
        }
        let name = param_of(clip, ai.names.spawn_condition);
        let mut named = ai.data().clip_conditions.iter();
        named
            .find(|(own, _)| Some(*own) == name)
            .is_none_or(|(_, condition)| {
                self.with_cage(ai, now_ms, held, |mob| condition.holds_with(mob))
            })
    }

    /// Logs the start of a leash reset of mob `entity` by tree node `node` (the live check of the
    /// leash): what the tree's leash conditions read then. `tree_waypoint` is the
    /// `Waypoint_Pos` the tree reads: the point, or where the mob's move to it ended short.
    fn log_reset(
        &self,
        ai: &MobAi,
        entity: u64,
        (effect, apply): (NameId, bool),
        node: NodeId,
        at: Position,
        now_ms: u64,
    ) {
        if !apply || (Some(effect) != ai.names.reset && Some(effect) != ai.names.reset_no_heal) {
            return;
        }
        let state = &self.state;
        let tree_waypoint = state.route.as_ref().and_then(RouteWalk::waypoint_pos);
        tracing::debug!(
            mob = entity,
            archetype = state.archetype,
            node,
            since_reachable_ms = ?state.unreached_ms(at, now_ms),
            from_spawn_m = at.horizontal_distance(state.spawn),
            from_waypoint_m = ?state.route.as_ref().and_then(RouteWalk::point).map(|point| at.horizontal_distance(point)),
            from_tree_waypoint_m = ?tree_waypoint.map(|point| at.horizontal_distance(point)),
            tree_waypoint_rise_m = ?tree_waypoint.map(|point| point.z - at.z),
            target_at = ?state.target_at,
            x = at.x,
            y = at.y,
            z = at.z,
            "mob leash reset"
        );
    }

    /// The tree applies (`apply`) or removes status effect `effect`. The sim keeps the effects
    /// for the `SE_` keys; a leash reset (`ResetAI`, `ResetAINoHeal`) ends the fight, and the
    /// end of `ResetAI` heals (see [`Thought::healed`]).
    fn status_effect(&mut self, ai: &MobAi, effect: NameId, apply: bool, thought: &mut Thought) {
        let state = &mut self.state;
        let change = if apply {
            EffectChange::On
        } else {
            EffectChange::Off(EffectRemoval::WHOLE)
        };
        state.status_changes.push((effect, change));
        if apply {
            if !state.statuses.contains(&effect) {
                state.statuses.push(effect);
            }
            if Some(effect) == ai.names.reset || Some(effect) == ai.names.reset_no_heal {
                // Inferred: the reset walks home and forgets the fight.
                state.target = None;
                state.threat.clear();
                state.last_damage = None;
            }
        } else {
            state.statuses.retain(|known| *known != effect);
            thought.healed |= Some(effect) == ai.names.reset;
        }
    }
}

/// The moves of the grid of `arch` that `is_one` picks, in the grid's order.
fn grid_moves(data: &AiData, arch: &Archetype, is_one: fn(&CageAction) -> bool) -> Vec<u32> {
    arch.grid
        .and_then(|grid| data.grids.get(grid as usize))
        .into_iter()
        .flat_map(|grid| &grid.actions)
        .map(|(_, action)| *action)
        .filter(|action| data.cage_actions.get(*action as usize).is_some_and(is_one))
        .collect()
}

/// The steering of a node that does not move.
const STANDING: Steering = Steering {
    max_speed_mps: 0.0,
    min_speed_mps: 0.0,
    acceleration_mps2: 0.0,
    deceleration_mps2: 0.0,
    turn_rate_deg_s: 0.0,
    arrival_m: 0.0,
};

/// When a fragment of `length_ms` that started at `now_ms` ends its action, `offset_s` before its
/// own end.
fn ends_after(now_ms: u64, length_ms: u64, offset_s: f32) -> u64 {
    // An offset of a few seconds.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an offset of a few seconds"
    )]
    let offset_ms = (offset_s * MS_PER_SECOND_F32).round() as u64;
    now_ms + length_ms.saturating_sub(offset_ms)
}

/// the effects of `m_initialStatusEffects` of a creature of `archetype`: those its mind alone
/// keeps, and those that the sim puts on it, for a creature whose own abilities test them (the
/// barrels of the admiral). the cards do not show the others (Observed: no `AI_Enable_Stagger` on
/// the heavies' and Seraphim's cards)
fn start_statuses(ai: &MobAi, archetype: u32) -> (Vec<NameId>, Vec<(NameId, EffectChange)>) {
    let Some(arch) = ai.arch(archetype) else {
        return (Vec::new(), Vec::new());
    };
    let effects = arch.initial_effects.iter().copied();
    let mut abilities = arch.abilities.iter();
    if abilities.any(|ability| runs_on_mob_events(ai.name(*ability))) {
        let on = effects.map(|effect| (effect, EffectChange::On));
        (Vec::new(), on.collect())
    } else {
        (effects.collect(), Vec::new())
    }
}

/// The text value of parameter `name` of `window`.
fn param_of(window: &ProcWindow, name: Option<NameId>) -> Option<NameId> {
    let name = name?;
    window
        .params
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, value)| *value)
}

/// where the ranged clip `window` takes its ammo from. one that uses ammo takes its `AmmoSlot`; one
/// that does not and names no slice throws the weapon in the hand. Observed (retail, the item number
/// in the state of the projectile): the slot's arrow of archers, also under the legion's own arrow
/// slice; 67, 94 and 135 of the axe, the javelin and the ball in the hand; none for a clip with its
/// own slice and no ammo, nor for the fists of the anubian brute, which use the held weapon's slot
fn ammo_place(ai: &MobAi, window: &ProcWindow) -> Option<AmmoPlace> {
    let text = |name| param_of(window, name).map_or("", |value| ai.name(value).trim());
    if text(ai.names.use_ammo) != PARAM_TRUE {
        return text(ai.names.slice_override)
            .is_empty()
            .then_some(AmmoPlace::Hand);
    }
    param_of(window, ai.names.ammo_slot)
        .filter(|_| text(ai.names.use_held_ammo) != PARAM_TRUE)
        .map(AmmoPlace::Slot)
}

/// The `m_strafeActionParams` fields of a slice's navigation config that a strafe node leaves
/// unset (Observed: the undead pistoleer's `Strafe_Close` sets `IdealDistanceMin` 2.5 and
/// `IdealDistanceMax` 5.5 and no `LateralMovementFrequency`; its slice's `Strafe` config holds
/// `m_lateralMovementFrequencyMin` 1 and `Max` 3). Without them its strafe ended in one tick and
/// it stood in `Combat_Idle` between its shots beside a player (sim test 2026-11-12); retail it
/// shot a player 1 m away every 1 to 2 s (MSQ5-lv25 ledger, 423,090 to 426,024 ms).
const IDEAL_MIN_FIELD: &str = "m_idealDistanceMin";
const IDEAL_MAX_FIELD: &str = "m_idealDistanceMax";
const LATERAL_MIN_FIELD: &str = "m_lateralMovementFrequencyMin";
const LATERAL_MAX_FIELD: &str = "m_lateralMovementFrequencyMax";
/// The slice config's facing convergence time of a strafe (Observed: 0.25 in the `Strafe` and
/// `StrafeFar` configs of the first mate, the beach grenadier and the chaplain, as on every
/// strafe node; [`StrafeFacing`]).
const FACING_CONVERGENCE_FIELD: &str = "m_facingConvergenceRate";

/// The number of strafe field `field` in the slice navigation config `config` (its
/// `action_params`, by the lower-case CRC32 of the field name).
fn strafe_config_number(config: Option<&NavConfig>, field: &str) -> Option<f64> {
    let crc = nw_formats::objectstream::lowercase_crc32(field);
    config?
        .action_params
        .iter()
        .find(|(known, _)| *known == crc)
        .and_then(|(_, value)| value.as_number())
}

/// How far a normal mob chases from its spawn where the game data and the captures give no
/// value: 50 yards. Player's design choice 2026-11-12, used only where the game data and the
/// captures give no value (898 of the 922 archetypes take their slice's `CombatLeashDistance` or
/// their trees' literal; the other 24 are spell slices, hazards, catacomb bosses and gorillas).
const NORMAL_CHASE_M: f32 = 45.72;
/// How far a named mob chases: 75 yards. Player's design choice 2026-11-12, used only where the
/// game data and the captures give no value.
const NAMED_CHASE_M: f32 = 68.58;
/// How far an elite or boss mob chases: 100 yards. Player's design choice 2026-11-12, used only
/// where the game data and the captures give no value.
const ELITE_CHASE_M: f32 = 91.44;
/// The starts of the `CreatureType`s of the vitals rows of named mobs (Observed values:
/// `Named_Solo`, `Named_Solo+`).
const NAMED_TYPE: &str = "Named";
/// The `CreatureType`s of the vitals rows of elite and boss mobs (Observed values: `Elite`,
/// `Elite+`, `EliteBoss`, `Dungeon`, `DungeonBoss`, `Raid10`, `Catacombs`, `SoloBoss`, ...): the
/// group content and every boss.
const ELITE_TYPES: [&str; 4] = ["Elite", "Dungeon", "Raid", "Catacombs"];
const BOSS_TYPE: &str = "Boss";

/// whether vitals `CreatureType` `creature_type` is a boss's, the mini bosses too
pub fn is_boss_type(creature_type: &str) -> bool {
    creature_type.contains(BOSS_TYPE)
}

/// The chase distance of a mob of vitals `CreatureType` `creature_type` where the data gives
/// none: elite and boss mobs [`ELITE_CHASE_M`], named mobs [`NAMED_CHASE_M`], every other
/// [`NORMAL_CHASE_M`] (player's design choice 2026-11-12).
pub fn chase_fallback_m(creature_type: Option<&str>) -> f32 {
    let kind = creature_type.unwrap_or_default();
    if is_boss_type(kind) || ELITE_TYPES.iter().any(|elite| kind.starts_with(elite)) {
        ELITE_CHASE_M
    } else if kind.starts_with(NAMED_TYPE) {
        NAMED_CHASE_M
    } else {
        NORMAL_CHASE_M
    }
}

/// Whether the data gives archetype `arch` its chase distance (`combat_leash`, the key
/// `CombatLeashDistance`): its slice's config holds the key, or a condition of its trees reads
/// the key with a literal beside it (`$CombatLeashDistance|70`, the base trees' leashes).
fn chase_from_data(data: &AiData, arch: &Archetype, combat_leash: Option<KeyId>) -> bool {
    let Some(key) = combat_leash else {
        return false;
    };
    if arch.config_value(key).is_some() {
        return true;
    }
    let mut open: Vec<NodeId> = arch
        .trees
        .iter()
        .filter_map(|tree| data.trees.get(tree.tree? as usize)?.root)
        .collect();
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = open.pop() {
        if !seen.insert(id) {
            continue;
        }
        let kind = &data.node(id).kind;
        let gates = match kind {
            NodeKind::BlackboardCondition { gates, .. }
            | NodeKind::DistanceCondition { gates, .. } => Some(&**gates),
            NodeKind::EntityQuery { params, .. } => Some(&params.gates),
            _ => None,
        };
        let literal = gates.is_some_and(|gates| {
            [&gates.entry, &gates.continuation, &gates.interrupt]
                .into_iter()
                .flat_map(|group| &group.conditions)
                .flat_map(|condition| [&condition.left, &condition.right])
                .any(|param| param.key == Some(key) && param.value.is_some())
        });
        if literal {
            return true;
        }
        open.extend(kind.child());
        open.extend(data.children(id).iter().copied());
    }
    false
}

/// The orders that the named clips of the moves call: the name of a clip whose CRC32 is an order
/// that a tree waits for (a literal beside `AI_Order`).
///
/// Observed (build 25810808): `FireOrder` of Isabella's moves and the tree of her cannons;
/// `EmberSpew` of the gruntmaster's move and the tree of his flame grunts.
fn called_orders(data: &AiData, names: &Names) -> HashMap<NameId, u32> {
    let order_key = data.key(EngineKey::AiOrder.name());
    let awaited: HashSet<u32> = data
        .nodes
        .iter()
        .filter_map(|node| match &node.kind {
            NodeKind::BlackboardCondition { gates, .. } => Some(gates),
            _ => None,
        })
        .flat_map(|gates| [&gates.entry, &gates.continuation, &gates.interrupt])
        .flat_map(|group| &group.conditions)
        .filter_map(|condition| match (&condition.left, &condition.right) {
            (key, literal) | (literal, key) if key.key.is_some() && key.key == order_key => {
                literal.value
            }
            _ => None,
        })
        .filter_map(|value| match value {
            Value::Int(order) => u32::try_from(order).ok(),
            _ => None,
        })
        .collect();
    data.cage_actions
        .iter()
        .flat_map(|action| &action.variants)
        .flat_map(|variant| &variant.windows)
        .filter(|window| Some(window.kind) == names.named_clip)
        .filter_map(|window| param_of(window, names.named_clip_name))
        .map(|name| {
            (
                name,
                nw_formats::objectstream::lowercase_crc32(data.name(name)),
            )
        })
        .filter(|(_, order)| awaited.contains(order))
        .collect()
}

/// The path of the shape that the hit of damage clip `window` swings while the body's entry
/// `entry` plays: its own, or, when it names no shape, that of the clip of the weapon's database
/// `weapon` with the same `DamageTableRow` (Inferred: the hit written in both databases, as
/// [`MindState::open_windows`] takes it; the weapon's clip holds the shape of its hit volume).
/// Observed: the undead berserker's `Berserk_Sword_Swing_Right` holds `Undead_1H_Sword_Slash` at
/// 0.41 s without a shape in its body's entry, and at 0.40 s with radius 0.25 and half height
/// 0.35 in its weapon's. Without the shape the Quartermaster of "A Most Mysterious Tablet"
/// (archetype 662) missed a live player 0.96 to 2.06 m away "out of reach" (VM sim log
/// 2026-11-12 16:53:26 to 16:53:48); retail, its hits landed 0.99 to 1.31 m away
/// (`12a_msq_08_destroyrune` ledger, 108,777 to 130,076 ms).
fn shape_of_clip<'a>(
    ai: &MobAi,
    window: &'a ProcWindow,
    weapon: &'a [ProcWindow],
    entry: usize,
) -> Option<&'a Arc<ShapePath>> {
    // A clip of the body's database has one path, one of the weapon's a path per entry.
    let path = |clip: &'a ProcWindow| {
        clip.shapes
            .get(entry)
            .or_else(|| clip.shapes.first())?
            .as_ref()
    };
    path(window).or_else(|| {
        let row = param_of(window, ai.names.damage_row);
        weapon
            .iter()
            .filter(|clip| clip.kind == window.kind && param_of(clip, ai.names.damage_row) == row)
            .find_map(path)
    })
}

const fn point_of(at: Position) -> [f32; 3] {
    [at.x, at.y, at.z]
}

fn position_of(point: [f32; 3]) -> Position {
    Position {
        x: point[0],
        y: point[1],
        z: point[2],
    }
}

fn vec3(at: Position) -> Value {
    Value::Vec3(point_of(at))
}

/// A blackboard with nothing set (a navigation config's own pick reads only its literals).
struct NoBoard;

impl Blackboard for NoBoard {
    fn value(&self, _key: KeyId) -> Option<Value> {
        None
    }

    fn dynamic_scale(&self) -> Option<f64> {
        None
    }
}

/// The world as one mob's tree reads it.
struct View<'a> {
    ai: &'a MobAi,
    state: &'a MindState,
    at: Position,
    now_ms: u64,
    passive: bool,
    target: Option<TargetView>,
    health_share: f32,
    ground: Option<&'a (dyn Ground + Sync)>,
    /// The random numbers of position picks (the tree's own draws are in its brain).
    picks: Cell<Rng48>,
    /// The last picks of its nodes with a targeting profile.
    node_picks: RefCell<Vec<NodePick>>,
    /// The nodes with a targeting profile around the place the tree is at, the innermost last
    /// ([`World::scope_targets`]).
    scope: RefCell<Vec<NodeId>>,
    /// Those its actions can act on.
    others: Others<'a>,
    /// The status effects the sim holds on it.
    held: Option<&'a HeldEffects>,
}

impl View<'_> {
    fn draw(&self) -> f32 {
        let mut rng = self.picks.get();
        let unit = rng.unit();
        self.picks.set(rng);
        unit
    }

    fn max_slope(&self) -> Option<f32> {
        self.ai.arch(self.state.archetype)?.max_slope_deg
    }
}

impl World for View<'_> {
    fn can_play(&self, action: &CageAction) -> bool {
        self.target.is_none_or(|target| target.visible)
            || !aimed_shot::aims_at_target(self.ai, action)
    }

    fn now_ms(&self) -> u64 {
        self.now_ms
    }

    fn engine_value(&self, key: EngineKey) -> Option<Value> {
        let state = self.state;
        let target = self.target;
        Some(match key {
            EngineKey::HasTarget => Value::Bool(target.is_some()),
            EngineKey::TargetScore => {
                target?;
                Value::Float(HELD_TARGET_SCORE)
            }
            EngineKey::TargetDist => Value::Float(target?.distance_m),
            EngineKey::TargetAngle => Value::Float(target?.angle_deg),
            // Where the target faces against the mob: near 0 when it runs away in front of it.
            // Observed (`chasemoves.py`): the bears' `Attack_Lunge_Chase`, in the branch that
            // wants this within 45 degrees, played with the player running within 34 degrees of
            // the bear's facing in 8 of 8 plays of the plain bear.
            EngineKey::OrientationDelta => {
                Value::Float(yaw_gap(state.yaw, target?.facing?).to_degrees())
            }
            EngineKey::TargetPos | EngineKey::TargetLastKnownPos => vec3(target?.position),
            EngineKey::TargetVisible => Value::Bool(target.is_some_and(|target| target.visible)),
            EngineKey::TargetReachable | EngineKey::TargetDirectlyReachable => {
                Value::Bool(target.is_some_and(|target| target.reachable))
            }
            EngineKey::TargetVitalsState => {
                target?;
                Value::Int(state.life_of(state.target?))
            }
            EngineKey::VitalsState => Value::Int(ALIVE_VITALS_STATE),
            EngineKey::TimeSinceTargetReachable => {
                target?;
                let since = state
                    .unreached_ms(self.at, self.now_ms)
                    .unwrap_or(self.now_ms);
                // Seconds of a fight.
                #[allow(clippy::cast_precision_loss, reason = "seconds of a fight")]
                Value::Float(since as f32 / MS_PER_S)
            }
            EngineKey::HealthPercent => Value::Float(self.health_share * PERCENT),
            // Observed: retail swamp shamans play `Shaman_Swamp_Summon_Minion_Single`, in the
            // branch that wants a count of exactly 1.
            EngineKey::MinionCount => Value::Int(i64::from(state.minions)),
            EngineKey::SpawnPos => vec3(state.spawn),
            EngineKey::LastDamagePos => vec3(state.last_damage?),
            EngineKey::FullBodyReaction => {
                Value::Bool(state.reaction_until_ms.is_some() || state.stun_slot.is_some())
            }
            EngineKey::Passive => Value::Int(i64::from(self.passive)),
            EngineKey::WaypointPos => vec3(state.route.as_ref()?.waypoint_pos()?),
            EngineKey::WaypointDuration => Value::Float(state.route.as_ref()?.wait_s()),
            EngineKey::WaypointTask => Value::Text(state.route.as_ref()?.task()?.task),
            EngineKey::WaypointDurationMin => {
                Value::Float(state.route.as_ref()?.task()?.duration_s[0])
            }
            EngineKey::WaypointDurationMax => {
                Value::Float(state.route.as_ref()?.task()?.duration_s[1])
            }
            EngineKey::WaypointAlign => Value::Bool(state.route.as_ref()?.task()?.align),
            EngineKey::LeashOptOut => {
                let opt_out = self
                    .ai
                    .config_number(state.archetype, LEASH_OPT_OUT_PARAM)
                    .unwrap_or(0.0);
                // An opt-out of 0 or 1.
                #[allow(clippy::cast_possible_truncation, reason = "an opt-out of 0 or 1")]
                Value::Int(opt_out.round() as i64)
            }
            EngineKey::DifficultyTier => {
                if let Some(tier) = state.difficulty_tier {
                    return Some(Value::Int(i64::from(tier)));
                }
                let tier = self
                    .ai
                    .config_number(state.archetype, DIFFICULTY_TIER_PARAM)?;
                // A tier of 0 to 3.
                #[allow(clippy::cast_possible_truncation, reason = "a tier of 0 to 3")]
                Value::Int(tier.round() as i64)
            }
            EngineKey::AiOrder => Value::Int(i64::from(state.order?)),
            EngineKey::GuardObjectivePos => vec3(state.guard_objective?.stand),
            EngineKey::GuardObjectiveRootPos => vec3(state.guard_objective?.root),
            EngineKey::AttackObjectivePos => vec3(state.attack_objective?.1.stand),
            EngineKey::AttackObjectiveRootPos => vec3(state.attack_objective?.1.root),
            // The engine's leash: the fallback of a mob whose data gives none; else the slice
            // config and the trees' literals hold it.
            EngineKey::CombatLeashDistance => Value::Float(state.chase_fallback_m?),
            EngineKey::ActionTargetPos => vec3(self.action_targets()?.first()?.position),
            EngineKey::ActionTargetDist => {
                let target = *self.action_targets()?.first()?;
                Value::Float(target.position.horizontal_distance(self.at))
            }
            EngineKey::ActionTargetAngle => {
                let target = *self.action_targets()?.first()?;
                Value::Float(yaw_gap(state.yaw, yaw_toward(self.at, target.position)).to_degrees())
            }
            EngineKey::ActionTargetCount => {
                Value::Int(i64::try_from(self.action_targets()?.len()).unwrap_or(i64::MAX))
            }
            _ => return None,
        })
    }

    fn effect_stacks(&self, effect: &str) -> u32 {
        self.state.effect_stacks(self.ai, self.held, effect)
    }

    fn category_stacks(&self, category: &str) -> u32 {
        self.held.map_or(0, |held| held.category_stacks(category))
    }

    fn position(&self, of: PositionType) -> Option<[f32; 3]> {
        let state = self.state;
        let at = match of {
            PositionType::Own => self.at,
            PositionType::Target | PositionType::LastKnownTarget => self.target?.position,
            // Outside of a node that picks, an action is for the mob's own target.
            PositionType::ActionTarget => match self.action_targets() {
                Some(targets) => targets.first()?.position,
                None => self.target?.position,
            },
            PositionType::SpawnPosition => state.spawn,
            PositionType::LastDamagePosition => state.last_damage?,
            PositionType::WaypointPosition => state.route.as_ref()?.waypoint_pos()?,
            PositionType::GuardObjectivePosition => state.guard_objective?.stand,
            PositionType::AttackObjectivePosition => state.attack_objective?.1.stand,
            // Group, nav link and above-start positions: the sim has no such data (a selected
            // position is a tree fact, read through the blackboard).
            PositionType::SelectedPosition
            | PositionType::GroupCenter
            | PositionType::AboveStartPosition
            | PositionType::NavLinkEndPosition => return None,
        };
        Some(point_of(at))
    }

    fn scope_targets(&self, node: Option<NodeId>) {
        let mut scope = self.scope.borrow_mut();
        match node {
            Some(node) => scope.push(node),
            None => {
                scope.pop();
            }
        }
    }

    fn finds_targets(&self) -> bool {
        self.action_targets()
            .is_none_or(|targets| !targets.is_empty())
    }

    fn entity_query(&self, params: &EntityQueryParams, board: &dyn Blackboard) -> bool {
        // Inferred from the three query nodes of the data ("Check Enemies Dead": `Player`,
        // vitals state 4, radius 0 and 200; "Check For Players": `Player`, radius 100; all with
        // the entry condition `Unused Equal 0`): the node counts the entities with `TagFilter`
        // within `Radius` of `Center` (the mob without one) in `MatchingVitalsState` and not in
        // `NotMatchingVitalsState`, and its entry conditions compare that count (their left
        // operand is the placeholder text `Unused`) with their right operand. A state of 6
        // (past the last state: both fields of "Check For Players" hold it) is no filter, and a
        // radius of 0 is the node's limit of 200 m. The threat filter is 2 with an empty text
        // in every node (Inferred: no filter). Of the dead it knows its own target only.
        // a player at death's door is not alive. Observed (`victorymark.py`): at 36 retail starts
        // of a boss's `Victory` the player was down 30 times, dead 6 times and never alive
        let state = |param: &Param| match param.resolve(&board) {
            Some(Value::Int(state)) if state != NO_VITALS_STATE_FILTER => Some(state),
            _ => None,
        };
        let matching = state(&params.matching_vitals_state);
        let not_matching = state(&params.not_matching_vitals_state);
        let wanted = |own: i64| {
            matching.is_none_or(|state| state == own)
                && not_matching.is_none_or(|state| state != own)
        };
        let centre = match params.center.resolve(&board) {
            Some(Value::Vec3([x, y, z])) => Position { x, y, z },
            _ => self.at,
        };
        // A radius of a few hundred metres.
        #[allow(clippy::cast_possible_truncation, reason = "a radius of at most 200 m")]
        let radius_m = params
            .radius
            .number(&board)
            .map(|radius| radius as f32)
            .filter(|radius| *radius > 0.0)
            .map_or(ENTITY_QUERY_MAX_RADIUS_M, |radius| {
                radius.min(ENTITY_QUERY_MAX_RADIUS_M)
            });
        let within = |at: Position| at.horizontal_distance(centre) <= radius_m;
        let tag = self.ai.name(params.tag_filter);
        let found = if tag.is_empty() || tag == PLAYER_TAG {
            self.others
                .seen
                .iter()
                .filter(|player| {
                    within(player.position) && wanted(self.state.life_of(player.entity))
                })
                .count()
        } else {
            self.others
                .mobs
                .iter()
                .filter(|mob| {
                    mob.entity != self.others.entity
                        && wanted(ALIVE_VITALS_STATE)
                        && within(mob.position)
                        && mob.tags.iter().any(|own| self.ai.name(*own) == tag)
                })
                .count()
        };
        let found = Value::Int(i64::try_from(found).unwrap_or(i64::MAX));
        let entry = &params.gates.entry;
        if entry.is_empty() {
            // Inferred: a query with no condition passes when it finds an entity.
            return found != Value::Int(0);
        }
        entry.holds_for(found, &board)
    }

    fn entities_with_tag(&self, tag: &str) -> u32 {
        let tagged = self
            .mobs_in_reach()
            .filter(|mob| mob.tags.iter().any(|own| self.ai.name(*own) == tag))
            .count();
        u32::try_from(tagged).unwrap_or(u32::MAX)
    }

    fn can_act(&self, kind: &NodeKind, target_index: Option<u32>) -> bool {
        let state = self.state;
        match kind {
            NodeKind::ExecuteSpawn { .. }
            | NodeKind::TriggerEntity { .. }
            | NodeKind::AssignOrder { .. }
            | NodeKind::SelectWaypoint => true,
            NodeKind::SetRemoteFact { fact, .. } => {
                self.ai.data().key(self.ai.name(*fact)).is_some()
                    && self.reaches(kind, target_index)
            }
            NodeKind::TriggerRemoteEntity { .. } => self.reaches(kind, target_index),
            NodeKind::CompleteOrder => state.order.is_some(),
            NodeKind::UpdateNwTags { main, operations } => state
                .tags_after(std::iter::once(main).chain(operations))
                .is_some(),
            // switched at once, whether the slice has the beam or not. Observed: retail plays the
            // move after it, 25 `Bloodshot_Single` after 24 `Bloodshot_Intro`
            NodeKind::SetBeam { .. } => true,
            NodeKind::SpawnProjectile(_) => self
                .ai
                .arch(state.archetype)
                .is_some_and(|arch| arch.launcher.is_some()),
            _ => false,
        }
    }

    fn has_patrol(&self) -> bool {
        self.state.route.is_some()
    }

    fn line_of_sight(&self, _from: [f32; 3], _to: [f32; 3]) -> bool {
        // The server has no level geometry to block a line (Inferred: nothing blocks).
        true
    }

    fn open_above(&self, from: [f32; 3], height_m: f32) -> bool {
        let Some(ground) = self.ground else {
            return true;
        };
        let up = |z_m| Position {
            z: from[2] + z_m,
            ..position_of(from)
        };
        // From over the floor that the feet stand on.
        ground
            .first_solid(up(FLOOR_RAY_ABOVE_M), up(height_m.max(FLOOR_RAY_ABOVE_M)))
            .is_none()
    }

    fn nav_clearance(&self, direction_deg: f64, distance: f64, _from_wall: f64) -> bool {
        let Some(ground) = self.ground else {
            return true;
        };
        // Metres of a node.
        #[allow(clippy::cast_possible_truncation, reason = "metres of a node")]
        let end = ahead(
            self.at,
            turned(self.state.yaw, direction_deg),
            distance as f32,
        );
        floor_line(ground, self.at, end, self.max_slope()).is_some()
    }

    fn select_position(
        &self,
        params: &SelectPositionParams,
        board: &dyn Blackboard,
    ) -> Option<[f32; 3]> {
        let (origin, anchor) = (
            position_of(self.position(params.origin)?),
            position_of(self.position(params.anchor)?),
        );
        let number = |plain, keyed| pick_number(plain, keyed, board);
        let direction = params.direction.number(&board).unwrap_or(0.0);
        // A small whole number.
        #[allow(clippy::cast_possible_truncation, reason = "a small whole number")]
        let base = match direction as i64 {
            ANCHOR_TO_ORIGIN => yaw_toward(anchor, origin),
            ORIGIN_ORIENTATION => self.state.yaw,
            _ => yaw_toward(origin, anchor),
        };
        let start = number(&params.start_angle, &params.start_angle_param).unwrap_or(0.0);
        let stop = number(&params.stop_angle, &params.stop_angle_param).unwrap_or(0.0);
        let span = (stop - start).rem_euclid(FULL_TURN_DEG);
        // a run at the target goes for the middle of its arc, straight in. retail boars: 29 of 56
        // runs ended dead straight, 0 of 45 of ours with an even pick (Observed; Inferred for
        // the other kinds). a walk around another place stays even: what the flag does there is
        // Unknown
        let middle_first = params.favor_middle_angle && params.origin == PositionType::Target;
        let (range_min, range_max) = pick_range(params, board);
        let attempts = number(&params.max_attempts, &params.max_attempts_param)
            .unwrap_or(1.0)
            .max(1.0);
        // A few attempts.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a few attempts"
        )]
        let attempts = attempts as u32;
        for attempt in 1..=attempts {
            let along = if middle_first && attempt == 1 {
                ARC_MIDDLE
            } else {
                f64::from(self.draw())
            };
            let angle = start + along * span;
            let range = range_min + f64::from(self.draw()) * (range_max - range_min);
            // Metres of a pick.
            #[allow(clippy::cast_possible_truncation, reason = "metres of a pick")]
            let point = ahead(origin, turned(base, angle), range as f32);
            let Some(ground) = self.ground else {
                return Some([point.x, point.y, point.z]);
            };
            // A pick that checks no path takes any floor point (Observed: `CheckPathToOrigin`
            // and `CheckPathToAnchor`); the move then walks a way to it. Requiring a straight
            // floor line from the mob made the beach sword sailor's `ResetToWaypoint` (node
            // 152, origin its waypoint, no path check) fail 25 m out: it played
            // `Combat_Idle` and `Combat_Fidget` again and again and never walked home (retail
            // test `the_beach_sword_sailor_walks_home_from_every_side`, bearing 180 degrees).
            // The point is on the floor nearest its height ([`near_floor`]), else at its own
            // height where the level has no height data, as the floor line keeps it. With the 3 m
            // limit of a body's move ([`height_after_move`]) a point down a slope hung in the air
            // at the mob's own height and no way reached it (play of 2026-12-26, armadillo at
            // (6530.8, 8505.5): retail walks from there up 4.3 m, and other kinds down by 8 m, in
            // one leg). Requiring a floor there made every pick fail where the level has no height
            // data: a leash reset's walk home to the spawn failed at once and the mob stood past
            // its leash (sim test `a_returning_mob_is_refused`, 2026-11-12).
            if !(params.check_path_to_origin || params.check_path_to_anchor) {
                // The point is a place where a body stands: one in a rock, in deep water or off
                // the walk map becomes the nearest such place ([`stand_near`]; play of 2026-12-26:
                // in a test of its largest mob group, 132 of 396 failed searches in a minute went
                // to a goal in a rock). Without such a place near, the next attempt picks again,
                // and the pick fails with its last attempt (Inferred: retail picks a point of its
                // mesh within `QueryRadius`, `MaxAttempts` times; the wander's are 0.1 m and 5).
                // A pick at its origin itself keeps its last point: the walks home of the retail
                // trees pick 0 to 0.5 m from the spawn or the waypoint, and a failed one ends the
                // reset, which starts again for good out of the leash.
                let fitted = stand_near(ground, near_floor(ground, point));
                if ground.no_stand(fitted)
                    && (attempt < attempts || range_max > f64::from(GOAL_REACH_M))
                {
                    continue;
                }
                return Some([fitted.x, fitted.y, fitted.z]);
            }
            if let Some(reached) = floor_line(ground, self.at, point, self.max_slope())
                .filter(|reached| reached.horizontal_distance(point) < FLOOR_STEP_M)
            {
                return Some([reached.x, reached.y, reached.z]);
            }
        }
        None
    }
}

/// A number of a place pick: its keyed value when the data sets one, else its plain one.
fn pick_number(plain: &Param, keyed: &Param, board: &dyn Blackboard) -> Option<f64> {
    if keyed.is_unset() {
        plain.number(&board)
    } else {
        keyed.number(&board)
    }
}

/// The least and the greatest distance from its origin at which `params` pick a place.
fn pick_range(params: &SelectPositionParams, board: &dyn Blackboard) -> (f64, f64) {
    let number = |plain, keyed| pick_number(plain, keyed, board).unwrap_or(0.0);
    (
        number(&params.range_min, &params.range_min_param),
        number(&params.range_max, &params.range_max_param),
    )
}

/// A small test AI (feature `test-util`): one archetype whose tree walks home in a leash reset
/// when it is farther than its leash from its spawn, fights a target in reach, runs to a target
/// out of reach, and else stands.
#[cfg(any(test, feature = "test-util"))]
pub mod test_support {
    use nw_ai::build::{Build, run_config};
    use nw_ai::data::{
        AiData, BlockActivity, BlockEffect, CageAction, CageCondition, Creature, EffectActivity,
        EffectRemoval, FragmentLength, FragmentVariant, ProcWindow, ProjectileSlice, RangedAttack,
        TagActivity, TagCase, TagEffect, Vision,
    };
    use nw_ai::node::PositionType;
    use nw_ai::targeting::{
        Curve, CurveForm, SelectionLimits, TargetInput, TargetSelectionMethod, TargetingProfile,
    };
    use nw_ai::value::{CompareOp, Value};
    use std::sync::Arc;

    use nw_content::player_attacks::{AttackMotion, Flight, ShapeKind, ShapePath};
    use nw_formats::mannequin::DeathActivity;
    use nw_formats::objectstream::lowercase_crc32;
    use nw_formats::rigid::Rigid;
    use nw_sim_core::way_search::ON_FLOOR_M;
    use nw_sim_core::{Ground, Position};

    use super::{
        AiRates, COMBAT_LEASH_KEY, DAMAGE_CLIP, DAMAGE_ROW_PARAM, DEATH_ALIAS,
        FLOOR_SEARCH_ABOVE_M, LookAssets, MobAi, REACTION_ALIAS, RUN_CONFIG,
    };
    use crate::mob_homing::{
        HOMING_CLIP, MAX_ANGLE_PARAM, MOVE_TO_DISTANCE_PARAM, MOVE_TO_DURATION_PARAM,
        MOVE_TO_TARGET_PARAM, RADIUS_PARAM, TURN_RATE_PARAM,
    };

    /// The slice asset of the test archetype.
    pub const TEST_ASSET: [u8; 16] = [0x7e; 16];
    /// The test tree attacks a target this near.
    pub const TEST_REACH_M: f32 = 3.0;
    /// It sees a player this far, all around.
    pub const TEST_SIGHT_M: f32 = 20.0;
    const FULL_CIRCLE_DEG: f32 = 360.0;
    /// Its combat leash.
    pub const TEST_LEASH_M: f32 = 50.0;
    /// It shares a target it takes with mobs this near, at most this many.
    pub const TEST_GROUP_AGGRO_M: f32 = 10.0;
    /// The most mobs it shares a target with.
    pub const TEST_GROUP_AGGRO_CAP: u32 = 2;
    /// The class of the test mob, which its own call reaches (the category that
    /// `AIAggroShareCast`, the filter of 1,161 of the 1,261 slices, hits).
    const TEST_CLASS: &str = "AI";
    /// Its attack: the task, the length, the cooldown after it and its damage window.
    pub const TEST_ATTACK_TASK: &str = "Attack_Task";
    /// The length of its attack.
    pub const TEST_ATTACK_S: f32 = 1.5;
    /// The cooldown after its attack.
    pub const TEST_COOLDOWN_S: f32 = 2.0;
    /// When its damage window comes after the attack starts.
    pub const TEST_HIT_S: f32 = 0.5;
    /// The damage table and row of its hits.
    pub const TEST_MOB_TABLE: &str = "TestMobTable";
    /// The row of its hits.
    pub const TEST_MOB_ROW: &str = "Test_Mob_Attack";
    /// Its homing: radius, angle, turn rate (degrees per second) and its move to 1 m from the
    /// target in 0.3 s.
    const TEST_HOMING_RADIUS_M: &str = "4";
    const TEST_HOMING_ANGLE_DEG: &str = "180";
    const TEST_HOMING_TURN_DEG_S: &str = "1080";
    /// How near its homing draws it to its target.
    pub const TEST_HOMING_DISTANCE_M: f32 = 1.0;
    const TEST_HOMING_DURATION_S: &str = "0.3";
    const TEST_SHAPE_RADIUS_M: f32 = 0.8;
    /// Where the sphere of the test attack hangs in front of its mob, m: ahead and up.
    const TEST_SHAPE_AT_M: [f32; 3] = [0.0, 0.9, 1.0];
    const TEST_HIT_LENGTH_S: f32 = 0.2;
    /// Its run, its combat idle and its idle tasks.
    pub const TEST_RUN_TASK: &str = "Move_Combat_Task";
    /// Its combat idle task.
    pub const TEST_COMBAT_IDLE_TASK: &str = "Combat_Idle_Task";
    /// Its idle task.
    pub const TEST_IDLE_TASK: &str = "Idle_Task";
    /// Its walk home in a leash reset.
    pub const TEST_RESET_TASK: &str = "Reset_Move_Task";
    const TEST_REACTION_S: f32 = 0.8;
    const TEST_DEATH_S: f32 = 2.0;
    const TRUE: f32 = 1.0;
    /// A ranged attack of the data: its profile, its name and its projectile slice.
    pub const TEST_RANGED_PROFILE: &str = "AI_Test";
    /// The name of the test ranged attack.
    pub const TEST_RANGED_ATTACK: &str = "Test_Shot";
    /// The projectile slice of the test ranged attack.
    pub const TEST_SHOT_SLICE: &str = "slices/characters/spellslices/test_shot.dynamicslice";
    /// The test ranged attack's range and radius.
    pub const TEST_SHOT_RANGE_M: f32 = 10.0;
    /// The radius of the test projectile.
    pub const TEST_SHOT_RADIUS_M: f32 = 0.5;
    /// The test projectile flies straight at this speed.
    pub const TEST_SHOT_SPEED_MPS: f32 = 20.0;
    const TEST_SHOT_LIFETIME_S: f32 = 5.0;

    /// The path of the test attack's hit shape: a sphere that stays in front of the mob.
    pub fn test_shape_path() -> Arc<ShapePath> {
        Arc::new(ShapePath {
            shape: ShapeKind::Sphere {
                radius_m: TEST_SHAPE_RADIUS_M,
            },
            step_ms: 0.0,
            poses: vec![Rigid::translation(TEST_SHAPE_AT_M)],
        })
    }

    /// The data of the test archetype.
    pub fn test_ai_data() -> AiData {
        let mut build = Build::default();
        let damage = build.name(DAMAGE_CLIP);
        let homing = build.name(HOMING_CLIP);
        let param =
            |build: &mut Build, name: &str, value: &str| (build.name(name), build.name(value));
        let windows = vec![
            ProcWindow {
                kind: homing,
                start_s: 0.0,
                end_s: Some(TEST_HIT_S),
                params: vec![
                    param(&mut build, RADIUS_PARAM, TEST_HOMING_RADIUS_M),
                    param(&mut build, MAX_ANGLE_PARAM, TEST_HOMING_ANGLE_DEG),
                    param(&mut build, TURN_RATE_PARAM, TEST_HOMING_TURN_DEG_S),
                    param(
                        &mut build,
                        MOVE_TO_TARGET_PARAM,
                        crate::mob_homing::PARAM_TRUE,
                    ),
                    param(
                        &mut build,
                        MOVE_TO_DISTANCE_PARAM,
                        &TEST_HOMING_DISTANCE_M.to_string(),
                    ),
                    param(&mut build, MOVE_TO_DURATION_PARAM, TEST_HOMING_DURATION_S),
                ],
                shapes: Vec::new(),
            },
            ProcWindow {
                kind: damage,
                start_s: TEST_HIT_S,
                end_s: Some(TEST_HIT_S + TEST_HIT_LENGTH_S),
                params: vec![param(&mut build, DAMAGE_ROW_PARAM, TEST_MOB_ROW)],
                shapes: vec![Some(test_shape_path())],
            },
        ];
        build.action(
            TEST_ATTACK_TASK,
            FragmentLength::Seconds(TEST_ATTACK_S + nw_ai::build::COMPLETION_OFFSET_S),
            Vec::new(),
            windows,
        );
        let attack_params = build.cage_params(TEST_ATTACK_TASK);
        let attack = build.node(nw_ai::node::NodeKind::Cage(Box::new(attack_params)));
        let cooled = build.cooldown(
            super::ATTACK_COOLDOWN,
            TEST_COOLDOWN_S,
            TEST_COOLDOWN_S,
            attack,
        );
        let near = build.gate(
            "Target_Dist",
            CompareOp::LessThanOrEqual,
            TEST_REACH_M,
            cooled,
        );
        let run = build.navigation(TEST_RUN_TASK, Some(RUN_CONFIG));
        let far = build.gate("Target_Dist", CompareOp::GreaterThan, TEST_REACH_M, run);
        let combat_idle = build.idle(TEST_COMBAT_IDLE_TASK);
        let fight = build.selector(&[near, far, combat_idle]);
        let combat = build.gate("Has_Target", CompareOp::Equal, TRUE, fight);
        let leash_key = build.key(COMBAT_LEASH_KEY);
        let home = build.navigation_to(
            TEST_RESET_TASK,
            Some(RUN_CONFIG),
            PositionType::SpawnPosition,
        );
        // The walk home finishes before the tree plans again (as DistanceLeash's).
        build.data.nodes[home as usize].interruptable = false;
        let reset = build.status_effect(super::RESET_EFFECT, home);
        let leash_param = nw_ai::value::Param {
            key: Some(leash_key),
            value: Some(Value::Float(TEST_LEASH_M)),
        };
        let leash = build.farther_than("Spawn_Pos", leash_param, reset);
        let idle = build.idle(TEST_IDLE_TASK);
        let root = build.selector(&[leash, combat, idle]);
        build.action(
            REACTION_ALIAS,
            FragmentLength::Seconds(TEST_REACTION_S),
            Vec::new(),
            Vec::new(),
        );
        build.action(
            DEATH_ALIAS,
            FragmentLength::Seconds(TEST_DEATH_S),
            Vec::new(),
            Vec::new(),
        );
        let run_kind = build.name(RUN_CONFIG);
        // The keys the design overrides set, as the retail trees read them.
        for key in [
            super::IS_PASSIVE_KEY,
            super::ENABLE_WANDER_KEY,
            super::WANDER_MAX_KEY,
            super::AMBIENT_LEASH_KEY,
        ] {
            build.key(key);
        }

        let table = build.name(TEST_MOB_TABLE);
        let ranged_attacks = vec![RangedAttack {
            profile: build.name(TEST_RANGED_PROFILE),
            attack: build.name(TEST_RANGED_ATTACK),
            range_m: TEST_SHOT_RANGE_M,
            radius_m: TEST_SHOT_RADIUS_M,
            hit_scan: false,
        }];
        let projectile_slices = vec![ProjectileSlice {
            slice: build.name(TEST_SHOT_SLICE),
            flight: Flight {
                base_speed_mps: TEST_SHOT_SPEED_MPS,
                extra_speed_mps: 0.0,
                time_for_max_speed_s: 0.0,
                gravity_mps2: 0.0,
                lifetime_s: TEST_SHOT_LIFETIME_S,
                launch: None,
            },
        }];
        let mut data = build.finish(root);
        data.ranged_attacks = ranged_attacks;
        data.projectile_slices = projectile_slices;
        let reaction = data.name_id(REACTION_ALIAS).expect("reaction");
        let death = data.name_id(DEATH_ALIAS).expect("death");
        let mut aliases = vec![(reaction, reaction), (death, death)];
        aliases.sort_unstable();
        data.grids[0].aliases = aliases;
        add_guard_actions(&mut data);
        let class = data.intern(TEST_CLASS);
        let arch = &mut data.archetypes[0];
        let vision = Vision {
            angle_deg: FULL_CIRCLE_DEG,
            distance_m: TEST_SIGHT_M,
        };
        arch.ambient_vision = Some(vision);
        arch.nav_configs.push(run_config(run_kind));
        arch.config.push((leash_key, Value::Float(TEST_LEASH_M)));
        arch.damage_table_id = Some(table);
        arch.group_aggro_distance = Some(TEST_GROUP_AGGRO_M);
        arch.group_aggro_cap = Some(TEST_GROUP_AGGRO_CAP);
        arch.call_classes = vec![class];
        arch.classes = vec![class];
        data.creatures.push(Creature {
            asset: TEST_ASSET,
            archetype: 0,
        });
        data
    }

    /// A launcher whose shot stays where it is.
    pub fn test_launcher() -> nw_ai::data::Launcher {
        nw_ai::data::Launcher {
            child: 0,
            component: 0,
            muzzle: [0.0; 3],
            angle_deg: 0.0,
            gravity_mps2: 0.0,
            accuracy_m: 0.0,
            target_offset: [0.0; 3],
            shot: nw_ai::data::LauncherShot {
                asset: [0; 16],
                component: 0,
                ownership_component: None,
                fall_mps2: 0.0,
                flying_s: 0.0,
                stuck_s: 0.0,
                ranged_attack: 0,
                radius_m: 0.0,
                table: 0,
                row: 0,
                row_index: 0,
                spares_downed: false,
                impact: None,
            },
        }
    }

    /// Picks that give their origin exactly (every field a test does not set).
    pub fn exact_pick() -> nw_ai::node::SelectPositionParams {
        let zero = nw_ai::value::Param::literal(Value::Float(0.0));
        let unset = nw_ai::value::Param::UNSET;
        nw_ai::node::SelectPositionParams {
            origin: PositionType::Own,
            anchor: PositionType::Own,
            direction: unset,
            mode: unset,
            check_path_to_origin: false,
            check_path_to_anchor: false,
            start_angle: zero,
            stop_angle: zero,
            favor_middle_angle: false,
            range_min: zero,
            range_max: zero,
            distance_from_wall: unset,
            query_radius: unset,
            max_attempts: unset,
            start_angle_param: unset,
            stop_angle_param: unset,
            range_min_param: unset,
            range_max_param: unset,
            distance_from_wall_param: unset,
            query_radius_param: unset,
            max_attempts_param: unset,
            group_detector: unset,
            group_range: unset,
        }
    }

    /// How long the test `BlockBroken` holds its tag (retail `damned_block.actionlist`: 8 s).
    pub const TEST_BLOCK_BROKEN_S: f32 = 8.0;
    /// How long the test `BrokenGuard` reaction plays.
    pub const TEST_BROKEN_GUARD_S: f32 = 1.0;

    /// The block actions of the retail `damned_block.actionlist`, trimmed: the engine runs
    /// `Block` (raises the block and sets `Block` while `BlockBroken` is off; a mob without a
    /// guard never blocks) and `BlockBroken` (unsets its tag after 8 s, holds the regen and
    /// fills the stamina at its end); `BrokenGuard` is the reaction that sets `BlockBroken`.
    fn add_guard_actions(data: &mut AiData) {
        let mut name = |text: &str| {
            data.names.push(text.to_owned());
            u32::try_from(data.names.len() - 1).expect("name id")
        };
        let (block, broken, broken_guard) = (
            name("Block"),
            name("BlockBroken"),
            name(super::BROKEN_GUARD_ACTION),
        );
        let list = name("damned_block.actionlist");
        let not_broken = CageCondition::Not(Box::new(CageCondition::Tag(broken)));
        let action = |name: u32, length: FragmentLength| CageAction {
            list,
            action: name,
            fragment: name,
            completion: None,
            tags: Vec::new(),
            triggers: Vec::new(),
            motion_multiplier: None,
            facing: None,
            variants: vec![FragmentVariant {
                tags: Vec::new(),
                frag_tags: Vec::new(),
                length,
                windows: Vec::new(),
                root_motion: None,
            }],
            weapon_variants: Vec::new(),
            activation: None,
            deactivation: None,
            end_offset_s: None,
            own_move: false,
            gives_way: false,
            hit_move: false,
            death: None,
            revive: None,
            orders: Vec::new(),
            effects: Vec::new(),
            blocks: Vec::new(),
            regen_off: None,
            stamina_reset: None,
            grit_on: None,
            fragment_cases: Vec::new(),
        };
        let tag = |tag: u32, on_enter, on_exit, delay_s| TagActivity {
            condition: CageCondition::True,
            cases: vec![(
                CageCondition::True,
                TagCase {
                    tag,
                    on_enter,
                    on_exit,
                    delay_s,
                },
            )],
        };
        let actions = [
            (
                block,
                CageAction {
                    activation: Some(not_broken),
                    deactivation: Some(CageCondition::Tag(broken)),
                    blocks: vec![BlockActivity {
                        condition: CageCondition::True,
                        on_enter: BlockEffect::Raise,
                        on_exit: BlockEffect::Lower,
                    }],
                    tags: vec![tag(block, TagEffect::Set, TagEffect::Clear, 0.0)],
                    ..action(block, FragmentLength::Loops)
                },
            ),
            (
                broken,
                CageAction {
                    activation: Some(CageCondition::Tag(broken)),
                    tags: vec![tag(
                        broken,
                        TagEffect::Clear,
                        TagEffect::NoEffect,
                        TEST_BLOCK_BROKEN_S,
                    )],
                    regen_off: Some(CageCondition::True),
                    stamina_reset: Some(CageCondition::True),
                    ..action(broken, FragmentLength::Loops)
                },
            ),
            (
                broken_guard,
                CageAction {
                    tags: vec![tag(broken, TagEffect::Set, TagEffect::NoEffect, 0.0)],
                    ..action(broken_guard, FragmentLength::Seconds(TEST_BROKEN_GUARD_S))
                },
            ),
        ];
        for (name, cage) in actions {
            let index = u32::try_from(data.cage_actions.len()).expect("action index");
            data.cage_actions.push(cage);
            data.grids[0].actions.push((name, index));
        }
        data.grids[0].actions.sort_unstable();
    }

    /// How long the test `r_Stagger` plays.
    pub const TEST_STAGGER_S: f32 = 6.0;
    /// The effect that most `Reaction_Staggered` hold while they play: its `StaminaRate` -100
    /// holds the regen, and `AI_Staggered_StaggerDamageResist` follows it.
    pub const TEST_STAGGER_TRACKER: &str = "AI_Staggered_Tracker";

    /// The test AI data whose slice has the stagger of the retail `baseai_stagger.actionlist`,
    /// trimmed: its grit is its stamina and it spawns with `AI_Enable_Stagger`; the engine runs
    /// `ActivateGrit` (grit on while it holds the effect and `r_Stagger` does not play), and
    /// `Reaction_Staggered` plays `r_Stagger` with the `Stunned` tag.
    pub fn test_stagger_ai_data() -> AiData {
        let mut data = test_ai_data();
        let mut name = |text: &str| {
            data.names.push(text.to_owned());
            u32::try_from(data.names.len() - 1).expect("name id")
        };
        let (grit, stagger, fragment, enable, stunned) = (
            name("ActivateGrit"),
            name(super::STAGGER_ACTION),
            name("r_Stagger"),
            name(super::ENABLE_STAGGER_EFFECT),
            name("Stunned"),
        );
        let tracker = name(TEST_STAGGER_TRACKER);
        let list = name("baseai_stagger.actionlist");
        let playing = CageCondition::FragmentPlaying(fragment);
        let plain = |name: u32, fragment: u32, length: FragmentLength| CageAction {
            list,
            action: name,
            fragment,
            completion: None,
            tags: Vec::new(),
            triggers: Vec::new(),
            motion_multiplier: None,
            facing: None,
            variants: vec![FragmentVariant {
                tags: Vec::new(),
                frag_tags: Vec::new(),
                length,
                windows: Vec::new(),
                root_motion: None,
            }],
            weapon_variants: Vec::new(),
            activation: None,
            deactivation: None,
            end_offset_s: None,
            own_move: false,
            gives_way: false,
            hit_move: false,
            death: None,
            revive: None,
            orders: Vec::new(),
            effects: Vec::new(),
            blocks: Vec::new(),
            regen_off: None,
            stamina_reset: None,
            grit_on: None,
            fragment_cases: Vec::new(),
        };
        let actions = [
            (
                grit,
                CageAction {
                    activation: Some(CageCondition::All(vec![
                        CageCondition::StatusEffect(enable, None),
                        CageCondition::Not(Box::new(playing.clone())),
                    ])),
                    deactivation: Some(playing),
                    grit_on: Some(CageCondition::True),
                    variants: Vec::new(),
                    ..plain(grit, grit, FragmentLength::Unknown)
                },
            ),
            (
                stagger,
                CageAction {
                    tags: vec![TagActivity {
                        condition: CageCondition::True,
                        cases: vec![(
                            CageCondition::True,
                            TagCase {
                                tag: stunned,
                                on_enter: TagEffect::Set,
                                on_exit: TagEffect::Clear,
                                delay_s: 0.0,
                            },
                        )],
                    }],
                    effects: vec![EffectActivity {
                        condition: CageCondition::True,
                        on_enter: vec![(tracker, true)],
                        on_exit: vec![(tracker, false)],
                        removal: EffectRemoval::WHOLE,
                    }],
                    ..plain(stagger, fragment, FragmentLength::Seconds(TEST_STAGGER_S))
                },
            ),
        ];
        for (name, cage) in actions {
            let index = u32::try_from(data.cage_actions.len()).expect("action index");
            data.cage_actions.push(cage);
            data.grids[0].actions.push((name, index));
        }
        data.grids[0].actions.sort_unstable();
        for arch in &mut data.archetypes {
            arch.grit_uses_stamina = true;
            arch.initial_effects = vec![enable];
        }
        data
    }

    /// The spell of the blast of [`test_bomber_ai_data`].
    pub const TEST_BLAST_SPELL: &str = "Undead_BloatedCorpse_SelfDestruct";

    /// The test AI data with a lit fuse and the actions `ExplosiveReaction` (a hit from behind starts
    /// it, it kills the mob, its clip casts [`TEST_BLAST_SPELL`]) and `Death` of
    /// `bomber_reaction.actionlist` (build 25810808), the last two of the data. The death waits for
    /// that move and for the attack of the tree, which stands for `Spell_Bomber_Self_Destruct`.
    pub fn test_bomber_ai_data() -> AiData {
        const LENGTH_S: f32 = 1.666_666_6;
        const EXIT_OFFSET_S: f32 = 0.3;
        const BLAST_S: f32 = 0.5;
        const FORWARD_M: f32 = 3.0;
        let mut data = test_ai_data();
        let [reaction, fragment, lit, fall, dead, attack] = [
            "ExplosiveReaction",
            "r_Explosive_B",
            "LitFuse",
            DEATH_ALIAS,
            super::DEAD_TEST,
            TEST_ATTACK_TASK,
        ]
        .map(|name| data.intern(name));
        let [clip, param, blast] = [super::CAST_CLIP, super::SPELL_NAME_PARAM, TEST_BLAST_SPELL]
            .map(|name| data.intern(name));
        let any_side = |sides: [(i32, i32); 2]| {
            let side = |(min_deg, max_deg)| CageCondition::DamagedByAngle { min_deg, max_deg };
            CageCondition::Any(sides.map(side).to_vec())
        };
        let mut explodes = data.cage_actions[0].clone();
        explodes.action = reaction;
        explodes.fragment = fragment;
        explodes.fragment_cases = Vec::new();
        explodes.hit_move = true;
        explodes.motion_multiplier = Some(1.0);
        explodes.end_offset_s = Some(EXIT_OFFSET_S);
        explodes.death = Some(DeathActivity {
            after_s: Some(0.0),
            clears_credit: false,
        });
        explodes.activation = Some(CageCondition::All(vec![
            CageCondition::Damaged,
            any_side([(135, 180), (-180, -135)]),
            CageCondition::Tag(lit),
        ]));
        explodes.variants = vec![FragmentVariant {
            tags: Vec::new(),
            frag_tags: Vec::new(),
            length: FragmentLength::Seconds(LENGTH_S),
            windows: vec![ProcWindow {
                kind: clip,
                start_s: BLAST_S,
                end_s: None,
                params: vec![(param, blast)],
                shapes: Vec::new(),
            }],
            root_motion: Some(AttackMotion {
                step_ms: 1_000.0,
                offsets: vec![[0.0, 0.0], [0.0, FORWARD_M]],
                inherit_velocity: false,
                inherit_max_mps: None,
                decel_mps2: [0.0; 2],
            }),
        }];
        let mut falls = data.cage_actions[0].clone();
        falls.action = fall;
        let not_in = [fragment, attack]
            .map(|playing| CageCondition::Not(Box::new(CageCondition::FragmentPlaying(playing))));
        falls.activation = Some(CageCondition::All(
            [CageCondition::Other(dead)]
                .into_iter()
                .chain(not_in)
                .collect(),
        ));
        let first = u32::try_from(data.cage_actions.len()).expect("action index");
        data.cage_actions.extend([explodes, falls]);
        data.grids[0].actions = vec![(fall, first + 1), (reaction, first)];
        data.grids[0].aliases = vec![(fall, fall)];
        data.archetypes[0].default_tags = vec![lit];
        data
    }

    /// The test AI with the retail tick rates; the mobs of `vitals_ids` show the test slice.
    pub fn test_ai(vitals_ids: &[&str]) -> MobAi {
        test_ai_with(test_ai_data(), vitals_ids)
    }

    /// A curve over 0..1 of a targeting profile, with `[slope, exponent, x, y]`.
    pub fn test_curve(
        input: TargetInput,
        form: CurveForm,
        [slope, exponent, x_intercept, y_intercept]: [f32; 4],
        input_limits: [f32; 2],
    ) -> Curve {
        Curve {
            input,
            form,
            slope,
            exponent,
            x_intercept,
            y_intercept,
            input_limits,
            output_limits: [0.0, 1.0],
            scale: 1.0,
        }
    }

    /// Adds the profile of `method` and `curves`, one target and no tag, to `data`.
    pub fn profile_in(
        data: &mut AiData,
        method: TargetSelectionMethod,
        curves: Vec<Curve>,
    ) -> [u8; super::ASSET_ID_LEN] {
        let count = u8::try_from(data.targeting_profiles.len()).expect("a few profiles");
        let asset = [count + 1; super::ASSET_ID_LEN];
        data.targeting_profiles.push(TargetingProfile {
            asset,
            path: 0,
            curves,
            method,
            limits: SelectionLimits {
                min: 1,
                max: 1,
                top_exclude: 0,
            },
            tag_filters: Vec::new(),
        });
        asset
    }

    /// `spellcurves/nearest_target.curveconfiglist`, build 25810808: the nearest ally.
    pub fn nearest_ally_in(data: &mut AiData) -> [u8; super::ASSET_ID_LEN] {
        profile_in(
            data,
            TargetSelectionMethod::HighestScore,
            vec![
                test_curve(
                    TargetInput::VisualProximity,
                    CurveForm::Power,
                    [-1.0, 1.0, 0.0, 1.0],
                    [1.0, 100.0],
                ),
                test_curve(
                    TargetInput::TargetAllegiance,
                    CurveForm::Threshold,
                    [0.0, 1.0, 1.0, 0.0],
                    [0.0, 1.0],
                ),
            ],
        )
    }

    /// The AI of `data` with the retail tick rates; the mobs of `vitals_ids` show the test
    /// slice.
    pub fn test_ai_with(data: AiData, vitals_ids: &[&str]) -> MobAi {
        let looks: LookAssets = vitals_ids
            .iter()
            .map(|id| (lowercase_crc32(id), TEST_ASSET))
            .collect();
        MobAi::new(data, AiRates::default(), looks)
    }

    /// a floor under the terrain, with a cave roof or a closed terrain spot
    pub struct Buried {
        /// the terrain height
        pub terrain_m: f32,
        /// the floor under the terrain
        pub floor_m: f32,
        /// the cave roof, when there is one
        pub roof_m: Option<f32>,
        /// whether the terrain spot is closed
        pub shut: bool,
    }

    impl Ground for Buried {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(self.terrain_m)
        }

        fn floor_at(&self, _: f32, _: f32, z: f32) -> Option<f32> {
            let reached = self.terrain_m <= z + FLOOR_SEARCH_ABOVE_M;
            Some(if reached {
                self.floor_m.max(self.terrain_m)
            } else {
                self.floor_m
            })
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            self.roof_m
                .filter(|roof| (from.z..to.z).contains(roof))
                .map(|z| (Position { z, ..from }, None))
        }

        fn no_stand(&self, feet: Position) -> bool {
            self.shut && (feet.z - self.terrain_m).abs() < ON_FLOOR_M
        }
    }

    /// [`Buried`] with no roof and an open terrain spot
    pub const fn buried(terrain_m: f32, floor_m: f32) -> Buried {
        Buried {
            terrain_m,
            floor_m,
            roof_m: None,
            shut: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use nw_ai::data::{
        CageCondition, CreatureAmmo, EffectActivity, EntityTrigger, FragmentLength, ProcWindow,
    };
    use nw_ai::node::{ActionTarget, AssetRef, Gates, TrackerParams};
    use nw_ai::targeting::NO_LIMIT;
    use nw_content::combat::{GritBody, LARGE_BODY_GRIT_SHARE};
    use nw_sim_core::character::SPRINT_SPEED_MPS;
    use nw_sim_core::test_support::FlatGround;
    use nw_sim_core::way_search::{ON_FLOOR_M, find_path};
    use nw_world::records::SpawnAi as DesignSpawn;

    use super::test_support::{
        Buried, TEST_ASSET, TEST_ATTACK_S, TEST_ATTACK_TASK, TEST_BLAST_SPELL, TEST_HIT_S,
        TEST_MOB_ROW, TEST_RANGED_ATTACK, buried, nearest_ally_in, test_ai, test_ai_data,
        test_ai_with, test_bomber_ai_data, test_launcher, test_stagger_ai_data,
    };
    use super::*;
    use crate::mobs::MobBody;

    const TAKEN_OFF: EffectChange = EffectChange::Off(EffectRemoval::WHOLE);
    const PLAYER: u64 = 7;
    const GROUND_Z: f32 = 10.0;
    const START: Position = Position {
        x: 100.0,
        y: 100.0,
        z: GROUND_Z,
    };
    const TEST_MOB: &str = "Test_Mob";

    #[test]
    fn a_summon_has_its_caster_s_minion_row_when_the_slice_shows_it() {
        const SKELETON: [u8; ASSET_ID_LEN] = [1; ASSET_ID_LEN];
        const RAT: [u8; ASSET_ID_LEN] = [2; ASSET_ID_LEN];
        let [mage, other, minion, own, lowest]: [u32; 5] = [50, 51, 40, 30, 20];
        let summons = SliceVitals::of(
            [
                (lowest, SKELETON, false),
                (own, SKELETON, true),
                (minion, SKELETON, false),
                (own, RAT, false),
                (lowest, RAT, false),
            ],
            HashMap::from([(mage, minion)]),
        );
        assert_eq!(summons.summoned(&SKELETON, mage), Some(minion));
        assert_eq!(summons.summoned(&SKELETON, other), Some(own), "its own row");
        assert_eq!(
            summons.summoned(&RAT, mage),
            Some(lowest),
            "no rat of the minion row, and no own row"
        );
        assert_eq!(summons.summoned(&[3; ASSET_ID_LEN], mage), None);
    }

    /// A ground that rises `rise` metres per metre east of `START`.
    struct Ramp {
        rise: f32,
    }

    impl Ground for Ramp {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z + (x - START.x).max(0.0) * self.rise)
        }
    }

    fn east(metres: f32) -> Position {
        Position {
            x: START.x + metres,
            ..START
        }
    }

    #[test]
    fn a_reach_answer_holds_until_the_mob_or_its_target_moves_a_floor_step() {
        let check = ReachCheck {
            from: START,
            to: east(20.0),
            look: Look::Straight,
            recheck_m: REACH_RECHECK_M,
        };
        let short = REACH_RECHECK_M * 0.9;
        assert!(check.holds(east(short), east(20.0 - short)));
        assert!(!check.holds(east(REACH_RECHECK_M), east(20.0)));
        assert!(!check.holds(START, east(20.0 + REACH_RECHECK_M)));
        let climbed = Position {
            z: GROUND_Z + REACH_RECHECK_M,
            ..START
        };
        assert!(!check.holds(climbed, east(20.0)));
    }

    #[test]
    fn only_a_search_that_saw_every_place_is_a_no_for_a_wipe() {
        let target = east(20.0);
        let answers = |look: Look| {
            let check = ReachCheck {
                from: START,
                to: target,
                look,
                recheck_m: PATH_RECHECK_M,
            };
            [false, true].map(|is_strict| check.reach(target, is_strict))
        };
        let (yes, no, unknown) = (Reach::Yes, Reach::No, Reach::Unknown);
        assert_eq!(answers(Look::Straight), [yes; 2]);
        assert_eq!(answers(Look::Search(SearchEnd::Whole)), [yes; 2]);
        assert_eq!(answers(Look::Search(SearchEnd::NoWay)), [no; 2]);
        assert_eq!(answers(Look::Search(SearchEnd::Limit)), [no, unknown]);
        assert_eq!(answers(Look::NoFloor), [no, unknown]);
        assert_eq!(answers(Look::Search(SearchEnd::Pocket)), [unknown; 2]);
        assert_eq!(answers(Look::Waits(false)), [unknown; 2]);
        assert_eq!(answers(Look::Waits(true)), [yes; 2]);
    }

    /// the mind of a creature that does `out_of_reach`, with a target since 0 ms
    fn mind_with(out_of_reach: OutOfReach) -> TreeMind {
        let mut data = test_ai_data();
        data.archetypes[0].out_of_reach = out_of_reach;
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.target = Some(7);
        mind.state.reachable_ms = Some(0);
        mind
    }

    /// how long the target at `to` is out of reach for `mind` at `span_ms.1`, after a look in each
    /// tick from `span_ms.0` on; the mob and its target stand still
    fn unreached_after(
        mind: &mut TreeMind,
        ground: &(dyn Ground + Sync),
        to: Position,
        span_ms: (u64, u64),
        paths: Option<&PathPool>,
    ) -> u64 {
        const STEP_MS: usize = 33;
        for now_ms in (span_ms.0..=span_ms.1).step_by(STEP_MS) {
            let around = Surroundings {
                paths,
                ..alone_with(now_ms, &[], ground)
            };
            let reach = mind.state.reach_of(&around, START, to, None);
            mind.state.count_reach(reach, START, now_ms);
        }
        let unreached = mind.state.unreached_ms(START, span_ms.1);
        unreached.expect("it has a target")
    }

    /// Where the ditch of [`Ditch`] starts, m east of [`START`].
    const DITCH_M: f32 = 1.0;

    /// A deep ditch from [`DITCH_M`] on.
    struct Ditch;
    impl Ground for Ditch {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            const DEEP_M: f32 = 30.0;
            Some(if x - START.x >= DITCH_M {
                GROUND_Z - DEEP_M
            } else {
                GROUND_Z
            })
        }
    }

    /// The index of one box at `place`.
    fn placed_box(
        half_extents: [f32; 3],
        place: nw_world::collision::Affine,
    ) -> std::sync::Arc<nw_world::collision_index::CollisionIndex> {
        use nw_world::collision::{Body, Geometry, LevelCollision};
        std::sync::Arc::new(nw_world::collision_index::CollisionIndex::new(
            LevelCollision {
                geometries: vec![Geometry::Box { half_extents }],
                bodies: vec![Body { geometry: 0, place }],
                ..LevelCollision::default()
            },
        ))
    }

    /// A ramp that climbs east from the bank over the [`Ditch`], and a player on it.
    fn ramp_and_player() -> (
        std::sync::Arc<nw_world::collision_index::CollisionIndex>,
        Position,
    ) {
        const SLOPE_DEG: f32 = 15.0;
        const HALF_LONG_M: f32 = 6.0;
        const HALF_WIDE_M: f32 = 3.0;
        const HALF_THICK_M: f32 = 0.25;
        const PLAYER_M: f32 = 7.0;
        /// how far its foot lies on the bank
        const FOOT_M: f32 = 0.5;
        let (sin, cos) = SLOPE_DEG.to_radians().sin_cos();
        let from_foot = |along_m: f32, up_m: f32| {
            [
                START.x + DITCH_M - FOOT_M + along_m * cos - up_m * sin,
                GROUND_Z + along_m * sin + up_m * cos,
            ]
        };
        let [x, z] = from_foot(HALF_LONG_M, -HALF_THICK_M);
        let ramp = placed_box(
            [HALF_LONG_M, HALF_WIDE_M, HALF_THICK_M],
            [
                [cos, 0.0, -sin, x],
                [0.0, 1.0, 0.0, START.y],
                [sin, 0.0, cos, z],
            ],
        );
        let [x, z] = from_foot(PLAYER_M / cos, 0.0);
        (ramp, Position { x, z, ..START })
    }

    /// The mobs' ground over the [`Ditch`] with its walk map, and what stands on it.
    fn ditch_ground() -> (
        nw_sim_core::walk_map::WalkMapGround<nw_sim_core::StandingGround<Ditch>>,
        std::sync::Arc<nw_sim_core::StandingSolids>,
    ) {
        let solids = std::sync::Arc::<nw_sim_core::StandingSolids>::default();
        let ground = nw_sim_core::StandingGround::new(Ditch, std::sync::Arc::clone(&solids));
        (
            nw_sim_core::walk_map::WalkMapGround::new(ground, MOB_BODY, true),
            solids,
        )
    }

    #[test]
    fn a_boss_reaches_a_player_on_a_placed_ramp() {
        let (ramp, player) = ramp_and_player();
        let (ground, solids) = ditch_ground();
        let mut mind = mind_with(OutOfReach::Wipe);
        let reach = |mind: &mut TreeMind| {
            mind.state
                .reach_of(&alone_with(0, &[], &ground), START, player, None)
        };
        assert_ne!(reach(&mut mind), Reach::Yes, "over the ditch");

        let area = ramp.area().expect("the ramp");
        solids.stand(std::sync::Arc::clone(&ramp));
        let (min, max) = (area.min(), area.max());
        ground.solids_changed([min[0], min[1]], [max[0], max[1]]);
        // neither moves: the turn alone ends the old answer
        mind.look_at_way_again(&area);
        assert_eq!(reach(&mut mind), Reach::Yes, "on the ramp");

        solids.take_away(&ramp);
        ground.solids_changed([min[0], min[1]], [max[0], max[1]]);
        mind.look_at_way_again(&area);
        assert_ne!(reach(&mut mind), Reach::Yes, "the ramp is gone");
    }

    #[test]
    fn a_search_from_before_a_turn_gives_no_answer_after_it() {
        let (ramp, player) = ramp_and_player();
        let (ground, solids) = ditch_ground();
        let ground = std::sync::Arc::new(ground);
        let shared: std::sync::Arc<dyn Ground + Send + Sync> = ground.clone();
        let pool = PathPool::new(shared, 1, PATH_ASK_LIFE).expect("a pool");
        let around = Surroundings {
            paths: Some(&pool),
            ..alone_with(0, &[], &*ground)
        };
        let ai = test_ai(&[]);
        let mut mind = mind_with(OutOfReach::Wipe);
        assert_ne!(
            mind.state.reach_of(&around, START, player, None),
            Reach::Yes
        );
        assert!(mind.state.pending_path.is_some(), "it asked");
        let before = first_answer(&pool);

        let area = ramp.area().expect("the ramp");
        solids.stand(ramp);
        let (min, max) = (area.min(), area.max());
        ground.solids_changed([min[0], min[1]], [max[0], max[1]]);
        mind.look_at_way_again(&area);
        mind.path_answered(&ai, &*ground, before);
        assert_eq!(
            mind.state.reach_of(&around, START, player, None),
            Reach::Yes
        );
    }

    #[test]
    fn a_turn_ends_what_the_mobs_near_it_know_of_their_ways() {
        const WAIT_MS: u64 = 30_000;
        const HALF_M: f32 = 1.0;
        let gate_at = |away_m: f32| {
            let at = east(away_m);
            Bounds::around([
                [at.x - HALF_M, at.y - HALF_M, at.z],
                [at.x + HALF_M, at.y + HALF_M, at.z + HALF_M],
            ])
        };
        let mut mind = mind_with(OutOfReach::Wipe);
        let home = east(-10.0);
        mind.state.missed_goal = Some(home);
        mind.state.no_way_to = Some(home);
        mind.state.off_map = true;
        mind.state.path_misses = 2;
        mind.state.next_path_ms = WAIT_MS;
        let near = gate_at(SEARCH_RADIUS_M);
        assert!(!mind.is_near_turn(START, &gate_at(SEARCH_RADIUS_M + 5.0 * HALF_M)));
        assert!(mind.is_near_turn(START, &near));
        mind.look_at_way_again(&near);
        let state = &mind.state;
        assert_eq!((state.missed_goal, state.no_way_to), (None, None));
        assert!(!state.off_map, "it searches over the map again");
        assert_eq!((state.path_misses, state.next_path_ms), (0, 0));
    }

    #[test]
    fn a_home_on_a_bridge_that_goes_is_fitted_to_the_floor_under_it() {
        const DECK_M: f32 = 4.0;
        let mut mind = mind_with(OutOfReach::Wipe);
        let ground = FlatGround(GROUND_Z);
        mind.state.spawn.z = GROUND_Z + DECK_M;
        mind.state.fitted = true;
        let deck_at = |x: f32| {
            Bounds::around([
                [x - 1.0, START.y - 1.0, GROUND_Z + DECK_M - 0.5],
                [x + 1.0, START.y + 1.0, GROUND_Z + DECK_M],
            ])
        };
        mind.look_at_way_again(&deck_at(START.x + 10.0));
        assert!(mind.state.fitted, "another bridge");
        mind.look_at_way_again(&deck_at(START.x));
        mind.state.fit_to_map(&ground);
        assert!((mind.state.spawn.z - GROUND_Z).abs() < f32::EPSILON);
    }

    /// Its tree asks for free sky before it calls things down or flies up.
    #[test]
    fn a_deck_over_a_mob_closes_its_sky_and_a_gate_before_it_does_not() {
        use nw_sim_core::{StandingGround, StandingSolids};
        const HALF: [f32; 3] = [0.5, 3.0, 1.0];
        const DECK_M: f32 = 4.0;
        const GATE_M: f32 = 2.0;
        const SKY_M: f32 = 8.0;
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let solids = std::sync::Arc::<StandingSolids>::default();
        let ground = StandingGround::new(FlatGround(GROUND_Z), std::sync::Arc::clone(&solids));
        let is_open = || {
            let mut view = mind.state.view(&ai, START, 0, false);
            view.ground = Some(&ground);
            view.open_above(point_of(START), SKY_M)
        };
        let box_at = |east_m: f32, up_m: f32| {
            let mut place = nw_world::collision::IDENTITY_AFFINE;
            place[0][3] = START.x + east_m;
            place[1][3] = START.y;
            place[2][3] = GROUND_Z + up_m;
            placed_box(HALF, place)
        };
        assert!(is_open(), "nothing stands");
        solids.stand(box_at(GATE_M, HALF[2]));
        assert!(is_open(), "a gate before it");
        assert!(floor_line(&ground, START, east(2.0 * GATE_M), None).is_none());
        solids.stand(box_at(0.0, DECK_M));
        assert!(!is_open(), "a deck over it");
    }

    const EVERY_KIND: [OutOfReach; 3] =
        [OutOfReach::NoWipe, OutOfReach::Wipe, OutOfReach::WipeAtHome];
    /// longer than any tree waits for a target out of reach (10 s)
    const LONG_FIGHT_MS: u64 = 20_000;

    #[test]
    fn a_target_that_no_way_leads_to_is_out_of_reach_for_every_kind() {
        for kind in EVERY_KIND {
            let mut mind = mind_with(kind);
            let unreached =
                unreached_after(&mut mind, &Walled, east(14.0), (0, LONG_FIGHT_MS), None);
            assert_eq!(unreached, LONG_FIGHT_MS, "{kind:?}");
        }
    }

    /// The wall has no end: the search stops at its last cell with places left to look at.
    #[test]
    fn a_search_that_stops_at_its_limit_starts_no_wipe() {
        let unreached = EVERY_KIND.map(|kind| {
            let mut mind = mind_with(kind);
            unreached_after(&mut mind, &Wall, east(14.0), (0, LONG_FIGHT_MS), None)
        });
        assert_eq!(unreached, [LONG_FIGHT_MS, 0, 0]);
        let mut away = mind_with(OutOfReach::WipeAtHome);
        away.state.spawn = east(-AT_HOME_M * 2.0);
        let unreached = unreached_after(&mut away, &Wall, east(14.0), (0, LONG_FIGHT_MS), None);
        assert_eq!(unreached, LONG_FIGHT_MS, "it walks home as before");
    }

    #[test]
    fn a_mob_with_no_answer_yet_does_not_count_the_wait() {
        const SHORT_MS: u64 = LONGEST_PATH_WAIT_MS / 2;
        let busy = PathPool::new(std::sync::Arc::new(Walled), 1, std::time::Duration::ZERO)
            .expect("a pool that drops each ask");
        for kind in EVERY_KIND {
            let mut mind = mind_with(kind);
            let mut after = |from_ms, to_ms| {
                unreached_after(
                    &mut mind,
                    &Walled,
                    east(14.0),
                    (from_ms, to_ms),
                    Some(&busy),
                )
            };
            assert_eq!(after(0, SHORT_MS), 0, "{kind:?}");
            let late = after(SHORT_MS, LONG_FIGHT_MS);
            let expected = if kind == OutOfReach::NoWipe {
                LONG_FIGHT_MS
            } else {
                0
            };
            assert_eq!(late, expected, "{kind:?}");
        }
    }

    #[test]
    fn a_target_past_the_search_radius_gives_no_wait_on_the_way_home() {
        let far = east(SEARCH_RADIUS_M + 1.0);
        for look in [
            Look::Waits(false),
            Look::UnderTarget,
            Look::Search(SearchEnd::Pocket),
        ] {
            let check = ReachCheck {
                from: START,
                to: Position {
                    z: far.z - 2.0 * GOAL_HEIGHT_M,
                    ..far
                },
                look,
                recheck_m: PATH_RECHECK_M,
            };
            assert_eq!(check.reach(far, false), Reach::No, "{look:?}");
            assert_eq!(check.reach(far, true), Reach::Unknown, "{look:?}");
        }
    }

    #[test]
    fn a_wait_before_a_no_counts_for_the_way_home_and_not_for_a_wipe() {
        const WAIT_FROM_MS: u64 = 1_000;
        const NO_MS: u64 = 5_000;
        const LATER_MS: u64 = 6_000;
        let unreached = EVERY_KIND.map(|kind| {
            let mut mind = mind_with(kind);
            mind.state.count_reach(Reach::Unknown, START, WAIT_FROM_MS);
            mind.state.count_reach(Reach::No, START, NO_MS);
            mind.state.unreached_ms(START, LATER_MS)
        });
        let without_wait = LATER_MS - (NO_MS - WAIT_FROM_MS);
        assert_eq!(
            unreached,
            [Some(LATER_MS), Some(without_wait), Some(without_wait)]
        );
    }

    /// [`Walled`] with a door in the wall that opens.
    struct Door(std::sync::atomic::AtomicBool);

    impl Ground for Door {
        fn height_at(&self, x: f32, y: f32) -> Option<f32> {
            Walled.height_at(x, y)
        }

        fn no_stand(&self, feet: Position) -> bool {
            !self.0.load(std::sync::atomic::Ordering::Relaxed) && Walled.no_stand(feet)
        }
    }

    #[test]
    fn a_no_is_looked_at_again_when_nobody_moves() {
        const OPENS_MS: u64 = 3_000;
        for (kind, new_look_ms) in [
            (OutOfReach::Wipe, 2 * PATH_RETRY_MS),
            (OutOfReach::NoWipe, LONGEST_PATH_WAIT_MS + PATH_RETRY_MS),
        ] {
            let door = Door(std::sync::atomic::AtomicBool::new(false));
            let mut mind = mind_with(kind);
            let closed = unreached_after(&mut mind, &door, east(14.0), (0, OPENS_MS), None);
            assert_eq!(closed, OPENS_MS, "{kind:?}");
            door.0.store(true, std::sync::atomic::Ordering::Relaxed);
            let looked_ms = OPENS_MS + new_look_ms;
            let span_ms = (OPENS_MS, looked_ms);
            let open = unreached_after(&mut mind, &door, east(14.0), span_ms, None);
            assert!(open < OPENS_MS, "{kind:?}: {open}");
        }
    }

    #[test]
    fn a_target_in_the_air_is_searched_on_the_floor_under_it() {
        const RISE_M: f32 = 2.0;
        for kind in EVERY_KIND {
            let mut mind = mind_with(kind);
            let landed = east(14.0);
            let in_the_air = Position {
                z: landed.z + RISE_M,
                ..landed
            };
            let around = alone_with(0, &[], &TwoWalls);
            let mut look = |to| mind.state.reach_of(&around, START, to, None);
            assert_eq!(look(in_the_air), Reach::Unknown, "{kind:?}");
            assert_eq!(look(landed), Reach::Yes, "{kind:?}");
            let way = mind.state.path.as_ref();
            assert!(way.is_some_and(|way| way.complete), "a way to walk");
        }
    }

    #[test]
    fn the_retail_rates_pick_the_band_of_the_nearest_player() {
        let rates = AiRates::default();
        assert!(rates.is_valid());
        assert_eq!(rates.interval_ms(Activity::Combat, 100.0), 33);
        assert_eq!(rates.interval_ms(Activity::Idle, 1.0), 333);
        assert_eq!(rates.interval_ms(Activity::Moving, 19.9), 98);
        assert_eq!(rates.interval_ms(Activity::Moving, 20.0), 218);
        assert_eq!(rates.interval_ms(Activity::Moving, f32::INFINITY), 333);
        let falling = AiRates {
            moving_range_m: [40.0, 20.0],
            ..rates
        };
        assert!(!falling.is_valid());
        assert!(
            !AiRates {
                combat_interval_ms: 0,
                ..rates
            }
            .is_valid()
        );
    }

    /// the eggs of the broodmother have no ALC state, and a tree that hatches them
    #[test]
    fn what_a_shot_leaves_keeps_its_tree_though_it_stands() {
        let vitals = nw_formats::objectstream::lowercase_crc32(TEST_MOB);
        for (lands, archetype) in [(false, None), (true, Some(0))] {
            let mut data = test_ai_data();
            let slice = data.intern("slices/egg_shot.dynamicslice");
            data.projectile_entities
                .push(nw_ai::data::ProjectileEntity {
                    slice,
                    asset: [7; 16],
                    projectile_component: 1,
                    stuck_lifetime_s: 0.0,
                    ownership_component: None,
                    impact: None,
                    lands: lands.then_some(nw_ai::data::Landing {
                        asset: TEST_ASSET,
                        goes_with_shot: false,
                    }),
                });
            let ai = test_ai_with(data, &[TEST_MOB]).with_standing([TEST_ASSET]);
            assert_eq!(ai.archetype_for(vitals, None), archetype);
        }
    }

    #[test]
    fn a_mob_shows_its_spawns_slice_or_its_vitals_look() {
        let ai = test_ai(&[TEST_MOB]);
        let vitals = nw_formats::objectstream::lowercase_crc32(TEST_MOB);
        assert_eq!(ai.archetype_for(vitals, None), Some(0));
        assert_eq!(
            ai.archetype_for(vitals, Some([1; 16])),
            None,
            "an unknown slice"
        );
        assert_eq!(ai.archetype_for(vitals + 1, Some(TEST_ASSET)), Some(0));
        assert_eq!(ai.archetype_for(vitals + 1, None), None);
        assert!(ai.has_tree(0));
        assert!(!MobAi::empty().has_tree(0));
    }

    /// Ground whose floor search finds a rock's top, `rise` m up, only from feet a hair over the
    /// ground: the search's reach over the feet ends between the two.
    struct TopAtTheLimit {
        rise: f32,
    }

    const HAIR_M: f32 = 0.001;

    impl Ground for TopAtTheLimit {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn floor_at(&self, _: f32, _: f32, z: f32) -> Option<f32> {
            Some(if z > GROUND_Z + HAIR_M {
                GROUND_Z + self.rise
            } else {
                GROUND_Z
            })
        }
    }

    /// A mob is not lifted onto a rock by the second look at the floor after a move (the beach
    /// officer, 1.30 m up in one tick); a floor within a step is taken.
    #[test]
    fn a_move_does_not_lift_a_mob_more_than_a_step() {
        const ROCK_M: f32 = 1.3;
        const SILL_M: f32 = 0.2;
        let feet = Position {
            z: GROUND_Z + 2.0 * HAIR_M,
            ..START
        };
        let rock = TopAtTheLimit { rise: ROCK_M };
        assert_eq!(stand_after_move(&rock, feet).z, feet.z);
        let end = floor_line(&rock, feet, east(0.04), None);
        assert!(
            end.is_none_or(|end| end.z <= feet.z),
            "and the line does not climb it: {end:?}"
        );
        let sill = TopAtTheLimit { rise: SILL_M };
        assert_eq!(stand_after_move(&sill, feet).z, GROUND_Z + SILL_M);
    }

    #[test]
    fn a_line_stands_on_the_floor_within_the_slope() {
        let gentle = Ramp { rise: 0.5 };
        let end = floor_line(&gentle, START, east(10.0), Some(45.0)).expect("a 27 degree ramp");
        assert!((end.z - (GROUND_Z + 5.0)).abs() < 1e-3, "{end:?}");
        assert_eq!(
            floor_line(&Ramp { rise: 2.0 }, START, east(10.0), Some(45.0)),
            None,
            "a 63 degree ramp is too steep"
        );
        assert!(
            floor_line(&Ramp { rise: 1.0 }, START, east(10.0), None).is_some(),
            "without a slope limit a 45 degree ramp rises 0.5 m a step"
        );
        assert_eq!(
            floor_line(&Ramp { rise: 2.0 }, START, east(10.0), None),
            None,
            "1 m a step is over the retail climb"
        );
        let deck = Position {
            z: GROUND_Z + MAX_STEP_DOWN_M + 1.0,
            ..START
        };
        let on_deck =
            floor_line(&FlatGround(GROUND_Z), deck, east(5.0), Some(45.0)).map(|end| end.z);
        assert_eq!(
            on_deck,
            Some(deck.z),
            "a deck above the height map keeps its height"
        );
    }

    /// A deck the floor holds east of `START` up to [`DECK_END_M`], [`DECK_HEIGHT_M`] above the
    /// ground; the ground lies under it.
    struct Deck;

    const DECK_END_M: f32 = 3.0;
    const DECK_HEIGHT_M: f32 = MAX_STEP_DOWN_M + 4.0;

    impl Ground for Deck {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn floor_at(&self, x: f32, _: f32, z: f32) -> Option<f32> {
            let deck = GROUND_Z + DECK_HEIGHT_M;
            Some(if x - START.x <= DECK_END_M && z >= deck - ON_FLOOR_M {
                deck
            } else {
                GROUND_Z
            })
        }
    }

    /// Flat ground with a wall across the line from 2 m to 3 m east of [`START`].
    struct Wall;

    impl Ground for Wall {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn blocked(&self, from: Position, to: Position) -> bool {
            let near = from.x.min(to.x) - START.x;
            let far = from.x.max(to.x) - START.x;
            far >= 2.0 && near <= 3.0
        }
    }

    #[test]
    fn a_line_stops_at_a_wall() {
        // Live 2026-10-29: mobs walked into rock and a crate; the line tested the floor only.
        assert!(
            floor_line(&Wall, START, east(1.5), None).is_some(),
            "short of it"
        );
        assert_eq!(
            floor_line(&Wall, START, east(5.0), None),
            None,
            "through it"
        );
    }

    /// A root motion of [`ROOT_M`] straight forward over 30 frames of 1/30 s.
    const ROOT_M: f32 = 2.0;
    const ROOT_FRAMES: u16 = 30;
    const ROOT_FRAME_MS: f32 = 1_000.0 / 30.0;

    fn forward_root() -> nw_content::player_attacks::AttackMotion {
        nw_content::player_attacks::AttackMotion {
            step_ms: ROOT_FRAME_MS,
            offsets: (0..=ROOT_FRAMES)
                .map(|frame| [0.0, ROOT_M * f32::from(frame) / f32::from(ROOT_FRAMES)])
                .collect(),
            inherit_velocity: false,
            inherit_max_mps: None,
            decel_mps2: [0.0; 2],
        }
    }

    /// Where a mob at `from` facing `yaw` stands after its action's root motion
    /// ([`forward_root`] times `multiplier`) played to its end on `ground`, with its target at
    /// `target`.
    fn after_root(
        ground: &dyn Ground,
        (from, yaw): (Position, f32),
        multiplier: f32,
        target: Option<Position>,
    ) -> Position {
        const TICK_MS: u64 = 33;
        const END_MS: u64 = 1_500;
        let ai = test_ai(&[]);
        let mut mind = TreeMind::new(&ai, 0, from, yaw, 1, None).expect("a tree");
        mind.state.root = Some(RootRun::new(forward_root(), multiplier, 0));
        let mut at = from;
        for now in (0..=END_MS).step_by(TICK_MS as usize) {
            mind.state
                .home_in(&ai, &mut at, target, &[], ground, now, false);
        }
        at
    }

    #[test]
    fn a_root_motion_moves_the_mob_where_it_faces_times_its_multiplier() {
        const MULTIPLIER: f32 = 1.5;
        let west = after_root(
            &FlatGround(GROUND_Z),
            (START, std::f32::consts::FRAC_PI_2),
            MULTIPLIER,
            None,
        );
        assert!(
            (START.x - west.x - ROOT_M * MULTIPLIER).abs() < 1e-3,
            "{west:?}"
        );
        assert!((west.y - START.y).abs() < 1e-3, "{west:?}");
        let north = after_root(&FlatGround(GROUND_Z), (START, 0.0), 1.0, None);
        assert!((north.y - START.y - ROOT_M).abs() < 1e-3, "{north:?}");
    }

    /// Where the test mob's body (the default one, plain scale) meets the player's.
    const TEST_STOP_M: f32 = crate::mobs::DEFAULT_MOB_CAPSULE.radius_m + PLAYER_RADIUS_M;

    #[test]
    fn a_root_motion_stops_short_of_its_target() {
        // The target stands 1.5 m ahead: the 2 m root stops at the bodies' distance.
        let target = Position {
            y: START.y + 1.5,
            ..START
        };
        let stopped = after_root(&FlatGround(GROUND_Z), (START, 0.0), 1.0, Some(target));
        let left = stopped.horizontal_distance(target);
        assert!(
            (TEST_STOP_M - 0.1..=TEST_STOP_M + 0.1).contains(&left),
            "{left}"
        );
    }

    #[test]
    fn a_root_motion_in_one_long_step_does_not_go_through_its_target() {
        // Live 2026-11-30 16:55:54: a beach boar's charge carried it on 5 m past the player. One
        // step of the whole 2 m root over a target 1 m ahead stops in front of it.
        const ONE_STEP_MS: u64 = 1_500;
        let target = Position {
            y: START.y + 1.0,
            ..START
        };
        let ai = test_ai(&[]);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.root = Some(RootRun::new(forward_root(), 1.0, 0));
        let mut at = START;
        let ground = FlatGround(GROUND_Z);
        mind.state
            .home_in(&ai, &mut at, Some(target), &[], &ground, 0, false);
        mind.state
            .home_in(&ai, &mut at, Some(target), &[], &ground, ONE_STEP_MS, false);
        assert!(at.y < target.y, "in front of it: {at:?}");
        assert!(
            (at.horizontal_distance(target) - TEST_STOP_M).abs() < 1e-3,
            "at the stop distance: {at:?}"
        );
    }

    #[test]
    fn a_gorilla_pounce_carries_it_over_a_wall_to_the_picked_place() {
        const TICK_MS: usize = 33;
        const END_MS: u64 = 2_000;
        let data = AiData::load(&nw_content::layout::repo_layout())
            .expect("run `content-tool ai-data` first");
        let ai = MobAi::new(data, AiRates::default(), LookAssets::default());
        let (archetype, action) = ai
            .data()
            .archetypes
            .iter()
            .zip(0u32..)
            .find_map(|(arch, number)| {
                let adb = ai.name(arch.animation_database?);
                let grid = &ai.data().grids[arch.grid? as usize];
                let (_, action) = grid.tasks.iter().find(|(_, action)| {
                    ai.cage_action(*action)
                        .is_some_and(|cage| ai.name(cage.fragment) == "Pounce")
                })?;
                adb.ends_with("/npc_gorilla_anims.adb")
                    .then_some((number, *action))
            })
            .expect("a gorilla that pounces");
        let spot = Position {
            z: START.z + 4.0,
            ..east(6.0)
        };
        let after = |rooted: bool| {
            let mut mind = TreeMind::new(&ai, archetype, START, 0.0, 1, None).expect("a tree");
            mind.state.start_leap(&ai, &[], action, (START, spot), 0);
            let mut at = START;
            for now in (0..=END_MS).step_by(TICK_MS) {
                mind.state
                    .home_in(&ai, &mut at, Some(spot), &[], &Wall, now, rooted);
            }
            at
        };
        let landed = after(false);
        assert!(
            landed.horizontal_distance(spot) < 1e-3 && (landed.z - spot.z).abs() < 1e-3,
            "{landed:?}"
        );
        assert_eq!(after(true), START, "a rooted one does not take off");
    }

    /// live 2026-12-25 02:09:10: a hound's homing bite went from 2.93 to 0.12 m of the player's middle.
    /// it stops where the bodies meet, at its target and at another player, and still turns and ends
    /// with its clip
    #[test]
    fn a_homing_bite_stops_at_a_player_s_body() {
        const TICK_MS: u64 = 33;
        const END_MS: u64 = 600;
        const AWAY_M: f32 = 2.93;
        const OTHER_ENTITY: u64 = 7;
        const SCALE: f32 = 1.4;
        const HOUND: MobBody = MobBody {
            radius_m: 0.7,
            offset_m: [0.0, 0.1],
            half_line_m: [0.0, 0.45],
            ..DEFAULT_MOB_BODY
        };
        /// the hound's nose, the middle line's end and the radii before it
        const TOUCH_M: f32 =
            (HOUND.offset_m[1] + HOUND.half_line_m[1] + HOUND.radius_m) * SCALE + PLAYER_RADIUS_M;
        const FAR_M: f32 = 4.5;
        let ai = test_ai(&[]);
        let clip = HomingClip::from_params(
            0.0,
            Some(0.5),
            [
                (crate::mob_homing::RADIUS_PARAM, "5"),
                (crate::mob_homing::MAX_ANGLE_PARAM, "180"),
                (crate::mob_homing::HEIGHT_PARAM, "5"),
                (crate::mob_homing::TURN_RATE_PARAM, "0.4"),
                (crate::mob_homing::EXPONENTIAL_PARAM, PARAM_TRUE),
                (crate::mob_homing::MOVE_TO_TARGET_PARAM, PARAM_TRUE),
                (crate::mob_homing::MOVE_TO_DISTANCE_PARAM, "0"),
                (crate::mob_homing::MOVE_TO_DURATION_PARAM, "0.3"),
            ],
        );
        let ahead = |metres: f32| Position {
            y: START.y + metres,
            ..START
        };
        let near = [Seen {
            entity: OTHER_ENTITY,
            position: ahead(AWAY_M),
            facing: None,
        }];
        for (target, seen, turned_rad) in [
            (ahead(AWAY_M), &[][..], 1.0),
            (ahead(FAR_M), &near[..], 0.0),
        ] {
            let mut mind = TreeMind::new(&ai, 0, START, turned_rad, 1, None).expect("a tree");
            mind.set_scale(SCALE);
            mind.set_body(HOUND);
            mind.state.homing = vec![HomingRun::new(clip, 0, None)];
            let mut at = START;
            for now in (0..=END_MS).step_by(TICK_MS as usize) {
                let ground = FlatGround(GROUND_Z);
                mind.state
                    .home_in(&ai, &mut at, Some(target), seen, &ground, now, false);
            }
            let left_m = at.horizontal_distance(ahead(AWAY_M));
            assert!((left_m - TOUCH_M).abs() < 0.05, "{left_m}, {TOUCH_M}");
            assert!(yaw_gap(mind.state.yaw, 0.0).abs() < 0.05, "it faces it");
            assert!(mind.state.homing.is_empty(), "its clip ended");
        }
    }

    /// a bear stands up 0.667 s into `Trans_Quad_To_Bi` and stays up when that action is over. an
    /// action cut off before its clip changes nothing, and `Default` puts the bear down again
    #[test]
    fn a_body_clip_holds_past_its_action_until_the_next_one() {
        const UP_S: f32 = 0.667;
        const UP_MS: u64 = 667;
        const PLAY_MS: u64 = 10_000;
        const LATER_MS: u64 = 20_000;
        const DOWN_MS: u64 = 30_000;
        const PLAYER_M: f32 = 6.0;
        const FOUR_LEGS: MobBody = MobBody {
            radius_m: 1.0,
            offset_m: [0.0, 0.55],
            half_line_m: [0.0, 1.35],
            ..DEFAULT_MOB_BODY
        };
        const TWO_LEGS: MobBody = MobBody {
            radius_m: 0.9,
            ..DEFAULT_MOB_BODY
        };
        let bear = CreatureBody {
            own: FOUR_LEGS,
            named: vec![("Biped".to_owned(), TWO_LEGS)],
            passes_players: false,
        };
        let mut data = test_ai_data();
        let (kind, named) = (data.intern(BODY_CLIP), data.intern(BODY_NAME_PARAM));
        let [up, down, unknown] = ["Biped", "Default", "Staggered"].map(|name| ProcWindow {
            kind,
            start_s: UP_S,
            end_s: None,
            params: vec![(named, data.intern(name))],
            shapes: Vec::new(),
        });
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack task");
        let action = data.grids[0].action(task).expect("its action");
        data.cage_actions[action as usize].variants[0]
            .windows
            .push(up);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let stands_up = ai.cage_action(action).expect("the attack");
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.set_body(bear.clone());
        let worn = |mind: &TreeMind, at_ms| bear.worn(mind.worn_body(at_ms));
        assert_eq!(worn(&mind, 0), FOUR_LEGS, "its own from its spawn");

        mind.state.open_windows(&ai, &[], stands_up, 0, None, false);
        mind.state.end_attack(UP_MS - 1);
        mind.state.worn.settle(PLAY_MS);
        assert_eq!(worn(&mind, PLAY_MS), FOUR_LEGS, "cut off before the clip");

        mind.state
            .open_windows(&ai, &[], stands_up, PLAY_MS, None, false);
        mind.state.worn.settle(PLAY_MS + UP_MS - 1);
        assert_eq!(worn(&mind, PLAY_MS + UP_MS - 1), FOUR_LEGS);
        mind.state.end_attack(PLAY_MS + UP_MS);
        assert_eq!(worn(&mind, LATER_MS), TWO_LEGS, "past the end");
        assert_eq!(worn(&mind, PLAY_MS), FOUR_LEGS, "as a client shows it late");

        mind.state
            .open_body_changes(&ai, std::iter::once(&unknown), LATER_MS);
        mind.state.worn.settle(DOWN_MS);
        assert_eq!(worn(&mind, DOWN_MS), TWO_LEGS, "it has no such body");

        let ahead = |metres| Position {
            y: START.y + metres,
            ..START
        };
        let stop_m = |mind: &TreeMind| {
            let end = mind
                .state
                .short_of(START, ahead(PLAYER_M), ahead(PLAYER_M), 0.0);
            end.horizontal_distance(ahead(PLAYER_M))
        };
        let upright_m = stop_m(&mind);
        assert!(
            (upright_m - TWO_LEGS.radius_m - PLAYER_RADIUS_M).abs() < 1e-3,
            "{upright_m}"
        );
        mind.state
            .open_body_changes(&ai, std::iter::once(&down), DOWN_MS);
        mind.state.worn.settle(DOWN_MS + UP_MS);
        assert_eq!(worn(&mind, DOWN_MS + UP_MS), FOUR_LEGS);
        let nose_m = FOUR_LEGS.offset_m[1] + FOUR_LEGS.half_line_m[1] + FOUR_LEGS.radius_m;
        let lying_m = stop_m(&mind);
        assert!(
            (lying_m - nose_m - PLAYER_RADIUS_M).abs() < 1e-3,
            "{lying_m}"
        );
    }

    /// a `DisableCollision` clip lets the mob through the player's body while it runs, as retail's
    /// scarab charge (14 of 18 end in the player)
    #[test]
    fn a_collision_off_clip_lets_a_mob_through_a_player() {
        const FROM_S: f32 = 0.5;
        const TO_S: f32 = 1.0;
        const STEP_MS: u64 = 100;
        const END_MS: u64 = 1_500;
        let mut data = test_ai_data();
        let clip = ProcWindow {
            kind: data.intern(COLLISION_OFF_CLIP),
            start_s: FROM_S,
            end_s: Some(TO_S),
            params: vec![(data.intern(ACTOR_COLLISION_PARAM), data.intern(PARAM_TRUE))],
            shapes: Vec::new(),
        };
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack task");
        let action = data.grids[0].action(task).expect("its action");
        data.cage_actions[action as usize].variants[0]
            .windows
            .push(clip);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let cage = ai.cage_action(action).expect("the attack");
        mind.state
            .open_windows(&ai, &[], cage, 0, Some(END_MS), false);
        let player = Position {
            y: START.y + 1.0,
            ..START
        };
        let through = Position {
            y: START.y + 2.0,
            ..START
        };
        let mut last_ms = 0;
        for now_ms in (0..END_MS).step_by(STEP_MS as usize) {
            mind.state.note_passing(now_ms, last_ms);
            last_ms = now_ms;
            let end = mind
                .state
                .clear_of(START, through, Some(player), &[], 0.0, now_ms);
            let off = (500..1_000).contains(&now_ms);
            assert_eq!(end == through, off, "at {now_ms}");
        }
        for (at_ms, off) in [(400, false), (500, true), (900, true), (1_000, false)] {
            assert_eq!(mind.passed_bodies(at_ms), off, "shown later, at {at_ms}");
        }
        mind.state.end_attack(700);
        assert!(!mind.state.passes_bodies(700), "the action ended");
        let mut end_of_walk = |kind| {
            mind.state.motion = Some(Motion {
                slot: 1,
                kind,
                steering: STANDING,
                to_waypoint: false,
                start: None,
            });
            mind.state
                .clear_of(START, through, Some(player), &[], 0.0, END_MS)
        };
        assert_ne!(
            end_of_walk(MotionKind::To(through)),
            through,
            "a walk stops"
        );
        let flight = MotionKind::Flight {
            goal: Some(through),
            around: Around::Config(0),
        };
        assert_eq!(end_of_walk(flight), through, "a flight goes on");
    }

    /// A mob's step stops where its body meets the player's: its body's middle (its offset at its
    /// scale, ahead of it) stays its radius at its scale plus the player's from the player (the
    /// young alligator's 1 m body at `CharacterScale` 0.4; live 2026-12-11, section 18: an
    /// alligator came to 0.79 m of the player's middle).
    #[test]
    fn a_step_stops_where_its_scaled_body_meets_the_player() {
        const RADIUS_M: f32 = 1.0;
        const AHEAD_M: f32 = 0.5;
        const SCALE: f32 = 0.4;
        let ai = test_ai(&[]);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.set_scale(SCALE);
        mind.set_body(MobBody {
            radius_m: RADIUS_M,
            offset_m: [0.0, AHEAD_M],
            ..DEFAULT_MOB_BODY
        });
        let target = Position {
            y: START.y + 3.0,
            ..START
        };
        let through = Position {
            y: START.y + 5.0,
            ..START
        };
        // Facing north, toward the target.
        let stop = mind.state.short_of(START, through, target, 0.0);
        let middle = body_centre(stop, 0.0, [0.0, AHEAD_M * SCALE]);
        assert!(
            (middle.horizontal_distance(target) - (RADIUS_M * SCALE + PLAYER_RADIUS_M)).abs()
                < 1e-3,
            "{stop:?}"
        );
    }

    /// A step that is not toward its target stops at another player's body too, and passes a
    /// player whose capsule its own does not reach in height (live 2026-12-12: swordsmen strafed
    /// into the player's body).
    #[test]
    fn a_step_stops_at_a_near_player_s_body_at_its_height() {
        const PLAYER_ENTITY: u64 = 7;
        const ABOVE_M: f32 = 5.0;
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let player = Position {
            y: START.y + 3.0,
            ..START
        };
        let through = Position {
            y: START.y + 5.0,
            ..START
        };
        let near = |position| {
            [Seen {
                entity: PLAYER_ENTITY,
                position,
                facing: None,
            }]
        };
        let stop = mind
            .state
            .clear_of(START, through, None, &near(player), 0.0, 0);
        assert!(
            (stop.horizontal_distance(player) - TEST_STOP_M).abs() < 1e-3,
            "{stop:?}"
        );
        let above = Position {
            z: START.z + ABOVE_M,
            ..player
        };
        assert_eq!(
            mind.state
                .clear_of(START, through, None, &near(above), 0.0, 0),
            through,
            "a player above its head"
        );
    }

    #[test]
    fn a_step_stops_short_of_its_target_and_keeps_a_step_away() {
        let target = Position {
            y: START.y + 2.0,
            ..START
        };
        let through = Position {
            y: START.y + 4.0,
            ..START
        };
        let stop = short_of_target(START, through, target, crate::mobs::UPRIGHT, TEST_STOP_M);
        assert!(
            (stop.horizontal_distance(target) - TEST_STOP_M).abs() < 1e-3,
            "{stop:?}"
        );
        assert!(stop.y < target.y, "{stop:?}");
        let away = Position {
            y: START.y - 1.0,
            ..START
        };
        assert_eq!(
            short_of_target(START, away, target, crate::mobs::UPRIGHT, TEST_STOP_M),
            away,
            "a step away"
        );
        let beside = Position {
            x: START.x + 3.0,
            y: START.y + 4.0,
            ..START
        };
        assert_eq!(
            short_of_target(START, beside, target, crate::mobs::UPRIGHT, TEST_STOP_M),
            beside,
            "a step past it out of reach"
        );
        let inside = Position {
            y: target.y - TEST_STOP_M / 2.0,
            ..START
        };
        assert_eq!(
            short_of_target(inside, through, target, crate::mobs::UPRIGHT, TEST_STOP_M),
            inside,
            "a body already nearer stays"
        );
    }

    #[test]
    fn a_root_motion_stops_at_a_wall_a_ledge_and_a_closed_map_cell() {
        /// Flat ground whose walk map closes every place east of [`CLOSED_FROM_M`].
        struct ClosedEast;
        const CLOSED_FROM_M: f32 = 1.0;
        impl Ground for ClosedEast {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }

            fn no_stand(&self, feet: Position) -> bool {
                self.closed_by_walk_map(feet)
            }

            fn closed_by_walk_map(&self, feet: Position) -> bool {
                feet.x - START.x > CLOSED_FROM_M
            }
        }
        const EAST: f32 = -std::f32::consts::FRAC_PI_2;
        const LONG: f32 = 3.0;
        let walled = after_root(&Wall, (START, EAST), LONG, None);
        assert!(walled.x - START.x < 2.0, "short of the wall: {walled:?}");
        let on_deck = Position {
            z: GROUND_Z + DECK_HEIGHT_M,
            ..START
        };
        let decked = after_root(&Deck, (on_deck, EAST), LONG, None);
        assert!(decked.x - START.x <= DECK_END_M, "on the deck: {decked:?}");
        assert!(
            (decked.z - on_deck.z).abs() < 1e-3,
            "not dropped off it: {decked:?}"
        );
        let mapped = after_root(&ClosedEast, (START, EAST), LONG, None);
        assert!(
            mapped.x - START.x <= CLOSED_FROM_M,
            "on the map: {mapped:?}"
        );
    }

    fn placed_height(ground: &Buried, spawner_m: f32) -> f32 {
        let spawner = Position {
            z: spawner_m,
            ..START
        };
        placed(ground, spawner).z
    }

    // the five retail places: spawner, terrain and floor heights

    #[test]
    fn a_spawner_1_37_m_under_the_terrain_stands_on_it() {
        let stood = placed_height(&buried(149.73, 146.57), 148.36);
        assert!((stood - 149.73).abs() < 1e-3, "{stood}");
    }

    #[test]
    fn a_spawner_1_60_m_under_the_terrain_stands_on_it() {
        let stood = placed_height(&buried(328.3, 318.13), 326.71);
        assert!((stood - 328.3).abs() < 1e-3, "{stood}");
    }

    #[test]
    fn a_spawner_1_75_m_under_the_terrain_stands_on_it() {
        let stood = placed_height(&buried(188.75, 152.7), 187.0);
        assert!((stood - 188.75).abs() < 1e-3, "{stood}");
    }

    #[test]
    fn a_spawner_nearer_its_floor_than_the_terrain_stays_below() {
        let stood = placed_height(&buried(66.45, 63.73), 65.03);
        assert!((stood - 63.73).abs() < 1e-3, "{stood}");
    }

    #[test]
    fn a_spawner_45_m_under_the_terrain_stays_below() {
        let stood = placed_height(&buried(105.32, 53.72), 59.89);
        assert!((stood - 53.72).abs() < 1e-3, "{stood}");
    }

    #[test]
    fn a_cave_roof_keeps_its_mob_in_the_cave() {
        let cave = Buried {
            roof_m: Some(327.5),
            ..buried(328.3, 318.13)
        };
        let stood = placed_height(&cave, 326.71);
        assert!((stood - 318.13).abs() < 1e-3, "{stood}");
    }

    #[test]
    fn a_closed_terrain_spot_leaves_the_mob_on_the_open_floor() {
        let shut = Buried {
            shut: true,
            ..buried(328.3, 318.13)
        };
        let stood = placed_height(&shut, 326.71);
        assert!((stood - 318.13).abs() < 1e-3, "{stood}");
    }

    #[test]
    fn a_route_point_goes_up_by_the_rule_of_its_spawner() {
        let near_terrain = buried(149.73, 146.57);
        let point = Position { z: 148.36, ..START };
        assert!((route_place(&near_terrain, point, true).z - 149.73).abs() < 1e-3);
        assert!((route_place(&near_terrain, point, false).z - 146.57).abs() < 1e-3);
        // a point nearer its floor stays on it, also for a lifted spawner
        let near_floor = buried(66.45, 63.73);
        let point = Position { z: 65.03, ..START };
        assert!((route_place(&near_floor, point, true).z - 63.73).abs() < 1e-3);
    }

    #[test]
    fn the_floor_below_is_never_the_terrain_over_a_mob() {
        let ground = buried(149.73, 146.57);
        let under = Position { z: 148.36, ..START };
        assert!((placed_below(&ground, under).z - 146.57).abs() < 1e-3);
    }

    #[test]
    fn a_closed_floor_spot_does_not_send_a_mob_onto_the_terrain() {
        /// a deck spot the walk map closes, with nothing but high terrain round it
        struct DeckSpot;
        const FLOOR_M: f32 = 10.0;
        const TERRAIN_M: f32 = 20.0;
        impl Ground for DeckSpot {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(TERRAIN_M)
            }

            fn floor_at(&self, x: f32, y: f32, _: f32) -> Option<f32> {
                let is_spot = (x - START.x).hypot(y - START.y) < FIT_STEP_M / 2.0;
                Some(if is_spot { FLOOR_M } else { TERRAIN_M })
            }

            fn no_stand(&self, feet: Position) -> bool {
                (feet.z - FLOOR_M).abs() < ON_FLOOR_M
            }
        }
        let at = Position {
            z: FLOOR_M + 1.0,
            ..START
        };
        assert!((placed_below(&DeckSpot, at).z - FLOOR_M).abs() < 1e-3);
    }

    #[test]
    fn a_spawn_inside_a_rock_moves_to_the_nearest_place_out_of_it_and_a_free_one_stays() {
        /// Flat ground with a boulder of [`BOULDER_RADIUS_M`] round [`START`], in which a mob's
        /// knee is inside a solid; the walk map closes nothing.
        struct Boulder;
        const BOULDER_RADIUS_M: f32 = 1.0;
        impl Ground for Boulder {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }

            fn no_stand(&self, feet: Position) -> bool {
                feet.horizontal_distance(START) < BOULDER_RADIUS_M
            }
        }
        let inside = Position {
            z: GROUND_Z + 0.5,
            ..START
        };
        let out = placed(&Boulder, inside);
        assert!(!Boulder.no_stand(out), "out of the rock: {out:?}");
        assert!(
            out.horizontal_distance(START) <= BOULDER_RADIUS_M + FIT_STEP_M,
            "the nearest place: {out:?}"
        );
        assert!((out.z - GROUND_Z).abs() < 1e-3, "on the floor: {out:?}");
        let free = east(5.0);
        assert_eq!(placed(&Boulder, free), free, "a free spawn stays");
    }

    /// Flat ground with a rock from 2 m to 3 m east of [`START`], [`ROCK_HALF_WIDTH_M`] to each
    /// side of the line.
    struct Rock;

    const ROCK_HALF_WIDTH_M: f32 = 1.5;

    impl Ground for Rock {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn blocked(&self, from: Position, to: Position) -> bool {
            let near = from.x.min(to.x) - START.x;
            let far = from.x.max(to.x) - START.x;
            let beside = |at: Position| (at.y - START.y).abs() <= ROCK_HALF_WIDTH_M;
            far >= 2.0 && near <= 3.0 && beside(from) && beside(to)
        }
    }

    #[test]
    fn a_target_behind_a_rock_is_reached_around_it() {
        // Live 2026-10-29: Janszoon stood blocked by a rock 2 m from his spawn.
        assert_eq!(floor_line(&Rock, START, east(5.0), None), None, "straight");
        assert!(reaches(&Rock, START, east(5.0), None), "around it");
        assert!(
            !reaches(&Wall, START, east(5.0), None),
            "a long wall stays a wall"
        );
    }

    /// Flat ground with two walls across the way east of [`START`], their gaps at opposite
    /// ends: no one turn passes them.
    struct TwoWalls;

    impl Ground for TwoWalls {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn no_stand(&self, feet: Position) -> bool {
            let (x, y) = (feet.x - START.x, feet.y - START.y);
            ((4.0..=5.0).contains(&x) && (-20.0..=6.0).contains(&y))
                || ((9.0..=10.0).contains(&x) && (-6.0..=20.0).contains(&y))
        }
    }

    #[test]
    fn a_mob_walks_a_way_around_two_walls_to_its_target() {
        use super::test_support::TEST_REACH_M;
        const STEP_MS: usize = 33;
        const UNTIL_MS: u64 = 30_000;
        let ai = test_ai(&[]);
        let player = east(14.0);
        assert!(
            !reaches(&TwoWalls, START, player, None),
            "no one turn passes"
        );
        let seen = [Seen {
            entity: 7,
            position: player,
            facing: None,
        }];
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &seen,
            ground: &TwoWalls,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let mut nearest = f32::MAX;
        for now_ms in (0..UNTIL_MS).step_by(STEP_MS) {
            mind.step(&ai, &mut at, &around(now_ms));
            assert!(!TwoWalls.no_stand(at), "never in a wall: {at:?}");
            nearest = nearest.min(at.horizontal_distance(player));
        }
        assert!(nearest <= TEST_REACH_M, "it got to its target: {nearest}");
    }

    /// A lane that goes east from [`START`], with strips across it that the walk map closes: a
    /// step of 0.3 m from [`START`] ends in the second strip and has its middle in the first, and
    /// the steps of a way search go over both. With `wall`, a wall stands in the second strip.
    struct Strips {
        wall: bool,
        lane_half_m: f32,
    }

    impl Strips {
        const CLOSED_M: [(f32, f32); 2] = [(0.1, 0.2), (0.28, 0.6)];
        const WALL_M: f32 = 0.45;
    }

    impl Ground for Strips {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn blocked(&self, from: Position, to: Position) -> bool {
            let face = START.x + Self::WALL_M;
            self.wall && from.x.min(to.x) <= face && from.x.max(to.x) >= face
        }

        fn no_stand(&self, feet: Position) -> bool {
            self.closed_by_walk_map(feet)
        }

        fn closed_by_walk_map(&self, feet: Position) -> bool {
            let (x, y) = (feet.x - START.x, feet.y - START.y);
            x < -self.lane_half_m
                || y.abs() > self.lane_half_m
                || Self::CLOSED_M
                    .iter()
                    .any(|(west, east)| (*west..=*east).contains(&x))
        }
    }

    /// Play of 2026-12-26: a corpse stood for good on a way that its search had found, as the
    /// steps of its ticks ended in a closed strip of the walk map.
    #[test]
    fn a_mob_walks_a_way_whose_strip_refuses_the_step_of_a_tick() {
        /// A tick of a mob in a fight, near a player, far from one, and one between.
        const STEPS_MS: [u64; 4] = [33, 98, CALM_MS, 333];
        const CALM_MS: u64 = 150;
        const STEP_M: f32 = 0.3;
        const SPEED_MPS: f32 = 2.0;
        const UNTIL_MS: u64 = 10_000;
        const SLOT: Slot = 1;
        const WALK: Steering = Steering {
            max_speed_mps: SPEED_MPS,
            min_speed_mps: SPEED_MPS,
            acceleration_mps2: 10.0,
            deceleration_mps2: 10.0,
            turn_rate_deg_s: 720.0,
            arrival_m: 0.1,
        };
        /// The body of a player lets the mob come this far, into the second strip.
        const BEFORE_A_PLAYER_M: f32 = 0.5;
        const ROUNDING_M: f32 = 1e-3;
        const OPEN: Strips = Strips {
            wall: false,
            lane_half_m: 0.05,
        };
        const WALLED: Strips = Strips { wall: true, ..OPEN };
        /// Wide enough for a mob [`ASIDE_M`] beside its way, between the strips.
        const WIDE: Strips = Strips {
            lane_half_m: 0.45,
            ..OPEN
        };
        const ASIDE_M: f32 = 0.4;
        const BETWEEN_M: f32 = 0.22;
        let ai = test_ai(&[]);
        let goal = east(3.0);
        let way = PathPlan {
            goal,
            from: START,
            points: vec![goal],
            next: 0,
            complete: true,
            held_by_radius: false,
            off_map: false,
            narrow: false,
            leg_look: None,
        };
        let searched = find_path(&OPEN, START, goal, None, MOB_BODY.radius_m, false);
        assert_eq!(searched.as_ref(), Some(&way), "the search's way");
        assert_eq!(floor_move(&OPEN, START, east(STEP_M), None, None), None);
        // Where a move of `kind` from `from` on `way` in steps of `step_ms` ends, and whether it
        // asked for another way.
        let walk = |ground: &Strips,
                    way: &PathPlan,
                    from,
                    kind,
                    player: Option<Position>,
                    step_ms: u64| {
            let seen = player.map(|position| Seen {
                entity: 7,
                position,
                facing: None,
            });
            let mut mind =
                TreeMind::new(&ai, 0, START, yaw_toward(START, goal), 1, None).expect("a tree");
            mind.state.path = Some(way.clone());
            mind.state.motion = Some(Motion {
                slot: SLOT,
                kind,
                steering: WALK,
                to_waypoint: false,
                start: None,
            });
            let mut at: Position = from;
            for now_ms in (0..UNTIL_MS).step_by(step_ms as usize) {
                let before = at;
                let around = Surroundings {
                    now_ms,
                    seen: seen.as_slice(),
                    ground,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: None,
                    paths: None,
                };
                #[allow(clippy::cast_precision_loss, reason = "a step of a few ticks")]
                let dt_s = step_ms as f32 / MS_PER_S;
                mind.state
                    .move_and_turn(&ai, &mut mind.brain, &mut at, player, &around, dt_s);
                assert!(
                    before.horizontal_distance(at) <= SPEED_MPS * dt_s + ROUNDING_M,
                    "no faster than its walk, {step_ms} ms: {before:?} {at:?}"
                );
                if mind.state.motion.is_none() {
                    break;
                }
            }
            (
                at,
                mind.state.next_path_ms > 0 || mind.state.path_misses > 0,
            )
        };
        let to_goal = MotionKind::To(goal);
        let player = east(TEST_STOP_M + BEFORE_A_PLAYER_M);
        for step_ms in STEPS_MS {
            let (end, asked) = walk(&OPEN, &way, START, to_goal, None, step_ms);
            assert!(
                end.horizontal_distance(goal) <= WALK.arrival_m,
                "it walks the way in steps of {step_ms} ms: {end:?}"
            );
            assert!(!asked, "it walks the way that it has, {step_ms} ms");
            let (walled, _) = walk(&WALLED, &way, START, to_goal, None, step_ms);
            assert!(
                walled.horizontal_distance(START) < Strips::CLOSED_M[0].0,
                "no step goes through a gate that closed after the search, {step_ms} ms: {walled:?}"
            );
            let (beside, _) = walk(&OPEN, &way, START, to_goal, Some(player), step_ms);
            assert!(
                beside.horizontal_distance(player) >= TEST_STOP_M - ROUNDING_M,
                "no step goes into a player, {step_ms} ms: {beside:?}"
            );
            let pushed = Position {
                y: START.y + ASIDE_M,
                ..east(BETWEEN_M)
            };
            let mut leg = way.leg(START).expect("a way to walk");
            let ahead = Position {
                y: pushed.y,
                ..east(BETWEEN_M + STEP_M)
            };
            assert_eq!(step_on_leg(&WIDE, &mut leg, pushed, ahead, None), None);
            let (back, _) = walk(&WIDE, &way, pushed, to_goal, None, step_ms);
            assert!(
                back.horizontal_distance(goal) <= WALK.arrival_m,
                "a push beside the way holds no mob, {step_ms} ms: {back:?}"
            );
            let south = Position {
                y: START.y - ASIDE_M,
                ..START
            };
            let with_a_turn = PathPlan {
                from: south,
                points: vec![START, goal],
                ..way.clone()
            };
            let (turned, asked) = walk(&WIDE, &with_a_turn, south, to_goal, None, step_ms);
            assert!(
                turned.horizontal_distance(goal) <= WALK.arrival_m && !asked,
                "it walks over a strip right behind a turn, {step_ms} ms: {turned:?}"
            );
        }
        let strafe = MotionKind::Strafe {
            ideal_m: (0.0, 10.0),
            left: true,
            until_ms: UNTIL_MS,
            facing: StrafeFacing::TurnRate,
        };
        let (strafed, _) = walk(&OPEN, &way, START, strafe, Some(east(5.0)), CALM_MS);
        assert_eq!(strafed, START, "an old way opens no strip to a strafe");
    }

    /// The lane of `lane` that the walk map closes from `closed_from_m` on.
    struct Shut<'a> {
        lane: &'a Strips,
        closed_from_m: f32,
    }

    impl Ground for Shut<'_> {
        fn height_at(&self, x: f32, y: f32) -> Option<f32> {
            self.lane.height_at(x, y)
        }

        fn blocked(&self, from: Position, to: Position) -> bool {
            self.lane.blocked(from, to)
        }

        fn no_stand(&self, feet: Position) -> bool {
            self.closed_by_walk_map(feet)
        }

        fn closed_by_walk_map(&self, feet: Position) -> bool {
            feet.x - START.x >= self.closed_from_m || self.lane.closed_by_walk_map(feet)
        }
    }

    #[test]
    fn a_mob_looks_at_a_leg_once_and_at_the_solids_on_each_step() {
        const STEP_M: f32 = 0.3;
        const LEG_M: f32 = 3.0;
        let lane = |wall| Strips {
            wall,
            lane_half_m: 0.05,
        };
        let (open, walled) = (lane(false), lane(true));
        let shut = Shut {
            lane: &open,
            closed_from_m: 1.5,
        };
        let new_leg = || Leg {
            ends: [START, east(LEG_M)],
            free: None,
        };
        let step = |ground: &dyn Ground, leg: &mut Leg| {
            step_on_leg(ground, leg, START, east(STEP_M), None).is_some()
        };
        let into_wall = |leg: &mut Leg| {
            step_on_leg(&walled, leg, east(STEP_M), east(2.0 * STEP_M), None).is_some()
        };
        let mut leg = new_leg();
        assert!(step(&open, &mut leg), "a free leg");
        assert_eq!(leg.free, Some(true));
        assert!(step(&shut, &mut leg), "no second look at the whole leg");
        assert!(!into_wall(&mut leg), "a gate that closed ahead stops it");
        let mut closed = new_leg();
        assert!(!step(&shut, &mut closed), "a leg that is closed further on");
        assert!(!step(&open, &mut closed), "that answer stays too");
        assert!(step(&open, &mut new_leg()), "a new way looks again");
    }

    /// A mob in a closed strip goes on to the open place beyond it, whatever it wants by then: the
    /// platform's javelineer and the farms' beetle turned in a strip and walked on in the closed
    /// cells (level tests of 2026-12-26).
    #[test]
    fn a_mob_in_a_closed_strip_walks_out_beyond_it_before_it_turns() {
        const STEP_MS: u64 = 33;
        const UNTIL_MS: u64 = 1_000;
        const SPEED_MPS: f32 = 1.5;
        const LANE: Strips = Strips {
            wall: false,
            lane_half_m: 0.05,
        };
        let ai = test_ai(&[]);
        let goal = east(3.0);
        let motion = |kind| Motion {
            slot: 1,
            kind,
            steering: Steering {
                max_speed_mps: SPEED_MPS,
                min_speed_mps: SPEED_MPS,
                acceleration_mps2: 10.0,
                deceleration_mps2: 10.0,
                turn_rate_deg_s: 720.0,
                arrival_m: 0.1,
            },
            to_waypoint: false,
            start: None,
        };
        let aside = Position {
            y: START.y + 3.0,
            ..START
        };
        let nothing = None;
        let another_goal = Some(motion(MotionKind::To(aside)));
        for (name, wants_then) in [("no move", nothing), ("another goal", another_goal)] {
            let mut mind =
                TreeMind::new(&ai, 0, START, yaw_toward(START, goal), 1, None).expect("a tree");
            mind.state.path = find_path(&LANE, START, goal, None, MOB_BODY.radius_m, false);
            mind.state.motion = Some(motion(MotionKind::To(goal)));
            let mut at = START;
            let mut went_in_at = None;
            for now_ms in (0..UNTIL_MS).step_by(STEP_MS as usize) {
                let around = Surroundings {
                    now_ms,
                    seen: &[],
                    ground: &LANE,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: None,
                    paths: None,
                };
                let before = at;
                #[allow(clippy::cast_precision_loss, reason = "a step of a tick")]
                let dt_s = STEP_MS as f32 / MS_PER_S;
                mind.state
                    .move_and_turn(&ai, &mut mind.brain, &mut at, None, &around, dt_s);
                let is_closed = LANE.closed_by_walk_map(at);
                if went_in_at.is_some() {
                    assert!(at.x > before.x, "{name}: it goes on, {before:?} {at:?}");
                    if !is_closed {
                        break;
                    }
                } else if is_closed {
                    went_in_at = Some(at);
                    mind.state.path = None;
                    mind.state.motion = wants_then;
                }
            }
            let went_in_at = went_in_at.expect("it walks into a strip");
            assert!(at.x > went_in_at.x, "{name}: beyond the strip, {at:?}");
            assert!(!LANE.closed_by_walk_map(at), "{name}: open there, {at:?}");
        }
    }

    /// The body of a player holds a mob in a closed strip: its run arrives there, a strafe takes
    /// it no further into the closed cells, and it walks out when the body is gone.
    #[test]
    fn a_mob_held_in_a_closed_strip_stays_in_its_lane_and_walks_out() {
        const STEP_MS: u64 = 33;
        const UNTIL_MS: u64 = 1_000;
        const LANE: Strips = Strips {
            wall: false,
            lane_half_m: 0.05,
        };
        /// The body of the player lets the mob come this far, into the second strip.
        const BEFORE_A_PLAYER_M: f32 = 0.5;
        const RUN: Steering = Steering {
            max_speed_mps: 5.0,
            min_speed_mps: 2.0,
            acceleration_mps2: 10.0,
            deceleration_mps2: 10.0,
            turn_rate_deg_s: 720.0,
            arrival_m: 0.1,
        };
        let ai = test_ai(&[]);
        let player = east(TEST_STOP_M + BEFORE_A_PLAYER_M);
        let seen = [Seen {
            entity: 7,
            position: player,
            facing: None,
        }];
        let motion = |kind| Motion {
            slot: 1,
            kind,
            steering: RUN,
            to_waypoint: false,
            start: None,
        };
        let mut mind =
            TreeMind::new(&ai, 0, START, yaw_toward(START, player), 1, None).expect("a tree");
        mind.state.path = find_path(&LANE, START, east(3.0), None, MOB_BODY.radius_m, false);
        mind.state.motion = Some(motion(MotionKind::Follow {
            goal: Some((east(3.0), player)),
            repath_m: 100.0,
            around: None,
        }));
        let mut at = START;
        let mut now_ms = 0;
        let mut walk = |mind: &mut TreeMind, seen: &[Seen], ends: bool| {
            let until_ms = now_ms + UNTIL_MS;
            while now_ms < until_ms && !(ends && mind.state.motion.is_none()) {
                now_ms += STEP_MS;
                let around = Surroundings {
                    now_ms,
                    seen,
                    ground: &LANE,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: None,
                    paths: None,
                };
                let target_at = seen.first().map(|player| player.position);
                #[allow(clippy::cast_precision_loss, reason = "a step of a tick")]
                let dt_s = STEP_MS as f32 / MS_PER_S;
                let before = at;
                mind.state
                    .move_and_turn(&ai, &mut mind.brain, &mut at, target_at, &around, dt_s);
                assert!(
                    before.horizontal_distance(at) <= RUN.max_speed_mps * dt_s + 1e-3,
                    "no faster than its run: {before:?} {at:?}"
                );
                assert!(
                    (at.y - START.y).abs() <= LANE.lane_half_m,
                    "in its lane at {now_ms} ms: {at:?}"
                );
            }
            at
        };
        let arrived = walk(&mut mind, &seen, true);
        assert!(mind.state.motion.is_none(), "its run arrives");
        assert!(LANE.closed_by_walk_map(arrived), "in a strip: {arrived:?}");
        for left in [true, false] {
            mind.state.motion = Some(motion(MotionKind::Strafe {
                ideal_m: (0.0, 10.0),
                left,
                until_ms: u64::MAX,
                facing: StrafeFacing::TurnRate,
            }));
            let strafed = walk(&mut mind, &seen, false);
            assert!(strafed.x <= arrived.x, "not into the player: {strafed:?}");
        }
        mind.state.motion = None;
        let out = walk(&mut mind, &[], false);
        assert!(!LANE.closed_by_walk_map(out), "it walks out: {out:?}");
    }

    /// A mob that comes to the last place of its way, its goal, arrives in that step.
    #[test]
    fn a_mob_on_the_last_place_of_its_way_has_arrived() {
        const ARRIVAL_M: f32 = 0.1;
        const BEFORE_M: f32 = 0.4;
        const DT_S: f32 = 0.363;
        let steering = Steering {
            max_speed_mps: 2.0,
            min_speed_mps: 2.0,
            acceleration_mps2: 10.0,
            deceleration_mps2: 10.0,
            turn_rate_deg_s: 720.0,
            arrival_m: ARRIVAL_M,
        };
        let goal = east(3.0);
        let arrives = |complete, goal_now| {
            let mut mover = Mover {
                position: east(3.0 - BEFORE_M),
                yaw: 0.0,
                speed_mps: 2.0,
            };
            let mut path = Some(PathPlan {
                points: vec![goal],
                complete,
                ..PathPlan::standing(START, goal)
            });
            steer_along(&mut path, false, &mut mover, goal_now, &steering, DT_S)
        };
        assert!(arrives(true, goal), "at its goal");
        assert!(!arrives(false, goal), "a partial way ends by its own rule");
        assert!(!arrives(true, east(4.0)), "the goal went on");
    }

    /// The mob walks on its kept look up to the gate at most, and stops at once when it hears of
    /// the gate ([`PathPlan::look_again`]).
    #[test]
    fn a_gate_that_closes_on_its_leg_stops_a_mob() {
        const STEP_M: f32 = 0.07;
        const STEPS: u8 = 60;
        const CLOSES_AT_M: f32 = 0.21;
        let lane = |wall| Strips {
            wall,
            lane_half_m: 0.05,
        };
        let (open, closed) = (lane(false), lane(true));
        let goal = east(3.0);
        let walk = |closes: bool, hears: bool| {
            let mut way = PathPlan::standing(START, goal);
            way.points = vec![goal];
            let (mut at, mut is_closed) = (START, false);
            for _ in 0..STEPS {
                if closes && !is_closed && at.x - START.x >= CLOSES_AT_M {
                    is_closed = true;
                    if hears {
                        way.look_again();
                    }
                }
                let ground = if is_closed { &closed } else { &open };
                let to = Position {
                    x: (at.x + STEP_M).min(goal.x),
                    ..at
                };
                let mut leg = way.leg(at).expect("a leg");
                let moved = floor_move(ground, at, to, Some(&mut leg), None);
                at = moved.map_or(at, |step| step.end);
                way.keep_look(leg, at);
            }
            at.x - START.x
        };
        assert!(walk(false, false) > Strips::CLOSED_M[1].1, "no gate");
        assert!(walk(true, false) < Strips::WALL_M, "not through the gate");
        assert!(walk(true, true) < Strips::CLOSED_M[1].0, "it stops at once");
    }

    /// The first answer of `pool`, waited for up to a few seconds.
    fn first_answer(pool: &PathPool) -> PathAnswer {
        const WAIT: std::time::Duration = std::time::Duration::from_secs(10);
        const POLL: std::time::Duration = std::time::Duration::from_millis(1);
        let until = std::time::Instant::now() + WAIT;
        loop {
            if let Some(answer) = pool.answers().pop() {
                return answer;
            }
            assert!(std::time::Instant::now() < until, "no answer");
            std::thread::sleep(POLL);
        }
    }

    #[test]
    fn a_mob_stands_while_its_way_is_searched_off_the_tick_and_then_walks_it() {
        use super::test_support::TEST_REACH_M;
        const STEP_MS: usize = 33;
        const UNTIL_MS: u64 = 30_000;
        let ai = test_ai(&[]);
        let player = east(14.0);
        let seen = [Seen {
            entity: 7,
            position: player,
            facing: None,
        }];
        let pool = PathPool::new(std::sync::Arc::new(TwoWalls), 1, PATH_ASK_LIFE).expect("a pool");
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &seen,
            ground: &TwoWalls,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: Some(&pool),
        };
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let mut nearest = f32::MAX;
        let mut asks = 0;
        for now_ms in (0..UNTIL_MS).step_by(STEP_MS) {
            let before = at;
            let pending = mind.state.pending_path;
            mind.step(&ai, &mut at, &around(now_ms));
            assert!(!TwoWalls.no_stand(at), "never in a wall: {at:?}");
            nearest = nearest.min(at.horizontal_distance(player));
            let asked = mind.state.pending_path.filter(|ask| Some(*ask) != pending);
            if let Some(ask) = asked {
                asks += 1;
                if ask.purpose == PathPurpose::Way {
                    assert_eq!(at, before, "it stands while it waits");
                }
                // The answer comes in before the next tick.
                mind.path_answered(&ai, &TwoWalls, first_answer(&pool));
                assert_eq!(mind.state.pending_path, None, "the answer is taken");
            }
        }
        assert!(asks > 0, "the searches ran off the tick");
        assert!(nearest <= TEST_REACH_M, "it got to its target: {nearest}");
    }

    /// A wall all around the mob: no way leads to a goal outside.
    struct Walled;

    impl Ground for Walled {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(START.z)
        }

        fn no_stand(&self, feet: Position) -> bool {
            const WALL_M: f32 = 3.0;
            (feet.x - START.x).abs().max((feet.y - START.y).abs()) >= WALL_M
        }
    }

    /// One search a second would be 60 in the minute of [`walled_searches`]; with the doubled
    /// waits (1, 2, 4, then 8 s) about 9.
    const MOST_WALLED_SEARCHES: u32 = 12;

    /// A minute of a mob behind [`Walled`] that wants to its target outside: how many way
    /// searches it asked a pool whose asks live `life`, and its searches in a row with no way
    /// at the end.
    fn walled_searches(life: std::time::Duration) -> (u32, u32) {
        const STEP_MS: usize = 33;
        const UNTIL_MS: u64 = 60_000;
        let ai = test_ai(&[]);
        let seen = [Seen {
            entity: 7,
            position: east(14.0),
            facing: None,
        }];
        let pool = PathPool::new(std::sync::Arc::new(Walled), 1, life).expect("a pool");
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &seen,
            ground: &Walled,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: Some(&pool),
        };
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let mut asks = 0;
        for now_ms in (0..UNTIL_MS).step_by(STEP_MS) {
            let pending = mind.state.pending_path;
            mind.step(&ai, &mut at, &around(now_ms));
            if mind
                .state
                .pending_path
                .is_some_and(|ask| Some(ask) != pending)
            {
                asks += 1;
                if !life.is_zero() {
                    mind.path_answered(&ai, &Walled, first_answer(&pool));
                }
            }
        }
        (asks, mind.state.path_misses)
    }

    /// Game VM 2026-11-28: mobs that found no way asked once a second for hours.
    #[test]
    fn way_searches_that_find_no_way_come_less_and_less_often() {
        let (asks, misses) = walled_searches(PATH_ASK_LIFE);
        assert!(asks > 0, "it searched");
        assert!(asks <= MOST_WALLED_SEARCHES, "{asks} searches in a minute");
        assert!(misses >= PATH_BACKOFF_DOUBLINGS);
    }

    /// Game VM 2026-11-28: a full pool dropped 98 of 100 asks as too old, the mobs got no
    /// answer and each asked again every second.
    #[test]
    fn way_searches_that_get_no_answer_come_less_and_less_often() {
        let (asks, misses) = walled_searches(std::time::Duration::ZERO);
        assert!(asks > 0, "it searched");
        assert!(asks <= MOST_WALLED_SEARCHES, "{asks} searches in a minute");
        assert!(misses >= PATH_BACKOFF_DOUBLINGS);
    }

    /// Ground on two floors: a floor at [`GROUND_Z`] and one [`Self::UPPER_M`] over it, and on
    /// both a wall along the way east, north of [`START`].
    struct TwoFloors;

    impl TwoFloors {
        const UPPER_M: f32 = 6.0;
        /// The south and north side of the wall and its east end, from [`START`], m.
        const WALL_M: (f32, f32) = (1.0, 2.0);
        const WALL_END_M: f32 = 8.0;

        /// A place `x` east and `y` north of [`START`] on the lower floor.
        fn lower(x: f32, y: f32) -> Position {
            Position {
                x: START.x + x,
                y: START.y + y,
                z: GROUND_Z,
            }
        }

        /// The place over [`Self::lower`] on the upper floor.
        fn upper(x: f32, y: f32) -> Position {
            Position {
                z: GROUND_Z + Self::UPPER_M,
                ..Self::lower(x, y)
            }
        }
    }

    impl Ground for TwoFloors {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn floor_at(&self, _: f32, _: f32, z: f32) -> Option<f32> {
            let upper = GROUND_Z + Self::UPPER_M;
            Some(if z >= upper { upper } else { GROUND_Z })
        }

        fn no_stand(&self, feet: Position) -> bool {
            let (south, north) = Self::WALL_M;
            feet.x - START.x <= Self::WALL_END_M && (south..=north).contains(&(feet.y - START.y))
        }
    }

    /// A mob in its reset with `trail`, whose search without the walk map found no way home, and
    /// the places of its way back from `at`.
    fn way_back(ai: &MobAi, trail: &[Position], at: Position) -> (TreeMind, Vec<Position>) {
        let mut mind = TreeMind::new(ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.statuses.push(ai.names.reset.expect("a reset"));
        mind.state.off_map = true;
        mind.state.trail = trail.to_vec();
        assert!(mind.state.way_found(ai, &TwoFloors, at, START, None));
        let way = mind.state.path.take().expect("the trail back");
        assert_eq!(way.points.last(), Some(&START), "and home");
        (mind, way.points)
    }

    /// The home in a rock: the trail back ends beside it, and a second walk of the trail would
    /// take the mob out to its fight again.
    #[test]
    fn a_walk_home_takes_its_trail_once_and_goes_on_where_it_was_stopped() {
        let ai = test_ai(&[]);
        let place = |x: f32| TwoFloors::lower(x, 0.0);
        let trail = [place(4.0), place(8.0), place(12.0)];
        let (mut mind, way) = way_back(&ai, &trail, place(9.0));
        assert_eq!(way, [place(8.0), place(4.0), START]);
        // It passes one place, a body stops it, and it takes the rest.
        mind.state.keep_trail(&ai, place(8.0));
        assert!(
            mind.state
                .way_found(&ai, &TwoFloors, place(7.0), START, None)
        );
        let rest = mind.state.path.take().expect("the rest");
        assert_eq!(rest.points, [place(4.0), START]);
        mind.state.keep_trail(&ai, place(4.0));
        assert!(
            !mind
                .state
                .way_found(&ai, &TwoFloors, place(3.0), START, None),
            "the trail is walked"
        );
        assert_eq!(mind.state.path, None);
    }

    #[test]
    fn a_trail_with_a_loop_beside_a_wall_starts_on_the_mob_s_side_of_it() {
        let ai = test_ai(&[]);
        let trail = [
            TwoFloors::lower(2.0, 0.0),
            TwoFloors::lower(4.0, 0.0),
            TwoFloors::lower(8.5, 0.0),
            TwoFloors::lower(8.5, 3.0),
            TwoFloors::lower(6.0, 3.0),
        ];
        // The two places behind the wall are nearer than the last place.
        let (_, way) = way_back(&ai, &trail, TwoFloors::lower(3.0, 2.5));
        assert_eq!(way[0], trail[4]);
        assert_eq!(way.len(), trail.len() + 1);
    }

    #[test]
    fn a_trail_that_crosses_under_itself_starts_on_the_mob_s_floor() {
        let ai = test_ai(&[]);
        let trail = [
            TwoFloors::lower(2.0, 0.0),
            TwoFloors::lower(12.0, 0.0),
            TwoFloors::upper(8.0, 0.0),
            TwoFloors::upper(4.0, 0.0),
        ];
        // The first place is under the mob.
        let (mut mind, way) = way_back(&ai, &trail, TwoFloors::upper(2.0, 0.0));
        assert_eq!(way, [trail[3], trail[2], trail[1], trail[0], START]);
        mind.state.keep_trail(&ai, TwoFloors::upper(2.0, 0.0));
        assert_eq!(mind.state.trail, trail, "it does not stand at that place");
    }

    /// A chase that found no way leaves long waits between its searches: they do not hold the
    /// search of the way home, and the walk home does not end without it.
    #[test]
    fn a_mob_with_misses_from_a_chase_goes_around_an_obstacle_and_gets_home() {
        const STEP_MS: u64 = 33;
        const UNTIL_MS: u64 = 60_000;
        const SLOT: Slot = 1;
        let ai = test_ai(&[]);
        let home = east(14.0);
        let mut mind = TreeMind::new(&ai, 0, home, 0.0, 1, None).expect("a tree");
        mind.state.statuses.push(ai.names.reset.expect("a reset"));
        mind.state.path_misses = PATH_BACKOFF_DOUBLINGS;
        mind.state.missed_goal = Some(east(-30.0));
        mind.state.next_path_ms = UNTIL_MS;
        mind.state.motion = Some(Motion {
            slot: SLOT,
            kind: MotionKind::To(home),
            steering: Steering {
                max_speed_mps: 7.0,
                min_speed_mps: 2.0,
                acceleration_mps2: 30.0,
                deceleration_mps2: 30.0,
                turn_rate_deg_s: 720.0,
                arrival_m: 0.5,
            },
            to_waypoint: false,
            start: None,
        });
        let mut at = START;
        for now_ms in (0..UNTIL_MS).step_by(STEP_MS as usize) {
            let around = Surroundings {
                now_ms,
                seen: &[],
                ground: &TwoWalls,
                health_share: 1.0,
                entity: 1,
                mobs: &[],
                held: None,
                paths: None,
            };
            #[allow(clippy::cast_precision_loss, reason = "a step of a tick")]
            let dt_s = STEP_MS as f32 / MS_PER_S;
            mind.state
                .move_and_turn(&ai, &mut mind.brain, &mut at, None, &around, dt_s);
            if mind.state.motion.is_none() {
                break;
            }
        }
        assert!(at.horizontal_distance(home) <= 1.0, "home: {at:?}");
    }

    /// A body holds the mob on a way that ends beside its home in a rock: the walk home does not
    /// end there, and goes on to the rock when the body is gone.
    #[test]
    fn a_mob_held_on_a_way_that_ends_beside_its_home_goes_on_when_it_is_free() {
        const STEP_MS: u64 = 33;
        /// How long the body holds it, from the first step of that way on.
        const HELD_MS: u64 = 3_000;
        const UNTIL_MS: u64 = 30_000;
        const SLOT: Slot = 1;
        let ai = test_ai(&[]);
        let home = PointRock::BehindWall.point();
        let mut mind = TreeMind::new(&ai, 0, home, 0.0, 1, None).expect("a tree");
        mind.state.statuses.push(ai.names.reset.expect("a reset"));
        mind.state.motion = Some(Motion {
            slot: SLOT,
            kind: MotionKind::To(home),
            steering: Steering {
                max_speed_mps: 2.0,
                min_speed_mps: 2.0,
                acceleration_mps2: 30.0,
                deceleration_mps2: 30.0,
                turn_rate_deg_s: 720.0,
                arrival_m: 0.1,
            },
            to_waypoint: false,
            start: None,
        });
        let mut at = START;
        let mut held_from_ms = None;
        for now_ms in (0..UNTIL_MS).step_by(STEP_MS as usize) {
            let around = Surroundings {
                now_ms,
                seen: &[],
                ground: &PointRock::BehindWall,
                health_share: 1.0,
                entity: 1,
                mobs: &[],
                held: None,
                paths: None,
            };
            let held_at = at;
            #[allow(clippy::cast_precision_loss, reason = "a step of a tick")]
            let dt_s = STEP_MS as f32 / MS_PER_S;
            mind.state
                .move_and_turn(&ai, &mut mind.brain, &mut at, None, &around, dt_s);
            let way = mind.state.path.as_ref();
            if mind.state.no_way_to == Some(home) && way.is_some_and(|way| !way.walked()) {
                held_from_ms.get_or_insert(now_ms);
            }
            if held_from_ms.is_some_and(|from_ms| now_ms < from_ms + HELD_MS) {
                at = held_at;
                assert!(mind.state.path.is_some(), "it has a way at {now_ms} ms");
                assert!(mind.state.motion.is_some(), "it ended at {now_ms} ms");
            }
            if mind.state.motion.is_none() {
                break;
            }
        }
        assert!(held_from_ms.is_some(), "its way ends short");
        assert!(mind.state.motion.is_none(), "it stands at the way's end");
        assert!(
            at.horizontal_distance(home) <= PointRock::HALF_M + GOAL_REACH_M,
            "beside the rock: {at:?}"
        );
    }

    /// A move whose last search got no answer, or that asked none, does not end for want of a
    /// way.
    #[test]
    fn a_stalled_move_to_a_place_goes_on_until_a_search_to_it_found_no_way() {
        let ai = test_ai(&[]);
        let goal = east(14.0);
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &[],
            ground: &Walled,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.path_misses = 1;
        mind.state.missed_goal = Some(goal);
        mind.state.next_path_ms = 2 * STALL_MS;
        let mut stalled = |now_ms| {
            mind.state
                .stalled(&ai, &around(now_ms), START, Some(goal), true)
        };
        assert!(!stalled(0));
        assert!(!stalled(STALL_MS), "it waits for its search");
        // Its searches end with a way to the wall at most; it never walks it, so the move ends
        // after the longest wait.
        let ended = (2..20).any(|stalls| stalled(stalls * STALL_MS));
        assert!(ended, "its search found no way");
    }

    #[test]
    fn a_stalled_move_searches_again_and_fails_where_no_way_leads_on() {
        let ai = test_ai(&[]);
        let goal = east(14.0);
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &[],
            ground: &TwoWalls,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let partial = PathPlan {
            goal,
            from: START,
            points: Vec::new(),
            next: 0,
            complete: false,
            held_by_radius: false,
            off_map: false,
            narrow: false,
            leg_look: None,
        };
        // A move to a place at the end of a way that does not reach it: it fails.
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.path = Some(partial.clone());
        assert!(!mind.state.stalled(&ai, &around(0), START, Some(goal), true));
        assert!(
            !mind
                .state
                .stalled(&ai, &around(STALL_MS - 1), START, Some(goal), true),
            "not yet"
        );
        assert!(
            mind.state
                .stalled(&ai, &around(STALL_MS), START, Some(goal), true)
        );
        assert_eq!(mind.state.path, None);
        // A chase in the same place searches a new way and goes on.
        let mut chase = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        chase.state.path = Some(partial);
        assert!(
            !chase
                .state
                .stalled(&ai, &around(0), START, Some(goal), false)
        );
        assert!(
            !chase
                .state
                .stalled(&ai, &around(STALL_MS), START, Some(goal), false)
        );
        assert!(
            chase.state.path.is_some_and(|plan| plan.complete),
            "a new way around the walls"
        );
        // A chase that no way leads on fails, so that its tree picks again.
        let mut closed = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let closed_in = |now_ms| Surroundings {
            ground: &Walled,
            ..around(now_ms)
        };
        assert!(
            !closed
                .state
                .stalled(&ai, &closed_in(0), START, Some(goal), false)
        );
        assert!(
            closed
                .state
                .stalled(&ai, &closed_in(STALL_MS), START, Some(goal), false)
        );
        // A mob that moves on has not stalled.
        let mut moving = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        assert!(
            !moving
                .state
                .stalled(&ai, &around(0), START, Some(goal), true)
        );
        let on = east(STALL_REACH_M);
        assert!(
            !moving
                .state
                .stalled(&ai, &around(STALL_MS), on, Some(goal), true)
        );
        assert_eq!(moving.state.stall, Some((on, STALL_MS)));
    }

    /// Flat ground with a rock that holds a point east of [`START`]: no way reaches the point.
    #[derive(Clone, Copy)]
    enum PointRock {
        /// The rock around [`PointRock::AT_M`], a wall across the way before it: a way leads
        /// around the wall.
        BehindWall,
        /// The rock around [`PointRock::AT_M`], at the end of a lane too narrow for a step aside.
        AtALaneEnd,
        /// A rock whose face is [`PointRock::SHALLOW_FACE_M`] east of [`START`], with the point
        /// just behind the face, at [`PointRock::SHALLOW_M`].
        Shallow,
    }

    impl PointRock {
        /// The middle of the rock east of [`START`] and its half side, m.
        const AT_M: f32 = 10.0;
        const HALF_M: f32 = 1.5;
        /// The wall across the way, its west and east sides east of [`START`] and its half
        /// length, m.
        const WALL_M: (f32, f32) = (3.0, 4.0);
        const WALL_HALF_M: f32 = 5.0;
        /// Half the lane's width, m: less than a step aside of the test's walk.
        const LANE_HALF_M: f32 = 0.01;
        /// The face of the shallow rock and its point east of [`START`], m: the point is nearer
        /// than one step of the test's walk.
        const SHALLOW_FACE_M: f32 = 0.2;
        const SHALLOW_M: f32 = 0.4;

        fn point(self) -> Position {
            match self {
                Self::BehindWall | Self::AtALaneEnd => east(Self::AT_M),
                Self::Shallow => east(Self::SHALLOW_M),
            }
        }
    }

    impl Ground for PointRock {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn no_stand(&self, feet: Position) -> bool {
            let (x, y) = (feet.x - START.x, feet.y - START.y);
            let rock = (x - Self::AT_M).abs().max(y.abs()) <= Self::HALF_M;
            match self {
                Self::BehindWall => {
                    let (west, east) = Self::WALL_M;
                    rock || ((west..=east).contains(&x) && y.abs() <= Self::WALL_HALF_M)
                }
                Self::AtALaneEnd => rock || y.abs() > Self::LANE_HALF_M,
                Self::Shallow => x >= Self::SHALLOW_FACE_M && y.abs() <= Self::HALF_M,
            }
        }
    }

    #[test]
    fn a_move_to_its_route_point_arrives_at_once_at_the_reachable_place_nearest_it() {
        /// A step of a tick, and a step of a mob that moves on its moving think (seven ticks),
        /// ms.
        const TICK_STEP_MS: u64 = 33;
        const THINK_STEP_MS: u64 = 231;
        const UNTIL_MS: u64 = 30_000;
        const SLOT: Slot = 1;
        /// A walk at the Patrol sub-tree's `PatrolMove` MinSpeed 2, TurnRate 720 and
        /// ArrivalThreshold 0.1 (node 1173); its acceleration is the test's own.
        const PATROL_WALK: Steering = Steering {
            max_speed_mps: 2.0,
            min_speed_mps: 2.0,
            acceleration_mps2: 10.0,
            deceleration_mps2: 10.0,
            turn_rate_deg_s: 720.0,
            arrival_m: 0.1,
        };
        let ai = test_ai(&[]);
        // A move to the point of `ground` in steps of `step_ms` until its motion ends: the mind,
        // where it stands, when it last moved and when its motion ended.
        let walk = |ground: PointRock, to_waypoint: bool, step_ms: u64| {
            let point = ground.point();
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.state.route = Some(RouteWalk {
                route: Arc::new(Route {
                    points: vec![point, START],
                    waits_ms: Vec::new(),
                    mode: RouteMode::Loop,
                    tasks: Vec::new(),
                }),
                next: 0,
                backwards: false,
                task_s: 0.0,
                reached: None,
            });
            mind.state.motion = Some(Motion {
                slot: SLOT,
                kind: MotionKind::To(point),
                steering: PATROL_WALK,
                to_waypoint,
                start: None,
            });
            let mut at = START;
            let mut moved_ms = 0;
            let mut ended_ms = None;
            for now_ms in (0..UNTIL_MS).step_by(step_ms as usize) {
                let before = at;
                let around = Surroundings {
                    now_ms,
                    seen: &[],
                    ground: &ground,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: None,
                    paths: None,
                };
                #[allow(clippy::cast_precision_loss, reason = "a step of a few ticks")]
                let dt_s = step_ms as f32 / MS_PER_S;
                mind.state
                    .move_and_turn(&ai, &mut mind.brain, &mut at, None, &around, dt_s);
                assert!(!ground.no_stand(at), "never in a solid: {at:?}");
                if at != before {
                    moved_ms = now_ms;
                }
                if mind.state.motion.is_none() {
                    ended_ms = Some(now_ms);
                    break;
                }
            }
            (mind, at, moved_ms, ended_ms.expect("the motion ends"))
        };
        let reached = |mind: TreeMind| mind.state.route.and_then(|route| route.reached);
        // Around the wall to the end of the way to the place nearest the point: it arrives with
        // its last step, and its tree takes that place for the point until it goes on.
        let (mut patrol, at, moved_ms, ended_ms) = walk(PointRock::BehindWall, true, TICK_STEP_MS);
        let point = PointRock::BehindWall.point();
        assert!(
            at.x > START.x + PointRock::WALL_M.1,
            "it went around the wall: {at:?}"
        );
        assert!(
            at.horizontal_distance(point) <= PointRock::HALF_M + GOAL_REACH_M,
            "at the rock: {at:?}"
        );
        assert!(
            ended_ms - moved_ms <= TICK_STEP_MS,
            "it arrives with its last step, not after a stall: moved {moved_ms}, ended {ended_ms}"
        );
        let route = patrol.state.route.as_mut().expect("a route");
        assert_eq!(route.reached, Some(at));
        assert_eq!(route.waypoint_pos(), Some(at), "its tree takes that place");
        route.advance(&mut Rng48::new(0));
        assert_eq!(route.reached, None);
        assert_eq!(route.waypoint_pos(), Some(START), "on to the next point");
        // At the lane's end no step leads on and its search finds no step nearer the point: it
        // arrives in that step.
        let (patrol, end, moved_ms, ended_ms) = walk(PointRock::AtALaneEnd, true, TICK_STEP_MS);
        assert!(
            end.horizontal_distance(point) <= PointRock::HALF_M + GOAL_REACH_M,
            "at the rock: {end:?}"
        );
        assert!(
            ended_ms - moved_ms <= TICK_STEP_MS,
            "it arrives at the lane's end: moved {moved_ms}, ended {ended_ms}"
        );
        assert_eq!(reached(patrol), Some(end));
        // A step to the shallow point turns aside along the face: its steering arrived, it did
        // not. Its search finds no step nearer, and it arrives where the step took it.
        let shallow = PointRock::Shallow.point();
        let (patrol, aside, _, ended_ms) = walk(PointRock::Shallow, true, THINK_STEP_MS);
        assert_eq!(ended_ms, 0, "in its first step");
        assert!(
            aside.horizontal_distance(shallow) > PATROL_WALK.arrival_m,
            "not at the point: {aside:?}"
        );
        assert_eq!(reached(patrol), Some(aside));
        // Any other move stands at the end of the way around the wall and fails after its
        // stall. Its stall clock starts where it comes within `STALL_REACH_M` of its end, at the
        // walk's speed before its last step. No other move arrives short of the point.
        let (other, other_at, moved_ms, ended_ms) =
            walk(PointRock::BehindWall, false, TICK_STEP_MS);
        assert!(other_at.horizontal_distance(at) <= GOAL_REACH_M);
        let stall_start_ms = (STALL_REACH_M / PATROL_WALK.min_speed_mps * MS_PER_S) as u64;
        assert!(
            ended_ms - moved_ms + stall_start_ms >= STALL_MS,
            "it stood its stall: moved {moved_ms}, ended {ended_ms}"
        );
        assert_eq!(reached(other), None);
        assert_eq!(
            reached(walk(PointRock::AtALaneEnd, false, TICK_STEP_MS).0),
            None
        );
        assert_eq!(
            reached(walk(PointRock::Shallow, false, THINK_STEP_MS).0),
            None
        );
    }

    /// Retail: spring stags (10 m, a sprint 20 m) woke at 14 to 18 m, no step at 6 m for the
    /// plain mobs (3 m, a sprint 4 m).
    #[test]
    fn a_mob_hears_a_moving_player_within_the_radius_of_its_noise() {
        const RUNNER: u64 = 7;
        const STAG: Hearing = Hearing {
            moving_m: 10.0,
            sprinting_m: 20.0,
        };
        const PLAIN: Hearing = Hearing {
            moving_m: 3.0,
            sprinting_m: 4.0,
        };
        const DEAF: Hearing = Hearing {
            moving_m: 0.0,
            sprinting_m: 0.0,
        };
        const RUN_MPS: f32 = 4.0;
        let ai = test_ai(&[]);
        // whether a player who comes at `speed_mps` to `to_m` from the mob is heard there
        let heard = |hearing: Hearing, to_m: f32, speed_mps: f32| {
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            let at = |metres: f32| {
                [Seen {
                    entity: RUNNER,
                    position: east(metres),
                    facing: None,
                }]
            };
            let step_m = speed_mps * HEARING_SAMPLE_MS as f32 / MS_PER_S;
            // from beside the mob outwards, so that both places are near
            let first = mind.state.hears(hearing, START, &at(to_m - step_m), 0);
            assert!(first.is_empty(), "the first look only places the player");
            !mind
                .state
                .hears(hearing, START, &at(to_m), HEARING_SAMPLE_MS)
                .is_empty()
        };
        assert!(heard(STAG, 9.0, RUN_MPS));
        assert!(!heard(STAG, 9.0, 0.0), "it stands");
        assert!(!heard(STAG, 15.0, RUN_MPS));
        assert!(heard(STAG, 15.0, SPRINT_SPEED_MPS), "a sprint");
        assert!(!heard(PLAIN, 5.5, RUN_MPS));
        assert!(!heard(DEAF, 3.0, RUN_MPS));
    }

    /// Game data: `AITargetingData` row `Solo` takes 9.5 m off the sight and 100 m off the
    /// hearing for a stealthed player.
    #[test]
    fn a_stealthed_player_is_noticed_only_close_by() {
        use super::test_support::TEST_SIGHT_M;
        const HIDER: u64 = 7;
        const SOLO: StealthSenses = StealthSenses {
            sight_m: -9.5,
            hearing_m: -100.0,
        };
        let ai = test_ai(&[]);
        let ground = FlatGround(GROUND_Z);
        // the target of a mob that first sees the player `metres` away
        let target = |metres: f32, senses: Option<StealthSenses>, stealthed: Vec<u64>| {
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.set_stealth_senses(senses);
            mind.set_stealthed(stealthed);
            let seen = [Seen {
                entity: HIDER,
                position: east(metres),
                facing: None,
            }];
            let mut at = START;
            mind.step(&ai, &mut at, &alone_with(0, &seen, &ground));
            mind.target()
        };
        let far_m = TEST_SIGHT_M - 1.0;
        let near_m = TEST_SIGHT_M + SOLO.sight_m - 1.0;
        assert_eq!(target(far_m, Some(SOLO), Vec::new()), Some(HIDER));
        assert_eq!(target(far_m, Some(SOLO), vec![HIDER]), None, "hidden");
        assert_eq!(target(near_m, Some(SOLO), vec![HIDER]), Some(HIDER));
        assert_eq!(
            target(far_m, None, vec![HIDER]),
            Some(HIDER),
            "a creature type without a row"
        );
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.set_stealth_senses(Some(SOLO));
        mind.set_stealthed(vec![HIDER]);
        let narrow_m = SOLO.sight_m.abs() + 1.0;
        let (any_bearing_m, cone_m) = mind.state.sight_of(HIDER, narrow_m);
        assert_eq!((any_bearing_m, cone_m), (1.0, 1.0), "also right beside it");
        let hearing = Hearing {
            moving_m: 10.0,
            sprinting_m: 20.0,
        };
        let step = |metres: f32| {
            [Seen {
                entity: HIDER,
                position: east(metres),
                facing: None,
            }]
        };
        mind.state.hears(hearing, START, &step(2.0), 0);
        assert!(
            mind.state
                .hears(hearing, START, &step(4.0), HEARING_SAMPLE_MS)
                .is_empty(),
            "its steps make no noise"
        );
    }

    #[test]
    fn an_answer_to_an_ask_the_mob_gave_up_is_dropped() {
        const ASK: u64 = 4;
        let ai = test_ai(&[]);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let pending = PendingPath {
            id: ASK,
            asked_ms: 0,
            purpose: PathPurpose::Way,
            from: START,
            to: east(14.0),
        };
        mind.state.pending_path = Some(pending);
        let plan = find_path(&TwoWalls, START, east(14.0), None, MOB_BODY.radius_m, false);
        assert!(plan.is_some(), "a way");
        mind.path_answered(
            &ai,
            &TwoWalls,
            PathAnswer {
                mob: 1,
                id: ASK + 1,
                plan: plan.clone(),
                end: SearchEnd::Whole,
            },
        );
        assert_eq!(mind.state.path, None, "an old answer gives no way");
        assert_eq!(mind.state.pending_path, Some(pending), "it still waits");
        mind.path_answered(
            &ai,
            &TwoWalls,
            PathAnswer {
                mob: 1,
                id: ASK,
                plan: plan.clone(),
                end: SearchEnd::Whole,
            },
        );
        assert_eq!(mind.state.path, plan, "its own answer gives its way");
    }

    #[test]
    fn a_move_into_a_rock_turns_along_it() {
        const STEP_M: f32 = 0.5;
        let before = east(1.75);
        let into = east(1.75 + STEP_M);
        let step = floor_move(&Rock, before, into, None, None).expect("a free turn");
        let moved = step.end;
        assert!(!step.straight, "turned aside");
        assert!(moved.x - START.x < 2.0, "not into the rock");
        assert!(
            (moved.horizontal_distance(before) - STEP_M).abs() < 0.01,
            "the same step length"
        );
        assert_eq!(
            floor_move(&Rock, START, east(1.0), None, None),
            Some(FloorStep {
                end: east(1.0),
                straight: true,
                beyond: None,
            }),
            "straight"
        );
    }

    #[test]
    fn a_mob_on_a_floor_does_not_walk_off_a_high_edge() {
        let on_deck = Position {
            z: GROUND_Z + DECK_HEIGHT_M,
            ..START
        };
        assert!(
            floor_line(&Deck, on_deck, east(DECK_END_M - 1.0), None).is_some(),
            "along the deck"
        );
        assert_eq!(
            floor_line(&Deck, on_deck, east(DECK_END_M + 2.0), None),
            None,
            "off its edge, 7 m above the ground"
        );
    }

    #[test]
    fn a_design_profile_becomes_overrides_of_the_slice_values() {
        const LEASH_M: f32 = 30.0;
        const WANDER_M: f32 = 4.0;
        const INTERVAL_MS: u64 = 2_500;
        const RESPAWN_MS: u64 = 9_000;
        let ai = test_ai(&[]);
        let key = |name: &str| ai.data().key(name).expect("key");
        let world = WorldFile {
            ai_profiles: BTreeMap::from([(
                "guards".to_owned(),
                AiProfile {
                    behaviour: AiBehaviour::Guard,
                    leash_radius_m: Some(LEASH_M),
                    wander_radius_m: Some(WANDER_M),
                    attack_interval_ms: Some(INTERVAL_MS),
                    respawn_ms: Some(RESPAWN_MS),
                    ..AiProfile::default()
                },
            )]),
            paths: BTreeMap::from([(
                "walk".to_owned(),
                PatrolPath {
                    points: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
                    waits_ms: vec![1_500],
                    mode: PathMode::BackAndForth,
                    tasks: Vec::new(),
                },
            )]),
            vitals_ai: vec![
                DesignSpawn {
                    profile: Some("guards".to_owned()),
                    path: None,
                },
                DesignSpawn::default(),
                DesignSpawn {
                    profile: None,
                    path: Some("walk".to_owned()),
                },
            ],
            ..WorldFile::default()
        };
        let resolved = resolve_ai(&world, &ai);
        let guard = resolved[0].as_ref().expect("a profile");
        assert!(
            guard
                .facts
                .contains(&(key(ENABLE_WANDER_KEY), Value::Bool(false)))
        );
        assert!(
            guard
                .facts
                .contains(&(key(AMBIENT_LEASH_KEY), Value::Float(LEASH_M)))
        );
        assert!(
            guard
                .facts
                .contains(&(key(COMBAT_LEASH_KEY), Value::Float(LEASH_M)))
        );
        assert!(
            guard
                .facts
                .contains(&(key(WANDER_MAX_KEY), Value::Float(WANDER_M)))
        );
        assert_eq!(guard.attack_cooldown_s, Some(2.5));
        assert_eq!(guard.respawn_ms, Some(RESPAWN_MS));
        assert_eq!(resolved[1], None, "no profile, no path");
        let route = resolved[2]
            .as_ref()
            .and_then(|spawn| spawn.route.clone())
            .expect("a patrol");
        assert_eq!(route.points.len(), 2);
        assert_eq!(route.mode, RouteMode::BackAndForth);
    }

    #[test]
    fn a_route_goes_on_as_its_mode_says() {
        let walk = |mode| RouteWalk {
            route: Arc::new(Route {
                points: vec![START, east(1.0), east(2.0)],
                waits_ms: vec![2_000],
                mode,
                tasks: Vec::new(),
            }),
            next: 0,
            backwards: false,
            task_s: 0.0,
            reached: None,
        };
        let visits = |mut walk: RouteWalk| {
            let mut picks = Rng48::new(0);
            (0..5)
                .map(|_| {
                    walk.advance(&mut picks);
                    walk.next
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(visits(walk(RouteMode::Loop)), [1, 2, 0, 1, 2]);
        assert_eq!(visits(walk(RouteMode::BackAndForth)), [1, 2, 1, 0, 1]);
        assert_eq!(visits(walk(RouteMode::Once)), [1, 2, 2, 2, 2]);
        assert!((walk(RouteMode::Loop).wait_s() - 2.0).abs() < 1e-6);
    }

    #[test]
    fn a_random_route_never_stays_at_its_point_and_reaches_every_point() {
        // The retail lynx of a five point `RANDOM` spawner walked p1 p3 p2 p0 p1 p2 p1 p2 p3 p2
        // p4 p3: never the point it was at, back to the point before at times.
        const LYNX_POINTS: u8 = 5;
        const VISITS: usize = 200;
        /// Any seed.
        const SEED: u64 = 0x5eed;
        let walk = |points: u8| RouteWalk {
            route: Arc::new(Route {
                points: (0..points).map(|point| east(f32::from(point))).collect(),
                waits_ms: Vec::new(),
                mode: RouteMode::Random,
                tasks: Vec::new(),
            }),
            next: 0,
            backwards: false,
            task_s: 0.0,
            reached: None,
        };
        let mut picks = Rng48::new(SEED);
        let mut lynx = walk(LYNX_POINTS);
        let mut visited = vec![lynx.next];
        for _ in 0..VISITS {
            let from = lynx.next;
            lynx.advance(&mut picks);
            assert_ne!(lynx.next, from, "never the point it is at: {visited:?}");
            visited.push(lynx.next);
        }
        assert!(
            (0..usize::from(LYNX_POINTS)).all(|point| visited.contains(&point)),
            "every point: {visited:?}"
        );
        assert!(
            visited.windows(3).any(|three| three[0] == three[2]),
            "back to the point before at times"
        );
        let mut alone = walk(1);
        alone.advance(&mut picks);
        assert_eq!(alone.next, 0, "one point: it stays");
        let mut pair = walk(2);
        let pair_visits: Vec<usize> = (0..4)
            .map(|_| {
                pair.advance(&mut picks);
                pair.next
            })
            .collect();
        assert_eq!(pair_visits, [1, 0, 1, 0], "two points: the other one");
    }

    #[test]
    fn a_waypoint_task_stays_its_drawn_time_or_plays_once_without_one() {
        // The retail beach patrol spawner's graze waypoint (15 to 45 s) and the graze
        // spawner's (-1: no duration).
        const GRAZE: NameId = 7;
        let task = |duration_s| RouteTask {
            task: GRAZE,
            duration_s,
            align: false,
        };
        let mut walk = RouteWalk {
            route: Arc::new(Route {
                points: vec![START, east(1.0)],
                waits_ms: vec![2_000, 2_000],
                mode: RouteMode::Loop,
                tasks: vec![Some(task([15.0, 45.0])), Some(task([-1.0, -1.0]))],
            }),
            next: 0,
            backwards: false,
            task_s: 0.0,
            reached: None,
        };
        walk.visit(0.5);
        assert!(
            (walk.wait_s() - 30.0).abs() < 1e-4,
            "the task's time, not the wait"
        );
        assert_eq!(walk.task().map(|task| task.task), Some(GRAZE));
        walk.advance(&mut Rng48::new(0));
        walk.visit(0.5);
        assert!(walk.wait_s() < 0.0, "no duration: the single task");
    }

    /// A clip of the weapon's database hangs on the hand of the body's entry that plays, and a
    /// body's clip without a shape takes the one of the weapon's clip with its row.
    #[test]
    fn a_damage_clip_swings_the_path_of_the_entry_that_plays() {
        use super::test_support::{TEST_MOB_ROW, test_shape_path};
        let mut data = test_ai_data();
        let moved = |ahead_m: f32| {
            Arc::new(ShapePath {
                poses: vec![nw_formats::rigid::Rigid::translation([0.0, ahead_m, 1.0])],
                ..(*test_shape_path()).clone()
            })
        };
        let (first, second) = (moved(1.0), moved(2.0));
        let params = vec![(data.intern(DAMAGE_ROW_PARAM), data.intern(TEST_MOB_ROW))];
        let clip = |shapes| ProcWindow {
            kind: data.name_id(DAMAGE_CLIP).expect("the clip"),
            start_s: 0.0,
            end_s: None,
            params: params.clone(),
            shapes,
        };
        let body = clip(vec![None]);
        let weapon = [clip(vec![
            Some(Arc::clone(&first)),
            Some(Arc::clone(&second)),
        ])];
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        for (entry, path) in [(0, &first), (1, &second)] {
            assert_eq!(shape_of_clip(&ai, &weapon[0], &weapon, entry), Some(path));
            assert_eq!(shape_of_clip(&ai, &body, &weapon, entry), Some(path));
        }
        assert_eq!(shape_of_clip(&ai, &body, &[], 0), None);
    }

    /// The test attack's homing clip draws the mob in to 1 m of its target before its damage
    /// window, and the mob turns to face it.
    #[test]
    fn an_attack_draws_the_mob_in_by_its_homing_before_its_hit() {
        use super::test_support::TEST_HOMING_DISTANCE_M;
        const STEP_MS: usize = 33;
        const UNTIL_MS: u64 = 5_000;
        let ai = test_ai(&[]);
        let ground = FlatGround(GROUND_Z);
        let player = east(2.8);
        let seen = [Seen {
            entity: 7,
            position: player,
            facing: None,
        }];
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &seen,
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let hit_at = (0..UNTIL_MS).step_by(STEP_MS).find_map(|now_ms| {
            let thought = mind.step(&ai, &mut at, &around(now_ms));
            (!thought.hits.is_empty()).then_some(at)
        });
        let hit_at = hit_at.expect("it attacks");
        let left = hit_at.horizontal_distance(player);
        assert!(
            (left - TEST_HOMING_DISTANCE_M).abs() < 0.1,
            "drawn in to 1 m: {left}"
        );
        let facing = yaw_gap(mind.yaw(), yaw_toward(hit_at, player));
        assert!(facing.abs() < 0.1, "faces the player: {facing}");
    }

    /// A tree's `TriggerEntity` node runs the slice components of that trigger name (any case),
    /// and a name the slice lacks runs none (oquests triggers note: the relic spear's
    /// `DeactivateVisibility`).
    #[test]
    fn a_trigger_entity_node_runs_the_slice_components_of_its_name() {
        const CHILD: u64 = 0x0000_0174_1dcf_e452;
        const COMPONENT: u64 = 0x1f2e_3d4c_5b6a_7988;
        let mut data = test_ai_data();
        let name = u32::try_from(data.names.len()).expect("name id");
        data.names.push("DeactivateVisibility".into());
        let other = name + 1;
        data.names.push("NoSuchTrigger".into());
        data.archetypes[0].triggers.push(SliceTriggerRef {
            name,
            child: CHILD,
            component: COMPONENT,
        });
        let node = u32::try_from(data.nodes.len()).expect("node id");
        for trigger in [name, other] {
            data.nodes.push(nw_ai::node::Node {
                name: 0,
                utility: 1.0,
                interruptable: true,
                kind: NodeKind::TriggerEntity { trigger },
            });
        }
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut thought = Thought::default();
        mind.apply(
            &ai,
            START,
            0,
            vec![
                Command::Action {
                    node,
                    target_index: None,
                },
                Command::Action {
                    node: node + 1,
                    target_index: None,
                },
            ],
            &mut thought,
            Others::NONE,
        );
        assert_eq!(
            thought.triggers,
            [SliceTriggerRef {
                name,
                child: CHILD,
                component: COMPONENT,
            }]
        );
    }

    /// `data` whose first creature has the triggers `names` in its slice, each with its place in
    /// `names` as its component
    fn slice_triggers_in(data: &mut AiData, names: &[&str]) -> Vec<SliceTriggerRef> {
        let triggers: Vec<SliceTriggerRef> = (0_u64..)
            .zip(names)
            .map(|(component, name)| SliceTriggerRef {
                name: name_in(data, name),
                child: 1,
                component,
            })
            .collect();
        data.archetypes[0].triggers.extend(&triggers);
        triggers
    }

    /// `trigger` in a branch that `condition` turns on
    fn in_branch(trigger: SliceTriggerRef, condition: CageCondition) -> EntityTrigger {
        EntityTrigger {
            trigger: trigger.name,
            condition,
        }
    }

    /// an action `text` that sets `marker` from `start_s` to `end_s`, with no triggers
    fn marked_action(
        data: &mut AiData,
        text: &str,
        (marker, start_s, end_s): (NameId, f32, f32),
    ) -> CageAction {
        let name = name_in(data, text);
        let kind = name_in(data, NAMED_CLIP);
        let param = name_in(data, NAMED_CLIP_NAME);
        CageAction {
            action: name,
            fragment: name,
            fragment_cases: Vec::new(),
            variants: vec![FragmentVariant {
                tags: Vec::new(),
                frag_tags: Vec::new(),
                length: FragmentLength::Seconds(3.0),
                windows: vec![ProcWindow {
                    kind,
                    start_s,
                    end_s: Some(end_s),
                    params: vec![(param, marker)],
                    shapes: Vec::new(),
                }],
                root_motion: None,
            }],
            ..data.cage_actions[0].clone()
        }
    }

    /// the first creature of `data` can play `cage`; its place in the list
    fn action_in(data: &mut AiData, cage: CageAction) -> u32 {
        let index = u32::try_from(data.cage_actions.len()).expect("action index");
        let grid = data.archetypes[0].grid.expect("a grid") as usize;
        let actions = &mut data.grids[grid].actions;
        actions.push((cage.action, index));
        actions.sort_unstable();
        data.cage_actions.push(cage);
        index
    }

    /// `Light_Fuse` of the bomber: `LightFuse` hangs on the marker of its animation alone, and
    /// retail sent its 3135. ours: a marker between two looks counts, and one of a move that was cut
    /// does not come
    #[test]
    fn a_trigger_comes_with_the_marker_of_its_move_and_not_after_a_cut() {
        const SLOT: Slot = 0;
        const MARKER_S: (f32, f32) = (0.5, 0.52);
        const BEFORE_MS: u64 = 400;
        const COMES_MS: u64 = 500;
        const AFTER_MS: u64 = 600;
        let mut data = test_ai_data();
        let triggers = slice_triggers_in(&mut data, &["Stand", "LightFuse"]);
        let marker = name_in(&mut data, "LightFuseMarker");
        let mut cage = marked_action(&mut data, "Light_Fuse", (marker, MARKER_S.0, MARKER_S.1));
        cage.triggers = vec![
            in_branch(triggers[0], CageCondition::True),
            in_branch(triggers[1], CageCondition::Marker(marker)),
        ];
        let task = cage.action;
        let action = action_in(&mut data, cage);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        for cut in [false, true] {
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.state
                .play(&ai, &[], SLOT, task, action, None, NO_FACING_RAD, 0);
            let came = |mind: &mut TreeMind, now_ms: u64| {
                let mut thought = Thought::default();
                mind.follow_triggers(&ai, now_ms, None, &mut thought);
                thought.triggers
            };
            assert_eq!(came(&mut mind, 0), [triggers[0]]);
            assert_eq!(came(&mut mind, BEFORE_MS), []);
            if cut {
                mind.state.end_attack(BEFORE_MS);
            }
            let due = mind.state.trigger_runs.iter();
            let due = due.flat_map(|run| &run.markers_ms).copied();
            let due: Vec<u64> = due.collect();
            let (starts, comes): (&[u64], &[SliceTriggerRef]) = if cut {
                (&[], &[])
            } else {
                (&[COMES_MS], &triggers[1..])
            };
            assert_eq!(due, starts);
            assert_eq!(came(&mut mind, AFTER_MS), comes);
            assert_eq!(came(&mut mind, AFTER_MS + 1), [], "one time");
        }
    }

    /// `WaterShield` of the undead officer runs beside his moves: retail sent `WaterShield1OFF` as
    /// its tag changed
    #[test]
    fn an_action_beside_the_moves_runs_its_triggers_as_a_tag_changes() {
        let mut data = test_ai_data();
        let triggers = slice_triggers_in(&mut data, &["WaterShieldOFF", "WaterShieldON"]);
        let [shield, off] = ["WaterShield", "ShieldOff"].map(|text| name_in(&mut data, text));
        let mut cage = CageAction {
            action: shield,
            fragment: shield,
            variants: Vec::new(),
            activation: Some(CageCondition::True),
            ..data.cage_actions[0].clone()
        };
        let not_off = CageCondition::Not(Box::new(CageCondition::Tag(off)));
        cage.triggers = vec![
            in_branch(triggers[0], CageCondition::Tag(off)),
            in_branch(triggers[1], not_off),
        ];
        action_in(&mut data, cage);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let looks = |mind: &mut TreeMind, now_ms: u64| {
            let mut thought = Thought::default();
            mind.run_engine_actions(&ai, START, now_ms, None);
            mind.follow_triggers(&ai, now_ms, None, &mut thought);
            thought.triggers
        };
        assert_eq!(looks(&mut mind, 0), [triggers[1]]);
        assert_eq!(looks(&mut mind, 100), []);
        mind.brain.set_tag(off, true);
        assert_eq!(looks(&mut mind, 200), [triggers[0]]);
        mind.brain.set_tag(off, false);
        assert_eq!(looks(&mut mind, 300), [triggers[1]], "it comes on again");
    }

    /// the lists of the game: `Check_Death` of a jester clone hangs on `Death` alone, other deaths
    /// on a marker of its animation, and some on a tag that the mob lacks
    #[test]
    fn a_death_runs_its_triggers_at_once_or_with_their_marker() {
        const DIES_MS: u64 = 1_000;
        const MARKER_S: (f32, f32) = (0.75, 0.9);
        let mut data = test_ai_data();
        let triggers = slice_triggers_in(&mut data, &["Check_Death", "Reunion", "Never"]);
        let [marker, lacks] = ["DeathMarker", "Lacks"].map(|text| name_in(&mut data, text));
        let grid = data.archetypes[0].grid.expect("a grid") as usize;
        let death = data.name_id(DEATH_ALIAS).expect("death");
        let mut actions = data.grids[grid].actions.iter();
        let its = actions.find(|(name, _)| *name == death);
        let index = its.expect("its action").1 as usize;
        let marked = marked_action(&mut data, "Marked", (marker, MARKER_S.0, MARKER_S.1));
        let cage = &mut data.cage_actions[index];
        cage.variants = marked.variants;
        cage.triggers = vec![
            in_branch(triggers[0], CageCondition::True),
            in_branch(triggers[1], CageCondition::Marker(marker)),
            in_branch(triggers[2], CageCondition::Tag(lacks)),
        ];
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        assert_eq!(
            mind.death_deeds(&ai, START, DIES_MS, None),
            [
                (DIES_MS, DeathDeed::Trigger(triggers[0])),
                (DIES_MS + 750, DeathDeed::Trigger(triggers[1]))
            ]
        );
        // a mob that killed itself with that move ran the first one with it
        mind.state.show(&ai, 0, death, DIES_MS);
        assert_eq!(
            mind.death_deeds(&ai, START, DIES_MS + 500, None),
            [(DIES_MS + 750, DeathDeed::Trigger(triggers[1]))]
        );
    }

    /// The cyclops's tree switches its eye beam on at its target, and off without an aim.
    #[test]
    fn a_beam_node_orders_its_beam_at_the_mobs_target() {
        const AFTER_TARGET: i64 = 6;
        let mut data = test_ai_data();
        let beam = name_in(&mut data, "EyeBeam");
        let switch = |active: bool, mode: i64| NodeKind::SetBeam {
            beam,
            active,
            aim_mode: Param::literal(Value::Int(mode)),
            lock_target: false,
        };
        let on = node_in(&mut data, switch(true, AFTER_TARGET));
        let off = node_in(&mut data, switch(false, 0));
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.target = Some(PLAYER);
        let mut thought = Thought::default();
        let commands = [on, off].map(|node| Command::Action {
            node,
            target_index: None,
        });
        mind.apply(&ai, START, 0, commands.to_vec(), &mut thought, Others::NONE);
        let aim = BeamAim {
            mode: 6,
            target: Some(PLAYER),
            locked: false,
        };
        assert_eq!(
            thought.beams,
            [Some(aim), None].map(|aim| BeamOrder { beam, aim })
        );
    }

    /// The bone of a beam goes with the action; without one the beam starts at rest.
    #[test]
    fn a_beam_starts_at_its_bone_while_an_action_moves_it() {
        const FROM_MS: u64 = 1_000;
        const STEP_MS: f32 = 100.0;
        let mut data = test_ai_data();
        let (kind, name, beam) = (
            name_in(&mut data, BEAM_BONE_CLIP),
            name_in(&mut data, BEAM_NAME),
            name_in(&mut data, "EyeBeam"),
        );
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let path = ShapePath {
            shape: nw_content::player_attacks::ShapeKind::Sphere { radius_m: 0.25 },
            step_ms: STEP_MS,
            poses: [3.0, 4.0]
                .map(|up_m| nw_formats::rigid::Rigid::translation([0.0, 1.0, up_m]))
                .to_vec(),
        };
        let window = ProcWindow {
            kind,
            start_s: 0.0,
            end_s: None,
            params: vec![(name, beam)],
            shapes: vec![Some(Arc::new(path))],
        };
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.beam_bones = BeamBones::of(&ai, &[window], FROM_MS);
        let at_rest = nw_ai::data::BeamSource {
            at: [0.0, 1.0, 2.0],
            ahead: [0.0, 1.0, 0.0],
        };
        let eye = nw_ai::data::Beam {
            name: beam,
            index: 0,
            source: at_rest,
            length_m: 100.0,
            radius_m: 0.25,
            speed_mps: 4.0,
            line_m: [[0.0; 2]; 2],
            delay_ms: 0,
            stopped_by_walls: true,
            hit: None,
        };
        let up_m = |mind: &TreeMind, now_ms| mind.beam_source(&eye, now_ms).at[2];
        assert!((up_m(&mind, FROM_MS) - 3.0).abs() < 1e-3);
        assert!((up_m(&mind, FROM_MS + 50) - 3.5).abs() < 1e-3);
        mind.state.rest_beam_bones();
        assert_eq!(mind.beam_source(&eye, FROM_MS), at_rest);
    }

    /// A name id of `data`, added when it lacks the text.
    fn name_in(data: &mut AiData, text: &str) -> NameId {
        data.name_id(text).unwrap_or_else(|| {
            data.names.push(text.to_owned());
            NameId::try_from(data.names.len() - 1).expect("name id")
        })
    }

    /// A node of `kind` added to `data`.
    fn node_in(data: &mut AiData, kind: NodeKind) -> NodeId {
        data.nodes.push(nw_ai::node::Node {
            name: 0,
            utility: 1.0,
            interruptable: true,
            kind,
        });
        NodeId::try_from(data.nodes.len() - 1).expect("node id")
    }

    /// An `ActionTarget` of tag `tag`, profile `profile` and no limits.
    fn action_target(tag: NameId, profile: Option<[u8; ASSET_ID_LEN]>) -> ActionTarget {
        let unset = Param::literal(Value::Int(-1));
        ActionTarget {
            profile: profile.map(|guid| AssetRef { guid, hint: None }),
            tag_filter: tag,
            limits: nw_ai::node::TargetLimits {
                min_targets: unset,
                max_targets: unset,
                top_exclude: unset,
                range_behavior: Param::literal(Value::Int(0)),
            },
        }
    }

    /// a tracker of the nearest one with tag `tag`
    fn tracker_in(data: &mut AiData, tag: NameId) -> NodeId {
        let unset = Param::literal(Value::Int(-1));
        let profile = nearest_ally_in(data);
        node_in(
            data,
            NodeKind::ActionTargetTracker {
                params: Box::new(TrackerParams {
                    target: action_target(tag, None),
                    evaluation_ms: unset,
                    profile: Some(AssetRef {
                        guid: profile,
                        hint: None,
                    }),
                    tag_filter: tag,
                    min_targets: unset,
                    max_targets: unset,
                    top_exclude: unset,
                    all_valid_targets: false,
                    range_behavior: unset,
                }),
                child: None,
            },
        )
    }

    /// The mob of entity `entity` at `metres` east of `START` with tag `tag`.
    fn tagged_mob(entity: u64, metres: f32, tag: NameId) -> NearMob {
        NearMob {
            entity,
            position: east(metres),
            tags: vec![tag],
            is_object: false,
            in_combat: false,
            health_share: 1.0,
        }
    }

    /// A `TriggerRemoteEntity` (retail `tendril_leviathan_base` `TurnOnMarker`) runs the slice
    /// trigger on the tagged mobs its profile picks (`nearest_target`, build 25810808), the first
    /// alone without `UseAllAvailableTargets`; with no tagged mob the sim cannot run it, so the
    /// node fails.
    #[test]
    fn a_remote_trigger_goes_to_the_tagged_mobs_and_fails_without_one() {
        const OWN: u64 = 1;
        let mut data = test_ai_data();
        let trigger = name_in(&mut data, "TurnOnMarker");
        let tag = name_in(&mut data, "Tendril");
        let profile = nearest_ally_in(&mut data);
        data.targeting_profiles[0].limits.max = NO_LIMIT;
        let kind = |all_targets| NodeKind::TriggerRemoteEntity {
            trigger,
            all_targets,
            target: action_target(tag, Some(profile)),
        };
        let one = node_in(&mut data, kind(false));
        let all = node_in(&mut data, kind(true));
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let tagged = [
            tagged_mob(OWN, 0.0, tag),
            tagged_mob(8, 9.0, tag),
            tagged_mob(9, 3.0, tag),
        ];
        let others = Others {
            entity: OWN,
            seen: &[],
            mobs: &tagged,
            ground: None,
            held: None,
        };
        // The planner asks inside the node's scope.
        let acts = |view: &View<'_>, node: NodeId| {
            view.scope_targets(Some(node));
            let acts = view.can_act(&ai.data().node(node).kind, None);
            view.scope_targets(None);
            acts
        };
        {
            let mut view = mind.state.view(&ai, START, 0, false);
            assert!(!acts(&view, one), "no mob near");
            view.others = others;
            assert!(acts(&view, one));
        }
        let mut thought = Thought::default();
        let action = |node| Command::Action {
            node,
            target_index: None,
        };
        mind.apply(
            &ai,
            START,
            0,
            vec![action(one), action(all)],
            &mut thought,
            others,
        );
        assert_eq!(
            thought.remote_triggers,
            [(9, trigger), (9, trigger), (8, trigger)],
            "the nearest, then every tagged mob but itself"
        );
    }

    /// The data's "Check Enemies Dead" query: `Player`, vitals state 4, not 6, `Unused Equal 0`.
    /// It passes when no living player is within its radius (0: the node's limit of 200 m).
    #[test]
    fn an_entity_query_holds_its_count_against_its_entry_condition() {
        const QUERY_RADIUS_M: f32 = 100.0;
        let mut data = test_ai_data();
        let player = name_in(&mut data, PLAYER_TAG);
        let unused = name_in(&mut data, "Unused");
        let none = name_in(&mut data, "");
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let query = |radius: f32| EntityQueryParams {
            gates: nw_ai::node::Gates {
                entry: nw_ai::value::ConditionGroup {
                    any: false,
                    conditions: vec![nw_ai::value::Condition {
                        left: Param::literal(Value::Text(unused)),
                        op: nw_ai::value::CompareOp::Equal,
                        right: Param::literal(Value::Int(0)),
                        auto_plan: false,
                        allow_dynamic_scaling: true,
                    }],
                },
                ..nw_ai::node::Gates::default()
            },
            center: Param {
                key: None,
                value: None,
            },
            radius: Param::literal(Value::Float(radius)),
            tag_filter: player,
            matching_vitals_state: Param::literal(Value::Int(ALIVE_VITALS_STATE)),
            not_matching_vitals_state: Param::literal(Value::Int(NO_VITALS_STATE_FILTER)),
            in_threat_filter: Param::literal(Value::Int(2)),
            in_threat_filter_string: none,
        };
        let player_at = |distance_m: f32| {
            [Seen {
                entity: 1,
                position: Position {
                    x: START.x + distance_m,
                    ..START
                },
                facing: None,
            }]
        };
        let passes = |seen: &[Seen], radius: f32| {
            let mut view = mind.state.view(&ai, START, 0, false);
            view.others.seen = seen;
            view.entity_query(&query(radius), &NoBoard)
        };
        assert!(
            passes(&[], QUERY_RADIUS_M),
            "no player: the enemies are dead"
        );
        assert!(
            !passes(&player_at(50.0), QUERY_RADIUS_M),
            "a living player inside"
        );
        assert!(
            passes(&player_at(150.0), QUERY_RADIUS_M),
            "a player beyond the radius"
        );
        assert!(
            !passes(&player_at(150.0), 0.0),
            "a radius of 0 is the limit of 200 m"
        );
    }

    /// a boss wins when the last player near goes down: the one who still stands holds it back
    #[test]
    fn an_entity_query_for_the_living_leaves_out_a_player_who_is_down() {
        const DOWN: u64 = 1;
        const STANDS: u64 = 2;
        let mut data = test_ai_data();
        let none = name_in(&mut data, "");
        let player = name_in(&mut data, PLAYER_TAG);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let query = |matching: i64| EntityQueryParams {
            gates: nw_ai::node::Gates::default(),
            center: Param {
                key: None,
                value: None,
            },
            radius: Param::literal(Value::Float(0.0)),
            tag_filter: player,
            matching_vitals_state: Param::literal(Value::Int(matching)),
            not_matching_vitals_state: Param::literal(Value::Int(NO_VITALS_STATE_FILTER)),
            in_threat_filter: Param::literal(Value::Int(2)),
            in_threat_filter_string: none,
        };
        let seen = [DOWN, STANDS].map(|entity| Seen {
            entity,
            position: START,
            facing: None,
        });
        let finds = |mind: &TreeMind, seen: &[Seen], matching: i64| {
            let mut view = mind.state.view(&ai, START, 0, false);
            view.others.seen = seen;
            view.entity_query(&query(matching), &NoBoard)
        };
        assert!(finds(&mind, &seen[..1], ALIVE_VITALS_STATE), "it stands");
        mind.set_downed(vec![DOWN]);
        assert!(!finds(&mind, &seen[..1], ALIVE_VITALS_STATE), "it is down");
        assert!(finds(&mind, &seen[..1], DOWNED_VITALS_STATE));
        assert!(finds(&mind, &seen, ALIVE_VITALS_STATE), "one stands");
        mind.set_dead_target(Some(DOWN));
        assert!(!finds(&mind, &seen[..1], ALIVE_VITALS_STATE), "it is dead");
        assert!(finds(&mind, &seen[..1], DEAD_VITALS_STATE));
    }

    /// a mob keeps a target who is down or dead, and its tree knows it, until another player is there
    /// (a tree that locks its target ends its move first) or the fallen one is gone
    #[test]
    fn a_mob_keeps_its_fallen_target_while_there_is_nobody_else() {
        use super::test_support::TEST_SIGHT_M;
        const FALLEN: u64 = 7;
        const OTHER: u64 = 8;
        const STEP_MS: u64 = 100;
        let ai = test_ai(&[]);
        let ground = FlatGround(GROUND_Z);
        let [fallen, other] = [FALLEN, OTHER].map(|entity| Seen {
            entity,
            position: east(TEST_SIGHT_M - 1.0),
            facing: None,
        });
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut now_ms = 0;
        let mut sees = |mind: &mut TreeMind, seen: &[Seen]| {
            let around = alone_with(now_ms, seen, &ground);
            let known = mind.state.perceive(&ai, START, false, &around).target;
            now_ms += STEP_MS;
            let mut view = mind.state.view(&ai, START, now_ms, false);
            view.target = known;
            (
                mind.target(),
                view.engine_value(EngineKey::TargetVitalsState),
            )
        };
        let state = |state: i64| Some(Value::Int(state));
        assert_eq!(
            sees(&mut mind, &[fallen]),
            (Some(FALLEN), state(ALIVE_VITALS_STATE))
        );
        mind.set_downed(vec![FALLEN]);
        assert_eq!(
            sees(&mut mind, &[fallen]),
            (Some(FALLEN), state(DOWNED_VITALS_STATE))
        );
        let mut group = mind.clone();
        group.state.locked = true;
        assert_eq!(
            sees(&mut group, &[fallen, other]),
            (Some(FALLEN), state(DOWNED_VITALS_STATE)),
            "its tree locks it"
        );
        group.state.locked = false;
        assert_eq!(
            sees(&mut group, &[fallen, other]),
            (Some(OTHER), state(ALIVE_VITALS_STATE))
        );
        mind.set_downed(Vec::new());
        mind.set_dead_target(Some(FALLEN));
        assert_eq!(
            sees(&mut mind, &[fallen]),
            (Some(FALLEN), state(DEAD_VITALS_STATE))
        );
        let mut left = mind.clone();
        left.set_dead_target(None);
        assert_eq!(sees(&mut left, &[]), (None, None), "the player is gone");
        assert_eq!(
            sees(&mut mind, &[fallen, other]),
            (Some(OTHER), state(ALIVE_VITALS_STATE))
        );
        let mut fresh = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        fresh.set_downed(vec![FALLEN]);
        assert_eq!(
            sees(&mut fresh, &[fallen]),
            (None, None),
            "never its target"
        );
    }

    /// Its tree knows the target where it stood 0.3 s ago; a new target at once.
    #[test]
    fn a_mob_knows_its_targets_place_late() {
        let data = test_ai_data();
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let off = |distance_m: f32| Position {
            x: START.x + distance_m,
            ..START
        };
        let known = |mind: &mut TreeMind, now_ms: u64, distance_m: f32| {
            mind.state
                .known_place(now_ms, off(distance_m))
                .horizontal_distance(START)
        };
        assert!((known(&mut mind, 1_000, 2.0) - 2.0).abs() < 0.01, "new");
        assert!((known(&mut mind, 1_100, 5.0) - 2.0).abs() < 0.01);
        assert!((known(&mut mind, 1_000 + SEEN_LATE_MS, 5.0) - 2.0).abs() < 0.01);
        assert!((known(&mut mind, 1_050 + SEEN_LATE_MS, 5.0) - 3.5).abs() < 0.01);
        assert!((known(&mut mind, 1_100 + SEEN_LATE_MS, 9.0) - 5.0).abs() < 0.01);
        assert_eq!(
            mind.state.target_places.len(),
            4,
            "it keeps no older place than it needs"
        );
    }

    /// `UpdateNWTags` gives the mob its tags, which a tracker's tag filter and
    /// `CountEntitiesWithTag` of another mob then see (retail `hercyne_reindeer_turret`
    /// `BurstReady`); a strict add of a tag it has fails.
    #[test]
    fn tags_a_tree_gives_are_seen_by_other_trees() {
        let mut data = test_ai_data();
        let ready = name_in(&mut data, "BurstReady");
        let add = |strict| nw_ai::node::TagOperation {
            tag: ready,
            add: true,
            strict,
        };
        let update = node_in(
            &mut data,
            NodeKind::UpdateNwTags {
                main: add(false),
                operations: Vec::new(),
            },
        );
        let tracker = tracker_in(&mut data, ready);
        let strict_kind = NodeKind::UpdateNwTags {
            main: add(true),
            operations: Vec::new(),
        };
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.apply(
            &ai,
            START,
            0,
            vec![Command::Action {
                node: update,
                target_index: None,
            }],
            &mut Thought::default(),
            Others::NONE,
        );
        assert_eq!(mind.nw_tags(), [ready]);
        let view = mind.state.view(&ai, START, 0, false);
        assert!(
            !view.can_act(&strict_kind, None),
            "a strict add of a held tag"
        );
        let tagged = [tagged_mob(5, 2.0, ready)];
        let other = TreeMind::new(&ai, 0, START, 0.0, 2, None).expect("a tree");
        let mut view = other.state.view(&ai, START, 0, false);
        view.others = Others {
            entity: 6,
            seen: &[],
            mobs: &tagged,
            ground: None,
            held: None,
        };
        assert_eq!(view.entities_with_tag("BurstReady"), 1);
        view.scope_targets(Some(tracker));
        assert!(view.finds_targets());
    }

    /// An order another tree gives (`AssignOrder`) is the `AI_Order` engine key until the mob
    /// completes it (`CompleteOrder`, which fails without one); a remote fact replaces a value
    /// only with `OverwriteTargetFact`.
    #[test]
    fn orders_and_remote_facts_reach_the_tree() {
        const DESPAWN: u32 = 3_967_816_091;
        let mut data = test_ai_data();
        let complete = node_in(&mut data, NodeKind::CompleteOrder);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let order = |mind: &TreeMind| {
            mind.state
                .view(&ai, START, 0, false)
                .engine_value(EngineKey::AiOrder)
        };
        assert_eq!(order(&mind), None);
        assert!(
            !mind
                .state
                .view(&ai, START, 0, false)
                .can_act(&NodeKind::CompleteOrder, None)
        );
        mind.assign_order(DESPAWN);
        assert_eq!(order(&mind), Some(Value::Int(i64::from(DESPAWN))));
        mind.apply(
            &ai,
            START,
            0,
            vec![Command::Action {
                node: complete,
                target_index: None,
            }],
            &mut Thought::default(),
            Others::NONE,
        );
        assert_eq!(order(&mind), None);
        let key = ai.data().key(COMBAT_LEASH_KEY).expect("key");
        let fact = |value: f32, overwrite| RemoteFact {
            mob: 1,
            key,
            value: Value::Float(value),
            overwrite,
        };
        mind.set_remote_fact(&fact(1.0, false));
        mind.set_remote_fact(&fact(2.0, false));
        assert_eq!(mind.brain().fact(key), Some(Value::Float(1.0)), "kept");
        mind.set_remote_fact(&fact(3.0, true));
        assert_eq!(
            mind.brain().fact(key),
            Some(Value::Float(3.0)),
            "overwritten"
        );
    }

    /// `naga_corrupted_transitions` orders its vent manager with no tracker, and
    /// `anubianguardian_horus_boss_divinedoom` its doom manager under a tracker of a place: both
    /// go to what the boss spawned, and the sequence goes on
    #[test]
    fn a_trees_order_goes_to_those_it_spawned() {
        const TRANSITION: u32 = 633_481_182;
        let mut data = test_ai_data();
        let place = name_in(&mut data, "Horus_Teleport_Location");
        let tracker = tracker_in(&mut data, place);
        let assign = node_in(&mut data, NodeKind::AssignOrder { order: TRANSITION });
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let kind = &ai.data().node(assign).kind;
        assert!(
            mind.state.view(&ai, START, 0, false).can_act(kind, None),
            "with nobody near"
        );
        let order = || Command::Action {
            node: assign,
            target_index: None,
        };
        let mut thought = Thought::default();
        mind.apply(
            &ai,
            START,
            0,
            vec![
                order(),
                Command::TrackActionTargets(Some(tracker)),
                order(),
                Command::TrackActionTargets(None),
            ],
            &mut thought,
            Others {
                entity: 1,
                seen: &[],
                mobs: &[tagged_mob(5, 2.0, place)],
                ground: None,
                held: None,
            },
        );
        assert_eq!(thought.calls, [TRANSITION; 2]);
    }

    /// `Medusa` calls her boars and the corrupted naga its vent manager at `Action_Target_Pos`,
    /// the place that their tracker finds
    #[test]
    fn an_execute_spawn_stands_at_the_target_of_its_tracker() {
        const FAR_M: f32 = 12.0;
        const MANAGER: [u8; ASSET_ID_LEN] = [4; ASSET_ID_LEN];
        let mut data = test_ai_data();
        let place = name_in(&mut data, "VentManager");
        let tracker = tracker_in(&mut data, place);
        let name = name_in(&mut data, EngineKey::ActionTargetPos.name());
        data.keys.push(name);
        let spawn = NodeKind::ExecuteSpawn {
            slice: AssetRef {
                guid: MANAGER,
                hint: None,
            },
            alias: None,
            count: Param::literal(Value::Int(1)),
            position_key: data.key(EngineKey::ActionTargetPos.name()),
            use_owner_rotation: false,
        };
        let spawn = node_in(&mut data, spawn);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut thought = Thought::default();
        mind.apply(
            &ai,
            START,
            0,
            vec![
                Command::TrackActionTargets(Some(tracker)),
                Command::Action {
                    node: spawn,
                    target_index: None,
                },
            ],
            &mut thought,
            Others {
                entity: 1,
                seen: &[],
                mobs: &[tagged_mob(5, FAR_M, place)],
                ground: None,
                held: None,
            },
        );
        assert_eq!(
            thought.summons,
            [Summon {
                asset: MANAGER,
                count: 1,
                at: Some(east(FAR_M)),
            }]
        );
    }

    /// the projectile node fails without a launcher, the beam node does not: retail bosses play
    /// the move after it
    #[test]
    fn a_tree_shoots_at_its_place_with_a_launcher_only() {
        const PLACE: Position = Position {
            x: 5.0,
            y: 6.0,
            z: 7.0,
        };
        let mut data = test_ai_data();
        let unset = Param::literal(Value::Int(-1));
        let projectile = NodeKind::SpawnProjectile(Box::new(nw_ai::node::ProjectileParams {
            target: action_target(0, None),
            target_pos: Param::literal(vec3(PLACE)),
            use_all_available_targets: true,
            min_targets_per_shot: unset,
            max_targets_per_shot: unset,
            min_seconds_between_shots: unset,
            max_seconds_between_shots: unset,
        }));
        let beam = NodeKind::SetBeam {
            beam: 0,
            active: true,
            aim_mode: unset,
            lock_target: false,
        };
        let node = node_in(&mut data, projectile.clone());
        let ai = MobAi::new(data.clone(), AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let view = mind.state.view(&ai, START, 0, false);
        assert!(!view.can_act(&projectile, None));
        assert!(view.can_act(&beam, None));
        let mut thought = Thought::default();
        let commands = vec![Command::Action {
            node,
            target_index: None,
        }];
        mind.apply(&ai, START, 0, commands, &mut thought, Others::NONE);
        assert_eq!(thought.launches, [PLACE]);
        data.archetypes[0].launcher = Some(test_launcher());
        let armed = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mind = TreeMind::new(&armed, 0, START, 0.0, 1, None).expect("a tree");
        let view = mind.state.view(&armed, START, 0, false);
        assert!(view.can_act(&projectile, None));
    }

    /// Retail (recording 857): Isabella starts `Attack_Call_Volley` at 531.436 s, its clip
    /// `FireOrder` stands at 1.0333 s, and her cannons shoot at 532.519 s. The clip `Hold` names
    /// no order that a tree waits for. Her action list gives the same order behind that clip
    /// (`IfMannequinMarker`), and then it goes out once.
    #[test]
    fn a_named_clip_calls_the_order_that_a_tree_waits_for() {
        for in_list in [false, true] {
            assert_fire_order_after_its_clip(in_list);
        }
    }

    /// The order comes as its clip starts, once per attack; `in_list`: the action list gives it.
    fn assert_fire_order_after_its_clip(in_list: bool) {
        const CALL_S: f32 = 0.3;
        const FIRE_ORDER: u32 = 370_240_638;
        const LONG_ENOUGH_MS: u64 = 5_000;
        let mut data = test_ai_data();
        let order_name = name_in(&mut data, EngineKey::AiOrder.name());
        data.keys.push(order_name);
        let order_key = data.key(EngineKey::AiOrder.name()).expect("the key");
        let mut waits = Gates::default();
        waits.entry.conditions.push(nw_ai::value::Condition {
            left: Param::of_key(order_key),
            op: nw_ai::value::CompareOp::Equal,
            right: Param::literal(Value::Int(i64::from(FIRE_ORDER))),
            auto_plan: false,
            allow_dynamic_scaling: false,
        });
        node_in(
            &mut data,
            NodeKind::BlackboardCondition {
                child: None,
                gates: Box::new(waits),
            },
        );
        let named = ["Hold", "FireOrder"].map(|name| nw_ai::data::ProcWindow {
            kind: name_in(&mut data, NAMED_CLIP),
            start_s: CALL_S,
            end_s: None,
            params: vec![(
                name_in(&mut data, NAMED_CLIP_NAME),
                name_in(&mut data, name),
            )],
            shapes: Vec::new(),
        });
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let action = data.grids[0].action(task).expect("its action") as usize;
        data.cage_actions[action].variants[0].windows.extend(named);
        if in_list {
            let clip = CageCondition::Marker(name_in(&mut data, "FireOrder"));
            data.cage_actions[action].orders = vec![(clip, FIRE_ORDER)];
        }
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let ground = FlatGround(GROUND_Z);
        let (mut at, mut started_ms, mut calls) = (START, None, Vec::new());
        for now_ms in (0..LONG_ENOUGH_MS).step_by(33) {
            let seen = [Seen {
                entity: PLAYER,
                position: east(1.0),
                facing: None,
            }];
            let thought = mind.step(
                &ai,
                &mut at,
                &Surroundings {
                    now_ms,
                    seen: &seen,
                    ground: &ground,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: None,
                    paths: None,
                },
            );
            if started_ms.is_none() && mind.attacking() {
                started_ms = Some(now_ms);
            }
            let orders = thought.calls.into_iter().chain(mind.take_orders());
            calls.extend(orders.map(|order| (now_ms, order)));
        }
        let (called_ms, order) = *calls.first().expect("it calls");
        assert_eq!(order, FIRE_ORDER);
        assert!(calls.iter().all(|(_, order)| *order == FIRE_ORDER));
        assert!(calls.windows(2).all(|two| two[0].0 < two[1].0), "{calls:?}");
        let after_ms = called_ms - started_ms.expect("it attacks");
        assert!(after_ms.abs_diff(300) <= 33, "{after_ms}");
    }

    /// The tree reads the effects the sim holds on the mob (a player's stun), and the effects
    /// the tree puts on the mob go to the sim.
    #[test]
    fn the_tree_sees_held_effects_and_hands_its_own_to_the_sim() {
        const STUN: &str = "AI_Stun_2sec";
        let mut data = test_ai_data();
        let empower = name_in(&mut data, "Empower");
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let held = HeldEffects {
            effects: vec![(STUN.to_owned(), 1)],
            categories: vec![("stun".to_owned(), 1)],
            control: Control {
                stunned: true,
                ..Control::default()
            },
            ..HeldEffects::default()
        };
        {
            let mut view = mind.state.view(&ai, START, 0, false);
            assert_eq!(view.effect_stacks(STUN), 0);
            view.held = Some(&held);
            assert_eq!(view.effect_stacks(STUN), 1);
            assert_eq!(view.category_stacks("Stun"), 1);
        }
        let mut thought = Thought::default();
        mind.status_effect(&ai, empower, true, &mut thought);
        mind.status_effect(&ai, empower, false, &mut thought);
        assert_eq!(
            mind.take_status_changes(),
            [(empower, EffectChange::On), (empower, TAKEN_OFF)]
        );
        assert!(mind.take_status_changes().is_empty());
    }

    /// A mob with a guard holds its block up, loses stamina to blocked hits, and the hit that
    /// takes the last breaks the guard: `BlockBroken` takes the block down for 8 s, holds the
    /// regen, then fills the stamina, and the block rises again (retail `damned_block`).
    /// The guard of nearly every blocking mob type (`StaminaBaseMax` 50, `StaminaBaseTickRate`
    /// 2 per `StaminaTickDelay` 1: 130 of the 180 vitals rows of the mobs that blocked in the
    /// retail ledgers, the damned pistoleer's too), with its regen of [`MobGuard::of`].
    const GUARD: MobGuard = MobGuard {
        stamina_max: 50.0,
        stamina_initial: 50.0,
        regen_per_s: 2.0,
        mitigation: 1.0,
        beast: false,
    };

    #[test]
    fn a_guard_breaks_at_no_stamina_and_rises_again_after_block_broken() {
        use super::test_support::{TEST_BLOCK_BROKEN_S, TEST_BROKEN_GUARD_S};
        const STEP_MS: u64 = 100;
        let ai = test_ai(&[]);
        let ground = FlatGround(GROUND_Z);
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &[],
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let mut plain = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        plain.step(&ai, &mut at, &around(0));
        assert!(!plain.blocking(), "no guard, no block");
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.set_guard(GUARD);
        mind.step(&ai, &mut at, &around(0));
        assert!(mind.blocking(), "its block rises");
        assert_eq!(
            mind.guard_stamina(),
            Some(GUARD.stamina_max),
            "a fresh guard is full"
        );
        assert_eq!(mind.guard_hit(&ai, at, 0, 20.0), Some(GuardHit::Held));
        assert_eq!(
            mind.guard_stamina(),
            Some(GUARD.stamina_max - MobGuard::blocked_loss(20.0)),
            "a blocked hit lowers it"
        );
        assert_eq!(mind.guard_hit(&ai, at, 0, 50.0), Some(GuardHit::Broken));
        assert!(!mind.blocking());
        assert_eq!(
            mind.guard_stamina(),
            Some(0.0),
            "a broken guard shows empty"
        );
        let broken_ms = (TEST_BLOCK_BROKEN_S * 1000.0) as u64;
        let mut rose_ms = None;
        for now_ms in (STEP_MS..broken_ms * 2).step_by(STEP_MS as usize) {
            mind.step(&ai, &mut at, &around(now_ms));
            if mind.blocking() && rose_ms.is_none() {
                rose_ms = Some(now_ms);
            }
        }
        let rose_ms = rose_ms.expect("the block rises again");
        assert_eq!(
            mind.guard_stamina(),
            Some(GUARD.stamina_max),
            "the end of BlockBroken fills it"
        );
        assert!(
            rose_ms >= broken_ms
                && rose_ms <= broken_ms + (TEST_BROKEN_GUARD_S * 1000.0) as u64 + 2_000,
            "after BlockBroken: {rose_ms}"
        );
        assert_eq!(
            mind.guard_hit(
                &ai,
                at,
                broken_ms * 2,
                GUARD.stamina_max / nw_content::combat::MOB_GUARD_STAMINA_SHARE - 1.0
            ),
            Some(GuardHit::Held),
            "the stamina is full again"
        );
    }

    /// A heavy mob (its slice's grit is its stamina, `AI_Enable_Stagger` from its spawn) loses
    /// stamina to unblocked hits while its grit is on, less under a stagger resist; the hit that
    /// leaves none staggers it: `r_Stagger` plays with the tracker on, its grit is off and the
    /// stamina stays empty, and the stagger's end fills the stamina, takes the tracker off and
    /// turns the grit on again. A mob without the stagger loses none.
    #[test]
    fn a_heavy_mobs_grit_takes_unblocked_hits_from_its_stamina_and_staggers_it_at_none() {
        use super::test_support::{TEST_STAGGER_S, TEST_STAGGER_TRACKER};
        /// `Bear_Grizzly_Named_00`: 1,000 stamina, `BlockDamageMitigation` 0, a `Beast`.
        const BEAR: MobGuard = MobGuard {
            stamina_max: 1_000.0,
            stamina_initial: 1_000.0,
            regen_per_s: 0.0,
            mitigation: 0.0,
            beast: true,
        };
        const BEAR_BODY: GritBody = GritBody::Large;
        /// A great sword heavy: 60 x 1.85.
        const HEAVY_STAGGER: f32 = 111.0;
        const RESIST: f32 = 0.5;
        const MOST_HITS: u64 = 20;
        let ai = test_ai_with(test_stagger_ai_data(), &[]);
        let tracker = ai.data().name_id(TEST_STAGGER_TRACKER);
        let ground = FlatGround(GROUND_Z);
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &[],
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let trackers = |mind: &mut TreeMind| -> Vec<bool> {
            mind.take_status_changes()
                .into_iter()
                .filter(|(effect, _)| Some(*effect) == tracker)
                .map(|(_, change)| change == EffectChange::On)
                .collect()
        };
        let mut at = START;
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.set_guard(BEAR);
        assert_eq!(
            mind.grit_hit(&ai, (at, None), 0, HEAVY_STAGGER, None),
            None,
            "before its first step its grit is off"
        );
        mind.step(&ai, &mut at, &around(0));
        assert_eq!(
            mind.grit_hit(&ai, (at, None), 0, HEAVY_STAGGER, None),
            Some(GritHit::Held)
        );
        let after_one = BEAR.stamina_max - MobGuard::grit_loss(HEAVY_STAGGER, 0.0, BEAR_BODY);
        assert_eq!(mind.guard_stamina(), Some(after_one));
        let resisting = HeldEffects {
            stagger_reduction: RESIST,
            ..HeldEffects::default()
        };
        mind.grit_hit(&ai, (at, None), 0, HEAVY_STAGGER, Some(&resisting));
        assert_eq!(
            mind.guard_stamina(),
            Some(after_one - MobGuard::grit_loss(HEAVY_STAGGER, RESIST, BEAR_BODY)),
            "the stagger resist takes half off"
        );
        let staggered_ms = (1..=MOST_HITS)
            .find(|now_ms| {
                mind.grit_hit(&ai, (at, None), *now_ms, HEAVY_STAGGER, None)
                    == Some(GritHit::Staggered)
            })
            .expect("the hits stagger it");
        assert_eq!(mind.guard_stamina(), Some(0.0));
        mind.step(&ai, &mut at, &around(staggered_ms + 1));
        assert_eq!(trackers(&mut mind), [true], "the tracker holds its regen");
        assert!(
            mind.holds_stagger(&ai, staggered_ms + 1, None),
            "no hit reels it"
        );
        assert_eq!(
            mind.grit_hit(&ai, (at, None), staggered_ms + 1, HEAVY_STAGGER, None),
            None,
            "r_Stagger plays: its grit is off"
        );
        let end_ms =
            staggered_ms + (TEST_STAGGER_S * 1_000.0) as u64 - super::STAGGER_EXIT_OFFSET_MS;
        mind.step(&ai, &mut at, &around(end_ms - 1));
        assert_eq!(mind.guard_stamina(), Some(0.0), "empty while it plays");
        mind.step(&ai, &mut at, &around(end_ms));
        assert_eq!(
            mind.guard_stamina(),
            Some(BEAR.stamina_max),
            "its end fills it"
        );
        assert_eq!(trackers(&mut mind), [false]);
        assert_eq!(
            mind.grit_hit(&ai, (at, None), end_ms, HEAVY_STAGGER, None),
            Some(GritHit::Held),
            "its grit is on again"
        );
        let plain_ai = test_ai(&[]);
        let mut plain = TreeMind::new(&plain_ai, 0, START, 0.0, 1, None).expect("a tree");
        plain.set_guard(BEAR);
        plain.step(&plain_ai, &mut at, &around(0));
        assert_eq!(
            plain.grit_hit(&plain_ai, (at, None), 0, HEAVY_STAGGER, None),
            None
        );
        assert_eq!(plain.guard_stamina(), Some(BEAR.stamina_max));
    }

    /// A hit takes 0.75 of the grit share from a large body: a mob whose slice holds the large
    /// status effect FX list (an ogre, a brute) or whose vitals row is a `Beast` (the Motherwell
    /// stag), and all of it from the others (a dynasty heavy, a Seraph boss).
    #[test]
    fn a_large_bodys_grit_takes_three_quarters_of_the_share_from_a_hit() {
        /// A great sword heavy: 60 x 1.85.
        const HEAVY_STAGGER: f32 = 111.0;
        /// `Dynasty_Heavy`: 500 stamina, its block stops all.
        const HEAVY: MobGuard = MobGuard {
            stamina_max: 500.0,
            stamina_initial: 500.0,
            regen_per_s: 0.0,
            mitigation: 1.0,
            beast: false,
        };
        const STAG: MobGuard = MobGuard {
            beast: true,
            ..HEAVY
        };
        let ground = FlatGround(GROUND_Z);
        let around = Surroundings {
            now_ms: 0,
            seen: &[],
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let first_loss = |large_status_effects_fx: bool, guard: MobGuard| {
            let mut data = test_stagger_ai_data();
            for arch in &mut data.archetypes {
                arch.large_status_effects_fx = large_status_effects_fx;
            }
            let ai = test_ai_with(data, &[]);
            let mut at = START;
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.set_guard(guard);
            mind.step(&ai, &mut at, &around);
            assert_eq!(
                mind.grit_hit(&ai, (at, None), 0, HEAVY_STAGGER, None),
                Some(GritHit::Held)
            );
            guard.stamina_max - mind.guard_stamina().expect("a stamina")
        };
        let full = MobGuard::grit_loss(HEAVY_STAGGER, 0.0, GritBody::Standard);
        let large = full * LARGE_BODY_GRIT_SHARE;
        assert!(
            (first_loss(false, HEAVY) - full).abs() < 1e-3,
            "a humanoid heavy"
        );
        assert!(
            (first_loss(true, HEAVY) - large).abs() < 1e-3,
            "the large FX list"
        );
        assert!((first_loss(false, STAG) - large).abs() < 1e-3, "a beast");
        assert!((first_loss(true, STAG) - large).abs() < 1e-3, "both: once");
    }

    /// a mammoth lies behind its place from 1.5 s to 5.1 s of its stagger
    #[test]
    fn a_stagger_changes_the_body_by_its_clips() {
        const DOWN_S: f32 = 1.5;
        const UP_S: f32 = 5.1;
        const LATER_MS: u64 = 20_000;
        const MOST_HITS: u64 = 20;
        /// A great sword heavy: 60 x 1.85.
        const HEAVY_STAGGER: f32 = 111.0;
        const GUARD: MobGuard = MobGuard {
            stamina_max: 250.0,
            stamina_initial: 250.0,
            regen_per_s: 0.0,
            mitigation: 0.0,
            beast: false,
        };
        let mut data = test_stagger_ai_data();
        let (kind, named) = (data.intern(BODY_CLIP), data.intern(BODY_NAME_PARAM));
        let clips = [(DOWN_S, "Staggered"), (UP_S, "Default")].map(|(start_s, name)| ProcWindow {
            kind,
            start_s,
            end_s: None,
            params: vec![(named, data.intern(name))],
            shapes: Vec::new(),
        });
        let stagger = data.name_id(STAGGER_ACTION).expect("stagger name");
        data.cage_actions
            .iter_mut()
            .find(|cage| cage.action == stagger)
            .expect("stagger action")
            .variants[0]
            .windows
            .extend(clips.clone());
        let ai = test_ai_with(data, &[]);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.set_guard(GUARD);
        mind.set_body(CreatureBody {
            own: DEFAULT_MOB_BODY,
            named: vec![("Staggered".to_owned(), DEFAULT_MOB_BODY)],
            passes_players: false,
        });
        let ground = FlatGround(GROUND_Z);
        let mut at = START;
        mind.step(
            &ai,
            &mut at,
            &Surroundings {
                now_ms: 0,
                seen: &[],
                ground: &ground,
                health_share: 1.0,
                entity: 1,
                mobs: &[],
                held: None,
                paths: None,
            },
        );
        let staggered_ms = (1..=MOST_HITS)
            .find(|now_ms| {
                mind.grit_hit(&ai, (at, None), *now_ms, HEAVY_STAGGER, None)
                    == Some(GritHit::Staggered)
            })
            .expect("a stagger");
        for (after_ms, worn) in [
            (0, None),
            (1_499, None),
            (1_500, Some(0)),
            (5_099, Some(0)),
            (5_100, None),
        ] {
            let now_ms = staggered_ms + after_ms;
            // as a stun in the middle of it does
            mind.state.end_attack(now_ms);
            assert_eq!(mind.worn_body(now_ms), worn, "{after_ms} ms into it");
        }
        mind.state.open_body_changes(&ai, clips.iter(), LATER_MS);
        mind.state.next_tick_ms = u64::MAX;
        mind.state.reaction_until_ms = None;
        assert!(!mind.due(LATER_MS + 1_499));
        assert!(mind.due(LATER_MS + 1_500), "the change comes on its time");
        mind.died(&ai, START, LATER_MS + 1_000);
        mind.state.worn.settle(LATER_MS + 1_500);
        assert_eq!(mind.worn_body(LATER_MS + 1_500), None, "it died before");
    }

    /// A staggered mob plays the stagger its `ChangeActionFragment` picks by the side it was
    /// hit from (`r_Stagger_F` ahead, `r_Stagger_B` behind), shows it while it plays, and the
    /// picked fragment's length ends it; a hit from an Unknown side plays its own `r_Stagger`.
    #[test]
    fn a_staggered_mob_plays_the_front_or_back_stagger_of_the_side_it_was_hit_from() {
        use nw_ai::data::FragmentCase;

        use super::test_support::TEST_STAGGER_S;
        const FRONT_S: f32 = 5.0;
        const BACK_S: f32 = 4.0;
        /// A great sword heavy: 60 x 1.85.
        const HEAVY_STAGGER: f32 = 111.0;
        const MOST_HITS: u64 = 20;
        const AWAY_M: f32 = 5.0;
        const GUARD: MobGuard = MobGuard {
            stamina_max: 250.0,
            stamina_initial: 250.0,
            regen_per_s: 0.0,
            mitigation: 0.0,
            beast: false,
        };
        let mut data = test_stagger_ai_data();
        let mut name = |text: &str| {
            data.names.push(text.to_owned());
            u32::try_from(data.names.len() - 1).expect("name id")
        };
        let (front, back) = (name("r_Stagger_F"), name("r_Stagger_B"));
        let entry = |seconds| {
            vec![FragmentVariant {
                tags: Vec::new(),
                frag_tags: Vec::new(),
                length: FragmentLength::Seconds(seconds),
                windows: Vec::new(),
                root_motion: None,
            }]
        };
        let side = |min_deg, max_deg| CageCondition::DamagedByAngle { min_deg, max_deg };
        let stagger_name = data.name_id(super::STAGGER_ACTION).expect("stagger name");
        let own_fragment = {
            let stagger = data
                .cage_actions
                .iter_mut()
                .find(|cage| cage.action == stagger_name)
                .expect("stagger action");
            stagger.fragment_cases = vec![
                FragmentCase {
                    condition: CageCondition::Any(vec![side(0, 90), side(-90, 0)]),
                    fragment: front,
                    variants: entry(FRONT_S),
                },
                FragmentCase {
                    condition: CageCondition::Any(vec![side(90, 180), side(-180, -90)]),
                    fragment: back,
                    variants: entry(BACK_S),
                },
            ];
            stagger.fragment
        };
        let ai = test_ai_with(data, &[]);
        let ground = FlatGround(GROUND_Z);
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &[],
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        // The mob faces yaw 0 (+y): ahead is +y, behind -y.
        let staggered_by = |from: Option<Position>, seconds: f32| {
            let mut at = START;
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.set_guard(GUARD);
            mind.step(&ai, &mut at, &around(0));
            let staggered_ms = (1..=MOST_HITS)
                .find(|now_ms| {
                    mind.grit_hit(&ai, (at, from), *now_ms, HEAVY_STAGGER, None)
                        == Some(GritHit::Staggered)
                })
                .expect("the hits stagger it");
            let fragment = mind.engine_fragment();
            assert_eq!(
                mind.shown().map(|shown| shown.action),
                ai.named(0, ai.names.stagger),
                "the stagger shows"
            );
            let end_ms = staggered_ms + (seconds * 1_000.0) as u64 - super::STAGGER_EXIT_OFFSET_MS;
            mind.step(&ai, &mut at, &around(end_ms - 1));
            let empty_before = mind.guard_stamina() == Some(0.0);
            mind.step(&ai, &mut at, &around(end_ms));
            let full_at_end = mind.guard_stamina() == Some(GUARD.stamina_max);
            assert!(empty_before && full_at_end, "its fragment's length ends it");
            assert_eq!(mind.engine_fragment(), None, "it shows no more");
            fragment
        };
        let ahead = Position {
            y: START.y + AWAY_M,
            ..START
        };
        let behind = Position {
            y: START.y - AWAY_M,
            ..START
        };
        assert_eq!(staggered_by(Some(ahead), FRONT_S), Some(front));
        assert_eq!(staggered_by(Some(behind), BACK_S), Some(back));
        assert_eq!(staggered_by(None, TEST_STAGGER_S), Some(own_fragment));
    }

    /// A move of its own starts when its health test comes to hold, takes the place of the
    /// tree's move and holds off reactions and staggers until its fragment is done, with its tags
    /// and status effects on its start and end; it starts once for each time its tests come to
    /// hold (the dryad soldier's `Dryad_Soldier_Empower` at 0.66 of its health, 43 times in
    /// retail fights, once in each).
    #[test]
    fn a_mob_plays_its_own_move_once_as_its_health_comes_down_to_the_share_it_names() {
        use nw_ai::data::{TagActivity, TagCase, TagEffect};
        use nw_formats::mannequin::ValueCompare;

        const MARKER_S: (f32, f32) = (0.5, 0.8);
        const SHARE: f32 = 0.66;
        const HEALED: f32 = 1.0;
        const LENGTH_S: f32 = 2.0;
        const EXIT_OFFSET_S: f32 = 0.5;
        const STARTS_MS: u64 = 1_000;
        const ENDS_MS: u64 = STARTS_MS + 1_500;
        const LATER_MS: u64 = 60_000;
        let mut data = test_stagger_ai_data();
        let mut name = |text: &str| {
            data.names.push(text.to_owned());
            u32::try_from(data.names.len() - 1).expect("name id")
        };
        let (own, tag, effect) = (
            name("Dryad_Soldier_Empower"),
            name("Empowered"),
            name("SoldierEmpowerAbsorb"),
        );
        let (marker, marked) = (name("EmpowerMarker"), name("EmpowerMarked"));
        let (clip, param) = (
            name_in(&mut data, NAMED_CLIP),
            name_in(&mut data, NAMED_CLIP_NAME),
        );
        let index = u32::try_from(data.cage_actions.len()).expect("action index");
        let mut cage = data.cage_actions[0].clone();
        cage.action = own;
        cage.fragment = own;
        cage.fragment_cases = Vec::new();
        cage.variants = vec![FragmentVariant {
            tags: Vec::new(),
            frag_tags: Vec::new(),
            length: FragmentLength::Seconds(LENGTH_S),
            windows: vec![ProcWindow {
                kind: clip,
                start_s: MARKER_S.0,
                end_s: Some(MARKER_S.1),
                params: vec![(param, marker)],
                shapes: Vec::new(),
            }],
            root_motion: None,
        }];
        cage.activation = Some(CageCondition::HealthShare {
            compare: ValueCompare::AtMost,
            share: SHARE,
        });
        cage.end_offset_s = Some(EXIT_OFFSET_S);
        cage.tags = vec![TagActivity {
            condition: CageCondition::True,
            cases: vec![(
                CageCondition::True,
                TagCase {
                    tag,
                    on_enter: TagEffect::NoEffect,
                    on_exit: TagEffect::Set,
                    delay_s: 0.0,
                },
            )],
        }];
        cage.own_move = true;
        let triggers = slice_triggers_in(&mut data, &["EmpowerStart", "EmpowerMark"]);
        cage.triggers = vec![
            in_branch(triggers[0], CageCondition::True),
            in_branch(triggers[1], CageCondition::Marker(marker)),
        ];
        cage.effects = [
            (CageCondition::True, effect),
            (CageCondition::Marker(marker), marked),
        ]
        .map(|(condition, effect)| EffectActivity {
            condition,
            on_enter: vec![(effect, true)],
            on_exit: vec![(effect, false)],
            removal: EffectRemoval::WHOLE,
        })
        .to_vec();
        data.cage_actions.push(cage);
        let grid = data.archetypes[0].grid.expect("a grid") as usize;
        data.grids[grid].actions.push((own, index));
        let ai = test_ai_with(data, &[]);
        let ground = FlatGround(GROUND_Z);
        let around = |now_ms, health_share| Surroundings {
            now_ms,
            seen: &[],
            ground: &ground,
            health_share,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let mut at = START;
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.step(&ai, &mut at, &around(0, SHARE + 0.01));
        assert_eq!(mind.engine_fragment(), None, "above the share");
        let starts = mind.step(&ai, &mut at, &around(STARTS_MS, SHARE));
        assert_eq!(starts.triggers, triggers[..1]);
        assert_eq!(mind.engine_fragment(), Some(own));
        assert_eq!(mind.shown().map(|shown| shown.action), Some(index));
        assert_eq!(mind.take_status_changes(), [(effect, EffectChange::On)]);
        assert!(
            !mind.brain.tags().contains(&tag),
            "its tag comes on its end"
        );
        assert!(
            mind.holds_stagger(&ai, STARTS_MS, None),
            "no hit reels it meanwhile"
        );
        mind.step(&ai, &mut at, &around(ENDS_MS - 1, SHARE));
        assert_eq!(mind.engine_fragment(), Some(own), "to its fragment's end");
        mind.step(&ai, &mut at, &around(ENDS_MS, SHARE));
        assert_eq!(mind.engine_fragment(), None);
        assert_eq!(mind.take_status_changes(), [(effect, TAKEN_OFF)]);
        assert!(mind.brain.tags().contains(&tag));
        mind.step(&ai, &mut at, &around(LATER_MS, SHARE / 2.0));
        assert_eq!(mind.engine_fragment(), None, "its test held all the time");
        mind.step(&ai, &mut at, &around(LATER_MS + 1_000, HEALED));
        mind.step(&ai, &mut at, &around(LATER_MS + 2_000, SHARE));
        assert_eq!(mind.engine_fragment(), Some(own), "healed and hurt again");

        // a stun in a reaction holds the move back until the mob is free
        let stunned = HeldEffects {
            control: Control {
                stunned: true,
                ..Control::default()
            },
            ..HeldEffects::default()
        };
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.reaction_action = Some(0);
        let in_stun = |now_ms| Surroundings {
            held: Some(&stunned),
            ..around(now_ms, SHARE)
        };
        mind.step(&ai, &mut at, &in_stun(STARTS_MS - 1));
        assert_eq!(mind.engine_fragment(), None, "stunned");
        mind.step(&ai, &mut at, &around(STARTS_MS, SHARE));
        assert_eq!(mind.engine_fragment(), Some(own), "free again");
        assert_eq!(mind.take_status_changes(), [(effect, EffectChange::On)]);

        // a move that plays goes on in a stun, with its markers
        let marks = mind.step(&ai, &mut at, &in_stun(STARTS_MS + 600));
        assert_eq!(marks.triggers, triggers[1..]);
        assert_eq!(mind.engine_fragment(), Some(own), "it plays on");
        assert_eq!(mind.take_status_changes(), [(marked, EffectChange::On)]);
        mind.step(&ai, &mut at, &in_stun(STARTS_MS + 900));
        assert_eq!(mind.take_status_changes(), [(marked, TAKEN_OFF)]);
    }

    /// The status effects of an attack that the tree plays (`frenzy` of the grunts, build
    /// 25810808): one branch holds for the whole attack, one while its marker is set (`Drink_Potion`).
    /// The leash reset's effect in it is left to the tree.
    #[test]
    fn an_attack_of_the_tree_gives_its_status_effects() {
        const MARKER_S: (f32, f32) = (0.4, 0.8);
        const STEP_MS: u64 = 33;
        const LONG_ENOUGH_MS: u64 = 2_500;
        let mut data = test_ai_data();
        let [frenzy, potion, reset, marker] =
            ["GruntFrenzy", "Potion", RESET_EFFECT, "DrinkPotion"]
                .map(|name| name_in(&mut data, name));
        let (clip, param) = (
            name_in(&mut data, NAMED_CLIP),
            name_in(&mut data, NAMED_CLIP_NAME),
        );
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let action = data.grids[0].action(task).expect("its action") as usize;
        let cage = &mut data.cage_actions[action];
        cage.variants[0].windows.push(ProcWindow {
            kind: clip,
            start_s: MARKER_S.0,
            end_s: Some(MARKER_S.1),
            params: vec![(param, marker)],
            shapes: Vec::new(),
        });
        cage.effects = [
            (CageCondition::True, frenzy),
            (CageCondition::True, reset),
            (CageCondition::Marker(marker), potion),
        ]
        .map(|(condition, effect)| EffectActivity {
            condition,
            on_enter: vec![(effect, true)],
            on_exit: vec![(effect, false)],
            removal: EffectRemoval::WHOLE,
        })
        .to_vec();
        let ai = test_ai_with(data, &[]);
        let ground = FlatGround(GROUND_Z);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let (mut at, mut started_ms, mut changes) = (START, None, Vec::new());
        for now_ms in (0..LONG_ENOUGH_MS).step_by(STEP_MS as usize) {
            mind.step(
                &ai,
                &mut at,
                &Surroundings {
                    now_ms,
                    seen: &[Seen {
                        entity: PLAYER,
                        position: east(1.0),
                        facing: None,
                    }],
                    ground: &ground,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: None,
                    paths: None,
                },
            );
            if started_ms.is_none() && mind.attacking() {
                started_ms = Some(now_ms);
            }
            changes.extend(
                mind.take_status_changes()
                    .into_iter()
                    .map(|change| (now_ms, change)),
            );
        }
        let started_ms = started_ms.expect("it attacks");
        let order: Vec<(NameId, EffectChange)> =
            changes.iter().map(|(_, change)| *change).collect();
        assert_eq!(
            order,
            [
                (frenzy, EffectChange::On),
                (potion, EffectChange::On),
                (potion, TAKEN_OFF),
                (frenzy, TAKEN_OFF)
            ]
        );
        for ((at_ms, _), wanted_s) in
            changes
                .iter()
                .zip([0.0, MARKER_S.0, MARKER_S.1, TEST_ATTACK_S])
        {
            let wanted_ms = started_ms + (wanted_s * MS_PER_SECOND_F32) as u64;
            assert!(
                (wanted_ms..=wanted_ms + 2 * STEP_MS).contains(at_ms),
                "{at_ms} for {wanted_ms}"
            );
        }
    }

    /// The death of a move comes on its start (`Despawn`), after its delay (`Death_Interact_End`)
    /// or at its end (`Attack_SelfExplode`), once.
    #[test]
    fn a_move_of_the_tree_kills_its_mob_when_its_death_is_due() {
        const STEP_MS: u64 = 33;
        const DELAY_S: f32 = 0.4;
        const LONG_ENOUGH_MS: u64 = 2_500;
        for (after_s, due_s) in [
            (Some(0.0), 0.0),
            (Some(DELAY_S), DELAY_S),
            (None, TEST_ATTACK_S),
        ] {
            let death = DeathActivity {
                after_s,
                clears_credit: true,
            };
            let mut data = test_ai_data();
            let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
            let action = data.grids[0].action(task).expect("its action") as usize;
            data.cage_actions[action].death = Some(death);
            let ai = test_ai_with(data, &[]);
            let ground = FlatGround(GROUND_Z);
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            let (mut at, mut started_ms, mut died_ms) = (START, None, None);
            for now_ms in (0..LONG_ENOUGH_MS).step_by(STEP_MS as usize) {
                mind.step(
                    &ai,
                    &mut at,
                    &Surroundings {
                        now_ms,
                        seen: &[Seen {
                            entity: PLAYER,
                            position: east(1.0),
                            facing: None,
                        }],
                        ground: &ground,
                        health_share: 1.0,
                        entity: 1,
                        mobs: &[],
                        held: None,
                        paths: None,
                    },
                );
                if started_ms.is_none() && mind.attacking() {
                    started_ms = Some(now_ms);
                }
                if let Some(taken) = mind.take_death() {
                    assert_eq!(taken, death);
                    died_ms = Some(now_ms);
                    break;
                }
            }
            let due_ms = started_ms.expect("it attacks") + (due_s * MS_PER_SECOND_F32) as u64;
            let died_ms = died_ms.expect("it dies");
            assert!(
                (due_ms..=due_ms + 2 * STEP_MS).contains(&died_ms),
                "{died_ms} for {due_ms}"
            );
            assert!(mind.take_death().is_none());
        }
    }

    /// A move that dies at its end (`Attack_PlagueBurst`) kills its mob too when a stagger cuts it,
    /// a move of the tree and one of the body. Before, one of the body killed nobody.
    #[test]
    fn a_cut_move_that_dies_at_its_end_kills_its_mob() {
        const HIT_MS: u64 = 100;
        const REACTION: (u64, u32) = (500, 1);
        let death = DeathActivity {
            after_s: None,
            clears_credit: false,
        };
        let mut data = test_ai_data();
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let action = data.grids[0].action(task).expect("its action");
        data.cage_actions[action as usize].death = Some(death);
        let ai = test_ai_with(data, &[]);
        let of = MoveOf::Tree {
            slot: Slot::default(),
            waited: false,
        };
        for of_tree in [true, false] {
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            if of_tree {
                mind.start_effects(&ai, (of, action), 0);
            } else {
                mind.reaction(&ai, START, 0, action, Some(HitFacts::default()));
            }
            mind.follow_effects(&ai, HIT_MS, None);
            assert_eq!(mind.take_death(), None, "it plays");
            mind.react(&ai, START, HIT_MS, REACTION);
            assert_eq!(mind.take_death(), Some(death), "of the tree: {of_tree}");
        }
    }

    /// The moves `Nearby2` to `Nearby4` of a Palatine guard, trimmed: each asks for a number of
    /// stacks of one effect and gives its own effect meanwhile. Retail: 23, 23 and 21 guards held
    /// the three.
    #[test]
    fn a_guard_gets_the_effect_of_the_stacks_it_holds() {
        use nw_formats::mannequin::ValueCompare;
        use std::collections::BTreeSet;

        const NEARBY: &str = "AI_PalatineGuards_NearbyCheck";
        const STEP_MS: u64 = 100;
        let mut data = test_ai_data();
        let mut name = |text: &str| {
            data.names.push(text.to_owned());
            u32::try_from(data.names.len() - 1).expect("name id")
        };
        let nearby = name(NEARBY);
        let guards = [
            (2, name("Fortify1")),
            (3, name("Fortify2")),
            (4, name("Fortify3")),
        ];
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let attack = data.grids[0].action(task).expect("its action") as usize;
        for (stacks, effect) in guards {
            let mut cage = data.cage_actions[attack].clone();
            let near = CageCondition::StatusEffect(nearby, Some((ValueCompare::Equal, stacks)));
            cage.action = effect;
            cage.completion = None;
            cage.variants.clear();
            cage.end_offset_s = None;
            cage.activation = Some(near.clone());
            cage.deactivation = Some(CageCondition::Not(Box::new(near)));
            cage.effects = vec![EffectActivity {
                condition: CageCondition::True,
                on_enter: vec![(effect, true)],
                on_exit: vec![(effect, false)],
                removal: EffectRemoval::WHOLE,
            }];
            let index = u32::try_from(data.cage_actions.len()).expect("action index");
            data.cage_actions.push(cage);
            data.grids[0].actions.push((effect, index));
        }
        let ai = test_ai_with(data, &[]);
        let ground = FlatGround(GROUND_Z);
        let mut at = START;
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut on = BTreeSet::new();
        let [(_, two), (_, three), (_, four)] = guards;
        for (step, (stacks, wanted)) in [
            (1, None),
            (2, Some(two)),
            (3, Some(three)),
            (4, Some(four)),
            (2, Some(two)),
            (1, None),
        ]
        .into_iter()
        .enumerate()
        {
            let held = HeldEffects {
                effects: vec![(NEARBY.to_owned(), stacks)],
                ..HeldEffects::default()
            };
            mind.step(
                &ai,
                &mut at,
                &Surroundings {
                    now_ms: step as u64 * STEP_MS,
                    seen: &[],
                    ground: &ground,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: Some(&held),
                    paths: None,
                },
            );
            for (effect, change) in mind.take_status_changes() {
                if change == EffectChange::On {
                    on.insert(effect);
                } else {
                    on.remove(&effect);
                }
            }
            assert_eq!(on, wanted.into_iter().collect(), "{stacks} stacks");
        }
    }

    /// An action that the engine starts by a status effect: `Catacombs_Despawn` kills its mob as
    /// it starts and never ends; `Weakpoint_Reaction` changes effects and ends with its fragment.
    #[test]
    fn a_move_that_the_engine_starts_gives_its_death_and_its_effects() {
        const WIPE: &str = "AI_Catacombs_Soulharvester_AddsWipe";
        const LENGTH_S: f32 = 1.0;
        const OFFSET_S: f32 = 0.1;
        const STARTS_MS: u64 = 33;
        const ENDS_MS: u64 = STARTS_MS + 900;
        let despawn = DeathActivity {
            after_s: Some(0.0),
            clears_credit: true,
        };
        let mut data = test_ai_data();
        let [wipe, enters, leaves, name] =
            [WIPE, "Enters", "Leaves", "Engine_Move"].map(|name| data.intern(name));
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let index = data.grids[0].action(task).expect("its action") as usize;
        let mut cage = data.cage_actions[index].clone();
        cage.action = name;
        cage.completion = None;
        cage.variants[0].length = FragmentLength::Seconds(LENGTH_S);
        cage.end_offset_s = Some(OFFSET_S);
        cage.activation = Some(CageCondition::StatusEffect(wipe, None));
        cage.deactivation = Some(CageCondition::Not(Box::new(CageCondition::True)));
        cage.death = Some(despawn);
        cage.effects = vec![EffectActivity {
            condition: CageCondition::True,
            on_enter: vec![(enters, true)],
            on_exit: vec![(leaves, true)],
            removal: EffectRemoval::WHOLE,
        }];
        let index = u32::try_from(data.cage_actions.len()).expect("action index");
        data.cage_actions.push(cage);
        data.grids[0].actions.push((name, index));
        let ai = test_ai_with(data, &[]);
        let wiped = HeldEffects {
            effects: vec![(WIPE.to_owned(), 1)],
            ..HeldEffects::default()
        };
        let ground = FlatGround(GROUND_Z);
        let mut at = START;
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut step = |now_ms, held| {
            mind.step(
                &ai,
                &mut at,
                &Surroundings {
                    now_ms,
                    seen: &[],
                    ground: &ground,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held,
                    paths: None,
                },
            );
            (mind.take_death(), mind.take_status_changes())
        };
        assert_eq!(step(0, None), (None, Vec::new()));
        assert_eq!(
            step(STARTS_MS, Some(&wiped)),
            (Some(despawn), vec![(enters, EffectChange::On)])
        );
        assert!(step(ENDS_MS - 1, None).1.is_empty(), "it plays");
        assert_eq!(step(ENDS_MS, None).1, [(leaves, EffectChange::On)]);
    }

    /// The orders of a move go out once as it starts, but not those of a branch that does not hold
    /// (`Leash` without `HasSummonedMinion`), and those of its death as it dies.
    #[test]
    fn a_move_and_a_death_give_their_orders_to_the_called_mobs() {
        const ON_START: u32 = 1;
        const WITH_MINIONS: u32 = 2;
        const ON_DEATH: u32 = 3;
        const ON_HIT: u32 = 4;
        const REACTION_MS: u64 = 400;
        const HIT_POWER: u32 = 1;
        const STEP_MS: u64 = 33;
        const LONG_ENOUGH_MS: u64 = 2_500;
        let mut data = test_ai_data();
        let [minions, death, reaction] =
            ["HasSummonedMinion", DEATH_ALIAS, REACTION_ALIAS].map(|name| name_in(&mut data, name));
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let action = data.grids[0].action(task).expect("its action") as usize;
        data.cage_actions[action].orders = vec![
            (CageCondition::True, ON_START),
            (CageCondition::Tag(minions), WITH_MINIONS),
        ];
        for (name, order) in [(death, ON_DEATH), (reaction, ON_HIT)] {
            let mut gives = data.cage_actions[action].clone();
            gives.action = name;
            gives.orders = vec![(CageCondition::True, order)];
            let index = u32::try_from(data.cage_actions.len()).expect("action index");
            data.cage_actions.push(gives);
            data.grids[0].actions.retain(|(known, _)| *known != name);
            data.grids[0].actions.push((name, index));
        }
        data.grids[0].aliases = vec![(reaction, reaction), (death, death)];
        data.grids[0].aliases.sort_unstable();
        let ai = test_ai_with(data, &[]);
        let ground = FlatGround(GROUND_Z);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let (mut at, mut given) = (START, Vec::new());
        for now_ms in (0..LONG_ENOUGH_MS).step_by(STEP_MS as usize) {
            mind.step(
                &ai,
                &mut at,
                &Surroundings {
                    now_ms,
                    seen: &[Seen {
                        entity: PLAYER,
                        position: east(1.0),
                        facing: None,
                    }],
                    ground: &ground,
                    health_share: 1.0,
                    entity: 1,
                    mobs: &[],
                    held: None,
                    paths: None,
                },
            );
            let orders = mind.take_orders();
            assert!(orders.is_empty() || mind.attacking(), "as it starts");
            given.extend(orders);
        }
        assert_eq!(given, [ON_START]);
        // the reaction to a hit has its orders too (`isabella_reaction.actionlist`)
        mind.react(&ai, at, LONG_ENOUGH_MS, (REACTION_MS, HIT_POWER));
        mind.follow_effects(&ai, LONG_ENOUGH_MS, None);
        assert_eq!(mind.take_orders(), [ON_HIT]);
        mind.died(&ai, at, LONG_ENOUGH_MS + REACTION_MS);
        assert_eq!(mind.take_orders(), [ON_DEATH]);
    }

    /// `ExplosiveReaction` and `Death` of `bomber_reaction.actionlist` (build 25810808), with the
    /// clip that casts its blast at 0.5 s. Retail: 96 of 96 plays, 1.30 to 1.46 s long, then the
    /// fall.
    #[test]
    fn a_bomber_hit_from_behind_blows_up_and_then_falls() {
        const ENDS_MS: u64 = 1_367;
        const BLAST_MS: u64 = 500;
        const DIES_MS: u64 = 33;
        const STAGGER: f32 = 20.0;
        let mut data = test_bomber_ai_data();
        let fragment = name_in(&mut data, "r_Explosive_B");
        let lit = std::mem::take(&mut data.archetypes[0].default_tags);
        let first = u32::try_from(data.cage_actions.len() - 2).expect("action index");
        let unlit = test_ai_with(data.clone(), &[]);
        data.archetypes[0].default_tags = lit;
        let ai = test_ai_with(data, &[]);
        let ground = FlatGround(GROUND_Z);
        let beside = |north_m: f32| Position {
            y: START.y + north_m,
            ..START
        };
        let (ahead, behind) = (beside(2.0), beside(-2.0));
        let hit = |ai: &MobAi, mind: &mut TreeMind, from| {
            assert_eq!(
                mind.grit_hit(ai, (START, Some(from)), 0, STAGGER, None),
                None
            );
            mind.start_hit_move(ai, (START, from), 0, None);
            mind.engine_fragment()
        };
        let bomber = |ai: &MobAi| TreeMind::new(ai, 0, START, 0.0, 1, None).expect("a tree");

        let not_lit = hit(&unlit, &mut bomber(&unlit), behind);
        assert_eq!(not_lit, None, "its fuse is not lit");
        let mut mind = bomber(&ai);
        assert_eq!(hit(&ai, &mut mind, ahead), None, "from ahead");
        assert_eq!(hit(&ai, &mut mind, behind), Some(fragment));
        let death = mind.take_death().expect("the move kills it");
        assert!(!death.clears_credit, "the player gets it");
        mind.died(&ai, START, DIES_MS);
        assert!(mind.plays_last_move());
        assert_eq!(mind.shown().map(|shown| shown.action), Some(first));
        let mut at = START;
        let mut step = |mind: &mut TreeMind, now_ms| {
            let casts = mind.step_last_move(&ai, (1, &mut at), &ground, now_ms);
            let spells: Vec<String> = casts.into_iter().map(|cast| cast.spell).collect();
            (spells, at)
        };
        assert_eq!(step(&mut mind, BLAST_MS - 1).0, Vec::<String>::new());
        let (spells, blast_at) = step(&mut mind, BLAST_MS);
        assert_eq!(spells, [TEST_BLAST_SPELL]);
        assert!(blast_at.y > START.y + 1.0, "its fall goes on: {blast_at:?}");
        step(&mut mind, ENDS_MS - 1);
        assert!(mind.plays_last_move());
        step(&mut mind, ENDS_MS);
        assert!(!mind.plays_last_move(), "now it falls");
        assert_eq!(mind.shown(), None);

        // a hit that kills it starts the move too; without a move it falls at once
        let mut mind = bomber(&ai);
        hit(&ai, &mut mind, behind);
        mind.died(&ai, START, 0);
        assert!(mind.plays_last_move());
        let mut mind = bomber(&ai);
        mind.died(&ai, START, 0);
        assert!(!mind.plays_last_move());
    }

    /// `corrupted_legion_general_crassus_boss` has the alias `Death` on `Death_KillMinions` alone,
    /// other kinds have it on two moves. Retail: the first dies with its own in 245 of 245 deaths,
    /// the others with `Death` in 4,183 of 4,183.
    #[test]
    fn a_mob_dies_with_the_first_move_that_has_the_alias() {
        const KILL_MINIONS: u32 = 7;
        const MOVES: [&str; 2] = [DEATH_ALIAS, "Death_KillMinions"];
        for (aliased, orders) in [(&MOVES[..], vec![]), (&MOVES[1..], vec![KILL_MINIONS])] {
            let mut data = test_ai_data();
            let [death, kill_minions] = MOVES.map(|name| name_in(&mut data, name));
            assert!(death < kill_minions, "in the order of the grid");
            let first = u32::try_from(data.cage_actions.len()).expect("action index");
            let mut plain = data.cage_actions[0].clone();
            plain.orders = Vec::new();
            let calls = nw_ai::data::CageAction {
                orders: vec![(CageCondition::True, KILL_MINIONS)],
                ..plain.clone()
            };
            data.cage_actions.extend([plain, calls]);
            data.grids[0].actions = vec![(death, first), (kill_minions, first + 1)];
            let names = [death, kill_minions].into_iter();
            data.grids[0].aliases = names
                .filter(|name| aliased.contains(&data.names[*name as usize].as_str()))
                .map(|name| (name, death))
                .collect();
            let ai = test_ai_with(data, &[]);
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.died(&ai, START, 0);
            assert_eq!(mind.take_orders(), orders, "{aliased:?}");
        }
    }

    /// `Meatbag_Consume_Intro` of build 25810808. Retail: the call of a vampire cuts the attack
    /// of the meatbag, its next action came 0.01 to 0.23 s later in 33 of 35 calls, and the call
    /// starts the move once.
    #[test]
    fn a_called_mob_breaks_off_its_attack_and_goes_on_in_the_next_step() {
        use nw_ai::value::{CompareOp, Condition, Param};
        const STEP_MS: u64 = 33;
        const NOT_CALLED: Value = Value::Int(0);
        let mut data = test_ai_data();
        let [intro, sequence, communicator] = [
            "Meatbag_Consume_Intro",
            "AI_Upyr_Meatbag_ConsumeSequence",
            COMMUNICATOR_FACT,
        ]
        .map(|name| name_in(&mut data, name));
        data.keys.push(communicator);
        let key = data.key(COMMUNICATOR_FACT).expect("the fact");
        let index = u32::try_from(data.cage_actions.len()).expect("action index");
        let mut cage = data.cage_actions[0].clone();
        cage.action = intro;
        cage.fragment = intro;
        cage.activation = Some(CageCondition::Fact(Condition {
            left: Param {
                key: Some(key),
                value: Some(NOT_CALLED),
            },
            op: CompareOp::NotEqual,
            right: Param::literal(NOT_CALLED),
            auto_plan: false,
            allow_dynamic_scaling: false,
        }));
        cage.own_move = true;
        cage.gives_way = true;
        cage.effects = vec![EffectActivity {
            condition: CageCondition::True,
            on_enter: vec![(sequence, true)],
            on_exit: Vec::new(),
            removal: EffectRemoval::WHOLE,
        }];
        data.cage_actions.push(cage);
        let grid = data.archetypes[0].grid.expect("a grid") as usize;
        data.grids[grid].actions.push((intro, index));
        let ai = test_ai_with(data, &[]);
        let ground = FlatGround(GROUND_Z);
        let called = HeldEffects {
            effects: vec![(CALLED_EFFECT.to_owned(), 1)],
            ..HeldEffects::default()
        };
        let seen = [Seen {
            entity: PLAYER,
            position: east(1.0),
            facing: None,
        }];
        let around = |now_ms, held| Surroundings {
            now_ms,
            seen: &seen,
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held,
            paths: None,
        };
        let shown = |mind: &TreeMind| mind.shown().map(|shown| shown.action);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let (mut at, mut now_ms) = (START, 0);
        while !mind.attacking() {
            mind.step(&ai, &mut at, &around(now_ms, None));
            assert_ne!(shown(&mind), Some(index), "nobody called it");
            now_ms += STEP_MS;
            assert!(now_ms < 5_000, "it attacks");
        }
        mind.step(&ai, &mut at, &around(now_ms, Some(&called)));
        assert_eq!(shown(&mind), Some(index), "in the step of the call");
        assert!(!mind.attacking(), "its attack is cut");
        assert_eq!(mind.take_status_changes(), [(sequence, EffectChange::On)]);
        for _ in 0..20 {
            now_ms += STEP_MS;
            mind.step(&ai, &mut at, &around(now_ms, Some(&called)));
            assert_ne!(shown(&mind), Some(index), "once, and the tree goes on");
        }
        assert!(mind.take_status_changes().is_empty());
    }

    /// retail recording 1010: the Heiress of the raid played `Intro` for 6.6 s, then her loop
    /// `Idle` with no gap, and her tree did nothing until her script let her go
    #[test]
    fn a_called_move_plays_at_once_and_the_loop_after_it_holds_the_mob() {
        use super::test_support::{test_ai_with, test_stagger_ai_data};
        const INTRO: &str = "Intro_CAGE_Task";
        const IDLE: &str = "Idle_CAGE_Task";
        const INTRO_S: f32 = 7.0;
        const OFFSET_S: f32 = 0.4;
        const INTRO_MS: u64 = 6_600;
        const LONG_MS: u64 = 60_000;
        let mut data = test_stagger_ai_data();
        let grid = data.archetypes[0].grid.expect("a grid") as usize;
        let [intro, idle] = [
            (INTRO, FragmentLength::Seconds(INTRO_S)),
            (IDLE, FragmentLength::Loops),
        ]
        .map(|(text, length)| {
            data.names.push(text.to_owned());
            let name = u32::try_from(data.names.len() - 1).expect("name id");
            let index = u32::try_from(data.cage_actions.len()).expect("action index");
            let mut cage = data.cage_actions[0].clone();
            cage.action = name;
            cage.fragment = name;
            cage.fragment_cases = Vec::new();
            cage.variants = vec![FragmentVariant {
                tags: Vec::new(),
                frag_tags: Vec::new(),
                length,
                windows: Vec::new(),
                root_motion: None,
            }];
            cage.end_offset_s = Some(OFFSET_S);
            data.cage_actions.push(cage);
            data.grids[grid].actions.push((name, index));
            name
        });
        let ai = test_ai_with(data, &[]);
        let ground = FlatGround(GROUND_Z);
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &[],
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        let mut at = START;
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        assert!(!mind.call_moves(&ai, &["No_Such_Move"], None, (false, false)));
        assert!(mind.call_moves(&ai, &[INTRO, IDLE], None, (false, false)));
        mind.step(&ai, &mut at, &around(0));
        assert_eq!(mind.engine_fragment(), Some(intro));
        assert!(mind.holds_stagger(&ai, 0, None), "no hit reels it");
        mind.step(&ai, &mut at, &around(INTRO_MS - 1));
        assert_eq!(mind.engine_fragment(), Some(intro));
        mind.step(&ai, &mut at, &around(INTRO_MS));
        assert_eq!(mind.engine_fragment(), Some(idle), "with no gap");
        mind.step(&ai, &mut at, &around(LONG_MS));
        assert_eq!(mind.engine_fragment(), Some(idle), "a loop has no end");
        assert_eq!(at, START, "it stands");

        // a new call takes the place of the loop, and then the tree is free
        assert!(mind.call_moves(&ai, &[INTRO], None, (false, true)));
        mind.step(&ai, &mut at, &around(LONG_MS + 1));
        assert_eq!(mind.engine_fragment(), Some(intro));
        mind.step(&ai, &mut at, &around(LONG_MS + 1 + INTRO_MS));
        assert_eq!(mind.engine_fragment(), None);
        assert!(mind.state.call.is_none(), "free");

        // no moves and free: the loop ends at once
        assert!(mind.call_moves(&ai, &[IDLE], None, (false, false)));
        mind.step(&ai, &mut at, &around(2 * LONG_MS));
        assert_eq!(mind.engine_fragment(), Some(idle));
        assert!(mind.call_moves(&ai, &[], None, (false, true)));
        mind.step(&ai, &mut at, &around(2 * LONG_MS + 1));
        assert_eq!(mind.engine_fragment(), None);
        assert!(mind.state.call.is_none());
    }

    /// One retail guard sequence: the attacker's weapon, its blocked hits (seconds after the
    /// first, raw stamina loss) and the hit that broke the guard.
    type GuardSequence = (&'static str, &'static [(f32, f32)], Option<usize>);

    /// Retail blocked hits on a fresh guard, each as (seconds after the first, the attacker's
    /// weapon `BlockStaminaDamage` x the attack row's `BlockStaminaDmgMod`), and the hit whose
    /// fall of the block was a guard break (the block fell with it and stayed down 7 s or more,
    /// or the mob died first), `None` when the block stayed up 0.3 s or more after the last hit.
    /// Observed (blocksweep and attackseq over the 45 ledgers with breaks; the hit's attack is
    /// the attacker's last slayer start within 1.5 s before it: a release start is a light, a
    /// hold start a charged attack).
    const RETAIL_GUARD_SEQUENCES: [GuardSequence; 6] = [
        // Playthrough_Part_07 interest 110, a rapier (28): six lights (0.4), then the charged
        // attack (2.4) at 1753.22 s.
        (
            "rapier",
            &[
                (0.0, 28.0 * 0.4),
                (0.22, 28.0 * 0.4),
                (0.75, 28.0 * 0.4),
                (2.42, 28.0 * 0.4),
                (2.97, 28.0 * 0.4),
                (3.19, 28.0 * 0.4),
                (4.18, 28.0 * 2.4),
            ],
            Some(6),
        ),
        // Playthrough_Part_04 interest 62, a sword (36): four lights (`1H_Sword_Attack1` of the
        // player damage table, 0.4), then the charged attack (2.4) at 104.76 s.
        (
            "sword",
            &[
                (0.0, 36.0 * 0.4),
                (3.86, 36.0 * 0.4),
                (4.29, 36.0 * 0.4),
                (4.76, 36.0 * 0.4),
                (7.15, 36.0 * 2.4),
            ],
            Some(4),
        ),
        // Playthrough_Part_16 interest 57, a flail (39): four lights (0.4), then the charged
        // attack (2.0) at 153.37 s.
        (
            "flail",
            &[
                (0.0, 39.0 * 0.4),
                (0.6, 39.0 * 0.4),
                (4.79, 39.0 * 0.4),
                (5.43, 39.0 * 0.4),
                (8.16, 39.0 * 2.0),
            ],
            Some(4),
        ),
        // Playthrough_Part_06 interest 118, a great sword (60): its charged attack (1.85) at
        // 3749.52 s.
        ("great sword", &[(0.0, 60.0 * 1.85)], Some(0)),
        // Playthrough_Part_01 interest 58, a hatchet (30): seven lights (0.4) from 4040.47 s; the
        // regen between them holds the guard until the seventh.
        (
            "hatchet run",
            &[
                (0.0, 30.0 * 0.4),
                (0.46, 30.0 * 0.4),
                (0.89, 30.0 * 0.4),
                (1.43, 30.0 * 0.4),
                (2.79, 30.0 * 0.4),
                (3.36, 30.0 * 0.4),
                (5.03, 30.0 * 0.4),
            ],
            Some(6),
        ),
        // Playthrough_Part_01 interest 76, a hatchet (30): three lights (0.4) from 2390.95 s;
        // the block stayed up.
        (
            "hatchet",
            &[(0.0, 30.0 * 0.4), (0.47, 30.0 * 0.4), (0.91, 30.0 * 0.4)],
            None,
        ),
    ];

    /// A blocked hit takes [`nw_content::combat::MOB_GUARD_STAMINA_SHARE`] of the attacker's
    /// weapon `BlockStaminaDamage` x the row's `BlockStaminaDmgMod`, and the guard regains its
    /// stamina at 2 per second between them: the six retail sequences break where retail broke,
    /// the hatchet run at its seventh light (Observed: the guard's ALC child 44 of each run gives
    /// the same loss and regen, [`MobGuard::regen_per_s`]).
    #[test]
    fn the_retail_blocked_hits_break_the_guard_where_retail_broke() {
        const STEP_MS: u64 = 50;
        const MS_PER_S: f32 = 1_000.0;
        let ai = test_ai(&[]);
        let ground = FlatGround(GROUND_Z);
        let around = |now_ms| Surroundings {
            now_ms,
            seen: &[],
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        };
        for (weapon, hits, broken_at) in RETAIL_GUARD_SEQUENCES {
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.set_guard(GUARD);
            let mut at = START;
            let mut now_ms = 0;
            mind.step(&ai, &mut at, &around(now_ms));
            let mut broken = None;
            for (index, (after_s, loss)) in hits.iter().enumerate() {
                let hit_ms = (after_s * MS_PER_S).round() as u64;
                while now_ms + STEP_MS <= hit_ms {
                    now_ms += STEP_MS;
                    mind.step(&ai, &mut at, &around(now_ms));
                }
                if mind.guard_hit(&ai, at, hit_ms, *loss) == Some(GuardHit::Broken) {
                    broken = Some(index);
                    break;
                }
            }
            assert_eq!(broken, broken_at, "the {weapon}'s sequence");
        }
    }

    /// A guard regains its stamina at its plain regen (2 per second for 2 per 1 s and for the
    /// `Inquisitor_Warden` 2 per 0 s, a `Dungeon` guard of 200 too) and `1 +` the held
    /// `StaminaRate` times it while the world holds status effects on the mob
    /// (`AI_EvilKnight_Rally` 5: 12 per second, a segment of 5 points in 0.417 s).
    #[test]
    fn a_guard_regains_its_stamina_at_its_plain_or_held_rate() {
        const STEP_MS: u64 = 100;
        const STEPS: u64 = 10;
        const SPENT: f32 = 40.0;
        const RALLY_RATE: f32 = 5.0;
        const DUNGEON_STAMINA_MOD: f64 = 4.0;
        let ai = test_ai(&[]);
        let ground = FlatGround(GROUND_Z);
        let rally = HeldEffects {
            stamina_rate: RALLY_RATE,
            ..HeldEffects::default()
        };
        let warden = MobGuard::of((75, 75, 2, 0), 1).expect("a guard");
        let dungeon = GUARD.in_category(DUNGEON_STAMINA_MOD);
        for (guard, held, per_s) in [
            (GUARD, None, 2.0),
            (warden, None, 2.0),
            (dungeon, None, 2.0),
            (GUARD, Some(&rally), 12.0),
        ] {
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.set_guard(guard);
            let mut at = START;
            let around = |now_ms| Surroundings {
                now_ms,
                seen: &[],
                ground: &ground,
                health_share: 1.0,
                entity: 1,
                mobs: &[],
                held,
                paths: None,
            };
            mind.step(&ai, &mut at, &around(0));
            assert_eq!(mind.guard_hit(&ai, at, 0, SPENT), Some(GuardHit::Held));
            let after_hit = mind.guard_stamina().expect("a guard");
            for step in 1..=STEPS {
                mind.step(&ai, &mut at, &around(step * STEP_MS));
            }
            let regained = mind.guard_stamina().expect("a guard") - after_hit;
            assert!(
                (regained - per_s).abs() < 1e-3,
                "{guard:?} {held:?}: {regained} in 1 s"
            );
        }
    }

    /// A stunned mob that plays no reaction neither perceives, moves nor thinks; a root holds it
    /// in place while it thinks.
    #[test]
    fn a_stun_holds_the_tree_and_a_root_holds_the_body() {
        let ai = test_ai(&[]);
        let ground = FlatGround(GROUND_Z);
        let seen = [Seen {
            entity: 7,
            position: east(1.0),
            facing: None,
        }];
        let around = |held| Surroundings {
            now_ms: 0,
            seen: &seen,
            ground: &ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held,
            paths: None,
        };
        let stunned = HeldEffects {
            control: Control {
                stunned: true,
                ..Control::default()
            },
            ..HeldEffects::default()
        };
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let thought = mind.step(&ai, &mut at, &around(Some(&stunned)));
        assert!(!thought.ticked && thought.acquired.is_none(), "{thought:?}");
        let thought = mind.step(&ai, &mut at, &around(None));
        assert!(thought.ticked && thought.acquired == Some(7));
    }

    /// A tree's `ExecuteSpawn` (retail `medusa_minionsummon_attackbehavior` `Spawn_Boar`:
    /// `Count` 1, `TargetPosBlackboardKey` unset) gives the sim a summon of its slice at the
    /// mob.
    #[test]
    fn an_execute_spawn_node_summons_its_slice() {
        const SLICE: [u8; ASSET_ID_LEN] = [3; ASSET_ID_LEN];
        const COUNT: i64 = 2;
        let mut data = test_ai_data();
        let node = u32::try_from(data.nodes.len()).expect("node id");
        data.nodes.push(nw_ai::node::Node {
            name: 0,
            utility: 1.0,
            interruptable: true,
            kind: NodeKind::ExecuteSpawn {
                slice: nw_ai::node::AssetRef {
                    guid: SLICE,
                    hint: None,
                },
                alias: None,
                count: Param::literal(Value::Int(COUNT)),
                position_key: None,
                use_owner_rotation: true,
            },
        });
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut thought = Thought::default();
        mind.apply(
            &ai,
            START,
            0,
            vec![Command::Action {
                node,
                target_index: None,
            }],
            &mut thought,
            Others::NONE,
        );
        assert_eq!(
            thought.summons,
            [Summon {
                asset: SLICE,
                count: 2,
                at: None,
            }]
        );
    }

    #[test]
    fn a_ring_pick_lands_within_its_range_and_angles() {
        const RANGE: (f32, f32) = (3.0, 6.0);
        const PICKS: u64 = 200;
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let ground = FlatGround(GROUND_Z);
        let value = |metres: f32| Param::literal(Value::Float(metres));
        // The wander's straight pick: from the spawn, away from the mob, 310 to 50 degrees.
        let params = SelectPositionParams {
            origin: PositionType::SpawnPosition,
            anchor: PositionType::Own,
            direction: Param::literal(Value::Int(ANCHOR_TO_ORIGIN)),
            start_angle_param: value(310.0),
            stop_angle_param: value(50.0),
            range_min_param: value(RANGE.0),
            range_max_param: value(RANGE.1),
            max_attempts_param: Param::literal(Value::Int(5)),
            ..test_support::exact_pick()
        };
        let at = Position {
            y: START.y - 1.0,
            ..START
        };
        for seed in 0..PICKS {
            let mut view = mind.state.view(&ai, at, 0, false);
            view.ground = Some(&ground);
            view.picks = Cell::new(Rng48::new(seed));
            let point = view
                .select_position(&params, &NoBoard)
                .map(position_of)
                .expect("a point");
            let distance = point.horizontal_distance(START);
            assert!((RANGE.0..=RANGE.1 + 1e-3).contains(&distance), "{distance}");
            // Away from the mob (south of the spawn): north of it, within 50 degrees.
            let bearing = yaw_toward(START, point).to_degrees();
            assert!(bearing.abs() <= 50.0 + 1e-3, "{bearing}");
            assert_eq!(point.z, GROUND_Z);
        }
    }

    /// the boar's `RunToTarget`: 1.5 to 2 m from the player, 300 to 60 degrees
    #[test]
    fn a_run_at_the_target_goes_for_the_middle_of_its_arc() {
        const RANGE: (f32, f32) = (1.5, 2.0);
        const PICKS: u64 = 200;
        const STRAIGHT_DEG: f32 = 0.1;
        const PLAYER_M: f32 = 6.0;
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let ground = FlatGround(GROUND_Z);
        let value = |number: f32| Param::literal(Value::Float(number));
        // the widest angle between the picked places and the straight way in
        let widest = |origin, favor_middle_angle| {
            let params = SelectPositionParams {
                origin,
                anchor: PositionType::Own,
                start_angle: value(300.0),
                stop_angle: value(60.0),
                favor_middle_angle,
                range_min: value(RANGE.0),
                range_max: value(RANGE.1),
                ..test_support::exact_pick()
            };
            let at = east(PLAYER_M);
            (0..PICKS)
                .map(|seed| {
                    let mut view = mind.state.view(&ai, at, 0, false);
                    view.ground = Some(&ground);
                    view.target = Some(TargetView {
                        position: START,
                        distance_m: PLAYER_M,
                        angle_deg: 0.0,
                        visible: true,
                        reachable: true,
                        facing: None,
                    });
                    view.picks = Cell::new(Rng48::new(seed));
                    let point = view
                        .select_position(&params, &NoBoard)
                        .map(position_of)
                        .expect("a point");
                    let off_m = point.horizontal_distance(START);
                    assert!(
                        (RANGE.0 - 1e-3..=RANGE.1 + 1e-3).contains(&off_m),
                        "{off_m}"
                    );
                    yaw_gap(yaw_toward(START, at), yaw_toward(START, point))
                        .to_degrees()
                        .abs()
                })
                .fold(0.0, f32::max)
        };
        assert!(widest(PositionType::Target, true) < STRAIGHT_DEG);
        assert!(widest(PositionType::Target, false) > 50.0);
        assert!(widest(PositionType::SpawnPosition, true) > 50.0);
    }

    /// The surroundings of one step: player 7 at `player` on `ground`.
    fn alone_with<'a>(
        now_ms: u64,
        seen: &'a [Seen],
        ground: &'a (dyn Ground + Sync),
    ) -> Surroundings<'a> {
        Surroundings {
            now_ms,
            seen,
            ground,
            health_share: 1.0,
            entity: 1,
            mobs: &[],
            held: None,
            paths: None,
        }
    }

    /// A held target has a `Target_Score` above the prey trees' bars (`> 0`, `>= 0.05`); a mob
    /// without a target has none.
    #[test]
    fn a_held_target_has_a_score_and_no_target_none() {
        const PREY_BAR: f32 = 0.05;
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut view = mind.state.view(&ai, START, 0, false);
        assert_eq!(view.engine_value(EngineKey::TargetScore), None);
        view.target = Some(TargetView {
            position: east(5.0),
            distance_m: 5.0,
            angle_deg: 0.0,
            visible: true,
            reachable: true,
            facing: None,
        });
        let score = view
            .engine_value(EngineKey::TargetScore)
            .and_then(Value::as_number)
            .expect("a score");
        assert!(score >= f64::from(PREY_BAR), "{score}");
    }

    /// A target out of reach at its first sight is unreachable since its pick, not since the
    /// sim's start (live 2026-11-12: the risen of archetype 530 went home at once).
    #[test]
    fn the_unreachable_time_of_a_new_target_counts_from_its_pick() {
        const LATE_MS: u64 = 3_600_000;
        let ai = test_ai(&[]);
        let seen = [Seen {
            entity: 7,
            position: east(5.0),
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        mind.step(&ai, &mut at, &alone_with(LATE_MS, &seen, &Wall));
        assert_eq!(
            mind.target(),
            Some(7),
            "it takes the player behind the wall"
        );
        assert_eq!(mind.state.reachable_ms, Some(LATE_MS));
    }

    /// A target within [`CLOSE_TARGET_M`] stays reachable whatever the floor check says (the
    /// `1434_0103` dryad went home from the bot 0.3 to 1.8 m away); one farther behind the wall
    /// is not reachable after its pick.
    #[test]
    fn a_close_target_is_reachable_behind_a_wall() {
        const FIRST_MS: u64 = 1_000;
        const LATER_MS: u64 = 9_000;
        let ai = test_ai(&[]);
        let close = [Seen {
            entity: 7,
            position: east(1.0),
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        mind.step(&ai, &mut at, &alone_with(FIRST_MS, &close, &Wall));
        mind.step(&ai, &mut at, &alone_with(LATER_MS, &close, &Wall));
        assert_eq!(mind.target(), Some(7));
        assert_eq!(mind.state.reachable_ms, Some(LATER_MS), "still reachable");
        let far = [Seen {
            entity: 7,
            position: east(CLOSE_TARGET_M + 2.0),
            facing: None,
        }];
        let mut behind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut there = START;
        behind.step(&ai, &mut there, &alone_with(FIRST_MS, &far, &Wall));
        behind.step(&ai, &mut there, &alone_with(LATER_MS, &far, &Wall));
        assert_eq!(behind.state.reachable_ms, Some(FIRST_MS), "only its pick");
    }

    /// retail (889, 1792084668329): the three weak points of the ice boss came out here, turned as
    /// he is, 2.533 s into his move; his size is 0.8 of his slice, and the boss's own place is from
    /// the first of them
    #[test]
    fn the_clips_of_a_move_bring_their_things_to_the_places_of_its_slice() {
        const BOSS: Position = Position {
            x: 876.93,
            y: 868.95,
            z: 236.73,
        };
        const SCALE: f32 = 0.8;
        // the turn of each card, 0.983 and 0.185
        const YAW_RAD: f32 = 2.7695;
        const PLACES: [[f32; 3]; 4] = [
            [3.0, 6.95, 25.57],
            [11.0, 2.0, 28.0],
            [-7.0, 6.0, 26.0],
            [0.0, -7.0, 26.0],
        ];
        const RETAIL: [[f32; 3]; 3] = [
            [868.14, 870.66, 259.15],
            [872.67, 864.64, 257.19],
            [880.39, 862.44, 257.55],
        ];
        const AT_S: f32 = 2.533;
        const AT_MS: u64 = 2_533;
        const NEAR_M: f32 = 0.05;
        const TARGET: Position = Position {
            x: 880.0,
            y: 850.0,
            z: 230.0,
        };
        const WEAK_POINT: [u8; ASSET_ID_LEN] = [3; ASSET_ID_LEN];
        let mut data = test_ai_data();
        let slice = name_in(
            &mut data,
            "slices/characters/spellslices/seasons/season_04/ice_torso_boss_weakpoint_3.dynamicslice",
        );
        let other = name_in(&mut data, "slices/hound.dynamicslice");
        let mut clip = |slice, place: &str, on_clients: &str, target: &str| ProcWindow {
            kind: name_in(&mut data, SPAWN_SLICE_CLIP),
            start_s: AT_S,
            end_s: None,
            params: vec![
                (name_in(&mut data, SPAWN_SLICE_PARAM), slice),
                (
                    name_in(&mut data, SPAWN_SLICE_PLACE),
                    name_in(&mut data, place),
                ),
                (
                    name_in(&mut data, SPAWN_SLICE_ON_CLIENTS),
                    name_in(&mut data, on_clients),
                ),
                (
                    name_in(&mut data, SPAWN_SLICE_AREA),
                    name_in(&mut data, if place == "-1" { "false" } else { PARAM_TRUE }),
                ),
                (
                    name_in(&mut data, SPAWN_SLICE_TARGET),
                    name_in(&mut data, target),
                ),
            ],
            shapes: Vec::new(),
        };
        let clips = [
            clip(slice, "1", "false", ""),
            clip(slice, "0", "false", ""),
            clip(slice, "2", "false", ""),
            // a creature, one that the clients make and one with no place
            clip(other, "1", "false", ""),
            clip(slice, "3", "true", ""),
            clip(slice, "4", "false", ""),
            clip(slice, "-1", "false", ""),
            // `Focus_Eruption` of the mammoth
            clip(slice, "-1", "false", "target_pos"),
        ];
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let action = data.grids[0].action(task).expect("its action");
        data.cage_actions[action as usize].variants[0]
            .windows
            .extend(clips);
        data.brought_things = vec![nw_ai::data::BroughtThings {
            archetype: 0,
            slices: vec![(slice, WEAK_POINT)],
            places: PLACES.map(|at| BroughtPlace { at, yaw_rad: 0.0 }).to_vec(),
        }];
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, BOSS, YAW_RAD, 1, None).expect("a tree");
        mind.set_scale(SCALE);
        mind.state.target_at = Some(TARGET);
        let cage = ai.cage_action(action).expect("the attack");
        mind.state.open_windows(&ai, &[], cage, 0, None, false);
        let mut things = |now_ms| {
            let mut thought = Thought::default();
            mind.state
                .fire_windows(&ai, (0, BOSS), now_ms, None, &mut thought);
            thought.things
        };
        assert_eq!(things(AT_MS - 1), []);
        let came = things(AT_MS);
        assert_eq!(came.len(), RETAIL.len() + 2);
        // the one without the area spawner and the one at the target
        let [.., last, root] = came[..] else {
            panic!("{came:?}");
        };
        assert_eq!((last.at, last.yaw_rad), (BOSS, YAW_RAD));
        assert_eq!(root.at, TARGET);
        for (thing, [x, y, z]) in came.iter().zip(RETAIL) {
            assert_eq!((thing.asset, thing.yaw_rad), (WEAK_POINT, YAW_RAD));
            let off = [thing.at.x - x, thing.at.y - y, thing.at.z - z];
            assert!(off.iter().all(|m| m.abs() < NEAR_M), "{off:?}");
        }
    }

    /// `Mage_Arcane_Shield` holds its shield from 0.5 to 3.1 s (`DespawnOnExit`); the shields of
    /// retail stood 2.55 to 2.60 s. one that a hit breaks goes as its slice says, and the mob plays
    /// what the clip names
    #[test]
    fn a_thing_that_a_clip_holds_goes_with_it() {
        const SHIELD: [u8; ASSET_ID_LEN] = [5; ASSET_ID_LEN];
        const FROM_S: f32 = 0.5;
        const FROM_MS: u64 = 500;
        const TO_S: f32 = 3.1;
        const RETAIL_MS: std::ops::RangeInclusive<u64> = 2_550..=2_600;
        let mut data = test_ai_data();
        let params = [
            (
                SPAWN_SLICE_PARAM,
                "slices/characters/auras/mage_arcane_shield.dynamicslice",
            ),
            (SPAWN_SLICE_AREA, "false"),
            (SPAWN_SLICE_PLACE, "-1"),
            (SPAWN_SLICE_ENDS, PARAM_TRUE),
            (SPAWN_SLICE_BREAKS, TEST_ATTACK_TASK),
        ]
        .map(|(name, value)| (name_in(&mut data, name), name_in(&mut data, value)));
        let clip = ProcWindow {
            kind: name_in(&mut data, SPAWN_SLICE_CLIP),
            start_s: FROM_S,
            end_s: Some(TO_S),
            params: params.to_vec(),
            shapes: Vec::new(),
        };
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let action = data.grids[0].action(task).expect("its action");
        data.brought_things = vec![nw_ai::data::BroughtThings {
            archetype: 0,
            slices: vec![(params[0].1, SHIELD)],
            places: Vec::new(),
        }];
        data.cage_actions[action as usize].variants[0].windows = vec![clip];
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let at = START;
        let holds = || {
            let mut mind = TreeMind::new(&ai, 0, at, 0.0, 1, None).expect("a tree");
            let cage = ai.cage_action(action).expect("the attack");
            mind.state.open_windows(&ai, &[], cage, 0, None, false);
            mind
        };
        let fires = |mind: &mut TreeMind, now_ms| {
            let mut thought = Thought::default();
            mind.state
                .fire_windows(&ai, (0, at), now_ms, None, &mut thought);
            (thought.things.len(), thought.let_go)
        };
        let mut mind = holds();
        assert_eq!(fires(&mut mind, FROM_MS), (1, vec![]));
        assert_eq!(fires(&mut mind, FROM_MS + RETAIL_MS.start()), (0, vec![]));
        let ends = fires(&mut mind, FROM_MS + RETAIL_MS.end());
        assert_eq!(ends, (0, vec![SHIELD]));
        mind.state.end_attack(FROM_MS + RETAIL_MS.end());
        assert!(mind.state.let_go.is_empty(), "one time");

        let mut cut = holds();
        fires(&mut cut, FROM_MS);
        cut.state.end_attack(FROM_MS);
        assert_eq!(cut.state.let_go, [SHIELD], "with the move, too");

        let mut broken = holds();
        fires(&mut broken, FROM_MS);
        broken.thing_broke(&ai, &[0; ASSET_ID_LEN]);
        assert!(!broken.call_waits(), "another thing");
        broken.thing_broke(&ai, &SHIELD);
        assert!(broken.call_waits());
        broken.state.end_attack(FROM_MS);
        assert!(broken.state.let_go.is_empty(), "its slice ends it");
    }

    /// Retail (930 and 952, 38 barrels of the admiral): one that burns leaves its fire as it dies, one
    /// that does not leaves its powder
    #[test]
    fn a_clip_with_a_condition_brings_only_while_it_holds() {
        const FIRE: &str = "WB_Admiral_Barrel_Fire";
        const NO_FIRE: &str = "WB_Admiral_Barrel_NoFire";
        const BURNS: &str = "AI_AdmiralBrute_WorldBoss_BarrelFireDamage";
        let mut data = test_ai_data();
        let mut clip = |condition: &str| ProcWindow {
            kind: name_in(&mut data, SPAWN_SLICE_CLIP),
            start_s: 0.0,
            end_s: None,
            params: vec![(
                name_in(&mut data, SPAWN_SLICE_CONDITION),
                name_in(&mut data, condition),
            )],
            shapes: Vec::new(),
        };
        let clips = [clip(FIRE), clip(NO_FIRE), clip("")];
        let burns = CageCondition::StatusEffect(name_in(&mut data, BURNS), None);
        data.clip_conditions = vec![
            (name_in(&mut data, FIRE), burns.clone()),
            (
                name_in(&mut data, NO_FIRE),
                CageCondition::Not(Box::new(burns)),
            ),
        ];
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let brings = |effects: &[&str]| {
            let held = HeldEffects {
                effects: effects.iter().map(|id| ((*id).to_owned(), 1)).collect(),
                ..HeldEffects::default()
            };
            clips
                .each_ref()
                .map(|clip| mind.clip_holds(&ai, clip, 0, Some(&held)))
        };
        assert_eq!(brings(&[BURNS]), [true, false, true]);
        assert_eq!(brings(&[]), [false, true, true]);
    }

    /// retail: a damned priest's hound call (1.32 s, `SpawnCount` 2, no place named) brought 2
    /// hounds on 2 of the 4 places of its spawner, and Fulgoris' fiends (`SpawnCount` 3) stood 3
    /// on its one place
    #[test]
    fn an_area_spawner_clip_brings_its_count_of_creatures() {
        const HOUND: [u8; ASSET_ID_LEN] = [4; ASSET_ID_LEN];
        const AT_S: f32 = 1.32;
        const CLOSES_MS: u64 = 6_630;
        const CLOSES_S: f32 = 6.63;
        let came = |count: &str, places: &[[f32; 3]], again: bool| {
            let mut data = test_ai_data();
            let slice = name_in(
                &mut data,
                "slices/characters/priest_lesser_damned_hound.dynamicslice",
            );
            let params = [
                (
                    SPAWN_SLICE_PARAM,
                    "slices/characters/priest_lesser_damned_hound.dynamicslice",
                ),
                (SPAWN_SLICE_PLACE, "-1"),
                (SPAWN_SLICE_COUNT, count),
            ]
            .map(|(name, value)| (name_in(&mut data, name), name_in(&mut data, value)));
            let clip = nw_ai::data::ProcWindow {
                kind: name_in(&mut data, SPAWN_SLICE_CLIP),
                start_s: AT_S,
                end_s: None,
                params: params.to_vec(),
                shapes: Vec::new(),
            };
            let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
            let action = data.grids[0].action(task).expect("its action");
            let windows = &mut data.cage_actions[action as usize].variants[0].windows;
            if again {
                windows.push(nw_ai::data::ProcWindow {
                    start_s: CLOSES_S,
                    ..clip.clone()
                });
            }
            windows.push(nw_ai::data::ProcWindow {
                end_s: again.then_some(CLOSES_S),
                ..clip
            });
            data.brought_things = vec![nw_ai::data::BroughtThings {
                archetype: 0,
                slices: vec![(slice, HOUND)],
                places: places
                    .iter()
                    .map(|&at| BroughtPlace { at, yaw_rad: 0.0 })
                    .collect(),
            }];
            let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
            let home = Position {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            };
            let mut mind = TreeMind::new(&ai, 0, home, 0.0, 1, None).expect("a tree");
            let cage = ai.cage_action(action).expect("the attack");
            mind.state.open_windows(&ai, &[], cage, 0, None, false);
            let mut thought = Thought::default();
            mind.state
                .fire_windows(&ai, (0, home), CLOSES_MS, None, &mut thought);
            assert_eq!(thought.things, []);
            thought
                .creatures
                .iter()
                .map(|creature| (creature.asset, creature.at.x, creature.at.y))
                .collect::<Vec<_>>()
        };
        let four = [
            [3.0, 0.0, 0.0],
            [-3.0, 0.0, 0.0],
            [0.0, 3.0, 0.0],
            [0.0, -3.0, 0.0],
        ];
        let hounds = came("2", &four, false);
        assert_eq!(hounds.len(), 2);
        assert_ne!(hounds[0], hounds[1], "each on its own place");
        let fiends = came("3", &four[..1], false);
        assert_eq!(fiends, [(HOUND, 3.0, 0.0); 3]);
        assert_eq!(came("5", &four, true).len(), 5);
    }

    /// An Outpost Rush summon never takes a player of its own team, and drops one it held.
    #[test]
    fn a_spared_player_is_never_its_target() {
        const NOW_MS: u64 = 1_000;
        const OWN: u64 = 7;
        const FOE: u64 = 8;
        let ai = test_ai(&[]);
        let own = [Seen {
            entity: OWN,
            position: east(5.0),
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        mind.step(&ai, &mut at, &alone_with(NOW_MS, &own, &Wall));
        assert_eq!(mind.target(), Some(OWN));
        mind.spare(vec![OWN]);
        assert_eq!(mind.target(), None, "the held target is dropped");
        assert!(mind.spares(OWN), "its team's hits on it are refused");
        assert!(!mind.spares(FOE), "a foe's hits land");
        mind.step(&ai, &mut at, &alone_with(2 * NOW_MS, &own, &Wall));
        assert_eq!(mind.target(), None, "a spared player is never taken");
        let both = [
            own[0],
            Seen {
                entity: FOE,
                position: east(6.0),
                facing: None,
            },
        ];
        mind.step(&ai, &mut at, &alone_with(3 * NOW_MS, &both, &Wall));
        assert_eq!(mind.target(), Some(FOE));
    }

    /// The guard objective of the spawn's overrides is the engine's `Guard_Objective_Pos` and
    /// the trees' `GuardObjectivePosition`.
    #[test]
    fn a_guard_objective_is_its_engine_key_and_position() {
        const GUARD: [f32; 3] = [3.0, 4.0, 5.0];
        let ai = test_ai(&[]);
        let overrides = SpawnAi {
            guard_objective: Some(GUARD),
            ..SpawnAi::default()
        };
        let guarding = TreeMind::new(&ai, 0, START, 0.0, 1, Some(&overrides)).expect("a tree");
        let view = guarding.state.view(&ai, START, 0, false);
        assert_eq!(
            view.engine_value(EngineKey::GuardObjectivePos),
            Some(Value::Vec3(GUARD))
        );
        assert_eq!(
            view.position(PositionType::GuardObjectivePosition),
            Some(GUARD)
        );
        let plain = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let view = plain.state.view(&ai, START, 0, false);
        assert_eq!(view.engine_value(EngineKey::GuardObjectivePos), None);
        assert_eq!(view.position(PositionType::GuardObjectivePosition), None);
    }

    /// A damage clip written twice in one entry is one hit (retail damned bear
    /// `Attack_Lunge_L_Quad`: two equal clips, one hit).
    #[test]
    fn a_clip_written_twice_is_one_hit() {
        let mut data = test_ai_data();
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack task");
        let action = data.grids[0].action(task).expect("its action") as usize;
        let windows = &mut data.cage_actions[action].variants[0].windows;
        let damage = windows
            .iter()
            .find(|window| data.names[window.kind as usize] == DAMAGE_CLIP)
            .cloned()
            .expect("a damage clip");
        windows.push(damage);
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let cage = ai.cage_action(action as u32).expect("the attack");
        mind.state.open_windows(&ai, &[], cage, 0, None, false);
        let strikes = mind
            .state
            .windows
            .iter()
            .filter(|window| matches!(window.act, WindowAct::Strike { .. }))
            .count();
        assert_eq!(strikes, 1);
    }

    const ARROW_SLOT: &str = "PaperdollSlotTypes::ARROW_AMMO_SLOT";
    const QUICK_SLOT: &str = "PaperdollSlotTypes::QUICK_SLOT_1";
    const ARROW: &str = "slices/items/weapons/ai/basic_ai_arrow.dynamicslice";
    const ARCANE_ARROW: &str = "slices/items/weapons/ai/arcane_ai_arrow.dynamicslice";
    const AXE: &str = "slices/items/weapons/ai/broken_thrown_axe.dynamicslice";

    /// the test creature with an arrow in its quiver, one in a quick slot and an axe in its hand,
    /// whose attack has one ranged clip with `params`
    fn with_ranged_clip(params: &[(&str, &str)]) -> (AiData, u32) {
        let mut data = test_ai_data();
        let creature = data.archetypes[0].slice;
        let slots = [ARROW_SLOT, QUICK_SLOT].map(|slot| AmmoPlace::Slot(name_in(&mut data, slot)));
        let carried = [
            (AmmoPlace::Hand, "Thrown_Axe_AI", AXE),
            (slots[0], "Arrow_AI", ARROW),
            (slots[1], "Arcane_AI_Arrow", ARCANE_ARROW),
        ];
        data.ammo = carried
            .map(|(place, item, slice)| CreatureAmmo {
                creature,
                place,
                item: name_in(&mut data, item),
                slice: name_in(&mut data, slice),
            })
            .to_vec();
        data.ammo.sort_by_key(|ammo| (ammo.creature, ammo.place));
        let every = [
            (super::RANGED_ATTACK_PARAM, TEST_RANGED_ATTACK),
            (super::DAMAGE_ROW_PARAM, TEST_MOB_ROW),
        ];
        let clip = ProcWindow {
            kind: name_in(&mut data, super::RANGED_CLIP),
            start_s: 0.0,
            end_s: None,
            params: every
                .iter()
                .chain(params)
                .map(|(name, value)| (name_in(&mut data, name), name_in(&mut data, value)))
                .collect(),
            shapes: Vec::new(),
        };
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack");
        let action = data.grids[0].action(task).expect("its action");
        data.cage_actions[action as usize].variants[0].windows = vec![clip];
        (data, action)
    }

    /// what the test creature of `data` does as `action` starts, with a target
    fn thought_of(data: AiData, action: u32) -> Thought {
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        mind.state.target = Some(7);
        mind.state.target_at = Some(east(8.0));
        let cage = ai.cage_action(action).expect("the attack");
        mind.state.open_windows(&ai, &[], cage, 0, None, false);
        let mut thought = Thought::default();
        mind.state
            .fire_windows(&ai, (0, START), 0, None, &mut thought);
        thought
    }

    /// retail: the skeleton archer (970) shot its arrow and its arcane arrow, each with the clip of
    /// that slot; the legion's own arrow slice still sent 1297 (`Arrow_AI`); the anubian brute, which
    /// uses the slot of its weapon, sent no number
    #[test]
    fn a_shot_takes_the_ammo_that_its_clip_names() {
        const OWN: &str = "slices\\Characters\\Legion_Arrow.dynamicslice";
        const OWN_PATH: &str = "slices/characters/legion_arrow.dynamicslice";
        let uses = (super::USE_AMMO_PARAM, PARAM_TRUE);
        let slot = |name| (super::AMMO_SLOT_PARAM, name);
        let own = (SLICE_OVERRIDE_PARAM, OWN);
        let of_weapon = (super::USE_HELD_AMMO_PARAM, PARAM_TRUE);
        for (params, slice, ammo) in [
            (vec![uses, slot(ARROW_SLOT)], ARROW, Some("Arrow_AI")),
            (
                vec![uses, slot(QUICK_SLOT)],
                ARCANE_ARROW,
                Some("Arcane_AI_Arrow"),
            ),
            (
                vec![uses, slot(ARROW_SLOT), own],
                OWN_PATH,
                Some("Arrow_AI"),
            ),
            (vec![slot(ARROW_SLOT)], AXE, Some("Thrown_Axe_AI")),
            (vec![slot(ARROW_SLOT), own], OWN_PATH, None),
            (vec![uses, of_weapon, slot(ARROW_SLOT), own], OWN_PATH, None),
        ] {
            let (data, action) = with_ranged_clip(&params);
            let thought = thought_of(data, action);
            let [hit] = &thought.hits[..] else {
                panic!("one shot of {params:?}: {:?}", thought.hits);
            };
            let clip = hit.strike.ranged.as_ref().expect("a ranged clip");
            assert_eq!(clip.slice.as_deref(), Some(slice), "{params:?}");
            assert_eq!(clip.ammo.as_deref(), ammo, "{params:?}");
        }
    }

    /// retail (852, 884 and 677): the wave of a wereraven came out on its middle line, and nothing
    /// flew
    #[test]
    fn a_ranged_clip_of_a_thing_brings_it_and_shoots_nothing() {
        const WAVE: &str = "slices/Characters/SpellSlices/WereRaven_Wave_Pushback.dynamicslice";
        const WAVE_ASSET: [u8; ASSET_ID_LEN] = [4; ASSET_ID_LEN];
        let (mut data, action) = with_ranged_clip(&[(SLICE_OVERRIDE_PARAM, WAVE)]);
        data.brought_things = vec![BroughtThings {
            archetype: 0,
            slices: vec![(name_in(&mut data, WAVE), WAVE_ASSET)],
            places: Vec::new(),
        }];
        let thought = thought_of(data, action);
        assert!(thought.hits.is_empty(), "{:?}", thought.hits);
        let [wave] = &thought.things[..] else {
            panic!("one wave: {:?}", thought.things);
        };
        assert_eq!((wave.asset, wave.at), (WAVE_ASSET, START));
    }

    /// a clip that damages itself hits its mob, target or not, and nobody else
    #[test]
    fn a_self_hit_clip_hits_its_own_mob_at_its_start() {
        let mut data = test_ai_data();
        let task = data.name_id(TEST_ATTACK_TASK).expect("the attack task");
        let action = data.grids[0].action(task).expect("its action");
        let mut name = |text: &str| {
            data.names.push(text.to_owned());
            NameId::try_from(data.names.len() - 1).expect("a name")
        };
        let on_self = (name(super::DAMAGE_SELF_PARAM), name(super::PARAM_TRUE));
        let kinds = data.names.clone();
        for window in &mut data.cage_actions[action as usize].variants[0].windows {
            if kinds[window.kind as usize] == DAMAGE_CLIP {
                window.params.push(on_self);
            }
        }
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let cage = ai.cage_action(action).expect("the attack");
        mind.state.open_windows(&ai, &[], cage, 0, None, false);
        let opens_ms = (TEST_HIT_S * super::MS_PER_SECOND_F32) as u64;
        let mut strike = |now_ms| {
            let mut thought = Thought::default();
            mind.state
                .fire_windows(&ai, (0, START), now_ms, None, &mut thought);
            (thought.self_hits, thought.hits.len())
        };
        assert_eq!(strike(opens_ms - 1), (Vec::new(), 0), "before its start");
        let (own, others) = strike(opens_ms);
        assert_eq!(others, 0);
        assert_eq!(
            own.iter().map(|(_, row)| row.as_str()).collect::<Vec<_>>(),
            [TEST_MOB_ROW]
        );
    }

    /// A move to where the mob stands is done at once and shows no move (live 2026-11-12: a
    /// pistoleer walked in place on its waypoint).
    #[test]
    fn a_move_to_where_the_mob_stands_shows_no_move() {
        const WALK_TASK: &str = "Walk_Task";
        const WAIT_TASK: &str = "Wait_Task";
        let mut build = nw_ai::build::Build::default();
        let walk = build.navigation_to(WALK_TASK, None, PositionType::SpawnPosition);
        let wait = build.idle(WAIT_TASK);
        let root = build.sequence(&[walk, wait]);
        let data = build.finish(root);
        let action_of = |task: &str| {
            data.grids[0]
                .action(data.name_id(task).expect("task"))
                .expect("action")
        };
        let (walk_action, wait_action) = (action_of(WALK_TASK), action_of(WAIT_TASK));
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let ground = FlatGround(GROUND_Z);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        mind.step(&ai, &mut at, &alone_with(0, &[], &ground));
        assert!(mind.state.motion.is_none(), "no move");
        assert_ne!(
            mind.state.shown.map(|shown| shown.action),
            Some(walk_action)
        );
        // The tree learns of the arrival at its next tick.
        mind.step(
            &ai,
            &mut at,
            &alone_with(RETAIL_AI_RATES.idle_interval_ms, &[], &ground),
        );
        assert_eq!(
            mind.state.shown.map(|shown| shown.action),
            Some(wait_action)
        );
        assert_eq!(at, START);
    }

    /// A tree that calls helpers while it has none calls no more while one lives.
    #[test]
    fn a_mob_with_a_living_helper_calls_no_other() {
        const CALL_TASK: &str = "Summon_CAGE_Task";
        const FIGHT_TASK: &str = "Attack_Swipe_CAGE_Task";
        let mut build = nw_ai::build::Build::default();
        let call = build.gore(CALL_TASK);
        let alone = build.gate("Minion_Count", nw_ai::value::CompareOp::LessThan, 1.0, call);
        let swipe = build.gore(FIGHT_TASK);
        let root = build.selector(&[alone, swipe]);
        let ai = MobAi::new(build.finish(root), AiRates::default(), LookAssets::new());
        let shown = |minions: u32| {
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.count_minions(minions);
            let mut at = START;
            mind.step(&ai, &mut at, &alone_with(0, &[], &FlatGround(GROUND_Z)));
            let action = mind.state.shown.expect("a move").action;
            ai.name(ai.cage_action(action).expect("its action").action)
                .to_owned()
        };
        assert_eq!(shown(0), CALL_TASK);
        assert_eq!(shown(1), FIGHT_TASK);
    }

    /// A player that runs away in front of the mob faces as the mob does; one that fights it
    /// faces against it.
    #[test]
    fn a_player_that_runs_away_is_chased() {
        const CHASE_TASK: &str = "Attack_Chase_CAGE_Task";
        const FIGHT_TASK: &str = "Attack_Swipe_CAGE_Task";
        const PLAYER_M: f32 = 2.0;
        /// The angle under which the wolves', risen's and hounds' trees call it a chase.
        const CHASE_DEG: f32 = 45.0;
        let mut build = nw_ai::build::Build::default();
        let bite = build.gore(CHASE_TASK);
        let behind = build.gate(
            "Orientation_Delta",
            nw_ai::value::CompareOp::LessThan,
            CHASE_DEG,
            bite,
        );
        let swipe = build.gore(FIGHT_TASK);
        let fight = build.selector(&[behind, swipe]);
        let root = build.gate("Has_Target", nw_ai::value::CompareOp::Equal, 1.0, fight);
        let mut data = build.finish(root);
        data.archetypes[0].ambient_vision = Some(nw_ai::data::Vision {
            angle_deg: 360.0,
            distance_m: super::test_support::TEST_SIGHT_M,
        });
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let away = yaw_toward(START, east(PLAYER_M));
        let shown = |facing: f32| {
            let seen = [Seen {
                entity: 7,
                position: east(PLAYER_M),
                facing: Some(facing),
            }];
            let mut mind = TreeMind::new(&ai, 0, START, away, 1, None).expect("a tree");
            let mut at = START;
            mind.step(&ai, &mut at, &alone_with(0, &seen, &FlatGround(GROUND_Z)));
            let action = mind.state.shown.expect("a move").action;
            ai.name(ai.cage_action(action).expect("its action").action)
                .to_owned()
        };
        assert_eq!(shown(away), CHASE_TASK, "its back to the mob");
        let against = away + std::f32::consts::PI;
        assert_eq!(shown(against), FIGHT_TASK, "its face to the mob");
    }

    /// A run to a player already in the distances where the run ends, or against the mob's body, is
    /// done at once and shows no move, as on retail; a run to a player farther off shows.
    #[test]
    fn a_run_to_a_player_it_stands_at_shows_no_move() {
        use super::test_support::{TEST_SIGHT_M, exact_pick};
        const RUN_TASK: &str = "Move_Combat_CAGE_Task";
        const RANGE_M: (f32, f32) = (1.0, 1.5);
        const ARRIVAL_M: f32 = 0.2;
        const SLIM_M: f32 = 0.4;
        const WIDE_M: f32 = 2.0;
        let runs = |player_m: f32, body_m: f32| {
            let mut build = nw_ai::build::Build::default();
            let run = build.navigation(RUN_TASK, Some(RUN_CONFIG));
            let fight = build.gate("Has_Target", nw_ai::value::CompareOp::Equal, 1.0, run);
            let stand = build.idle("Idle_Task");
            let root = build.selector(&[fight, stand]);
            let mut data = build.finish(root);
            let metres = |value: f32| Param::literal(Value::Float(value));
            if let NodeKind::Navigation(nav) = &mut data.nodes[run as usize].kind {
                nav.motion.arrival_threshold = metres(ARRIVAL_M);
            }
            let kind = data.name_id(RUN_CONFIG).expect("the config kind");
            let arch = &mut data.archetypes[0];
            arch.nav_configs.push(NavConfig {
                select_position: Some(SelectPositionParams {
                    origin: PositionType::Target,
                    range_min: metres(RANGE_M.0),
                    range_max: metres(RANGE_M.1),
                    ..exact_pick()
                }),
                ..nw_ai::build::run_config(kind)
            });
            arch.ambient_vision = Some(nw_ai::data::Vision {
                angle_deg: 360.0,
                distance_m: TEST_SIGHT_M,
            });
            let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
            let ground = FlatGround(GROUND_Z);
            let seen = [Seen {
                entity: 7,
                position: east(player_m),
                facing: None,
            }];
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.set_body(MobBody {
                radius_m: body_m,
                ..DEFAULT_MOB_BODY
            });
            let mut at = START;
            mind.step(&ai, &mut at, &alone_with(0, &seen, &ground));
            mind.state.motion.is_some()
        };
        assert!(!runs(RANGE_M.0, SLIM_M));
        assert!(!runs(RANGE_M.1 + ARRIVAL_M / 2.0, SLIM_M));
        assert!(runs(RANGE_M.1 + ARRIVAL_M * 2.0, SLIM_M));
        let met_m = WIDE_M + PLAYER_RADIUS_M;
        assert!(!runs(met_m + ARRIVAL_M / 2.0, WIDE_M));
        assert!(runs(met_m + ARRIVAL_M * 2.0, WIDE_M));
    }

    /// retail's `lost_heiress` goes to another player for each hit of her dance: a run under a pick
    /// is not over because the mob stands at its own target
    #[test]
    fn a_run_to_a_picked_one_is_not_done_at_the_own_target() {
        const RUN_TASK: &str = "Move_Combat_CAGE_Task";
        const RUN_SLOT: Slot = 1;
        const OWN_M: f32 = 1.0;
        const TICK_S: f32 = 0.033;
        let run_to = |picked_m: Option<f32>| {
            let mut build = nw_ai::build::Build::default();
            let run = build.navigation(RUN_TASK, Some(RUN_CONFIG));
            let mut data = build.finish(run);
            if let NodeKind::Navigation(nav) = &mut data.nodes[run as usize].kind {
                nav.motion.arrival_threshold = Param::literal(Value::Float(OWN_M));
            }
            let task = data.name_id(RUN_TASK).expect("the run");
            let place = name_in(&mut data, "Picked_Place");
            let tracker = tracker_in(&mut data, place);
            let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.state.target_at = Some(east(OWN_M));
            mind.state.target_known_at = Some(east(OWN_M));
            mind.apply(
                &ai,
                START,
                0,
                vec![
                    Command::TrackActionTargets(Some(tracker)),
                    Command::Navigate {
                        slot: RUN_SLOT,
                        node: run,
                        task,
                        destination: Destination::Target,
                        config: None,
                    },
                ],
                &mut Thought::default(),
                Others {
                    entity: 1,
                    seen: &[],
                    mobs: &picked_m
                        .map(|picked_m| tagged_mob(5, picked_m, place))
                        .into_iter()
                        .collect::<Vec<_>>(),
                    ground: Some(&FlatGround(GROUND_Z)),
                    held: None,
                },
            );
            (ai, mind)
        };
        let runs = |picked_m: f32| run_to(Some(picked_m)).1.state.motion.is_some();
        assert!(runs(12.0), "the picked one is far");
        assert!(!runs(OWN_M), "it stands at the picked one");

        // the picked one died or left: the run fails, so that the tree goes on
        let (ai, mut mind) = run_to(None);
        assert!(mind.state.motion.is_some());
        let ground = FlatGround(GROUND_Z);
        let around = alone_with(0, &[], &ground);
        let TreeMind { brain, state } = &mut mind;
        let mut at = START;
        state.move_and_turn(&ai, brain, &mut at, None, &around, TICK_S);
        assert!(state.motion.is_none(), "nobody to run to");
    }

    /// A tree that only runs to its target, to a place 1 to 1.5 m behind it.
    fn runs_behind_its_target() -> MobAi {
        use super::test_support::{TEST_SIGHT_M, exact_pick};
        const BEHIND_DEG: f32 = 180.0;
        let metres = |value: f32| Param::literal(Value::Float(value));
        let mut build = nw_ai::build::Build::default();
        let run = build.navigation("Move_Combat_CAGE_Task", Some(RUN_CONFIG));
        let mut data = build.finish(run);
        let kind = data.name_id(RUN_CONFIG).expect("the config kind");
        let arch = &mut data.archetypes[0];
        arch.nav_configs.push(NavConfig {
            select_position: Some(SelectPositionParams {
                origin: PositionType::Target,
                range_min: metres(1.0),
                range_max: metres(1.5),
                start_angle: metres(BEHIND_DEG),
                stop_angle: metres(BEHIND_DEG),
                ..exact_pick()
            }),
            ..nw_ai::build::run_config(kind)
        });
        arch.ambient_vision = Some(nw_ai::data::Vision {
            angle_deg: 360.0,
            distance_m: TEST_SIGHT_M,
        });
        MobAi::new(data, AiRates::default(), LookAssets::new())
    }

    /// A player on a ledge over the mob is near on the map only: the run to it goes on.
    #[test]
    fn a_run_to_a_player_on_a_ledge_over_the_mob_is_not_done_at_once() {
        const LEDGE_M: [f32; 2] = [2.5, 5.0];
        let ai = runs_behind_its_target();
        let runs = |rise_m: f32| {
            let seen = [Seen {
                entity: 7,
                position: Position {
                    z: GROUND_Z + rise_m,
                    ..east(1.0)
                },
                facing: None,
            }];
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            let mut at = START;
            mind.step(&ai, &mut at, &alone_with(0, &seen, &FlatGround(GROUND_Z)));
            mind.state.motion.is_some()
        };
        assert!(!runs(0.0), "on its own floor");
        for rise_m in LEDGE_M {
            assert!(runs(rise_m), "{rise_m} m over it");
        }
    }

    /// A player right behind a thin wall is near on the map only: the mob walks round the wall.
    #[test]
    fn a_mob_walks_round_a_thin_wall_to_a_player_right_behind_it() {
        /// Flat ground with a wall 0.3 to 0.4 m east of [`START`], 1.5 m to each side.
        struct ThinWall;
        const WALL_M: [f32; 2] = [0.3, 0.4];
        const HALF_WIDTH_M: f32 = 1.5;
        impl Ground for ThinWall {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }

            fn blocked(&self, from: Position, to: Position) -> bool {
                let near = from.x.min(to.x) - START.x;
                let far = from.x.max(to.x) - START.x;
                let beside = |at: Position| (at.y - START.y).abs() <= HALF_WIDTH_M;
                far >= WALL_M[0] && near <= WALL_M[1] && beside(from) && beside(to)
            }
        }
        const STEP_MS: usize = 33;
        const UNTIL_MS: u64 = 20_000;
        let ai = runs_behind_its_target();
        let player = east(1.4);
        let seen = [Seen {
            entity: 7,
            position: player,
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let round = (0..UNTIL_MS).step_by(STEP_MS).any(|now_ms| {
            mind.step(&ai, &mut at, &alone_with(now_ms, &seen, &ThinWall));
            !walled(&ThinWall, at, player)
        });
        assert!(round, "it stands at {at:?}");
    }

    /// A run to a point that the node picks around the target goes where the target goes
    /// (live 2026-11-23: a skeleton ran to the player's place of 3 s before and hit the air), as
    /// late as the mob sees it.
    #[test]
    fn a_run_to_a_point_around_the_target_follows_the_target() {
        use super::test_support::TEST_SIGHT_M;
        const RUN_TASK: &str = "Move_Combat_CAGE_Task";
        const STEP_MS: u64 = 33;
        const NODE_MAX_SPEED: f32 = 5.0;
        const NODE_MIN_SPEED: f32 = 2.0;
        const NODE_ACCELERATION: f32 = 2.0;
        const NODE_ARRIVAL_M: f32 = 0.25;
        const NODE_REPATH_M: f32 = 0.15;
        const NODE_TURN_RATE_DEG: f32 = 720.0;
        const PLAYER_M: f32 = 8.0;
        const PLAYER_MOVED_M: f32 = 5.0;
        let mut build = nw_ai::build::Build::default();
        let run = build.navigation_to(RUN_TASK, None, PositionType::Target);
        let fight = build.gate("Has_Target", nw_ai::value::CompareOp::Equal, 1.0, run);
        let stand = build.idle("Idle_Task");
        let root = build.selector(&[fight, stand]);
        let mut data = build.finish(root);
        if let NodeKind::Navigation(nav) = &mut data.nodes[run as usize].kind {
            let literal = |value: f32| Param::literal(Value::Float(value));
            nav.motion.max_speed = literal(NODE_MAX_SPEED);
            nav.motion.min_speed = literal(NODE_MIN_SPEED);
            nav.motion.linear_acceleration = literal(NODE_ACCELERATION);
            nav.motion.linear_deceleration = literal(NODE_ACCELERATION);
            nav.motion.arrival_threshold = literal(NODE_ARRIVAL_M);
            nav.motion.target_repath_distance = literal(NODE_REPATH_M);
            nav.turn_rate = literal(NODE_TURN_RATE_DEG);
        }
        data.archetypes[0].ambient_vision = Some(nw_ai::data::Vision {
            angle_deg: 360.0,
            distance_m: TEST_SIGHT_M,
        });
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let ground = FlatGround(GROUND_Z);
        let player = |position| {
            [Seen {
                entity: 7,
                position,
                facing: None,
            }]
        };
        let first = east(PLAYER_M);
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        mind.step(&ai, &mut at, &alone_with(0, &player(first), &ground));
        let goal = mind.state.motion_goal().expect("it runs");
        assert!(goal.horizontal_distance(first) < NODE_ARRIVAL_M, "{goal:?}");
        let moved = Position {
            y: first.y + PLAYER_MOVED_M,
            ..first
        };
        mind.step(&ai, &mut at, &alone_with(STEP_MS, &player(moved), &ground));
        let goal = mind.state.motion_goal().expect("it still runs");
        assert!(goal.horizontal_distance(first) < NODE_ARRIVAL_M, "{goal:?}");
        let seen_ms = STEP_MS + SEEN_LATE_MS;
        mind.step(&ai, &mut at, &alone_with(seen_ms, &player(moved), &ground));
        let goal = mind.state.motion_goal().expect("it still runs");
        assert!(
            goal.horizontal_distance(moved) < NODE_ARRIVAL_M,
            "the point goes with the target: {goal:?}"
        );
    }

    /// The speed at which a mob runs to its target under the config of
    /// [`nw_ai::build::run_config`] (7 m/s), with `MaxSpeed` `node_mps` on its run node.
    fn chase_speed_mps(node_mps: f32, sets_max_speed: bool) -> f32 {
        const RUN_TASK: &str = "Move_Combat_CAGE_Task";
        const STEP_MS: u64 = 33;
        const FULL_SPEED_MS: u64 = 990;
        const UNTIL_MS: u64 = 1_980;
        const PLAYER_M: f32 = 40.0;
        const SIGHT_M: f32 = 60.0;
        let mut build = nw_ai::build::Build::default();
        let run = build.navigation(RUN_TASK, Some(RUN_CONFIG));
        let fight = build.gate("Has_Target", nw_ai::value::CompareOp::Equal, 1.0, run);
        let stand = build.idle("Idle_Task");
        let root = build.selector(&[fight, stand]);
        let mut data = build.finish(root);
        if let NodeKind::Navigation(nav) = &mut data.nodes[run as usize].kind {
            nav.motion.max_speed = Param::literal(Value::Float(node_mps));
            nav.motion.sets_max_speed = sets_max_speed;
        }
        let kind = data.name_id(RUN_CONFIG).expect("the config kind");
        let arch = &mut data.archetypes[0];
        arch.nav_configs.push(nw_ai::build::run_config(kind));
        arch.ambient_vision = Some(nw_ai::data::Vision {
            angle_deg: 360.0,
            distance_m: SIGHT_M,
        });
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let ground = FlatGround(GROUND_Z);
        let seen = [Seen {
            entity: 7,
            position: east(PLAYER_M),
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let mut at_full_speed = START;
        for now_ms in (0..=UNTIL_MS).step_by(STEP_MS as usize) {
            mind.step(&ai, &mut at, &alone_with(now_ms, &seen, &ground));
            if now_ms == FULL_SPEED_MS {
                at_full_speed = at;
            }
        }
        at.horizontal_distance(at_full_speed) / ((UNTIL_MS - FULL_SPEED_MS) as f32 / MS_PER_S)
    }

    /// Retail: the blight fiend's run node sets 4.5 m/s and the fiend runs at it (19 captures);
    /// the swamp fiend's run nodes hold the default 5.0 and it runs at its config's speed. The
    /// heavy sand elemental's node sets 5.0, the number of the default (11 captures).
    #[test]
    fn a_node_that_sets_its_speed_runs_at_it_and_not_at_the_configs() {
        const CONFIG_MPS: f32 = 7.0;
        const DEFAULT_MPS: f32 = 5.0;
        const FIEND_MPS: f32 = 4.5;
        const CLOSE_MPS: f32 = 0.05;
        for (node_mps, sets_max_speed, expected) in [
            (FIEND_MPS, true, FIEND_MPS),
            (DEFAULT_MPS, true, DEFAULT_MPS),
            (DEFAULT_MPS, false, CONFIG_MPS),
        ] {
            let speed_mps = chase_speed_mps(node_mps, sets_max_speed);
            assert!(
                (speed_mps - expected).abs() < CLOSE_MPS,
                "{node_mps} set {sets_max_speed}: {speed_mps}"
            );
        }
    }

    /// The task of the test flight.
    const FLEE_TASK: &str = "Move_Combat_CAGE_Task";

    /// A tree that flees its target with the prey trees' `FleeFromTarget` speeds (the node's own
    /// 5 and 2 m/s, no slice config of that kind), with an ambient vision of `sight_m`; the run's
    /// procedural `windows` go into its CAGE action.
    fn flee_data(
        sight_m: f32,
        windows: impl FnOnce(&mut nw_ai::build::Build) -> Vec<ProcWindow>,
    ) -> AiData {
        const NODE_MAX_SPEED: f32 = 5.0;
        const NODE_MIN_SPEED: f32 = 2.0;
        const NODE_ACCELERATION: f32 = 2.0;
        const NODE_ARRIVAL_M: f32 = 0.2;
        const NODE_TURN_RATE_DEG: f32 = 720.0;
        let mut build = nw_ai::build::Build::default();
        let flee = build.navigation(FLEE_TASK, Some(FLEE_CONFIG));
        let fight = build.gate("Has_Target", nw_ai::value::CompareOp::Equal, 1.0, flee);
        let stand = build.idle("Idle_Task");
        let root = build.selector(&[fight, stand]);
        let windows = windows(&mut build);
        let mut data = build.finish(root);
        if let NodeKind::Navigation(nav) = &mut data.nodes[flee as usize].kind {
            let literal = |value: f32| Param::literal(Value::Float(value));
            nav.motion.max_speed = literal(NODE_MAX_SPEED);
            nav.motion.min_speed = literal(NODE_MIN_SPEED);
            nav.motion.linear_acceleration = literal(NODE_ACCELERATION);
            nav.motion.linear_deceleration = literal(NODE_ACCELERATION);
            nav.motion.arrival_threshold = literal(NODE_ARRIVAL_M);
            nav.turn_rate = literal(NODE_TURN_RATE_DEG);
        }
        let task = data.name_id(FLEE_TASK).expect("the flee task");
        let action = data.grids[0].action(task).expect("its action") as usize;
        data.cage_actions[action].variants[0]
            .windows
            .extend(windows);
        data.archetypes[0].ambient_vision = Some(nw_ai::data::Vision {
            angle_deg: 360.0,
            distance_m: sight_m,
        });
        data
    }

    /// A `Flee` navigation to the target runs straight away from it until the target lies
    /// beyond the mob's ambient vision (retail turkeys, MSQ13-lv56 ledger).
    #[test]
    fn a_fleeing_mob_runs_from_its_target_past_its_sight() {
        use super::test_support::TEST_SIGHT_M;
        const STEP_MS: u64 = 33;
        const UNTIL_MS: u64 = 20_000;
        const PLAYER_M: f32 = 5.0;
        let data = flee_data(TEST_SIGHT_M, |_| Vec::new());
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let ground = FlatGround(GROUND_Z);
        let player = east(PLAYER_M);
        let seen = [Seen {
            entity: 7,
            position: player,
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let mut fled = false;
        for now_ms in (0..UNTIL_MS).step_by(STEP_MS as usize) {
            let before = at;
            mind.step(&ai, &mut at, &alone_with(now_ms, &seen, &ground));
            // It keeps its target (the chase rule of `perceive`), so its tree runs the flight
            // again: the flight has ended when a step no longer moves it.
            if now_ms > 0 && at == before {
                fled = true;
                break;
            }
        }
        assert!(fled, "the flight ends");
        assert!(at.horizontal_distance(player) >= TEST_SIGHT_M, "{at:?}");
        assert!(
            at.x < START.x && (at.y - START.y).abs() < 1.0,
            "straight away: {at:?}"
        );
    }

    /// A `Flee` navigation whose slice config picks a point runs to that point, past the target
    /// it runs toward, not away from it past its sight (the bison's `Flee` config; retail legs
    /// of 37 to 46 m, [`MotionKind::Flight`]). Live 2026-12-11, section 9b: the bison stood
    /// still after one run.
    #[test]
    fn a_flight_with_a_config_pick_runs_to_the_picked_point() {
        const STEP_MS: u64 = 33;
        const UNTIL_MS: u64 = 15_000;
        const PLAYER_M: f32 = 5.0;
        const RANGE: (f32, f32) = (40.0, 50.0);
        const SPAN_DEG: (f32, f32) = (330.0, 30.0);
        use super::test_support::TEST_SIGHT_M;
        const REACH_M: f32 = 1.0;
        let mut data = flee_data(TEST_SIGHT_M, |_| Vec::new());
        let kind = data.name_id(FLEE_CONFIG).expect("the config kind");
        let value = |metres: f32| Param::literal(Value::Float(metres));
        data.archetypes[0].nav_configs.push(NavConfig {
            select_position: Some(SelectPositionParams {
                origin: PositionType::Own,
                anchor: PositionType::Target,
                start_angle: value(SPAN_DEG.0),
                stop_angle: value(SPAN_DEG.1),
                range_min: value(RANGE.0),
                range_max: value(RANGE.1),
                ..test_support::exact_pick()
            }),
            ..nw_ai::build::run_config(kind)
        });
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let ground = FlatGround(GROUND_Z);
        let player = east(PLAYER_M);
        let seen = [Seen {
            entity: 7,
            position: player,
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let mut farthest = START;
        for now_ms in (0..UNTIL_MS).step_by(STEP_MS as usize) {
            mind.step(&ai, &mut at, &alone_with(now_ms, &seen, &ground));
            if at.horizontal_distance(START) > farthest.horizontal_distance(START) {
                farthest = at;
            }
        }
        let leg_m = farthest.horizontal_distance(START);
        assert!(
            (RANGE.0 - REACH_M..=RANGE.1 + REACH_M).contains(&leg_m),
            "a leg within the config's range: {leg_m}"
        );
        assert!(farthest.x > player.x, "past the player: {farthest:?}");
        assert!(
            at.horizontal_distance(farthest) > REACH_M,
            "the next leg runs on: {at:?}"
        );
    }

    /// A flight that ends never reaches the target it ran from, so the run's damage clip without
    /// an end (a contact hit) does not land. Live 2026-12-11 19:59 on the game VM: a Highlands
    /// Bison of archetype 62 restarted `FleeFromTarget` each tick with its flight already over,
    /// and the contact clip of its run (`Attack_Trample`) hit the player beside it each tick for
    /// 191, 1,710 hits from one bison, while the client showed it standing still.
    #[test]
    fn an_ended_flight_lands_no_contact_hit() {
        const TRAMPLE_ROW: &str = "Attack_Trample";
        const TABLE: &str = "DamageTable_Bison";
        const STEP_MS: u64 = 33;
        const UNTIL_MS: u64 = 3_000;
        const SIGHT_M: f32 = 1.0;
        const PLAYER_M: f32 = 0.9;
        let mut table = None;
        let mut data = flee_data(SIGHT_M, |build| {
            table = Some(build.name(TABLE));
            vec![ProcWindow {
                kind: build.name(DAMAGE_CLIP),
                start_s: 0.0,
                end_s: None,
                params: vec![(build.name(DAMAGE_ROW_PARAM), build.name(TRAMPLE_ROW))],
                shapes: vec![Some(super::test_support::test_shape_path())],
            }]
        });
        data.archetypes[0].damage_table_id = table;
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let ground = FlatGround(GROUND_Z);
        let seen = [Seen {
            entity: 7,
            position: east(PLAYER_M),
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut at = START;
        let hits: usize = (0..UNTIL_MS)
            .step_by(STEP_MS as usize)
            .map(|now_ms| {
                mind.step(&ai, &mut at, &alone_with(now_ms, &seen, &ground))
                    .hits
                    .len()
            })
            .sum();
        assert_eq!(hits, 0);
    }

    /// The test data without a chase distance: no `CombatLeashDistance` in the slice config and
    /// none beside the key in the leash condition of its tree.
    fn data_without_a_chase_distance() -> AiData {
        let mut data = test_ai_data();
        let leash = data.key(COMBAT_LEASH_KEY).expect("the leash key");
        data.archetypes[0].config.retain(|(key, _)| *key != leash);
        for node in &mut data.nodes {
            if let NodeKind::DistanceCondition { gates, .. } = &mut node.kind {
                for condition in &mut gates.entry.conditions {
                    if condition.right.key == Some(leash) {
                        condition.right.value = None;
                    }
                }
            }
        }
        data
    }

    /// Where the data gives no chase distance, a normal mob chases 50 yards and a named one 75
    /// yards (player's design choice 2026-11-12); the data's own value goes first.
    #[test]
    fn a_mob_without_a_chase_distance_in_its_data_takes_the_fallback_of_its_kind() {
        const NAMED_TYPE_ROW: &str = "Named_Solo+";
        const BOSS_TYPE_ROW: &str = "DungeonBoss";
        let with_data = MobAi::new(test_ai_data(), AiRates::default(), LookAssets::new());
        assert_eq!(with_data.chase_fallback(0, None), None, "its slice's leash");
        let ai = MobAi::new(
            data_without_a_chase_distance(),
            AiRates::default(),
            LookAssets::new(),
        );
        assert_eq!(ai.chase_fallback(0, Some("Solo")), Some(NORMAL_CHASE_M));
        assert_eq!(
            ai.chase_fallback(0, Some(NAMED_TYPE_ROW)),
            Some(NAMED_CHASE_M)
        );
        assert_eq!(
            ai.chase_fallback(0, Some(BOSS_TYPE_ROW)),
            Some(ELITE_CHASE_M)
        );
        assert_eq!(ai.chase_fallback(0, None), Some(NORMAL_CHASE_M));
    }

    /// A normal mob keeps chasing a player 40 m from its spawn and a named one at 60 m, when no
    /// data value exists; past the fallback they walk home.
    #[test]
    fn a_mob_chases_its_fallback_distance_from_its_spawn() {
        const STEP_MS: u64 = 33;
        const STEPS: u64 = 10;
        const PLAYER_AHEAD_M: f32 = 2.0;
        let ai = MobAi::new(
            data_without_a_chase_distance(),
            AiRates::default(),
            LookAssets::new(),
        );
        let ground = FlatGround(GROUND_Z);
        let goes_home = |chase_m: f32, out_m: f32| {
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            mind.set_chase_fallback(chase_m);
            let mut at = east(out_m);
            let seen = [Seen {
                entity: 7,
                position: east(out_m + PLAYER_AHEAD_M),
                facing: None,
            }];
            (0..STEPS).any(|step| {
                mind.step(&ai, &mut at, &alone_with(step * STEP_MS, &seen, &ground));
                mind.returning(&ai)
            })
        };
        assert!(!goes_home(NORMAL_CHASE_M, 40.0), "a normal mob at 40 m");
        assert!(
            goes_home(NORMAL_CHASE_M, 50.0),
            "a normal mob past 50 yards"
        );
        assert!(!goes_home(NAMED_CHASE_M, 60.0), "a named mob at 60 m");
        assert!(goes_home(NAMED_CHASE_M, 70.0), "a named mob past 75 yards");
    }

    /// A strafe field the node leaves unset comes from the slice's strafe config by its CRC (the
    /// undead pistoleer's `m_lateralMovementFrequencyMin` 1 and `Max` 3).
    #[test]
    fn a_strafe_takes_its_lateral_frequency_from_the_slice_config() {
        const LATERAL_MIN_S: f64 = 1.0;
        let kind = name_in(&mut test_ai_data(), "Strafe");
        let config = NavConfig {
            action_params: vec![(
                nw_formats::objectstream::lowercase_crc32(LATERAL_MIN_FIELD),
                Value::Float(LATERAL_MIN_S as f32),
            )],
            ..nw_ai::build::run_config(kind)
        };
        assert_eq!(
            strafe_config_number(Some(&config), LATERAL_MIN_FIELD),
            Some(LATERAL_MIN_S)
        );
        assert_eq!(strafe_config_number(Some(&config), LATERAL_MAX_FIELD), None);
        assert_eq!(strafe_config_number(None, LATERAL_MIN_FIELD), None);
    }

    /// A pick that checks no path takes a floor point behind a wall; one that checks the path
    /// to its anchor (the mob) does not (`CheckPathToAnchor`; the beach sword sailor's
    /// `ResetToWaypoint` checks none).
    #[test]
    fn a_pick_checks_the_path_only_when_its_node_asks() {
        const BEHIND_WALL_M: f32 = 5.0;
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, east(BEHIND_WALL_M), 0.0, 1, None).expect("a tree");
        let params = SelectPositionParams {
            origin: PositionType::SpawnPosition,
            anchor: PositionType::Own,
            ..test_support::exact_pick()
        };
        let mut view = mind.state.view(&ai, START, 0, false);
        view.ground = Some(&Wall);
        assert_eq!(
            view.select_position(&params, &NoBoard).map(position_of),
            Some(east(BEHIND_WALL_M)),
            "no path check"
        );
        let checked = SelectPositionParams {
            check_path_to_anchor: true,
            ..params
        };
        assert_eq!(
            view.select_position(&checked, &NoBoard),
            None,
            "through the wall"
        );
    }

    /// Play of 2026-12-26: wandering mobs picked places inside rocks, which no way reaches.
    #[test]
    fn a_pick_inside_a_rock_becomes_the_nearest_place_out_of_it() {
        /// Flat ground with a rock of [`Boulder::RADIUS_M`] around [`START`]; no walk map.
        struct Boulder;
        impl Boulder {
            const RADIUS_M: f32 = 1.0;
        }
        impl Ground for Boulder {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }

            fn no_stand(&self, feet: Position) -> bool {
                feet.horizontal_distance(START) < Self::RADIUS_M
            }
        }
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let params = SelectPositionParams {
            origin: PositionType::SpawnPosition,
            anchor: PositionType::Own,
            ..test_support::exact_pick()
        };
        let mut view = mind.state.view(&ai, east(5.0), 0, false);
        view.ground = Some(&Boulder);
        let picked = view
            .select_position(&params, &NoBoard)
            .map(position_of)
            .expect("a place");
        assert!(!Boulder.no_stand(picked), "{picked:?}");
        assert!(picked.horizontal_distance(START) <= Boulder::RADIUS_M + FIT_STEP_M);
    }

    /// Play of 2026-12-26: with every attempt inside a large rock, the mob walked toward a place
    /// in the rock. A walk home (0 to 0.5 m from the home in the retail trees) keeps its point.
    #[test]
    fn a_far_pick_with_no_free_place_near_fails_and_a_walk_home_does_not() {
        /// Flat ground where no body may stand at all.
        struct Rock;
        impl Ground for Rock {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }

            fn no_stand(&self, _: Position) -> bool {
                true
            }
        }
        const ATTEMPTS: i64 = 5;
        const WANDER_M: f32 = 10.0;
        const HOME_M: f32 = 0.5;
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let mut view = mind.state.view(&ai, east(5.0), 0, false);
        view.ground = Some(&Rock);
        let pick = |range_max: f32| {
            let params = SelectPositionParams {
                origin: PositionType::SpawnPosition,
                anchor: PositionType::Own,
                range_max_param: Param::literal(Value::Float(range_max)),
                max_attempts_param: Param::literal(Value::Int(ATTEMPTS)),
                ..test_support::exact_pick()
            };
            view.select_position(&params, &NoBoard).map(position_of)
        };
        assert_eq!(pick(WANDER_M), None);
        let home = pick(HOME_M).expect("the walk home");
        assert!(home.horizontal_distance(START) <= HOME_M + 1e-3, "{home:?}");
    }

    /// A run config picks a point around its target. With the target in deep water no such point
    /// is free, and the mob runs to the shore, not nowhere.
    #[test]
    fn a_mob_runs_to_the_shore_when_its_target_is_in_deep_water() {
        const STEP_MS: u64 = 33;
        const UNTIL_MS: u64 = 15_000;
        const PICK_M: (f32, f32) = (1.5, 2.0);
        const SHORE_M: f32 = 8.0;
        const SWIMMER_M: f32 = 14.0;
        const NEAR_SHORE_M: f32 = 1.0;
        /// Flat ground with deep water east of [`SHORE_M`].
        struct Lake;
        impl Ground for Lake {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }

            fn no_stand(&self, feet: Position) -> bool {
                feet.x - START.x > SHORE_M
            }
        }
        let mut data = test_support::test_ai_data();
        let kind = data.name_id(RUN_CONFIG).expect("the config kind");
        let value = |metres: f32| Param::literal(Value::Float(metres));
        let run = data.archetypes[0]
            .nav_configs
            .iter_mut()
            .find(|config| config.kind == kind)
            .expect("the run config");
        run.select_position = Some(SelectPositionParams {
            origin: PositionType::Target,
            anchor: PositionType::Own,
            range_min: value(PICK_M.0),
            range_max: value(PICK_M.1),
            ..test_support::exact_pick()
        });
        let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
        let pool = PathPool::new(std::sync::Arc::new(Lake), 1, PATH_ASK_LIFE).expect("a pool");
        let seen = [Seen {
            entity: 7,
            position: east(SWIMMER_M),
            facing: None,
        }];
        let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let (mut at, mut farthest_m) = (START, 0.0f32);
        for now_ms in (0..UNTIL_MS).step_by(STEP_MS as usize) {
            let pending = mind.state.pending_path;
            let around = Surroundings {
                paths: Some(&pool),
                ..alone_with(now_ms, &seen, &Lake)
            };
            mind.step(&ai, &mut at, &around);
            assert!(!Lake.no_stand(at), "never in the water: {at:?}");
            farthest_m = farthest_m.max(at.x - START.x);
            if mind
                .state
                .pending_path
                .is_some_and(|ask| Some(ask) != pending)
            {
                mind.path_answered(&ai, &Lake, first_answer(&pool));
            }
        }
        assert!(farthest_m > SHORE_M - NEAR_SHORE_M, "{farthest_m}");
    }

    #[test]
    fn only_a_mob_that_swims_lives_and_fights_in_deep_water() {
        const STEP_MS: u64 = 33;
        const UNTIL_MS: u64 = 15_000;
        const SHORE_M: f32 = 8.0;
        const DEEP_M: f32 = 5.0;
        const PREY_M: f32 = 14.0;
        const HOME_M: f32 = SHORE_M + 0.4;
        /// flat ground under a lake east of [`SHORE_M`]
        struct Lake;
        impl Ground for Lake {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }

            fn water_surface(&self, x: f32, _: f32, _: f32) -> Option<f32> {
                (x - START.x > SHORE_M).then_some(GROUND_Z + DEEP_M)
            }
        }
        let seen = [Seen {
            entity: 7,
            position: east(PREY_M),
            facing: None,
        }];
        for swims in [true, false] {
            let mut data = test_support::test_ai_data();
            data.archetypes[0].swims = swims;
            let ai = MobAi::new(data, AiRates::default(), LookAssets::new());
            let mut mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
            let (mut at, mut farthest_m) = (START, 0.0f32);
            for now_ms in (0..UNTIL_MS).step_by(STEP_MS as usize) {
                mind.step(&ai, &mut at, &alone_with(now_ms, &seen, &Lake));
                farthest_m = farthest_m.max(at.x - START.x);
            }
            assert_eq!(farthest_m > SHORE_M, swims, "{farthest_m}");

            let mut mind = TreeMind::new(&ai, 0, east(HOME_M), 0.0, 1, None).expect("a tree");
            mind.step(&ai, &mut east(HOME_M), &alone_with(0, &[], &Lake));
            let home = mind.state.spawn;
            assert_eq!(home == east(HOME_M), swims, "{home:?}");
        }
    }

    /// Play of 2026-12-26: a pick down a slope hung in the air at the height of its origin.
    #[test]
    fn a_pick_down_a_slope_is_on_its_floor() {
        const OUT_M: f32 = 20.0;
        /// Ground that falls by this much for each metre east.
        const FALL: f32 = 0.3;
        struct Slope;
        impl Ground for Slope {
            fn height_at(&self, x: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z - (x - START.x) * FALL)
            }
        }
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let out = Param::literal(Value::Float(OUT_M));
        let params = SelectPositionParams {
            origin: PositionType::SpawnPosition,
            anchor: PositionType::Own,
            range_min_param: out,
            range_max_param: out,
            ..test_support::exact_pick()
        };
        // Its direction is from the origin to the mob.
        let mut view = mind.state.view(&ai, east(1.0), 0, false);
        view.ground = Some(&Slope);
        let picked = view
            .select_position(&params, &NoBoard)
            .map(position_of)
            .expect("a place");
        assert!((picked.x - START.x - OUT_M).abs() < 1e-3, "{picked:?}");
        assert!(
            (picked.z - (GROUND_Z - OUT_M * FALL)).abs() < 1e-3,
            "{picked:?}"
        );
    }

    /// A bridge that climbs from the mob's height: its pick is on the deck, not under it.
    #[test]
    fn a_pick_on_a_climbing_bridge_is_on_its_deck() {
        const OUT_M: f32 = 20.0;
        /// How much the deck climbs for each metre east: 2 m over the mob at the pick.
        const CLIMB: f32 = 0.1;
        struct Bridge {
            /// How far the ground lies under the mob's height.
            clear_m: f32,
        }
        impl Bridge {
            fn deck(x: f32) -> f32 {
                GROUND_Z + (x - START.x) * CLIMB
            }
        }
        impl Ground for Bridge {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z - self.clear_m)
            }

            fn floor_at(&self, x: f32, _: f32, z: f32) -> Option<f32> {
                let deck = Self::deck(x);
                Some(if deck <= z + FLOOR_SEARCH_ABOVE_M {
                    deck
                } else {
                    GROUND_Z - self.clear_m
                })
            }
        }
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let out = Param::literal(Value::Float(OUT_M));
        let params = SelectPositionParams {
            origin: PositionType::SpawnPosition,
            anchor: PositionType::Own,
            range_min_param: out,
            range_max_param: out,
            ..test_support::exact_pick()
        };
        for clear_m in [MAX_STEP_DOWN_M - 0.5, 4.0 * MAX_STEP_DOWN_M] {
            let bridge = Bridge { clear_m };
            // Its direction is from the origin to the mob.
            let mut view = mind.state.view(&ai, east(1.0), 0, false);
            view.ground = Some(&bridge);
            let picked = view
                .select_position(&params, &NoBoard)
                .map(position_of)
                .expect("a place");
            assert!(
                (picked.z - Bridge::deck(START.x + OUT_M)).abs() < 1e-3,
                "{clear_m} m over the ground: {picked:?}"
            );
        }
    }

    /// Ground without height data anywhere.
    struct NoHeights;

    impl Ground for NoHeights {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            None
        }
    }

    /// A pick that checks no path takes its point at the point's own height where the level has
    /// no height data, as the floor line keeps a body's height there (sim test 2026-11-12: the
    /// walk home to the spawn failed at once and the mob stood past its leash).
    #[test]
    fn a_pick_without_a_path_check_keeps_its_height_where_the_level_has_none() {
        const OUT_M: f32 = 55.0;
        let ai = test_ai(&[]);
        let mind = TreeMind::new(&ai, 0, START, 0.0, 1, None).expect("a tree");
        let params = SelectPositionParams {
            origin: PositionType::SpawnPosition,
            anchor: PositionType::Own,
            ..test_support::exact_pick()
        };
        let mut view = mind.state.view(&ai, east(OUT_M), 0, false);
        view.ground = Some(&NoHeights);
        assert_eq!(
            view.select_position(&params, &NoBoard).map(position_of),
            Some(START)
        );
    }
}
