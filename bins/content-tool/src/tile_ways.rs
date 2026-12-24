// SPDX-License-Identifier: AGPL-3.0-or-later
//! `tile-ways`: the way map file of the catacombs level. The level folder of the client is empty,
//! because each run is made of tiles, so the file is a sheet of every tile the client has
//! ([`nw_formats::tile_ways`]): the light client bot lays its pieces as the run's own map says.
//! The solids are those of the art tiles alone: a gate or a hidden door that opens is no wall.
//! A gap between two floors of a tile that a running player jumps over ([`RUN_JUMP`]) joins them.

use std::collections::BTreeSet;
use std::sync::Arc;

use nw_content::container::write_file;
use nw_content::layout::{CATACOMB_LEVEL, ContentLayout, WAY_MAP};
use nw_formats::tile_ways::{TILE_CELL_M, TILE_M, sheet_centre};
use nw_formats::way_map::{Cell, FloorRef, STEPS, WayMap, WayPad};
use nw_world::catacomb_tiles::{CatacombSolids, CatacombTiles};
use nw_world::collision::LevelCollision;
use nw_world::collision_index::CollisionIndex;

use crate::error::ToolError;
use crate::way_map::{Land, LevelLand, WayMapReport, report, way_map};
use crate::way_pads::RUN_JUMP;

/// Half the side of a tile, m.
const HALF_TILE_M: f32 = TILE_M as f32 / 2.0;
/// The middles of the sides of a tile from its centre, where a player comes in.
const SIDES: [[f32; 2]; 4] = [[0.0, 1.0], [1.0, 0.0], [0.0, -1.0], [-1.0, 0.0]];
/// How far inside a side a player stands who came in, m.
const INSIDE_M: f32 = 0.5;
/// How far from the middle of a side, and from the height of the tile, its floor is, m (Observed:
/// 118.0 to 120.2 m at the sides of tiles that stand at 119.98 m).
const DOOR_REACH_M: i32 = 3;
const DOOR_HEIGHT_M: f32 = 2.5;
/// The directions of a jump.
const DIRECTIONS: u8 = 16;
/// The deepest and the highest landing of a jump, m (Observed: 0.4 up, and 2.0 down
/// in `CATACOMBS6` 1790420919599; a run off a ledge goes 2.8 down in `CATACOMBS3`
/// 1790339056646).
const LANDING_M: std::ops::RangeInclusive<f32> = -3.2..=0.5;
/// The floor of the map and the landing are one when they are this near in height, m.
const LANDING_HEIGHT_M: f32 = 0.5;
/// How far before the edge a player leaves the ground, m: the way of one step of the input at a
/// run, so that the frame of the jump is not past the edge.
const EARLY_M: f32 = 0.25;
/// How far over the floor of the map a jump starts, m: the map rounds its heights to 0.1 m, and
/// a jump that starts in the floor has no way up.
const OVER_FLOOR_M: f32 = 0.1;
/// How far the floor goes on behind a landing, m.
const AHEAD_M: f32 = 0.5;
/// An edge is looked for this often, m.
const LIP_SAMPLE_M: f32 = 0.1;
/// Two jumps from one floor to another are at least this far apart, m.
const JUMP_APART_M: f32 = 3.0;

/// The floors a player comes to from `starts` with no jump over a gap.
fn walked_from(map: &WayMap, starts: Vec<FloorRef>) -> BTreeSet<FloorRef> {
    let mut known: BTreeSet<FloorRef> = starts.iter().copied().collect();
    let mut open = starts;
    while let Some(at) = open.pop() {
        for step in 0..STEPS.len() {
            for next in [map.next(at, step), map.climb(at, step)]
                .into_iter()
                .flatten()
            {
                if known.insert(next) {
                    open.push(next);
                }
            }
        }
    }
    known
}

/// The floors at the middle of the side `side` of the tile at `centre`.
fn door_floors(map: &WayMap, centre: [f32; 2], side: [f32; 2]) -> Vec<FloorRef> {
    let edge_m = HALF_TILE_M - INSIDE_M;
    (-DOOR_REACH_M..=DOOR_REACH_M)
        .filter_map(|across| {
            let across = across as f32;
            let cell = map.cell_at([
                side[0].mul_add(edge_m, centre[0]) + side[1] * across,
                side[1].mul_add(edge_m, centre[1]) + side[0] * across,
            ]);
            let at = map.nearest_floor(cell, 0.0)?;
            (map.floor(at)?.height_m().abs() <= DOOR_HEIGHT_M).then_some(at)
        })
        .collect()
}

/// A jump over a gap.
struct Jump {
    /// Where a player leaves the ground, and the landing.
    place: [f32; 3],
    landing: [f32; 3],
    /// The floor of the landing.
    floor: FloorRef,
    /// How far behind the landing its floor begins, m: how much too early the jump may be.
    spare_m: f32,
}

impl Jump {
    /// Whether it starts [`JUMP_APART_M`] or more from the start of `other`.
    fn is_apart(&self, other: &Self) -> bool {
        (0..2).any(|axis| (self.place[axis] - other.place[axis]).abs() >= JUMP_APART_M)
    }
}

/// How far from `at` along the direction `way` the floor of the height `height` goes on, at most
/// `most_m`, m.
fn floor_goes_on(land: &impl Land, at: [f32; 2], way: [f32; 2], height: f32, most_m: f32) -> f32 {
    let mut far_m = 0.0;
    while far_m < most_m {
        let next_m = far_m + LIP_SAMPLE_M;
        let there = land.floor_at(
            way[0].mul_add(next_m, at[0]),
            way[1].mul_add(next_m, at[1]),
            height,
        );
        if there.is_none_or(|floor| (floor - height).abs() > LANDING_HEIGHT_M) {
            break;
        }
        far_m = next_m;
    }
    far_m
}

/// The jumps from the floors `from` of `map` to floors that are not among them, the surest one
/// first. The player runs to the edge in the direction of the jump.
fn jumps_from(land: &impl Land, map: &WayMap, from: &BTreeSet<FloorRef>) -> Vec<Jump> {
    let at_edge = |at: &&FloorRef| {
        map.floor(**at)
            .is_some_and(|floor| floor.steps != u8::MAX && floor.steps != 0)
    };
    let cells: BTreeSet<Cell> = from.iter().map(|at| at.cell).collect();
    let mut jumps: Vec<Jump> = from
        .iter()
        .filter(at_edge)
        .flat_map(|at| {
            let [x, y] = map.middle(at.cell);
            let height = map.floor(*at).map_or(0.0, |floor| floor.height_m());
            let cells = &cells;
            (0..DIRECTIONS).filter_map(move |direction| {
                let turn = f32::from(direction) / f32::from(DIRECTIONS);
                let (north, east) = (turn * std::f32::consts::TAU).sin_cos();
                if !cells.contains(&map.cell_at([x - east, y - north])) {
                    return None;
                }
                let lip_m = floor_goes_on(land, [x, y], [east, north], height, TILE_CELL_M);
                let run_m = lip_m - EARLY_M;
                let place = [east.mul_add(run_m, x), north.mul_add(run_m, y), height];
                let feet = [place[0], place[1], height + OVER_FLOOR_M];
                let landing = RUN_JUMP.landing(land, feet, [east, north])?;
                let to = [landing[0], landing[1]];
                let floor = map.nearest_floor(map.cell_at(to), landing[2])?;
                let there = map.floor(floor)?;
                let ahead_m = floor_goes_on(land, to, [east, north], landing[2], TILE_CELL_M);
                let spare_m = floor_goes_on(land, to, [-east, -north], landing[2], TILE_CELL_M);
                let rise_m = landing[2] - height;
                let lands = LANDING_M.contains(&rise_m)
                    && (there.height_m() - landing[2]).abs() <= LANDING_HEIGHT_M
                    && there.steps != 0
                    && (to[0] - place[0]).hypot(to[1] - place[1]) <= RUN_JUMP.reach_m(rise_m)
                    && ahead_m >= AHEAD_M;
                (lands && !from.contains(&floor)).then_some(Jump {
                    place,
                    landing,
                    floor,
                    spare_m,
                })
            })
        })
        .collect();
    jumps.sort_by(|a, b| b.spare_m.total_cmp(&a.spare_m));
    jumps
}

/// Floors that a player walks between, and the jumps that lead to them.
struct Island {
    floors: BTreeSet<FloorRef>,
    /// The island the jumps start on.
    before: Option<usize>,
    jumps: Vec<Jump>,
}

/// The islands a player comes to from `start`, the ones with the fewest jumps before them first.
fn islands_from(land: &impl Land, map: &WayMap, start: Vec<FloorRef>) -> Vec<Island> {
    let mut known = walked_from(map, start);
    let mut islands = vec![Island {
        floors: known.clone(),
        before: None,
        jumps: Vec::new(),
    }];
    let mut from = 0;
    while from < islands.len() {
        let first = islands.len();
        for jump in jumps_from(land, map, &islands[from].floors) {
            if let Some(island) = islands[first..]
                .iter_mut()
                .find(|island| island.floors.contains(&jump.floor))
            {
                if island.jumps.iter().all(|other| other.is_apart(&jump)) {
                    island.jumps.push(jump);
                }
            } else if !known.contains(&jump.floor) {
                let floors = walked_from(map, vec![jump.floor]);
                known.extend(floors.iter().copied());
                islands.push(Island {
                    floors,
                    before: Some(from),
                    jumps: vec![jump],
                });
            }
        }
        from += 1;
    }
    islands
}

/// The jumps that a player needs to come from each side of the tile at `centre` to the others.
/// A tile that a player crosses on foot has none.
fn jumps_of_tile(land: &impl Land, map: &WayMap, centre: [f32; 2]) -> Vec<WayPad> {
    let doors = SIDES.map(|side| door_floors(map, centre, side));
    let mut pads: Vec<WayPad> = Vec::new();
    for start in doors.iter().filter(|floors| !floors.is_empty()) {
        let islands = islands_from(land, map, start.clone());
        let mut on_the_way = BTreeSet::new();
        for door in &doors {
            let mut at = islands
                .iter()
                .position(|island| door.iter().any(|floor| island.floors.contains(floor)));
            while let Some(index) = at {
                on_the_way.insert(index);
                at = islands[index].before;
            }
        }
        let jumps = on_the_way
            .into_iter()
            .flat_map(|index| &islands[index].jumps);
        for jump in jumps {
            let pad = WayPad {
                place: jump.place,
                landings: vec![jump.landing],
            };
            if !pads.contains(&pad) {
                pads.push(pad);
            }
        }
    }
    pads
}

/// Writes the sheet of the tiles of `layout`.
///
/// # Errors
///
/// Returns [`ToolError`] when the tile file or the collision file of the level is missing or not
/// valid, or the sheet cannot be written.
pub fn write_tile_ways(layout: &ContentLayout) -> Result<WayMapReport, ToolError> {
    let tiles = CatacombTiles::load(layout)?;
    let collision = LevelCollision::load(layout, CATACOMB_LEVEL)?;
    let shapes = Arc::new(CollisionIndex::new(collision.clone()));
    let (placed, corners): (Vec<_>, Vec<_>) = tiles
        .by_variation
        .values()
        .map(|tile| {
            let [x, y] = sheet_centre(tile.picture);
            let corner = [x, y].map(|middle| middle - HALF_TILE_M);
            ((tile.art.asset, [x, y, 0.0], 0.0), corner)
        })
        .unzip();
    let solids = CatacombSolids::of(&collision, &shapes, &tiles)
        .placed(placed)
        .ok_or(ToolError::NoTileSolids)?;
    let land = LevelLand::of_solids(Arc::clone(solids.index()));
    let map = way_map(&land, &corners, f32::from(TILE_M), TILE_CELL_M);
    let jumps = corners
        .iter()
        .flat_map(|corner| jumps_of_tile(&land, &map, corner.map(|first| first + HALF_TILE_M)))
        .collect();
    let map = map.with_pads(jumps);
    let path = layout.level_file(WAY_MAP, CATACOMB_LEVEL);
    let bytes = map.to_bytes()?;
    write_file(&path, &bytes)?;
    Ok(report(path, bytes.len(), &map))
}

#[cfg(test)]
mod tests {
    use nw_formats::rigid::Vec3;
    use nw_world::collision_index::FLOOR_SEARCH_ABOVE_M;

    use super::*;

    const PIT_M: f32 = -6.0;

    /// A hall from south to north, 8 m wide, with a pit of `0` m across its middle.
    struct Hall(f32);

    impl Land for Hall {
        fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
            let [off_x, off_y] = [x - HALF_TILE_M, y - HALF_TILE_M];
            let in_tile = off_x.abs() < 4.0 && off_y.abs() < HALF_TILE_M;
            let floor = if off_y.abs() < self.0 / 2.0 {
                PIT_M
            } else {
                0.0
            };
            (in_tile && floor <= z + FLOOR_SEARCH_ABOVE_M).then_some(floor)
        }

        fn walled(&self, _: Vec3, _: Vec3) -> bool {
            false
        }

        fn solid_between(&self, _: Vec3, _: Vec3) -> bool {
            false
        }

        fn inside_solid(&self, _: Vec3) -> bool {
            false
        }

        fn water_at(&self, _: f32, _: f32) -> Option<f32> {
            None
        }

        fn road_share(&self, _: f32, _: f32) -> f32 {
            0.0
        }
    }

    /// The jumps of a hall with a pit of `gap_m`.
    fn jumps_over(gap_m: f32) -> Vec<WayPad> {
        let land = Hall(gap_m);
        let map = way_map(&land, &[[0.0, 0.0]], f32::from(TILE_M), TILE_CELL_M);
        jumps_of_tile(&land, &map, [HALF_TILE_M; 2])
    }

    #[test]
    fn a_player_jumps_over_a_gap_both_ways_and_not_over_a_wide_one() {
        assert!(jumps_over(0.0).is_empty(), "the hall is whole");
        assert!(jumps_over(7.0).is_empty(), "no player comes over");
        let jumps = jumps_over(3.0);
        let north = |pad: &&WayPad| pad.landings[0][1] > pad.place[1];
        assert!(jumps.iter().any(|pad| north(&pad)));
        assert!(jumps.iter().any(|pad| !north(&pad)));
        for pad in &jumps {
            assert!((pad.place[1] - HALF_TILE_M).abs() > 1.5, "{pad:?}");
            assert!((pad.landings[0][1] - HALF_TILE_M).abs() > 1.5, "{pad:?}");
        }
    }
}
