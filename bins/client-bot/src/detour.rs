// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's way round a wall, a cliff or a rock on an open-world walk: when the body stops
//! coming on, the player turns off the goal, walks some metres, then turns back to the goal;
//! the turns take sides in turn and grow. When the detours also fail, the player asks for the
//! retail unstuck. A dungeon walk keeps its path and uses the short sidestep alone.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_3};

use crate::brain::{WALK_BREAK_MS, distance};
use crate::dungeon::unstuck_allowed;

/// A walking bot that came no farther than this in [`DETOUR_AFTER_MS`] is blocked, m.
pub const DETOUR_MOVE_M: f32 = 1.0;
/// How long a walking bot may come no farther than [`DETOUR_MOVE_M`] before it turns off, ms.
pub const DETOUR_AFTER_MS: u64 = 3_000;
/// How long a bot walks off its goal on one detour, ms.
pub const DETOUR_MS: u64 = 3_000;
/// The turns off the goal, radians, in the order they are tried: left and right of 60
/// degrees, then of 90 degrees.
pub const DETOUR_TURNS: [f32; 4] = [FRAC_PI_3, -FRAC_PI_3, FRAC_PI_2, -FRAC_PI_2];
/// How far a bot must come from the place where its first detour began before the detours count
/// as a success, m (over the 4.5 m of a rock hollow in which a bot slid to and fro).
pub const DETOUR_FREE_M: f32 = 10.0;
/// Detours in a row with no progress at the goal before the bot asks for the unstuck.
pub const DETOURS_BEFORE_UNSTUCK: u32 = 4;

/// The detour watch of one bot's open-world walk.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Detour {
    /// Where the bot stood when it last came on, and when, ms.
    anchor: Option<([f32; 2], u64)>,
    /// The turn off the goal of the detour under way, and until when, ms.
    turn: Option<(f32, u64)>,
    /// The index of the next turn in [`DETOUR_TURNS`].
    next: usize,
    /// Detours since the bot last came on toward its goal.
    failed: u32,
    /// Where the bot stood when the first of them began.
    blocked: Option<[f32; 2]>,
    /// The bot turned and did not jump yet.
    hop: bool,
    /// When the walk last took a step, ms.
    stepped_ms: Option<u64>,
    /// When the bot last asked for the unstuck, ms.
    unstuck_ms: Option<u64>,
}

impl Detour {
    /// The turn off the goal to hold at `here` at `now_ms`, radians (0: face the goal).
    pub fn turn(&mut self, here: [f32; 2], now_ms: u64) -> f32 {
        if self
            .stepped_ms
            .is_some_and(|stepped_ms| now_ms.saturating_sub(stepped_ms) > WALK_BREAK_MS)
        {
            self.anchor = None;
            self.turn = None;
            self.hop = false;
        }
        self.stepped_ms = Some(now_ms);
        if let Some((turn, until_ms)) = self.turn {
            if now_ms < until_ms {
                return turn;
            }
            self.turn = None;
            self.hop = true;
            self.anchor = Some((here, now_ms));
            return 0.0;
        }
        match self.anchor {
            Some((from, since_ms)) if distance(from, here) < DETOUR_MOVE_M => {
                if now_ms.saturating_sub(since_ms) < DETOUR_AFTER_MS {
                    return 0.0;
                }
                let turn = DETOUR_TURNS[self.next % DETOUR_TURNS.len()];
                self.next += 1;
                self.failed += 1;
                self.blocked.get_or_insert(here);
                self.turn = Some((turn, now_ms + DETOUR_MS));
                self.hop = true;
                turn
            }
            Some(_) => {
                if self
                    .blocked
                    .is_some_and(|from| distance(from, here) >= DETOUR_FREE_M)
                {
                    // It came on toward its goal: the detours worked.
                    self.failed = 0;
                    self.next = 0;
                    self.blocked = None;
                }
                self.anchor = Some((here, now_ms));
                0.0
            }
            None => {
                self.anchor = Some((here, now_ms));
                0.0
            }
        }
    }

    /// Whether the bot jumps where it faces now: once as it turns off its goal and once as it
    /// turns back, for the lip of a hollow that no walk passes.
    pub fn hops(&mut self) -> bool {
        std::mem::take(&mut self.hop)
    }

    /// Whether the bot asks for the unstuck at `now_ms`: its last [`DETOURS_BEFORE_UNSTUCK`]
    /// detours brought it no farther, and its last ask is long enough ago.
    pub fn asks_unstuck(&mut self, now_ms: u64) -> bool {
        if self.failed < DETOURS_BEFORE_UNSTUCK || !unstuck_allowed(self.unstuck_ms, now_ms) {
            return false;
        }
        *self = Self {
            unstuck_ms: Some(now_ms),
            ..Self::default()
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dungeon::UNSTUCK_PAUSE_MS;

    /// A frame time that divides the watch and the detour times.
    const FRAME_MS: u64 = 50;
    const AT: [f32; 2] = [5.0, 6.0];

    /// The turns of a walk that stands at `at` every frame from `from_ms` to `to_ms`.
    fn stand(detour: &mut Detour, at: [f32; 2], from_ms: u64, to_ms: u64) -> Vec<f32> {
        (from_ms..=to_ms)
            .step_by(usize::try_from(FRAME_MS).expect("small"))
            .map(|now_ms| detour.turn(at, now_ms))
            .collect()
    }

    #[test]
    fn a_blocked_walk_turns_off_left_then_right_then_wider_and_then_asks_unstuck() {
        let mut detour = Detour::default();
        let mut now_ms = 0;
        let mut turns = Vec::new();
        for _ in DETOUR_TURNS {
            let watch = stand(&mut detour, AT, now_ms, now_ms + DETOUR_AFTER_MS);
            assert!(watch[..watch.len() - 1].iter().all(|turn| *turn == 0.0));
            turns.push(*watch.last().expect("frames"));
            now_ms += DETOUR_AFTER_MS + FRAME_MS;
            let off = stand(&mut detour, AT, now_ms, now_ms + DETOUR_MS - 2 * FRAME_MS);
            assert!(
                off.iter()
                    .all(|turn| *turn == *turns.last().expect("a turn"))
            );
            now_ms += DETOUR_MS - FRAME_MS;
            if turns.len() < DETOUR_TURNS.len() {
                assert!(!detour.asks_unstuck(now_ms), "a detour is left to try");
            }
        }
        assert_eq!(turns, DETOUR_TURNS);
        assert!(
            detour.asks_unstuck(now_ms),
            "four detours brought it no farther"
        );
        assert!(!detour.asks_unstuck(now_ms + 1), "once");
        stand(
            &mut detour,
            AT,
            now_ms,
            now_ms + 4 * (DETOUR_AFTER_MS + DETOUR_MS) * 2,
        );
        assert!(
            !detour.asks_unstuck(now_ms + UNSTUCK_PAUSE_MS - 1),
            "not again before the pause"
        );
    }

    #[test]
    fn a_walk_that_comes_on_after_a_detour_starts_its_count_again() {
        let mut detour = Detour::default();
        stand(&mut detour, AT, 0, DETOUR_AFTER_MS);
        let back_ms = DETOUR_AFTER_MS + DETOUR_MS + FRAME_MS;
        stand(&mut detour, AT, DETOUR_AFTER_MS + FRAME_MS, back_ms);
        let farther = [AT[0] + DETOUR_FREE_M, AT[1]];
        assert_eq!(detour.turn(farther, back_ms + FRAME_MS), 0.0);
        assert_eq!(detour.failed, 0, "it came on toward the goal");
        assert_eq!(detour.next, 0, "the next detour starts at the first turn");
    }

    #[test]
    fn a_blocked_walk_jumps_once_as_it_turns_off_and_once_as_it_turns_back() {
        let mut detour = Detour::default();
        let mut hops = Vec::new();
        for now_ms in (0..=DETOUR_AFTER_MS + DETOUR_MS + FRAME_MS)
            .step_by(usize::try_from(FRAME_MS).expect("small"))
        {
            let turned = detour.turn(AT, now_ms) != 0.0;
            if detour.hops() {
                hops.push(turned);
            }
        }
        assert_eq!(hops, [true, false]);
    }

    #[test]
    fn a_bot_that_slides_to_and_fro_in_a_hollow_asks_unstuck() {
        // Observed 2026-12-25: 4.5 m of rock, 10 minutes.
        const OTHER_END: [f32; 2] = [AT[0] + 4.5, AT[1]];
        let mut detour = Detour::default();
        let mut now_ms = 0;
        let mut asked = false;
        for _ in 0..DETOURS_BEFORE_UNSTUCK {
            for at in [AT, OTHER_END] {
                stand(&mut detour, at, now_ms, now_ms + DETOUR_MS);
                now_ms += DETOUR_MS + FRAME_MS;
                asked |= detour.asks_unstuck(now_ms);
            }
        }
        assert!(asked);
    }
}
