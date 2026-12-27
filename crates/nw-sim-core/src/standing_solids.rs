// SPDX-License-Identifier: AGPL-3.0-or-later
//! The solids a level script stands up and takes away (gates, bridges, ramps, run tiles) in the
//! mobs' ground. They stand under the walk map, so its cells are judged over them, and one
//! [`StandingSolids`] serves the tick and the way search threads.
//!
//! Observed (retail expeditions, 2026-12-27): mobs stood on script-placed bridges with the
//! level's own floor 2 to 30 m under them, and went through a closed gate on 27 of 69,999
//! places near one, against 716 of 24,899 at open ones.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use nw_world::collision_index::CollisionIndex;

use crate::character::STEP_UP_M;
use crate::level_ground::LevelGround;
use crate::movement::{CapsuleContact, ContactSolid, FloorPlane, Ground, Position};

/// The placed solids that stand now, shared by every ground over them.
#[derive(Debug, Default)]
pub struct StandingSolids {
    /// spares a level without any the lock on each question
    any: AtomicBool,
    index: RwLock<Option<Arc<CollisionIndex>>>,
}

impl StandingSolids {
    /// Stands `index` in place of what stood.
    pub fn stand(&self, index: Arc<CollisionIndex>) {
        if let Ok(mut held) = self.index.write() {
            self.any.store(true, Ordering::Release);
            *held = Some(index);
        }
    }

    /// Takes `index` away. What stands in its place by now stays: the gates of an ended instance
    /// go a tick after it, when the tiles of the next run can stand already.
    pub fn take_away(&self, index: &Arc<CollisionIndex>) {
        if let Ok(mut held) = self.index.write()
            && held
                .take_if(|standing| Arc::ptr_eq(standing, index))
                .is_some()
        {
            self.any.store(false, Ordering::Release);
        }
    }

    fn now(&self) -> Option<Arc<CollisionIndex>> {
        if !self.any.load(Ordering::Acquire) {
            return None;
        }
        self.index.read().ok()?.clone()
    }
}

/// A mobs' ground with the solids of a [`StandingSolids`] on it.
#[derive(Debug)]
pub struct StandingGround<G> {
    ground: G,
    solids: Arc<StandingSolids>,
}

impl<G: Ground> StandingGround<G> {
    /// `ground` with what stands in `solids`.
    pub const fn new(ground: G, solids: Arc<StandingSolids>) -> Self {
        Self { ground, solids }
    }

    fn ask<T>(&self, question: impl FnOnce(&dyn Ground) -> T) -> T {
        match self.solids.now() {
            Some(index) => question(&LevelGround::new(&self.ground, index)),
            None => question(&self.ground),
        }
    }

    /// Whether a placed solid is round the knee of a mob at `feet`.
    fn holds_knee(&self, feet: Position) -> bool {
        self.solids
            .now()
            .is_some_and(|index| index.contains([feet.x, feet.y, feet.z + STEP_UP_M]))
    }
}

impl<G: Ground> Ground for StandingGround<G> {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        self.ground.height_at(x, y)
    }

    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        self.ask(|ground| ground.floor_at(x, y, z))
    }

    fn round_floor_at(&self, x: f32, y: f32, z: f32, radius_m: f32, rise_m: f32) -> Option<f32> {
        self.ask(|ground| ground.round_floor_at(x, y, z, radius_m, rise_m))
    }

    fn round_height_at(&self, x: f32, y: f32, radius_m: f32) -> Option<f32> {
        self.ground.round_height_at(x, y, radius_m)
    }

    fn plane_under(&self, feet: Position) -> Option<FloorPlane> {
        self.ask(|ground| ground.plane_under(feet))
    }

    fn blocked(&self, from: Position, to: Position) -> bool {
        self.ask(|ground| ground.blocked(from, to))
    }

    fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        self.ask(|ground| ground.wall(from, to))
    }

    fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
        self.ask(|ground| ground.first_solid(from, to))
    }

    fn capsule_contacts(
        &self,
        line: [Position; 2],
        radius_m: f32,
        reach_m: f32,
        contacts: &mut Vec<CapsuleContact>,
    ) {
        self.ask(|ground| ground.capsule_contacts(line, radius_m, reach_m, contacts));
    }

    fn solid_top(
        &self,
        solid: ContactSolid,
        over: Position,
        behind: Position,
        depth_m: f32,
    ) -> Option<FloorPlane> {
        self.ask(|ground| ground.solid_top(solid, over, behind, depth_m))
    }

    fn road_share(&self, x: f32, y: f32) -> f32 {
        self.ground.road_share(x, y)
    }

    fn water_surface(&self, x: f32, y: f32, sea_level_m: f32) -> Option<f32> {
        self.ground.water_surface(x, y, sea_level_m)
    }

    fn water_at_feet(&self, at: Position, sea_level_m: f32) -> Option<f32> {
        self.ground.water_at_feet(at, sea_level_m)
    }

    fn water_flags(&self, x: f32, y: f32) -> Option<u32> {
        self.ground.water_flags(x, y)
    }

    fn inside_solid(&self, at: Position) -> bool {
        self.ask(|ground| ground.inside_solid(at))
    }

    fn no_stand(&self, feet: Position) -> bool {
        self.ground.no_stand(feet) || self.holds_knee(feet)
    }

    fn closed_by_walk_map(&self, feet: Position) -> bool {
        self.ground.closed_by_walk_map(feet)
    }

    fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.ground.no_stand_sized(feet, radius_m) || self.holds_knee(feet)
    }

    fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.ground.closed_by_walk_map_sized(feet, radius_m)
    }

    fn solids_changed(&self, min: [f32; 2], max: [f32; 2]) {
        self.ground.solids_changed(min, max);
    }
}

#[cfg(test)]
mod tests {
    use nw_world::collision::{Affine, Body, Geometry, IDENTITY_AFFINE, LevelCollision};

    use super::*;
    use crate::walk_map::{MOB_BODY, WalkMapGround};
    use crate::way_search::{SEARCH_RADIUS_M, find_path, floor_line};

    /// the bank of the ditch, and the floor of the room
    const FLOOR_Z: f32 = 50.0;
    const DITCH_M: f32 = 20.0;
    /// the ditch goes from x 0 to here
    const DITCH_WIDE_M: f32 = 10.0;
    const TOLERANCE_M: f32 = 0.05;
    const MAX_SLOPE_DEG: Option<f32> = Some(50.0);
    /// the closed gate stands across x 0, too long for a way round it
    const GATE_HALF: [f32; 3] = [0.5, SEARCH_RADIUS_M + 10.0, 3.0];

    /// Two banks with a ditch between them.
    struct Ditch;
    impl Ground for Ditch {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(if (0.0..DITCH_WIDE_M).contains(&x) {
                FLOOR_Z - DITCH_M
            } else {
                FLOOR_Z
            })
        }
    }

    /// A flat room.
    struct Room;
    impl Ground for Room {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(FLOOR_Z)
        }
    }

    fn at(x: f32, y: f32) -> Position {
        Position { x, y, z: FLOOR_Z }
    }

    fn slab(half_extents: [f32; 3], place: Affine) -> Arc<CollisionIndex> {
        Arc::new(CollisionIndex::new(LevelCollision {
            geometries: vec![Geometry::Box { half_extents }],
            bodies: vec![Body { geometry: 0, place }],
            ..LevelCollision::default()
        }))
    }

    /// A deck over the ditch, its top level with the banks.
    fn bridge() -> Arc<CollisionIndex> {
        const HALF_THICK_M: f32 = 0.25;
        const HALF_WIDE_M: f32 = 3.0;
        let mut place = IDENTITY_AFFINE;
        place[0][3] = DITCH_WIDE_M / 2.0;
        place[2][3] = FLOOR_Z - HALF_THICK_M;
        // it lies on both banks
        slab([DITCH_WIDE_M / 2.0 + 1.0, HALF_WIDE_M, HALF_THICK_M], place)
    }

    fn gate() -> Arc<CollisionIndex> {
        let mut place = IDENTITY_AFFINE;
        place[2][3] = FLOOR_Z + GATE_HALF[2];
        slab(GATE_HALF, place)
    }

    /// The mobs' ground over `level` with its walk map, and what stands on it.
    fn mobs_ground<G: Ground>(level: G) -> (WalkMapGround<StandingGround<G>>, Arc<StandingSolids>) {
        let solids = Arc::<StandingSolids>::default();
        let ground = StandingGround::new(level, Arc::clone(&solids));
        (WalkMapGround::new(ground, MOB_BODY, true), solids)
    }

    /// Stands `index` or takes it away, and clears the map cells near it, as the sim does.
    fn turn(map: &impl Ground, solids: &StandingSolids, stands: bool, index: &Arc<CollisionIndex>) {
        let area = index.area().expect("solids");
        if stands {
            solids.stand(Arc::clone(index));
        } else {
            solids.take_away(index);
        }
        let (min, max) = (area.min(), area.max());
        map.solids_changed([min[0], min[1]], [max[0], max[1]]);
    }

    /// Whether a mob has a whole way from `from` to `to`.
    fn has_way(ground: &impl Ground, from: Position, to: Position) -> bool {
        find_path(ground, from, to, MAX_SLOPE_DEG, MOB_BODY.radius_m, false)
            .is_some_and(|way| way.complete)
    }

    #[test]
    fn a_mob_walks_over_a_standing_bridge() {
        let (map, solids) = mobs_ground(Ditch);
        let (from, to) = (at(-3.0, 0.0), at(DITCH_WIDE_M + 3.0, 0.0));
        assert!(
            floor_line(&map, from, to, MAX_SLOPE_DEG).is_none(),
            "no bridge: the ditch stops it"
        );
        assert!(!has_way(&map, from, to));
        // the map keeps the bank's edge closed
        let bank = at(-MOB_BODY.radius_m / 2.0, 0.0);
        assert!(map.closed_by_walk_map(bank), "a ledge without the bridge");

        let deck = bridge();
        turn(&map, &solids, true, &deck);
        assert!(!map.closed_by_walk_map(bank), "the bridge goes on from it");
        let end = floor_line(&map, from, to, MAX_SLOPE_DEG).expect("over the bridge");
        assert!((end.z - FLOOR_Z).abs() < TOLERANCE_M, "{end:?}");
        assert!(has_way(&map, from, to));
        let middle = at(DITCH_WIDE_M / 2.0, 0.0);
        let deck_z = map
            .floor_at(middle.x, middle.y, middle.z)
            .expect("the deck");
        assert!((deck_z - FLOOR_Z).abs() < TOLERANCE_M, "{deck_z}");

        turn(&map, &solids, false, &deck);
        assert!(!has_way(&map, from, to), "the bridge is gone");
    }

    #[test]
    fn the_gates_of_an_ended_run_take_no_tiles_of_the_next_one() {
        let (map, solids) = mobs_ground(Ditch);
        let (old_gate, tiles) = (gate(), bridge());
        solids.stand(Arc::clone(&old_gate));
        solids.stand(Arc::clone(&tiles));
        solids.take_away(&old_gate);
        let floor = || map.floor_at(DITCH_WIDE_M / 2.0, 0.0, FLOOR_Z);
        assert!(
            floor().is_some_and(|z| (z - FLOOR_Z).abs() < TOLERANCE_M),
            "the tiles stay"
        );
        solids.take_away(&tiles);
        assert_eq!(floor(), Some(FLOOR_Z - DITCH_M));
    }

    #[test]
    fn a_closed_gate_stops_a_mob_until_it_opens() {
        let (map, solids) = mobs_ground(Room);
        let (from, to) = (at(-3.0, 0.0), at(3.0, 0.0));
        let closed = gate();
        turn(&map, &solids, true, &closed);
        assert!(floor_line(&map, from, to, MAX_SLOPE_DEG).is_none());
        assert!(!has_way(&map, from, to), "no way round it either");
        assert!(map.no_stand(at(0.0, 0.0)), "the inside of the gate");
        // a place the map closes for the gate alone
        let beside = at(-GATE_HALF[0] - MOB_BODY.radius_m / 2.0, 0.0);
        assert!(map.closed_by_walk_map(beside));

        turn(&map, &solids, false, &closed);
        assert!(!map.closed_by_walk_map(beside), "the kept cell went");
        assert!(floor_line(&map, from, to, MAX_SLOPE_DEG).is_some());
        assert!(has_way(&map, from, to));
    }

    #[test]
    fn a_mob_in_a_closing_gate_walks_out() {
        let (map, solids) = mobs_ground(Room);
        let closed = gate();
        turn(&map, &solids, true, &closed);
        let inside = at(0.1, 0.0);
        assert!(map.no_stand(inside));
        for out in [at(-3.0, 0.0), at(3.0, 0.0)] {
            let end = floor_line(&map, inside, out, MAX_SLOPE_DEG).expect("out of the gate");
            assert!((end.x - out.x).abs() < TOLERANCE_M, "{end:?}");
            assert!((end.z - FLOOR_Z).abs() < TOLERANCE_M, "{end:?}");
            assert!(!map.no_stand(end));
        }
    }

    #[test]
    fn a_wide_mob_keeps_its_radius_from_a_placed_gate() {
        const WIDE_M: f32 = 1.0;
        let (map, solids) = mobs_ground(Room);
        let closed = gate();
        turn(&map, &solids, true, &closed);
        let near = at(-GATE_HALF[0] - WIDE_M * 0.75, 0.0);
        assert!(!map.closed_by_walk_map(near), "the plain body fits");
        assert!(map.closed_by_walk_map_sized(near, WIDE_M));
    }
}
