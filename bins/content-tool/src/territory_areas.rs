// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool territory-areas`: the territory area file ([`nw_world::territory_areas`]) of
//! the open world, from the game paks.
//!
//! Every slice of `slices/pois/territories/` and `slices/pois/zones/` is read entity by entity
//! ([`slice_territory_areas`]). An entity with a territory component and a polygon prism gives
//! one shape: its corners turned and moved by its entity's place in the slice (its engine
//! transform's, else its game transform's), and that place as its centre. Observed: these slices
//! hold world places (the slices that place them do not move
//! them): of 884 counted retail area-bound kills with a known player place, 880 had the player
//! inside the polygon read this way.

use std::collections::HashSet;
use std::path::PathBuf;

use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, TERRITORY_AREAS};
use nw_formats::objectstream::Element;
use nw_formats::pak::PakError;
use nw_world::collision::transform_point;
use nw_world::effect_areas::MIN_CORNERS;
use nw_world::level_script::{LevelScriptError, slice_script};
use nw_world::territory_areas::{LevelTerritoryAreas, TerritoryArea, TerritoryAreasError};

use crate::collision::PakIndex;
use crate::dungeon_scripts::affine_of;
use crate::world::{WorldBuildError, stream_of};

/// What made the file.
const SOURCE: &str = "content-tool territory-areas (game paks)";
/// The pak folders of the open world's territory shapes: the points of interest, then the areas
/// and zones.
const SLICE_FOLDERS: [&str; 2] = ["slices/pois/territories/", "slices/pois/zones/"];
/// The extension of a slice's pak entry.
const DYNAMIC_SLICE_EXTENSION: &str = ".dynamicslice";

/// A failed build.
#[derive(Debug, thiserror::Error)]
pub enum TerritoryAreasBuildError {
    /// A pak entry cannot be read.
    #[error("{path}: {source}")]
    Pak {
        /// The entry.
        path: String,
        /// Why.
        source: PakError,
    },
    /// A slice does not parse.
    #[error(transparent)]
    Stream(#[from] WorldBuildError),
    /// A slice's entities do not read.
    #[error("{path}: {source}")]
    Slice {
        /// The entry.
        path: String,
        /// Why.
        source: LevelScriptError,
    },
    /// The file cannot be written or read back.
    #[error(transparent)]
    File(#[from] TerritoryAreasError),
    /// The written file reads back other than it was written.
    #[error("{0} reads back other than written")]
    Reload(PathBuf),
}

/// What a build did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerritoryAreasReport {
    /// The file written.
    pub path: PathBuf,
    /// The slices read.
    pub slices: usize,
    /// The shapes written.
    pub areas: usize,
    /// Their distinct territory ids.
    pub territories: usize,
    /// The entities with a territory component and no polygon of three corners or more.
    pub unshaped: usize,
}

/// The shapes of the slice whose ObjectStream root is `root`, in stream order, and the count of
/// its entities with a territory component and no polygon; none for a root without slice
/// entities.
///
/// # Errors
///
/// Returns [`LevelScriptError`] when an entity, transform or kept component has the wrong form.
pub fn slice_territory_areas(
    root: &Element,
) -> Result<(Vec<TerritoryArea>, usize), LevelScriptError> {
    let script = match slice_script(root) {
        Err(LevelScriptError::NoEntities) => return Ok((Vec::new(), 0)),
        read => read?,
    };
    let mut areas = Vec::new();
    let mut unshaped = 0;
    for entity in &script.entities {
        let Some(territory) = entity.territory else {
            continue;
        };
        let Some(prism) = entity
            .prism
            .as_ref()
            .filter(|prism| prism.corners.len() >= MIN_CORNERS)
        else {
            unshaped += 1;
            continue;
        };
        let place = affine_of(
            &entity
                .engine_place
                .unwrap_or_else(|| script.placement_of(entity.id)),
        );
        areas.push(TerritoryArea {
            territory,
            name: entity.name.clone(),
            corners: prism
                .corners
                .iter()
                .map(|[x, y]| {
                    let [world_x, world_y, _] = transform_point(&place, [*x, *y, 0.0]);
                    [world_x, world_y]
                })
                .collect(),
            centre: transform_point(&place, [0.0; 3]),
        });
    }
    Ok((areas, unshaped))
}

/// Builds, writes and reloads the territory area file of the open world.
///
/// # Errors
///
/// Returns [`TerritoryAreasBuildError`] when a slice cannot be read or the file cannot be
/// written.
pub fn build_territory_areas(
    index: &PakIndex,
    layout: &ContentLayout,
) -> Result<TerritoryAreasReport, TerritoryAreasBuildError> {
    let paths = index.paths(|path| {
        SLICE_FOLDERS.iter().any(|folder| path.starts_with(folder))
            && path.ends_with(DYNAMIC_SLICE_EXTENSION)
    });
    let mut read = index.read_each(&paths, |path, bytes| {
        stream_of(path, &bytes).map(|root| slice_territory_areas(&root))
    });
    read.sort_by(|(a, _), (b, _)| a.cmp(b));
    let mut file = LevelTerritoryAreas {
        source: SOURCE.to_owned(),
        level: OPEN_WORLD_LEVEL.to_owned(),
        areas: Vec::new(),
    };
    let mut unshaped = 0;
    for (path, slice) in read {
        let shapes = slice
            .map_err(|source| TerritoryAreasBuildError::Pak {
                path: path.clone(),
                source,
            })??
            .map_err(|source| TerritoryAreasBuildError::Slice { path, source })?;
        file.areas.extend(shapes.0);
        unshaped += shapes.1;
    }
    let path = layout.level_file(TERRITORY_AREAS, OPEN_WORLD_LEVEL);
    file.write(&path)?;
    if LevelTerritoryAreas::load(layout, OPEN_WORLD_LEVEL)? != file {
        return Err(TerritoryAreasBuildError::Reload(path));
    }
    let territories: HashSet<u16> = file.areas.iter().map(|area| area.territory).collect();
    Ok(TerritoryAreasReport {
        path,
        slices: paths.len(),
        areas: file.areas.len(),
        territories: territories.len(),
        unshaped,
    })
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;
    use nw_world::effect_areas::{POLYGON_PRISM_TYPE, VECTOR2_TYPE};
    use nw_world::level_script::{ENGINE_TRANSFORM_TYPE, TERRITORY_TYPE};

    use super::*;

    /// A made-up point of interest: its id, its entity and its place.
    const GLADE: u16 = 40_907;
    const GLADE_ENTITY: u64 = 0x5107_fb09;
    const GLADE_NAME: &str = "poi_40907_quiet_glade";
    const GLADE_AT: [f32; 3] = [1_000.0, 2_000.0, 30.0];
    /// Its corners in its entity's plane.
    const GLADE_CORNERS: [[f32; 2]; 3] = [[0.0, 0.0], [10.0, 0.0], [0.0, 20.0]];
    /// The height of its prism.
    const HEIGHT_M: f32 = 180.0;
    /// The largest error of a turned corner, metres.
    const CORNER_TOLERANCE_M: f32 = 1e-3;

    fn node(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    fn value(name: &str, bytes: &[u8]) -> Element {
        Element::with_value(lowercase_crc32(name), bytes.to_vec())
    }

    fn typed(mut element: Element, type_id: [u8; 16]) -> Element {
        element.type_id = type_id;
        element
    }

    /// An engine transform component turned a quarter to the left (x to y) and moved to `at`:
    /// the basis by columns, then the translation.
    fn quarter_turn_at(at: [f32; 3]) -> Element {
        let floats: Vec<u8> = [0.0, 1.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
            .into_iter()
            .chain(at)
            .flat_map(f32::to_be_bytes)
            .collect();
        typed(
            node(
                "element",
                vec![
                    value("Transform", &floats),
                    value("LocalTransform", &floats),
                ],
            ),
            ENGINE_TRANSFORM_TYPE,
        )
    }

    fn entity(id: u64, name: &str, components: Vec<Element>) -> Element {
        node(
            "element",
            vec![
                node("Id", vec![value("Id", &id.to_be_bytes())]),
                value("Name", name.as_bytes()),
                node("Components", components),
            ],
        )
    }

    fn glade_slice(with_prism: bool) -> Element {
        let territory = typed(
            node(
                "element",
                vec![value("Territory Id", GLADE.to_string().as_bytes())],
            ),
            TERRITORY_TYPE,
        );
        let corners = GLADE_CORNERS
            .iter()
            .map(|[x, y]| {
                typed(
                    value("element", &[x.to_be_bytes(), y.to_be_bytes()].concat()),
                    VECTOR2_TYPE,
                )
            })
            .collect();
        let prism = typed(
            node(
                "element",
                vec![node(
                    "Configuration",
                    vec![node(
                        "PolygonPrism",
                        vec![node(
                            "element",
                            vec![
                                value("Height", &HEIGHT_M.to_be_bytes()),
                                node("VertexContainer", vec![node("Vertices", corners)]),
                            ],
                        )],
                    )],
                )],
            ),
            POLYGON_PRISM_TYPE,
        );
        let mut components = vec![quarter_turn_at(GLADE_AT), territory];
        if with_prism {
            components.push(prism);
        }
        node(
            "root",
            vec![node(
                "Components",
                vec![node(
                    "element",
                    vec![node(
                        "Entities",
                        vec![
                            entity(GLADE_ENTITY, GLADE_NAME, components),
                            entity(GLADE_ENTITY + 1, "props", Vec::new()),
                        ],
                    )],
                )],
            )],
        )
    }

    #[test]
    fn a_territory_entity_gives_its_polygon_turned_and_moved_into_the_world() {
        let (areas, unshaped) = slice_territory_areas(&glade_slice(true)).expect("the slice");
        assert_eq!(unshaped, 0);
        assert_eq!(areas.len(), 1, "the props entity names no territory");
        let glade = &areas[0];
        assert_eq!(glade.territory, GLADE);
        assert_eq!(glade.name, GLADE_NAME);
        assert_eq!(glade.centre, GLADE_AT);
        let [x, y, _] = GLADE_AT;
        let expected = [[x, y], [x, y + 10.0], [x - 20.0, y]];
        assert_eq!(glade.corners.len(), expected.len());
        for (corner, want) in glade.corners.iter().zip(expected) {
            assert!(
                (corner[0] - want[0]).abs() < CORNER_TOLERANCE_M
                    && (corner[1] - want[1]).abs() < CORNER_TOLERANCE_M,
                "{corner:?} is not {want:?}"
            );
        }
        assert!(glade.holds(x - 2.0, y + 2.0));
        assert!(!glade.holds(x + 2.0, y + 2.0), "the side before the turn");
    }

    #[test]
    fn a_territory_entity_without_a_polygon_is_counted_not_kept() {
        let (areas, unshaped) = slice_territory_areas(&glade_slice(false)).expect("the slice");
        assert!(areas.is_empty());
        assert_eq!(unshaped, 1);
        let empty = node("root", Vec::new());
        assert_eq!(
            slice_territory_areas(&empty).expect("no entities"),
            (Vec::new(), 0)
        );
    }
}
