// SPDX-License-Identifier: AGPL-3.0-or-later
//! The last lines of a list that grows as long as a bot plays.

use std::collections::VecDeque;

/// The lines a list keeps; the oldest go first.
pub const MOST_LINES: usize = 1_000;

/// The last [`MOST_LINES`] lines, oldest first.
#[derive(Debug, Clone, Default)]
pub struct LastLines(VecDeque<String>);

impl LastLines {
    /// Adds `line`; a full list drops its oldest one.
    pub fn push(&mut self, line: String) {
        if self.0.len() == MOST_LINES {
            self.0.pop_front();
        }
        self.0.push_back(line);
    }

    /// The lines, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// Hands the lines out, oldest first, and keeps none.
    pub fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.0).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_list_drops_its_oldest_line_and_a_taken_one_is_empty() {
        let mut lines = LastLines::default();
        for number in 0..=MOST_LINES {
            lines.push(number.to_string());
        }
        assert_eq!(lines.iter().count(), MOST_LINES);
        assert_eq!(lines.iter().next(), Some("1"));
        assert_eq!(lines.take().len(), MOST_LINES);
        assert_eq!(lines.iter().count(), 0);
    }
}
