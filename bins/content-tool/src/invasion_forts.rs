// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool invasion-forts`: the invasion of each fort ([`nw_content::invasion_forts`]), from
//! the game paks and the content bundle.
//!
//! - **Encounter**: the fort slice itself (its encounter manager and stages). The stage that no
//!   `m_userWave` marks is the defense; the others are the waves, in the order of their numbers.
//! - **Waves**: each row of a stage's timeline names a wave group slice, or an alias of them with
//!   weights, and the entity it comes at, which has its lane.
//! - **Wave groups**: each spawner of a group spawns `m_liveCount` of a mob slice in the area of
//!   its location, when a delayed event of the group turns it on.
//! - **Mobs**: the vitals row and the objectives (`Objective_priorities`) of the mob's own slice,
//!   the level of that row.
//! - **Points**: `InvasionContribution`.

use std::collections::HashMap;
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::invasion_forts::{
    ContributionReward, Egg, FallbackPlace, GroupChoice, GroupMob, GroupSpawn, GuardBox,
    InvasionEncounter, InvasionFort, InvasionWave, ObjectiveKind, ObjectiveRule, TableFile,
    WaveGroup, WaveSpawn,
};
use nw_content::layout::{ContentLayout, INVASION_FORTS, OPEN_WORLD_LEVEL};
use nw_content::service_table;
use nw_content::war_forts::rows::StructureRow;
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::capitals::capital_id;
use nw_world::collision::Geometry;
use nw_world::level_script::{
    AssetRef, EncounterStage, ObjectiveKind as StageObjectiveKind, ScriptEntity, SpawnDefinition,
    Spawner, SpawnerKind,
};
use nw_world::slice_components::{ReplicatedComponent, replicated_components};
use nw_world::slice_triggers::TriggerEvent;
use nw_world::stations::OWNERSHIP;
use nw_world::territory_areas::LevelTerritoryAreas;

use crate::ai_data::launchers::{hatch_s, spawner};
use crate::ai_data::projectile_component;
use crate::collision::PakIndex;
use crate::dungeon_scripts::{
    PakSlices, ScriptCapital, position_of, read_alias, script_capitals, vitals_levels,
};
use crate::error::ToolError;
use crate::player_attacks::ammo_slice;
use crate::slice_states::{ENCOUNTER_MANAGER, ENCOUNTER_STAGE, member, rest_state};
use crate::town_stations::settlement_territory;
use crate::war_forts::{FORT_PREFIX, SiegeSlices, Slice, file_of, yaw_of};

/// The field of a spawner that numbers its structure in the siege data.
const FORT_SPAWN_ID: &str = "m_fortSpawnId";
/// The kinds of objective a mob slice goes for.
const PRIORITIES: &str = "Objective_priorities";
/// The component number of every card.
const CARD_COMPONENT: u64 = 0;
/// The user type of an attacker's offset.
const ATTACKER_OFFSET: u32 = 0;
/// The weight of a group that a row names itself.
const WHOLE_PERCENT: u32 = 100;
/// The points table of an invasion and its ids.
const CONTRIBUTION: &str = "InvasionContribution";
const KILL_POINTS: &str = "Spawn_Killed";
const WAVE_POINTS: &str = "Wave_Started";

/// What `invasion-forts` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InvasionFortsReport {
    /// The file.
    pub path: PathBuf,
    /// The territories of the forts.
    pub territories: Vec<u16>,
    /// The spawns of all their waves.
    pub spawns: usize,
    /// The wave groups.
    pub groups: usize,
    /// The slices that are an objective.
    pub objectives: usize,
}

/// Writes the invasion fort table of `layout` from the paks of `index` and the rows of `tables`.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read, a slice lacks a part that every slice of
/// its kind has, or the file cannot be written.
pub fn build_invasion_forts(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<InvasionFortsReport, ToolError> {
    let areas = LevelTerritoryAreas::load(layout, OPEN_WORLD_LEVEL)?;
    let siege = SiegeSlices::read(index, tables)?;
    let mut maker = Maker {
        index,
        tables,
        slices: PakSlices::new(index),
        levels: vitals_levels(tables),
        points: points_of(tables),
        siege,
        groups: Vec::new(),
        group_index: HashMap::new(),
    };
    let capitals = script_capitals(index, OPEN_WORLD_LEVEL, |path| {
        index.has(path) && file_of(path).starts_with(FORT_PREFIX)
    })?;
    let mut forts = Vec::new();
    for capital in &capitals {
        let mut fort = maker.fort(capital)?;
        let [x, y, _] = fort.place;
        fort.territory = settlement_territory(&areas.areas, x, y)
            .ok_or(ToolError::SettlementTerritory { x, y })?;
        forts.push(fort);
    }
    forts.sort_by_key(|fort| fort.territory);
    let file = TableFile {
        forts,
        objectives: maker.objectives()?,
        groups: maker.groups,
    };
    let report = InvasionFortsReport {
        path: layout.file(INVASION_FORTS),
        territories: file.forts.iter().map(|fort| fort.territory).collect(),
        spawns: file
            .forts
            .iter()
            .flat_map(|fort| &fort.waves)
            .map(|wave| wave.spawns.len())
            .sum(),
        groups: file.groups.len(),
        objectives: file.objectives.len(),
    };
    service_table::write(&file, &report.path)?;
    Ok(report)
}

/// The points of each id of [`CONTRIBUTION`], lower case, with no spaces.
fn points_of(tables: &Tables) -> HashMap<String, u32> {
    tables
        .contribution_data
        .iter()
        .filter(|table| table.unique_id == CONTRIBUTION)
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            Some((
                points_id(&row.contribution_id),
                u32::try_from(row.value).ok()?,
            ))
        })
        .collect()
}

fn points_id(id: &str) -> String {
    id.replace(' ', "").to_lowercase()
}

struct Maker<'a> {
    index: &'a PakIndex,
    tables: &'a Tables,
    slices: PakSlices<'a>,
    /// The level of each vitals row, by lower-case id.
    levels: HashMap<String, u32>,
    points: HashMap<String, u32>,
    siege: SiegeSlices,
    groups: Vec<WaveGroup>,
    /// The index of each group, by pak path.
    group_index: HashMap<String, usize>,
}

impl Maker<'_> {
    fn fort(&mut self, capital: &ScriptCapital) -> Result<InvasionFort, ToolError> {
        let slice = Slice::entry(self.index, &capital.script)?;
        let components = replicated_components(&slice.root);
        let stage_component = |entity: &ScriptEntity| {
            components
                .iter()
                .find(|part| part.class == ENCOUNTER_STAGE && part.entity_id == entity.id)
                .map(|part| u64::from(part.index))
                .ok_or_else(|| slice.lacks("stage component"))
        };
        let stages: Vec<(&ScriptEntity, &EncounterStage)> = slice
            .script
            .entities
            .iter()
            .filter_map(|entity| Some((entity, entity.stage.as_ref()?)))
            .collect();
        let (defense, setup) = stages
            .iter()
            .find(|(_, stage)| !stage.user_wave)
            .ok_or_else(|| slice.lacks("defense stage"))?;
        let mut waves = stages
            .iter()
            .filter(|(_, stage)| stage.user_wave)
            .map(|(entity, stage)| {
                let number = wave_number(&entity.name).ok_or_else(|| slice.lacks("wave number"))?;
                Ok((number, stage_component(entity)?, *stage))
            })
            .collect::<Result<Vec<_>, ToolError>>()?;
        waves.sort_by_key(|(number, ..)| *number);
        let id = capital_id(&capital.guid).ok_or_else(|| slice.lacks("capital id"))?;
        let (won, lost) = rewards(&slice)?;
        let (claim, fallbacks) = self.objects(&slice, capital, setup)?;
        Ok(InvasionFort {
            territory: 0,
            place: position_of(&capital.place),
            encounter: encounter(&slice, &components, id, stage_component(defense)?)?,
            claim,
            fallbacks,
            waves: waves
                .into_iter()
                .map(|(number, component, stage)| {
                    self.wave(&slice, capital, (number, component), stage)
                })
                .collect::<Result<Vec<_>, _>>()?,
            won,
            lost,
        })
    }

    /// The claim (the slice whose loss fails the stage `setup`) and the fallback places that the
    /// defense stage spawns.
    fn objects(
        &self,
        slice: &Slice,
        capital: &ScriptCapital,
        setup: &EncounterStage,
    ) -> Result<(StructureRow, Vec<FallbackPlace>), ToolError> {
        let tracked = setup
            .objectives
            .iter()
            .filter(|objective| objective.failure)
            .find_map(|objective| match &objective.kind {
                StageObjectiveKind::SliceDestroyed { slice, .. } => slice.as_ref(),
                _ => None,
            })
            .ok_or_else(|| slice.lacks("slice whose loss fails it"))?;
        let mut claim = None;
        let mut fallbacks = Vec::new();
        for spawn in &setup.spawns {
            let Some(named) = &spawn.slice else { continue };
            for location in &spawn.locations {
                let at = capital.place.then(&slice.script.placement_of(*location));
                let lanes = slice.lanes(*location);
                let path = self.siege.path_of(named);
                if named.guid == tracked.guid {
                    let major = slice
                        .parts()
                        .iter()
                        .filter(|part| part.entity_id == *location)
                        .find_map(|part| part.number(FORT_SPAWN_ID));
                    claim = Some(StructureRow {
                        major,
                        lanes,
                        ..self.siege.structure(&path, &at)?
                    });
                } else if self
                    .objective(self.siege.slice(&path)?)?
                    .is_some_and(|rule| rule.kind == ObjectiveKind::Fallback)
                {
                    fallbacks.push(FallbackPlace {
                        asset: named.guid,
                        place: position_of(&at),
                        yaw: yaw_of(&at),
                        lanes,
                    });
                }
            }
        }
        Ok((claim.ok_or_else(|| slice.lacks("claim"))?, fallbacks))
    }

    fn wave(
        &mut self,
        slice: &Slice,
        capital: &ScriptCapital,
        (number, component): (u32, u64),
        stage: &EncounterStage,
    ) -> Result<InvasionWave, ToolError> {
        let mut spawns = Vec::new();
        for row in &stage.spawns {
            let choices = self.choices(slice, row)?;
            for (_, location) in (0..row.count).zip(row.locations.iter().cycle()) {
                let at = capital.place.then(&slice.script.placement_of(*location));
                spawns.push(WaveSpawn {
                    after_s: row.delay_s,
                    choices: choices.clone(),
                    place: position_of(&at),
                    lanes: slice.lanes(*location),
                });
            }
        }
        spawns.sort_by_key(|spawn| spawn.after_s);
        Ok(InvasionWave {
            component,
            length_s: stage
                .objectives
                .iter()
                .map(|objective| objective.time_limit_s)
                .max()
                .ok_or_else(|| slice.lacks("length of a wave"))?,
            points: self
                .points
                .get(&points_id(&format!("{WAVE_POINTS}:{number}")))
                .copied()
                .unwrap_or_default(),
            spawns,
        })
    }

    /// The groups that the timeline row `row` picks one of.
    fn choices(
        &mut self,
        slice: &Slice,
        row: &SpawnDefinition,
    ) -> Result<Vec<GroupChoice>, ToolError> {
        self.named(slice, (row.slice.as_ref(), row.alias.as_ref()))?
            .into_iter()
            .map(|(named, percent)| {
                Ok(GroupChoice {
                    group: self.group(&named)?,
                    percent,
                })
            })
            .collect()
    }

    /// The slices that a spawner of `holder` with this slice or alias picks one of, with their
    /// weights.
    fn named(
        &mut self,
        holder: &Slice,
        (slice, alias): (Option<&AssetRef>, Option<&AssetRef>),
    ) -> Result<Vec<(AssetRef, u32)>, ToolError> {
        let set = |asset: &&AssetRef| asset.guid != [0; 16] && !asset.path.is_empty();
        if let Some(slice) = slice.filter(set) {
            return Ok(vec![(slice.clone(), WHOLE_PERCENT)]);
        }
        let alias = alias
            .filter(set)
            .ok_or_else(|| holder.lacks("slice of a spawner"))?;
        let entries = read_alias(&mut self.slices, &alias.path, &mut Vec::new())?;
        if entries.is_empty() {
            return Err(ToolError::MissingEntry(alias.path.clone()));
        }
        Ok(entries
            .into_iter()
            .map(|entry| (entry.slice, entry.percent))
            .collect())
    }

    /// The index of the wave group `named`, read once.
    fn group(&mut self, named: &AssetRef) -> Result<usize, ToolError> {
        let path = self.siege.path_of(named);
        if let Some(index) = self.group_index.get(&path) {
            return Ok(*index);
        }
        let slice = Slice::entry(self.index, &path)?;
        let group = if slice.part_with(PRIORITIES, "objective priorities").is_ok() {
            // A row may bring one mob itself (the fire cannon).
            WaveGroup {
                spawns: vec![GroupSpawn {
                    count: 1,
                    choices: vec![self.mob(named, WHOLE_PERCENT)?],
                }],
                slice: slice.path,
                ..WaveGroup::default()
            }
        } else {
            self.wave_group(&slice)?
        };
        let index = self.groups.len();
        self.groups.push(group);
        self.group_index.insert(path, index);
        Ok(index)
    }

    fn wave_group(&mut self, slice: &Slice) -> Result<WaveGroup, ToolError> {
        let mut group = WaveGroup {
            slice: slice.path.clone(),
            ..WaveGroup::default()
        };
        for entity in &slice.script.entities {
            let (Some(spawner), Some(rules)) = (&entity.spawner, &entity.rules) else {
                continue;
            };
            if rules.kind != SpawnerKind::Area {
                continue;
            }
            let choices = self.mob_choices(slice, spawner)?;
            group.spawns.push(GroupSpawn {
                count: rules.live_count,
                choices,
            });
            let area = spawner
                .locations
                .iter()
                .filter_map(|location| slice.script.entity(*location)?.shape.as_ref())
                .find_map(|shape| match shape {
                    Geometry::Cylinder { radius, .. } => Some(*radius),
                    _ => None,
                });
            group.radius_m = group.radius_m.max(area.unwrap_or_default());
            let turned_on = slice
                .script
                .timed_events()
                .filter(|(_, target, event)| {
                    *event == TriggerEvent::Activate
                        && slice.hangs_on(entity.id, &[*target].into_iter().collect())
                })
                .map(|(delay_s, ..)| delay_s)
                .fold(0.0, f32::max);
            group.delay_s = group.delay_s.max(turned_on);
        }
        if group.spawns.is_empty() {
            return Err(slice.lacks("mobs of a wave group"));
        }
        Ok(group)
    }

    /// The mobs that the spawner `spawner` of `holder` picks one of.
    fn mob_choices(
        &mut self,
        holder: &Slice,
        spawner: &Spawner,
    ) -> Result<Vec<GroupMob>, ToolError> {
        self.named(holder, (spawner.slice.as_ref(), spawner.alias.as_ref()))?
            .iter()
            .map(|(named, percent)| self.mob(named, *percent))
            .collect()
    }

    /// What the shots of the mob slice `slice` leave that a mob comes out of; `None` for one
    /// that shoots nothing or whose shots leave no spawner.
    fn egg(&mut self, slice: &Slice) -> Result<Option<Egg>, ToolError> {
        let ammo = spawner(slice).and_then(|part| part.text("m_ammoId"));
        let Some(ammo) = ammo else {
            return Ok(None);
        };
        let shot = ammo_slice(self.tables, ammo).ok_or_else(|| slice.lacks("known ammunition"))?;
        let shot = Slice::entry(self.index, &shot)?;
        let Some((.., Some(left))) = projectile_component(&shot.root) else {
            return Ok(None);
        };
        let left = Slice::entry(self.index, &self.siege.path_of(&left))?;
        let spawner = left
            .script
            .entities
            .iter()
            .find_map(|entity| entity.spawner.as_ref());
        let Some((after_s, spawner)) = hatch_s(&left.script).zip(spawner) else {
            return Ok(None);
        };
        let choices = self.mob_choices(&left, spawner)?;
        Ok(Some(Egg { after_s, choices }))
    }

    fn mob(&mut self, named: &AssetRef, percent: u32) -> Result<GroupMob, ToolError> {
        let slice = Slice::entry(self.index, &self.siege.path_of(named))?;
        let vitals = slice
            .script
            .creature_vitals()
            .ok_or_else(|| slice.lacks("vitals row"))?;
        let priorities = slice
            .part_with(PRIORITIES, "objective priorities")?
            .field(PRIORITIES)
            .into_iter()
            .flat_map(|list| &list.children)
            .filter_map(|kind| ObjectiveKind::of(kind.as_u32().ok()?))
            .collect();
        let egg = self.egg(&slice)?;
        let points = |id: &str| self.points.get(&points_id(id)).copied();
        Ok(GroupMob {
            asset: named.guid,
            vitals: lowercase_crc32(vitals),
            level: *self
                .levels
                .get(&vitals.to_lowercase())
                .ok_or_else(|| slice.lacks("level of its vitals row"))?,
            percent,
            priorities,
            points: points(&format!("{KILL_POINTS}:{vitals}"))
                .or_else(|| points(KILL_POINTS))
                .unwrap_or_default(),
            egg,
        })
    }

    /// The rule of every siege slice that is an objective.
    fn objectives(&self) -> Result<Vec<ObjectiveRule>, ToolError> {
        self.siege
            .slices
            .values()
            .filter_map(|slice| self.objective(slice).transpose())
            .collect()
    }

    /// The rule of `slice`; `None` for a slice that is no objective.
    fn objective(&self, slice: &Slice) -> Result<Option<ObjectiveRule>, ToolError> {
        let Ok(part) = slice.part_with("m_attackerCount", "objective") else {
            return Ok(None);
        };
        let number = |name: &'static str| part.number(name).ok_or_else(|| slice.lacks(name));
        let kind = part
            .number("type")
            .and_then(ObjectiveKind::of)
            .ok_or_else(|| slice.lacks("type of an objective"))?;
        let attack_offsets = part
            .field("m_offsets")
            .into_iter()
            .flat_map(|offsets| &offsets.children)
            .filter(|offset| {
                offset
                    .child(lowercase_crc32("m_userType"))
                    .is_some_and(|user| user.as_u32() == Ok(ATTACKER_OFFSET))
            })
            .filter_map(|offset| {
                offset
                    .child(lowercase_crc32("m_positionOffset"))?
                    .as_vec3()
                    .ok()
            })
            .collect();
        let guard_box = part
            .entity_ref("m_shapeComponentEntity")
            .and_then(|entity| Some((entity, slice.script.entity(entity)?.shape.as_ref()?)))
            .and_then(|(entity, shape)| match shape {
                Geometry::Box { half_extents } => {
                    let [east, north, _] = *half_extents;
                    Some(GuardBox {
                        center: position_of(&slice.script.placement_of(entity)),
                        half: [east, north],
                    })
                }
                _ => None,
            });
        let asset = self.siege.asset(&slice.path)?;
        let mut guid = [0; 16];
        hex::decode_to_slice(&asset, &mut guid).map_err(|_| slice.lacks("asset id"))?;
        Ok(Some(ObjectiveRule {
            asset: guid,
            kind,
            attackers: number("m_attackerCount")?,
            guards: number("m_guardCount")?,
            attack_offsets,
            guard_box,
        }))
    }
}

/// The number at the end of a wave stage's name (`Stage_1`).
fn wave_number(name: &str) -> Option<u32> {
    name.rsplit('_').next()?.parse().ok()
}

fn encounter(
    slice: &Slice,
    components: &[ReplicatedComponent],
    capital: u64,
    defense_component: u64,
) -> Result<InvasionEncounter, ToolError> {
    let component = |class, part| {
        components
            .iter()
            .find(|component| component.class == class)
            .map(|component| u64::from(component.index))
            .ok_or_else(|| slice.lacks(part))
    };
    Ok(InvasionEncounter {
        capital,
        card_component: CARD_COMPONENT,
        ownership_component: component(OWNERSHIP, "ownership component")?,
        manager_component: component(ENCOUNTER_MANAGER, "encounter manager")?,
        defense_component,
        members: components
            .iter()
            .filter(|component| {
                ![OWNERSHIP, ENCOUNTER_MANAGER, ENCOUNTER_STAGE].contains(&component.class)
            })
            .filter_map(|component| Some(member(component, rest_state(component)?)))
            .map(|member| Ok(member.encode()?))
            .collect::<Result<Vec<_>, ToolError>>()?,
    })
}

/// The rewards of a won and of a lost invasion.
fn rewards(slice: &Slice) -> Result<(Vec<ContributionReward>, Vec<ContributionReward>), ToolError> {
    let part = slice.part_with("m_successRewards", "rewards")?;
    let list = |name: &'static str| -> Result<Vec<ContributionReward>, ToolError> {
        part.field(name)
            .ok_or_else(|| slice.lacks(name))?
            .children
            .iter()
            .map(|row| reward(row).ok_or_else(|| slice.lacks(name)))
            .collect()
    };
    Ok((list("m_successRewards")?, list("m_failureRewards")?))
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a whole number of points"
)]
fn reward(row: &Element) -> Option<ContributionReward> {
    Some(ContributionReward {
        points: row
            .child(lowercase_crc32("m_requiredContribution"))?
            .as_f32()
            .ok()? as u32,
        event: row
            .child(lowercase_crc32("m_rewardEventIdStrs"))?
            .children
            .first()?
            .as_string()
            .ok()?
            .to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wave_stage_ends_in_its_number() {
        assert_eq!(wave_number("Stage_8"), Some(8));
        assert_eq!(wave_number("Setup"), None);
    }

    #[test]
    fn a_points_id_reads_with_and_without_spaces() {
        assert_eq!(
            points_id("Spawn_Killed : Some_Mob"),
            points_id("spawn_killed:some_mob")
        );
    }
}
