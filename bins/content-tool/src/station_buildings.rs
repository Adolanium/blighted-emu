// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool station-buildings`: the station building file ([`nw_world::station_buildings`])
//! from the game paks: every `.dynamicslice` under [`STATION_SLICE_FOLDER`] whose spawner spawns
//! a building, with the asset ids of both from the asset catalog.

use std::path::PathBuf;

use nw_content::layout::{ContentLayout, STATION_BUILDINGS};
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, slice_assets_in};
use nw_world::level_script::slice_script;
use nw_world::station_buildings::{
    BUILDING_SLICE_FOLDER, STATION_SLICE_FOLDER, StationBuilding, StationBuildings,
};

use crate::error::ToolError;
use crate::source::GameSource;
use crate::world::{WorldBuildError, stream_of};

/// What `station-buildings` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationBuildingsReport {
    /// The file.
    pub path: PathBuf,
    /// The dynamic slices of the station folder in the catalog.
    pub slices: usize,
    /// The station slices that spawn a building.
    pub buildings: usize,
}

/// Writes the station building file of `layout` from `source`.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks, the catalog or a slice cannot be read, a building
/// cannot be placed ([`StationBuilding::of`]), or the file cannot be written.
pub fn build_station_buildings(
    source: &GameSource,
    layout: &ContentLayout,
) -> Result<StationBuildingsReport, ToolError> {
    let mut catalog = Vec::new();
    source.for_each_entry(
        |path| path == ASSET_CATALOG_ENTRY,
        |_, bytes| {
            catalog = bytes;
            Ok::<(), ToolError>(())
        },
    )?;
    let stations =
        slice_assets_in(&catalog, STATION_SLICE_FOLDER).map_err(WorldBuildError::from)?;
    let buildings =
        slice_assets_in(&catalog, BUILDING_SLICE_FOLDER).map_err(WorldBuildError::from)?;
    let mut found = Vec::new();
    source.for_each_entry(
        |path| stations.contains_key(path),
        |path, bytes| {
            let root = stream_of(path, &bytes)?;
            let script = slice_script(&root).map_err(|source| ToolError::StationSlice {
                path: path.to_owned(),
                source,
            })?;
            let (station_asset, _) = stations[path];
            found.extend(StationBuilding::of(
                path,
                station_asset,
                &script,
                |slice| buildings.get(slice).map(|(asset, _)| *asset),
            )?);
            Ok::<(), ToolError>(())
        },
    )?;
    let table = StationBuildings::of(found);
    let path = layout.file(STATION_BUILDINGS);
    table.write(&path)?;
    Ok(StationBuildingsReport {
        path,
        slices: stations.len(),
        buildings: table.len(),
    })
}
