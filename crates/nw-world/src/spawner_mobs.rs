// SPDX-License-Identifier: AGPL-3.0-or-later
//! the mobs that the spawner entities of slices name, and what their spawners give the vitals
//! spawns on their places: the level of the area ([`AreaLevels`]), the respawn times and what the
//! refresh zones do to them ([`crate::refresh_zones`])

use std::collections::HashMap;

use nw_formats::objectstream::{Element, lowercase_crc32};

use crate::alias_spawners::{NEXT_CELLS, cell_of, on_place};
use crate::area_levels::AreaLevels;
use crate::child_slices::position_of;
use crate::level_script::{ScriptEntity, SliceScript, SpawnerKind, Transform};
use crate::records::{Position, SpawnerRespawn, VitalsSpawn};
use crate::refresh_zones::{ZoneUse, zone_uses};

/// a mob that a spawner entity names, at a place in its slice (a [`Transform`]) or in the world
/// (a [`WorldPlace`])
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnerMob<P> {
    /// its vitals row
    pub row: u32,
    /// where it stands
    pub at: P,
    /// `m_useTerritoryLevelOverride`
    pub takes_area_level: bool,
    /// its spawner's respawn times
    pub respawn: Option<SpawnerRespawn>,
}

/// where a mob stands in the world and the way it faces ([`Transform::facing_rad`])
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldPlace {
    /// its place
    pub position: Position,
    /// its facing
    pub yaw_rad: f32,
}

impl SpawnerMob<Transform> {
    /// this mob in its slice placed at `placed`
    pub fn placed_at(&self, placed: &Transform) -> SpawnerMob<WorldPlace> {
        let at = placed.then(&self.at);
        SpawnerMob {
            row: self.row,
            at: WorldPlace {
                position: position_of(&at),
                yaw_rad: at.facing_rad(),
            },
            takes_area_level: self.takes_area_level,
            respawn: self.respawn.clone(),
        }
    }
}

/// the mobs that the spawner entities of `script`, the slice whose root is `root`, name
pub fn spawner_mobs(script: &SliceScript, root: &Element) -> Vec<SpawnerMob<Transform>> {
    if !script
        .entities
        .iter()
        .any(|entity| entity.variant.is_some())
    {
        return Vec::new();
    }
    let zone_uses = zone_uses(root);
    script
        .entities
        .iter()
        .filter_map(|entity| {
            let variant = entity.variant.as_ref()?;
            Some(SpawnerMob {
                row: lowercase_crc32(&variant.vitals_id),
                at: script.placement_of(entity.id),
                takes_area_level: variant.takes_area_level,
                respawn: respawn_of(entity, &zone_uses),
            })
        })
        .collect()
}

/// the respawn times of the spawner of `entity`, one of a slice whose spawners the zones use as
/// `zone_uses` says ([`zone_uses`]); its zones are not known before it has a place in the world.
/// `None` for a point spawner that no zone uses and that does not spawn after a death
/// (`m_respawnAfterDeath`): its cooldown is no comeback time. retail: the bomber of
/// `cage_go_smash_ai`, 15 s, was still dead after 130.5 s
pub fn respawn_of(
    entity: &ScriptEntity,
    zone_uses: &HashMap<u64, ZoneUse>,
) -> Option<SpawnerRespawn> {
    let rules = entity.rules?;
    let zone_use = zone_uses.get(&entity.id).copied().unwrap_or_default();
    let comes_back =
        rules.kind == SpawnerKind::Area || rules.respawn_after_death || zone_use != ZoneUse::None;
    comes_back.then(|| SpawnerRespawn {
        kind: rules.kind,
        range_s: rules.respawn_s,
        zone_use,
        zones: Vec::new(),
    })
}

/// gives each spawn of `vitals` what the spawner of a mob of `mobs` of its row on its place says:
/// the way it faces, the level of its area (`levels`) and the respawn times. two spawners on one
/// place: the facing of the first and the times of the one with the greater most time
pub fn set_spawner_rules(
    vitals: &mut [VitalsSpawn],
    mobs: &[SpawnerMob<WorldPlace>],
    levels: &AreaLevels,
) {
    let mut by_cell: HashMap<(u32, [i32; 2]), Vec<&SpawnerMob<WorldPlace>>> = HashMap::new();
    for mob in mobs {
        by_cell
            .entry((mob.row, cell_of(&mob.at.position)))
            .or_default()
            .push(mob);
    }
    for spawn in vitals {
        let [x, y] = cell_of(&spawn.position);
        let on_spawn: Vec<_> = NEXT_CELLS
            .iter()
            .flat_map(|dx| NEXT_CELLS.iter().map(move |dy| [x + dx, y + dy]))
            .filter_map(|cell| by_cell.get(&(spawn.vitals_id, cell)))
            .flatten()
            .filter(|mob| on_place(&spawn.position, &mob.at.position))
            .collect();
        if let Some(first) = on_spawn.first() {
            spawn.yaw_rad = first.at.yaw_rad;
        }
        if on_spawn.iter().any(|mob| mob.takes_area_level)
            && let Some(level) = levels.level(&spawn.territory_ids)
        {
            spawn.level = level;
        }
        spawn.respawn = on_spawn
            .iter()
            .filter_map(|mob| mob.respawn.as_ref())
            .max_by(|a, b| a.range_s[1].total_cmp(&b.range_s[1]))
            .cloned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level_script::{SpawnerRules, VitalsVariant};

    const ROW: u32 = 7;
    const OTHER_ROW: u32 = 8;
    const OWN_LEVEL: u32 = 60;
    const AREA: u16 = 9178;
    const AREA_LEVEL: u32 = 63;
    const PLACE: Position = [5510.0, 7707.0, 40.0];
    const YAW_RAD: f32 = 1.5;
    const LONG: SpawnerRespawn = SpawnerRespawn {
        kind: SpawnerKind::Point,
        range_s: [15.0, 360.0],
        zone_use: ZoneUse::None,
        zones: Vec::new(),
    };
    const SHORT: SpawnerRespawn = SpawnerRespawn {
        kind: SpawnerKind::Area,
        range_s: [9.0, 9.0],
        zone_use: ZoneUse::None,
        zones: Vec::new(),
    };

    fn spawn(row: u32, position: Position) -> VitalsSpawn {
        VitalsSpawn {
            vitals_id: row,
            level: OWN_LEVEL,
            position,
            territory_ids: vec![AREA],
            ..VitalsSpawn::default()
        }
    }

    fn mob(takes_area_level: bool, respawn: Option<SpawnerRespawn>) -> SpawnerMob<WorldPlace> {
        SpawnerMob {
            row: ROW,
            at: WorldPlace {
                position: PLACE,
                yaw_rad: YAW_RAD,
            },
            takes_area_level,
            respawn,
        }
    }

    /// the facing of a retail mob: 0 looks north, a turn to the left is positive
    #[test]
    fn a_placed_mob_faces_the_way_of_its_slice_and_its_spawner() {
        const HALF_TURN: f32 = std::f32::consts::FRAC_1_SQRT_2;
        let quarter = Transform::placed([1.0, 2.0, 3.0], [0.0, 0.0, HALF_TURN, HALF_TURN], 1.0);
        let in_slice = |at| SpawnerMob {
            row: ROW,
            at,
            takes_area_level: false,
            respawn: None,
        };
        let yaw_of = |mob: SpawnerMob<Transform>| mob.placed_at(&quarter).at.yaw_rad;
        let near = |yaw: f32, wanted: f32| (yaw.abs() - wanted).abs() < 0.001;
        let west = yaw_of(in_slice(Transform::default()));
        assert!(
            west > 0.0 && near(west, std::f32::consts::FRAC_PI_2),
            "{west}"
        );
        assert!(near(yaw_of(in_slice(quarter)), std::f32::consts::PI));
    }

    #[test]
    fn only_a_mob_on_its_spawner_takes_the_spawners_rules() {
        let levels = AreaLevels::of([(AREA.into(), Some(AREA_LEVEL.into()))]);
        let elsewhere = [PLACE[0] + 1.0, PLACE[1], PLACE[2]];
        let start = vec![
            spawn(ROW, PLACE),
            spawn(OTHER_ROW, PLACE),
            spawn(ROW, elsewhere),
        ];

        let mut vitals = start.clone();
        set_spawner_rules(
            &mut vitals,
            &[mob(true, Some(SHORT)), mob(false, Some(LONG))],
            &levels,
        );
        assert_eq!(
            vitals[0],
            VitalsSpawn {
                level: AREA_LEVEL,
                yaw_rad: YAW_RAD,
                respawn: Some(LONG),
                ..start[0].clone()
            }
        );
        assert_eq!(vitals[1..], start[1..]);

        let mut vitals = start.clone();
        set_spawner_rules(&mut vitals, &[mob(false, None)], &levels);
        assert_eq!(
            vitals[0],
            VitalsSpawn {
                yaw_rad: YAW_RAD,
                ..start[0].clone()
            },
            "a spawner with no switch and no times"
        );
        assert_eq!(vitals[1..], start[1..]);
    }

    #[test]
    fn a_slice_names_the_mobs_of_its_spawners() {
        const COYOTE: &str = "Desert_Coyote_60";
        let script = SliceScript {
            entities: vec![ScriptEntity {
                id: 1,
                variant: Some(VitalsVariant {
                    vitals_id: COYOTE.to_owned(),
                    takes_area_level: true,
                    ..VitalsVariant::default()
                }),
                rules: Some(SpawnerRules {
                    kind: LONG.kind,
                    live_count: 0,
                    respawn_s: LONG.range_s,
                    spawn_on_enable: true,
                    respawn_after_death: true,
                    maintain_population: false,
                }),
                ..ScriptEntity::default()
            }],
        };

        assert_eq!(
            spawner_mobs(&script, &Element::default()),
            [SpawnerMob {
                row: lowercase_crc32(COYOTE),
                at: Transform::default(),
                takes_area_level: true,
                respawn: Some(LONG),
            }]
        );
    }

    #[test]
    fn a_point_spawner_that_does_not_spawn_after_a_death_has_no_comeback_time() {
        const ID: u64 = 1;
        let times = |kind, respawn_after_death, zone_use| {
            let entity = ScriptEntity {
                id: ID,
                rules: Some(SpawnerRules {
                    kind,
                    live_count: 0,
                    respawn_s: [15.0, 15.0],
                    spawn_on_enable: true,
                    respawn_after_death,
                    maintain_population: false,
                }),
                ..ScriptEntity::default()
            };
            respawn_of(&entity, &HashMap::from([(ID, zone_use)]))
        };
        assert_eq!(times(SpawnerKind::Point, false, ZoneUse::None), None);
        assert!(times(SpawnerKind::Point, true, ZoneUse::None).is_some());
        assert!(times(SpawnerKind::Point, false, ZoneUse::Refresh).is_some());
        assert!(times(SpawnerKind::Area, false, ZoneUse::None).is_some());
    }
}
