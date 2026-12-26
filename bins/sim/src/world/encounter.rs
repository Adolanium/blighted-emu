// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tutorial of one player (live-tutorial note): its quest's task tree, its fights and its
//! move into the water.
//!
//! The quest `01_SoleSurvivor2` runs as a task tree ([`crate::objectives`]); the achievements it
//! sets unlock the client's videos, cutscenes, hints and doors. Beside the tree, the level's
//! entities run what their slices say ([`TutorialFlow`]): the encounters bring the creatures and
//! move the player into the water and into the arena. This module joins the two:
//!
//! - The first sailor waits near the player until the client ends its quick-time lesson (6638),
//!   then fights.
//! - Thorpe is not killed by a hit on retail (tutorial-ai note, section 6): at 60 % health he
//!   stops for an intermission, heals to full and comes back; at 50 % of his second health bar
//!   his scripted death comes, and the client starts the next cutscene. His death is no kill of
//!   the quest.
//! - The beach bag gives its items when the client takes them all (2939).
//! - The ruin chest: the client starts the interaction in its input; the server accepts it, and
//!   after the gather time ends it and gives two health potions.
//!
//! Every mob of the tutorial is personal: only its player sees it. A dead mob's body stays for
//! its kind's retail time, then it goes.
//!
//! How the mobs fight: a mob whose slice names a tree Server.pak has runs it (the risen
//! `corruptionentity_base` and the swarmers `corruptionswarmer_base`; `crate::mob_ai`). Three
//! have no tree in Server.pak (behavior-tree study, section 4.1, Observed: the club sailors'
//! `drowned/ftue/drowned_qte_basebehavior`, the legionnaires' `legion/legion_ftue/
//! legion_ftue_basebehavior`, Thorpe's `quest_npcs/ftue_thorpe_v2/ftue_thorpe_v2_basebehavior`;
//! the trace replay showed that no tree in the pak plays what they played, trace finding b):
//! they keep the paces measured from the retail tutorial below.

use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::{Gait, Position, TUTORIAL_START};

use nw_messages::components::InteractState;
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{BundleMember, InteractionRequest, MemberState};
use nw_world::tutorial_level::{EntityCard, TutorialCreature, TutorialEntity, TutorialLevel};

use super::tutorial_flow::{LevelStep, PlayerAt, TutorialFlow};
use crate::mobs::{
    Capsule, MobMove, MobReach, Mobs, MoveFragment, MoveHit, Pace, PaceAttack, PhaseTwo,
    VitalsSpawn,
};
use crate::objectives::{Effect, Event, KillTypes, ObjectiveRun, ObjectiveTree, TaskProgress};

/// How long a dead mob's body stays, by kind (retail: from its 3916 to its slot's stop; sailors
/// 5105, 5105 and 5136 ms; legionnaire 6055, signifier 6087; risen 7041; swarmers 7101-7123).
const SAILOR_CORPSE_MS: u64 = 5_105;
const LEGION_CORPSE_MS: u64 = 6_055;
const RISEN_CORPSE_MS: u64 = 7_041;
const SWARMER_CORPSE_MS: u64 = 7_101;
/// The video that hides the player's move into the water.
const SHIP_SINKING_VIDEO: &str = "ftue_intro3";
/// The slices of the beach bag and of the ruin chest.
const BAG_SLICE: &str = "/ftue_captainlootbag.dynamicslice";
const CHEST_SLICE: &str = "/master_lootcontainer.dynamicslice";
/// Thorpe's intermission starts when his health falls to this part of his maximum (retail
/// `Boss_Phase` entry: health 60 %; he stopped at 59.5 %).
const CAPTAIN_INTERMISSION_FRACTION: f64 = 0.6;
/// Thorpe's boss phase in his intermission (retail 403 at 493283).
const CAPTAIN_INTERMISSION_PHASE: u32 = 1;
/// Thorpe's boss phase at his end (retail 403 at 546981, with his death).
const CAPTAIN_END_PHASE: u32 = 3;
/// When he heals to full after the intermission starts (retail: 493283 to 499917 ms). Until then
/// hits on him do no damage (retail: five 2071 with amount 0 from 494210 to 499506).
const CAPTAIN_INTERMISSION_MS: u64 = 6_634;
/// How long he stands in his phase transition before he fights again (retail fragment
/// `Phase_Transition_1_to_2` from 493283 to 503682 ms).
const CAPTAIN_TRANSITION_MS: u64 = 10_399;
/// After the intermission, Thorpe's scripted death comes at this part of his maximum (retail
/// `Boss_Phase` entry: health 50 %; he ended at 48.1 %).
const CAPTAIN_END_FRACTION: f64 = 0.5;
/// `MB::InteractReplicatedState`.
const INTERACT_CLASS: u64 = 2930;
/// Retail time from the server's accept to the end of the gather.
const CHEST_GATHER_MS: u64 = 2023;
/// How long the loot tracker keeps the chest looted (retail newchar: reset 3,600 s after the
/// loot).
pub(super) const CHEST_LOCKOUT_MS: u64 = 3_600_000;
/// The lore the player learns when the quest ends (retail achievement bits 21-25, 27-31 and
/// 54-60 at 653960; xp-potion-exit note, section 3.2).
const LEAVING_LORE: [&str; 17] = [
    "Lore_Unlock_DeathandRebirthLore1a",
    "Lore_Unlock_DeathandRebirthLore1b",
    "Lore_Unlock_DeathandRebirthLore1c",
    "Lore_Unlock_DeathandRebirthLore1d",
    "Lore_Unlock_DeathandRebirthLore2",
    "Lore_Unlock_DeathandRebirthLore4a",
    "Lore_Unlock_DeathandRebirthLore4b",
    "Lore_Unlock_DeathandRebirthLore4c",
    "Lore_Unlock_DeathandRebirthLore4d",
    "Lore_Unlock_SealedCommission",
    "Lore_Unlock_GettingStarted_All",
    "Lore_Unlock_Mechanics_All",
    "Lore_Unlock_Crafting_All",
    "Lore_Unlock_TradingPost_All",
    "Lore_Unlock_Progression_All",
    "Lore_Unlock_Companies_All",
    "Lore_Unlock_Combat_All",
];
/// What the chest gives (retail: two health potions).
const CHEST_ITEM: &str = "PotionHealthT1";
const CHEST_QUANTITY: u32 = 2;

/// What a tutorial mob is to the script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// A sailor of the ship fight.
    Sailor,
    /// A mob of a later fight.
    Foe,
    /// Thorpe, the captain.
    Captain,
}

/// What the server knows of a kind of tutorial mob beside its place, level and look, which are
/// the level's ([`TutorialCreature`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct MobKind {
    /// Its vitals row.
    vitals: &'static str,
    role: Role,
    /// Its `CharacterComponent` constant, for the collision call at its death (live-tutorial
    /// note, section 7).
    collision: u64,
    /// How it fights without a tree: its measured pace; `None` for a mob that runs its tree.
    pace: Option<Pace>,
    /// How long its body stays after its death; `None`: until the player leaves the tutorial.
    corpse_ms: Option<u64>,
}

/// How the tutorial mobs fight (tutorial-ai and creature-animation session notes, live capture
/// 2026-09-12). The attack factor makes one landed hit as large as retail's on a player in
/// starter armor (keeping 0.6006): level 1 base damage 145.52 x the type's damage mod x factor x
/// 0.6006 = the retail 3601 amount. The swing gap is the AI's attack cooldown plus the attack's
/// length; the speed is its combat run speed; the hit delay is when retail's hit landed after the
/// attack started.
///
/// A pace's attack names the creature's damage table (its slice names it), the row of its plain
/// swing and the weapon item of its slice's paperdoll: a blocked hit takes the weapon's
/// `BlockStaminaDamage` x the row's `BlockStaminaDmgMod` x (1 - the blocker's `BlockStability` /
/// 100), the hit's 3601 tag is the row's damage type (combat audit, 2026-09-18).
const SAILOR_ATTACK: PaceAttack = PaceAttack {
    table: "DamnedDamageTable_Damned_FTUE",
    row: "Damned_1H_Club_Primary",
    weapon: "1hClubT2FTUE",
};
const LEGION_ATTACK: PaceAttack = PaceAttack {
    table: "LegionLegionnaireDamageTable",
    row: "Legionnaire_LightStab",
    weapon: "Legion_1HSpear",
};
/// Thorpe's: his attack factor fits his phase-one stab, `Attack_Stab_02_P1` (25.6 at 457997).
const THORPE_ATTACK: PaceAttack = PaceAttack {
    table: "DamnedCommanderFireDamageTable_FTUE",
    row: "Attack_Stab_02_P1",
    weapon: "1hSwordT2DamnedCommanderThorpeFire",
};
/// The body capsules of the paced tutorial creatures (collision note, section 2: their slices'
/// `CharacterComponent`).
const SAILOR_CAPSULE: Capsule = Capsule {
    radius_m: 0.4,
    height_m: 1.82,
    half_line_m: crate::mobs::UPRIGHT,
};
const ISLAND_CAPSULE: Capsule = Capsule {
    radius_m: 0.5,
    height_m: 1.8,
    half_line_m: crate::mobs::UPRIGHT,
};
/// Thorpe's body: radius 0.7 m (Observed); height Inferred: the slice's 1.4 m is the height
/// between the two round ends, so the whole body stands 1.4 + 2 x 0.7 = 2.8 m (a 2.5 m boss).
const THORPE_CAPSULE: Capsule = Capsule {
    radius_m: 0.7,
    height_m: 2.8,
    half_line_m: crate::mobs::UPRIGHT,
};
/// The lunges of their swings (collision note, section 3: the `Homing` and `CAGE-Damage` clips of
/// their attacks; the reach of the hit shape in front of the body is Inferred from the clips'
/// shapes, and every retail mob hit landed inside it plus the player's radius).
const SAILOR_REACH: MobReach = MobReach {
    lunge_max_m: 2.0,
    lunge_turn_rad: std::f32::consts::FRAC_PI_4,
    reach_m: 1.4,
};
const LEGION_REACH: MobReach = MobReach {
    lunge_max_m: 2.0,
    lunge_turn_rad: std::f32::consts::FRAC_PI_4,
    reach_m: 2.0,
};
/// Thorpe's stab: its hit box reaches 1.5 m in front of his root (Observed). His behaviour tree
/// keeps attacking while the target is nearer than 6 m (Observed, Server.pak
/// `ftue_thorpe_combatbehavior`), so his moves step in up to 4 m (Inferred: 6 m less his reach
/// and the player's radius).
const THORPE_REACH: MobReach = MobReach {
    lunge_max_m: 4.0,
    lunge_turn_rad: std::f32::consts::PI,
    reach_m: 1.5,
};
/// The 3601 item scale of the sailors' hits (swing note: 0.6006 on every sailor hit).
const SAILOR_HIT_SCALE: f32 = 0.6006;
/// The 3601 item scale of the legionnaires' and Thorpe's hits (0.5612 on all of the island's).
const ISLAND_HIT_SCALE: f32 = 0.5612;
/// Ship sailors (damage mod 0.5): both landed hits did 12.97; cooldown 1-2 s + attack 1.5-2.0 s;
/// run 5.5 m/s; hit at 456 ms. Its swing: the club primary (Inferred: no blocked sailor hit is in
/// the capture).
///
/// Gait (ship-mobs note, section 2.1): swings started at 0.89-1.81 m; runs only closed gaps of
/// 4-12 m; nearer it walked (`WalkToTarget` max 1.25 m/s).
const SAILOR_PACE: Pace = Pace {
    attack_factor: 0.2968,
    swing_gap_ms: (2_500, 4_000),
    speed_mps: 5.5,
    hit_delay_ms: 456,
    attack: SAILOR_ATTACK,
    gait: Gait {
        swing_start_m: 1.8,
        run_beyond_m: 4.0,
        walk_speed_mps: 1.25,
    },
    // Its sailor slice ambient vision 30 m (tutorial-ai-behavior note).
    sight_m: 30.0,
    hit_scale: SAILOR_HIT_SCALE,
    capsule: SAILOR_CAPSULE,
    reach: Some(SAILOR_REACH),
    moves: &[],
    phase_two: None,
};
/// Legionnaire and signifier (damage mod 0.7): 18.70 (262336); cooldown 1-1.5 s + stab about
/// 0.9-1.2 s; run 5.5 m/s; hit at 627 ms. A blocked light stab took 14.6 stamina (266620).
///
/// Gait (tutorial-ai-behavior note, section 3): it attacks at 1.5 m and stabs to 3 m (Inferred:
/// runs beyond 3 m); strafe max 1.25 m/s. Without a target it stands at its spawn (retail; live
/// 2026-09-18, a wander took it into the ruin wall).
const LEGION_PACE: Pace = Pace {
    attack_factor: 0.3057,
    swing_gap_ms: (1_900, 2_700),
    speed_mps: 5.5,
    hit_delay_ms: 627,
    attack: LEGION_ATTACK,
    gait: Gait {
        swing_start_m: 1.5,
        run_beyond_m: 3.0,
        walk_speed_mps: 1.25,
    },
    // Its legion slice ambient vision 12 m (tutorial-ai-behavior note).
    sight_m: 12.0,
    hit_scale: ISLAND_HIT_SCALE,
    capsule: ISLAND_CAPSULE,
    reach: Some(LEGION_REACH),
    moves: &[],
    phase_two: None,
};
/// One hit of a Thorpe move at `at_ms` after its start, of the row `row` of his table
/// (`javelindata_damagetable_damned_commander_ftue`): its coefficient over his attack's, its
/// damage type, its `AI_FireDMG` affix and its `BlockStaminaDmgMod`. His first phase swings the
/// `_P1` rows, which have no fire affix; his second phase the plain rows.
const fn thorpe_hit(at_ms: u64, row: &'static str) -> MoveHit {
    MoveHit { at_ms, row }
}

const fn fragment(fragment: u16, action: u16, tail: u8) -> MoveFragment {
    MoveFragment {
        fragment,
        action,
        tail,
    }
}

/// Thorpe's attacks (boss note, from `commander_controllerdefs.xml` and the retail fight): the
/// fragment, its length, and when each hit landed after it started.
const THORPE_STAB_01: MobMove = MobMove {
    fragment: fragment(58, 28, 0xa5),
    length_ms: 1_434,
    hits: &[thorpe_hit(595, "Attack_Stab_01_P1")],
};
const THORPE_STAB_02: MobMove = MobMove {
    fragment: fragment(59, 29, 0x85),
    length_ms: 1_528,
    hits: &[thorpe_hit(811, "Attack_Stab_02_P1")],
};
const THORPE_SWIPE_L: MobMove = MobMove {
    fragment: fragment(48, 30, 0x6d),
    length_ms: 2_040,
    hits: &[thorpe_hit(1_020, "Attack_SwipeL_01_P1")],
};
const THORPE_SWIPE_R: MobMove = MobMove {
    fragment: fragment(50, 33, 0xd1),
    length_ms: 2_180,
    hits: &[thorpe_hit(944, "Attack_SwipeR_01_P1")],
};
/// Three hits: two `Attack_Flurry_Combo` and the `Attack_Flurry_Finisher`.
const THORPE_FLURRY: MobMove = MobMove {
    fragment: fragment(53, 19, 0x8e),
    length_ms: 2_800,
    hits: &[
        thorpe_hit(781, "Attack_Flurry_Combo"),
        thorpe_hit(1_249, "Attack_Flurry_Combo"),
        thorpe_hit(1_915, "Attack_Flurry_Finisher"),
    ],
};
/// No retail overhead slash landed, so its hit comes when its damage window opens: the
/// `CAGE-Damage` clip of `Attack_Overhead_Slash` in `npc_commander_1h_swordanims.adb` starts
/// 1.038 s into the fragment (row `Attack_Overhead_Slash`). The retail hits of his other moves
/// landed 0 to 117 ms after their windows opened in the same file (stab 01 at 0.594 s: 595 ms;
/// flurry at 0.725, 1.219 and 1.860 s: 781, 1249 and 1915 ms).
const THORPE_OVERHEAD: MobMove = MobMove {
    fragment: fragment(54, 23, 0x2f),
    length_ms: 2_233,
    hits: &[thorpe_hit(1_038, "Attack_Overhead_Slash")],
};
/// His first phase: the stabs and swipes of the retail fight.
const THORPE_MOVES: [MobMove; 4] = [
    THORPE_STAB_01,
    THORPE_STAB_02,
    THORPE_SWIPE_L,
    THORPE_SWIPE_R,
];
/// His second-phase stab and right swipe: the rows with fire.
const THORPE_STAB_02_FIRE: MobMove = MobMove {
    hits: &[thorpe_hit(811, "Attack_Stab_02")],
    ..THORPE_STAB_02
};
const THORPE_SWIPE_R_FIRE: MobMove = MobMove {
    hits: &[thorpe_hit(944, "Attack_SwipeR_01")],
    ..THORPE_SWIPE_R
};
/// His second phase: retail swung the flurry 4 times in 7 attacks, so it is in twice.
const THORPE_PHASE_TWO_MOVES: [MobMove; 5] = [
    THORPE_STAB_02_FIRE,
    THORPE_SWIPE_R_FIRE,
    THORPE_FLURRY,
    THORPE_FLURRY,
    THORPE_OVERHEAD,
];
/// Thorpe's second phase: status `AI_FTUE_Thorpe_Phase_2` adds 1.2 to his damage (retail: stab
/// 42.259 + 14.086 = 0.28 x 2.2 of 91.47).
const THORPE_PHASE_TWO: PhaseTwo = PhaseTwo {
    moves: &THORPE_PHASE_TWO_MOVES,
    damage_mult: 2.2,
};

/// His shoulder charge's outro: an `Attack_Upwards_Slash` (0.38, half fire) 117 ms in (retail
/// 506949 to 507066, 38.235 + 38.235).
const THORPE_CHARGE_OUTRO: MobMove = MobMove {
    fragment: fragment(68, 27, 0x77),
    length_ms: 1_504,
    hits: &[thorpe_hit(117, "Attack_Upwards_Slash")],
};
/// His phase transition, combat tell and charge (boss note, `commander_controllerdefs.xml`).
const THORPE_PHASE_TRANSITION: MoveFragment = fragment(66, 47, 0x2d);
const THORPE_COMBAT_TELL: MoveFragment = fragment(76, 12, 0x44);
const THORPE_CHARGE_START: MoveFragment = fragment(55, 24, 0xda);
const THORPE_CHARGE_LOOP: MoveFragment = fragment(56, 25, 0x04);
/// The tell starts this long after the transition ends (retail 503682 to 503750) and plays
/// 1367 ms; the charge start plays 1364 ms, its loop 468 ms.
const TELL_AFTER_TRANSITION_MS: u64 = 68;
const TELL_MS: u64 = 1_367;
const CHARGE_START_MS: u64 = 1_364;
const CHARGE_LOOP_MS: u64 = 468;
/// His charge speed (retail 25.7 m/s) and where it stops before the player (Inferred: the
/// retail loop ended about 2 m from the player).
const CHARGE_SPEED_MPS: f32 = 25.7;
const CHARGE_STOP_M: f32 = 2.0;
/// Milliseconds per second.
const MS_PER_SECOND_F32: f32 = 1_000.0;
/// The shockwave of his transition: 7748 ms after it starts it pushes the player 5 m away.
const SHOCKWAVE_AT_MS: u64 = 7_748;
const SHOCKWAVE_PUSH_M: f32 = 5.0;
/// How long a grab pull of the player takes (retail grab pulls: 200 to 300 ms).
const GRAB_PULL_MS: u64 = 282;
/// How long the shockwave's push of the player takes: retail moved the own body from the 2218
/// at 501031 until 501596, its last step of 1 cm or more (newchar 2026-09-12; 90 % of the way
/// at +271 ms, 99 % at +503 ms).
const SHOCKWAVE_PUSH_MS: u64 = 565;
/// His force grab: its fragment and length (retail 2200 to 2232 ms).
const THORPE_FORCE_GRAB: MoveFragment = fragment(47, 14, 0xb8);
const GRAB_MS: u64 = 2_210;
/// His first grab may come this long into his fight (retail 3.6 s after the fountain cutscene
/// ended); later ones at least [`GRAB_INTERVAL_MS`] apart (retail 11.3 and 12.2 s).
const GRAB_FIRST_MS: u64 = 3_617;
const GRAB_INTERVAL_MS: u64 = 11_250;
/// He grabs only a player this far away (retail grabs started at 6.6 to 13 m).
const GRAB_MIN_DISTANCE_M: f32 = 6.5;
/// The spells of the grab, both at the player's place: when each starts after the grab does, and
/// how long its entity stays. Measured (retail's first grab: the spell entities came 650 and
/// 719 ms after his grab fragment and stayed 51 ms and 2,483 ms; the two later grabs the same
/// within a tick): no table row gives the times, his clip is in no tree of `Server.pak`.
const GRAB_SPELLS: [GrabSpell; 2] = [
    GrabSpell {
        spell: "AI_Thorpe_Force_Grab_Attach",
        after_ms: 650,
        lasts_ms: 51,
    },
    GrabSpell {
        spell: "AI_Thorpe_Force_Grab",
        after_ms: 719,
        lasts_ms: 2_483,
    },
];
/// The pull: when the spell's first change comes (retail 456719, 1735 ms into the first grab),
/// to 2 m in front of him (retail 1.1 to 3.9 m).
const GRAB_PULL_AT_MS: u64 = 1_735;
const GRAB_PULL_STOP_M: f32 = 2.0;

/// Thorpe (damage mod 1.125): 25.6 (457997). His AI cools down 1.0-1.35 s after each attack
/// (behavior tree); run 4.5 m/s.
///
/// Gait (boss note): he started his attacks 1.1 to 3.4 m from the player and closed the gap in
/// a straight line at 1.33 to 1.76 m/s; he runs beyond 9 m.
const THORPE_PACE: Pace = Pace {
    attack_factor: 0.2604,
    swing_gap_ms: (1_000, 1_350),
    speed_mps: 4.5,
    hit_delay_ms: 611,
    attack: THORPE_ATTACK,
    gait: Gait {
        swing_start_m: 3.4,
        run_beyond_m: 9.0,
        walk_speed_mps: 1.4,
    },
    // Its Thorpe slice ambient vision 20 m (tutorial-ai-behavior note).
    sight_m: 20.0,
    hit_scale: ISLAND_HIT_SCALE,
    capsule: THORPE_CAPSULE,
    reach: Some(THORPE_REACH),
    moves: &THORPE_MOVES,
    phase_two: Some(THORPE_PHASE_TWO),
};

/// How long after its spawn a mob that picks the player at once announces it: the client must
/// have made the mob first (facets note: retail 955 came 629 to 634 ms after the sailors' cards;
/// sent in the spawn tick live 2026-09-16, the client could not find the mob).
const SPAWN_PICK_DELAY_MS: u64 = 600;

/// The `CharacterComponent` constants of the tutorial mobs' prefabs.
const SAILOR_COLLISION: u64 = 0x2d2e_b7bf_87ae_c03f;
const LEGION_COLLISION: u64 = 0x8d6e_b762_2ca4_b0f0;
const SWARMER_COLLISION: u64 = 0x1283_1ae7_e65b_8fe9;
const CORRUPTION_COLLISION: u64 = 0x4885_e5b5_6a03_82e8;

const LEGION_VITALS: &str = "Legion_Legionnaire_FTUE";
/// The mobs of the tutorial.
const MOB_KINDS: [MobKind; 5] = [
    MobKind {
        vitals: "Corrupted_Sailor_1H_Club_FTUE",
        role: Role::Sailor,
        collision: SAILOR_COLLISION,
        pace: Some(SAILOR_PACE),
        corpse_ms: Some(SAILOR_CORPSE_MS),
    },
    MobKind {
        vitals: LEGION_VITALS,
        role: Role::Foe,
        collision: LEGION_COLLISION,
        pace: Some(LEGION_PACE),
        corpse_ms: Some(LEGION_CORPSE_MS),
    },
    MobKind {
        vitals: "Corruption_Entity",
        role: Role::Foe,
        collision: CORRUPTION_COLLISION,
        pace: None,
        corpse_ms: Some(RISEN_CORPSE_MS),
    },
    MobKind {
        vitals: "Corruption_Entity_Crawler_FTUE",
        role: Role::Foe,
        collision: SWARMER_COLLISION,
        pace: None,
        corpse_ms: Some(SWARMER_CORPSE_MS),
    },
    MobKind {
        vitals: "Damned_Commander_FTUE",
        role: Role::Captain,
        collision: LEGION_COLLISION,
        pace: Some(THORPE_PACE),
        // His body stays until the player leaves the tutorial: retail never stopped his slot
        // after his 3916 (newchar 2026-09-12: 546969 to the 502 at 653910; newchar 2026-09-18:
        // 437309 to the 502 at 448027).
        corpse_ms: None,
    },
];

const fn point(x: f32, y: f32, z: f32) -> Position {
    Position { x, y, z }
}

/// Where a player who dies comes back, from the task that starts a fight on: where the player
/// stood then (Observed: the client's position at the task in three live runs, 2026-09-18; the
/// median). A teleporter of the level gives its own place ([`LevelStep::MovePlayer`]); the level
/// has none at these fights.
const RESPAWN_AFTER: [(&str, Position); 3] = [
    ("01_SoleSurvivor2_UnlockDoor", point(720.59, 362.05, 19.59)),
    (
        "01_SoleSurvivor2_FTUE_First_Fight_Trigger",
        point(697.25, 379.50, 24.34),
    ),
    (
        "01_SoleSurvivor2_Combat02_Trigger_Failsafe_ForClimb",
        point(606.66, 412.75, 20.03),
    ),
];

/// The spawn of `creature`.
fn spawn_of(creature: &TutorialCreature) -> VitalsSpawn {
    let category = Some(creature.category.as_str()).filter(|category| !category.is_empty());
    VitalsSpawn {
        vitals_id: lowercase_crc32(&creature.vitals),
        category_id: category.map_or(0, lowercase_crc32),
        level: creature.level,
        position: creature.position,
        is_encounter: true,
        ..VitalsSpawn::default()
    }
}

/// A spell of Thorpe's grab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GrabSpell {
    /// Its `SpellData` row.
    spell: &'static str,
    after_ms: u64,
    lasts_ms: u64,
}

/// An entity of the level that the script works with.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Prop {
    /// Its place in the level's table.
    index: usize,
    /// Its GDE id, which is its facet entity.
    id: u64,
    at: Position,
    /// The component of its interact state.
    interact: Option<u64>,
}

impl Prop {
    /// The entity of `level` whose slice path ends with `slice`.
    fn of(level: &TutorialLevel, slice: &str) -> Option<Self> {
        let is_it = |entity: &&TutorialEntity| entity.slice.ends_with(slice);
        let index = level.entities.iter().position(|entity| is_it(&entity))?;
        let entity = &level.entities[index];
        let EntityCard::Level(id) = entity.card else {
            return None;
        };
        let interact = entity
            .states
            .iter()
            .find(|state| state.class == INTERACT_CLASS);
        Some(Self {
            index,
            id,
            at: Position::of_point(entity.position),
            interact: interact.map(|state| state.component),
        })
    }

    /// Whether `target` names it: the first half of a level entity's `GdeRef` is its id.
    fn is(&self, target: &[u8; RAW_ID_LEN]) -> bool {
        nw_messages::facet_of_raw_id(target) == self.id
    }
}

/// Where Thorpe's script stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptainPhase {
    /// His first health bar.
    First,
    /// He stands still until `until_ms`, then heals to full.
    Intermission { until_ms: u64 },
    /// His second health bar.
    Second,
}

/// What the tutorial asks of the server for its player.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Order {
    /// Set this achievement.
    Achievement(String),
    /// Remove this many of this item.
    RemoveItem(String, u32),
    /// Give this many of this item.
    GiveItem(String, u32),
    /// The player's potions of this item become a new stack of this many in quick slot 1, and
    /// its cooldowns end (retail when the quest ends).
    RefillPotions(String, u32),
    /// Move the player here, facing `facing` (yaw, radians).
    MoveTo(Position, f32),
    /// The player gets the experience of a kill of a mob of this level (`RewardData`
    /// `KillExperience`, times `javelin.xp-multipliers.character`; retail: 20 per legion or
    /// corrupted kill, 120 in all, xp-potion-exit note, section 1).
    KillExperience(u32),
    /// Clear this achievement.
    LockAchievement(String),
    /// What a level entity does: it shows, changes or hides.
    Level(LevelStep),
    /// The beach bag, this level entity, gets its items.
    FillBag(usize),
    /// Cast `cast` shows: mob `mob` casts spell `spell` at the player's place.
    Cast {
        /// The mob's entity number.
        mob: u64,
        /// The `SpellData` row.
        spell: &'static str,
        /// Its number in this tutorial.
        cast: u32,
    },
    /// This cast goes.
    EndCast(u32),
    /// Accept this gather.
    AcceptGather(InteractionRequest),
    /// End this gather of the object at this place.
    EndGather(InteractionRequest, Position),
    /// This mob picked the player as its target; a sailor's tutorial AI also saw it.
    Targeted {
        /// The mob's entity number.
        mob: u64,
        /// Whether it has the tutorial AI (the sailors).
        tutorial_ai: bool,
    },
    /// This boss mob is in boss phase `phase` now.
    BossPhase {
        /// The mob's entity number.
        mob: u64,
        /// Its phase.
        phase: u32,
    },
    /// This mob died: it drops the player as its target and stops colliding.
    Died {
        /// The mob's entity number.
        mob: u64,
        /// Its `CharacterComponent` constant.
        collision: u64,
    },
    /// This mob plays this move fragment for this long.
    PlayMove {
        /// The mob's entity number.
        mob: u64,
        /// The fragment.
        fragment: MoveFragment,
        /// How long it plays.
        length_ms: u64,
    },
    /// This mob swings this move at the player.
    Swing {
        /// The mob's entity number.
        mob: u64,
        /// The move.
        mob_move: MobMove,
    },
    /// The server moves the player for `length_ms` as `shove` says from mob `mob`.
    Shove {
        /// The mob's entity number.
        mob: u64,
        /// Where to.
        shove: Shove,
        /// How long the move takes.
        length_ms: u64,
    },
    /// A creature's blow reaches the player without damage (2218).
    Blow,
}

/// Where the server moves the player, from a mob.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Shove {
    /// To this distance in front of the mob (a pull).
    To(f32),
    /// This far further away from the mob (a push).
    Away(f32),
}

/// A living tutorial mob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fighter {
    entity: u64,
    /// Its place in the level's creatures.
    creature: usize,
    vitals_id: u32,
    level: u32,
    role: Role,
    collision: u64,
    /// Its pick of the player (2415) went out.
    announced: bool,
    /// When a mob that picks the player at its spawn announces it; `None` for a mob that picks
    /// the player when it first sees it.
    announce_at_ms: Option<u64>,
    /// How long its body stays after its death; `None`: until the player leaves the tutorial.
    corpse_ms: Option<u64>,
}

/// The tutorial of one player.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Tutorial {
    owner: u64,
    run: ObjectiveRun,
    /// The level's entities.
    flow: TutorialFlow,
    /// The beach bag and the ruin chest of the level.
    bag: Option<Prop>,
    chest: Option<Prop>,
    /// Where Thorpe's script stands.
    captain: CaptainPhase,
    /// The end of the quest gave its rewards.
    rewarded: bool,
    fighters: Vec<Fighter>,
    /// Dead mobs and when their bodies go; `None`: when the player leaves.
    corpses: Vec<(u64, Option<u64>)>,
    bag_taken: bool,
    /// Whether a chest gather runs.
    gathering: bool,
    /// The interaction id of the last accepted gather: the client repeats its last input records
    /// in later messages, so one press comes up to three times.
    last_interaction: Option<u64>,
    chest_looted: bool,
    /// Orders due later, with their times.
    later: Vec<(u64, Order)>,
    /// The time of the call being handled.
    now_ms: u64,
    /// Thorpe casts or charges until this time: he starts no other script then.
    captain_busy_until_ms: u64,
    /// When Thorpe may grab next; `None` before his fight.
    next_grab_ms: Option<u64>,
    /// Spells cast at the player so far.
    casts: u32,
    /// Thorpe's charge runs from the first to the second time.
    charge: Option<(u64, u64)>,
    /// The time of the last tick of Thorpe's script.
    captain_ticked_ms: u64,
    /// The player is dead: Thorpe neither charges nor grabs it.
    player_dead: bool,
    /// Where the player comes back after a death: the ship's deck, where the level last moved
    /// it, or the start of the newest fight (the death screen: "You will gain access to a
    /// choice of respawn locations later in the game").
    respawn_at: Position,
}

impl Tutorial {
    /// The tutorial of player `owner` at `now_ms` in the level `level`: the quest of `tree` starts,
    /// and the level runs. The orders of the quest's first tasks.
    pub(super) fn start(
        owner: u64,
        tree: Arc<ObjectiveTree>,
        level: &Arc<TutorialLevel>,
        now_ms: u64,
    ) -> (Self, Vec<Order>) {
        let (run, effects) = ObjectiveRun::start(tree, now_ms);
        let mut tutorial = Self {
            owner,
            run,
            flow: TutorialFlow::start(level, owner, now_ms),
            bag: Prop::of(level, BAG_SLICE),
            chest: Prop::of(level, CHEST_SLICE),
            captain: CaptainPhase::First,
            rewarded: false,
            fighters: Vec::new(),
            corpses: Vec::new(),
            bag_taken: false,
            gathering: false,
            last_interaction: None,
            chest_looted: false,
            later: Vec::new(),
            now_ms,
            captain_busy_until_ms: 0,
            next_grab_ms: None,
            casts: 0,
            charge: None,
            captain_ticked_ms: now_ms,
            player_dead: false,
            respawn_at: TUTORIAL_START,
        };
        let mut orders = Vec::new();
        tracing::info!(player = owner, "tutorial: the quest starts");
        tutorial.apply(effects, &mut orders);
        (tutorial, orders)
    }

    /// Does the steps `steps` of the level.
    fn level_steps(&mut self, steps: Vec<LevelStep>, mobs: &mut Mobs, orders: &mut Vec<Order>) {
        for step in steps {
            match step {
                LevelStep::Creature { index, held } => self.spawn(index, mobs, held),
                LevelStep::MovePlayer(to, facing) => {
                    self.respawn_at = to;
                    orders.push(Order::MoveTo(to, facing));
                    tracing::info!(
                        player = self.owner,
                        ?to,
                        "tutorial: the level moves the player"
                    );
                }
                LevelStep::Show(index, _) => {
                    orders.push(Order::Level(step));
                    let bag = self.bag.filter(|bag| bag.index == index && !self.bag_taken);
                    if bag.is_some() {
                        orders.push(Order::FillBag(index));
                    }
                }
                LevelStep::Change(..) | LevelStep::Hide(_) => orders.push(Order::Level(step)),
            }
        }
    }

    /// Spawns creature `index` of the level, held idle when `held`; a mob that fights at once
    /// targets the player [`SPAWN_PICK_DELAY_MS`] later (`announce_targets`).
    fn spawn(&mut self, index: usize, mobs: &mut Mobs, held: bool) {
        let creature = &self.flow.level().creatures[index];
        let Some(kind) = MOB_KINDS.iter().find(|kind| kind.vitals == creature.vitals) else {
            tracing::warn!(vitals = creature.vitals, "unknown tutorial mob");
            return;
        };
        let spawn = spawn_of(creature);
        let (vitals_id, level, asset) = (spawn.vitals_id, spawn.level, Some(creature.asset));
        let Some(entity) =
            mobs.spawn_personal(spawn, self.owner, held, kind.pace, asset, self.now_ms)
        else {
            tracing::warn!(vitals = creature.vitals, "tutorial mob without combat rows");
            return;
        };
        tracing::info!(
            player = self.owner,
            vitals = kind.vitals,
            "tutorial: a mob comes"
        );
        // Retail: the sailors and Thorpe pick the player 0.3-0.6 s after their cards; the island's
        // foes when they first see it (legionnaire 25 s after its card with the player 3.7-8.1 m
        // away, signifier 56 s and 9.8 m, the risen group 7-9 s): see `announce_targets`.
        let picks_at_spawn = !held && kind.role != Role::Foe;
        self.fighters.push(Fighter {
            entity,
            creature: index,
            vitals_id,
            level,
            role: kind.role,
            collision: kind.collision,
            announced: false,
            announce_at_ms: picks_at_spawn.then_some(self.now_ms + SPAWN_PICK_DELAY_MS),
            corpse_ms: kind.corpse_ms,
        });
        // Thorpe fights the player from his spawn (retail 2415 at 451137 with the player 26.5 m
        // away, beyond the brain's sight).
        if kind.role == Role::Captain && !held {
            mobs.provoke(entity, self.owner, self.now_ms);
        }
    }

    /// The pick of the player (2415) of each mob whose spawn pick is due, or whose brain first
    /// took the player as its target.
    fn announce_targets(&mut self, mobs: &Mobs, orders: &mut Vec<Order>) {
        for fighter in &mut self.fighters {
            let due = fighter.announce_at_ms.map_or_else(
                || mobs.target(fighter.entity) == Some(self.owner),
                |at| self.now_ms >= at,
            );
            if !fighter.announced && due {
                fighter.announced = true;
                orders.push(Order::Targeted {
                    mob: fighter.entity,
                    tutorial_ai: fighter.role == Role::Sailor,
                });
            }
        }
    }

    /// The quick-time lesson `lesson` ended at `now_ms`: the sailor that waited for it fights and
    /// targets the player.
    pub(super) fn lesson_done(&mut self, lesson: u32, mobs: &mut Mobs, now_ms: u64) -> Vec<Order> {
        self.now_ms = now_ms;
        let mut orders = Vec::new();
        let Some(steps) = self.flow.lesson_done(lesson, now_ms) else {
            return orders;
        };
        self.level_steps(steps, mobs, &mut orders);
        mobs.release(self.owner, now_ms);
        tracing::info!(player = self.owner, "tutorial: the first sailor fights");
        for fighter in &mut self.fighters {
            if fighter.role == Role::Sailor {
                fighter.announced = true;
                orders.push(Order::Targeted {
                    mob: fighter.entity,
                    tutorial_ai: true,
                });
            }
        }
        orders
    }

    /// The player takes all items of container `container` at `now_ms`: the beach bag's place in
    /// the level's table and its facet entity when it is the bag and still held them (once per
    /// tutorial), and the orders of what the bag does then.
    pub(super) fn take_bag(
        &mut self,
        container: &[u8; RAW_ID_LEN],
        mobs: &mut Mobs,
        now_ms: u64,
    ) -> Option<(usize, u64, Vec<Order>)> {
        let bag = self
            .bag
            .filter(|bag| bag.is(container) && !self.bag_taken)?;
        self.bag_taken = true;
        self.now_ms = now_ms;
        let steps = self.flow.emptied(bag.index, now_ms);
        let mut orders = Vec::new();
        self.level_steps(steps, mobs, &mut orders);
        Some((bag.index, bag.id, orders))
    }

    /// The chest `chest` is in use by `users` players.
    fn chest_used(chest: &Prop, users: u32) -> Option<Order> {
        let state = MemberState::Interact(InteractState {
            enabled: None,
            has_interactors: Some(users),
        });
        let component = chest.interact?;
        let members = vec![BundleMember { component, state }];
        Some(Order::Level(LevelStep::Change(chest.index, members)))
    }

    /// The client starts interaction `request` at `now_ms`: a use of the chest is accepted, and
    /// the gather ends after the retail gather time, with the potions the first time.
    pub(super) fn interact(&mut self, request: InteractionRequest, now_ms: u64) -> Vec<Order> {
        let chest = self.chest.filter(|chest| chest.is(&request.target));
        let Some(chest) =
            chest.filter(|_| !self.gathering && self.last_interaction != Some(request.interaction))
        else {
            return Vec::new();
        };
        self.gathering = true;
        self.last_interaction = Some(request.interaction);
        let done_at = now_ms + CHEST_GATHER_MS;
        self.later
            .push((done_at, Order::EndGather(request, chest.at)));
        let freed = Self::chest_used(&chest, 0);
        self.later.extend(freed.map(|order| (done_at, order)));
        if !std::mem::replace(&mut self.chest_looted, true) {
            self.later.push((
                done_at,
                Order::GiveItem(CHEST_ITEM.to_owned(), CHEST_QUANTITY),
            ));
        }
        tracing::info!(player = self.owner, "tutorial: the chest is opened");
        std::iter::once(Order::AcceptGather(request))
            .chain(Self::chest_used(&chest, 1))
            .collect()
    }

    /// The client says at `now_ms` that the player came into a trigger area of the level entity
    /// that `entity` names.
    pub(super) fn passed(
        &mut self,
        entity: &[u8; RAW_ID_LEN],
        mobs: &mut Mobs,
        now_ms: u64,
    ) -> Vec<Order> {
        self.now_ms = now_ms;
        let id = nw_messages::facet_of_raw_id(entity);
        let steps = self.flow.passed(id, now_ms);
        let mut orders = Vec::new();
        self.level_steps(steps, mobs, &mut orders);
        orders
    }

    /// The orders of the quest's waiting item tasks that the player's items `held` (item id,
    /// quantity, worn) already meet, at `now_ms`.
    pub(super) fn sync_held(&mut self, held: &[(&str, u32, bool)], now_ms: u64) -> Vec<Order> {
        self.now_ms = now_ms;
        let mut orders = Vec::new();
        let effects = self.run.sync_held(held, now_ms);
        self.apply(effects, &mut orders);
        orders
    }

    /// The orders of game event `event` at `now_ms`.
    pub(super) fn event(&mut self, event: Event<'_>, mobs: &mut Mobs, now_ms: u64) -> Vec<Order> {
        self.now_ms = now_ms;
        let mut orders = Vec::new();
        let steps = match event {
            // A player who skips the video goes into the water at its end.
            Event::CinematicEnded(video) if video == lowercase_crc32(SHIP_SINKING_VIDEO) => {
                self.flow.move_now(now_ms)
            }
            Event::CutsceneEnded(cutscene) => self.flow.cutscene_ended(cutscene, now_ms),
            _ => Vec::new(),
        };
        self.level_steps(steps, mobs, &mut orders);
        let effects = self.run.event(event, now_ms);
        self.apply(effects, &mut orders);
        orders
    }

    /// Where the player comes back after a death in the tutorial.
    pub(super) const fn respawn_at(&self) -> Position {
        self.respawn_at
    }

    /// The living mobs of the script, and whether each told its pick of the player.
    pub(super) fn picks(&self) -> impl Iterator<Item = (u64, bool)> + '_ {
        self.fighters
            .iter()
            .map(|fighter| (fighter.entity, fighter.announced))
    }

    /// Whether the player lives: a dead player is no target of the script.
    pub(super) const fn player_alive(&mut self, alive: bool) {
        self.player_dead = !alive;
    }

    /// One tick at `now_ms` with the player as `player`: the level runs, deaths count as kills,
    /// Thorpe ends, bodies go, timers and later orders run, and areas are checked.
    pub(super) fn tick(
        &mut self,
        mobs: &mut Mobs,
        kill_types: &KillTypes,
        player: PlayerAt,
        now_ms: u64,
    ) -> Vec<Order> {
        self.now_ms = now_ms;
        let position = player.position;
        let mut orders = Vec::new();
        let steps = self.flow.tick(now_ms, player);
        self.level_steps(steps, mobs, &mut orders);
        self.end_captain(mobs, now_ms, &mut orders);
        self.captain_moves(mobs, position, now_ms, &mut orders);
        self.announce_targets(mobs, &mut orders);
        let (dead, living): (Vec<Fighter>, Vec<Fighter>) = self
            .fighters
            .iter()
            .partition(|fighter| mobs.health(fighter.entity).is_none_or(|health| health == 0));
        self.fighters = living;
        for fighter in &dead {
            tracing::info!(
                player = self.owner,
                mob = fighter.entity,
                "tutorial: a mob died"
            );
            self.corpses.push((
                fighter.entity,
                fighter.corpse_ms.map(|ms| now_ms.saturating_add(ms)),
            ));
            orders.push(Order::Died {
                mob: fighter.entity,
                collision: fighter.collision,
            });
            let steps = self.flow.died(fighter.creature, now_ms);
            self.level_steps(steps, mobs, &mut orders);
            // Thorpe's end is scripted, not a kill.
            if fighter.role == Role::Captain {
                continue;
            }
            // Retail gives experience for the island's foes only, not for the sailors.
            if fighter.role == Role::Foe {
                orders.push(Order::KillExperience(fighter.level));
            }
            if let Some((vitals_id, categories)) = kill_types.of(fighter.vitals_id) {
                let effects = self.run.event(
                    Event::Killed {
                        vitals_id,
                        categories,
                        // The tutorial's fighters come from its script, not from point spawners.
                        spawn_categories: &[],
                    },
                    now_ms,
                );
                self.apply(effects, &mut orders);
            }
        }
        self.corpses.retain(|(mob, gone_at_ms)| {
            let stays = gone_at_ms.is_none_or(|gone_at_ms| now_ms < gone_at_ms);
            if !stays {
                mobs.remove_personal(*mob);
            }
            stays
        });
        let effects = self.run.tick(now_ms);
        self.apply(effects, &mut orders);
        let effects = self.run.event(Event::Moved(position), now_ms);
        self.apply(effects, &mut orders);
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.later)
            .into_iter()
            .partition(|(at, _)| now_ms >= *at);
        self.later = later;
        for (_, order) in due {
            if matches!(order, Order::EndGather(..)) {
                self.gathering = false;
            }
            orders.push(order);
        }
        orders
    }

    /// Runs Thorpe's script at `now_ms`: the intermission at 60 % health, the full heal after
    /// it, and the end at 50 % of his second health bar; the intermission and the end set his
    /// boss phase.
    fn end_captain(&mut self, mobs: &mut Mobs, now_ms: u64, orders: &mut Vec<Order>) {
        let captains: Vec<u64> = self
            .fighters
            .iter()
            .filter(|fighter| fighter.role == Role::Captain)
            .map(|fighter| fighter.entity)
            .collect();
        for captain in captains {
            let Some(mob) = mobs.get_mut(captain) else {
                continue;
            };
            let (current, max) = (mob.health.current(), mob.health.max());
            let below =
                |fraction: f64| current > 0 && f64::from(current) <= f64::from(max) * fraction;
            match self.captain {
                CaptainPhase::First if below(CAPTAIN_INTERMISSION_FRACTION) => {
                    let until_ms = now_ms + CAPTAIN_INTERMISSION_MS;
                    self.captain = CaptainPhase::Intermission { until_ms };
                    mobs.absorb(captain, until_ms);
                    let busy_until_ms = self.transition(captain, now_ms, orders);
                    mobs.freeze(captain, busy_until_ms);
                    orders.push(Order::BossPhase {
                        mob: captain,
                        phase: CAPTAIN_INTERMISSION_PHASE,
                    });
                    tracing::info!(player = self.owner, "tutorial: Thorpe's intermission");
                }
                CaptainPhase::Intermission { until_ms } if now_ms >= until_ms => {
                    mob.health.refill();
                    mobs.enter_phase_two(captain);
                    self.captain = CaptainPhase::Second;
                }
                CaptainPhase::Second if below(CAPTAIN_END_FRACTION) => {
                    mob.health.take(current);
                    // A scripted end: the body neither chases nor swings any more.
                    mobs.died(captain, now_ms);
                    let steps = self.flow.boss_phase(CAPTAIN_END_PHASE, now_ms);
                    self.level_steps(steps, mobs, orders);
                    orders.push(Order::BossPhase {
                        mob: captain,
                        phase: CAPTAIN_END_PHASE,
                    });
                    tracing::info!(player = self.owner, "tutorial: Thorpe is beaten");
                }
                _ => {}
            }
        }
    }

    /// Thorpe's phase transition starts at `now_ms` (retail 493283): its fragment plays for the
    /// whole transition; his shockwave knocks the player away (retail 501031: a 2218 with no
    /// damage and a 5 m push); then he tells and charges (503750 to 507066). Until when he is
    /// busy.
    fn transition(&mut self, captain: u64, now_ms: u64, orders: &mut Vec<Order>) -> u64 {
        let play = |fragment, length_ms| Order::PlayMove {
            mob: captain,
            fragment,
            length_ms,
        };
        orders.push(play(THORPE_PHASE_TRANSITION, CAPTAIN_TRANSITION_MS));
        let shockwave_ms = now_ms + SHOCKWAVE_AT_MS;
        self.later.push((shockwave_ms, Order::Blow));
        self.later.push((
            shockwave_ms,
            Order::Shove {
                mob: captain,
                shove: Shove::Away(SHOCKWAVE_PUSH_M),
                length_ms: SHOCKWAVE_PUSH_MS,
            },
        ));
        let tell_ms = now_ms + CAPTAIN_TRANSITION_MS + TELL_AFTER_TRANSITION_MS;
        let charge_ms = tell_ms + TELL_MS;
        let loop_ms = charge_ms + CHARGE_START_MS;
        let outro_ms = loop_ms + CHARGE_LOOP_MS;
        self.later
            .push((tell_ms, play(THORPE_COMBAT_TELL, TELL_MS)));
        self.later
            .push((charge_ms, play(THORPE_CHARGE_START, CHARGE_START_MS)));
        self.later
            .push((loop_ms, play(THORPE_CHARGE_LOOP, CHARGE_LOOP_MS)));
        self.later.push((
            outro_ms,
            Order::Swing {
                mob: captain,
                mob_move: THORPE_CHARGE_OUTRO,
            },
        ));
        self.charge = Some((loop_ms, outro_ms));
        self.captain_busy_until_ms = outro_ms + THORPE_CHARGE_OUTRO.length_ms;
        self.captain_busy_until_ms
    }

    /// Thorpe's charge and force grabs at `now_ms`, with the player at `position`. In his charge
    /// loop he runs at the player at 25.7 m/s (retail 506481 to 506949, 12 m). He grabs a player
    /// at least [`GRAB_MIN_DISTANCE_M`] away, at most once per [`GRAB_INTERVAL_MS`] (retail
    /// 454984, 467215, 478467 and 517247): his grab fragment plays, the spells come with
    /// him and the player's place, and the spell pulls the player in front of him.
    fn captain_moves(
        &mut self,
        mobs: &mut Mobs,
        position: Position,
        now_ms: u64,
        orders: &mut Vec<Order>,
    ) {
        let last_tick_ms = std::mem::replace(&mut self.captain_ticked_ms, now_ms);
        // A dead player is no target; after its respawn the first grab waits again.
        if self.player_dead {
            self.charge = None;
            self.next_grab_ms = None;
            return;
        }
        let Some(captain) = self
            .fighters
            .iter()
            .find(|fighter| fighter.role == Role::Captain)
            .map(|fighter| fighter.entity)
        else {
            return;
        };
        let Some(at) = mobs
            .get_mut(captain)
            .filter(|mob| !mob.health.is_dead())
            .map(|mob| mob.position)
        else {
            return;
        };
        if let Some((start_ms, end_ms)) = self.charge {
            if now_ms >= end_ms {
                self.charge = None;
            } else if now_ms >= start_ms {
                // He runs only from the loop's start, not from the tick before it.
                let running_ms = now_ms.saturating_sub(last_tick_ms.max(start_ms));
                #[allow(clippy::cast_precision_loss, reason = "one tick of milliseconds")]
                let step_m = CHARGE_SPEED_MPS * running_ms as f32 / MS_PER_SECOND_F32;
                let left_m = (position.horizontal_distance(at) - CHARGE_STOP_M).max(0.0);
                mobs.lunge(captain, position, step_m.min(left_m));
            }
        }
        let next_grab_ms = *self.next_grab_ms.get_or_insert(now_ms + GRAB_FIRST_MS);
        let fighting = matches!(self.captain, CaptainPhase::First | CaptainPhase::Second);
        if !fighting
            || now_ms < next_grab_ms
            || now_ms < self.captain_busy_until_ms
            || position.horizontal_distance(at) < GRAB_MIN_DISTANCE_M
        {
            return;
        }
        self.next_grab_ms = Some(now_ms + GRAB_INTERVAL_MS);
        self.captain_busy_until_ms = now_ms + GRAB_MS;
        mobs.freeze(captain, now_ms + GRAB_MS);
        orders.push(Order::PlayMove {
            mob: captain,
            fragment: THORPE_FORCE_GRAB,
            length_ms: GRAB_MS,
        });
        for grab in GRAB_SPELLS {
            let cast = self.casts;
            self.casts += 1;
            let starts_ms = now_ms + grab.after_ms;
            let order = Order::Cast {
                mob: captain,
                spell: grab.spell,
                cast,
            };
            self.later.push((starts_ms, order));
            self.later
                .push((starts_ms + grab.lasts_ms, Order::EndCast(cast)));
        }
        self.later.push((
            now_ms + GRAB_PULL_AT_MS,
            Order::Shove {
                mob: captain,
                shove: Shove::To(GRAB_PULL_STOP_M),
                length_ms: GRAB_PULL_MS,
            },
        ));
        tracing::info!(player = self.owner, "tutorial: Thorpe's force grab");
    }

    /// Turns `effects` into orders; a task that starts a fight sets the respawn place.
    fn apply(&mut self, effects: Vec<Effect>, orders: &mut Vec<Order>) {
        for effect in effects {
            match effect {
                Effect::Achievement(id) => orders.push(Order::Achievement(id)),
                Effect::LockAchievement(id) => orders.push(Order::LockAchievement(id)),
                Effect::RemoveItem(id, count) => orders.push(Order::RemoveItem(id, count)),
                Effect::GiveItem(id, count) => orders.push(Order::GiveItem(id, count)),
                // The tutorial's tree fires no game event (build 25810808).
                Effect::GameEvent(event) => {
                    tracing::debug!(player = self.owner, %event, "tutorial game event");
                }
                // The tutorial's tree starts no objective (build 25810808).
                Effect::StartObjective(objective) => {
                    tracing::debug!(player = self.owner, %objective, "tutorial objective start");
                }
                Effect::Done(task) => {
                    let respawn = RESPAWN_AFTER
                        .iter()
                        .find(|(after, _)| after.eq_ignore_ascii_case(&task));
                    if let Some((_, at)) = respawn {
                        self.respawn_at = *at;
                    }
                    tracing::debug!(player = self.owner, %task, "tutorial task done");
                }
            }
        }
        if self.run.finished() && !std::mem::replace(&mut self.rewarded, true) {
            orders.extend(
                LEAVING_LORE
                    .iter()
                    .map(|lore| Order::Achievement((*lore).to_owned())),
            );
            orders.push(Order::RefillPotions(CHEST_ITEM.to_owned(), CHEST_QUANTITY));
            tracing::info!(player = self.owner, "tutorial: the quest is done");
        }
    }

    /// Whether the player took the beach bag's items.
    pub(super) const fn bag_taken(&self) -> bool {
        self.bag_taken
    }

    /// The quest's task list for the quest tracker.
    pub(super) fn progress(&self) -> Vec<TaskProgress> {
        self.run.progress()
    }

    /// Whether the quest is done.
    pub(super) fn finished(&self) -> bool {
        self.run.finished()
    }

    /// Removes every mob and body of the tutorial (the player left).
    pub(super) fn end(self, mobs: &mut Mobs) {
        let fighters = self.fighters.into_iter().map(|fighter| fighter.entity);
        let corpses = self.corpses.into_iter().map(|(mob, _)| mob);
        for mob in fighters.chain(corpses) {
            mobs.remove_personal(mob);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use nw_content::combat::{CombatData, CombatRows, LevelRow, MobType};

    use super::*;
    use crate::combat::test_support::{TEST_LEVEL_DAMAGE, TEST_LEVEL_HEALTH, test_source};
    use crate::config::tests::committed;
    use crate::objectives::TaskRow;
    use crate::player_content::TUTORIAL_QUEST_ROOT;
    use crate::world::tutorial_flow::tests::{
        BAG_GONE_MS, BAG_ID, CHEST_AT, CHEST_ID, FIRST_SAILOR_MS, FOUNTAIN, LAST_SAILOR_MS,
        LEGIONNAIRE, LESSON, RUIN_AT, THORPE, WATER_AT, WATER_YAW, level, player,
    };
    use nw_sim_core::MobState;

    const OWNER: u64 = 1;
    const NOW: u64 = 1000;
    const SHIP: PlayerAt = player([478.5, 849.7, 89.59]);
    const TUTORIAL_MOB_LEVEL: u32 = 1;
    const SAILOR_VITALS: &str = "Corrupted_Sailor_1H_Club_FTUE";
    const CHEST_LOOT_TASK: &str = "01_SoleSurvivor2_Tutorial_TakeChestLoot";
    const CORRUPTED: &str = "Corrupted";

    /// A mob move of the script, for tests of its orders elsewhere.
    pub(crate) const fn any_mob_move() -> MobMove {
        THORPE_STAB_01
    }

    /// The vitals id of the ship's sailors.
    pub(crate) fn sailor_vitals() -> u32 {
        lowercase_crc32(SAILOR_VITALS)
    }

    /// Combat settings whose rows know every tutorial mob at its level.
    pub(crate) fn sailor_combat() -> crate::combat::CombatSettings {
        let mut source = test_source();
        for kind in MOB_KINDS {
            let vitals = kind.vitals.to_owned();
            source.base_types.push((vitals, MobType::PLAIN));
        }
        source.levels.push((
            TUTORIAL_MOB_LEVEL,
            LevelRow {
                base_max_health: TEST_LEVEL_HEALTH,
                base_damage: TEST_LEVEL_DAMAGE,
                physical_armor_rating: 0.0,
                elemental_armor_rating: 0.0,
                gear_score: 0,
            },
        ));
        let data = crate::combat::test_support::with_runner_tables(
            CombatData::build(source, &CombatRows::default()).expect("rows"),
        );
        committed().combat_settings(
            Arc::new(data),
            Arc::from([]),
            crate::combat::tests::test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        )
    }

    /// Every tutorial mob is corrupted.
    pub(crate) fn kill_types() -> KillTypes {
        KillTypes::build(
            [SAILOR_VITALS, LEGION_VITALS]
                .into_iter()
                .map(|vitals| (vitals.to_owned(), format!("{vitals},Hostile,{CORRUPTED}"))),
        )
    }

    fn task(task_id: &str, kind: &str) -> TaskRow {
        TaskRow {
            task_id: task_id.to_owned(),
            kind: kind.to_owned(),
            ..TaskRow::default()
        }
    }

    /// A tree in the shape of the tutorial: the intro unlock, one then two corrupted kills, the
    /// third video unlock, the sword removal, the door, and the chest's potions.
    pub(crate) fn tree() -> Arc<ObjectiveTree> {
        let rows = vec![
            TaskRow {
                sub_tasks: [
                    "Intro",
                    "Sailor",
                    "Sailors",
                    "Intro3",
                    "Sword",
                    "01_SoleSurvivor2_UnlockDoor",
                    CHEST_LOOT_TASK,
                ]
                .map(str::to_owned)
                .to_vec(),
                ..task(TUTORIAL_QUEST_ROOT, "ConsecutiveTaskContainer")
            },
            TaskRow {
                item_name: Some("FTUE_Intro2_Cinematic_Unlock".to_owned()),
                ..task("Intro", "TaskUnlockAchievement")
            },
            TaskRow {
                kill_enemy_type: Some(CORRUPTED.to_owned()),
                ..task("Sailor", "TaskKillContribution")
            },
            TaskRow {
                kill_enemy_type: Some(CORRUPTED.to_owned()),
                target_qty: Some(2),
                ..task("Sailors", "TaskKillContribution")
            },
            TaskRow {
                item_name: Some("FTUE_Intro3_Cinematic_Unlock".to_owned()),
                ..task("Intro3", "TaskUnlockAchievement")
            },
            TaskRow {
                item_name: Some("1hSwordT2_FTUE".to_owned()),
                ..task("Sword", "TaskRemoveItem")
            },
            TaskRow {
                item_name: Some("FTUE_AncientRuins_Door".to_owned()),
                ..task("01_SoleSurvivor2_UnlockDoor", "TaskUnlockAchievement")
            },
            TaskRow {
                item_name: Some(CHEST_ITEM.to_owned()),
                ..task(CHEST_LOOT_TASK, "TaskHaveAndReturnItems")
            },
        ];
        Arc::new(ObjectiveTree::build(&rows, TUTORIAL_QUEST_ROOT).expect("tree"))
    }

    fn kill_all(mobs: &mut Mobs, tutorial: &Tutorial) {
        for fighter in &tutorial.fighters {
            let mob = mobs.get_mut(fighter.entity).expect("mob");
            let max = mob.health.max();
            mob.health.take(max);
        }
    }

    /// The raw id that names the level entity with GDE id `id`.
    pub(crate) fn named(id: u64) -> [u8; RAW_ID_LEN] {
        nw_messages::entity_ids::phased_gde_ref(id, 0)
    }

    fn started() -> (Tutorial, Mobs, Vec<Order>) {
        let mobs = Mobs::new(Vec::new().into(), &sailor_combat());
        let (tutorial, orders) = Tutorial::start(OWNER, tree(), &level(), NOW);
        (tutorial, mobs, orders)
    }

    /// The orders that no level entity gives.
    fn of_the_script(orders: Vec<Order>) -> Vec<Order> {
        orders
            .into_iter()
            .filter(|order| !matches!(order, Order::Level(_)))
            .collect()
    }

    #[test]
    fn a_creature_without_a_category_sends_none() {
        let level = level();
        let creature = &level.creatures[0];
        assert_eq!(spawn_of(creature).category_id, 0);
        let named = TutorialCreature {
            category: "Corrupted_Sailor_1H_Club".to_owned(),
            ..creature.clone()
        };
        assert_eq!(
            spawn_of(&named).category_id,
            lowercase_crc32(&named.category)
        );
    }

    #[test]
    fn the_quest_runs_the_ship_fight_and_the_ambush() {
        let (mut tutorial, mut mobs, orders) = started();
        assert_eq!(
            orders,
            [Order::Achievement(
                "FTUE_Intro2_Cinematic_Unlock".to_owned()
            )]
        );
        let sailor_at = NOW + FIRST_SAILOR_MS;
        tutorial.tick(&mut mobs, &KillTypes::default(), SHIP, sailor_at - 1);
        assert!(tutorial.fighters.is_empty(), "the first sailor comes later");
        tutorial.tick(&mut mobs, &KillTypes::default(), SHIP, sailor_at);
        let first = tutorial.fighters[0].entity;
        assert_eq!(mobs.owner(first), Some(OWNER));
        assert_eq!(
            of_the_script(tutorial.lesson_done(LESSON, &mut mobs, sailor_at)),
            [Order::Targeted {
                mob: first,
                tutorial_ai: true
            }],
            "the first sailor targets the player"
        );
        assert!(
            tutorial
                .lesson_done(LESSON, &mut mobs, sailor_at)
                .is_empty(),
            "once"
        );
        kill_all(&mut mobs, &tutorial);
        let orders = tutorial.tick(&mut mobs, &kill_types(), SHIP, sailor_at);
        assert_eq!(tutorial.fighters.len(), 1, "the next sailor comes at once");
        let second = tutorial.fighters[0].entity;
        assert_eq!(
            of_the_script(orders),
            [Order::Died {
                mob: first,
                collision: SAILOR_COLLISION
            }],
            "the client must have the new sailor before its pick"
        );
        let picked = |mob| {
            [Order::Targeted {
                mob,
                tutorial_ai: true,
            }]
        };
        let pick_at = sailor_at + SPAWN_PICK_DELAY_MS;
        let orders = tutorial.tick(&mut mobs, &kill_types(), SHIP, pick_at);
        assert_eq!(of_the_script(orders), picked(second));
        let third_at = sailor_at + LAST_SAILOR_MS;
        let orders = tutorial.tick(&mut mobs, &kill_types(), SHIP, third_at);
        assert_eq!(
            tutorial.fighters.len(),
            2,
            "and the last one a second later"
        );
        assert!(of_the_script(orders).is_empty());
        let third = tutorial.fighters[1].entity;
        let picked_at = third_at + SPAWN_PICK_DELAY_MS;
        let orders = tutorial.tick(&mut mobs, &kill_types(), SHIP, picked_at);
        assert_eq!(of_the_script(orders), picked(third));
        kill_all(&mut mobs, &tutorial);
        assert_eq!(
            tutorial.respawn_at(),
            TUTORIAL_START,
            "a death on the ship: the deck"
        );
        let door_at = picked_at + 1;
        let orders = tutorial.tick(&mut mobs, &kill_types(), SHIP, door_at);
        assert_eq!(
            tutorial.respawn_at(),
            RESPAWN_AFTER[0].1,
            "a death in the legionnaire's fight: where it started"
        );
        let died = |mob| Order::Died {
            mob,
            collision: SAILOR_COLLISION,
        };
        assert_eq!(
            of_the_script(orders),
            [
                died(second),
                died(third),
                Order::Achievement("FTUE_Intro3_Cinematic_Unlock".to_owned()),
                Order::RemoveItem("1hSwordT2_FTUE".to_owned(), 1),
                Order::Achievement("FTUE_AncientRuins_Door".to_owned()),
            ]
        );
        assert!(mobs.health(second).is_some(), "the body stays a while");
        let gone_at = door_at + SAILOR_CORPSE_MS;
        tutorial.tick(&mut mobs, &kill_types(), SHIP, gone_at - 1);
        assert!(mobs.health(second).is_some(), "until the retail time");
        tutorial.tick(&mut mobs, &kill_types(), SHIP, gone_at);
        assert_eq!(mobs.health(second), None, "then it goes");

        // The player walks into the ruin: the legionnaire comes.
        const AMBUSH_LIMIT_MS: u64 = 1_000;
        let at_ruin = player(RUIN_AT);
        tutorial.tick(&mut mobs, &kill_types(), at_ruin, gone_at + 1);
        assert!(tutorial.fighters.is_empty());
        let legion_at = gone_at + AMBUSH_LIMIT_MS;
        tutorial.tick(&mut mobs, &kill_types(), at_ruin, legion_at);
        assert_eq!(tutorial.fighters.len(), 1);
        let legionnaire = tutorial.fighters[0].entity;
        // It picks the player only when it sees it, within its 12 m (retail 2415 25 s after its
        // card).
        let at = |metres: f32| nw_sim_core::Seen {
            entity: OWNER,
            position: point(RUIN_AT[0] + metres, RUIN_AT[1], RUIN_AT[2]),
            facing: None,
        };
        let ground = nw_sim_core::test_support::NoGround;
        mobs.tick(&[at(15.0)], legion_at + 1, &ground, 1);
        let unseen = tutorial.tick(&mut mobs, &kill_types(), at_ruin, legion_at + 1);
        assert!(
            !unseen
                .iter()
                .any(|order| matches!(order, Order::Targeted { .. })),
            "out of sight: {unseen:?}"
        );
        mobs.tick(&[at(5.0)], legion_at + 2, &ground, 1);
        let seen = tutorial.tick(&mut mobs, &kill_types(), at_ruin, legion_at + 2);
        let picked = Order::Targeted {
            mob: legionnaire,
            tutorial_ai: false,
        };
        assert!(seen.contains(&picked), "in sight: {seen:?}");
        mobs.tick(&[at(5.0)], legion_at + 3, &ground, 1);
        assert!(
            !tutorial
                .tick(&mut mobs, &kill_types(), at_ruin, legion_at + 3)
                .contains(&picked),
            "once"
        );
        kill_all(&mut mobs, &tutorial);
        let orders = tutorial.tick(&mut mobs, &kill_types(), at_ruin, legion_at + 4);
        assert!(
            orders.contains(&Order::KillExperience(TUTORIAL_MOB_LEVEL)),
            "an island foe gives experience: {orders:?}"
        );
        // The chest's potions count as held items (its task is a have-and-return task).
        let orders = tutorial.sync_held(&[(CHEST_ITEM, 1, false)], NOW);
        assert!(tutorial.run.finished());
        let mut rewards: Vec<Order> = LEAVING_LORE
            .iter()
            .map(|lore| Order::Achievement((*lore).to_owned()))
            .collect();
        rewards.push(Order::RefillPotions(CHEST_ITEM.to_owned(), CHEST_QUANTITY));
        assert_eq!(orders, rewards, "the end gives the lore and fresh potions");
        assert!(
            tutorial
                .sync_held(&[(CHEST_ITEM, 1, false)], NOW)
                .is_empty(),
            "once"
        );
        tutorial.end(&mut mobs);
        assert_eq!(mobs.health(legionnaire), None);
    }

    #[test]
    fn the_end_of_the_sinking_video_moves_the_player_into_the_water() {
        let (mut tutorial, mut mobs, _) = started();
        let at = NOW + FIRST_SAILOR_MS;
        tutorial.tick(&mut mobs, &kill_types(), SHIP, at);
        tutorial.lesson_done(LESSON, &mut mobs, at);
        for after in 0..3 {
            kill_all(&mut mobs, &tutorial);
            tutorial.tick(&mut mobs, &kill_types(), SHIP, at + after * LAST_SAILOR_MS);
        }
        let ended_at = at + 3 * LAST_SAILOR_MS;
        let ended = |video: &str| Event::CinematicEnded(lowercase_crc32(video));
        let water = Order::MoveTo(Position::of_point(WATER_AT), WATER_YAW);
        let other = tutorial.event(ended("other"), &mut mobs, ended_at);
        assert!(!other.contains(&water), "another video");
        let moved = tutorial.event(ended(SHIP_SINKING_VIDEO), &mut mobs, ended_at);
        assert!(moved.contains(&water), "{moved:?}");
        assert_eq!(tutorial.respawn_at(), Position::of_point(WATER_AT));
        let again = tutorial.event(ended(SHIP_SINKING_VIDEO), &mut mobs, ended_at);
        assert!(!again.contains(&water), "once only");
    }

    #[test]
    fn the_chest_gives_its_potions_once_after_the_gather_time() {
        let (mut tutorial, mut mobs, _) = started();
        let request = InteractionRequest {
            target: named(CHEST_ID),
            target_entity: CHEST_ID,
            interaction: 2,
            kind: 14,
            gatherable: None,
        };
        let used = |users| {
            let chest = tutorial.chest.expect("chest");
            Tutorial::chest_used(&chest, users).expect("its interact state")
        };
        let (busy, free) = (used(1), used(0));
        assert_eq!(
            tutorial.interact(request, NOW),
            [Order::AcceptGather(request), busy]
        );
        assert!(
            tutorial.interact(request, NOW).is_empty(),
            "one gather at a time"
        );
        let ends = Order::EndGather(request, Position::of_point(CHEST_AT));
        let early = tutorial.tick(&mut mobs, &kill_types(), SHIP, NOW + CHEST_GATHER_MS - 1);
        assert!(!early.contains(&ends));
        let done = tutorial.tick(&mut mobs, &kill_types(), SHIP, NOW + CHEST_GATHER_MS);
        assert!(done.contains(&ends));
        assert!(done.contains(&free));
        assert!(done.contains(&Order::GiveItem(CHEST_ITEM.to_owned(), CHEST_QUANTITY)));
        assert!(
            tutorial.interact(request, NOW + CHEST_GATHER_MS).is_empty(),
            "a repeated record of the same press starts nothing"
        );
        let press_again = InteractionRequest {
            interaction: request.interaction + 1,
            ..request
        };
        assert!(
            !tutorial
                .interact(press_again, NOW + CHEST_GATHER_MS)
                .is_empty()
        );
        let again = tutorial.tick(&mut mobs, &kill_types(), SHIP, NOW + 2 * CHEST_GATHER_MS);
        assert!(again.contains(&Order::EndGather(press_again, Position::of_point(CHEST_AT))));
        assert!(
            !again.contains(&Order::GiveItem(CHEST_ITEM.to_owned(), CHEST_QUANTITY)),
            "the potions come once"
        );
        let other = InteractionRequest {
            target: [0; RAW_ID_LEN],
            ..request
        };
        assert!(tutorial.interact(other, NOW).is_empty());
    }

    #[test]
    fn the_bag_is_filled_as_it_shows_and_goes_after_its_take() {
        let (mut tutorial, mut mobs, _) = started();
        let at = NOW + FIRST_SAILOR_MS;
        tutorial.tick(&mut mobs, &kill_types(), SHIP, at);
        tutorial.lesson_done(LESSON, &mut mobs, at);
        for after in 0..3 {
            kill_all(&mut mobs, &tutorial);
            tutorial.tick(&mut mobs, &kill_types(), SHIP, at + after * LAST_SAILOR_MS);
        }
        let ended = Event::CinematicEnded(lowercase_crc32(SHIP_SINKING_VIDEO));
        let at = at + 3 * LAST_SAILOR_MS;
        tutorial.event(ended, &mut mobs, at);
        let bag = tutorial.bag.expect("bag").index;
        let shown = tutorial.tick(&mut mobs, &kill_types(), player(WATER_AT), at);
        let card = shown
            .iter()
            .position(
                |order| matches!(order, Order::Level(LevelStep::Show(index, _)) if *index == bag),
            )
            .expect("the bag shows");
        assert_eq!(shown[card + 1], Order::FillBag(bag));
        assert!(
            tutorial.take_bag(&[0; RAW_ID_LEN], &mut mobs, at).is_none(),
            "another container"
        );
        let (index, facet, _) = tutorial
            .take_bag(&named(BAG_ID), &mut mobs, at)
            .expect("the bag");
        assert_eq!((index, facet), (bag, BAG_ID));
        assert!(
            tutorial.take_bag(&named(BAG_ID), &mut mobs, at).is_none(),
            "the bag gives once"
        );
        let gone = tutorial.tick(&mut mobs, &kill_types(), player(WATER_AT), at + BAG_GONE_MS);
        assert!(gone.contains(&Order::Level(LevelStep::Hide(bag))));
    }

    /// A tutorial with Thorpe in his fight.
    fn thorpe_fight() -> (Tutorial, Mobs, u64) {
        let (mut tutorial, mut mobs, _) = started();
        let steps = tutorial.flow.cutscene_ended(FOUNTAIN, NOW);
        tutorial.level_steps(steps, &mut mobs, &mut Vec::new());
        assert_eq!(tutorial.fighters[0].creature, THORPE);
        let thorpe = tutorial.fighters[0].entity;
        (tutorial, mobs, thorpe)
    }

    #[test]
    fn thorpe_grabs_a_far_player_and_pulls_it_in_front_of_him() {
        let (mut tutorial, mut mobs, thorpe) = thorpe_fight();
        let kill_types = KillTypes::default();
        let at = mobs.get_mut(thorpe).expect("Thorpe").position;
        let near = player([at.x + 3.0, at.y, at.z]);
        let far = player([at.x + 10.0, at.y, at.z]);
        let grabs = |orders: &[Order]| {
            orders
                .iter()
                .filter(|order| {
                    matches!(order, Order::PlayMove { fragment, .. } if *fragment == THORPE_FORCE_GRAB)
                })
                .count()
        };
        assert_eq!(grabs(&tutorial.tick(&mut mobs, &kill_types, far, NOW)), 0);
        let first = NOW + GRAB_FIRST_MS;
        assert_eq!(
            grabs(&tutorial.tick(&mut mobs, &kill_types, near, first)),
            0,
            "not a near player"
        );
        assert_eq!(
            grabs(&tutorial.tick(&mut mobs, &kill_types, far, first + 1)),
            1
        );
        let casts: Vec<(&str, u32)> = GRAB_SPELLS
            .iter()
            .flat_map(|grab| {
                let at = first + 1 + grab.after_ms;
                tutorial.tick(&mut mobs, &kill_types, far, at)
            })
            .filter_map(|order| match order {
                Order::Cast { mob, spell, cast } if mob == thorpe => Some((spell, cast)),
                _ => None,
            })
            .collect();
        assert_eq!(
            casts,
            [(GRAB_SPELLS[0].spell, 0), (GRAB_SPELLS[1].spell, 1)]
        );
        let pull = tutorial.tick(&mut mobs, &kill_types, far, first + 1 + GRAB_PULL_AT_MS);
        assert!(pull.contains(&Order::Shove {
            mob: thorpe,
            shove: Shove::To(GRAB_PULL_STOP_M),
            length_ms: GRAB_PULL_MS,
        }));
        assert_eq!(
            grabs(&tutorial.tick(&mut mobs, &kill_types, far, first + GRAB_INTERVAL_MS)),
            0,
            "one grab per interval"
        );
        assert_eq!(
            grabs(&tutorial.tick(&mut mobs, &kill_types, far, first + 1 + GRAB_INTERVAL_MS)),
            1
        );
    }

    #[test]
    fn thorpe_does_not_grab_a_dead_player_and_waits_again_after_its_respawn() {
        let (mut tutorial, mut mobs, thorpe) = thorpe_fight();
        let kill_types = KillTypes::default();
        let at = mobs.get_mut(thorpe).expect("Thorpe").position;
        let far = player([at.x + 10.0, at.y, at.z]);
        let grabs = |orders: &[Order]| {
            orders
                .iter()
                .filter(|order| {
                    matches!(order, Order::PlayMove { fragment, .. } if *fragment == THORPE_FORCE_GRAB)
                })
                .count()
        };
        tutorial.tick(&mut mobs, &kill_types, far, NOW);
        let due = NOW + GRAB_FIRST_MS + 1;
        tutorial.player_alive(false);
        assert_eq!(
            grabs(&tutorial.tick(&mut mobs, &kill_types, far, due)),
            0,
            "no grab of a dead player"
        );
        tutorial.player_alive(true);
        assert_eq!(
            grabs(&tutorial.tick(&mut mobs, &kill_types, far, due + 1)),
            0,
            "the first grab waits again after the respawn"
        );
        assert_eq!(
            grabs(&tutorial.tick(&mut mobs, &kill_types, far, due + 1 + GRAB_FIRST_MS)),
            1
        );
    }

    #[test]
    fn thorpe_transitions_knocks_the_player_away_then_charges() {
        let (mut tutorial, mut mobs, thorpe) = thorpe_fight();
        let at = mobs.get_mut(thorpe).expect("Thorpe").position;
        let near = player([at.x + 3.0, at.y, at.z]);
        let max = mobs.get_mut(thorpe).expect("Thorpe").health.max();
        mobs.get_mut(thorpe).expect("Thorpe").health.take(max / 2);
        let kill_types = KillTypes::default();
        let orders = tutorial.tick(&mut mobs, &kill_types, near, NOW);
        assert!(orders.contains(&Order::PlayMove {
            mob: thorpe,
            fragment: THORPE_PHASE_TRANSITION,
            length_ms: CAPTAIN_TRANSITION_MS,
        }));
        let shockwave = tutorial.tick(&mut mobs, &kill_types, near, NOW + SHOCKWAVE_AT_MS);
        assert!(shockwave.contains(&Order::Blow));
        assert!(shockwave.contains(&Order::Shove {
            mob: thorpe,
            shove: Shove::Away(SHOCKWAVE_PUSH_M),
            length_ms: SHOCKWAVE_PUSH_MS,
        }));
        let tell_ms = NOW + CAPTAIN_TRANSITION_MS + TELL_AFTER_TRANSITION_MS;
        let tell = tutorial.tick(&mut mobs, &kill_types, near, tell_ms);
        assert!(tell.contains(&Order::PlayMove {
            mob: thorpe,
            fragment: THORPE_COMBAT_TELL,
            length_ms: TELL_MS,
        }));
        let far = player([at.x + 12.0, at.y, at.z]);
        let loop_ms = tell_ms + TELL_MS + CHARGE_START_MS;
        tutorial.tick(&mut mobs, &kill_types, far, loop_ms);
        let charged = tutorial.tick(&mut mobs, &kill_types, far, loop_ms + 100);
        let ran = mobs.get_mut(thorpe).expect("Thorpe").position;
        assert!(
            (ran.horizontal_distance(at) - CHARGE_SPEED_MPS * 0.1).abs() < 0.01,
            "he runs 2.57 m in 100 ms"
        );
        assert!(of_the_script(charged).is_empty());
        let outro = tutorial.tick(&mut mobs, &kill_types, far, loop_ms + CHARGE_LOOP_MS);
        assert!(outro.contains(&Order::Swing {
            mob: thorpe,
            mob_move: THORPE_CHARGE_OUTRO,
        }));
    }

    #[test]
    fn thorpe_pauses_heals_and_ends_at_half_of_his_second_bar() {
        let (mut tutorial, mut mobs, thorpe) = thorpe_fight();
        let max = mobs.get_mut(thorpe).expect("Thorpe").health.max();
        let hurt_to = |mobs: &mut Mobs, share: f64| {
            let mob = mobs.get_mut(thorpe).expect("Thorpe");
            let keep = (f64::from(max) * share) as u32;
            let current = mob.health.current();
            mob.health.take(current - keep);
        };
        hurt_to(&mut mobs, 0.55);
        let orders = tutorial.tick(&mut mobs, &KillTypes::default(), SHIP, NOW);
        assert!(orders.contains(&Order::BossPhase {
            mob: thorpe,
            phase: CAPTAIN_INTERMISSION_PHASE
        }));
        assert!(matches!(
            tutorial.captain,
            CaptainPhase::Intermission { .. }
        ));
        assert!(mobs.absorbing(thorpe, NOW), "no damage in his intermission");
        assert!(!mobs.absorbing(thorpe, NOW + CAPTAIN_INTERMISSION_MS));
        assert!(
            mobs.health(thorpe).is_some_and(|health| health > 0),
            "no death yet"
        );
        tutorial.tick(
            &mut mobs,
            &KillTypes::default(),
            SHIP,
            NOW + CAPTAIN_INTERMISSION_MS,
        );
        assert_eq!(mobs.health(thorpe), Some(max), "healed to full");
        hurt_to(&mut mobs, 0.45);
        let orders = tutorial.tick(
            &mut mobs,
            &KillTypes::default(),
            SHIP,
            NOW + CAPTAIN_INTERMISSION_MS + 1,
        );
        assert_eq!(mobs.health(thorpe), Some(0));
        assert_eq!(
            mobs.state(thorpe),
            Some(MobState::Dead),
            "his body stops at his scripted end"
        );
        assert!(orders.contains(&Order::BossPhase {
            mob: thorpe,
            phase: CAPTAIN_END_PHASE
        }));
        tutorial.tick(
            &mut mobs,
            &KillTypes::default(),
            SHIP,
            NOW + CAPTAIN_INTERMISSION_MS + 2,
        );
        assert!(
            tutorial
                .fighters
                .iter()
                .all(|fighter| fighter.entity != thorpe)
        );
        // His body stays to the end of the tutorial: retail still had his slot 106941 ms after
        // his 3916, when the player left (newchar 2026-09-12).
        const RETAIL_BODY_SEEN_MS: u64 = 106_941;
        tutorial.tick(
            &mut mobs,
            &KillTypes::default(),
            SHIP,
            NOW + CAPTAIN_INTERMISSION_MS + 2 + RETAIL_BODY_SEEN_MS,
        );
        assert!(mobs.get(thorpe).is_some(), "his body stays");
        tutorial.end(&mut mobs);
        assert!(mobs.get(thorpe).is_none(), "it goes with the tutorial");
    }

    #[test]
    fn thorpe_overhead_hits_when_its_damage_window_opens() {
        // `npc_commander_1h_swordanims.adb`, `Attack_Overhead_Slash`: `CAGE-Damage` 1.038 to
        // 1.233 s, row `Attack_Overhead_Slash`.
        const WINDOW_MS: (u64, u64) = (1_038, 1_233);
        let [hit] = THORPE_OVERHEAD.hits else {
            panic!("one hit");
        };
        assert_eq!(hit.at_ms, WINDOW_MS.0);
        assert!(hit.at_ms < WINDOW_MS.1 && WINDOW_MS.1 < THORPE_OVERHEAD.length_ms);
        assert_eq!(hit.row, "Attack_Overhead_Slash");
    }

    /// A player `metres` east of `place`.
    fn east_of(place: Position, metres: f32) -> nw_sim_core::Seen {
        nw_sim_core::Seen {
            entity: OWNER,
            position: Position {
                x: place.x + metres,
                ..place
            },
            facing: None,
        }
    }

    #[test]
    fn the_legionnaire_stands_at_its_spawn_until_it_sees_the_player() {
        // Retail: the legionnaire stood on its ruin top until it saw the player (25 s after its
        // card); live 2026-09-18 a wander walked it into the ruin wall. Its tree is not in
        // Server.pak: it fights with its measured pace, which has no wander.
        const MINUTE_MS: u64 = 60_000;
        let level = level();
        let creature = &level.creatures[LEGIONNAIRE];
        let place = Position::of_point(creature.position);
        let mut mobs = Mobs::new(Vec::new().into(), &sailor_combat());
        let pace = Some(LEGION_PACE);
        let legionnaire = mobs
            .spawn_personal(spawn_of(creature), OWNER, false, pace, None, NOW)
            .expect("rows");
        assert!(mobs.tree(legionnaire).is_none(), "no tree: its pace");
        let ground = nw_sim_core::test_support::NoGround;
        let unseen = east_of(place, LEGION_PACE.sight_m + 3.0);
        for now in (NOW..NOW + MINUTE_MS).step_by(33) {
            mobs.tick(&[unseen], now, &ground, 1);
        }
        let (at, spawn) = mobs.places(legionnaire).expect("alive");
        assert_eq!(at, spawn, "it stood at its spawn");
        let seen = east_of(place, LEGION_PACE.sight_m - 3.0);
        for now in (NOW + MINUTE_MS..NOW + MINUTE_MS + 1_000).step_by(33) {
            mobs.tick(&[seen], now, &ground, 1);
        }
        let (moved, _) = mobs.places(legionnaire).expect("alive");
        assert!(
            moved.x > spawn.x,
            "it runs at the player it sees: {moved:?}"
        );
    }
}
