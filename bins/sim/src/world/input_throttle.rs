// SPDX-License-Identifier: AGPL-3.0-or-later
//! The client input throttle: bit 5 of the own state's `dataBits` (child 41) asks the client to
//! send its input at 20 Hz (set) or 30 Hz (clear); the client answers each change with 998
//! `SetInputsThrottled` (an ack only).
//!
//! Observed (retail own streams of 10 ledgers, fix plan 2026-12-10 step 14): 374 changes of the
//! bit, each followed by a 998 (p50 27 ms later); a throttled span lasts 5.0 s ± 50 ms (92 of 173
//! spans) or a multiple of 5 s, about 15 s in war; the bit is set 5 to 16 % of the time in the
//! open world and 37 to 45 % in towns; 42 % of the sets come within 500 ms after a gap of over
//! 50 ms in the own stream (2 % at random times). The retail trigger is Unknown: the setting
//! `javelin-server.alc-request-input-throttle-server-override-delay-ms` is a server one with no
//! client reader, and no retail data holds its value.
//!
//! Observed (2026-12-12, town and new-character captures, every player's state read): retail
//! sets the bit for each player alone; the other players' bits change at other times (24 seen
//! players, none changed within 1.5 s of an own change). Each 998 comes 1 to 129 ms after the
//! change it answers (47 of 47), never before, so it is not the trigger. Once the bit came while
//! the client sent no input for 2.5 s. The per-player trigger is Unknown.
//!
//! Our own rule (Inferred from the spans and the gaps, for load): a tick that runs late opens a
//! 5 s window with the bit set for every player of the sim; at the window's end the bit clears
//! when no tick ran late in it, else the window runs 5 s more. Unlike retail it throttles every
//! player of the sim together.

use nw_messages::{DATA_BITS_ACTIVE, DATA_BITS_THROTTLED};

use super::SimWorld;

/// The length of one throttle window, ms (retail spans of 5.0 s ± 50 ms, or multiples of 5 s).
pub(super) const THROTTLE_WINDOW_MS: u64 = 5_000;
/// Time between two own states that send the same throttle bit while the client has not
/// reported it (998). The bundles go unreliable: a lost clear left the client's input at the
/// throttled 20 Hz for the rest of its stay, and its holds (heavy attacks) took 1.5 times as many
/// records (heavy hold study 2026-11-29; Inferred: how often a clear was lost live). Retail
/// cleared the throttle 40,583 ms into newchar-retail-2026-09-18 and the client answered 998
/// `00`; Unknown: retail's own resend time.
pub(super) const THROTTLE_RESEND_MS: u64 = 1_000;

/// The sim's throttle window: whether its players' input is throttled now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ThrottleWindow {
    /// The end of the open window (sim ms); `None` when no window is open.
    ends_ms: Option<u64>,
    /// A tick ran late in the open window, after the one that opened it.
    late_in_window: bool,
}

impl ThrottleWindow {
    /// A tick ran late at `now_ms`: opens a window, or marks the open one.
    pub(super) fn note_late_tick(&mut self, now_ms: u64) {
        match self.ends_ms {
            Some(_) => self.late_in_window = true,
            None => {
                self.ends_ms = Some(now_ms.saturating_add(THROTTLE_WINDOW_MS));
                self.late_in_window = false;
            }
        }
    }

    /// Whether the input is throttled at `now_ms`: a window ends at its end with no late tick
    /// in it, and runs one window more after one.
    pub(super) fn throttled(&mut self, now_ms: u64) -> bool {
        let Some(ends_ms) = self.ends_ms else {
            return false;
        };
        if now_ms < ends_ms {
            return true;
        }
        if std::mem::take(&mut self.late_in_window) {
            self.ends_ms = Some(ends_ms.saturating_add(THROTTLE_WINDOW_MS));
            true
        } else {
            self.ends_ms = None;
            false
        }
    }
}

impl SimWorld {
    /// The sim's loop ran `missed` ticks late at `now_ms`: a late tick opens or holds the input
    /// throttle window of its players ([`ThrottleWindow`]).
    pub fn note_late_ticks(&mut self, missed: u64, now_ms: u64) {
        if missed > 0 {
            self.throttle_window.note_late_tick(now_ms);
        }
    }
}

/// One player's throttle bit: what its own states sent and what its client reported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct OwnThrottle {
    /// The bit the last own state that carried it sent, and when (sim ms).
    sent: Option<(bool, u64)>,
    /// The client's newest 998 after an own state carried the bit: throttled or not.
    reported: Option<bool>,
    /// The client reported the throttle on (998 `01`): the next plain state does not change the
    /// bit; the state after that does. Retail changes it only after the client applied it.
    defer: bool,
}

impl OwnThrottle {
    /// The client's 998: its input is `throttled` or not now.
    pub(super) fn reported(&mut self, throttled: bool) {
        if throttled {
            self.defer = true;
        }
        if self.sent.is_some() {
            self.reported = Some(throttled);
        }
    }

    /// The `dataBits` of the own state at `now_ms` when it must carry the bit (a plain state,
    /// not the spawn or a server move): the bit `throttled` asks for, when the client has not
    /// reported it and the same bit did not go out within [`THROTTLE_RESEND_MS`].
    pub(super) fn data_bits(&mut self, plain: bool, throttled: bool, now_ms: u64) -> Option<u8> {
        let hold = std::mem::take(&mut self.defer);
        if !plain || hold || self.reported == Some(throttled) {
            return None;
        }
        let due = self.sent.is_none_or(|(sent, sent_ms)| {
            sent != throttled || now_ms.saturating_sub(sent_ms) >= THROTTLE_RESEND_MS
        });
        if !due {
            return None;
        }
        self.sent = Some((throttled, now_ms));
        self.reported = None;
        Some(if throttled {
            DATA_BITS_THROTTLED
        } else {
            DATA_BITS_ACTIVE
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000;
    const TICK_MS: u64 = 33;

    #[test]
    fn a_late_tick_throttles_for_one_window_and_a_late_tick_in_it_adds_one() {
        let mut window = ThrottleWindow::default();
        assert!(!window.throttled(NOW), "no late tick");
        window.note_late_tick(NOW);
        assert!(window.throttled(NOW + THROTTLE_WINDOW_MS - 1));
        assert!(
            !window.throttled(NOW + THROTTLE_WINDOW_MS),
            "a quiet window ends"
        );
        window.note_late_tick(NOW + 2 * THROTTLE_WINDOW_MS);
        window.note_late_tick(NOW + 2 * THROTTLE_WINDOW_MS + 1);
        assert!(
            window.throttled(NOW + 3 * THROTTLE_WINDOW_MS),
            "a late tick in the window runs it 5 s more"
        );
        assert!(window.throttled(NOW + 4 * THROTTLE_WINDOW_MS - 1));
        assert!(
            !window.throttled(NOW + 4 * THROTTLE_WINDOW_MS),
            "then it ends"
        );
    }

    #[test]
    fn the_bit_goes_until_the_client_reports_it_and_again_at_each_change() {
        let mut own = OwnThrottle::default();
        assert_eq!(
            own.data_bits(false, false, NOW),
            None,
            "not in a spawn state"
        );
        assert_eq!(
            own.data_bits(true, false, NOW),
            Some(DATA_BITS_ACTIVE),
            "the first plain state clears it"
        );
        assert_eq!(own.data_bits(true, false, NOW + TICK_MS), None);
        assert_eq!(
            own.data_bits(true, false, NOW + THROTTLE_RESEND_MS),
            Some(DATA_BITS_ACTIVE),
            "again: the client said nothing"
        );
        own.reported(false);
        assert_eq!(
            own.data_bits(true, false, NOW + 2 * THROTTLE_RESEND_MS),
            None
        );
        let set_ms = NOW + 3 * THROTTLE_RESEND_MS;
        assert_eq!(
            own.data_bits(true, true, set_ms),
            Some(DATA_BITS_THROTTLED),
            "a window sets it at once"
        );
        own.reported(true);
        assert_eq!(own.data_bits(true, true, set_ms + TICK_MS), None, "applied");
        assert_eq!(
            own.data_bits(true, false, set_ms + 2 * TICK_MS),
            Some(DATA_BITS_ACTIVE),
            "the window's end clears it"
        );
    }

    #[test]
    fn a_reported_throttle_holds_the_next_plain_state() {
        let mut own = OwnThrottle::default();
        own.reported(true);
        assert_eq!(
            own.data_bits(true, false, NOW),
            None,
            "the client applies it first"
        );
        assert_eq!(
            own.data_bits(true, false, NOW + TICK_MS),
            Some(DATA_BITS_ACTIVE)
        );
    }
}
