// SPDX-License-Identifier: AGPL-3.0-or-later
//! The random encounter scenes that wait for a player
//! ([`nw_world::random_encounters::RandomEncounters::waiting_scenes`]): their mobs do not stand
//! before the first living player is in the scene's volume.
//!
//! Observed (game paks of build 25810808): the spawners of sulfur pools 01, 02 and 05 are off as
//! the scene comes; `encounter_trigger_volume` (a box of 2 m, scaled 1.5, for players only) turns
//! them on for its first player, one time (`m_eventsOnFirstEnter`). The spawners of pools 03 and
//! 04 are on from the start.
//!
//! Observed (retail captures): the 16 mobs of 01, 02 and 05 came with the player 1 m to 6 m from
//! them, the mobs of 03 with the player 50 m to 100 m away.
//!
//! An awake scene stays awake while this sim runs its place: its mobs die and come back as any
//! spawn of the level. Inferred: no event of the slices turns a spawner off again. Unknown: when
//! retail takes the scene away so that the next one waits again.

use std::collections::HashSet;
use std::sync::Arc;

use nw_sim_core::Position;

use super::super::day_night::spawn_key;
use super::super::dungeon_script::in_volume;
use super::super::{Body, Player, SimWorld, Vitals};

impl SimWorld {
    /// Wakes the waiting scenes that a living player came to and forgets those whose place
    /// another sim runs now; a change holds the level's spawns again
    /// ([`SimWorld::recheck_timed_spawns`]).
    pub(in crate::world) fn wake_scenes(&mut self) {
        let content = Arc::clone(&self.content);
        if content.waiting_scenes.is_empty() {
            return;
        }
        let players: Vec<Position> = self
            .world
            .query::<(&Player, &Body, &Vitals)>()
            .iter(&self.world)
            .filter(|(_, _, vitals)| !vitals.health.is_dead())
            .map(|(_, body, _)| body.motion.position())
            .collect();
        let mut awake = std::mem::take(&mut self.encounter_objects.awake_scenes);
        let mut changed = false;
        for (index, scene) in content.waiting_scenes.iter().enumerate() {
            let [x, y, z] = scene.volume.place_m();
            // An instance sim has no cells: it runs its level alone.
            let here = self.instance_sim || self.owns_position(Position { x, y, z });
            let wakes = here
                && (awake.contains(&index)
                    || players.iter().any(|at| in_volume(&scene.volume, *at)));
            changed |= if wakes {
                awake.insert(index)
            } else {
                awake.remove(&index)
            };
        }
        self.encounter_objects.awake_scenes = awake;
        if changed {
            self.recheck_timed_spawns();
        }
    }

    /// The spawns of the mobs whose scene still waits for a player, by index.
    pub(in crate::world) fn asleep_spawns(&self) -> HashSet<u32> {
        let awake = &self.encounter_objects.awake_scenes;
        let asleep: HashSet<_> = self
            .content
            .waiting_scenes
            .iter()
            .enumerate()
            .filter(|(index, _)| !awake.contains(index))
            .flat_map(|(_, scene)| scene.spawns.iter().map(spawn_key))
            .collect();
        if asleep.is_empty() {
            return HashSet::new();
        }
        (0_u32..)
            .zip(self.mobs.spawns())
            .filter(|(_, spawn)| asleep.contains(&spawn_key(spawn)))
            .map(|(index, _)| index)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use nw_sim_core::Motion;
    use nw_world::collision::Geometry;
    use nw_world::dungeon_scripts::Detector;
    use nw_world::random_encounters::WaitingScene;

    use super::super::super::tests::{
        CELL_M, NOW, SERVER_TIME, admit_at, table, test_spawn, world_with_spawns,
    };
    use super::*;
    use crate::mobs::mob_entity;

    const PLAYER: u64 = 42;
    /// The place of a test player and a test spawn on the y and z axes.
    const Y_M: f32 = 10.0;
    const Z_M: f32 = 50.0;
    const SCENE_X: f32 = CELL_M / 2.0;
    /// Pool 02's two dragons stand 3.97 m to each side of the scene's place.
    const DRAGON_M: f32 = 3.97;
    /// Outside the volume, and nearer than the dragons are.
    const NEAR_M: f32 = 2.0;
    const FAR_X: f32 = 20.0;

    /// The box of `encounter_trigger_volume`: 2 m, scaled 1.5.
    fn volume() -> Detector {
        const HALF_M: f32 = 1.0;
        const SCALE: f32 = 1.5;
        Detector {
            shape: Geometry::Box {
                half_extents: [HALF_M; 3],
            },
            place: [
                [SCALE, 0.0, 0.0, SCENE_X],
                [0.0, SCALE, 0.0, Y_M],
                [0.0, 0.0, SCALE, Z_M],
            ],
        }
    }

    /// The mobs of a test world: the two of a waiting scene, and one that always stands.
    fn mobs() -> [u64; 3] {
        [mob_entity(0), mob_entity(1), mob_entity(2)]
    }

    /// A world of `sim-a` with a pool of two dragons that waits, and a player at `player_x`.
    fn pool_world(player_x: f32) -> SimWorld {
        let dragons = [
            test_spawn(SCENE_X - DRAGON_M),
            test_spawn(SCENE_X + DRAGON_M),
        ];
        let [left, right] = dragons.clone();
        let mut world = world_with_spawns(vec![left, right, test_spawn(FAR_X)]);
        let mut content = (*world.content).clone();
        content.waiting_scenes = vec![WaitingScene {
            volume: volume(),
            spawns: dragons.to_vec(),
        }];
        world.content = Arc::new(content);
        world.set_table(&table(&["sim-a"])).expect("table");
        world
            .admit(&admit_at(PLAYER, player_x, true), NOW, SERVER_TIME)
            .expect("player");
        world.hold_timed_spawns(SERVER_TIME);
        world
    }

    fn live(world: &SimWorld) -> Vec<u64> {
        let mut live = world.mobs.live_entities();
        live.sort_unstable();
        live
    }

    fn walk_to(world: &mut SimWorld, x: f32) {
        let entity = world.player_by_number(PLAYER).expect("the player");
        let limits = world.settings.limits;
        let mut body = world.world.get_mut::<Body>(entity).expect("its body");
        body.motion = Motion::new(Position { x, y: Y_M, z: Z_M }, NOW, &limits);
        world.hold_timed_spawns(SERVER_TIME);
    }

    /// Retail: the mobs of pools 01, 02 and 05 came with the player 1 m to 6 m from them.
    #[test]
    fn a_waiting_scene_comes_with_the_first_player_in_its_volume_and_stays() {
        let mut world = pool_world(SCENE_X - NEAR_M);
        let [_, _, always] = mobs();
        assert_eq!(live(&world), [always], "beside the volume is not in it");
        world.mobs.take_respawned();
        walk_to(&mut world, SCENE_X);
        assert_eq!(live(&world), mobs());
        world.mobs.take_left();
        walk_to(&mut world, FAR_X);
        assert_eq!(live(&world), mobs(), "it does not go with the player");
        assert!(world.mobs.take_left().is_empty());
    }

    /// Pools 03 and 04, whose spawners are on: no volume, no wait.
    #[test]
    fn a_scene_without_a_volume_stands_from_the_start() {
        let mut world = world_with_spawns(vec![test_spawn(SCENE_X)]);
        world.set_table(&table(&["sim-a"])).expect("table");
        world.hold_timed_spawns(SERVER_TIME);
        assert_eq!(live(&world), [mob_entity(0)]);
    }

    #[test]
    fn a_dead_player_wakes_no_scene() {
        let mut world = pool_world(SCENE_X - NEAR_M);
        let entity = world.player_by_number(PLAYER).expect("the player");
        let mut vitals = world.world.get_mut::<Vitals>(entity).expect("its vitals");
        let whole = vitals.health.max();
        vitals.health.take(whole);
        walk_to(&mut world, SCENE_X);
        let [_, _, always] = mobs();
        assert_eq!(live(&world), [always]);
    }

    #[test]
    fn a_scene_waits_again_when_its_cell_comes_back() {
        let mut world = pool_world(SCENE_X);
        walk_to(&mut world, FAR_X);
        assert_eq!(live(&world), mobs());
        world
            .set_table(&table(&["sim-b", "sim-c"]))
            .expect("a table without this sim");
        world.hold_timed_spawns(SERVER_TIME);
        assert!(live(&world).is_empty());
        world.set_table(&table(&["sim-a"])).expect("table");
        world.hold_timed_spawns(SERVER_TIME);
        let [_, _, always] = mobs();
        assert_eq!(live(&world), [always]);
    }
}
