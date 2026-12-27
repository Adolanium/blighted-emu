// SPDX-License-Identifier: AGPL-3.0-or-later
//! The alias point spawners of the open world (`open-world/alias-spawners.json`, written by
//! `content-tool alias-spawners`, read by the open world sims): each spawner capital that names the
//! vitals row of its mob, with that row and the creature slices it may spawn: its own slice, or
//! the entries of its alias asset (slice, asset, `Percent`).
//!
//! A row can have more than one slice in the mob prefab table, so a spawner with one slice needs
//! its look here too. Inferred: its mob shows the slice that it names.
//!
//! The level metadata lists a spawner with an alias once per alias entry: as many vitals spawns
//! of the spawner's row as its alias has entries, all on the capital's place. Retail keeps one
//! mob alive per spawner, shown as one of the entries' slices, picked anew at each spawn.
//!
//! Observed (data, build 25810808, open world): 1,144 point spawner capitals with an alias of
//! more than one entry stand on as many vitals spawns of their row as the alias has entries
//! (1,088 of 2 entries, 19 of 3, 1 of 6, 36 of 7); for example a `pointspawner_1wp_stand`
//! capital names the row `Damned_Villager_AxeThrower_M-F_25` and
//! `alias_base_damned_villager_axethrower_m-f`
//! (`damned_villager_axethrower` and `damned_villager_axethrower_female`, `Percent` 100 each),
//! and the level lists two spawns of that row there.
//!
//! Observed (retail captures, 1,221 ledgers): at 377 places where the level lists one row more
//! than once, a retail mob card stood within 1 m; at 374 of them never more than one mob stood
//! there at a time (at the 3 others, mobs of nearby spawners walked through in a fight). The mob
//! prefab table holds both slices of the row above, seen 91 and 92 times. After a death the next
//! mob of 8 such spawners showed the other slice 4 times and the same one 4 times.
//!
//! The level also lists, on the place of some point spawners that name their row, a spawn of
//! another row beside the spawner's own: 64 spawns on the open world (data, build 25810808), for
//! example `Legion_Damned_Hound_ELITE` with `Legion_Desert_Coyote_ELITE` on a
//! `pointspawner_1wp_stand` capital that names the coyote. Observed (retail captures, 1,256
//! ledgers): at 17 of the 18 such places a player passed, retail showed the spawner's own row
//! alone there (ledger 1236 at (5377.5, 7227.3): the coyote at 0.1 m four times, no hound); 3
//! of the 17 other-row spawns had a card of their row within 10 m.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nw_content::layout::{ALIAS_SPAWNERS, ContentLayout, write_atomic};
use nw_formats::asset_catalog::{AssetKey, SLICE_SUB_ID};
use nw_formats::objectstream::lowercase_crc32;
use serde::{Deserialize, Serialize};

use crate::capitals::capital_asset;
use crate::child_slices::{PlacedGroup, stand_groups};
use crate::records::{Capital, ChildSlice, Position, VitalsSpawn, WorldFile};
use crate::slice_data::GUID_LEN;

/// The largest difference on each axis between a spawner capital and the level's vitals spawns
/// of it, m (Observed: 0 on the beach's graze and patrol spawners and on every alias spawner of
/// the open world; a float's rounding).
pub const SPAWN_ON_CAPITAL_M: f32 = 0.01;

/// One entry of a spawner's alias: a creature slice it may spawn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnLook {
    /// The pak path of the creature slice.
    pub slice: String,
    /// Its asset GUID: the asset of the mob's spawn card.
    pub asset: [u8; GUID_LEN],
    /// The entry's `Percent`: its weight in the pick.
    pub percent: u32,
}

/// One spawner of the open world with the slices it may spawn.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AliasSpawner {
    /// The world place of its capital.
    pub capital: Position,
    /// The vitals row it gives its mob.
    pub vitals_id: String,
    /// The slices it may spawn: its own, or its alias's entries in their order.
    pub looks: Vec<SpawnLook>,
}

/// One point spawner of the open world that names the vitals row of its mob.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RowSpawner {
    /// The world place of its capital.
    pub capital: Position,
    /// The vitals row it gives its mob.
    pub vitals_id: String,
}

/// The spawners of one level that name the row of their mob.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AliasSpawners {
    /// The level folder they stand in.
    pub level: String,
    /// The spawners, in capital order.
    pub spawners: Vec<AliasSpawner>,
    /// Every point spawner that names its row, alias or not, in capital order
    /// ([`other_row_spawns`]); none in a file written before they were listed.
    #[serde(default)]
    pub row_spawners: Vec<RowSpawner>,
    /// The mobs that the creatures of the spawners keep around them
    /// ([`crate::child_slices::Companions`]); none in a file written before they were listed.
    #[serde(default)]
    pub groups: Vec<PlacedGroup>,
}

/// Why the file cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum AliasSpawnersError {
    /// The file cannot be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not alias spawners.
    #[error("{path}: {source}")]
    Json {
        /// The file.
        path: PathBuf,
        /// Why.
        source: serde_json::Error,
    },
}

impl AliasSpawners {
    /// Stands the mobs of the groups at their places in `world` ([`stand_groups`]) and gives the
    /// number of spawns added; none in another level than the spawners'.
    pub fn stand_groups_in(&self, world: &mut WorldFile) -> usize {
        let listed = world.vitals.len();
        let groups = self.groups_in(&world.level.name);
        stand_groups(world, groups);
        world.vitals.len() - listed
    }

    /// The groups of level `level`; none in another level than the spawners'.
    pub fn groups_in(&self, level: &str) -> &[PlacedGroup] {
        if self.level == level {
            &self.groups
        } else {
            &[]
        }
    }

    /// Reads the file of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`AliasSpawnersError`] when the file is missing, cannot be read or is not alias
    /// spawners.
    pub fn load(layout: &ContentLayout) -> Result<Self, AliasSpawnersError> {
        let path = layout.file(ALIAS_SPAWNERS);
        let bytes = std::fs::read(&path).map_err(|source| AliasSpawnersError::Io {
            path: path.clone(),
            source,
        })?;
        serde_json::from_slice(&bytes).map_err(|source| AliasSpawnersError::Json { path, source })
    }

    /// Writes the file to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`AliasSpawnersError`] when a value cannot be written or the file cannot be.
    pub fn write(&self, path: &Path) -> Result<(), AliasSpawnersError> {
        let text =
            serde_json::to_string_pretty(self).map_err(|source| AliasSpawnersError::Json {
                path: path.to_path_buf(),
                source,
            })?;
        write_atomic(path, text.as_bytes()).map_err(|source| AliasSpawnersError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// The metre square that holds `position`.
#[allow(clippy::cast_possible_truncation, reason = "world metres")]
pub(crate) fn cell_of(position: &Position) -> [i32; 2] {
    [position[0].floor() as i32, position[1].floor() as i32]
}

/// The weight of the one look a placed slice gives the spawn on its place
/// ([`SpawnLooks::add_placed_looks`]).
const PLACED_LOOK_PERCENT: u32 = 100;

/// The squares next to a square, and itself: a place within [`SPAWN_ON_CAPITAL_M`] of a spawn
/// may lie in the next square.
pub(crate) const NEXT_CELLS: [i32; 3] = [-1, 0, 1];

/// A placed slice: its place, pak path and asset id.
type PlacedSlice<'a> = (Position, &'a str, AssetKey);

/// Placed slices by the metre square of their place, in their order.
pub(crate) struct PlacedSlices<'a> {
    by_cell: HashMap<[i32; 2], Vec<PlacedSlice<'a>>>,
}

impl<'a> PlacedSlices<'a> {
    fn of(slices: impl Iterator<Item = PlacedSlice<'a>>) -> Self {
        let mut by_cell: HashMap<[i32; 2], Vec<PlacedSlice<'a>>> = HashMap::new();
        for slice in slices {
            by_cell.entry(cell_of(&slice.0)).or_default().push(slice);
        }
        Self { by_cell }
    }

    /// The slices of `capitals`.
    pub(crate) fn of_capitals(capitals: &'a [Capital]) -> Self {
        Self::of(capitals.iter().filter_map(|capital| {
            let asset = capital_asset(&capital.slice_asset_id)?;
            Some((capital.position, capital.slice_name.as_str(), asset))
        }))
    }

    /// The slices `children`, which the capitals' slices place: a spawner names a slice outside
    /// `coatgen/`, whose sub id is [`SLICE_SUB_ID`].
    pub(crate) fn of_children(children: &'a [ChildSlice]) -> Self {
        Self::of(children.iter().map(|child| {
            (
                child.position,
                child.slice.as_str(),
                (child.asset, SLICE_SUB_ID),
            )
        }))
    }

    /// The first slice on `place` whose asset id `shows` holds for.
    pub(crate) fn on(
        &self,
        place: &Position,
        shows: impl Fn(AssetKey) -> bool,
    ) -> Option<(&'a str, AssetKey)> {
        let [x, y] = cell_of(place);
        NEXT_CELLS
            .iter()
            .flat_map(|dx| NEXT_CELLS.iter().map(move |dy| [x + dx, y + dy]))
            .filter_map(|cell| self.by_cell.get(&cell))
            .flatten()
            .find(|(at, _, asset)| on_place(place, at) && shows(*asset))
            .map(|(_, slice, asset)| (*slice, *asset))
    }
}

/// A vitals spawn as a key: its vitals id and the bits of its place.
pub(crate) type SpawnKey = (u32, [u32; 3]);

pub(crate) fn key_of(spawn: &VitalsSpawn) -> SpawnKey {
    (spawn.vitals_id, spawn.position.map(f32::to_bits))
}

/// The level's vitals spawns with the alias spawners of one level laid over them: of the spawns
/// that stand for one spawner's alias entries, the first stays and carries the entries as its
/// looks, and the others go.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnLooks {
    /// The indexes of the spawns that go.
    dropped: HashSet<usize>,
    /// The looks of each spawn that stays for an alias spawner.
    by_spawn: HashMap<SpawnKey, Vec<SpawnLook>>,
    /// The spawners whose spawns did not stand as one per entry, left as they are.
    unmatched: usize,
}

impl SpawnLooks {
    /// The alias spawners of `spawners` laid over `vitals`, the vitals spawns of level `level`;
    /// none for another level. A spawner whose capital does not stand on exactly one spawn of its
    /// row per alias entry is left as it is and counted ([`SpawnLooks::unmatched`]).
    pub fn of(spawners: &AliasSpawners, level: &str, vitals: &[VitalsSpawn]) -> Self {
        let mut looks = Self::default();
        if spawners.level != level {
            return looks;
        }
        let mut by_row: HashMap<u32, Vec<usize>> = HashMap::new();
        for (index, spawn) in vitals.iter().enumerate() {
            by_row.entry(spawn.vitals_id).or_default().push(index);
        }
        for spawner in &spawners.spawners {
            let row = lowercase_crc32(&spawner.vitals_id);
            let on_capital: Vec<usize> = by_row
                .get(&row)
                .into_iter()
                .flatten()
                .copied()
                .filter(|index| on_place(&vitals[*index].position, &spawner.capital))
                .collect();
            let Some((&kept, others)) = on_capital.split_first() else {
                looks.unmatched += 1;
                continue;
            };
            if on_capital.len() != spawner.looks.len() {
                looks.unmatched += 1;
                continue;
            }
            looks.dropped.extend(others);
            looks
                .by_spawn
                .insert(key_of(&vitals[kept]), spawner.looks.clone());
        }
        looks
    }

    /// Gives each spawn of `vitals` that stays without a look of its own the slice placed on its
    /// place ([`SPAWN_ON_CAPITAL_M`]) whose asset can show its vitals id (`has_look`): first the
    /// slice of a capital of `capitals`, else a slice of `children` (a slice a capital's slice
    /// places inside it, in their order); returns the spawns that got one. The level lists a
    /// slice placed with its own vitals row (a hazard, a beam, a creature without a spawner) as a
    /// vitals spawn on its place, and the vitals id alone does not say which slice. Observed
    /// (data, build 25810808): the open world lists 126 `Structure_LaserBeam` spawns, and the mob
    /// prefab table holds that row with 10 slices of its own.
    pub fn add_placed_looks(
        &mut self,
        vitals: &[VitalsSpawn],
        capitals: &[Capital],
        children: &[ChildSlice],
        has_look: impl Fn(u32, [u8; GUID_LEN]) -> bool,
    ) -> usize {
        let capital_slices = PlacedSlices::of_capitals(capitals);
        let child_slices = PlacedSlices::of_children(children);
        let mut added = 0;
        for (index, spawn) in vitals.iter().enumerate() {
            if self.dropped.contains(&index) || self.by_spawn.contains_key(&key_of(spawn)) {
                continue;
            }
            // A creature slice has sub id 2; a generated spawner slice shares its GUID with others.
            let shows = |(asset, sub_id): AssetKey| {
                sub_id == SLICE_SUB_ID && has_look(spawn.vitals_id, asset)
            };
            let Some((slice, (asset, _))) = capital_slices
                .on(&spawn.position, shows)
                .or_else(|| child_slices.on(&spawn.position, shows))
            else {
                continue;
            };
            self.by_spawn.insert(
                key_of(spawn),
                vec![SpawnLook {
                    slice: slice.to_owned(),
                    asset,
                    percent: PLACED_LOOK_PERCENT,
                }],
            );
            added += 1;
        }
        added
    }

    /// Drops the vitals spawns of `indexes` too (the unpicked choices of the random encounter
    /// masters, [`crate::random_encounters`]).
    pub fn drop_spawns(&mut self, indexes: impl IntoIterator<Item = usize>) {
        self.dropped.extend(indexes);
    }

    /// The items of `items` (one per vitals spawn, in spawn order) whose spawns stay.
    pub fn kept<T: Clone>(&self, items: &[T]) -> Vec<T> {
        items
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.dropped.contains(index))
            .map(|(_, item)| item.clone())
            .collect()
    }

    /// The looks of spawn `spawn`, when it stays for an alias spawner.
    pub fn looks(&self, spawn: &VitalsSpawn) -> Option<&[SpawnLook]> {
        self.by_spawn.get(&key_of(spawn)).map(Vec::as_slice)
    }

    /// The spawns that stay for an alias spawner.
    pub fn merged(&self) -> usize {
        self.by_spawn.len()
    }

    /// The spawns that go.
    pub fn dropped(&self) -> usize {
        self.dropped.len()
    }

    /// The spawners left as they are.
    pub const fn unmatched(&self) -> usize {
        self.unmatched
    }
}

/// The indexes of the vitals spawns of `vitals` (of level `level`) that stand on the place of a
/// row spawner of `spawners` with a row that no spawner on that place names, while a spawn of a
/// row one of them names stands there too; none for another level. Retail shows that place's
/// spawner's own mob only (see the module notes).
pub fn other_row_spawns(
    spawners: &AliasSpawners,
    level: &str,
    vitals: &[VitalsSpawn],
) -> HashSet<usize> {
    if spawners.level != level {
        return HashSet::new();
    }
    let mut by_cell: HashMap<[i32; 2], Vec<usize>> = HashMap::new();
    for (index, spawn) in vitals.iter().enumerate() {
        by_cell
            .entry(cell_of(&spawn.position))
            .or_default()
            .push(index);
    }
    let mut own_rows: HashMap<usize, HashSet<u32>> = HashMap::new();
    let mut places: Vec<Vec<usize>> = Vec::new();
    for spawner in &spawners.row_spawners {
        let [x, y] = cell_of(&spawner.capital);
        let on_capital: Vec<usize> = NEXT_CELLS
            .iter()
            .flat_map(|dx| NEXT_CELLS.iter().map(move |dy| [x + dx, y + dy]))
            .filter_map(|cell| by_cell.get(&cell))
            .flatten()
            .copied()
            .filter(|index| on_place(&vitals[*index].position, &spawner.capital))
            .collect();
        let row = lowercase_crc32(&spawner.vitals_id);
        for index in &on_capital {
            own_rows.entry(*index).or_default().insert(row);
        }
        places.push(on_capital);
    }
    let names_own_row = |index: &usize| own_rows[index].contains(&vitals[*index].vitals_id);
    places
        .iter()
        .filter(|on_capital| on_capital.iter().any(names_own_row))
        .flatten()
        .filter(|index| !names_own_row(index))
        .copied()
        .collect()
}

/// Whether `spawn` stands on `capital` ([`SPAWN_ON_CAPITAL_M`] on each axis).
pub(crate) fn on_place(spawn: &Position, capital: &Position) -> bool {
    spawn
        .iter()
        .zip(capital)
        .all(|(a, b)| (a - b).abs() <= SPAWN_ON_CAPITAL_M)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::child_slices::MemberSpawner;
    use crate::level_script::AssetRef;

    const LEVEL: &str = "newworld_vitaeeterna";
    const ROW: &str = "Damned_Villager_AxeThrower_M-F_25";
    const PLACE: Position = [100.25, 200.5, 30.75];
    const COYOTE: &str = "Legion_Desert_Coyote_ELITE";
    const HOUND: &str = "Legion_Damned_Hound_ELITE";

    fn spawn(row: &str, position: Position) -> VitalsSpawn {
        VitalsSpawn {
            vitals_id: lowercase_crc32(row),
            level: 25,
            position,
            ..VitalsSpawn::default()
        }
    }

    fn look(slice: &str, asset: u8) -> SpawnLook {
        SpawnLook {
            slice: slice.to_owned(),
            asset: [asset; GUID_LEN],
            percent: 100,
        }
    }

    /// The capitals text of a slice asset whose GUID bytes are all `byte`.
    fn asset_text(byte: u8) -> String {
        let digits: String = [byte; GUID_LEN]
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        format!("{{{digits}}}:2")
    }

    #[test]
    fn a_spawn_on_a_capital_of_a_slice_with_its_prefab_shows_that_slice() {
        const BEAM: &str = "Structure_LaserBeam";
        const BEAM_ASSET: u8 = 0x0f;
        const OTHER_ASSET: u8 = 0x18;
        let capital = |asset: u8, position: Position| Capital {
            position,
            slice_name: format!("slices/beam_{asset}.dynamicslice"),
            slice_asset_id: asset_text(asset),
            ..Capital::default()
        };
        let far: Position = [PLACE[0] + 5.0, PLACE[1], PLACE[2]];
        let vitals = vec![spawn(BEAM, PLACE), spawn(BEAM, far), spawn(ROW, PLACE)];
        let capitals = vec![capital(OTHER_ASSET, far), capital(BEAM_ASSET, PLACE)];
        let mut looks = SpawnLooks::default();
        let added = looks.add_placed_looks(&vitals, &capitals, &[], |vitals_id, asset| {
            vitals_id == lowercase_crc32(BEAM) && asset == [BEAM_ASSET; GUID_LEN]
        });
        assert_eq!(added, 1, "the far beam's slice has no prefab of the row");
        assert_eq!(
            looks.looks(&vitals[0]),
            Some(&[look("slices/beam_15.dynamicslice", BEAM_ASSET)][..])
        );
        assert_eq!(looks.looks(&vitals[1]), None);
        assert_eq!(looks.looks(&vitals[2]), None, "another row on the place");
    }

    #[test]
    fn a_spawn_without_a_capital_look_shows_the_child_slice_on_its_place() {
        const AXE: &str = "Catacombs_Hazard_Axe";
        const RIG_ASSET: u8 = 0x21;
        const AXE_ASSET: u8 = 0x22;
        const CAPITAL_ASSET: u8 = 0x23;
        let child = |slice: &str, asset: u8| ChildSlice {
            slice: slice.to_owned(),
            asset: [asset; GUID_LEN],
            position: PLACE,
        };
        let vitals = vec![spawn(AXE, PLACE), spawn(ROW, PLACE)];
        let children = vec![
            child("slices/axe_rig.dynamicslice", RIG_ASSET),
            child("slices/axe_impact.dynamicslice", AXE_ASSET),
        ];
        let mut looks = SpawnLooks::default();
        let added = looks.add_placed_looks(&vitals, &[], &children, |vitals_id, asset| {
            vitals_id == lowercase_crc32(AXE) && asset == [AXE_ASSET; GUID_LEN]
        });
        assert_eq!(
            added, 1,
            "the rig has no look of the row; the other row none"
        );
        assert_eq!(
            looks.looks(&vitals[0]),
            Some(&[look("slices/axe_impact.dynamicslice", AXE_ASSET)][..])
        );
        let capital = Capital {
            position: PLACE,
            slice_name: "slices/axe_capital.dynamicslice".to_owned(),
            slice_asset_id: asset_text(CAPITAL_ASSET),
            ..Capital::default()
        };
        let mut looks = SpawnLooks::default();
        looks.add_placed_looks(&vitals[..1], &[capital], &children, |_, _| true);
        assert_eq!(
            looks.looks(&vitals[0]),
            Some(&[look("slices/axe_capital.dynamicslice", CAPITAL_ASSET)][..]),
            "a capital's slice goes first"
        );
    }

    #[test]
    fn a_capital_look_leaves_an_alias_look_as_it_is() {
        let spawners = axe_throwers();
        let vitals = vec![spawn(ROW, PLACE), spawn(ROW, PLACE)];
        let mut looks = SpawnLooks::of(&spawners, LEVEL, &vitals);
        let before = looks.looks(&vitals[0]).map(<[SpawnLook]>::to_vec);
        let capital = Capital {
            position: PLACE,
            slice_asset_id: asset_text(9),
            ..Capital::default()
        };
        assert_eq!(
            looks.add_placed_looks(&vitals, &[capital], &[], |_, _| true),
            0
        );
        assert_eq!(looks.looks(&vitals[0]).map(<[SpawnLook]>::to_vec), before);
    }

    fn axe_throwers() -> AliasSpawners {
        AliasSpawners {
            level: LEVEL.to_owned(),
            spawners: vec![AliasSpawner {
                capital: PLACE,
                vitals_id: ROW.to_owned(),
                looks: vec![
                    look(
                        "slices/characters/damned_villager_axethrower.dynamicslice",
                        1,
                    ),
                    look(
                        "slices/characters/damned_villager_axethrower_female.dynamicslice",
                        2,
                    ),
                ],
            }],
            ..AliasSpawners::default()
        }
    }

    #[test]
    fn the_spawns_of_one_alias_spawner_become_one_spawn_with_its_looks() {
        let other = spawn("Damned_Rifleman", [101.0, 240.0, 28.0]);
        let vitals = vec![spawn(ROW, PLACE), spawn(ROW, PLACE), other.clone()];
        let looks = SpawnLooks::of(&axe_throwers(), LEVEL, &vitals);
        let kept = looks.kept(&vitals);
        assert_eq!(kept, vec![spawn(ROW, PLACE), other.clone()]);
        assert_eq!(looks.looks(&kept[0]).map(<[SpawnLook]>::len), Some(2));
        assert_eq!(looks.looks(&other), None);
        assert_eq!(
            (looks.merged(), looks.dropped(), looks.unmatched()),
            (1, 1, 0)
        );
    }

    #[test]
    fn a_spawner_of_one_slice_gives_its_one_spawn_that_look() {
        let mut spawners = axe_throwers();
        spawners.spawners[0].looks.truncate(1);
        let vitals = vec![spawn(ROW, PLACE)];
        let looks = SpawnLooks::of(&spawners, LEVEL, &vitals);
        assert_eq!(looks.kept(&vitals), vitals);
        assert_eq!(
            looks.looks(&vitals[0]),
            Some(&spawners.spawners[0].looks[..])
        );
        assert_eq!((looks.dropped(), looks.unmatched()), (0, 0));
    }

    #[test]
    fn another_row_at_the_capital_stays_a_spawn_of_its_own() {
        // A nest's totem and its young stand on one capital; only the spawner's row merges.
        let young = spawn("Rat_PlagueRat_Baby", PLACE);
        let vitals = vec![spawn(ROW, PLACE), young.clone(), spawn(ROW, PLACE)];
        let looks = SpawnLooks::of(&axe_throwers(), LEVEL, &vitals);
        assert_eq!(looks.kept(&vitals), vec![spawn(ROW, PLACE), young]);
    }

    #[test]
    fn a_spawner_without_one_spawn_per_entry_is_left_as_it_is() {
        let vitals = vec![spawn(ROW, PLACE)];
        let looks = SpawnLooks::of(&axe_throwers(), LEVEL, &vitals);
        assert_eq!(looks.kept(&vitals), vitals);
        assert_eq!(looks.looks(&vitals[0]), None);
        assert_eq!(looks.unmatched(), 1);
        let far = vec![spawn(ROW, [PLACE[0] + 0.5, PLACE[1], PLACE[2]]); 2];
        assert_eq!(SpawnLooks::of(&axe_throwers(), LEVEL, &far).kept(&far), far);
    }

    #[test]
    fn the_spawners_of_another_level_lay_over_nothing() {
        let vitals = vec![spawn(ROW, PLACE), spawn(ROW, PLACE)];
        let looks = SpawnLooks::of(&axe_throwers(), "nw_dungeon_windsward_00", &vitals);
        assert_eq!(looks.kept(&vitals), vitals);
        assert_eq!(looks.unmatched(), 0);
    }

    fn coyote_spawner() -> AliasSpawners {
        AliasSpawners {
            level: LEVEL.to_owned(),
            row_spawners: vec![RowSpawner {
                capital: PLACE,
                vitals_id: COYOTE.to_owned(),
            }],
            ..AliasSpawners::default()
        }
    }

    #[test]
    fn another_row_beside_a_spawners_own_row_on_its_place_goes() {
        let near = [PLACE[0] + 0.5, PLACE[1], PLACE[2]];
        let vitals = vec![
            spawn(HOUND, PLACE),
            spawn(COYOTE, PLACE),
            spawn(HOUND, near),
            spawn(COYOTE, near),
        ];
        assert_eq!(
            other_row_spawns(&coyote_spawner(), LEVEL, &vitals),
            HashSet::from([0])
        );
    }

    #[test]
    fn another_row_stays_where_no_spawn_of_the_own_row_stands_or_a_spawner_names_it() {
        let alone = vec![spawn(HOUND, PLACE)];
        assert!(other_row_spawns(&coyote_spawner(), LEVEL, &alone).is_empty());
        let mut both = coyote_spawner();
        both.row_spawners.push(RowSpawner {
            capital: PLACE,
            vitals_id: HOUND.to_owned(),
        });
        let pair = vec![spawn(HOUND, PLACE), spawn(COYOTE, PLACE)];
        assert!(other_row_spawns(&both, LEVEL, &pair).is_empty());
        assert!(other_row_spawns(&coyote_spawner(), "nw_dungeon_windsward_00", &pair).is_empty());
    }

    /// A mage's place: the level lists the mage and one of the three panthers around her there.
    #[test]
    fn a_group_stands_around_its_creature_and_no_mob_of_it_on_the_creatures_place() {
        const MAGE: &str = "FL_AncientGuardian_Mage_09FL06";
        const PANTHER: &str = "FL_AnubianGuardian_Panther_Small";
        let around = [-1.0, 0.0, 1.0].map(|x| [PLACE[0] + x, PLACE[1] - 1.0, PLACE[2]]);
        let spawners = AliasSpawners {
            level: LEVEL.to_owned(),
            row_spawners: vec![RowSpawner {
                capital: PLACE,
                vitals_id: MAGE.to_owned(),
            }],
            groups: vec![PlacedGroup {
                row: lowercase_crc32(PANTHER),
                at: PLACE,
                places: around.to_vec(),
                yaws_rad: Vec::new(),
                members: Vec::new(),
                slice: AssetRef::default(),
                goes_with: Some(lowercase_crc32(MAGE)),
            }],
            ..AliasSpawners::default()
        };
        let world = |level: &str| {
            let mut world = WorldFile {
                vitals: vec![spawn(MAGE, PLACE), spawn(PANTHER, PLACE)],
                ..WorldFile::default()
            };
            world.level.name = level.to_owned();
            world
        };

        let mut stood = world(LEVEL);
        assert_eq!(spawners.stand_groups_in(&mut stood), 2);
        let mut expected = vec![spawn(MAGE, PLACE)];
        expected.extend(around.map(|place| spawn(PANTHER, place)));
        assert_eq!(stood.vitals, expected);
        assert!(other_row_spawns(&spawners, LEVEL, &stood.vitals).is_empty());
        assert_eq!(spawners.groups_in(LEVEL), spawners.groups);

        let mut other = world("nw_dungeon_windsward_00");
        assert_eq!(spawners.stand_groups_in(&mut other), 0);
        assert_eq!(other, world("nw_dungeon_windsward_00"));
        assert!(spawners.groups_in("nw_dungeon_windsward_00").is_empty());
    }

    #[test]
    fn a_file_without_groups_reads_as_none() {
        let old = serde_json::json!({ "level": LEVEL, "spawners": [], "row_spawners": [] });
        let read: AliasSpawners = serde_json::from_value(old).expect("an old file");
        assert!(read.groups.is_empty());
    }

    #[test]
    fn a_group_without_a_creature_row_does_not_go_with_one() {
        let old = serde_json::json!({
            "row": 7, "at": PLACE, "places": [], "members": [], "slice": AssetRef::default(),
        });
        let read: PlacedGroup = serde_json::from_value(old).expect("an old group");
        assert_eq!(read.goes_with, None);
    }

    #[test]
    fn the_file_round_trips_and_a_missing_file_is_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "25810808");
        assert!(matches!(
            AliasSpawners::load(&layout),
            Err(AliasSpawnersError::Io { .. })
        ));
        let mut table = axe_throwers();
        table.groups = vec![PlacedGroup {
            row: lowercase_crc32(ROW),
            at: PLACE,
            places: vec![PLACE],
            yaws_rad: vec![1.5],
            members: vec![MemberSpawner::default()],
            slice: AssetRef::default(),
            goes_with: Some(lowercase_crc32(ROW)),
        }];
        table.write(&layout.file(ALIAS_SPAWNERS)).expect("write");
        assert_eq!(AliasSpawners::load(&layout).expect("read"), table);
    }
}
