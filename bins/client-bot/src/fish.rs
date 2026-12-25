// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fishing, as a player does it: take the pole out, cast, wait for the bite, set the hook, reel
//! with rests. The server drives the steps ([`FishingState`], replicated to the player's fishing
//! component); the bot only presses the key that fits the step it sees.

use std::f32::consts::TAU;

use nw_messages::fishing::FishingState;

use crate::brain::distance;
use crate::quest::QuestNext;
use crate::sends::Choices;

/// The recipe of the key that takes the pole out and puts it away.
pub const POLE_RECIPE: &str = "fish_pole";
/// The recipe of a cast: the key held, then let go.
pub const CAST_RECIPE: &str = "fish_cast";
/// The recipe of the press that sets the hook.
pub const HOOK_RECIPE: &str = "fish_hook";
/// The recipe of a reel: the key held.
pub const REEL_RECIPE: &str = "fish_reel";
/// How long a cast charges, ms (Inferred: a middle cast).
const CAST_HOLD_MS: u64 = 700;
/// How long the bot reels before a rest, and how long it rests, ms (Inferred: the tension falls
/// while the key is up). A line that broke halves the reel of the next fish.
const REEL_MS: u64 = 1_500;
const LEAST_REEL_MS: u64 = 300;
const REST_MS: u64 = 900;
/// How long the bot waits for the step of a press before it presses again, ms.
const STEP_WAIT_MS: u64 = 4_000;
/// How long it waits for a bite before it casts again, ms (Inferred).
const BITE_WAIT_MS: u64 = 90_000;
/// How often the bot presses the key to put the pole away before it goes on with the pole out.
const PUT_AWAY_PRESSES: u8 = 3;
/// How near its place the bot fishes, m.
const FISH_REACH_M: f32 = 2.0;
/// How far ahead the bot looks when it casts, m, and the directions it tries, one after the
/// other, when the bobber lands on land.
const LOOK_M: f32 = 10.0;
const DIRECTIONS: u8 = 8;

/// The recipe that puts the pole away; `None` with no pole in the hand after the fishing step
/// `step`. Observed: one press of the key that takes the pole out came before 13 of the 19 retail
/// ends of fishing read (`Fishing` 1782652307452 ms).
pub fn put_away(step: Option<(u16, FishingState)>) -> Option<&'static str> {
    let (_, state) = step?;
    let away = matches!(
        state,
        FishingState::FishingDisabled | FishingState::FishingUnequipped
    );
    (!away).then_some(POLE_RECIPE)
}

/// The fishing of one bot.
#[derive(Debug, Clone, PartialEq)]
pub struct Fisher {
    /// The step seen last, its sequence and since when.
    seen: Option<(u16, FishingState)>,
    since_ms: u64,
    pressed_ms: Option<u64>,
    /// Which of the [`DIRECTIONS`] the bot casts in.
    direction: u8,
    reel_ms: u64,
    /// When the bot was asked to fish last, ms.
    asked_ms: Option<u64>,
    /// How many presses to put the pole away the bot has left; 0 when it did not fish.
    presses_left: u8,
}

impl Default for Fisher {
    fn default() -> Self {
        Self {
            seen: None,
            since_ms: 0,
            pressed_ms: None,
            direction: 0,
            reel_ms: REEL_MS,
            asked_ms: None,
            presses_left: 0,
        }
    }
}

impl Fisher {
    /// The next move of a bot at `here` that fishes at `spot`; `step`: the last fishing step the
    /// server sent, with its sequence.
    pub fn next(
        &mut self,
        step: Option<(u16, FishingState)>,
        spot: [f32; 2],
        here: [f32; 2],
        now_ms: u64,
    ) -> QuestNext {
        self.asked_ms = Some(now_ms);
        self.presses_left = PUT_AWAY_PRESSES;
        if distance(here, spot) > FISH_REACH_M {
            return QuestNext::Walk {
                to: spot.into(),
                arrive_m: FISH_REACH_M,
            };
        }
        if step != self.seen {
            self.seen = step;
            self.since_ms = now_ms;
            self.pressed_ms = None;
            match step {
                Some((_, FishingState::FailedCastHitLand)) => {
                    self.direction = (self.direction + 1) % DIRECTIONS;
                }
                Some((_, FishingState::FailedLineBreak)) => {
                    self.reel_ms = (self.reel_ms / 2).max(LEAST_REEL_MS);
                }
                _ => {}
            }
        }
        let state = step.map_or(FishingState::FishingUnequipped, |(_, state)| state);
        let (recipe, hold_ms, again_ms) = match state {
            FishingState::FishingDisabled | FishingState::FishingUnequipped => {
                (POLE_RECIPE, None, STEP_WAIT_MS)
            }
            FishingState::FishingEquipped
            | FishingState::FailedCastHitLand
            | FishingState::FailedHookMissedTooEarly
            | FishingState::FailedHookMissedTooLate
            | FishingState::FailedLineBreak
            | FishingState::FailedFishSwamAway
            | FishingState::SucceededFishCaught
            | FishingState::FishingEnded => (CAST_RECIPE, Some(CAST_HOLD_MS), STEP_WAIT_MS),
            FishingState::FishBiteWindowOpen => (HOOK_RECIPE, None, STEP_WAIT_MS),
            FishingState::HookHit | FishingState::ReelingActive | FishingState::ReelingRecover => {
                (REEL_RECIPE, Some(self.reel_ms), self.reel_ms + REST_MS)
            }
            FishingState::FishingStarted | FishingState::FishNibbleWindowOpen
                if now_ms.saturating_sub(self.since_ms) >= BITE_WAIT_MS =>
            {
                (CAST_RECIPE, Some(CAST_HOLD_MS), STEP_WAIT_MS)
            }
            FishingState::StartedEquippingFishing
            | FishingState::ApplyingBait
            | FishingState::CastStart
            | FishingState::CastEnd
            | FishingState::CastHitWater
            | FishingState::FishingStarted
            | FishingState::FishNibbleWindowOpen => return QuestNext::Stand,
        };
        if self
            .pressed_ms
            .is_some_and(|pressed| now_ms.saturating_sub(pressed) < again_ms)
        {
            return QuestNext::Stand;
        }
        self.pressed_ms = Some(now_ms);
        let angle = TAU * f32::from(self.direction) / f32::from(DIRECTIONS);
        QuestNext::Play {
            recipe,
            choices: Choices::default(),
            face: [
                here[0] + LOOK_M * angle.cos(),
                here[1] + LOOK_M * angle.sin(),
            ],
            hold_ms,
        }
    }

    /// The move of a bot at `here` that fished and does not fish at `now_ms` any more; `None` once
    /// the pole is away (`step`: the last fishing step).
    pub fn put_away(
        &mut self,
        step: Option<(u16, FishingState)>,
        here: [f32; 2],
        now_ms: u64,
    ) -> Option<QuestNext> {
        if self.presses_left == 0 || self.asked_ms == Some(now_ms) {
            return None;
        }
        let Some(recipe) = put_away(step) else {
            self.presses_left = 0;
            return None;
        };
        if self
            .pressed_ms
            .is_some_and(|pressed| now_ms.saturating_sub(pressed) < STEP_WAIT_MS)
        {
            return Some(QuestNext::Stand);
        }
        self.pressed_ms = Some(now_ms);
        self.presses_left -= 1;
        Some(QuestNext::Play {
            recipe,
            choices: Choices::default(),
            face: here,
            hold_ms: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPOT: [f32; 2] = [10.0, 20.0];

    /// The recipes the bot plays through `states`, each new step a second after the one before.
    fn played(fisher: &mut Fisher, states: &[FishingState]) -> Vec<&'static str> {
        (0_u16..)
            .zip(states)
            .filter_map(|(sequence, state)| {
                let now_ms = u64::from(sequence) * 1_000;
                match fisher.next(Some((sequence, *state)), SPOT, SPOT, now_ms) {
                    QuestNext::Play { recipe, .. } => Some(recipe),
                    _ => None,
                }
            })
            .collect()
    }

    #[test]
    fn a_bot_takes_its_pole_casts_waits_hooks_and_reels() {
        let mut fisher = Fisher::default();
        assert!(matches!(
            fisher.next(None, SPOT, [0.0, 0.0], 0),
            QuestNext::Walk { .. }
        ));
        let steps = [
            FishingState::FishingUnequipped,
            FishingState::StartedEquippingFishing,
            FishingState::FishingEquipped,
            FishingState::CastStart,
            FishingState::CastHitWater,
            FishingState::FishingStarted,
            FishingState::FishNibbleWindowOpen,
            FishingState::FishBiteWindowOpen,
            FishingState::HookHit,
            FishingState::ReelingActive,
            FishingState::SucceededFishCaught,
        ];
        assert_eq!(
            played(&mut fisher, &steps),
            [
                POLE_RECIPE,
                CAST_RECIPE,
                HOOK_RECIPE,
                REEL_RECIPE,
                REEL_RECIPE,
                CAST_RECIPE
            ]
        );
    }

    /// The press comes only after the fishing, and the bot goes on when the pole stays out.
    #[test]
    fn a_bot_that_fished_puts_its_pole_away() {
        let held = Some((1, FishingState::FishingEquipped));
        let mut fisher = Fisher::default();
        assert_eq!(fisher.put_away(held, SPOT, 0), None, "it did not fish");
        fisher.next(held, SPOT, SPOT, 0);
        assert_eq!(fisher.put_away(held, SPOT, 0), None, "it fishes now");
        assert_eq!(fisher.put_away(held, SPOT, 1), Some(QuestNext::Stand));
        for press in 1..=u64::from(PUT_AWAY_PRESSES) {
            assert!(matches!(
                fisher.put_away(held, SPOT, press * STEP_WAIT_MS),
                Some(QuestNext::Play { recipe, .. }) if recipe == POLE_RECIPE
            ));
        }
        assert_eq!(fisher.put_away(held, SPOT, u64::MAX), None);
        fisher.next(held, SPOT, SPOT, 0);
        let away = Some((2, FishingState::FishingUnequipped));
        assert_eq!(fisher.put_away(away, SPOT, STEP_WAIT_MS), None);
        assert_eq!(fisher.presses_left, 0);
    }

    #[test]
    fn a_cast_on_land_turns_the_bot_and_a_broken_line_shortens_the_reel() {
        let mut fisher = Fisher::default();
        played(
            &mut fisher,
            &[
                FishingState::FailedCastHitLand,
                FishingState::FailedLineBreak,
            ],
        );
        assert_eq!(fisher.direction, 1);
        assert_eq!(fisher.reel_ms, REEL_MS / 2);
    }
}
