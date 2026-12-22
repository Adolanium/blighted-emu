// SPDX-License-Identifier: AGPL-3.0-or-later
//! The cut of the open world into blocks, as the content folder holds it
//! (`services/map-cut.json`). `content-tool map-cut` makes it from the level's data; the world
//! director gives each block to a sim, the same blocks on every layer. The rules of a good cut
//! are in `nw_sim_core::map_cut`.
//!
//! A row of cells is written as runs, `block*cells` with a space between, so a person can read
//! the file: `0*40 3*8 1*64` is 40 cells of block 0, 8 of block 3 and 64 of block 1.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, MAP_CUT};
use crate::service_table::{self, ServiceTableError};

/// Between the block and the number of its cells in a run.
const RUN_MARK: char = '*';

/// One block of the cut.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MapBlock {
    /// How much work the block is, against the other blocks.
    pub weight: u64,
    /// Whether it is a busy place: a settlement in the middle of its own small block.
    pub busy: bool,
    /// Where the settlement of a busy block is: east and north, in metres.
    pub settlement: Option<[f32; 2]>,
}

/// The cut of one level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MapCutTable {
    /// The level folder name.
    pub level: String,
    /// Edge length of a cell, in metres.
    pub cell_size_m: f32,
    /// Cells in a row.
    pub columns: u32,
    /// Rows of cells.
    pub rows: u32,
    /// The blocks, by number from 0.
    pub blocks: Vec<MapBlock>,
    /// The block of each cell: one line of runs for each row, from the south.
    pub cells: Vec<String>,
}

impl MapCutTable {
    /// The lines of runs of `cells` (every cell, row by row) with `columns` cells in a row.
    #[must_use]
    pub fn runs(cells: &[u16], columns: u32) -> Vec<String> {
        cells
            .chunks(columns.max(1) as usize)
            .map(|row| {
                row.chunk_by(|a, b| a == b)
                    .map(|run| format!("{}{RUN_MARK}{}", run[0], run.len()))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    /// The block of every cell, row by row; `None` when a line is no list of runs.
    #[must_use]
    pub fn cell_blocks(&self) -> Option<Vec<u16>> {
        let mut cells = Vec::with_capacity(self.columns as usize * self.rows as usize);
        for run in self.cells.iter().flat_map(|row| row.split_whitespace()) {
            let (block, count) = run.split_once(RUN_MARK)?;
            let (block, count) = (block.parse::<u16>().ok()?, count.parse::<u32>().ok()?);
            // A run longer than its row is no run: it could ask for any amount of memory.
            if count > self.columns {
                return None;
            }
            cells.extend(std::iter::repeat_n(block, count as usize));
        }
        Some(cells)
    }

    /// Reads the cut of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`ServiceTableError`] when the file cannot be read or is no cut.
    pub fn load(layout: &ContentLayout) -> Result<Self, ServiceTableError> {
        service_table::load(layout, MAP_CUT)
    }

    /// Writes the cut to `path`, creating parent folders.
    ///
    /// # Errors
    ///
    /// Returns [`ServiceTableError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), ServiceTableError> {
        service_table::write(self, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runs_of_the_cells_read_back() {
        const COLUMNS: u32 = 4;
        let cells = [0, 0, 0, 1, 2, 2, 1, 1];
        let table = MapCutTable {
            columns: COLUMNS,
            rows: 2,
            cells: MapCutTable::runs(&cells, COLUMNS),
            ..MapCutTable::default()
        };
        assert_eq!(table.cells, ["0*3 1*1", "2*2 1*2"]);
        assert_eq!(table.cell_blocks().as_deref(), Some(&cells[..]));
        for bad in ["0", "x*4", "0*5", "0*-1"] {
            let table = MapCutTable {
                cells: vec![bad.to_owned()],
                ..table.clone()
            };
            assert_eq!(table.cell_blocks(), None, "{bad}");
        }
    }
}
