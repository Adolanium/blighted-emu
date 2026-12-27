// SPDX-License-Identifier: AGPL-3.0-or-later
//! the creatures that hang on a joint of a mob: the focus over the head of the mammoth of First
//! Light, the flower and the ooze of the hercyne broodmother. each is a mob with its own mind and
//! health; it is where its joint is and never walks.
//!
//! Observed (retail): the focus came 32 and 33 ms after the mammoth (971, 937), at his level 65 and
//! with his health, cast by its own mind, and went as his health was 0 (0 and 16 ms). the flower
//! came 62 to 65 ms after the broodmother (981, 999, 1018), at her level 75; it played its death as
//! she died (-18, 0 and 15 ms), stayed on her body and went with that.

use nw_sim_core::{Health, Position};
use rustc_hash::FxHashMap;

use super::{Mind, Mobs, OwnThing, VitalsSpawn, mob_entity, spawn_index, turned_off};

/// how long a creature on a dead body plays its death: then its health is whole again. Observed
/// (981, 999 and 1018): 18.63, 18.55 and 18.6 s after its death began
const DEATH_PLAYS_MS: u64 = 18_600;
/// the health of a creature that dies on the body of its owner (981, 999 and 1018)
const DYING_HEALTH: u32 = 1;

/// how a creature hangs on its owner
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Hang {
    /// its place in the frame of the owner, metres
    off: [f32; 3],
    /// as [`nw_ai::data::OwnLink::stays_on_body`]
    stays_on_body: bool,
}

/// where a hanging creature is
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Perch {
    /// its joint
    pub(super) at: Position,
    /// the place under it at the feet of its owner: its mind looks and reaches from there
    pub(super) foot: Position,
    /// the facing of its owner, radians
    yaw_rad: f32,
    /// its owner has a target
    pub(super) owner_fights: bool,
}

impl Mobs {
    /// the creature `own` of the slice of mob `owner` comes and hangs on it, at its level: its
    /// number
    pub fn hang_creature(&mut self, owner: u64, own: &OwnThing, now_ms: u64) -> Option<u64> {
        let (asset, link) = own.creature.zip(own.link)?;
        let of_owner = self.spawn_of(spawn_index(owner)?)?;
        let (caster, level) = (of_owner.vitals_id, of_owner.level);
        let hang = Hang {
            off: link.body,
            stays_on_body: link.stays_on_body,
        };
        let perch = self.perch(owner, hang)?;
        let spawn = VitalsSpawn {
            vitals_id: self.ai.summoned_vitals(&asset, caster)?,
            level,
            position: [perch.at.x, perch.at.y, perch.at.z],
            yaw_rad: perch.yaw_rad,
            ..VitalsSpawn::default()
        };
        self.bring_one(owner, spawn, (asset, Some(hang)), now_ms)
    }

    /// the mob that mob `index` hangs on
    pub(super) fn owner_of_hung(&self, index: u32) -> Option<u64> {
        let summoned = self.summoned.get(&index)?;
        summoned.hang.is_some().then_some(summoned.owner)
    }

    /// whether mob `entity` was hit since it came whole
    pub fn was_hurt(&self, entity: u64) -> bool {
        self.get(entity)
            .is_some_and(|mob| mob.health.current() < mob.health.max())
    }

    /// where a creature that hangs on `owner` by `hang` is
    fn perch(&self, owner: u64, hang: Hang) -> Option<Perch> {
        let mob = self.get(owner)?;
        let yaw_rad = self.facing(owner)?;
        let at = turned_off(mob.position, yaw_rad, hang.off);
        Some(Perch {
            at,
            foot: Position {
                z: mob.position.z,
                ..at
            },
            yaw_rad,
            owner_fights: mob.target().is_some(),
        })
    }

    /// the hanging creatures: index, owner and how it hangs
    fn hung(&self) -> Vec<(u32, u64, Hang)> {
        self.summoned
            .iter()
            .filter_map(|(index, summoned)| Some((*index, summoned.owner, summoned.hang?)))
            .collect()
    }

    /// where each hanging creature is as this tick starts; one whose owner is awake wakes
    pub(super) fn perches(&mut self) -> FxHashMap<u32, Perch> {
        let mut perches = FxHashMap::default();
        for (index, owner, hang) in self.hung() {
            if self.is_awake(owner) && !self.awake.contains(&index) {
                self.wake_index(index);
            }
            perches.extend(self.perch(owner, hang).map(|perch| (index, perch)));
        }
        perches
    }

    /// whether mob `entity` thinks
    pub(super) fn is_awake(&self, entity: u64) -> bool {
        spawn_index(entity).is_some_and(|index| self.awake.contains(&index))
    }

    /// the hanging creatures go where their owners went by `now_ms`, and end with them
    pub(super) fn carry_hung(&mut self, now_ms: u64) {
        for (index, owner, hang) in self.hung() {
            let body = self.get(owner).filter(|mob| !mob.buried);
            let owner_died = body.is_some_and(|mob| mob.dead_since_ms.is_some());
            if body.is_none() || owner_died && !hang.stays_on_body {
                self.dismiss(mob_entity(index));
                continue;
            }
            if owner_died {
                self.die_on_body(index, now_ms);
            }
            if let Some(perch) = self.perch(owner, hang) {
                self.put_on(index, perch);
            }
        }
    }

    /// creature `index` hangs on a mob that is dead at `now_ms`: it plays its death once. it is no
    /// kill, so nothing comes from it
    fn die_on_body(&mut self, index: u32, now_ms: u64) {
        let entity = mob_entity(index);
        match self.died_ms(entity) {
            None => {
                self.died(entity, now_ms);
                if let Some(mob) = self.live.get_mut(&index) {
                    mob.health = Health::at(DYING_HEALTH, mob.health.max());
                }
            }
            Some(died_ms) => {
                if let Some(mob) = self.live.get_mut(&index)
                    && now_ms.saturating_sub(died_ms) >= DEATH_PLAYS_MS
                    && !mob.health.is_dead()
                {
                    mob.health.refill();
                }
            }
        }
    }

    /// hanging creature `index` is at `perch`, and its home with it: no leash takes it off
    fn put_on(&mut self, index: u32, perch: Perch) {
        if let Some(mob) = self.live.get_mut(&index) {
            mob.position = perch.at;
            if let Mind::Tree(mind) = &mut mob.mind {
                mind.carried(perch.foot, perch.yaw_rad);
            }
        }
        if let Some(summoned) = self.summoned.get_mut(&index) {
            summoned.spawn.position = [perch.at.x, perch.at.y, perch.at.z];
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use nw_ai::data::{Creature, OwnLauncher, OwnLink};
    use nw_content::mob_prefabs::ASSET_ID_LEN;
    use nw_formats::objectstream::lowercase_crc32;

    use super::super::tests::{Flat, PLAYER, SPAWN_X, TICK_MS, every, player_at, spawn_at};
    use super::*;
    use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
    use crate::combat::tests::test_combat;
    use crate::mob_ai::SliceVitals;
    use crate::mob_ai::test_support::{test_ai_data, test_ai_with};

    const FOCUS: [u8; ASSET_ID_LEN] = [0x14; ASSET_ID_LEN];
    /// the place of the focus in the frame of the mammoth (937, 971)
    const PLACE: [f32; 3] = [0.0, 0.34, 7.24];
    const NEAR_M: f32 = 1e-3;
    /// past the sight of the test mob, within the wake radius
    const OUT_OF_SIGHT_M: f32 = 25.0;

    /// a mob with a creature on its joint: the mobs and the creature
    fn mammoth(stays_on_body: bool) -> (Mobs, u64) {
        let mut data = test_ai_data();
        let slice = data.intern("slices/focus.dynamicslice");
        let focus = data.archetypes[0].clone();
        data.archetypes[0].own_launchers = vec![OwnLauncher {
            slice,
            at: [0.0; 3],
            yaw_rad: 0.0,
            scale: None,
            link: Some(OwnLink {
                index: 0,
                body: PLACE,
                stays_on_body,
            }),
            creature: Some(FOCUS),
        }];
        let archetype = u32::try_from(data.archetypes.len()).expect("a few");
        data.archetypes.push(focus);
        data.creatures.push(Creature {
            asset: FOCUS,
            archetype,
        });
        data.creatures.sort_by_key(|creature| creature.asset);
        let rows = [(lowercase_crc32(TEST_MOB), FOCUS, true)];
        let ai = test_ai_with(data, &[TEST_MOB])
            .with_slice_vitals(SliceVitals::of(rows, HashMap::new()));
        let spawn = spawn_at(SPAWN_X, TEST_MOB, TEST_LEVEL);
        let mut mobs = Mobs::new(vec![spawn].into(), &test_combat());
        mobs.ai = Arc::new(ai);
        mobs.set_cells(every);
        let own = mobs.own_things(mob_entity(0));
        let [own] = own.as_slice() else {
            panic!("one creature: {own:?}");
        };
        let hung = mobs.hang_creature(mob_entity(0), own, 0);
        (mobs, hung.expect("it comes"))
    }

    fn assert_on_joint(mobs: &Mobs, hung: u64) {
        let owner = mob_entity(0);
        let joint = mobs.point_of(owner, PLACE).expect("the owner");
        let (at, home) = mobs.places(hung).expect("it hangs");
        for place in [at, home] {
            let off = [place.x - joint.x, place.y - joint.y, place.z - joint.z];
            assert!(off.iter().all(|off| off.abs() < NEAR_M), "{off:?}");
        }
    }

    fn kill_owner(mobs: &mut Mobs, now_ms: u64) {
        let owner = mobs.get_mut(mob_entity(0)).expect("the owner");
        owner.health.take(owner.health.max());
        mobs.died(mob_entity(0), now_ms);
    }

    /// retail (937): the mammoth walked, and the focus was at its place over his head in each state
    #[test]
    fn a_hanging_creature_goes_and_fights_with_its_owner() {
        const AHEAD_M: f32 = 15.0;
        const RUN_TICKS: u64 = 60;
        let (mut mobs, focus) = mammoth(false);
        assert_eq!(mobs.level(focus), Some(TEST_LEVEL));
        assert_eq!(mobs.asset(focus), Some(FOCUS));
        assert_on_joint(&mobs, focus);
        for tick in 1..=RUN_TICKS {
            mobs.tick(&[player_at(SPAWN_X + AHEAD_M)], tick * TICK_MS, &Flat, 1);
            assert_on_joint(&mobs, focus);
        }
        let (at, home) = mobs.places(mob_entity(0)).expect("the owner");
        assert!(at.horizontal_distance(home) > 1.0, "the owner ran: {at:?}");
        assert_eq!(mobs.target(mob_entity(0)), Some(PLAYER));
        assert_eq!(mobs.target(focus), Some(PLAYER));
        assert!(mobs.living_minions().is_empty(), "it is no helper");
        assert!(mobs.brought_creatures().is_empty());
        assert_eq!(mobs.bodies_facing(focus, at, None, 0).count(), 0);
    }

    /// retail: the focus went 0 and 16 ms after the health of the mammoth was 0 (937, 971)
    #[test]
    fn a_creature_that_dies_with_its_owner_goes_at_once() {
        let (mut mobs, focus) = mammoth(false);
        kill_owner(&mut mobs, TICK_MS);
        mobs.tick(&[], TICK_MS, &Flat, 1);
        assert!(mobs.get(focus).is_none());
        assert!(mobs.take_left().contains(&focus));
    }

    /// retail (981, 999, 1018): the flower played its death as the broodmother died, had 1 health,
    /// was whole again 18.6 s later and went with her body
    #[test]
    fn a_creature_that_stays_dies_on_the_body_and_goes_with_it() {
        const DIED_MS: u64 = 1_000;
        let (mut mobs, flower) = mammoth(true);
        kill_owner(&mut mobs, DIED_MS);
        mobs.carry_hung(DIED_MS);
        assert_eq!(mobs.died_ms(flower), Some(DIED_MS));
        assert_eq!(mobs.health(flower), Some(DYING_HEALTH));
        assert!(mobs.corpses().all(|(mob, _)| mob != flower));
        let from = player_at(SPAWN_X).position;
        assert!(!mobs.hurt(flower, PLAYER, from, 1, DIED_MS), "it is dead");

        mobs.carry_hung(DIED_MS + DEATH_PLAYS_MS - 1);
        assert_eq!(mobs.health(flower), Some(DYING_HEALTH));
        mobs.carry_hung(DIED_MS + DEATH_PLAYS_MS);
        assert!(!mobs.was_hurt(flower) && mobs.died_ms(flower) == Some(DIED_MS));
        assert_on_joint(&mobs, flower);

        mobs.bury(mob_entity(0));
        mobs.carry_hung(DIED_MS + DEATH_PLAYS_MS + 1);
        assert!(mobs.get(flower).is_none());
    }

    #[test]
    fn a_hit_on_a_hanging_creature_starts_the_fight_of_its_owner() {
        const TICKS: u64 = 60;
        let (mut mobs, focus) = mammoth(false);
        let player = player_at(SPAWN_X + OUT_OF_SIGHT_M);
        let run = |mobs: &mut Mobs, from_tick: u64| {
            for tick in from_tick..from_tick + TICKS {
                mobs.tick(&[player], tick * TICK_MS, &Flat, 1);
            }
        };
        run(&mut mobs, 1);
        assert_eq!(mobs.target(mob_entity(0)), None);
        assert_eq!(mobs.target(focus), None);
        assert!(mobs.hurt(focus, PLAYER, player.position, 1, TICKS * TICK_MS));
        run(&mut mobs, TICKS + 1);
        assert_eq!(mobs.target(mob_entity(0)), Some(PLAYER));
        assert_eq!(mobs.target(focus), Some(PLAYER));
    }

    /// a helper that is left alone goes for good; what hangs on a mob sleeps and wakes with it
    #[test]
    fn a_hanging_creature_sleeps_with_its_owner() {
        const TICKS: u64 = 5;
        let (mut mobs, focus) = mammoth(false);
        let step_ms = mobs.sleep_after_ms + 1;
        for tick in 1..=TICKS {
            mobs.tick(&[], tick * step_ms, &Flat, 1);
        }
        assert!(!mobs.is_awake(mob_entity(0)) && !mobs.is_awake(focus));
        assert_on_joint(&mobs, focus);
        mobs.tick(&[player_at(SPAWN_X)], (TICKS + 1) * step_ms, &Flat, 1);
        assert!(mobs.is_awake(mob_entity(0)) && mobs.is_awake(focus));
    }
}
