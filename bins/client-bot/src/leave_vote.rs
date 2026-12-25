// SPDX-License-Identifier: AGPL-3.0-or-later
//! The vote of a group to leave its match (`CAP-0029` 1794131834443 ms, a run of five): one
//! player starts it (6305), the server tells every player (6303), the others answer (6291), and
//! after the result (6304) the match closes in 10 s.

use nw_messages::social::group_calls::{ABANDON_VOTE_PASSED, AbandonPush, abandon_result_name};

use crate::social::with_name;

/// The recipe that starts the vote.
pub const START: &str = "abandon_start";
/// The recipe that votes yes.
pub const AGREE: &str = "abandon_vote";
/// How long the first bot stands in the match before it starts the vote, ms (retail: 5.3 s after
/// the join).
pub const START_AFTER_MS: u64 = 10_000;
/// The longest wait for the result after the bot took its part, ms (retail: 11.7 s, and a vote is
/// open for 30 s).
pub const RESULT_TIMEOUT_MS: u64 = 45_000;

/// What the server told of the vote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoteNews {
    /// The player who started the open vote.
    open: Option<String>,
    result: Option<u32>,
    /// From when the bot can start a vote, ns on the server clock; 0: at once.
    next_ns: u64,
}

impl VoteNews {
    /// Reads one message.
    pub fn read(&mut self, push: AbandonPush) {
        match push {
            AbandonPush::Started { starter, .. } => {
                self.open = Some(starter);
                self.result = None;
            }
            AbandonPush::Result(result) => {
                self.open = None;
                self.result = Some(result);
            }
        }
    }

    /// The bot goes into another match: the last vote is over.
    pub fn forget(&mut self) {
        self.open = None;
        self.result = None;
    }

    /// The own group state tells from when the bot can start a vote.
    pub const fn next_at(&mut self, next_ns: u64) {
        self.next_ns = next_ns;
    }
}

/// The part of one bot in the vote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeaveVote {
    starts: bool,
    /// When the bot took its part, ms.
    acted_ms: Option<u64>,
}

/// What the bot does for the vote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoteNext {
    /// It plays this recipe.
    Play(&'static str),
    /// It waits.
    Wait,
    /// The vote passed: the match closes.
    Passed,
    /// The vote did not work.
    Failed(String),
}

impl LeaveVote {
    /// The part of the bot that starts the vote, or of one that answers it.
    pub const fn new(starts: bool) -> Self {
        Self {
            starts,
            acted_ms: None,
        }
    }

    /// The next step, `inside_ms` after the bot came into the match. The client's button is off
    /// while a vote is open and before the next vote is allowed (`mapmenu.luac`); a bot that would
    /// start one agrees to the open vote of another player.
    pub fn step(&mut self, news: &VoteNews, clock_ns: Option<u64>, inside_ms: u64) -> VoteNext {
        match news.result {
            Some(ABANDON_VOTE_PASSED) => return VoteNext::Passed,
            Some(result) => {
                let named = with_name(result, abandon_result_name(result));
                return VoteNext::Failed(format!("the vote ended with {named}"));
            }
            None => {}
        }
        if let Some(acted_ms) = self.acted_ms {
            return if inside_ms.saturating_sub(acted_ms) < RESULT_TIMEOUT_MS {
                VoteNext::Wait
            } else if news.open.is_some() {
                VoteNext::Failed("the vote has no result".to_owned())
            } else {
                VoteNext::Failed("the server did not start the vote".to_owned())
            };
        }
        let allowed = news.next_ns == 0 || clock_ns.is_some_and(|now| now >= news.next_ns);
        let recipe = if news.open.is_some() {
            Some(AGREE)
        } else {
            (self.starts && allowed && inside_ms >= START_AFTER_MS).then_some(START)
        };
        if let Some(recipe) = recipe {
            self.acted_ms = Some(inside_ms);
            return VoteNext::Play(recipe);
        }
        if inside_ms >= START_AFTER_MS + RESULT_TIMEOUT_MS {
            let why = if self.starts {
                "the bot may not start a vote yet"
            } else {
                "no vote was open"
            };
            return VoteNext::Failed(why.to_owned());
        }
        VoteNext::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> AbandonPush {
        AbandonPush::Started {
            starter: "a".to_owned(),
            end_ns: 0,
        }
    }

    #[test]
    fn one_bot_starts_the_vote_and_the_other_agrees_once() {
        let mut news = VoteNews::default();
        let (mut first, mut second) = (LeaveVote::new(true), LeaveVote::new(false));
        assert_eq!(first.step(&news, None, 0), VoteNext::Wait);
        assert_eq!(
            first.step(&news, None, START_AFTER_MS),
            VoteNext::Play(START)
        );
        assert_eq!(second.step(&news, None, START_AFTER_MS), VoteNext::Wait);
        news.read(started());
        assert_eq!(
            second.step(&news, None, START_AFTER_MS),
            VoteNext::Play(AGREE)
        );
        assert_eq!(second.step(&news, None, START_AFTER_MS), VoteNext::Wait);
        news.read(AbandonPush::Result(ABANDON_VOTE_PASSED));
        assert_eq!(first.step(&news, None, START_AFTER_MS), VoteNext::Passed);
    }

    #[test]
    fn a_starter_agrees_to_an_open_vote_and_tells_that_it_is_too_early() {
        let mut news = VoteNews::default();
        news.next_at(u64::MAX);
        let mut first = LeaveVote::new(true);
        let late = START_AFTER_MS + RESULT_TIMEOUT_MS;
        assert_eq!(
            first.step(&news, Some(0), late),
            VoteNext::Failed("the bot may not start a vote yet".to_owned())
        );
        news.read(started());
        assert_eq!(first.step(&news, Some(0), 0), VoteNext::Play(AGREE));
    }

    #[test]
    fn a_vote_waits_for_its_time_and_a_silent_server_fails_it() {
        const NEXT_NS: u64 = 9;
        let mut news = VoteNews::default();
        news.next_at(NEXT_NS);
        let mut first = LeaveVote::new(true);
        let early = first.step(&news, Some(NEXT_NS - 1), START_AFTER_MS);
        assert_eq!(early, VoteNext::Wait);
        let due = first.step(&news, Some(NEXT_NS), START_AFTER_MS);
        assert_eq!(due, VoteNext::Play(START));
        let late = first.step(&news, Some(NEXT_NS), START_AFTER_MS + RESULT_TIMEOUT_MS);
        assert_eq!(
            late,
            VoteNext::Failed("the server did not start the vote".to_owned())
        );
        news.read(AbandonPush::Result(ABANDON_VOTE_PASSED - 1));
        assert_eq!(
            first.step(&news, None, START_AFTER_MS),
            VoteNext::Failed("the vote ended with 4 (Timeout)".to_owned())
        );
    }
}
