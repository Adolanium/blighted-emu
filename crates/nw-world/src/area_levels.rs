// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a mob whose spawner says so takes from the area it stands in.
//!
//! Its level (`m_useTerritoryLevelOverride`): `AIVariantLevelOverride` of the spawn's area, not
//! the level that the level file lists.
//!
//! Observed (retail captures, build 25810808): 454 of the 455 covered spawns with the switch had
//! the level of their area; the other stands in no area with a level and had its own. None of the
//! 19,607 covered spawns without the switch had the level of the area instead of its own.
//! 483 of 483 covered camp mobs had the level of the area of the nearest listed spawn.
//!
//! Its vitals category (`m_useTerritoryPostfixOverride`): the category with
//! `AIVariantVitalsCategoryPostfixOverride` of the area behind it (`Desert_Coyote_16BS04`), where
//! the category table has that row. Observed (retail captures): with the areas of the nearest
//! listed spawn, 485 of 487 such spawn cards, in the 12 areas of Brimstone Sands and 2 of First
//! Light, had that category (32 without the postfix, 30 of them of a category with no such row:
//! `FL_Beetle_09FL09`); the other 2 stood by the border of two areas.
//!
//! A category that the category table does not hold is no category. Observed (retail captures):
//! 207 of 207 cards on a spawner that names one (13 names: `Turkey_50`, `Spider_17DW02_10301`,
//! `Blight_Fiend_59`, ...) had none; 59,407 of 59,409 cards on a spawner with a name of the table
//! had that name.

use std::collections::{HashMap, HashSet};

use nw_formats::objectstream::lowercase_crc32;

use crate::records::{Position, VitalsSpawn};
use crate::territory_areas::TerritoryArea;

/// The category id of a spawn without a category.
const NO_CATEGORY: u32 = 0;

/// The mob level of each area that has one, by territory id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AreaLevels(HashMap<u16, u32>);

impl AreaLevels {
    /// The areas of `rows` (`TerritoryID`, `AIVariantLevelOverride`) with a level.
    pub fn of(rows: impl IntoIterator<Item = (i64, Option<i64>)>) -> Self {
        Self(
            rows.into_iter()
                .filter_map(|(area, level)| {
                    let area = u16::try_from(area).ok()?;
                    let level = u32::try_from(level?).ok()?;
                    (level > 0).then_some((area, level))
                })
                .collect(),
        )
    }

    /// The level that `areas` give; `None` when they give none, or two that differ.
    pub fn level(&self, areas: &[u16]) -> Option<u32> {
        let mut levels = areas.iter().filter_map(|area| self.0.get(area).copied());
        let first = levels.next()?;
        levels.all(|level| level == first).then_some(first)
    }

    /// The level of those of `areas` that hold the ground point (`x`, `y`).
    pub fn level_at(&self, areas: &[TerritoryArea], x: f32, y: f32) -> Option<u32> {
        let around: Vec<u16> = areas
            .iter()
            .filter(|area| area.holds(x, y))
            .map(|area| area.territory)
            .collect();
        self.level(&around)
    }
}

/// The category postfix of each area that has one, and the vitals categories that there are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AreaPostfixes {
    by_area: HashMap<u16, String>,
    /// The rows of the vitals category table: CRC-32s of the lower-case ids.
    categories: HashSet<u32>,
}

impl AreaPostfixes {
    /// The areas of `rows` (`TerritoryID`, `AIVariantVitalsCategoryPostfixOverride`) with a
    /// postfix, for the vitals categories `categories`.
    pub fn of<'a>(
        rows: impl IntoIterator<Item = (i64, Option<&'a str>)>,
        categories: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        Self {
            by_area: rows
                .into_iter()
                .filter_map(|(area, postfix)| {
                    let postfix = postfix.filter(|postfix| !postfix.is_empty())?;
                    Some((u16::try_from(area).ok()?, postfix.to_owned()))
                })
                .collect(),
            categories: categories.into_iter().map(lowercase_crc32).collect(),
        }
    }

    /// The category that `category` becomes in the first of `areas` whose postfix makes a category
    /// there is; `None` when it stays.
    pub fn category(&self, areas: &[u16], category: &str) -> Option<String> {
        areas
            .iter()
            .filter_map(|area| self.by_area.get(area))
            .map(|postfix| format!("{category}{postfix}"))
            .find(|full| self.has(full))
    }

    /// Whether the category table holds `category`.
    pub fn has(&self, category: &str) -> bool {
        self.categories.contains(&lowercase_crc32(category))
    }

    /// Takes the category from each spawn of `vitals` whose category the table does not hold.
    pub fn clear_unknown(&self, vitals: &mut [VitalsSpawn]) {
        for spawn in vitals {
            if !self.categories.contains(&spawn.category_id) {
                spawn.category_id = NO_CATEGORY;
            }
        }
    }
}

/// The areas of the spawn of `vitals` nearest to `place` on the ground.
pub fn areas_near<'a>(vitals: &'a [VitalsSpawn], place: &Position) -> &'a [u16] {
    let ground_gap =
        |spawn: &VitalsSpawn| (spawn.position[0] - place[0]).hypot(spawn.position[1] - place[1]);
    vitals
        .iter()
        .min_by(|a, b| ground_gap(a).total_cmp(&ground_gap(b)))
        .map_or(&[], |nearest| nearest.territory_ids.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: u32 = 7;
    const OWN_LEVEL: u32 = 60;
    const AREA: u16 = 9178;
    const AREA_LEVEL: u32 = 63;
    const OTHER_AREA: u16 = 9175;
    const TERRITORY: u16 = 16;
    const PLACE: Position = [5510.0, 7707.0, 40.0];

    fn levels() -> AreaLevels {
        AreaLevels::of([
            (AREA.into(), Some(AREA_LEVEL.into())),
            (OTHER_AREA.into(), Some(61)),
            (TERRITORY.into(), None),
        ])
    }

    fn spawn(row: u32, position: Position, areas: &[u16]) -> VitalsSpawn {
        VitalsSpawn {
            vitals_id: row,
            level: OWN_LEVEL,
            position,
            territory_ids: areas.to_vec(),
            ..VitalsSpawn::default()
        }
    }

    #[test]
    fn areas_without_one_level_give_none() {
        assert_eq!(levels().level(&[TERRITORY]), None);
        assert_eq!(levels().level(&[AREA, OTHER_AREA]), None);
        assert_eq!(levels().level(&[AREA, AREA]), Some(AREA_LEVEL));
    }

    #[test]
    fn a_place_takes_the_areas_of_the_nearest_spawn() {
        let vitals = [
            spawn(ROW, [PLACE[0] + 50.0, PLACE[1], 0.0], &[OTHER_AREA]),
            spawn(ROW, [PLACE[0] - 40.0, PLACE[1], 300.0], &[TERRITORY, AREA]),
        ];

        assert_eq!(areas_near(&vitals, &PLACE), [TERRITORY, AREA]);
        assert!(areas_near(&[], &PLACE).is_empty());
    }

    /// Retail cards in Brimstone Sands (`Desert_Coyote_16BS08`) and on First Light
    /// (`FL_Beetle_09FL09`, with no row of its own for the postfix).
    #[test]
    fn a_category_takes_the_postfix_of_its_area_where_the_table_has_that_row() {
        const POSTFIX: &str = "_16BS08";
        let postfixes = AreaPostfixes::of(
            [(TERRITORY.into(), None), (AREA.into(), Some(POSTFIX))],
            ["Desert_Coyote", "Desert_Coyote_16BS08", "FL_Beetle_09FL09"],
        );
        let areas = [TERRITORY, AREA];

        assert_eq!(
            postfixes.category(&areas, "Desert_Coyote").as_deref(),
            Some("Desert_Coyote_16BS08")
        );
        assert_eq!(postfixes.category(&areas, "FL_Beetle_09FL09"), None);
        assert_eq!(postfixes.category(&[TERRITORY], "Desert_Coyote"), None);
    }

    /// Retail cards of the turkeys of `Turkey_50` and the spiders of `Spider_17DW02_10301` had no
    /// category; the cards of a name of the table had that name.
    #[test]
    fn a_spawn_keeps_only_a_category_of_the_table() {
        const COYOTE: &str = "Desert_Coyote_16BS08";
        let categories = AreaPostfixes::of([], [COYOTE]);
        let of_category = |category: &str| VitalsSpawn {
            category_id: lowercase_crc32(category),
            ..spawn(ROW, PLACE, &[])
        };
        let mut vitals = ["Turkey_50", COYOTE, "Spider_17DW02_10301", ""].map(of_category);

        categories.clear_unknown(&mut vitals);

        assert_eq!(
            vitals,
            ["", "desert_coyote_16bs08", "", ""].map(of_category)
        );
        assert!(categories.has("desert_coyote_16bs08"));
        assert!(!categories.has("Turkey_50"));
    }

    #[test]
    fn a_ground_point_takes_the_level_of_the_area_around_it() {
        const HALF_SIDE_M: f32 = 10.0;
        let [x, y, _] = PLACE;
        let square = |territory, middle: f32| TerritoryArea {
            territory,
            name: String::new(),
            corners: vec![
                [middle - HALF_SIDE_M, y - HALF_SIDE_M],
                [middle + HALF_SIDE_M, y - HALF_SIDE_M],
                [middle + HALF_SIDE_M, y + HALF_SIDE_M],
                [middle - HALF_SIDE_M, y + HALF_SIDE_M],
            ],
            centre: PLACE,
        };
        let areas = [
            square(TERRITORY, x),
            square(AREA, x),
            square(OTHER_AREA, x + 3.0 * HALF_SIDE_M),
        ];

        assert_eq!(levels().level_at(&areas, x, y), Some(AREA_LEVEL));
        assert_eq!(levels().level_at(&areas, x - 2.0 * HALF_SIDE_M, y), None);
    }
}
