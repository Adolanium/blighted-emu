// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool alias-spawners`: the alias spawner file ([`nw_world::alias_spawners`]) from the
//! game paks and the open world file: each capital of the open world whose slice is a spawner that
//! names a vitals row, with that row and what it spawns: its `m_sliceAsset`, else the entries of
//! its `m_aliasAsset` (slice, asset, `Percent`). A slice that is no creature but a spawner of its
//! own gives the slice that it spawns (Observed, build 25810808: `worldevent_ai_memora_panther_01`
//! spawns `pounce_lion_anubianpanther_memora`). An alias the paks do not hold is listed.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::layout::{ALIAS_SPAWNERS, ContentLayout, OPEN_WORLD_LEVEL};
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, AssetKey, paths_of};
use nw_world::WorldFile;
use nw_world::alias_spawners::{AliasSpawner, AliasSpawners, RowSpawner, SpawnLook};
use nw_world::capitals::capital_asset;
use nw_world::level_script::{AssetRef, alias_slices};
use nw_world::prefab_slices::PrefabSlice;
use nw_world::records::Capital;
use nw_world::spawner_slices::SpawnerCreature;

use crate::creature_animations::read_entries;
use crate::error::ToolError;
use crate::source::GameSource;
use crate::world::{WorldBuildError, asset_catalog, stream_of};

/// The `Percent` of the one look of a spawner that names its slice itself.
const WHOLE_PERCENT: u32 = 100;

/// What `alias-spawners` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasSpawnersReport {
    /// The file.
    pub path: PathBuf,
    /// The spawners.
    pub spawners: usize,
    /// Their looks.
    pub entries: usize,
    /// The spawners that name their row.
    pub row_spawners: usize,
    /// The aliases the paks do not hold.
    pub missing_aliases: Vec<String>,
}

/// What `creature`'s spawner spawns: its own slice, or the slice that one spawns in turn
/// (`nested`, by path), else the entries of its alias in `aliases` (by alias path).
fn looks_of(
    creature: &SpawnerCreature,
    nested: &HashMap<String, AssetRef>,
    aliases: &HashMap<String, Vec<SpawnLook>>,
) -> Option<Vec<SpawnLook>> {
    match &creature.slice {
        Some(slice) => {
            let shown = nested.get(&slice.path).unwrap_or(slice);
            Some(vec![SpawnLook {
                slice: shown.path.clone(),
                asset: shown.guid,
                percent: WHOLE_PERCENT,
            }])
        }
        None => aliases.get(&creature.alias.as_ref()?.path).cloned(),
    }
}

/// The spawners of `capitals` whose slice (by asset, in `creatures`) names a vitals row, with
/// their looks ([`looks_of`]), in capital order.
fn alias_spawners_of(
    capitals: &[Capital],
    creatures: &HashMap<AssetKey, SpawnerCreature>,
    nested: &HashMap<String, AssetRef>,
    aliases: &HashMap<String, Vec<SpawnLook>>,
) -> Vec<AliasSpawner> {
    capitals
        .iter()
        .filter_map(|capital| {
            let creature = creatures.get(&capital_asset(&capital.slice_asset_id)?)?;
            if creature.vitals_id.is_empty() {
                return None;
            }
            Some(AliasSpawner {
                capital: capital.position,
                vitals_id: creature.vitals_id.clone(),
                looks: looks_of(creature, nested, aliases)?,
            })
        })
        .collect()
}

/// The spawners of `capitals` whose slice (by asset, in `creatures`) names a vitals row, in
/// capital order.
fn row_spawners_of(
    capitals: &[Capital],
    creatures: &HashMap<AssetKey, SpawnerCreature>,
) -> Vec<RowSpawner> {
    capitals
        .iter()
        .filter_map(|capital| {
            let creature = creatures.get(&capital_asset(&capital.slice_asset_id)?)?;
            (!creature.vitals_id.is_empty()).then(|| RowSpawner {
                capital: capital.position,
                vitals_id: creature.vitals_id.clone(),
            })
        })
        .collect()
}

/// The point spawners of the capital slices of `world` in `source`, by the capitals' asset.
fn spawner_creatures(
    source: &GameSource,
    world: &WorldFile,
) -> Result<HashMap<AssetKey, SpawnerCreature>, ToolError> {
    let wanted: HashSet<AssetKey> = world
        .capitals
        .iter()
        .filter_map(|capital| capital_asset(&capital.slice_asset_id))
        .collect();
    let catalog = asset_catalog(source)?.ok_or_else(|| WorldBuildError::MissingFile {
        level: OPEN_WORLD_LEVEL.to_owned(),
        file: ASSET_CATALOG_ENTRY,
    })?;
    let paths = paths_of(&catalog, &wanted).map_err(WorldBuildError::from)?;
    let assets_by_path: HashMap<&str, AssetKey> = paths
        .iter()
        .map(|(asset, path)| (path.as_str(), *asset))
        .collect();
    let mut creatures = HashMap::new();
    source.for_each_entry(
        |path| assets_by_path.contains_key(path),
        |path, bytes| {
            if let Some(creature) = SpawnerCreature::of(&stream_of(path, &bytes)?) {
                creatures.insert(assets_by_path[path], creature);
            }
            Ok::<(), ToolError>(())
        },
    )?;
    Ok(creatures)
}

/// The slice that each slice of `paths` in `source` spawns, for those that are spawners and no
/// creatures, by path.
fn nested_slices(
    source: &GameSource,
    paths: &HashSet<String>,
) -> Result<HashMap<String, AssetRef>, ToolError> {
    let mut nested = HashMap::new();
    for (path, bytes) in read_entries(source, paths)? {
        let root = stream_of(&path, &bytes)?;
        if PrefabSlice::of(&root).is_none()
            && let Some(slice) = SpawnerCreature::of(&root).and_then(|spawner| spawner.slice)
        {
            nested.insert(path, slice);
        }
    }
    Ok(nested)
}

/// The entries of the aliases `paths` in `source`, by alias path; an alias the paks do not hold
/// is not there.
fn alias_looks(
    source: &GameSource,
    paths: &HashSet<String>,
) -> Result<HashMap<String, Vec<SpawnLook>>, ToolError> {
    read_entries(source, paths)?
        .into_iter()
        .map(|(path, bytes)| {
            let entries = alias_slices(&stream_of(&path, &bytes)?).map_err(|source| {
                ToolError::AliasEntries {
                    path: path.clone(),
                    source,
                }
            })?;
            let looks = entries
                .into_iter()
                .map(|entry| SpawnLook {
                    slice: entry.slice.path,
                    asset: entry.slice.guid,
                    percent: entry.percent,
                })
                .collect();
            Ok((path, looks))
        })
        .collect()
}

/// Writes the alias spawner file of `layout` from `source` and the open world file.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks hold no asset catalog, when the paks, the catalog, a
/// slice, an alias or the world file cannot be read, or the file cannot be written.
pub fn build_alias_spawners(
    source: &GameSource,
    layout: &ContentLayout,
) -> Result<AliasSpawnersReport, ToolError> {
    let world = WorldFile::load(layout, OPEN_WORLD_LEVEL)?;
    let creatures = spawner_creatures(source, &world)?;
    let alias_paths: HashSet<String> = creatures
        .values()
        .filter(|creature| creature.slice.is_none())
        .filter_map(|creature| creature.alias.as_ref().map(|alias| alias.path.clone()))
        .collect();
    let aliases = alias_looks(source, &alias_paths)?;
    let slice_paths: HashSet<String> = creatures
        .values()
        .filter_map(|creature| creature.slice.as_ref().map(|slice| slice.path.clone()))
        .collect();
    let nested = nested_slices(source, &slice_paths)?;
    let missing_aliases: BTreeSet<String> = alias_paths
        .into_iter()
        .filter(|path| !aliases.contains_key(path))
        .collect();
    let table = AliasSpawners {
        level: OPEN_WORLD_LEVEL.to_owned(),
        spawners: alias_spawners_of(&world.capitals, &creatures, &nested, &aliases),
        row_spawners: row_spawners_of(&world.capitals, &creatures),
    };
    let path = layout.file(ALIAS_SPAWNERS);
    table.write(&path)?;
    Ok(AliasSpawnersReport {
        path,
        spawners: table.spawners.len(),
        entries: table
            .spawners
            .iter()
            .map(|spawner| spawner.looks.len())
            .sum(),
        row_spawners: table.row_spawners.len(),
        missing_aliases: missing_aliases.into_iter().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALIAS: &str =
        "slices/characters/alias/alias_base_damned_villager_axethrower_m-f.aliasasset";
    const ROW: &str = "Damned_Villager_AxeThrower_M-F_25";

    fn capital(asset: &str, position: [f32; 3]) -> Capital {
        Capital {
            position,
            slice_asset_id: asset.to_owned(),
            ..Capital::default()
        }
    }

    fn reference(path: &str) -> AssetRef {
        AssetRef {
            guid: [1; 16],
            path: path.to_owned(),
        }
    }

    fn look(slice: &str) -> SpawnLook {
        SpawnLook {
            slice: slice.to_owned(),
            asset: [2; 16],
            percent: 100,
        }
    }

    #[test]
    fn a_spawner_shows_its_own_slice_else_the_entries_of_its_alias() {
        let by_alias = "{3D51B368-7E53-5FF9-AF51-58FD8602F34B}:2";
        let by_slice = "{4E62C479-8F64-6AA0-B062-69AE9713A45C}:2";
        let by_one_entry = "{5F73D58A-9A75-7BB1-C173-7ABFA824B56D}:2";
        let without_row = "{6084E69B-AB86-8CC2-D284-8BC0B935C67E}:2";
        let one_entry = "slices/characters/alias/alias_base_barbary_lion.aliasasset";
        let creature = |slice: Option<&str>, alias: &str| SpawnerCreature {
            buckets: None,
            vitals_id: ROW.to_owned(),
            slice: slice.map(reference),
            alias: Some(reference(alias)),
        };
        let key = |asset: &str| capital_asset(asset).expect("asset");
        let creatures = HashMap::from([
            (key(by_alias), creature(None, ALIAS)),
            (
                key(by_slice),
                creature(
                    Some("slices/characters/damned_villager_axethrower.dynamicslice"),
                    ALIAS,
                ),
            ),
            (key(by_one_entry), creature(None, one_entry)),
            (
                key(without_row),
                SpawnerCreature {
                    vitals_id: String::new(),
                    ..creature(None, ALIAS)
                },
            ),
        ]);
        let looks = vec![
            look("slices/characters/damned_villager_axethrower.dynamicslice"),
            look("slices/characters/damned_villager_axethrower_female.dynamicslice"),
        ];
        let lion = vec![look("slices/characters/barbary_lion.dynamicslice")];
        let aliases = HashMap::from([
            (ALIAS.to_owned(), looks.clone()),
            (one_entry.to_owned(), lion.clone()),
        ]);
        let place = [100.25, 200.5, 30.75];
        let capitals = vec![
            capital(by_slice, [1.0, 2.0, 3.0]),
            capital(by_alias, place),
            capital(by_one_entry, [4.0, 5.0, 6.0]),
            capital(without_row, [5.0, 6.0, 7.0]),
            capital("not an asset", [7.0, 8.0, 9.0]),
        ];
        let spawner = |capital, looks| AliasSpawner {
            capital,
            vitals_id: ROW.to_owned(),
            looks,
        };
        let own = SpawnLook {
            asset: [1; 16],
            ..looks[0].clone()
        };
        assert_eq!(
            alias_spawners_of(&capitals, &creatures, &HashMap::new(), &aliases),
            [
                spawner([1.0, 2.0, 3.0], vec![own]),
                spawner(place, looks),
                spawner([4.0, 5.0, 6.0], lion),
            ]
        );
        const NESTED: &str = "slices/characters/nested_axethrower.dynamicslice";
        let nested = HashMap::from([(
            "slices/characters/damned_villager_axethrower.dynamicslice".to_owned(),
            reference(NESTED),
        )]);
        let spawners = alias_spawners_of(&capitals[..1], &creatures, &nested, &aliases);
        assert_eq!(spawners[0].looks[0].slice, NESTED);
    }

    #[test]
    fn every_capital_whose_spawner_names_a_row_is_a_row_spawner() {
        let named = "{3D51B368-7E53-5FF9-AF51-58FD8602F34B}:2";
        let unnamed = "{4E62C479-8F64-6AA0-B062-69AE9713A45C}:2";
        let key = |asset: &str| capital_asset(asset).expect("asset");
        let creatures = HashMap::from([
            (
                key(named),
                SpawnerCreature {
                    buckets: None,
                    vitals_id: ROW.to_owned(),
                    slice: Some(reference(
                        "slices/characters/damned_villager_axethrower.dynamicslice",
                    )),
                    alias: None,
                },
            ),
            (
                key(unnamed),
                SpawnerCreature {
                    buckets: None,
                    vitals_id: String::new(),
                    slice: None,
                    alias: Some(reference(ALIAS)),
                },
            ),
        ]);
        let place = [100.25, 200.5, 30.75];
        let capitals = vec![
            capital(unnamed, [1.0, 2.0, 3.0]),
            capital(named, place),
            capital("not an asset", [7.0, 8.0, 9.0]),
        ];
        assert_eq!(
            row_spawners_of(&capitals, &creatures),
            vec![RowSpawner {
                capital: place,
                vitals_id: ROW.to_owned(),
            }]
        );
    }
}
