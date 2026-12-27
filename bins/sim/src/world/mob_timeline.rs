// SPDX-License-Identifier: AGPL-3.0-or-later
//! The state numbers, clock and animation of each mob (mob-animation note, sections 1 to 5;
//! sailor-movement note, appendix A).
//!
//! The client places the states of a remote entity on a timeline by their number and time, and
//! shows the entity at its render clock between two states. Retail gives each mob its own
//! timeline: the first state has number 2 and a time anchor (µs since 2000-01-01, the clock of
//! `TimeSynchMsg`); every later state has the next number and its time after the anchor in ms.
//! An idle mob sends one state per 333 ms, a fighting mob that stands one per two ticks, a moving
//! mob one per tick, a dead mob one per 67 ms; the anchor moves on after about 60 s, so the 16-bit
//! offset never wraps. For a creature in the creature animation table ([`animations_of`]), the
//! states also name the fragment it plays and the time in it.
//!
//! A mob that runs its behavior tree shows the CAGE action its tree plays (the grid action's
//! fragment and action numbers in its creature's files) and its tree's Mannequin tags; its hit
//! reactions and its death come from the timeline as for every creature, and a reaction's start
//! goes back to its tree ([`MobTrack::take_reaction`]).

use std::collections::HashMap;

use nw_content::creature_animations::{
    CreatureAnimation, CreatureAnimations, REACTION_POWER_LEVELS, ReactionGate, ReactionPace,
};
use nw_content::mob_prefabs::ASSET_ID_LEN;
use nw_messages::{
    AlcStamp, Anchor, FRAG_TAGS_LEN, InputPosition, LayerEntry, MobAnimation, MobStep, OWN_SPEED,
    ScopeEntry, StepPlace, StepScope,
};
pub(super) use nw_sim_core::yaw_toward;
use nw_sim_core::{Position, yaw_gap};

use self::falls::{Dying, Fall, Falls};
use super::mob_reaction::{KNOCKDOWN_LEVEL, MobHit, ReactionPush};
use crate::mobs::MoveFragment;

mod falls;

/// The number a fresh mob's spawn card carries: none (retail: all 119 fresh spawn cards of
/// newchar-retail-2026-09-18 carry number 0, no clock and no scope).
const CARD_STATE_ID: u16 = 0;
/// The number of a mob's first state, which starts its spawn fragment (retail sailor 1: state 1,
/// with scope entry `0001 b902 24 0000 77`, starting at state 1).
const FIRST_STATE_ID: u16 = 1;
/// How long after its card a fresh mob sends its first state, unless it moves, turns or acts
/// before (retail sailor 1: card at 16319 ms, state 1 at 16421 ms).
const FIRST_STATE_DELAY_MS: u64 = 100;
/// How many of a fresh mob's first states carry its draw (retail sailor 1: its paperdoll
/// change in the three groups after its card, 16421 to 16455 ms).
const DRAW_STATES: u32 = 3;
/// How far apart a fresh mob's draw states go (retail sailor 1: 16421, 16437 and 16455 ms); a
/// tick is longer, so they go in the next ticks.
const DRAW_STATE_MS: u64 = 16;
/// An idle mob sends a state once per this many ms (retail sailor 1 while held: 16584 to 29048).
const IDLE_STATE_MS: u64 = 333;
/// A fighting mob with nothing new sends a state on each second tick (retail, three creatures in
/// their fights: 1,051 of 1,069 such gaps are two ticks, 66 ms). The client
/// draws a mob as late as its longest gap (`FUN_144872440`, `FUN_144872840`), so with the idle
/// period its attack lands while the player still sees it far away. The value is half way between
/// one and two ticks: a tick that comes a little early or late still sends on the second.
const FIGHT_STATE_MS: u64 = 50;
/// A dead mob sends a state once per this many ms (retail sailor 1 after its death).
const DEAD_STATE_MS: u64 = 67;
/// The anchor moves on when a state is this many ms after it (retail: 60021 ms).
const ANCHOR_PERIOD_MS: u64 = 60_000;
/// Microseconds per millisecond.
const US_PER_MS: u64 = 1000;
/// Scope time ticks per second (`DAT_14807f948` = 1/30 s).
const TICKS_PER_SECOND: u64 = 30;
/// Milliseconds per second.
const MS_PER_SECOND: u64 = 1000;
/// How long the spawn fragment plays (retail sailor 1: first state at 16198 ms, idle at 17548).
const SPAWN_MS: u64 = 1350;
/// How long an attack fragment plays (retail: the next full-body fragment 1.5 s after
/// `Attack_Close_1H_Sword_01` starts).
const ATTACK_MS: u64 = 1500;
/// How long a reaction to a hit without a stun plays ([`Animations::reaction_timing`]): `r_R2_F`
/// 769-784 ms, `r_R3_F` 831-836 ms (legion and risen; creature-animation note, section 5.2).
const CREATURE_REACTION_MS: (u64, u64) = (775, 835);
/// Thorpe's reactions: `r_R2_F` 850-903 ms, `r_R3_F` 1296-1303 ms (boss note).
const THORPE_REACTION_MS: (u64, u64) = (870, 1_300);
/// Frames of a damage row's stun per second.
const STUN_FRAMES_PER_SECOND: u64 = 30;
/// Microseconds per millisecond, as a float.
const US_PER_MS_F64: f64 = 1_000.0;
/// The most a reaction speeds up to end with the hit's stun ([`Animations::reaction_timing`]).
/// Observed: `4200` (3.0), the largest of the 415 retail speed switches, in 8 damned axeman
/// `r_R1` entries that no stun of the player table explains; Inferred to be the cap for a stun
/// that ends before or just after the `HitStun` clip.
const MAX_REACTION_SPEED: f64 = 3.0;
/// How long the reaction limiter lasts after the end of the reaction that started it, and after
/// each later hit that starts no reaction (`AI_Reaction_Limiter`: `BaseDuration` 2,
/// `RefreshDuration` 1 in `javelindata_statuseffects_ai`; the `Reaction` action gives it as the
/// action ends).
const REACTION_LIMIT_MS: u64 = 2_000;
/// A mob that moved within this many ms is moving: the brain does not move a mob every tick.
const MOVE_HOLD_MS: u64 = IDLE_STATE_MS;
/// A smaller move is no move.
const MOVE_EPSILON_M: f32 = 0.01;
/// The most a mob turns per state (retail: 1.5 to 9 degrees per 33 ms state; rotation note,
/// section 3).
const TURN_PER_STATE_RAD: f32 = 9.0 * std::f32::consts::PI / 180.0;
/// A smaller turn is no turn.
const TURN_EPSILON_RAD: f32 = 0.5 * std::f32::consts::PI / 180.0;
/// How long the alert plays when a mob first sees its target (retail `Alert_Turn` / `Alert`:
/// 883 to 1066 ms on every creature; creature-animation note, section 5.1). The mob stands
/// while it plays: retail runs only after it.
pub(super) const ALERT_MS: u64 = 1_000;
/// The time of a look pose in the state it starts (retail `half` `3556` on the sailor and the
/// legionnaire).
const LOOK_POSE_START_S: f32 = 0.3335;
/// Milliseconds per second, as a float.
const MS_PER_SECOND_F32: f32 = 1_000.0;
/// A hit from within this angle of a mob's facing is from the front, and from beyond
/// [`BACK_HIT_RAD`] from behind; between them it is from a side (Observed: 160 retail open
/// world ledgers, the own player's place at each creature reaction start: `_F` 1,379 times
/// within 22.5 degrees and 128 at 45; `_L` at +45 to +90, `_R` at -45 to -90; `_B` at 135 to
/// 180; the bounds between are Inferred).
const FRONT_HIT_RAD: f32 = std::f32::consts::FRAC_PI_4;
const BACK_HIT_RAD: f32 = 3.0 * std::f32::consts::FRAC_PI_4;
/// The ends of the reaction fragment names by side (`r_R2_F`, `r_R2_B`, `r_R2_L`, `r_R2_R`: the
/// four of every reaction in the creature animation table).
const FRONT_END: &str = "_F";
const SIDE_ENDS: [(HitSide, &str); 3] = [
    (HitSide::Back, "_B"),
    (HitSide::Left, "_L"),
    (HitSide::Right, "_R"),
];
/// The action of a full-body reaction, the fragment of each power level by the base table
/// (`baseai_reactiontableharness.actionlist`), and the one every creature that reels has but the
/// shade. A content table with the creature's own reaction table goes before them.
const REACTION_ACTION: &str = "Reaction";
const REACTION_LEVELS: usize = REACTION_POWER_LEVELS as usize;
const LEVEL_FRAGMENTS: [&str; REACTION_LEVELS] = [
    "r_R1_F",
    "r_R1_F",
    "r_R2_F",
    "r_R3_F",
    "r_R4_F",
    "r_R4_F_Overhead",
];
const PLAIN_REACTION_FRAGMENT: &str = "r_R2_F";
/// The names of the heavy reactions and of the ones that lay a mob on the ground.
const HEAVY_FRAGMENT: &str = "r_R3";
const KNOCKDOWN_FRAGMENT: &str = "r_R4";
const PERMILLE: f32 = 1_000.0;
/// The sides a hit comes from.
const HIT_SIDES: usize = 4;
const SIDES: [HitSide; HIT_SIDES] = [HitSide::Front, HitSide::Back, HitSide::Left, HitSide::Right];

/// Where a hit on a mob comes from, by its facing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HitSide {
    Front,
    Back,
    Left,
    Right,
}

impl HitSide {
    /// The side of a hit from `from` on a mob at `at` that faces `yaw` (`None`: it never
    /// turned, so from the front).
    pub(super) fn of(at: Position, yaw: Option<f32>, from: Position) -> Self {
        let Some(yaw) = yaw else {
            return Self::Front;
        };
        let gap = yaw_gap(yaw, yaw_toward(at, from));
        if gap.abs() <= FRONT_HIT_RAD {
            Self::Front
        } else if gap.abs() >= BACK_HIT_RAD {
            Self::Back
        } else if gap > 0.0 {
            Self::Left
        } else {
            Self::Right
        }
    }
}

/// The reactions of one strength, by side: each side's falls back to the front's when the
/// creature has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SideReactions {
    front: FragmentEntry,
    back: FragmentEntry,
    left: FragmentEntry,
    right: FragmentEntry,
    /// The pace of each side's fragment, front, back, left and right
    /// ([`CreatureAnimation::reaction_pace`]).
    paces: [Option<ReactionPace>; HIT_SIDES],
    /// How long each plays when it does not follow the hit's stun, in the same order.
    lengths_ms: [u64; HIT_SIDES],
}

impl SideReactions {
    /// The reactions of `front` in `creature`: the fragments of its name with the other side
    /// ends, played by its action; `reaction_ms` as [`RetailCreature::reaction_ms`].
    fn of(front: FragmentEntry, creature: &CreatureAnimation, reaction_ms: (u64, u64)) -> Self {
        let name = usize::from(front.fragment)
            .checked_sub(1)
            .and_then(|index| creature.fragments().get(index))
            .and_then(|name| name.strip_suffix(FRONT_END));
        let side = |wanted: HitSide| {
            let (_, end) = SIDE_ENDS.iter().find(|(side, _)| *side == wanted)?;
            let fragment = creature.fragment(&format!("{}{end}", name?))?;
            Some(entry(fragment, front.action, DEFAULT_ENTRY_TAIL))
        };
        let mut reactions = Self {
            front,
            back: side(HitSide::Back).unwrap_or(front),
            left: side(HitSide::Left).unwrap_or(front),
            right: side(HitSide::Right).unwrap_or(front),
            paces: [None; HIT_SIDES],
            lengths_ms: [reaction_ms.0; HIT_SIDES],
        };
        let name = |entry: FragmentEntry| {
            let index = usize::from(entry.fragment).checked_sub(1)?;
            creature.fragments().get(index)
        };
        let sides = SIDES.map(|side| reactions.of_side(side));
        reactions.paces = sides.map(|entry| creature.reaction_pace(name(entry)?, entry.tail));
        reactions.lengths_ms = sides.map(|entry| {
            let name = name(entry).map_or("", String::as_str);
            if name.starts_with(KNOCKDOWN_FRAGMENT) {
                creature
                    .fragment_ticks(name, entry.tail)
                    .map_or(reaction_ms.1, |ticks| {
                        u64::from(ticks) * MS_PER_SECOND / TICKS_PER_SECOND
                    })
            } else if name.starts_with(HEAVY_FRAGMENT) {
                reaction_ms.1
            } else {
                reaction_ms.0
            }
        });
        reactions
    }

    fn of_side(&self, side: HitSide) -> FragmentEntry {
        match side {
            HitSide::Front => self.front,
            HitSide::Back => self.back,
            HitSide::Left => self.left,
            HitSide::Right => self.right,
        }
    }

    /// The pace and the own length of the fragment of `side`.
    fn timing_of_side(&self, side: HitSide) -> (Option<ReactionPace>, u64) {
        SIDES
            .iter()
            .zip(self.paces.iter().zip(&self.lengths_ms))
            .find(|(known, _)| **known == side)
            .map_or((None, self.lengths_ms[0]), |(_, (pace, length_ms))| {
                (*pace, *length_ms)
            })
    }
}

/// One full-body reaction of a mob: the power level of the hit (at most
/// [`REACTION_POWER_LEVELS`] - 1), its side, and whether a block met it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Reaction {
    power_level: u8,
    side: HitSide,
    blocked: bool,
}

/// The full-body reactions of one creature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CreatureReels {
    gate: ReactionGate,
    /// How long after a reaction ends its chain ends (`m_exitReactionDelaySeconds`).
    chain_ms: u64,
    /// The share of a hit's push its body takes, thousandths, for each power level; the second
    /// for a promoted elite.
    push_permille: [u32; REACTION_LEVELS],
    elite_push_permille: [u32; REACTION_LEVELS],
    /// The reactions of each power level to a plain and to a blocked hit; `None` for a level
    /// without one.
    plain: [Option<SideReactions>; REACTION_LEVELS],
    blocked: [Option<SideReactions>; REACTION_LEVELS],
}

/// The value of each power level in `values`; 0 for a level without one.
fn levels_of(values: Option<&[u32]>) -> [u32; REACTION_LEVELS] {
    std::array::from_fn(|level| {
        values
            .and_then(|values| values.get(level))
            .copied()
            .unwrap_or_default()
    })
}

impl CreatureReels {
    /// The reactions of `creature`, their entries with the last bytes of `tails`; `None` without
    /// the action or a fragment for it.
    fn of(
        creature: &CreatureAnimation,
        tails: &[(&str, u8)],
        reaction_ms: (u64, u64),
    ) -> Option<Self> {
        let action = creature.action(REACTION_ACTION)?;
        let table = creature.reactions();
        let side_reactions = |name: &str| {
            let tail = tails
                .iter()
                .find(|(tailed, _)| *tailed == name)
                .map_or(DEFAULT_ENTRY_TAIL, |(_, tail)| *tail);
            let front = entry(creature.fragment(name)?, action, tail);
            Some(SideReactions::of(front, creature, reaction_ms))
        };
        let of_level = |level: usize, blocked: bool| {
            table
                .and_then(|table| table.fragment(level, blocked))
                .and_then(side_reactions)
        };
        let plain: [Option<SideReactions>; REACTION_LEVELS] = std::array::from_fn(|level| {
            of_level(level, false)
                .or_else(|| side_reactions(LEVEL_FRAGMENTS[level]))
                .or_else(|| side_reactions(PLAIN_REACTION_FRAGMENT))
        });
        plain.iter().any(Option::is_some).then(|| Self {
            gate: table.map(|table| table.gate).unwrap_or_default(),
            chain_ms: table.map_or(0, |table| u64::from(table.chain_ms)),
            push_permille: levels_of(table.map(|table| table.push_permille.as_slice())),
            elite_push_permille: levels_of(table.map(|table| table.elite_push_permille.as_slice())),
            plain,
            blocked: std::array::from_fn(|level| of_level(level, true).or(plain[level])),
        })
    }

    /// The reactions of the power level of `reaction`.
    fn of_reaction(&self, reaction: Reaction) -> Option<&SideReactions> {
        let levels = if reaction.blocked {
            &self.blocked
        } else {
            &self.plain
        };
        levels.get(usize::from(reaction.power_level))?.as_ref()
    }

    /// The reaction to a hit of `power_level` from `side`; `None` without a fragment for it.
    fn reaction_to(&self, power_level: u32, side: HitSide, blocked: bool) -> Option<Reaction> {
        let most = REACTION_POWER_LEVELS - 1;
        let reaction = Reaction {
            power_level: u8::try_from(power_level.min(most)).ok()?,
            side,
            blocked,
        };
        self.of_reaction(reaction).map(|_| reaction)
    }

    /// The share of the push of `hit` its body takes.
    fn push_share(&self, hit: &MobHit) -> f32 {
        let shares = if hit.promoted_elite {
            &self.elite_push_permille
        } else {
            &self.push_permille
        };
        // A few thousand at most.
        #[allow(clippy::cast_precision_loss)]
        let permille = shares[hit.level_index()] as f32;
        permille / PERMILLE
    }
}

/// How one reaction plays ([`Animations::reaction_timing`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct ReactionTiming {
    /// How long it plays.
    length_ms: u64,
    /// When it takes another speed (ms after its start), and that speed.
    switch: Option<(u64, f32)>,
}

/// The speed a playing reaction takes ([`ReactionTiming::switch`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct SpeedSwitch {
    /// When (server ms).
    at_ms: u64,
    /// The speed from then on.
    speed: f32,
    /// A state sent it.
    sent: bool,
}

/// What a mob does, as one full-body fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fragment {
    /// It comes into the world.
    Spawn,
    /// It stands and has no target.
    Idle,
    /// It stands and fights.
    CombatIdle,
    /// It walks without a target.
    Move,
    /// It runs at its target.
    Chase,
    /// It turns to its target the first time it sees it.
    Alert,
    /// It swings.
    Attack,
    /// It reels from a hit.
    React(Reaction),
    /// It dies.
    Death,
    /// It plays a move of its pace (an attack of a boss).
    Play(MoveFragment),
    /// It plays the CAGE action of its tree.
    Tree(TreeEntry),
}

/// The CAGE action a mob's tree plays: its fragment and action numbers, and the count of its
/// tree's starts (a new start of the same action is a new entry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TreeEntry {
    /// The fragment number.
    pub(super) fragment: u16,
    /// The action number.
    pub(super) action: u16,
    /// The start's count.
    pub(super) serial: u32,
}

/// What a mob that runs its tree shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TreePose {
    /// The action it plays, when its creature's files name it.
    pub(super) entry: Option<TreeEntry>,
    /// Its tag state: its creature's tags with its tree's.
    pub(super) tags: [u8; FRAG_TAGS_LEN],
    /// Where it faces, once it turned or moved.
    pub(super) facing: Option<f32>,
    /// It was summoned and stood up: its spawn fragment is over.
    pub(super) stood_up: bool,
    /// How far its action turns it, radians (`DesiredFacing`); `None`: it is no turn.
    pub(super) turn_rad: Option<f32>,
    /// It plays its stun, or the move that its fall waits for: each takes the body from the
    /// reaction to a hit.
    pub(super) ends_reaction: bool,
}

/// One fragment of a creature: its fragment and action numbers and the last byte of its entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FragmentEntry {
    fragment: u16,
    action: u16,
    tail: u8,
}

const fn entry(fragment: u16, action: u16, tail: u8) -> FragmentEntry {
    FragmentEntry {
        fragment,
        action,
        tail,
    }
}

/// The fragments and tags of one creature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Animations {
    spawn: FragmentEntry,
    idle: FragmentEntry,
    combat_idle: FragmentEntry,
    /// It walks without a target.
    walk: FragmentEntry,
    /// It runs at its target.
    chase: FragmentEntry,
    /// The swing of a paced mob: its retail attack, else its combat idle (a creature without a
    /// tree and without a retail attack never swings: it stands, `Mind::Still`).
    attack: FragmentEntry,
    /// The death of a creature without a table of falls.
    death: FragmentEntry,
    /// The table its death reads.
    falls: Option<Falls>,
    /// The full-body reactions; `None` when it has none.
    reactions: Option<CreatureReels>,
    /// When its grit is on in each fragment, ms after the fragment starts (from, until), by
    /// fragment number ([`CreatureAnimation::grit_window`]).
    grit_windows: HashMap<u16, [u32; 2]>,
    /// The alert when it first sees its target; `None` for a creature that has none.
    alert: Option<FragmentEntry>,
    /// The look pose that plays while it fights (its scope bit and entry); `None` for a
    /// creature that has none. Its bit is the `LookPose` scope's place in the creature's scope
    /// definitions (retail masks 17, 9 and 5: sailor and legionnaire 4, swarmer 3, risen 2;
    /// creature-animation note, section 0).
    look_pose: Option<(u8, FragmentEntry)>,
    /// The tags of a mob without a target.
    calm_tags: [u8; FRAG_TAGS_LEN],
    /// The tags of a fighting mob.
    alert_tags: [u8; FRAG_TAGS_LEN],
    /// It shows its fighting tags only from its first reaction on (retail Thorpe: `08 01 0b`
    /// until his first reaction at 461718, through his first force grab and attacks).
    alert_after_hurt: bool,
    /// Its fighting tags in a boss's second phase (retail Thorpe from 503682: `08 81 13`).
    phase_two_tags: Option<[u8; FRAG_TAGS_LEN]>,
    /// The last scope tick of [`Self::death`]: the length of the option its entry's tail
    /// picks, in whole ticks (`CreatureAnimation::fragment_ticks`). Its dead states carry the
    /// ticks until then; `None` when the length is Unknown (the table has none): they carry
    /// them on.
    death_ticks: Option<u32>,
}

impl Animations {
    fn entry(&self, fragment: Fragment) -> Option<FragmentEntry> {
        Some(match fragment {
            Fragment::Spawn => self.spawn,
            Fragment::Idle => self.idle,
            Fragment::CombatIdle => self.combat_idle,
            Fragment::Move => self.walk,
            Fragment::Chase => self.chase,
            Fragment::Alert => self.alert?,
            Fragment::Attack => self.attack,
            Fragment::Death => self.death,
            Fragment::React(reaction) => self
                .reactions
                .as_ref()?
                .of_reaction(reaction)?
                .of_side(reaction.side),
            Fragment::Play(played) => entry(played.fragment, played.action, played.tail),
            Fragment::Tree(played) => entry(
                played.fragment,
                played.action,
                self.tail_of(played.fragment),
            ),
        })
    }

    /// How `reaction` to a hit that stuns a creature
    /// `hit_stun` frames (`AttackRow::creature_hit_stun`) plays. Observed (retail ALC states of
    /// the plain boar, the damned axeman, the risen, the grey wolf, the spider, the zone-3
    /// sailor and the tutorial legionnaire and signifier: 350 of 415 speed switches fit a stun of
    /// the player table with the table's paces): the entry plays at
    /// its own speed until the start `t` of its `HitStun` procedural clip, then the state at or
    /// after `t` sends it again with the speed `(length - t) / (stun - t)`, which ends it the
    /// stun after its start (the boar's `r_R2_F`, 25 frames, `t` 0.18714666 s: `4022`, `3e43`,
    /// `3d64`, `3cbb`, `3c00` and `3aee` for 15, 18, 20, 22, 25 and 28 frames, all 127). A
    /// fragment without a `HitStun` clip keeps its own speed and length (Thorpe's fragments
    /// have none: all 8 of his reactions in the newchar capture; nor the spider's `r_R1_F`:
    /// none of its 93), as does a hit without a stun.
    fn reaction_timing(&self, reaction: Reaction, hit_stun: u32) -> ReactionTiming {
        let (pace, length_ms) = self
            .reactions
            .as_ref()
            .and_then(|reactions| reactions.of_reaction(reaction))
            .map_or((None, CREATURE_REACTION_MS.0), |sides| {
                sides.timing_of_side(reaction.side)
            });
        let own = ReactionTiming {
            length_ms,
            switch: None,
        };
        let Some(pace) = pace.filter(|_| hit_stun > 0) else {
            return own;
        };
        let stun_us = u64::from(hit_stun) * US_PER_MS * MS_PER_SECOND / STUN_FRAMES_PER_SECOND;
        let start_us = u64::from(pace.hit_stun_us);
        let rest_us = u64::from(pace.length_us).saturating_sub(start_us);
        // Lengths of about a second in µs: exact in an f64.
        #[allow(clippy::cast_precision_loss)]
        let speed = if stun_us > start_us {
            (rest_us as f64 / (stun_us - start_us) as f64).min(MAX_REACTION_SPEED)
        } else {
            MAX_REACTION_SPEED
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a reaction of about a second, in ms"
        )]
        let ms = |us: f64| (us / US_PER_MS_F64).round() as u64;
        #[allow(clippy::cast_precision_loss, reason = "µs of about a second")]
        let (start, rest) = (start_us as f64, rest_us as f64);
        #[allow(clippy::cast_possible_truncation, reason = "a speed of 0 to 3")]
        let switch_speed = speed as f32;
        ReactionTiming {
            length_ms: ms(start + rest / speed),
            switch: Some((ms(start), switch_speed)),
        }
    }

    /// The last byte of a retail entry of fragment `fragment`, when retail showed one; else
    /// [`DEFAULT_ENTRY_TAIL`].
    fn tail_of(&self, fragment: u16) -> u8 {
        [
            Some(self.spawn),
            Some(self.idle),
            Some(self.combat_idle),
            Some(self.walk),
            Some(self.chase),
            Some(self.attack),
            Some(self.death),
            self.alert,
        ]
        .into_iter()
        .flatten()
        .find(|known| known.fragment == fragment)
        .map_or(DEFAULT_ENTRY_TAIL, |known| known.tail)
    }

    /// The animations of `creature` (its row of the creature animation table), with the retail
    /// choices of [`RETAIL_CREATURES`] for its slice `asset`; `None` without a spawn and an idle.
    pub(super) fn of(asset: &[u8; ASSET_ID_LEN], creature: &CreatureAnimation) -> Option<Self> {
        let retail = RETAIL_CREATURES
            .iter()
            .find(|retail| retail.asset == *asset);
        let pick = |role: Role| -> Option<FragmentEntry> {
            let chosen = retail
                .and_then(|retail| retail.choices.iter().find(|(chosen, _, _)| *chosen == role));
            let (fragment, action) = match chosen {
                Some((_, fragment, action)) => {
                    (creature.fragment(fragment)?, creature.action(action)?)
                }
                None => role.by_rule(creature)?,
            };
            let tail = retail
                .and_then(|retail| retail.tails.iter().find(|(tailed, _)| *tailed == role))
                .map_or(DEFAULT_ENTRY_TAIL, |(_, tail)| *tail);
            Some(entry(fragment, action, tail))
        };
        let spawn = pick(Role::Spawn)?;
        let idle = pick(Role::Idle)?;
        let combat_idle = pick(Role::CombatIdle).unwrap_or(idle);
        let walk = pick(Role::Walk);
        let chase = pick(Role::Chase);
        let reactions = CreatureReels::of(
            creature,
            retail.map_or(&[][..], |retail| retail.reaction_tails),
            retail.map_or(CREATURE_REACTION_MS, |retail| retail.reaction_ms),
        );
        let death = pick(Role::Death).unwrap_or(idle);
        let fights_quietly = retail.is_some_and(|retail| retail.fights_quietly);
        let look_pose = pick(Role::LookPose)
            .zip(creature.scope_bit(LOOK_POSE))
            .map(|(layer, bit)| (bit, layer))
            .filter(|_| !fights_quietly);
        Some(Self {
            spawn,
            idle,
            combat_idle,
            walk: walk.or(chase).unwrap_or(idle),
            chase: chase.or(walk).unwrap_or(combat_idle),
            attack: pick(Role::Attack).unwrap_or(combat_idle),
            death,
            falls: Falls::of(creature),
            reactions,
            grit_windows: creature
                .fragments()
                .iter()
                .filter_map(|name| {
                    let window = creature.grit_window(name, DEFAULT_ENTRY_TAIL)?;
                    Some((creature.fragment(name)?, window))
                })
                .collect(),
            alert: pick(Role::Alert).filter(|_| !fights_quietly),
            look_pose,
            calm_tags: creature.tag_state(&[], &[]),
            alert_tags: creature.tag_state(&[], &[ALERTED_TAG]),
            alert_after_hurt: retail.is_some_and(|retail| retail.alert_after_hurt),
            phase_two_tags: creature
                .has_tag(PHASE_TWO_TAG)
                .then(|| creature.tag_state(&[PHASE_ONE_TAG], &[PHASE_TWO_TAG, ALERTED_TAG])),
            death_ticks: usize::from(death.fragment)
                .checked_sub(1)
                .and_then(|index| creature.fragments().get(index))
                .and_then(|name| creature.fragment_ticks(name, death.tail)),
        })
    }
}

/// The tag every fighting creature shows (creature-animation note: retail sets it in every
/// creature's fight; the boar's `22`, the risen's `0b b1`).
const ALERTED_TAG: &str = "Alerted";
/// A boss's phase tags: retail Thorpe shows `Phase_2` in place of `Phase_1` in his second phase
/// (`08 81 0b` to `08 81 13`).
const PHASE_ONE_TAG: &str = "Phase_1";
const PHASE_TWO_TAG: &str = "Phase_2";
/// The look pose's fragment, action and scope (one name for all three in every creature file).
const LOOK_POSE: &str = "LookPose";
/// The last byte of an entry whose retail value is Unknown (Inferred: the client takes any; retail
/// sent several for one fragment of one creature, the boar's `Move` 0x10, 0x14, 0x1d, 0x27,
/// 0x29).
const DEFAULT_ENTRY_TAIL: u8 = 0;

/// What a mob shows, by the names of its creature's fragments and actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Spawn,
    Idle,
    CombatIdle,
    Walk,
    Chase,
    Attack,
    Death,
    Alert,
    LookPose,
}

impl Role {
    /// The fragment and action names of the role, in order of preference (creature-animation
    /// note: the names retail played on the tutorial creatures and the boar).
    const fn names(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Self::Spawn => (&["Spawn"], &["Spawn"]),
            Self::Idle => (&["Idle"], &["Idle_No_Task"]),
            Self::CombatIdle => (&["Combat_Idle"], &["Combat_Idle"]),
            Self::Walk => (&["Move"], &["Move"]),
            Self::Chase => (&["Move_Combat"], &["Move_Combat"]),
            // The clip of the action, for a creature without a table of falls.
            Self::Death => (
                &["r_Death", "r_Death_F", "r_Death_R4_F"],
                &["Death", "Death_FB", "Death_KillMinions"],
            ),
            Self::Alert => (&["Alert_Turn", "Alert"], &["Alert_Turn", "Alert"]),
            Self::LookPose => (&[LOOK_POSE], &[LOOK_POSE]),
            // A mob with a tree plays the CAGE action its tree picks ([`Fragment::Tree`]); the
            // swing of a paced mob is the attack retail played for its creature
            // ([`RetailCreature::choices`]). No name rule picks one.
            Self::Attack => (&[], &[]),
        }
    }

    /// The fragment and action numbers the role's names find in `creature`.
    fn by_rule(self, creature: &CreatureAnimation) -> Option<(u16, u16)> {
        let (fragments, actions) = self.names();
        let fragment = fragments.iter().find_map(|name| creature.fragment(name))?;
        let action = actions.iter().find_map(|name| creature.action(name))?;
        Some((fragment, action))
    }
}

/// What retail showed of one creature that the rules of [`Role`] do not give (creature-animation
/// note, sections 1 to 5; mob-animation note, sections 3.4 and 4).
struct RetailCreature {
    /// Its slice asset.
    asset: [u8; ASSET_ID_LEN],
    /// The fragment and action names retail played where the rules pick others.
    choices: &'static [(Role, &'static str, &'static str)],
    /// The last byte of its retail entries.
    tails: &'static [(Role, u8)],
    /// The last byte of its retail reaction entries, by fragment.
    reaction_tails: &'static [(&'static str, u8)],
    /// How long its light and heavy reactions play when they do not follow the hit's stun.
    reaction_ms: (u64, u64),
    /// See [`Animations::alert_after_hurt`].
    alert_after_hurt: bool,
    /// Retail sent no alert and no look pose for it.
    fights_quietly: bool,
}

/// The tutorial's corrupted sailor (`Corrupted_Sailor_1H_Club_FTUE`): reactions `r_R2_F` then
/// `r_R1_F` (creature-animation note, section 5.4).
const FTUE_SAILOR: RetailCreature = RetailCreature {
    asset: [
        0xb7, 0xe3, 0x3b, 0x29, 0x4b, 0xcf, 0x57, 0xb8, 0xa4, 0x76, 0xab, 0xdc, 0x3a, 0x31, 0xfa,
        0xe7,
    ],
    choices: &[
        // Retail entry fragment 109, action 71 (mob-animation note, section 3.4).
        (
            Role::Attack,
            "Attack_Close_1H_Sword_01",
            "Attack_Close_1H_Sword_01",
        ),
        (Role::Death, "r_Death_F", "Death"),
        (Role::Alert, "Alert", "Alert"),
    ],
    tails: &[
        (Role::Spawn, 0xc7),
        (Role::Idle, 0xac),
        (Role::CombatIdle, 0x85),
        (Role::Chase, 0xeb),
        (Role::Attack, 0x85),
        (Role::Death, 0xa5),
        (Role::Alert, 0x85),
        (Role::LookPose, 0x7b),
    ],
    reaction_tails: &[("r_R2_F", 0x6a), ("r_R1_F", 0xab)],
    reaction_ms: CREATURE_REACTION_MS,
    alert_after_hurt: false,
    fights_quietly: false,
};
/// The legionnaire and the signifier (`Legion_Legionnaire_FTUE`; creature-animation note,
/// section 1).
const LEGION_CHOICES: &[(Role, &str, &str)] = &[
    (
        Role::Attack,
        "Legionnaire_LightStab",
        "Legionnaire_LightStab",
    ),
    (Role::Death, "r_Death_R4_F", "Death_FB"),
];
const LEGION_TAILS: &[(Role, u8)] = &[
    (Role::Spawn, 0x7d),
    (Role::Idle, 0x33),
    (Role::CombatIdle, 0x05),
    (Role::Chase, 0x27),
    (Role::Attack, 0x3e),
    (Role::Death, 0x40),
    (Role::Alert, 0x53),
    (Role::LookPose, 0xe9),
];
const FTUE_LEGIONNAIRE: RetailCreature = RetailCreature {
    asset: [
        0xc0, 0x5f, 0xc9, 0x57, 0x84, 0x87, 0x55, 0x59, 0xaf, 0xe8, 0x74, 0xa7, 0x8f, 0x95, 0xfb,
        0x64,
    ],
    choices: LEGION_CHOICES,
    tails: LEGION_TAILS,
    reaction_tails: &[("r_R2_F", 0x96), ("r_R3_F", 0x0d)],
    reaction_ms: CREATURE_REACTION_MS,
    alert_after_hurt: false,
    fights_quietly: false,
};
const FTUE_SIGNIFIER: RetailCreature = RetailCreature {
    asset: [
        0x87, 0xa3, 0x35, 0xe7, 0x6b, 0x86, 0x50, 0xd5, 0xa4, 0x65, 0xfe, 0x08, 0x10, 0xbd, 0xa5,
        0xdf,
    ],
    ..FTUE_LEGIONNAIRE
};
/// The corruption swarmer (`Corruption_Entity_Crawler_FTUE`; creature-animation note,
/// section 2). Its combat idle and reactions were never seen (each died from one hit): its own
/// files give them.
const FTUE_SWARMER: RetailCreature = RetailCreature {
    asset: [
        0xe0, 0x6d, 0x1b, 0xb7, 0x31, 0x1f, 0x5a, 0xcb, 0x98, 0x57, 0xcc, 0x20, 0x46, 0x4c, 0xe4,
        0xdf,
    ],
    choices: &[
        (
            Role::Attack,
            "Attack_Crawler_Slash_R",
            "Attack_Crawler_Slash_R",
        ),
        (Role::Death, "r_Death_R4_F", "Death"),
        (Role::Alert, "Alert", "Alert"),
    ],
    tails: &[
        (Role::Spawn, 0xa5),
        (Role::Idle, 0x33),
        (Role::Chase, 0x41),
        (Role::Attack, 0xe5),
        (Role::Death, 0x72),
        (Role::Alert, 0x0f),
        (Role::LookPose, 0xda),
    ],
    reaction_tails: &[],
    reaction_ms: CREATURE_REACTION_MS,
    alert_after_hurt: false,
    fights_quietly: false,
};
/// The risen corruption entity (`Corruption_Entity`; creature-animation note, section 3). Retail
/// never sent a plain idle: it rummages.
const FTUE_RISEN: RetailCreature = RetailCreature {
    asset: [
        0xa8, 0xb6, 0x0b, 0xc7, 0xfe, 0xaf, 0x57, 0x4c, 0xbe, 0x7a, 0xe3, 0xc2, 0xd8, 0xa4, 0x8d,
        0xec,
    ],
    choices: &[
        (Role::Idle, "POI_Rummage_LOOP", "POI_Waypoint"),
        (
            Role::Attack,
            "Attack_Stretch_Swipe_R",
            "Attack_Stretch_Swipe_R",
        ),
    ],
    tails: &[
        (Role::Spawn, 0x08),
        (Role::Idle, 0x43),
        (Role::CombatIdle, 0xec),
        (Role::Chase, 0xd4),
        (Role::Attack, 0x78),
        (Role::Death, 0x8f),
        (Role::Alert, 0xa4),
        (Role::LookPose, 0xde),
    ],
    reaction_tails: &[("r_R2_F", 0xc9), ("r_R3_F", 0x5b)],
    reaction_ms: CREATURE_REACTION_MS,
    alert_after_hurt: false,
    fights_quietly: false,
};
/// Thorpe (`Damned_Commander_FTUE`; creature-animation note, section 4). He never stands idle:
/// he strafes between attacks.
const FTUE_THORPE: RetailCreature = RetailCreature {
    asset: [
        0x92, 0x98, 0x31, 0xa9, 0x8d, 0xd2, 0x5e, 0x3e, 0x8b, 0xd8, 0xd4, 0x5d, 0x4e, 0x08, 0x68,
        0xac,
    ],
    choices: &[
        (Role::Idle, "Strafe", "Strafe"),
        (Role::CombatIdle, "Strafe", "Strafe"),
        (Role::Attack, "Attack_Stab_01", "Attack_Stab_01"),
    ],
    tails: &[
        (Role::Spawn, 0xb0),
        (Role::Idle, 0x2b),
        (Role::CombatIdle, 0x2b),
        (Role::Chase, 0xa1),
        (Role::Attack, 0xa5),
        (Role::Death, 0x14),
    ],
    reaction_tails: &[("r_R2_F", 0x47), ("r_R3_F", 0x43)],
    reaction_ms: THORPE_REACTION_MS,
    alert_after_hurt: true,
    fights_quietly: true,
};
/// The start beach's boar (`Boar`; glide note: q3 984 spawn `07 0001 22 01 0000 1c`, q3 3215
/// idle tail 0x0a, q3 77665 walk tail 0x29, q1 716003 death tail 0xe9 and dead ticks 0x58).
const BOAR: RetailCreature = RetailCreature {
    asset: [
        0xdb, 0x96, 0xd7, 0x65, 0xb5, 0x04, 0x59, 0xd9, 0x8c, 0x9e, 0x04, 0xad, 0xaa, 0x9c, 0x94,
        0x85,
    ],
    choices: &[],
    tails: &[
        (Role::Spawn, 0x1c),
        (Role::Idle, 0x0a),
        (Role::Walk, 0x29),
        (Role::Death, 0xe9),
    ],
    reaction_tails: &[],
    reaction_ms: CREATURE_REACTION_MS,
    alert_after_hurt: false,
    fights_quietly: false,
};

/// The creatures retail showed, with what it showed of them.
const RETAIL_CREATURES: [RetailCreature; 7] = [
    FTUE_SAILOR,
    FTUE_LEGIONNAIRE,
    FTUE_SIGNIFIER,
    FTUE_SWARMER,
    FTUE_RISEN,
    FTUE_THORPE,
    BOAR,
];

/// The animations of every creature of `table` that has a spawn and an idle, by slice asset.
pub(super) fn animations_of(table: &CreatureAnimations) -> HashMap<[u8; ASSET_ID_LEN], Animations> {
    table
        .iter()
        .filter_map(|(asset, creature)| Some((*asset, Animations::of(asset, creature)?)))
        .collect()
}

/// A mob as the bundle step sees it this tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MobPose {
    /// Where it is.
    pub(super) position: Position,
    /// It fights a target (`false` for a mob of another sim).
    pub(super) fighting: bool,
    /// It has no health left.
    pub(super) dead: bool,
    /// Where its target is, while it fights.
    pub(super) target: Option<Position>,
    /// It fights in a boss's second phase.
    pub(super) phase_two: bool,
    /// What it shows, when it runs its tree.
    pub(super) tree: Option<TreePose>,
}

impl MobPose {
    fn fighting(&self) -> bool {
        self.fighting
    }
}

/// The states of one mob this tick: the state a new viewer gets with the card, and the later
/// state, when one is due.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MobFrame {
    /// The number and clock of the mob's newest state.
    pub(super) stamp: AlcStamp,
    /// What it shows now, for a creature whose fragments are known.
    pub(super) animation: Option<MobAnimation>,
    /// Where it faces (yaw, radians), once it turned.
    pub(super) facing: Option<f32>,
    /// The anchor its states' offsets start from (a card carries it with the offset).
    pub(super) anchor: Option<Anchor>,
    /// The new state of this tick.
    pub(super) step: Option<MobStep>,
    /// Its alert started this tick: it stands for [`ALERT_MS`].
    pub(super) alert_started: bool,
    /// It has sent no state yet: a card shows it as retail shows a fresh spawn
    /// ([`nw_messages::alc::AlcState::mob_spawn_card`]).
    pub(super) fresh: bool,
    /// It fights.
    pub(super) fighting: bool,
    /// The new state of this tick is one of its first [`DRAW_STATES`]: its draw goes with it.
    pub(super) drawing: bool,
}

/// The timeline of one mob.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MobTimeline {
    anchor_ms: u64,
    id: u16,
    last_state_ms: u64,
    /// The position of its newest state.
    position: Position,
    /// The anchor its states' offsets start from ([`StepPlace`]).
    anchor: Option<Anchor>,
    last_moved_ms: Option<u64>,
    born_ms: u64,
    fragment: Fragment,
    entry_start_id: u16,
    entry_start_ms: u64,
    /// The scope time of its newest state.
    ticks: u32,
    attack_until_ms: u64,
    /// The move it plays, and until when.
    play: Option<(MoveFragment, u64)>,
    /// A hit made it react once: a creature with [`Animations::alert_after_hurt`] shows its
    /// fighting tags from then on.
    reacted: bool,
    /// It fights in a boss's second phase.
    phase_two: bool,
    /// The reaction it plays, and until when.
    reaction: Option<(Fragment, u64)>,
    /// The speed its reaction takes, while one plays.
    speed_switch: Option<SpeedSwitch>,
    /// A reaction started since its last state: its next state starts a new entry, also when
    /// the reaction before it had the same fragment (retail: a new start id per reaction).
    new_reaction: bool,
    /// Its `Chained_Reaction_Count` (the sum of [`MobHit::breakout`] over the full reactions of
    /// the chain), and until when the next reaction belongs to the chain.
    reaction_count: f32,
    chain_until_ms: u64,
    /// Until when its reaction limiter keeps it from reeling, once one started.
    limited_until_ms: Option<u64>,
    alert: bool,
    /// Its newest state says that it fights.
    fighting: bool,
    /// Its facing in its newest state; its card carries its spawner's. `None` until it turns
    /// when its spawner faces north or it runs no tree.
    yaw: Option<f32>,
    /// It saw a target once: the alert played.
    alerted: bool,
    /// Until when its alert plays.
    alert_until_ms: u64,
    /// The state number and time at which its look pose started.
    look_pose_start: Option<(u16, u64)>,
    /// Its last fragment change sent an angle to turn: the next one sends 0 (retail).
    facing_gap_sent: bool,
    /// How it falls, once it died.
    fall: Option<Fall>,
    /// The tag state of its tree, when it runs one.
    tree_tags: Option<[u8; FRAG_TAGS_LEN]>,
    /// It sent its first state: before it, a card shows it fresh, with no number and no scope.
    started: bool,
    /// States sent since its spawn, up to [`DRAW_STATES`] + 1.
    states: u32,
    /// The entry it shows.
    playing: Option<PlayedEntry>,
}

/// An entry that a mob shows, and its tag state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlayedEntry {
    fragment: u16,
    tail: u8,
    tags: [u8; FRAG_TAGS_LEN],
}

impl MobTimeline {
    /// A mob that spawns at `now_ms`: its card carries no state; its first state starts the
    /// spawn fragment ([`FIRST_STATE_DELAY_MS`]).
    fn new(now_ms: u64, position: Position, yaw: Option<f32>) -> Self {
        Self {
            anchor_ms: now_ms,
            id: CARD_STATE_ID,
            last_state_ms: now_ms,
            position,
            anchor: InputPosition::from_metres(position.x, position.y, position.z)
                .map(Anchor::normal),
            last_moved_ms: None,
            born_ms: now_ms,
            fragment: Fragment::Spawn,
            entry_start_id: FIRST_STATE_ID,
            entry_start_ms: now_ms,
            ticks: 0,
            attack_until_ms: now_ms,
            play: None,
            reacted: false,
            phase_two: false,
            reaction: None,
            speed_switch: None,
            new_reaction: false,
            reaction_count: 0.0,
            chain_until_ms: now_ms,
            limited_until_ms: None,
            alert: false,
            fighting: false,
            yaw,
            alerted: false,
            alert_until_ms: now_ms,
            look_pose_start: None,
            facing_gap_sent: false,
            fall: None,
            tree_tags: None,
            started: false,
            states: 0,
            playing: None,
        }
    }

    /// The entry of the fragment it plays; the idle for a fragment the creature has not.
    fn entry_now(&self, animations: &Animations) -> FragmentEntry {
        self.fall_clip()
            .map(|(clip, _)| clip)
            .or_else(|| animations.entry(self.fragment))
            .unwrap_or(animations.idle)
    }

    /// The tag state it shows now.
    fn tags_now(&self, animations: &Animations) -> [u8; FRAG_TAGS_LEN] {
        match (self.tree_tags, self.alert, self.phase_two) {
            (Some(tags), _, _) => tags,
            (None, false, _) => animations.calm_tags,
            (None, true, true) => animations.phase_two_tags.unwrap_or(animations.alert_tags),
            (None, true, false) => animations.alert_tags,
        }
    }

    /// Keeps the entry it shows now.
    fn keep_entry(&mut self, animations: &Animations) {
        let entry = self.entry_now(animations);
        self.playing = Some(PlayedEntry {
            fragment: entry.fragment,
            tail: entry.tail,
            tags: self.tags_now(animations),
        });
    }

    /// The fragment number, entry byte and tag state it shows at `now_ms` (server ms), and how
    /// long it has played then, s; `None` before its first state.
    fn shown_entry(&self, now_ms: u64) -> Option<(u16, u8, [u8; FRAG_TAGS_LEN], f32)> {
        let playing = self.playing?;
        // an entry is seconds long
        #[allow(clippy::cast_precision_loss)]
        let seconds = self.ticks_at(now_ms) as f32 / TICKS_PER_SECOND as f32;
        Some((playing.fragment, playing.tail, playing.tags, seconds))
    }

    fn stamp(&self, now_ms: u64) -> AlcStamp {
        AlcStamp {
            id: self.id,
            anchor_us: self.anchor_ms * US_PER_MS,
            // A state is due before the offset passes `ANCHOR_PERIOD_MS` + `IDLE_STATE_MS`.
            offset_ms: u16::try_from(now_ms.saturating_sub(self.anchor_ms)).unwrap_or(u16::MAX),
        }
    }

    /// The time in its entry at `now_ms` in ticks: after a speed switch, its time then plus the
    /// time since at the new speed (retail: the scope ticks of the boar's sped-up `r_R2_F` went
    /// on 1.5 to 2 per 33 ms state).
    fn ticks_at(&self, now_ms: u64) -> u32 {
        let elapsed_ms = |until_ms: u64| until_ms.saturating_sub(self.entry_start_ms);
        let ticks = match self.speed_switch.filter(|switch| now_ms >= switch.at_ms) {
            Some(switch) => {
                // Times of about a second.
                #[allow(clippy::cast_precision_loss)]
                let sped_ms = (now_ms - switch.at_ms) as f64 * f64::from(switch.speed);
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a reaction's ticks"
                )]
                let ticks = ((elapsed_ms(switch.at_ms) as f64 + sped_ms) * TICKS_PER_SECOND as f64
                    / MS_PER_SECOND as f64) as u64;
                ticks
            }
            None => elapsed_ms(now_ms) * TICKS_PER_SECOND / MS_PER_SECOND,
        };
        u32::try_from(ticks).unwrap_or(u32::MAX)
    }

    /// The time of its look pose at `now_ms`, while one plays.
    fn look_pose_seconds(&self, now_ms: u64) -> Option<f32> {
        self.look_pose_start.map(|(_, start_ms)| {
            #[allow(clippy::cast_precision_loss, reason = "a fight lasts minutes")]
            let elapsed = now_ms.saturating_sub(start_ms) as f32 / MS_PER_SECOND_F32;
            LOOK_POSE_START_S + elapsed
        })
    }

    fn animation(
        &self,
        animations: &Animations,
        now_ms: u64,
        facing_gap: Option<f32>,
    ) -> MobAnimation {
        // The timeline only takes fragments the creature has; the idle is the fallback.
        let entry = self.entry_now(animations);
        let look_pose = match (animations.look_pose, self.look_pose_start) {
            (Some((scope_bit, layer)), Some((start_id, _))) => Some(LayerEntry {
                scope_bit,
                entry: ScopeEntry {
                    start_id,
                    fragment: layer.fragment,
                    action: layer.action,
                    speed: OWN_SPEED,
                    tail: layer.tail,
                },
                seconds: self.look_pose_seconds(now_ms).unwrap_or(LOOK_POSE_START_S),
            }),
            _ => None,
        };
        let entry = ScopeEntry {
            start_id: self.entry_start_id,
            fragment: entry.fragment,
            action: entry.action,
            speed: OWN_SPEED,
            tail: entry.tail,
        };
        MobAnimation {
            look_pose,
            facing_gap,
            entry: self
                .speed_switch
                .filter(|switch| now_ms >= switch.at_ms)
                .map_or(entry, |switch| entry.at_speed(switch.speed)),
            ticks: self.shown_ticks(now_ms, Some(animations)),
            tags: self.tags_now(animations),
        }
    }

    /// The clip of its fall and its last scope tick, when its creature's table gave one.
    fn fall_clip(&self) -> Option<(FragmentEntry, Option<u32>)> {
        self.fall?.clip
    }

    /// The last scope tick of its death: that of its fall, else [`Animations::death_ticks`].
    fn death_ticks(&self, animations: &Animations) -> Option<u32> {
        self.fall_clip()
            .map_or(animations.death_ticks, |(_, ticks)| ticks)
    }

    /// It died at `now_ms` in `pose`, of the player hit `hit` or of something else: how it falls.
    /// The time picks the option of its clip.
    fn fall_at(
        &self,
        now_ms: u64,
        pose: &MobPose,
        animations: &Animations,
        (facing, hit): (Option<f32>, Option<&MobHit>),
    ) -> Fall {
        let dying = Dying {
            at: pose.position,
            yaw: facing.unwrap_or_default(),
            tags: self.tree_tags.unwrap_or(animations.calm_tags),
            hit,
        };
        let [tail, ..] = now_ms.to_le_bytes();
        animations
            .falls
            .as_ref()
            .map_or_else(Fall::default, |falls| {
                falls.fall(&dying, animations.death.action, tail)
            })
    }

    /// [`Self::ticks_at`], for a dead mob at most the last tick of its death
    /// ([`Self::death_ticks`]).
    fn shown_ticks(&self, now_ms: u64, animations: Option<&Animations>) -> u32 {
        let end = animations
            .filter(|_| self.fragment == Fragment::Death)
            .and_then(|animations| self.death_ticks(animations));
        let ticks = self.ticks_at(now_ms);
        end.map_or(ticks, |end| ticks.min(end))
    }

    /// The fragment of a mob in `pose` at `now_ms`.
    fn fragment_at(&self, pose: &MobPose, now_ms: u64) -> Fragment {
        if let Some(tree) = pose.tree {
            return if pose.dead {
                Fragment::Death
            } else if let Some((reaction, _)) = self.reaction.filter(|(_, until)| now_ms < *until) {
                reaction
            } else if !tree.stood_up && now_ms.saturating_sub(self.born_ms) < SPAWN_MS {
                Fragment::Spawn
            } else {
                tree.entry.map_or(Fragment::Idle, Fragment::Tree)
            };
        }
        if pose.dead {
            Fragment::Death
        } else if let Some((played, _)) = self.play.filter(|(_, until)| now_ms < *until) {
            Fragment::Play(played)
        } else if now_ms < self.attack_until_ms {
            Fragment::Attack
        } else if let Some((reaction, _)) = self.reaction.filter(|(_, until)| now_ms < *until) {
            reaction
        } else if now_ms < self.alert_until_ms {
            Fragment::Alert
        } else if self
            .last_moved_ms
            .is_some_and(|moved| now_ms.saturating_sub(moved) < MOVE_HOLD_MS)
        {
            if pose.fighting() {
                Fragment::Chase
            } else {
                Fragment::Move
            }
        } else if now_ms.saturating_sub(self.born_ms) < SPAWN_MS {
            Fragment::Spawn
        } else if pose.fighting() {
            Fragment::CombatIdle
        } else {
            Fragment::Idle
        }
    }

    /// The fragment it plays has its grit on at `now_ms` ([`Animations::grit_windows`]).
    fn in_grit_window(&self, animations: &Animations, now_ms: u64) -> bool {
        let played_ms = now_ms.saturating_sub(self.entry_start_ms);
        animations
            .entry(self.fragment)
            .and_then(|entry| animations.grit_windows.get(&entry.fragment))
            .is_some_and(|&[from_ms, until_ms]| {
                (u64::from(from_ms)..u64::from(until_ms)).contains(&played_ms)
            })
    }

    /// The player hit `hit` from `side` lands at `now_ms` on a creature of `animations`. A hit
    /// that makes it reel ([`MobHit::reels`]; retail plays an additive reaction else, not sent
    /// here) plays the fragment of its power level, at the pace its stun gives
    /// ([`Animations::reaction_timing`]), and may start the reaction limiter; another hit makes a
    /// running limiter longer ([`REACTION_LIMIT_MS`]), and on a mob with its grit on it ends the
    /// chain (`ResetReactionCount` of the additive action). How long the reaction plays, when one
    /// plays.
    fn hurt(
        &mut self,
        now_ms: u64,
        animations: &Animations,
        side: HitSide,
        hit: &MobHit,
    ) -> Option<u64> {
        let reels = animations.reactions.as_ref()?;
        let limiter_ended = self
            .limited_until_ms
            .take_if(|until_ms| now_ms >= *until_ms)
            .is_some();
        let limited = self.limited_until_ms.is_some();
        if limiter_ended || (!limited && now_ms > self.chain_until_ms) {
            self.reaction_count = 0.0;
        }
        let gritty = self.in_grit_window(animations, now_ms);
        let knocked_down = matches!(
            self.reaction,
            Some((Fragment::React(playing), until_ms))
                if u32::from(playing.power_level) >= KNOCKDOWN_LEVEL && now_ms < until_ms
        );
        if !hit.reels(reels.gate, limited, knocked_down, gritty) {
            if !limited && (gritty || hit.staggers) {
                self.reaction_count = 0.0;
            }
            if let Some(until_ms) = self
                .limited_until_ms
                .as_mut()
                .filter(|_| hit.refreshes_limiter())
            {
                *until_ms = (*until_ms).max(now_ms + REACTION_LIMIT_MS);
            }
            return None;
        }
        let reaction = reels.reaction_to(hit.power_level, side, hit.blocked)?;
        self.reaction_count += hit.breakout;
        self.reacted = true;
        let timing = animations.reaction_timing(reaction, hit.hit_stun);
        let end_ms = now_ms + timing.length_ms;
        self.chain_until_ms = end_ms + reels.chain_ms;
        if limited || hit.starts_limiter(self.reaction_count) {
            self.limited_until_ms = Some(end_ms + REACTION_LIMIT_MS);
        }
        self.reaction = Some((Fragment::React(reaction), end_ms));
        self.speed_switch = timing.switch.map(|(after_ms, speed)| SpeedSwitch {
            at_ms: now_ms + after_ms,
            speed,
            sent: false,
        });
        self.new_reaction = true;
        Some(timing.length_ms)
    }

    /// The frame of `now_ms` (a server clock that may step back a little: differences saturate
    /// at 0): a new state when the mob moved, changed its fragment, or its
    /// period passed.
    fn advance(
        &mut self,
        now_ms: u64,
        pose: &MobPose,
        animations: Option<&Animations>,
    ) -> MobFrame {
        let moved = distance(self.position, pose.position) > MOVE_EPSILON_M;
        if moved {
            self.last_moved_ms = Some(now_ms);
        }
        self.phase_two = pose.phase_two;
        self.tree_tags = pose.tree.map(|tree| tree.tags);
        // The first time it fights, it turns to its target in its alert (a tree plays its own).
        let alert_started = pose.tree.is_none()
            && pose.fighting()
            && !pose.dead
            && !std::mem::replace(&mut self.alerted, true)
            && animations.is_some_and(|animations| animations.alert.is_some());
        if alert_started {
            self.alert_until_ms = now_ms + ALERT_MS;
        }
        let turn = self.turn(pose, moved);
        let fragment = self.fragment_at(pose, now_ms);
        let changed = fragment != self.fragment || self.new_reaction;
        let switching = self.switch_due(now_ms);
        let period_ms = if !self.started {
            FIRST_STATE_DELAY_MS
        } else if self.states < DRAW_STATES {
            DRAW_STATE_MS
        } else if pose.dead {
            DEAD_STATE_MS
        } else if pose.fighting {
            FIGHT_STATE_MS
        } else {
            IDLE_STATE_MS
        };
        let due = moved
            || turn.is_some()
            || changed
            || switching
            || (self.started && self.fights(pose) != self.fighting)
            || now_ms.saturating_sub(self.last_state_ms) >= period_ms;
        let step = due.then(|| self.next_state(now_ms, pose, fragment, moved, turn, animations));
        let drawing = step.is_some() && self.states <= DRAW_STATES;
        MobFrame {
            stamp: self.stamp(now_ms),
            animation: animations
                .filter(|_| self.started)
                .map(|animations| self.animation(animations, now_ms, None)),
            facing: self.yaw,
            anchor: self.anchor,
            step,
            alert_started,
            fresh: !self.started,
            fighting: self.fighting,
            drawing,
        }
    }

    /// Its reaction's speed switch is due at `now_ms` and no state sent it yet.
    fn switch_due(&self, now_ms: u64) -> bool {
        self.speed_switch
            .is_some_and(|switch| !switch.sent && now_ms >= switch.at_ms)
    }

    /// The facing of the next state when the mob turns: toward where it walks, else toward its
    /// target while it fights, at most [`TURN_PER_STATE_RAD`] per state (retail; rotation note,
    /// section 3); of a dead mob the facing of its fall. `None` when it does not turn.
    fn turn(&self, pose: &MobPose, moved: bool) -> Option<f32> {
        let news = |facing: f32| {
            self.yaw
                .is_none_or(|now| yaw_gap(now, facing).abs() > TURN_EPSILON_RAD)
                .then_some(facing)
        };
        if pose.dead {
            // Its fall turns it to its killer or away.
            return news(self.fall?.yaw?);
        }
        if let Some(tree) = pose.tree {
            // A tree turns its mob at its own rates: the state carries its facing.
            return news(tree.facing?);
        }
        let toward = |to: Position| yaw_toward(pose.position, to);
        let wanted = if moved {
            Some(yaw_toward(self.position, pose.position))
        } else {
            pose.target.filter(|_| pose.fighting()).map(toward)
        }?;
        let Some(now) = self.yaw else {
            return Some(wanted);
        };
        let gap = yaw_gap(now, wanted);
        (gap.abs() > TURN_EPSILON_RAD)
            .then(|| now + gap.clamp(-TURN_PER_STATE_RAD, TURN_PER_STATE_RAD))
    }

    /// The angle from its facing to its target (radians, -π to π), when both are known.
    fn facing_gap_to(&self, pose: &MobPose) -> Option<f32> {
        let now = self.yaw?;
        let wanted = yaw_toward(pose.position, pose.target?);
        Some(yaw_gap(now, wanted))
    }

    /// What its fight flag says ([`MobStep::fighting`]). A dead mob keeps the one it died with
    /// (retail: 23,128 of 23,129 deaths in a fight).
    fn fights(&self, pose: &MobPose) -> bool {
        if pose.dead {
            self.fighting
        } else {
            pose.fighting
        }
    }

    fn next_state(
        &mut self,
        now_ms: u64,
        pose: &MobPose,
        fragment: Fragment,
        moved: bool,
        turn: Option<f32>,
        animations: Option<&Animations>,
    ) -> MobStep {
        self.id = self.id.wrapping_add(1);
        // The first state brings the clock and the first scope entry: the card had neither.
        let first = !std::mem::replace(&mut self.started, true);
        self.states = self.states.saturating_add(1).min(DRAW_STATES + 1);
        let anchored = first || now_ms.saturating_sub(self.anchor_ms) >= ANCHOR_PERIOD_MS;
        if anchored {
            self.anchor_ms = now_ms;
        }
        let changed = first || fragment != self.fragment || self.new_reaction;
        let reaction_started = std::mem::take(&mut self.new_reaction);
        let mut facing_gap = None;
        if changed {
            if !reaction_started {
                self.speed_switch = None;
            }
            self.fragment = fragment;
            self.entry_start_id = self.id;
            self.entry_start_ms = now_ms;
            self.alert = if animations.is_some_and(|animations| animations.alert_after_hurt) {
                self.reacted
            } else {
                pose.fighting() || matches!(fragment, Fragment::Attack | Fragment::Play(_))
            };
            // The look pose starts with the alert and plays on while the mob fights. It does
            // not start on the spawn fragment (Observed, own retail capture of 2026-11-30: none
            // of 397 look pose states near a camp holds the spawn fragment; a fresh mob sends
            // the spawn fragment alone), and it ends when the mob has no target any more (Own
            // rule: retail's states of a mob that resets are Unknown; a card of a mob at its
            // place task then holds that task alone, as a fresh one does). Live 2026-11-30 and
            // 2026-12-01: game clients closed at a camp whose sleeper sent the look pose with
            // its spawn fragment, or kept it with its sleep pose after a reset.
            if !self.alert {
                self.look_pose_start = None;
            } else if fragment != Fragment::Spawn && self.look_pose_start.is_none() {
                self.look_pose_start = Some((self.id, now_ms));
            }
            // A turn says how far it has to turn, the next fragment says 0. Observed: 1,457 of
            // 1,460 retail starts of the turns that a mob's tree or walk plays hold the angle;
            // without it the client blends the turn of 0 degrees.
            facing_gap = match fragment {
                Fragment::Alert => self.facing_gap_to(pose),
                Fragment::Tree(_) => pose.tree.and_then(|tree| tree.turn_rad),
                _ => None,
            }
            .or_else(|| std::mem::take(&mut self.facing_gap_sent).then_some(0.0));
            self.facing_gap_sent = facing_gap.is_some_and(|gap| gap != 0.0);
        }
        // The state at or after the switch sends the entry again at its new speed.
        let switching = self.switch_due(now_ms);
        if let Some(switch) = self.speed_switch.as_mut().filter(|_| switching) {
            switch.sent = true;
        }
        let ticks = self.shown_ticks(now_ms, animations);
        let high_changed = ticks >> u8::BITS != self.ticks >> u8::BITS;
        // A dead mob's states carry the ticks until its death fragment ends, then only the number
        // and time (retail sailor to tick 0x38, legionnaire 0x32; without them the client played
        // the death again at each state, live 2026-09-18). The last tick always goes out: in retail
        // all five known deaths end on theirs. Without it every other corpse got up and fell again
        // (live 2026-12-23): a state each two ticks goes past an odd end.
        let scope = animations.and_then(|animations| {
            if changed || switching {
                Some(StepScope::Changed(
                    self.animation(animations, now_ms, facing_gap),
                ))
            } else {
                let playing = !pose.dead
                    || self
                        .death_ticks(animations)
                        .is_none_or(|end| self.ticks < end);
                playing.then_some(StepScope::Ticks {
                    ticks,
                    high_changed,
                    look_pose_seconds: animations
                        .look_pose
                        .and_then(|_| self.look_pose_seconds(now_ms)),
                })
            }
        });
        self.ticks = ticks;
        self.last_state_ms = now_ms;
        let fights = self.fights(pose);
        let fight_changed = std::mem::replace(&mut self.fighting, fights) != fights;
        // Only a place that goes out is the place the clients have: a state sent for a turn
        // while the mob moved less than [`MOVE_EPSILON_M`] kept that small move, and many of
        // them in a row were never sent.
        if moved {
            self.position = pose.position;
        }
        if turn.is_some() {
            self.yaw = turn;
        }
        let position = moved
            .then(|| InputPosition::from_metres(pose.position.x, pose.position.y, pose.position.z))
            .flatten()
            .map(|at| {
                let place = StepPlace::of(self.anchor, at);
                if let StepPlace::Anchor(pos10) = place {
                    self.anchor = Some(Anchor::normal(pos10));
                }
                place
            });
        MobStep {
            stamp: self.stamp(now_ms),
            anchored,
            position,
            facing: turn,
            scope,
            awake: first,
            fighting: (first || fight_changed).then_some(fights),
            // The guard's segments come from the mob's guard, not its timeline
            // ([`super::members::mob_group`]).
            stamina_segments: None,
        }
    }
}

fn distance(a: Position, b: Position) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

/// The timeline of one mob, and what happened to the mob since its last frame.
#[derive(Debug, Clone, Default)]
pub(super) struct MobTrack {
    /// `None` until its first frame.
    timeline: Option<MobTimeline>,
    /// It swung since the last frame.
    attacked: bool,
    /// A player hit it since the last frame.
    hurt: Option<MobHit>,
    /// It started a move since the last frame: its fragment and length.
    played: Option<(MoveFragment, u64)>,
    /// When it last started a reaction (server ms).
    reeled_ms: Option<u64>,
    /// The length of the reaction that started in the last frame and the power level of its hit,
    /// until taken.
    reaction: Option<(u64, u32)>,
    /// The push of the reaction it plays.
    push: Option<ReactionPush>,
}

impl MobTrack {
    /// The mob swings at its target.
    pub(super) const fn attacked(&mut self) {
        self.attacked = true;
    }

    /// The mob plays the move fragment `fragment` for `length_ms`.
    pub(super) fn play(&mut self, fragment: MoveFragment, length_ms: u64) {
        self.played = Some((fragment, length_ms));
    }

    /// A player's hit landed on the mob.
    pub(super) const fn hurt(&mut self, hit: MobHit) {
        self.hurt = Some(hit);
    }

    /// The hit that its next frame answers.
    #[cfg(test)]
    pub(super) const fn landed_hit(&self) -> Option<MobHit> {
        self.hurt
    }

    /// The frame of the mob in `pose` at server time `now_ms` (ms since 2000-01-01); its first
    /// frame starts its timeline.
    pub(super) fn advance(
        &mut self,
        now_ms: u64,
        pose: &MobPose,
        animations: Option<&Animations>,
    ) -> MobFrame {
        let faces = pose.tree.and_then(|tree| tree.facing);
        let timeline = self
            .timeline
            .get_or_insert_with(|| MobTimeline::new(now_ms, pose.position, faces));
        if std::mem::take(&mut self.attacked) {
            timeline.attack_until_ms = now_ms + ATTACK_MS;
        }
        if let Some((fragment, length_ms)) = self.played.take() {
            timeline.play = Some((fragment, now_ms + length_ms));
        }
        let facing = faces.or(timeline.yaw);
        if pose.dead {
            self.push = None;
            let hit = self.hurt.take();
            if timeline.fall.is_none()
                && let Some(animations) = animations
            {
                let fall = timeline.fall_at(now_ms, pose, animations, (facing, hit.as_ref()));
                timeline.fall = Some(fall);
            }
        } else {
            timeline.fall = None;
        }
        if pose.tree.is_some_and(|tree| tree.ends_reaction) {
            timeline.reaction = None;
            timeline.speed_switch = None;
        }
        if let Some(hit) = self.hurt.take()
            && let Some(animations) = animations
            && let Some(length_ms) = timeline.hurt(
                now_ms,
                animations,
                HitSide::of(timeline.position, facing, hit.from),
                &hit,
            )
        {
            self.reeled_ms = Some(now_ms);
            self.reaction = Some((length_ms, hit.power_level));
            self.push = animations.reactions.as_ref().and_then(|reels| {
                ReactionPush::of(&hit, reels.push_share(&hit), (now_ms, now_ms + length_ms))
            });
        }
        let frame = timeline.advance(now_ms, pose, animations);
        if let Some(animations) = animations {
            timeline.keep_entry(animations);
        }
        frame
    }

    /// Shows fragment `fragment` from `now_ms` on.
    #[cfg(test)]
    pub(super) fn plays(&mut self, fragment: u16, now_ms: u64) {
        let mut timeline = MobTimeline::new(
            now_ms,
            Position {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            None,
        );
        timeline.playing = Some(PlayedEntry {
            fragment,
            tail: 0,
            tags: [0; FRAG_TAGS_LEN],
        });
        self.timeline = Some(timeline);
    }

    /// [`MobTimeline::shown_entry`] of its timeline.
    pub(super) fn shown_entry(&self, now_ms: u64) -> Option<(u16, u8, [u8; FRAG_TAGS_LEN], f32)> {
        self.timeline?.shown_entry(now_ms)
    }

    /// When its newest state went out (server ms); its card when it sent none yet.
    pub(super) fn newest_state_ms(&self) -> Option<u64> {
        self.timeline.map(|timeline| timeline.last_state_ms)
    }

    /// The length of the hit reaction the mob started in its last frame and the power level of its
    /// hit, when one started (a tree mob's tree learns of it).
    pub(super) const fn take_reaction(&mut self) -> Option<(u64, u32)> {
        self.reaction.take()
    }

    /// The place its reaction pushes the mob away from and the metres to go at `now_ms` (server
    /// ms); `None` while no reaction pushes it.
    pub(super) fn push_step(&mut self, now_ms: u64) -> Option<(Position, f32)> {
        let step = self.push.as_mut()?.step(now_ms);
        if step.is_none() {
            self.push = None;
        }
        step
    }

    /// Whether the mob started a reaction at or after `since_ms` (server ms): retail dropped a
    /// creature's swing when a player's hit made it reel before the swing landed (swing note,
    /// 205594, 207659, 296654, 305722).
    pub(super) fn reeled_since(&self, since_ms: u64) -> bool {
        self.reeled_ms.is_some_and(|reeled| reeled >= since_ms)
    }
}

#[cfg(test)]
mod reaction_replay;

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use nw_content::combat::HitKind;
    use nw_content::creature_animations::option_of;

    use super::super::mob_reaction::{CreatureClass, test_support::light_hit};
    use super::*;

    /// A server time (ms since 2000-01-01).
    const START: u64 = 845_730_278_284;
    const TICK_MS: u64 = 33;
    /// The last scope tick of each creature's death fragment in its retail dead states (dead-mob
    /// note: sailor 0x38, legionnaire 0x32, risen 0x49, Thorpe 0x64; glide note: boar 0x58).
    const SAILOR_DEATH_TICKS: u32 = 0x38;
    const LEGION_DEATH_TICKS: u32 = 0x32;
    const RISEN_DEATH_TICKS: u32 = 0x49;
    const THORPE_DEATH_TICKS: u32 = 0x64;
    const BOAR_DEATH_TICKS: u32 = 0x58;
    /// A hit without a stun: the creature's own reaction lengths.
    const NO_STUN: u32 = 0;
    /// A reaction of power level 2 from the front.
    const PLAIN_REACTION: Reaction = Reaction {
        power_level: 2,
        side: HitSide::Front,
        blocked: false,
    };

    fn at(x: f32) -> Position {
        Position {
            x,
            y: 846.0,
            z: 90.0,
        }
    }

    fn pose(x: f32, fighting: bool) -> MobPose {
        MobPose {
            position: at(x),
            fighting,
            dead: false,
            target: None,
            phase_two: false,
            tree: None,
        }
    }

    fn scope_entry(step: &MobStep) -> Option<ScopeEntry> {
        match step.scope {
            Some(StepScope::Changed(animation)) => Some(animation.entry),
            _ => None,
        }
    }

    fn animation_of(step: &MobStep) -> Option<MobAnimation> {
        match step.scope {
            Some(StepScope::Changed(animation)) => Some(animation),
            _ => None,
        }
    }

    #[test]
    fn a_mob_shows_the_entry_it_plays_and_how_long() {
        const FRAGMENT: u16 = 7;
        const AT_MS: u64 = 5_000;
        const LATER_MS: u64 = 2_000;
        let mut track = MobTrack::default();
        assert_eq!(track.shown_entry(AT_MS), None, "no state yet");
        track.plays(FRAGMENT, AT_MS);
        assert_eq!(
            track.shown_entry(AT_MS + LATER_MS),
            Some((FRAGMENT, 0, [0; FRAG_TAGS_LEN], 2.0))
        );
    }

    /// The installed creature animation table.
    fn table() -> CreatureAnimations {
        CreatureAnimations::load(&nw_content::layout::repo_layout()).expect("creature animations")
    }

    fn creature(retail: &RetailCreature) -> Animations {
        let table = table();
        let row = table.get(&retail.asset).expect("a row");
        Animations::of(&retail.asset, row).expect("animations")
    }

    /// The fragment of [`PLAIN_REACTION`] of `animations`.
    fn plain_reaction(animations: &Animations) -> u16 {
        animations
            .entry(Fragment::React(PLAIN_REACTION))
            .expect("a reaction")
            .fragment
    }

    fn sailor() -> Animations {
        creature(&FTUE_SAILOR)
    }

    /// The last scope tick of each option of the fall that a sailor plays after no hit.
    fn sailor_fall_ticks() -> Vec<Option<u32>> {
        const FALL: &str = "r_Death_F";
        let table = table();
        let row = table.get(&FTUE_SAILOR.asset).expect("a row");
        row.option_ticks(FALL).to_vec()
    }

    /// The last scope tick of a death at `died_at_ms`, whose time picks the option of the fall.
    fn last_tick(options: &[Option<u32>], died_at_ms: u64) -> u32 {
        let [tail, ..] = died_at_ms.to_le_bytes();
        option_of(options, tail).expect("an option")
    }

    fn legionnaire() -> Animations {
        creature(&FTUE_LEGIONNAIRE)
    }

    fn thorpe() -> Animations {
        creature(&FTUE_THORPE)
    }

    /// A creature whose files have no reactions.
    fn without_reactions() -> Animations {
        const ASSET: [u8; ASSET_ID_LEN] = [7; ASSET_ID_LEN];
        let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect();
        let row = nw_content::creature_animations::CreatureRow {
            asset: "07".repeat(ASSET_ID_LEN),
            slice: "slices/characters/test.dynamicslice".to_owned(),
            fragments: names(&[
                "Spawn",
                "Idle",
                "Combat_Idle",
                "Move",
                "Attack_Bite",
                "r_Death",
            ]),
            scopes: names(&["FullBody"]),
            actions: names(&[
                "Spawn",
                "Idle_No_Task",
                "Combat_Idle",
                "Move",
                "Attack_Bite",
                "Death",
            ]),
            tags: std::collections::BTreeMap::new(),
            default_tags: Vec::new(),
            fragment_ticks: std::collections::BTreeMap::new(),
            reaction_paces: std::collections::BTreeMap::new(),
            grit_windows: std::collections::BTreeMap::new(),
            reactions: None,
            falls: Vec::new(),
            passes_players: false,
            collider_radius_mm: None,
            collider_offset_mm: None,
            collider_line_mm: None,
            collider_heights_mm: None,
            named_bodies: Vec::new(),
            repulsors: Vec::new(),
            hit_volumes: Vec::new(),
            skin_gatherable: None,
            spawned_vitals: Vec::new(),
            weapon_animation_database: None,
        };
        let table = CreatureAnimations::of_rows(vec![row]).expect("table");
        Animations::of(&ASSET, table.get(&ASSET).expect("row")).expect("animations")
    }

    /// The tag state that starts with `bytes`.
    fn tags(bytes: &[u8]) -> [u8; FRAG_TAGS_LEN] {
        let mut tags = [0; FRAG_TAGS_LEN];
        tags[..bytes.len()].copy_from_slice(bytes);
        tags
    }

    /// Retail: a hit from behind plays the `_B` reaction, from the left `_L`, from the right `_R`
    /// (160 open world ledgers); a mob that never turned reels to the front.
    #[test]
    fn a_hit_plays_the_reaction_of_its_side() {
        const FACING_NORTH: f32 = 0.0;
        let mob = at(0.0);
        let from = |dx: f32, dy: f32| Position {
            x: mob.x + dx,
            y: mob.y + dy,
            z: mob.z,
        };
        let yaw = Some(FACING_NORTH);
        assert_eq!(HitSide::of(mob, yaw, from(0.0, 2.0)), HitSide::Front);
        assert_eq!(HitSide::of(mob, yaw, from(0.0, -2.0)), HitSide::Back);
        assert_eq!(HitSide::of(mob, yaw, from(-2.0, 0.0)), HitSide::Left);
        assert_eq!(HitSide::of(mob, yaw, from(2.0, 0.0)), HitSide::Right);
        assert_eq!(HitSide::of(mob, None, from(0.0, -2.0)), HitSide::Front);
        let table = table();
        let row = table.get(&FTUE_SAILOR.asset).expect("a row");
        let sailor = sailor();
        let back = sailor
            .entry(Fragment::React(Reaction {
                side: HitSide::Back,
                ..PLAIN_REACTION
            }))
            .expect("back");
        assert_eq!(Some(back.fragment), row.fragment("r_R2_B"));
        let front = sailor
            .entry(Fragment::React(PLAIN_REACTION))
            .expect("front");
        assert_eq!(Some(front.fragment), row.fragment("r_R2_F"));
        assert_eq!(back.action, front.action, "one reaction action");
    }

    #[test]
    fn the_files_give_the_retail_tutorial_entries_and_tags() {
        // the power levels that play `r_R1`, `r_R2` and `r_R3`
        const WEAK_LEVEL: usize = 1;
        const LIGHT_LEVEL: usize = 2;
        const HEAVY_LEVEL: usize = 3;
        let fronts = |creature: &Animations, levels: [usize; 2]| {
            let reels = creature.reactions?;
            let [first, second] = levels.map(|level| reels.plain[level].map(|own| own.front));
            Some((first?, second?))
        };
        // The retail values (mob-animation note, sections 3.4 and 4; creature-animation note,
        // sections 1 to 5).
        let sailor = sailor();
        assert_eq!(sailor.spawn, entry(185, 36, 0xc7));
        assert_eq!(sailor.idle, entry(1, 10, 0xac));
        assert_eq!(sailor.combat_idle, entry(30, 12, 0x85));
        assert_eq!(sailor.chase, entry(182, 26, 0xeb));
        assert_eq!(sailor.attack, entry(109, 71, 0x85));
        assert_eq!(sailor.death, entry(99, 46, 0xa5));
        assert_eq!(
            fronts(&sailor, [LIGHT_LEVEL, WEAK_LEVEL]),
            Some((entry(16, 39, 0x6a), entry(12, 39, 0xab)))
        );
        assert_eq!(sailor.alert, Some(entry(2, 2, 0x85)));
        assert_eq!(sailor.look_pose, Some((4, entry(37, 4, 0x7b))));
        assert_eq!(
            sailor.calm_tags,
            tags(&[0x04, 0x03, 0x28, 0x08, 0x8b, 0x80, 0x08])
        );
        assert_eq!(
            sailor.alert_tags,
            tags(&[0x04, 0x03, 0x28, 0x08, 0x8b, 0x82, 0x08])
        );
        for legion in [legionnaire(), creature(&FTUE_SIGNIFIER)] {
            assert_eq!(legion.spawn, entry(143, 51, 0x7d));
            assert_eq!(legion.idle, entry(33, 41, 0x33));
            assert_eq!(legion.combat_idle, entry(12, 43, 0x05));
            assert_eq!(legion.chase, entry(47, 13, 0x27));
            assert_eq!(legion.attack, entry(39, 2, 0x3e));
            assert_eq!(legion.death, entry(151, 50, 0x40));
            assert_eq!(
                fronts(&legion, [LIGHT_LEVEL, HEAVY_LEVEL]),
                Some((entry(110, 32, 0x96), entry(114, 32, 0x0d)))
            );
            assert_eq!(legion.alert, Some(entry(7, 12, 0x53)));
            assert_eq!(legion.look_pose, Some((4, entry(45, 25, 0xe9))));
            assert_eq!(legion.calm_tags, tags(&[0x05, 0x02, 0x00, 0x00, 0x02]));
            assert_eq!(legion.alert_tags, tags(&[0x85, 0x02, 0x00, 0x00, 0x02]));
        }
        let swarmer = creature(&FTUE_SWARMER);
        assert_eq!(swarmer.spawn, entry(86, 74, 0xa5));
        assert_eq!(swarmer.idle, entry(1, 66, 0x33));
        assert_eq!(swarmer.chase, entry(79, 72, 0x41));
        assert_eq!(swarmer.attack, entry(44, 39, 0xe5));
        assert_eq!(swarmer.death, entry(171, 56, 0x72));
        assert_eq!(swarmer.alert, Some(entry(21, 1, 0x0f)));
        assert_eq!(swarmer.look_pose, Some((3, entry(65, 51, 0xda))));
        assert_eq!(swarmer.calm_tags, tags(&[0x10, 0x40, 0x40, 0x01]));
        assert_eq!(swarmer.alert_tags, tags(&[0x50, 0x40, 0x40, 0x01]));
        let risen = creature(&FTUE_RISEN);
        assert_eq!(risen.spawn, entry(57, 17, 0x08));
        assert_eq!(risen.idle, entry(25, 27, 0x43));
        assert_eq!(risen.combat_idle, entry(18, 32, 0xec));
        assert_eq!(risen.chase, entry(46, 35, 0xd4));
        assert_eq!(risen.attack, entry(67, 11, 0x78));
        assert_eq!(risen.death, entry(4, 22, 0x8f));
        assert_eq!(
            fronts(&risen, [LIGHT_LEVEL, HEAVY_LEVEL]),
            Some((entry(13, 20, 0xc9), entry(42, 20, 0x5b)))
        );
        assert_eq!(risen.alert, Some(entry(37, 2, 0xa4)));
        assert_eq!(risen.look_pose, Some((2, entry(8, 16, 0xde))));
        assert_eq!(risen.calm_tags, tags(&[0x0b, 0x31]));
        assert_eq!(risen.alert_tags, tags(&[0x0b, 0xb1]));
        let thorpe = thorpe();
        assert_eq!(thorpe.spawn, entry(23, 68, 0xb0));
        assert_eq!(thorpe.idle, entry(65, 62, 0x2b));
        assert_eq!(thorpe.combat_idle, entry(65, 62, 0x2b));
        assert_eq!(thorpe.chase, entry(19, 61, 0xa1));
        assert_eq!(thorpe.attack, entry(58, 28, 0xa5));
        assert_eq!(thorpe.death, entry(5, 63, 0x14));
        assert_eq!(
            fronts(&thorpe, [LIGHT_LEVEL, HEAVY_LEVEL]),
            Some((entry(27, 45, 0x47), entry(31, 45, 0x43)))
        );
        assert_eq!((thorpe.alert, thorpe.look_pose), (None, None));
        assert_eq!(thorpe.calm_tags, tags(&[0x08, 0x01, 0x0b]));
        assert_eq!(thorpe.alert_tags, tags(&[0x08, 0x81, 0x0b]));
        assert_eq!(thorpe.phase_two_tags, Some(tags(&[0x08, 0x81, 0x13])));
        assert!(thorpe.alert_after_hurt);
        let lengths_ms = thorpe.reactions.map(|reels| {
            [LIGHT_LEVEL, HEAVY_LEVEL].map(|level| reels.plain[level].map(|own| own.lengths_ms[0]))
        });
        assert_eq!(
            lengths_ms,
            Some([Some(THORPE_REACTION_MS.0), Some(THORPE_REACTION_MS.1)])
        );
        assert_eq!(sailor.phase_two_tags, None, "no phase tags");
    }

    #[test]
    fn each_death_lasts_the_option_its_tail_picks_as_retail_showed() {
        // The last tick of the retail dead states: each creature's death fragment option
        // (tail modulo the options) in whole ticks.
        assert_eq!(
            sailor().death_ticks,
            Some(SAILOR_DEATH_TICKS),
            "0xa5 % 5 options"
        );
        assert_eq!(legionnaire().death_ticks, Some(LEGION_DEATH_TICKS));
        assert_eq!(
            creature(&FTUE_RISEN).death_ticks,
            Some(RISEN_DEATH_TICKS),
            "0x8f % 2 options: the second"
        );
        assert_eq!(thorpe().death_ticks, Some(THORPE_DEATH_TICKS));
        // Not seen in the captures: its files' `r_Death_R4_F` for `Crawler`, 2.667 s.
        assert_eq!(creature(&FTUE_SWARMER).death_ticks, Some(80));
    }

    #[test]
    fn a_dead_mob_of_unknown_death_length_keeps_its_ticks() {
        let plain = without_reactions();
        assert_eq!(plain.death_ticks, None, "the row has no lengths");
        let mut track = MobTrack::default();
        let dead = MobPose {
            dead: true,
            ..pose(1.0, true)
        };
        track.advance(START, &pose(1.0, true), Some(&plain));
        track.advance(START + SPAWN_MS, &dead, Some(&plain));
        let long_after = START + SPAWN_MS + 60 * DEAD_STATE_MS;
        let step = track
            .advance(long_after, &dead, Some(&plain))
            .step
            .expect("due");
        assert!(matches!(step.scope, Some(StepScope::Ticks { .. })));
    }

    #[test]
    fn the_boar_walks_with_its_retail_entries_and_tags() {
        let boar = creature(&BOAR);
        // Retail card `07 0001 22 01 0000 1c`, idle `0c 01 17 0000 0a`, walk `0b 1b 1f 0000 29`,
        // death `a8 04 11 0000 e9`; tags calm `02 00..`, alerted `22 00..` (glide note).
        assert_eq!(boar.spawn, entry(34, 1, 0x1c));
        assert_eq!(boar.idle, entry(1, 23, 0x0a));
        assert_eq!(boar.walk, entry(27, 31, 0x29));
        assert_eq!(boar.death, entry(4, 17, 0xe9));
        assert_eq!(boar.death_ticks, Some(BOAR_DEATH_TICKS));
        assert_eq!(boar.calm_tags, tags(&[0x02]));
        assert_eq!(boar.alert_tags, tags(&[0x22]));
        // Not seen in the captures: from its files (Inferred).
        assert_eq!(boar.chase, entry(26, 32, DEFAULT_ENTRY_TAIL), "Move_Combat");
        assert_eq!(
            boar.attack, boar.combat_idle,
            "its tree picks its attacks; no name rule does"
        );
        let mut track = MobTrack::default();
        let card = track.advance(START, &pose(1.0, false), Some(&boar));
        assert!(
            card.fresh && card.animation.is_none(),
            "a fresh card shows no scope"
        );
        let first = track
            .advance(START + FIRST_STATE_DELAY_MS, &pose(1.0, false), Some(&boar))
            .step
            .expect("the first state");
        let spawn = animation_of(&first).expect("the spawn starts");
        assert_eq!((spawn.entry.fragment, spawn.entry.action), (34, 1));
        assert_eq!(spawn.tags, boar.calm_tags);
        let wanders = track
            .advance(START + SPAWN_MS, &pose(1.2, false), Some(&boar))
            .step
            .expect("moved");
        assert_eq!(
            scope_entry(&wanders).map(|walk| (walk.fragment, walk.action, walk.tail)),
            Some((27, 31, 0x29)),
            "a moving boar plays Move, not a glide"
        );
    }

    #[test]
    fn every_creature_with_a_spawn_and_an_idle_has_animations() {
        let table = table();
        let animations = animations_of(&table);
        // turrets, hazards and boss helpers of the game data have no spawn or no idle
        for (asset, creature) in table.iter() {
            let stands = [Role::Spawn, Role::Idle]
                .into_iter()
                .all(|role| role.by_rule(creature).is_some());
            assert!(
                !stands || animations.contains_key(asset),
                "{}",
                creature.slice
            );
        }
        for retail in &RETAIL_CREATURES {
            assert!(animations.contains_key(&retail.asset));
        }
    }

    #[test]
    fn thorpe_plays_his_moves_and_shows_his_fight_tags_after_a_reaction() {
        let thorpe = thorpe();
        const STAB: MoveFragment = MoveFragment {
            fragment: 58,
            action: 28,
            tail: 0xa5,
        };
        const STAB_MS: u64 = 1_434;
        let mut track = MobTrack::default();
        let fighting = pose(1.0, true);
        track.advance(START, &fighting, Some(&thorpe));
        let changed = |track: &mut MobTrack, now, pose: &MobPose| {
            let frame = track.advance(now, pose, Some(&thorpe));
            frame
                .step
                .as_ref()
                .and_then(animation_of)
                .expect("a new fragment")
        };
        track.play(STAB, STAB_MS);
        let mut now = START + SPAWN_MS;
        let stab = changed(&mut track, now, &fighting);
        assert_eq!(stab.entry.fragment, STAB.fragment);
        assert_eq!(stab.tags, thorpe.calm_tags, "no reaction yet");
        now += STAB_MS;
        track.hurt(light_hit(at(0.0)));
        let reaction = changed(&mut track, now, &fighting);
        assert_eq!(reaction.tags, thorpe.alert_tags);
        now += THORPE_REACTION_MS.0;
        let phase_two = MobPose {
            phase_two: true,
            ..fighting
        };
        let after = changed(&mut track, now, &phase_two);
        assert_eq!(Some(after.tags), thorpe.phase_two_tags);
    }

    /// The fight flag goes out at once when a fight starts and ends, and only then: the client
    /// draws a mob up to 350 ms late without it (retail sends `33`, then `13`).
    #[test]
    fn a_mob_says_at_once_that_it_fights_and_that_it_stops() {
        const DEATH_AFTER_TICKS: u64 = 3;
        let mut track = MobTrack::default();
        let calm = pose(1.0, false);
        let fighting = pose(1.0, true);
        let first = track.advance(START, &calm, None);
        assert_eq!(first.step, None);
        let mut now = START + FIRST_STATE_DELAY_MS;
        let first = track
            .advance(now, &calm, None)
            .step
            .expect("its first state");
        assert_eq!(first.fighting, Some(false));
        now += TICK_MS;
        let mut said = |pose: &MobPose| {
            let frame = track.advance(now, pose, None);
            now += TICK_MS;
            (frame.step.and_then(|step| step.fighting), frame.fighting)
        };
        assert_eq!(said(&fighting), (Some(true), true));
        for _ in 0..DEATH_AFTER_TICKS {
            assert_eq!(said(&fighting), (None, true), "a new viewer's card has it");
        }
        assert_eq!(said(&calm), (Some(false), false));
        assert_eq!(said(&fighting), (Some(true), true));
        let dead = MobPose { dead: true, ..calm };
        assert_eq!(said(&dead), (None, true), "a dead mob keeps it");
    }

    #[test]
    fn a_mob_alerts_once_then_fights_with_its_look_pose() {
        let legion = legionnaire();
        let mut track = MobTrack::default();
        // Idle first, facing north after a step north.
        track.advance(START, &pose(1.0, false), Some(&legion));
        let north = MobPose {
            position: Position {
                y: 847.0,
                ..at(1.0)
            },
            ..pose(1.0, false)
        };
        track.advance(START + SPAWN_MS, &north, Some(&legion));
        let seen = START + SPAWN_MS + MOVE_HOLD_MS;
        let fighting = MobPose {
            fighting: true,
            target: Some(Position {
                x: -10.0,
                ..north.position
            }),
            ..north
        };
        let alert = track.advance(seen, &fighting, Some(&legion));
        assert!(alert.alert_started, "the sim holds it for the alert");
        let step = alert.step.expect("a new fragment");
        let animation = animation_of(&step).expect("changed");
        assert_eq!(animation.entry.fragment, 7, "Alert_Turn");
        let layer = animation.look_pose.expect("the look pose starts with it");
        assert_eq!(layer.entry.start_id, step.stamp.id);
        assert_eq!((layer.scope_bit, layer.entry.fragment), (4, 45));
        assert!(
            animation.facing_gap.is_some_and(|gap| gap > 0.0),
            "it turns west"
        );
        let later = track.advance(seen + TICK_MS, &fighting, Some(&legion));
        assert!(!later.alert_started, "once only");
        let after = track
            .advance(seen + ALERT_MS, &fighting, Some(&legion))
            .step
            .expect("the combat idle");
        let animation = animation_of(&after).expect("changed");
        assert_eq!(animation.entry.fragment, legion.combat_idle.fragment);
        assert_eq!(
            animation.look_pose.map(|layer| layer.entry.start_id),
            Some(step.stamp.id),
            "the look pose goes on"
        );
        assert_eq!(
            animation.facing_gap,
            Some(0.0),
            "retail: 0 at the next fragment"
        );
        let ticking = track
            .advance(seen + ALERT_MS + IDLE_STATE_MS, &fighting, Some(&legion))
            .step
            .expect("a period");
        let Some(StepScope::Ticks {
            look_pose_seconds: Some(seconds),
            ..
        }) = ticking.scope
        else {
            panic!("the look pose time goes with each state: {ticking:?}");
        };
        assert!(seconds > LOOK_POSE_START_S + 1.0);
    }

    #[test]
    fn the_look_pose_does_not_start_at_the_spawn_and_ends_with_the_fight() {
        const ALERT: TreeEntry = TreeEntry {
            fragment: 2,
            action: 2,
            serial: 1,
        };
        const SLEEP: TreeEntry = TreeEntry {
            fragment: 48,
            action: 58,
            serial: 2,
        };
        let legion = legionnaire();
        let plain = tags(&[]);
        let mut track = MobTrack::default();
        // A mob of a tree that has a target in its first tick: its spawn fragment is alone.
        let fighting = tree_pose(Some(ALERT), plain, None);
        track.advance(START, &fighting, Some(&legion));
        let spawn = track
            .advance(START + FIRST_STATE_DELAY_MS, &fighting, Some(&legion))
            .step
            .expect("the first state");
        let animation = animation_of(&spawn).expect("changed");
        assert_eq!(animation.entry.fragment, legion.spawn.fragment);
        assert_eq!(animation.look_pose, None);
        let alert = track
            .advance(START + SPAWN_MS, &fighting, Some(&legion))
            .step
            .expect("the alert");
        assert!(animation_of(&alert).expect("changed").look_pose.is_some());
        // It lost its target and plays its place task: that state, and so the card of a new
        // viewer, has no look pose.
        let at_task = MobPose {
            fighting: false,
            ..tree_pose(Some(SLEEP), plain, None)
        };
        let reset = track
            .advance(START + SPAWN_MS + ALERT_MS, &at_task, Some(&legion))
            .step
            .expect("the place task");
        assert_eq!(animation_of(&reset).expect("changed").look_pose, None);
    }

    #[test]
    fn thorpe_has_no_alert_and_no_look_pose() {
        let thorpe = thorpe();
        let mut track = MobTrack::default();
        let frame = track.advance(START, &pose(1.0, true), Some(&thorpe));
        assert!(!frame.alert_started);
        assert_eq!(
            frame.animation.and_then(|animation| animation.look_pose),
            None
        );
    }

    #[test]
    fn the_card_is_fresh_and_the_first_state_starts_the_spawn_at_its_own_anchor() {
        let sailor = sailor();
        let mut track = MobTrack::default();
        let card = track.advance(START, &pose(1.0, false), Some(&sailor));
        assert!(
            card.fresh,
            "retail: the card of a fresh spawn carries no state"
        );
        assert_eq!(card.stamp.id, CARD_STATE_ID);
        assert_eq!((card.step, card.animation), (None, None));
        let early = track.advance(START + TICK_MS, &pose(1.0, false), Some(&sailor));
        assert_eq!(
            early.step, None,
            "standing still, it waits for its first state"
        );
        let at = START + FIRST_STATE_DELAY_MS;
        let frame = track.advance(at, &pose(1.0, false), Some(&sailor));
        assert!(!frame.fresh && frame.drawing);
        let step = frame.step.expect("the first state");
        assert_eq!(
            step.stamp,
            AlcStamp {
                id: FIRST_STATE_ID,
                anchor_us: at * US_PER_MS,
                offset_ms: 0
            }
        );
        assert!(step.anchored, "the card had no clock");
        let animation = animation_of(&step).expect("the spawn starts");
        assert_eq!(animation.entry.fragment, sailor.spawn.fragment);
        assert_eq!(animation.entry.start_id, FIRST_STATE_ID);
        assert_eq!(animation.tags, sailor.calm_tags);
        // The draw goes with three states, one per tick as retail's 16 ms apart, then the idle
        // period holds.
        let frames: Vec<(bool, bool)> = (1..=DRAW_STATES + 1)
            .map(|tick| {
                let now = at + u64::from(tick) * TICK_MS;
                let frame = track.advance(now, &pose(1.0, false), Some(&sailor));
                (frame.step.is_some(), frame.drawing)
            })
            .collect();
        assert_eq!(
            frames,
            [(true, true), (true, true), (false, false), (false, false)]
        );
        let later = at + IDLE_STATE_MS + 3 * TICK_MS;
        let idle = track.advance(later, &pose(1.0, false), Some(&sailor));
        assert!(
            idle.step.is_some() && !idle.drawing,
            "then the idle period, no draw"
        );
    }

    #[test]
    fn a_fighting_mob_that_stands_sends_a_state_on_each_second_tick() {
        const STEADY_TICKS: u64 = 60;
        const CHECKED_TICKS: u64 = 20;
        let mut track = MobTrack::default();
        let fighting = pose(1.0, true);
        track.advance(START, &fighting, None);
        let sent: Vec<u64> = (1..=STEADY_TICKS)
            .filter(|tick| {
                let now = START + tick * TICK_MS;
                track.advance(now, &fighting, None).step.is_some()
            })
            .collect();
        let steady: Vec<u64> = sent
            .iter()
            .copied()
            .filter(|tick| *tick > STEADY_TICKS - CHECKED_TICKS)
            .collect();
        assert!(
            steady.windows(2).all(|pair| pair[1] - pair[0] == 2),
            "one state per two ticks: {steady:?}"
        );
        assert_eq!(steady.len() as u64, CHECKED_TICKS / 2);
    }

    #[test]
    fn an_idle_mob_sends_a_state_per_period_and_then_its_idle_fragment() {
        let sailor = sailor();
        let mut track = MobTrack::default();
        let idle = pose(1.0, false);
        track.advance(START, &idle, Some(&sailor));
        let mut steps = Vec::new();
        for tick in 1..=60 {
            let now = START + tick * TICK_MS;
            if let Some(step) = track.advance(now, &idle, Some(&sailor)).step {
                steps.push((now, step));
            }
        }
        let ids: Vec<u16> = steps.iter().map(|(_, step)| step.stamp.id).collect();
        assert_eq!(
            ids,
            (FIRST_STATE_ID..FIRST_STATE_ID + ids.len() as u16).collect::<Vec<_>>(),
            "+1 per state"
        );
        assert!(
            steps
                .windows(2)
                .all(|pair| pair[1].0 - pair[0].0 <= IDLE_STATE_MS + TICK_MS)
        );
        let (anchor, first) = &steps[0];
        assert!(first.anchored, "the first state brings the clock");
        for (now, step) in &steps[1..] {
            assert_eq!(u64::from(step.stamp.offset_ms), now - anchor);
            assert!(!step.anchored);
            assert_eq!(step.position, None);
        }
        assert_eq!(
            scope_entry(first).map(|entry| entry.fragment),
            Some(sailor.spawn.fragment),
            "the first state starts the spawn"
        );
        let idle_at = steps[1..]
            .iter()
            .find(|(_, step)| scope_entry(step).is_some())
            .expect("the idle fragment starts");
        assert!(idle_at.0 - START >= SPAWN_MS);
        let entry = scope_entry(&idle_at.1).expect("entry");
        assert_eq!(entry.fragment, sailor.idle.fragment);
        assert_eq!(entry.start_id, idle_at.1.stamp.id);
    }

    #[test]
    fn a_moving_mob_sends_every_tick_with_its_position_and_walk() {
        let sailor = sailor();
        let mut track = MobTrack::default();
        // Its alert plays first, while it stands.
        track.advance(START, &pose(1.0, true), Some(&sailor));
        let start = START + ALERT_MS;
        track.advance(start, &pose(1.0, true), Some(&sailor));
        let first = track
            .advance(start + TICK_MS, &pose(1.2, true), Some(&sailor))
            .step
            .expect("moved");
        assert_eq!(
            scope_entry(&first).map(|entry| entry.fragment),
            Some(sailor.chase.fragment)
        );
        let second = track
            .advance(start + 2 * TICK_MS, &pose(1.4, true), Some(&sailor))
            .step
            .expect("moved");
        assert_eq!(second.stamp.id, first.stamp.id + 1);
        assert!(matches!(
            second.scope,
            Some(StepScope::Ticks { ticks: 0 | 1, .. })
        ));
        assert!(
            matches!(second.position, Some(StepPlace::Offset(_))),
            "a short walk is an offset from the spawn's pos10: {:?}",
            second.position
        );
    }

    #[test]
    fn a_walking_mob_sends_offsets_and_a_new_anchor_only_out_of_reach() {
        /// Half a metre per state: retail's 2.1 m reach holds four of them.
        const STEP_M: f32 = 0.5;
        const STATES: u64 = 10;
        let mut track = MobTrack::default();
        track.advance(START, &pose(0.0, true), None);
        let places: Vec<StepPlace> = (1..=STATES)
            .filter_map(|n| {
                #[allow(clippy::cast_precision_loss, reason = "a few states")]
                let x = n as f32 * STEP_M;
                track
                    .advance(START + n * TICK_MS, &pose(x, true), None)
                    .step?
                    .position
            })
            .collect();
        let anchors = places
            .iter()
            .filter(|place| matches!(place, StepPlace::Anchor(_)))
            .count();
        assert_eq!(places.len(), 10);
        assert_eq!(
            anchors, 2,
            "a new pos10 each time the mob is 2.1 m past the last: {places:?}"
        );
    }

    #[test]
    fn a_mob_faces_where_it_walks_then_turns_to_its_target_step_by_step() {
        let sailor = sailor();
        let mut track = MobTrack::default();
        track.advance(START, &pose(1.0, true), Some(&sailor));
        let east = track
            .advance(START + TICK_MS, &pose(1.2, true), Some(&sailor))
            .step
            .expect("moved");
        assert_eq!(east.facing, Some(-FRAC_PI_2), "walking east");
        let north = Position {
            x: 1.2,
            y: 900.0,
            z: 90.0,
        };
        let mut facing = -FRAC_PI_2;
        let mut now = START + TICK_MS;
        for _ in 0..20 {
            now += TICK_MS;
            let standing = MobPose {
                target: Some(north),
                ..pose(1.2, true)
            };
            let frame = track.advance(now, &standing, Some(&sailor));
            if let Some(next) = frame.step.and_then(|step| step.facing) {
                assert!((next - facing).abs() <= TURN_PER_STATE_RAD + f32::EPSILON);
                facing = next;
            }
        }
        assert!(facing.abs() < TURN_EPSILON_RAD, "it faces north: {facing}");
        let frame = track.advance(now + TICK_MS, &pose(1.2, true), None);
        assert_eq!(frame.facing, Some(facing), "the card faces the same way");
    }

    #[test]
    fn a_reaction_is_kept_for_the_swings_that_started_before_it() {
        let sailor = sailor();
        let mut track = MobTrack::default();
        let fighting = pose(1.0, true);
        track.advance(START, &fighting, Some(&sailor));
        let swing_started = START + SPAWN_MS;
        assert!(!track.reeled_since(swing_started));
        track.hurt(light_hit(at(0.0)));
        let reeled = swing_started + TICK_MS;
        track.advance(reeled, &fighting, Some(&sailor));
        assert!(track.reeled_since(swing_started));
        assert!(
            !track.reeled_since(reeled + 1),
            "a later swing is not dropped"
        );
    }

    /// Retail: a sword's light hit (power level 1) plays `r_R1`, a hatchet's (2) `r_R2`, a bow's
    /// (3) `r_R3` and a warhammer's knockdown (4) `r_R4` (1,023 ledgers).
    #[test]
    fn the_power_level_picks_the_reaction() {
        let sailor = sailor();
        let table = table();
        let row = table.get(&FTUE_SAILOR.asset).expect("a row");
        let fighting = pose(1.0, true);
        for (power_level, name) in [(1, "r_R1_F"), (2, "r_R2_F"), (3, "r_R3_F"), (4, "r_R4_F")] {
            let mut track = MobTrack::default();
            track.advance(START, &fighting, Some(&sailor));
            track.hurt(MobHit {
                power_level,
                ..light_hit(at(0.0))
            });
            let frame = track.advance(START + SPAWN_MS, &fighting, Some(&sailor));
            let entry = frame.step.as_ref().and_then(scope_entry).expect(name);
            assert_eq!(Some(entry.fragment), row.fragment(name));
        }
        // a creature without reactions does not reel
        let plain = without_reactions();
        let mut track = MobTrack::default();
        track.advance(START, &fighting, Some(&plain));
        track.hurt(light_hit(at(0.0)));
        track.advance(START + SPAWN_MS, &fighting, Some(&plain));
        assert_eq!(track.take_reaction(), None);
    }

    /// `m_exitReactionDelaySeconds` of most creature slices.
    const CHAIN_MS: u64 = 2_000;

    /// The reactions that a chain of `hits` hits like `hit`, `gap_ms` apart, starts on a sailor
    /// whose chain ends after [`CHAIN_MS`], as true (it reeled) or false, per hit.
    fn reels(hit: MobHit, hits: usize, gap_ms: u64) -> Vec<bool> {
        let mut sailor = sailor();
        sailor.reactions.as_mut().expect("reactions").chain_ms = CHAIN_MS;
        let mut track = MobTrack::default();
        let fighting = pose(1.0, true);
        track.advance(START, &fighting, Some(&sailor));
        let mut now = START + SPAWN_MS;
        (0..hits)
            .map(|_| {
                track.hurt(hit);
                track.advance(now, &fighting, Some(&sailor));
                now += gap_ms;
                track.take_reaction().is_some()
            })
            .collect()
    }

    /// `StunBreakoutIncrement_AI` and the counts of `boar_reaction.actionlist` (3, a mini boss 1).
    /// Retail (chains of one weapon on solo mobs): a hatchet (0.75) reels a fourth time in 74 of
    /// 74 chains and a fifth in 3 of 42, a great sword's heavy attack (1.0) a fourth in 6 of 72,
    /// a great axe (1.5) a third in 0 of 6.
    #[test]
    fn the_weapon_sets_how_many_hits_of_a_chain_make_a_mob_reel() {
        const HITS: usize = 6;
        const GAP_MS: u64 = 500;
        let hit = |creature_type: &str, kind| MobHit {
            class: CreatureClass::of(Some(creature_type)),
            kind,
            ..light_hit(at(0.0))
        };
        let first = |reeling: usize| (0..HITS).map(|hit| hit < reeling).collect::<Vec<_>>();
        let solo = hit("Solo-", HitKind::Light);
        for (weapon, breakout, reeling) in
            [("hatchet", 0.75, 4), ("sword", 1.0, 3), ("axe", 1.5, 2)]
        {
            let hit = MobHit { breakout, ..solo };
            assert_eq!(reels(hit, HITS, GAP_MS), first(reeling), "{weapon}");
        }
        let elite = hit("Elite+", HitKind::Ability);
        assert_eq!(reels(elite, HITS, GAP_MS), first(1));
        let light = hit("Elite+", HitKind::Light);
        assert_eq!(reels(light, HITS, GAP_MS), first(0));
        let rested = reels(solo, HITS, CHAIN_MS + 2 * CREATURE_REACTION_MS.1);
        assert_eq!(rested, vec![true; HITS], "each hit starts a new chain");
    }

    /// `npc_broken_anims.adb`: `Attack_1H_Ground_Pound` has its `ActivateGrit` clip from 0 to
    /// 1.7 s. Retail: 49 of 1,758 hits in such a clip started a reaction.
    #[test]
    fn the_grit_of_the_playing_clip_keeps_a_mob_steady() {
        const GRIT_MS: [u32; 2] = [0, 1_700];
        let mut sailor = sailor();
        let swinging = sailor.combat_idle.fragment;
        sailor.grit_windows.insert(swinging, GRIT_MS);
        let fighting = pose(1.0, true);
        let mut track = MobTrack::default();
        track.advance(START, &fighting, Some(&sailor));
        let swung = START + SPAWN_MS;
        track.advance(swung, &fighting, Some(&sailor));
        let mut reels = |after_ms: u32, hit: MobHit| {
            track.hurt(hit);
            track.advance(swung + u64::from(after_ms), &fighting, Some(&sailor));
            track.take_reaction().is_some()
        };
        let hit = light_hit(at(0.0));
        assert!(!reels(GRIT_MS[1] - 1, hit), "in its grit");
        assert!(reels(GRIT_MS[1], hit), "its grit is over");
    }

    /// `boar_reaction.actionlist`: `ReactionMotion` 1.0, for a `PromotedElite` 0.15.
    #[test]
    fn a_promoted_elite_takes_its_own_share_of_the_push() {
        let mut boar = creature(&BOAR);
        let reactions = boar.reactions.as_mut().expect("reactions");
        reactions.push_permille = [1_000; REACTION_LEVELS];
        reactions.elite_push_permille = [150; REACTION_LEVELS];
        let hit = light_hit(at(0.0));
        assert!((reactions.push_share(&hit) - 1.0).abs() < f32::EPSILON);
        let promoted = MobHit {
            promoted_elite: true,
            ..hit
        };
        assert!((reactions.push_share(&promoted) - 0.15).abs() < f32::EPSILON);
    }

    /// Retail: 194 of 206 hits below level 4 on a mob in its `r_R4` started no reaction.
    #[test]
    fn a_mob_on_the_ground_does_not_reel_again() {
        const LATER_MS: u64 = 1_000;
        let sailor = sailor();
        let fighting = pose(1.0, true);
        let mut track = MobTrack::default();
        track.advance(START, &fighting, Some(&sailor));
        let down = START + SPAWN_MS;
        track.hurt(MobHit {
            power_level: KNOCKDOWN_LEVEL,
            ..light_hit(at(0.0))
        });
        track.advance(down, &fighting, Some(&sailor));
        let (length_ms, power_level) = track.take_reaction().expect("it falls");
        assert!(length_ms > LATER_MS, "{length_ms}");
        assert_eq!(power_level, KNOCKDOWN_LEVEL, "its tree learns of the power");
        track.hurt(light_hit(at(0.0)));
        track.advance(down + LATER_MS, &fighting, Some(&sailor));
        assert_eq!(track.take_reaction(), None);
    }

    #[test]
    fn a_reaction_gives_its_push_until_it_ends_or_the_mob_dies() {
        let mut boar = creature(&BOAR);
        boar.reactions.as_mut().expect("reactions").push_permille = [1_000; REACTION_LEVELS];
        let fighting = pose(1.0, true);
        let hit = MobHit {
            push_m: 0.5,
            push_decay: 0.8,
            ..light_hit(at(0.0))
        };
        let mut track = MobTrack::default();
        track.advance(START, &fighting, Some(&boar));
        let now = START + SPAWN_MS;
        track.hurt(hit);
        track.advance(now, &fighting, Some(&boar));
        let (from, metres) = track.push_step(now + TICK_MS).expect("a push");
        assert!(from == at(0.0) && metres > 0.0);
        let dead = MobPose {
            dead: true,
            ..fighting
        };
        track.advance(now + 2 * TICK_MS, &dead, Some(&boar));
        assert_eq!(track.push_step(now + 2 * TICK_MS), None);
    }

    #[test]
    fn a_swing_plays_the_attack_and_a_creature_without_fragments_sends_no_scope() {
        let sailor = sailor();
        let mut track = MobTrack::default();
        let fighting = pose(1.0, true);
        track.advance(START, &fighting, None);
        track.attacked();
        let step = track
            .advance(START + TICK_MS, &fighting, None)
            .step
            .expect("the attack starts");
        assert_eq!(step.scope, None);
        let mut sailor_track = MobTrack::default();
        sailor_track.advance(START, &fighting, Some(&sailor));
        sailor_track.attacked();
        let step = sailor_track
            .advance(START + TICK_MS, &fighting, Some(&sailor))
            .step
            .expect("the attack starts");
        let Some(StepScope::Changed(animation)) = step.scope else {
            panic!("a new fragment");
        };
        assert_eq!(animation.entry.fragment, sailor.attack.fragment);
        assert_eq!(animation.tags, sailor.alert_tags);
    }

    #[test]
    fn the_anchor_moves_on_after_a_minute_and_a_dead_mob_plays_out_its_death() {
        let sailor = sailor();
        let mut track = MobTrack::default();
        let idle = pose(1.0, false);
        track.advance(START, &idle, Some(&sailor));
        let later = START + ANCHOR_PERIOD_MS;
        let step = track
            .advance(later, &idle, Some(&sailor))
            .step
            .expect("due");
        assert!(step.anchored);
        assert_eq!(step.stamp.anchor_us, later * US_PER_MS);
        assert_eq!(step.stamp.offset_ms, 0);
        let dead = MobPose { dead: true, ..idle };
        let death = track
            .advance(later + TICK_MS, &dead, Some(&sailor))
            .step
            .expect("death");
        assert_eq!(
            scope_entry(&death).map(|entry| entry.fragment),
            Some(sailor.death.fragment)
        );
        let dying = track
            .advance(later + TICK_MS + DEAD_STATE_MS, &dead, Some(&sailor))
            .step
            .expect("due");
        assert!(
            matches!(dying.scope, Some(StepScope::Ticks { .. })),
            "the death fragment's ticks go on"
        );
        let death_ticks = last_tick(&sailor_fall_ticks(), later + TICK_MS);
        let death_ms = u64::from(death_ticks) * MS_PER_SECOND / TICKS_PER_SECOND;
        let mut scope_at = |now_ms: u64| {
            let step = track.advance(now_ms, &dead, Some(&sailor)).step;
            step.expect("due").scope
        };
        let ended = later + TICK_MS + death_ms + DEAD_STATE_MS;
        assert!(
            matches!(
                scope_at(ended),
                Some(StepScope::Ticks { ticks, .. }) if ticks == death_ticks
            ),
            "the last tick"
        );
        assert_eq!(scope_at(ended + DEAD_STATE_MS), None, "then only the clock");
        track = MobTrack::default();
        let again = track.advance(later, &idle, None);
        assert_eq!(
            (again.stamp.id, again.fresh),
            (CARD_STATE_ID, true),
            "a forgotten mob starts over"
        );
    }

    /// The last tick of a death goes out whatever the time of the states: retail's five known
    /// deaths all end on theirs (dead-mob note), and a corpse whose last tick stays out gets up and
    /// falls again (live 2026-12-23, wolves).
    #[test]
    fn a_dead_mob_s_last_death_tick_always_goes_out() {
        // 8.25 s and more: its longest fall is 7.1 s
        const FRAMES: u64 = 250;
        const FRAME_STEPS_MS: [u64; 3] = [33, 34, 50];
        let sailor = sailor();
        let options = sailor_fall_ticks();
        let dead = MobPose {
            dead: true,
            ..pose(1.0, false)
        };
        for frame_ms in FRAME_STEPS_MS {
            for died_ms in 0..DEAD_STATE_MS {
                let mut track = MobTrack::default();
                track.advance(START, &pose(1.0, false), Some(&sailor));
                let died_at_ms = START + SPAWN_MS + died_ms;
                let sent: Vec<u32> = (0..FRAMES)
                    .filter_map(|frame| {
                        let now_ms = died_at_ms + frame * frame_ms;
                        match track.advance(now_ms, &dead, Some(&sailor)).step?.scope? {
                            StepScope::Ticks { ticks, .. } => Some(ticks),
                            StepScope::Changed(_) => None,
                        }
                    })
                    .collect();
                let last = last_tick(&options, died_at_ms);
                assert_eq!(sent.last(), Some(&last), "{frame_ms} ms");
                assert!(sent.is_sorted_by(|one, next| one < next), "once: {sent:?}");
            }
        }
    }

    /// A boar that runs its tree, playing `entry` with the tags `tags`.
    fn tree_pose(
        entry: Option<TreeEntry>,
        tags: [u8; FRAG_TAGS_LEN],
        facing: Option<f32>,
    ) -> MobPose {
        MobPose {
            tree: Some(TreePose {
                entry,
                tags,
                facing,
                stood_up: false,
                turn_rad: None,
                ends_reaction: false,
            }),
            ..pose(1.0, true)
        }
    }

    /// Retail: a mob stands in the facing of its spawner from its card on (28,362 of 28,362
    /// spawn cards), and does not turn to it.
    #[test]
    fn the_card_of_a_tree_mob_shows_the_facing_of_its_spawner() {
        const SPAWNER_RAD: f32 = 1.5;
        let legion = legionnaire();
        let mut track = MobTrack::default();
        let pose = tree_pose(None, legion.calm_tags, Some(SPAWNER_RAD));
        let card = track.advance(START, &pose, Some(&legion));
        assert!(card.fresh && card.step.is_none());
        assert_eq!(card.facing, Some(SPAWNER_RAD));
        let first = track.advance(START + FIRST_STATE_DELAY_MS, &pose, Some(&legion));
        assert_eq!(first.step.expect("the first state").facing, None);
    }

    /// Retail: `35=` holds the angle at the start of a turn, and 0 at the next fragment.
    #[test]
    fn a_turn_of_a_tree_says_how_far_it_goes() {
        const HALF_TURN_RAD: f32 = 2.8;
        let legion = legionnaire();
        let mut track = MobTrack::default();
        let play = |serial, turn_rad| {
            let entry = TreeEntry {
                fragment: 23,
                action: 9,
                serial,
            };
            let mut pose = tree_pose(Some(entry), legion.calm_tags, Some(0.0));
            pose.tree = pose.tree.map(|tree| TreePose {
                turn_rad,
                stood_up: true,
                ..tree
            });
            pose
        };
        let gaps: Vec<Option<f32>> = [Some(HALF_TURN_RAD), None, None]
            .into_iter()
            .zip(1u32..)
            .map(|(turn_rad, serial)| {
                let now_ms = START + SPAWN_MS * u64::from(serial);
                let step = track
                    .advance(now_ms, &play(serial, turn_rad), Some(&legion))
                    .step
                    .expect("a new fragment");
                animation_of(&step).expect("changed").facing_gap
            })
            .collect();
        assert_eq!(gaps, [Some(HALF_TURN_RAD), Some(0.0), None]);
    }

    /// Retail's called beetle charges 0.6 s after it came (four calls in three ledgers), while our
    /// spawn fragment still played.
    #[test]
    fn a_summoned_mob_that_stood_up_shows_its_action() {
        const STANDS_UP_MS: u64 = 600;
        const CHARGE: TreeEntry = TreeEntry {
            fragment: 23,
            action: 9,
            serial: 1,
        };
        for (stood_up, shown) in [(false, Fragment::Spawn), (true, Fragment::Tree(CHARGE))] {
            let mut pose = tree_pose(Some(CHARGE), [0; FRAG_TAGS_LEN], None);
            pose.tree.as_mut().expect("a tree").stood_up = stood_up;
            let timeline = MobTimeline::new(START, pose.position, None);
            assert_eq!(timeline.fragment_at(&pose, START + STANDS_UP_MS), shown);
        }
    }

    #[test]
    fn a_tree_mob_shows_its_trees_action_tags_and_facing() {
        // The boar's `Attack_Gore` (fragment 23, action 9) and its alerted tags `22`.
        const GORE: TreeEntry = TreeEntry {
            fragment: 23,
            action: 9,
            serial: 1,
        };
        const FACING: f32 = 1.0;
        let boar = creature(&BOAR);
        let alerted = tags(&[0x22]);
        let mut track = MobTrack::default();
        let card = track.advance(START, &tree_pose(Some(GORE), alerted, None), Some(&boar));
        assert!(card.fresh);
        let first = track
            .advance(
                START + FIRST_STATE_DELAY_MS,
                &tree_pose(Some(GORE), alerted, None),
                Some(&boar),
            )
            .step
            .expect("the first state");
        assert_eq!(
            scope_entry(&first).map(|entry| (entry.fragment, entry.action)),
            Some((34, 1)),
            "it spawns first"
        );
        let after_spawn = START + SPAWN_MS;
        let frame = track.advance(
            after_spawn,
            &tree_pose(Some(GORE), alerted, Some(FACING)),
            Some(&boar),
        );
        let step = frame.step.expect("a new state");
        let entry = scope_entry(&step).expect("the gore starts");
        assert_eq!((entry.fragment, entry.action), (23, 9));
        assert_eq!(
            entry.tail, DEFAULT_ENTRY_TAIL,
            "retail sent no gore of the boar"
        );
        assert_eq!(
            animation_of(&step).map(|animation| animation.tags),
            Some(alerted)
        );
        assert_eq!(step.facing, Some(FACING), "the tree's facing");
        assert!(!frame.alert_started, "a tree plays its own alert");
        let again = track.advance(
            after_spawn + TICK_MS,
            &tree_pose(Some(TreeEntry { serial: 2, ..GORE }), alerted, Some(FACING)),
            Some(&boar),
        );
        let entry = again
            .step
            .as_ref()
            .and_then(scope_entry)
            .expect("a new start is a new entry");
        assert_eq!(entry.start_id, again.stamp.id);
        let idle = track.advance(
            after_spawn + 2 * TICK_MS,
            &tree_pose(None, alerted, Some(FACING)),
            Some(&boar),
        );
        let entry = idle.step.as_ref().and_then(scope_entry).expect("idle");
        assert_eq!(
            (entry.fragment, entry.tail),
            (boar.idle.fragment, boar.idle.tail)
        );
    }

    #[test]
    fn a_tree_mobs_reaction_and_death_come_from_the_timeline() {
        let risen = creature(&FTUE_RISEN);
        let calm = risen.calm_tags;
        let mut track = MobTrack::default();
        track.advance(START, &tree_pose(None, calm, None), Some(&risen));
        let now = START + SPAWN_MS;
        track.hurt(light_hit(at(0.0)));
        let frame = track.advance(now, &tree_pose(None, calm, None), Some(&risen));
        let entry = frame
            .step
            .as_ref()
            .and_then(scope_entry)
            .expect("a reaction");
        assert_eq!(entry.fragment, plain_reaction(&risen));
        assert_eq!(
            track.take_reaction().map(|(length_ms, _)| length_ms),
            Some(CREATURE_REACTION_MS.0),
            "its tree learns of the light reaction"
        );
        assert_eq!(track.take_reaction(), None, "once");
        let dead = MobPose {
            dead: true,
            ..tree_pose(None, calm, None)
        };
        let frame = track.advance(now + TICK_MS, &dead, Some(&risen));
        let entry = frame
            .step
            .as_ref()
            .and_then(scope_entry)
            .expect("its death");
        assert_eq!(entry.fragment, risen.death.fragment);
    }

    /// The boar's reaction from a hit of `stun` frames at [`SPAWN_MS`]: the length its tree
    /// learns and each scope entry its states sent, by ms after the hit.
    fn boar_reaction(stun: u32) -> (Option<u64>, Vec<(u64, ScopeEntry)>) {
        let boar = creature(&BOAR);
        let fighting = pose(1.0, true);
        let mut track = MobTrack::default();
        track.advance(START, &fighting, Some(&boar));
        let hit = START + SPAWN_MS;
        track.hurt(MobHit {
            hit_stun: stun,
            ..light_hit(at(0.0))
        });
        let mut entries = Vec::new();
        let mut length_ms = None;
        for after in 0..=CREATURE_REACTION_MS.1 {
            let frame = track.advance(hit + after, &fighting, Some(&boar));
            if let Some(entry) = frame.step.as_ref().and_then(scope_entry) {
                entries.push((after, entry));
            }
            length_ms = length_ms.or_else(|| track.take_reaction().map(|(length_ms, _)| length_ms));
        }
        (length_ms, entries)
    }

    /// Retail (the boar's `r_R2_F` in 7 ledgers, 127 speed switches): the reaction plays at its
    /// own speed until its `HitStun` clip (0.18714666 s), then the next state sends it again at
    /// the speed that ends it the attack's stun after its start.
    #[test]
    fn a_reaction_takes_the_speed_that_ends_it_with_the_stun() {
        // Stun frames and the retail speed of each.
        const RETAIL: [(u32, u16); 6] = [
            (15, 0x4022),
            (18, 0x3e43),
            (20, 0x3d64),
            (22, 0x3cbb),
            (25, 0x3c00),
            (28, 0x3aee),
        ];
        const SWITCH_MS: u64 = 187;
        let boar = creature(&BOAR);
        for (stun, speed) in RETAIL {
            let timing = boar.reaction_timing(PLAIN_REACTION, stun);
            let (switch_ms, switch_speed) = timing.switch.expect("a switch");
            assert_eq!(switch_ms, SWITCH_MS, "{stun} frames");
            assert_eq!(
                ScopeEntry {
                    start_id: 0,
                    fragment: 0,
                    action: 0,
                    speed: OWN_SPEED,
                    tail: 0,
                }
                .at_speed(switch_speed)
                .speed,
                speed,
                "{stun} frames"
            );
            let stun_ms = u64::from(stun) * MS_PER_SECOND / STUN_FRAMES_PER_SECOND;
            assert!(timing.length_ms.abs_diff(stun_ms) <= 1, "{stun} frames");
        }
    }

    /// The states of a reaction of the spear's third light attack (`HitStun_AI` 18): a new
    /// entry at its own speed, the same entry at 1.5654 at 187 ms, then its combat idle at the
    /// stun's end.
    #[test]
    fn a_reactions_states_send_its_speed_switch_and_its_end() {
        const SPEAR_STUN: u32 = 18;
        const STUN_MS: u64 = 600;
        let boar = creature(&BOAR);
        let reaction = plain_reaction(&boar);
        let (length_ms, entries) = boar_reaction(SPEAR_STUN);
        assert_eq!(length_ms, Some(STUN_MS), "its tree learns the stun");
        let sent: Vec<(u64, u16, u16)> = entries
            .iter()
            .map(|(after, entry)| (*after, entry.fragment, entry.speed))
            .collect();
        assert_eq!(
            sent,
            [
                (0, reaction, OWN_SPEED),
                (187, reaction, 0x3e43),
                (STUN_MS, boar.combat_idle.fragment, OWN_SPEED),
            ]
        );
        assert_eq!(
            entries[1].1.start_id, entries[0].1.start_id,
            "the same entry"
        );
    }

    #[test]
    fn a_reactions_ticks_go_on_at_its_new_speed() {
        // 187 ms at speed 1, then 100 ms at 1.5654: 0.343 s of the clip, tick 10.
        const SPEAR_STUN: u32 = 18;
        const AFTER_SWITCH_MS: u64 = 100;
        const SWITCH_MS: u64 = 187;
        let boar = creature(&BOAR);
        let fighting = pose(1.0, true);
        let mut track = MobTrack::default();
        track.advance(START, &fighting, Some(&boar));
        let hit = START + SPAWN_MS;
        track.hurt(MobHit {
            hit_stun: SPEAR_STUN,
            ..light_hit(at(0.0))
        });
        track.advance(hit, &fighting, Some(&boar));
        let timeline = &track.timeline.expect("its timeline");
        let later = hit + SWITCH_MS + AFTER_SWITCH_MS;
        assert_eq!(
            timeline.ticks_at(hit + SWITCH_MS),
            5,
            "its own speed until the switch"
        );
        assert_eq!(timeline.ticks_at(later), 10);
    }

    /// Thorpe's fragments have no `HitStun` clip: his reactions keep their own length and speed;
    /// a hit without a stun keeps the creature's own length too.
    #[test]
    fn a_reaction_without_a_hit_stun_clip_keeps_its_own_pace() {
        const STUN: u32 = 18;
        let thorpe = thorpe().reaction_timing(PLAIN_REACTION, STUN);
        assert_eq!(
            (thorpe.length_ms, thorpe.switch),
            (THORPE_REACTION_MS.0, None)
        );
        let boar = creature(&BOAR).reaction_timing(PLAIN_REACTION, NO_STUN);
        assert_eq!(
            (boar.length_ms, boar.switch),
            (CREATURE_REACTION_MS.0, None)
        );
    }

    /// Retail sent a new entry (start id) for each reaction, also two of the same fragment.
    #[test]
    fn each_reaction_starts_a_new_entry() {
        let sailor = sailor();
        let fighting = pose(1.0, true);
        let mut track = MobTrack::default();
        track.advance(START, &fighting, Some(&sailor));
        let mut now = START + SPAWN_MS;
        let starts: Vec<Option<u16>> = (0..3)
            .map(|_| {
                track.hurt(light_hit(at(0.0)));
                let frame = track.advance(now, &fighting, Some(&sailor));
                now += TICK_MS;
                frame
                    .step
                    .as_ref()
                    .and_then(scope_entry)
                    .map(|entry| entry.start_id)
            })
            .collect();
        assert!(starts.iter().all(Option::is_some), "{starts:?}");
        assert!(
            starts[1] != starts[2],
            "two reactions of one fragment: two entries"
        );
    }
}
