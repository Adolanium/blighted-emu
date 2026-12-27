// SPDX-License-Identifier: AGPL-3.0-or-later
//! The climb a client names in its input record. The client finds the edge ahead of its body itself
//! and names the climb in the one record that starts it (`FUN_14416eb00`); a record with the jump
//! key and no name is a plain jump.
//!
//! The kinds, the moves and the heights are those of 496 climbs in 49 retail ledgers, for example
//! `newchar-linux-2026-09-12` at 1792415348301 ms (a mantle, 2.4 m) and
//! `newchar-retail-2026-09-18` at 1792696005159 ms (a step-up, with no jump key).

use nw_messages::client_input::{AFTER_POSITION_LEN, InputPosition};

/// The kinds of climb: a step-up on the run, and a mantle.
const STEP_UP: u8 = 0;
const MANTLE: u8 = 2;
/// The moves of a low and a high step-up, and of a low and a high mantle.
const LOW_STEP_UP: u8 = 1;
const HIGH_STEP_UP: u8 = 0;
const LOW_MANTLE: u8 = 7;
const HIGH_MANTLE: u8 = 6;
/// The heights over the feet where the next move begins, m (retail: the low step-ups went 0.2 to
/// 0.8 m up and the high ones 0.6 to 1.2 m; the low mantles 0.9 to 2.3 m, the high ones 2.2 to
/// 2.8 m).
const HIGH_STEP_UP_M: f32 = 0.7;
const MANTLE_M: f32 = 1.2;
const HIGH_MANTLE_M: f32 = 2.25;
/// How near the middle of the floor over the edge the feet are when the climb is named, m. The
/// client looks for a mantle 1 m ahead (`m_mantleDetectionRange`), so the place it looks at is on
/// that floor; the rest is Inferred (the floor is a cell of 1 m).
const NEAR_M: f32 = 1.2;
/// The turn from the way of the body to the face: none, the middle of the range (Inferred from the
/// middle of the retail turns; the bot runs straight at the edge).
const NO_TURN: u16 = 1 << 15;
/// The length of the top and the height of the landing: 0 in every retail step-up and mantle.
const NO_LENGTH: u16 = 0;
const NO_LANDING: u16 = 0;

/// The kind and the bytes of a climb in an input record.
pub type ClimbName = (u8, [u8; AFTER_POSITION_LEN]);

/// A climb over an edge ahead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Climb {
    /// The place on the edge, m.
    edge: [f32; 3],
    /// How high the edge is over the feet, m.
    rise_m: f32,
    /// How far off the middle of the floor over it is, m.
    off_m: f32,
}

impl Climb {
    /// The climb of the feet at `feet` to `top`, the middle of the floor over the edge. The edge
    /// lies half way (Inferred: the way map knows it to one cell).
    #[must_use]
    pub fn onto(feet: [f32; 3], top: [f32; 3]) -> Self {
        Self {
            edge: [
                f32::midpoint(feet[0], top[0]),
                f32::midpoint(feet[1], top[1]),
                top[2],
            ],
            rise_m: top[2] - feet[2],
            off_m: (top[0] - feet[0]).hypot(top[1] - feet[1]),
        }
    }

    /// Whether the client finds the edge from here.
    #[must_use]
    pub fn near(&self) -> bool {
        self.off_m <= NEAR_M
    }

    /// Whether the player presses jump for it, from the ground: a mantle. A step-up comes on the
    /// run (retail: 181 of 212 with no jump key).
    #[must_use]
    pub fn jumps(&self) -> bool {
        self.rise_m > MANTLE_M
    }

    /// The kind and the bytes of the climb in an input record, of a mantle or a step-up; `None`
    /// for a place off the world.
    #[must_use]
    pub fn named(&self, mantle: bool) -> Option<ClimbName> {
        let [x, y, z] = self.edge;
        let place = InputPosition::from_metres(x, y, z)?;
        let (kind, action) = match (mantle, self.rise_m) {
            (true, rise) if rise > HIGH_MANTLE_M => (MANTLE, HIGH_MANTLE),
            (true, _) => (MANTLE, LOW_MANTLE),
            (false, rise) if rise > HIGH_STEP_UP_M => (STEP_UP, HIGH_STEP_UP),
            (false, _) => (STEP_UP, LOW_STEP_UP),
        };
        let bytes: Vec<u8> = [action]
            .into_iter()
            .chain(place.x.to_be_bytes())
            .chain(place.y.to_be_bytes())
            .chain(
                [place.z_raw, NO_LENGTH, NO_TURN, NO_LANDING]
                    .into_iter()
                    .flat_map(u16::to_be_bytes),
            )
            .collect();
        Some((kind, bytes.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_climb_is_named_as_the_retail_client_names_it() {
        // `newchar-linux-2026-09-12` at 1792415348301 ms: feet at 20.70 m, move 6, height 7332.
        let climb = Climb::onto([599.45, 402.03, 20.70], [598.61, 399.99, 23.07]);
        assert!(climb.jumps());
        let (kind, bytes) = climb.named(true).expect("a place in the world");
        assert_eq!((kind, bytes[0]), (MANTLE, HIGH_MANTLE));
        let x = f32::from_be_bytes(bytes[1..5].try_into().expect("four bytes"));
        let y = f32::from_be_bytes(bytes[5..9].try_into().expect("four bytes"));
        assert!((x - 599.03).abs() < 0.01 && (y - 401.01).abs() < 0.01);
        let height = u16::from_be_bytes([bytes[9], bytes[10]]);
        assert!(height.abs_diff(7332) <= 1, "{height}");
    }

    #[test]
    fn the_height_of_the_edge_picks_the_move() {
        let to = |rise_m: f32| {
            let climb = Climb::onto([5.0, 5.0, 30.0], [6.0, 5.0, 30.0 + rise_m]);
            let (kind, bytes) = climb.named(climb.jumps()).expect("a place in the world");
            (kind, bytes[0], climb.jumps())
        };
        assert_eq!(to(0.5), (STEP_UP, LOW_STEP_UP, false));
        assert_eq!(to(1.0), (STEP_UP, HIGH_STEP_UP, false));
        assert_eq!(to(1.6), (MANTLE, LOW_MANTLE, true));
        assert_eq!(to(2.6), (MANTLE, HIGH_MANTLE, true));
    }
}
