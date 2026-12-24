// SPDX-License-Identifier: AGPL-3.0-or-later
//! The difficulty of each corrupted breach of the open world, by the level of its territory
//! ([`LevelDifficulty`]), from the game paks.
//!
//! Observed (44 retail sessions, the breach points and the territory levels of one session
//! against each other: 2,286 of 2,297 equal): the number of a breach is the value of the table
//! `javelindata_difficulty_darkness` in the row of its territory's zone and the column of the
//! territory's level, at most the `m_maximumTag` of its spawn group. The zone is the
//! `zone_capitalplot_*` slice the level places in the territory: its darkness controller names
//! the row (`m_difficultyScalingGroup`) and the table (`m_difficultyScalingTable`). A territory
//! without a claim has level 0.

use std::collections::HashMap;

use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL};
use nw_formats::datasheet::{DATASHEET_EXTENSION, Datasheet};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::dungeon_scripts::LevelDifficulty;
use nw_world::territory_areas::LevelTerritoryAreas;
use nw_world::travel_slices::descendants;

use crate::collision::PakIndex;
use crate::dungeon_scripts::{
    DungeonScriptsBuildError, PakSlices, SliceSource, position_of, script_placements,
};
use crate::town_stations::settlement_territory;

/// The file name start of the zone slices.
const ZONE_PREFIX: &str = "zone_capitalplot_";
/// The column of the row's name; the others are the territory levels in order.
const ROW_COLUMN: usize = 0;

/// The difficulties of the open world's breaches.
pub(crate) struct BreachDifficulties {
    areas: LevelTerritoryAreas,
    /// The difficulty at each level of each territory with a zone slice.
    steps: HashMap<u16, Vec<u32>>,
}

impl BreachDifficulties {
    /// Reads the zone slices of the open world and their table from `index`, and the territory
    /// areas of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`DungeonScriptsBuildError`] when an entry or the area file cannot be read, a
    /// zone names no row of its table, or a zone stands in no territory.
    pub(crate) fn read(
        index: &PakIndex,
        slices: &mut PakSlices<'_>,
        layout: &ContentLayout,
    ) -> Result<Self, DungeonScriptsBuildError> {
        let areas = LevelTerritoryAreas::load(layout, OPEN_WORLD_LEVEL)?;
        let mut tables: HashMap<String, Datasheet> = HashMap::new();
        let mut steps = HashMap::new();
        for (path, place) in script_placements(index, OPEN_WORLD_LEVEL, |path| {
            is_zone(path) && index.has(path)
        })? {
            let missing = |part| DungeonScriptsBuildError::Zone {
                path: path.clone(),
                part,
            };
            let root = slices.root(&path)?.ok_or_else(|| missing("an entry"))?;
            let row = text_of(&root, "m_difficultyScalingGroup")
                .ok_or_else(|| missing("a difficulty row"))?;
            let table = table_of(&root).ok_or_else(|| missing("a difficulty table"))?;
            if !tables.contains_key(&table) {
                tables.insert(table.clone(), read_table(index, &table)?);
            }
            let [x, y, _] = position_of(&place);
            let territory = settlement_territory(&areas.areas, x, y)
                .ok_or_else(|| missing("a territory around it"))?;
            if let Some(row) = row_of(&tables[&table], row) {
                steps.insert(territory, row);
            }
        }
        Ok(Self { areas, steps })
    }

    /// The difficulty of a breach at `place` whose spawn group is at most `cap`; `None` where no
    /// zone stands.
    pub(crate) fn of(&self, place: [f32; 3], cap: Option<u32>) -> Option<LevelDifficulty> {
        let territory = settlement_territory(&self.areas.areas, place[0], place[1])?;
        let steps = self.steps.get(&territory)?;
        Some(LevelDifficulty {
            territory,
            steps: steps
                .iter()
                .map(|step| cap.map_or(*step, |cap| cap.min(*step)))
                .collect(),
        })
    }
}

/// The highest difficulty that the spawn group slice `root` allows (`m_maximumTag`); `None`
/// when it sets none (-1).
pub(crate) fn difficulty_cap(root: &Element) -> Option<u32> {
    let name = lowercase_crc32("m_maximumTag");
    descendants(root)
        .into_iter()
        .filter(|element| element.name_crc == Some(name))
        .filter_map(|element| Some(element.as_u32().ok()?.cast_signed()))
        .find_map(|cap| u32::try_from(cap).ok())
}

/// Whether the slice at `path` is a zone slice.
fn is_zone(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|file| file.starts_with(ZONE_PREFIX))
}

/// The text of the field `name` under `root`.
fn text_of<'a>(root: &'a Element, name: &str) -> Option<&'a str> {
    let name = lowercase_crc32(name);
    descendants(root)
        .into_iter()
        .find(|element| element.name_crc == Some(name))?
        .as_string()
        .ok()
}

/// The pak path of the difficulty table that the zone slice `root` names.
fn table_of(root: &Element) -> Option<String> {
    let name = lowercase_crc32("m_difficultyScalingTable");
    let table = descendants(root)
        .into_iter()
        .find(|element| element.name_crc == Some(name))?;
    Some(format!(
        "{}{DATASHEET_EXTENSION}",
        text_of(table, "AssetPath")?.to_lowercase()
    ))
}

fn read_table(index: &PakIndex, path: &str) -> Result<Datasheet, DungeonScriptsBuildError> {
    let bytes = index
        .read_each(&[path.to_owned()], |_, bytes| bytes)
        .pop()
        .ok_or_else(|| DungeonScriptsBuildError::Zone {
            path: path.to_owned(),
            part: "the difficulty table in the paks",
        })?
        .1?;
    Datasheet::parse(&bytes).map_err(|source| DungeonScriptsBuildError::Datasheet {
        path: path.to_owned(),
        source,
    })
}

/// The difficulties of the row `name` of `table`, by level; `None` when it has no such row.
fn row_of(table: &Datasheet, name: &str) -> Option<Vec<u32>> {
    let row = table
        .rows
        .iter()
        .find(|row| row.get(ROW_COLUMN).is_some_and(|cell| cell == name))?;
    row[ROW_COLUMN + 1..]
        .iter()
        .map(|cell| cell.trim().parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use nw_world::territory_areas::TerritoryArea;

    use super::*;

    const TERRITORY: u16 = 4;

    fn difficulties() -> BreachDifficulties {
        BreachDifficulties {
            areas: LevelTerritoryAreas {
                areas: vec![TerritoryArea {
                    territory: TERRITORY,
                    name: String::new(),
                    centre: [50.0, 50.0, 0.0],
                    corners: vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]],
                }],
                ..LevelTerritoryAreas::default()
            },
            steps: HashMap::from([(TERRITORY, vec![1, 2, 4])]),
        }
    }

    #[test]
    fn a_breach_has_the_steps_of_its_territory_up_to_its_group_s_cap() {
        let difficulties = difficulties();
        let free = difficulties.of([50.0, 50.0, 0.0], None).expect("a zone");
        assert_eq!((free.territory, free.steps), (TERRITORY, vec![1, 2, 4]));
        let capped = difficulties.of([50.0, 50.0, 0.0], Some(2)).expect("a zone");
        assert_eq!(capped.steps, [1, 2, 2]);
        assert!(difficulties.of([500.0, 50.0, 0.0], None).is_none());
    }

    #[test]
    fn a_group_s_cap_is_its_first_tag_that_is_not_minus_one() {
        let tag = |value: u32| Element {
            name_crc: Some(lowercase_crc32("m_maximumTag")),
            version: None,
            type_id: [0; 16],
            value: value.to_be_bytes().to_vec(),
            children: Vec::new(),
        };
        let root = |tags: Vec<Element>| Element {
            name_crc: None,
            children: tags,
            value: Vec::new(),
            ..tag(0)
        };
        assert_eq!(difficulty_cap(&root(vec![tag(u32::MAX), tag(3)])), Some(3));
        assert_eq!(difficulty_cap(&root(vec![tag(u32::MAX)])), None);
    }
}
