// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which game master lines help a bot, and what a run used.
//!
//! A bot in retail mode (the default of the quest, war and arena runs) plays as a player after its
//! setup: it takes no help of a game master line once its setup ended (no god mode, no heal, no
//! teleport, no item, no mob spawn, no level or mastery). Its setup at the start (the level, the
//! gear, the tools, the quests a test starts past their chain) is allowed. The lines that only
//! ask (where a quest stands, its plan, the bot's own state) change nothing of the bot or the
//! world: they are the bot's own planner, and every mode sends them. A line that only takes help
//! away (`!god off`) gives no help either: the bot plays on with less than a player has, never
//! more (runs8 2026-11-29: the duel's `!god off` was refused as help and no duel started). The
//! report names every game master line a run used ([`GmLines::table`]).

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The game master lines that only ask: the sim answers in chat and changes nothing.
const ASKS: [&str; 5] = ["!queststate", "!questplan", "!state", "!where", "!help"];

/// The game master lines that only take help away (the command and its first word).
const TAKES_HELP_AWAY: [&str; 1] = ["!god off"];

/// Whether game master line `line` only asks ([`ASKS`]).
pub fn only_asks(line: &str) -> bool {
    let command = line.split_whitespace().next().unwrap_or_default();
    ASKS.iter().any(|ask| command.eq_ignore_ascii_case(ask))
}

/// Whether game master line `line` only takes help away ([`TAKES_HELP_AWAY`]).
fn takes_help_away(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().take(2).collect();
    let line = words.join(" ");
    TAKES_HELP_AWAY
        .iter()
        .any(|taken| line.eq_ignore_ascii_case(taken))
}

/// Whether game master line `line` gives the bot no help: it only asks or only takes help away.
pub fn gives_no_help(line: &str) -> bool {
    only_asks(line) || takes_help_away(line)
}

/// The report's name of line `line`: its command word, with the word after it for a line that
/// only takes help away (`!god off` apart from `!god on`).
fn command_of(line: &str) -> String {
    let words = if takes_help_away(line) { 2 } else { 1 };
    line.split_whitespace()
        .take(words)
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The game master lines of a run, in the order they first came, with how often each came and
/// whether it came after the setup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GmLines {
    /// Each line's command word: its count in the setup and after it.
    used: BTreeMap<String, (u32, u32)>,
    /// The help lines a retail run did not send, in order: each stopped what needed it.
    refused: Vec<String>,
}

impl GmLines {
    /// Notes line `line`, sent in the setup (`in_setup`) or after it.
    pub fn sent(&mut self, line: &str, in_setup: bool) {
        let (setup, after) = self.used.entry(command_of(line)).or_default();
        if in_setup {
            *setup += 1;
        } else {
            *after += 1;
        }
    }

    /// Notes help line `line` that a retail run did not send.
    pub fn refused(&mut self, line: &str) {
        self.refused.push(line.to_owned());
    }

    /// The help lines sent after the setup (none in a retail run).
    #[cfg(test)]
    pub fn help_after_setup(&self) -> u32 {
        self.used
            .iter()
            .filter(|(command, _)| !gives_no_help(command))
            .map(|(_, (_, after))| after)
            .sum()
    }

    /// The report's table of the lines: each command, in the setup and after it, and the help
    /// a retail run did not send.
    pub fn table(&self) -> String {
        let mut table =
            "| Game master line | In the setup | After the setup | Kind |\n|---|---|---|---|\n"
                .to_owned();
        for (command, (setup, after)) in &self.used {
            let kind = if only_asks(command) {
                "asks"
            } else if takes_help_away(command) {
                "takes help away"
            } else {
                "help"
            };
            let _ = writeln!(table, "| `{command}` | {setup} | {after} | {kind} |");
        }
        for line in &self.refused {
            let _ = writeln!(table, "| `{line}` | 0 | not sent (retail mode) | help |");
        }
        table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_change_nothing_and_help_lines_count_after_the_setup() {
        assert!(only_asks("!queststate 12A_MSQ_01"));
        assert!(only_asks("!STATE"));
        assert!(!only_asks("!tp 1 2 3"));
        assert!(!only_asks("!god on"));
        let mut lines = GmLines::default();
        lines.sent("!level 65", true);
        lines.sent("!queststate quest", false);
        lines.sent("!queststate quest", false);
        assert_eq!(lines.help_after_setup(), 0);
        lines.sent("!give 2hPickT5 1", false);
        lines.refused("!tp 1.0 2.0 3.0");
        assert_eq!(lines.help_after_setup(), 1);
        let table = lines.table();
        assert!(table.contains("| `!level` | 1 | 0 | help |"), "{table}");
        assert!(
            table.contains("| `!queststate` | 0 | 2 | asks |"),
            "{table}"
        );
        assert!(table.contains("| `!tp 1.0 2.0 3.0` | 0 | not sent (retail mode) | help |"));
    }

    #[test]
    fn a_line_that_takes_help_away_gives_no_help() {
        assert!(gives_no_help("!god off"));
        assert!(gives_no_help("!GOD Off"));
        assert!(gives_no_help("!queststate quest"));
        assert!(!gives_no_help("!god on"));
        assert!(!gives_no_help("!heal"));
        let mut lines = GmLines::default();
        lines.sent("!god on", true);
        lines.sent("!god off", false);
        assert_eq!(lines.help_after_setup(), 0);
        let table = lines.table();
        assert!(
            table.contains("| `!god off` | 0 | 1 | takes help away |"),
            "{table}"
        );
        assert!(table.contains("| `!god` | 1 | 0 | help |"), "{table}");
    }
}
