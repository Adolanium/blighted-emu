// SPDX-License-Identifier: AGPL-3.0-or-later
//! The maintenance countdown of a sim. The director owns the countdown and puts the time left
//! in each cell table ([`nw_bus::CellTable::maintenance_left_ms`]); a sim starts its own
//! countdown from the first table that carries one, also when the sim starts during the
//! countdown. It tells its players the time left at the start and at each mark of
//! `maintenance_marks_s` (`config/sim.toml`), refuses every handoff, and at the close saves each
//! player and closes its connection with no word, as a stop of the servers does. A table with
//! no countdown cancels it.
//!
//! The retail warning before a maintenance is Unknown. Observed: the retail capture `MSQ5-lv25`
//! ends with the maintenance rejection, and its 3,290 s before it hold no system chat line, no
//! notification (3233, 3234) and no `MaintenanceModeNotifierTrait` message (4989, in no
//! capture). So the lines, their text and the marks are our choice. They go as system chat
//! lines, laid out as the retail system line ([`nw_messages::social::ChatMessage::system`]).

/// Milliseconds per second.
const MS_PER_SECOND: u64 = 1_000;
/// Half a second, to round milliseconds to the nearest second.
const HALF_SECOND_MS: u64 = MS_PER_SECOND / 2;
/// Seconds per minute.
const SECONDS_PER_MINUTE: u64 = 60;
/// The one of a count, in the singular.
const ONE: u64 = 1;

/// The line that tells the players that the countdown stopped.
pub const CANCELLED_LINE: &str = "The server maintenance is cancelled. You can play on.";

/// The maintenance countdown of one sim, from its start until a cancel or the sim's stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Maintenance {
    /// Sim ms of the close.
    close_at_ms: u64,
    /// The marks still to tell, in seconds before the close, largest first.
    marks_s: Vec<u64>,
    /// Whether the close was done: the sim stays in maintenance, with no second close.
    closed: bool,
}

impl Maintenance {
    /// A countdown of `left_ms` from sim ms `now_ms`, with the marks of `marks_s` (in any
    /// order) that come after its start.
    pub fn start(now_ms: u64, left_ms: u64, marks_s: &[u64]) -> Self {
        let mut marks_s: Vec<u64> = marks_s
            .iter()
            .copied()
            .filter(|mark| mark.saturating_mul(MS_PER_SECOND) < left_ms)
            .collect();
        marks_s.sort_unstable_by(|first, second| second.cmp(first));
        marks_s.dedup();
        Self {
            close_at_ms: now_ms.saturating_add(left_ms),
            marks_s,
            closed: false,
        }
    }

    /// The mark that `now_ms` reached since the last call, if any. Of several marks reached
    /// at once (a late step), only the last one: the players hear the time left once.
    pub fn take_due_mark(&mut self, now_ms: u64) -> Option<u64> {
        let left_ms = self.close_at_ms.saturating_sub(now_ms);
        let reached = self
            .marks_s
            .iter()
            .take_while(|mark| mark.saturating_mul(MS_PER_SECOND) >= left_ms)
            .count();
        self.marks_s.drain(..reached).next_back()
    }

    /// Whether the close is due at `now_ms` and not done yet; `true` once, the close is then
    /// done.
    pub fn take_close(&mut self, now_ms: u64) -> bool {
        if self.closed || now_ms < self.close_at_ms {
            return false;
        }
        self.closed = true;
        true
    }

    /// Sim ms of the close.
    pub const fn close_at_ms(&self) -> u64 {
        self.close_at_ms
    }

    /// Whether the close was done.
    pub const fn is_closed(&self) -> bool {
        self.closed
    }
}

/// `left_ms` in whole seconds, rounded to the nearest one: the time a table carries is a little
/// less than the director's whole seconds.
pub const fn seconds_left(left_ms: u64) -> u64 {
    left_ms.saturating_add(HALF_SECOND_MS) / MS_PER_SECOND
}

/// The line that tells the players that the close comes in `seconds`.
pub fn notice_line(seconds: u64) -> String {
    let when = if seconds == 0 {
        "now".to_owned()
    } else {
        format!("in {}", time_words(seconds))
    };
    format!("Server maintenance {when}. Your character is saved, then the server goes down.")
}

/// `seconds` in words: whole minutes as minutes, else seconds.
fn time_words(seconds: u64) -> String {
    let (count, unit) = if seconds.is_multiple_of(SECONDS_PER_MINUTE) {
        (seconds / SECONDS_PER_MINUTE, "minute")
    } else {
        (seconds, "second")
    };
    let plural = if count == ONE { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000;
    const MINUTE_MS: u64 = 60_000;
    const FIVE_MINUTES_MS: u64 = 5 * MINUTE_MS;
    const MARKS_S: [u64; 5] = [60, 300, 10, 120, 600];

    #[test]
    fn a_countdown_tells_each_later_mark_once_then_closes_once() {
        let mut maintenance = Maintenance::start(NOW, FIVE_MINUTES_MS, &MARKS_S);
        assert_eq!(maintenance.take_due_mark(NOW), None, "the start is no mark");
        assert_eq!(maintenance.take_due_mark(NOW + 3 * MINUTE_MS - 1), None);
        assert_eq!(maintenance.take_due_mark(NOW + 3 * MINUTE_MS), Some(120));
        assert_eq!(maintenance.take_due_mark(NOW + 3 * MINUTE_MS), None, "once");
        assert_eq!(maintenance.take_due_mark(NOW + 4 * MINUTE_MS), Some(60));
        assert!(!maintenance.take_close(NOW + FIVE_MINUTES_MS - 1));
        assert!(!maintenance.is_closed());
        assert!(maintenance.take_close(NOW + FIVE_MINUTES_MS));
        assert!(maintenance.is_closed());
        assert!(
            !maintenance.take_close(NOW + FIVE_MINUTES_MS),
            "no second close"
        );
    }

    #[test]
    fn a_late_step_tells_only_the_last_mark_it_reached() {
        let mut maintenance = Maintenance::start(NOW, FIVE_MINUTES_MS, &MARKS_S);
        assert_eq!(
            maintenance.take_due_mark(NOW + FIVE_MINUTES_MS - 5_000),
            Some(10)
        );
        assert_eq!(maintenance.take_due_mark(NOW + FIVE_MINUTES_MS), None);
    }

    #[test]
    fn a_countdown_that_starts_late_keeps_only_the_marks_still_ahead() {
        let mut maintenance = Maintenance::start(NOW, 100_000, &MARKS_S);
        assert_eq!(maintenance.take_due_mark(NOW + 40_000), Some(60));
        assert_eq!(maintenance.take_due_mark(NOW + 90_000), Some(10));
    }

    #[test]
    fn a_countdown_of_0_closes_at_once_with_no_mark() {
        let mut maintenance = Maintenance::start(NOW, 0, &MARKS_S);
        assert_eq!(maintenance.take_due_mark(NOW), None);
        assert!(maintenance.take_close(NOW));
    }

    #[test]
    fn the_time_left_rounds_to_the_nearest_second() {
        assert_eq!(seconds_left(FIVE_MINUTES_MS - 40), 300);
        assert_eq!(seconds_left(1_499), 1);
        assert_eq!(seconds_left(0), 0);
    }

    #[test]
    fn the_lines_say_the_time_left_in_minutes_or_seconds() {
        assert_eq!(
            notice_line(300),
            "Server maintenance in 5 minutes. Your character is saved, then the server goes down."
        );
        assert!(notice_line(60).starts_with("Server maintenance in 1 minute."));
        assert!(notice_line(90).starts_with("Server maintenance in 90 seconds."));
        assert!(notice_line(1).starts_with("Server maintenance in 1 second."));
        assert!(notice_line(0).starts_with("Server maintenance now."));
    }
}
