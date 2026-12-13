// SPDX-License-Identifier: AGPL-3.0-or-later
//! The setup of a bot with a build, before its measured part (plan hard rule 5): it says the
//! game master lines of its build ([`crate::build::Build::setup_lines`]) in area chat, one at a
//! time, each after the sim answered the one before with [`DONE`]. The course starts once every
//! line is done. A line that gets no [`DONE`] in [`ANSWER_TIMEOUT_MS`] is refused, with the last
//! other system line the bot got as its answer, and the bot plays no course. The bot's account
//! needs the game master rank (`blighted-admin grant-rank <account> game_master`).

use std::collections::VecDeque;

use nw_protocol::gm_text::DONE;
use nw_rep_client::rep::RepClient;

use crate::body::{Body, BodyError};

/// Time from the bot's entry into the game to its first line, ms: the sim has the player by
/// then (as the chat check of the old bot waits).
pub const FIRST_LINE_DELAY_MS: u64 = 2_000;
/// Time a line waits for its answer, ms.
pub const ANSWER_TIMEOUT_MS: u64 = 10_000;
/// The answer of a refused line that got no other system line.
pub const NO_ANSWER: &str = "no answer";

/// A setup line the sim did not carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The line.
    pub line: String,
    /// The last system line that came while it waited, or [`NO_ANSWER`].
    pub answer: String,
}

/// A line that waits for its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Waiting {
    line: String,
    said_ms: u64,
    other: Option<String>,
}

/// One bot's setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    lines: VecDeque<String>,
    in_game_ms: Option<u64>,
    waiting: Option<Waiting>,
    refusal: Option<Refusal>,
}

impl Setup {
    /// A setup that says `lines` in order.
    #[must_use]
    pub fn new(lines: Vec<String>) -> Self {
        Self {
            lines: lines.into(),
            in_game_ms: None,
            waiting: None,
            refusal: None,
        }
    }

    /// Whether every line was carried out.
    #[must_use]
    pub fn done(&self) -> bool {
        self.lines.is_empty() && self.waiting.is_none() && self.refusal.is_none()
    }

    /// The line the sim did not carry out.
    #[must_use]
    pub const fn refusal(&self) -> Option<&Refusal> {
        self.refusal.as_ref()
    }

    /// Reads the system lines of `body` and says the next line when it is due at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError`] when the line does not go out.
    pub fn step(
        &mut self,
        body: &mut Body,
        client: &mut RepClient,
        now_ms: u64,
    ) -> Result<(), BodyError> {
        let answers = body.world_mut().take_system_lines();
        let in_game = body.world().in_game();
        if let Some(line) = self.due(answers, in_game, now_ms)
            && body.say(client, &line)?
        {
            self.said(line, now_ms);
        }
        Ok(())
    }

    /// Takes the system lines `answers` that came; returns the next line to say when one is due
    /// at `now_ms`, with the client `in_game` or not.
    fn due(&mut self, answers: Vec<String>, in_game: bool, now_ms: u64) -> Option<String> {
        if self.refusal.is_some() {
            return None;
        }
        if let Some(waiting) = &mut self.waiting {
            if answers.iter().any(|answer| answer == DONE) {
                self.waiting = None;
            } else {
                if let Some(answer) = answers.into_iter().last() {
                    waiting.other = Some(answer);
                }
                if now_ms.saturating_sub(waiting.said_ms) >= ANSWER_TIMEOUT_MS {
                    let waiting = self.waiting.take()?;
                    self.refusal = Some(Refusal {
                        line: waiting.line,
                        answer: waiting.other.unwrap_or_else(|| NO_ANSWER.to_owned()),
                    });
                }
                return None;
            }
        }
        if !in_game {
            return None;
        }
        let in_game_ms = *self.in_game_ms.get_or_insert(now_ms);
        if now_ms < in_game_ms.saturating_add(FIRST_LINE_DELAY_MS) {
            return None;
        }
        self.lines.front().cloned()
    }

    /// The line `line` went out at `now_ms`.
    fn said(&mut self, line: String, now_ms: u64) {
        self.lines.pop_front();
        self.waiting = Some(Waiting {
            line,
            said_ms: now_ms,
            other: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVEL: &str = "!level 65";
    const GIVE: &str = "!give Shield_A 1";
    const REFUSED: &str = "No item has this id.";

    fn setup() -> Setup {
        Setup::new(vec![LEVEL.to_owned(), GIVE.to_owned()])
    }

    #[test]
    fn each_line_waits_for_the_game_then_for_the_answer_of_the_one_before() {
        let mut setup = setup();
        assert_eq!(setup.due(Vec::new(), false, 0), None);
        assert_eq!(setup.due(Vec::new(), true, 100), None, "the first delay");
        let at = 100 + FIRST_LINE_DELAY_MS;
        let line = setup.due(Vec::new(), true, at).expect("due");
        assert_eq!(line, LEVEL);
        setup.said(line, at);
        assert_eq!(setup.due(Vec::new(), true, at + 1), None, "waits");
        let line = setup
            .due(vec!["a notice".to_owned(), DONE.to_owned()], true, at + 2)
            .expect("the next line");
        assert_eq!(line, GIVE);
        setup.said(line, at + 2);
        assert!(!setup.done());
        assert_eq!(setup.due(vec![DONE.to_owned()], true, at + 3), None);
        assert!(setup.done());
    }

    #[test]
    fn a_line_with_no_done_in_time_is_refused_with_the_last_answer() {
        let mut setup = setup();
        let at = FIRST_LINE_DELAY_MS;
        assert_eq!(setup.due(Vec::new(), true, 0), None);
        let line = setup.due(Vec::new(), true, at).expect("due");
        setup.said(line, at);
        assert_eq!(setup.due(vec![REFUSED.to_owned()], true, at + 1), None);
        assert_eq!(setup.refusal(), None);
        assert_eq!(setup.due(Vec::new(), true, at + ANSWER_TIMEOUT_MS), None);
        assert_eq!(
            setup.refusal(),
            Some(&Refusal {
                line: LEVEL.to_owned(),
                answer: REFUSED.to_owned(),
            })
        );
        assert!(!setup.done());
        assert_eq!(
            setup.due(vec![DONE.to_owned()], true, at + ANSWER_TIMEOUT_MS + 1),
            None
        );
    }

    #[test]
    fn a_line_with_no_answer_at_all_says_so() {
        let mut setup = setup();
        setup.said(LEVEL.to_owned(), 0);
        assert_eq!(setup.due(Vec::new(), true, ANSWER_TIMEOUT_MS), None);
        assert_eq!(
            setup.refusal().map(|refusal| refusal.answer.as_str()),
            Some(NO_ANSWER)
        );
    }
}
