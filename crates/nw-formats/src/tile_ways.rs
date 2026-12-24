// SPDX-License-Identifier: MIT OR Apache-2.0
//! The way map of a level that is made of tiles for each run (the catacombs). Its way map file
//! ([`crate::way_map`], written by `content-tool tile-ways`) is a sheet: every tile the client
//! has, unturned, each at the place of its map picture ([`sheet_centre`]) with an empty tile
//! beside it, and the jumps over the gaps of the tiles ([`WayPad`]). The run's map names the
//! picture and the turns of each of its tiles, and [`way_map_of_tiles`] lays the pieces of the
//! sheet as that map says.

use std::collections::BTreeMap;

use crate::way_map::{AUTO_STEP_UP_M, CHUNK_SIDE, Cell, Floor, STEPS, WayMap, WayPad, cells_of};

/// The side of a tile, m (Observed: `tileSizeMeters` of every retail run).
pub const TILE_M: u8 = 64;
/// The side of a cell of the sheet, m.
pub const TILE_CELL_M: f32 = 1.0;
/// Cells on a side of a tile.
const TILE_CELLS: i32 = TILE_M as i32;
/// From one tile of the sheet to the next, cells: an empty tile lies between.
const SHEET_PITCH: i32 = 2 * TILE_CELLS;
/// The quarter turns of a full one.
const FULL_TURN: u8 = 4;
/// The entries of [`STEPS`] in a quarter turn.
const STEPS_PER_TURN: u32 = STEPS.len() as u32 / FULL_TURN as u32;

/// One tile of a run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedTile {
    /// The id of its map picture.
    pub picture: u8,
    /// Its quarter turns clockwise.
    pub turns: u8,
    /// Its centre, east and north, m.
    pub centre: [f32; 2],
}

/// The first cell of the tile of `picture` in the sheet.
fn sheet_corner(picture: u8) -> Cell {
    [i32::from(picture) * SHEET_PITCH, 0]
}

/// The centre of the tile of `picture` in the sheet, east and north, m.
#[allow(clippy::cast_precision_loss, reason = "a sheet of some kilometres")]
pub fn sheet_centre(picture: u8) -> [f32; 2] {
    sheet_corner(picture).map(|first| (first + TILE_CELLS / 2) as f32 * TILE_CELL_M)
}

/// The cell of an unturned tile that stands at `cell` once the tile is turned `turns` times.
const fn unturned(cell: Cell, turns: u8) -> Cell {
    let mut cell = cell;
    let mut turn = 0;
    while turn < turns % FULL_TURN {
        cell = [TILE_CELLS - 1 - cell[1], cell[0]];
        turn += 1;
    }
    cell
}

/// The jumps over the gaps of `tile` in a run, from its place in `sheet`.
fn jumps_of(sheet: &WayMap, tile: PlacedTile, height_m: f32) -> impl Iterator<Item = WayPad> {
    let middle = sheet_centre(tile.picture);
    let half_m = f32::from(TILE_M) / 2.0;
    let laid = move |[x, y, z]: [f32; 3]| {
        let mut off = [x - middle[0], y - middle[1]];
        for _ in 0..tile.turns % FULL_TURN {
            off = [off[1], -off[0]];
        }
        [
            tile.centre[0] + off[0],
            tile.centre[1] + off[1],
            z + height_m,
        ]
    };
    sheet
        .pads()
        .iter()
        .filter(move |pad| (0..2).all(|axis| (pad.place[axis] - middle[axis]).abs() <= half_m))
        .map(move |pad| WayPad {
            place: laid(pad.place),
            landings: pad.landings.iter().copied().map(laid).collect(),
        })
}

/// The way map of a run of the tiles `tiles`, whose own floors stand `height_m` over those of
/// `sheet`. A player walks from one tile to the next where a floor of the one meets a floor of
/// the other.
pub fn way_map_of_tiles(sheet: &WayMap, tiles: &[PlacedTile], height_m: f32) -> WayMap {
    let mut map = WayMap::new(TILE_CELL_M);
    let mut cells: BTreeMap<Cell, (usize, Vec<Floor>)> = BTreeMap::new();
    for (index, tile) in tiles.iter().enumerate() {
        let corner = map
            .cell_at(tile.centre)
            .map(|middle| middle - TILE_CELLS / 2);
        let sheet_corner = sheet_corner(tile.picture);
        let turned =
            |bits: u8| bits.rotate_right(u32::from(tile.turns % FULL_TURN) * STEPS_PER_TURN);
        for row in 0..TILE_CELLS {
            for column in 0..TILE_CELLS {
                let from = unturned([column, row], tile.turns);
                let floors: Vec<Floor> = sheet
                    .floors([sheet_corner[0] + from[0], sheet_corner[1] + from[1]])
                    .iter()
                    .map(|floor| {
                        Floor::at(floor.height_m() + height_m, floor.kind)
                            .with_steps(turned(floor.steps))
                            .with_climbs(turned(floor.climbs))
                    })
                    .collect();
                if !floors.is_empty() {
                    cells.insert([corner[0] + column, corner[1] + row], (index, floors));
                }
            }
        }
    }
    let joined = |cell: Cell, tile: usize, floor: Floor| {
        let over_the_edge = STEPS
            .iter()
            .enumerate()
            .filter(|(_, way)| {
                cells
                    .get(&[cell[0] + way[0], cell[1] + way[1]])
                    .is_some_and(|(other, floors)| {
                        *other != tile
                            && floors.iter().any(|there| {
                                (there.height_m() - floor.height_m()).abs() <= AUTO_STEP_UP_M
                            })
                    })
            })
            .fold(0, |bits, (step, _)| bits | 1 << step);
        floor.with_steps(floor.steps | over_the_edge)
    };
    let side = CHUNK_SIDE as i32;
    let mut keys: Vec<[u16; 2]> = cells
        .keys()
        .filter_map(|cell| {
            let [column, row] = cell.map(|part| u16::try_from(part / side).ok());
            Some([column?, row?])
        })
        .collect();
    keys.sort_unstable();
    keys.dedup();
    for key in keys {
        let floors: Vec<Vec<Floor>> = cells_of(key)
            .map(|cell| {
                cells.get(&cell).map_or_else(Vec::new, |(tile, floors)| {
                    floors
                        .iter()
                        .map(|floor| joined(cell, *tile, *floor))
                        .collect()
                })
            })
            .collect();
        map.put_chunk(key, &floors);
    }
    let jumps = tiles
        .iter()
        .flat_map(|tile| jumps_of(sheet, *tile, height_m));
    map.with_pads(jumps.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::way_map::GroundKind;

    const PICTURE: u8 = 3;
    const HALL_ROW: i32 = 30;
    const HEIGHT_M: f32 = 100.0;
    /// Steps east and west.
    const ALONG: u8 = 0b0001_0001;
    /// Steps north and south.
    const ACROSS: u8 = 0b0100_0100;

    /// A sheet with one tile: a hall of one row from its west side to its middle.
    fn sheet() -> WayMap {
        let corner = sheet_corner(PICTURE);
        let mut map = WayMap::new(TILE_CELL_M);
        let side = CHUNK_SIDE as i32;
        for chunk in 0..TILE_CELLS / side {
            let key = [u16::try_from(corner[0] / side + chunk).expect("small"), 0];
            let cells: Vec<Vec<Floor>> = cells_of(key)
                .map(|[column, row]| {
                    let hall = row == HALL_ROW && column - corner[0] < TILE_CELLS / 2;
                    hall.then(|| Floor::at(0.0, GroundKind::Land).with_steps(ALONG))
                        .into_iter()
                        .collect()
                })
                .collect();
            map.put_chunk(key, &cells);
        }
        map
    }

    fn tile(turns: u8, centre: [f32; 2]) -> PlacedTile {
        PlacedTile {
            picture: PICTURE,
            turns,
            centre,
        }
    }

    #[test]
    fn a_turned_tile_keeps_its_hall_and_the_steps_along_it() {
        let map = way_map_of_tiles(&sheet(), &[tile(1, [64.0, 64.0])], HEIGHT_M);
        // west of the middle, turned once clockwise: north of it
        let hall: Vec<Cell> = map
            .chunks()
            .flat_map(cells_of)
            .filter(|cell| !map.floors(*cell).is_empty())
            .collect();
        let column = 32 + HALL_ROW;
        assert_eq!(hall.len(), 32);
        assert!(hall.iter().all(|cell| cell[0] == column && cell[1] >= 64));
        let floor = map.floors(hall[0])[0];
        assert_eq!((floor.steps, floor.climbs), (ACROSS, 0));
        assert!((floor.height_m() - HEIGHT_M).abs() < f32::EPSILON);
    }

    #[test]
    fn a_jump_turns_with_its_tile() {
        let [x, y] = sheet_centre(PICTURE);
        let sheet = sheet().with_pads(vec![WayPad {
            place: [x + 2.0, y + 1.0, 0.0],
            landings: vec![[x + 6.0, y + 1.0, 0.5]],
        }]);
        let map = way_map_of_tiles(&sheet, &[tile(1, [64.0, 128.0])], HEIGHT_M);
        assert_eq!(
            map.pads(),
            [WayPad {
                place: [65.0, 126.0, HEIGHT_M],
                landings: vec![[65.0, 122.0, HEIGHT_M + 0.5]],
            }]
        );
    }

    #[test]
    fn a_player_walks_from_one_tile_to_the_next() {
        const WEST: u8 = 1 << 4;
        let tiles = [tile(0, [128.0, 64.0]), tile(2, [64.0, 61.0])];
        let map = way_map_of_tiles(&sheet(), &tiles, HEIGHT_M);
        let west_end = map.floors([96, 32 + HALL_ROW]);
        assert_eq!(west_end.len(), 1);
        assert_ne!(west_end[0].steps & WEST, 0);
        assert_eq!(map.floors([95, 32 + HALL_ROW]).len(), 1);
        let alone = way_map_of_tiles(&sheet(), &tiles[..1], HEIGHT_M);
        let next = alone
            .nearest_floor([96, 32 + HALL_ROW], HEIGHT_M)
            .and_then(|at| alone.next(at, 4));
        assert_eq!(next, None, "nothing stands beside a tile that is alone");
    }
}
