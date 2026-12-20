// SPDX-License-Identifier: AGPL-3.0-or-later
//! The station buildings (`open-world/station-buildings.json`, written by `content-tool
//! station-buildings`, read by the open world sims): per settlement station slice under
//! [`STATION_SLICE_FOLDER`], the building slice under [`BUILDING_SLICE_FOLDER`] that one of its
//! spawners spawns (`m_sliceAsset`), the building's asset id (the asset catalog's) and where
//! the building stands in the station's own frame.
//!
//! Observed (build 25810808, station buildings findings 2026-12-20): every station slice of a
//! tier spawns the building of that tier, but the refining `_t3` slices spawn the `t4`
//! building, and each `_t5_alt` slice the `_lg_alt` one; the retail captures show each station
//! with the building its slice names, as its own spawn card. Retail placed the building at the
//! station's place moved by the spawner entity's offset turned as the station is (the
//! `alchemy_t2` building 1.451 m from its station), with the station's height, turn and scale.
//! No spawner of a building is turned or raised in its station slice, so the table keeps the
//! offset on the ground only, and a slice with a turned or raised one is refused.

use std::path::{Path, PathBuf};

use nw_content::layout::{ContentLayout, STATION_BUILDINGS, write_atomic};
use serde::{Deserialize, Serialize};

use crate::level_script::SliceScript;
use crate::slice_data::{GUID_LEN, IDENTITY};

/// The pak folder of the settlement station slices.
pub const STATION_SLICE_FOLDER: &str = "slices/structures/settlements/stations/";
/// The pak folder of the station building slices.
pub const BUILDING_SLICE_FOLDER: &str = "slices/structures/crafting/";
/// How far a spawner's basis or height may be from unturned and unraised (float noise:
/// `alchemy_t2` holds a basis 1.7e-7 from the identity).
const UNMOVED_TOLERANCE: f64 = 1e-5;
/// The height axis.
const HEIGHT_AXIS: usize = 2;

/// The building of one station slice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StationBuilding {
    /// The station slice's pak path.
    pub station: String,
    /// The station slice's asset id.
    pub station_asset: [u8; GUID_LEN],
    /// The building slice's pak path.
    pub slice: String,
    /// The building slice's asset id.
    pub asset: [u8; GUID_LEN],
    /// Where the building stands in the station's own frame, east and north, in metres.
    pub offset: [f32; 2],
}

/// Why a station slice's building cannot be read.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum StationBuildingError {
    /// The spawner of the building is turned in the station slice.
    #[error("{station}: the building spawner is turned")]
    Turned {
        /// The station slice.
        station: String,
    },
    /// The spawner of the building is above or below the station slice's origin.
    #[error("{station}: the building spawner is raised")]
    Raised {
        /// The station slice.
        station: String,
    },
    /// The asset catalog has no asset for the building slice.
    #[error("{station}: no asset for its building {slice}")]
    NoAsset {
        /// The station slice.
        station: String,
        /// The building slice.
        slice: String,
    },
}

impl StationBuilding {
    /// The building that the station slice `station` (asset `station_asset`, entities
    /// `script`) spawns: the slice of its first spawner under [`BUILDING_SLICE_FOLDER`], with
    /// the asset `asset_of` gives that slice; `None` when no spawner names one.
    ///
    /// # Errors
    ///
    /// Returns [`StationBuildingError`] when the spawner is turned or raised, or the building
    /// has no asset.
    pub fn of(
        station: &str,
        station_asset: [u8; GUID_LEN],
        script: &SliceScript,
        asset_of: impl Fn(&str) -> Option<[u8; GUID_LEN]>,
    ) -> Result<Option<Self>, StationBuildingError> {
        let Some((id, slice)) = script.entities.iter().find_map(|entity| {
            let slice = entity.spawner.as_ref()?.slice.as_ref()?;
            slice
                .path
                .starts_with(BUILDING_SLICE_FOLDER)
                .then(|| (entity.id, slice.path.clone()))
        }) else {
            return Ok(None);
        };
        let placed = script.placement_of(id);
        let turned = placed
            .basis
            .iter()
            .flatten()
            .zip(IDENTITY.iter().flatten())
            .any(|(cell, unturned)| (cell - unturned).abs() > UNMOVED_TOLERANCE);
        if turned {
            return Err(StationBuildingError::Turned {
                station: station.to_owned(),
            });
        }
        if placed.translation[HEIGHT_AXIS].abs() > UNMOVED_TOLERANCE {
            return Err(StationBuildingError::Raised {
                station: station.to_owned(),
            });
        }
        let asset = asset_of(&slice).ok_or_else(|| StationBuildingError::NoAsset {
            station: station.to_owned(),
            slice: slice.clone(),
        })?;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "an offset of a few metres is exact enough in f32"
        )]
        let offset = [placed.translation[0] as f32, placed.translation[1] as f32];
        Ok(Some(Self {
            station: station.to_owned(),
            station_asset,
            slice,
            asset,
            offset,
        }))
    }
}

/// The station buildings, by station slice path.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StationBuildings {
    /// The buildings, in station slice path order.
    pub buildings: Vec<StationBuilding>,
}

/// Why the file cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum StationBuildingsError {
    /// The file cannot be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not station buildings.
    #[error("{path}: {source}")]
    Json {
        /// The file.
        path: PathBuf,
        /// Why.
        source: serde_json::Error,
    },
}

impl StationBuildings {
    /// The table of `buildings`, in station slice path order.
    pub fn of(buildings: impl IntoIterator<Item = StationBuilding>) -> Self {
        let mut buildings: Vec<StationBuilding> = buildings.into_iter().collect();
        buildings.sort_by(|left, right| left.station.cmp(&right.station));
        Self { buildings }
    }

    /// Reads the file of `layout`; a missing file has no buildings (content from before this
    /// file: the town props' captured buildings stand instead).
    ///
    /// # Errors
    ///
    /// Returns [`StationBuildingsError`] when the file cannot be read or is not station
    /// buildings.
    pub fn load(layout: &ContentLayout) -> Result<Self, StationBuildingsError> {
        let path = &layout.file(STATION_BUILDINGS);
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|source| StationBuildingsError::Json {
                    path: path.to_path_buf(),
                    source,
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(StationBuildingsError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// Writes the file to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`StationBuildingsError`] when a value cannot be written or the file cannot be.
    pub fn write(&self, path: &Path) -> Result<(), StationBuildingsError> {
        let text =
            serde_json::to_string_pretty(self).map_err(|source| StationBuildingsError::Json {
                path: path.to_path_buf(),
                source,
            })?;
        write_atomic(path, text.as_bytes()).map_err(|source| StationBuildingsError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// The building of the station slice of asset `station`.
    pub fn of_station(&self, station: [u8; GUID_LEN]) -> Option<&StationBuilding> {
        self.buildings
            .iter()
            .find(|building| building.station_asset == station)
    }

    /// Whether `asset` is the slice of a station's building.
    pub fn is_building(&self, asset: [u8; GUID_LEN]) -> bool {
        self.buildings
            .iter()
            .any(|building| building.asset == asset)
    }

    /// Buildings in the table.
    pub fn len(&self) -> usize {
        self.buildings.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.buildings.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::Element;

    use super::*;
    use crate::level_script::tests::{
        UNTURNED, asset_value, entity, named, slice, transform, turned_transform, typed,
    };
    use crate::level_script::{NO_ENTITY, PREFAB_SPAWNER_TYPE, slice_script};

    const STATION: &str =
        "slices/structures/settlements/stations/settlement_station_alchemy_t2.dynamicslice";
    const STATION_ASSET: [u8; GUID_LEN] = [2; GUID_LEN];
    const BUILDING_HINT: &str =
        "slices/Structures/Crafting/Alchemy/CraftingStation_T2_Alchemy_Complete.slice";
    const BUILDING: &str =
        "slices/structures/crafting/alchemy/craftingstation_t2_alchemy_complete.dynamicslice";
    const BUILDING_ASSET: [u8; GUID_LEN] = [5; GUID_LEN];
    const POOF_HINT: &str =
        "slices/Structures/Settlements/Stations/VFX_Settlement_Station_Spawn_Poof_T2.slice";
    const ROOT: u64 = 0x10;
    const SPAWNER: u64 = 0x11;
    const POOF: u64 = 0x12;
    /// The `alchemy_t2` building spawner's offset (paks 25810808).
    const ALCHEMY_T2_OFFSET: [f32; 3] = [1.450_927_7, 0.0, 0.0];
    /// A quarter turn about the height axis.
    const QUARTER_TURN: [[f32; 3]; 3] = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];

    fn spawner(hint: &str) -> Element {
        typed(
            named(
                "element",
                vec![asset_value("m_sliceAsset", [9; GUID_LEN], hint)],
            ),
            PREFAB_SPAWNER_TYPE,
        )
    }

    /// A station slice: its root, an effect spawner, then the building spawner placed by `placed`.
    fn station_slice(placed: Element) -> SliceScript {
        slice_script(&slice(vec![
            entity(ROOT, "Station", vec![transform(NO_ENTITY, [0.0; 3])]),
            entity(
                POOF,
                "Spawn_DustVFX",
                vec![transform(ROOT, [0.0; 3]), spawner(POOF_HINT)],
            ),
            entity(SPAWNER, "Alchemy", vec![placed, spawner(BUILDING_HINT)]),
        ]))
        .expect("script")
    }

    fn asset_of(path: &str) -> Option<[u8; GUID_LEN]> {
        (path == BUILDING).then_some(BUILDING_ASSET)
    }

    #[test]
    fn a_station_slice_gives_the_building_its_spawner_spawns_and_its_offset() {
        let script = station_slice(transform(ROOT, ALCHEMY_T2_OFFSET));
        let building = StationBuilding::of(STATION, STATION_ASSET, &script, asset_of)
            .expect("read")
            .expect("building");
        assert_eq!(
            building,
            StationBuilding {
                station: STATION.to_owned(),
                station_asset: STATION_ASSET,
                slice: BUILDING.to_owned(),
                asset: BUILDING_ASSET,
                offset: [ALCHEMY_T2_OFFSET[0], ALCHEMY_T2_OFFSET[1]],
            },
            "the effect spawner is not the building"
        );
        let table = StationBuildings::of([building]);
        assert_eq!(
            table.of_station(STATION_ASSET).map(|b| b.asset),
            Some(BUILDING_ASSET)
        );
        assert!(table.is_building(BUILDING_ASSET));
        assert!(!table.is_building(STATION_ASSET));
    }

    #[test]
    fn a_turned_or_raised_building_spawner_is_refused() {
        let turned = station_slice(turned_transform(ROOT, QUARTER_TURN, [0.0; 3]));
        assert_eq!(
            StationBuilding::of(STATION, STATION_ASSET, &turned, asset_of),
            Err(StationBuildingError::Turned {
                station: STATION.to_owned()
            })
        );
        let raised = station_slice(turned_transform(ROOT, UNTURNED, [0.0, 0.0, 1.0]));
        assert_eq!(
            StationBuilding::of(STATION, STATION_ASSET, &raised, asset_of),
            Err(StationBuildingError::Raised {
                station: STATION.to_owned()
            })
        );
    }

    #[test]
    fn a_building_without_an_asset_is_refused_and_a_slice_without_one_has_none() {
        let script = station_slice(transform(ROOT, [0.0; 3]));
        assert_eq!(
            StationBuilding::of(STATION, STATION_ASSET, &script, |_| None),
            Err(StationBuildingError::NoAsset {
                station: STATION.to_owned(),
                slice: BUILDING.to_owned()
            })
        );
        let effects_only = slice_script(&slice(vec![entity(
            POOF,
            "Spawn_DustVFX",
            vec![transform(NO_ENTITY, [0.0; 3]), spawner(POOF_HINT)],
        )]))
        .expect("script");
        assert_eq!(
            StationBuilding::of(STATION, STATION_ASSET, &effects_only, asset_of),
            Ok(None)
        );
    }
}
