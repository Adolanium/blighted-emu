// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool random-encounters`: the random encounter file ([`nw_world::random_encounters`])
//! from the game paks: each open world capital of a [`MASTER_PREFIX`] slice, with each scene its
//! area spawner may spawn (through its alias of category slices, whose spawners name scene
//! slices) at each of its locations, and the world place and vitals row of each mob of the
//! scene there.

use std::path::PathBuf;

use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, RANDOM_ENCOUNTERS};
use nw_world::level_script::{SliceScript, Transform};
use nw_world::random_encounters::{EncounterChoice, RandomEncounter, RandomEncounters, SceneMob};

use crate::collision::PakIndex;
use crate::dungeon_scripts::{
    PakSlices, SliceSource, file_name, position_of, read_alias, read_script, script_placements,
};
use crate::error::ToolError;
use crate::seasonal_spawns::area_spawner;

/// The start of the slice file name (lower case) of a random encounter master's capital.
pub const MASTER_PREFIX: &str = "worldevent_randomencounter_spawner_master_";

/// The most slices from a master's spawner to a scene's: the master names a category, whose
/// spawner names a scene (Observed: `randomencounter_category_16bs_sandelemental`), with one
/// more for a scene nested once more.
const SCENE_DEPTH: usize = 3;

/// The weight of a slice a spawner names directly.
const WHOLE_WEIGHT: u32 = 1;

/// What `random-encounters` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RandomEncountersReport {
    /// The file.
    pub path: PathBuf,
    /// The master capitals found.
    pub capitals: usize,
    /// The masters written.
    pub encounters: usize,
    /// Their choices.
    pub choices: usize,
    /// The mobs of all choices.
    pub mobs: usize,
    /// Masters left out: no area spawner, no alias or no scene with a mob.
    pub skipped: usize,
    /// Slice or alias paths named but not in the paks.
    pub missing_slices: Vec<String>,
}

/// Whether the capital that places the slice at `path` is a random encounter master.
pub fn is_master(path: &str) -> bool {
    file_name(path).to_lowercase().starts_with(MASTER_PREFIX)
}

/// The mobs of `script` (a scene slice) placed in `frame`: each spawner entity with a vitals row.
pub fn scene_mobs(script: &SliceScript, frame: &Transform) -> Vec<SceneMob> {
    script
        .entities
        .iter()
        .filter(|entity| entity.spawner.is_some())
        .filter_map(|entity| {
            let variant = entity.variant.as_ref()?;
            Some(SceneMob {
                vitals_id: variant.vitals_id.clone(),
                category_id: variant.category_id.clone(),
                level: variant.level,
                position: position_of(&frame.then(&script.placement_of(entity.id))),
            })
        })
        .collect()
}

/// A scene found under a master's spawner: its path, weight and mobs.
type Scene = (String, u32, Vec<SceneMob>);

/// The scenes the slice at `path` stands for, placed in `frame`, with weight `percent`: the slice
/// itself when it holds mobs, else the scenes of the slices its spawners name (an alias's entries
/// weigh their `Percent` times `percent`).
fn scenes_of(
    slices: &mut PakSlices,
    path: &str,
    frame: &Transform,
    percent: u32,
    depth: usize,
    missing: &mut Vec<String>,
) -> Result<Vec<Scene>, ToolError> {
    let Some(script) = read_script(slices, path, missing)? else {
        return Ok(Vec::new());
    };
    let mobs = scene_mobs(&script, frame);
    if !mobs.is_empty() {
        return Ok(vec![(path.to_owned(), percent, mobs)]);
    }
    let mut scenes = Vec::new();
    if depth == 0 {
        return Ok(scenes);
    }
    for entity in &script.entities {
        let Some(spawner) = &entity.spawner else {
            continue;
        };
        let at = frame.then(&script.placement_of(entity.id));
        let mut named = Vec::new();
        if let Some(slice) = &spawner.slice {
            named.push((slices.asset_path(slice)?, WHOLE_WEIGHT));
        } else if let Some(alias) = &spawner.alias {
            let alias_path = slices.asset_path(alias)?;
            for entry in read_alias(slices, &alias_path, missing)? {
                named.push((slices.asset_path(&entry.slice)?, entry.percent));
            }
        }
        for (slice, weight) in named {
            let weight = percent.saturating_mul(weight);
            scenes.extend(scenes_of(slices, &slice, &at, weight, depth - 1, missing)?);
        }
    }
    Ok(scenes)
}

/// The master of `script` (a master slice) placed at `capital`: each scene of its area spawner's
/// alias at each of its locations; `None` when it has no area spawner with an alias.
fn master_of(
    slices: &mut PakSlices,
    script: &SliceScript,
    capital: &Transform,
    missing: &mut Vec<String>,
) -> Result<Option<RandomEncounter>, ToolError> {
    let Some((entity, _)) = area_spawner(script) else {
        return Ok(None);
    };
    let Some(spawner) = &entity.spawner else {
        return Ok(None);
    };
    let Some(alias) = &spawner.alias else {
        return Ok(None);
    };
    let alias_path = slices.asset_path(alias)?;
    let entries = read_alias(slices, &alias_path, missing)?;
    let mut choices = Vec::new();
    for (location, id) in spawner.locations.iter().enumerate() {
        let frame = capital.then(&script.placement_of(*id));
        for entry in &entries {
            let slice = slices.asset_path(&entry.slice)?;
            for (scene, percent, mobs) in
                scenes_of(slices, &slice, &frame, entry.percent, SCENE_DEPTH, missing)?
            {
                choices.push(EncounterChoice {
                    scene,
                    location,
                    percent,
                    mobs,
                });
            }
        }
    }
    Ok(Some(RandomEncounter {
        capital: position_of(capital),
        choices,
    }))
}

/// Writes the random encounter file of `layout` from the paks of `index`.
///
/// # Errors
///
/// Returns [`ToolError`] when a capitals file, a slice or an alias asset cannot be read, or the
/// file cannot be written.
pub fn build_random_encounters(
    index: &PakIndex,
    layout: &ContentLayout,
) -> Result<RandomEncountersReport, ToolError> {
    let mut slices = PakSlices::new(index);
    let mut report = RandomEncountersReport::default();
    let mut encounters = Vec::new();
    for (path, capital) in script_placements(index, OPEN_WORLD_LEVEL, is_master)? {
        report.capitals += 1;
        let Some(script) = read_script(&mut slices, &path, &mut report.missing_slices)? else {
            report.skipped += 1;
            continue;
        };
        match master_of(&mut slices, &script, &capital, &mut report.missing_slices)? {
            Some(master) if !master.choices.is_empty() => {
                report.choices += master.choices.len();
                report.mobs += master
                    .choices
                    .iter()
                    .map(|choice| choice.mobs.len())
                    .sum::<usize>();
                encounters.push(master);
            }
            _ => report.skipped += 1,
        }
    }
    let table = RandomEncounters {
        level: OPEN_WORLD_LEVEL.to_owned(),
        encounters,
    };
    report.encounters = table.encounters.len();
    report.path = layout.file(RANDOM_ENCOUNTERS);
    table.write(&report.path)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_world::level_script::{ScriptEntity, Spawner, VitalsVariant};

    const SOLDIER: &str = "Sand_Elemental_Soldier";
    const CATEGORY: &str = "Sand_Elemental_Soldier_16BS01";
    const LEVEL: u32 = 60;
    const SPAWNER_ID: u64 = 2;
    const WAYPOINT_ID: u64 = 3;
    const OFFSET: [f64; 3] = [9.25, 0.5, 0.0];
    const CAPITAL: [f64; 3] = [100.0, 200.0, 30.0];

    fn at(translation: [f64; 3]) -> Transform {
        Transform {
            translation,
            ..Transform::default()
        }
    }

    #[test]
    fn a_master_capital_is_known_by_its_slice_file_name() {
        assert!(is_master(
            "coatgen/37f5fcb/worldevent_randomencounter_spawner_master_551533534.dynamicslice"
        ));
        assert!(!is_master(
            "slices/worldevents/randomencounter/scenes/randomencounter_dryad01.dynamicslice"
        ));
    }

    #[test]
    fn a_scene_mob_is_each_spawner_with_a_vitals_row_placed_in_the_frame() {
        let script = SliceScript {
            entities: vec![
                ScriptEntity {
                    id: SPAWNER_ID,
                    local: at(OFFSET),
                    spawner: Some(Spawner::default()),
                    variant: Some(VitalsVariant {
                        vitals_id: SOLDIER.to_owned(),
                        category_id: CATEGORY.to_owned(),
                        level: LEVEL,
                    }),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: WAYPOINT_ID,
                    parent: Some(SPAWNER_ID),
                    local: at(OFFSET),
                    ..ScriptEntity::default()
                },
            ],
        };

        let mobs = scene_mobs(&script, &at(CAPITAL));

        assert_eq!(
            mobs,
            vec![SceneMob {
                vitals_id: SOLDIER.to_owned(),
                category_id: CATEGORY.to_owned(),
                level: LEVEL,
                position: [109.25, 200.5, 30.0],
            }]
        );
    }
}
