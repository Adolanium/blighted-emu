// SPDX-License-Identifier: AGPL-3.0-or-later
//! The meal of a vampire on the installed trees, spells and effects: it calls a meatbag, the
//! meatbag walks to it, and it eats. Retail's times are in `spell_areas::meals` and in the tree
//! builder's `stand_in_trees::meal`.

use nw_ai::AiData;
use nw_content::spell_slices::SpellSlices;

use super::*;
use crate::mob_ai::{AiRates, LookAssets};
use crate::mobs::mob_entity;

/// `upyr_guardian` and `upyr_thrall_meatbag_green`: the vitals ids and slices of a retail meal.
const GUARDIAN: (u32, [u8; 16]) = (
    671_295_781,
    [
        0xf7, 0x87, 0x3a, 0x97, 0x18, 0x55, 0x57, 0xc8, 0x98, 0x45, 0x3e, 0xf6, 0x0a, 0x98, 0x96,
        0xf3,
    ],
);
const GREEN_BAG: (u32, [u8; 16]) = (
    1_764_405_354,
    [
        0xf3, 0x29, 0xe6, 0xd7, 0x12, 0x42, 0x51, 0x50, 0xb1, 0x21, 0x55, 0xde, 0xf8, 0x9e, 0x13,
        0x6b,
    ],
);
const CALL_MOVE: &str = "Spell_Call_Meatbag";
const EAT_MOVE: &str = "Spell_Consume_Meatbag";
/// The start of the name of each attack of the guardian.
const ATTACK_MOVE: &str = "Attack_";
const CALLED: &str = "AI_Upyr_Meatbag_HasBeenCalled";
const GREEN_POWER: &str = "AI_Upyr_ConsumedGreenMeatbag";
/// The same dice in each run.
const DICE_SEED: u64 = 1;
/// The first call comes by chance: 13 of 100 attacks.
const CALL_WAIT_MS: u64 = 600_000;
/// How far the meatbag stands from the vampire as the call starts.
const BAG_AWAY_M: f32 = 5.0;

struct Meal {
    world: SimWorld,
    player: Entity,
    now_ms: u64,
}

impl Meal {
    /// A guardian that has just started its call; its meatbag stands [`BAG_AWAY_M`] from it.
    fn called() -> Self {
        let layout = repo_layout();
        let data = AiData::load(&layout).expect("run `content-tool ai-data` first");
        let looks = LookAssets::from([GUARDIAN, GREEN_BAG]);
        let mut combat = installed_combat(MobAi::new(data, AiRates::default(), looks));
        combat.seed = DICE_SEED;
        combat.spawns = [(GUARDIAN, MOB_X), (GREEN_BAG, MOB_X - BAG_AWAY_M)]
            .map(|((vitals_id, _), x)| VitalsSpawn {
                vitals_id,
                level: MOB_LEVEL,
                ..test_spawn(x)
            })
            .into();
        let mut world = installed_world_of(combat, |_| {});
        Arc::make_mut(&mut world.content).spell_slices =
            SpellSlices::load(&layout).expect("run `content-tool spell-slices` first");
        join(&mut world, PLAYER, PLAYER_X);
        let player = world.player_by_number(PLAYER).expect("player");
        let mut meal = Self {
            world,
            player,
            now_ms: NOW,
        };
        let until_ms = NOW + CALL_WAIT_MS;
        while meal.vampire_move() != CALL_MOVE {
            assert!(meal.now_ms < until_ms, "it never calls");
            meal.step();
        }
        let mut at = meal.at(vampire());
        at.x -= BAG_AWAY_M;
        meal.world.mobs.get_mut(bag()).expect("bag").position = at;
        meal
    }

    /// One tick; the player lives on.
    fn step(&mut self) {
        let mut vitals = self.world.world.get_mut::<Vitals>(self.player);
        vitals.as_mut().expect("vitals").health.refill();
        self.now_ms += FRAME_MS;
        self.world
            .tick(self.now_ms, SERVER_AHEAD_MS + self.now_ms)
            .expect("tick");
    }

    fn vampire_move(&self) -> &str {
        let shown = self.world.mobs.shown(vampire());
        shown.map_or("", |(_, action, _)| action)
    }

    fn at(&self, mob: u64) -> Position {
        self.world.mobs.get(mob).expect("mob").position
    }

    fn apart_m(&self) -> f32 {
        self.at(vampire()).horizontal_distance(self.at(bag()))
    }

    fn holds(&self, mob: u64, effect: &str) -> bool {
        let held = self.world.mob_effects.get(&mob);
        held.is_some_and(|held| held.holds(lowercase_crc32(effect)))
    }

    /// Steps until `done`, for `most_ms` at most; the time it took.
    fn until(&mut self, what: &str, most_ms: u64, done: impl Fn(&Self) -> bool) -> u64 {
        let from_ms = self.now_ms;
        while !done(self) {
            let waited_ms = self.now_ms - from_ms;
            assert!(waited_ms < most_ms, "no {what} in {waited_ms} ms");
            self.step();
        }
        self.now_ms - from_ms
    }
}

fn vampire() -> u64 {
    mob_entity(0)
}

fn bag() -> u64 {
    mob_entity(1)
}

/// The call lands on the meatbag, it walks up, the meal starts with it at most 2.1 m away (retail
/// 0.6 to 2.1 m), and the vampire has the power of its colour at once (retail 0.0 to 0.1 s).
#[test]
fn a_called_meatbag_walks_to_the_vampire_and_is_eaten() {
    const WAITS_MS: u64 = 5_300;
    const POWER_MS: u64 = 200;
    const NEAR_M: f32 = 2.1;
    let mut meal = Meal::called();
    meal.until("call on the bag", WAITS_MS, |meal| {
        meal.holds(bag(), CALLED)
    });
    assert!(meal.apart_m() > NEAR_M, "it has a way to go");
    assert!(!meal.holds(vampire(), GREEN_POWER));
    meal.until("meal", WAITS_MS, |meal| meal.vampire_move() == EAT_MOVE);
    assert!(meal.apart_m() <= NEAR_M, "{} m", meal.apart_m());
    meal.until("power of the bag", POWER_MS, |meal| {
        meal.holds(vampire(), GREEN_POWER)
    });
    let bag = meal.world.mobs.get(bag()).expect("bag");
    assert!(!bag.health.is_dead(), "it lives on");
}

/// No meatbag comes (it dies under the call): the vampire stands until 5 s after the start of its
/// call (retail 4.9 to 5.3 s), eats nothing and fights on.
#[test]
fn a_vampire_whose_meatbag_does_not_come_fights_on() {
    const LANDS_MS: u64 = 5_000;
    const STANDS_MS: u64 = 4_900;
    const FIGHTS_MS: u64 = 10_000;
    let mut meal = Meal::called();
    let called_ms = meal.now_ms;
    meal.until("call on the bag", LANDS_MS, |meal| {
        meal.holds(bag(), CALLED)
    });
    let health = &mut meal.world.mobs.get_mut(bag()).expect("bag").health;
    health.take(health.max());
    meal.until("attack", FIGHTS_MS, |meal| {
        assert_ne!(meal.vampire_move(), EAT_MOVE, "nothing to eat");
        meal.vampire_move().starts_with(ATTACK_MOVE)
    });
    let stood_ms = meal.now_ms - called_ms;
    assert!(stood_ms >= STANDS_MS, "it fought after {stood_ms} ms");
}
