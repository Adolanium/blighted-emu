// SPDX-License-Identifier: AGPL-3.0-or-later
//! A long trip by the level's roads, as a player follows them: a search over the terrain on a
//! grid of [`ROAD_CELL_M`] in which a road cell ([`nw_sim_core::Ground::road_share`], the
//! client's road share) costs one cell and any other land [`OFF_ROAD_COST`] cells, so the route
//! takes the roads where they go and the shortest land between them. Water and slopes steeper than
//! [`MAX_ROUTE_SLOPE`] are closed. The walker walks the route's points one after the other, and
//! its own way search and detours walk each leg (runs9 2026-11-30: the straight walks of 1,200 to
//! 2,500 m stopped at walls and cliffs that the roads go around).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use nw_sim_core::{Ground, Position};

/// The side of a route search cell, m (our engineering limit: the road map's cells are 2 m; a
/// road is some 4 to 8 m wide).
pub const ROAD_CELL_M: f32 = 4.0;
/// The road share from which a cell counts as road (the client's share, 0 to 1).
pub const ROAD_SHARE_MIN: f32 = 0.5;
/// A trip at least this long goes by road, m (our engineering limit: the way search reaches
/// 48 m).
pub const ROAD_TRIP_M: f32 = 150.0;
/// What a step over land off the road costs, in road steps (our engineering limit: a road of
/// up to five times the straight length is taken).
const OFF_ROAD_COST: f32 = 5.0;
/// The steepest rise of one step that the route takes, m per m of ground plane (45 degrees).
const MAX_ROUTE_SLOPE: f32 = 1.0;
/// The most cells one search takes from its queue (our engineering limit: some 100 ms on one
/// core for a route of 2.5 km).
const MAX_ROUTE_CELLS: usize = 400_000;
/// The route keeps one point of this many cells (24 m), and the goal's cell.
const ROUTE_POINT_CELLS: usize = 6;
/// The eight neighbours of a cell, and the ground-plane length of each step in cells.
const NEIGHBOURS: [(i32, i32, f32); 8] = [
    (1, 0, 1.0),
    (-1, 0, 1.0),
    (0, 1, 1.0),
    (0, -1, 1.0),
    (1, 1, std::f32::consts::SQRT_2),
    (1, -1, std::f32::consts::SQRT_2),
    (-1, 1, std::f32::consts::SQRT_2),
    (-1, -1, std::f32::consts::SQRT_2),
];

/// A route cell: its column and row on the level's grid of [`ROAD_CELL_M`].
type Cell = (i32, i32);

/// The cell of a place.
#[allow(
    clippy::cast_possible_truncation,
    reason = "cells of a level of some kilometres"
)]
fn cell_of(at: Position) -> Cell {
    (
        (at.x / ROAD_CELL_M).floor() as i32,
        (at.y / ROAD_CELL_M).floor() as i32,
    )
}

/// The middle of `cell` in the ground plane.
#[allow(
    clippy::cast_precision_loss,
    reason = "cells of a level of some kilometres"
)]
fn centre_of((column, row): Cell) -> [f32; 2] {
    [
        (column as f32 + 0.5) * ROAD_CELL_M,
        (row as f32 + 0.5) * ROAD_CELL_M,
    ]
}

/// The terrain height of `cell` on `ground`, `None` under water (the sea at `sea_level_m`) or
/// with no terrain.
fn land_of(ground: &dyn Ground, cell: Cell, sea_level_m: f32) -> Option<f32> {
    let [x, y] = centre_of(cell);
    let terrain = ground.height_at(x, y)?;
    let dry = ground
        .water_surface(x, y, sea_level_m)
        .is_none_or(|surface| surface <= terrain);
    dry.then_some(terrain)
}

/// A cell in the queue by its estimated total, in road steps.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Queued {
    estimate: f32,
    cell: Cell,
}

impl Eq for Queued {}

impl Ord for Queued {
    fn cmp(&self, other: &Self) -> Ordering {
        other.estimate.total_cmp(&self.estimate)
    }
}

impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The cells from the cell of `from` to the cell of `to` over the land of `ground` (A*, roads
/// cheaper), in order; `None` when the land does not join them within [`MAX_ROUTE_CELLS`]. The
/// two ends count as land at their own height: a body on a bridge or a pier over the water
/// stands there.
fn route_cells(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    sea_level_m: f32,
) -> Option<Vec<Cell>> {
    let (start, end) = (cell_of(from), cell_of(to));
    let estimate = |(column, row): Cell| {
        #[allow(clippy::cast_precision_loss, reason = "cells of a level")]
        let (dx, dy) = ((column - end.0) as f32, (row - end.1) as f32);
        dx.hypot(dy)
    };
    let mut cost: HashMap<Cell, f32> = HashMap::from([(start, 0.0)]);
    let mut parent: HashMap<Cell, Cell> = HashMap::new();
    let mut height: HashMap<Cell, Option<f32>> = HashMap::new();
    let mut land = |cell: Cell| {
        *height.entry(cell).or_insert_with(|| {
            land_of(ground, cell, sea_level_m)
                .or((cell == start).then_some(from.z))
                .or((cell == end).then_some(to.z))
        })
    };
    let mut queue = BinaryHeap::from([Queued {
        estimate: estimate(start),
        cell: start,
    }]);
    let mut taken = 0;
    while let Some(Queued { cell, .. }) = queue.pop() {
        if cell == end {
            let mut cells = vec![end];
            let mut at = end;
            while let Some(&before) = parent.get(&at) {
                cells.push(before);
                at = before;
            }
            cells.reverse();
            return Some(cells);
        }
        taken += 1;
        if taken > MAX_ROUTE_CELLS {
            return None;
        }
        let here = cost[&cell];
        let Some(here_z) = land(cell) else {
            continue;
        };
        for (step_column, step_row, length) in NEIGHBOURS {
            let next = (cell.0 + step_column, cell.1 + step_row);
            let Some(next_z) = land(next) else {
                continue;
            };
            if (next_z - here_z).abs() > MAX_ROUTE_SLOPE * length * ROAD_CELL_M {
                continue;
            }
            let [x, y] = centre_of(next);
            let rate = if ground.road_share(x, y) >= ROAD_SHARE_MIN {
                1.0
            } else {
                OFF_ROAD_COST
            };
            let next_cost = here + length * rate;
            if cost.get(&next).is_some_and(|known| *known <= next_cost) {
                continue;
            }
            cost.insert(next, next_cost);
            parent.insert(next, cell);
            queue.push(Queued {
                estimate: next_cost + estimate(next),
                cell: next,
            });
        }
    }
    None
}

/// The route of a trip from `from` to `to` over the land of `ground` (the sea at `sea_level_m`),
/// by the roads where they go: points at the terrain's height, one each [`ROUTE_POINT_CELLS`]
/// cells and the goal's cell last. `None` for a trip shorter than [`ROAD_TRIP_M`], or when
/// the land does not join the two ends.
pub fn road_route(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    sea_level_m: f32,
) -> Option<Vec<Position>> {
    if from.horizontal_distance(to) < ROAD_TRIP_M {
        return None;
    }
    let cells = route_cells(ground, from, to, sea_level_m)?;
    let last = cells.len() - 1;
    Some(
        cells
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(index, _)| index % ROUTE_POINT_CELLS == 0 || *index == last)
            .filter_map(|(_, cell)| {
                let [x, y] = centre_of(*cell);
                ground.height_at(x, y).map(|z| Position { x, y, z })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUND_M: f32 = 10.0;
    const SEA_M: f32 = 0.0;

    /// Flat ground with an L of road: along y = 2 from x = 0 to 400, then up x = 400 to y = 400;
    /// a lake west of x = -40.
    struct LRoad;

    impl Ground for LRoad {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(if x < -40.0 { -5.0 } else { GROUND_M })
        }

        fn road_share(&self, x: f32, y: f32) -> f32 {
            let along = (0.0..=404.0).contains(&x) && (0.0..=6.0).contains(&y);
            let up = (398.0..=406.0).contains(&x) && (0.0..=404.0).contains(&y);
            if along || up { 1.0 } else { 0.0 }
        }
    }

    fn at(x: f32, y: f32) -> Position {
        Position { x, y, z: GROUND_M }
    }

    #[test]
    fn a_long_trip_takes_the_road_where_it_goes() {
        let route = road_route(&LRoad, at(2.0, 30.0), at(402.0, 430.0), SEA_M).expect("a route");
        let on_road = route
            .iter()
            .filter(|point| LRoad.road_share(point.x, point.y) >= ROAD_SHARE_MIN)
            .count();
        assert!(
            on_road * 2 > route.len(),
            "most points on the road: {route:?}"
        );
        let last = route[route.len() - 1];
        assert!(
            last.horizontal_distance(at(402.0, 430.0)) <= ROAD_CELL_M,
            "{last:?}"
        );
        assert!(
            route
                .windows(2)
                .all(|pair| pair[0].horizontal_distance(pair[1])
                    <= ROAD_CELL_M * ROUTE_POINT_CELLS as f32 * std::f32::consts::SQRT_2),
            "points close enough for the walker's legs"
        );
    }

    #[test]
    fn a_short_trip_or_one_into_the_water_has_no_route() {
        assert!(road_route(&LRoad, at(0.0, 30.0), at(100.0, 30.0), SEA_M).is_none());
        assert!(road_route(&LRoad, at(0.0, 30.0), at(-300.0, 30.0), SEA_M).is_none());
    }
}
