// SPDX-License-Identifier: AGPL-3.0-or-later
//! The fight brain (light bot step 4): what a bot presses next while it stands at an enemy, as a
//! player at the keys does. Each move is a built recipe of a retail press: the light attack, the
//! heavy attack, each of the three ability keys, the block, the dodge and the weapon swap.
//!
//! The bot picks by weight, with its own seed, so two bots of one build do not fight alike. An
//! ability the bot used waits its cooldown (the client's table; at least [`ABILITY_RETRY_MS`])
//! before the bot uses it again, and the weapon swap waits [`SWAP_RETRY_MS`]. An ability that
//! heals is for a hurt bot: then it comes first.

use std::collections::BTreeMap;

use nw_messages::RAW_ID_LEN;

use crate::brain::{BLOCK, DODGE, HEAVY_ATTACK, LIGHT_ATTACK, WEAPON_SWAP};
use crate::build::ABILITY_SLOTS;
use crate::rng::Rng;
use crate::spread::{Blast, Shell};

/// The recipes of the three ability keys, in slot order.
pub const ABILITY_RECIPES: [&str; ABILITY_SLOTS] = ["ability_1", "abilities", "ability_3"];
/// The recipe of the heart rune.
pub const RUNE_RECIPE: &str = "rune_ability";
/// The least time from the use of an ability to its next use, ms.
pub const ABILITY_RETRY_MS: u64 = 8_000;
/// Time from a weapon swap to the next, ms.
pub const SWAP_RETRY_MS: u64 = 15_000;

/// The recipe that locks on a target.
pub const LOCK_RECIPE: &str = "target_lock";
/// The recipe that takes the lock to another target.
pub const NEXT_TARGET_RECIPE: &str = "target_next";
/// The recipe that lets go of the target.
pub const UNLOCK_RECIPE: &str = "target_unlock";
/// One target of this many is fought with the lock on (Inferred: a player's choice).
const LOCK_ONE_OF: u64 = 2;
/// How long the bot fights one target with the lock on before it lets go, ms (Observed: 187 locks
/// of four retail ledgers, the middle half 2.1 to 7.6 s long; 28 of them ended by the key, the
/// others with no key, as at the target's death).
const LOCK_HOLD_MS: u64 = 7_600;

/// The weight of each kind of move.
const LIGHT_WEIGHT: u64 = 40;
const HEAVY_WEIGHT: u64 = 15;
const ABILITY_WEIGHT: u64 = 25;
const BLOCK_WEIGHT: u64 = 8;
const DODGE_WEIGHT: u64 = 7;
const SWAP_WEIGHT: u64 = 5;

/// The ability on a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Skill {
    /// The CRC-32 of its lowercase id.
    pub ability: u32,
    /// Its cooldown, ms.
    pub cooldown_ms: u64,
    /// Whether it heals.
    pub heals: bool,
}

impl Skill {
    /// An attack with no known cooldown.
    pub const fn attack(ability: u32) -> Self {
        Self {
            ability,
            cooldown_ms: 0,
            heals: false,
        }
    }
}

/// What the bot has at hand to fight with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hands {
    /// The ability on each key of the weapon in the hand.
    pub abilities: [Option<Skill>; ABILITY_SLOTS],
    /// Whether the bot is hurt enough to heal.
    pub hurt: bool,
    /// Whether a second weapon is worn.
    pub second_weapon: bool,
    /// Whether the weapon in the hand shoots.
    pub ranged: bool,
    /// Whether a heart rune is worn and fully charged.
    pub rune: bool,
    /// The blunderbuss in the hand, when a shot is loaded.
    pub gun: Option<Gun>,
}

/// A loaded blunderbuss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gun {
    /// The effect that adds pellets is on.
    pub nine: bool,
    /// The ability that fires a blast of shrapnel, and how far it is upgraded.
    pub blast: (u32, Blast),
}

impl Gun {
    /// What the client itself fires for `press` with the abilities `abilities` on the keys;
    /// `None` for a press that fires no shell.
    pub fn shell(self, press: Press, abilities: &[Option<Skill>; ABILITY_SLOTS]) -> Option<Shell> {
        match press {
            Press::Action(LIGHT_ATTACK | HEAVY_ATTACK) => Some(Shell::Primary { nine: self.nine }),
            Press::Action(_) => None,
            Press::Named(name) => {
                let key = ABILITY_RECIPES.iter().position(|recipe| *recipe == name)?;
                let (ability, blast) = self.blast;
                (abilities[key]?.ability == ability).then_some(Shell::Blast(blast))
            }
        }
    }
}

impl Hands {
    /// Three abilities on each of two weapons.
    pub const FULL: Self = Self {
        abilities: [
            Some(Skill::attack(1)),
            Some(Skill::attack(2)),
            Some(Skill::attack(3)),
        ],
        hurt: false,
        second_weapon: true,
        ranged: false,
        rune: false,
        gun: None,
    };
}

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
    /// When each ability was used last, ms.
    used_ms: BTreeMap<u32, u64>,
    swap_ms: Option<u64>,
    rune_ms: Option<u64>,
    /// The target the bot chose for or against a lock, and since when, ms.
    choice: Option<([u8; RAW_ID_LEN], u64)>,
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
            used_ms: BTreeMap::new(),
            swap_ms: None,
            rune_ms: None,
            choice: None,
        }
    }

    /// The lock press for the fight with `target` at `now_ms` while the bot is locked on
    /// `locked`; `None` when the lock stays as it is. The bot chooses once for each target. A
    /// lock on another target goes over to this one.
    pub fn lock_press(
        &mut self,
        target: [u8; RAW_ID_LEN],
        locked: Option<[u8; RAW_ID_LEN]>,
        now_ms: u64,
    ) -> Option<&'static str> {
        match self.choice {
            Some((chosen, since_ms)) if chosen == target => {
                let long = now_ms.saturating_sub(since_ms) >= LOCK_HOLD_MS;
                (long && locked == Some(target)).then_some(UNLOCK_RECIPE)
            }
            _ => {
                self.choice = Some((target, now_ms));
                if locked.is_some() {
                    return Some(NEXT_TARGET_RECIPE);
                }
                let on = self.rng.weighted(&[(true, 1), (false, LOCK_ONE_OF - 1)]);
                (on == Some(true)).then_some(LOCK_RECIPE)
            }
        }
    }

    /// The seed of the next shot.
    pub fn shot_seed(&mut self) -> u64 {
        self.rng.next()
    }

    /// The next press at `now_ms` with `hands`: no key of an empty ability slot and no swap to a
    /// weapon that is not there.
    pub fn next(&mut self, hands: Hands, now_ms: u64) -> Press {
        let ready_skills: Vec<(&'static str, Skill)> = ABILITY_RECIPES
            .into_iter()
            .zip(hands.abilities)
            .filter_map(|(recipe, skill)| Some((recipe, skill?)))
            .filter(|(_, skill)| hands.hurt || !skill.heals)
            .filter(|(_, skill)| {
                let last = self.used_ms.get(&skill.ability).copied();
                ready(last, skill.cooldown_ms.max(ABILITY_RETRY_MS), now_ms)
            })
            .collect();
        if let Some((recipe, skill)) = ready_skills.iter().find(|(_, skill)| skill.heals) {
            self.used_ms.insert(skill.ability, now_ms);
            return Press::Named(recipe);
        }
        if hands.rune && ready(self.rune_ms, ABILITY_RETRY_MS, now_ms) {
            self.rune_ms = Some(now_ms);
            return Press::Named(RUNE_RECIPE);
        }
        let swap_ready = hands.second_weapon && ready(self.swap_ms, SWAP_RETRY_MS, now_ms);
        let weighted = [
            (Move::Light, LIGHT_WEIGHT),
            (Move::Heavy, HEAVY_WEIGHT),
            (
                Move::Ability,
                if ready_skills.is_empty() {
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
                let Some(&(recipe, skill)) = self.rng.pick(&ready_skills) else {
                    return Press::Action(LIGHT_ATTACK);
                };
                self.used_ms.insert(skill.ability, now_ms);
                Press::Named(recipe)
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
        (0..PRESSES)
            .map(|at| fight.next(Hands::FULL, at * STEP_MS))
            .collect()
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
            let press = fight.next(Hands::FULL, now);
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
    fn a_new_character_presses_no_key_that_does_nothing() {
        let hands = Hands {
            abilities: [None, Some(Skill::attack(1)), None],
            hurt: false,
            second_weapon: false,
            ranged: false,
            rune: false,
            gun: None,
        };
        let mut fight = Fight::new(1);
        for at in 0..PRESSES {
            match fight.next(hands, at * STEP_MS) {
                Press::Named(recipe) => assert_eq!(recipe, ABILITY_RECIPES[1]),
                Press::Action(action) => assert_ne!(action, WEAPON_SWAP),
            }
        }
    }

    #[test]
    fn a_heal_waits_until_the_bot_is_hurt_and_then_comes_first_once_per_cooldown() {
        let heal = Skill {
            heals: true,
            cooldown_ms: 20_000,
            ..Skill::attack(9)
        };
        let healthy = Hands {
            abilities: [None, None, Some(heal)],
            ..Hands::FULL
        };
        let mut fight = Fight::new(1);
        for at in 0..PRESSES {
            assert!(matches!(
                fight.next(healthy, at * STEP_MS),
                Press::Action(_)
            ));
        }
        let hurt = Hands {
            hurt: true,
            ..healthy
        };
        let healed: Vec<u64> = (0..60_u64)
            .map(|at| at * STEP_MS)
            .filter(|now| matches!(fight.next(hurt, *now), Press::Named(_)))
            .collect();
        assert_eq!(healed, [0, 20_000]);
    }

    #[test]
    fn a_gun_fires_for_an_attack_and_for_the_key_of_its_blast() {
        const BLAST: u32 = 2;
        let gun = Gun {
            nine: true,
            blast: (BLAST, Blast::Far),
        };
        let shell = |press| gun.shell(press, &Hands::FULL.abilities);
        let primary = Some(Shell::Primary { nine: true });
        assert_eq!(shell(Press::Action(LIGHT_ATTACK)), primary);
        assert_eq!(shell(Press::Action(HEAVY_ATTACK)), primary);
        assert_eq!(shell(Press::Action(DODGE)), None);
        let blast = Some(Shell::Blast(Blast::Far));
        assert_eq!(shell(Press::Named(ABILITY_RECIPES[1])), blast);
        assert_eq!(shell(Press::Named(ABILITY_RECIPES[0])), None);
        assert_eq!(shell(Press::Named(RUNE_RECIPE)), None);
    }

    #[test]
    fn a_charged_rune_is_used_at_once_and_not_again_before_its_wait() {
        let hands = Hands {
            rune: true,
            ..Hands::FULL
        };
        let mut fight = Fight::new(1);
        assert_eq!(fight.next(hands, 0), Press::Named(RUNE_RECIPE));
        assert_ne!(fight.next(hands, 1), Press::Named(RUNE_RECIPE));
    }

    #[test]
    fn a_bot_locks_some_targets_goes_over_to_the_next_and_lets_go() {
        let mut fight = Fight::new(1);
        let targets: Vec<_> = (0..40_u8).map(|id| [id; RAW_ID_LEN]).collect();
        let locks = targets
            .iter()
            .filter(|target| fight.lock_press(**target, None, 0) == Some(LOCK_RECIPE))
            .count();
        assert!((1..targets.len()).contains(&locks), "{locks} locks");
        let [first, second] = [targets[0], targets[1]];
        assert_eq!(
            fight.lock_press(first, Some(second), 0),
            Some(NEXT_TARGET_RECIPE)
        );
        assert_eq!(fight.lock_press(first, Some(first), 1), None);
        assert_eq!(
            fight.lock_press(first, Some(first), LOCK_HOLD_MS),
            Some(UNLOCK_RECIPE)
        );
        assert_eq!(fight.lock_press(first, None, LOCK_HOLD_MS + 1), None);
    }

    #[test]
    fn two_seeds_fight_apart() {
        assert_ne!(presses(1), presses(2));
        assert_eq!(presses(3), presses(3));
    }
}
