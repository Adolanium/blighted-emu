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
//!   territory of its `POITag` and of its `TerritoryID`, the place of the NPC of a talk, and for a
//!   kill with `EnforceLocationRequirement` the spawns of its enemy in the territories of its
//!   `POITag`. Where the level's spawns give a kill or an item's enemy no place, the places are
//!   those of the dungeon scripts of the task's game mode (of each mode of the level for a task
//!   without one). At most [`MAX_TASK_PLACES`], the first ones; none where the data gives none.
//! - Every vitals spawn of the mobs that count as the `KillEnemyType` of any other kill, by that
//!   type ([`KillTypes::spawn_counts`], the sim's rule).
//! - Each NPC that gives, takes or talks in an objective and has a place in the level: its
//!   `NPCData.GenericName` and the place of its first NPC record (else of a capital whose variant
//!   is a `VariationData` row of that `NPCId`).
//! - What each step can be done with, and where the items it needs come from
//!   ([`crate::quest_sources`]).
//! - The gates, levers, locks and pressure plates of the level scripts that the level places, with
//!   what opens each one as retail captures show it ([`crate::gate_openers`]), and the
//!   gatherables a player works them with.
//! - Each game mode ([`InstanceCatalog`]), with the entrance of the level that opens it
//!   ([`entrance_mode`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{
    AreaSwitch, FactionNeed, FishStep, GateWork, GuideArea, GuideCamp, GuideEvent, GuideGates,
    GuideHouse, GuideIngredient, GuideLandmark, GuideMission, GuideMode, GuideNote, GuideNpc,
    GuideObject, GuideObjective, GuideService, GuideSheet, GuideSong, GuideSource, GuideStation,
    GuideStep, GuideTask, GuideTool, QuestGuide, ServiceKind, TaskKind,
};

use crate::Tables;
use crate::achievements::AchievementIndexes;
use crate::camps::default_camp;
use crate::crafting::StructureCosts;
use crate::dungeon_entrances::entrance_mode;
use crate::factions::faction_named;
use crate::generated::{MissionData, NPAData, NPCData, ObjectiveTasks, Objectives};
use crate::instances::InstanceCatalog;
use crate::kill_types::{KillTypes, categories_of};
use crate::layout::OPEN_WORLD_LEVEL;
use crate::music::{MusicRules, instrument_class_of};
use crate::music_charts::MusicCharts;
use crate::poi_tags::PoiTags;
use crate::quest_sources::{DropCells, SourceIndex};
use crate::quick_courses::{QuickCourse, QuickCourseRules};
use crate::service_table::{self, ServiceTableError};

/// The interact tag of a settlement's storage (3 `TaskInteract` rows).
pub const STORAGE_TAG: &str = "SettlementStorage";
/// The role of a faction's representative in its lowercase `NPCId` (`0609_adjudicator`) and the
/// faction. The adjudicator: retail `Hivefactionquests` 40.974 s, the board of `0609_Adjudicator`
/// offered the missions of faction 3. The alchemist: the NPC id `0448a_SyndicateAlchemist` names
/// faction 1 with it. The commander: the one that is left (Inferred).
const REPRESENTATIVES: [(&str, u8); 3] = [("adjudicator", 3), ("alchemist", 1), ("commander", 2)];
/// What parts the role from the number of an `NPCId`.
const ROLE_SEPARATOR: char = '_';
/// The conversation state of an NPC that the game no longer uses.
const RETIRED_CONVERSATION: &str = "0000_Old_Data";
/// The part of the lowercase `NPCId` that every innkeeper has (`0422_innkeep`,
/// `12_innkeepbiton`).
const INNKEEPER: &str = "innkeep";
/// The mark of a `RequiredFaction` the player must not be of.
const NEGATION: char = '!';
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
/// The lowercase `Type`s of a task that asks the player into a place.
const GO_TYPES: [&str; 4] = [
    "tasktriggerarea",
    "taskgotopoitag",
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

/// The lowercase `Type`s of a task that asks the player out of a place.
const LEAVE_TYPES: [&str; 1] = ["taskexitpoitag"];
/// The `TriggerAreaType` of a trigger area that is left.
const LEAVE_AREA: &str = "Leave";
/// The lowercase `Type`s of a task the player does nothing for ([`TaskKind::Server`]). The two
/// `TaskHaveItemsWith...Family` rows stand beside the craft that gives the item.
const SERVER_TYPES: [&str; 12] = [
    "taskunlockachievement",
    "tasklockachievement",
    "tasktemporaryunlockachievement",
    "tasktriggergameevent",
    "taskdie",
    "tasktimer",
    "taskremoveitem",
    "taskgiveitem",
    "taskgiveandtakeitem",
    "taskhaveitemswithweaponfamily",
    "taskhaveitemswithitemfamily",
    "taskslayerscript",
];
/// The lowercase `Type` of a stay in a place, and of the fight for a control point.
const PATROL_TYPE: &str = "patroltask";
const CONTROL_POINT_TYPE: &str = "taskcontrolpoint";
/// The parts of fishing, by lowercase `Type`.
const FISH_TYPES: [(&str, FishStep); 9] = [
    ("taskfishingequip", FishStep::Equip),
    ("taskfishingcast", FishStep::Cast),
    ("taskfishinghook", FishStep::Hook),
    ("taskfishingreel", FishStep::Reel),
    ("taskfishingcatchfish", FishStep::Catch),
    ("taskfishingcatchanyfish", FishStep::Catch),
    ("taskfishingcatchlength", FishStep::Catch),
    ("taskfishingcatchweight", FishStep::Catch),
    ("taskfishinghotspotany", FishStep::Hotspot),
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
    pub slices: Vec<PlacedSlice>,
    /// The respawn points, the inns among them: the GDE id and the place.
    pub respawn_points: Vec<(u64, Place)>,
    /// The capitals and the slices they spawn, as objects a player may use.
    pub objects: Vec<LevelObject>,
    /// The gates of the level scripts that the level's capitals place.
    pub gates: Vec<GuideGates>,
    /// The trigger areas whose entry the client tells the server.
    pub areas: Vec<GuideArea>,
    /// The same areas of the slices that a script may spawn, by the slice asset in hex.
    pub slice_areas: BTreeMap<String, Vec<GuideArea>>,
    /// The events of the level's world map.
    pub events: Vec<GuideEvent>,
    /// The gatherable of each object that a fight spawns, by its slice asset in hex.
    pub event_objects: BTreeMap<String, String>,
    /// The gather points.
    pub gather_points: Vec<GatherPoint>,
    /// The lore points: the CRC-32 of the lowercase lore id and the place.
    pub lore: Vec<(u32, Place)>,
    /// The crafting stations.
    pub stations: Vec<GuideStation>,
    /// The storage sheds and the project boards of the towns.
    pub services: Vec<GuideService>,
    /// The towns, outposts and shrines: the landmark type, the place and the territories that
    /// contain it.
    pub landmarks: Vec<(u8, Place, Vec<u16>)>,
    /// The slice name and the object of each capital, for the game mode entrances among them.
    pub capital_slices: Vec<(String, GuideObject)>,
    /// The vitals spawns of the levels of the game modes.
    pub mode_spawns: Vec<ModeSpawn>,
    /// The house plots: the `HouseTypeData` id and the object.
    pub plots: Vec<(String, GuideObject)>,
    /// The note charts of the song book's sheets.
    pub charts: MusicCharts,
    /// The quick course paths, by lowercase course id.
    pub courses: HashMap<String, CoursePath>,
    /// the mobs that the level's dungeon scripts spawn, each with its game mode's `GameModeID`
    pub script_spawns: Vec<(String, LevelSpawn)>,
}

/// The path of a quick course.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CoursePath {
    /// Its nodes, in order.
    pub nodes: Vec<Place>,
    /// Whether a player runs it on foot.
    pub on_foot: bool,
}

/// One gather point of the level.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GatherPoint {
    /// The CRC-32 of the lowercase gatherable id.
    pub gatherable: u32,
    /// The place.
    pub place: Place,
    /// The GDE id of the plant that the level's distribution puts there.
    pub plant: Option<u64>,
}

/// One object of the level.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LevelObject {
    /// Its GDE id; `None` for one that a level script spawns.
    pub id: Option<u64>,
    /// The place.
    pub place: Place,
    /// Its variant (`VariantID`).
    pub variant: Option<String>,
    /// The interact tags of its slice and its variant.
    pub tags: Vec<String>,
}

/// A mob type that the level of a game mode spawns.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ModeSpawn {
    /// `GameModeID`.
    pub mode: String,
    /// The CRC-32 of the lowercase vitals id.
    pub vitals: u32,
    /// The CRC-32 of the lowercase spawner category.
    pub category: u32,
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
const PLACE_STEPS_PER_METRE: [f32; 3] = [8.0, 8.0, 4.0];

/// The cell of `place` in the steps of a GDE id's place fields: a record of an object and the
/// slice that spawns the object share it.
pub(crate) fn place_cell(place: Place) -> [i64; 3] {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "world coordinates in steps"
    )]
    std::array::from_fn(|axis| (place[axis] * PLACE_STEPS_PER_METRE[axis]).round() as i64)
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

/// A slice that a level spawns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlacedSlice {
    /// Its GDE id.
    pub id: u64,
    /// Its place.
    pub place: Place,
    /// Its variant, empty for none.
    pub variant: String,
}

/// The level joins the guide reads: places by NPC, territory, volume tag and enemy.
struct LevelIndex<'a> {
    npc_places: HashMap<u32, Place>,
    actors: HashMap<[i64; 3], Vec<&'a PlacedSlice>>,
    territory_spots: HashMap<u32, Place>,
    volumes: &'a [(String, Place)],
    /// The spawns of each vitals id and spawner category, in level order.
    spawns: Vec<(SpawnKind, Vec<&'a LevelSpawn>)>,
    kill_types: KillTypes,
    course_rules: QuickCourseRules,
    courses: &'a HashMap<String, CoursePath>,
    script_spawns: &'a [(String, LevelSpawn)],
}

impl<'a> LevelIndex<'a> {
    /// The task to run the course `course`, or only to its checkpoint `section`.
    fn course(&self, course: String, section: Option<u32>) -> TaskKind {
        let path_id = self
            .course_rules
            .course(&course)
            .map_or(course.as_str(), QuickCourse::path_id);
        let path = self.courses.get(&path_id.to_lowercase());
        TaskKind::Course {
            nodes: path
                .into_iter()
                .flat_map(|path| &path.nodes)
                .map(|node| flat(*node))
                .collect(),
            mounted: path.is_some_and(|path| !path.on_foot),
            course,
            section,
        }
    }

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
        let mut actors: HashMap<[i64; 3], Vec<&PlacedSlice>> = HashMap::new();
        for slice in &level.slices {
            actors
                .entry(place_cell(slice.place))
                .or_default()
                .push(slice);
        }
        Self {
            npc_places,
            actors,
            territory_spots,
            volumes: &level.volumes,
            spawns,
            kill_types: KillTypes::from_tables(tables),
            course_rules: QuickCourseRules::from_tables(tables),
            courses: &level.courses,
            script_spawns: &level.script_spawns,
        }
    }

    /// the level's spawns of the mobs that count as `enemy`
    fn spawns_of<'i>(&'i self, enemy: &'i str) -> impl Iterator<Item = &'a LevelSpawn> + 'i {
        self.spawns
            .iter()
            .filter(move |((vitals, category), _)| {
                self.kill_types.spawn_counts(enemy, *vitals, *category)
            })
            .flat_map(|(_, spawns)| spawns.iter().copied())
    }

    /// where the level's dungeon scripts of game mode `mode` (of each mode without one) spawn a
    /// mob that counts as `enemy` in the territories `wanted`, each place once, at most
    /// [`MAX_TASK_PLACES`]
    fn script_places(
        &self,
        enemy: &str,
        mode: Option<&str>,
        wanted: Option<&[u32]>,
    ) -> Vec<[f32; 2]> {
        let mut places: Vec<[f32; 2]> = Vec::new();
        for (own, spawn) in self.script_spawns {
            if places.len() == MAX_TASK_PLACES {
                break;
            }
            let place = flat(spawn.place);
            if mode.is_none_or(|mode| own.eq_ignore_ascii_case(mode))
                && !places.contains(&place)
                && self
                    .kill_types
                    .spawn_counts(enemy, spawn.vitals, spawn.category)
                && in_territories(spawn, wanted)
            {
                places.push(place);
            }
        }
        places
    }

    /// the kills of the enemies of the item of `row` that only the level's dungeon scripts bring
    fn script_kills(&self, row: &ObjectiveTasks) -> Vec<GuideSource> {
        let mode = filled(row.game_mode_id.as_ref());
        categories_of(row.item_drop_vc.as_deref().unwrap_or_default())
            .into_iter()
            .filter(|enemy| self.spawns_of(enemy).next().is_none())
            .filter(|enemy| !self.script_places(enemy, mode, None).is_empty())
            .map(|enemy| GuideSource::Kill { enemy })
            .collect()
    }

    fn npc(&self, npc: &str) -> Option<Place> {
        self.npc_places.get(&lowercase_crc32(npc)).copied()
    }

    /// The GDE id of the slice spawned at `place` that is the NPC `npc`: the only one there, or the
    /// one with the variant of its id (retail: `@01_Aelstrom` on the beach has the id of
    /// `01_aelstrommb_01`, `newchar-linux-2026-09-12` at 1792415762766 ms). `None` when no slice
    /// is, or when more than one is there and none has its name.
    fn actor(&self, npc: &str, place: Place) -> Option<u64> {
        let here = self.actors.get(&place_cell(place))?;
        let named = here
            .iter()
            .find(|slice| slice.variant.eq_ignore_ascii_case(npc));
        match (named, here.as_slice()) {
            (Some(slice), _) | (None, [slice]) => Some(slice.id),
            _ => None,
        }
    }
}

/// The first sign of the id of an achievement that the server does not save (Observed: the ids
/// of `javelindata_achievements_nonpersisted`).
const UNSAVED_MARK: char = '*';
/// The start of an `ObjectiveFlow` that gives its achievement.
const FLOW_GIVES: &str = "u:";
/// The end of an `ObjectiveFlow` that waits for the end of its task.
const FLOW_AT_END: &str = ":c";
/// Between the objective and the task of an `ObjectiveFlow`.
const FLOW_TASK: char = '/';

/// The achievement ids in `cell`, an expression of achievements.
fn achievement_ids(cell: &str) -> impl Iterator<Item = &str> {
    cell.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | UNSAVED_MARK)))
        .filter(|id| !id.is_empty())
}

/// The step that gives the unsaved achievement of `row`; none for a flow of another form.
fn step_of(row: &NPAData) -> Option<GuideStep> {
    let (objective, task) = row
        .objective_flow
        .as_deref()?
        .strip_prefix(FLOW_GIVES)?
        .strip_suffix(FLOW_AT_END)?
        .split_once(FLOW_TASK)?;
    (!task.contains(',')).then(|| GuideStep {
        objective: objective.to_owned(),
        task: task.to_owned(),
    })
}

impl LevelRecords {
    /// What turns the trigger areas of the level and of the slices a script may spawn on and off.
    fn area_switches(&self) -> impl Iterator<Item = &AreaSwitch> {
        self.areas
            .iter()
            .chain(self.slice_areas.values().flatten())
            .flat_map(|area| &area.switches)
    }
}

/// The step of each unsaved achievement that a switch of the areas of `level` names.
fn unsaved_steps(tables: &Tables, level: &LevelRecords) -> BTreeMap<String, GuideStep> {
    let needed: BTreeSet<&str> = level
        .area_switches()
        .flat_map(|switch| achievement_ids(&switch.needed))
        .filter(|id| id.starts_with(UNSAVED_MARK))
        .collect();
    tables
        .npa_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|row| needed.contains(row.npa_id.as_str()))
        .filter_map(|row| Some((row.npa_id.to_lowercase(), step_of(row)?)))
        .collect()
}

/// The `Type` of a task container of which one child is enough.
const PARTIAL_CONTAINER: &str = "PartialTaskContainer";

/// A leaf task row with its choices ([`GuideTask::choices`]).
type Leaf<'a> = (&'a ObjectiveTasks, Vec<(u32, usize)>);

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

    /// The leaf task rows of the tree under task `root`, in tree order, each with its choices
    /// ([`GuideTask::choices`]).
    fn leaves(&self, root: &str) -> Vec<Leaf<'a>> {
        let mut leaves = Vec::new();
        self.add_leaves(root, &mut Vec::new(), &mut Vec::new(), &mut leaves);
        leaves
    }

    /// Adds the leaves under task `id` to `leaves`; whether `id` is a row off `path` (its
    /// parents). `choices`: those of `id`.
    fn add_leaves(
        &self,
        id: &str,
        path: &mut Vec<String>,
        choices: &mut Vec<(u32, usize)>,
        leaves: &mut Vec<Leaf<'a>>,
    ) -> bool {
        let key = id.to_lowercase();
        if path.contains(&key) {
            return false;
        }
        let Some(row) = self.tasks.get(&key).copied() else {
            return false;
        };
        let one_is_enough = (row.r#type == PARTIAL_CONTAINER).then(|| lowercase_crc32(&key));
        path.push(key);
        let mut has_children = false;
        let children = row.sub_task.values().filter(|child| !child.is_empty());
        for (branch, child) in children.enumerate() {
            choices.extend(one_is_enough.map(|container| (container, branch)));
            has_children |= self.add_leaves(child, path, choices, leaves);
            if one_is_enough.is_some() {
                choices.pop();
            }
        }
        path.pop();
        if !has_children {
            leaves.push((row, choices.clone()));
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
    let sources = SourceIndex::new(
        tables,
        level,
        &places.kill_types,
        shop_sellers(tables, &index, &places),
    );
    let objectives: Vec<GuideObjective> = tables
        .objectives
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| objective(row, None, &index, &places, &sources))
        .filter(|objective| {
            level.level == OPEN_WORLD_LEVEL || plays_in(objective, &places, &sources)
        })
        .collect();
    let npcs = named_npcs(&objectives, &index, &places);
    let missions = if level.level == OPEN_WORLD_LEVEL {
        faction_missions(tables, &index, &places, &sources)
    } else {
        Vec::new()
    };
    let tasks = || {
        objectives
            .iter()
            .chain(missions.iter().map(|mission| &mission.objective))
            .flat_map(|objective| &objective.tasks)
    };
    let tools = sources.tools();
    let songs = songs(
        tables,
        &level.charts,
        &sources.instruments(),
        tasks().filter_map(|task| match &task.kind {
            TaskKind::Song { song } => Some(song.as_str()),
            _ => None,
        }),
    );
    let camps = if tasks().any(|task| task.sources.contains(&GuideSource::Camp)) {
        camps(tables)
    } else {
        Vec::new()
    };
    let works: Vec<GuideSource> = level
        .gates
        .iter()
        .flat_map(|script| &script.gates)
        .filter_map(|gate| match &gate.work {
            GateWork::Gather(gatherable) => Some(GuideSource::Gather {
                gatherable: gatherable.clone(),
                tag: None,
            }),
            GateWork::None | GateWork::Step => None,
        })
        .chain(
            level
                .event_objects
                .values()
                .map(|gatherable| GuideSource::Gather {
                    gatherable: gatherable.clone(),
                    tag: None,
                }),
        )
        .collect();
    let (items, recipes, gatherables) = sources.closure(
        tasks().flat_map(|task| &task.sources).chain(&works),
        tasks()
            .filter_map(|task| match &task.kind {
                TaskKind::Have { item: Some(item) }
                | TaskKind::Equip { item }
                | TaskKind::Salvage { item }
                | TaskKind::UseItem { item } => Some(item.as_str()),
                _ => None,
            })
            .chain(tools.iter().map(|tool| tool.item.as_str()))
            .chain(match_resources(&level.level).iter().copied())
            .chain(
                camps
                    .iter()
                    .flat_map(|camp| &camp.cost)
                    .flat_map(|cost| cost.items.iter().map(String::as_str)),
            )
            .chain(
                songs
                    .iter()
                    .flat_map(|song| &song.sheets)
                    .map(|sheet| sheet.instrument.item.as_str()),
            ),
    );
    let hunted = tasks()
        .filter_map(|task| match &task.kind {
            TaskKind::Kill {
                enemy,
                bound: false,
            } => Some(enemy.as_str()),
            _ => None,
        })
        .chain(
            tasks()
                .flat_map(|task| &task.sources)
                .chain(items.iter().flat_map(|item| &item.sources))
                .filter_map(|source| match source {
                    GuideSource::Kill { enemy } | GuideSource::Skin { enemy, .. } => {
                        Some(enemy.as_str())
                    }
                    _ => None,
                }),
        );
    let mut spawns = sources.spawn_places(hunted);
    add_script_places(&mut spawns, tasks(), &places);
    let chest_places: Vec<[f32; 2]> = tasks()
        .filter(|task| task.sources.contains(&GuideSource::Chest))
        .flat_map(|task| task.places.iter().copied())
        .collect();
    let indexes = AchievementIndexes::from_tables(tables);
    let achievements = objectives
        .iter()
        .flat_map(|objective| [&objective.required_achievement, &objective.achievement])
        .flatten()
        .chain(level.area_switches().map(|switch| &switch.needed))
        .flat_map(|cell| achievement_ids(cell))
        .filter_map(|id| Some((id.to_lowercase(), indexes.index(id)?)))
        .collect();
    QuestGuide {
        level: level.level.clone(),
        containers: sources.containers_near(&chest_places),
        elite_chests: sources.elite_chests(),
        npcs,
        gatherables,
        items,
        recipes,
        stations: level.stations.clone(),
        services: inns(&index, &places, &level.respawn_points)
            .chain(faction_boards(&index, &places))
            .chain(level.services.iter().cloned())
            .collect(),
        tools,
        songs,
        houses: houses(tables, &level.plots),
        missions,
        enemies: enemy_places(level),
        spawns,
        landmarks: landmarks(tables, level),
        gates: level.gates.clone(),
        events: level.events.clone(),
        event_objects: level.event_objects.clone(),
        modes: game_modes(tables, level),
        camps,
        track_rewards: track_rewards(tables),
        track_points: track_points(tables),
        achievements,
        unsaved: unsaved_steps(tables, level),
        objectives,
        areas: level.areas.clone(),
        slice_areas: level.slice_areas.clone(),
    }
}

/// adds to `spawns` the places of the enemies of the kill sources of `tasks` that only the level's
/// dungeon scripts bring, each for the game mode of its task
fn add_script_places<'t>(
    spawns: &mut BTreeMap<String, Vec<[f32; 2]>>,
    tasks: impl Iterator<Item = &'t GuideTask>,
    places: &LevelIndex<'_>,
) {
    let mut scripted: BTreeMap<String, Vec<[f32; 2]>> = BTreeMap::new();
    for task in tasks {
        for source in &task.sources {
            let GuideSource::Kill { enemy } = source else {
                continue;
            };
            let enemy = enemy.to_lowercase();
            if spawns.contains_key(&enemy) {
                continue;
            }
            let own = places.script_places(&enemy, task.mode.as_deref(), None);
            let known = scripted.entry(enemy).or_default();
            for place in own {
                if !known.contains(&place) {
                    known.push(place);
                }
            }
        }
    }
    spawns.extend(scripted.into_iter().filter(|(_, own)| !own.is_empty()));
}

/// The default camp of each rank of the camping skill and what it is built with.
fn camps(tables: &Tables) -> Vec<GuideCamp> {
    let costs = StructureCosts::from_tables(tables);
    (1..)
        .map(|rank| {
            let id = default_camp(rank);
            let cost = costs
                .of(&id)
                .iter()
                .map(|(item, quantity)| GuideIngredient {
                    items: vec![item.clone()],
                    quantity: *quantity,
                });
            GuideCamp {
                rank,
                cost: cost.collect(),
                id,
            }
        })
        .take_while(|camp| !camp.cost.is_empty())
        .collect()
}

/// The houses of `plots` whose type `tables` knows, the cheapest first.
fn houses(tables: &Tables, plots: &[(String, GuideObject)]) -> Vec<GuideHouse> {
    let mut houses: Vec<GuideHouse> = plots
        .iter()
        .filter_map(|(house_type, object)| {
            let row = tables
                .house_type_data
                .iter()
                .flat_map(|table| &table.rows)
                .find(|row| row.house_type_id.eq_ignore_ascii_case(house_type))?;
            Some(GuideHouse {
                object: object.clone(),
                house_type: row.house_type_id.clone(),
                cost: u64::try_from(row.cost).ok()?,
                standing: u32::try_from(row.territory_standing_required_level).ok()?,
            })
        })
        .collect();
    houses.sort_by_key(|house| (house.cost, house.standing));
    houses
}

/// The songs `wanted` of the song book, each once, with the parts that have a chart in `charts`
/// and one of the `instruments`.
fn songs<'a>(
    tables: &Tables,
    charts: &MusicCharts,
    instruments: &[GuideTool],
    wanted: impl Iterator<Item = &'a str>,
) -> Vec<GuideSong> {
    let rules = MusicRules::from_tables(tables);
    let wanted: BTreeSet<u32> = wanted.map(lowercase_crc32).collect();
    wanted
        .into_iter()
        .filter_map(|crc| rules.song(crc))
        .map(|song| GuideSong {
            id: song.id.clone(),
            #[allow(clippy::cast_possible_truncation, reason = "a song is minutes long")]
            duration_s: song.duration_s as f32,
            sheets: song
                .sheets
                .iter()
                .filter_map(|id| {
                    let crc = lowercase_crc32(id);
                    let class = instrument_class_of(&rules.sheet(crc)?.instrument)?;
                    Some(GuideSheet {
                        id: id.clone(),
                        instrument: instruments
                            .iter()
                            .find(|tool| tool.tradeskill == class)?
                            .clone(),
                        notes: charts
                            .chart(crc)?
                            .iter()
                            .map(|note| GuideNote {
                                key: note.key,
                                time_s: note.time_s,
                            })
                            .collect(),
                    })
                })
                .collect(),
        })
        .collect()
}

/// Whether a player does a part of `objective` in the level of `places`: a task has a place there,
/// an NPC of it stands there, or it asks for a game mode.
fn plays_in(
    objective: &GuideObjective,
    places: &LevelIndex<'_>,
    sources: &SourceIndex<'_>,
) -> bool {
    objective
        .givers
        .iter()
        .chain(&objective.turn_in)
        .any(|npc| places.npc(npc).is_some())
        || objective.tasks.iter().any(|task| match &task.kind {
            TaskKind::Play => true,
            TaskKind::Kill {
                enemy,
                bound: false,
            } if sources.spawns(enemy) => true,
            _ => !task.places.is_empty(),
        })
}

/// The landmarks of `level` whose territory has an achievement for its discovery: the smallest
/// area around it that has one (Inferred: the point of interest, whose id retail's 3713 names for
/// a shrine).
fn landmarks(tables: &Tables, level: &LevelRecords) -> Vec<GuideLandmark> {
    let indexes = AchievementIndexes::from_tables(tables);
    let discovered: HashMap<u16, (bool, u32)> = tables
        .territory_definition
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let achievement = row
                .charted_achievement
                .as_ref()
                .or(row.discovered_achievement.as_ref())?;
            Some((
                u16::try_from(row.territory_id).ok()?,
                (row.is_territory == Some(true), indexes.index(achievement)?),
            ))
        })
        .collect();
    level
        .landmarks
        .iter()
        .filter_map(|(kind, place, territories)| {
            let (territory, (_, bit)) = territories
                .iter()
                .filter_map(|territory| Some((*territory, *discovered.get(territory)?)))
                .min_by_key(|(_, (is_territory, _))| *is_territory)?;
            Some(GuideLandmark {
                kind: *kind,
                territory,
                place: *place,
                discovered: bit,
            })
        })
        .collect()
}

/// Where the mobs of `level` spawn, each place once, when it is not the open world.
fn enemy_places(level: &LevelRecords) -> Vec<[f32; 2]> {
    if level.level == OPEN_WORLD_LEVEL {
        return Vec::new();
    }
    let mut places: Vec<[f32; 2]> = Vec::new();
    for spawn in &level.spawns {
        let place = [spawn.place[0], spawn.place[1]];
        if !places.contains(&place) {
            places.push(place);
        }
    }
    places
}

/// The items a player brings to the structures of a level of Outpost Rush, the one its armories
/// take, the structure a bot buys there and the stones of its summoning circles; none in any other
/// level.
fn match_resources(level: &str) -> &'static [&'static str] {
    const OUTPOST_RUSH_LEVELS: &str = "nw_opr_";
    if level.starts_with(OUTPOST_RUSH_LEVELS) {
        &[
            "OutpostRushWood",
            "OutpostRushOre",
            "OutpostRushRawhide",
            "OutpostRushAzothEssence",
            "OR_Bulwark",
            "OR_SummonStoneBear",
            "OR_SummonStoneWraiths",
            "OR_SummonStoneBrute",
        ]
    } else {
        &[]
    }
}

/// The game modes of `tables`, by id, each with the first entrance of `level` that opens it.
fn game_modes(tables: &Tables, level: &LevelRecords) -> Vec<GuideMode> {
    let catalog = InstanceCatalog::from_tables(tables);
    let mut doors: HashMap<&str, &GuideObject> = HashMap::new();
    for (slice, object) in &level.capital_slices {
        if let Some(mode) = entrance_mode(catalog.modes(), slice, None) {
            doors.entry(&mode.id).or_insert(object);
        }
    }
    let queues: HashMap<&str, [Option<u32>; 2]> = tables
        .game_mode_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| {
            let least = [row.matchmaking_min_level, row.matchmaking_min_gs]
                .map(|cell| cell.and_then(|value| u32::try_from(value).ok()));
            (row.game_mode_id.as_str(), least)
        })
        .collect();
    let mut modes: Vec<GuideMode> = catalog
        .modes()
        .map(|mode| {
            let [queue_level, queue_gear_score] =
                queues.get(mode.id.as_str()).copied().unwrap_or_default();
            GuideMode {
                id: mode.id.clone(),
                required_level: mode.required_level,
                entry_achievement: mode.entry_achievement.clone(),
                queue_level,
                queue_gear_score,
                capacity: mode.capacity,
                min_group: mode.min_group,
                remote_entry: mode.remote_entry,
                matched: mode.kind.is_matched(),
                door: doors.get(mode.id.as_str()).copied().cloned(),
            }
        })
        .collect();
    modes.sort_by(|left, right| left.id.cmp(&right.id));
    modes
}

/// The price of each reward of the reward tracks of `tables`, by its id.
fn track_rewards(tables: &Tables) -> BTreeMap<String, u32> {
    tables
        .reward_track_item_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let cost = u32::try_from(row.buy_categorical_progression_cost).ok()?;
            Some((row.reward_id.clone(), cost))
        })
        .collect()
}

/// The points that end the player-against-player track of each rank of `tables`.
fn track_points(tables: &Tables) -> BTreeMap<u16, u64> {
    tables
        .pv_p_rank_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let rank = u16::try_from(row.level).ok()?;
            Some((rank, u64::try_from(row.maximum_influence).ok()?))
        })
        .collect()
}

/// The faction that the `RequiredFaction` cell `cell` asks for: a name, or `!` and a name.
fn faction_need(cell: &str) -> Option<FactionNeed> {
    match cell.trim().strip_prefix(NEGATION) {
        Some(name) => faction_named(name).map(FactionNeed::NotOf),
        None => faction_named(cell).map(FactionNeed::Of),
    }
}

/// The missions that need a faction, by their lowercase `MissionID`: the boards of the factions
/// offer them.
fn faction_missions(
    tables: &Tables,
    index: &TableIndex<'_>,
    places: &LevelIndex<'_>,
    sources: &SourceIndex<'_>,
) -> Vec<GuideMission> {
    let templates: HashMap<String, &Objectives> = tables
        .objectives
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| (row.objective_id.to_lowercase(), row))
        .collect();
    let level = |cell: Option<i64>| cell.and_then(|level| u32::try_from(level).ok());
    let mut missions: Vec<GuideMission> = tables
        .mission_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|row| row.enabled != Some(false))
        .filter_map(|row| {
            let faction = faction_need(filled(row.required_faction.as_ref())?)?;
            let template = templates.get(&row.objective_id.to_lowercase())?;
            Some(GuideMission {
                id: row.mission_id.clone(),
                faction: Some(faction),
                levels: (level(row.min_level), level(row.max_level)),
                pvp: row.is_pvp_mission == Some(true),
                objective: objective(template, Some(row), index, places, sources),
            })
        })
        .collect();
    missions.sort_by_cached_key(|mission| mission.id.to_lowercase());
    missions
}

/// The task row `row` of a template with the values of `mission`: the items, the enemy, the
/// places and the times that the mission fills in.
fn of_mission(row: &ObjectiveTasks, mission: &MissionData) -> ObjectiveTasks {
    let or = |new: &Option<String>, old: &Option<String>| {
        filled(new.as_ref())
            .map(str::to_owned)
            .or_else(|| old.clone())
    };
    let kind = row.r#type.to_lowercase();
    let is = |types: &[&str]| types.contains(&kind.as_str());
    let mut task = row.clone();
    if row.enforce_location_requirement == Some(true) || is(&GO_TYPES) || is(&LEAVE_TYPES) {
        task.poi_tag = or(&mission.poi_tag_override, &row.poi_tag);
    }
    if is(&GO_TYPES) || is(&LEAVE_TYPES) || is(&[CONTROL_POINT_TYPE]) {
        task.territory_id = mission
            .territory_id_override
            .map(|territory| territory.to_string())
            .or_else(|| row.territory_id.clone());
        task.override_location = or(&mission.override_location, &row.override_location);
    }
    if is(&HAVE_TYPES) {
        let items = &mission.task_have_and_return_items_override;
        if filled(items.as_ref()).is_some() {
            task.item_name.clone_from(items);
            task.target_qty = mission
                .task_have_and_return_items_qty_override
                .or(row.target_qty);
            task.item_drop_vc = or(
                &mission.task_have_and_return_items_items_drop_vc_override,
                &row.item_drop_vc,
            );
            task.item_drop_probability = mission
                .task_have_and_return_items_drop_probability_override
                .or(row.item_drop_probability);
            task.chest_drop_probability = mission
                .task_have_and_return_chest_drop_probability_override
                .or(row.chest_drop_probability);
        }
    }
    if is(&KILL_TYPES) {
        let enemy = &mission.task_kill_contribution_override;
        if filled(enemy.as_ref()).is_some() {
            task.kill_enemy_type.clone_from(enemy);
            task.target_qty = mission
                .task_kill_contribution_qty_override
                .or(row.target_qty);
        }
    }
    if is(&[PATROL_TYPE]) {
        task.poi_tag = or(&mission.patrol_poi1, &row.poi_tag);
        #[allow(clippy::cast_precision_loss, reason = "a duration of some minutes")]
        let seconds = mission.patrol_duration.map(|seconds| seconds as f64);
        task.duration = seconds.or(row.duration);
    }
    task
}

/// The guide entry of objective `row`, with the values of `mission` when it is its template.
fn objective(
    row: &Objectives,
    mission: Option<&MissionData>,
    index: &TableIndex<'_>,
    places: &LevelIndex<'_>,
    sources: &SourceIndex<'_>,
) -> GuideObjective {
    let owned = |cell: Option<&String>| filled(cell).map(str::to_owned);
    GuideObjective {
        id: row.objective_id.clone(),
        kind: row.r#type.clone(),
        required_level: row
            .required_level
            .and_then(|level| u32::try_from(level).ok()),
        difficulty: row
            .difficulty_level
            .and_then(|level| u32::try_from(level).ok()),
        required_achievement: owned(row.required_achievement_id.as_ref()),
        required_faction: filled(row.required_faction.as_ref()).and_then(faction_need),
        can_be_abandoned: row.can_be_abandoned,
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
            .map(|(task, choices)| GuideTask {
                choices,
                ..match mission {
                    Some(mission) => guide_task(&of_mission(task, mission), index, places, sources),
                    None => guide_task(task, index, places, sources),
                }
            })
            .collect(),
    }
}

/// The guide entry of leaf task `row`.
fn guide_task(
    row: &ObjectiveTasks,
    index: &TableIndex<'_>,
    places: &LevelIndex<'_>,
    joins: &SourceIndex<'_>,
) -> GuideTask {
    let mut kind = task_kind(row, index, places, joins);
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
    let mut scripted = Vec::new();
    if let TaskKind::Kill { bound, .. } = &mut kind {
        *bound = kill_territories.is_some();
    }
    let territories = tag_territories.iter().copied().chain(territory_of(row));
    found.extend(
        territories
            .filter_map(|territory| places.territory_spots.get(&territory).copied().map(flat)),
    );
    match &kind {
        TaskKind::Talk { npc, .. } => found.extend(places.npc(npc).map(flat)),
        TaskKind::Kill { enemy, bound } => {
            let mut spawned = places
                .spawns_of(enemy)
                .filter(|spawn| in_territories(spawn, kill_territories))
                .map(|spawn| flat(spawn.place))
                .peekable();
            if spawned.peek().is_none() {
                let mode = filled(row.game_mode_id.as_ref());
                scripted = places.script_places(enemy, mode, kill_territories);
            }
            // the guide lists the spawns of every other kill by its type
            if *bound {
                found.extend(spawned);
            }
        }
        _ => {}
    }
    // a script's places keep the game mode sources of a task that has no other place
    let unplaced = found.is_empty();
    let mut unique: Vec<[f32; 2]> = Vec::new();
    for place in found.into_iter().chain(scripted) {
        if unique.len() < MAX_TASK_PLACES && !unique.contains(&place) {
            unique.push(place);
        }
    }
    let mut sources = task_sources(row, &kind, unplaced, joins);
    // after the game mode sources, which a script's kill must not take away
    if matches!(kind, TaskKind::Have { .. }) {
        sources.extend(places.script_kills(row));
    }
    GuideTask {
        id: row.task_id.clone(),
        count: row
            .target_qty
            .and_then(|qty| u32::try_from(qty).ok())
            .filter(|qty| *qty > 0)
            .unwrap_or(DEFAULT_COUNT),
        sources,
        mode: filled(row.game_mode_id.as_ref()).map(str::to_owned),
        kind,
        places: unique,
        choices: Vec::new(),
    }
}

/// whether `spawn` stands in one of the territories `wanted`; each spawn does when none is
/// wanted
fn in_territories(spawn: &LevelSpawn, wanted: Option<&[u32]>) -> bool {
    wanted.is_none_or(|wanted| {
        spawn
            .territories
            .iter()
            .any(|territory| wanted.contains(&u32::from(*territory)))
    })
}

/// What the step `kind` of leaf task `row` can be done with; `unplaced`: the data gives the task
/// no place in the level.
fn task_sources(
    row: &ObjectiveTasks,
    kind: &TaskKind,
    unplaced: bool,
    joins: &SourceIndex<'_>,
) -> Vec<GuideSource> {
    match kind {
        TaskKind::Interact { tag: Some(tag) } => joins.of_tag(tag),
        TaskKind::Have { .. } => joins.of_drop(DropCells {
            sources: filled(row.item_drop_vc.as_ref()),
            tag: filled(row.interact_tag.as_ref())
                .filter(|_| row.item_drop_probability.is_some_and(|percent| percent > 0)),
            chest: row
                .chest_drop_probability
                .is_some_and(|percent| percent > 0),
        }),
        TaskKind::Kill { enemy, bound } if unplaced && (*bound || !joins.spawns(enemy)) => {
            joins.modes_with(enemy)
        }
        TaskKind::Event { event } => joins.of_event(event),
        TaskKind::Achievement { expression } => joins.of_achievement(expression),
        TaskKind::Cyclic { cyclic, .. } => joins.of_cyclic(cyclic),
        TaskKind::Craft { recipes } => recipes
            .iter()
            .map(|recipe| GuideSource::Craft {
                recipe: recipe.clone(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// What leaf task `row` asks for, by its lowercase `Type`.
fn task_kind(
    row: &ObjectiveTasks,
    index: &TableIndex<'_>,
    places: &LevelIndex<'_>,
    joins: &SourceIndex<'_>,
) -> TaskKind {
    let kind = row.r#type.to_lowercase();
    let is = |types: &[&str]| types.contains(&kind.as_str());
    let owned = |cell: Option<&String>| filled(cell).map(str::to_owned);
    let other = || TaskKind::Other {
        name: row.r#type.clone(),
    };
    if let Some(enemy) = filled(row.kill_enemy_type.as_ref()).filter(|_| is(&KILL_TYPES)) {
        return TaskKind::Kill {
            enemy: enemy.to_owned(),
            bound: false,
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
    let left = row
        .trigger_area_type
        .as_deref()
        .is_some_and(|area| area.eq_ignore_ascii_case(LEAVE_AREA));
    let item = || filled(row.item_name.as_ref()).map(str::to_owned);
    let count = |cell: Option<i64>| cell.and_then(|value| u32::try_from(value).ok());
    if is(&LEAVE_TYPES) || (is(&GO_TYPES) && left) {
        return TaskKind::Leave;
    }
    if is(&GO_TYPES) {
        return TaskKind::Go;
    }
    if is(&INTERACT_TYPES) {
        return TaskKind::Interact {
            tag: owned(row.interact_tag.as_ref()),
        };
    }
    if is(&HAVE_TYPES) {
        return TaskKind::Have { item: item() };
    }
    if let Some((_, step)) = FISH_TYPES.iter().find(|(name, _)| *name == kind) {
        return TaskKind::Fish {
            step: *step,
            item: item(),
        };
    }
    let known = match kind.as_str() {
        // A give without an item is done by the use of its object
        // (`12A_MSQ_24_DefeatGawain_CollectCrownItem`).
        "taskgiveitem" if item().is_none() => {
            owned(row.interact_tag.as_ref()).map(|tag| TaskKind::Interact { tag: Some(tag) })
        }
        "taskgameevent" => {
            owned(row.kill_enemy_type.as_ref()).map(|event| TaskKind::Event { event })
        }
        "taskequipitem" => item().map(|item| TaskKind::Equip { item }),
        "tasksalvageitem" => item().map(|item| TaskKind::Salvage { item }),
        "taskuseitems" => item().map(|item| TaskKind::UseItem { item }),
        "taskcraftrecipe" | "taskrefinerecipe" => {
            owned(row.crafting_recipe_id.as_ref()).map(|recipe| TaskKind::Craft {
                recipes: vec![recipe],
            })
        }
        "taskcraftmultiplerecipes" => Some(categories_of(
            filled(row.item_drop_vc.as_ref()).unwrap_or_default(),
        ))
        .filter(|recipes| !recipes.is_empty())
        .map(|recipes| TaskKind::Craft { recipes }),
        // The family (`SwordAbilityTable`) takes the item the row names (`1hSwordT2`).
        "taskcraftweaponfamily" => item()
            .and_then(|item| joins.recipe_for(&item))
            .map(|recipe| TaskKind::Craft {
                recipes: vec![recipe],
            }),
        "taskgamemode" | "taskcompletedungeon" => {
            filled(row.game_mode_id.as_ref()).map(|_| TaskKind::Play)
        }
        "taskopenuiscreen" => {
            owned(row.ui_screen_tag.as_ref()).map(|screen| TaskKind::Screen { screen })
        }
        "taskcutscenecomplete" => item().map(|name| TaskKind::Cutscene { name }),
        "taskcinematicstart" => item().map(|name| TaskKind::CinematicStart { name }),
        "taskcinematiccomplete" => item().map(|name| TaskKind::CinematicEnd { name }),
        "taskhavelevel" => count(row.target_qty).map(|target| TaskKind::Level {
            progression: item(),
            target,
        }),
        "taskachievement" => item().map(|expression| TaskKind::Achievement { expression }),
        "taskgathercyclicstate" => item().map(|cyclic| TaskKind::Cyclic {
            cyclic,
            state: count(row.item_drop_probability).unwrap_or_default(),
        }),
        "taskperformsong" => item().map(|song| TaskKind::Song { song }),
        "taskperformemote" => Some(TaskKind::Emote { emote: item() }),
        "taskchoosefaction" => item().map(|npc| TaskKind::Faction { npc }),
        "taskquickcourse" => item().map(|course| places.course(course, None)),
        "taskquickcoursecheckpoint" => {
            item().map(|course| places.course(course, count(row.min_gear_score)))
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a duration of some minutes"
        )]
        PATROL_TYPE => Some(TaskKind::Patrol {
            seconds: row.duration.unwrap_or_default().max(0.0).ceil() as u32,
        }),
        CONTROL_POINT_TYPE => Some(TaskKind::ControlPoint),
        "taskhousescore" => Some(TaskKind::HouseScore),
        "taskobjective" => item().map(|objective| TaskKind::Objective { objective }),
        server if SERVER_TYPES.contains(&server) => Some(TaskKind::Server {
            name: row.r#type.clone(),
        }),
        _ => None,
    };
    known.unwrap_or_else(other)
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

/// The NPC `id`, when it has a row and a place.
fn placed_npc(id: &str, index: &TableIndex<'_>, places: &LevelIndex<'_>) -> Option<GuideNpc> {
    let row = index.npc_rows.get(&id.to_lowercase())?;
    let place = places.npc(id)?;
    Some(GuideNpc {
        id: row.npc_id.clone(),
        name: row.generic_name.clone(),
        place,
        actor: places.actor(id, place),
    })
}

/// The NPCs with a place that keep each shop (`ShopId` of their row), by the lowercase progression
/// of the shop, in `NPCId` order.
fn shop_sellers(
    tables: &Tables,
    index: &TableIndex<'_>,
    places: &LevelIndex<'_>,
) -> HashMap<String, Vec<GuideNpc>> {
    let progressions: HashMap<String, String> = tables
        .shop_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| {
            (
                row.shop_id.to_lowercase(),
                row.progression_id.to_lowercase(),
            )
        })
        .collect();
    let mut sellers: HashMap<String, Vec<GuideNpc>> = HashMap::new();
    for row in index.npc_rows.values() {
        let progression = filled(row.shop_id.as_ref())
            .and_then(|shop| progressions.get(&shop.to_lowercase()))
            .filter(|progression| !progression.is_empty());
        if let Some(progression) = progression
            && let Some(npc) = placed_npc(&row.npc_id, index, places)
        {
            sellers.entry(progression.clone()).or_default().push(npc);
        }
    }
    for npcs in sellers.values_mut() {
        npcs.sort_by(|left, right| left.id.cmp(&right.id));
    }
    sellers
}

/// The innkeepers that have a place, by `NPCId`. A capital places some of them with no slice:
/// their id is that of the respawn point in `respawn_points` at their place (retail names
/// `@12_InnkeepBiton` with the id of `@12_InnName`, three captures).
fn inns<'a>(
    index: &TableIndex<'a>,
    places: &'a LevelIndex<'_>,
    respawn_points: &'a [(u64, Place)],
) -> impl Iterator<Item = GuideService> {
    let mut rows: Vec<&str> = index
        .npc_rows
        .keys()
        .map(String::as_str)
        .filter(|id| id.contains(INNKEEPER))
        .collect();
    rows.sort_unstable();
    rows.into_iter().filter_map(|id| {
        let keeper = placed_npc(id, index, places)?;
        Some(GuideService {
            kind: ServiceKind::Inn,
            name: keeper.name,
            object: GuideObject {
                place: keeper.place,
                id: keeper.actor.or_else(|| {
                    respawn_points
                        .iter()
                        .find(|(_, place)| place_cell(*place) == place_cell(keeper.place))
                        .map(|(id, _)| *id)
                }),
                tags: Vec::new(),
            },
            faction: None,
        })
    })
}

/// The faction representatives that have a place, each with the faction it serves, by `NPCId`.
fn faction_boards(
    index: &TableIndex<'_>,
    places: &LevelIndex<'_>,
) -> impl Iterator<Item = GuideService> {
    let mut boards: Vec<(&str, u8)> = index
        .npc_rows
        .iter()
        .filter(|(_, row)| {
            row.conversation_state_id
                .values()
                .all(|state| state != RETIRED_CONVERSATION)
        })
        .filter_map(|(id, _)| {
            let (_, role) = id.split_once(ROLE_SEPARATOR)?;
            let (_, faction) = REPRESENTATIVES
                .iter()
                .find(|(name, _)| role.starts_with(name))?;
            Some((id.as_str(), *faction))
        })
        .collect();
    boards.sort_unstable();
    boards.into_iter().filter_map(|(id, faction)| {
        let representative = placed_npc(id, index, places)?;
        Some(GuideService {
            kind: ServiceKind::FactionBoard,
            name: representative.name,
            object: GuideObject {
                place: representative.place,
                id: representative.actor,
                tags: Vec::new(),
            },
            faction: Some(faction),
        })
    })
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
            TaskKind::Talk { npc, .. } | TaskKind::Faction { npc } => Some(npc.as_str()),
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
        .filter_map(|npc| placed_npc(npc, index, places))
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
    use nw_formats::quest_guide::AreaShape;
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
                PlacedSlice {
                    id: GIVER_ACTOR,
                    place: [GIVER_PLACE[0] + 0.05, GIVER_PLACE[1], GIVER_PLACE[2]],
                    ..PlacedSlice::default()
                },
                PlacedSlice {
                    id: TALKER_ACTOR,
                    place: TALKER_PLACE,
                    variant: TALKER.to_lowercase(),
                },
                PlacedSlice {
                    id: TALKER_ACTOR + 1,
                    place: TALKER_PLACE,
                    variant: "npc_hidden".to_owned(),
                },
            ],
            ..LevelRecords::default()
        }
    }

    fn guide() -> QuestGuide {
        from_tables(&tables(), &level())
    }

    /// `Torso_Boss` of the Reekwater dungeon stands in no level spawn, only in its script
    #[test]
    fn a_boss_that_only_a_script_brings_has_the_script_s_place_in_its_game_mode() {
        const BOSS: &str = "Torso_Boss";
        const MODE: &str = "DungeonReekwater00";
        // the place of the `Boss_Encounter` stage's spawn
        const STAGE_PLACE: Place = [923.501_5, 806.881_8, 175.201_64];
        let script_spawn = |mode: &str, place: Place| {
            let spawn = LevelSpawn {
                vitals: lowercase_crc32(BOSS),
                category: lowercase_crc32(BOSS),
                place,
                territories: Vec::new(),
            };
            (mode.to_owned(), spawn)
        };
        let mut tables = tables();
        tables.vitals_base_data[0].rows.push(vitals(BOSS, BOSS));
        for row in &mut tables.objective_tasks[0].rows {
            if row.task_id == "01_Intro_Kill" {
                row.kill_enemy_type = Some(BOSS.to_owned());
                row.game_mode_id = Some(MODE.to_owned());
                row.poi_tag = None;
            }
            if row.task_id == "01_Intro_Have" {
                row.item_drop_vc = Some(BOSS.to_owned());
                row.game_mode_id = Some(MODE.to_owned());
            }
        }
        let mut level = level();
        level.script_spawns = vec![
            script_spawn("DungeonAmrine", TALKER_PLACE),
            script_spawn(MODE, STAGE_PLACE),
        ];
        let at = [STAGE_PLACE[0], STAGE_PLACE[1]];
        let guide = from_tables(&tables, &level);
        let tasks = &guide.objective("01_Intro").expect("the objective").tasks;
        assert_eq!(tasks[0].places, [at]);
        let kill = GuideSource::Kill {
            enemy: BOSS.to_owned(),
        };
        assert_eq!(guide.spawns_of(BOSS), [at], "the script of its mode alone");
        let have = tasks
            .iter()
            .find(|task| task.id == "01_Intro_Have")
            .expect("the item task");
        assert!(have.sources.contains(&kill), "{:?}", have.sources);
        level.spawns.push(LevelSpawn {
            vitals: lowercase_crc32(BOSS),
            place: GIVER_PLACE,
            ..LevelSpawn::default()
        });
        let guide = from_tables(&tables, &level);
        let tasks = &guide.objective("01_Intro").expect("the objective").tasks;
        assert_eq!(
            tasks[0].places,
            [[GIVER_PLACE[0], GIVER_PLACE[1]]],
            "a spawn of the level stands for the script's"
        );
    }

    #[test]
    fn an_innkeeper_with_no_slice_has_the_id_of_the_inn_at_its_place() {
        const KEEPER: &str = "12_InnkeepBiton";
        const INN: u64 = 0xf55e_98cd_3c71_8923;
        const INN_PLACE: Place = [7383.5, 3732.5, 112.669];
        let mut tables = tables();
        tables.npc_data = table(vec![row(json!({
            "npc_id": KEEPER, "generic_name": "@12_InnkeepBiton", "conversation_state_id": {}
        }))]);
        let mut level = level();
        level.npcs.push((lowercase_crc32(KEEPER), INN_PLACE));
        level.respawn_points = vec![(INN + 1, GIVER_PLACE), (INN, INN_PLACE)];
        let guide = from_tables(&tables, &level);
        let keeper = guide
            .services
            .iter()
            .find(|service| service.kind == ServiceKind::Inn)
            .expect("the innkeeper");
        assert_eq!(keeper.object.id, Some(INN));
    }

    /// The tables with an objective of the one task `only`, which gives it its id.
    fn tables_with(only: ObjectiveTasks) -> Tables {
        let id = only.task_id.clone();
        let mut tables = tables();
        tables.objectives.push(Table {
            rows: vec![row(
                json!({ "objective_id": id, "task": id, "type": "Side" }),
            )],
            ..tables.objectives[0].clone()
        });
        tables.objective_tasks.push(Table {
            rows: vec![only],
            ..tables.objective_tasks[0].clone()
        });
        tables
    }

    #[test]
    fn a_journal_step_comes_from_its_lore_note() {
        const READ: &str = "04_Read";
        const TITLE: &str = "@13_WeaversFen_Title_11_01";
        const NOTE: u64 = 0x7855_d3a4_39d9_a0d3;
        let mut tables = tables_with(task(
            READ,
            "TaskAchievement",
            json!({ "item_name": "Lore_unlock_13_WeaversFen_Title_11_01\r\n" }),
        ));
        tables.lore_data = table(vec![row(json!({
            "lore_id": "Fen_Note", "order": 1, "title": TITLE, "type": "Default"
        }))]);
        let mut level = level();
        level.lore = vec![(lowercase_crc32("fen_note"), TALKER_PLACE)];
        level.objects = vec![LevelObject {
            id: Some(NOTE),
            place: TALKER_PLACE,
            ..LevelObject::default()
        }];
        let guide = from_tables(&tables, &level);
        assert_eq!(
            guide.objective(READ).expect("the objective").tasks[0].sources,
            [GuideSource::Lore {
                name: TITLE.to_owned(),
                object: GuideObject {
                    place: TALKER_PLACE,
                    id: Some(NOTE),
                    tags: Vec::new(),
                },
            }]
        );
        assert!(guide.camps.is_empty(), "no task asks for a camp");
    }

    #[test]
    fn a_camp_step_brings_the_camps_and_their_cost() {
        const BUILD: &str = "05_Build";
        let mut tables = tables_with(task(
            BUILD,
            "TaskGameEvent",
            json!({ "kill_enemy_type": "BindCamp" }),
        ));
        tables.blueprint_item_definitions = table(vec![row(json!({
            "blueprint_id": "CampT1", "name": "",
            "structure_cost_ingredient1": "WoodT1", "structure_cost_qty1": 5,
            "structure_cost_ingredient2": "FlintT1", "structure_cost_qty2": 1
        }))]);
        let guide = from_tables(&tables, &level());
        assert_eq!(
            guide.objective(BUILD).expect("the objective").tasks[0].sources,
            [GuideSource::Camp]
        );
        let cost = |item: &str, quantity| GuideIngredient {
            items: vec![item.to_owned()],
            quantity,
        };
        assert_eq!(
            guide.camps,
            [GuideCamp {
                rank: 1,
                id: "CampT1".to_owned(),
                cost: vec![cost("WoodT1", 5), cost("FlintT1", 1)],
            }]
        );
        assert!(guide.items.iter().any(|item| item.id == "WoodT1"));
    }

    #[test]
    fn an_item_of_remains_comes_from_skinning_before_the_kill() {
        const HUNT: &str = "03_Hunt";
        const HIDE: &str = "Hide";
        let mut tables = tables_with(task(
            HUNT,
            "TaskGatherItems",
            json!({ "item_name": HIDE, "item_drop_vc": ENEMY }),
        ));
        tables.gatherable_data = table(vec![row(
            json!({ "gatherable_id": ENEMY, "tradeskill": "Skinning", "base_gather_time": 0.0,
                    "max_respawn_rate": 0.0, "min_respawn_rate": 0.0 }),
        )]);
        let guide = from_tables(&tables, &level());
        assert_eq!(
            guide.objective(HUNT).expect("the hunt").tasks[0].sources,
            [
                GuideSource::Skin {
                    enemy: ENEMY.to_owned(),
                    gatherable: ENEMY.to_owned(),
                },
                GuideSource::Kill {
                    enemy: ENEMY.to_owned(),
                },
            ]
        );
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
                    enemy: ENEMY.to_owned(),
                    bound: false,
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
                &TaskKind::Event {
                    event: "Event_Fired".to_owned()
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
        assert_eq!(
            tasks[0].places,
            [[SHRINE_SPOT[0], SHRINE_SPOT[1]]],
            "the first record of the territory"
        );
        let kill: Vec<[f32; 2]> = guide.places_of(&tasks[0]).skip(1).collect();
        assert_eq!(kill, guide.spawns_of(ENEMY));
        assert!(kill.len() > MAX_TASK_PLACES, "every spawn of the enemy");
        assert!(
            kill.contains(&[SPAWNER_PLACE[0], SPAWNER_PLACE[1]]),
            "with a mob from a spawner of the enemy's category"
        );
        assert!(
            kill.contains(&[0.0, 0.0]),
            "with the enemy's own spawns, in any case"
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
            Some(TALKER_ACTOR),
            "two slices share its cell, and one has its name"
        );
    }

    #[test]
    fn the_guide_names_the_step_of_an_unsaved_achievement_of_an_area() {
        const TRIAL_DONE: &str = "*17_MSQ_Quest_18022_MorgaineTrialComplete";
        let rows = [
            (TRIAL_DONE, "u:Quest_18022/Quest_18022_Task_5:c"),
            ("*Not_Named", "u:Quest_18022/Quest_18022_Task_5:c"),
            (
                "*Other_Form",
                "u:Quest_16008,l:Quest_16008/Quest_16008_Task_16",
            ),
        ];
        let tables = Tables {
            npa_data: table(
                rows.iter()
                    .map(|(id, flow)| row(json!({"npa_id": id, "objective_flow": flow})))
                    .collect(),
            ),
            ..tables()
        };
        let mut level = level();
        level.areas = vec![GuideArea {
            id: 1,
            child: 0,
            component: 0,
            place: GIVER_PLACE,
            yaw: 0.0,
            shape: AreaShape::Sphere { radius: 3.0 },
            asleep: false,
            switches: vec![AreaSwitch {
                needed: format!("{TRIAL_DONE} && !*Other_Form"),
                on: false,
                at_load: true,
                reversed: true,
            }],
            once: false,
        }];
        let step = GuideStep {
            objective: "Quest_18022".to_owned(),
            task: "Quest_18022_Task_5".to_owned(),
        };
        let expected = BTreeMap::from([(TRIAL_DONE.to_lowercase(), step)]);
        assert_eq!(from_tables(&tables, &level).unsaved, expected);
    }

    #[test]
    fn the_reward_track_has_its_prices_and_the_points_of_each_rank() {
        let rank = |level: i64, points: i64| {
            row(json!({
                "border_tier": 0, "influence_cost": 0, "level": level,
                "maximum_influence": points, "required_level": 0, "skip_stage1_salt": 0,
                "skip_stage2_salt": 0, "skip_stage3_salt": 0, "stage1_xp": 0, "stage2_xp": 0,
                "stage3_xp": 0
            }))
        };
        let reward = |id: &str, cost: i64| {
            row(json!({
                "buy_categorical_progression_cost": cost, "categorical_progression_id": "PvP",
                "quantity": 1, "reward_id": id
            }))
        };
        let tables = Tables {
            pv_p_rank_data: table(vec![rank(1, 1_500), rank(2, 2_500), rank(-1, 7)]),
            reward_track_item_data: table(vec![reward("Coat", 300), reward("Broken", -1)]),
            ..Tables::default()
        };
        assert_eq!(
            track_points(&tables),
            BTreeMap::from([(1, 1_500), (2, 2_500)])
        );
        assert_eq!(
            track_rewards(&tables),
            BTreeMap::from([("Coat".to_owned(), 300)])
        );
    }

    #[test]
    fn the_guide_reads_back_what_was_written() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "25810808");
        let guide = guide();
        let path = layout.level_file(QUEST_GUIDE, OPEN_WORLD_LEVEL);
        write(&guide, &path).expect("write");
        let bytes = std::fs::read(&path).expect("the file");
        let read: QuestGuide = serde_json::from_slice(&bytes).expect("it reads");
        assert_eq!(read, guide);
    }
}
