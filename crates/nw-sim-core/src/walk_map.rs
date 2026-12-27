// SPDX-License-Identifier: AGPL-3.0-or-later
//! The mob walk map: where a mob body may stand (the walk map plan, phase 1).
//!
//! The retail server walked its mobs on a navigation mesh that no file of the client holds
//! (findings `2026-11-24-walk-map-phase0.md`). This module is the rule of our own map: one place
//! is on the map when a body of the mob's size stands there on the level's ground. The rule
//! reads only [`Ground`], so the sim and the tool that checks the map against retail mob places
//! (`mapcheck`, the tools repository's `walk-map/`) use the same code.
//!
//! The sim's mobs walk on [`WalkMapGround`]: their ground with the map as one more reason why a
//! mob may not stand at a place ([`Ground::no_stand`]). The sim's floor checks already refuse a
//! step from a place where a mob may stand to one where it may not, and let a mob that stands in
//! such a place walk out, so the map needs no other rule of its own there. The layer is off
//! unless the sim's configuration turns it on.

use std::collections::HashMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use nw_content::measured::mob_body_radius_m;

use crate::character::SWIM_DEPTH_M;
use crate::movement::{CapsuleContact, ContactSolid, FloorPlane, Ground, Position};

/// The distance between the points of the ground that the rule looks at around the feet (our
/// engineering limit: half of the common body radius of 0.5 m).
pub const RING_STEP_M: f32 = 0.25;
/// A body stands on a floor this near its feet (our engineering limit: the measure's own limit
/// for "on our floor").
pub const ON_FLOOR_M: f32 = 0.3;
/// The line of a body's side is this far over the step height, so that a ledge the mob may step
/// up is no wall for it (our engineering limit).
const OVER_STEP_M: f32 = 0.05;

/// The body of the sim's mob map: the values measured from retail mobs on our floor (findings
/// `2026-11-24-walk-map-phase0.md`): the radius of section 7 (with 0.25 m the map holds 99.33 to
/// 99.87 % of the places of moving retail mobs in 51 open world and 3 expedition captures; with
/// the slices' `m_agentRadius` of 0.5 m three of five sets are under 99 %), the step of section 4
/// (755,544 retail moves: 1,095 rise 0.25 to 0.30 m, 101 rise 0.30 to 0.35 m) and the slope of
/// section 7 (moving samples per 5 degrees: 797 at 45 to 50, then 237 and 74). The height is
/// Inferred (a standing humanoid): the retail builder's value is Unknown.
pub const MOB_BODY: Body = Body {
    radius_m: 0.25,
    height_m: 1.6,
    step_m: 0.3,
    max_slope_deg: 50.0,
};
/// The side of a cell of the map that [`WalkMapGround`] keeps (the rule's own grid step).
const CELL_M: f32 = RING_STEP_M;
/// The height of one layer of kept cells: a bridge and the ground under it are two layers (our
/// engineering limit: under the body height).
const LAYER_M: f32 = 1.0;
/// The most cells [`WalkMapGround`] keeps before it starts again (our engineering limit: about
/// 100 MB of answers).
const MAX_KEPT_CELLS: usize = 4_000_000;

/// The bytes of a creature slice asset.
const ASSET_LEN: usize = 16;
/// The walk map's body radius of a mob of creature slice asset `asset`, m: its kind's measured
/// radius ([`mob_body_radius_m`]), else [`MOB_BODY`]'s. Live 2026-11-29 21:44:13: a
/// `Withered_Beetle` stood 0.4 m from the Preiddeu Farms gate wall, seen half in it; retail
/// beetles of its kind keep 0.5 m (99.53 % of 4,460 moving places on the map of 0.5 m).
pub fn kind_radius_m(asset: &[u8; ASSET_LEN]) -> f32 {
    mob_body_radius_m(asset).unwrap_or(MOB_BODY.radius_m)
}

/// What the walk map and the water ask of the body of a mob's kind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KindBody {
    /// The radius of its walk map ([`kind_radius_m`]).
    pub radius_m: f32,
    /// Deep water is no wall for it (`SWIM` in the `m_navAbilities` of its slice).
    pub swims: bool,
}

/// A body of this radius that swims, as 1,082 of the 1,103 mob slices do.
impl From<f32> for KindBody {
    fn from(radius_m: f32) -> Self {
        Self {
            radius_m,
            swims: true,
        }
    }
}

/// The size and the limits of the body that a map is for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    /// Its radius: no solid and no ledge is this near its middle.
    pub radius_m: f32,
    /// Its height: no solid is over its feet up to here.
    pub height_m: f32,
    /// The highest ledge it steps up or down without a fall.
    pub step_m: f32,
    /// The steepest floor it stands on, degrees.
    pub max_slope_deg: f32,
}

/// The points of the ground around the feet that the rule looks at: every point of a grid of
/// [`RING_STEP_M`] within `radius_m`, without the middle, nearest first; each as its grid cell
/// (east, north).
fn ring(radius_m: f32) -> Vec<(i32, i32)> {
    // A handful of grid steps.
    #[allow(clippy::cast_possible_truncation, reason = "a handful of grid steps")]
    let reach = (radius_m / RING_STEP_M).floor() as i32;
    let mut cells: Vec<(i32, i32)> = (-reach..=reach)
        .flat_map(|row| (-reach..=reach).map(move |column| (column, row)))
        .filter(|cell| *cell != (0, 0) && offset_m(*cell).2 <= radius_m)
        .collect();
    cells.sort_by(|left, right| offset_m(*left).2.total_cmp(&offset_m(*right).2));
    cells
}

/// A grid cell's offset from the feet, east and north, and its distance, m.
#[allow(clippy::cast_precision_loss, reason = "a handful of grid steps")]
fn offset_m(cell: (i32, i32)) -> (f32, f32, f32) {
    let (dx, dy) = (cell.0 as f32 * RING_STEP_M, cell.1 as f32 * RING_STEP_M);
    (dx, dy, dx.hypot(dy))
}

/// Why a place is not on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Refusal {
    /// No floor is within [`ON_FLOOR_M`] of the feet.
    NoFloor,
    /// The feet are where a mob may not stand ([`Ground::no_stand`]).
    Closed,
    /// A solid is over the feet below the body's height.
    LowRoof,
    /// The body's middle is inside a closed solid ([`Ground::inside_solid`]): deep in a thick
    /// mesh, where no face of the solid is near enough for the other checks to meet it.
    InsideSolid,
    /// The ground has no floor at a point within the body's radius.
    NoFloorBeside,
    /// The floor at a point within the body's radius is higher or lower than a step and the
    /// slope allow: a ledge, a drop or a floor too steep.
    Ledge,
    /// A point within the body's radius is where a mob may not stand.
    ClosedBeside,
    /// A solid stands between the body's middle and a point within its radius.
    Wall,
}

/// Whether a body of the size `body` stands with its feet at `feet`: `Ok` with the floor's
/// height, or the first reason why not.
///
/// The rule, in this order:
/// 1. a floor is within [`ON_FLOOR_M`] of the feet, and the place is not closed for a mob;
/// 2. no solid is over the feet from the step height to the body's height, and the body's middle
///    is inside no closed solid (live 2026-12-21: the floor under the Fire Cannon's 8 m wall is
///    the terrain, and the lines of the other checks run wholly inside the wall's mesh, so a
///    mob body 1.5 m deep in it stood; some retail mobs do live inside a rock, and no rule is
///    known that tells them apart, walk map findings section 19);
/// 3. at each point of [`ring`]: the ground has a floor; from the floor of the grid point one
///    step nearer the feet, that floor is no more than a step up or down, or the slope's rise
///    over that step when it is more; the point is not closed for a mob; and no solid stands on
///    the lines from the body's middle to the point at the step height and at the body's height
///    (both lines follow the floor, so a slope is no wall).
pub fn stands(ground: &dyn Ground, feet: Position, body: &Body) -> Result<f32, Refusal> {
    let floor = ground
        .floor_at(feet.x, feet.y, feet.z)
        .filter(|floor| (feet.z - floor).abs() <= ON_FLOOR_M)
        .ok_or(Refusal::NoFloor)?;
    let middle = Position { z: floor, ..feet };
    if ground.no_stand(middle) {
        return Err(Refusal::Closed);
    }
    let at_height = |place: Position, height: f32| Position {
        z: place.z + height,
        ..place
    };
    let side_low = body.step_m + OVER_STEP_M;
    if ground
        .first_solid(
            at_height(middle, side_low),
            at_height(middle, body.height_m),
        )
        .is_some()
    {
        return Err(Refusal::LowRoof);
    }
    if ground.inside_solid(at_height(middle, body.height_m / 2.0)) {
        return Err(Refusal::InsideSolid);
    }
    let rise_per_m = body.max_slope_deg.to_radians().tan();
    let mut floors: Vec<((i32, i32), f32)> = vec![((0, 0), floor)];
    for cell in ring(body.radius_m) {
        let (dx, dy, _) = offset_m(cell);
        let (x, y) = (feet.x + dx, feet.y + dy);
        let nearer = (cell.0 - cell.0.signum(), cell.1 - cell.1.signum());
        let from = floors
            .iter()
            .find(|(known, _)| *known == nearer)
            .map_or(floor, |(_, height)| *height);
        let beside = ground
            .floor_at(x, y, from + body.step_m)
            .ok_or(Refusal::NoFloorBeside)?;
        let hop_m = offset_m((cell.0 - nearer.0, cell.1 - nearer.1)).2;
        if (beside - from).abs() > body.step_m.max(rise_per_m * hop_m) {
            return Err(Refusal::Ledge);
        }
        let point = Position { x, y, z: beside };
        if ground.no_stand(point) {
            return Err(Refusal::ClosedBeside);
        }
        for height in [side_low, body.height_m] {
            if ground
                .first_solid(at_height(middle, height), at_height(point, height))
                .is_some()
            {
                return Err(Refusal::Wall);
            }
        }
        floors.push((cell, beside));
    }
    Ok(floor)
}

/// A ground with the walk map of `body` as one more reason why a mob may not stand at a place.
///
/// The map is made cell by cell as the mobs ask ([`CELL_M`] cells, one answer for each cell and
/// height layer): the rule runs at the cell's middle. A place with no floor near the feet is not
/// judged by the map (a mob in the air or on a deck over the height map keeps the sim's own
/// rules). A cell whose middle has no floor near the feet while the feet have one is cut by an
/// edge, and the rule runs at the feet of each ask there ([`CellAnswer::AtFeet`]): live
/// 2026-11-29 21:41:36 to 21:43:28, a pig of the Preiddeu Farms pen stood with its middle at the
/// face of the pen's fence (7612.58, 2959.02), a place the rule refuses (a ledge within its
/// radius), because the middle of its cell is on the fence's top, 1.07 m higher, where the rule
/// gave no answer and the cell was kept open.
#[derive(Debug)]
pub struct WalkMapGround<G> {
    ground: G,
    body: Body,
    enabled: bool,
    cells: RwLock<HashMap<CellKey, CellAnswer>>,
    /// how often solids turned: an answer judged over the ones before is not kept
    turns: AtomicU64,
}

/// A kept cell: its column, row and height layer, and the body radius it was judged for, mm.
type CellKey = (i32, i32, i32, u32);

/// Millimetres in a metre (a body radius in a cell key).
const MM_PER_M: f32 = 1_000.0;

/// The kept answer of the map for one cell and height layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellAnswer {
    /// A body stands at the cell's middle, or nothing stands under it at all.
    Open,
    /// The rule refuses the cell's middle.
    Closed,
    /// The cell's middle has no floor near the feet: the rule runs at the feet of each ask.
    AtFeet,
}

impl<G: Ground> WalkMapGround<G> {
    /// `ground` with the map of `body`; with `enabled` false it answers as `ground` alone.
    pub fn new(ground: G, body: Body, enabled: bool) -> Self {
        Self {
            ground,
            body,
            enabled,
            cells: RwLock::new(HashMap::new()),
            turns: AtomicU64::new(0),
        }
    }

    /// The ground without the map.
    pub const fn ground(&self) -> &G {
        &self.ground
    }

    /// The cell of `feet` for a body of radius `radius_m`.
    fn cell_of(feet: Position, radius_m: f32) -> CellKey {
        // Cells of a level of some kilometres; a radius of a few metres.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "cells of a level of some kilometres; a radius of a few metres"
        )]
        (
            (feet.x / CELL_M).floor() as i32,
            (feet.y / CELL_M).floor() as i32,
            (feet.z / LAYER_M).round() as i32,
            (radius_m * MM_PER_M).round() as u32,
        )
    }

    fn kept(&self, cell: CellKey) -> Option<CellAnswer> {
        self.cells.read().ok()?.get(&cell).copied()
    }

    /// Whether the map closes the cell of `feet` for a body of radius `radius_m` (`false` where
    /// it does not judge).
    fn closed_by_the_map(&self, feet: Position, radius_m: f32) -> bool {
        let body = Body {
            radius_m,
            ..self.body
        };
        let cell = Self::cell_of(feet, radius_m);
        let answer = self.kept(cell).unwrap_or_else(|| {
            let turns = self.turns.load(Ordering::Acquire);
            // The middle of a cell of a level of some kilometres.
            #[allow(clippy::cast_precision_loss, reason = "a cell of a level")]
            let middle = Position {
                x: (cell.0 as f32 + 0.5) * CELL_M,
                y: (cell.1 as f32 + 0.5) * CELL_M,
                z: feet.z,
            };
            let answer = match stands(&self.ground, middle, &body) {
                Ok(_) => CellAnswer::Open,
                Err(Refusal::NoFloor) => CellAnswer::AtFeet,
                Err(_) => CellAnswer::Closed,
            };
            if let Ok(mut cells) = self.cells.write()
                && self.turns.load(Ordering::Acquire) == turns
            {
                if cells.len() >= MAX_KEPT_CELLS {
                    cells.clear();
                }
                cells.insert(cell, answer);
            }
            answer
        });
        match answer {
            CellAnswer::Open => false,
            CellAnswer::Closed => true,
            CellAnswer::AtFeet => !matches!(
                stands(&self.ground, feet, &body),
                Ok(_) | Err(Refusal::NoFloor)
            ),
        }
    }
}

impl<G: Ground> Ground for WalkMapGround<G> {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        self.ground.height_at(x, y)
    }

    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        self.ground.floor_at(x, y, z)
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
        self.no_stand_sized(feet, self.body.radius_m)
    }

    fn closed_by_walk_map(&self, feet: Position) -> bool {
        self.closed_by_walk_map_sized(feet, self.body.radius_m)
    }

    fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
        // a kept cell answers alone, the ground is the slow part
        let is_kept_closed =
            self.enabled && self.kept(Self::cell_of(feet, radius_m)) == Some(CellAnswer::Closed);
        is_kept_closed
            || self.ground.no_stand(feet)
            || (self.enabled && self.closed_by_the_map(feet, radius_m))
    }

    fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.enabled
            // Most cells are kept and open: the ground, the slow part, is not asked there.
            && self.kept(Self::cell_of(feet, radius_m)) != Some(CellAnswer::Open)
            && !self.ground.no_stand(feet)
            && self.closed_by_the_map(feet, radius_m)
    }

    /// Forgets each kept cell that a body of the cell's radius anywhere in it reaches into the
    /// box from `min` to `max`: the rule judges it again on the next ask, over the solids that
    /// stand now.
    fn solids_changed(&self, min: [f32; 2], max: [f32; 2]) {
        self.ground.solids_changed(min, max);
        if let Ok(mut cells) = self.cells.write() {
            self.turns.fetch_add(1, Ordering::Release);
            cells.retain(|&(column, row, _, radius_mm), _| {
                // Cells of a level of some kilometres; a radius of a few metres.
                #[allow(clippy::cast_precision_loss, reason = "cells of a level")]
                let (low, radius_m) = (
                    [column as f32 * CELL_M, row as f32 * CELL_M],
                    radius_mm as f32 / MM_PER_M,
                );
                let reaches = (0..2).all(|axis| {
                    low[axis] - radius_m <= max[axis] && low[axis] + CELL_M + radius_m >= min[axis]
                });
                !reaches
            });
        }
    }
}

/// A ground without the walk map's answers: the solids, the navigation marks and the water of
/// the ground under it still close a place, the map's cells do not. A mob on its way home that
/// finds no way over the map walks this ground (live 2026-11-26 00:17:08: a sailor of a beach
/// camp stood in a cell of the map with no open cell beside it and reset every 3.5 s for
/// minutes without a step home; the same search without the map gave a way of 4 points).
#[derive(Clone, Copy)]
pub struct OffMap<'a>(pub &'a dyn Ground);

impl std::fmt::Debug for OffMap<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("OffMap")
    }
}

impl Ground for OffMap<'_> {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        self.0.height_at(x, y)
    }

    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        self.0.floor_at(x, y, z)
    }

    fn blocked(&self, from: Position, to: Position) -> bool {
        self.0.blocked(from, to)
    }

    fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        self.0.wall(from, to)
    }

    fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
        self.0.first_solid(from, to)
    }

    fn capsule_contacts(
        &self,
        line: [Position; 2],
        radius_m: f32,
        reach_m: f32,
        contacts: &mut Vec<CapsuleContact>,
    ) {
        self.0.capsule_contacts(line, radius_m, reach_m, contacts);
    }

    fn solid_top(
        &self,
        solid: ContactSolid,
        over: Position,
        behind: Position,
        depth_m: f32,
    ) -> Option<FloorPlane> {
        self.0.solid_top(solid, over, behind, depth_m)
    }

    fn road_share(&self, x: f32, y: f32) -> f32 {
        self.0.road_share(x, y)
    }

    fn water_surface(&self, x: f32, y: f32, sea_level_m: f32) -> Option<f32> {
        self.0.water_surface(x, y, sea_level_m)
    }

    fn water_at_feet(&self, at: Position, sea_level_m: f32) -> Option<f32> {
        self.0.water_at_feet(at, sea_level_m)
    }

    fn water_flags(&self, x: f32, y: f32) -> Option<u32> {
        self.0.water_flags(x, y)
    }

    fn inside_solid(&self, at: Position) -> bool {
        self.0.inside_solid(at)
    }

    fn no_stand(&self, feet: Position) -> bool {
        self.0.no_stand(feet) && !self.0.closed_by_walk_map(feet)
    }

    fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.0.no_stand_sized(feet, radius_m) && !self.0.closed_by_walk_map_sized(feet, radius_m)
    }
}

/// No sea outside the water map.
const NO_SEA_M: f32 = f32::NEG_INFINITY;

/// A ground as a mob of one kind has it: the walk map of its body's radius
/// ([`Ground::no_stand_sized`], [`kind_radius_m`]), and for a kind that does not swim no place in
/// water deeper than [`SWIM_DEPTH_M`]. Every other answer is the ground's own.
///
/// The slices of 21 kinds (rabbits, turkeys, a fox) have no `SWIM`: retail showed 4,357 mobs of
/// such kinds and none of them in water. Of the others 233 were deeper than a body swims, on the
/// bed (713 recordings). The depth where the retail mesh ends for those 21 is Unknown.
#[derive(Debug, Clone, Copy)]
pub struct SizedGround<'a, G: ?Sized> {
    ground: &'a G,
    body: KindBody,
}

impl<'a, G: Ground + ?Sized> SizedGround<'a, G> {
    /// `ground` for `body`.
    pub fn new(ground: &'a G, body: impl Into<KindBody>) -> Self {
        Self {
            ground,
            body: body.into(),
        }
    }

    /// Whether the water at `feet` closes the place for its body.
    fn too_deep(&self, feet: Position) -> bool {
        !self.body.swims
            && self
                .ground
                .water_at_feet(feet, NO_SEA_M)
                .is_some_and(|surface| surface - feet.z > SWIM_DEPTH_M)
    }
}

impl<G: Ground + ?Sized> Ground for SizedGround<'_, G> {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        self.ground.height_at(x, y)
    }

    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        self.ground.floor_at(x, y, z)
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
        self.no_stand_sized(feet, self.body.radius_m)
    }

    fn closed_by_walk_map(&self, feet: Position) -> bool {
        self.closed_by_walk_map_sized(feet, self.body.radius_m)
    }

    fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.too_deep(feet) || self.ground.no_stand_sized(feet, radius_m)
    }

    fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
        !self.too_deep(feet) && self.ground.closed_by_walk_map_sized(feet, radius_m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUND_Z: f32 = 10.0;
    const BODY: Body = Body {
        radius_m: 0.5,
        height_m: 1.8,
        step_m: 0.3,
        max_slope_deg: 50.0,
    };
    const HERE: Position = Position {
        x: 100.0,
        y: 100.0,
        z: GROUND_Z,
    };

    /// Flat ground with a block from `EDGE_EAST_M` east of [`HERE`] on: its top is `rise` m up.
    struct Block {
        rise: f32,
    }

    const EDGE_EAST_M: f32 = 2.0;

    impl Ground for Block {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(if x - HERE.x >= EDGE_EAST_M {
                GROUND_Z + self.rise
            } else {
                GROUND_Z
            })
        }
    }

    fn east(metres: f32) -> Position {
        Position {
            x: HERE.x + metres,
            ..HERE
        }
    }

    #[test]
    fn the_ring_holds_the_grid_points_within_the_radius() {
        let cells = ring(BODY.radius_m);
        assert_eq!(cells.len(), 12, "{cells:?}");
        assert!(cells.iter().all(|cell| offset_m(*cell).2 <= BODY.radius_m));
        assert_eq!(offset_m(cells[0]).2, RING_STEP_M, "nearest first");
        assert!(ring(0.2).is_empty(), "a body thinner than the grid");
    }

    #[test]
    fn a_body_stands_on_open_ground_and_not_within_its_radius_of_a_block() {
        const BRICKS_M: f32 = 0.9;
        let bricks = Block { rise: BRICKS_M };
        assert_eq!(stands(&bricks, HERE, &BODY), Ok(GROUND_Z));
        assert_eq!(
            stands(&bricks, east(EDGE_EAST_M - 0.6), &BODY),
            Ok(GROUND_Z),
            "more than its radius from the block"
        );
        assert_eq!(
            stands(&bricks, east(EDGE_EAST_M - 0.4), &BODY),
            Err(Refusal::Ledge),
            "the block is within its radius"
        );
    }

    #[test]
    fn a_step_and_a_slope_are_no_ledge() {
        let step = Block { rise: 0.25 };
        assert_eq!(stands(&step, east(EDGE_EAST_M - 0.1), &BODY), Ok(GROUND_Z));
        assert_eq!(
            stands(&step, east(EDGE_EAST_M + 0.1), &BODY).map(|floor| floor - GROUND_Z),
            Ok(0.25),
            "it stands on the step too"
        );
    }

    #[test]
    fn the_map_layer_closes_the_places_beside_a_block_only_when_it_is_on() {
        const BRICKS_M: f32 = 0.9;
        let beside = east(EDGE_EAST_M - 0.2);
        let on = WalkMapGround::new(Block { rise: BRICKS_M }, MOB_BODY, true);
        assert!(!on.no_stand(HERE), "open ground");
        assert!(on.no_stand(beside), "the block is within the body's radius");
        assert!(on.no_stand(beside), "the kept answer");
        assert!(on.closed_by_walk_map(beside));
        assert!(!on.closed_by_walk_map(HERE));
        let in_the_air = Position {
            z: GROUND_Z + 5.0,
            ..beside
        };
        assert!(
            !on.no_stand(in_the_air),
            "no floor near: the map does not judge"
        );
        let off = WalkMapGround::new(Block { rise: BRICKS_M }, MOB_BODY, false);
        assert!(!off.no_stand(beside), "off: the ground alone answers");
        assert!(!off.closed_by_walk_map(beside));
        assert_eq!(on.floor_at(HERE.x, HERE.y, HERE.z), Some(GROUND_Z));
    }

    #[test]
    fn a_cell_cut_by_an_edge_is_judged_at_the_feet() {
        // Live 2026-11-29 21:41:36: a pig stood with its middle at the face of a fence whose top
        // is 1.07 m over the pen's floor; the middle of its cell was on that top.
        const FENCE_M: f32 = 1.07;
        /// The fence's face, 0.1 m into the cell from 102.0 to 102.25 m east.
        const FACE_EAST_M: f32 = 2.1;
        /// The pig's middle, this far in front of the face.
        const IN_FRONT_M: f32 = 0.08;
        /// Open ground, well before the fence.
        const BEFORE_M: f32 = 0.6;
        /// A body this high over the pen's floor is in the air.
        const IN_THE_AIR_M: f32 = 3.0;
        struct Fence;
        impl Ground for Fence {
            fn height_at(&self, x: f32, _: f32) -> Option<f32> {
                Some(if x - HERE.x >= FACE_EAST_M {
                    GROUND_Z + FENCE_M
                } else {
                    GROUND_Z
                })
            }
        }
        let at_the_face = east(FACE_EAST_M - IN_FRONT_M);
        assert_eq!(
            stands(&Fence, at_the_face, &MOB_BODY),
            Err(Refusal::Ledge),
            "the rule refuses the feet"
        );
        let map = WalkMapGround::new(Fence, MOB_BODY, true);
        assert!(map.closed_by_walk_map(at_the_face), "the map closes them");
        assert!(map.closed_by_walk_map(at_the_face), "with the kept answer");
        assert!(!map.closed_by_walk_map(east(FACE_EAST_M - BEFORE_M)));
        let in_the_air = Position {
            z: GROUND_Z + IN_THE_AIR_M,
            ..at_the_face
        };
        assert!(
            !map.closed_by_walk_map(in_the_air),
            "no floor near the feet: the map does not judge"
        );
    }

    /// The bed of a lake over [`HERE`], with a rock on the bed east of [`EDGE_EAST_M`].
    struct Bed;
    impl Bed {
        const DEEP_M: f32 = 5.0;
    }
    impl Ground for Bed {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn water_surface(&self, _: f32, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z + Self::DEEP_M)
        }

        fn no_stand(&self, feet: Position) -> bool {
            feet.x - HERE.x >= EDGE_EAST_M
        }
    }

    #[test]
    fn deep_water_closes_a_place_only_for_a_kind_that_does_not_swim() {
        let swimmer = KindBody::from(MOB_BODY.radius_m);
        let walker = KindBody {
            swims: false,
            ..swimmer
        };
        let map = WalkMapGround::new(Bed, MOB_BODY, true);
        let swims = SizedGround::new(&map, swimmer);
        assert!(!swims.no_stand(HERE), "on the bed");
        assert!(
            swims.no_stand(east(EDGE_EAST_M + 1.0)),
            "in the rock under water"
        );
        let walks = SizedGround::new(&map, walker);
        assert!(walks.no_stand(HERE), "too deep");
        let shallow = Position {
            z: GROUND_Z + Bed::DEEP_M - SWIM_DEPTH_M / 2.0,
            ..HERE
        };
        assert!(!walks.no_stand(shallow), "wading");
        assert!(
            SizedGround::new(&walks, MOB_BODY.radius_m).no_stand(HERE),
            "the plain body of a walker does not swim"
        );
        // the map closes this place too, the water stays a wall without the map
        let beside = east(EDGE_EAST_M - MOB_BODY.radius_m / 2.0);
        assert!(swims.closed_by_walk_map(beside) && !walks.closed_by_walk_map(beside));
        assert!(!OffMap(&swims).no_stand(beside) && OffMap(&walks).no_stand(beside));
    }

    #[test]
    fn a_wider_body_keeps_farther_from_a_block() {
        const BRICKS_M: f32 = 0.9;
        /// Between the default radius and the next ring step from the block.
        const GAP_M: f32 = 0.4;
        const WIDE_M: f32 = 0.5;
        let map = WalkMapGround::new(Block { rise: BRICKS_M }, MOB_BODY, true);
        let near = east(EDGE_EAST_M - GAP_M);
        assert!(!map.closed_by_walk_map(near), "the default body fits");
        assert!(!SizedGround::new(&map, MOB_BODY.radius_m).no_stand(near));
        let wide = SizedGround::new(&map, WIDE_M);
        assert!(wide.no_stand(near) && wide.closed_by_walk_map(near));
        assert!(
            !wide.closed_by_walk_map(HERE),
            "open ground for the wide body too"
        );
        assert!(
            !map.closed_by_walk_map(near),
            "each size keeps its own answer"
        );
        assert!(
            !SizedGround::new(&Block { rise: BRICKS_M }, WIDE_M).no_stand(near),
            "a ground without a map knows no size"
        );
    }

    #[test]
    fn a_measured_kind_is_wider_and_a_kind_without_a_measure_takes_the_default_radius() {
        /// The withered beetle's slice and its measured radius.
        const BEETLE: u128 = 0x513a_1940_e64c_55d0_8f70_7dd0_4ffd_9773;
        const BEETLE_M: f32 = 0.5;
        assert_eq!(kind_radius_m(&[0; ASSET_LEN]), MOB_BODY.radius_m);
        assert!(
            nw_content::measured::MOB_BODY_RADII
                .iter()
                .all(|(_, radius)| *radius > MOB_BODY.radius_m),
            "only the wider kinds are listed"
        );
        assert_eq!(kind_radius_m(&BEETLE.to_be_bytes()), BEETLE_M);
    }

    /// A thick closed solid whose faces are all far from a body deep in it: its floor is the
    /// ground under it, and no line of the ring meets a face.
    #[test]
    fn a_body_deep_inside_a_closed_solid_is_not_on_the_map() {
        const WALL_TOP_M: f32 = 8.0;
        struct ThickWall;
        impl Ground for ThickWall {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }
            fn inside_solid(&self, at: Position) -> bool {
                at.x - HERE.x >= EDGE_EAST_M && at.z < GROUND_Z + WALL_TOP_M
            }
        }
        assert_eq!(stands(&ThickWall, HERE, &BODY), Ok(GROUND_Z));
        assert_eq!(
            stands(&ThickWall, east(EDGE_EAST_M + 1.5), &BODY),
            Err(Refusal::InsideSolid)
        );
    }

    #[test]
    fn a_place_in_the_air_or_closed_for_mobs_is_not_on_the_map() {
        struct Closed;
        impl Ground for Closed {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }
            fn no_stand(&self, feet: Position) -> bool {
                feet.x - HERE.x >= EDGE_EAST_M
            }
        }
        let in_the_air = Position {
            z: GROUND_Z + 1.0,
            ..HERE
        };
        assert_eq!(
            stands(&Block { rise: 0.0 }, in_the_air, &BODY),
            Err(Refusal::NoFloor)
        );
        assert_eq!(
            stands(&Closed, east(EDGE_EAST_M + 1.0), &BODY),
            Err(Refusal::Closed)
        );
        assert_eq!(
            stands(&Closed, east(EDGE_EAST_M - 0.3), &BODY),
            Err(Refusal::ClosedBeside)
        );
    }
}
