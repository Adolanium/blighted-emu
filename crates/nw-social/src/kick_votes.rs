// SPDX-License-Identifier: AGPL-3.0-or-later
//! The group kick vote: a member starts a vote to remove another member (3498), the others vote
//! (3499), and a member the vote kicks leaves the group with [`REMOVED_KICKED`].
//!
//! Observed (client build 25810808): the client's defaults (`FUN_14616d7b0`) set
//! `javelin.social.group-kick-enabled` to true and `javelin.social.group-kick-cooldown-ms` to
//! 600000, and `playerflyouthandler.luac` shows the vote on a group mate when the flag is on,
//! with the cooldown in its tooltip. The messages and
//! their `eGroupVoteKickError` values are in [`nw_messages::social::groups`];
//! `socialscreen.luac` shows the starter its own text and every other member a yes or no choice
//! until the vote's end time, and texts for the errors and for a vote that ended with the member
//! kept or timed out.
//!
//! Inferred (no capture holds a kick vote): the target gets no choice; the vote kicks once more
//! than half of the other members said yes (the starter's yes counted), keeps the member once
//! that can no longer happen, and times out otherwise (the client's
//! `javelin.require-unanimous-vote-abandon-game-mode` default is false, so a group vote needs no
//! one voice each); a vote lasts [`KICK_VOTE_MS`]; the cooldown counts per group, as the
//! convert-to-raid vote's. A start for a target outside the starter's group, or for itself, is
//! [`KICK_VOTE_INVALID_TARGET`].

use std::collections::HashMap;

use nw_messages::social::groups::{
    KICK_VOTE_ALREADY_VOTED, KICK_VOTE_IN_PROGRESS, KICK_VOTE_INVALID_TARGET, KICK_VOTE_KICKED,
    KICK_VOTE_NOT_IN_PROGRESS, KICK_VOTE_NOT_KICKED, KICK_VOTE_TIMED_OUT, KICK_VOTE_TOO_FREQUENT,
    REMOVED_KICKED,
};
use nw_messages::social::{CharacterRef, GroupPush, SocialPush};
use uuid::Uuid;

use crate::player_raids::{RAID_VOTE_MS, refused, server_time_ns};
use crate::world::SocialWorld;

/// How long a kick vote stays open (Inferred, module doc: the convert-to-raid vote's time; no
/// client file or remote config names one).
pub(crate) const KICK_VOTE_MS: u64 = RAID_VOTE_MS;
/// The shortest time between two kick vote starts of one group (Observed: the client default of
/// `javelin.social.group-kick-cooldown-ms`, module doc).
pub(crate) const KICK_VOTE_COOLDOWN_MS: u64 = 600_000;

/// An open kick vote of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KickVote {
    /// The member to kick.
    target: Uuid,
    /// When it ends, Unix milliseconds.
    ends_ms: u64,
    /// Each voter's vote so far (`true` is yes); the starter's is a yes.
    votes: HashMap<Uuid, bool>,
}

impl SocialWorld {
    /// 3498: `character` starts the vote to kick the member of UUID text `target` (module doc).
    /// A character in no group is refused; the errors go back in a 3457.
    pub(crate) fn initiate_kick_vote(&mut self, character: Uuid, target: &str, now_ms: u64) {
        let Some((group, members)) = self.group_members(character) else {
            refused();
            return;
        };
        let target = Uuid::parse_str(target)
            .ok()
            .filter(|target| *target != character && members.contains(target));
        let error = match target {
            None => Some(KICK_VOTE_INVALID_TARGET),
            Some(_) if self.kick_votes.contains_key(&group) => Some(KICK_VOTE_IN_PROGRESS),
            Some(_)
                if self
                    .kick_vote_starts
                    .get(&group)
                    .is_some_and(|last| now_ms < last.saturating_add(KICK_VOTE_COOLDOWN_MS)) =>
            {
                Some(KICK_VOTE_TOO_FREQUENT)
            }
            Some(_) => None,
        };
        let (Some(target), None) = (target, error) else {
            let push = GroupPush::InitiateKickVoteFailed {
                error: error.unwrap_or(KICK_VOTE_INVALID_TARGET),
            };
            self.push(&[character], SocialPush::Group(push));
            return;
        };
        self.kick_vote_starts.insert(group, now_ms);
        let ends_ms = now_ms.saturating_add(KICK_VOTE_MS);
        self.kick_votes.insert(
            group,
            KickVote {
                target,
                ends_ms,
                votes: HashMap::from([(character, true)]),
            },
        );
        let voters: Vec<Uuid> = members.into_iter().filter(|m| *m != target).collect();
        let push = GroupPush::KickVoteInitiated {
            initiator: CharacterRef(Some(*character.as_bytes())),
            target: CharacterRef(Some(*target.as_bytes())),
            ends_ns: server_time_ns(ends_ms),
        };
        self.push(&voters, SocialPush::Group(push));
        self.settle_kick_vote(group, false);
    }

    /// 3499: the kick vote `accept` of `character` (module doc). No open vote it may answer gets
    /// a 1151 [`KICK_VOTE_NOT_IN_PROGRESS`], a second vote a 1151 [`KICK_VOTE_ALREADY_VOTED`].
    pub(crate) fn vote_kick(&mut self, character: Uuid, accept: bool, now_ms: u64) {
        let group = self.group_members(character).map(|(group, _)| group);
        let error = match group.and_then(|group| self.kick_votes.get_mut(&group)) {
            None => Some(KICK_VOTE_NOT_IN_PROGRESS),
            Some(vote) if now_ms >= vote.ends_ms || vote.target == character => {
                Some(KICK_VOTE_NOT_IN_PROGRESS)
            }
            Some(vote) if vote.votes.contains_key(&character) => Some(KICK_VOTE_ALREADY_VOTED),
            Some(vote) => {
                vote.votes.insert(character, accept);
                None
            }
        };
        match (error, group) {
            (Some(error), _) => {
                let push = GroupPush::SubmitKickVoteFailed { error };
                self.push(&[character], SocialPush::Group(push));
            }
            (None, Some(group)) => self.settle_kick_vote(group, false),
            (None, None) => {}
        }
    }

    /// Ends the kick votes whose time ran out at Unix ms `now_ms`.
    pub(crate) fn end_due_kick_votes(&mut self, now_ms: u64) {
        let due: Vec<Uuid> = self
            .kick_votes
            .iter()
            .filter(|(_, vote)| now_ms >= vote.ends_ms)
            .map(|(group, _)| *group)
            .collect();
        for group in due {
            self.settle_kick_vote(group, true);
        }
    }

    /// Ends the kick vote of `group` once it is decided or its time ran out (`timed_out`), as
    /// the module doc says: the voters get the 3458 and a kicked target leaves the group. A vote
    /// whose group or target left goes without a word.
    fn settle_kick_vote(&mut self, group: Uuid, timed_out: bool) {
        let Some(vote) = self.kick_votes.get(&group) else {
            return;
        };
        let target = vote.target;
        let Some(voters) = self
            .groups
            .get(&group)
            .filter(|known| known.members.contains(&target))
            .map(|known| {
                known
                    .members
                    .iter()
                    .copied()
                    .filter(|member| *member != target)
                    .collect::<Vec<Uuid>>()
            })
        else {
            self.kick_votes.remove(&group);
            return;
        };
        let count = |wanted: bool| {
            voters
                .iter()
                .filter(|voter| vote.votes.get(voter) == Some(&wanted))
                .count()
        };
        let (yes, no) = (count(true), count(false));
        let result = if yes * 2 > voters.len() {
            KICK_VOTE_KICKED
        } else if (voters.len() - no) * 2 <= voters.len() {
            KICK_VOTE_NOT_KICKED
        } else if timed_out {
            KICK_VOTE_TIMED_OUT
        } else {
            return;
        };
        self.kick_votes.remove(&group);
        let push = GroupPush::KickVoteEnded { result };
        self.push(&voters, SocialPush::Group(push));
        if result == KICK_VOTE_KICKED {
            self.remove_from_group(target, REMOVED_KICKED);
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::social::groups::{
        INITIATE_KICK_VOTE_FAILED_TYPE_INDEX, KICK_VOTE_ANSWER_TYPE_INDEX,
        KICK_VOTE_ENDED_TYPE_INDEX, KICK_VOTE_INITIATED_TYPE_INDEX, KICK_VOTE_TYPE_INDEX,
        MEMBER_REMOVED_TYPE_INDEX, SUBMIT_KICK_VOTE_FAILED_TYPE_INDEX,
    };

    use super::*;
    use crate::player_raids::tests::{group_push, grouped, send};
    use crate::world::tests::{NOW_MS, character, text};

    fn start(world: &mut SocialWorld, from: u128, target: u128) -> Vec<crate::effects::Effect> {
        send(
            world,
            from,
            KICK_VOTE_TYPE_INDEX,
            &text(&character(target).hyphenated().to_string()),
        )
    }

    fn vote(world: &mut SocialWorld, from: u128, accept: bool) -> Vec<crate::effects::Effect> {
        send(
            world,
            from,
            KICK_VOTE_ANSWER_TYPE_INDEX,
            &[u8::from(accept)],
        )
    }

    #[test]
    fn a_majority_of_yes_kicks_the_member_and_the_target_gets_no_choice() {
        let mut world = grouped(4, 4);
        let group = world.people[&character(1)].group.expect("a group");
        let effects = start(&mut world, 1, 4);
        let started = group_push(&effects, KICK_VOTE_INITIATED_TYPE_INDEX);
        assert_eq!(
            started,
            [(
                vec![character(1), character(2), character(3)],
                GroupPush::KickVoteInitiated {
                    initiator: CharacterRef(Some(*character(1).as_bytes())),
                    target: CharacterRef(Some(*character(4).as_bytes())),
                    ends_ns: server_time_ns(NOW_MS + KICK_VOTE_MS),
                },
            )]
        );
        let effects = vote(&mut world, 4, true);
        assert_eq!(
            group_push(&effects, SUBMIT_KICK_VOTE_FAILED_TYPE_INDEX)[0].1,
            GroupPush::SubmitKickVoteFailed {
                error: KICK_VOTE_NOT_IN_PROGRESS
            },
            "the target does not vote"
        );
        let effects = vote(&mut world, 2, true);
        assert_eq!(
            group_push(&effects, KICK_VOTE_ENDED_TYPE_INDEX),
            [(
                vec![character(1), character(2), character(3)],
                GroupPush::KickVoteEnded {
                    result: KICK_VOTE_KICKED
                }
            )]
        );
        let removed = group_push(&effects, MEMBER_REMOVED_TYPE_INDEX);
        assert_eq!(
            removed,
            [(
                vec![character(1), character(2), character(3), character(4)],
                GroupPush::MemberRemoved {
                    character: CharacterRef(Some(*character(4).as_bytes())),
                    reason: REMOVED_KICKED,
                }
            )]
        );
        assert_eq!(world.people[&character(4)].group, None);
        assert_eq!(
            world.groups[&group].members,
            [character(1), character(2), character(3)]
        );
    }

    #[test]
    fn half_of_no_keeps_the_member_and_a_quiet_vote_times_out() {
        let mut world = grouped(5, 5);
        start(&mut world, 1, 5);
        let effects = vote(&mut world, 2, false);
        assert!(group_push(&effects, KICK_VOTE_ENDED_TYPE_INDEX).is_empty());
        let effects = vote(&mut world, 3, false);
        assert_eq!(
            group_push(&effects, KICK_VOTE_ENDED_TYPE_INDEX)[0].1,
            GroupPush::KickVoteEnded {
                result: KICK_VOTE_NOT_KICKED
            },
            "two of four say no: a majority of yes cannot come"
        );
        assert!(world.people[&character(5)].group.is_some());

        let mut world = grouped(5, 5);
        start(&mut world, 1, 5);
        let effects = world.end_due_votes(NOW_MS + KICK_VOTE_MS);
        assert_eq!(
            group_push(&effects, KICK_VOTE_ENDED_TYPE_INDEX)[0].1,
            GroupPush::KickVoteEnded {
                result: KICK_VOTE_TIMED_OUT
            }
        );
        assert!(world.kick_votes.is_empty());
    }

    #[test]
    fn a_bad_target_an_open_vote_a_cooldown_and_a_second_vote_are_refused() {
        let mut world = grouped(5, 4);
        let failed = |effects: &[crate::effects::Effect]| {
            group_push(effects, INITIATE_KICK_VOTE_FAILED_TYPE_INDEX)
                .into_iter()
                .map(|(_, push)| push)
                .collect::<Vec<_>>()
        };
        for (target, why) in [(1, "itself"), (5, "not in the group")] {
            assert_eq!(
                failed(&start(&mut world, 1, target)),
                [GroupPush::InitiateKickVoteFailed {
                    error: KICK_VOTE_INVALID_TARGET
                }],
                "{why}"
            );
        }
        start(&mut world, 1, 4);
        assert_eq!(
            failed(&start(&mut world, 2, 3)),
            [GroupPush::InitiateKickVoteFailed {
                error: KICK_VOTE_IN_PROGRESS
            }]
        );
        let effects = vote(&mut world, 1, true);
        assert_eq!(
            group_push(&effects, SUBMIT_KICK_VOTE_FAILED_TYPE_INDEX)[0].1,
            GroupPush::SubmitKickVoteFailed {
                error: KICK_VOTE_ALREADY_VOTED
            }
        );
        vote(&mut world, 2, false);
        vote(&mut world, 3, false);
        assert!(world.kick_votes.is_empty(), "the vote ended");
        assert_eq!(
            failed(&start(&mut world, 2, 4)),
            [GroupPush::InitiateKickVoteFailed {
                error: KICK_VOTE_TOO_FREQUENT
            }]
        );
    }
}
