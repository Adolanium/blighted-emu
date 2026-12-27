// SPDX-License-Identifier: AGPL-3.0-or-later
//! A matched game of a bot: the 3v3 arena, Outpost Rush and capture the flag, as a player plays
//! one (arena note 2026-11-11, Outpost Rush note 2026-11-12):
//!
//! 1. The queue join (6254) of the player-versus-player screen, then the role (6272).
//! 2. The own participant state (3312) names a match and its service status turns to
//!    [`STATUS_INVITED`]: the bot accepts it (5741 and 946).
//! 3. The server asks for the sign-in (5449), which the body answers, and moves the bot; the
//!    own participant state then names the running mode.
//! 4. The bot says it is ready (6824) while the pregame timer runs, and stands while a timer
//!    holds the teams apart.
//! 5. It fights the other team. With no foe near it goes to the nearest capture point in view
//!    that its team does not hold.
//! 6. The match is over once its [`CLEANUP_TIMER`] runs: the bot leaves
//!    [`LEAVE_AFTER_END_MS`] later with the Leave event (1980).
//!
//! A random expedition ([`MatchKind::RandomExpedition`]) goes the same way in, with 6322 for the
//! join. In an expedition whose level has a guide the bot plays a [`Run`] to its end. In any other
//! one it fights what comes near, and leaves with 3309 once no enemy came for [`QUIET_MS`].
//!
//! The catacombs ([`MatchKind::Catacombs`]) go the same way in too, with the ask of the
//! expedition screen (5039) before the join and with no ready call (Observed: none in five
//! ledgers). A [`crate::catacombs::Delve`] plays the run.
//!
//! Every wait reads only what the server sent.

use std::collections::{BTreeMap, BTreeSet};

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::QuestGuide;
use nw_messages::arena::REQUEST_REMOTE_INTERACT_TYPE_INDEX;
use nw_messages::game_mode::{
    ACCEPT_MATCHMAKING_MATCH_TYPE_INDEX, JOIN_QUEUE_FOR_ACTIVITIES_TYPE_INDEX,
    JOIN_QUEUE_FOR_RANDOM_ACTIVITIES_TYPE_INDEX, SET_READIED_UP_STATUS_TYPE_INDEX,
};

use crate::brain::{CATACOMB_QUEUE, DUNGEON_ASK, EXPEDITION_QUEUE, distance};
use crate::dungeon::{Run, WayIn, matched_leave};
use crate::flags::FlagRun;
use crate::outpost::MatchWork;
use crate::pairs::ALONE;
use crate::quest::QuestNext;
use crate::sends::{Choices, Fill};
use crate::wardrobe::AZOTH_STAFF_SLOT;
use crate::world::World;

/// The recipe that picks the role after the queue join.
const ROLE_RECIPE: &str = "queue_role";
/// The recipe that accepts the found match.
const ACCEPT_RECIPE: &str = "match_accept";
/// The recipe that says the player is ready.
const READY_RECIPE: &str = "match_ready";
/// The recipe that leaves the ended match.
const EXIT_RECIPE: &str = "match_exit";
/// How the id of a normal expedition's game mode starts.
pub const EXPEDITION_PREFIX: &str = "Dungeon";

/// The `matchmakingServiceStatus` of a match that waits for the player's accept (Observed: 1 in
/// 7 of 7 arena pops and in 3 of 3 Outpost Rush pops; a 10 may come before it).
const STATUS_INVITED: u32 = 1;

/// The timer of a match before its start (Observed: arena and Outpost Rush).
const PREGAME_TIMER: &str = "PregameTimer";
/// The timers that hold the teams apart (Observed: arena).
const HOLDING_TIMERS: [&str; 3] = [PREGAME_TIMER, "InterRoundTimer", "PostRoundTimer"];
/// The timer of an ended match (Observed: arena +60 s, Outpost Rush +180 s).
const CLEANUP_TIMER: &str = "Cleanup";
/// That timer in the catacombs (Observed: 4 of 4 ends).
const CATACOMBS_CLEANUP_TIMER: &str = "CleanupTimer";
/// The CRC-32 of the value that counts the players who got out of the catacombs (Observed: 1, 3
/// and 3 at the ends of runs with an exit, 0 where all died). Its name is Unknown.
const EXTRACTED: u32 = 0x1cd8_e669;
/// The value that names the winning team (Observed: arena, Outpost Rush and duel).
const WINNING_TEAM: &str = "WinningTeamIdx";

/// How long the bot stays after the end, ms (Observed: players left 9 to 14 s after it).
const LEAVE_AFTER_END_MS: u64 = 10_000;
/// How long the player reads the screen between the ask and the join, ms (Observed: 911 ms).
const ASK_MS: u64 = 1_000;
/// The longest wait in the queue, ms.
const QUEUE_TIMEOUT_MS: u64 = 600_000;
/// The longest wait for the match after the accept, ms (Observed: the accept window is at most
/// 90 s, and the move takes 2 s).
const ENTRY_TIMEOUT_MS: u64 = 120_000;
/// The longest wait for the open world after the leave, ms.
const EXIT_TIMEOUT_MS: u64 = 60_000;
/// How long the bot stays in a random expedition with no enemy near, ms.
const QUIET_MS: u64 = 60_000;
/// How near a foe the bot fights before it goes on to a capture point, m.
const FOE_NEAR_M: f32 = 30.0;
/// How near the centre of a capture point the bot stands, m (Observed: an outpost's cylinder has
/// a radius of 21.35 m).
const POINT_REACH_M: f32 = 6.0;

/// A matched game mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    /// 3v3 arena.
    Arena,
    /// Outpost Rush.
    OutpostRush,
    /// Capture the flag.
    CaptureTheFlag,
    /// A normal expedition that the matchmaker picks.
    RandomExpedition,
    /// The catacombs.
    Catacombs,
}

impl MatchKind {
    /// Every kind.
    const ALL: [Self; 5] = [
        Self::Arena,
        Self::OutpostRush,
        Self::CaptureTheFlag,
        Self::RandomExpedition,
        Self::Catacombs,
    ];

    /// The kinds with a score board (retail 3206: arena, Outpost Rush, capture the flag, and
    /// 3 of 3 catacombs).
    pub const WITH_BOARD: [Self; 4] = [
        Self::Arena,
        Self::OutpostRush,
        Self::CaptureTheFlag,
        Self::Catacombs,
    ];

    /// Its `GameModeId`; of a random expedition, the id its queue goes by (Observed:
    /// `ledger-626852fecd022451` 1788982862360 ms).
    pub const fn mode(self) -> &'static str {
        match self {
            Self::Arena => "Arena3v3",
            Self::OutpostRush => "OutpostRush",
            Self::CaptureTheFlag => "CaptureTheFlag",
            Self::RandomExpedition => "Dungeon",
            Self::Catacombs => "Catacombs",
        }
    }

    /// The kind of the game mode `mode`.
    pub fn of_mode(mode: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.mode().eq_ignore_ascii_case(mode))
    }

    /// The recipe of its queue join.
    const fn queue_recipe(self) -> &'static str {
        match self {
            Self::Arena => "arena_queue",
            Self::OutpostRush => "opr_queue",
            Self::CaptureTheFlag => "ctf_queue",
            Self::RandomExpedition => EXPEDITION_QUEUE,
            Self::Catacombs => CATACOMB_QUEUE,
        }
    }

    /// The type of that join.
    const fn queue_call(self) -> u64 {
        match self {
            Self::RandomExpedition => JOIN_QUEUE_FOR_RANDOM_ACTIVITIES_TYPE_INDEX,
            _ => JOIN_QUEUE_FOR_ACTIVITIES_TYPE_INDEX,
        }
    }
}

/// Why the client joins no queue for a random expedition: its button needs one expedition whose
/// level the character passed, and an azoth staff (`pugfinderactivitylist.luac` line 431,
/// `UpdateListItemRequirements`, and line 661, `OnRandomButton`). The gear score such a queue
/// needs is 0 in every normal expedition; one that asks for more is left out.
pub fn random_queue_refusal(guide: &QuestGuide, world: &World) -> Option<String> {
    if world.worn(AZOTH_STAFF_SLOT).is_none() {
        return Some("the bot has no azoth staff".to_owned());
    }
    let lowest = guide
        .modes
        .iter()
        .filter(|mode| mode.id.starts_with(EXPEDITION_PREFIX))
        .filter(|mode| mode.queue_gear_score.unwrap_or_default() == 0)
        .filter_map(|mode| mode.queue_level)
        .min();
    match lowest {
        None => Some("the guide has no expedition with a queue".to_owned()),
        Some(level) if world.level() <= level => {
            Some(format!("the first expedition needs a level above {level}"))
        }
        Some(_) => None,
    }
}

/// Why the bot is too low for `kind`.
fn level_refusal(kind: MatchKind, guide: &QuestGuide, world: &World) -> Option<String> {
    let needed = guide.mode(kind.mode())?.required_level?;
    (world.level() < needed).then(|| format!("it needs level {needed}"))
}

/// The match the bot is in, as the game mode entity tells it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchView {
    /// `values`, by the CRC-32 of the lowercase name.
    pub values: BTreeMap<u32, u64>,
    /// The names of `syncedTimers`, as CRC-32.
    pub timers: BTreeSet<u32>,
    /// `raidIds`, by team.
    pub raids: Vec<u64>,
}

impl MatchView {
    fn runs(&self, timer: &str) -> bool {
        self.timers.contains(&lowercase_crc32(timer))
    }

    /// Whether the teams are held apart.
    fn holds(&self) -> bool {
        HOLDING_TIMERS.iter().any(|timer| self.runs(timer))
    }

    /// The team that won, once a value names it.
    fn winner(&self) -> Option<u64> {
        self.values.get(&lowercase_crc32(WINNING_TEAM)).copied()
    }
}

/// Where a match stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The bot did not join the queue yet.
    Start,
    /// It asked for the catacombs; the join is next.
    Asked,
    /// It joined the queue; the role is next.
    Role,
    /// It waits in the queue.
    Queued,
    /// It accepted the match and waits to be in it.
    Accepted,
    /// It is in the match.
    Playing,
    /// The match ended.
    Ended,
    /// The leave went out.
    Leaving,
    /// The match is over for the bot.
    Over,
}

/// The work of a bot for its team in a match, beside the fight.
#[derive(Debug)]
pub enum TeamWork<'a> {
    /// The structures and the armories of an Outpost Rush.
    Outpost(&'a mut MatchWork),
    /// The flags of a capture the flag match.
    Flags(&'a mut FlagRun),
}

/// One bot's matched game.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    kind: MatchKind,
    /// Bots of the group the bot joins with.
    group_size: usize,
    stage: Stage,
    since_ms: Option<u64>,
    /// The id of the match the bot accepted last.
    accepted: Option<String>,
    readied: bool,
    /// Whether the last step was one of a match that goes on.
    fighting: bool,
    /// Whether that step found no foe near and no point to take.
    free: bool,
    /// The flags of a capture the flag match.
    flags: FlagRun,
    /// What the bot does once in an Outpost Rush.
    outpost: MatchWork,
    /// The expedition the matchmaker picked, when its level has a guide.
    expedition: Option<String>,
    /// The report line of the run of that expedition.
    run_line: Option<String>,
    /// Why the bot leaves the match before its end.
    leaves_early: Option<String>,
    /// The own team and the winning team at the end.
    result: Option<(Option<u8>, Option<u64>)>,
    refusal: Option<String>,
}

impl Match {
    /// A match of `kind`; the bot joins the queue with its whole group of `group_size`.
    pub fn new(kind: MatchKind, group_size: usize) -> Self {
        Self {
            kind,
            group_size,
            stage: Stage::Start,
            since_ms: None,
            accepted: None,
            readied: false,
            fighting: false,
            free: false,
            flags: FlagRun::default(),
            outpost: MatchWork::default(),
            expedition: None,
            run_line: None,
            leaves_early: None,
            result: None,
            refusal: None,
        }
    }

    /// Whether the bot has nothing more to do in it.
    pub fn over(&self) -> bool {
        self.stage == Stage::Over
    }

    /// Why the match was not played to its end.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// One report line.
    pub fn line(&self) -> String {
        let mode = self.kind.mode();
        if let Some(refusal) = &self.refusal {
            return format!("{mode}: stopped: {refusal}");
        }
        if let Some(run) = &self.run_line {
            return format!("{mode}: {run}");
        }
        match self.result {
            Some((Some(own), Some(winner))) if u64::from(own) == winner => {
                format!("{mode}: won")
            }
            Some((_, Some(winner))) => format!("{mode}: lost, team {winner} won"),
            Some((_, None)) => format!("{mode}: ended with no winner named"),
            None => format!("{mode}: {:?}", self.stage),
        }
    }

    /// Stops a match that the bot may not join, as `guide` and `world` tell, and keeps the
    /// `expedition` whose level the bot is in.
    pub fn check(&mut self, guide: &QuestGuide, expedition: Option<&str>, world: &World) {
        let refusal = match self.kind {
            MatchKind::RandomExpedition => {
                self.expedition = expedition.map(str::to_owned);
                random_queue_refusal(guide, world)
            }
            MatchKind::Catacombs => level_refusal(self.kind, guide, world),
            _ => None,
        };
        if self.stage == Stage::Start
            && let Some(why) = refusal
        {
            self.refuse(&why);
        }
    }

    /// The bot's `run` of the matched expedition is over.
    pub fn ran(&mut self, run: &Run) {
        self.run_line = Some(run.line());
        self.refusal = run.refusal().map(str::to_owned);
        self.stage = Stage::Over;
    }

    /// Whether the bot plays a run of the catacombs now.
    pub fn delves(&self) -> bool {
        self.kind == MatchKind::Catacombs && self.fighting
    }

    /// Leaves the match at `now_ms` before its end, for the reason `why`.
    pub fn give_up(&mut self, why: String, now_ms: u64) {
        self.leaves_early = Some(why);
        self.enter(Stage::Ended, now_ms);
    }

    /// The bot's next step at `here` (east and north, m) at `now_ms`.
    pub fn step(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> QuestNext {
        self.free = false;
        let since = *self.since_ms.get_or_insert(now_ms);
        let waited = now_ms.saturating_sub(since);
        let inside = match self.kind {
            MatchKind::RandomExpedition => world.matched_run().is_some(),
            kind => world.running_mode() == Some(lowercase_crc32(kind.mode())),
        };
        match self.stage {
            Stage::Start => {
                if inside {
                    self.enter(Stage::Playing, now_ms);
                    return QuestNext::Stand;
                }
                if !world.social().group_is_whole(self.group_size) {
                    if waited >= QUEUE_TIMEOUT_MS {
                        self.refuse("the group of the bot is not whole");
                    }
                    return QuestNext::Stand;
                }
                if self.kind == MatchKind::Catacombs {
                    self.enter(Stage::Asked, now_ms);
                    let mode = Fill::GameMode(lowercase_crc32(self.kind.mode()));
                    return play(
                        DUNGEON_ASK,
                        vec![(REQUEST_REMOTE_INTERACT_TYPE_INDEX, mode)],
                        here,
                    );
                }
                self.join(here, now_ms)
            }
            Stage::Asked if waited < ASK_MS => QuestNext::Stand,
            Stage::Asked => self.join(here, now_ms),
            Stage::Role => {
                self.enter(Stage::Queued, now_ms);
                play(ROLE_RECIPE, Vec::new(), here)
            }
            Stage::Queued => {
                if inside {
                    self.enter(Stage::Playing, now_ms);
                    return QuestNext::Stand;
                }
                let found = world
                    .found_match()
                    .filter(|(status, id)| {
                        *status == STATUS_INVITED && self.accepted.as_deref() != Some(*id)
                    })
                    .map(|(_, id)| id.to_owned());
                if let Some(id) = found {
                    self.accepted = Some(id.clone());
                    self.enter(Stage::Accepted, now_ms);
                    return play(
                        ACCEPT_RECIPE,
                        vec![(ACCEPT_MATCHMAKING_MATCH_TYPE_INDEX, Fill::Match(id))],
                        here,
                    );
                }
                if waited >= QUEUE_TIMEOUT_MS {
                    self.refuse("no match came");
                }
                QuestNext::Stand
            }
            Stage::Accepted => {
                if inside {
                    self.enter(Stage::Playing, now_ms);
                } else if world.found_match().is_none() {
                    // Another player did not accept: the bot is back in the queue.
                    self.enter(Stage::Queued, now_ms);
                } else if waited >= ENTRY_TIMEOUT_MS {
                    self.refuse("the server did not move the bot into the accepted match");
                }
                QuestNext::Stand
            }
            Stage::Playing => self.play_match(world, here, now_ms, inside),
            Stage::Ended => {
                if !inside {
                    self.enter(Stage::Over, now_ms);
                } else if waited >= LEAVE_AFTER_END_MS {
                    self.enter(Stage::Leaving, now_ms);
                    return self.leave(world, here);
                }
                QuestNext::Stand
            }
            Stage::Leaving => {
                if !inside {
                    self.refusal = self.leaves_early.take();
                    self.enter(Stage::Over, now_ms);
                } else if waited >= EXIT_TIMEOUT_MS {
                    self.refuse("the server kept the bot in the ended match");
                }
                QuestNext::Stand
            }
            Stage::Over => QuestNext::Done,
        }
    }

    /// The join of the queue.
    fn join(&mut self, here: [f32; 2], now_ms: u64) -> QuestNext {
        self.enter(Stage::Role, now_ms);
        play(
            self.kind.queue_recipe(),
            vec![(
                self.kind.queue_call(),
                Fill::QueueAsGroup(self.group_size > ALONE),
            )],
            here,
        )
    }

    /// The leave of the ended match.
    fn leave(&self, world: &World, here: [f32; 2]) -> QuestNext {
        match world.matched_run() {
            // a player leaves the catacombs before the end with 3309 (`CATACOMBS2`
            // 1790338080425 ms), after it with 1980 (4 of 4)
            Some(run)
                if self.kind == MatchKind::RandomExpedition
                    || self.kind == MatchKind::Catacombs && self.leaves_early.is_some() =>
            {
                let (recipe, fills) = matched_leave(run);
                play(recipe, fills, here)
            }
            _ => play(EXIT_RECIPE, Vec::new(), here),
        }
    }

    /// The step of a bot in a random expedition.
    fn play_expedition(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> QuestNext {
        if let Some(mode) = self.expedition.clone() {
            return QuestNext::Enter {
                mode,
                way_in: WayIn::Matched,
                group_size: ALONE,
            };
        }
        if world.run_has_ended() {
            self.run_line = Some("the run ended".to_owned());
            self.enter(Stage::Ended, now_ms);
            return QuestNext::Stand;
        }
        if let Some(next) = battle(world, here) {
            self.since_ms = Some(now_ms);
            return next;
        }
        if self
            .since_ms
            .is_some_and(|since| now_ms.saturating_sub(since) >= QUIET_MS)
        {
            let level = world.level_folder().unwrap_or("Unknown");
            self.give_up(format!("no guide of the level {level}"), now_ms);
        }
        QuestNext::Stand
    }

    /// The step of a bot in the match.
    fn play_match(
        &mut self,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
        inside: bool,
    ) -> QuestNext {
        if !inside {
            self.refuse("put out of the match before its end");
            return QuestNext::Stand;
        }
        if self.kind == MatchKind::RandomExpedition {
            return self.play_expedition(world, here, now_ms);
        }
        let view = world.match_view();
        if self.kind == MatchKind::Catacombs {
            if view.runs(CATACOMBS_CLEANUP_TIMER) {
                let out = view.values.get(&EXTRACTED).copied().unwrap_or_default();
                self.run_line = Some(format!("the run ended, {out} players got out"));
                self.enter(Stage::Ended, now_ms);
            } else {
                self.fighting = true;
            }
            return QuestNext::Stand;
        }
        if view.runs(CLEANUP_TIMER) {
            self.result = Some((world.own_team(), view.winner()));
            self.enter(Stage::Ended, now_ms);
            return QuestNext::Stand;
        }
        if view.runs(PREGAME_TIMER) && !self.readied {
            self.readied = true;
            return play(
                READY_RECIPE,
                vec![(
                    SET_READIED_UP_STATUS_TYPE_INDEX,
                    Fill::GameMode(lowercase_crc32(self.kind.mode())),
                )],
                here,
            );
        }
        if view.holds() {
            return QuestNext::Stand;
        }
        self.fighting = true;
        let next = battle(world, here);
        self.free = match next {
            None => true,
            Some(QuestNext::Fight { at }) => distance(here, at) > FOE_NEAR_M,
            Some(_) => false,
        };
        next.unwrap_or(QuestNext::Stand)
    }

    /// The work of the bot's team that comes before its last step: in an Outpost Rush with no foe
    /// near and no point to take, and while the teams of a capture the flag match play.
    pub fn at_work(&mut self) -> Option<TeamWork<'_>> {
        match self.kind {
            MatchKind::OutpostRush => self.free.then_some(TeamWork::Outpost(&mut self.outpost)),
            MatchKind::CaptureTheFlag => self.fighting.then_some(TeamWork::Flags(&mut self.flags)),
            MatchKind::Arena | MatchKind::RandomExpedition | MatchKind::Catacombs => None,
        }
    }

    fn enter(&mut self, stage: Stage, now_ms: u64) {
        self.fighting = false;
        self.free = false;
        self.stage = stage;
        self.since_ms = Some(now_ms);
    }

    fn refuse(&mut self, why: &str) {
        self.refusal = Some(why.to_owned());
        self.stage = Stage::Over;
    }
}

/// Whether a foe is within [`FOE_NEAR_M`] of the bot.
pub fn foe_near(world: &World, here: [f32; 2]) -> bool {
    world
        .enemies()
        .filter_map(|(_, seen)| seen.place)
        .any(|foe| distance(here, [foe.x, foe.y]) <= FOE_NEAR_M)
}

/// The raid of the bot's team in its match.
pub fn own_raid(world: &World) -> Option<u64> {
    world
        .own_team()
        .and_then(|team| world.match_view().raids.get(usize::from(team)).copied())
}

/// The step of a bot in a battle of two sides: the foe within [`FOE_NEAR_M`], then the nearest
/// capture point in view that the other side holds or no side holds, then the nearest foe in
/// view; `None` with neither. The own side is the raid of the bot's team.
pub fn battle(world: &World, here: [f32; 2]) -> Option<QuestNext> {
    let nearest = |places: Vec<[f32; 2]>| {
        places
            .into_iter()
            .map(|place| (distance(here, place), place))
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
    };
    let foe = nearest(
        world
            .enemies()
            .filter_map(|(_, seen)| seen.place)
            .map(|place| [place.x, place.y])
            .collect(),
    );
    if let Some((away, at)) = foe
        && away <= FOE_NEAR_M
    {
        return Some(QuestNext::Fight { at });
    }
    let own_raid = own_raid(world);
    if let Some((away, to)) = nearest(world.open_capture_points(own_raid)) {
        return Some(if away > POINT_REACH_M {
            QuestNext::Walk {
                to: to.into(),
                arrive_m: POINT_REACH_M,
            }
        } else {
            QuestNext::Stand
        });
    }
    foe.map(|(_, at)| QuestNext::Fight { at })
}

/// The step that plays `recipe` with `fills`.
pub fn play(recipe: &'static str, fills: Vec<(u64, Fill)>, here: [f32; 2]) -> QuestNext {
    QuestNext::Play {
        recipe,
        choices: Choices {
            fills,
            ..Choices::default()
        },
        face: here,
        hold_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::quest_guide::GuideMode;
    use nw_messages::entity_ids::RAW_ID_LEN;

    use super::*;
    use crate::brain::EXPEDITION_LEAVE;
    use crate::dungeon::Route;
    use crate::sends::ObjectRef;

    const HERE: [f32; 2] = [0.0, 0.0];
    const MATCH_ID: &str = "00000000-0000-0000-0000-000000000001";
    const RAIDS: [u64; 2] = [10, 11];

    fn recipe(next: &QuestNext) -> &'static str {
        match next {
            QuestNext::Play { recipe, .. } => recipe,
            other => panic!("the bot plays no recipe: {other:?}"),
        }
    }

    fn view(timers: &[&str], values: &[(&str, u64)]) -> MatchView {
        MatchView {
            values: values
                .iter()
                .map(|(name, value)| (lowercase_crc32(name), *value))
                .collect(),
            timers: timers.iter().map(|timer| lowercase_crc32(timer)).collect(),
            raids: RAIDS.to_vec(),
        }
    }

    #[test]
    fn a_bot_queues_accepts_readies_and_leaves_after_the_end() {
        let mode = lowercase_crc32(MatchKind::Arena.mode());
        let mut game = Match::new(MatchKind::Arena, ALONE);
        let outside = World::default();
        assert_eq!(recipe(&game.step(&outside, HERE, 0)), "arena_queue");
        assert_eq!(recipe(&game.step(&outside, HERE, 1)), ROLE_RECIPE);
        assert_eq!(game.step(&outside, HERE, 2), QuestNext::Stand);
        let popped = World::with_match(Some((STATUS_INVITED, MATCH_ID)), None, view(&[], &[]));
        assert_eq!(recipe(&game.step(&popped, HERE, 3)), ACCEPT_RECIPE);
        assert_eq!(game.step(&popped, HERE, 4), QuestNext::Stand, "one accept");
        let pregame = World::with_match(None, Some(mode), view(&[PREGAME_TIMER], &[]));
        assert_eq!(game.step(&pregame, HERE, 5), QuestNext::Stand);
        assert_eq!(recipe(&game.step(&pregame, HERE, 6)), READY_RECIPE);
        assert_eq!(game.step(&pregame, HERE, 7), QuestNext::Stand, "one ready");
        let ended = World::with_match(
            None,
            Some(mode),
            view(&[CLEANUP_TIMER], &[(WINNING_TEAM, 1)]),
        );
        assert_eq!(game.step(&ended, HERE, 8), QuestNext::Stand);
        assert_eq!(
            recipe(&game.step(&ended, HERE, 8 + LEAVE_AFTER_END_MS)),
            EXIT_RECIPE
        );
        assert_eq!(
            game.step(&outside, HERE, 9 + LEAVE_AFTER_END_MS),
            QuestNext::Stand
        );
        assert!(game.over() && game.refusal().is_none());
        assert_eq!(game.line(), "Arena3v3: lost, team 1 won");
    }

    #[test]
    fn a_bot_asks_for_the_catacombs_joins_plays_and_leaves() {
        const RUN: ObjectRef = ObjectRef {
            id: [1; RAW_ID_LEN],
            entity: 2,
            target: 3,
        };
        let mode = lowercase_crc32(MatchKind::Catacombs.mode());
        let outside = World::default();
        let mut game = Match::new(MatchKind::Catacombs, ALONE);
        let QuestNext::Play {
            recipe: ask,
            choices,
            ..
        } = game.step(&outside, HERE, 0)
        else {
            panic!("the bot asks first");
        };
        assert_eq!(ask, DUNGEON_ASK);
        assert_eq!(
            choices.fills,
            [(REQUEST_REMOTE_INTERACT_TYPE_INDEX, Fill::GameMode(mode))]
        );
        assert_eq!(game.step(&outside, HERE, ASK_MS - 1), QuestNext::Stand);
        assert_eq!(recipe(&game.step(&outside, HERE, ASK_MS)), CATACOMB_QUEUE);
        assert_eq!(recipe(&game.step(&outside, HERE, ASK_MS)), ROLE_RECIPE);
        let inside = |timers: &[&str], values: &[(&str, u64)]| {
            World::with_match(None, Some(mode), view(timers, values))
        };
        let playing = inside(&["GameModeTimeout"], &[]);
        assert_eq!(game.step(&playing, HERE, ASK_MS + 1), QuestNext::Stand);
        assert!(!game.delves());
        assert_eq!(game.step(&playing, HERE, ASK_MS + 2), QuestNext::Stand);
        assert!(game.delves());

        let mut early = game.clone();
        early.give_up("no way on".to_owned(), ASK_MS);
        let left = early.leave(&World::in_matched_run(RUN), HERE);
        assert_eq!(recipe(&left), EXPEDITION_LEAVE);

        let ended = inside(&[CATACOMBS_CLEANUP_TIMER], &[]);
        assert_eq!(game.step(&ended, HERE, ASK_MS + 3), QuestNext::Stand);
        assert!(!game.delves());
        let leaves = ASK_MS + 3 + LEAVE_AFTER_END_MS;
        assert_eq!(recipe(&game.step(&ended, HERE, leaves)), EXIT_RECIPE);
        game.step(&outside, HERE, leaves + 1);
        assert!(game.over() && game.refusal().is_none());
        assert_eq!(game.line(), "Catacombs: the run ended, 0 players got out");
    }

    #[test]
    fn a_bot_below_the_level_of_the_catacombs_does_not_ask() {
        const NEEDED: u32 = 65;
        let guide = QuestGuide {
            modes: vec![GuideMode {
                id: MatchKind::Catacombs.mode().to_owned(),
                required_level: Some(NEEDED),
                ..GuideMode::default()
            }],
            ..QuestGuide::default()
        };
        let refusal = |level| {
            let mut game = Match::new(MatchKind::Catacombs, ALONE);
            game.check(&guide, None, &World::with_progress(level, &[]));
            game.refusal().map(str::to_owned)
        };
        assert_eq!(refusal(NEEDED), None);
        assert_eq!(refusal(NEEDED - 1).as_deref(), Some("it needs level 65"));
    }

    /// The guide of an expedition for levels above `queue_level`.
    fn expedition_guide(queue_level: u32) -> QuestGuide {
        QuestGuide {
            modes: vec![GuideMode {
                id: "DungeonAmrine".to_owned(),
                queue_level: Some(queue_level),
                queue_gear_score: Some(0),
                ..GuideMode::default()
            }],
            ..QuestGuide::default()
        }
    }

    #[test]
    fn a_random_expedition_needs_a_staff_and_a_level() {
        const LEVEL: u32 = 26;
        let ready = World::with_progress(LEVEL, &[]).wearing(AZOTH_STAFF_SLOT, 1);
        assert_eq!(
            random_queue_refusal(&expedition_guide(LEVEL - 1), &ready),
            None
        );
        assert!(random_queue_refusal(&expedition_guide(LEVEL), &ready).is_some());
        assert!(random_queue_refusal(&QuestGuide::default(), &ready).is_some());
        let mut game = Match::new(MatchKind::RandomExpedition, ALONE);
        game.check(&expedition_guide(LEVEL - 1), None, &World::default());
        assert_eq!(game.refusal(), Some("the bot has no azoth staff"));
    }

    #[test]
    fn an_expedition_with_no_guide_is_left_with_its_own_ids() {
        const RUN: ObjectRef = ObjectRef {
            id: [1; RAW_ID_LEN],
            entity: 2,
            target: 3,
        };
        let mut game = Match::new(MatchKind::RandomExpedition, ALONE);
        let outside = World::default();
        let QuestNext::Play {
            recipe: join,
            choices,
            ..
        } = game.step(&outside, HERE, 0)
        else {
            panic!("the bot joins the queue");
        };
        assert_eq!(join, EXPEDITION_QUEUE);
        assert_eq!(
            choices.fills,
            [(
                JOIN_QUEUE_FOR_RANDOM_ACTIVITIES_TYPE_INDEX,
                Fill::QueueAsGroup(false)
            )]
        );
        assert_eq!(recipe(&game.step(&outside, HERE, 1)), ROLE_RECIPE);
        let inside = World::in_matched_run(RUN);
        assert_eq!(game.step(&inside, HERE, 2), QuestNext::Stand);
        assert_eq!(game.step(&inside, HERE, 3), QuestNext::Stand);
        let quiet = 2 + QUIET_MS;
        assert_eq!(game.step(&inside, HERE, quiet), QuestNext::Stand);
        let QuestNext::Play {
            recipe: leave,
            choices,
            ..
        } = game.step(&inside, HERE, quiet + LEAVE_AFTER_END_MS)
        else {
            panic!("the bot leaves");
        };
        assert_eq!(leave, EXPEDITION_LEAVE);
        assert_eq!(
            choices.fills,
            [(
                nw_messages::game_mode::LEAVE_GAME_MODE_TYPE_INDEX,
                Fill::Object(RUN)
            )]
        );
        game.step(&outside, HERE, quiet + LEAVE_AFTER_END_MS + 1);
        assert_eq!(
            game.line(),
            "Dungeon: stopped: no guide of the level Unknown"
        );
    }

    #[test]
    fn an_expedition_with_a_guide_is_played_as_a_run() {
        const EXPEDITION: &str = "DungeonAmrine";
        let mut game = Match::new(MatchKind::RandomExpedition, ALONE);
        let inside = World::in_matched_run(ObjectRef {
            id: [1; RAW_ID_LEN],
            entity: 2,
            target: 3,
        });
        assert_eq!(game.step(&inside, HERE, 0), QuestNext::Stand);
        game.check(&QuestGuide::default(), Some(EXPEDITION), &inside);
        assert_eq!(
            game.step(&inside, HERE, 1),
            QuestNext::Enter {
                mode: EXPEDITION.to_owned(),
                way_in: WayIn::Matched,
                group_size: ALONE,
            }
        );
        game.ran(&Run::new(EXPEDITION, ALONE, Route::default()));
        assert!(game.over() && game.refusal().is_none());
        assert!(game.line().starts_with("Dungeon: run 1 DungeonAmrine"));
    }

    #[test]
    fn a_match_that_another_player_did_not_accept_puts_the_bot_back_in_the_queue() {
        let mut game = Match::new(MatchKind::OutpostRush, ALONE);
        let outside = World::default();
        game.step(&outside, HERE, 0);
        game.step(&outside, HERE, 1);
        let popped = World::with_match(Some((STATUS_INVITED, MATCH_ID)), None, view(&[], &[]));
        game.step(&popped, HERE, 2);
        assert_eq!(game.step(&outside, HERE, 3), QuestNext::Stand);
        assert_eq!(game.stage, Stage::Queued);
        game.step(&outside, HERE, 3 + QUEUE_TIMEOUT_MS);
        assert_eq!(game.refusal(), Some("no match came"));
    }
}
