// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ground as the player's character controller stands on it: its capsule's round bottom
//! rests on the floor ([`Ground::round_floor_at`]), so on a slope, a roof or a stair's nose its
//! feet stand higher than the floor right under its centre. Observed (recheck 2026-12-11, 60
//! retail open world ledgers): retail's own place stands that much higher, by the rise of a
//! sphere of the capsule's radius ([`crate::character::PLAYER_RADIUS_M`]), on the terrain, on
//! the structures and mounted alike (`nw_world::collision_index::CollisionIndex::round_floor_at`
//! holds the numbers).

use crate::movement::{CapsuleContact, ContactSolid, FloorPlane, Ground, Position};

/// `ground` with its floors where a round bottom of radius `radius_m` rests, within `rise_m`
/// ([`Ground::round_floor_at`]); every other answer is the ground's own.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RoundBottom<'a, G: ?Sized> {
    ground: &'a G,
    radius_m: f32,
    rise_m: f32,
}

impl<'a, G: Ground + ?Sized> RoundBottom<'a, G> {
    /// `ground` for a round bottom of radius `radius_m` that rests within `rise_m`
    /// ([`Ground::round_floor_at`]).
    pub(crate) const fn new(ground: &'a G, radius_m: f32, rise_m: f32) -> Self {
        Self {
            ground,
            radius_m,
            rise_m,
        }
    }
}

impl<G: Ground + ?Sized> Ground for RoundBottom<'_, G> {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        self.ground.round_height_at(x, y, self.radius_m)
    }

    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        self.ground
            .round_floor_at(x, y, z, self.radius_m, self.rise_m)
    }

    fn round_floor_at(&self, x: f32, y: f32, z: f32, radius_m: f32, rise_m: f32) -> Option<f32> {
        self.ground.round_floor_at(x, y, z, radius_m, rise_m)
    }

    fn round_height_at(&self, x: f32, y: f32, radius_m: f32) -> Option<f32> {
        self.ground.round_height_at(x, y, radius_m)
    }

    fn plane_under(&self, feet: Position) -> Option<FloorPlane> {
        self.ground.plane_under(feet)
    }

    fn blocked(&self, from: Position, to: Position) -> bool {
        self.ground.blocked(from, to)
    }

    fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        self.ground.wall(from, to)
    }

    fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
        self.ground.first_solid(from, to)
    }

    fn capsule_contacts(
        &self,
        line: [Position; 2],
        radius_m: f32,
        reach_m: f32,
        contacts: &mut Vec<CapsuleContact>,
    ) {
        self.ground
            .capsule_contacts(line, radius_m, reach_m, contacts);
    }

    fn solid_top(
        &self,
        solid: ContactSolid,
        over: Position,
        behind: Position,
        depth_m: f32,
    ) -> Option<FloorPlane> {
        self.ground.solid_top(solid, over, behind, depth_m)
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
        self.ground.inside_solid(at)
    }

    fn no_stand(&self, feet: Position) -> bool {
        self.ground.no_stand(feet)
    }

    fn closed_by_walk_map(&self, feet: Position) -> bool {
        self.ground.closed_by_walk_map(feet)
    }

    fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.ground.no_stand_sized(feet, radius_m)
    }

    fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.ground.closed_by_walk_map_sized(feet, radius_m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RADIUS_M: f32 = 0.41;
    const RISE_M: f32 = 0.376;

    /// A ground whose round answers name the radius and the rise they were asked with.
    struct Echo;

    impl Ground for Echo {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }

        fn round_floor_at(
            &self,
            _: f32,
            _: f32,
            z: f32,
            radius_m: f32,
            rise_m: f32,
        ) -> Option<f32> {
            Some(z + radius_m + rise_m)
        }

        fn round_height_at(&self, _: f32, _: f32, radius_m: f32) -> Option<f32> {
            Some(radius_m)
        }
    }

    #[test]
    fn its_floors_are_the_ground_s_round_rests_for_its_radius_and_rise() {
        const FEET_M: f32 = 2.0;
        let ground = RoundBottom::new(&Echo, RADIUS_M, RISE_M);
        assert_eq!(
            ground.floor_at(0.0, 0.0, FEET_M),
            Some(FEET_M + RADIUS_M + RISE_M)
        );
        assert_eq!(ground.height_at(0.0, 0.0), Some(RADIUS_M));
        assert_eq!(ground.road_share(0.0, 0.0), Echo.road_share(0.0, 0.0));
    }
}
