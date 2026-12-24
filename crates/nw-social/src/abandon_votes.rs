// SPDX-License-Identifier: AGPL-3.0-or-later
//! The vote to leave a match: a member of a match's raid starts it (6305), every member hears of
//! it (6303), the members answer it (6291), and a vote that passes (6304) closes the match.
//!
//! Observed (`CAP-0029` 1794131834443 ms, `CAP-0092` 1794131841886 ms):
//!
//! - The 6303 comes 0.17 s after the 6305, to the starter too, with an end 30 s after the start.
//! - The starter's groups state (1994) sets `nextEligibleAbandonGameModeVoteTime` to 600 s after
//!   the start; the state that comes with the result sets it to 0.
//! - The 6304 [`ABANDON_VOTE_PASSED`] comes with the second yes, and the match closes 10.0 s
//!   later. The sim that runs the match closes it ([`nw_bus::SocialDeliveries::abandoned_runs`]).
//!
//! Inferred: the starter's vote is a yes; the vote passes once more than half of the members
//! said yes, as a kick vote does (the client's
//! `javelin.require-unanimous-vote-abandon-game-mode` default is false); a member's first vote
//! stands; a member that left the raid has no vote.
//!
//! Unknown: the 6304 numbers but [`ABANDON_VOTE_PASSED`]. A vote that runs out and a refused call
//! end without a 6304.

use std::collections::BTreeMap;

use nw_messages::social::SocialPush;
use nw_messages::social::group_calls::{ABANDON_VOTE_PASSED, AbandonPush};
use nw_messages::social::raid_data::RAID_TYPE_GAME_MODE;
use uuid::Uuid;

use crate::effects::Effect;
use crate::player_raids::{refused, server_time_ns};
use crate::world::SocialWorld;

/// How long a vote stays open (Observed, module doc).
pub(crate) const ABANDON_VOTE_MS: u64 = 30_000;
/// The shortest time between two votes that one player starts (Observed, module doc).
pub(crate) const ABANDON_VOTE_COOLDOWN_MS: u64 = 600_000;
/// The next vote time of a player that may start one now (Observed, module doc).
const MAY_START_NOW_MS: u64 = 0;

/// An open vote to leave a match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AbandonVote {
    starter: Uuid,
    /// When it ends, Unix milliseconds.
    ends_ms: u64,
    /// Each voter's vote so far (`true` leaves); the starter's is a yes.
    votes: BTreeMap<Uuid, bool>,
}

impl SocialWorld {
    /// 6305: `character` starts the vote to leave its match (module doc). Refused outside a
    /// match's raid, while the raid votes, and before the player's next vote time.
    pub(crate) fn start_abandon_vote(&mut self, character: Uuid, now_ms: u64) {
        let Some((raid, members)) = self.match_raid(character) else {
            refused();
            return;
        };
        let waits = self
            .next_abandon_votes
            .get(&character)
            .is_some_and(|next_ms| now_ms < *next_ms);
        if waits || self.abandon_votes.contains_key(&raid) {
            refused();
            return;
        }
        let ends_ms = now_ms.saturating_add(ABANDON_VOTE_MS);
        self.abandon_votes.insert(
            raid,
            AbandonVote {
                starter: character,
                ends_ms,
                votes: BTreeMap::from([(character, true)]),
            },
        );
        self.next_abandon_votes
            .insert(character, now_ms.saturating_add(ABANDON_VOTE_COOLDOWN_MS));
        self.touch(character);
        let push = AbandonPush::Started {
            starter: character.hyphenated().to_string(),
            end_ns: server_time_ns(ends_ms),
        };
        self.push(&members, SocialPush::Abandon(push));
        self.settle_abandon_vote(raid);
    }

    /// 6291: the vote `leave` of `character` in the open vote of its match (module doc).
    pub(crate) fn cast_abandon_vote(&mut self, character: Uuid, leave: bool, now_ms: u64) {
        let open = self.match_raid(character).and_then(|(raid, _)| {
            self.abandon_votes
                .get_mut(&raid)
                .filter(|vote| now_ms < vote.ends_ms && !vote.votes.contains_key(&character))
                .map(|vote| (raid, vote))
        });
        let Some((raid, vote)) = open else {
            refused();
            return;
        };
        vote.votes.insert(character, leave);
        self.settle_abandon_vote(raid);
    }

    /// Settles the open votes, whose voters may have left, and ends those whose time ran out at
    /// Unix ms `now_ms`.
    pub(crate) fn end_due_abandon_votes(&mut self, now_ms: u64) {
        let open: Vec<[u8; 16]> = self.abandon_votes.keys().copied().collect();
        for raid in open {
            self.settle_abandon_vote(raid);
        }
        self.abandon_votes.retain(|_, vote| now_ms < vote.ends_ms);
    }

    /// When `character` may start its next vote on the server clock (0: now); `None` when it
    /// started none.
    pub(crate) fn next_abandon_vote_ns(&self, character: Uuid) -> Option<u64> {
        self.next_abandon_votes
            .get(&character)
            .map(|next_ms| server_time_ns(*next_ms))
    }

    /// The match's raid of `character` with its members; `None` outside one.
    fn match_raid(&self, character: Uuid) -> Option<([u8; 16], Vec<Uuid>)> {
        let (raid, _) = self.raid_seat(character)?;
        (raid.spec.kind == RAID_TYPE_GAME_MODE).then(|| {
            let members = raid.seats.iter().map(|(member, _)| *member).collect();
            (raid.spec.entity, members)
        })
    }

    /// Ends the vote of `raid` once it passed (module doc): the members get the 6304, the
    /// starter may start a vote again, and the sims of the members close the match. A vote whose
    /// raid ended goes without a word.
    fn settle_abandon_vote(&mut self, raid: [u8; 16]) {
        let Some(known) = self.raids.get(&raid) else {
            self.abandon_votes.remove(&raid);
            return;
        };
        let voters: Vec<Uuid> = known.seats.iter().map(|(member, _)| *member).collect();
        let Some(vote) = self.abandon_votes.get(&raid) else {
            return;
        };
        let yes = voters
            .iter()
            .filter(|voter| vote.votes.get(voter) == Some(&true))
            .count();
        // Inferred: a majority, as a kick vote's (module doc).
        if yes * 2 <= voters.len() {
            return;
        }
        let starter = vote.starter;
        self.abandon_votes.remove(&raid);
        self.next_abandon_votes.insert(starter, MAY_START_NOW_MS);
        self.touch(starter);
        self.push(
            &voters,
            SocialPush::Abandon(AbandonPush::Result(ABANDON_VOTE_PASSED)),
        );
        let mut sims = Vec::new();
        for voter in &voters {
            let online = self
                .people
                .get(voter)
                .and_then(|person| person.online.as_ref());
            if let Some(online) = online
                && !sims.contains(&online.sim)
            {
                sims.push(online.sim.clone());
            }
        }
        self.out.extend(
            sims.into_iter()
                .map(|sim| Effect::RunAbandoned { sim, raid }),
        );
    }
}

#[cfg(test)]
mod tests {
    use nw_bus::{LeaveReason, SocialInput};
    use nw_messages::social::group_calls::{
        ABANDON_RESULT_TYPE_INDEX, ABANDON_VOTE_STARTED_TYPE_INDEX, CAST_ABANDON_VOTE_TYPE_INDEX,
        START_ABANDON_VOTE_TYPE_INDEX,
    };
    use nw_messages::social::raid_data::RAID_TYPE_WAR;

    use super::*;
    use crate::player_raids::tests::groups_state;
    use crate::raids::tests::raid_spec;
    use crate::world::tests::{NOW_MS, call, character, join, pushes, sim, world};

    const ON: &str = "sim-1";

    /// A world with characters 1 to `count` online in one raid of type `kind`.
    fn in_raid(count: u128, kind: u8) -> SocialWorld {
        let mut world = world();
        for number in 1..=count {
            join(&mut world, number, &format!("P{number}"), ON);
            let input = SocialInput::RaidJoin {
                character: character(number),
                raid: raid_spec(kind),
                group: 0,
            };
            world.input(&sim(ON), input, NOW_MS);
        }
        world
    }

    fn start(world: &mut SocialWorld, from: u128, now_ms: u64) -> Vec<Effect> {
        call(world, from, ON, START_ABANDON_VOTE_TYPE_INDEX, &[], now_ms)
    }

    fn cast(world: &mut SocialWorld, from: u128, leave: bool, now_ms: u64) -> Vec<Effect> {
        let args = [u8::from(leave)];
        call(world, from, ON, CAST_ABANDON_VOTE_TYPE_INDEX, &args, now_ms)
    }

    fn started(effects: &[Effect]) -> Vec<(Vec<Uuid>, SocialPush)> {
        pushes(effects, ABANDON_VOTE_STARTED_TYPE_INDEX)
    }

    fn passed(effects: &[Effect]) -> bool {
        !pushes(effects, ABANDON_RESULT_TYPE_INDEX).is_empty()
    }

    /// The next vote time that `effects` give `number`'s own groups state.
    fn next_vote(effects: &[Effect], number: u128) -> Option<u64> {
        groups_state(effects, character(number))?.next_abandon_vote_ns
    }

    #[test]
    fn a_majority_of_yes_ends_the_match_for_its_raid() {
        let members = [character(1), character(2), character(3)];
        let mut world = in_raid(3, RAID_TYPE_GAME_MODE);
        let effects = start(&mut world, 1, NOW_MS);
        assert_eq!(
            started(&effects),
            [(
                members.to_vec(),
                SocialPush::Abandon(AbandonPush::Started {
                    starter: character(1).hyphenated().to_string(),
                    end_ns: server_time_ns(NOW_MS + ABANDON_VOTE_MS),
                })
            )]
        );
        assert_eq!(
            next_vote(&effects, 1),
            Some(server_time_ns(NOW_MS + ABANDON_VOTE_COOLDOWN_MS))
        );
        assert!(!passed(&effects), "one yes of three");
        assert!(!passed(&cast(&mut world, 1, true, NOW_MS)), "a second vote");
        let effects = cast(&mut world, 2, true, NOW_MS);
        assert_eq!(
            pushes(&effects, ABANDON_RESULT_TYPE_INDEX),
            [(
                members.to_vec(),
                SocialPush::Abandon(AbandonPush::Result(ABANDON_VOTE_PASSED))
            )]
        );
        assert_eq!(next_vote(&effects, 1), Some(0));
        let closed: Vec<&Effect> = effects
            .iter()
            .filter(|effect| matches!(effect, Effect::RunAbandoned { .. }))
            .collect();
        assert_eq!(
            closed,
            [&Effect::RunAbandoned {
                sim: sim(ON),
                raid: raid_spec(RAID_TYPE_GAME_MODE).entity
            }],
            "its sim once"
        );
    }

    #[test]
    fn a_vote_that_runs_out_ends_without_a_result_and_its_starter_waits() {
        let mut world = in_raid(3, RAID_TYPE_GAME_MODE);
        start(&mut world, 1, NOW_MS);
        assert!(!passed(&cast(&mut world, 2, false, NOW_MS)));
        let again = start(&mut world, 3, NOW_MS);
        assert!(started(&again).is_empty(), "one vote at a time");
        let end_ms = NOW_MS + ABANDON_VOTE_MS;
        world.end_due_votes(end_ms - 1);
        assert!(!world.abandon_votes.is_empty());
        assert!(!passed(&world.end_due_votes(end_ms)));
        assert!(world.abandon_votes.is_empty());
        assert!(!passed(&cast(&mut world, 3, true, end_ms)), "too late");
        assert!(
            started(&start(&mut world, 1, end_ms)).is_empty(),
            "it waits"
        );
        assert_eq!(started(&start(&mut world, 3, end_ms)).len(), 1, "another");
        world.end_due_votes(end_ms + ABANDON_VOTE_MS);
        let next_ms = NOW_MS + ABANDON_VOTE_COOLDOWN_MS;
        assert_eq!(started(&start(&mut world, 1, next_ms)).len(), 1);
    }

    #[test]
    fn a_member_that_leaves_has_no_vote_any_more() {
        let mut world = in_raid(3, RAID_TYPE_GAME_MODE);
        start(&mut world, 1, NOW_MS);
        for number in 2..=3 {
            world.input(
                &sim(ON),
                SocialInput::Left {
                    character: character(number),
                    reason: LeaveReason::Logout,
                },
                NOW_MS,
            );
        }
        assert!(passed(&world.end_due_votes(NOW_MS + 1)), "one yes of one");
    }

    #[test]
    fn no_vote_starts_outside_a_match() {
        let mut alone = in_raid(0, RAID_TYPE_GAME_MODE);
        join(&mut alone, 1, "P1", ON);
        let mut war = in_raid(3, RAID_TYPE_WAR);
        for world in [&mut alone, &mut war] {
            assert!(started(&start(world, 1, NOW_MS)).is_empty());
            assert!(world.abandon_votes.is_empty());
        }
    }
}
