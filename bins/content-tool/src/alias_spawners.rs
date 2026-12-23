// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool alias-spawners`: the alias spawner file ([`nw_world::alias_spawners`]) from the
//! game paks and the open world file: each capital of the open world whose slice is a point
//! spawner without an `m_sliceAsset` and with an `m_aliasAsset` of more than one entry, with the
//! spawner's vitals row and the alias's entries (slice, asset, `Percent`); and every capital
//! whose point spawner names a vitals row, with that row. An alias the paks do not hold is
//! listed.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::layout::{ALIAS_SPAWNERS, ContentLayout, OPEN_WORLD_LEVEL};
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, AssetKey, paths_of};
use nw_world::WorldFile;
use nw_world::alias_spawners::{AliasSpawner, AliasSpawners, RowSpawner, SpawnLook};
use nw_world::capitals::capital_asset;
use nw_world::level_script::alias_slices;
use nw_world::records::Capital;
use nw_world::spawner_slices::SpawnerCreature;

use crate::creature_animations::read_entries;
use crate::error::ToolError;
use crate::source::GameSource;
use crate::world::{WorldBuildError, asset_catalog, stream_of};

/// The fewest entries of an alias whose spawner the file holds: an alias of one entry gives its
/// spawner one look, which the mob prefab table already gives the row.
const MIN_ALIAS_ENTRIES: usize = 2;

/// What `alias-spawners` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasSpawnersReport {
    /// The file.
    pub path: PathBuf,
    /// The spawners.
    pub spawners: usize,
    /// Their alias entries.
    pub entries: usize,
    /// The spawners that name their row.
    pub row_spawners: usize,
    /// The aliases the paks do not hold.
    pub missing_aliases: Vec<String>,
}

/// The spawners of `capitals` whose slice (by asset, in `creatures`) spawns by an alias of
/// [`MIN_ALIAS_ENTRIES`] or more entries in `aliases` (by alias path), in capital order.
fn alias_spawners_of(
    capitals: &[Capital],
    creatures: &HashMap<AssetKey, SpawnerCreature>,
    aliases: &HashMap<String, Vec<SpawnLook>>,
) -> Vec<AliasSpawner> {
    capitals
        .iter()
        .filter_map(|capital| {
            let creature = creatures.get(&capital_asset(&capital.slice_asset_id)?)?;
            if creature.slice.is_some() {
                return None;
            }
            let looks = aliases.get(&creature.alias.as_ref()?.path)?;
            (looks.len() >= MIN_ALIAS_ENTRIES).then(|| AliasSpawner {
                capital: capital.position,
                vitals_id: creature.vitals_id.clone(),
                looks: looks.clone(),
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
    let missing_aliases: BTreeSet<String> = alias_paths
        .into_iter()
        .filter(|path| !aliases.contains_key(path))
        .collect();
    let table = AliasSpawners {
        level: OPEN_WORLD_LEVEL.to_owned(),
        spawners: alias_spawners_of(&world.capitals, &creatures, &aliases),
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
    use nw_world::level_script::AssetRef;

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
    fn only_capitals_that_spawn_by_an_alias_of_several_entries_are_alias_spawners() {
        let by_alias = "{3D51B368-7E53-5FF9-AF51-58FD8602F34B}:2";
        let by_slice = "{4E62C479-8F64-6AA0-B062-69AE9713A45C}:2";
        let by_one_entry = "{5F73D58A-9A75-7BB1-C173-7ABFA824B56D}:2";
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
        ]);
        let looks = vec![
            look("slices/characters/damned_villager_axethrower.dynamicslice"),
            look("slices/characters/damned_villager_axethrower_female.dynamicslice"),
        ];
        let aliases = HashMap::from([
            (ALIAS.to_owned(), looks.clone()),
            (
                one_entry.to_owned(),
                vec![look("slices/characters/barbary_lion.dynamicslice")],
            ),
        ]);
        let place = [100.25, 200.5, 30.75];
        let capitals = vec![
            capital(by_slice, [1.0, 2.0, 3.0]),
            capital(by_alias, place),
            capital(by_one_entry, [4.0, 5.0, 6.0]),
            capital("not an asset", [7.0, 8.0, 9.0]),
        ];
        assert_eq!(
            alias_spawners_of(&capitals, &creatures, &aliases),
            vec![AliasSpawner {
                capital: place,
                vitals_id: ROW.to_owned(),
                looks,
            }]
        );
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
