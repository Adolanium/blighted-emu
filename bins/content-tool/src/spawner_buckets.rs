// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool spawner-buckets`: the point spawner slices that give their mob buff buckets
//! ([`nw_world::spawner_buckets`]), from the game paks. A spawner without an asset in the
//! catalog is left out and counted.

use std::path::PathBuf;

use nw_content::layout::{ContentLayout, SPAWNER_BUCKETS};
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, slice_assets_in};
use nw_world::spawner_buckets::{BucketSpawner, write};
use nw_world::spawner_slices::SpawnerCreature;

use crate::creature_animations::{DYNAMIC_SLICE_PAK_SUFFIX, object_root};
use crate::error::ToolError;
use crate::source::GameSource;
use crate::world::{WorldBuildError, asset_catalog};

/// The folder part that every slice of the paks has.
const ANY_FOLDER: &str = "";

/// What `spawner-buckets` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnerBucketsReport {
    /// The file.
    pub path: PathBuf,
    /// The spawners.
    pub spawners: usize,
    /// Those whose buckets replace the ones of the vitals row.
    pub replacing: usize,
    /// The slices with such a spawner that the catalog does not hold.
    pub uncatalogued: Vec<String>,
}

/// Writes the spawner bucket file of `layout` from the slices of `source`.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks hold no asset catalog, when the paks or the catalog
/// cannot be read, or the file cannot be written.
pub fn build_spawner_buckets(
    source: &GameSource,
    layout: &ContentLayout,
) -> Result<SpawnerBucketsReport, ToolError> {
    let catalog = asset_catalog(source)?.ok_or_else(|| WorldBuildError::MissingFile {
        level: ANY_FOLDER.to_owned(),
        file: ASSET_CATALOG_ENTRY,
    })?;
    let assets = slice_assets_in(&catalog, ANY_FOLDER).map_err(WorldBuildError::from)?;
    let mut spawners = Vec::new();
    let mut uncatalogued = Vec::new();
    source.for_each_entry(
        |path| path.ends_with(DYNAMIC_SLICE_PAK_SUFFIX),
        |path, bytes| {
            let Some(root) = object_root(&bytes) else {
                return Ok::<(), ToolError>(());
            };
            for creature in SpawnerCreature::all_of(&root) {
                let Some(buckets) = creature.buckets else {
                    continue;
                };
                match assets.get(path) {
                    Some(&(asset, _)) => spawners.push(BucketSpawner {
                        asset,
                        vitals_id: creature.vitals_id,
                        buckets,
                    }),
                    None => uncatalogued.push(path.to_owned()),
                }
            }
            Ok(())
        },
    )?;
    spawners.sort_by(|a, b| (a.asset, &a.vitals_id).cmp(&(b.asset, &b.vitals_id)));
    spawners.dedup_by(|a, b| (a.asset, &a.vitals_id) == (b.asset, &b.vitals_id));
    let path = layout.file(SPAWNER_BUCKETS);
    write(&spawners, &path)?;
    Ok(SpawnerBucketsReport {
        path,
        spawners: spawners.len(),
        replacing: spawners
            .iter()
            .filter(|spawner| spawner.buckets.replaces_own)
            .count(),
        uncatalogued,
    })
}
