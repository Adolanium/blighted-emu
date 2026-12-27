// SPDX-License-Identifier: AGPL-3.0-or-later
//! Movement checks (M4 spec section 7.2, parent spec section 9 item 1). The server is the judge
//! of positions: a refused move keeps the last good position, and the caller sends it back.
//!
//! Speed is checked with a distance budget, not move by move: the budget grows at the speed
//! limit, up to `burst_seconds` of movement, and each move spends its horizontal distance. The
//! average speed stays under the limit, and two honest moves that arrive close together after a
//! network delay are not refused.
//!
//! A climb spends the budget like a horizontal move; a fall is free.
//!
//! A position may be at most `ground_tolerance_m` below the floor at its place
//! ([`Ground::floor_at`]: a structure's floor or the terrain): a body that fell under the level
//! goes back. No limit over it: the server's own step makes the place, and dungeons hang
//! hundreds of metres over the terrain.
//!
//! Times are the server's own monotonic receive times in milliseconds, never a time that the
//! client sends: a client time would let a client make its own budget.

use nw_world::WorldFile;
pub use nw_world::collision_index::{CapsuleContact, ContactSolid};
use nw_world::collision_index::{MAX_WALKABLE_SLOPE_DEG, RayHit};
pub use nw_world::position::Position;
use thiserror::Error;

use crate::character::CapsuleShape;

const MILLIS_PER_SECOND: f32 = 1000.0;

/// A level without height data: every ground check is skipped (a test level, or a level whose
/// ground a client could not load: its body then holds to the server's own states).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoGround;

impl Ground for NoGround {
    fn height_at(&self, _: f32, _: f32) -> Option<f32> {
        None
    }
}

/// how far over the feet the client's ray down to the floor under the middle starts, m
/// (`FUN_141714b40`, `DAT_14804e2a0`)
pub const FLOOR_RAY_ABOVE_M: f32 = 1.7;
/// how long that ray is, m (`FUN_141714b40`, `DAT_14804e430`)
pub const FLOOR_RAY_M: f32 = 10.0;
/// how far to a side of the middle a ground that knows only heights reads its slope, m
const SLOPE_SIDE_M: f32 = 0.05;

/// the plane of the surface under a point
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloorPlane {
    /// its height there, m
    pub height_m: f32,
    /// its unit normal
    pub normal: [f32; 3],
}

impl FloorPlane {
    /// the plane of the surface at `hit`
    pub(crate) const fn of(hit: RayHit) -> Self {
        Self {
            height_m: hit.point[2],
            normal: hit.normal,
        }
    }
}

/// Ground height of a level.
pub trait Ground {
    /// Ground height at (`x`, `y`), or `None` where the level has no height data.
    fn height_at(&self, x: f32, y: f32) -> Option<f32>;

    /// The height of the floor at (`x`, `y`) under a body whose feet are at height `_z`: the
    /// ground's, unless the implementation knows other floors there (the level's structures:
    /// [`crate::LevelGround`]).
    fn floor_at(&self, x: f32, y: f32, _z: f32) -> Option<f32> {
        self.height_at(x, y)
    }

    /// The feet of a body over (`x`, `y`) whose round bottom, a sphere of radius `_radius_m`,
    /// rests on the floor, for feet at height `z` ([`Self::floor_at`]'s search): on a slope or a
    /// stair's nose higher than the floor under its centre
    /// (`nw_world::collision_index::CollisionIndex::round_floor_at`). A rest on an edge or a corner
    /// counts only with its feet up to `_rise_m` over the floor under the centre and the rim at
    /// most a radius over the feet `z`. The floor under the centre where the
    /// implementation knows no shapes.
    fn round_floor_at(&self, x: f32, y: f32, z: f32, _radius_m: f32, _rise_m: f32) -> Option<f32> {
        self.floor_at(x, y, z)
    }

    /// [`Self::round_floor_at`] on the ground alone ([`Self::height_at`]).
    fn round_height_at(&self, x: f32, y: f32, _radius_m: f32) -> Option<f32> {
        self.height_at(x, y)
    }

    /// the plane the client's ray down through the middle of a body at `feet` meets
    /// (`FUN_141714b40`), from [`FLOOR_RAY_ABOVE_M`] over the feet on. a ground that knows only
    /// heights gives the flatter side of each axis: an edge beside the point is no slope
    fn plane_under(&self, feet: Position) -> Option<FloorPlane> {
        let height_m = self.floor_at(feet.x, feet.y, feet.z)?;
        let slope = |way: [f32; 2]| {
            [SLOPE_SIDE_M, -SLOPE_SIDE_M]
                .into_iter()
                .filter_map(|side_m| {
                    let (x, y) = (feet.x + way[0] * side_m, feet.y + way[1] * side_m);
                    let run_m = (x - feet.x) + (y - feet.y);
                    Some((self.floor_at(x, y, feet.z)? - height_m) / run_m)
                })
                .min_by(|a, b| a.abs().total_cmp(&b.abs()))
                .unwrap_or_default()
        };
        let [east, north] = [[1.0, 0.0], [0.0, 1.0]].map(slope);
        let length = (east * east + north * north + 1.0).sqrt();
        Some(FloorPlane {
            height_m,
            normal: [-east / length, -north / length, 1.0 / length],
        })
    }

    /// Whether a solid stands on the straight line from `_from` to `_to`: a wall between them.
    /// No wall where the implementation knows only the terrain.
    fn blocked(&self, _from: Position, _to: Position) -> bool {
        false
    }

    /// The first wall that the straight line from `_from` to `_to` enters from outside: the
    /// outward unit normal in the ground plane of the first solid surface on it that is too
    /// steep to stand on. A line that starts inside a solid leaves it freely. No wall where the
    /// implementation knows only the terrain.
    fn wall(&self, _from: Position, _to: Position) -> Option<[f32; 2]> {
        None
    }

    /// The first solid that the straight line from `_from` to `_to` meets, either side of it:
    /// where it meets it, and the GDE id of the level entity whose solid it is (`None` for a
    /// solid of no entity, [`nw_world::collision::BodyEntity`]). None where the implementation
    /// knows only the terrain.
    fn first_solid(&self, _from: Position, _to: Position) -> Option<(Position, Option<u64>)> {
        None
    }

    /// The solids within `_reach_m` of the capsule of radius `_radius_m` around the middle line
    /// `_line` (its lower and upper end), each face's nearest point to the line, added to
    /// `_contacts` ([`nw_world::collision_index::CollisionIndex::capsule_contacts`]). None
    /// where the implementation knows only the terrain.
    fn capsule_contacts(
        &self,
        _line: [Position; 2],
        _radius_m: f32,
        _reach_m: f32,
        _contacts: &mut Vec<CapsuleContact>,
    ) {
    }

    /// The top of `_solid` alone (a contact's of [`Self::capsule_contacts`]) under `_behind`, at
    /// most `_depth_m` under it; `None` where that solid stands itself on the line from `_over` to
    /// `_behind` ([`nw_world::collision_index::CollisionIndex::body_top`]). None where the
    /// implementation knows only the terrain.
    fn solid_top(
        &self,
        _solid: ContactSolid,
        _over: Position,
        _behind: Position,
        _depth_m: f32,
    ) -> Option<FloorPlane> {
        None
    }

    /// How much of the ground at (`_x`, `_y`) is road, 0 to 1: the share of the road cells of the
    /// level's tract map in the bilinear blend around the point ([`nw_world::roads::RoadMap`]).
    /// No road where the implementation knows no tract map.
    fn road_share(&self, _x: f32, _y: f32) -> f32 {
        0.0
    }

    /// The water surface at (`_x`, `_y`) when water is there, m: the level's water map's
    /// ([`nw_world::water::WaterMap`]: the sea, lakes, rivers and ponds), or the sea at
    /// `sea_level_m` where the implementation knows no water map.
    fn water_surface(&self, _x: f32, _y: f32, sea_level_m: f32) -> Option<f32> {
        Some(sea_level_m)
    }

    /// Surface over a body's feet, excluding water above a cave or a lower floor.
    /// Grounds without a lower water boundary use the same surface at every height.
    fn water_at_feet(&self, at: Position, sea_level_m: f32) -> Option<f32> {
        self.water_surface(at.x, at.y, sea_level_m)
    }

    /// The flags of the water at (`_x`, `_y`) when water is there: the kind bits of the level's
    /// water map ([`nw_world::water::WaterMap::flags_at`]: sea `0x0a`, lake or river `0x07`,
    /// pond `0x04`). `None` where the implementation knows no water map.
    fn water_flags(&self, _x: f32, _y: f32) -> Option<u32> {
        None
    }

    /// Whether `_at` is inside a solid of the level (a closed body of its collision). Never where
    /// the implementation knows only the terrain.
    fn inside_solid(&self, _at: Position) -> bool {
        false
    }

    /// Whether a mob may not stand with its feet at `_feet`: inside a solid, or on a floor that a
    /// level designer's navigation mark takes away. Never where the implementation knows only the
    /// terrain. The water is a matter of its kind ([`crate::walk_map::SizedGround`]).
    fn no_stand(&self, _feet: Position) -> bool {
        false
    }

    /// Whether `_feet` is a place where a mob may not stand only because its body does not fit
    /// there by the walk map ([`crate::walk_map::WalkMapGround`]): a player can stand there, and
    /// a mob that goes to it has arrived at the nearest place of the map. Never without that map.
    fn closed_by_walk_map(&self, _feet: Position) -> bool {
        false
    }

    /// [`Self::no_stand`] for a mob body of radius `_radius_m` (the walk map's body of the mob's
    /// kind, [`crate::walk_map::SizedGround`]). A ground without a walk map knows no body size.
    fn no_stand_sized(&self, feet: Position, _radius_m: f32) -> bool {
        self.no_stand(feet)
    }

    /// [`Self::closed_by_walk_map`] for a mob body of radius `_radius_m`.
    fn closed_by_walk_map_sized(&self, feet: Position, _radius_m: f32) -> bool {
        self.closed_by_walk_map(feet)
    }

    /// The solids in the ground-plane box from `_min` to `_max` changed: a level entity's state
    /// changed which of its bodies stand ([`nw_world::collision_index::EntityStates`]). A ground
    /// that keeps answers about places there forgets them ([`crate::walk_map::WalkMapGround`]);
    /// nothing where the implementation keeps none.
    fn solids_changed(&self, _min: [f32; 2], _max: [f32; 2]) {}
}

/// The ground a reference names.
impl<T: Ground + ?Sized> Ground for &T {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        (**self).height_at(x, y)
    }

    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        (**self).floor_at(x, y, z)
    }

    fn round_floor_at(&self, x: f32, y: f32, z: f32, radius_m: f32, rise_m: f32) -> Option<f32> {
        (**self).round_floor_at(x, y, z, radius_m, rise_m)
    }

    fn round_height_at(&self, x: f32, y: f32, radius_m: f32) -> Option<f32> {
        (**self).round_height_at(x, y, radius_m)
    }

    fn plane_under(&self, feet: Position) -> Option<FloorPlane> {
        (**self).plane_under(feet)
    }

    fn blocked(&self, from: Position, to: Position) -> bool {
        (**self).blocked(from, to)
    }

    fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        (**self).wall(from, to)
    }

    fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
        (**self).first_solid(from, to)
    }

    fn capsule_contacts(
        &self,
        line: [Position; 2],
        radius_m: f32,
        reach_m: f32,
        contacts: &mut Vec<CapsuleContact>,
    ) {
        (**self).capsule_contacts(line, radius_m, reach_m, contacts);
    }

    fn solid_top(
        &self,
        solid: ContactSolid,
        over: Position,
        behind: Position,
        depth_m: f32,
    ) -> Option<FloorPlane> {
        (**self).solid_top(solid, over, behind, depth_m)
    }

    fn road_share(&self, x: f32, y: f32) -> f32 {
        (**self).road_share(x, y)
    }

    fn water_surface(&self, x: f32, y: f32, sea_level_m: f32) -> Option<f32> {
        (**self).water_surface(x, y, sea_level_m)
    }

    fn water_at_feet(&self, at: Position, sea_level_m: f32) -> Option<f32> {
        (**self).water_at_feet(at, sea_level_m)
    }

    fn water_flags(&self, x: f32, y: f32) -> Option<u32> {
        (**self).water_flags(x, y)
    }

    fn inside_solid(&self, at: Position) -> bool {
        (**self).inside_solid(at)
    }

    fn no_stand(&self, feet: Position) -> bool {
        (**self).no_stand(feet)
    }

    fn closed_by_walk_map(&self, feet: Position) -> bool {
        (**self).closed_by_walk_map(feet)
    }

    fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
        (**self).no_stand_sized(feet, radius_m)
    }

    fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
        (**self).closed_by_walk_map_sized(feet, radius_m)
    }

    fn solids_changed(&self, min: [f32; 2], max: [f32; 2]) {
        (**self).solids_changed(min, max);
    }
}

/// The ground a shared value holds.
impl<T: Ground + ?Sized> Ground for std::sync::Arc<T> {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        (**self).height_at(x, y)
    }

    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        (**self).floor_at(x, y, z)
    }

    fn round_floor_at(&self, x: f32, y: f32, z: f32, radius_m: f32, rise_m: f32) -> Option<f32> {
        (**self).round_floor_at(x, y, z, radius_m, rise_m)
    }

    fn round_height_at(&self, x: f32, y: f32, radius_m: f32) -> Option<f32> {
        (**self).round_height_at(x, y, radius_m)
    }

    fn plane_under(&self, feet: Position) -> Option<FloorPlane> {
        (**self).plane_under(feet)
    }

    fn blocked(&self, from: Position, to: Position) -> bool {
        (**self).blocked(from, to)
    }

    fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        (**self).wall(from, to)
    }

    fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
        (**self).first_solid(from, to)
    }

    fn capsule_contacts(
        &self,
        line: [Position; 2],
        radius_m: f32,
        reach_m: f32,
        contacts: &mut Vec<CapsuleContact>,
    ) {
        (**self).capsule_contacts(line, radius_m, reach_m, contacts);
    }

    fn solid_top(
        &self,
        solid: ContactSolid,
        over: Position,
        behind: Position,
        depth_m: f32,
    ) -> Option<FloorPlane> {
        (**self).solid_top(solid, over, behind, depth_m)
    }

    fn road_share(&self, x: f32, y: f32) -> f32 {
        (**self).road_share(x, y)
    }

    fn water_surface(&self, x: f32, y: f32, sea_level_m: f32) -> Option<f32> {
        (**self).water_surface(x, y, sea_level_m)
    }

    fn water_at_feet(&self, at: Position, sea_level_m: f32) -> Option<f32> {
        (**self).water_at_feet(at, sea_level_m)
    }

    fn water_flags(&self, x: f32, y: f32) -> Option<u32> {
        (**self).water_flags(x, y)
    }

    fn inside_solid(&self, at: Position) -> bool {
        (**self).inside_solid(at)
    }

    fn no_stand(&self, feet: Position) -> bool {
        (**self).no_stand(feet)
    }

    fn closed_by_walk_map(&self, feet: Position) -> bool {
        (**self).closed_by_walk_map(feet)
    }

    fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
        (**self).no_stand_sized(feet, radius_m)
    }

    fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
        (**self).closed_by_walk_map_sized(feet, radius_m)
    }

    fn solids_changed(&self, min: [f32; 2], max: [f32; 2]) {
        (**self).solids_changed(min, max);
    }
}

impl Ground for WorldFile {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        Self::height_at(self, x, y)
    }

    /// The terrain is a smooth height grid: the round bottom rests on its slope at the centre,
    /// [`round_rest_on_slope`].
    fn round_floor_at(&self, x: f32, y: f32, _z: f32, radius_m: f32, _rise_m: f32) -> Option<f32> {
        self.round_height_at(x, y, radius_m)
    }

    fn round_height_at(&self, x: f32, y: f32, radius_m: f32) -> Option<f32> {
        round_rest_on_slope(|x, y| Self::height_at(self, x, y), x, y, radius_m)
    }
}

/// The feet of a round bottom of radius `radius_m` over (`x`, `y`) resting on the smooth
/// surface of heights `height_at`: on the plane of the surface's slope across the bottom (the
/// heights a radius to each side), the centre a radius off the plane, so the feet stand
/// `radius (1 / cos slope - 1)` over the height under the centre. Inferred: the terrain's grid
/// samples lie a metre or more apart, so its slope barely bends under a 0.41 m bottom; checked
/// against the rest on a 5 cm grid of floor heights over the bottom (`floorat`, recheck
/// 2026-12-11). Where a side has no height, or the slope is steeper than the capsule stands on
/// ([`MAX_WALKABLE_SLOPE_DEG`]), the height under the centre. Observed (retail tutorial capture
/// `newchar-retail-2026-09-18`, 337.6 s, under the ship's ramp at 496.4, 362.1): a terrain cliff
/// of about 77 degrees gave a rest 1.4 m over the terrain and 1.02 m over the client on the
/// ramp; the replay body stood still a second there while the client walked down.
fn round_rest_on_slope(
    height_at: impl Fn(f32, f32) -> Option<f32>,
    x: f32,
    y: f32,
    radius_m: f32,
) -> Option<f32> {
    let centre = height_at(x, y)?;
    let slope = |low: Option<f32>, high: Option<f32>| {
        low.zip(high)
            .map(|(low, high)| (high - low) / (2.0 * radius_m))
    };
    let (Some(east), Some(north)) = (
        slope(height_at(x - radius_m, y), height_at(x + radius_m, y)),
        slope(height_at(x, y - radius_m), height_at(x, y + radius_m)),
    ) else {
        return Some(centre);
    };
    let grade_squared = east * east + north * north;
    if grade_squared > MAX_WALKABLE_SLOPE_DEG.to_radians().tan().powi(2) {
        return Some(centre);
    }
    Some(centre + radius_m * ((1.0 + grade_squared).sqrt() - 1.0))
}

/// The ground area of one cell; a position outside it is refused.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellBounds {
    /// Smallest x.
    pub min_x: f32,
    /// Smallest y.
    pub min_y: f32,
    /// Largest x.
    pub max_x: f32,
    /// Largest y.
    pub max_y: f32,
}

impl CellBounds {
    fn contains(&self, position: Position) -> bool {
        (self.min_x..=self.max_x).contains(&position.x)
            && (self.min_y..=self.max_y).contains(&position.y)
    }
}

/// Movement limits from the `sim` configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveLimits {
    /// Highest average speed: the run speed plus the margin.
    pub max_speed_mps: f32,
    /// Seconds of movement the distance budget can hold. One move is never longer than
    /// `max_speed_mps * burst_seconds`, so this must be longer than the longest gap between two
    /// movement messages of an honest client.
    pub burst_seconds: f32,
    /// How far a position may be below the ground.
    pub ground_tolerance_m: f32,
}

/// A movement limit that is not a usable number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("movement limit `{name}` must be a finite number {rule}")]
pub struct MoveLimitsError {
    /// The limit.
    pub name: &'static str,
    /// What it must be.
    pub rule: &'static str,
}

const ABOVE_ZERO: &str = "above 0";
const NOT_NEGATIVE: &str = "of at least 0";

impl MoveLimits {
    /// Limits with `max_speed_mps = run_speed_mps * (1 + speed_margin)`.
    ///
    /// # Errors
    ///
    /// Returns [`MoveLimitsError`] for a value that is not finite, a speed or burst of 0 or less,
    /// or a margin or height below 0. A NaN limit would accept every move.
    pub fn new(
        run_speed_mps: f32,
        speed_margin: f32,
        burst_seconds: f32,
        ground_tolerance_m: f32,
    ) -> Result<Self, MoveLimitsError> {
        let positive = [
            ("run_speed_mps", run_speed_mps),
            ("burst_seconds", burst_seconds),
        ];
        let not_negative = [
            ("speed_margin", speed_margin),
            ("ground_tolerance_m", ground_tolerance_m),
        ];
        let bad = positive
            .into_iter()
            .find(|(_, value)| !(value.is_finite() && *value > 0.0))
            .map(|(name, _)| MoveLimitsError {
                name,
                rule: ABOVE_ZERO,
            })
            .or_else(|| {
                not_negative
                    .into_iter()
                    .find(|(_, value)| !(value.is_finite() && *value >= 0.0))
                    .map(|(name, _)| MoveLimitsError {
                        name,
                        rule: NOT_NEGATIVE,
                    })
            });
        if let Some(error) = bad {
            return Err(error);
        }
        Ok(Self {
            max_speed_mps: run_speed_mps * (1.0 + speed_margin),
            burst_seconds,
            ground_tolerance_m,
        })
    }

    /// The longest move the distance budget allows: `max_speed_mps * burst_seconds`.
    pub fn max_budget_m(&self) -> f32 {
        self.max_speed_mps * self.burst_seconds
    }

    /// Whether `at` is at most `ground_tolerance_m` below the floor of `ground` there, `None`
    /// with no floor. A height that is not finite is not.
    fn over_floor(&self, ground: &(impl Ground + ?Sized), at: Position) -> Option<bool> {
        let floor = ground.floor_at(at.x, at.y, at.z)?;
        Some(at.z >= floor - self.ground_tolerance_m)
    }

    /// `position` standing where an arriving player starts on `ground`, with the sea at
    /// `sea_level_m`: on the floor under it (the terrain, or a structure's floor), or at the
    /// swim height where water is over that floor; from the terrain when it is under the
    /// floor, or under the terrain with no floor near its feet. A place inside a solid (a saved
    /// spot in a wall that stood again) gives the nearest place where the body stands
    /// ([`crate::character::out_of_solid`]). Unchanged where the level has no height data.
    ///
    /// Observed (2026-11-07): retail's first own position at a login is 0.00 to 0.08 m over the
    /// floor (`general-other-01` at 501 ms, a store-horse capture at 4302 ms on a structure 9.7 m
    /// over the terrain), while the saved spot is the last client position, in the air in 930 of
    /// 75,478 on-foot samples of `general-other-01` (up to 8.7 m): live, a login dropped the
    /// player a few feet.
    pub fn onto_ground(
        &self,
        ground: &(impl Ground + ?Sized),
        position: Position,
        sea_level_m: f32,
    ) -> Position {
        let Some(terrain) = ground.height_at(position.x, position.y) else {
            return position;
        };
        // under the terrain only a floor near the feet counts, as in a cave: a deep one is a fall
        let reach = self.ground_tolerance_m;
        let stands = ground
            .floor_at(position.x, position.y, position.z)
            .is_some_and(|floor| {
                position.z >= floor - reach
                    && (position.z >= terrain - reach || position.z <= floor + reach)
            });
        let from = if stands { position.z } else { terrain };
        let floor = ground
            .floor_at(position.x, position.y, from)
            .unwrap_or(terrain);
        let feet = Position {
            z: floor,
            ..position
        };
        let z = ground
            .water_at_feet(feet, sea_level_m)
            .map(crate::character::swim_floor)
            .map_or(floor, |swim| swim.max(floor));
        let arrived = Position { z, ..position };
        crate::character::out_of_solid(ground, arrived, CapsuleShape::Default, sea_level_m)
            .unwrap_or(arrived)
    }
}

/// Why a move was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveRefusal {
    /// A coordinate is not a finite number.
    NotFinite,
    /// The position is outside the cell.
    OutOfBounds,
    /// The move time is before the last good move.
    TimeWentBack,
    /// The move is longer than the distance budget.
    TooFast,
    /// The position is under the floor.
    OffGround,
}

impl MoveRefusal {
    /// Metric label.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::NotFinite => "not_finite",
            Self::OutOfBounds => "out_of_bounds",
            Self::TimeWentBack => "time_went_back",
            Self::TooFast => "too_fast",
            Self::OffGround => "off_ground",
        }
    }
}

/// Whether the ground check ran for an accepted move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundCheck {
    /// The level has height data at the position, and the check passed.
    Checked,
    /// The level has no height data at the position; the check was skipped.
    NoGround,
}

/// The movement state that crosses a handoff (M5 spec section 7.4). Each `sim` has its own
/// monotonic clock, so the time of the last good move travels as an age.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionState {
    /// The last good position.
    pub position: Position,
    /// Milliseconds since the last good move.
    pub move_age_ms: u64,
    /// The distance budget left, in metres.
    pub budget_m: f32,
}

/// What a move to a place costs from the last good position: the distance it spends of the
/// budget and the server time since the last good move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Jump {
    /// The horizontal distance plus the climb, metres.
    pub cost_m: f32,
    /// Server milliseconds since the last good move.
    pub elapsed_ms: u64,
}

/// The checked movement of one entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    position: Position,
    time_ms: u64,
    budget_m: f32,
    /// The ground-plane velocity of the last good move, m/s.
    velocity: [f32; 2],
}

impl Motion {
    /// An entity at `position` at server time `received_ms`, with a full distance budget.
    pub fn new(position: Position, received_ms: u64, limits: &MoveLimits) -> Self {
        Self {
            position,
            time_ms: received_ms,
            budget_m: limits.max_budget_m(),
            velocity: [0.0; 2],
        }
    }

    /// The last good position.
    pub const fn position(&self) -> Position {
        self.position
    }

    /// Server time of the last good move (or of the start).
    pub const fn moved_ms(&self) -> u64 {
        self.time_ms
    }

    /// The ground-plane velocity of the last good move (m/s); still at the start and after an
    /// import.
    pub const fn velocity(&self) -> [f32; 2] {
        self.velocity
    }

    /// The state at server time `now_ms`, for another `sim`.
    pub const fn export(&self, now_ms: u64) -> MotionState {
        MotionState {
            position: self.position,
            move_age_ms: now_ms.saturating_sub(self.time_ms),
            budget_m: self.budget_m,
        }
    }

    /// The motion of `state` on this `sim`'s clock at `now_ms`. A budget above the limit is
    /// lowered to it, and a budget that is not a number is 0, so no state can buy a longer move.
    pub fn import(state: MotionState, now_ms: u64, limits: &MoveLimits) -> Self {
        let budget_m = if state.budget_m.is_finite() {
            state.budget_m.clamp(0.0, limits.max_budget_m())
        } else {
            0.0
        };
        Self {
            position: state.position,
            time_ms: now_ms.saturating_sub(state.move_age_ms),
            budget_m,
            velocity: [0.0; 2],
        }
    }

    /// What a move to `next` received at `received_ms` costs from the last good position. A time
    /// before the last good move gives 0 ms.
    pub fn jump(&self, next: Position, received_ms: u64) -> Jump {
        Jump {
            cost_m: self.cost_m(next),
            elapsed_ms: received_ms.saturating_sub(self.time_ms),
        }
    }

    /// The budget a move to `next` spends: its horizontal distance plus its climb.
    fn cost_m(&self, next: Position) -> f32 {
        let climb = (next.z - self.position.z).max(0.0);
        self.position.horizontal_distance(next) + climb
    }

    /// Checks a move to `next` that the server received at `received_ms` (its own monotonic clock,
    /// never the client's). An accepted move becomes the last good position; a refused move
    /// changes nothing.
    ///
    /// # Errors
    ///
    /// Returns the [`MoveRefusal`] of the first check that fails.
    pub fn try_move(
        &mut self,
        limits: &MoveLimits,
        ground: &(impl Ground + ?Sized),
        bounds: &CellBounds,
        next: Position,
        received_ms: u64,
    ) -> Result<GroundCheck, MoveRefusal> {
        if !next.is_finite() {
            return Err(MoveRefusal::NotFinite);
        }
        if !bounds.contains(next) {
            return Err(MoveRefusal::OutOfBounds);
        }
        let Some(elapsed_ms) = received_ms.checked_sub(self.time_ms) else {
            return Err(MoveRefusal::TimeWentBack);
        };
        let earned = limits.max_speed_mps * elapsed_ms as f32 / MILLIS_PER_SECOND;
        let budget = (self.budget_m + earned).min(limits.max_budget_m());
        let cost = self.cost_m(next);
        if cost > budget {
            return Err(MoveRefusal::TooFast);
        }
        let check = match limits.over_floor(ground, next) {
            Some(false) => return Err(MoveRefusal::OffGround),
            Some(true) => GroundCheck::Checked,
            None => GroundCheck::NoGround,
        };
        let velocity = if elapsed_ms == 0 {
            self.velocity
        } else {
            let seconds = elapsed_ms as f32 / MILLIS_PER_SECOND;
            [
                (next.x - self.position.x) / seconds,
                (next.y - self.position.y) / seconds,
            ]
        };
        *self = Self {
            position: next,
            time_ms: received_ms,
            budget_m: budget - cost,
            velocity,
        };
        Ok(check)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The player capsule's radius, m.
    const ROUND_RADIUS_M: f32 = 0.41;
    const ROUND_CLOSE_M: f32 = 1e-4;

    #[test]
    fn a_round_bottom_rests_on_a_level_surface_at_its_height() {
        let rest = round_rest_on_slope(|_, _| Some(GROUND_HEIGHT), 3.0, 4.0, ROUND_RADIUS_M);
        assert_eq!(rest, Some(GROUND_HEIGHT));
    }

    #[test]
    fn a_round_bottom_stands_higher_on_a_slope_by_its_slope() {
        const SLOPE_DEG: f32 = 35.0;
        let grade = SLOPE_DEG.to_radians().tan();
        let rest = round_rest_on_slope(|x, _| Some(x * grade), 0.0, 0.0, ROUND_RADIUS_M)
            .expect("a height");
        let expected = ROUND_RADIUS_M * (1.0 / SLOPE_DEG.to_radians().cos() - 1.0);
        assert!(
            (rest - expected).abs() < ROUND_CLOSE_M,
            "{rest} against {expected}"
        );
    }

    #[test]
    fn a_round_bottom_on_a_slope_steeper_than_it_stands_on_rests_at_the_height_under_its_centre() {
        const SLOPE_DEG: f32 = 75.0;
        let grade = SLOPE_DEG.to_radians().tan();
        let rest = round_rest_on_slope(|x, _| Some(x * grade), 0.0, 0.0, ROUND_RADIUS_M);
        assert_eq!(rest, Some(0.0));
    }

    #[test]
    fn a_round_bottom_with_no_height_beside_it_rests_at_the_height_under_its_centre() {
        let rest =
            round_rest_on_slope(|x, y| (x >= 0.0).then_some(x + y), 0.0, 0.0, ROUND_RADIUS_M);
        assert_eq!(rest, Some(0.0));
    }

    const RUN_SPEED: f32 = 6.0;
    const MARGIN: f32 = 0.2;
    const BURST: f32 = 1.0;
    const BELOW: f32 = 2.0;
    /// Higher than any building.
    const HIGH_M: f32 = 300.0;
    const GROUND_HEIGHT: f32 = 100.0;
    const CELL_SIZE: f32 = 2048.0;
    const STEP_MS: u64 = 1000;
    const START_MS: u64 = 10_000;
    const TOLERANCE: f32 = 1e-5;

    /// Flat ground at [`GROUND_HEIGHT`] for x below 1000; no data elsewhere.
    struct Flat;

    impl Ground for Flat {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            (x < 1000.0).then_some(GROUND_HEIGHT)
        }
    }

    fn limits() -> MoveLimits {
        MoveLimits::new(RUN_SPEED, MARGIN, BURST, BELOW).expect("limits")
    }

    fn bounds() -> CellBounds {
        CellBounds {
            min_x: 0.0,
            min_y: 0.0,
            max_x: CELL_SIZE,
            max_y: CELL_SIZE,
        }
    }

    fn at(x: f32, z: f32) -> Position {
        Position { x, y: 10.0, z }
    }

    fn start() -> Motion {
        Motion::new(at(10.0, GROUND_HEIGHT), START_MS, &limits())
    }

    /// A clock of another `sim`, far from [`START_MS`].
    const OTHER_CLOCK_MS: u64 = 50_000;
    const EXPORT_DELAY_MS: u64 = 100;
    const HUGE_BUDGET_M: f32 = 1000.0;

    #[test]
    fn a_motion_continues_after_export_and_import() {
        let mut motion = start();
        let half = START_MS + STEP_MS / 2;
        let first = at(13.0, GROUND_HEIGHT);
        motion
            .try_move(&limits(), &Flat, &bounds(), first, half)
            .expect("first");
        let state = motion.export(half + EXPORT_DELAY_MS);
        assert_eq!(state.position, first);
        assert_eq!(state.move_age_ms, EXPORT_DELAY_MS);
        // Left: 7.2 - 3 m; earned since: 0.72 m per 100 ms.
        let reach = 13.0 + (7.2 - 3.0) + 0.72;
        let fresh = || Motion::import(state, OTHER_CLOCK_MS, &limits());
        let inside = at(reach - 0.05, GROUND_HEIGHT);
        assert_eq!(
            fresh().try_move(&limits(), &Flat, &bounds(), inside, OTHER_CLOCK_MS),
            Ok(GroundCheck::Checked)
        );
        let outside = at(reach + 0.05, GROUND_HEIGHT);
        assert_eq!(
            fresh().try_move(&limits(), &Flat, &bounds(), outside, OTHER_CLOCK_MS),
            Err(MoveRefusal::TooFast)
        );
    }

    #[test]
    fn an_imported_budget_is_clamped_and_an_old_age_saturates() {
        let state = MotionState {
            position: at(10.0, GROUND_HEIGHT),
            move_age_ms: u64::MAX,
            budget_m: HUGE_BUDGET_M,
        };
        let motion = Motion::import(state, OTHER_CLOCK_MS, &limits());
        assert_eq!(
            motion.export(OTHER_CLOCK_MS).budget_m,
            limits().max_speed_mps * BURST
        );
        assert_eq!(motion.export(OTHER_CLOCK_MS).move_age_ms, OTHER_CLOCK_MS);
        let broken = MotionState {
            budget_m: f32::NAN,
            ..state
        };
        assert_eq!(
            Motion::import(broken, OTHER_CLOCK_MS, &limits())
                .export(OTHER_CLOCK_MS)
                .budget_m,
            0.0
        );
    }

    #[test]
    fn the_limit_is_run_speed_plus_the_margin() {
        assert!((limits().max_speed_mps - 7.2).abs() < TOLERANCE);
    }

    #[test]
    fn a_run_is_accepted_and_moves_the_entity() {
        let mut motion = start();
        let next = at(16.0, GROUND_HEIGHT);
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), next, START_MS + STEP_MS),
            Ok(GroundCheck::Checked)
        );
        assert_eq!(motion.position(), next);
    }

    #[test]
    fn a_good_move_sets_the_velocity_and_a_refused_one_keeps_it() {
        let mut motion = start();
        assert_eq!(motion.velocity(), [0.0; 2], "still at the start");
        motion
            .try_move(
                &limits(),
                &Flat,
                &bounds(),
                at(16.0, GROUND_HEIGHT),
                START_MS + STEP_MS,
            )
            .expect("run");
        // 6 m east in one second.
        assert_eq!(motion.velocity(), [RUN_SPEED, 0.0]);
        let too_far = at(100.0, GROUND_HEIGHT);
        assert!(
            motion
                .try_move(&limits(), &Flat, &bounds(), too_far, START_MS + 2 * STEP_MS)
                .is_err()
        );
        assert_eq!(motion.velocity(), [RUN_SPEED, 0.0]);
        motion
            .try_move(
                &limits(),
                &Flat,
                &bounds(),
                at(16.0, GROUND_HEIGHT),
                START_MS + 3 * STEP_MS,
            )
            .expect("stand");
        assert_eq!(motion.velocity(), [0.0; 2], "standing still");
    }

    #[test]
    fn a_move_beyond_the_budget_is_refused_and_keeps_the_last_good_position() {
        let mut motion = start();
        let far = at(30.0, GROUND_HEIGHT);
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), far, START_MS + STEP_MS),
            Err(MoveRefusal::TooFast)
        );
        assert_eq!(motion.position(), at(10.0, GROUND_HEIGHT));
    }

    #[test]
    fn moves_that_arrive_close_together_use_the_saved_budget() {
        let mut motion = start();
        let half = STEP_MS / 2;
        let first = at(13.0, GROUND_HEIGHT);
        motion
            .try_move(&limits(), &Flat, &bounds(), first, START_MS + half)
            .expect("first half");
        let second = at(16.0, GROUND_HEIGHT);
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), second, START_MS + half + 1),
            Ok(GroundCheck::Checked)
        );
        let third = at(30.0, GROUND_HEIGHT);
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), third, START_MS + half + 2),
            Err(MoveRefusal::TooFast)
        );
    }

    #[test]
    fn under_the_ground_is_refused_and_high_above_it_is_not() {
        let time = START_MS + STEP_MS;
        let mut low = start();
        assert_eq!(
            low.try_move(
                &limits(),
                &Flat,
                &bounds(),
                at(11.0, GROUND_HEIGHT - BELOW - 0.5),
                time
            ),
            Err(MoveRefusal::OffGround)
        );
        let high_up = GROUND_HEIGHT + HIGH_M;
        let mut high = Motion::new(at(10.0, high_up), START_MS, &limits());
        assert_eq!(
            high.try_move(&limits(), &Flat, &bounds(), at(11.0, high_up), time),
            Ok(GroundCheck::Checked)
        );
    }

    /// Flat ground with a roof over part of it, and the sea over the ground east of it.
    struct Roofed;

    /// The roof's height over [`GROUND_HEIGHT`], and where the roof and the sea start.
    const ROOF_M: f32 = 9.7;
    const ROOF_FROM_X: f32 = 20.0;
    const SEA_FROM_X: f32 = 40.0;
    /// The sea's level over [`GROUND_HEIGHT`].
    const SEA_DEPTH_M: f32 = 5.0;

    impl Ground for Roofed {
        fn height_at(&self, x: f32, y: f32) -> Option<f32> {
            Flat.height_at(x, y)
        }

        fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
            let roof = GROUND_HEIGHT + ROOF_M;
            if (ROOF_FROM_X..SEA_FROM_X).contains(&x) && z >= roof {
                Some(roof)
            } else {
                self.height_at(x, y)
            }
        }

        fn water_surface(&self, x: f32, _y: f32, sea_level_m: f32) -> Option<f32> {
            (x >= SEA_FROM_X).then_some(sea_level_m)
        }
    }

    /// A room under the terrain: its floor holds moves and arrivals, the rock beside it none.
    #[test]
    fn a_floor_under_the_terrain_holds_moves_and_arrivals() {
        struct Cave;
        /// The cave's floor under [`GROUND_HEIGHT`], and where it ends.
        const CAVE_M: f32 = 30.0;
        const CAVE_TO_X: f32 = 20.0;
        impl Ground for Cave {
            fn height_at(&self, x: f32, y: f32) -> Option<f32> {
                Flat.height_at(x, y)
            }

            fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
                if x < CAVE_TO_X && z < GROUND_HEIGHT - BELOW {
                    Some(GROUND_HEIGHT - CAVE_M)
                } else {
                    self.height_at(x, y)
                }
            }
        }
        let floor = GROUND_HEIGHT - CAVE_M;
        let time = START_MS + STEP_MS;
        let stands = at(CAVE_TO_X - 1.0, floor);
        let start = Motion::new(stands, START_MS, &limits());
        let move_to = |next| {
            let mut motion = start;
            motion.try_move(&limits(), &Cave, &bounds(), next, time)
        };
        assert_eq!(
            move_to(at(CAVE_TO_X - 2.0, floor)),
            Ok(GroundCheck::Checked)
        );
        assert_eq!(
            move_to(at(CAVE_TO_X + 1.0, floor)),
            Err(MoveRefusal::OffGround),
            "no floor beside the cave"
        );
        assert_eq!(
            limits().onto_ground(&Cave, stands, GROUND_HEIGHT - CAVE_M * 2.0),
            stands,
            "a login stays in it"
        );
    }

    #[test]
    fn every_wrapper_keeps_the_floor_of_the_water() {
        use std::sync::Arc;

        use nw_world::collision_index::CollisionIndex;

        use crate::round_bottom::RoundBottom;
        use crate::walk_map::{Body, OffMap, SizedGround, WalkMapGround};
        use crate::{AmongCharacters, LevelGround, StandingGround, StandingSolids};

        const LAKE_M: f32 = GROUND_HEIGHT + 3.0;
        const BODY: Body = Body {
            radius_m: 0.5,
            height_m: 1.8,
            step_m: 0.3,
            max_slope_deg: 50.0,
        };
        /// a lake over a cave
        struct LakeOverCave;
        impl Ground for LakeOverCave {
            fn height_at(&self, x: f32, y: f32) -> Option<f32> {
                Flat.height_at(x, y)
            }

            fn water_surface(&self, _: f32, _: f32, _: f32) -> Option<f32> {
                Some(LAKE_M)
            }

            fn water_at_feet(&self, at: Position, _: f32) -> Option<f32> {
                (at.z >= GROUND_HEIGHT).then_some(LAKE_M)
            }
        }
        fn check(name: &str, ground: &(impl Ground + ?Sized)) {
            let water = |z| ground.water_at_feet(at(10.0, z), 0.0);
            assert_eq!(water(GROUND_HEIGHT), Some(LAKE_M), "{name}: in the lake");
            assert_eq!(water(GROUND_HEIGHT - BELOW), None, "{name}: in the cave");
        }
        let lake = &LakeOverCave;
        check("a reference", &lake);
        check("Arc", &Arc::new(LakeOverCave));
        let no_solids = Arc::new(CollisionIndex::default());
        let standing = Arc::<StandingSolids>::default();
        standing.stand(Some(Arc::clone(&no_solids)));
        for solids in [Arc::default(), standing] {
            check("StandingGround", &StandingGround::new(lake, solids));
        }
        check("LevelGround", &LevelGround::new(lake, no_solids));
        for enabled in [false, true] {
            check("WalkMapGround", &WalkMapGround::new(lake, BODY, enabled));
        }
        check("OffMap", &OffMap(lake));
        check("SizedGround", &SizedGround::new(lake, BODY.radius_m));
        check(
            "RoundBottom",
            &RoundBottom::new(lake, BODY.radius_m, BODY.step_m),
        );
        let among = AmongCharacters {
            ground: lake,
            characters: &[],
            player_height_m: BODY.height_m,
        };
        check("AmongCharacters", &among);
    }

    #[test]
    fn an_arrival_in_a_solid_stands_beside_it() {
        use nw_world::collision::{Body, Geometry, IDENTITY_AFFINE, LevelCollision};
        use nw_world::collision_index::CollisionIndex;
        /// A rock wider than a body and too high to land on, round the saved spot.
        const ROCK_HALF_M: f32 = 2.0;
        const ROCK_HALF_HEIGHT_M: f32 = 4.0;
        let saved = at(10.0, GROUND_HEIGHT);
        let mut place = IDENTITY_AFFINE;
        place[0][3] = saved.x;
        place[1][3] = saved.y;
        place[2][3] = GROUND_HEIGHT + ROCK_HALF_HEIGHT_M;
        let rock = CollisionIndex::new(LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: [ROCK_HALF_M, ROCK_HALF_M, ROCK_HALF_HEIGHT_M],
            }],
            bodies: vec![Body { geometry: 0, place }],
            ..LevelCollision::default()
        });
        let ground = crate::LevelGround::new(Flat, std::sync::Arc::new(rock));
        let arrived = limits().onto_ground(&ground, saved, GROUND_HEIGHT - SEA_DEPTH_M);
        assert!(
            arrived.horizontal_distance(saved) > ROCK_HALF_M,
            "out of the rock: {arrived:?}"
        );
        assert!(
            (arrived.z - GROUND_HEIGHT).abs() < TOLERANCE,
            "on the ground"
        );
    }

    #[test]
    fn an_arrival_stands_on_the_floor_under_it() {
        let limits = limits();
        let sea = GROUND_HEIGHT + SEA_DEPTH_M;
        let fallen = at(10.0, GROUND_HEIGHT - BELOW - 0.5);
        assert_eq!(
            limits.onto_ground(&Roofed, fallen, sea),
            at(10.0, GROUND_HEIGHT)
        );
        let far_up = at(10.0, GROUND_HEIGHT + HIGH_M);
        assert_eq!(
            limits.onto_ground(&Roofed, far_up, sea),
            at(10.0, GROUND_HEIGHT)
        );
        let not_finite = at(10.0, f32::NAN);
        assert_eq!(
            limits.onto_ground(&Roofed, not_finite, sea),
            at(10.0, GROUND_HEIGHT)
        );
        let jumped = at(10.0, GROUND_HEIGHT + 1.0);
        assert_eq!(
            limits.onto_ground(&Roofed, jumped, sea),
            at(10.0, GROUND_HEIGHT),
            "a save during a jump lands"
        );
        let over_the_roof = at(ROOF_FROM_X + 1.0, GROUND_HEIGHT + ROOF_M + 1.0);
        assert_eq!(
            limits.onto_ground(&Roofed, over_the_roof, sea),
            at(ROOF_FROM_X + 1.0, GROUND_HEIGHT + ROOF_M),
            "a roof or bridge holds it"
        );
        let swimming = at(SEA_FROM_X + 1.0, sea);
        assert_eq!(
            limits.onto_ground(&Roofed, swimming, sea),
            at(SEA_FROM_X + 1.0, crate::character::swim_floor(sea)),
            "in the sea it floats"
        );
        let no_data = at(1000.0, GROUND_HEIGHT + HIGH_M);
        assert_eq!(limits.onto_ground(&Roofed, no_data, sea), no_data);
    }

    #[test]
    fn no_height_data_skips_the_ground_check() {
        let mut motion = Motion::new(at(1000.0, 0.0), START_MS, &limits());
        assert_eq!(
            motion.try_move(
                &limits(),
                &Flat,
                &bounds(),
                at(1001.0, 3.0),
                START_MS + STEP_MS
            ),
            Ok(GroundCheck::NoGround)
        );
        assert_eq!(
            motion.try_move(
                &limits(),
                &Flat,
                &bounds(),
                at(1001.0, HIGH_M * 2.0),
                START_MS + STEP_MS
            ),
            Err(MoveRefusal::TooFast),
            "a climb still spends the budget"
        );
    }

    #[test]
    fn climbing_spends_the_budget_and_falling_does_not() {
        let mut motion = start();
        let time = START_MS + STEP_MS;
        let cliff = at(11.0, GROUND_HEIGHT + 10.0);
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), cliff, time),
            Err(MoveRefusal::TooFast)
        );
        let mut roof = Motion::new(at(10.0, GROUND_HEIGHT + 50.0), START_MS, &limits());
        let jump_down = at(16.0, GROUND_HEIGHT);
        assert_eq!(
            roof.try_move(&limits(), &Flat, &bounds(), jump_down, time),
            Ok(GroundCheck::Checked)
        );
    }

    #[test]
    fn a_jump_is_the_cost_and_the_time_since_the_last_good_move() {
        let motion = Motion::new(at(10.0, GROUND_HEIGHT), START_MS, &limits());
        let jump = motion.jump(at(13.0, GROUND_HEIGHT + 4.0), START_MS + STEP_MS);
        assert!(
            (jump.cost_m - 7.0).abs() < TOLERANCE,
            "3 m across and a 4 m climb"
        );
        assert_eq!(jump.elapsed_ms, STEP_MS);
        let fall = motion.jump(at(10.0, GROUND_HEIGHT - 9.0), START_MS - 1);
        assert!(fall.cost_m.abs() < TOLERANCE, "a fall is free");
        assert_eq!(fall.elapsed_ms, 0, "a time before the last good move");
        assert!((limits().max_budget_m() - RUN_SPEED * (1.0 + MARGIN) * BURST).abs() < TOLERANCE);
    }

    #[test]
    fn the_budget_holds_at_most_one_burst() {
        let mut motion = start();
        let idle = START_MS + 10 * STEP_MS;
        let longer_than_a_burst = at(10.0 + limits().max_speed_mps * BURST + 0.5, GROUND_HEIGHT);
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), longer_than_a_burst, idle),
            Err(MoveRefusal::TooFast)
        );
    }

    #[test]
    fn a_refused_move_keeps_the_budget() {
        let mut motion = start();
        let far = at(30.0, GROUND_HEIGHT);
        assert!(
            motion
                .try_move(&limits(), &Flat, &bounds(), far, START_MS)
                .is_err()
        );
        let run = at(17.0, GROUND_HEIGHT);
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), run, START_MS),
            Ok(GroundCheck::Checked)
        );
    }

    #[test]
    fn heights_that_are_not_finite_are_refused() {
        let mut motion = start();
        for z in [f32::NAN, f32::INFINITY] {
            assert_eq!(
                motion.try_move(&limits(), &Flat, &bounds(), at(11.0, z), START_MS + STEP_MS),
                Err(MoveRefusal::NotFinite)
            );
        }
    }

    #[test]
    fn limits_must_be_finite_and_in_range() {
        for bad in [f32::NAN, f32::INFINITY, -1.0, 0.0] {
            assert!(MoveLimits::new(bad, MARGIN, BURST, BELOW).is_err());
            assert!(MoveLimits::new(RUN_SPEED, MARGIN, bad, BELOW).is_err());
        }
        assert!(MoveLimits::new(RUN_SPEED, f32::NAN, BURST, BELOW).is_err());
        assert!(MoveLimits::new(RUN_SPEED, MARGIN, BURST, -1.0).is_err());
        assert!(MoveLimits::new(RUN_SPEED, 0.0, BURST, 0.0).is_ok());
    }

    #[test]
    fn bad_numbers_outside_and_old_times_are_refused() {
        let mut motion = start();
        let time = START_MS + STEP_MS;
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), at(f32::NAN, 0.0), time),
            Err(MoveRefusal::NotFinite)
        );
        assert_eq!(
            motion.try_move(&limits(), &Flat, &bounds(), at(-1.0, GROUND_HEIGHT), time),
            Err(MoveRefusal::OutOfBounds)
        );
        assert_eq!(
            motion.try_move(
                &limits(),
                &Flat,
                &bounds(),
                at(11.0, GROUND_HEIGHT),
                START_MS - 1
            ),
            Err(MoveRefusal::TimeWentBack)
        );
        assert_eq!(MoveRefusal::TooFast.reason(), "too_fast");
    }
}
