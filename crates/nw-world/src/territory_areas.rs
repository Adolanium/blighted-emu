// SPDX-License-Identifier: AGPL-3.0-or-later
//! The territory area file of a level (findings `2026-12-14-territory-area-entry.md`): the
//! shape of every zone, area and point of interest that the level's data places, as a polygon on
//! the ground with the place of its entity.
//!
//! **Observed** (game paks): the open world's `slices/pois/territories/r_+XX_+YY_pois` slices
//! hold one entity per point of interest (`poi_40102_farm1`), and `slices/pois/zones/` the areas
//! (`areabounds_<zone>`) and the 16 zones (`territorybounds`). Each entity has a world transform,
//! a `PolygonPrismShapeComponent` and a territory component that names its `TerritoryID`. Every
//! territory id of the 21,986 retail area calls has a polygon.
//!
//! **Observed** (retail ledgers): an area-bound kill counts by the player's place, not by the
//! client's area calls. Of 884 counted area-bound kills with a known player place, 880 had the
//! player inside the polygon on the ground (x and y); 61 counted with no entry call first. So the
//! server tests the place itself ([`TerritoryArea::holds`]). The prism's height is not tested:
//! of 8,573 retail player places inside a polygon, 146 were 0 to 32 m below its base, most of
//! them 0 to 4 m.
//!
//! `content-tool territory-areas` writes the file from the game paks.

use std::path::{Path, PathBuf};

use nw_content::layout::{ContentLayout, TERRITORY_AREAS, write_atomic};
use serde::{Deserialize, Serialize};

/// A bad territory area file.
#[derive(Debug, thiserror::Error)]
pub enum TerritoryAreasError {
    /// The file cannot be read or written.
    #[error("territory area file {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("territory area file: {0}")]
    Json(#[from] serde_json::Error),
}

/// Whether the polygon `corners` holds the ground point (`x`, `y`): a line from the point crosses
/// its edges an odd number of times, so a polygon that is not convex holds its points too.
pub fn polygon_holds(corners: &[[f32; 2]], x: f32, y: f32) -> bool {
    let Some(last) = corners.last() else {
        return false;
    };
    let mut inside = false;
    let mut previous = *last;
    for corner in corners {
        let ([x1, y1], [x2, y2]) = (previous, *corner);
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
        previous = *corner;
    }
    inside
}

/// The shape of one territory, area or point of interest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerritoryArea {
    /// Its `TerritoryID`.
    pub territory: u16,
    /// The name of its entity (`poi_40102_farm1`).
    pub name: String,
    /// The corners of its polygon on the ground, world x and y, in order.
    pub corners: Vec<[f32; 2]>,
    /// The world place of its entity: the centre of its discovery circle.
    pub centre: [f32; 3],
}

impl TerritoryArea {
    /// Whether its polygon holds the ground point (`x`, `y`) ([`polygon_holds`]).
    pub fn holds(&self, x: f32, y: f32) -> bool {
        polygon_holds(&self.corners, x, y)
    }

    /// The least and the greatest x and y of its corners; `None` for a polygon with no corners.
    pub fn bounds(&self) -> Option<[[f32; 2]; 2]> {
        let first = *self.corners.first()?;
        Some(self.corners.iter().fold(
            [first, first],
            |[[min_x, min_y], [max_x, max_y]], [x, y]| {
                [
                    [min_x.min(*x), min_y.min(*y)],
                    [max_x.max(*x), max_y.max(*y)],
                ]
            },
        ))
    }

    /// The distance on the ground from its centre to (`x`, `y`), metres.
    pub fn centre_distance(&self, x: f32, y: f32) -> f32 {
        let [centre_x, centre_y, _] = self.centre;
        (x - centre_x).hypot(y - centre_y)
    }
}

/// The territory area file of one level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LevelTerritoryAreas {
    /// What made the file.
    pub source: String,
    /// The level.
    pub level: String,
    /// The shapes, in the order the slices hold them.
    pub areas: Vec<TerritoryArea>,
}

impl LevelTerritoryAreas {
    /// The file of `level` in `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`TerritoryAreasError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout, level: &str) -> Result<Self, TerritoryAreasError> {
        let path = layout.level_file(TERRITORY_AREAS, level);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| TerritoryAreasError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The file whose text is `text`.
    ///
    /// # Errors
    ///
    /// Returns [`TerritoryAreasError::Json`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, TerritoryAreasError> {
        Ok(serde_json::from_str(text)?)
    }

    /// Writes the file to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`TerritoryAreasError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), TerritoryAreasError> {
        write_atomic(path, serde_json::to_string(self)?.as_bytes()).map_err(|source| {
            TerritoryAreasError::Io {
                path: path.to_owned(),
                source,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up hollow: an L of six corners, its centre in the inner corner.
    const HOLLOW: u16 = 40_901;
    const HOLLOW_CORNERS: [[f32; 2]; 6] = [
        [0.0, 0.0],
        [100.0, 0.0],
        [100.0, 40.0],
        [40.0, 40.0],
        [40.0, 100.0],
        [0.0, 100.0],
    ];

    fn hollow() -> TerritoryArea {
        TerritoryArea {
            territory: HOLLOW,
            name: "poi_40901_mossy_hollow".to_owned(),
            corners: HOLLOW_CORNERS.to_vec(),
            centre: [40.0, 40.0, 12.0],
        }
    }

    #[test]
    fn a_polygon_that_is_not_convex_holds_its_inside_and_not_its_notch() {
        let area = hollow();
        assert!(area.holds(20.0, 20.0), "the corner of the L");
        assert!(area.holds(90.0, 20.0), "the foot of the L");
        assert!(area.holds(20.0, 90.0), "the top of the L");
        assert!(!area.holds(70.0, 70.0), "the notch");
        assert!(!area.holds(-1.0, 20.0), "left of it");
        assert!(!area.holds(20.0, 101.0), "above it");
    }

    #[test]
    fn a_polygon_gives_its_bounds_and_the_distance_to_its_centre() {
        let area = hollow();
        assert_eq!(area.bounds(), Some([[0.0, 0.0], [100.0, 100.0]]));
        assert!((area.centre_distance(70.0, 80.0) - 50.0).abs() < f32::EPSILON);
        let empty = TerritoryArea {
            corners: Vec::new(),
            ..hollow()
        };
        assert_eq!(empty.bounds(), None);
        assert!(!empty.holds(20.0, 20.0));
    }

    #[test]
    fn the_file_writes_its_areas_and_reads_them_back() {
        let file = LevelTerritoryAreas {
            source: "test".to_owned(),
            level: "newworld_vitaeeterna".to_owned(),
            areas: vec![hollow()],
        };
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("territory-areas.json");
        file.write(&path).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(LevelTerritoryAreas::parse(&text).expect("the file"), file);
    }

    #[test]
    fn a_text_that_is_no_table_is_refused() {
        assert!(matches!(
            LevelTerritoryAreas::parse("[]"),
            Err(TerritoryAreasError::Json(_))
        ));
    }
}
