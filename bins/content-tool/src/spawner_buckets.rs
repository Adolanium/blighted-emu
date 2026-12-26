// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool spawner-buckets`: the point spawner slices that give their mob buff buckets
//! ([`nw_world::spawner_buckets`]), from the game paks, each by its full asset id (GUID and sub
//! id). A spawner without an asset in the catalog is left out and counted.

use std::path::PathBuf;

use nw_content::layout::{ContentLayout, SPAWNER_BUCKETS};
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, AssetKey, all_slice_assets};
use nw_world::spawner_buckets::{BucketSpawner, write};
use nw_world::spawner_slices::SpawnerCreature;

use crate::creature_animations::{DYNAMIC_SLICE_PAK_SUFFIX, object_root};
use crate::error::ToolError;
use crate::source::GameSource;
use crate::world::{WorldBuildError, asset_catalog};

/// The level of the missing catalog error: the catalog belongs to no level.
const NO_LEVEL: &str = "";

/// What tells one spawner of the file from another: its asset id and the row it gives.
fn key_of(spawner: &BucketSpawner) -> (AssetKey, &str) {
    ((spawner.asset, spawner.sub_id), &spawner.vitals_id)
}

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
        level: NO_LEVEL.to_owned(),
        file: ASSET_CATALOG_ENTRY,
    })?;
    let assets = all_slice_assets(&catalog).map_err(WorldBuildError::from)?;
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
                    Some(&(asset, sub_id)) => spawners.push(BucketSpawner {
                        asset,
                        sub_id,
                        vitals_id: creature.vitals_id,
                        buckets,
                    }),
                    None => uncatalogued.push(path.to_owned()),
                }
            }
            Ok(())
        },
    )?;
    spawners.sort_by(|a, b| key_of(a).cmp(&key_of(b)));
    spawners.dedup_by(|a, b| key_of(a) == key_of(b));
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
