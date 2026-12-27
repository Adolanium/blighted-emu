// SPDX-License-Identifier: MIT OR Apache-2.0
//! The way map of a level for the light client bot: where a player can stand and step, on a grid,
//! as a player sees it from the ground, the walls, the water and the roads of the client's own
//! level data. Deep water has a floor too: where the feet of a swimmer are.
//! `content-tool way-map` writes it.
//!
//! Each cell holds its floors, lowest first, each with the directions in which a player walks
//! from it to the next cell. A step leads to the floor of the next cell that is nearest in
//! height ([`WayMap::next`]). A climb leads up an edge that a player gets over with the jump and
//! the forward key ([`WayMap::climb`]).
//!
//! A door that a player passes by its use ([`WayDoor`]) joins two places that no step joins, and
//! so does a jump pad ([`WayPad`]). A narrow opening that lies between the middles of the cells
//! joins two floors as well ([`WayGap`]).
//!
//! The file is [`WAY_MAP_MAGIC`], [`WAY_MAP_VERSION`], then a zlib stream: the number of doors,
//! and per door its id, its name ([`DoorName`]), its place and the places on its two sides; the
//! number of jump pads, and per pad its place, the number of its landings and each of them; then
//! the cell size, the number of chunks, and per chunk its column and row, the number of floors of
//! each cell, row by row from the south, and the floors (height in decimetres, step bits, climb
//! bits, [`GroundKind`]); then the number of floors with gaps, and per floor its cell, its index,
//! the number of its gaps, and per gap the cell and the index of the floor it leads to, the
//! number of its corners and each of them. All numbers are little-endian.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use thiserror::Error;

/// The first 4 bytes of a way map file.
pub const WAY_MAP_MAGIC: [u8; 4] = *b"NWWY";
/// The version of the file format.
pub const WAY_MAP_VERSION: u16 = 7;
/// Cells on a side of a chunk.
pub const CHUNK_SIDE: usize = 32;
/// Cells of a chunk.
const CHUNK_CELLS: usize = CHUNK_SIDE * CHUNK_SIDE;
/// The most floors a cell holds.
pub const MAX_FLOORS: usize = 8;
/// The height units in one metre.
const HEIGHT_UNITS_PER_M: f32 = 10.0;
/// The eight steps to the next cells, column and row; a floor's step bit `n` is step `n`.
pub const STEPS: [[i32; 2]; 8] = [
    [1, 0],
    [1, 1],
    [0, 1],
    [-1, 1],
    [-1, 0],
    [-1, -1],
    [0, -1],
    [1, -1],
];
/// The highest edge that a player walks up with no key, m (the client's player script: the
/// condition `FUN_142407b90` starts the automatic step-up for an edge of 0.4 to 0.65 m).
pub const AUTO_STEP_UP_M: f32 = 0.65;
/// The highest edge that a player climbs, m (the client's `slices/player.dynamicslice`,
/// `m_mantlingMaxDetectionHeight`).
pub const MAX_CLIMB_M: f32 = 3.0;
/// Half a cell.
const HALF: f32 = 0.5;

/// Why a way map does not read.
#[derive(Debug, Error)]
pub enum WayMapError {
    /// The bytes end early or the compressed part is not valid.
    #[error("the way map does not read: {0}")]
    Io(#[from] io::Error),
    /// The file is no way map of this version.
    #[error("no way map of version {WAY_MAP_VERSION}")]
    NotAWayMap,
    /// No ground has the kind of this byte.
    #[error("no ground kind {0}")]
    GroundKind(u8),
    /// No door has the name of this byte.
    #[error("no door name {0}")]
    DoorName(u8),
    /// A chunk comes twice.
    #[error("the chunk {0:?} comes twice")]
    ChunkTwice([u16; 2]),
}

/// A cell: its column (east) and row (north).
pub type Cell = [i32; 2];

/// What a floor is of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum GroundKind {
    /// Ground or a solid with no road.
    #[default]
    Land = 0,
    /// A road.
    Road = 1,
    /// Water in which a player swims.
    Water = 2,
}

impl GroundKind {
    /// Every kind.
    const ALL: [Self; 3] = [Self::Land, Self::Road, Self::Water];

    /// The kind of the byte `code` of the file.
    fn of(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| *kind as u8 == code)
    }
}

/// One floor of a cell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Floor {
    /// The height, [`HEIGHT_UNITS_PER_M`] to a metre.
    height: i16,
    /// The steps a player can walk from here, bit `n` for [`STEPS`] `n`.
    pub steps: u8,
    /// The climbs up an edge from here, bit `n` toward [`STEPS`] `n`.
    pub climbs: u8,
    /// What it is of.
    pub kind: GroundKind,
}

impl Floor {
    /// This floor with the steps `steps`.
    #[must_use]
    pub const fn with_steps(self, steps: u8) -> Self {
        Self { steps, ..self }
    }

    /// This floor with the climbs `climbs`.
    #[must_use]
    pub const fn with_climbs(self, climbs: u8) -> Self {
        Self { climbs, ..self }
    }

    /// A floor at `height_m` with no steps yet.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a level lies within the i16 range of decimetres; the cast saturates"
    )]
    pub fn at(height_m: f32, kind: GroundKind) -> Self {
        Self {
            height: (height_m * HEIGHT_UNITS_PER_M).round() as i16,
            steps: 0,
            climbs: 0,
            kind,
        }
    }

    /// The height, m.
    pub fn height_m(self) -> f32 {
        f32::from(self.height) / HEIGHT_UNITS_PER_M
    }
}

/// A floor of the map: its cell and its place among the cell's floors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FloorRef {
    /// The cell.
    pub cell: Cell,
    /// The index among the floors of the cell.
    pub floor: u8,
}

/// The floors of [`CHUNK_SIDE`] times [`CHUNK_SIDE`] cells.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Chunk {
    /// Where the floors of each cell start, and the end of the last.
    starts: Vec<u16>,
    floors: Vec<Floor>,
}

impl Chunk {
    fn range(&self, cell: usize) -> std::ops::Range<usize> {
        usize::from(self.starts[cell])..usize::from(self.starts[cell + 1])
    }
}

/// The name that the use of a door carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DoorName {
    /// None: the swapped, the ancient tower and the quest doors.
    None = 0,
    /// The simple doors.
    Enter = 1,
    /// The door of the Siren's arena.
    Siren = 2,
}

impl DoorName {
    /// Every name.
    const ALL: [Self; 3] = [Self::None, Self::Enter, Self::Siren];

    /// The name of the byte `code` of the file.
    fn of(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|name| *name as u8 == code)
    }

    /// The text (Observed: 73, 14 and 1 retail uses).
    pub const fn text(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Enter => "@Door_Enter_DisplayName",
            Self::Siren => "Enter Siren's Arena",
        }
    }
}

/// A door that puts the player who uses it on its other side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WayDoor {
    /// Its level id: the first 8 bytes of its card id, little-endian.
    pub id: u64,
    /// The name its use carries.
    pub name: DoorName,
    /// Where it stands, east, north and height, m.
    pub place: [f32; 3],
    /// Where a player stands after its use, on each side, east and north, m.
    pub sides: [[f32; 2]; 2],
}

/// A jump pad: it throws a player who runs over it with the jump key pressed.
#[derive(Debug, Clone, PartialEq)]
pub struct WayPad {
    /// Where a player leaves the ground, east, north and height, m.
    pub place: [f32; 3],
    /// Where a player lands who keeps the forward key held, one place per direction, east, north
    /// and height, m.
    pub landings: Vec<[f32; 3]>,
}

/// A narrow opening that a player walks through, though no straight step leads through it.
#[derive(Debug, Clone, PartialEq)]
pub struct WayGap {
    /// The floor it leads to.
    pub to: FloorRef,
    /// The corners of the walk to that floor, east and north, m.
    pub through: Vec<[f32; 2]>,
}

/// The way map of a level.
#[derive(Debug, Clone, PartialEq)]
pub struct WayMap {
    /// The side of a cell, m.
    cell_m: f32,
    chunks: BTreeMap<[u16; 2], Chunk>,
    doors: Vec<WayDoor>,
    pads: Vec<WayPad>,
    /// By the floor they start at.
    gaps: BTreeMap<FloorRef, Vec<WayGap>>,
}

/// The chunk of `cell` and the cell's index in it; `None` for a cell outside every map.
fn chunk_of(cell: Cell) -> Option<([u16; 2], usize)> {
    let [column, row] = [
        usize::try_from(cell[0]).ok()?,
        usize::try_from(cell[1]).ok()?,
    ];
    let key = [
        u16::try_from(column / CHUNK_SIDE).ok()?,
        u16::try_from(row / CHUNK_SIDE).ok()?,
    ];
    Some((key, (row % CHUNK_SIDE) * CHUNK_SIDE + column % CHUNK_SIDE))
}

/// The cells of the chunk `key`, in the order of the file.
pub fn cells_of(key: [u16; 2]) -> impl Iterator<Item = Cell> {
    let side = CHUNK_SIDE as i32;
    let first = key.map(|part| i32::from(part) * side);
    (0..side).flat_map(move |row| (0..side).map(move |column| [first[0] + column, first[1] + row]))
}

impl WayMap {
    /// An empty map with cells of `cell_m`.
    pub const fn new(cell_m: f32) -> Self {
        Self {
            cell_m,
            chunks: BTreeMap::new(),
            doors: Vec::new(),
            pads: Vec::new(),
            gaps: BTreeMap::new(),
        }
    }

    /// The same map with the doors `doors`.
    #[must_use]
    pub fn with_doors(self, doors: Vec<WayDoor>) -> Self {
        Self { doors, ..self }
    }

    /// The doors.
    pub fn doors(&self) -> &[WayDoor] {
        &self.doors
    }

    /// The same map with the jump pads `pads`.
    #[must_use]
    pub fn with_pads(self, pads: Vec<WayPad>) -> Self {
        Self { pads, ..self }
    }

    /// The jump pads.
    pub fn pads(&self) -> &[WayPad] {
        &self.pads
    }

    /// The same map with the gaps `gaps`, by the floor they start at.
    #[must_use]
    pub fn with_gaps(self, gaps: BTreeMap<FloorRef, Vec<WayGap>>) -> Self {
        Self { gaps, ..self }
    }

    /// The gaps, by the floor they start at.
    pub const fn gaps(&self) -> &BTreeMap<FloorRef, Vec<WayGap>> {
        &self.gaps
    }

    /// Sets the floors of the chunk `key`: those of each cell of [`cells_of`], lowest first, at
    /// most [`MAX_FLOORS`] each. A chunk with no floor is left out.
    pub fn put_chunk(&mut self, key: [u16; 2], cells: &[Vec<Floor>]) {
        let mut starts = Vec::with_capacity(CHUNK_CELLS + 1);
        let mut floors = Vec::new();
        starts.push(0);
        for index in 0..CHUNK_CELLS {
            let cell = cells.get(index).map_or(&[][..], Vec::as_slice);
            floors.extend(cell.iter().take(MAX_FLOORS));
            // At most CHUNK_CELLS * MAX_FLOORS floors: 8192.
            starts.push(u16::try_from(floors.len()).unwrap_or(u16::MAX));
        }
        if !floors.is_empty() {
            self.chunks.insert(key, Chunk { starts, floors });
        }
    }

    /// The side of a cell, m.
    pub const fn cell_m(&self) -> f32 {
        self.cell_m
    }

    /// The chunks with a floor.
    pub fn chunks(&self) -> impl Iterator<Item = [u16; 2]> + '_ {
        self.chunks.keys().copied()
    }

    /// The number of floors.
    pub fn floor_count(&self) -> usize {
        self.chunks.values().map(|chunk| chunk.floors.len()).sum()
    }

    /// The cell of the place `at` (east and north, m).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a cell of a level of some kilometres"
    )]
    pub fn cell_at(&self, at: [f32; 2]) -> Cell {
        at.map(|part| (part / self.cell_m).floor() as i32)
    }

    /// The middle of `cell`, east and north, m.
    #[allow(
        clippy::cast_precision_loss,
        reason = "a cell of a level of some kilometres"
    )]
    pub fn middle(&self, cell: Cell) -> [f32; 2] {
        cell.map(|part| (part as f32 + HALF) * self.cell_m)
    }

    /// The floors of `cell`, lowest first.
    pub fn floors(&self, cell: Cell) -> &[Floor] {
        chunk_of(cell)
            .and_then(|(key, index)| {
                let chunk = self.chunks.get(&key)?;
                chunk.floors.get(chunk.range(index))
            })
            .unwrap_or_default()
    }

    /// The floor `at` names.
    pub fn floor(&self, at: FloorRef) -> Option<Floor> {
        self.floors(at.cell).get(usize::from(at.floor)).copied()
    }

    /// The floor of `cell` nearest in height to `height_m`.
    pub fn nearest_floor(&self, cell: Cell, height_m: f32) -> Option<FloorRef> {
        let (index, _) = self
            .floors(cell)
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (a.height_m() - height_m)
                    .abs()
                    .total_cmp(&(b.height_m() - height_m).abs())
            })?;
        Some(FloorRef {
            cell,
            floor: u8::try_from(index).ok()?,
        })
    }

    /// Where step `step` of [`STEPS`] from `at` leads, when a player can walk it.
    pub fn next(&self, at: FloorRef, step: usize) -> Option<FloorRef> {
        let floor = self.floor(at)?;
        let way = STEPS.get(step)?;
        (floor.steps & (1 << step) != 0)
            .then(|| [at.cell[0] + way[0], at.cell[1] + way[1]])
            .and_then(|cell| self.nearest_floor(cell, floor.height_m()))
    }

    /// The lowest floor of `cell` that a player at the height `height_m` can only climb to.
    pub fn floor_to_climb(&self, cell: Cell, height_m: f32) -> Option<FloorRef> {
        let edges = height_m + AUTO_STEP_UP_M..=height_m + MAX_CLIMB_M;
        let index = self
            .floors(cell)
            .iter()
            .position(|floor| edges.contains(&floor.height_m()))?;
        Some(FloorRef {
            cell,
            floor: u8::try_from(index).ok()?,
        })
    }

    /// Where the climb toward step `step` of [`STEPS`] from `at` leads, when a player can climb
    /// there.
    pub fn climb(&self, at: FloorRef, step: usize) -> Option<FloorRef> {
        let floor = self.floor(at)?;
        let way = STEPS.get(step)?;
        (floor.climbs & (1 << step) != 0)
            .then(|| [at.cell[0] + way[0], at.cell[1] + way[1]])
            .and_then(|cell| self.floor_to_climb(cell, floor.height_m()))
    }

    /// The bytes of the file.
    ///
    /// # Errors
    ///
    /// Returns [`WayMapError`] when the stream does not compress.
    pub fn to_bytes(&self) -> Result<Vec<u8>, WayMapError> {
        let mut bytes = WAY_MAP_MAGIC.to_vec();
        bytes.extend(WAY_MAP_VERSION.to_le_bytes());
        let mut out = ZlibEncoder::new(bytes, Compression::default());
        write_count(&mut out, self.doors.len())?;
        for door in &self.doors {
            out.write_all(&door.id.to_le_bytes())?;
            out.write_all(&[door.name as u8])?;
            for part in door.place.iter().chain(door.sides.as_flattened()) {
                out.write_all(&part.to_le_bytes())?;
            }
        }
        write_count(&mut out, self.pads.len())?;
        for pad in &self.pads {
            for part in pad.place {
                out.write_all(&part.to_le_bytes())?;
            }
            write_count(&mut out, pad.landings.len())?;
            for part in pad.landings.as_flattened() {
                out.write_all(&part.to_le_bytes())?;
            }
        }
        out.write_all(&self.cell_m.to_le_bytes())?;
        write_count(&mut out, self.chunks.len())?;
        for (key, chunk) in &self.chunks {
            for part in key {
                out.write_all(&part.to_le_bytes())?;
            }
            let counts: Vec<u8> = (0..CHUNK_CELLS)
                .map(|cell| u8::try_from(chunk.range(cell).len()).unwrap_or(u8::MAX))
                .collect();
            out.write_all(&counts)?;
            for floor in &chunk.floors {
                let [low, high] = floor.height.to_le_bytes();
                out.write_all(&[low, high, floor.steps, floor.climbs, floor.kind as u8])?;
            }
        }
        write_count(&mut out, self.gaps.len())?;
        for (from, gaps) in &self.gaps {
            write_floor_ref(&mut out, *from)?;
            write_count(&mut out, gaps.len())?;
            for gap in gaps {
                write_floor_ref(&mut out, gap.to)?;
                write_count(&mut out, gap.through.len())?;
                for part in gap.through.as_flattened() {
                    out.write_all(&part.to_le_bytes())?;
                }
            }
        }
        Ok(out.finish()?)
    }

    /// Reads the bytes of a file.
    ///
    /// # Errors
    ///
    /// Returns [`WayMapError`] when the bytes are no way map of this version or end early.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, WayMapError> {
        let body = bytes
            .strip_prefix(&WAY_MAP_MAGIC)
            .and_then(|rest| rest.strip_prefix(&WAY_MAP_VERSION.to_le_bytes()))
            .ok_or(WayMapError::NotAWayMap)?;
        let mut stream = ZlibDecoder::new(body);
        let mut doors = Vec::new();
        for _ in 0..u32::from_le_bytes(array(&mut stream)?) {
            let id = u64::from_le_bytes(array(&mut stream)?);
            let [name] = array(&mut stream)?;
            let name = DoorName::of(name).ok_or(WayMapError::DoorName(name))?;
            let [x, y, z, east, north, other_east, other_north] = floats(&mut stream)?;
            doors.push(WayDoor {
                id,
                name,
                place: [x, y, z],
                sides: [[east, north], [other_east, other_north]],
            });
        }
        let mut pads = Vec::new();
        for _ in 0..u32::from_le_bytes(array(&mut stream)?) {
            let place = floats(&mut stream)?;
            let landings = (0..u32::from_le_bytes(array(&mut stream)?))
                .map(|_| floats(&mut stream))
                .collect::<io::Result<_>>()?;
            pads.push(WayPad { place, landings });
        }
        let mut map = Self::new(f32::from_le_bytes(array(&mut stream)?))
            .with_doors(doors)
            .with_pads(pads);
        let count = u32::from_le_bytes(array(&mut stream)?);
        for _ in 0..count {
            let key = [
                u16::from_le_bytes(array(&mut stream)?),
                u16::from_le_bytes(array(&mut stream)?),
            ];
            let counts: [u8; CHUNK_CELLS] = array(&mut stream)?;
            let mut starts = Vec::with_capacity(CHUNK_CELLS + 1);
            let mut end: u16 = 0;
            starts.push(end);
            for of_cell in counts {
                end = end.saturating_add(u16::from(of_cell));
                starts.push(end);
            }
            let mut floors = Vec::with_capacity(usize::from(end));
            for _ in 0..end {
                let [low, high, steps, climbs, kind]: [u8; 5] = array(&mut stream)?;
                floors.push(Floor {
                    height: i16::from_le_bytes([low, high]),
                    steps,
                    climbs,
                    kind: GroundKind::of(kind).ok_or(WayMapError::GroundKind(kind))?,
                });
            }
            if map.chunks.insert(key, Chunk { starts, floors }).is_some() {
                return Err(WayMapError::ChunkTwice(key));
            }
        }
        for _ in 0..u32::from_le_bytes(array(&mut stream)?) {
            let from = floor_ref(&mut stream)?;
            let gaps = (0..u32::from_le_bytes(array(&mut stream)?))
                .map(|_| {
                    let to = floor_ref(&mut stream)?;
                    let through = (0..u32::from_le_bytes(array(&mut stream)?))
                        .map(|_| floats(&mut stream))
                        .collect::<io::Result<_>>()?;
                    Ok(WayGap { to, through })
                })
                .collect::<io::Result<_>>()?;
            map.gaps.insert(from, gaps);
        }
        Ok(map)
    }
}

/// Writes the number of the parts that follow.
fn write_count(out: &mut impl Write, count: usize) -> io::Result<()> {
    out.write_all(&u32::try_from(count).unwrap_or(u32::MAX).to_le_bytes())
}

fn write_floor_ref(out: &mut impl Write, at: FloorRef) -> io::Result<()> {
    for part in at.cell {
        out.write_all(&part.to_le_bytes())?;
    }
    out.write_all(&[at.floor])
}

fn floor_ref(stream: &mut impl Read) -> io::Result<FloorRef> {
    let cell = [
        i32::from_le_bytes(array(stream)?),
        i32::from_le_bytes(array(stream)?),
    ];
    let [floor] = array(stream)?;
    Ok(FloorRef { cell, floor })
}

/// The next `N` bytes of `stream`.
fn array<const N: usize>(stream: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The next `N` numbers of `stream`.
fn floats<const N: usize>(stream: &mut impl Read) -> io::Result<[f32; N]> {
    let mut parts = [0.0; N];
    for part in &mut parts {
        *part = f32::from_le_bytes(array(stream)?);
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL_M: f32 = 2.0;
    const EAST: usize = 0;

    /// Two cells side by side: a floor at 10 m that leads east, then a cellar and a ground floor.
    fn map() -> WayMap {
        let mut cells = vec![Vec::new(); CHUNK_CELLS];
        cells[0] = vec![Floor {
            steps: 1 << EAST,
            ..Floor::at(10.0, GroundKind::Road)
        }];
        cells[1] = vec![
            Floor::at(6.0, GroundKind::Water),
            Floor::at(10.4, GroundKind::Land).with_climbs(1 << EAST),
        ];
        cells[2] = vec![
            Floor::at(10.4, GroundKind::Land),
            Floor::at(12.9, GroundKind::Land),
            Floor::at(13.2, GroundKind::Land),
        ];
        let mut map = WayMap::new(CELL_M);
        map.put_chunk([1, 0], &cells);
        map.with_doors(vec![WayDoor {
            id: 7,
            name: DoorName::Enter,
            place: [66.0, 1.0, 10.0],
            sides: [[63.0, 1.0], [69.0, 1.0]],
        }])
        .with_pads(vec![WayPad {
            place: [65.0, 1.0, 10.0],
            landings: vec![[67.0, 1.0, 10.4], [69.0, 1.0, 12.9]],
        }])
        .with_gaps(BTreeMap::from([(
            FloorRef {
                cell: [33, 0],
                floor: 1,
            },
            vec![WayGap {
                to: FloorRef {
                    cell: [34, 0],
                    floor: 0,
                },
                through: vec![[67.5, 1.5], [68.0, 1.5]],
            }],
        )]))
    }

    #[test]
    fn a_map_reads_back_as_it_was_written() {
        let map = map();
        let bytes = map.to_bytes().expect("it writes");
        assert_eq!(WayMap::from_bytes(&bytes).expect("it reads"), map);
        assert!(WayMap::from_bytes(&bytes[1..]).is_err(), "no magic");
        assert!(
            WayMap::from_bytes(&bytes[..bytes.len() / 2]).is_err(),
            "cut"
        );
    }

    #[test]
    fn a_step_leads_to_the_floor_nearest_in_height() {
        let map = map();
        let start = map
            .nearest_floor(map.cell_at([65.0, 1.0]), 10.0)
            .expect("the first cell of the chunk");
        assert_eq!(start.cell, [32, 0]);
        let next = map.next(start, EAST).expect("the step east");
        assert_eq!((next.cell, next.floor), ([33, 0], 1), "not the cellar");
        assert_eq!(map.next(next, EAST), None, "no step from there");
        assert_eq!(map.middle(next.cell), [67.0, 1.0]);
        assert!(map.floors([-1, 0]).is_empty(), "outside");
    }

    #[test]
    fn a_climb_leads_to_the_lowest_edge_over_the_step() {
        let map = map();
        let start = map.nearest_floor([33, 0], 10.4).expect("the ground floor");
        let top = map.climb(start, EAST).expect("the climb east");
        assert_eq!((top.cell, top.floor), ([34, 0], 1));
        assert_eq!(map.climb(top, EAST), None, "no climb from there");
        assert_eq!(map.floor_to_climb([34, 0], 6.0), None, "too high");
    }
}
