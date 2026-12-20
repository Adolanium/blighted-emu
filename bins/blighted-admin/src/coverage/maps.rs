// SPDX-License-Identifier: AGPL-3.0-or-later
//! The maps of the spots. A recording that started after its last map change names no level:
//! the ground under the player's path then says which level it is on (the level whose floors
//! carry the most of the path). A map that has no map tiles (an expedition, a trial, an arena)
//! gets a floor plan drawn from its level collision file, around its spots.

use std::sync::{Arc, OnceLock};

use std::collections::BTreeSet;

use nw_capture::{LedgerPlaces, TrackPoint, is_open_world_level};
use nw_content::layout::{COLLISION, ContentLayout};
use nw_formats::png_image::encode_rgba_png;
use nw_world::collision::LevelCollision;
use nw_world::collision_index::{CollisionIndex, FLOOR_SEARCH_ABOVE_M};

use crate::world::WorldLayer;

/// Feet at most this far under a floor still stand on it, metres (our choice: the rounding of
/// the input positions and a floor seam).
pub const ON_FLOOR_BELOW_M: f32 = 1.0;
/// Feet at most this far over a floor still stand on it, metres. Measured on the retail
/// recordings whose level message names their map (2026-12-20): with 2.5 m a dungeon path stood
/// on its own floors at 6 to 67 % of its points (jumps, dodges, stairs and floors the collision
/// file does not hold), with 6 m at 81 to 100 %, while another level carried at most 16 %.
pub const ON_FLOOR_ABOVE_M: f32 = 6.0;
/// A level is the path's level when at least this share of the path stands on its floors.
pub const MIN_MATCH_SHARE: f32 = 0.5;
/// ... and when that share is at least this much over the next best level's.
pub const MIN_LEAD: f32 = 0.25;
/// A path with fewer points says nothing.
pub const MIN_PATH_POINTS: usize = 8;
/// The long side of a floor plan, pixels.
pub const PLAN_PX: u32 = 768;
/// Room around the spots of a floor plan, metres.
pub const PLAN_MARGIN_M: f32 = 40.0;
/// The share of the spots at each end of each axis a floor plan leaves out.
pub const PLAN_TRIM_SHARE: f32 = 0.02;
/// A floor plan shows the floors up to this far over the highest spot, metres (a roof over the
/// spots would hide them).
pub const PLAN_HEADROOM_M: f32 = 3.0;
/// The plan's grey of the lowest and the highest floor.
const PLAN_GREY_LOW: f32 = 85.0;
const PLAN_GREY_SPAN: f32 = 140.0;
/// A floor this much higher or lower than the next pixel's is the edge of a wall or a drop.
const PLAN_EDGE_M: f32 = 1.5;
/// Share of the grey left on an edge.
const PLAN_EDGE_SHADE: f32 = 0.45;
const OPAQUE: u8 = 255;
const RGBA: usize = 4;

/// The ground of one level: its solids, and the terrain of the world file when it has one
/// (the open world).
#[derive(Debug)]
pub struct Ground {
    terrain: Option<Arc<WorldLayer>>,
    solids: CollisionIndex,
}

impl Ground {
    /// The floor under feet at (`x`, `y`, `z`): the highest of the solids' floor and the
    /// terrain, when the terrain is at most [`FLOOR_SEARCH_ABOVE_M`] over the feet (under it, in
    /// a cave, the solids hold the floor).
    pub fn floor(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        let terrain = self
            .terrain
            .as_ref()
            .and_then(|world| world.ground_height(x, y))
            .filter(|height| *height <= z + FLOOR_SEARCH_ABOVE_M);
        let solid = self.solids.floor_at(x, y, z);
        terrain.into_iter().chain(solid).reduce(f32::max)
    }

    /// True when feet at `point` stand on a floor of this ground.
    fn carries(&self, point: &TrackPoint) -> bool {
        self.floor(point.x, point.y, point.z).is_some_and(|floor| {
            (-ON_FLOOR_BELOW_M..=ON_FLOOR_ABOVE_M).contains(&(point.z - floor))
        })
    }
}

type LoadGround = Box<dyn Fn() -> Option<Ground> + Send + Sync>;

/// One level that a path may be on, its ground read on first use.
struct LevelGround {
    /// The level folder name.
    name: String,
    ground: OnceLock<Option<Ground>>,
    load: LoadGround,
}

/// The levels a path may be on.
#[derive(Default)]
pub struct LevelGrounds {
    levels: Vec<LevelGround>,
}

impl std::fmt::Debug for LevelGrounds {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_list()
            .entries(self.levels.iter().map(|level| &level.name))
            .finish()
    }
}

/// The ground of the level `level` of `layout`: its collision file, with the terrain of
/// `open_world` for the open world; `None` when the collision file cannot be read, or for the
/// open world without its terrain.
pub fn load_ground(
    layout: &ContentLayout,
    open_world: Option<&Arc<WorldLayer>>,
    level: &str,
) -> Option<Ground> {
    let terrain = if is_open_world_level(level) {
        Some(open_world?.clone())
    } else {
        None
    };
    LevelCollision::load(layout, level)
        .map(|collision| Ground {
            terrain,
            solids: CollisionIndex::new(collision),
        })
        .inspect_err(|error| tracing::warn!(%error, level, "level collision file for the spots"))
        .ok()
}

impl LevelGrounds {
    /// Every level of `layout` that has a collision file; `open_world` is the open world's
    /// terrain when the site has it.
    pub fn of_content(layout: &ContentLayout, open_world: Option<Arc<WorldLayer>>) -> Self {
        let names = layout.levels_with(COLLISION).unwrap_or_else(|error| {
            tracing::warn!(%error, "levels of the content folder");
            Vec::new()
        });
        Self {
            levels: names
                .into_iter()
                .map(|name| {
                    let layout = layout.clone();
                    let open_world = open_world.clone();
                    let level = name.clone();
                    LevelGround {
                        name,
                        ground: OnceLock::new(),
                        load: Box::new(move || load_ground(&layout, open_world.as_ref(), &level)),
                    }
                })
                .collect(),
        }
    }

    /// Levels made in memory (tests).
    pub fn of_grounds(grounds: Vec<(String, Ground)>) -> Self {
        Self {
            levels: grounds
                .into_iter()
                .map(|(name, ground)| LevelGround {
                    name,
                    ground: OnceLock::from(Some(ground)),
                    load: Box::new(|| None),
                })
                .collect(),
        }
    }

    /// The ground of the level folder `name`, read on first use; `None` when it has none.
    fn ground(&self, name: &str) -> Option<&Ground> {
        let level = self.levels.iter().find(|level| level.name == name)?;
        level.ground.get_or_init(|| (level.load)()).as_ref()
    }

    /// Gives every place of `places` the level it stands on. A place before the first level
    /// message takes the level whose floors carry [`LedgerPlaces::unnamed_track`]. A level
    /// message comes a little before or after the player's place changes map (and a recording
    /// may end back in the open world with no message), so a place whose named level's floors
    /// do not carry it takes the one other level that does, among the levels its recording
    /// named and the open world. Level names become level folder names (lower case). True when
    /// the places before the first level message got their level from the ground.
    pub fn settle(&self, places: &mut LedgerPlaces) -> bool {
        let unnamed = self.level_of(&places.unnamed_track).map(str::to_owned);
        let mut named: BTreeSet<String> = places
            .places
            .iter()
            .filter_map(|place| place.level.as_deref().map(str::to_ascii_lowercase))
            .collect();
        named.extend(unnamed.clone());
        named.extend(
            self.levels
                .iter()
                .filter(|level| is_open_world_level(&level.name))
                .map(|level| level.name.clone()),
        );
        let mut guessed = false;
        for place in &mut places.places {
            let level = match place.level.as_deref() {
                Some(name) => name.to_ascii_lowercase(),
                None => {
                    let Some(level) = unnamed.clone() else {
                        continue;
                    };
                    guessed = true;
                    level
                }
            };
            let carried = |name: &str| {
                self.ground(name)
                    .is_some_and(|ground| ground.carries(&place.point))
            };
            let settled = if carried(&level) {
                level
            } else {
                let others: Vec<&String> = named
                    .iter()
                    .filter(|other| **other != level && carried(other))
                    .collect();
                match others.as_slice() {
                    [other] => (*other).clone(),
                    _ => level,
                }
            };
            place.level = Some(settled);
        }
        guessed
    }

    /// The level whose floors carry `path`: at least [`MIN_MATCH_SHARE`] of its points and
    /// [`MIN_LEAD`] more than any other level; `None` for a short path or no clear level.
    pub fn level_of(&self, path: &[TrackPoint]) -> Option<&str> {
        if path.len() < MIN_PATH_POINTS {
            return None;
        }
        let mut shares: Vec<(f32, &str)> = self
            .levels
            .iter()
            .filter_map(|level| {
                let ground = self.ground(&level.name)?;
                let carried = path.iter().filter(|point| ground.carries(point)).count();
                Some((carried as f32 / path.len() as f32, level.name.as_str()))
            })
            .collect();
        shares.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (best, name) = *shares.first()?;
        let next = shares.get(1).map_or(0.0, |(share, _)| *share);
        (best >= MIN_MATCH_SHARE && best - next >= MIN_LEAD).then_some(name)
    }
}

/// The ground area of a floor plan, metres.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct PlanBox {
    /// West edge.
    pub min_x: f32,
    /// South edge.
    pub min_y: f32,
    /// East edge.
    pub max_x: f32,
    /// North edge.
    pub max_y: f32,
    /// The lowest spot, metres.
    #[serde(skip)]
    pub low_z: f32,
    /// The highest spot, metres.
    #[serde(skip)]
    pub high_z: f32,
}

impl PlanBox {
    /// The box around the spots `points` (x, y, z) with [`PLAN_MARGIN_M`] of room; the
    /// [`PLAN_TRIM_SHARE`] lowest and highest of each axis are left out (a place the level
    /// message named a moment before or after the map changed); `None` for no spots.
    pub fn around(points: impl IntoIterator<Item = [f32; 3]>) -> Option<Self> {
        let mut axes: [Vec<f32>; 3] = Default::default();
        for point in points {
            for (axis, value) in axes.iter_mut().zip(point) {
                axis.push(value);
            }
        }
        let count = axes[0].len();
        if count == 0 {
            return None;
        }
        let trimmed = (count as f32 * PLAN_TRIM_SHARE) as usize;
        let [x, y, z] = axes.map(|mut values| {
            values.sort_by(f32::total_cmp);
            (values[trimmed], values[count - 1 - trimmed])
        });
        Some(Self {
            min_x: x.0 - PLAN_MARGIN_M,
            min_y: y.0 - PLAN_MARGIN_M,
            max_x: x.1 + PLAN_MARGIN_M,
            max_y: y.1 + PLAN_MARGIN_M,
            low_z: z.0,
            high_z: z.1,
        })
    }

    /// Pixels across and down: [`PLAN_PX`] on the long side.
    pub fn size_px(&self) -> (u32, u32) {
        let width = self.max_x - self.min_x;
        let height = self.max_y - self.min_y;
        let long = width.max(height).max(f32::EPSILON);
        let side = |length: f32| ((length / long) * PLAN_PX as f32).round().max(1.0) as u32;
        (side(width), side(height))
    }
}

/// The floor plan of `ground` over `plan` as PNG bytes: each pixel the highest floor at most
/// [`PLAN_HEADROOM_M`] over the highest spot, lighter when higher, dark at walls and drops,
/// clear where there is no floor; north up.
pub fn floor_plan(ground: &Ground, plan: &PlanBox) -> Option<Vec<u8>> {
    let (width, height) = plan.size_px();
    let (columns, rows) = (width as usize, height as usize);
    let pixel_x = (plan.max_x - plan.min_x) / width as f32;
    let pixel_y = (plan.max_y - plan.min_y) / height as f32;
    let top = plan.high_z + PLAN_HEADROOM_M;
    let floors: Vec<Option<f32>> = (0..rows * columns)
        .map(|at| {
            let x = plan.min_x + ((at % columns) as f32 + 0.5) * pixel_x;
            let y = plan.max_y - ((at / columns) as f32 + 0.5) * pixel_y;
            ground.floor(x, y, top)
        })
        .collect();
    let low = plan.low_z - PLAN_HEADROOM_M;
    let span = (top - low).max(f32::EPSILON);
    let mut rgba = vec![0_u8; rows * columns * RGBA];
    for (at, pixel) in rgba.chunks_exact_mut(RGBA).enumerate() {
        let Some(floor) = floors[at] else {
            continue;
        };
        let (column, row) = (at % columns, at / columns);
        let edge = [(1, 0), (0, 1)].iter().any(|&(dx, dy)| {
            let (next_column, next_row) = (column + dx, row + dy);
            next_column < columns
                && next_row < rows
                && floors[next_row * columns + next_column]
                    .is_none_or(|next| (next - floor).abs() > PLAN_EDGE_M)
        });
        let grey = PLAN_GREY_LOW + PLAN_GREY_SPAN * ((floor - low) / span).clamp(0.0, 1.0);
        let value = if edge { grey * PLAN_EDGE_SHADE } else { grey } as u8;
        pixel.copy_from_slice(&[value, value, value, OPAQUE]);
    }
    encode_rgba_png(width, height, &rgba).ok()
}

#[cfg(test)]
mod tests {
    use nw_world::collision::{Body, Geometry, IDENTITY_AFFINE};

    use super::*;

    /// A flat slab 100 m across, its top at `top`, centred on (`x`, `y`).
    fn slab(x: f32, y: f32, top: f32) -> Ground {
        let mut place = IDENTITY_AFFINE;
        place[0][3] = x;
        place[1][3] = y;
        place[2][3] = top - 1.0;
        Ground {
            terrain: None,
            solids: CollisionIndex::new(LevelCollision {
                level: "test".to_owned(),
                geometries: vec![Geometry::Box {
                    half_extents: [50.0, 50.0, 1.0],
                }],
                bodies: vec![Body { geometry: 0, place }],
                ..LevelCollision::default()
            }),
        }
    }

    fn path(x: f32, z: f32, count: usize) -> Vec<TrackPoint> {
        (0..count)
            .map(|n| TrackPoint {
                time_ms: n as u64,
                x: x + n as f32,
                y: 0.0,
                z,
            })
            .collect()
    }

    fn two_levels() -> LevelGrounds {
        LevelGrounds::of_grounds(vec![
            ("nw_low".to_owned(), slab(0.0, 0.0, 10.0)),
            ("nw_high".to_owned(), slab(0.0, 0.0, 80.0)),
        ])
    }

    #[test]
    fn the_level_whose_floor_carries_the_path_is_its_level() {
        let levels = two_levels();
        assert_eq!(levels.level_of(&path(-20.0, 10.5, 20)), Some("nw_low"));
        assert_eq!(levels.level_of(&path(-20.0, 80.0, 20)), Some("nw_high"));
    }

    #[test]
    fn no_level_for_a_short_path_or_a_path_in_the_air() {
        let levels = two_levels();
        assert_eq!(
            levels.level_of(&path(-20.0, 10.5, MIN_PATH_POINTS - 1)),
            None
        );
        assert_eq!(
            levels.level_of(&path(-20.0, 40.0, 20)),
            None,
            "no floor under it"
        );
        assert_eq!(
            levels.level_of(&path(500.0, 10.5, 20)),
            None,
            "off the slabs"
        );
    }

    fn place_at(x: f32, z: f32, level: Option<&str>) -> nw_capture::TypePlace {
        nw_capture::TypePlace {
            type_index: 1,
            direction: nw_capture::CLIENT_TO_SERVER,
            time_ms: 0,
            level: level.map(str::to_owned),
            point: TrackPoint {
                time_ms: 0,
                x,
                y: 0.0,
                z,
            },
        }
    }

    #[test]
    fn settled_places_stand_on_their_level_or_the_recordings_other_level() {
        let levels = LevelGrounds::of_grounds(vec![
            ("nw_low".to_owned(), slab(0.0, 0.0, 10.0)),
            ("nw_high".to_owned(), slab(0.0, 0.0, 80.0)),
            ("nw_unnamed".to_owned(), slab(0.0, 0.0, 200.0)),
        ]);
        let mut places = LedgerPlaces {
            places: vec![
                place_at(0.0, 200.0, None),
                place_at(0.0, 10.0, Some("NW_Low")),
                place_at(0.0, 80.0, Some("NW_Low")),
                place_at(0.0, 80.0, Some("NW_High")),
                place_at(0.0, 400.0, Some("NW_High")),
            ],
            unnamed_track: path(-20.0, 200.0, 20),
            ..LedgerPlaces::default()
        };
        assert!(levels.settle(&mut places));
        let settled: Vec<&str> = places
            .places
            .iter()
            .map(|place| place.level.as_deref().unwrap_or("-"))
            .collect();
        assert_eq!(
            settled,
            ["nw_unnamed", "nw_low", "nw_high", "nw_high", "nw_high"],
            "the early level message, then a place no floor carries keeps its level"
        );
    }

    #[test]
    fn a_place_no_named_floor_carries_moves_to_the_open_world() {
        let open = std::str::from_utf8(nw_messages::OPEN_WORLD_LEVEL.map_name)
            .expect("utf-8")
            .to_ascii_lowercase();
        let levels = LevelGrounds::of_grounds(vec![
            ("nw_low".to_owned(), slab(0.0, 0.0, 10.0)),
            (open.clone(), slab(0.0, 0.0, 80.0)),
        ]);
        let mut places = LedgerPlaces {
            places: vec![place_at(0.0, 80.0, Some("nw_low"))],
            ..LedgerPlaces::default()
        };
        levels.settle(&mut places);
        assert_eq!(places.places[0].level.as_deref(), Some(open.as_str()));
    }

    #[test]
    fn a_place_moves_only_to_a_level_its_recording_named() {
        let levels = two_levels();
        let mut places = LedgerPlaces {
            places: vec![place_at(0.0, 80.0, Some("nw_low"))],
            ..LedgerPlaces::default()
        };
        assert!(
            !levels.settle(&mut places),
            "no place before a level message"
        );
        assert_eq!(places.places[0].level.as_deref(), Some("nw_low"));
    }

    #[test]
    fn two_levels_that_both_carry_the_path_give_no_level() {
        let levels = LevelGrounds::of_grounds(vec![
            ("nw_one".to_owned(), slab(0.0, 0.0, 10.0)),
            ("nw_two".to_owned(), slab(0.0, 0.0, 10.0)),
        ]);
        assert_eq!(levels.level_of(&path(-20.0, 10.0, 20)), None, "no lead");
    }

    #[test]
    fn the_open_world_floor_is_the_higher_of_terrain_and_solids_under_the_feet() {
        let world = Arc::new(crate::world::tests::test_layer(1));
        let (x, y) = (1_500.0, 500.0);
        let land = world.ground_height(x, y).expect("land");
        let Ground { solids, .. } = slab(x, y, land + 30.0);
        let ground = Ground {
            terrain: Some(world),
            solids,
        };
        assert_eq!(ground.floor(x, y, land + 1.0), Some(land), "on the terrain");
        assert_eq!(
            ground.floor(x, y, land + 30.5),
            Some(land + 30.0),
            "on a roof"
        );
        assert_eq!(
            ground.floor(x, y, land - 50.0),
            None,
            "in a cave with no solid floor"
        );
    }

    #[test]
    fn a_plan_box_holds_the_spots_with_room_and_keeps_the_shape() {
        let plan = PlanBox::around([[0.0, 0.0, 5.0], [200.0, 100.0, 9.0]]).expect("spots");
        assert_eq!(
            (plan.min_x, plan.min_y, plan.max_x, plan.max_y),
            (
                -PLAN_MARGIN_M,
                -PLAN_MARGIN_M,
                200.0 + PLAN_MARGIN_M,
                100.0 + PLAN_MARGIN_M
            )
        );
        assert_eq!((plan.low_z, plan.high_z), (5.0, 9.0));
        let (width, height) = plan.size_px();
        assert_eq!(width, PLAN_PX);
        assert_eq!(height, (PLAN_PX as f32 * 180.0 / 280.0).round() as u32);
        assert_eq!(PlanBox::around([]), None);
        let mut many: Vec<[f32; 3]> = (0..99).map(|n| [n as f32, 0.0, 0.0]).collect();
        many.push([9_000.0, 0.0, 0.0]);
        let trimmed = PlanBox::around(many).expect("spots");
        assert_eq!(
            trimmed.max_x,
            97.0 + PLAN_MARGIN_M,
            "the far stray spot is left out"
        );
        assert_eq!(trimmed.min_x, 2.0 - PLAN_MARGIN_M);
    }

    #[test]
    fn a_floor_plan_is_a_png_of_the_plan_size() {
        let plan = PlanBox::around([[-30.0, -30.0, 10.0], [30.0, 30.0, 10.0]]).expect("spots");
        let png = floor_plan(&slab(0.0, 0.0, 10.0), &plan).expect("png");
        assert_eq!(&png[1..4], b"PNG");
        let (width, height) = plan.size_px();
        assert_eq!(png[16..20], width.to_be_bytes());
        assert_eq!(png[20..24], height.to_be_bytes());
    }
}
