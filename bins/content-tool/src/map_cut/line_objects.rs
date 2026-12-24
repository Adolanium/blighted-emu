// SPDX-License-Identifier: AGPL-3.0-or-later
//! The objects with a state of their own near the lines of a cut: the gather nodes, and the
//! solids that stand in one state of their entity (a fire cannon's wall). The players of two sims
//! reach them, so the sims must hold them alike (`bins/sim`, `world/gathering/node_share.rs`).
//! Each new cut lists them again, as a cut can put a line through a cave.

use std::collections::{BTreeMap, HashMap};

use nw_content::ids::gatherable_ids;
use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL};
use nw_content::{ContentBundle, Tables};
use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::map_cut::{MapCut, neighbours};
use nw_world::WorldFile;
use nw_world::collision::{BodySource, LevelCollision};

use super::gap_to;

/// How far from a line a player of the other side still reaches an object, m: the 5 m it walks
/// past a line before it changes sims (`handoff_margin_m` of the committed `sim.toml`) and the
/// 15 m reach of a gather (`GATHER_REACH_M` of the sim).
const LINE_REACH_M: f32 = 20.0;
/// The columns of a placed shape's affine that holds its place.
const PLACE_COLUMN: usize = 3;

/// Where an object stands against the nearest line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtLine {
    /// Its place: east and north, m.
    pub at: [f32; 2],
    /// From it to the block on the other side of the line, m.
    pub gap_m: f32,
    /// Its block and the other one.
    pub blocks: (u16, u16),
}

/// The stated solids of one level entity near a line.
#[derive(Debug, Clone, PartialEq)]
pub struct LineSolid {
    /// The GDE id of the entity.
    pub entity: u64,
    /// Where its solid nearest to the line stands.
    pub at: AtLine,
    /// Whether a timeline turns its solids off and on again.
    pub timed: bool,
}

/// The objects with a state near the lines of a cut.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LineObjects {
    /// The gather nodes of each kind.
    pub nodes: BTreeMap<String, Vec<AtLine>>,
    /// The entities with stated solids, by id.
    pub solids: Vec<LineSolid>,
}

impl LineObjects {
    /// The objects of the open world of `layout` near the lines of `cut`.
    pub(super) fn load(
        layout: &ContentLayout,
        cut: &MapCut,
    ) -> Result<Self, crate::error::ToolError> {
        let world = WorldFile::load(layout, OPEN_WORLD_LEVEL)?;
        let collision = LevelCollision::load(layout, OPEN_WORLD_LEVEL)?;
        let bundle = ContentBundle::load(layout)?;
        Ok(Self::of(&world, &collision, &bundle.tables, cut))
    }

    /// The objects of `world` and `collision` near the lines of `cut`.
    fn of(world: &WorldFile, collision: &LevelCollision, tables: &Tables, cut: &MapCut) -> Self {
        let names: HashMap<u32, &str> = gatherable_ids(tables)
            .map(|id| (lowercase_crc32(id), id))
            .collect();
        let mut nodes: BTreeMap<String, Vec<AtLine>> = BTreeMap::new();
        for point in &world.gatherables {
            let [x, y, _] = point.position;
            if let Some(at) = at_line(cut, [x, y]) {
                let kind = names.get(&point.gatherable_id).map_or_else(
                    || point.gatherable_id.to_string(),
                    |name| (*name).to_owned(),
                );
                nodes.entry(kind).or_default().push(at);
            }
        }
        let mut solids: BTreeMap<u64, LineSolid> = BTreeMap::new();
        for stated in &collision.stated {
            let body = match stated.body {
                BodySource::Level(index) => collision.bodies.get(index as usize),
                BodySource::AiOnly(index) => collision.ai_bodies.get(index as usize),
            };
            let Some(at) = body.and_then(|body| {
                at_line(
                    cut,
                    [body.place[0][PLACE_COLUMN], body.place[1][PLACE_COLUMN]],
                )
            }) else {
                continue;
            };
            let entity = stated.stands.entity;
            let solid = solids.entry(entity).or_insert_with(|| LineSolid {
                entity,
                at,
                timed: collision.timeline_of(entity).is_some(),
            });
            if at.gap_m < solid.at.gap_m {
                solid.at = at;
            }
        }
        Self {
            nodes,
            solids: solids.into_values().collect(),
        }
    }
}

/// Where `at` stands against the nearest line of `cut`; `None` farther than [`LINE_REACH_M`] from
/// each of them, or off the map.
fn at_line(cut: &MapCut, at: [f32; 2]) -> Option<AtLine> {
    let grid = cut.grid();
    let own = grid.index(grid.cell_of(at[0], at[1])?);
    let block = cut.cells()[own];
    // The cells beside it, and the ones beside those that touch its corners.
    neighbours(grid, own)
        .flat_map(|beside| std::iter::once(beside).chain(neighbours(grid, beside)))
        .filter(|cell| cut.cells()[*cell] != block)
        .map(|cell| (gap_to(grid, cell, at), cut.cells()[cell]))
        .filter(|(gap_m, _)| *gap_m <= LINE_REACH_M)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(gap_m, other)| AtLine {
            at,
            gap_m,
            blocks: (block, other),
        })
}

#[cfg(test)]
mod tests {
    use nw_content::map_cut::MapBlock;
    use nw_sim_core::CellGrid;
    use nw_world::collision::{
        Body, Geometry, IDENTITY_AFFINE, SliceState, Stands, StateTimeline, StatedBody,
    };
    use nw_world::records::GatherablePoint;

    use super::*;

    const LEVEL_M: f32 = 512.0;
    const CELL_M: f32 = 128.0;
    /// The line of the test cut.
    const LINE_X: f32 = 256.0;
    const Y: f32 = 100.0;
    const KIND: u32 = 77;
    const CANNON: u64 = 5;

    fn halves() -> MapCut {
        let grid = CellGrid::new(LEVEL_M, LEVEL_M, CELL_M).expect("grid");
        let cells = (0..grid.cell_count())
            .map(|cell| u16::from(cell % grid.columns() as usize >= 2))
            .collect();
        MapCut::new(grid, cells, vec![MapBlock::default(); 2]).expect("two halves")
    }

    #[test]
    fn the_objects_within_reach_of_a_line_are_listed() {
        let point = |x: f32| GatherablePoint {
            gatherable_id: KIND,
            position: [x, Y, 0.0],
            ..GatherablePoint::default()
        };
        let world = WorldFile {
            gatherables: vec![
                point(LINE_X - 1.0),
                point(LINE_X + LINE_REACH_M - 1.0),
                point(LINE_X - LINE_REACH_M - 1.0),
            ],
            ..WorldFile::default()
        };
        let wall = |x: f32| {
            let mut place = IDENTITY_AFFINE;
            place[0][PLACE_COLUMN] = x;
            place[1][PLACE_COLUMN] = Y;
            Body { geometry: 0, place }
        };
        let stated = |index, entity| StatedBody {
            body: BodySource::Level(index),
            stands: Stands {
                entity,
                state: SliceState::Healthy,
            },
        };
        let collision = LevelCollision {
            geometries: vec![Geometry::Sphere { radius: 1.0 }],
            bodies: vec![wall(LINE_X + 9.0), wall(LINE_X + 4.0), wall(LEVEL_M - 1.0)],
            stated: vec![stated(0, CANNON), stated(1, CANNON), stated(2, CANNON + 1)],
            timelines: vec![StateTimeline {
                entity: CANNON,
                solids: Vec::new(),
                teleports: Vec::new(),
            }],
            ..LevelCollision::default()
        };
        let near = LineObjects::of(&world, &collision, &Tables::default(), &halves());
        let nodes = &near.nodes[&KIND.to_string()];
        let gaps: Vec<(f32, (u16, u16))> =
            nodes.iter().map(|node| (node.gap_m, node.blocks)).collect();
        assert_eq!(gaps, [(1.0, (0, 1)), (LINE_REACH_M - 1.0, (1, 0))]);
        let [solid] = near.solids.as_slice() else {
            panic!("one entity: {near:?}");
        };
        assert_eq!(
            (solid.entity, solid.at.gap_m, solid.timed),
            (CANNON, 4.0, true)
        );
    }
}
