// SPDX-License-Identifier: AGPL-3.0-or-later
//! The quest guide ([`nw_formats::quest_guide`]) of one level from the content bundle's client
//! tables and the level's records, for the light client bot, which loads no bundle.
//! `content-tool quest-guide` writes it.
//!
//! The guide is a plain join of the data; it holds no server rule:
//!
//! - Each `Objectives` row, in table order: its `Type`, level and achievement cells, its
//!   `ObjectiveReward` and `NpcDestinationId`, and the NPCs whose conversation states
//!   (`NPCData.ConversationStateId*` to `ConversationStateData.LinearObjectiveId1`-`10`) offer it.
//! - Its leaf tasks: the task tree under `Objectives.Task` through the `ObjectiveTasks.SubTask*`
//!   cells (numbered order, depth first). A sub-task that is no row, or that is already one of its
//!   own parents, is left out; a task with no sub-task left is a leaf.
//! - Each task's places, east and north, in this order: its `OverrideLocation`, its map marker,
//!   the centres of the level's quest volumes of its `TP_TargetTag` or `POITag`, a spot of each
//!   territory of its `POITag` and of its `TerritoryID`, the place of the NPC of a talk, and the
//!   vitals spawns of the mobs that count as the `KillEnemyType` of a kill
//!   ([`KillTypes::spawn_counts`], the sim's rule; with `EnforceLocationRequirement`, only the
//!   spawns in the territories of its `POITag`). At most
//!   [`MAX_TASK_PLACES`], the first ones; none where the data gives none.
//! - Each NPC that gives, takes or talks in an objective and has a place in the level: its
//!   `NPCData.GenericName` and the place of its first NPC record (else of a capital whose variant
//!   is a `VariationData` row of that `NPCId`).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{GuideNpc, GuideObjective, GuideTask, QuestGuide, TaskKind};

use crate::Tables;
use crate::generated::{NPCData, ObjectiveTasks, Objectives};
use crate::kill_types::KillTypes;
use crate::poi_tags::PoiTags;
use crate::service_table::{self, ServiceTableError};

/// The most places a task has.
pub const MAX_TASK_PLACES: usize = 20;
/// The count of a task whose `TargetQty` gives none.
const DEFAULT_COUNT: u32 = 1;
/// Separates the tags of one `POITag` cell (`spiritshrine_20312,fasttravel`).
const POI_TAG_SEPARATOR: char = ',';
/// Separates the numbers of an `OverrideLocation` cell (`x y z`).
const LOCATION_SEPARATOR: char = ' ';
/// Ends the NPC id part of a conversation state id in a `UIScreenTag` (`01_Grace_State_1`).
const CONVERSATION_STATE_MARK: &str = "_State_";

/// The lowercase `Type`s of a task that asks for a talk about a conversation topic.
const TOPIC_TYPES: [&str; 1] = ["taskconversationtopic"];
/// The lowercase `Type`s of a task that asks for a talk with an NPC.
const STATE_TYPES: [&str; 1] = ["taskconversationstate"];
/// The lowercase `Type`s of a task that asks for kills of its `KillEnemyType`. Other types fill
/// the cell with other names (build 25810808: the game event of a `TaskGameEvent` row, and
/// `0802_AirShrine_interact` on a `TaskHaveAndReturnItems` row).
const KILL_TYPES: [&str; 1] = ["taskkillcontribution"];
/// The lowercase `Type`s of a task that asks the player into or out of a place.
const GO_TYPES: [&str; 5] = [
    "tasktriggerarea",
    "taskgotopoitag",
    "taskexitpoitag",
    "taskgototerritory",
    "taskgotopoitagonterritory",
];
/// The lowercase `Type`s of a task that asks the player to use an object.
const INTERACT_TYPES: [&str; 1] = ["taskinteract"];
/// The lowercase `Type`s of a task that asks the player to have items of its `ItemName`.
const HAVE_TYPES: [&str; 5] = [
    "taskhaveitems",
    "taskhaveandreturnitems",
    "taskgatheritems",
    "taskgatherandreturnitems",
    "taskrequiregatheritems",
];

/// A place in the level: east, north and height, m.
pub type Place = [f32; 3];

/// What the level's world and quest volume files hold that the guide needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LevelRecords {
    /// The level id (`newworld_vitaeeterna`).
    pub level: String,
    /// The NPC records: the CRC-32 of the lowercase NPC id and the place.
    pub npcs: Vec<(u32, Place)>,
    /// The capitals with a variant: the variant name and the place.
    pub variant_capitals: Vec<(String, Place)>,
    /// The territories of each record: the NPC records, then the vitals spawns, the gatherable
    /// points and the landmarks, in file order.
    pub territory_records: Vec<(Place, Vec<u16>)>,
    /// The quest volumes: the tag and the centre.
    pub volumes: Vec<(String, Place)>,
    /// The vitals spawns.
    pub spawns: Vec<LevelSpawn>,
    /// The slices the capitals spawn: the GDE id and the place.
    pub slices: Vec<(u64, Place)>,
}

/// One vitals spawn of the level.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LevelSpawn {
    /// The CRC-32 of the lowercase vitals id.
    pub vitals: u32,
    /// The CRC-32 of the lowercase spawner category.
    pub category: u32,
    /// The place.
    pub place: Place,
    /// The territories the spawn stands in.
    pub territories: Vec<u16>,
}

/// Steps per metre of the place fields of a slice's GDE id: x and y, then z
/// (`nw_world::slice_data::spawned_gde_id`).
const ACTOR_STEPS_PER_METRE: [f32; 3] = [8.0, 8.0, 4.0];

/// The cell of `place` in the steps of a GDE id's place fields: an NPC record and the slice
/// that spawns the NPC share it.
fn actor_cell(place: Place) -> [i64; 3] {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "world coordinates in steps"
    )]
    std::array::from_fn(|axis| (place[axis] * ACTOR_STEPS_PER_METRE[axis]).round() as i64)
}

/// The cell `cell` when it holds text.
fn filled(cell: Option<&String>) -> Option<&str> {
    cell.map(String::as_str).filter(|text| !text.is_empty())
}

/// The east and north of `place`.
fn flat(place: Place) -> [f32; 2] {
    [place[0], place[1]]
}

/// The CRC-32s of a spawn's lowercase vitals id and spawner category.
type SpawnKind = (u32, u32);

/// The level joins the guide reads: places by NPC, territory, volume tag and enemy.
struct LevelIndex<'a> {
    npc_places: HashMap<u32, Place>,
    actors: HashMap<[i64; 3], Vec<u64>>,
    territory_spots: HashMap<u32, Place>,
    volumes: &'a [(String, Place)],
    /// The spawns of each vitals id and spawner category, in level order.
    spawns: Vec<(SpawnKind, Vec<&'a LevelSpawn>)>,
    kill_types: KillTypes,
}

impl<'a> LevelIndex<'a> {
    fn new(level: &'a LevelRecords, tables: &Tables) -> Self {
        let mut npc_places = HashMap::new();
        for (npc, place) in &level.npcs {
            npc_places.entry(*npc).or_insert(*place);
        }
        let npc_of_variant: HashMap<String, &str> = tables
            .variation_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                Some((
                    filled(row.variant_id.as_ref())?.to_lowercase(),
                    filled(row.npc_id.as_ref())?,
                ))
            })
            .collect();
        for (variant, place) in &level.variant_capitals {
            if let Some(npc) = npc_of_variant.get(&variant.to_lowercase()) {
                npc_places.entry(lowercase_crc32(npc)).or_insert(*place);
            }
        }
        let mut territory_spots = HashMap::new();
        for (place, territories) in &level.territory_records {
            for territory in territories {
                territory_spots
                    .entry(u32::from(*territory))
                    .or_insert(*place);
            }
        }
        let mut spawns: Vec<(SpawnKind, Vec<&LevelSpawn>)> = Vec::new();
        let mut spawn_of: HashMap<SpawnKind, usize> = HashMap::new();
        for spawn in &level.spawns {
            let kind = (spawn.vitals, spawn.category);
            let at = *spawn_of.entry(kind).or_insert_with(|| {
                spawns.push((kind, Vec::new()));
                spawns.len() - 1
            });
            spawns[at].1.push(spawn);
        }
        let mut actors: HashMap<[i64; 3], Vec<u64>> = HashMap::new();
        for (id, place) in &level.slices {
            actors.entry(actor_cell(*place)).or_default().push(*id);
        }
        Self {
            npc_places,
            actors,
            territory_spots,
            volumes: &level.volumes,
            spawns,
            kill_types: KillTypes::from_tables(tables),
        }
    }

    fn npc(&self, npc: &str) -> Option<Place> {
        self.npc_places.get(&lowercase_crc32(npc)).copied()
    }

    /// The GDE id of the one slice spawned at `place`; `None` when no slice or more than one
    /// is (which one is the NPC is then Unknown).
    fn actor(&self, place: Place) -> Option<u64> {
        match self.actors.get(&actor_cell(place))?.as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }
}

/// The table joins the guide reads: task rows, offering NPCs and topic holders.
struct TableIndex<'a> {
    tasks: HashMap<String, &'a ObjectiveTasks>,
    givers: HashMap<String, Vec<&'a str>>,
    topic_holders: HashMap<String, Vec<&'a str>>,
    npc_rows: HashMap<String, &'a NPCData>,
    poi_tags: PoiTags,
}

impl<'a> TableIndex<'a> {
    fn new(tables: &'a Tables) -> Self {
        let tasks = tables
            .objective_tasks
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| (row.task_id.to_lowercase(), row))
            .collect();
        let mut state_objectives: HashMap<String, Vec<String>> = HashMap::new();
        let mut state_topics: HashMap<String, Vec<&str>> = HashMap::new();
        for row in tables
            .conversation_state_data
            .iter()
            .flat_map(|table| &table.rows)
        {
            let Some(state) = filled(row.conversation_state_id.as_ref()) else {
                continue;
            };
            let state = state.to_lowercase();
            let objectives = [
                &row.linear_objective_id1,
                &row.linear_objective_id2,
                &row.linear_objective_id3,
                &row.linear_objective_id4,
                &row.linear_objective_id5,
                &row.linear_objective_id6,
                &row.linear_objective_id7,
                &row.linear_objective_id8,
                &row.linear_objective_id9,
                &row.linear_objective_id10,
            ];
            state_objectives.entry(state.clone()).or_default().extend(
                objectives
                    .into_iter()
                    .filter_map(|cell| filled(cell.as_ref()))
                    .map(str::to_lowercase),
            );
            let topics = [
                &row.topic_id1,
                &row.topic_id2,
                &row.topic_id3,
                &row.topic_id4,
                &row.topic_id5,
                &row.topic_id6,
                &row.topic_id7,
                &row.topic_id8,
                &row.topic_id9,
                &row.topic_id10,
            ];
            state_topics
                .entry(state)
                .or_default()
                .extend(topics.into_iter().filter_map(|cell| filled(cell.as_ref())));
        }
        let npc_data = || tables.npc_data.iter().flat_map(|table| &table.rows);
        let mut givers: HashMap<String, Vec<&str>> = HashMap::new();
        let mut topic_holders: HashMap<String, Vec<&str>> = HashMap::new();
        for row in npc_data() {
            let npc = row.npc_id.as_str();
            let states: Vec<String> = row
                .conversation_state_id
                .values()
                .filter(|state| !state.is_empty())
                .map(|state| state.to_lowercase())
                .collect();
            for objective in states
                .iter()
                .flat_map(|state| state_objectives.get(state).into_iter().flatten())
            {
                push_once(givers.entry(objective.clone()).or_default(), npc);
            }
            let own = [
                &row.topic_id1,
                &row.topic_id2,
                &row.topic_id3,
                &row.topic_id4,
                &row.topic_id5,
                &row.topic_id6,
                &row.topic_id7,
                &row.topic_id8,
                &row.topic_id9,
                &row.topic_id10,
            ]
            .into_iter()
            .filter_map(|cell| filled(cell.as_ref()));
            let from_states = states
                .iter()
                .flat_map(|state| state_topics.get(state).into_iter().flatten())
                .copied();
            for topic in own.chain(from_states) {
                push_once(topic_holders.entry(topic.to_lowercase()).or_default(), npc);
            }
        }
        let mut npc_rows = HashMap::new();
        for row in npc_data() {
            npc_rows.entry(row.npc_id.to_lowercase()).or_insert(row);
        }
        Self {
            tasks,
            givers,
            topic_holders,
            npc_rows,
            poi_tags: PoiTags::from_tables(tables),
        }
    }

    /// The leaf task rows of the tree under task `root`, in tree order.
    fn leaves(&self, root: &str) -> Vec<&'a ObjectiveTasks> {
        let mut leaves = Vec::new();
        let mut path = Vec::new();
        self.add_leaves(root, &mut path, &mut leaves);
        leaves
    }

    /// Adds the leaves under task `id` to `leaves`; whether `id` is a row off `path` (its
    /// parents).
    fn add_leaves(
        &self,
        id: &str,
        path: &mut Vec<String>,
        leaves: &mut Vec<&'a ObjectiveTasks>,
    ) -> bool {
        let key = id.to_lowercase();
        if path.contains(&key) {
            return false;
        }
        let Some(row) = self.tasks.get(&key).copied() else {
            return false;
        };
        path.push(key);
        let mut has_children = false;
        for child in row.sub_task.values().filter(|child| !child.is_empty()) {
            has_children |= self.add_leaves(child, path, leaves);
        }
        path.pop();
        if !has_children {
            leaves.push(row);
        }
        true
    }

    /// The NPC of a talk about topic `topic`: the first NPC that holds it and has a place in
    /// `level`, else the first that holds it.
    fn topic_npc(&self, topic: &str, level: &LevelIndex<'_>) -> Option<&'a str> {
        let holders = self.topic_holders.get(&topic.to_lowercase())?;
        holders
            .iter()
            .find(|npc| level.npc(npc).is_some())
            .or_else(|| holders.first())
            .copied()
    }
}

/// Pushes `npc` to `npcs` when it is not there yet.
fn push_once<'a>(npcs: &mut Vec<&'a str>, npc: &'a str) {
    if !npcs.contains(&npc) {
        npcs.push(npc);
    }
}

/// The quest guide of `level`'s records and `tables`.
#[must_use]
pub fn from_tables(tables: &Tables, level: &LevelRecords) -> QuestGuide {
    let index = TableIndex::new(tables);
    let places = LevelIndex::new(level, tables);
    let objectives: Vec<GuideObjective> = tables
        .objectives
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| objective(row, &index, &places))
        .collect();
    let npcs = named_npcs(&objectives, &index, &places);
    QuestGuide {
        level: level.level.clone(),
        objectives,
        npcs,
    }
}

/// The guide entry of objective `row`.
fn objective(row: &Objectives, index: &TableIndex<'_>, places: &LevelIndex<'_>) -> GuideObjective {
    let owned = |cell: Option<&String>| filled(cell).map(str::to_owned);
    GuideObjective {
        id: row.objective_id.clone(),
        kind: row.r#type.clone(),
        required_level: row
            .required_level
            .and_then(|level| u32::try_from(level).ok()),
        required_achievement: owned(row.required_achievement_id.as_ref()),
        achievement: owned(row.achievement_id.as_ref()),
        next: owned(row.objective_reward.as_ref()),
        givers: index
            .givers
            .get(&row.objective_id.to_lowercase())
            .into_iter()
            .flatten()
            .map(|npc| (*npc).to_owned())
            .collect(),
        turn_in: owned(row.npc_destination_id.as_ref()),
        tasks: index
            .leaves(&row.task)
            .into_iter()
            .map(|task| guide_task(task, index, places))
            .collect(),
    }
}

/// The guide entry of leaf task `row`.
fn guide_task(row: &ObjectiveTasks, index: &TableIndex<'_>, places: &LevelIndex<'_>) -> GuideTask {
    let kind = task_kind(row, index, places);
    let mut found = Vec::new();
    if let Some(location) = filled(row.override_location.as_ref()).and_then(location_of) {
        found.push(flat(location));
    }
    if let Some(marker) = map_marker(row) {
        found.push(marker);
    }
    let poi_tags: Vec<&str> = filled(row.poi_tag.as_ref())
        .into_iter()
        .flat_map(|cell| cell.split(POI_TAG_SEPARATOR))
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .collect();
    let volume_tags: Vec<&str> = filled(row.tp_target_tag.as_ref())
        .into_iter()
        .chain(poi_tags.iter().copied())
        .collect();
    found.extend(
        places
            .volumes
            .iter()
            .filter(|(tag, _)| {
                volume_tags
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(tag))
            })
            .map(|(_, centre)| flat(*centre)),
    );
    let tag_territories: Vec<u32> = poi_tags
        .iter()
        .flat_map(|tag| index.poi_tags.territories_with(tag))
        .collect();
    // A kill with `EnforceLocationRequirement` counts only while the player is in its `POITag`
    // (the sim's `KillContribution` place): only the spawns in the tag's territories fit.
    let kill_territories = row
        .enforce_location_requirement
        .unwrap_or_default()
        .then_some(tag_territories.as_slice())
        .filter(|territories| !territories.is_empty());
    let territories = tag_territories.iter().copied().chain(territory_of(row));
    found.extend(
        territories
            .filter_map(|territory| places.territory_spots.get(&territory).copied().map(flat)),
    );
    match &kind {
        TaskKind::Talk { npc, .. } => found.extend(places.npc(npc).map(flat)),
        TaskKind::Kill { enemy } => found.extend(
            places
                .spawns
                .iter()
                .filter(|((vitals, category), _)| {
                    places.kill_types.spawn_counts(enemy, *vitals, *category)
                })
                .flat_map(|(_, spawns)| spawns.iter())
                .filter(|spawn| {
                    kill_territories.is_none_or(|wanted| {
                        spawn
                            .territories
                            .iter()
                            .any(|territory| wanted.contains(&u32::from(*territory)))
                    })
                })
                .map(|spawn| flat(spawn.place)),
        ),
        TaskKind::Go
        | TaskKind::Interact { .. }
        | TaskKind::Have { .. }
        | TaskKind::Other { .. } => {}
    }
    let mut unique: Vec<[f32; 2]> = Vec::new();
    for place in found {
        if unique.len() < MAX_TASK_PLACES && !unique.contains(&place) {
            unique.push(place);
        }
    }
    GuideTask {
        id: row.task_id.clone(),
        kind,
        count: row
            .target_qty
            .and_then(|qty| u32::try_from(qty).ok())
            .filter(|qty| *qty > 0)
            .unwrap_or(DEFAULT_COUNT),
        places: unique,
    }
}

/// What leaf task `row` asks for, by its lowercase `Type`.
fn task_kind(row: &ObjectiveTasks, index: &TableIndex<'_>, places: &LevelIndex<'_>) -> TaskKind {
    let kind = row.r#type.to_lowercase();
    let is = |types: &[&str]| types.contains(&kind.as_str());
    let owned = |cell: Option<&String>| filled(cell).map(str::to_owned);
    let other = || TaskKind::Other {
        name: row.r#type.clone(),
    };
    if let Some(enemy) = filled(row.kill_enemy_type.as_ref()).filter(|_| is(&KILL_TYPES)) {
        return TaskKind::Kill {
            enemy: enemy.to_owned(),
        };
    }
    if is(&TOPIC_TYPES) {
        let topic = filled(row.ui_screen_tag.as_ref()).unwrap_or(&row.task_id);
        return index
            .topic_npc(topic, places)
            .map_or_else(other, |npc| TaskKind::Talk {
                npc: npc.to_owned(),
                topic: Some(topic.to_owned()),
            });
    }
    if is(&STATE_TYPES) {
        let npc = filled(row.item_name.as_ref()).or_else(|| {
            filled(row.ui_screen_tag.as_ref())
                .and_then(|state| state.rsplit_once(CONVERSATION_STATE_MARK))
                .map(|(npc, _)| npc)
        });
        return npc.map_or_else(other, |npc| TaskKind::Talk {
            npc: npc.to_owned(),
            topic: None,
        });
    }
    if is(&GO_TYPES) {
        TaskKind::Go
    } else if is(&INTERACT_TYPES) {
        TaskKind::Interact {
            tag: owned(row.interact_tag.as_ref()),
        }
    } else if is(&HAVE_TYPES) {
        TaskKind::Have {
            item: owned(row.item_name.as_ref()),
        }
    } else {
        other()
    }
}

/// The place of a location cell `x y z`; `None` when it is not three numbers.
fn location_of(cell: &str) -> Option<Place> {
    let mut numbers = cell
        .split(LOCATION_SEPARATOR)
        .filter(|part| !part.is_empty())
        .map(str::parse::<f32>);
    let place = [
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
    ];
    numbers.next().is_none().then_some(place)
}

/// The map marker of `row` (`MapMarkerWorldPositionX` and `Y`) when it has both cells.
fn map_marker(row: &ObjectiveTasks) -> Option<[f32; 2]> {
    // An f32 holds every whole number up to 2^24 exactly, far past the size of a level.
    let east = row.map_marker_world_position_x? as f32;
    let north = filled(row.map_marker_world_position_y.as_ref())?
        .trim()
        .parse::<f32>()
        .ok()?;
    Some([east, north])
}

/// The territory of `row`'s `TerritoryID` cell (`0` names none).
fn territory_of(row: &ObjectiveTasks) -> Option<u32> {
    filled(row.territory_id.as_ref())?
        .trim()
        .parse()
        .ok()
        .filter(|territory| *territory != 0)
}

/// The NPCs that `objectives` name as givers, turn-ins or talk partners and that have a row and
/// a place, by `NPCId`.
fn named_npcs(
    objectives: &[GuideObjective],
    index: &TableIndex<'_>,
    places: &LevelIndex<'_>,
) -> Vec<GuideNpc> {
    let named = objectives.iter().flat_map(|objective| {
        let talks = objective.tasks.iter().filter_map(|task| match &task.kind {
            TaskKind::Talk { npc, .. } => Some(npc.as_str()),
            _ => None,
        });
        objective
            .givers
            .iter()
            .map(String::as_str)
            .chain(objective.turn_in.as_deref())
            .chain(talks)
    });
    let mut seen = HashSet::new();
    let mut npcs: Vec<GuideNpc> = named
        .filter(|npc| seen.insert(npc.to_lowercase()))
        .filter_map(|npc| {
            let row = index.npc_rows.get(&npc.to_lowercase())?;
            let place = places.npc(npc)?;
            Some(GuideNpc {
                id: row.npc_id.clone(),
                name: row.generic_name.clone(),
                place,
                actor: places.actor(place),
            })
        })
        .collect();
    npcs.sort_by(|left, right| left.id.cmp(&right.id));
    npcs
}

/// Writes `guide` to `path`, creating parent folders.
///
/// # Errors
///
/// Returns [`ServiceTableError`] when the file cannot be written.
pub fn write(guide: &QuestGuide, path: &Path) -> Result<(), ServiceTableError> {
    service_table::write(guide, path)
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::*;
    use crate::generated::VitalsBaseData;
    use crate::layout::{ContentLayout, QUEST_GUIDE};
    use crate::table::Table;

    const LEVEL: &str = "newworld_vitaeeterna";
    const GIVER: &str = "01_GiverNpc";
    const TALKER: &str = "02_TalkNpc";
    const SWAPPED: &str = "03_SwappedNpc";
    const UNPLACED: &str = "04_UnplacedNpc";
    const ENEMY: &str = "Undead_Grunt";
    const KILL_COUNT: i64 = 3;
    const SHRINE_TERRITORY: u16 = 40148;
    const MARKER_EAST: i64 = 900;
    const GIVER_PLACE: Place = [10.0, 20.0, 30.0];
    const TALKER_PLACE: Place = [40.0, 50.0, 60.0];
    const GIVER_ACTOR: u64 = 0x2000_0000_0000_0007;
    const TALKER_ACTOR: u64 = 0x3000_0000_0000_0007;
    const SWAP_PLACE: Place = [70.0, 80.0, 90.0];
    const SHRINE_SPOT: Place = [5.0, 6.0, 7.0];
    const VOLUME_CENTRE: Place = [11.0, 12.0, 13.0];
    /// A mob of another vitals id, from a spawner whose category is the enemy.
    const SPAWNED: &str = "Spawned_Grunt";
    const SPAWNER_PLACE: Place = [3.0, 4.0, 0.0];
    /// The one spawn of the enemy (by its index) in the shrine's territory.
    const SHRINE_SPAWN: usize = 7;

    fn row<T: DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).expect("a table row")
    }

    fn table<T>(rows: Vec<T>) -> Vec<Table<T>> {
        vec![Table {
            source_path: String::new(),
            unique_id: String::new(),
            rows,
        }]
    }

    fn task(id: &str, kind: &str, cells: Value) -> ObjectiveTasks {
        let mut value = json!({ "task_id": id, "type": kind, "sub_task": {} });
        value
            .as_object_mut()
            .expect("cells")
            .extend(cells.as_object().expect("cells").clone());
        row(value)
    }

    fn vitals(id: &str, categories: &str) -> VitalsBaseData {
        row(json!({
            "vitals_id": id, "vitals_categories": categories,
            "can_drop_loot": false, "health_initial": "", "health_min": 0
        }))
    }

    fn tables() -> Tables {
        Tables {
            vitals_base_data: table(vec![
                vitals(ENEMY, "Undead,Hostile"),
                vitals(SPAWNED, SPAWNED),
                vitals("Other_Mob", "Other_Mob"),
            ]),
            objectives: table(vec![
                row(json!({
                    "objective_id": "01_Intro", "task": "01_Intro_Root", "type": "Main",
                    "required_level": 2, "required_achievement_id": "",
                    "achievement_id": "Intro_Done", "objective_reward": "02_Next",
                    "npc_destination_id": GIVER
                })),
                row(json!({ "objective_id": "02_Next", "task": "No_Such_Task", "type": "Side" })),
            ]),
            objective_tasks: table(vec![
                task(
                    "01_Intro_Root",
                    "ConsecutiveTaskContainer",
                    json!({ "sub_task": { "1": "01_Intro_Kill", "2": "01_Intro_Group", "3": "No_Row" } }),
                ),
                task(
                    "01_Intro_Kill",
                    "TaskKillContribution",
                    json!({ "kill_enemy_type": ENEMY, "target_qty": KILL_COUNT,
                            "poi_tag": "shrine_40148" }),
                ),
                task(
                    "01_Intro_Group",
                    "SimpleTaskContainer",
                    json!({ "sub_task": {
                        "1": "01_Intro_Topic", "2": "01_Intro_State", "3": "01_Intro_Area",
                        "4": "01_Intro_Event", "5": "01_Intro_Use", "6": "01_Intro_Have",
                        "7": "01_Intro_Root", "8": "01_Intro_Lost_Topic"
                    } }),
                ),
                task(
                    "01_Intro_Topic",
                    "TaskConversationTopic",
                    json!({ "ui_screen_tag": "Intro_Topic" }),
                ),
                task(
                    "01_Intro_State",
                    "TaskConversationState",
                    json!({ "ui_screen_tag": format!("{SWAPPED}_State_1") }),
                ),
                task(
                    "01_Intro_Area",
                    "TASKTRIGGERAREA",
                    json!({ "tp_target_tag": "Hall", "override_location": "1 2 3",
                            "map_marker_world_position_x": MARKER_EAST,
                            "map_marker_world_position_y": "901" }),
                ),
                task(
                    "01_Intro_Event",
                    "TaskGameEvent",
                    json!({ "kill_enemy_type": "Event_Fired" }),
                ),
                task(
                    "01_Intro_Use",
                    "TaskInteract",
                    json!({ "interact_tag": "Lever", "kill_enemy_type": "Lever_interact" }),
                ),
                task(
                    "01_Intro_Have",
                    "TaskHaveItems",
                    json!({ "item_name": "Bone", "target_qty": 0 }),
                ),
                task("01_Intro_Lost_Topic", "TaskConversationTopic", json!({})),
            ]),
            npc_data: table(vec![
                row(json!({
                    "npc_id": GIVER, "generic_name": "@01_Giver",
                    "conversation_state_id": { "1": "Giver_State_1" }
                })),
                row(json!({
                    "npc_id": UNPLACED, "generic_name": "@04_Unplaced",
                    "conversation_state_id": {}, "topic_id1": "Intro_Topic"
                })),
                row(json!({
                    "npc_id": TALKER, "generic_name": "@02_Talk",
                    "conversation_state_id": { "1": "Talk_State_1" }
                })),
                row(json!({
                    "npc_id": SWAPPED, "generic_name": "@03_Swapped",
                    "conversation_state_id": {}
                })),
            ]),
            conversation_state_data: table(vec![
                row(json!({ "conversation_state_id": "giver_state_1",
                            "linear_objective_id1": "01_intro", "linear_objective_id2": "" })),
                row(json!({ "conversation_state_id": "Talk_State_1", "topic_id1": "intro_topic" })),
            ]),
            variation_data: table(vec![row(
                json!({ "variant_id": "Swap_Variant", "npc_id": SWAPPED }),
            )]),
            territory_definition: table(vec![row(json!({
                "territory_id": SHRINE_TERRITORY, "poi_tag": "shrine_40148,fasttravel"
            }))]),
            ..Tables::default()
        }
    }

    fn level() -> LevelRecords {
        let spawn_count = MAX_TASK_PLACES + 5;
        LevelRecords {
            level: LEVEL.to_owned(),
            npcs: vec![
                (lowercase_crc32(GIVER), GIVER_PLACE),
                (lowercase_crc32(TALKER), TALKER_PLACE),
                (lowercase_crc32(GIVER), SWAP_PLACE),
            ],
            variant_capitals: vec![("swap_variant".to_owned(), SWAP_PLACE)],
            territory_records: vec![
                (SHRINE_SPOT, vec![SHRINE_TERRITORY]),
                (GIVER_PLACE, vec![SHRINE_TERRITORY]),
            ],
            volumes: vec![
                ("hall".to_owned(), VOLUME_CENTRE),
                ("Other_Hall".to_owned(), GIVER_PLACE),
            ],
            spawns: [LevelSpawn {
                vitals: lowercase_crc32(SPAWNED),
                category: lowercase_crc32(ENEMY),
                place: SPAWNER_PLACE,
                territories: Vec::new(),
            }]
            .into_iter()
            .chain((0..spawn_count).map(|index| {
                let east = f32::from(u16::try_from(index).expect("a few spawns"));
                LevelSpawn {
                    vitals: lowercase_crc32(&ENEMY.to_uppercase()),
                    place: [east, east, 0.0],
                    territories: if index == SHRINE_SPAWN {
                        vec![SHRINE_TERRITORY]
                    } else {
                        Vec::new()
                    },
                    ..LevelSpawn::default()
                }
            }))
            .chain([LevelSpawn {
                vitals: lowercase_crc32("Other_Mob"),
                place: TALKER_PLACE,
                ..LevelSpawn::default()
            }])
            .collect(),
            slices: vec![
                (
                    GIVER_ACTOR,
                    [GIVER_PLACE[0] + 0.05, GIVER_PLACE[1], GIVER_PLACE[2]],
                ),
                (TALKER_ACTOR, TALKER_PLACE),
                (TALKER_ACTOR + 1, TALKER_PLACE),
            ],
        }
    }

    fn guide() -> QuestGuide {
        from_tables(&tables(), &level())
    }

    #[test]
    fn an_objective_has_its_cells_its_givers_and_its_leaf_tasks_in_tree_order() {
        let guide = guide();
        assert_eq!(guide.level, LEVEL);
        let intro = guide.objective("01_intro").expect("the objective");
        assert_eq!(intro.kind, "Main");
        assert_eq!(intro.required_level, Some(2));
        assert_eq!(intro.required_achievement, None);
        assert_eq!(intro.achievement.as_deref(), Some("Intro_Done"));
        assert_eq!(intro.next.as_deref(), Some("02_Next"));
        assert_eq!(intro.givers, [GIVER]);
        assert_eq!(intro.turn_in.as_deref(), Some(GIVER));
        let ids: Vec<&str> = intro.tasks.iter().map(|task| task.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "01_Intro_Kill",
                "01_Intro_Topic",
                "01_Intro_State",
                "01_Intro_Area",
                "01_Intro_Event",
                "01_Intro_Use",
                "01_Intro_Have",
                "01_Intro_Lost_Topic",
            ],
            "a missing row and a task that is its own parent are left out"
        );
        assert!(guide.objective("02_next").expect("listed").tasks.is_empty());
    }

    #[test]
    fn each_task_kind_comes_from_its_type_and_its_cells() {
        let guide = guide();
        let tasks = &guide.objective("01_Intro").expect("the objective").tasks;
        let kinds: Vec<&TaskKind> = tasks.iter().map(|task| &task.kind).collect();
        assert_eq!(
            kinds,
            [
                &TaskKind::Kill {
                    enemy: ENEMY.to_owned()
                },
                &TaskKind::Talk {
                    npc: TALKER.to_owned(),
                    topic: Some("Intro_Topic".to_owned()),
                },
                &TaskKind::Talk {
                    npc: SWAPPED.to_owned(),
                    topic: None
                },
                &TaskKind::Go,
                &TaskKind::Other {
                    name: "TaskGameEvent".to_owned()
                },
                &TaskKind::Interact {
                    tag: Some("Lever".to_owned())
                },
                &TaskKind::Have {
                    item: Some("Bone".to_owned())
                },
                &TaskKind::Other {
                    name: "TaskConversationTopic".to_owned()
                },
            ],
            "the placed holder of a topic wins over an earlier unplaced one"
        );
        assert_eq!(tasks[0].count, 3);
        assert_eq!(tasks[6].count, DEFAULT_COUNT, "a zero quantity is none");
    }

    #[test]
    fn a_kill_bound_to_its_place_keeps_the_spawns_in_its_territories() {
        let mut tables = tables();
        let kill = tables.objective_tasks[0]
            .rows
            .iter_mut()
            .find(|row| row.task_id == "01_Intro_Kill")
            .expect("the kill task");
        kill.enforce_location_requirement = Some(true);
        let guide = from_tables(&tables, &level());
        let kill = &guide.objective("01_Intro").expect("the objective").tasks[0];
        let shrine_spawn = f32::from(u16::try_from(SHRINE_SPAWN).expect("a few spawns"));
        assert_eq!(
            kill.places,
            [
                [SHRINE_SPOT[0], SHRINE_SPOT[1]],
                [shrine_spawn, shrine_spawn]
            ],
            "the territory's spot, then only the spawn in the territory"
        );
    }

    #[test]
    fn each_task_has_the_places_its_data_gives_and_no_other() {
        let guide = guide();
        let tasks = &guide.objective("01_Intro").expect("the objective").tasks;
        let kill = &tasks[0].places;
        assert_eq!(kill.len(), MAX_TASK_PLACES);
        assert_eq!(
            kill[0],
            [SHRINE_SPOT[0], SHRINE_SPOT[1]],
            "the first record of the territory"
        );
        assert_eq!(
            kill[1],
            [SPAWNER_PLACE[0], SPAWNER_PLACE[1]],
            "then a mob from a spawner of the enemy's category"
        );
        assert_eq!(
            kill[2],
            [0.0, 0.0],
            "then the enemy's own spawns, in any case"
        );
        assert_eq!(tasks[1].places, [[TALKER_PLACE[0], TALKER_PLACE[1]]]);
        assert_eq!(
            tasks[2].places,
            [[SWAP_PLACE[0], SWAP_PLACE[1]]],
            "a swap capital places an NPC with no record"
        );
        assert_eq!(
            tasks[3].places,
            [
                [1.0, 2.0],
                [900.0, 901.0],
                [VOLUME_CENTRE[0], VOLUME_CENTRE[1]]
            ]
        );
        for task in &tasks[4..] {
            assert!(task.places.is_empty(), "{}", task.id);
        }
    }

    #[test]
    fn the_npcs_are_the_named_ones_with_a_row_and_a_place() {
        let guide = guide();
        let ids: Vec<&str> = guide.npcs.iter().map(|npc| npc.id.as_str()).collect();
        assert_eq!(ids, [GIVER, TALKER, SWAPPED]);
        let giver = guide.npc(GIVER).expect("the giver");
        assert_eq!(giver.name, "@01_Giver");
        assert_eq!(giver.place, GIVER_PLACE, "the first record wins");
        assert_eq!(
            giver.actor,
            Some(GIVER_ACTOR),
            "the slice spawned in the giver's cell"
        );
        assert_eq!(
            guide.npc(TALKER).expect("the talker").actor,
            None,
            "two slices share its cell: which one is it is Unknown"
        );
    }

    #[test]
    fn the_guide_reads_back_what_was_written() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "25810808");
        let guide = guide();
        write(&guide, &layout.file(QUEST_GUIDE)).expect("write");
        let read: QuestGuide = service_table::load(&layout, QUEST_GUIDE).expect("load");
        assert_eq!(read, guide);
    }
}
