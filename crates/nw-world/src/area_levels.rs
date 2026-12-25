// SPDX-License-Identifier: AGPL-3.0-or-later
//! The level of a mob whose spawner takes it from the area (`m_useTerritoryLevelOverride`):
//! `AIVariantLevelOverride` of the spawn's area, not the level that the level file lists.
//!
//! Observed (retail captures, build 25810808): 454 of the 455 covered spawns with the switch had
//! the level of their area; the other stands in no area with a level and had its own. None of the
//! 19,607 covered spawns without the switch had the level of the area instead of its own.
//! 483 of 483 covered camp mobs had the level of the area of the nearest listed spawn.

use std::collections::HashMap;

use nw_formats::objectstream::lowercase_crc32;

use crate::alias_spawners::{NEXT_CELLS, cell_of, on_place};
use crate::level_script::{SliceScript, Transform};
use crate::records::{Position, VitalsSpawn};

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

    /// The level of the areas of the spawn of `vitals` nearest to `place` on the ground.
    pub fn level_near(&self, vitals: &[VitalsSpawn], place: &Position) -> Option<u32> {
        let ground_gap = |spawn: &VitalsSpawn| {
            (spawn.position[0] - place[0]).hypot(spawn.position[1] - place[1])
        };
        let nearest = vitals
            .iter()
            .min_by(|a, b| ground_gap(a).total_cmp(&ground_gap(b)))?;
        self.level(&nearest.territory_ids)
    }

    /// Gives each spawn of `vitals` on the place of a mob of `mobs` of its row the level of its
    /// area. Returns the number of levels that changed.
    pub fn set_on(&self, vitals: &mut [VitalsSpawn], mobs: &[(u32, Position)]) -> usize {
        let mut by_cell: HashMap<(u32, [i32; 2]), Vec<Position>> = HashMap::new();
        for (row, place) in mobs {
            by_cell
                .entry((*row, cell_of(place)))
                .or_default()
                .push(*place);
        }
        let mut changed = 0;
        for spawn in vitals {
            let [x, y] = cell_of(&spawn.position);
            let takes_area_level = NEXT_CELLS
                .iter()
                .flat_map(|dx| NEXT_CELLS.iter().map(move |dy| [x + dx, y + dy]))
                .filter_map(|cell| by_cell.get(&(spawn.vitals_id, cell)))
                .flatten()
                .any(|place| on_place(&spawn.position, place));
            if !takes_area_level {
                continue;
            }
            if let Some(level) = self.level(&spawn.territory_ids)
                && level != spawn.level
            {
                spawn.level = level;
                changed += 1;
            }
        }
        changed
    }
}

/// The mobs of `script` that take the level of their area: vitals row and place in the slice.
pub fn area_level_mobs(script: &SliceScript) -> Vec<(u32, Transform)> {
    script
        .entities
        .iter()
        .filter_map(|entity| {
            let variant = entity.variant.as_ref()?;
            variant.takes_area_level.then(|| {
                (
                    lowercase_crc32(&variant.vitals_id),
                    script.placement_of(entity.id),
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level_script::{ScriptEntity, VitalsVariant};

    const ROW: u32 = 7;
    const OTHER_ROW: u32 = 8;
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
    fn only_a_mob_with_the_switch_takes_the_level_of_its_area() {
        let elsewhere = [PLACE[0] + 1.0, PLACE[1], PLACE[2]];
        let mut vitals = vec![
            spawn(ROW, PLACE, &[TERRITORY, AREA]),
            spawn(OTHER_ROW, PLACE, &[TERRITORY, AREA]),
            spawn(ROW, elsewhere, &[TERRITORY, AREA]),
        ];

        assert_eq!(levels().set_on(&mut vitals, &[(ROW, PLACE)]), 1);
        let found: Vec<u32> = vitals.iter().map(|spawn| spawn.level).collect();
        assert_eq!(found, [AREA_LEVEL, OWN_LEVEL, OWN_LEVEL]);
        assert_eq!(levels().set_on(&mut vitals, &[(ROW, PLACE)]), 0);
    }

    #[test]
    fn areas_without_one_level_give_none() {
        assert_eq!(levels().level(&[TERRITORY]), None);
        assert_eq!(levels().level(&[AREA, OTHER_AREA]), None);
        assert_eq!(levels().level(&[AREA, AREA]), Some(AREA_LEVEL));
    }

    #[test]
    fn a_place_takes_the_level_of_the_nearest_spawns_area() {
        let vitals = [
            spawn(ROW, [PLACE[0] + 50.0, PLACE[1], 0.0], &[OTHER_AREA]),
            spawn(ROW, [PLACE[0] - 40.0, PLACE[1], 300.0], &[TERRITORY, AREA]),
        ];

        assert_eq!(levels().level_near(&vitals, &PLACE), Some(AREA_LEVEL));
        assert_eq!(levels().level_near(&[], &PLACE), None);
    }

    #[test]
    fn a_slice_names_its_mobs_with_the_switch() {
        const SWITCHED: &str = "Desert_Coyote_60";
        let entity = |id, vitals_id: &str, takes_area_level| ScriptEntity {
            id,
            variant: Some(VitalsVariant {
                vitals_id: vitals_id.to_owned(),
                takes_area_level,
                ..VitalsVariant::default()
            }),
            ..ScriptEntity::default()
        };
        let script = SliceScript {
            entities: vec![entity(1, SWITCHED, true), entity(2, "Sulfur_Dragon", false)],
        };

        assert_eq!(
            area_level_mobs(&script),
            [(lowercase_crc32(SWITCHED), Transform::default())]
        );
    }
}
