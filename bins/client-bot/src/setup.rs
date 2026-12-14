// SPDX-License-Identifier: AGPL-3.0-or-later
//! The setup of a bot with a build, before its measured part (plan hard rule 5): it says the
//! game master lines of its build ([`crate::build::Build::setup_lines`]) in area chat, one at a
//! time, each after the sim answered the one before with [`DONE`]. The course starts once every
//! line is done. A line that gets no [`DONE`] in [`ANSWER_TIMEOUT_MS`] is refused, with the last
//! other system line the bot got as its answer, and the bot plays no course. A line that gives
//! an item the character already owns (in its bag or worn) is left out: a character that plays
//! again keeps its items, and a copy for each run fills its bag past the weight that roots it
//! (`IfEncumbered immobilized`: no attack starts). The bot's account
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

/// The game master teleport command (`!tp <x> <y> <z>`).
const TELEPORT_COMMAND: &str = "!tp";

/// The setup line that sets the bot at `at` (east, north, height, m).
#[must_use]
pub fn teleport_line(at: [f32; 3]) -> SetupLine {
    let [x, y, z] = at;
    SetupLine {
        text: format!("{TELEPORT_COMMAND} {x} {y} {z}"),
        item: None,
    }
}

/// A game master line of a setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupLine {
    /// The line.
    pub text: String,
    /// The client item index of the item the line gives; `None` for a line that gives none
    /// (or an item with no index), which always goes out.
    pub item: Option<u32>,
}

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
    lines: VecDeque<SetupLine>,
    in_game_ms: Option<u64>,
    waiting: Option<Waiting>,
    refusal: Option<Refusal>,
}

impl Setup {
    /// A setup that says `lines` in order.
    #[must_use]
    pub fn new(lines: Vec<SetupLine>) -> Self {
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
        let world = body.world();
        let in_game = world.in_game();
        if let Some(line) = self.due(answers, in_game, now_ms, |item| world.owns(item))
            && body.say(client, &line)?
        {
            self.said(line, now_ms);
        }
        Ok(())
    }

    /// Takes the system lines `answers` that came; returns the next line to say when one is due
    /// at `now_ms`, with the client `in_game` or not; a line that gives an item the character
    /// `owns` is left out.
    fn due(
        &mut self,
        answers: Vec<String>,
        in_game: bool,
        now_ms: u64,
        owns: impl Fn(u32) -> bool,
    ) -> Option<String> {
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
        while self
            .lines
            .front()
            .is_some_and(|line| line.item.is_some_and(&owns))
        {
            self.lines.pop_front();
        }
        self.lines.front().map(|line| line.text.clone())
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

    const SHIELD: u32 = 77;

    #[test]
    fn a_start_place_is_one_teleport_line_that_gives_no_item() {
        assert_eq!(
            teleport_line([9914.5, 4820.25, 123.75]),
            SetupLine {
                text: "!tp 9914.5 4820.25 123.75".to_owned(),
                item: None,
            }
        );
    }

    fn setup() -> Setup {
        Setup::new(vec![
            SetupLine {
                text: LEVEL.to_owned(),
                item: None,
            },
            SetupLine {
                text: GIVE.to_owned(),
                item: Some(SHIELD),
            },
        ])
    }

    const fn owns_nothing(_: u32) -> bool {
        false
    }

    #[test]
    fn each_line_waits_for_the_game_then_for_the_answer_of_the_one_before() {
        let mut setup = setup();
        assert_eq!(setup.due(Vec::new(), false, 0, owns_nothing), None);
        assert_eq!(
            setup.due(Vec::new(), true, 100, owns_nothing),
            None,
            "the first delay"
        );
        let at = 100 + FIRST_LINE_DELAY_MS;
        let line = setup.due(Vec::new(), true, at, owns_nothing).expect("due");
        assert_eq!(line, LEVEL);
        setup.said(line, at);
        assert_eq!(
            setup.due(Vec::new(), true, at + 1, owns_nothing),
            None,
            "waits"
        );
        let line = setup
            .due(
                vec!["a notice".to_owned(), DONE.to_owned()],
                true,
                at + 2,
                owns_nothing,
            )
            .expect("the next line");
        assert_eq!(line, GIVE);
        setup.said(line, at + 2);
        assert!(!setup.done());
        assert_eq!(
            setup.due(vec![DONE.to_owned()], true, at + 3, owns_nothing),
            None
        );
        assert!(setup.done());
    }

    #[test]
    fn a_line_with_no_done_in_time_is_refused_with_the_last_answer() {
        let mut setup = setup();
        let at = FIRST_LINE_DELAY_MS;
        assert_eq!(setup.due(Vec::new(), true, 0, owns_nothing), None);
        let line = setup.due(Vec::new(), true, at, owns_nothing).expect("due");
        setup.said(line, at);
        assert_eq!(
            setup.due(vec![REFUSED.to_owned()], true, at + 1, owns_nothing),
            None
        );
        assert_eq!(setup.refusal(), None);
        assert_eq!(
            setup.due(Vec::new(), true, at + ANSWER_TIMEOUT_MS, owns_nothing),
            None
        );
        assert_eq!(
            setup.refusal(),
            Some(&Refusal {
                line: LEVEL.to_owned(),
                answer: REFUSED.to_owned(),
            })
        );
        assert!(!setup.done());
        assert_eq!(
            setup.due(
                vec![DONE.to_owned()],
                true,
                at + ANSWER_TIMEOUT_MS + 1,
                owns_nothing
            ),
            None
        );
    }

    #[test]
    fn a_line_with_no_answer_at_all_says_so() {
        let mut setup = setup();
        setup.said(LEVEL.to_owned(), 0);
        assert_eq!(
            setup.due(Vec::new(), true, ANSWER_TIMEOUT_MS, owns_nothing),
            None
        );
        assert_eq!(
            setup.refusal().map(|refusal| refusal.answer.as_str()),
            Some(NO_ANSWER)
        );
    }

    #[test]
    fn a_line_that_gives_an_owned_item_is_left_out() {
        let mut setup = setup();
        let at = FIRST_LINE_DELAY_MS;
        assert_eq!(setup.due(Vec::new(), true, 0, owns_nothing), None);
        let line = setup.due(Vec::new(), true, at, owns_nothing).expect("due");
        assert_eq!(line, LEVEL, "a line with no item always goes out");
        setup.said(line, at);
        let owns_the_shield = |item| item == SHIELD;
        assert_eq!(
            setup.due(vec![DONE.to_owned()], true, at + 1, owns_the_shield),
            None
        );
        assert!(setup.done(), "no second shield");
    }
}
