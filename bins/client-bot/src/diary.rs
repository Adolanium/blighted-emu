//! What a bot decided and when: one line for each change of its step, in the clock of the server
//! logs, so that a run is checked against them.

use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

/// The lines a diary keeps; the oldest go first.
const DIARY_LINES: usize = 1_000;
/// Milliseconds in a day, an hour, a minute and a second.
const MS_PER_DAY: u64 = 86_400_000;
const MS_PER_HOUR: u64 = 3_600_000;
const MS_PER_MINUTE: u64 = 60_000;
const MS_PER_S: u64 = 1_000;

/// The decisions of one bot, in order.
#[derive(Debug, Clone, Default)]
pub struct Diary {
    lines: VecDeque<String>,
    /// The last decision, without its time and place.
    last: String,
}

impl Diary {
    /// Notes `what`, decided at `here` (east and north, m); the same one again adds no line.
    pub fn note(&mut self, here: [f32; 2], what: String) {
        if what == self.last {
            return;
        }
        if self.lines.len() == DIARY_LINES {
            self.lines.pop_front();
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                since.as_secs() * MS_PER_S + u64::from(since.subsec_millis())
            });
        self.lines.push_back(format!(
            "{} ({:.1}, {:.1}) {what}",
            time_of_day(now_ms),
            here[0],
            here[1]
        ));
        self.last = what;
    }

    /// The lines, oldest first.
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(String::as_str)
    }
}

/// The time of day (UTC) of the Unix time `unix_ms`, as the server logs write it.
fn time_of_day(unix_ms: u64) -> String {
    let ms = unix_ms % MS_PER_DAY;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / MS_PER_HOUR,
        ms % MS_PER_HOUR / MS_PER_MINUTE,
        ms % MS_PER_MINUTE / MS_PER_S,
        ms % MS_PER_S
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_reads_as_in_the_server_log() {
        assert_eq!(time_of_day(MS_PER_DAY + 69_329_961), "19:15:29.961");
    }

    #[test]
    fn a_diary_notes_each_change_once_and_drops_the_oldest() {
        let mut diary = Diary::default();
        diary.note([1.0, 2.0], "a".to_owned());
        diary.note([3.0, 2.0], "a".to_owned());
        assert_eq!(diary.lines().count(), 1);
        for step in 0..DIARY_LINES {
            diary.note([1.0, 2.0], step.to_string());
        }
        assert_eq!(diary.lines().count(), DIARY_LINES);
        assert!(
            diary
                .lines()
                .next()
                .is_some_and(|line| line.ends_with("(1.0, 2.0) 0"))
        );
    }
}
