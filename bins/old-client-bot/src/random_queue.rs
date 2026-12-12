// SPDX-License-Identifier: AGPL-3.0-or-later
//! The random expedition check of `old-client-bot systems --check random-queue`: five bots queue
//! alone for a random regular expedition as the client does (the sim's `queue` module text) and
//! go into the expedition the world director's match gives them.
//!
//! Each bot leaves a group of an earlier run, opens the queue screen (6211) and joins the
//! random queue (6322 `07 00 01`, Observed `ledger-626852fecd022451` 261.870 s), answered with a
//! random role selection (6295 activity type 7). After its two role picks (6272) its own
//! participant state (3312) queues it for `"Dungeon"` with activity 7. The director forms a
//! party of five (`[instances.random_dungeon] match_size`, 5 by default), the bots accept the
//! pop (5741 with 946, answered with 5449), sign in (5450) and move into one expedition; the
//! report names it. Each bot then tells the others its expedition, and every bot must name the
//! same one. At the end each bot leaves the instance (926) and is back in the open world.

use std::sync::Arc;

use nw_content::instances::{InstanceCatalog, InstanceKind};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::GameModeClientMsg;
use nw_messages::GameModeServerMsg;
use nw_messages::game_mode::RANDOM_DUNGEON_ACTIVITY_TYPE;

use crate::activity::{
    Proof, STEP_WAIT, Step, leave_trial_steps, matchmaking_shows, participant_call,
    queued_entry_steps, step,
};
use crate::group::{GroupSeat, leave_group_step};
use crate::rep::Received;
use crate::systems::{OTHER_BOT_WAIT, SystemsBoard, SystemsData};

/// The bots of the check: one party of the director's random expedition match (its
/// `RANDOM_DUNGEON_PLAYERS`, Observed: 5).
pub const RANDOM_QUEUE_BOTS: usize = 5;
/// The game mode of the random queue (Observed: `queuingForGameModes` `0x3ffa_1f90`).
const RANDOM_QUEUE_MODE: &str = "Dungeon";
/// The difficulty and the fill of a random regular expedition join (Observed: `07 00 01`).
const REGULAR_DIFFICULTY: u8 = 0;
const FILL: bool = true;
/// The start of the board key of each bot's expedition; the seat number follows.
const KEY_EXPEDITION: &str = "random expedition of seat";

/// What the first random role selection (6295) among `messages` says: `Ok` for a random one of
/// activity type 7, else why not; `None` before one came.
fn role_selection(messages: &[Received]) -> Option<Result<(), String>> {
    messages.iter().find_map(|received| {
        let index = received.envelope.type_index()?;
        match GameModeServerMsg::decode(index, &received.envelope.body) {
            Ok(GameModeServerMsg::StartMatchmakingRoleSelection {
                activity_type,
                is_random,
                ..
            }) => Some(
                if is_random && activity_type == RANDOM_DUNGEON_ACTIVITY_TYPE {
                    Ok(())
                } else {
                    Err(format!(
                        "the role selection (6295) has activity type {activity_type}, random \
                         {is_random}"
                    ))
                },
            ),
            Ok(GameModeServerMsg::QueueGroupRemoved { .. }) => Some(Err(
                "the server refused the join (QueueGroupRemoved)".to_owned(),
            )),
            Ok(_) | Err(_) => None,
        }
    })
}

/// The expedition among `expeditions` (CRC and id) that `active` (the own participant state's
/// game modes) names.
pub fn expedition_in<'a>(expeditions: &'a [(u32, String)], active: &[u32]) -> Option<&'a str> {
    expeditions
        .iter()
        .find(|(crc, _)| active.contains(crc))
        .map(|(_, id)| id.as_str())
}

/// The other bots' expeditions on `board` differ from `own`: the first one that does, or `None`
/// once every one of the `bots` named its own and all are `own`; `Some(None)` while one has not.
fn other_expedition(board: &SystemsBoard, bots: usize, own: &str) -> Option<Option<String>> {
    for seat in 0..bots {
        match board.get(&format!("{KEY_EXPEDITION} {seat}")) {
            None => return Some(None),
            Some(mode) if mode != own => return Some(Some(mode)),
            Some(_) => {}
        }
    }
    None
}

/// The steps of the bot of `seat` in the random expedition check (module text), or what the
/// content lacks.
///
/// # Errors
///
/// Names the content that has no expedition.
pub fn random_queue_steps(seat: &GroupSeat, data: &SystemsData<'_>) -> Result<Vec<Step>, String> {
    let expeditions: Vec<(u32, String)> = InstanceCatalog::from_tables(data.activity.tables)
        .modes()
        .filter(|mode| mode.kind == InstanceKind::Expedition)
        .map(|mode| (mode.crc, mode.id.clone()))
        .collect();
    if expeditions.is_empty() {
        return Err("the content has no expedition game mode".to_owned());
    }
    let queue_crc = lowercase_crc32(RANDOM_QUEUE_MODE);
    let join = step(
        "join the random expedition queue (6322)",
        vec![participant_call(|header| {
            GameModeClientMsg::JoinQueueForRandomActivities {
                header,
                activity_type: RANDOM_DUNGEON_ACTIVITY_TYPE,
                difficulty: REGULAR_DIFFICULTY,
                fill: FILL,
            }
        })],
        Proof::Check(
            Box::new(|sight| role_selection(sight.messages)),
            "a random role selection (6295 activity type 7)".to_owned(),
        ),
        STEP_WAIT,
    );
    let queued = matchmaking_shows(
        move |matchmaking| {
            matchmaking.queuing.contains(&queue_crc)
                && matchmaking.activity == Some(RANDOM_DUNGEON_ACTIVITY_TYPE)
        },
        "the own participant state (3312) queues for Dungeon with activity 7",
    );
    let known = expeditions.clone();
    let arrived = Proof::Noted(
        Box::new(move |sight| {
            expedition_in(&known, &sight.matchmaking.active).map(|id| Ok(id.to_owned()))
        }),
        "an expedition in the own participant state".to_owned(),
    );
    let mut steps = vec![leave_group_step("leave the group of an earlier run")];
    steps.extend(queued_entry_steps(
        join,
        queued,
        "a random expedition",
        arrived,
    ));
    let board = Arc::clone(&data.board);
    let own_key = format!("{KEY_EXPEDITION} {}", seat.number());
    let bots = seat.size();
    steps.push(step(
        "every bot of the match is in the same expedition",
        Vec::new(),
        Proof::Check(
            Box::new(move |sight| {
                let own = expedition_in(&expeditions, &sight.matchmaking.active)?;
                board.post(&own_key, own.to_owned());
                match other_expedition(&board, bots, own) {
                    Some(None) => None,
                    Some(Some(other)) => {
                        Some(Err(format!("another bot is in {other}, this one in {own}")))
                    }
                    None => Some(Ok(())),
                }
            }),
            "each bot's expedition on the check's board".to_owned(),
        ),
        OTHER_BOT_WAIT,
    ));
    steps.extend(leave_trial_steps());
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AMRINE: u32 = 0x0000_0001;
    const STARSTONE: u32 = 0x0000_0002;
    const OTHER_MODE: u32 = 0x0000_0003;

    fn expeditions() -> Vec<(u32, String)> {
        vec![
            (AMRINE, "DungeonAmrine".to_owned()),
            (STARSTONE, "DungeonStarstone".to_owned()),
        ]
    }

    #[test]
    fn the_expedition_comes_from_the_active_game_modes() {
        let known = expeditions();
        assert_eq!(
            expedition_in(&known, &[OTHER_MODE, STARSTONE]),
            Some("DungeonStarstone")
        );
        assert_eq!(expedition_in(&known, &[OTHER_MODE]), None);
    }

    #[test]
    fn every_bot_must_name_the_same_expedition() {
        const BOTS: usize = 2;
        let board = SystemsBoard::default();
        board.post(&format!("{KEY_EXPEDITION} 0"), "DungeonAmrine".to_owned());
        assert_eq!(
            other_expedition(&board, BOTS, "DungeonAmrine"),
            Some(None),
            "the second bot has not told its expedition"
        );
        board.post(
            &format!("{KEY_EXPEDITION} 1"),
            "DungeonStarstone".to_owned(),
        );
        assert_eq!(
            other_expedition(&board, BOTS, "DungeonAmrine"),
            Some(Some("DungeonStarstone".to_owned()))
        );
        board.post(&format!("{KEY_EXPEDITION} 1"), "DungeonAmrine".to_owned());
        assert_eq!(other_expedition(&board, BOTS, "DungeonAmrine"), None);
    }
}
