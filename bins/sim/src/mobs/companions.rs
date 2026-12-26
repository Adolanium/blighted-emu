// SPDX-License-Identifier: AGPL-3.0-or-later
//! The mobs that go and come back with a creature ([`PlacedGroup::goes_with`]): when the body of
//! the creature goes, each mob of its group goes, also a living one, also in a fight; when the
//! creature comes back, they all stand again at once. While the creature or its body is there, a
//! dead mob of the group comes back by its own respawn time, as every mob does.
//!
//! Observed (a retail capture of an Ancient mage): the player killed her three panthers, then
//! her; 10.06 s after her death her body and the three point spawners of the panthers went in one
//! tick, and nothing else went in it. Inferred from the point spawner's own
//! `m_destroySpawnsOnDestroyed`: a panther that lives then goes too. Observed (data): her spawner
//! spawns as it is enabled (`m_spawnOnEnable`).
//!
//! This module only says who waits for a creature. The hold of the spawns
//! ([`Mobs::hold_spawns`]) takes the mobs out and puts them back.

use nw_world::child_slices::{CreatureGroup, PlacedGroup};
use rustc_hash::FxHashSet;

use super::Mobs;

/// The groups that go with a creature of this sim's spawns.
#[derive(Debug, Default)]
pub(super) struct CreatureGroups {
    groups: Vec<CreatureGroup>,
    /// The spawns whose creature did not stand at the last look.
    waiting: FxHashSet<u32>,
}

impl Mobs {
    /// Takes the groups of `groups` that go with their creature.
    pub fn set_creature_groups(&mut self, groups: &[PlacedGroup]) {
        self.creature_groups.groups = groups
            .iter()
            .filter_map(|group| group.with_creature(&self.spawns))
            .collect();
    }

    /// Looks which creatures stand now; whether that changed for a group since the last look, so
    /// that the spawns must be held again. The players then look for mobs to wake again: one may
    /// stand still where a group comes back.
    pub fn look_at_creatures(&mut self) -> bool {
        let waiting: FxHashSet<u32> = self
            .creature_groups
            .groups
            .iter()
            .filter(|group| self.creature_is_gone(group.creature))
            .flat_map(|group| group.members.iter().copied())
            .collect();
        let changed = waiting != self.creature_groups.waiting;
        if changed {
            self.creature_groups.waiting = waiting;
            self.scanned.clear();
        }
        changed
    }

    /// The spawns that have no mob until their creature stands, as of the last
    /// [`Mobs::look_at_creatures`].
    pub fn waiting_for_creature(&self) -> &FxHashSet<u32> {
        &self.creature_groups.waiting
    }

    /// Whether neither a mob nor a body of the spawn `creature` is there; so for a creature that
    /// this sim's spawns leave out. The spawn of another sim is not known here: its group stays.
    /// (The five groups of build 25810808 lie in one block with their creature, the nearest border
    /// of a cell is more than 3 m away.)
    fn creature_is_gone(&self, creature: Option<u32>) -> bool {
        creature.is_none_or(|index| {
            self.owned.contains(&index) && self.live.get(&index).is_none_or(|mob| mob.buried)
        })
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;
    use nw_sim_core::Seen;
    use nw_world::level_script::{AssetRef, SpawnerKind};
    use nw_world::records::{SpawnerRespawn, VitalsSpawn};
    use nw_world::refresh_zones::ZoneUse;

    use super::super::tests::{Flat, PLAYER, SPAWN_X, TICK_MS, every, player_at, spawn_at};
    use super::super::{RESPAWN_LOOK_MS, mob_entity};
    use super::*;
    use crate::combat::test_support::{TEST_LEVEL, TEST_MOB};
    use crate::combat::tests::test_combat;

    const MAGE: u32 = 0;
    const PANTHERS: [u32; 3] = [1, 2, 3];
    const RAT: u32 = 4;
    /// Where they stand east of the mage, metres.
    const EAST_M: [f32; 5] = [0.0, 1.0, 2.0, 3.0, 5.0];
    /// The cooldown of the mage's and of each panther's point spawner (360 s in both slices).
    const COMEBACK_S: f32 = 360.0;
    const COMEBACK_MS: u64 = 360_000;

    /// The mage, her three panthers and a rat that is not hers.
    fn spawns() -> Vec<VitalsSpawn> {
        EAST_M
            .map(|east| VitalsSpawn {
                respawn: Some(SpawnerRespawn {
                    kind: SpawnerKind::Point,
                    range_s: [COMEBACK_S; 2],
                    zone_use: ZoneUse::None,
                    zones: Vec::new(),
                }),
                ..spawn_at(SPAWN_X + east, TEST_MOB, TEST_LEVEL)
            })
            .to_vec()
    }

    /// The group of the spawns `members` around the mage's place.
    fn group(members: &[u32], goes_with: Option<u32>) -> PlacedGroup {
        let place = |index: u32| spawns()[index as usize].position;
        PlacedGroup {
            row: lowercase_crc32(TEST_MOB),
            at: place(MAGE),
            places: members.iter().map(|index| place(*index)).collect(),
            yaws_rad: Vec::new(),
            members: Vec::new(),
            slice: AssetRef::default(),
            goes_with,
        }
    }

    /// The mobs of `spawns`, all of this sim, with `group`.
    fn mobs_with(spawns: Vec<VitalsSpawn>, group: PlacedGroup) -> Mobs {
        let mut mobs = Mobs::new(spawns.into(), &test_combat());
        mobs.set_creature_groups(&[group]);
        mobs.set_cells(every);
        mobs
    }

    /// The mage with her panthers, and the rat.
    fn mage_and_panthers() -> Mobs {
        mobs_with(spawns(), group(&PANTHERS, Some(lowercase_crc32(TEST_MOB))))
    }

    /// Holds the spawns as the world does before its mobs think; whether a group changed.
    fn hold(mobs: &mut Mobs) -> bool {
        let changed = mobs.look_at_creatures();
        if changed {
            let waiting = mobs.waiting_for_creature().clone();
            mobs.hold_spawns(|index, _| !waiting.contains(&index));
        }
        changed
    }

    fn step(mobs: &mut Mobs, players: &[Seen], now_ms: u64) {
        hold(mobs);
        mobs.tick(players, now_ms, &Flat, 1);
    }

    fn kill(mobs: &mut Mobs, index: u32, now_ms: u64) {
        let mob = mobs.get_mut(mob_entity(index)).expect("a mob");
        mob.health.take(mob.health.max());
        mobs.died(mob_entity(index), now_ms);
    }

    fn entities(indexes: &[u32]) -> Vec<u64> {
        indexes.iter().map(|index| mob_entity(*index)).collect()
    }

    fn sorted(mut entities: Vec<u64>) -> Vec<u64> {
        entities.sort_unstable();
        entities
    }

    /// Whom the world has now, the dead that wait for their respawn too.
    fn there(mobs: &Mobs) -> Vec<u64> {
        sorted(mobs.live_entities())
    }

    /// The Ancient mage: her body and the three point spawners went in one tick, 10.06 s after
    /// her death, not at her death. A dead panther does not come back on its own then; all three
    /// come back with her, awake for a player who stands still there.
    #[test]
    fn a_group_goes_with_the_body_of_its_creature_and_comes_back_with_it() {
        const FIGHT_TICKS: u64 = 3;
        const PANTHER_DIED_MS: u64 = 1_000;
        const MAGE_DIED_MS: u64 = 2_000;
        const MAGE_BACK_MS: u64 = MAGE_DIED_MS + COMEBACK_MS;
        let mut mobs = mage_and_panthers();
        let players = [player_at(SPAWN_X + EAST_M[RAT as usize])];
        for tick in 0..=FIGHT_TICKS {
            step(&mut mobs, &players, tick * TICK_MS);
        }
        let fighter = mob_entity(PANTHERS[1]);
        assert_eq!(mobs.target(fighter), Some(PLAYER), "it fights");

        kill(&mut mobs, PANTHERS[0], PANTHER_DIED_MS);
        kill(&mut mobs, MAGE, MAGE_DIED_MS);
        assert!(!hold(&mut mobs), "her death alone takes none away");
        assert_eq!(there(&mobs), entities(&[MAGE, 1, 2, 3, RAT]));

        mobs.bury(mob_entity(MAGE));
        assert!(hold(&mut mobs));
        assert_eq!(there(&mobs), entities(&[MAGE, RAT]));
        assert_eq!(sorted(mobs.take_left()), entities(&PANTHERS));
        assert_eq!(mobs.target(fighter), None);

        step(&mut mobs, &players, PANTHER_DIED_MS + COMEBACK_MS);
        assert_eq!(there(&mobs), entities(&[MAGE, RAT]), "its own time is over");

        step(&mut mobs, &players, MAGE_BACK_MS);
        assert!(mobs.take_respawned().contains(&mob_entity(MAGE)));
        step(&mut mobs, &players, MAGE_BACK_MS + TICK_MS);
        let respawned = mobs.take_respawned();
        for index in PANTHERS {
            assert!(respawned.contains(&mob_entity(index)), "a new card");
            let panther = mobs.get(mob_entity(index)).expect("a panther");
            assert!(!panther.health.is_dead());
            assert!(mobs.awake.contains(&index), "a player stands there");
        }
        assert!(!hold(&mut mobs), "once");
    }

    #[test]
    fn a_dead_mob_of_a_group_comes_back_by_its_own_time_while_its_creature_lives() {
        let mut mobs = mage_and_panthers();
        kill(&mut mobs, PANTHERS[0], 0);
        step(&mut mobs, &[], COMEBACK_MS - RESPAWN_LOOK_MS);
        assert!(mobs.take_respawned().is_empty());
        step(&mut mobs, &[], COMEBACK_MS);
        assert_eq!(mobs.take_respawned(), entities(&PANTHERS[..1]));
        assert!(mobs.take_left().is_empty());
    }

    /// A creature that its time of day holds out of the world, and one that the sim leaves out.
    #[test]
    fn a_group_does_not_stand_while_the_spawn_of_its_creature_does_not() {
        let mut held = mage_and_panthers();
        held.hold_spawns(|index, _| index != MAGE);
        assert!(held.look_at_creatures());
        let waiting = held.waiting_for_creature().clone();
        held.hold_spawns(|index, _| index != MAGE && !waiting.contains(&index));
        assert_eq!(there(&held), entities(&[RAT]));
        held.hold_spawns(|index, _| !PANTHERS.contains(&index));
        assert!(hold(&mut held));
        assert_eq!(there(&held), entities(&[MAGE, 1, 2, 3, RAT]));

        let without_mage = spawns().split_off(1);
        let mut left_out = mobs_with(
            without_mage,
            group(&PANTHERS, Some(lowercase_crc32(TEST_MOB))),
        );
        assert!(hold(&mut left_out));
        assert_eq!(there(&left_out), entities(&[RAT - 1]));
    }

    /// A rat nest: its group names no creature, whatever stands on its place.
    #[test]
    fn a_rat_nest_does_not_follow_this_rule() {
        let mut mobs = mobs_with(spawns(), group(&PANTHERS, None));
        let rat = PANTHERS[0];
        kill(&mut mobs, rat, 0);
        kill(&mut mobs, MAGE, RESPAWN_LOOK_MS);
        mobs.bury(mob_entity(MAGE));
        assert!(!hold(&mut mobs));
        assert_eq!(there(&mobs), entities(&[MAGE, 1, 2, 3, RAT]));
        step(&mut mobs, &[], COMEBACK_MS);
        assert_eq!(mobs.take_respawned(), entities(&[rat]));
        assert!(mobs.take_left().is_empty());
    }

    #[test]
    fn a_group_whose_creature_another_sim_runs_stays() {
        let mut mobs = mage_and_panthers();
        mobs.set_cells(|at| at.x > SPAWN_X);
        assert!(!hold(&mut mobs));
        assert_eq!(there(&mobs), entities(&[1, 2, 3, RAT]));
    }
}
