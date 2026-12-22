// SPDX-License-Identifier: AGPL-3.0-or-later
//! The cut of a level into blocks, with no I/O. A block is one connected piece of the map that
//! one sim runs; every layer of the world has the same blocks. The director gives the blocks to
//! the sims ([`crate::cells::CellOwners::of_blocks`] gives the owner of each cell).
//!
//! A good cut has big solid blocks with few and short borders in quiet land, and a busy
//! settlement in the middle of its own small block, never on a border: near a border both sims
//! see each player and mob there (the ghosts), and a player who walks over it changes sims.

use std::collections::BTreeMap;

use nw_content::map_cut::{MapBlock, MapCutTable};
use thiserror::Error;

use crate::cells::{CellGrid, CellGridError, CellId};
use crate::movement::Position;

/// The block of a level that is not cut.
const WHOLE_MAP: u16 = 0;
/// The weight of a block that is alone.
const ONLY_WEIGHT: u64 = 1;

/// A cut that is not usable.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MapCutError {
    /// The cells do not make a grid.
    #[error(transparent)]
    Grid(#[from] CellGridError),
    /// The runs of the cells do not read.
    #[error("the cells of the cut do not read")]
    Cells,
    /// The cut has another number of cells than its grid.
    #[error("the cut has {found} cells, its grid has {expected}")]
    Size {
        /// The cells of the cut.
        found: usize,
        /// The cells of the grid.
        expected: usize,
    },
    /// The cut has no block, or more than a cell can name.
    #[error("a cut has 1 to {max} blocks, not {found}", max = u16::MAX)]
    Blocks {
        /// Its blocks.
        found: usize,
    },
    /// A cell names a block that is not there.
    #[error("a cell names block {0}, which the cut does not have")]
    UnknownBlock(u16),
    /// A block has no cell or is in more than one piece.
    #[error("block {block} is in {pieces} pieces")]
    NotOnePiece {
        /// The block.
        block: u16,
        /// Its pieces; 0 for a block without a cell.
        pieces: usize,
    },
}

/// The blocks of a level.
#[derive(Debug, Clone, PartialEq)]
pub struct MapCut {
    grid: CellGrid,
    cells: Vec<u16>,
    blocks: Vec<MapBlock>,
}

impl MapCut {
    /// The cut of `grid` whose cells, row by row, lie in the blocks `cells`.
    ///
    /// # Errors
    ///
    /// Returns [`MapCutError`] when a cell has no block of `blocks`, or a block is not one
    /// connected piece.
    pub fn new(
        grid: CellGrid,
        cells: Vec<u16>,
        blocks: Vec<MapBlock>,
    ) -> Result<Self, MapCutError> {
        if cells.len() != grid.cell_count() {
            return Err(MapCutError::Size {
                found: cells.len(),
                expected: grid.cell_count(),
            });
        }
        if blocks.is_empty() || blocks.len() > usize::from(u16::MAX) {
            return Err(MapCutError::Blocks {
                found: blocks.len(),
            });
        }
        if let Some(unknown) = cells
            .iter()
            .find(|block| usize::from(**block) >= blocks.len())
        {
            return Err(MapCutError::UnknownBlock(*unknown));
        }
        let mut pieces = vec![0; blocks.len()];
        for piece in pieces_of(&grid, &cells) {
            pieces[usize::from(piece.block)] += 1;
        }
        // The number of blocks fits u16, so each index does.
        if let Some((block, pieces)) = (0..).zip(pieces).find(|(_, pieces)| *pieces != 1) {
            return Err(MapCutError::NotOnePiece { block, pieces });
        }
        Ok(Self {
            grid,
            cells,
            blocks,
        })
    }

    /// The level as one block: the cut of a level that no file cuts.
    #[must_use]
    pub fn whole(grid: CellGrid) -> Self {
        Self {
            grid,
            cells: vec![WHOLE_MAP; grid.cell_count()],
            blocks: vec![MapBlock {
                weight: ONLY_WEIGHT,
                ..MapBlock::default()
            }],
        }
    }

    /// The cut of `table` for a level of `width_m` by `height_m`.
    ///
    /// # Errors
    ///
    /// Returns [`MapCutError`] when the table does not fit the level or is no good cut.
    pub fn from_table(
        table: &MapCutTable,
        (width_m, height_m): (f32, f32),
    ) -> Result<Self, MapCutError> {
        let grid = CellGrid::new(width_m, height_m, table.cell_size_m)?;
        let cells = table.cell_blocks().ok_or(MapCutError::Cells)?;
        Self::new(grid, cells, table.blocks.clone())
    }

    /// The cut as the content folder holds it, for the level `level`.
    #[must_use]
    pub fn to_table(&self, level: &str) -> MapCutTable {
        MapCutTable {
            level: level.to_owned(),
            cell_size_m: self.grid.cell_size_m(),
            columns: self.grid.columns(),
            rows: self.grid.rows(),
            blocks: self.blocks.clone(),
            cells: MapCutTable::runs(&self.cells, self.grid.columns()),
        }
    }

    /// The cells of the level.
    #[must_use]
    pub const fn grid(&self) -> &CellGrid {
        &self.grid
    }

    /// The block of every cell, row by row.
    #[must_use]
    pub fn cells(&self) -> &[u16] {
        &self.cells
    }

    /// The blocks, by number.
    #[must_use]
    pub fn blocks(&self) -> &[MapBlock] {
        &self.blocks
    }

    /// The block at `position`; `None` outside the level.
    #[must_use]
    pub fn block_at(&self, position: Position) -> Option<u16> {
        let cell = self.grid.cell_of(position.x, position.y)?;
        self.cells.get(self.grid.index(cell)).copied()
    }

    /// The borders: for each two blocks that touch (the lower number first), the pairs of
    /// neighbour cells on the two sides, the cell of the first block first.
    #[must_use]
    pub fn borders(&self) -> BTreeMap<(u16, u16), Vec<(CellId, CellId)>> {
        let mut borders: BTreeMap<(u16, u16), Vec<(CellId, CellId)>> = BTreeMap::new();
        for (cell, next) in neighbour_pairs(&self.grid) {
            let (a, b) = (
                self.cells[self.grid.index(cell)],
                self.cells[self.grid.index(next)],
            );
            match a.cmp(&b) {
                std::cmp::Ordering::Less => borders.entry((a, b)).or_default().push((cell, next)),
                std::cmp::Ordering::Greater => {
                    borders.entry((b, a)).or_default().push((next, cell));
                }
                std::cmp::Ordering::Equal => {}
            }
        }
        borders
    }
}

/// Each two cells of `grid` that share an edge, once.
pub fn neighbour_pairs(grid: &CellGrid) -> impl Iterator<Item = (CellId, CellId)> + use<> {
    let (columns, rows) = (grid.columns(), grid.rows());
    (0..rows).flat_map(move |row| {
        (0..columns).flat_map(move |column| {
            let cell = CellId { column, row };
            let east = (column + 1 < columns).then_some(CellId {
                column: column + 1,
                row,
            });
            let north = (row + 1 < rows).then_some(CellId {
                column,
                row: row + 1,
            });
            [east, north]
                .into_iter()
                .flatten()
                .map(move |next| (cell, next))
        })
    })
}

/// One connected piece of the cells of a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// The block.
    pub block: u16,
    /// Its cells, as places in the list of every cell.
    pub cells: Vec<usize>,
}

/// The connected pieces of the blocks `cells` of `grid`, by their first cell. Two cells are
/// connected when they share an edge and a block.
#[must_use]
pub fn pieces_of(grid: &CellGrid, cells: &[u16]) -> Vec<Piece> {
    let mut seen = vec![false; cells.len()];
    let mut pieces = Vec::new();
    for start in 0..cells.len() {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        let block = cells[start];
        let mut members = vec![start];
        let mut next = 0;
        while let Some(&index) = members.get(next) {
            next += 1;
            for neighbour in neighbours(grid, index) {
                if !seen[neighbour] && cells[neighbour] == block {
                    seen[neighbour] = true;
                    members.push(neighbour);
                }
            }
        }
        pieces.push(Piece {
            block,
            cells: members,
        });
    }
    pieces
}

/// The cells that share an edge with the cell at place `index` of `grid`'s list, as places.
pub fn neighbours(grid: &CellGrid, index: usize) -> impl Iterator<Item = usize> + use<> {
    let columns = grid.columns() as usize;
    let count = grid.cell_count();
    let column = index % columns;
    [
        (column > 0).then(|| index - 1),
        (column + 1 < columns).then_some(index + 1),
        index.checked_sub(columns),
        Some(index + columns).filter(|next| *next < count),
    ]
    .into_iter()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL_M: f32 = 10.0;

    fn grid(columns: u16, rows: u16) -> CellGrid {
        CellGrid::new(
            f32::from(columns) * CELL_M,
            f32::from(rows) * CELL_M,
            CELL_M,
        )
        .expect("grid")
    }

    fn blocks(count: usize) -> Vec<MapBlock> {
        vec![MapBlock::default(); count]
    }

    #[test]
    fn a_cut_reads_back_from_its_table_and_finds_the_block_of_a_place() {
        // Block 1 is a small block inside block 0.
        let cells = vec![0, 0, 0, 0, 1, 0, 0, 0, 0];
        let cut = MapCut::new(grid(3, 3), cells, blocks(2)).expect("cut");
        let table = cut.to_table("a level");
        let size = (3.0 * CELL_M, 3.0 * CELL_M);
        assert_eq!(MapCut::from_table(&table, size), Ok(cut.clone()));
        let at = |x, y| cut.block_at(Position { x, y, z: 0.0 });
        assert_eq!(at(15.0, 15.0), Some(1));
        assert_eq!(at(5.0, 15.0), Some(0));
        assert_eq!(at(-5.0, 15.0), None);
        // Four sides of one cell.
        assert_eq!(cut.borders()[&(0, 1)].len(), 4);
        let bigger = (4.0 * CELL_M, 3.0 * CELL_M);
        assert_eq!(
            MapCut::from_table(&table, bigger),
            Err(MapCutError::Size {
                found: 9,
                expected: 12
            })
        );
    }

    #[test]
    fn a_cut_with_a_block_in_pieces_or_a_strange_block_is_refused() {
        let cut = |cells: &[u16], count| MapCut::new(grid(3, 1), cells.to_vec(), blocks(count));
        assert_eq!(
            cut(&[0, 1, 0], 2),
            Err(MapCutError::NotOnePiece {
                block: 0,
                pieces: 2
            })
        );
        assert_eq!(
            cut(&[0, 0, 0], 2),
            Err(MapCutError::NotOnePiece {
                block: 1,
                pieces: 0
            })
        );
        assert_eq!(cut(&[0, 0, 5], 2), Err(MapCutError::UnknownBlock(5)));
        assert_eq!(cut(&[0, 0, 0], 0), Err(MapCutError::Blocks { found: 0 }));
        let whole = MapCut::whole(grid(3, 1));
        assert_eq!(cut(&[0, 0, 0], 1).map(|cut| cut.cells), Ok(whole.cells));
    }
}
