// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool quest-guide`: the quest guide ([`nw_content::quest_guide`]) of the open world
//! from the content bundle and the open world's world and quest volume files, for the light
//! client bot. It needs no game install.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use nw_content::ContentBundle;
use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, QUEST_GUIDE};
use nw_content::quest_guide::{self, LevelRecords, LevelSpawn};
use nw_formats::quest_guide::{QuestGuide, TaskKind};
use nw_world::WorldFile;
use nw_world::quest_volumes::LevelQuestVolumes;

use crate::error::ToolError;
use crate::quest_volumes::QuestVolumesBuildError;

/// What `quest-guide` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestGuideReport {
    /// The file.
    pub path: PathBuf,
    /// The objectives in it.
    pub objectives: usize,
    /// Their leaf tasks.
    pub tasks: usize,
    /// The tasks with at least one place.
    pub placed_tasks: usize,
    /// The NPCs.
    pub npcs: usize,
    /// The guide kind of the leaf tasks of each `Type`, with the number of tasks.
    pub kinds_by_type: BTreeMap<String, BTreeMap<&'static str, usize>>,
}

/// Writes the quest guide of the open world of `layout`, from its merged bundle and the open
/// world's world and quest volume files.
///
/// # Errors
///
/// Returns [`ToolError`] when the bundle or a level file cannot be read or the guide cannot be
/// written.
pub fn write_quest_guide(layout: &ContentLayout) -> Result<QuestGuideReport, ToolError> {
    let bundle = ContentBundle::load(layout)?;
    let world = WorldFile::load(layout, OPEN_WORLD_LEVEL)?;
    let volumes =
        LevelQuestVolumes::load(layout, OPEN_WORLD_LEVEL).map_err(QuestVolumesBuildError::from)?;
    let guide = quest_guide::from_tables(&bundle.tables, &level_records(&world, &volumes));
    let path = layout.file(QUEST_GUIDE);
    quest_guide::write(&guide, &path)?;
    let types: HashMap<String, &str> = bundle
        .tables
        .objective_tasks
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| (row.task_id.to_lowercase(), row.r#type.as_str()))
        .collect();
    Ok(report(path, &guide, &types))
}

/// The records of the open world file `world` and its quest volume file `volumes`.
fn level_records(world: &WorldFile, volumes: &LevelQuestVolumes) -> LevelRecords {
    let territories = world
        .npcs
        .iter()
        .map(|npc| (npc.position, npc.territory_ids.clone()))
        .chain(
            world
                .vitals
                .iter()
                .map(|spawn| (spawn.position, spawn.territory_ids.clone())),
        )
        .chain(
            world
                .gatherables
                .iter()
                .map(|point| (point.position, point.territory_ids.clone())),
        )
        .chain(
            world
                .landmarks
                .iter()
                .map(|landmark| (landmark.position, landmark.territory_ids.clone())),
        );
    LevelRecords {
        level: OPEN_WORLD_LEVEL.to_owned(),
        npcs: world
            .npcs
            .iter()
            .map(|npc| (npc.npc_id, npc.position))
            .collect(),
        variant_capitals: world
            .capitals
            .iter()
            .filter_map(|capital| Some((capital.variant_name.clone()?, capital.position)))
            .collect(),
        territory_records: territories.collect(),
        volumes: volumes
            .volumes
            .iter()
            .map(|volume| (volume.tag.clone(), volume.centre()))
            .collect(),
        spawns: world
            .vitals
            .iter()
            .map(|spawn| LevelSpawn {
                vitals: spawn.vitals_id,
                category: spawn.category_id,
                place: spawn.position,
                territories: spawn.territory_ids.clone(),
            })
            .collect(),
        slices: world
            .spawned
            .iter()
            .map(|slice| (slice.id, slice.position))
            .collect(),
    }
}

/// The report of `guide` written to `path`; `types` gives the `Type` of each task by lowercase
/// id.
fn report(path: PathBuf, guide: &QuestGuide, types: &HashMap<String, &str>) -> QuestGuideReport {
    let tasks = || {
        guide
            .objectives
            .iter()
            .flat_map(|objective| &objective.tasks)
    };
    let mut kinds_by_type: BTreeMap<String, BTreeMap<&'static str, usize>> = BTreeMap::new();
    for task in tasks() {
        let kind = types
            .get(&task.id.to_lowercase())
            .copied()
            .unwrap_or_default();
        *kinds_by_type
            .entry(kind.to_owned())
            .or_default()
            .entry(kind_name(&task.kind))
            .or_default() += 1;
    }
    QuestGuideReport {
        path,
        objectives: guide.objectives.len(),
        tasks: tasks().count(),
        placed_tasks: tasks().filter(|task| !task.places.is_empty()).count(),
        npcs: guide.npcs.len(),
        kinds_by_type,
    }
}

/// The name of the guide kind `kind`.
fn kind_name(kind: &TaskKind) -> &'static str {
    match kind {
        TaskKind::Kill { .. } => "kill",
        TaskKind::Talk { .. } => "talk",
        TaskKind::Go => "go",
        TaskKind::Interact { .. } => "interact",
        TaskKind::Have { .. } => "have",
        TaskKind::Other { .. } => "other",
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::quest_guide::{GuideObjective, GuideTask};

    use super::*;

    fn task(id: &str, kind: TaskKind, places: Vec<[f32; 2]>) -> GuideTask {
        GuideTask {
            id: id.to_owned(),
            kind,
            count: 1,
            places,
        }
    }

    #[test]
    fn the_report_counts_the_tasks_and_names_each_type_with_its_kinds() {
        let guide = QuestGuide {
            level: OPEN_WORLD_LEVEL.to_owned(),
            objectives: vec![GuideObjective {
                id: "01_Intro".to_owned(),
                kind: "Main".to_owned(),
                required_level: None,
                required_achievement: None,
                achievement: None,
                next: None,
                givers: Vec::new(),
                turn_in: None,
                tasks: vec![
                    task("Talk_A", TaskKind::Go, vec![[1.0, 2.0]]),
                    task(
                        "Talk_B",
                        TaskKind::Other {
                            name: "TaskConversationTopic".to_owned(),
                        },
                        Vec::new(),
                    ),
                    task("Area", TaskKind::Go, Vec::new()),
                ],
            }],
            npcs: Vec::new(),
        };
        let types = HashMap::from([
            ("talk_a".to_owned(), "TaskConversationTopic"),
            ("talk_b".to_owned(), "TaskConversationTopic"),
            ("area".to_owned(), "TaskTriggerArea"),
        ]);
        let report = report(PathBuf::from("quest-guide.json"), &guide, &types);
        assert_eq!(report.objectives, 1);
        assert_eq!(report.tasks, 3);
        assert_eq!(report.placed_tasks, 1);
        assert_eq!(report.npcs, 0);
        assert_eq!(
            report.kinds_by_type["TaskConversationTopic"],
            BTreeMap::from([("go", 1), ("other", 1)])
        );
        assert_eq!(
            report.kinds_by_type["TaskTriggerArea"],
            BTreeMap::from([("go", 1)])
        );
    }
}
