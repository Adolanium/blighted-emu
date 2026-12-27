// SPDX-License-Identifier: AGPL-3.0-or-later
//! `way-map`: the way map of a level ([`WayMap`]) for the light client bot. It reads the client's
//! own level data alone ([`LevelLand`]): the terrain, the solids, the water and the roads. No rule
//! of the server is in it, so a fault of the server's ground does not hide in the map. A floor
//! counts where a standing player fits, and a step counts where the player's body meets no wall
//! and no ledge higher than the automatic step-up.
//!
//! The map says where to try to walk and judges nothing. A gate or a barrier that opens is no
//! wall in it, and a door that a player passes by its use joins its two sides ([`WayDoor`]): the
//! bot opens both as a player does. A jump pad joins its place to its landings ([`pads_of`]), and
//! a narrow opening joins two floors that no straight step joins ([`gaps_of`]).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use nw_content::container::write_file;
use nw_content::layout::{
    ContentLayout, LEVEL_DOORS_LEVELS, OPEN_WORLD_LEVEL, ROADS, WATER, WAY_MAP,
};
use nw_content::level_doors::LevelDoors;
use nw_formats::rigid::Vec3;
use nw_formats::way_map::{
    AUTO_STEP_UP_M, CHUNK_SIDE, DoorName, Floor, GroundKind, MAX_FLOORS, STEPS, WayDoor, WayMap,
    cells_of,
};
use nw_world::WorldFile;
use nw_world::capitals::capital_id;
use nw_world::collision::{
    Affine, Geometry, LevelCollision, QueryFilter, SliceState, shape_contains,
};
use nw_world::collision_index::{
    CollisionIndex, FLOOR_SEARCH_ABOVE_M, MAX_WALKABLE_SLOPE_DEG, shape_bounds,
};
use nw_world::door_frames::DoorFrame;
use nw_world::effect_areas::EffectAreas;
use nw_world::roads::RoadMap;
use nw_world::slice_data::DISTRIBUTION_TAG;
use nw_world::water::WaterMap;

use crate::effect_areas::EffectAreasBuildError;
use crate::error::ToolError;
use crate::level_doors::LevelDoorsBuildError;
use crate::way_gaps::gaps_of;
use crate::way_pads::pads_of;

/// The side of a cell of the open world and of every other level, m: a room's door is about 2 m
/// wide, and an instance level is small.
const OPEN_WORLD_CELL_M: f32 = 2.0;
const INSTANCE_CELL_M: f32 = 1.0;
/// Over every floor of a level, m.
const LEVEL_TOP_M: f32 = 2_048.0;
/// Two floors nearer than this are one, m.
const SAME_FLOOR_M: f32 = 0.5;
/// The radius of the player's capsule and the length of its middle line, m
/// (`slices/player.dynamicslice` of the client: the character's capsule shape, `m_radius` 0.41
/// and `m_height` 0.8).
pub(crate) const PLAYER_RADIUS_M: f32 = 0.41;
const PLAYER_CAPSULE_LINE_M: f32 = 0.8;
/// The ways across a crack between two floor pieces, as far as the body reaches.
const ACROSS_CRACK_M: [[f32; 2]; 2] = [[PLAYER_RADIUS_M, 0.0], [0.0, PLAYER_RADIUS_M]];
/// The height of a standing player, m.
pub(crate) const BODY_HEIGHT_M: f32 = PLAYER_CAPSULE_LINE_M + 2.0 * PLAYER_RADIUS_M;
/// The bits of a level entity's id that tell its kind ([`DISTRIBUTION_TAG`]).
const ENTITY_KIND_BITS: u64 = 0b111;
/// The heights over the floor at which a wall stops the body, m: just over the step-up and near
/// the head.
pub(crate) const WALL_HEIGHTS_M: [f32; 2] = [AUTO_STEP_UP_M + 0.1, BODY_HEIGHT_M - 0.1];
/// The most a walk rises or falls per metre: 45 degrees (Inferred: the roads and paths of the
/// open world are flatter).
const MAX_RISE_PER_M: f32 = 1.0;
/// The deepest ledge a walk goes down at once, m (Inferred: a low wall's height).
pub(crate) const MAX_DROP_M: f32 = 1.5;
/// The floor is looked at this often along a step, m.
const SAMPLE_M: f32 = 0.5;
/// How far the feet of a swimmer are under the water's surface, m (Observed: the retail feet at
/// 18.59 m in the tutorial's sea of 20 m and at 38.59 m in a pool of 40 m). A floor deeper than
/// this is out of reach: the player swims over it.
const SWIM_DEPTH_M: f32 = 1.41;
/// The part of a climb that may be slope and not the edge itself, m: a player climbs an edge and
/// no steep hill.
const CLIMB_SLOPE_M: f32 = AUTO_STEP_UP_M;
/// The profile of a climb is looked at this often, m.
const CLIMB_SAMPLE_M: f32 = 0.25;
/// The road share at which a cell is road.
const ROAD_SHARE: f32 = 0.5;
/// The most threads the build uses.
const MAX_WORKERS: usize = 8;

/// What one way map holds.
#[derive(Debug)]
pub struct WayMapReport {
    /// The file written.
    pub path: PathBuf,
    /// Its size, bytes.
    pub bytes: usize,
    /// The side of a cell, m.
    pub cell_m: f32,
    /// The floors.
    pub floors: usize,
    /// The floors with no step to another.
    pub closed: usize,
    /// The floors with a road.
    pub roads: usize,
    /// The floors in which a player swims.
    pub water: usize,
    /// The climbs over an edge.
    pub climbs: usize,
    /// The narrow openings.
    pub gaps: usize,
    /// The doors.
    pub doors: usize,
    /// The jump pads.
    pub pads: usize,
    /// The places a player lands on from the jump pads.
    pub landings: usize,
}

/// The land of a level as the way map asks for it, heights and places in metres.
pub(crate) trait Land {
    /// The highest floor at most [`FLOOR_SEARCH_ABOVE_M`] over the feet `z`.
    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32>;
    /// Whether a surface too steep to stand on is the first solid on the line.
    fn walled(&self, from: Vec3, to: Vec3) -> bool;
    /// Whether a solid is on the line.
    fn solid_between(&self, from: Vec3, to: Vec3) -> bool;
    /// Whether the place is inside a solid.
    fn inside_solid(&self, at: Vec3) -> bool;
    /// The height of the water's surface for a body with its feet at `feet`: none under the floor
    /// of the water.
    fn water_at(&self, feet: Vec3) -> Option<f32>;
    /// The share of road in the ground, 0 to 1.
    fn road_share(&self, x: f32, y: f32) -> f32;
}

/// The land of a level from the client's level data.
pub(crate) struct LevelLand {
    /// The terrain and the sea; a level made of tiles has none.
    world: Option<WorldFile>,
    solids: Arc<CollisionIndex>,
    water: Option<WaterMap>,
    roads: Option<RoadMap>,
}

impl LevelLand {
    /// The land of `level` of `layout`, whose world file is `world`; a level with no water or road
    /// file has none of it but the sea.
    fn load(layout: &ContentLayout, level: &str, world: WorldFile) -> Result<Self, ToolError> {
        let has = |file| layout.level_file(file, level).is_file();
        let water = has(WATER)
            .then(|| WaterMap::load(layout, level))
            .transpose()?;
        let roads = has(ROADS)
            .then(|| RoadMap::load(layout, level))
            .transpose()?;
        let solids = standing_solids(LevelCollision::load(layout, level)?, &world);
        Ok(Self {
            world: Some(world),
            solids: Arc::new(CollisionIndex::new(solids)),
            water,
            roads,
        })
    }

    /// A land of the solids `solids` alone.
    pub(crate) const fn of_solids(solids: Arc<CollisionIndex>) -> Self {
        Self {
            world: None,
            solids,
            water: None,
            roads: None,
        }
    }

    /// The floor over a crack at `x` and `y` that is narrower than the player's body, which stands
    /// on both sides of it (Observed: retail players walk over the 0.2 m wide cracks at the stairs
    /// of the catacomb tiles).
    fn over_crack(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        ACROSS_CRACK_M.iter().find_map(|[east, north]| {
            let sides = |z: f32| {
                let one = self.solids.floor_at(x + east, y + north, z)?;
                Some([one, self.solids.floor_at(x - east, y - north, z)?])
            };
            let [one, other] = sides(z)?;
            // The top of a door frame may be over one side only.
            let under_frame = one.min(other) + SAME_FLOOR_M - FLOOR_SEARCH_ABOVE_M;
            let [one, other] = sides(under_frame.min(z))?;
            ((one - other).abs() <= SAME_FLOOR_M).then_some(one.max(other))
        })
    }
}

/// The solids of `level` that stand in a player's way for good. A solid that stands in one state
/// of its entity only is a gate, a barrier or a wall that opens, and it is left out; the rocks
/// and trees of the distribution rows stay as they are before a harvest. A solid that the whole
/// level is in ([`surrounds`]) is left out too.
fn standing_solids(level: LevelCollision, world: &WorldFile) -> LevelCollision {
    let bodies = level
        .stated_bodies_for(QueryFilter::Player)
        .into_iter()
        .filter(|(_, stated)| {
            stated.as_ref().is_none_or(|stated| {
                stated.stands.entity & ENTITY_KIND_BITS == DISTRIBUTION_TAG
                    && stated.stands.state == SliceState::Healthy
            })
        })
        .map(|(body, _)| body)
        .filter(|body| {
            !surrounds(
                &level.geometries[body.geometry as usize],
                &body.place,
                world,
            )
        })
        .collect();
    LevelCollision {
        level: level.level,
        geometries: level.geometries,
        bodies,
        ..LevelCollision::default()
    }
}

/// Whether a solid wider than a region of `world` holds every placed object of it: the players of
/// the level walk inside it (Observed: `nw_dungeon_greatcleave_01` and `nw_dungeon_cutlasskeys_00`
/// each have two boxes of 4,000 m around all of their 154 and 110 capitals).
fn surrounds(shape: &Geometry, place: &Affine, world: &WorldFile) -> bool {
    let bounds = shape_bounds(shape, place);
    let (low, high) = (bounds.min(), bounds.max());
    let region_m = world.level.region_size as f32;
    !world.capitals.is_empty()
        && (0..2).all(|axis| high[axis] - low[axis] > region_m)
        && world
            .capitals
            .iter()
            .all(|capital| shape_contains(shape, place, capital.position))
}

impl Land for LevelLand {
    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        let terrain = self.world.as_ref().and_then(|world| world.height_at(x, y));
        let under = self.solids.floor_at(x, y, z);
        let solid = terrain
            .is_none()
            .then(|| self.over_crack(x, y, z))
            .flatten()
            .filter(|sides| under.is_none_or(|under| sides - under > SAME_FLOOR_M))
            .or(under);
        match solid {
            // The terrain far over the feet is the roof of a cave, no floor.
            Some(solid) => Some(
                terrain
                    .filter(|terrain| *terrain <= z + FLOOR_SEARCH_ABOVE_M)
                    .map_or(solid, |terrain| solid.max(terrain)),
            ),
            None => terrain,
        }
    }

    fn walled(&self, from: Vec3, to: Vec3) -> bool {
        self.solids
            .raycast(from, to)
            .is_some_and(|hit| hit.normal[2] < MAX_WALKABLE_SLOPE_DEG.to_radians().cos())
    }

    fn solid_between(&self, from: Vec3, to: Vec3) -> bool {
        self.solids.raycast(from, to).is_some()
    }

    fn inside_solid(&self, at: Vec3) -> bool {
        self.solids.contains(at)
    }

    fn water_at(&self, [x, y, z]: Vec3) -> Option<f32> {
        let sea = || self.world.as_ref().map(|world| world.level.ocean_level);
        self.water
            .as_ref()
            .map_or_else(sea, |water| water.surface_at_height(x, y, z))
    }

    fn road_share(&self, x: f32, y: f32) -> f32 {
        self.roads
            .as_ref()
            .map_or(0.0, |roads| roads.road_share(x, y))
    }
}

/// The parts of the slice names of the doors whose use carries a name, and the name
/// (Observed: every retail use of a siren, a gimmick or a `master_simpledoor_teleport` door, and
/// no name on the other doors; Inferred: the one-way doors and the Dunwood gates, which no
/// capture uses).
const NAMED_DOORS: [(&str, DoorName); 4] = [
    ("/rw_siren_bossdoor", DoorName::Siren),
    ("/master_simpledoor_", DoorName::Enter),
    ("/gimmick_door_", DoorName::Enter),
    ("/17dw_msq_gate_", DoorName::Enter),
];

/// The name that the use of a door of slice `slice` carries.
fn name_of(slice: &str) -> DoorName {
    NAMED_DOORS
        .iter()
        .find(|(part, _)| slice.contains(part))
        .map_or(DoorName::None, |(_, name)| *name)
}

/// The doors of `level` that a player passes by their use, each with the places on its two
/// sides where retail puts the player ([`DoorFrame::other_side`]), by id.
fn doors_of(
    layout: &ContentLayout,
    level: &str,
    world: &WorldFile,
) -> Result<Vec<WayDoor>, ToolError> {
    if !LEVEL_DOORS_LEVELS.contains(&level) {
        return Ok(Vec::new());
    }
    let wanted: BTreeMap<u64, DoorName> = LevelDoors::load(layout, level)
        .map_err(LevelDoorsBuildError::File)?
        .doors
        .iter()
        .map(|door| (door.capital, name_of(&door.slice)))
        .collect();
    let mut doors: Vec<WayDoor> = world
        .capitals
        .iter()
        .filter_map(|capital| {
            let id = capital_id(&capital.id)?;
            let name = *wanted.get(&id)?;
            let frame = DoorFrame::of_capital(capital.position, capital.rotation);
            let one = frame.other_side(frame.at());
            let other = frame.other_side(one);
            Some(WayDoor {
                id,
                name,
                place: capital.position,
                sides: [[one.x, one.y], [other.x, other.y]],
            })
        })
        .collect();
    doors.sort_unstable_by_key(|door| door.id);
    Ok(doors)
}

/// Writes the way map of `level` of `layout`.
///
/// # Errors
///
/// Returns [`ToolError`] when the world or collision file of the level is missing or not valid,
/// or the map cannot be written.
pub fn write_way_map(layout: &ContentLayout, level: &str) -> Result<WayMapReport, ToolError> {
    let world = WorldFile::load(layout, level)?;
    let region_m = world.level.region_size as f32;
    let regions: Vec<[f32; 2]> = world
        .regions
        .iter()
        .map(|region| [region.x as f32 * region_m, region.y as f32 * region_m])
        .collect();
    let cell_m = if level == OPEN_WORLD_LEVEL {
        OPEN_WORLD_CELL_M
    } else {
        INSTANCE_CELL_M
    };
    let doors = doors_of(layout, level, &world)?;
    let land = LevelLand::load(layout, level, world)?;
    let map = way_map(&land, &regions, region_m, cell_m).with_doors(doors);
    let gaps = gaps_of(&land, &map);
    let map = map.with_gaps(gaps);
    let areas = EffectAreas::load(layout).map_err(EffectAreasBuildError::from)?;
    let pads = pads_of(areas.of_level(level), &land, &map);
    let map = map.with_pads(pads);
    let path = layout.level_file(WAY_MAP, level);
    let bytes = map.to_bytes()?;
    write_file(&path, &bytes)?;
    Ok(report(path, bytes.len(), &map))
}

/// Counts what `map` holds.
pub(crate) fn report(path: PathBuf, bytes: usize, map: &WayMap) -> WayMapReport {
    let mut report = WayMapReport {
        path,
        bytes,
        cell_m: map.cell_m(),
        floors: 0,
        closed: 0,
        roads: 0,
        water: 0,
        climbs: 0,
        gaps: map.gaps().values().map(Vec::len).sum(),
        doors: map.doors().len(),
        pads: map.pads().len(),
        landings: map.pads().iter().map(|pad| pad.landings.len()).sum(),
    };
    for floor in map
        .chunks()
        .flat_map(cells_of)
        .flat_map(|cell| map.floors(cell))
    {
        report.floors += 1;
        report.closed += usize::from(floor.steps == 0);
        report.climbs += floor.climbs.count_ones() as usize;
        report.roads += usize::from(floor.kind == GroundKind::Road);
        report.water += usize::from(floor.kind == GroundKind::Water);
    }
    report
}

/// The way map of `land` over the squares of `region_m` at the corners `regions`.
pub(crate) fn way_map(
    land: &(impl Land + Sync),
    regions: &[[f32; 2]],
    region_m: f32,
    cell_m: f32,
) -> WayMap {
    let chunk_m = CHUNK_SIDE as f32 * cell_m;
    let mut keys: Vec<[u16; 2]> = regions
        .iter()
        .flat_map(|corner| {
            let [first, last] = [
                corner.map(|part| (part / chunk_m).floor() as u16),
                corner.map(|part| ((part + region_m) / chunk_m).ceil() as u16),
            ];
            (first[0]..last[0]).flat_map(move |x| (first[1]..last[1]).map(move |y| [x, y]))
        })
        .collect();
    keys.sort_unstable();
    keys.dedup();
    let mut floors = WayMap::new(cell_m);
    let found = on_threads(&keys, |key| {
        cells_of(key)
            .map(|cell| floors_at(land, floors.middle(cell)))
            .collect::<Vec<_>>()
    });
    for (key, cells) in found {
        floors.put_chunk(key, &cells);
    }
    let keys: Vec<[u16; 2]> = floors.chunks().collect();
    let stepped = on_threads(&keys, |key| {
        cells_of(key)
            .map(|cell| {
                floors
                    .floors(cell)
                    .iter()
                    .map(|floor| {
                        let floor = floor.with_steps(steps_from(land, &floors, cell, *floor));
                        floor.with_climbs(climbs_from(land, &floors, cell, floor))
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    });
    let mut map = WayMap::new(cell_m);
    for (key, cells) in stepped {
        map.put_chunk(key, &cells);
    }
    map
}

/// `work` on every one of `keys`, on some threads.
pub(crate) fn on_threads<T: Send>(
    keys: &[[u16; 2]],
    work: impl Fn([u16; 2]) -> T + Sync,
) -> Vec<([u16; 2], T)> {
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_WORKERS);
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    while let Some(key) = keys.get(next.fetch_add(1, Ordering::Relaxed)) {
                        done.push((*key, work(*key)));
                    }
                    done
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().expect("a way map thread ends"))
            .collect()
    })
}

/// The floors on which a player stands at `at`, lowest first.
fn floors_at(land: &impl Land, at: [f32; 2]) -> Vec<Floor> {
    let [x, y] = at;
    let kind = if land.road_share(x, y) >= ROAD_SHARE {
        GroundKind::Road
    } else {
        GroundKind::Land
    };
    let mut swim = swim_floor(land, [x, y, LEVEL_TOP_M]);
    let mut swims = false;
    let fits = |height: f32| stands(land, [x, y, height]);
    let mut floors: Vec<Floor> = Vec::new();
    let mut under = LEVEL_TOP_M;
    while floors.len() < MAX_FLOORS
        && let Some(height) = land.floor_at(x, y, under - FLOOR_SEARCH_ABOVE_M)
        && height < under
    {
        if let Some(feet) = swim.take_if(|feet| height < *feet) {
            swims = true;
            if fits(feet) {
                floors.push(Floor::at(feet, GroundKind::Water));
            }
        }
        // Nothing in the water under a swimmer is in reach, but a cave under the water is.
        let sunk = swims && land.water_at([x, y, height]).is_some();
        // The legs of the body are in the floor above, as under the foot of a ramp.
        let covered = under + SAME_FLOOR_M - height < WALL_HEIGHTS_M[0];
        if !sunk && !covered && floors.len() < MAX_FLOORS && fits(height) {
            floors.push(Floor::at(height, kind));
        }
        under = height - SAME_FLOOR_M;
    }
    floors.reverse();
    floors
}

/// Whether a standing player with the feet at `feet` fits.
pub(crate) fn stands(land: &impl Land, [x, y, height]: Vec3) -> bool {
    let over = |above: f32| [x, y, height + above];
    !land.solid_between(over(WALL_HEIGHTS_M[0]), over(BODY_HEIGHT_M))
        && !land.inside_solid(over(BODY_HEIGHT_M / 2.0))
}

/// Where the feet of a swimmer are in the water at or under `feet`, where it is deep enough.
pub(crate) fn swim_floor(land: &impl Land, feet: Vec3) -> Option<f32> {
    let [x, y, _] = feet;
    let swim = land.water_at(feet)? - SWIM_DEPTH_M;
    land.water_at([x, y, swim]).map(|_| swim)
}

/// The step bits of `floor` of `cell` of `map`: the steps a player walks from it.
fn steps_from(land: &impl Land, map: &WayMap, cell: [i32; 2], floor: Floor) -> u8 {
    let from = map.middle(cell);
    STEPS
        .iter()
        .enumerate()
        .filter(|(_, way)| {
            let next = [cell[0] + way[0], cell[1] + way[1]];
            map.nearest_floor(next, floor.height_m())
                .and_then(|there| map.floor(there))
                .is_some_and(|there| {
                    walks(
                        land,
                        (from, floor.height_m()),
                        (map.middle(next), there.height_m()),
                    )
                })
        })
        .fold(0, |bits, (step, _)| bits | 1 << step)
}

/// The climb bits of `floor` of `cell` of `map`: the steps no player walks from it and that lead
/// over an edge.
fn climbs_from(land: &impl Land, map: &WayMap, cell: [i32; 2], floor: Floor) -> u8 {
    let foot = (map.middle(cell), floor.height_m());
    STEPS
        .iter()
        .enumerate()
        .filter(|(step, way)| {
            let next = [cell[0] + way[0], cell[1] + way[1]];
            floor.steps & (1 << step) == 0
                && map
                    .floor_to_climb(next, floor.height_m())
                    .and_then(|top| map.floor(top))
                    .is_some_and(|top| climbs(land, foot, (map.middle(next), top.height_m())))
        })
        .fold(0, |bits, (step, _)| bits | 1 << step)
}

/// Whether a player climbs from the foot `foot` over one edge to the top `top` (each a place,
/// east and north, and a height, m): the way up and over the edge is free, and the rise is an
/// edge and no slope.
fn climbs(land: &impl Land, foot: ([f32; 2], f32), top: ([f32; 2], f32)) -> bool {
    let (([x, y], low), ([top_x, top_y], high)) = (foot, top);
    let (dx, dy) = (top_x - x, top_y - y);
    let over = high + BODY_HEIGHT_M;
    let free = !land.solid_between([x, y, low + WALL_HEIGHTS_M[0]], [x, y, over])
        && WALL_HEIGHTS_M.iter().all(|height| {
            !land.solid_between([x, y, high + height], [top_x, top_y, high + height])
        });
    let samples = (dx.hypot(dy) / CLIMB_SAMPLE_M).ceil().max(1.0) as u32;
    let mut before = low;
    let mut edge: f32 = 0.0;
    for sample in 1..=samples {
        let part = sample as f32 / samples as f32;
        let Some(height) = land.floor_at(x + dx * part, y + dy * part, high) else {
            return false;
        };
        edge = edge.max(height - before);
        before = height;
    }
    free && high - low - edge <= CLIMB_SLOPE_M
}

/// Whether a player walks straight from the floor `from` to the floor `to` (each a place, east
/// and north, and a height, m).
pub(crate) fn walks(land: &impl Land, from: ([f32; 2], f32), to: ([f32; 2], f32)) -> bool {
    let ([x, y], start_m) = from;
    let (dx, dy) = (to.0[0] - x, to.0[1] - y);
    let length = dx.hypot(dy);
    let rise = to.1 - start_m;
    let slope = MAX_RISE_PER_M * length;
    if rise > slope + AUTO_STEP_UP_M || -rise > slope + MAX_DROP_M {
        return false;
    }
    let samples = (length / SAMPLE_M).ceil().max(1.0);
    let across = [
        -dy / length * PLAYER_RADIUS_M,
        dx / length * PLAYER_RADIUS_M,
    ];
    let mut before = [x, y];
    let mut feet = start_m;
    for sample in 1..=samples as u32 {
        let part = sample as f32 / samples;
        let at = [x + dx * part, y + dy * part];
        let search = feet + AUTO_STEP_UP_M - FLOOR_SEARCH_ABOVE_M;
        let Some(floor) = land.floor_at(at[0], at[1], search) else {
            return false;
        };
        let floor = swim_floor(land, [at[0], at[1], feet]).map_or(floor, |swim| swim.max(floor));
        if feet - floor > MAX_DROP_M || floor - feet > AUTO_STEP_UP_M {
            return false;
        }
        let walled = [-1.0, 0.0, 1.0].iter().any(|side| {
            WALL_HEIGHTS_M.iter().any(|height| {
                let line = |place: [f32; 2], feet: f32| {
                    [
                        place[0] + across[0] * side,
                        place[1] + across[1] * side,
                        feet + height,
                    ]
                };
                // The line never rises with the floor: it would pass over the edge of a slab that
                // slopes down behind it.
                land.walled(
                    line(before, feet),
                    line(at, floor.clamp(feet - AUTO_STEP_UP_M, feet)),
                )
            })
        });
        if walled {
            return false;
        }
        before = at;
        feet = floor;
    }
    (feet - to.1).abs() <= SAME_FLOOR_M
}

#[cfg(test)]
mod tests {
    use nw_world::collision::{Body, BodySource, IDENTITY_AFFINE, Stands, StatedBody};
    use nw_world::records::{Capital, LevelInfo};

    use super::*;

    const SEA_M: f32 = 0.0;
    const REGION_M: f32 = 64.0;
    const FLOOR_M: f32 = 10.0;
    const WALL_X: f32 = 20.0;
    const DOOR_Y: std::ops::Range<f32> = 30.0..34.0;
    const CLIFF_X: f32 = 40.0;
    const LEDGE_X: f32 = 48.0;
    const LEDGE_M: f32 = 2.5;
    const HILL_Y: f32 = 48.0;
    const LAKE_X: f32 = 56.0;

    /// Flat land with a wall at [`WALL_X`] that has a door, a cliff up at [`CLIFF_X`], a ledge up
    /// on it at [`LEDGE_X`], which is a steep slope from [`HILL_Y`] on, and a lake from [`LAKE_X`]
    /// on.
    struct Field;

    impl Land for Field {
        fn floor_at(&self, x: f32, y: f32, _: f32) -> Option<f32> {
            let up = (x - LEDGE_X) / OPEN_WORLD_CELL_M;
            Some(if x >= LAKE_X {
                -5.0
            } else if x >= LEDGE_X {
                let slope = if y >= HILL_Y { up.min(1.0) } else { 1.0 };
                FLOOR_M + 8.0 + LEDGE_M * slope
            } else if x >= CLIFF_X {
                FLOOR_M + 8.0
            } else {
                FLOOR_M
            })
        }

        fn walled(&self, from: Vec3, to: Vec3) -> bool {
            (from[0] < WALL_X) != (to[0] < WALL_X) && !DOOR_Y.contains(&from[1])
        }

        fn solid_between(&self, _: Vec3, _: Vec3) -> bool {
            false
        }

        fn inside_solid(&self, _: Vec3) -> bool {
            false
        }

        fn water_at(&self, _: Vec3) -> Option<f32> {
            Some(SEA_M)
        }

        fn road_share(&self, _: f32, _: f32) -> f32 {
            0.0
        }
    }

    fn land() -> WayMap {
        way_map(&Field, &[[0.0, 0.0]], REGION_M, OPEN_WORLD_CELL_M)
    }

    fn goes_east(map: &WayMap, at: [f32; 2]) -> bool {
        map.floors(map.cell_at(at))
            .first()
            .is_some_and(|floor| floor.steps & 1 != 0)
    }

    #[test]
    fn a_wall_and_a_cliff_close_the_step_and_a_door_opens_it() {
        let map = land();
        assert!(goes_east(&map, [5.0, 5.0]), "open land");
        assert!(!goes_east(&map, [19.0, 5.0]), "the wall");
        assert!(goes_east(&map, [19.0, 31.0]), "the door");
        assert!(!goes_east(&map, [39.0, 5.0]), "the cliff");
        assert!(goes_east(&map, [45.0, 5.0]), "on the cliff");
    }

    #[test]
    fn a_player_climbs_a_ledge_and_no_cliff_and_no_steep_slope() {
        let map = land();
        let climbs = |at: [f32; 2]| {
            map.floors(map.cell_at(at))
                .first()
                .is_some_and(|floor| floor.climbs & 1 != 0)
        };
        assert!(climbs([47.0, 5.0]), "the ledge");
        assert!(!goes_east(&map, [47.0, 5.0]), "no walk leads up");
        assert!(!climbs([39.0, 5.0]), "the cliff");
        assert!(!climbs([47.0, 55.0]), "the slope");
        assert!(!climbs([49.0, 5.0]), "a walk needs no climb");
    }

    #[test]
    fn a_player_swims_in_deep_water_and_does_not_climb_out_at_a_cliff() {
        let map = land();
        let at = [60.0, 5.0];
        let [swim] = map.floors(map.cell_at(at)) else {
            panic!("one floor in the lake");
        };
        assert_eq!(swim.kind, GroundKind::Water);
        assert!((swim.height_m() - (SEA_M - SWIM_DEPTH_M)).abs() < SAMPLE_M);
        assert!(goes_east(&map, at), "it swims on");
        assert!(!goes_east(&map, [55.0, 5.0]), "the cliff over the lake");
        let report = report(PathBuf::new(), 0, &map);
        assert_eq!((report.closed, report.roads), (0, 0));
        assert!(report.water > 0);
    }

    #[test]
    fn a_cave_under_a_lake_keeps_its_floor_and_its_steps() {
        const CAVE_M: f32 = 2.0;
        const BED_M: f32 = 20.0;
        /// a lake 5 m deep over a cave
        struct LakeOverCave;
        impl Land for LakeOverCave {
            fn floor_at(&self, _: f32, _: f32, z: f32) -> Option<f32> {
                [BED_M, CAVE_M]
                    .into_iter()
                    .find(|floor| *floor <= z + FLOOR_SEARCH_ABOVE_M)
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

            fn water_at(&self, [_, _, z]: Vec3) -> Option<f32> {
                (z >= BED_M).then_some(BED_M + 5.0)
            }

            fn road_share(&self, _: f32, _: f32) -> f32 {
                0.0
            }
        }
        let map = way_map(&LakeOverCave, &[[0.0, 0.0]], REGION_M, OPEN_WORLD_CELL_M);
        let [cave, lake] = map.floors(map.cell_at([30.0, 30.0])) else {
            panic!("the cave and the water, and not the bed");
        };
        assert_eq!(
            (cave.kind, lake.kind),
            (GroundKind::Land, GroundKind::Water)
        );
        assert!((cave.height_m() - CAVE_M).abs() < SAMPLE_M);
        assert!(cave.steps & 1 != 0, "a walk in the cave");
        assert!(lake.steps & 1 != 0, "a swim in the lake");
    }

    #[test]
    fn a_slab_that_leans_up_to_an_edge_is_walked_from_behind_and_not_over_its_edge() {
        /// East of the edge the slab slopes down to the floor.
        const EDGE_X: f32 = 1.1;
        const EDGE_M: f32 = 0.85;
        const FOOT_X: f32 = 2.2;
        let slab = [
            [EDGE_X, -5.0, EDGE_M],
            [FOOT_X, -5.0, 0.0],
            [FOOT_X, 5.0, 0.0],
            [EDGE_X, 5.0, EDGE_M],
            [EDGE_X + 0.3, -5.0, 0.0],
            [EDGE_X + 0.3, 5.0, 0.0],
        ];
        let flat = Geometry::Box {
            half_extents: [20.0, 20.0, 1.0],
        };
        let mut under = IDENTITY_AFFINE;
        under[2][3] = -1.0;
        let solids = LevelCollision {
            geometries: vec![
                flat,
                Geometry::Mesh {
                    points: slab.to_vec(),
                    triangles: vec![[0, 1, 2], [0, 2, 3], [0, 3, 5], [0, 5, 4]],
                },
            ],
            bodies: vec![
                Body {
                    geometry: 0,
                    place: under,
                },
                Body {
                    geometry: 1,
                    place: IDENTITY_AFFINE,
                },
            ],
            ..LevelCollision::default()
        };
        let land = LevelLand::of_solids(Arc::new(CollisionIndex::new(solids)));
        let on_slab = (FOOT_X - 1.5) / (FOOT_X - EDGE_X) * EDGE_M;
        assert!(walks(&land, ([3.0, 0.0], 0.0), ([1.5, 0.0], on_slab)));
        assert!(!walks(&land, ([0.0, 0.0], 0.0), ([3.0, 0.0], 0.0)));
    }

    #[test]
    fn a_gate_that_opens_is_no_wall_and_a_rock_is_one() {
        /// A capital's id has other kind bits than a distribution row's.
        const GATE: u64 = 0b010;
        const ROCK: u64 = DISTRIBUTION_TAG;
        let at = |x: f32| Body {
            geometry: 0,
            place: [
                [1.0, 0.0, 0.0, x],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
        };
        let stated = |body, entity, state| StatedBody {
            body: BodySource::Level(body),
            stands: Stands { entity, state },
        };
        let level = LevelCollision {
            geometries: vec![Geometry::Sphere { radius: 1.0 }],
            bodies: [0.0, 10.0, 20.0, 30.0].map(at).to_vec(),
            stated: vec![
                stated(1, GATE, SliceState::Healthy),
                stated(2, ROCK, SliceState::Healthy),
                stated(3, ROCK, SliceState::Depleted),
            ],
            ..LevelCollision::default()
        };
        let solids = standing_solids(level, &WorldFile::default());
        assert_eq!(solids.bodies, [at(0.0), at(20.0)], "the wall and the rock");
    }

    #[test]
    fn a_box_around_the_whole_level_is_no_wall_and_a_smaller_one_is() {
        const REGION: u32 = 64;
        let capital = |x: f32| Capital {
            position: [x, 0.0, 0.0],
            ..Capital::default()
        };
        let world = WorldFile {
            level: LevelInfo {
                region_size: REGION,
                ..LevelInfo::default()
            },
            capitals: vec![capital(-10.0), capital(10.0)],
            ..WorldFile::default()
        };
        let side = |half_m: f32| Geometry::Box {
            half_extents: [half_m; 3],
        };
        let [around, room] = [side(REGION as f32), side(12.0)];
        let mut beside = IDENTITY_AFFINE;
        beside[0][3] = REGION as f32;
        assert!(surrounds(&around, &IDENTITY_AFFINE, &world));
        assert!(!surrounds(&room, &IDENTITY_AFFINE, &world), "a room");
        assert!(!surrounds(&around, &beside, &world), "a part is outside");
    }
}
