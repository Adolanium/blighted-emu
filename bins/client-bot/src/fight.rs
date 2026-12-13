// SPDX-License-Identifier: AGPL-3.0-or-later
//! The fight brain (light bot step 4): what a bot presses next while it stands at an enemy, as a
//! player at the keys does. Each move is a built recipe of a retail press: the light attack, the
//! heavy attack, each of the three ability keys, the block, the dodge and the weapon swap.
//!
//! The bot picks by weight, with its own seed, so two bots of one build do not fight alike. An
//! ability key the bot pressed waits [`ABILITY_RETRY_MS`] before the bot presses it again, and
//! the weapon swap waits [`SWAP_RETRY_MS`]: the bot's habit, not a server rule (the server
//! refuses an ability on cooldown, as it does a player's press).

use crate::brain::{BLOCK, DODGE, HEAVY_ATTACK, LIGHT_ATTACK, WEAPON_SWAP};
use crate::build::ABILITY_SLOTS;
use crate::rng::Rng;

/// The recipes of the three ability keys, in slot order.
pub const ABILITY_RECIPES: [&str; ABILITY_SLOTS] = ["ability_1", "abilities", "ability_3"];
/// Time from an ability key press to the next press of the same key, ms.
pub const ABILITY_RETRY_MS: u64 = 8_000;
/// Time from a weapon swap to the next, ms.
pub const SWAP_RETRY_MS: u64 = 15_000;

/// The weight of each kind of move.
const LIGHT_WEIGHT: u64 = 40;
const HEAVY_WEIGHT: u64 = 15;
const ABILITY_WEIGHT: u64 = 25;
const BLOCK_WEIGHT: u64 = 8;
const DODGE_WEIGHT: u64 = 7;
const SWAP_WEIGHT: u64 = 5;

/// A kind of move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Move {
    Light,
    Heavy,
    Ability,
    Block,
    Dodge,
    Swap,
}

/// One bot's fight brain.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fight {
    rng: Rng,
    ability_ms: [Option<u64>; ABILITY_SLOTS],
    swap_ms: Option<u64>,
}

/// A recipe the fight plays: by its name, or the first built recipe of an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// The recipe of this name.
    Named(&'static str),
    /// The first built recipe of this action.
    Action(&'static str),
}

impl Fight {
    /// The fight brain of the seed `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            rng: Rng::new(seed),
            ability_ms: [None; ABILITY_SLOTS],
            swap_ms: None,
        }
    }

    /// The next press at `now_ms`.
    pub fn next(&mut self, now_ms: u64) -> Press {
        let ready_abilities: Vec<usize> = (0..ABILITY_SLOTS)
            .filter(|slot| ready(self.ability_ms[*slot], ABILITY_RETRY_MS, now_ms))
            .collect();
        let swap_ready = ready(self.swap_ms, SWAP_RETRY_MS, now_ms);
        let weighted = [
            (Move::Light, LIGHT_WEIGHT),
            (Move::Heavy, HEAVY_WEIGHT),
            (
                Move::Ability,
                if ready_abilities.is_empty() {
                    0
                } else {
                    ABILITY_WEIGHT
                },
            ),
            (Move::Block, BLOCK_WEIGHT),
            (Move::Dodge, DODGE_WEIGHT),
            (Move::Swap, if swap_ready { SWAP_WEIGHT } else { 0 }),
        ];
        let picked = self.rng.weighted(&weighted).unwrap_or(Move::Light);
        match picked {
            Move::Light => Press::Action(LIGHT_ATTACK),
            Move::Heavy => Press::Action(HEAVY_ATTACK),
            Move::Block => Press::Action(BLOCK),
            Move::Dodge => Press::Action(DODGE),
            Move::Swap => {
                self.swap_ms = Some(now_ms);
                Press::Action(WEAPON_SWAP)
            }
            Move::Ability => {
                let slot = self.rng.pick(&ready_abilities).copied().unwrap_or_default();
                self.ability_ms[slot] = Some(now_ms);
                Press::Named(ABILITY_RECIPES[slot])
            }
        }
    }
}

/// Whether a press last made at `last_ms` may come again at `now_ms`, `retry_ms` after it.
fn ready(last_ms: Option<u64>, retry_ms: u64, now_ms: u64) -> bool {
    last_ms.is_none_or(|last| now_ms.saturating_sub(last) >= retry_ms)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const PRESSES: u64 = 400;
    const STEP_MS: u64 = 500;

    fn presses(seed: u64) -> Vec<Press> {
        let mut fight = Fight::new(seed);
        (0..PRESSES).map(|at| fight.next(at * STEP_MS)).collect()
    }

    #[test]
    fn a_fight_uses_every_move_and_each_ability_key() {
        let used: BTreeSet<String> = presses(1)
            .into_iter()
            .map(|press| format!("{press:?}"))
            .collect();
        for action in [LIGHT_ATTACK, HEAVY_ATTACK, BLOCK, DODGE, WEAPON_SWAP] {
            assert!(
                used.contains(&format!("{:?}", Press::Action(action))),
                "{action}"
            );
        }
        for recipe in ABILITY_RECIPES {
            assert!(
                used.contains(&format!("{:?}", Press::Named(recipe))),
                "{recipe}"
            );
        }
    }

    #[test]
    fn an_ability_key_and_the_swap_wait_their_retry_time() {
        let mut fight = Fight::new(7);
        let mut last: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
        for at in 0..PRESSES {
            let now = at * STEP_MS;
            let press = fight.next(now);
            let retry = match press {
                Press::Named(_) => ABILITY_RETRY_MS,
                Press::Action(WEAPON_SWAP) => SWAP_RETRY_MS,
                Press::Action(_) => continue,
            };
            let key = format!("{press:?}");
            if let Some(before) = last.insert(key, now) {
                assert!(
                    now - before >= retry,
                    "{press:?} again after {} ms",
                    now - before
                );
            }
        }
    }

    #[test]
    fn two_seeds_fight_apart() {
        assert_ne!(presses(1), presses(2));
        assert_eq!(presses(3), presses(3));
    }
}
