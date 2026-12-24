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
//! Every wait reads only what the server sent.

use std::collections::{BTreeMap, BTreeSet};

use nw_formats::objectstream::lowercase_crc32;
use nw_messages::game_mode::{
    ACCEPT_MATCHMAKING_MATCH_TYPE_INDEX, JOIN_QUEUE_FOR_ACTIVITIES_TYPE_INDEX,
    SET_READIED_UP_STATUS_TYPE_INDEX,
};

use crate::brain::distance;
use crate::flags::FlagRun;
use crate::quest::QuestNext;
use crate::sends::{Choices, Fill};
use crate::world::World;

/// The recipe that picks the role after the queue join.
const ROLE_RECIPE: &str = "queue_role";
/// The recipe that accepts the found match.
const ACCEPT_RECIPE: &str = "match_accept";
/// The recipe that says the player is ready.
const READY_RECIPE: &str = "match_ready";
/// The recipe that leaves the ended match.
const EXIT_RECIPE: &str = "match_exit";

/// The `matchmakingServiceStatus` of a match that waits for the player's accept (Observed: 1 in
/// 7 of 7 arena pops and in 3 of 3 Outpost Rush pops; a 10 may come before it).
const STATUS_INVITED: u32 = 1;

/// The timer of a match before its start (Observed: arena and Outpost Rush).
const PREGAME_TIMER: &str = "PregameTimer";
/// The timers that hold the teams apart (Observed: arena).
const HOLDING_TIMERS: [&str; 3] = [PREGAME_TIMER, "InterRoundTimer", "PostRoundTimer"];
/// The timer of an ended match (Observed: arena +60 s, Outpost Rush +180 s).
const CLEANUP_TIMER: &str = "Cleanup";
/// The value that names the winning team (Observed: arena, Outpost Rush and duel).
const WINNING_TEAM: &str = "WinningTeamIdx";

/// How long the bot stays after the end, ms (Observed: players left 9 to 14 s after it).
const LEAVE_AFTER_END_MS: u64 = 10_000;
/// The longest wait in the queue, ms.
const QUEUE_TIMEOUT_MS: u64 = 600_000;
/// The longest wait for the match after the accept, ms (Observed: the accept window is at most
/// 90 s, and the move takes 2 s).
const ENTRY_TIMEOUT_MS: u64 = 120_000;
/// The longest wait for the open world after the leave, ms.
const EXIT_TIMEOUT_MS: u64 = 60_000;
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
}

impl MatchKind {
    /// Every kind.
    const ALL: [Self; 3] = [Self::Arena, Self::OutpostRush, Self::CaptureTheFlag];

    /// Its `GameModeId`.
    pub const fn mode(self) -> &'static str {
        match self {
            Self::Arena => "Arena3v3",
            Self::OutpostRush => "OutpostRush",
            Self::CaptureTheFlag => "CaptureTheFlag",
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
        }
    }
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
    Outpost,
    /// The flags of a capture the flag match.
    Flags(&'a mut FlagRun),
}

/// One bot's matched game.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    kind: MatchKind,
    /// Whether the bot joins with its group.
    grouped: bool,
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
    /// The own team and the winning team at the end.
    result: Option<(Option<u8>, Option<u64>)>,
    refusal: Option<String>,
}

impl Match {
    /// A match of `kind`; `grouped`: the bot joins the queue with its group.
    pub fn new(kind: MatchKind, grouped: bool) -> Self {
        Self {
            kind,
            grouped,
            stage: Stage::Start,
            since_ms: None,
            accepted: None,
            readied: false,
            fighting: false,
            free: false,
            flags: FlagRun::default(),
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
        match self.result {
            Some((Some(own), Some(winner))) if u64::from(own) == winner => {
                format!("{mode}: won")
            }
            Some((_, Some(winner))) => format!("{mode}: lost, team {winner} won"),
            Some((_, None)) => format!("{mode}: ended with no winner named"),
            None => format!("{mode}: {:?}", self.stage),
        }
    }

    /// The bot's next step at `here` (east and north, m) at `now_ms`.
    pub fn step(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> QuestNext {
        self.free = false;
        let since = *self.since_ms.get_or_insert(now_ms);
        let waited = now_ms.saturating_sub(since);
        let mode = lowercase_crc32(self.kind.mode());
        let inside = world.running_mode() == Some(mode);
        match self.stage {
            Stage::Start => {
                if inside {
                    self.enter(Stage::Playing, now_ms);
                    return QuestNext::Stand;
                }
                if self.grouped && world.own_group().is_none() {
                    if waited >= QUEUE_TIMEOUT_MS {
                        self.refuse("the bot never got into its group");
                    }
                    return QuestNext::Stand;
                }
                self.enter(Stage::Role, now_ms);
                play(
                    self.kind.queue_recipe(),
                    vec![(
                        JOIN_QUEUE_FOR_ACTIVITIES_TYPE_INDEX,
                        Fill::QueueAsGroup(self.grouped),
                    )],
                    here,
                )
            }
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
                    return play(EXIT_RECIPE, Vec::new(), here);
                }
                QuestNext::Stand
            }
            Stage::Leaving => {
                if !inside {
                    self.enter(Stage::Over, now_ms);
                } else if waited >= EXIT_TIMEOUT_MS {
                    self.refuse("the server kept the bot in the ended match");
                }
                QuestNext::Stand
            }
            Stage::Over => QuestNext::Done,
        }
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
        let view = world.match_view();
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
            MatchKind::OutpostRush => self.free.then_some(TeamWork::Outpost),
            MatchKind::CaptureTheFlag => self.fighting.then_some(TeamWork::Flags(&mut self.flags)),
            MatchKind::Arena => None,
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
                to,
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
    use super::*;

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
        let mut game = Match::new(MatchKind::Arena, false);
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
    fn a_match_that_another_player_did_not_accept_puts_the_bot_back_in_the_queue() {
        let mut game = Match::new(MatchKind::OutpostRush, false);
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
