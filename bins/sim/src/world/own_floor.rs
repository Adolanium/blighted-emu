// SPDX-License-Identifier: AGPL-3.0-or-later
//! The floor bit of the own state's `dataBits` (child 41, bit 4,
//! [`nw_messages::with_floor_bit`]): whether the server's body of the player stands on a floor.
//!
//! The client builds the server's own state record from children 41 and 42 (`FUN_142a2bc70`:
//! `+0x450`) and a take-over copies that record into its own (`FUN_142a25ba0`). Its fall test
//! `HeightToGround` (`FUN_142be5b80`) holds only while the record's floor bit (slot `0xe0`,
//! `0x142a28ae0`) is clear. Observed (client code, build 25810808).
//!
//! Live 2026-12-12 (cliff run-off, records 27778 to 27828, and a mountain drop, 29669 to 29677):
//! our own states said "on a floor" in every state. The server played `Fall`; the client
//! took it over in each record, its replay found the floor bit set, so `Not HeightToGround`
//! held and it started `Land_Soft` (4089) in that record again: one land sound per record, and
//! the clip's zero key speed held the body straight above its landing. Retail own states clear
//! the bit in the fall (on in 2.2 % of the own fall states, 1,193 streams). Inferred: the replay
//! picks from the copied record.

use nw_messages::{DATA_BITS_THROTTLED, with_floor_bit};

/// How many own states after the one that changed the floor bit carry it again. The own states
/// go unreliable: a lost change would leave the client's server record with the old bit.
/// Retail own streams (1,193, `remote-flags-2026-11-19/anaO.txt`): after a change of child 41
/// the value went on in 3 more states in 175,212 runs, 2 in 66,944, 1 in 51,695.
pub(super) const OWN_FLOOR_ECHO_STATES: u8 = 3;

/// The floor bit the own states of one player sent, and the throttle byte it goes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OwnFloorBit {
    /// The newest throttle byte (`dataBits` without the floor rule) an own state carried; the
    /// spawn card's ([`DATA_BITS_THROTTLED`], the retail own spawn state's `f3`) at first.
    base: u8,
    /// The floor bit the newest own state with child 41 carried: on a floor at the card.
    on_floor: bool,
    /// Plain own states left that carry child 41 again after a change of the floor bit.
    echoes: u8,
}

impl Default for OwnFloorBit {
    fn default() -> Self {
        Self {
            base: DATA_BITS_THROTTLED,
            on_floor: true,
            echoes: 0,
        }
    }
}

impl OwnFloorBit {
    /// The `dataBits` of a plain own state (`plain`: not the card or a server move) whose input
    /// throttle sends `throttle` ([`super::input_throttle::OwnThrottle::data_bits`]), for a body
    /// `on_floor` or not: the throttle's byte with the floor bit, and also a change of the floor
    /// bit and its [`OWN_FLOOR_ECHO_STATES`] echoes with the newest throttle byte.
    pub(super) fn data_bits(
        &mut self,
        plain: bool,
        throttle: Option<u8>,
        on_floor: bool,
    ) -> Option<u8> {
        if !plain {
            return None;
        }
        if let Some(base) = throttle {
            self.base = base;
        }
        let echo = if on_floor == self.on_floor {
            let echo = self.echoes > 0;
            self.echoes = self.echoes.saturating_sub(1);
            echo
        } else {
            self.on_floor = on_floor;
            self.echoes = OWN_FLOOR_ECHO_STATES;
            true
        };
        (echo || throttle.is_some()).then(|| with_floor_bit(self.base, on_floor))
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::DATA_BITS_ACTIVE;

    use super::*;

    /// `DATA_BITS_ACTIVE` with the floor bit clear.
    const ACTIVE_OFF_FLOOR: u8 = 0xc3;
    /// `DATA_BITS_THROTTLED` with the floor bit clear.
    const THROTTLED_OFF_FLOOR: u8 = 0xe3;

    /// The own states of a body that leaves its floor and lands: the change and three echoes
    /// each way, nothing between them.
    #[test]
    fn a_floor_change_goes_in_its_state_and_three_more() {
        let mut bit = OwnFloorBit::default();
        let mut states = |throttle, on_floor| bit.data_bits(true, throttle, on_floor);
        assert_eq!(states(Some(DATA_BITS_ACTIVE), true), Some(DATA_BITS_ACTIVE));
        assert_eq!(states(None, true), None, "no change on the floor");
        for _ in 0..=OWN_FLOOR_ECHO_STATES {
            assert_eq!(states(None, false), Some(ACTIVE_OFF_FLOOR), "the fall");
        }
        assert_eq!(states(None, false), None, "the echoes are done");
        for _ in 0..=OWN_FLOOR_ECHO_STATES {
            assert_eq!(states(None, true), Some(DATA_BITS_ACTIVE), "the landing");
        }
        assert_eq!(states(None, true), None);
    }

    /// The throttle byte keeps its own times; in the air it goes with the floor bit clear, and
    /// a floor change keeps the throttle bit the client has.
    #[test]
    fn the_throttle_byte_goes_with_the_floor_bit_of_the_body() {
        let mut bit = OwnFloorBit::default();
        assert_eq!(
            bit.data_bits(true, None, false),
            Some(THROTTLED_OFF_FLOOR),
            "the spawn's throttle bit"
        );
        assert_eq!(
            bit.data_bits(true, Some(DATA_BITS_ACTIVE), false),
            Some(ACTIVE_OFF_FLOOR)
        );
        assert_eq!(
            bit.data_bits(false, None, true),
            None,
            "a server move carries none"
        );
        assert_eq!(bit.data_bits(true, None, true), Some(DATA_BITS_ACTIVE));
    }
}
