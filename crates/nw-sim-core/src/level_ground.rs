// SPDX-License-Identifier: AGPL-3.0-or-later
//! A level's ground with its structures (level-collision note 2026-09-20): the terrain of the
//! world file and the solid shapes of the collision file ([`nw_world::collision`]). The floor
//! under a body is the higher of the two: a deck, a roof, stairs or a bridge over the terrain, as
//! the client's character stands on them; a wall is a solid on a line at a body's height. A
//! level ground can stand on another (the solids the server shows for one player over the
//! level's own). The level's roads ([`nw_world::roads`]) and water ([`nw_world::water`]) go with
//! it: the road share and the water surface of a place are the maps' where the level ground holds
//! them, else its terrain's.
//!
//! A mob's level ground ([`LevelGround::with_marks`]) stands on the solids of the mobs' `AI`
//! filter and knows the level designers' navigation marks: a mob does not stand inside a solid,
//! on a floor a mark takes away, or in water deeper than a swimming body's feet (Inferred: no
//! mob of the AI data swims, and a body this deep swims, [`SWIM_DEPTH_M`]).

use std::sync::Arc;

use nw_content::container::ContainerError;
use nw_content::layout::ContentLayout;
use nw_world::WorldFile;
use nw_world::collision::LevelCollision;
use nw_world::collision_index::{
    CollisionIndex, EntityStates, FLOOR_SEARCH_ABOVE_M, MAX_WALKABLE_SLOPE_DEG, NavMarkIndex,
    RestTops,
};
use nw_world::roads::RoadMap;
use nw_world::water::WaterMap;

use crate::character::{STEP_UP_M, SWIM_DEPTH_M};
use crate::movement::{
    CapsuleContact, ContactSolid, FLOOR_RAY_ABOVE_M, FLOOR_RAY_M, FloorPlane, Ground, Position,
};

/// How far a rest may lie over the feet that already rest there, m: the rounding of a rest
/// found again at the same place.
const REST_TOLERANCE_M: f32 = 1e-3;

/// The ground a player walks on in `level` of the content of `layout`
/// ([`LevelGround::of_player`]): its terrain, its level collision without the solids that only
/// a shown level asset brings, its water and its roads when it has them; and its sea height, m.
/// The replay tools and a bot that walks with key records stand on it as the sim's players do.
///
/// # Errors
///
/// Returns [`ContainerError`] when the world file or the collision file is missing or not valid.
pub fn player_level_ground(
    layout: &ContentLayout,
    level: &str,
) -> Result<(LevelGround<Arc<WorldFile>>, f32), ContainerError> {
    let world = Arc::new(WorldFile::load(layout, level)?);
    let collision = LevelCollision::load(layout, level)?;
    let collision = Arc::new(CollisionIndex::new(LevelCollision {
        deferred: Vec::new(),
        ..collision
    }));
    let sea_level_m = world.level.ocean_level;
    let water = WaterMap::load(layout, level).ok().map(Arc::new);
    let roads = RoadMap::load(layout, level).ok().map(Arc::new);
    Ok((
        LevelGround::of_player(world, collision, water, roads),
        sea_level_m,
    ))
}

/// The terrain of `terrain` and the structures of `collision`.
#[derive(Debug, Clone)]
pub struct LevelGround<T> {
    terrain: T,
    collision: Arc<CollisionIndex>,
    roads: Option<Arc<RoadMap>>,
    water: Option<Arc<WaterMap>>,
    marks: Option<Arc<NavMarkIndex>>,
}

impl<T: Ground> LevelGround<T> {
    /// The ground of `terrain` with the structures of `collision`.
    pub const fn new(terrain: T, collision: Arc<CollisionIndex>) -> Self {
        Self {
            terrain,
            collision,
            roads: None,
            water: None,
            marks: None,
        }
    }

    /// The ground a player walks on: `terrain` with the structures of `collision`, and the
    /// level's water `water` and roads `roads` when it has them. The sim moves its players on it,
    /// and a bot that walks with key records moves its own body on the same.
    pub fn of_player(
        terrain: T,
        collision: Arc<CollisionIndex>,
        water: Option<Arc<WaterMap>>,
        roads: Option<Arc<RoadMap>>,
    ) -> Self {
        Self {
            water,
            roads,
            ..Self::new(terrain, collision)
        }
    }

    /// The same ground as a mob's: with the navigation marks of `marks`, and its solids and
    /// water closed to a standing mob ([`Ground::no_stand`]).
    #[must_use]
    pub fn with_marks(self, marks: Arc<NavMarkIndex>) -> Self {
        Self {
            marks: Some(marks),
            ..self
        }
    }

    /// The same ground with the water of `water`.
    #[must_use]
    pub fn with_water(self, water: Arc<WaterMap>) -> Self {
        Self {
            water: Some(water),
            ..self
        }
    }

    /// The same ground with the roads of `roads`.
    #[must_use]
    pub fn with_roads(self, roads: Arc<RoadMap>) -> Self {
        Self {
            roads: Some(roads),
            ..self
        }
    }

    /// The same ground whose stated solids stand by `states`
    /// ([`CollisionIndex::with_entity_states`]).
    #[must_use]
    pub fn with_entity_states(self, states: Arc<EntityStates>) -> Self {
        Self {
            collision: Arc::new(self.collision.with_entity_states(states)),
            ..self
        }
    }

    /// The terrain.
    pub const fn terrain(&self) -> &T {
        &self.terrain
    }

    /// The structures.
    pub fn collision(&self) -> &CollisionIndex {
        &self.collision
    }
}

/// A level's ground that can stand by other states of its stated solids: the ground of one
/// player for whom an entity of the level turned alone.
pub trait StatedGround: Ground {
    /// The same ground, shared and not copied, whose stated solids stand by `states`
    /// ([`LevelGround::with_entity_states`]).
    fn over_states(&self, states: Arc<EntityStates>) -> Arc<dyn Ground + Send + Sync>;
}

impl<T: Ground + Clone + Send + Sync + 'static> StatedGround for LevelGround<T> {
    fn over_states(&self, states: Arc<EntityStates>) -> Arc<dyn Ground + Send + Sync> {
        Arc::new(self.clone().with_entity_states(states))
    }
}

impl<T: Ground> Ground for LevelGround<T> {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        self.terrain.height_at(x, y)
    }

    /// The structure's floor under the feet ([`CollisionIndex::floor_at`]) when it is above the
    /// terrain, else the terrain; the terrain too far over the feet to be stepped onto is no
    /// floor where a structure is under them (a body under an overhang of the terrain).
    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        let terrain = self.terrain.floor_at(x, y, z);
        match (self.collision.floor_at(x, y, z), terrain) {
            (Some(structure), Some(terrain)) if terrain <= z + FLOOR_SEARCH_ABOVE_M => {
                Some(structure.max(terrain))
            }
            (Some(structure), _) => Some(structure),
            (None, terrain) => terrain,
        }
    }

    /// [`Self::floor_at`] for a round bottom of radius `radius_m`: the structures' rest
    /// ([`CollisionIndex::round_floor_at`]) when it is above the terrain's, else the terrain's,
    /// the structures' rest on an edge or a corner with its feet at most `rise_m` over the floor
    /// under the centre, or no higher than the feet `z`, and that rim at most a radius over `z`
    /// (the centre of the bottom sphere there); never under the floor under the centre.
    ///
    /// A body that walks off a drop deeper than `rise_m` rests on the rim until its bottom slides
    /// off. Observed (own client trace 2026-12-13, records 482 to 484): the client's feet follow
    /// the rim with its middle 0.19 m past it, 0.69 m over the floor.
    fn round_floor_at(&self, x: f32, y: f32, z: f32, radius_m: f32, rise_m: f32) -> Option<f32> {
        let under_centre = self.floor_at(x, y, z);
        let tops = RestTops {
            rim_feet: under_centre.map_or(z + FLOOR_SEARCH_ABOVE_M, |floor| {
                (floor + rise_m).max(z + REST_TOLERANCE_M)
            }),
            rim: z + radius_m,
        };
        let terrain = self.terrain.round_floor_at(x, y, z, radius_m, rise_m);
        let rest = match (
            self.collision.round_floor_at(x, y, z, radius_m, tops),
            terrain,
        ) {
            (Some(structure), Some(terrain)) if terrain <= z + FLOOR_SEARCH_ABOVE_M => {
                Some(structure.max(terrain))
            }
            (Some(structure), _) => Some(structure),
            (None, terrain) => terrain,
        };
        under_centre.into_iter().chain(rest).reduce(f32::max)
    }

    fn round_height_at(&self, x: f32, y: f32, radius_m: f32) -> Option<f32> {
        self.terrain.round_height_at(x, y, radius_m)
    }

    /// the higher of the terrain's plane and the first solid's on the ray
    fn plane_under(&self, feet: Position) -> Option<FloorPlane> {
        let top_m = feet.z + FLOOR_RAY_ABOVE_M;
        let solid = self
            .collision
            .entering_hit(
                [feet.x, feet.y, top_m],
                [feet.x, feet.y, top_m - FLOOR_RAY_M],
            )
            .map(FloorPlane::of);
        let terrain = self
            .terrain
            .plane_under(feet)
            .filter(|plane| plane.height_m <= top_m);
        solid
            .into_iter()
            .chain(terrain)
            .max_by(|a, b| a.height_m.total_cmp(&b.height_m))
    }

    /// A wall: a wall of the terrain's ground, or the first solid surface of the structures on
    /// the line when it is too steep to stand on (a ramp or a stair's top on the line is floor,
    /// not wall).
    fn blocked(&self, from: Position, to: Position) -> bool {
        let min_up = MAX_WALKABLE_SLOPE_DEG.to_radians().cos();
        self.terrain.blocked(from, to)
            || self
                .collision
                .raycast([from.x, from.y, from.z], [to.x, to.y, to.z])
                .is_some_and(|hit| hit.normal[2] < min_up)
    }

    /// The first face of the structures that the line enters from outside, when it is too
    /// steep to stand on ([`CollisionIndex::entering_hit`]); else the terrain's wall.
    fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        let min_up = MAX_WALKABLE_SLOPE_DEG.to_radians().cos();
        self.collision
            .entering_hit([from.x, from.y, from.z], [to.x, to.y, to.z])
            .filter(|hit| hit.normal[2] < min_up)
            .and_then(|hit| {
                let across = hit.normal[0].hypot(hit.normal[1]);
                (across > f32::EPSILON).then(|| [hit.normal[0] / across, hit.normal[1] / across])
            })
            .or_else(|| self.terrain.wall(from, to))
    }

    /// The nearer of the first solid surface of the structures on the line
    /// ([`CollisionIndex::raycast`], with its level entity) and the first solid of the ground
    /// it stands on.
    fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
        let own = self
            .collision
            .raycast([from.x, from.y, from.z], [to.x, to.y, to.z])
            .map(|hit| {
                let [x, y, z] = hit.point;
                (Position { x, y, z }, hit.entity)
            });
        let distance = |at: &Position| {
            let (dx, dy, dz) = (at.x - from.x, at.y - from.y, at.z - from.z);
            dx * dx + dy * dy + dz * dz
        };
        match (own, self.terrain.first_solid(from, to)) {
            (Some(own), Some(under)) => Some(if distance(&own.0) <= distance(&under.0) {
                own
            } else {
                under
            }),
            (own, under) => own.or(under),
        }
    }

    /// The faces of the structures near the capsule
    /// ([`CollisionIndex::capsule_contacts`]) and those of the ground it stands on.
    fn capsule_contacts(
        &self,
        line: [Position; 2],
        radius_m: f32,
        reach_m: f32,
        contacts: &mut Vec<CapsuleContact>,
    ) {
        self.collision.capsule_contacts(
            line.map(|end| [end.x, end.y, end.z]),
            radius_m,
            reach_m,
            contacts,
        );
        let own = contacts.len();
        self.terrain
            .capsule_contacts(line, radius_m, reach_m, contacts);
        for solid in contacts[own..]
            .iter_mut()
            .filter_map(|contact| contact.solid.as_mut())
        {
            solid.grounds_under += 1;
        }
    }

    fn solid_top(
        &self,
        solid: ContactSolid,
        over: Position,
        behind: Position,
        depth_m: f32,
    ) -> Option<FloorPlane> {
        if let Some(grounds_under) = solid.grounds_under.checked_sub(1) {
            let solid = ContactSolid {
                grounds_under,
                ..solid
            };
            return self.terrain.solid_top(solid, over, behind, depth_m);
        }
        let [over, behind] = [over, behind].map(|at| [at.x, at.y, at.z]);
        self.collision
            .body_top(solid.body, over, behind, depth_m)
            .map(FloorPlane::of)
    }

    fn road_share(&self, x: f32, y: f32) -> f32 {
        self.roads.as_ref().map_or_else(
            || self.terrain.road_share(x, y),
            |roads| roads.road_share(x, y),
        )
    }

    fn water_surface(&self, x: f32, y: f32, sea_level_m: f32) -> Option<f32> {
        self.water.as_ref().map_or_else(
            || self.terrain.water_surface(x, y, sea_level_m),
            |water| water.surface_at(x, y),
        )
    }

    fn water_at_feet(&self, at: Position, sea_level_m: f32) -> Option<f32> {
        self.water.as_ref().map_or_else(
            || self.terrain.water_at_feet(at, sea_level_m),
            |water| water.surface_at_height(at.x, at.y, at.z),
        )
    }

    fn water_flags(&self, x: f32, y: f32) -> Option<u32> {
        self.water.as_ref().map_or_else(
            || self.terrain.water_flags(x, y),
            |water| water.flags_at(x, y),
        )
    }

    /// Inside a closed body of the level collision ([`CollisionIndex::contains`]) or a solid
    /// of the terrain's ground.
    fn inside_solid(&self, at: Position) -> bool {
        self.collision.contains([at.x, at.y, at.z]) || self.terrain.inside_solid(at)
    }

    /// A mob's ground only ([`Self::with_marks`]): the knee (a step above the feet) inside a
    /// solid, a mark under the feet, or the feet deeper under the water map's surface than a
    /// swimming body's. Under the floor of the water column a mob is dry, as a player is.
    fn no_stand(&self, feet: Position) -> bool {
        let Some(marks) = &self.marks else {
            return self.terrain.no_stand(feet);
        };
        let at = [feet.x, feet.y, feet.z];
        self.collision
            .contains([feet.x, feet.y, feet.z + STEP_UP_M])
            || marks.takes_floor(at)
            || self
                .water
                .as_ref()
                .and_then(|water| water.surface_at_height(feet.x, feet.y, feet.z))
                .is_some_and(|surface| surface - feet.z > SWIM_DEPTH_M)
            || self.terrain.no_stand(feet)
    }
}

#[cfg(test)]
mod tests {
    use nw_world::collision::{Body, Geometry, IDENTITY_AFFINE, LevelCollision};

    use super::*;
    use crate::test_support::FlatGround;

    const TERRAIN_Z: f32 = 50.0;
    const DECK_Z: f32 = 89.38;
    const TOLERANCE: f32 = 1e-4;

    /// A box deck 10 m square with its top at [`DECK_Z`], over flat terrain.
    fn ship() -> LevelGround<FlatGround> {
        let mut place = IDENTITY_AFFINE;
        place[2][3] = DECK_Z - 0.5;
        let collision = CollisionIndex::new(LevelCollision {
            level: "ftue_v2".to_owned(),
            geometries: vec![Geometry::Box {
                half_extents: [5.0, 5.0, 0.5],
            }],
            bodies: vec![Body { geometry: 0, place }],
            ..LevelCollision::default()
        });
        LevelGround::new(FlatGround(TERRAIN_Z), Arc::new(collision))
    }

    /// A mob may not stand in the deck box, nor on a deck marked as no floor, nor in a gate
    /// volume; a player's ground holds no such rule.
    #[test]
    fn a_mob_does_not_stand_in_a_solid_or_on_a_marked_floor() {
        use nw_world::collision::{NavMark, NavMarkKind};
        let player = ship();
        let feet = |x: f32, z: f32| Position { x, y: 0.0, z };
        let in_deck = feet(0.0, DECK_Z - 0.8);
        assert!(
            !player.no_stand(in_deck),
            "the players' ground has no marks"
        );
        let mark = |kind, geometry, x: f32, z: f32| {
            let mut place = IDENTITY_AFFINE;
            place[0][3] = x;
            place[2][3] = z;
            NavMark {
                kind,
                geometry,
                place,
            }
        };
        let deck_place = {
            let mut place = IDENTITY_AFFINE;
            place[2][3] = DECK_Z - 0.5;
            place
        };
        let marks = NavMarkIndex::of(
            player.collision(),
            &[
                NavMark {
                    place: deck_place,
                    ..mark(NavMarkKind::NoFloorTop, 0, 0.0, 0.0)
                },
                mark(NavMarkKind::NoFloorVolume, 0, 40.0, TERRAIN_Z),
            ],
        );
        let mob = ship().with_marks(Arc::new(marks));
        assert!(mob.no_stand(in_deck), "inside the deck box");
        assert!(mob.no_stand(feet(1.0, DECK_Z)), "on the marked deck's top");
        assert!(mob.no_stand(feet(40.0, TERRAIN_Z)), "in the gate volume");
        assert!(!mob.no_stand(feet(20.0, TERRAIN_Z)), "on the open terrain");
    }

    /// A box step 10 m square, `height_m` high, from x -5 to 5 on the flat terrain.
    fn step_on_terrain(height_m: f32) -> LevelGround<FlatGround> {
        let mut place = IDENTITY_AFFINE;
        place[2][3] = TERRAIN_Z + height_m / 2.0;
        let collision = CollisionIndex::new(LevelCollision {
            level: "lv".to_owned(),
            geometries: vec![Geometry::Box {
                half_extents: [5.0, 5.0, height_m / 2.0],
            }],
            bodies: vec![Body { geometry: 0, place }],
            ..LevelCollision::default()
        });
        LevelGround::new(FlatGround(TERRAIN_Z), Arc::new(collision))
    }

    /// A solid object over the level: a contact with the level's step names the step, not the
    /// object's body of the same number.
    #[test]
    fn a_contact_with_the_ground_under_names_its_own_solid() {
        use crate::character::PLAYER_RADIUS_M;
        const STEP_M: f32 = 0.3;
        const OBJECT_M: f32 = 0.2;
        const OVER_M: f32 = 0.4;
        const REACH_M: f32 = 0.05;
        const EDGE_X: f32 = -5.0;
        let level = step_on_terrain(STEP_M);
        let object = step_on_terrain(OBJECT_M);
        let ground = LevelGround::new(level, Arc::clone(&object.collision));
        let place = |x: f32, over_m: f32| Position {
            x,
            y: 0.0,
            z: TERRAIN_Z + over_m,
        };
        let beside = EDGE_X - PLAYER_RADIUS_M;
        let mut contacts = Vec::new();
        ground.capsule_contacts(
            [place(beside, 0.1), place(beside, 1.0)],
            PLAYER_RADIUS_M,
            REACH_M,
            &mut contacts,
        );
        let tops: std::collections::HashMap<u8, f32> = contacts
            .iter()
            .filter_map(|contact| {
                let solid = contact.solid.expect("a level's solid");
                let (over, behind) = (place(beside, OVER_M), place(EDGE_X + 0.1, OVER_M));
                let top = ground.solid_top(solid, over, behind, OVER_M)?;
                Some((solid.grounds_under, top.height_m - TERRAIN_Z))
            })
            .collect();
        assert_eq!(tops.len(), 2, "{contacts:?}");
        for (grounds_under, top_m) in [(0, OBJECT_M), (1, STEP_M)] {
            assert!((tops[&grounds_under] - top_m).abs() < TOLERANCE, "{tops:?}");
        }
    }

    /// The round bottom 0.2 m off the step's west edge rests on the edge when the step is
    /// lower than a plain step, and on the terrain beside a taller one; it never stands under
    /// the floor under its centre.
    #[test]
    fn a_round_bottom_rests_on_an_edge_only_within_a_plain_step() {
        use crate::character::PLAYER_RADIUS_M;
        const OFF_EDGE_M: f32 = 0.2;
        const LOW_STEP_M: f32 = 0.2;
        const TALL_STEP_M: f32 = 0.6;
        let edge_rise =
            (PLAYER_RADIUS_M * PLAYER_RADIUS_M - OFF_EDGE_M * OFF_EDGE_M).sqrt() - PLAYER_RADIUS_M;
        let x = -5.0 - OFF_EDGE_M;
        let rest = |ground: &LevelGround<FlatGround>, x: f32, z: f32| {
            ground
                .round_floor_at(x, 0.0, z, PLAYER_RADIUS_M, STEP_UP_M)
                .expect("a rest")
        };
        let low = rest(&step_on_terrain(LOW_STEP_M), x, TERRAIN_Z);
        assert!(
            (low - (TERRAIN_Z + LOW_STEP_M + edge_rise)).abs() < TOLERANCE,
            "on the low step's edge: {low}"
        );
        let tall = step_on_terrain(TALL_STEP_M);
        assert!(
            (rest(&tall, x, TERRAIN_Z) - TERRAIN_Z).abs() < TOLERANCE,
            "beside the tall step: its edge is its side's top"
        );
        let on_top = TERRAIN_Z + TALL_STEP_M;
        assert!(
            (rest(&tall, 0.0, on_top) - on_top).abs() < TOLERANCE,
            "on its top: the floor under the centre"
        );
    }

    /// A body on a tall step rests on its edge with its middle past it, until the edge touches its
    /// bottom steeper than [`MAX_WALKABLE_SLOPE_DEG`] (0.385 m past it). The drop is the client's
    /// own (trace 2026-12-13, record 483: 0.19 m past the rim, 0.69 m over the floor, and still on
    /// the ground).
    #[test]
    fn a_body_that_walks_off_a_tall_step_rests_on_its_edge() {
        use crate::character::PLAYER_RADIUS_M;
        const DROP_M: f32 = 0.69;
        const PAST_RIM_M: f32 = 0.19;
        const OFF_THE_RIM_M: f32 = 0.4;
        let ground = step_on_terrain(DROP_M);
        let top = TERRAIN_Z + DROP_M;
        let rest = |past_m: f32, z: f32| {
            ground
                .round_floor_at(-5.0 - past_m, 0.0, z, PLAYER_RADIUS_M, STEP_UP_M)
                .expect("a rest")
        };
        let on_rim = top - PLAYER_RADIUS_M
            + (PLAYER_RADIUS_M * PLAYER_RADIUS_M - PAST_RIM_M * PAST_RIM_M).sqrt();
        let walked_off = rest(PAST_RIM_M, top);
        assert!(
            (walked_off - on_rim).abs() < TOLERANCE,
            "on the rim: {walked_off}"
        );
        let again = rest(PAST_RIM_M, walked_off);
        assert!((again - on_rim).abs() < TOLERANCE, "it stays: {again}");
        let slid_off = rest(OFF_THE_RIM_M, walked_off);
        assert!(
            (slid_off - TERRAIN_Z).abs() < TOLERANCE,
            "slid off the rim: {slid_off}"
        );
    }

    /// The client's own places at the faults of the live run of 2026-12-11 (patched client
    /// trace, retail correction limits): the server's floor under the centre stood 0.05 to
    /// 0.32 m under the client on stairs, a rock and a roof; the round bottom's rest stands
    /// within 0.02 m of it. Beside the roof's 0.7 m ledge the rest stays under the client's
    /// feet.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_round_floor_meets_the_client_at_the_live_fault_places() {
        use crate::character::PLAYER_RADIUS_M;
        /// The most the rest may lie off the client's feet, m.
        const MATCH_M: f32 = 0.02;
        /// The places: client x, y, feet; the place's fault.
        const ON_THE_FLOOR: [(f32, f32, f32, &str); 6] = [
            (6802.602, 1360.011, 65.822, "stairs, mounted, 21:33:17.522"),
            (6806.092, 1358.144, 68.770, "stairs, mounted, 21:33:18.119"),
            (6844.906, 1349.504, 68.656, "stairs, mounted, 21:33:27.350"),
            (6866.417, 1418.742, 63.678, "rock top, 21:31:59.525"),
            (6861.89, 1411.89, 62.916, "rock top, 21:32:00.992"),
            (10072.411, 9146.087, 560.081, "house roof, 21:09:57.170"),
        ];
        const BESIDE_THE_LEDGE: (f32, f32, f32) = (10074.851, 9144.617, 560.537);
        let (ground, _) =
            crate::test_support::installed_player_ground(nw_content::layout::OPEN_WORLD_LEVEL);
        let rest = |x: f32, y: f32, z: f32| {
            ground
                .round_floor_at(x, y, z, PLAYER_RADIUS_M, STEP_UP_M)
                .expect("a floor")
        };
        for (x, y, z, place) in ON_THE_FLOOR {
            let floor = rest(x, y, z);
            assert!(
                (floor - z).abs() <= MATCH_M,
                "{place}: rest {floor}, client {z}"
            );
        }
        let (x, y, z) = BESIDE_THE_LEDGE;
        let floor = rest(x, y, z);
        assert!(floor <= z, "beside the ledge: rest {floor}, client {z}");
    }

    #[test]
    fn the_deck_is_the_floor_over_the_terrain_and_the_terrain_beside_it() {
        let ground = ship();
        let floor = ground.floor_at(1.0, 1.0, DECK_Z).expect("deck");
        assert!((floor - DECK_Z).abs() < TOLERANCE);
        assert_eq!(ground.floor_at(20.0, 1.0, DECK_Z), Some(TERRAIN_Z));
        assert_eq!(
            ground.floor_at(1.0, 1.0, TERRAIN_Z),
            Some(TERRAIN_Z),
            "under the deck"
        );
        assert_eq!(ground.height_at(1.0, 1.0), Some(TERRAIN_Z));
    }

    #[test]
    fn the_deck_s_side_is_a_wall_at_its_height() {
        let ground = ship();
        let at = |x: f32, z: f32| Position { x, y: 0.0, z };
        assert!(ground.blocked(at(-8.0, DECK_Z - 0.3), at(-2.0, DECK_Z - 0.3)));
        assert!(!ground.blocked(at(-8.0, DECK_Z + 0.3), at(-2.0, DECK_Z + 0.3)));
    }

    #[test]
    fn the_deck_s_side_is_a_wall_entered_from_outside_only() {
        let ground = ship();
        let at = |x: f32, z: f32| Position { x, y: 0.0, z };
        let normal = ground
            .wall(at(-8.0, DECK_Z - 0.3), at(-2.0, DECK_Z - 0.3))
            .expect("the deck's side");
        assert!((normal[0] + 1.0).abs() < TOLERANCE && normal[1].abs() < TOLERANCE);
        assert_eq!(
            ground.wall(at(-2.0, DECK_Z - 0.3), at(8.0, DECK_Z - 0.3)),
            None,
            "a body inside leaves it"
        );
        assert_eq!(
            ground.wall(at(-8.0, DECK_Z + 0.3), at(-2.0, DECK_Z + 0.3)),
            None,
            "the top is floor"
        );
    }

    #[test]
    fn the_road_share_is_the_road_map_s_and_passes_through_a_level_ground_on_top() {
        use nw_world::roads::RoadRegion;
        /// Region (0, 0) of 2 x 2 cells over 4 m, all road.
        const REGION_M: f32 = 4.0;
        const EDGE: u32 = 2;
        const ROAD: u8 = 1;
        let roads = Arc::new(RoadMap {
            level: "ftue_v2".to_owned(),
            region_size_m: REGION_M,
            regions: vec![RoadRegion::from_tracts(0, 0, EDGE, &[ROAD; 4], ROAD).expect("square")],
        });
        assert!(ship().road_share(1.0, 1.0).abs() < TOLERANCE, "no road map");
        let ground = ship().with_roads(roads);
        assert!((ground.road_share(1.0, 1.0) - 1.0).abs() < TOLERANCE);
        assert!(
            ground.road_share(10.0, 1.0).abs() < TOLERANCE,
            "another region"
        );
        let shown = LevelGround::new(&ground, Arc::new(CollisionIndex::default()));
        assert!((shown.road_share(1.0, 1.0) - 1.0).abs() < TOLERANCE);
    }

    #[test]
    fn the_water_surface_is_the_water_map_s_and_the_sea_without_one() {
        use nw_world::water::{WaterNode, WaterRegion};
        /// Region (0, 0) of 4 m, one lake leaf.
        const REGION_M: f32 = 4.0;
        const LAKE_M: f32 = 292.2249;
        const LAKE: u32 = 0x07;
        const SEA_M: f32 = 40.0;
        let lake = WaterNode {
            height: LAKE_M,
            floor_height: LAKE_M - 2.0,
            flags: LAKE,
        };
        let water = Arc::new(WaterMap {
            level: "newworld_vitaeeterna".to_owned(),
            region_size_m: REGION_M,
            regions: vec![WaterRegion::from_nodes(0, 0, vec![lake]).expect("one leaf")],
        });
        assert_eq!(ship().water_surface(1.0, 1.0, SEA_M), Some(SEA_M), "no map");
        let ground = ship().with_water(water);
        assert_eq!(ground.water_surface(1.0, 1.0, SEA_M), Some(LAKE_M));
        assert_eq!(ground.water_surface(10.0, 1.0, SEA_M), None, "dry");
        let shown = LevelGround::new(&ground, Arc::new(CollisionIndex::default()));
        assert_eq!(shown.water_surface(1.0, 1.0, SEA_M), Some(LAKE_M));
        let boundary = Position {
            x: 1.0,
            y: 1.0,
            z: LAKE_M - 2.0,
        };
        let below = Position {
            z: boundary.z.next_down(),
            ..boundary
        };
        assert_eq!(shown.water_at_feet(boundary, SEA_M), Some(LAKE_M));
        assert_eq!(shown.water_at_feet(below, SEA_M), None);
        assert_eq!(crate::character::swim_height_at(&shown, below, SEA_M), None);
        assert_eq!(
            crate::Footing::of(&shown, below, SEA_M).water,
            crate::footing::WaterDepth::None
        );
        assert_eq!(
            crate::Footing::of(&shown, boundary, SEA_M).water,
            crate::footing::WaterDepth::Shallow
        );
    }

    // retail spiders and rats live at 180 m under a column from 215.9 to 216.9 m
    #[test]
    fn a_mob_stands_under_the_floor_of_the_water_and_not_in_it() {
        use nw_world::water::{WaterNode, WaterRegion};
        const REGION_M: f32 = 4.0;
        const LAKE_M: f32 = 216.9;
        const BED_M: f32 = LAKE_M - 5.0;
        const CAVE_M: f32 = 180.3;
        const LAKE: u32 = 0x07;
        let lake = WaterNode {
            height: LAKE_M,
            floor_height: BED_M,
            flags: LAKE,
        };
        let water = Arc::new(WaterMap {
            level: "newworld_vitaeeterna".to_owned(),
            region_size_m: REGION_M,
            regions: vec![WaterRegion::from_nodes(0, 0, vec![lake]).expect("one leaf")],
        });
        let mob = ship()
            .with_water(water)
            .with_marks(Arc::new(NavMarkIndex::default()));
        let closed = |z| mob.no_stand(Position { x: 1.0, y: 1.0, z });
        assert!(!closed(CAVE_M), "in the cave");
        assert!(!closed(BED_M.next_down()), "just under the bed");
        assert!(closed(BED_M), "on the bed");
        assert!(closed(LAKE_M - SWIM_DEPTH_M - TOLERANCE), "deep");
        assert!(!closed(LAKE_M - SWIM_DEPTH_M + TOLERANCE), "wading");
    }

    /// Live 2026-12-12 (sim records 21023 to 21040, client trace): strafing at a table's edge
    /// 0.67 to 1.14 m over the feet, the client stopped at the edge and slid along it, while
    /// ours walked on until the standing shape no longer fitted there, and the inventory screen
    /// closed. The body now stops with the client and its standing shape fits all the way.
    #[cfg(feature = "local-data")]
    #[test]
    fn a_strafe_at_a_table_edge_stops_with_the_client_and_keeps_the_standing_fit() {
        use crate::character::{CapsuleShape, Intent, ScriptedStep, capsule_fits, yaw_axes};
        use crate::test_support::sprint_step;
        use crate::{Character, CharacterInput};
        /// The records' frame, s.
        const FRAME_S: f32 = 1.0 / 30.0;
        /// The most the stop may lie off the client's place, m. The face is 71° steep and the
        /// client's round bottom meets it under the plain step; with the client's own steps the
        /// capsule slide stops ours 0.016 m off the client's (worked out on the level's faces,
        /// 2026-12-23), nearly all of it along the face. Our feet stand 0.011 m over the client's there, and the client's bottom
        /// middle stays 0.417 m off the face where ours reaches the radius: that last 0.007 m is
        /// open.
        const MATCH_M: f32 = 0.025;
        /// The client's place before the strafe.
        const START: Position = Position {
            x: 9176.64,
            y: 9407.938,
            z: 545.374,
        };
        /// how far the client went in each record before it met the face, m (records 21023 to
        /// 21029)
        const CLIENT_STEPS_M: [f32; 7] = [0.0224, 0.0405, 0.0602, 0.0791, 0.0990, 0.1186, 0.1499];
        /// Each record's right key and camera yaw.
        const RECORDS: [(i8, f32); 18] = [
            (1, 1.941_783_5),
            (1, 1.940_972_1),
            (1, 1.936_08),
            (1, 1.929_324_3),
            (1, 1.914_269_1),
            (1, 1.865_703_2),
            (1, 1.821_507_1),
            (1, 1.820_251),
            (1, 1.820_251),
            (0, 1.820_251_3),
            (0, 1.820_251_3),
            (0, 1.820_251_3),
            (0, 1.820_251_3),
            (0, 1.823_909_4),
            (0, 1.827_290_7),
            (0, 1.827_290_7),
            (0, 1.824_384_8),
            (0, 1.822_185_4),
        ];
        /// The record where the client stopped at the edge, and its place.
        const CLIENT_STOP: (usize, [f32; 2]) = (7, [9176.456, 9408.554]);
        let (ground, _) =
            crate::test_support::installed_player_ground(nw_content::layout::OPEN_WORLD_LEVEL);
        let mut character = Character::new(START);
        for (record, (right, yaw)) in RECORDS.into_iter().enumerate() {
            let input = CharacterInput {
                intent: Intent {
                    right,
                    ..Intent::default()
                },
                yaw,
                dt_s: FRAME_S,
            };
            let mut step = sprint_step(input, character.velocity());
            if let Some(step_m) = CLIENT_STEPS_M.get(record) {
                let (_, right_way) = yaw_axes(yaw);
                step = ScriptedStep {
                    move_m: right_way.map(|part| part * step_m),
                    ..step
                };
            }
            character.step_scripted(input, step, &ground, 0.0);
            let at = character.position();
            assert!(
                capsule_fits(&ground, at, CapsuleShape::Default),
                "record {record}: {at:?}"
            );
            if record == CLIENT_STOP.0 {
                let [x, y] = CLIENT_STOP.1;
                assert!((at.x - x).hypot(at.y - y) <= MATCH_M, "the stop: {at:?}");
            }
        }
    }
}
