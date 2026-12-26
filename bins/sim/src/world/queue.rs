// SPDX-License-Identifier: AGPL-3.0-or-later
//! The matchmaking queue of the 3v3 arena, of Outpost Rush and of capture the flag on the
//! player's sim (arena flow study 2026-11-11, `local-data/findings/2026-11-11-arena-3v3-flow.md`
//! sections 1 and 2; Outpost Rush study 2026-11-12, `local-data/findings/2026-11-12-outpost-rush.md`;
//! capture the flag study 2026-11-12, `local-data/findings/2026-11-15-wars-and-game-modes.md`
//! section 10): the client's queue calls, the player's participant state (3312) at each step, the
//! queue calls to the director ([`nw_bus::matchmaking`]) and what the director sends back.
//!
//! Observed (retail `3v3`, `20261010-125035-658`, `3v3_arena_group`, `3v3_arena_group_2`,
//! `Hive_3v3_group`):
//!
//! 1. 6211 (open the screen) is answered with the 3312 `isReplicatingGroupActivity` and, on a
//!    subscribe, `groupActivityEligibility` (every call of the ledgers).
//! 2. 6254 `01 3316 0001 00` solo, `01 3316 0000 01` in a group (16 of 16 joins) is answered
//!    with 6295 `01 3316 <the u16>` 25 to 50 ms later.
//! 3. The client sends 6272 twice (1 at once, then the picked role); after the second the 3312
//!    holds the queue entry `(1fad9d42, <join ns>, 0, 0, 1)` and `matchmakingServiceActivity` 2.
//! 4. A pop: the entry's match size, status 10, the match id and the desired players; 2 s later
//!    status 1 (7 of 7 pops). Each accept of any player: the accepted count.
//! 5. 5741 (with the match id) and 946 come in one millisecond; when every player accepted: 5449,
//!    the client's 5450, status 5, and the move (3951) to the arena level.
//! 6. A match not every player accepted: the player who did not accept gets 4970 and an empty
//!    queue (activity `16`, status 0, no match); the others get 6228 and a renewed entry.
//! 7. 1066 is answered with 4970 and an empty queue; 6297 with 6296.
//! 8. A leave of a running match bars the queue for 30 minutes: the 3312
//!    `queueEligibleTimesForGameModes` (Unix ns), sent on every sim join.
//!
//! Observed for Outpost Rush (retail `opr_que_and_lost`, `OPR_TEST3`, `OPR-coral-divide2`): the
//! join is 6254 `01 3116 0001 00` solo (`OPR_TEST3` 12.510 s) or `01 3116 0000 01` in a group
//! (`opr_que_and_lost` 522.066 s), the same 6295 and two 6272; the queue entry names `91b99a18`
//! with `matchmakingServiceActivity` 0 (377.312 s, 526.751 s, `OPR_TEST3` 14.691 s); a pop sets
//! status 10, the match id and 40 desired players (530.716 s); the invite sets status 1 (573.565
//! s, or at once in a running match); the 5741 accept is answered with 5449 for that player
//! alone 0.3 to 0.4 s later (3 of 3), then 5450, status 5 and the move.
//!
//! Observed for capture the flag (retail `CTF_QueueAndJoin_PickUpSpeedHealthAndFlagThenDied`,
//! `CTF01`): the join is 6254 `01 3016 0001 00` solo (27.657 s), the same 6295 and two 6272; the
//! queue entry names `930fce8f` with `matchmakingServiceActivity` 4 (29.573 s; `CTF01` 32.752
//! s); a pop sets the entry's fourth value to 10, status 10, the match id and 20 desired players
//! (37.023 s; `CTF01` 312.929 s); the invite sets status 1 (39.588 s; `CTF01` 314.145 s); the
//! 5741 accept is answered with 5449 for that player alone 0.43 s later (43.389 to 43.821 s),
//! then 5450, status 5 and the move to `NW_CTF_003_Long` (44.731 s).
//!
//! Observed for the catacombs (retail `CATACOMBS2`, `CATACOMBS`, `CATACOMBS5`, `CATACOMBS6`,
//! `Hive catacomes test 2`, `Hive catacombs test 4`): a 5039 of `2736ba35` is answered with 5038
//! allowed (`CATACOMBS2` 3.671 s); the join is 6254 `01 0c16 0001 00` (`CATACOMBS2` 4.546 s) or
//! `01 0c16 0001 01` (`CATACOMBS6` 6.734 s), the same 6295 and two 6272; the queue entry names
//! `2736ba35` with `matchmakingServiceActivity` 6 (7.006 s). A join without the last byte gets
//! status 1 and the match id with no pop (11.805 s); a join with it gets a pop with the entry's
//! match size the players found, status 10, the match id and 3 desired players (`CATACOMBS6`
//! 79.283 s: 2 players), then status 1 (81.267 s). The 5741 accept is answered with 5449 0.5 to
//! 0.9 s later, then 5450, status 5 and the move to `NW_Catacomb_00` (`CATACOMBS2` 14.983 to
//! 15.671 s), into the run's start room ([`super::catacombs`]).
//!
//! Inferred: a queue join during the bar is refused with 1234 (no capture holds one); a player
//! who leaves the sim (a logout, a move to another sim) leaves the queue; an activity of a game
//! mode this sim's catalog does not hold is refused with 1234.

use bevy_ecs::entity::Entity;
use nw_bus::{ArenaSeat, MatchPlace, QueueCall, QueueJoin, QueueNews, QueueNewsKind};
use nw_content::instances::InstanceKind;
use nw_messages::facet::{NO_GAME_MODE, component};
use nw_messages::game_mode_participant::{
    ELIGIBILITY_LEN, GameModeParticipantState, MatchmakingService, QueueEntry,
};
use nw_messages::{FacetHeader, GameModeServerMsg, LeftGameModeQueueMsg, ServerMessage};
use nw_sim_core::Position;
use uuid::Uuid;

use super::catacombs::run_start_spot;
use super::game_mode_entity::full;
use super::{Player, SimWorld, send_now, unix_ns};

/// The 6254 activities of the queued game modes.
pub(super) use nw_messages::game_mode::{
    ARENA_ACTIVITY, CAPTURE_THE_FLAG_ACTIVITY, CATACOMBS_ACTIVITY, OUTPOST_RUSH_ACTIVITY,
    RANDOM_DUNGEON_ACTIVITY_TYPE, RANDOM_REGULAR_EXPEDITION_ACTIVITIES,
};
/// The 6272 calls of one join; the last one queues (Observed: two per join).
const ROLE_PICKS: u8 = 2;
/// `matchmakingServiceActivity` while queued for the arena, for Outpost Rush, for capture the
/// flag, and with no queue (Observed).
const ARENA_QUEUED_ACTIVITY: u8 = 2;
const OUTPOST_RUSH_QUEUED_ACTIVITY: u8 = 0;
const CAPTURE_THE_FLAG_QUEUED_ACTIVITY: u8 = 4;
/// `matchmakingServiceActivity` while queued for the catacombs (Observed: `CATACOMBS2` 7.006 s,
/// `CATACOMBS6` 13.649 s, `Hive catacombs test 4` 106.205 s).
const CATACOMBS_QUEUED_ACTIVITY: u8 = 6;
/// Game mode id and CRC (`lowercase_crc32("dungeon")`) of the random regular expedition queue
/// (Observed: `ledger-626852fecd022451` 264.439 s `queuingForGameModes` mode `0x3ffa1f90`,
/// `matchmakingServiceActivity` `7`).
pub(super) const RANDOM_DUNGEON_GAME_MODE: &str = "Dungeon";
pub(super) const RANDOM_DUNGEON_CRC: u32 = 0x3ffa_1f90;
const RANDOM_DUNGEON_REGULAR_DIFFICULTY: u8 = 0;
const IDLE_ACTIVITY: u8 = 0x16;
/// `matchmakingServiceStatus` values (Observed): none, a pop, the wait after it, the move.
const STATUS_NONE: u32 = 0;
const STATUS_POPPED: u32 = 10;
const STATUS_WAITING: u32 = 1;
const STATUS_MOVING: u32 = 5;
/// The status changes from a pop's to the wait this long after the pop (Observed: 2.0 s, 7 of
/// 7 pops).
const POPPED_STATUS_MS: u64 = 2_000;
/// The two values of every retail queue entry that are not named (Observed: 0 and 1).
const ENTRY_UNKNOWN: u32 = 0;
const ENTRY_FLAG: u8 = 1;
/// The match size of an entry before a pop.
const NOT_MATCHED: u32 = 0;
/// The fourth value of a capture the flag entry after a pop (Observed: 10 with 20 desired
/// players in both retail pops, 37.023 s and `CTF01` 312.929 s; its meaning is Unknown: the
/// arena's entry holds the match size there).
const CAPTURE_THE_FLAG_POPPED_ENTRY: u32 = 10;
/// The `groupActivityEligibility` the sim sends with a subscribe: the bits of retail `3v3`
/// 661.769 s (their meaning is Unknown; every character had other bits).
const GROUP_ELIGIBILITY: [u8; ELIGIBILITY_LEN] = [
    0xbf, 0xf9, 0x7e, 0xfe, 0xbf, 0xef, 0x7f, 0xff, 0xff, 0xe7, 0x2f, 0, 0, 0, 0, 0,
];
/// Nanoseconds per second.
const NS_PER_SECOND: u64 = 1_000_000_000;

/// A join that waits for its roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RolePick {
    /// The game mode's CRC.
    crc: u32,
    /// Whether it queues with its group / fill (the 6254 flag or 6322 fill byte).
    group: bool,
    /// Whether this join came from 6322 (random regular expedition).
    random_dungeon: bool,
    /// The 6272 calls so far.
    picks: u8,
    /// The newest role.
    role: u8,
}

/// The queue of the player.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Queued {
    crc: u32,
    /// When it joined: ns of server time since 2000-01-01.
    joined_ns: u64,
    /// The players of its found match; [`NOT_MATCHED`] before a pop.
    match_size: u32,
}

/// The match found for the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Proposal {
    match_id: Uuid,
    /// When it was found (sim server ms); `None` once the wait status went out.
    popped_ms: Option<u64>,
}

/// A player's queue state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct QueuePlayer {
    picking: Option<RolePick>,
    queued: Option<Queued>,
    proposal: Option<Proposal>,
    /// The opened match it goes to at its 5450, with the CRC of its game mode.
    place: Option<(MatchPlace, u32)>,
}

impl QueuePlayer {
    /// Whether it waits in a queue or for a match.
    pub(super) const fn is_queued(&self) -> bool {
        self.queued.is_some() || self.place.is_some()
    }
}

/// The header of a call to player `number`'s `GameModeParticipantComponent`.
pub(super) fn participant_header(number: u64) -> FacetHeader {
    FacetHeader::of(component::GAME_MODE_PARTICIPANT, number)
}

/// The queue list of `queued` at `version` (one entry, or none).
fn queue_list(version: u64, queued: Option<&Queued>) -> nw_messages::items::FullList<QueueEntry> {
    full(
        version,
        queued
            .map(|queued| QueueEntry {
                mode: queued.crc,
                joined_ns: queued.joined_ns,
                unknown: ENTRY_UNKNOWN,
                match_size: queued.match_size,
                flag: ENTRY_FLAG,
            })
            .into_iter()
            .collect(),
    )
}

/// `matchmakingServiceActivity` while queued for a game mode of kind `kind` (Observed).
const fn queued_activity(kind: InstanceKind) -> u8 {
    match kind {
        InstanceKind::OutpostRush => OUTPOST_RUSH_QUEUED_ACTIVITY,
        InstanceKind::CaptureTheFlag => CAPTURE_THE_FLAG_QUEUED_ACTIVITY,
        InstanceKind::Catacombs => CATACOMBS_QUEUED_ACTIVITY,
        _ => ARENA_QUEUED_ACTIVITY,
    }
}

/// The matchmaking service of no match: status 0, no match id, no players.
fn no_match() -> MatchmakingService {
    MatchmakingService {
        status: Some(STATUS_NONE),
        match_id: Some(String::new()),
        desired: Some(0),
        accepted: Some(0),
        ..MatchmakingService::default()
    }
}

/// Whether a random regular expedition match may open `mode`: an expedition with the script of
/// a retail run ([`super::expedition_scripts::expedition_script`]). Retail lists 12 regular
/// expedition activities for the queue ([`RANDOM_REGULAR_EXPEDITION_ACTIVITIES`]), and 12
/// expeditions have a script; the game data's 13th, `DungeonDunwood02`, has no encounter in its
/// level script and no retail run. Live 2026-11-29 09:28-09:44Z (VM): five bots of a direct
/// `DungeonDunwood02` run went in and out 80 times, its plan "the level script has no boss
/// encounter left"; the random pick could open it as well.
fn in_random_pool(mode: &nw_content::instances::InstanceMode) -> bool {
    mode.kind == InstanceKind::Expedition
        && super::expedition_scripts::expedition_script(&mode.id).is_some()
}

impl SimWorld {
    /// 6211: the group eligibility subscription of player `entity`.
    pub(super) fn group_eligibility(&mut self, entity: Entity, subscribed: bool) {
        self.put_participant_state(
            entity,
            GameModeParticipantState {
                service: MatchmakingService {
                    replicating_group: Some(subscribed),
                    ..MatchmakingService::default()
                },
                eligibility: subscribed.then_some(GROUP_ELIGIBILITY),
                ..GameModeParticipantState::default()
            },
        );
    }

    /// The game mode of the queue activity `activity`, when it runs here: the instance
    /// catalog's arena, Outpost Rush or capture the flag (each is entered by its queue only).
    fn queued_mode(&self, activity: u16) -> Option<(u32, String)> {
        let kind = match activity {
            ARENA_ACTIVITY => InstanceKind::Arena,
            OUTPOST_RUSH_ACTIVITY => InstanceKind::OutpostRush,
            CAPTURE_THE_FLAG_ACTIVITY => InstanceKind::CaptureTheFlag,
            CATACOMBS_ACTIVITY => InstanceKind::Catacombs,
            _ => return None,
        };
        if self.instance_sim || self.settings.closed_queues.holds(kind, None) {
            return None;
        }
        self.content
            .instances
            .modes()
            .find(|mode| mode.kind == kind)
            .map(|mode| (mode.crc, mode.id.clone()))
    }

    /// 6254: player `entity` (`number`) joins the queue of `activity`; `group` from the call's
    /// flag. The answer: 6295, or 1234 when the mode does not run here or the player is barred.
    pub(super) fn join_queue(
        &mut self,
        entity: Entity,
        number: u64,
        (activity, extra, group): (u16, u16, bool),
    ) -> Option<ServerMessage> {
        let header = participant_header(number);
        let now_ns = unix_ns(self.server_ms);
        let mode = self.queued_mode(activity);
        let mut player = self.world.get_mut::<Player>(entity)?;
        let barred = mode.as_ref().is_some_and(|(crc, _)| {
            player
                .arena
                .queue_eligible()
                .iter()
                .any(|(mode, from_ns)| mode == crc && now_ns < *from_ns)
        });
        let Some((crc, _)) = mode.filter(|_| !barred && !player.queue.is_queued()) else {
            return Some(ServerMessage::GameMode(
                GameModeServerMsg::QueueGroupRemoved { header },
            ));
        };
        player.queue.picking = Some(RolePick {
            crc,
            group,
            random_dungeon: false,
            picks: 0,
            role: 0,
        });
        Some(ServerMessage::GameMode(
            GameModeServerMsg::direct_role_selection(header, activity, extra),
        ))
    }

    /// 6322: player `entity` (`number`) joins the random activity queue (`activity_type`,
    /// `difficulty`, `fill`). Currently supports random regular expeditions (`activity_type = 7`,
    /// `difficulty = 0`, Observed in `ledger-626852fecd022451`).
    pub(super) fn join_random_queue(
        &mut self,
        entity: Entity,
        number: u64,
        (activity_type, difficulty, fill): (u8, u8, bool),
    ) -> Option<ServerMessage> {
        let header = participant_header(number);
        let now_ns = unix_ns(self.server_ms);
        let supported = activity_type == RANDOM_DUNGEON_ACTIVITY_TYPE
            && difficulty == RANDOM_DUNGEON_REGULAR_DIFFICULTY
            && !self.instance_sim
            && self.content.instances.modes().any(in_random_pool);
        let mut player = self.world.get_mut::<Player>(entity)?;
        let barred = player
            .arena
            .queue_eligible()
            .iter()
            .any(|(mode, from_ns)| *mode == RANDOM_DUNGEON_CRC && now_ns < *from_ns);
        if !supported || barred || player.queue.is_queued() {
            return Some(ServerMessage::GameMode(
                GameModeServerMsg::QueueGroupRemoved { header },
            ));
        }
        player.queue.picking = Some(RolePick {
            crc: RANDOM_DUNGEON_CRC,
            group: fill,
            random_dungeon: true,
            picks: 0,
            role: 0,
        });
        Some(ServerMessage::GameMode(
            GameModeServerMsg::StartMatchmakingRoleSelection {
                header,
                activities: RANDOM_REGULAR_EXPEDITION_ACTIVITIES.to_vec(),
                activity_type,
                is_random: true,
                fill,
            },
        ))
    }

    /// 6272: player `entity` picked `role`; the last pick of a join queues it.
    pub(super) fn pick_role(&mut self, entity: Entity, role: u8) {
        let content = std::sync::Arc::clone(&self.content);
        let server_ns = self.server_ms.saturating_mul(nw_messages::NS_PER_MS);
        let unix_s = unix_ns(self.server_ms) / NS_PER_SECOND;
        let sim = self.me.id.clone();
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let Some(pick) = player.queue.picking.as_mut() else {
            return;
        };
        pick.picks = pick.picks.saturating_add(1);
        pick.role = role;
        if pick.picks < ROLE_PICKS {
            return;
        }
        let pick = *pick;
        player.queue.picking = None;
        let (activity, game_mode, level, instance_game_mode) = if pick.random_dungeon {
            let expeditions: Vec<_> = content
                .instances
                .modes()
                .filter(|mode| in_random_pool(mode))
                .collect();
            if expeditions.is_empty() {
                return;
            }
            let chosen = expeditions[(unix_s as usize) % expeditions.len()];
            (
                RANDOM_DUNGEON_ACTIVITY_TYPE,
                RANDOM_DUNGEON_GAME_MODE.to_owned(),
                chosen.rotation_map(unix_s).folder.clone(),
                Some(chosen.id.clone()),
            )
        } else {
            let Some(mode) = content.instances.by_crc(pick.crc) else {
                return;
            };
            (
                queued_activity(mode.kind),
                mode.id.clone(),
                mode.rotation_map(unix_s).folder.clone(),
                None,
            )
        };
        let queued = Queued {
            crc: pick.crc,
            joined_ns: server_ns,
            match_size: NOT_MATCHED,
        };
        player.list_version += 1;
        let state = GameModeParticipantState {
            queuing: Some(queue_list(player.list_version, Some(&queued))),
            service: MatchmakingService {
                activity: Some(activity),
                ..MatchmakingService::default()
            },
            ..GameModeParticipantState::default()
        };
        player.queue.queued = Some(queued);
        let call = QueueCall::Join(QueueJoin {
            character: player.character,
            sim,
            group: pick.group.then(|| player.social.group()).flatten(),
            role: pick.role,
            game_mode: game_mode.clone(),
            level,
            fill: pick.group,
            instance_game_mode,
        });
        tracing::info!(player = player.number, %game_mode, "player queued");
        self.queue_calls.push(call);
        self.put_participant_state(entity, state);
    }

    /// 6297: the player closed the role picking screen.
    pub(super) fn cancel_role_pick(&mut self, entity: Entity, number: u64) -> ServerMessage {
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.queue.picking = None;
        }
        ServerMessage::GameMode(GameModeServerMsg::RoleSelectionCanceled {
            header: participant_header(number),
        })
    }

    /// Player `entity` leaves its queue (1066, 2385): the director hears it, and its participant
    /// state holds no queue (Observed: `3v3_arena_group_2` 572.779 s, the empty list and
    /// activity `16`). Whether it was queued.
    pub(super) fn leave_queue(&mut self, entity: Entity) -> bool {
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return false;
        };
        player.queue.picking = None;
        if player.queue.queued.take().is_none() {
            return false;
        }
        player.queue.proposal = None;
        player.list_version += 1;
        let state = GameModeParticipantState {
            queuing: Some(queue_list(player.list_version, None)),
            service: MatchmakingService {
                activity: Some(IDLE_ACTIVITY),
                ..MatchmakingService::default()
            },
            ..GameModeParticipantState::default()
        };
        let character = player.character;
        self.queue_calls.push(QueueCall::Leave { character });
        self.put_participant_state(entity, state);
        true
    }

    /// A player who leaves the sim leaves its queue (Inferred).
    pub(super) fn queue_left_sim(&mut self, entity: Entity) {
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        if player.queue.is_queued() {
            self.queue_calls.push(QueueCall::Leave {
                character: player.character,
            });
        }
    }

    /// 5741: the player accepted the match `match_id` (its text).
    pub(super) fn accept_match(&mut self, entity: Entity, match_id: &str) {
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let accepted = Uuid::parse_str(match_id).ok().filter(|id| {
            player
                .queue
                .proposal
                .is_some_and(|proposal| proposal.match_id == *id)
        });
        if let Some(match_id) = accepted {
            self.queue_calls.push(QueueCall::Accept {
                character: player.character,
                match_id,
            });
        }
    }

    /// 5450: the client signed in to the matchmaking service: a player with an opened match
    /// moves to it (status 5, then the move).
    pub(super) fn matchmaking_login_confirmed(&mut self, entity: Entity, now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let Some((place, crc)) = player.queue.place.take() else {
            return;
        };
        let Some(mode) = content.instances.by_crc(crc) else {
            return;
        };
        // A random expedition's match has no arena seat: its players arrive as through the
        // entrance, at the expedition's own spot, and join the expedition there.
        let arena = if mode.kind == InstanceKind::Expedition {
            None
        } else {
            // A generated level has no fixed spot: its players appear in the run's start room.
            let spot = if mode.generated {
                run_start_spot(&content, place.instance)
            } else {
                mode.map_of(&place.level)
                    .and_then(|map| team_spot(map, place.team, place.place))
            };
            let Some(spot) = spot else {
                tracing::warn!(player = player.number, level = %place.level, "arena map has no spot for the team");
                return;
            };
            let seat = ArenaSeat {
                team: place.team,
                place: place.place,
            };
            Some((seat, spot))
        };
        let crc = mode.crc;
        self.put_participant_state(
            entity,
            GameModeParticipantState {
                service: MatchmakingService {
                    status: Some(STATUS_MOVING),
                    ..MatchmakingService::default()
                },
                ..GameModeParticipantState::default()
            },
        );
        self.enter_match(
            entity,
            (place.instance, place.sim.clone(), place.phase),
            crc,
            arena,
            now_ms,
        );
    }

    /// The director's news `news` of a queued player of this sim.
    pub fn queue_news(&mut self, news: QueueNews) {
        let Some(entity) = self.player_of(news.character) else {
            return;
        };
        let server_ms = self.server_ms;
        let server_ns = server_ms.saturating_mul(nw_messages::NS_PER_MS);
        // An Outpost Rush or capture the flag pop waits for the director's invite; an arena pop
        // turns to the wait after [`POPPED_STATUS_MS`].
        let kind = self
            .content
            .instances
            .by_id(&news.game_mode)
            .map(|mode| mode.kind);
        let invited_later = matches!(
            kind,
            Some(
                InstanceKind::OutpostRush | InstanceKind::CaptureTheFlag | InstanceKind::Catacombs
            )
        );
        // A catacombs pop names the players found and the team's 3 desired players (module text).
        let team_capacity = self
            .content
            .instances
            .by_id(&news.game_mode)
            .filter(|mode| mode.kind == InstanceKind::Catacombs)
            .map(|mode| mode.capacity);
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let number = player.number;
        let header = participant_header(number);
        let mut messages = Vec::new();
        let state = match news.kind {
            QueueNewsKind::Popped { match_id, size } => {
                let Some(queued) = player.queue.queued.as_mut() else {
                    return;
                };
                queued.match_size = if kind == Some(InstanceKind::CaptureTheFlag) {
                    CAPTURE_THE_FLAG_POPPED_ENTRY
                } else {
                    size
                };
                let queued = queued.clone();
                player.queue.proposal = Some(Proposal {
                    match_id,
                    popped_ms: (!invited_later).then_some(server_ms),
                });
                player.list_version += 1;
                GameModeParticipantState {
                    queuing: Some(queue_list(player.list_version, Some(&queued))),
                    service: MatchmakingService {
                        status: Some(STATUS_POPPED),
                        match_id: Some(match_id.hyphenated().to_string()),
                        desired: u8::try_from(team_capacity.unwrap_or(size)).ok(),
                        ..MatchmakingService::default()
                    },
                    ..GameModeParticipantState::default()
                }
            }
            QueueNewsKind::Invited => GameModeParticipantState {
                service: MatchmakingService {
                    status: Some(STATUS_WAITING),
                    ..MatchmakingService::default()
                },
                ..GameModeParticipantState::default()
            },
            QueueNewsKind::Matched { match_id } => {
                if player.queue.queued.is_none() {
                    return;
                }
                player.queue.proposal = Some(Proposal {
                    match_id,
                    popped_ms: None,
                });
                GameModeParticipantState {
                    service: MatchmakingService {
                        status: Some(STATUS_WAITING),
                        match_id: Some(match_id.hyphenated().to_string()),
                        ..MatchmakingService::default()
                    },
                    ..GameModeParticipantState::default()
                }
            }
            QueueNewsKind::Accepted { count } => GameModeParticipantState {
                service: MatchmakingService {
                    accepted: Some(u8::try_from(count).unwrap_or(u8::MAX)),
                    ..MatchmakingService::default()
                },
                ..GameModeParticipantState::default()
            },
            QueueNewsKind::Cancelled => {
                let Some(queued) = player.queue.queued.as_mut() else {
                    return;
                };
                queued.joined_ns = server_ns;
                let queued = queued.clone();
                player.queue.proposal = None;
                player.list_version += 1;
                messages.push(ServerMessage::GameMode(GameModeServerMsg::MatchCancelled {
                    header,
                }));
                GameModeParticipantState {
                    queuing: Some(queue_list(player.list_version, Some(&queued))),
                    service: no_match(),
                    ..GameModeParticipantState::default()
                }
            }
            QueueNewsKind::Dropped => {
                let Some(queued) = player.queue.queued.take() else {
                    return;
                };
                player.queue.proposal = None;
                player.list_version += 1;
                messages.push(ServerMessage::LeftGameModeQueue(LeftGameModeQueueMsg::of(
                    header, queued.crc,
                )));
                GameModeParticipantState {
                    queuing: Some(queue_list(player.list_version, None)),
                    service: MatchmakingService {
                        activity: Some(IDLE_ACTIVITY),
                        ..no_match()
                    },
                    ..GameModeParticipantState::default()
                }
            }
            QueueNewsKind::Ready(place) => {
                let crc = if news.game_mode == RANDOM_DUNGEON_GAME_MODE {
                    self.content
                        .instances
                        .modes()
                        .find(|mode| {
                            mode.kind == InstanceKind::Expedition
                                && mode.map_of(&place.level).is_some()
                        })
                        .or_else(|| {
                            self.content
                                .instances
                                .modes()
                                .find(|mode| mode.kind == InstanceKind::Expedition)
                        })
                        .map(|mode| mode.crc)
                } else {
                    self.content
                        .instances
                        .by_id(&news.game_mode)
                        .map(|mode| mode.crc)
                };
                let Some(crc) = crc else {
                    return;
                };
                let Some(mut player) = self.world.get_mut::<Player>(entity) else {
                    return;
                };
                player.queue.queued = None;
                player.queue.proposal = None;
                player.queue.place = Some((place, crc));
                messages.push(ServerMessage::GameMode(
                    GameModeServerMsg::MatchmakingLoginRequested { header },
                ));
                tracing::info!(player = number, game_mode = %news.game_mode, "match ready");
                let connection = player.connection.clone();
                send_now(&mut self.combat_messages, &connection, &messages);
                return;
            }
        };
        let connection = player.connection.clone();
        send_now(&mut self.combat_messages, &connection, &messages);
        self.put_participant_state(entity, state);
    }

    /// Each tick: a pop's status turns to the wait [`POPPED_STATUS_MS`] after it.
    pub(super) fn tick_queue(&mut self) {
        let now_ms = self.server_ms;
        let mut waiting = Vec::new();
        let mut query = self.world.query::<(Entity, &mut Player)>();
        for (entity, mut player) in query.iter_mut(&mut self.world) {
            if let Some(proposal) = player.queue.proposal.as_mut()
                && proposal
                    .popped_ms
                    .is_some_and(|popped| now_ms >= popped.saturating_add(POPPED_STATUS_MS))
            {
                proposal.popped_ms = None;
                waiting.push(entity);
            }
        }
        for entity in waiting {
            self.put_participant_state(
                entity,
                GameModeParticipantState {
                    service: MatchmakingService {
                        status: Some(STATUS_WAITING),
                        ..MatchmakingService::default()
                    },
                    ..GameModeParticipantState::default()
                },
            );
        }
    }

    /// Player `entity` (`number`) arrived on this open-world sim (a join or a handoff): its
    /// participant state holds no queue, its queue bars and the idle matchmaking service
    /// (Observed: the first 3312 of every retail open-world join); a player back from an arena
    /// match also gets 4970 of no mode (Observed: 3 of 3 returns).
    pub(super) fn queue_arrived(&mut self, entity: Entity, number: u64, from_match: bool) {
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        player.list_version += 1;
        let version = player.list_version;
        let eligible = player.arena.queue_eligible().to_vec();
        let connection = player.connection.clone();
        if from_match {
            let left = ServerMessage::LeftGameModeQueue(LeftGameModeQueueMsg::of(
                participant_header(number),
                NO_GAME_MODE,
            ));
            send_now(&mut self.combat_messages, &connection, &[left]);
        }
        self.put_participant_state(
            entity,
            GameModeParticipantState {
                queuing: Some(queue_list(version, None)),
                eligible: (!eligible.is_empty()).then(|| full(version, eligible)),
                service: MatchmakingService {
                    activity: Some(IDLE_ACTIVITY),
                    ..no_match()
                },
                ..GameModeParticipantState::default()
            },
        );
    }

    /// The queue calls for the director since the last call.
    pub fn take_queue_calls(&mut self) -> Vec<QueueCall> {
        std::mem::take(&mut self.queue_calls)
    }
}

/// The spot of player `place` of team `team` on `map`: the team's teleport spot and the
/// place's formation offset (Observed: the players appeared about 1.5 m from the team's
/// `TeamTeleportData` entry).
pub(super) fn team_spot(
    map: &nw_content::instances::InstanceMap,
    team: u8,
    place: u8,
) -> Option<Position> {
    let teleport = map.teleports.get(usize::from(team))?;
    let [east, north] = if map.formation.is_empty() {
        [0.0, 0.0]
    } else {
        map.formation[usize::from(place) % map.formation.len()]
    };
    let [x, y, z] = teleport.position;
    Some(Position {
        x: x + east,
        y: y + north,
        z,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use nw_content::instances::{InstanceMap, Teleport};

    use super::*;

    /// The retail `NW_Arena01` map (`Arena3v3` map row).
    fn arena01() -> InstanceMap {
        InstanceMap {
            folder: "nw_arena01".to_owned(),
            map_name: "NW_Arena01".to_owned(),
            coatlicue_path: "coatlicue/NW_Arena01".to_owned(),
            frame: [864.0, 832.0, 992.0, 960.0],
            teleports: vec![
                Teleport {
                    position: [939.0, 935.0, 226.5],
                    yaw_deg: 180.0,
                },
                Teleport {
                    position: [939.0, 873.0, 227.0],
                    yaw_deg: 0.0,
                },
            ],
            formation: vec![[1.5, 0.0], [-1.5, 0.0]],
            map_crc: 0x1fad_9d42,
        }
    }

    #[test]
    fn a_team_appears_at_its_spot_with_the_formation_offset() {
        let map = arena01();
        assert_eq!(
            team_spot(&map, 1, 0),
            Some(Position {
                x: 940.5,
                y: 873.0,
                z: 227.0
            })
        );
        assert_eq!(team_spot(&map, 0, 1).map(|spot| spot.x), Some(937.5));
        // The third player of a team takes the first offset again.
        assert_eq!(team_spot(&map, 0, 2), team_spot(&map, 0, 0));
        assert_eq!(team_spot(&map, 2, 0), None, "two teams");
    }

    #[test]
    fn a_queue_list_holds_the_retail_entry_or_nothing() {
        let queued = Queued {
            crc: 0x1fad_9d42,
            joined_ns: 7,
            match_size: NOT_MATCHED,
        };
        let list = queue_list(3, Some(&queued));
        assert_eq!(
            list.elements,
            [QueueEntry {
                mode: 0x1fad_9d42,
                joined_ns: 7,
                unknown: ENTRY_UNKNOWN,
                match_size: NOT_MATCHED,
                flag: ENTRY_FLAG,
            }]
        );
        assert!(queue_list(4, None).elements.is_empty());
    }

    /// The test player.
    const PLAYER: u64 = 41;

    /// The open-world sim with the arena in its catalog and one player.
    fn open_world() -> SimWorld {
        let mut world = crate::world::tests::world_with_spawns(Vec::new());
        world.content = std::sync::Arc::new(crate::player_content::PlayerContent {
            instances: nw_content::instances::InstanceCatalog::build([
                super::super::arena_match::tests::arena(),
            ]),
            ..crate::player_content::PlayerContent::default()
        });
        crate::world::tests::join(&mut world, PLAYER, 100.0);
        world
    }

    fn call(world: &mut SimWorld, call: nw_messages::GameModeClientMsg) -> Vec<ServerMessage> {
        world.game_mode_call(&crate::world::tests::connection(PLAYER), call);
        crate::world::tests::messages_to(&world.take_messages(), PLAYER)
    }

    fn news(world: &mut SimWorld, kind: QueueNewsKind) -> Vec<ServerMessage> {
        let entity = world.player_by_number(PLAYER).expect("player");
        let character = world.world.get::<Player>(entity).expect("player").character;
        world.queue_news(QueueNews {
            character,
            game_mode: "Arena3v3".to_owned(),
            kind,
        });
        crate::world::tests::messages_to(&world.take_messages(), PLAYER)
    }

    /// Joins the queue as retail `20261010-125035-658` 286.462 s: 6254, then two 6272.
    fn queued(world: &mut SimWorld) {
        let header = participant_header(PLAYER);
        let answers = call(
            world,
            nw_messages::GameModeClientMsg::JoinQueueForActivities {
                header,
                activities: vec![nw_messages::QueueActivity {
                    activity: ARENA_ACTIVITY,
                    extra: 1,
                    flag: 0,
                }],
            },
        );
        assert_eq!(
            answers,
            [ServerMessage::GameMode(
                GameModeServerMsg::direct_role_selection(header, ARENA_ACTIVITY, 1)
            )]
        );
        for role in [1, 4] {
            call(
                world,
                nw_messages::GameModeClientMsg::SetMatchmakingRole { header, role },
            );
        }
    }

    #[test]
    fn a_join_queues_after_the_second_role_and_the_accepted_match_moves_the_player() {
        let mut world = open_world();
        queued(&mut world);
        let calls = world.take_queue_calls();
        let [QueueCall::Join(join)] = calls.as_slice() else {
            panic!("one join: {calls:?}");
        };
        assert_eq!(
            (join.role, join.level.as_str(), join.group),
            (4, "nw_arena01", None)
        );
        let match_id = Uuid::from_u128(5);
        news(&mut world, QueueNewsKind::Popped { match_id, size: 2 });
        call(
            &mut world,
            nw_messages::GameModeClientMsg::AcceptMatch {
                header: participant_header(PLAYER),
                match_id: match_id.hyphenated().to_string(),
                flag: 1,
            },
        );
        let character = join.character;
        assert_eq!(
            world.take_queue_calls(),
            [QueueCall::Accept {
                character,
                match_id
            }]
        );
        let place = MatchPlace {
            match_id,
            instance: Uuid::from_u128(7),
            sim: crate::world::tests::slot("inst-1"),
            phase: 9,
            level: "nw_arena01".to_owned(),
            team: 1,
            place: 0,
        };
        assert_eq!(
            news(&mut world, QueueNewsKind::Ready(place)),
            [ServerMessage::GameMode(
                GameModeServerMsg::MatchmakingLoginRequested {
                    header: participant_header(PLAYER)
                }
            )]
        );
        call(
            &mut world,
            nw_messages::GameModeClientMsg::MatchmakingLoginConfirmed {
                header: participant_header(PLAYER),
            },
        );
        let now = crate::world::tests::NOW;
        crate::world::tests::tick(&mut world, now + 1);
        let out = crate::world::tests::tick(
            &mut world,
            now + 2 + super::super::PHASING_BEFORE_HANDOFF_MS,
        );
        let [start] = out.handoffs.as_slice() else {
            panic!("one handoff");
        };
        let stay = start.offer.progression.arena.stay.clone().expect("a stay");
        assert_eq!(stay.seat, Some(ArenaSeat { team: 1, place: 0 }));
        assert_eq!(
            (start.offer.position.x, start.offer.position.y),
            (940.5, 873.0)
        );
    }

    #[test]
    fn a_cancelled_match_keeps_the_queue_and_a_dropped_or_left_one_ends_it() {
        let mut world = open_world();
        queued(&mut world);
        world.take_queue_calls();
        let header = participant_header(PLAYER);
        news(
            &mut world,
            QueueNewsKind::Popped {
                match_id: Uuid::from_u128(5),
                size: 6,
            },
        );
        assert_eq!(
            news(&mut world, QueueNewsKind::Cancelled),
            [ServerMessage::GameMode(GameModeServerMsg::MatchCancelled {
                header
            })]
        );
        assert_eq!(
            news(&mut world, QueueNewsKind::Dropped),
            [ServerMessage::LeftGameModeQueue(LeftGameModeQueueMsg::of(
                header,
                nw_formats::objectstream::lowercase_crc32("Arena3v3"),
            ))]
        );
        queued(&mut world);
        world.take_queue_calls();
        let entity = world.player_by_number(PLAYER).expect("player");
        assert!(world.leave_queue(entity));
        let character = world.world.get::<Player>(entity).expect("player").character;
        assert_eq!(world.take_queue_calls(), [QueueCall::Leave { character }]);
    }

    #[test]
    fn an_outpost_rush_join_queues_its_mode_and_its_pop_waits_for_the_invite() {
        let mut world = crate::world::tests::world_with_spawns(Vec::new());
        world.content = std::sync::Arc::new(crate::player_content::PlayerContent {
            instances: nw_content::instances::InstanceCatalog::build([
                super::super::outpost_rush::tests::outpost_rush(),
            ]),
            ..crate::player_content::PlayerContent::default()
        });
        crate::world::tests::join(&mut world, PLAYER, 100.0);
        let header = participant_header(PLAYER);
        // Retail `OPR_TEST3` 12.510 s: 6254 `01 3116 0001 00`, answered with 6295.
        let answers = call(
            &mut world,
            nw_messages::GameModeClientMsg::JoinQueueForActivities {
                header,
                activities: vec![nw_messages::QueueActivity {
                    activity: OUTPOST_RUSH_ACTIVITY,
                    extra: 1,
                    flag: 0,
                }],
            },
        );
        assert_eq!(
            answers,
            [ServerMessage::GameMode(
                GameModeServerMsg::direct_role_selection(header, OUTPOST_RUSH_ACTIVITY, 1)
            )]
        );
        for role in [1, 3] {
            call(
                &mut world,
                nw_messages::GameModeClientMsg::SetMatchmakingRole { header, role },
            );
        }
        let calls = world.take_queue_calls();
        let [QueueCall::Join(join)] = calls.as_slice() else {
            panic!("one join: {calls:?}");
        };
        assert_eq!(
            (join.game_mode.as_str(), join.level.as_str()),
            (
                nw_content::instances::OUTPOST_RUSH_GAME_MODE,
                "nw_opr_004_trench"
            )
        );
        let entity = world.player_by_number(PLAYER).expect("player");
        let character = join.character;
        world.queue_news(QueueNews {
            character,
            game_mode: nw_content::instances::OUTPOST_RUSH_GAME_MODE.to_owned(),
            kind: QueueNewsKind::Popped {
                match_id: Uuid::from_u128(5),
                size: 40,
            },
        });
        let proposal = world
            .world
            .get::<Player>(entity)
            .expect("player")
            .queue
            .proposal;
        assert_eq!(
            proposal.map(|proposal| proposal.popped_ms),
            Some(None),
            "the invite comes from the director, not a timer"
        );
    }

    /// The retail `CaptureTheFlag` mode on `NW_CTF_003_Long` (made from its rows).
    pub(in crate::world) fn capture_the_flag() -> nw_content::instances::InstanceMode {
        use nw_content::instances::{InstanceMap, Teleport};
        use nw_formats::objectstream::lowercase_crc32;
        let map = |folder: &str,
                   name: &str,
                   frame: [f32; 4],
                   teleports: [([f32; 3], f32); 2],
                   id: &str| {
            InstanceMap {
                folder: folder.to_owned(),
                map_name: name.to_owned(),
                coatlicue_path: format!("coatlicue/{name}"),
                frame,
                teleports: teleports
                    .into_iter()
                    .map(|(position, yaw_deg)| Teleport { position, yaw_deg })
                    .collect(),
                formation: Vec::new(),
                map_crc: lowercase_crc32(id),
            }
        };
        let long = map(
            "nw_ctf_003_long",
            "NW_CTF_003_Long",
            [864.0, 864.0, 320.0, 288.0],
            [
                ([1087.669, 1097.134, 190.888], 150.0),
                ([1005.846, 955.411, 189.979], 330.0),
            ],
            "CTF_003_Long",
        );
        let wide = map(
            "nw_ctf_002_wide",
            "NW_CTF_002_Wide",
            [632.0, 1024.0, 384.0, 288.0],
            [([854.1, 1263.8, 84.4], 180.0), ([854.4, 1113.2, 84.2], 0.0)],
            "CTF_002_Wide",
        );
        nw_content::instances::InstanceMode {
            id: nw_content::instances::CAPTURE_THE_FLAG_GAME_MODE.to_owned(),
            crc: lowercase_crc32(nw_content::instances::CAPTURE_THE_FLAG_GAME_MODE),
            kind: InstanceKind::CaptureTheFlag,
            map: long.clone(),
            capacity: nw_content::instances::CAPTURE_THE_FLAG_MATCH_PLAYERS,
            min_group: 0,
            required_level: Some(60),
            remote_entry: false,
            respawns: false,
            mutable: false,
            timeout_seconds: None,
            victory_delay_seconds: None,
            items_removed_on_exit: vec!["OutpostRushOnly".to_owned()],
            required_item_classes: Vec::new(),
            entry_achievement: None,
            loot_tags: vec!["OutpostRush".to_owned()],
            container_level: None,
            counter: nw_content::instances::EntryCounter::Uncounted,
            game_mode_index: nw_content::instances::NO_INDEX,
            generated: false,
            rotation: vec![long, wide],
            rotation_span_seconds: Some(3600),
        }
    }

    #[test]
    fn a_capture_the_flag_join_queues_with_activity_four_and_its_pop_waits_for_the_invite() {
        assert_eq!(queued_activity(InstanceKind::CaptureTheFlag), 4);
        assert_eq!(queued_activity(InstanceKind::OutpostRush), 0);
        assert_eq!(queued_activity(InstanceKind::Arena), 2);
        let mut world = crate::world::tests::world_with_spawns(Vec::new());
        world.content = std::sync::Arc::new(crate::player_content::PlayerContent {
            instances: nw_content::instances::InstanceCatalog::build([capture_the_flag()]),
            ..crate::player_content::PlayerContent::default()
        });
        crate::world::tests::join(&mut world, PLAYER, 100.0);
        let header = participant_header(PLAYER);
        // Retail `CTF_QueueAndJoin_PickUpSpeedHealthAndFlagThenDied` 27.657 s: 6254
        // `01 3016 0001 00`, answered with 6295 `01 3016 0001`.
        let answers = call(
            &mut world,
            nw_messages::GameModeClientMsg::JoinQueueForActivities {
                header,
                activities: vec![nw_messages::QueueActivity {
                    activity: CAPTURE_THE_FLAG_ACTIVITY,
                    extra: 1,
                    flag: 0,
                }],
            },
        );
        assert_eq!(
            answers,
            [ServerMessage::GameMode(
                GameModeServerMsg::direct_role_selection(header, CAPTURE_THE_FLAG_ACTIVITY, 1)
            )]
        );
        for role in [1, 3] {
            call(
                &mut world,
                nw_messages::GameModeClientMsg::SetMatchmakingRole { header, role },
            );
        }
        let calls = world.take_queue_calls();
        let [QueueCall::Join(join)] = calls.as_slice() else {
            panic!("one join: {calls:?}");
        };
        assert_eq!(
            join.game_mode,
            nw_content::instances::CAPTURE_THE_FLAG_GAME_MODE
        );
        let entity = world.player_by_number(PLAYER).expect("player");
        world.queue_news(QueueNews {
            character: join.character,
            game_mode: nw_content::instances::CAPTURE_THE_FLAG_GAME_MODE.to_owned(),
            kind: QueueNewsKind::Popped {
                match_id: Uuid::from_u128(6),
                size: nw_content::instances::CAPTURE_THE_FLAG_MATCH_PLAYERS,
            },
        });
        let queue = &world.world.get::<Player>(entity).expect("player").queue;
        assert_eq!(
            queue.queued.as_ref().map(|queued| queued.match_size),
            Some(CAPTURE_THE_FLAG_POPPED_ENTRY),
            "the retail entry holds 10 after the pop"
        );
        assert_eq!(
            queue.proposal.map(|proposal| proposal.popped_ms),
            Some(None),
            "the invite comes from the director, not a timer"
        );
    }

    #[test]
    fn a_barred_player_and_another_mode_are_refused() {
        let mut world = open_world();
        let header = participant_header(PLAYER);
        let entity = world.player_by_number(PLAYER).expect("player");
        let crc = nw_formats::objectstream::lowercase_crc32("Arena3v3");
        if let Some(mut player) = world.world.get_mut::<Player>(entity) {
            player.arena.bar_queue(crc, u64::MAX);
        }
        let refused = [ServerMessage::GameMode(
            GameModeServerMsg::QueueGroupRemoved { header },
        )];
        for activity in [ARENA_ACTIVITY, OUTPOST_RUSH_ACTIVITY] {
            assert_eq!(
                call(
                    &mut world,
                    nw_messages::GameModeClientMsg::JoinQueueForActivities {
                        header,
                        activities: vec![nw_messages::QueueActivity {
                            activity,
                            extra: 1,
                            flag: 0,
                        }],
                    },
                ),
                refused
            );
        }
        assert_eq!(
            call(
                &mut world,
                nw_messages::GameModeClientMsg::CancelRoleSelection { header }
            ),
            [ServerMessage::GameMode(
                GameModeServerMsg::RoleSelectionCanceled { header }
            )]
        );
    }

    #[test]
    fn a_random_expedition_join_queues_and_moves_into_an_expedition() {
        let mut world = crate::world::tests::world_with_spawns(Vec::new());
        let expedition = nw_content::instances::InstanceMode {
            id: "DungeonAmrine".to_owned(),
            crc: nw_formats::objectstream::lowercase_crc32("DungeonAmrine"),
            kind: InstanceKind::Expedition,
            capacity: 5,
            min_group: 1,
            required_level: Some(25),
            remote_entry: true,
            map: InstanceMap {
                map_name: "DungeonAmrine".to_owned(),
                folder: "nw_dungeon_windsward_00".to_owned(),
                coatlicue_path: "coatlicue\\nw_dungeon_windsward_00".to_owned(),
                frame: [0.0, 0.0, 1000.0, 1000.0],
                map_crc: nw_formats::objectstream::lowercase_crc32("DungeonAmrine"),
                teleports: vec![Teleport {
                    position: [120.0, 240.0, 10.0],
                    yaw_deg: 0.0,
                }],
                formation: vec![[0.0, 0.0]],
            },
            respawns: true,
            mutable: false,
            timeout_seconds: None,
            victory_delay_seconds: None,
            items_removed_on_exit: Vec::new(),
            required_item_classes: Vec::new(),
            entry_achievement: None,
            loot_tags: Vec::new(),
            container_level: None,
            counter: nw_content::instances::EntryCounter::Uncounted,
            game_mode_index: nw_content::instances::NO_INDEX,
            generated: false,
            rotation: Vec::new(),
            rotation_span_seconds: None,
        };
        // An expedition with no retail run (no script) is never the random pick.
        let unscripted = nw_content::instances::InstanceMode {
            id: "DungeonDunwood02".to_owned(),
            crc: nw_formats::objectstream::lowercase_crc32("DungeonDunwood02"),
            map: InstanceMap {
                folder: "nw_dungeon_dunwood_02".to_owned(),
                ..expedition.map.clone()
            },
            ..expedition.clone()
        };
        world.content = std::sync::Arc::new(crate::player_content::PlayerContent {
            instances: nw_content::instances::InstanceCatalog::build([expedition, unscripted]),
            ..crate::player_content::PlayerContent::default()
        });
        crate::world::tests::join(&mut world, PLAYER, 100.0);
        let header = participant_header(PLAYER);
        // Retail `ledger-626852fecd022451` 261.870 s: 6322 `07 00 01` -> 6295 with 12 activities.
        let answers = call(
            &mut world,
            nw_messages::GameModeClientMsg::JoinQueueForRandomActivities {
                header,
                activity_type: RANDOM_DUNGEON_ACTIVITY_TYPE,
                difficulty: 0,
                fill: true,
            },
        );
        assert_eq!(
            answers,
            [ServerMessage::GameMode(
                GameModeServerMsg::StartMatchmakingRoleSelection {
                    header,
                    activities: RANDOM_REGULAR_EXPEDITION_ACTIVITIES.to_vec(),
                    activity_type: RANDOM_DUNGEON_ACTIVITY_TYPE,
                    is_random: true,
                    fill: true,
                }
            )]
        );
        for role in [1, 3] {
            call(
                &mut world,
                nw_messages::GameModeClientMsg::SetMatchmakingRole { header, role },
            );
        }
        let calls = world.take_queue_calls();
        let [QueueCall::Join(join)] = calls.as_slice() else {
            panic!("one join: {calls:?}");
        };
        assert_eq!(
            (
                join.game_mode.as_str(),
                join.level.as_str(),
                join.role,
                join.fill
            ),
            (RANDOM_DUNGEON_GAME_MODE, "nw_dungeon_windsward_00", 3, true)
        );
        let match_id = Uuid::from_u128(99);
        world.queue_news(QueueNews {
            character: join.character,
            game_mode: RANDOM_DUNGEON_GAME_MODE.to_owned(),
            kind: QueueNewsKind::Popped { match_id, size: 5 },
        });
        let place = MatchPlace {
            match_id,
            instance: Uuid::from_u128(100),
            sim: crate::world::tests::slot("inst-amrine"),
            phase: 11,
            level: "nw_dungeon_windsward_00".to_owned(),
            team: 0,
            place: 0,
        };
        world.queue_news(QueueNews {
            character: join.character,
            game_mode: RANDOM_DUNGEON_GAME_MODE.to_owned(),
            kind: QueueNewsKind::Ready(place),
        });
        let sent = world.take_messages();
        assert!(
            crate::world::tests::messages_to(&sent, PLAYER)
                .iter()
                .any(|msg| matches!(
                    msg,
                    ServerMessage::GameMode(GameModeServerMsg::MatchmakingLoginRequested { .. })
                ))
        );
        call(
            &mut world,
            nw_messages::GameModeClientMsg::MatchmakingLoginConfirmed { header },
        );
        let now = crate::world::tests::NOW;
        crate::world::tests::tick(&mut world, now + 1);
        let out = crate::world::tests::tick(
            &mut world,
            now + 2 + super::super::PHASING_BEFORE_HANDOFF_MS,
        );
        let [start] = out.handoffs.as_slice() else {
            panic!("one handoff into expedition");
        };
        // Game VM 2026-11-28: with an arena seat the expedition's instance took the player
        // into an arena match, and its participant state named no expedition.
        let stay = start.offer.progression.arena.stay.clone().expect("a stay");
        assert_eq!(stay.seat, None, "an expedition has no arena seat");
        assert_eq!(
            (start.offer.position.x, start.offer.position.y),
            (120.0, 240.0)
        );
    }
}
