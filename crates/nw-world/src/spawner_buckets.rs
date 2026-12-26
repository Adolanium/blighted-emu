// SPDX-License-Identifier: AGPL-3.0-or-later
//! The buff buckets of the point spawner slices (`mobs/spawner-buckets.json`, written by
//! `content-tool spawner-buckets`, read by the sims): each spawner slice whose spawner gives its
//! mob buckets ([`SpawnerBuckets`]), with the vitals row it gives.
//!
//! The level lists the mob of a spawner as a vitals spawn on the spawner's place, so the spawner
//! slice on a spawn's place that names the spawn's row gives the spawn its buckets.
//!
//! A slice is its GUID and its sub id. Observed (data, build 25810808): the generated spawner
//! slices of one `coatgen/` folder share one GUID, and their capitals name them by sub id.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nw_content::buff_buckets::SpawnerBuckets;
use nw_content::layout::{ContentLayout, SPAWNER_BUCKETS, write_atomic};
use nw_formats::asset_catalog::AssetKey;
use nw_formats::objectstream::lowercase_crc32;
use serde::{Deserialize, Serialize};

use crate::alias_spawners::{PlacedSlices, SpawnKey, key_of};
use crate::records::{Capital, ChildSlice, VitalsSpawn};
use crate::slice_data::GUID_LEN;

/// One point spawner that gives its mob buckets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketSpawner {
    /// The asset GUID of its slice.
    pub asset: [u8; GUID_LEN],
    /// The sub id of its slice.
    pub sub_id: u32,
    /// The vitals row it gives its mob.
    pub vitals_id: String,
    /// The buckets.
    pub buckets: SpawnerBuckets,
}

/// Why the file cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum SpawnerBucketsError {
    /// The file cannot be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not a list of spawners.
    #[error("{path}: {source}")]
    Json {
        /// The file.
        path: PathBuf,
        /// Why.
        source: serde_json::Error,
    },
}

/// Reads the spawners of `layout`.
///
/// # Errors
///
/// Returns [`SpawnerBucketsError`] when the file is missing, cannot be read or is not a list of
/// spawners.
pub fn load(layout: &ContentLayout) -> Result<Vec<BucketSpawner>, SpawnerBucketsError> {
    let path = layout.file(SPAWNER_BUCKETS);
    let bytes = std::fs::read(&path).map_err(|source| SpawnerBucketsError::Io {
        path: path.clone(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|source| SpawnerBucketsError::Json { path, source })
}

/// Writes `spawners` to `path`.
///
/// # Errors
///
/// Returns [`SpawnerBucketsError`] when a value or the file cannot be written.
pub fn write(spawners: &[BucketSpawner], path: &Path) -> Result<(), SpawnerBucketsError> {
    let text =
        serde_json::to_string_pretty(spawners).map_err(|source| SpawnerBucketsError::Json {
            path: path.to_path_buf(),
            source,
        })?;
    write_atomic(path, text.as_bytes()).map_err(|source| SpawnerBucketsError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// The buckets of the vitals spawns of a level.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnBuckets {
    by_spawn: HashMap<SpawnKey, SpawnerBuckets>,
}

impl SpawnBuckets {
    /// The buckets of each spawn of `vitals` on whose place a capital of `capitals`, else a slice
    /// of `children` (a slice a capital's slice places inside it), is a spawner of `spawners`
    /// that names the spawn's row.
    pub fn of(
        spawners: &[BucketSpawner],
        vitals: &[VitalsSpawn],
        capitals: &[Capital],
        children: &[ChildSlice],
    ) -> Self {
        let by_slice: HashMap<(AssetKey, u32), &SpawnerBuckets> = spawners
            .iter()
            .map(|spawner| {
                let row = lowercase_crc32(&spawner.vitals_id);
                (((spawner.asset, spawner.sub_id), row), &spawner.buckets)
            })
            .collect();
        let capitals = PlacedSlices::of_capitals(capitals);
        let children = PlacedSlices::of_children(children);
        let by_spawn = vitals
            .iter()
            .filter_map(|spawn| {
                let gives = |asset| by_slice.contains_key(&(asset, spawn.vitals_id));
                let (_, asset) = capitals
                    .on(&spawn.position, gives)
                    .or_else(|| children.on(&spawn.position, gives))?;
                let buckets = by_slice[&(asset, spawn.vitals_id)];
                Some((key_of(spawn), buckets.clone()))
            })
            .collect();
        Self { by_spawn }
    }

    /// The buckets of the spawner of `spawn`.
    pub fn get(&self, spawn: &VitalsSpawn) -> Option<&SpawnerBuckets> {
        self.by_spawn.get(&key_of(spawn))
    }

    /// The spawns with buckets.
    pub fn len(&self) -> usize {
        self.by_spawn.len()
    }

    /// Whether no spawn has buckets.
    pub fn is_empty(&self) -> bool {
        self.by_spawn.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::asset_catalog::SLICE_SUB_ID;

    use super::*;

    const SPAWNER: [u8; GUID_LEN] = [7; GUID_LEN];
    const ROW: &str = "Test_Bear";
    const PLACE: [f32; 3] = [10.0, 20.0, 30.0];

    fn spawn(row: &str, position: [f32; 3]) -> VitalsSpawn {
        VitalsSpawn {
            vitals_id: lowercase_crc32(row),
            position,
            ..VitalsSpawn::default()
        }
    }

    #[test]
    fn a_spawn_on_a_spawner_of_its_row_has_its_buckets() {
        let buckets = SpawnerBuckets {
            ids: vec!["TestBuffs".to_owned()],
            replaces_own: true,
        };
        let spawners = [BucketSpawner {
            asset: SPAWNER,
            sub_id: SLICE_SUB_ID,
            vitals_id: ROW.to_owned(),
            buckets: buckets.clone(),
        }];
        let children = [ChildSlice {
            slice: "slices/spawner.dynamicslice".to_owned(),
            asset: SPAWNER,
            position: PLACE,
        }];
        let vitals = [
            spawn(ROW, PLACE),
            spawn("Other_Bear", PLACE),
            spawn(ROW, [50.0, 20.0, 30.0]),
        ];
        let found = SpawnBuckets::of(&spawners, &vitals, &[], &children);
        assert_eq!(found.len(), 1);
        assert_eq!(found.get(&vitals[0]), Some(&buckets));
    }

    /// Two generated spawners of one folder share their GUID and give one row other buckets, as
    /// `coatgen/4be42497/pointspawner_bear_elemental_*` do (data, build 25810808).
    #[test]
    fn two_spawners_of_one_guid_give_each_spawn_its_own_buckets() {
        const SUB_IDS: [u32; 3] = [0x3b1a_5f02, 0x7c44_0e91, 0x7c44_0e92];
        let buckets = |id: &str| SpawnerBuckets {
            ids: vec![id.to_owned()],
            replaces_own: false,
        };
        let given = [buckets("AIDamageBuff"), buckets("AIArmorBuff")];
        let spawners: Vec<BucketSpawner> = SUB_IDS
            .iter()
            .zip(&given)
            .map(|(sub_id, buckets)| BucketSpawner {
                asset: SPAWNER,
                sub_id: *sub_id,
                vitals_id: ROW.to_owned(),
                buckets: buckets.clone(),
            })
            .collect();
        let digits: String = SPAWNER.iter().map(|byte| format!("{byte:02X}")).collect();
        let places = [PLACE, [50.0, 20.0, 30.0], [90.0, 20.0, 30.0]];
        let capitals: Vec<Capital> = SUB_IDS
            .iter()
            .zip(places)
            .map(|(sub_id, position)| Capital {
                position,
                slice_asset_id: format!("{{{digits}}}:{sub_id:x}"),
                ..Capital::default()
            })
            .collect();
        let vitals = places.map(|place| spawn(ROW, place));

        let found = SpawnBuckets::of(&spawners, &vitals, &capitals, &[]);

        assert_eq!(found.get(&vitals[0]), Some(&given[0]));
        assert_eq!(found.get(&vitals[1]), Some(&given[1]));
        assert_eq!(found.get(&vitals[2]), None, "a spawner without buckets");
    }

    #[test]
    fn a_file_without_sub_ids_does_not_read() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "1");
        let spawner = BucketSpawner {
            asset: SPAWNER,
            sub_id: SLICE_SUB_ID,
            vitals_id: ROW.to_owned(),
            buckets: SpawnerBuckets::default(),
        };
        let path = layout.file(SPAWNER_BUCKETS);
        write(&[spawner], &path).expect("write");
        let mut old: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
        old[0].as_object_mut().expect("spawner").remove("sub_id");
        std::fs::write(&path, old.to_string()).expect("write");
        let error = load(&layout).expect_err("an old file").to_string();
        assert!(error.contains("sub_id"), "{error}");
    }

    #[test]
    fn the_file_reads_back_as_written() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "1");
        let spawners = vec![BucketSpawner {
            asset: SPAWNER,
            sub_id: SLICE_SUB_ID,
            vitals_id: ROW.to_owned(),
            buckets: SpawnerBuckets::default(),
        }];
        write(&spawners, &layout.file(SPAWNER_BUCKETS)).expect("write");
        assert_eq!(load(&layout).expect("read"), spawners);
    }
}
