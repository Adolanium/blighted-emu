// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fishing, as a player does it: take the pole out, cast, wait for the bite, set the hook, reel
//! with rests. The server drives the steps ([`FishingState`], replicated to the player's fishing
//! component); the bot only presses the key that fits the step it sees.

use std::f32::consts::TAU;

use nw_messages::fishing::FishingState;

use crate::brain::distance;
use crate::quest::QuestNext;
use crate::sends::Choices;

/// The recipe of the key that takes the pole out.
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
/// How near its place the bot fishes, m.
const FISH_REACH_M: f32 = 2.0;
/// How far ahead the bot looks when it casts, m, and the directions it tries, one after the
/// other, when the bobber lands on land.
const LOOK_M: f32 = 10.0;
const DIRECTIONS: u8 = 8;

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
}

impl Default for Fisher {
    fn default() -> Self {
        Self {
            seen: None,
            since_ms: 0,
            pressed_ms: None,
            direction: 0,
            reel_ms: REEL_MS,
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
        if distance(here, spot) > FISH_REACH_M {
            return QuestNext::Walk {
                to: spot,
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
