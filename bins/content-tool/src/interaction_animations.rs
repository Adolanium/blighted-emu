// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool interaction-animations`: the interaction animation file
//! ([`nw_world::interaction_animations`]) from the game paks and the open world file: for each
//! slice name that a spawner of the open world's `region.slicedata` or one of its capitals gives,
//! the `InteractionAnimationID` of the slice its asset id names in the asset catalog. A name is
//! looked up by its asset, not by its path: the spawners name 31 open world beds
//! `poi_interactfurniture_bed_mirrored`, a path the paks do not hold, with the asset of
//! `poi_interactfurniture_bed_nomesh_mirrored` (Observed: both names give asset bits `0x88` in
//! their GDE ids). A slice with more than one animation id names no single one: it is left out
//! and listed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::layout::{ContentLayout, INTERACTION_ANIMATIONS, OPEN_WORLD_LEVEL};
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, AssetKey, SLICE_SUB_ID, paths_of};
use nw_world::WorldFile;
use nw_world::capitals::capital_asset;
use nw_world::interaction_animations::{SliceAnimations, interaction_animations_of, slice_key};
use nw_world::slice_data::SliceSpawners;

use crate::error::ToolError;
use crate::source::GameSource;
use crate::world::{
    LEVELS_PREFIX, PATH_SEPARATOR, SLICE_DATA_FILE, WorldBuildError, asset_catalog, stream_of,
};

/// What `interaction-animations` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractionAnimationsReport {
    /// The file.
    pub path: PathBuf,
    /// The slice names with an animation.
    pub names: usize,
    /// The slices with an animation.
    pub slices: usize,
    /// The slices with more than one animation id, left out.
    pub ambiguous: Vec<String>,
}

/// The slice names of the open world's spawners and capitals, each with its asset.
fn named_assets(
    source: &GameSource,
    world: &WorldFile,
) -> Result<Vec<(String, AssetKey)>, ToolError> {
    let regions = format!("{LEVELS_PREFIX}{OPEN_WORLD_LEVEL}{PATH_SEPARATOR}");
    let mut spawners = SliceSpawners::default();
    source.for_each_entry(
        |path| path.starts_with(&regions) && path.ends_with(SLICE_DATA_FILE),
        |path, bytes| {
            spawners
                .add_region(&stream_of(path, &bytes)?)
                .map_err(|source| WorldBuildError::SliceData {
                    path: path.to_owned(),
                    source,
                })?;
            Ok::<(), ToolError>(())
        },
    )?;
    let spawned = spawners
        .entries()
        .map(|spawner| (spawner.slice.clone(), (spawner.asset, SLICE_SUB_ID)));
    let capitals = world.capitals.iter().filter_map(|capital| {
        Some((
            capital.slice_name.clone(),
            capital_asset(&capital.slice_asset_id)?,
        ))
    });
    Ok(spawned.chain(capitals).collect())
}

/// Writes the interaction animation file of `layout` from `source` and the open world file.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks hold no asset catalog, when the paks, the catalog, a
/// slice or the world file cannot be read, or the file cannot be written.
pub fn build_interaction_animations(
    source: &GameSource,
    layout: &ContentLayout,
) -> Result<InteractionAnimationsReport, ToolError> {
    let world = WorldFile::load(layout, OPEN_WORLD_LEVEL)?;
    let named = named_assets(source, &world)?;
    let wanted: HashSet<AssetKey> = named.iter().map(|(_, asset)| *asset).collect();
    let catalog = asset_catalog(source)?.ok_or_else(|| WorldBuildError::MissingFile {
        level: OPEN_WORLD_LEVEL.to_owned(),
        file: ASSET_CATALOG_ENTRY,
    })?;
    let paths = paths_of(&catalog, &wanted).map_err(WorldBuildError::from)?;
    let assets_by_path: HashMap<&str, AssetKey> = paths
        .iter()
        .map(|(asset, path)| (path.as_str(), *asset))
        .collect();
    let mut by_asset: HashMap<AssetKey, String> = HashMap::new();
    let mut ambiguous = BTreeSet::new();
    source.for_each_entry(
        |path| assets_by_path.contains_key(path),
        |path, bytes| {
            let mut ids = interaction_animations_of(&stream_of(path, &bytes)?);
            match ids.len() {
                0 => {}
                1 => {
                    by_asset.insert(assets_by_path[path], ids.remove(0));
                }
                _ => {
                    ambiguous.insert(path.to_owned());
                }
            }
            Ok::<(), ToolError>(())
        },
    )?;
    let by_slice: BTreeMap<String, String> = named
        .iter()
        .filter_map(|(name, asset)| Some((slice_key(name), by_asset.get(asset)?.clone())))
        .collect();
    let table = SliceAnimations { by_slice };
    let path = layout.file(INTERACTION_ANIMATIONS);
    table.write(&path)?;
    Ok(InteractionAnimationsReport {
        path,
        names: table.by_slice.len(),
        slices: by_asset.len(),
        ambiguous: ambiguous.into_iter().collect(),
    })
}
