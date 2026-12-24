// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool map-cut`: the cut of the open world into blocks ([`nw_sim_core::map_cut`]) from
//! the level's own data: its settlements and outposts, roads, quest places, encounters and
//! spawns. It needs no game install. `--check` reads the file back and prints the same report.
//!
//! How it cuts. No border comes near a settlement: its ground, from its real shape on the map
//! and [`TOWN_CLEAR_M`] around it, always stays in one block. Elsewhere each line between two
//! neighbour cells has a price: a little for its length, much more when a road crosses it or a
//! quest place, an encounter or many spawns are next to it. The busiest settlements each get a
//! small block of their own; the other blocks grow from places far from each other, fast over
//! dear land and slow over quiet land, so they meet in quiet land. Then cells at the borders
//! change sides while that makes the borders cheaper or the weights of the big blocks more
//! equal. The same data gives the same cut each time.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::path::PathBuf;

use nw_content::layout::{ContentLayout, MAP_CUT, OPEN_WORLD_LEVEL};
use nw_content::map_cut::{MapBlock, MapCutTable};
use nw_sim_core::map_cut::{MapCut, MapCutError, neighbour_pairs, neighbours, pieces_of};
use nw_sim_core::{CellGrid, CellGridError, CellId, level_bounds};
use nw_world::WorldFile;
use nw_world::quest_volumes::{LevelQuestVolumes, QuestVolumesError};
use nw_world::roads::RoadMap;
use nw_world::settlements::is_settlement_slice;
use nw_world::territory_areas::{LevelTerritoryAreas, TerritoryArea, TerritoryAreasError};

use self::line_objects::LineObjects;

pub mod line_objects;

/// Blocks of the cut when the operator names no number: enough for eight sims in a layer to each
/// have a busy block and a quiet one.
pub const DEFAULT_BLOCKS: usize = 16;
/// Edge length of a cell of the cut.
const CELL_M: f32 = 128.0;
/// With fewer blocks than this no settlement gets its own block: there would be no quiet block
/// to put beside it.
const FEWEST_BLOCKS_WITH_BUSY: usize = 4;

/// The price of the border along one side of a cell with nothing near it.
const LENGTH_PRICE: u64 = 100;
/// The price of a road that crosses the border.
const ROAD_PRICE: u64 = 400;
/// The price of a quest place or an encounter in a cell at the border.
const PLACE_PRICE: u64 = 100;
/// The price of a mob spawn in a cell at the border.
const SPAWN_PRICE: u64 = 4;
/// The strip on each side of a border in which both sims see each player and mob (the ghosts):
/// the view radius, `interest_radius_m` of the committed `sim.toml`.
const GHOST_STRIP_M: f32 = 100.0;
/// A cut is refused when a border comes this near the edge of a settlement: the two ghost strips
/// of the border would lie between them with no room to spare.
const TOWN_EDGE_MIN_M: f32 = 2.0 * GHOST_STRIP_M;
/// The ground this near the edge of a settlement stays in its block.
const TOWN_CLEAR_M: f32 = 3.0 * GHOST_STRIP_M;
/// A shape on the map that reaches farther than this from the settlement in it is no shape of
/// the settlement: it is the area or the zone around it.
const LARGEST_TOWN_M: f32 = 400.0;
/// A busy block takes no more cells than this far from its settlement.
const BUSY_REACH_M: f32 = 1024.0;
/// The time a block's growth takes for a cell with nothing in it, against [`LENGTH_PRICE`].
const GROWTH_TIME: u64 = 1_000_000;
/// Times the start places of the big blocks move to the middle of their blocks.
const RECENTRE_ROUNDS: usize = 12;
/// Most times the border cells are gone through.
const MAX_SWEEPS: usize = 400;
/// The price of a big block with twice the weight it should have.
const BALANCE_PRICE: f64 = 60_000.0;
/// All settlements together weigh this share of all the land: many players stand in them. A
/// guess: the server moves blocks when the real load is another one.
const TOWNS_WEIGHT_PERCENT: u64 = 100;
/// A road cell: the share of road that counts as on the road.
const ON_ROAD: f32 = 0.5;
/// The step between the places on a border at which it is tested for a road.
const ROAD_STEP_M: f32 = 2.0;
/// People of a settlement are the NPC points this near its middle; they also tell the size of a
/// settlement that has no shape on the map.
const TOWN_PEOPLE_M: f32 = 256.0;
const PERCENT: u64 = 100;

/// The cut cannot be made or is not good.
#[derive(Debug, thiserror::Error)]
pub enum CutError {
    /// The level does not make a grid.
    #[error(transparent)]
    Grid(#[from] CellGridError),
    /// The cut breaks a rule of every cut.
    #[error("map cut: {0}")]
    Cut(#[from] MapCutError),
    /// The quest volume file cannot be read.
    #[error(transparent)]
    QuestVolumes(#[from] QuestVolumesError),
    /// The file with the shapes of the settlements cannot be read.
    #[error(transparent)]
    TerritoryAreas(#[from] TerritoryAreasError),
    /// More blocks than the level has room for.
    #[error("{0} blocks are too many for the level")]
    TooManyBlocks(usize),
    /// A border comes too near a settlement.
    #[error(
        "a border comes within {gap_m:.0} m of the edge of the settlement at {:.0}, {:.0}; {TOWN_EDGE_MIN_M} m is the least: use fewer blocks",
        .town[0],
        .town[1]
    )]
    TownOnBorder {
        /// The middle of the settlement.
        town: [f32; 2],
        /// From its edge to the border, in metres; below 0 when the border cuts it.
        gap_m: f32,
    },
}

/// A settlement or an outpost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Town {
    /// Its middle: east and north, in metres.
    pub at: [f32; 2],
    /// From its middle to its farthest edge, in metres.
    pub radius_m: f32,
    /// The NPC points in it: how busy it is, against the others.
    pub people: u64,
}

/// The ground around one settlement, or around some that are close together, which stays in one
/// block.
#[derive(Debug, Clone, PartialEq)]
struct TownGround {
    /// The busiest settlement on it.
    town: Town,
    /// The NPC points of all its settlements.
    people: u64,
    /// Its cells.
    cells: Vec<usize>,
}

/// What the cut must know of the land.
#[derive(Debug, Clone, PartialEq)]
pub struct Land {
    grid: CellGrid,
    /// The settlements.
    towns: Vec<Town>,
    /// The ground of the settlements, the busiest first.
    grounds: Vec<TownGround>,
    /// The place in `grounds` of each cell that has one.
    ground_of: Vec<Option<usize>>,
    /// The mob spawns in each cell.
    spawns: Vec<u64>,
    /// The quest places and encounters in each cell.
    places: Vec<u64>,
    /// The weight of each cell.
    weights: Vec<u64>,
    /// The roads that cross the east side of each cell.
    roads_east: Vec<u64>,
    /// The roads that cross the north side of each cell.
    roads_north: Vec<u64>,
}

/// The points the land is made from: east and north, in metres.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LandPoints {
    /// The settlements.
    pub towns: Vec<Town>,
    /// The mob spawns.
    pub spawns: Vec<[f32; 2]>,
    /// The gatherable points.
    pub gatherables: Vec<[f32; 2]>,
    /// The quest places and the encounters.
    pub places: Vec<[f32; 2]>,
}

/// One border of the cut.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderReport {
    /// The two blocks.
    pub blocks: (u16, u16),
    /// Its length.
    pub length_m: f32,
    /// The roads that cross it.
    pub roads: u64,
    /// The quest places and encounters in the cells on its two sides.
    pub places: u64,
    /// The mob spawns in the cells on its two sides.
    pub spawns: u64,
    /// The distance to the edge of the nearest settlement.
    pub town_edge_m: f32,
}

/// What `map-cut` wrote or read.
#[derive(Debug, Clone, PartialEq)]
pub struct MapCutReport {
    /// The file.
    pub path: PathBuf,
    /// The blocks.
    pub blocks: Vec<MapBlock>,
    /// The area of each block, in square kilometres.
    pub areas_km2: Vec<f32>,
    /// The borders.
    pub borders: Vec<BorderReport>,
    /// The objects with a state near the borders.
    pub objects: LineObjects,
}

impl MapCutReport {
    /// The smallest distance from the edge of a settlement to a border, in metres.
    #[must_use]
    pub fn nearest_town_edge_m(&self) -> f32 {
        self.borders
            .iter()
            .map(|border| border.town_edge_m)
            .fold(f32::INFINITY, f32::min)
    }
}

/// Makes the cut of the open world of `layout` with `blocks` blocks and writes it.
///
/// # Errors
///
/// Returns [`crate::error::ToolError`] when a level file cannot be read, the number of blocks
/// does not work, or the file cannot be written.
pub fn write_map_cut(
    layout: &ContentLayout,
    blocks: usize,
) -> Result<MapCutReport, crate::error::ToolError> {
    let land = open_world_land(layout)?;
    let cut = land.cut(blocks)?;
    let path = layout.file(MAP_CUT);
    cut.to_table(OPEN_WORLD_LEVEL).write(&path)?;
    Ok(MapCutReport {
        objects: LineObjects::load(layout, &cut)?,
        ..land.report(path, &cut)?
    })
}

/// Checks the cut in `layout` against the rules and the land.
///
/// # Errors
///
/// Returns [`crate::error::ToolError`] when a file cannot be read or the cut breaks a rule.
pub fn check_map_cut(layout: &ContentLayout) -> Result<MapCutReport, crate::error::ToolError> {
    let land = open_world_land(layout)?;
    let table = MapCutTable::load(layout)?;
    let bounds = land.grid.bounds();
    let cut = MapCut::from_table(&table, (bounds.max_x, bounds.max_y)).map_err(CutError::from)?;
    let land = land.on_grid_of(layout, &cut)?;
    Ok(MapCutReport {
        objects: LineObjects::load(layout, &cut)?,
        ..land.report(layout.file(MAP_CUT), &cut)?
    })
}

/// The land of the open world of `layout`.
fn open_world_land(layout: &ContentLayout) -> Result<Land, crate::error::ToolError> {
    land_of(layout, CELL_M)
}

/// The land of the open world of `layout` with cells of `cell_m`.
fn land_of(layout: &ContentLayout, cell_m: f32) -> Result<Land, crate::error::ToolError> {
    let world = WorldFile::load(layout, OPEN_WORLD_LEVEL)?;
    let roads = RoadMap::load(layout, OPEN_WORLD_LEVEL)?;
    let volumes = LevelQuestVolumes::load(layout, OPEN_WORLD_LEVEL).map_err(CutError::from)?;
    let areas = LevelTerritoryAreas::load(layout, OPEN_WORLD_LEVEL).map_err(CutError::from)?;
    let bounds = level_bounds(&world.level);
    let grid = CellGrid::new(bounds.max_x, bounds.max_y, cell_m).map_err(CutError::from)?;
    let flat = |position: [f32; 3]| [position[0], position[1]];
    let people: Vec<[f32; 2]> = world.npcs.iter().map(|npc| flat(npc.position)).collect();
    let points = LandPoints {
        towns: world
            .capitals
            .iter()
            .filter(|capital| is_settlement_slice(&capital.slice_name))
            .map(|capital| town_at(flat(capital.position), &people, &areas.areas))
            .collect(),
        spawns: world
            .vitals
            .iter()
            .map(|spawn| flat(spawn.position))
            .collect(),
        gatherables: world
            .gatherables
            .iter()
            .map(|point| flat(point.position))
            .collect(),
        places: volumes
            .volumes
            .iter()
            .map(|volume| {
                let centre = volume.centre();
                [centre[0], centre[1]]
            })
            .chain(people)
            .chain(world.encounters.iter().map(|point| flat(point.position)))
            .collect(),
    };
    Ok(Land::new(grid, &points, &|x, y| {
        roads.road_share(x, y) >= ON_ROAD
    }))
}

impl Land {
    /// The land of `points` in the cells of `grid`; `is_road` tells whether a place is on a road.
    #[must_use]
    pub fn new(grid: CellGrid, points: &LandPoints, is_road: &dyn Fn(f32, f32) -> bool) -> Self {
        let count = |points: &[[f32; 2]]| {
            let mut counts = vec![0_u64; grid.cell_count()];
            for [x, y] in points {
                if let Some(cell) = grid.cell_of(*x, *y) {
                    counts[grid.index(cell)] += 1;
                }
            }
            counts
        };
        let towns = points.towns.clone();
        let grounds = grounds_of(&grid, &towns);
        let mut ground_of = vec![None; grid.cell_count()];
        for (index, ground) in grounds.iter().enumerate() {
            for cell in &ground.cells {
                ground_of[*cell] = Some(index);
            }
        }
        let spawns = count(&points.spawns);
        let mut weights = count(&points.gatherables);
        for (weight, spawns) in weights.iter_mut().zip(&spawns) {
            *weight += spawns;
        }
        let of_land: u64 = weights.iter().sum();
        let people: u64 = towns.iter().map(|town| town.people).sum();
        for town in &towns {
            if let Some(cell) = grid.cell_of(town.at[0], town.at[1]) {
                weights[grid.index(cell)] +=
                    of_land * TOWNS_WEIGHT_PERCENT / PERCENT * town.people / people.max(1);
            }
        }
        let (mut roads_east, mut roads_north) =
            (vec![0; grid.cell_count()], vec![0; grid.cell_count()]);
        for (cell, next) in neighbour_pairs(&grid) {
            let roads = roads_across(&grid, cell, next, is_road);
            if next.column > cell.column {
                roads_east[grid.index(cell)] = roads;
            } else {
                roads_north[grid.index(cell)] = roads;
            }
        }
        Self {
            grid,
            towns,
            grounds,
            ground_of,
            spawns,
            places: count(&points.places),
            weights,
            roads_east,
            roads_north,
        }
    }

    /// This land in the cells of `cut`, which another run may have made with another cell size.
    fn on_grid_of(
        self,
        layout: &ContentLayout,
        cut: &MapCut,
    ) -> Result<Self, crate::error::ToolError> {
        if self.grid == *cut.grid() {
            return Ok(self);
        }
        land_of(layout, cut.grid().cell_size_m())
    }

    /// The land in `blocks` blocks.
    ///
    /// # Errors
    ///
    /// Returns [`CutError`] when the level has no room for so many blocks.
    pub fn cut(&self, blocks: usize) -> Result<MapCut, CutError> {
        if blocks == 0 || blocks > usize::from(u16::MAX) {
            return Err(MapCutError::Blocks { found: blocks }.into());
        }
        let mut cutting = Cutting::start(self, blocks)?;
        for _ in 0..RECENTRE_ROUNDS {
            cutting.recentre();
        }
        cutting.move_borders();
        Ok(cutting.finish()?)
    }

    /// The price of the border between the neighbour cells at the places `a` and `b`.
    fn border_price(&self, a: usize, b: usize) -> u64 {
        let in_cells = |of: &[u64]| of[a] + of[b];
        LENGTH_PRICE
            + ROAD_PRICE * self.roads_between(a, b)
            + PLACE_PRICE * in_cells(&self.places)
            + SPAWN_PRICE * in_cells(&self.spawns)
    }

    /// The roads that cross the side between the neighbour cells at the places `a` and `b`.
    fn roads_between(&self, a: usize, b: usize) -> u64 {
        let (low, high) = (a.min(b), a.max(b));
        if high - low == 1 {
            self.roads_east[low]
        } else {
            self.roads_north[low]
        }
    }

    /// The time a block needs to grow from the cell at place `from` to its neighbour at `to`.
    fn growth_time(&self, from: usize, to: usize) -> u64 {
        GROWTH_TIME / (self.border_price(from, to) / LENGTH_PRICE).max(1)
    }

    /// What `cut` does on this land.
    ///
    /// # Errors
    ///
    /// Returns [`CutError::TownOnBorder`] when a border comes too near a settlement.
    pub fn report(&self, path: PathBuf, cut: &MapCut) -> Result<MapCutReport, CutError> {
        let cell_m = self.grid.cell_size_m();
        let mut borders = Vec::new();
        for (blocks, sides) in cut.borders() {
            let mut cells: Vec<usize> = sides
                .iter()
                .flat_map(|(a, b)| [self.grid.index(*a), self.grid.index(*b)])
                .collect();
            cells.sort_unstable();
            cells.dedup();
            let mut town_edge_m = f32::INFINITY;
            for town in &self.towns {
                let gap_m = sides
                    .iter()
                    .map(|(a, b)| gap_to_side(cell_m, *a, *b, town.at))
                    .fold(f32::INFINITY, f32::min)
                    - town.radius_m;
                if gap_m < TOWN_EDGE_MIN_M {
                    return Err(CutError::TownOnBorder {
                        town: town.at,
                        gap_m,
                    });
                }
                town_edge_m = town_edge_m.min(gap_m);
            }
            borders.push(BorderReport {
                blocks,
                length_m: sides.len() as f32 * cell_m,
                roads: sides
                    .iter()
                    .map(|(a, b)| self.roads_between(self.grid.index(*a), self.grid.index(*b)))
                    .sum(),
                places: cells.iter().map(|cell| self.places[*cell]).sum(),
                spawns: cells.iter().map(|cell| self.spawns[*cell]).sum(),
                town_edge_m,
            });
        }
        let cell_km2 = (cell_m / METRES_IN_KM).powi(2);
        let mut areas_km2 = vec![0.0; cut.blocks().len()];
        for block in cut.cells() {
            areas_km2[usize::from(*block)] += cell_km2;
        }
        Ok(MapCutReport {
            path,
            blocks: cut.blocks().to_vec(),
            areas_km2,
            borders,
            objects: LineObjects::default(),
        })
    }
}

/// Metres in a kilometre.
const METRES_IN_KM: f32 = 1000.0;

/// The settlement whose capital is at `at`: its size is that of the smallest shape of `areas`
/// around it, or without one that of the crowd of its `people`.
fn town_at(at: [f32; 2], people: &[[f32; 2]], areas: &[TerritoryArea]) -> Town {
    let farthest = |points: &mut dyn Iterator<Item = [f32; 2]>| {
        points.map(|point| distance(point, at)).fold(0.0, f32::max)
    };
    let own: Vec<[f32; 2]> = people
        .iter()
        .copied()
        .filter(|person| distance(*person, at) <= TOWN_PEOPLE_M)
        .collect();
    let shape = areas
        .iter()
        .filter(|area| area.holds(at[0], at[1]))
        .map(|area| farthest(&mut area.corners.iter().copied()))
        .filter(|radius| *radius <= LARGEST_TOWN_M)
        .min_by(f32::total_cmp);
    Town {
        at,
        radius_m: shape.unwrap_or_else(|| farthest(&mut own.iter().copied())),
        people: own.len() as u64,
    }
}

/// The ground around `towns` in the cells of `grid`, the busiest first: each connected piece of
/// the cells near a settlement.
fn grounds_of(grid: &CellGrid, towns: &[Town]) -> Vec<TownGround> {
    /// The mark of a cell near a settlement.
    const NEAR: u16 = 1;
    let near =
        |cell: usize, town: &Town| gap_to(grid, cell, town.at) < town.radius_m + TOWN_CLEAR_M;
    let marks: Vec<u16> = (0..grid.cell_count())
        .map(|cell| {
            if towns.iter().any(|town| near(cell, town)) {
                NEAR
            } else {
                0
            }
        })
        .collect();
    let mut grounds: Vec<TownGround> = pieces_of(grid, &marks)
        .into_iter()
        .filter(|piece| piece.block == NEAR)
        .filter_map(|piece| {
            let on_it = || {
                towns.iter().filter(|town| {
                    piece
                        .cells
                        .iter()
                        .any(|cell| gap_to(grid, *cell, town.at) <= 0.0)
                })
            };
            let busiest = on_it().max_by_key(|town| town.people)?;
            Some(TownGround {
                town: *busiest,
                people: on_it().map(|town| town.people).sum(),
                cells: piece.cells,
            })
        })
        .collect();
    // The pieces are in the order of their first cell, so grounds with as many people keep it.
    grounds.sort_by_key(|ground| Reverse(ground.people));
    grounds
}

/// The cut while it is made.
struct Cutting<'a> {
    land: &'a Land,
    /// The block of each cell.
    cells: Vec<u16>,
    /// The busy blocks have the lowest numbers: each is that of the ground with its number.
    busy: usize,
    /// The cell each big block grows from.
    seeds: Vec<usize>,
    /// The weight of each block.
    weights: Vec<u64>,
}

impl<'a> Cutting<'a> {
    /// The first growth of `blocks` blocks on `land`.
    fn start(land: &'a Land, blocks: usize) -> Result<Self, CutError> {
        let busy_blocks = if blocks < FEWEST_BLOCKS_WITH_BUSY {
            0
        } else {
            (blocks / 2).min(land.grounds.len())
        };
        let mut cutting = Self {
            land,
            cells: Vec::new(),
            busy: busy_blocks,
            seeds: Vec::new(),
            weights: Vec::new(),
        };
        while cutting.seeds.len() < blocks - busy_blocks {
            let seed = cutting.next_seed().ok_or(CutError::TooManyBlocks(blocks))?;
            cutting.seeds.push(seed);
        }
        cutting.grow();
        Ok(cutting)
    }

    /// The cell with something in it that is farthest from every settlement with its own block
    /// and from every start place; the heaviest cell when there is none of them yet. It is never
    /// on the ground of a settlement: the first block there takes all of it.
    fn next_seed(&self) -> Option<usize> {
        let grid = &self.land.grid;
        let taken: Vec<[f32; 2]> = self
            .busy_grounds()
            .iter()
            .map(|ground| ground.town.at)
            .chain(self.seeds.iter().map(|seed| middle_of(grid, *seed)))
            .collect();
        let free = (0..grid.cell_count()).filter(|cell| {
            self.land.weights[*cell] > 0
                && self.land.ground_of[*cell].is_none()
                && !self.seeds.contains(cell)
        });
        if taken.is_empty() {
            return free.max_by_key(|cell| (self.land.weights[*cell], Reverse(*cell)));
        }
        let gap = |cell: usize| {
            let middle = middle_of(grid, cell);
            taken
                .iter()
                .map(|place| distance(middle, *place))
                .fold(f32::INFINITY, f32::min)
        };
        free.max_by(|a, b| gap(*a).total_cmp(&gap(*b)).then(b.cmp(a)))
    }

    /// The ground of the settlement of each busy block.
    fn busy_grounds(&self) -> &'a [TownGround] {
        &self.land.grounds[..self.busy]
    }

    /// The number of the first big block.
    fn first_big(&self) -> u16 {
        // `Land::cut` checked that the number of blocks fits u16.
        self.busy as u16
    }

    /// Lets the blocks take the land: the busy ones the ground of their settlement, the big ones
    /// the rest, each cell by the block that reaches it first. The ground of a settlement goes
    /// to a block as a whole.
    fn grow(&mut self) {
        let grid = &self.land.grid;
        let mut owners: Vec<Option<u16>> = vec![None; grid.cell_count()];
        for (block, ground) in (0_u16..).zip(self.busy_grounds()) {
            for cell in &ground.cells {
                owners[*cell] = Some(block);
            }
        }
        let mut fronts: BinaryHeap<Reverse<(u64, usize, u16)>> = (self.first_big()..)
            .zip(&self.seeds)
            .map(|(block, seed)| Reverse((0, *seed, block)))
            .collect();
        while let Some(Reverse((time, cell, block))) = fronts.pop() {
            if owners[cell].is_some() {
                continue;
            }
            let alone = [cell];
            let taken = match self.land.ground_of[cell] {
                Some(ground) => self.land.grounds[ground].cells.as_slice(),
                None => &alone,
            };
            for cell in taken {
                owners[*cell] = Some(block);
            }
            for cell in taken {
                for next in neighbours(grid, *cell).filter(|next| owners[*next].is_none()) {
                    fronts.push(Reverse((
                        time + self.land.growth_time(*cell, next),
                        next,
                        block,
                    )));
                }
            }
        }
        // A cell that no front reached lies inside the busy blocks: it joins the one around it.
        self.cells = owners
            .into_iter()
            .map(|owner| owner.unwrap_or_default())
            .collect();
        self.join_loose_pieces();
        self.weigh();
    }

    /// Gives every piece of a block but its heaviest to the block it touches most.
    fn join_loose_pieces(&mut self) {
        let grid = &self.land.grid;
        loop {
            let pieces = pieces_of(grid, &self.cells);
            let loose = pieces.iter().find(|piece| {
                pieces.iter().any(|other| {
                    other.block == piece.block
                        && other.cells != piece.cells
                        && (other.cells.len(), Reverse(other.cells[0]))
                            > (piece.cells.len(), Reverse(piece.cells[0]))
                })
            });
            let Some(piece) = loose else {
                return;
            };
            let mut touched = BTreeMap::new();
            for cell in &piece.cells {
                for next in neighbours(grid, *cell).filter(|next| self.cells[*next] != piece.block)
                {
                    *touched.entry(self.cells[next]).or_insert(0) += 1;
                }
            }
            let Some((block, _)) = touched.into_iter().max_by_key(|(_, sides)| *sides) else {
                return;
            };
            for cell in &piece.cells {
                self.cells[*cell] = block;
            }
        }
    }

    /// Adds up the weight of each block.
    fn weigh(&mut self) {
        self.weights = vec![0; self.busy + self.seeds.len()];
        for (block, weight) in self.cells.iter().zip(&self.land.weights) {
            self.weights[usize::from(*block)] += weight;
        }
    }

    /// Moves the start place of each big block to the weighted middle of its land and lets the
    /// blocks grow again.
    fn recentre(&mut self) {
        let grid = &self.land.grid;
        let first = self.first_big();
        for (index, seed) in self.seeds.iter_mut().enumerate() {
            let block = usize::from(first) + index;
            let cells =
                || (0..self.cells.len()).filter(|cell| usize::from(self.cells[*cell]) == block);
            let (mut sum, mut east, mut north) = (0.0_f64, 0.0_f64, 0.0_f64);
            for cell in cells() {
                let weight = self.land.weights[cell] as f64;
                let [x, y] = middle_of(grid, cell);
                sum += weight;
                east += weight * f64::from(x);
                north += weight * f64::from(y);
            }
            if sum <= 0.0 {
                continue;
            }
            let middle = [(east / sum) as f32, (north / sum) as f32];
            let gap = |cell: &usize| distance(middle_of(grid, *cell), middle);
            if let Some(nearest) = cells().min_by(|a, b| gap(a).total_cmp(&gap(b))) {
                *seed = nearest;
            }
        }
        self.grow();
    }

    /// Lets the cells at the borders change sides while that makes the cut better.
    fn move_borders(&mut self) {
        let big = self.first_big();
        let of_big: u64 = self.weights[usize::from(big)..].iter().sum();
        let target = of_big as f64 / self.seeds.len().max(1) as f64;
        for _ in 0..MAX_SWEEPS {
            let mut moved = false;
            for cell in 0..self.cells.len() {
                if let Some(block) = self.better_block(cell, target) {
                    let weight = self.land.weights[cell];
                    self.weights[usize::from(self.cells[cell])] -= weight;
                    self.weights[usize::from(block)] += weight;
                    self.cells[cell] = block;
                    moved = true;
                }
            }
            if !moved {
                return;
            }
        }
    }

    /// The neighbour block that the cell at place `cell` should be in, when that is better.
    fn better_block(&self, cell: usize, target: f64) -> Option<u16> {
        let grid = &self.land.grid;
        let from = self.cells[cell];
        if neighbours(grid, cell).all(|next| self.cells[next] == from)
            || self.land.ground_of[cell].is_some()
            || !self.stays_whole_without(cell)
        {
            return None;
        }
        let weight = self.land.weights[cell];
        let borders = |block: u16| -> f64 {
            neighbours(grid, cell)
                .filter(|next| self.cells[*next] != block)
                .map(|next| self.land.border_price(cell, next) as f64)
                .sum()
        };
        let out_of_balance = |block: u16, weight: u64| {
            if block < self.first_big() || target <= 0.0 {
                0.0
            } else {
                BALANCE_PRICE * (weight as f64 / target - 1.0).powi(2)
            }
        };
        let now = |block: u16| self.weights[usize::from(block)];
        let mut best = None;
        let mut best_gain = 0.0;
        for next in neighbours(grid, cell) {
            let to = self.cells[next];
            if to == from || !self.in_reach(to, cell) {
                continue;
            }
            let before =
                borders(from) + out_of_balance(from, now(from)) + out_of_balance(to, now(to));
            let after = borders(to)
                + out_of_balance(from, now(from) - weight)
                + out_of_balance(to, now(to) + weight);
            if before - after > best_gain {
                best_gain = before - after;
                best = Some(to);
            }
        }
        best
    }

    /// Whether `block` may have the cell at place `cell`: a busy block stays small.
    fn in_reach(&self, block: u16, cell: usize) -> bool {
        self.busy_grounds()
            .get(usize::from(block))
            .is_none_or(|ground| {
                distance(middle_of(&self.land.grid, cell), ground.town.at) <= BUSY_REACH_M
            })
    }

    /// Whether the block of the cell at place `cell` is still one piece without it, as far as the
    /// eight cells around it tell.
    fn stays_whole_without(&self, cell: usize) -> bool {
        /// The cells around a cell, in a ring: even places share a side with it.
        const RING: [(i64, i64); 8] = [
            (1, 0),
            (1, 1),
            (0, 1),
            (-1, 1),
            (-1, 0),
            (-1, -1),
            (0, -1),
            (1, -1),
        ];
        let grid = &self.land.grid;
        let block = self.cells[cell];
        let (columns, rows) = (i64::from(grid.columns()), i64::from(grid.rows()));
        let (column, row) = (cell as i64 % columns, cell as i64 / columns);
        let same = RING.map(|(east, north)| {
            let (column, row) = (column + east, row + north);
            (0..columns).contains(&column)
                && (0..rows).contains(&row)
                && self.cells[(row * columns + column) as usize] == block
        });
        if same.iter().all(|same| *same) {
            return false;
        }
        // Runs of the block's cells in the ring that touch a side of the cell.
        let starts = (0..RING.len()).filter(|place| {
            let before = (place + RING.len() - 1) % RING.len();
            same[*place] && !same[before]
        });
        let touching = starts
            .filter(|start| {
                (0..RING.len())
                    .map(|step| (start + step) % RING.len())
                    .take_while(|place| same[*place])
                    .any(|place| place % 2 == 0)
            })
            .count();
        touching == 1
    }

    /// The cut.
    fn finish(self) -> Result<MapCut, MapCutError> {
        let blocks = (0..self.weights.len())
            .map(|block| MapBlock {
                weight: self.weights[block],
                busy: block < self.busy,
                settlement: self.busy_grounds().get(block).map(|ground| ground.town.at),
            })
            .collect();
        MapCut::new(self.land.grid, self.cells, blocks)
    }
}

/// The roads that cross the side between the neighbour cells `cell` and `next`.
fn roads_across(
    grid: &CellGrid,
    cell: CellId,
    next: CellId,
    is_road: &dyn Fn(f32, f32) -> bool,
) -> u64 {
    let cell_m = grid.cell_size_m();
    let start = [next.column as f32 * cell_m, next.row as f32 * cell_m];
    let along_north = next.column > cell.column;
    let mut roads = 0;
    let mut on_road = false;
    let steps = (cell_m / ROAD_STEP_M) as u32;
    for step in 0..=steps {
        let along = step as f32 * ROAD_STEP_M;
        let (x, y) = if along_north {
            (start[0], start[1] + along)
        } else {
            (start[0] + along, start[1])
        };
        let road = is_road(x, y);
        roads += u64::from(road && !on_road);
        on_road = road;
    }
    roads
}

/// Metres from `at` to the nearest point of the side between the neighbour cells `a` and `b`.
fn gap_to_side(cell_m: f32, a: CellId, b: CellId, at: [f32; 2]) -> f32 {
    // Along the line where the cells differ the side is one place, along the other a cell long.
    let gap = |line_a: u32, line_b: u32, value: f32| {
        let start = line_a.max(line_b) as f32 * cell_m;
        let end = if line_a == line_b {
            start + cell_m
        } else {
            start
        };
        (start - value).max(value - end).max(0.0)
    };
    gap(a.column, b.column, at[0]).hypot(gap(a.row, b.row, at[1]))
}

/// The middle of the cell at place `index`.
fn middle_of(grid: &CellGrid, index: usize) -> [f32; 2] {
    let columns = grid.columns() as usize;
    let middle = |line: usize| (line as f32 + 0.5) * grid.cell_size_m();
    [middle(index % columns), middle(index / columns)]
}

/// Metres from `at` to the nearest point of the cell at place `index`.
fn gap_to(grid: &CellGrid, index: usize, at: [f32; 2]) -> f32 {
    let half = grid.cell_size_m() / 2.0;
    let [x, y] = middle_of(grid, index);
    let gap = |middle: f32, value: f32| ((value - middle).abs() - half).max(0.0);
    gap(x, at[0]).hypot(gap(y, at[1]))
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVEL_M: f32 = 8192.0;
    /// A road along this line, from west to east.
    const ROAD_Y: f32 = 4000.0;
    const ROAD_HALF_M: f32 = 4.0;
    const TOWN_RADIUS_M: f32 = 150.0;
    /// The settlements, the busiest first.
    const TOWNS: [[f32; 2]; 3] = [[2000.0, 4000.0], [6000.0, 4000.0], [4000.0, 6500.0]];

    /// A level with three towns, a road and spawns everywhere.
    fn land() -> Land {
        let grid = CellGrid::new(LEVEL_M, LEVEL_M, CELL_M).expect("grid");
        let spawns = (0..grid.cell_count())
            .map(|cell| middle_of(&grid, cell))
            .collect();
        let points = LandPoints {
            towns: (1..)
                .zip(TOWNS.into_iter().rev())
                .map(|(people, at)| Town {
                    at,
                    radius_m: TOWN_RADIUS_M,
                    people,
                })
                .collect(),
            spawns,
            places: vec![[4000.0, 1000.0], [7000.0, 7000.0]],
            gatherables: Vec::new(),
        };
        Land::new(grid, &points, &|_, y| (y - ROAD_Y).abs() <= ROAD_HALF_M)
    }

    #[test]
    fn any_number_of_blocks_gives_a_cut_with_the_towns_off_the_borders() {
        let land = land();
        for blocks in [1, 2, 3, 4, 6, 9] {
            let cut = land.cut(blocks).expect("a cut");
            assert_eq!(cut.blocks().len(), blocks);
            // The report refuses a cut with a town on a border.
            let report = land.report(PathBuf::new(), &cut).expect("a good cut");
            assert_eq!(report.borders.is_empty(), blocks == 1, "{blocks} blocks");
            let nearest = report.nearest_town_edge_m();
            assert!(nearest >= TOWN_EDGE_MIN_M, "{blocks} blocks: {nearest}");
            // The same data gives the same cut.
            assert_eq!(land.cut(blocks).expect("a cut"), cut);
        }
        assert!(land.cut(0).is_err());
    }

    #[test]
    fn the_busiest_towns_get_small_blocks_and_the_rest_is_shared_evenly() {
        const BLOCKS: usize = 6;
        /// The heaviest big block has at most this part more than the lightest.
        const EVEN: f64 = 1.5;
        let land = land();
        let cut = land.cut(BLOCKS).expect("a cut");
        let busy: Vec<_> = cut
            .blocks()
            .iter()
            .filter_map(|block| block.settlement.filter(|_| block.busy))
            .collect();
        assert_eq!(busy, TOWNS);
        let report = land.report(PathBuf::new(), &cut).expect("a good cut");
        let (small, big) = report.areas_km2.split_at(TOWNS.len());
        let most = small.iter().copied().fold(0.0, f32::max);
        assert!(big.iter().all(|area| *area > most), "{small:?} {big:?}");
        let weights = cut.blocks()[TOWNS.len()..].iter().map(|block| block.weight);
        let (light, heavy) = (weights.clone().min(), weights.max());
        let share = heavy.expect("a block") as f64 / light.expect("a block") as f64;
        assert!(share <= EVEN, "{share}");
    }

    #[test]
    fn a_cut_through_a_town_is_refused() {
        let land = land();
        let grid = land.grid;
        let cells = (0..grid.cell_count())
            .map(|cell| u16::from(middle_of(&grid, cell)[0] > TOWNS[0][0]))
            .collect();
        let cut = MapCut::new(grid, cells, vec![MapBlock::default(); 2]).expect("two halves");
        assert!(matches!(
            land.report(PathBuf::new(), &cut),
            Err(CutError::TownOnBorder { town, gap_m }) if town == TOWNS[0] && gap_m < 0.0
        ));
    }

    /// The size of a settlement is that of the smallest shape around it, not of its zone; with
    /// no shape its people tell it.
    #[test]
    fn a_town_is_as_large_as_its_shape() {
        const AT: [f32; 2] = [1000.0, 1000.0];
        const PERSON_M: f32 = 60.0;
        let square = |half: f32| TerritoryArea {
            territory: 1,
            name: String::new(),
            corners: [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .map(|(x, y)| [AT[0] + x * half, AT[1] + y * half])
                .to_vec(),
            centre: [AT[0], AT[1], 0.0],
        };
        let people = [
            [AT[0] + PERSON_M, AT[1]],
            [AT[0] + TOWN_PEOPLE_M * 2.0, AT[1]],
        ];
        let zone = square(LARGEST_TOWN_M * 2.0);
        let shape = square(TOWN_RADIUS_M);
        let town = town_at(AT, &people, &[zone.clone(), shape]);
        assert_eq!(town.people, 1);
        assert!((town.radius_m - TOWN_RADIUS_M.hypot(TOWN_RADIUS_M)).abs() < 1.0);
        assert!((town_at(AT, &people, &[zone]).radius_m - PERSON_M).abs() < 1.0);
    }
}
