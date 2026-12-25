// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool structure-boxes`: the structure hit box file ([`nw_world::structure_boxes`])
//! from the game paks: every spawn group capital of the open world (the capitals that
//! `dungeon-scripts` reads as spawn groups), each slice its spawners spawn (their slice asset and
//! the entries of their alias asset), and in that slice each entity whose rigid body of filter
//! `DamageableStructure` holds a box ([`nw_world::level_script::DamageBox`]), or a physics mesh (the
//! box around it, [`structure_mesh_boxes`]): the box placed at
//! each location of the spawner (the capital's placement after the location's place in the group
//! slice, then the entity's place in the structure slice), with the structure's vitals row and
//! its spawner's respawn time.
//!
//! Observed (build 25810808): the Demon Storm veil of Monarch's Bluffs
//! (`worldevent_destr_starterbeach_cave_veil_00`) is spawned by
//! `CoatGen\efc337e6\WorldEvent_SpawnGroup_Single_Master_1411967112` at 7347.94, 2887.39, 63.37,
//! turned 60 degrees about z; its `Collision` entity's box (half size 1.6 x 2.5 x 4 m around
//! -1.6, 0.5, 4) stands where the player stood to hit it: the 161 swings of the playtest of
//! 2026-11-30 that touched nothing came from 3.24 m of the spawn point, at the box's face.

use std::path::PathBuf;

use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, STRUCTURE_BOXES};
use nw_world::level_script::{DamageBox, SliceScript, Transform};
use nw_world::structure_boxes::{StructureBox, StructureBoxes};

use crate::collision::{PakIndex, structure_mesh_boxes};
use crate::dungeon_scripts::{
    PakSlices, SliceSource, is_spawn_group, position_of, read_alias, read_script, script_placements,
};
use crate::error::ToolError;

/// How far the up axis of a placed box may lean before it is no upright box, as the cosine's
/// shortfall (our engineering limit: about 1 degree).
const UPRIGHT_SLACK: f64 = 2e-4;

/// What `structure-boxes` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StructureBoxesReport {
    /// The file.
    pub path: PathBuf,
    /// The spawn group capitals read.
    pub groups: usize,
    /// The boxes written.
    pub boxes: usize,
    /// Boxes left out: their placement leans (the file keeps upright boxes only).
    pub leaning: usize,
    /// Slice or alias paths named but not in the paks.
    pub missing_slices: Vec<String>,
}

/// Whether `place` keeps the up axis up (a turn about z only).
fn upright(place: &Transform) -> bool {
    let [_, _, scale] = place.scale();
    scale > 0.0 && place.basis[2][2] / scale >= 1.0 - UPRIGHT_SLACK
}

/// The box `hit` of an entity placed at `place` (world): its middle, half size and yaw in the
/// world; `None` when the placement leans.
#[allow(clippy::cast_possible_truncation, reason = "world metres and degrees")]
pub fn placed_box(
    vitals_id: &str,
    slice: &str,
    (spawn, place): (&Transform, &Transform),
    hit: DamageBox,
    respawn_s: Option<[f32; 2]>,
) -> Option<StructureBox> {
    if !upright(place) {
        return None;
    }
    let centre = place.then(&Transform {
        translation: hit.centre.map(f64::from),
        ..Transform::default()
    });
    let scale = place.scale();
    Some(StructureBox {
        vitals_id: vitals_id.to_owned(),
        slice: slice.to_owned(),
        spawn: position_of(spawn),
        spawn_yaw_deg: spawn.yaw_degrees() as f32,
        centre: position_of(&centre),
        half_extents: std::array::from_fn(|axis| hit.half_extents[axis] * scale[axis] as f32),
        yaw_deg: place.yaw_degrees() as f32,
        respawn_s,
    })
}

/// The boxes of the structure slice `structure` (at `slice`) spawned at `spawn` (world), with
/// its spawner's respawn time `respawn_s`; the count of leaning ones left out.
pub fn structure_boxes(
    structure: &SliceScript,
    slice: &str,
    spawn: &Transform,
    respawn_s: Option<[f32; 2]>,
) -> (Vec<StructureBox>, usize) {
    let Some(vitals_id) = structure
        .variant()
        .map(|variant| variant.vitals_id.as_str())
        .or_else(|| structure.creature_vitals())
    else {
        return (Vec::new(), 0);
    };
    let mut boxes = Vec::new();
    let mut leaning = 0;
    for entity in &structure.entities {
        let Some(hit) = entity.damage_box else {
            continue;
        };
        let place = spawn.then(&structure.placement_of(entity.id));
        match placed_box(vitals_id, slice, (spawn, &place), hit, respawn_s) {
            Some(found) => boxes.push(found),
            None => leaning += 1,
        }
    }
    (boxes, leaning)
}

/// Writes the structure hit box file of `layout` from the paks of `index`.
///
/// # Errors
///
/// Returns [`ToolError`] when a capitals file, a slice or an alias asset cannot be read, or the
/// file cannot be written.
pub fn build_structure_boxes(
    index: &PakIndex,
    layout: &ContentLayout,
) -> Result<StructureBoxesReport, ToolError> {
    let mut slices = PakSlices::new(index);
    let mut report = StructureBoxesReport::default();
    let mut boxes = Vec::new();
    for (path, capital) in script_placements(index, OPEN_WORLD_LEVEL, is_spawn_group)? {
        report.groups += 1;
        let Some(group) = read_script(&mut slices, &path, &mut report.missing_slices)? else {
            continue;
        };
        for entity in &group.entities {
            let Some(spawner) = &entity.spawner else {
                continue;
            };
            let mut spawned = Vec::new();
            if let Some(slice) = &spawner.slice {
                spawned.push(slices.asset_path(slice)?);
            }
            if let Some(alias) = &spawner.alias {
                let alias_path = slices.asset_path(alias)?;
                for entry in read_alias(&mut slices, &alias_path, &mut report.missing_slices)? {
                    spawned.push(slices.asset_path(&entry.slice)?);
                }
            }
            let places: Vec<Transform> = if spawner.locations.is_empty() {
                vec![capital.then(&group.placement_of(entity.id))]
            } else {
                spawner
                    .locations
                    .iter()
                    .map(|location| capital.then(&group.placement_of(*location)))
                    .collect()
            };
            let respawn_s = entity.rules.map(|rules| rules.respawn_s);
            for slice in spawned {
                let Some(structure) = read_script(&mut slices, &slice, &mut report.missing_slices)?
                else {
                    continue;
                };
                let mut structure = SliceScript::clone(&structure);
                if structure.variant().is_some() || structure.creature_vitals().is_some() {
                    let meshes = structure_mesh_boxes(index, &slice)?;
                    for entity in &mut structure.entities {
                        entity.damage_box = entity
                            .damage_box
                            .or_else(|| meshes.get(&entity.id).copied());
                    }
                }
                for place in &places {
                    let (found, leaning) = structure_boxes(&structure, &slice, place, respawn_s);
                    report.leaning += leaning;
                    boxes.extend(found);
                }
            }
        }
    }
    let table = StructureBoxes::of(boxes);
    report.boxes = table.boxes.len();
    report.path = layout.file(STRUCTURE_BOXES);
    table.write(&report.path)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_world::level_script::{ScriptEntity, VitalsVariant};

    /// The veil's spawn group capital: 7347.94, 2887.39, 63.37, turned 60 degrees about z
    /// (x, y, z, w).
    const VEIL_PLACE: [f32; 3] = [7347.94, 2887.39, 63.37];
    const VEIL_TURN: [f32; 4] = [0.0, 0.0, 0.5, 0.866_025_4];
    /// The Windsward veil's scale.
    const WINDSWARD_SCALE: f32 = 0.765_399_7;
    /// The veil's `Collision` box in its slice.
    const VEIL_BOX: DamageBox = DamageBox {
        centre: [-1.6, 0.5, 4.0],
        half_extents: [1.6, 2.5, 4.0],
    };
    const SLICE: &str = "slices/worldevents/starterbeach/cave/worldevent_destr_starterbeach_cave_veil_00.dynamicslice";
    /// How far a computed value may be from the expected one.
    const TOLERANCE: f32 = 0.01;

    fn veil_slice() -> SliceScript {
        SliceScript {
            entities: vec![
                ScriptEntity {
                    id: 1,
                    name: "WorldEvent_Destr_StarterBeach_Cave_Veil_00".to_owned(),
                    variant: None,
                    creature_vitals: Some("Darkness_Hive_Membrane_5".to_owned()),
                    has_vitals: true,
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: 2,
                    name: "Collision".to_owned(),
                    parent: Some(1),
                    damage_box: Some(VEIL_BOX),
                    ..ScriptEntity::default()
                },
            ],
        }
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < TOLERANCE)
    }

    #[test]
    fn the_veil_box_stands_turned_with_its_spawn_group() {
        let spawn = Transform::placed(VEIL_PLACE, VEIL_TURN, 1.0);
        let (boxes, leaning) = structure_boxes(&veil_slice(), SLICE, &spawn, Some([10.0, 10.0]));
        assert_eq!(leaning, 0);
        let [veil] = boxes.as_slice() else {
            panic!("one box: {boxes:?}");
        };
        assert_eq!(veil.vitals_id, "Darkness_Hive_Membrane_5");
        assert!(near(veil.spawn, VEIL_PLACE), "{veil:?}");
        // -1.6, 0.5 turned 60 degrees: -1.233, -1.136.
        assert!(
            near(veil.centre, [7346.707, 2886.254, 67.37]),
            "{:?}",
            veil.centre
        );
        assert!(near(veil.half_extents, VEIL_BOX.half_extents));
        assert!((veil.yaw_deg - 60.0).abs() < TOLERANCE, "{}", veil.yaw_deg);
        assert!((veil.spawn_yaw_deg - 60.0).abs() < TOLERANCE);
        assert_eq!(veil.respawn_s, Some([10.0, 10.0]));
    }

    #[test]
    fn a_scaled_placement_scales_the_box_and_a_leaning_one_is_left_out() {
        let scaled = Transform::placed(VEIL_PLACE, [0.0, 0.0, 0.0, 1.0], WINDSWARD_SCALE);
        let (boxes, _) = structure_boxes(&veil_slice(), SLICE, &scaled, None);
        assert!(near(
            boxes[0].half_extents,
            VEIL_BOX.half_extents.map(|half| half * WINDSWARD_SCALE)
        ));
        // A quarter turn about x.
        let leaning = Transform::placed(
            VEIL_PLACE,
            [
                std::f32::consts::FRAC_1_SQRT_2,
                0.0,
                0.0,
                std::f32::consts::FRAC_1_SQRT_2,
            ],
            1.0,
        );
        let (boxes, left_out) = structure_boxes(&veil_slice(), SLICE, &leaning, None);
        assert!(boxes.is_empty());
        assert_eq!(left_out, 1);
    }

    /// The Mourningdale lighthouse veil: its slice stretches the mesh by 0.29, 3 and 2.01.
    #[test]
    fn a_stretched_structure_s_box_stretches_along_each_axis() {
        let stretched = Transform {
            basis: [[0.29, 0.0, 0.0], [0.0, 3.0, 0.0], [0.0, 0.0, 2.01]],
            translation: VEIL_PLACE.map(f64::from),
        };
        let hit = DamageBox {
            centre: [0.0, 0.0, 3.411],
            half_extents: [3.217, 1.739, 3.368],
        };
        let veil = placed_box("veil", SLICE, (&stretched, &stretched), hit, None).expect("upright");
        assert!(near(veil.half_extents, [0.933, 5.217, 6.770]), "{veil:?}");
        // It stands on the ground, not 6 m over it.
        assert!((veil.centre[2] - veil.half_extents[2] - VEIL_PLACE[2]).abs() < 0.1);
    }

    #[test]
    fn a_slice_without_a_vitals_row_has_no_box() {
        let mut slice = veil_slice();
        slice.entities[0].creature_vitals = None;
        slice.entities[0].variant = None::<VitalsVariant>;
        let spawn = Transform::placed(VEIL_PLACE, VEIL_TURN, 1.0);
        assert!(structure_boxes(&slice, SLICE, &spawn, None).0.is_empty());
    }
}
