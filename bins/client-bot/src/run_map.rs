// SPDX-License-Identifier: AGPL-3.0-or-later
//! The map of a level that the server makes for each run (the catacombs), as the run's game mode
//! entity tells it to every client: which map picture stands on each tile and how it is turned. The
//! client has no other source for the layout: its level folder holds no placed object.

use nw_formats::tile_ways::{PlacedTile, way_map_of_tiles};
use nw_formats::way_map::WayMap;
use nw_messages::game_mode_state::GeneratedMap;
#[cfg(test)]
use nw_messages::{items::FullList, list_delta::ReplicatedList};

/// The low bits of a tile's byte: its quarter turns; the rest is its map picture.
const TURN_BITS: u32 = 2;
const TURN_MASK: u8 = 0b11;
/// The byte of a tile with nothing on it.
const NO_TILE: u8 = 0;
/// The height of the tiles, m (Observed: 119.98 on every tile card of 5 runs, sent in steps of
/// a few centimetres).
const TILE_HEIGHT_M: f32 = 120.0;

/// One tile of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunTile {
    /// Its column and row, from the south-west corner.
    pub cell: [usize; 2],
    /// Its map picture: one id for each tile slice of the client.
    pub picture: u8,
    /// Its quarter turns clockwise (Observed: players come into the dead ends turned once from
    /// the west, and their way in lies south before the turn).
    pub turns: u8,
}

/// Which tile stands where in a run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Layout {
    /// The centre of the first tile, east and north, m.
    origin_m: [u16; 2],
    tile_m: u8,
    /// Tiles east and north.
    size: [u8; 2],
    tiles: Vec<u8>,
}

impl Layout {
    /// The way map of the run, laid from the tiles of `sheet`.
    pub fn way_map(&self, sheet: &WayMap) -> WayMap {
        let tiles: Vec<PlacedTile> = self
            .placed()
            .map(|(cell, tile)| PlacedTile {
                picture: tile >> TURN_BITS,
                turns: tile & TURN_MASK,
                centre: self.centre(cell),
            })
            .collect();
        way_map_of_tiles(sheet, &tiles, TILE_HEIGHT_M)
    }

    /// The cell and the byte of each tile.
    fn placed(&self) -> impl Iterator<Item = ([usize; 2], u8)> + '_ {
        let columns = self.columns();
        self.tiles
            .iter()
            .enumerate()
            .filter(|(_, tile)| **tile != NO_TILE)
            .map(move |(index, tile)| ([index % columns, index / columns], *tile))
    }

    fn columns(&self) -> usize {
        usize::from(self.size[0]).max(1)
    }

    /// The centre of the tile at `cell`, east and north, m.
    #[expect(clippy::cast_precision_loss, reason = "a map has some tens of tiles")]
    fn centre(&self, cell: [usize; 2]) -> [f32; 2] {
        [0, 1].map(|axis| {
            (cell[axis] as f32).mul_add(f32::from(self.tile_m), f32::from(self.origin_m[axis]))
        })
    }
}

/// The map of the run the bot is in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunMap {
    layout: Layout,
}

impl RunMap {
    /// Takes what a state of the game mode entity tells of its map.
    pub fn read(&mut self, sent: &GeneratedMap) {
        let layout = &mut self.layout;
        layout.origin_m = sent.origin_m.unwrap_or(layout.origin_m);
        layout.tile_m = sent.tile_size_m.unwrap_or(layout.tile_m);
        layout.size = sent.size_in_tiles.unwrap_or(layout.size);
        if let Some(tiles) = &sent.tiles {
            tiles.apply_to(&mut layout.tiles);
        }
    }

    /// Whether the run has no such map: every level but a made one.
    pub fn is_empty(&self) -> bool {
        self.layout.tile_m == 0 || self.layout.placed().next().is_none()
    }

    /// Which tile stands where.
    pub const fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The tiles of the run.
    pub fn tiles(&self) -> impl Iterator<Item = RunTile> + '_ {
        self.layout.placed().map(move |(cell, tile)| RunTile {
            cell,
            picture: tile >> TURN_BITS,
            turns: tile & TURN_MASK,
        })
    }

    /// The centre of `tile`, east and north, m.
    pub fn centre(&self, tile: &RunTile) -> [f32; 2] {
        self.layout.centre(tile.cell)
    }

    /// The tile that holds `place` (east and north, m).
    pub fn tile_at(&self, place: [f32; 2]) -> Option<RunTile> {
        let half = f32::from(self.layout.tile_m) / 2.0;
        self.tiles().find(|tile| {
            let centre = self.centre(tile);
            (0..2).all(|axis| (place[axis] - centre[axis]).abs() <= half)
        })
    }
}

#[cfg(test)]
impl RunMap {
    /// The map of a run of `size` tiles, whose centres stand 64 m apart from [64, 64] on.
    pub(crate) fn of(size: [u8; 2], tiles: &[u8]) -> Self {
        let mut map = Self::default();
        map.read(&GeneratedMap {
            origin_m: Some([64, 64]),
            tile_size_m: Some(64),
            size_in_tiles: Some(size),
            tiles: Some(ReplicatedList::Full(FullList {
                version: Some(1),
                elements: tiles.to_vec(),
            })),
            ..GeneratedMap::default()
        });
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first three rows with a tile of the retail run of `CATACOMBS2`, 9 tiles wide.
    const ROWS: [u8; 27] = [
        0, 0, 0, 0, 0, 0, 0xb7, 0x36, 0, //
        0, 0, 0, 0, 0, 0, 0, 0xe4, 0xbc, //
        0, 0, 0, 0, 0, 0, 0, 0xe8, 0x34,
    ];

    #[test]
    fn a_tile_holds_its_picture_its_turns_and_its_place() {
        let map = RunMap::of([9, 3], &ROWS);
        assert!(!map.is_empty() && RunMap::default().is_empty());
        assert_eq!(map.tiles().count(), 6);
        let tile = map.tile_at([460.0, 90.0]).expect("the first tile");
        assert_eq!((tile.cell, tile.picture, tile.turns), ([6, 0], 45, 3));
        assert_eq!(map.centre(&tile), [448.0, 64.0]);
        assert_eq!(map.tile_at([64.0, 64.0]), None, "no tile stands there");
    }

    #[test]
    fn a_change_of_other_parts_keeps_the_tiles() {
        let mut map = RunMap::of([9, 3], &ROWS);
        let before = map.clone();
        map.read(&GeneratedMap::default());
        assert_eq!(map, before);
    }
}
