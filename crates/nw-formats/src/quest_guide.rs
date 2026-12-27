// SPDX-License-Identifier: MIT OR Apache-2.0
//! The quest guide: the quests of one level as the client's own data names them, for the light
//! client bot (which reads no server crate). `content-tool quest-guide` writes it from the
//! content bundle and the level data (`nw_content::quest_guide`).
//!
//! - Each objective (`Objectives` row): its kind, its level and achievement needs, the NPCs whose
//!   conversation states offer it, the NPC it is handed in to, and the leaf tasks of its task tree
//!   in tree order.
//! - Each task (`ObjectiveTasks` row): its kind, its count and the places the data gives it.
//! - Each NPC that gives, takes or talks in a quest: its interaction name and its place.
//! - What a task's step can be done with: the objects that carry its interact tag, the enemies,
//!   objects, recipes and shops that give its item, the objects whose gather fires its game event.
//! - The gatherables, recipes, crafting stations and game mode doors those sources name.
//!
//! The guide holds data only: which task counts, and when, stays the server's.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::objectstream::lowercase_crc32;

/// The quests of one level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestGuide {
    /// The level id (`newworld_vitaeeterna`).
    pub level: String,
    /// The objectives, by `ObjectiveID` order of the tables.
    pub objectives: Vec<GuideObjective>,
    /// The NPCs that the objectives name, by `NPCId`.
    pub npcs: Vec<GuideNpc>,
    /// The gatherables that the sources name, by `GatherableID`.
    #[serde(default)]
    pub gatherables: Vec<GuideGatherable>,
    /// The loot containers near the places of the tasks that take from them
    /// ([`GuideSource::Chest`]), by `GatherableID`.
    #[serde(default)]
    pub containers: Vec<GuideGatherable>,
    /// The large chests of the elite areas, by `GatherableID`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elite_chests: Vec<GuideGatherable>,
    /// Where the items of the tasks and of the recipes' ingredients come from, sorted by the
    /// lowercase `ItemID`.
    #[serde(default)]
    pub items: Vec<GuideItem>,
    /// The recipes that the sources name, sorted by the lowercase `RecipeID`.
    #[serde(default)]
    pub recipes: Vec<GuideRecipe>,
    /// The crafting stations of the level.
    #[serde(default)]
    pub stations: Vec<GuideStation>,
    /// The services of the level's towns.
    #[serde(default)]
    pub services: Vec<GuideService>,
    /// The towns, outposts and shrines a player can travel to from the map.
    #[serde(default)]
    pub landmarks: Vec<GuideLandmark>,
    /// The missions of the faction boards, sorted by the lowercase `MissionID`.
    #[serde(default)]
    pub missions: Vec<GuideMission>,
    /// The tool of each tradeskill that gathers with one.
    #[serde(default)]
    pub tools: Vec<GuideTool>,
    /// The houses, the cheapest first.
    #[serde(default)]
    pub houses: Vec<GuideHouse>,
    /// The songs the tasks ask for, by `SongId`.
    #[serde(default)]
    pub songs: Vec<GuideSong>,
    /// Where the mobs of the level of a game mode or of the tutorial spawn, east and north, m;
    /// empty for the open world.
    #[serde(default)]
    pub enemies: Vec<[f32; 2]>,
    /// Where the enemies that a task or a source names spawn, east and north, m, by the lowercase
    /// kill type (`KillEnemyType`).
    #[serde(default)]
    pub spawns: BTreeMap<String, Vec<[f32; 2]>>,
    /// The gates of each level script that a capital of the level places.
    #[serde(default)]
    pub gates: Vec<GuideGates>,
    /// The events of the world map: breaches, world bosses and others, by their point type.
    #[serde(default)]
    pub events: Vec<GuideEvent>,
    /// The gatherable (`GatherableID`) of each object that a fight of a level script spawns, by
    /// the slice asset of its card in hex: the core of a breach.
    #[serde(default)]
    pub event_objects: BTreeMap<String, String>,
    /// The game modes a player can enter, by `GameModeID`.
    #[serde(default)]
    pub modes: Vec<GuideMode>,
    /// The camps, the lowest rank first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub camps: Vec<GuideCamp>,
    /// The price of each reward of the reward tracks (`BuyCategoricalProgressionCost`), by
    /// `RewardId`.
    #[serde(default)]
    pub track_rewards: BTreeMap<String, u32>,
    /// The points (`MaximumInfluence`) that end the player-against-player track of each rank, by
    /// `Level`.
    #[serde(default)]
    pub track_points: BTreeMap<u16, u64>,
    /// The bit (`AchievementIndex`) of each achievement that an objective needs or gives or that
    /// turns a trigger area on, by the lowercase `AchievementID`.
    #[serde(default)]
    pub achievements: BTreeMap<String, u32>,
    /// The step that gives each achievement that turns a trigger area on or off and that no
    /// server saves (`NPAData`), by its lowercase id.
    #[serde(default)]
    pub unsaved: BTreeMap<String, GuideStep>,
    /// The trigger areas whose entry the client tells the server (560).
    #[serde(default)]
    pub areas: Vec<GuideArea>,
    /// The same areas of the slices that a script may spawn, by the slice asset of its card in
    /// hex. Their places are in the slice, and their id is 0: the spawned entity gives both.
    #[serde(default)]
    pub slice_areas: BTreeMap<String, Vec<GuideArea>>,
}

/// A task of an objective whose end the client takes for an achievement (`ObjectiveFlow`
/// `u:<objective>/<task>:c`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideStep {
    /// The `ObjectiveID`.
    pub objective: String,
    /// The `TaskID`.
    pub task: String,
}

/// A trigger area whose entry the client tells the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideArea {
    /// The GDE id of the level entity that holds it. The message names it by a raw id whose
    /// first 8 bytes are this id, little-endian. 0 in a chunk of the level: the client makes the
    /// id of its entity (Observed: the Karburg cinematic has another one in each of 4 retail
    /// captures, and no server message there holds it).
    pub id: u64,
    /// The XOR of the ids of the slice's top entity and of the entity that holds the area.
    pub child: u64,
    /// The id of the component that sends the message, as the slice stores it.
    pub component: u64,
    /// Its middle, east, north and height, m.
    pub place: [f32; 3],
    /// How far its shape is turned about the vertical, radians, east to north.
    pub yaw: f32,
    /// Its shape.
    pub shape: AreaShape,
    /// It is off as the level loads.
    pub asleep: bool,
    /// What turns it on and off, in the order of its slice's script.
    #[serde(default)]
    pub switches: Vec<AreaSwitch>,
    /// It works only once.
    pub once: bool,
}

/// An event of a slice's `AchievementEvents` script that turns a [`GuideArea`] on or off. It
/// runs when the player comes to meet its condition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaSwitch {
    /// Its condition, an expression of achievements.
    pub needed: String,
    /// It turns the area on; else off.
    pub on: bool,
    /// It also runs as the client loads the area, when the player meets the condition then.
    pub at_load: bool,
    /// It does the opposite when the player no longer meets the condition.
    pub reversed: bool,
}

/// The shape of a [`GuideArea`], about its middle, m.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AreaShape {
    /// A sphere.
    Sphere {
        /// Its radius.
        radius: f32,
    },
    /// A box.
    Box {
        /// Half its size along each of its axes.
        half_extents: [f32; 3],
    },
    /// An upright cylinder.
    Cylinder {
        /// Its radius.
        radius: f32,
        /// Half its height.
        half_height: f32,
    },
    /// An upright capsule.
    Capsule {
        /// Its radius.
        radius: f32,
        /// Half the length of its axis, without the round ends.
        half_axis: f32,
    },
}

impl GuideArea {
    /// The facet target of the component that sends the message.
    pub const fn target(&self) -> u64 {
        (self.id ^ self.child).wrapping_add(self.component)
    }

    /// This area of a slice, once a script spawned the slice as the entity `id` at `place`,
    /// turned by `yaw`.
    #[must_use]
    pub fn spawned(&self, id: u64, place: [f32; 3], yaw: f32) -> Self {
        let (sin, cos) = yaw.sin_cos();
        let [east, north, up] = self.place;
        Self {
            id,
            place: [
                place[0] + east * cos - north * sin,
                place[1] + east * sin + north * cos,
                place[2] + up,
            ],
            yaw: self.yaw + yaw,
            ..self.clone()
        }
    }

    /// Whether `point` (east, north and height, m) is in the area.
    pub fn contains(&self, point: [f32; 3]) -> bool {
        let [east, north, up] = [0, 1, 2].map(|axis| point[axis] - self.place[axis]);
        let level = east.hypot(north);
        match self.shape {
            AreaShape::Sphere { radius } => level.hypot(up) <= radius,
            AreaShape::Cylinder {
                radius,
                half_height,
            } => level <= radius && up.abs() <= half_height,
            AreaShape::Capsule { radius, half_axis } => {
                level.hypot((up.abs() - half_axis).max(0.0)) <= radius
            }
            AreaShape::Box { half_extents } => {
                let (sin, cos) = self.yaw.sin_cos();
                let own = [east * cos + north * sin, north * cos - east * sin, up];
                own.iter()
                    .zip(half_extents)
                    .all(|(along, half)| along.abs() <= half)
            }
        }
    }
}

/// A mission of a faction board: an objective template with the values of its `MissionData` row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideMission {
    /// `MissionID`.
    pub id: String,
    /// `RequiredFaction`.
    pub faction: Option<FactionNeed>,
    /// `MinLevel` and `MaxLevel`.
    pub levels: (Option<u32>, Option<u32>),
    /// `IsPvpMission`: it counts only for a player flagged for player fights.
    pub pvp: bool,
    /// The template (`ObjectiveID`) with the tasks of this mission.
    pub objective: GuideObjective,
}

/// A place a player can travel to from the map once it is discovered.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideLandmark {
    /// The landmark type (`eTerritoryLandmarkType`).
    pub kind: u8,
    /// The `TerritoryID` that a fast travel to it names.
    pub territory: u16,
    /// The place, m.
    pub place: [f32; 3],
    /// The bit (`AchievementIndex`) of the achievement that says it is discovered.
    pub discovered: u32,
}

/// The entry of `entries` whose id (`id_of`) is `id` in any case.
fn by_id<'a, T>(entries: &'a [T], id: &str, id_of: impl Fn(&T) -> &str) -> Option<&'a T> {
    entries
        .iter()
        .find(|entry| id_of(entry).eq_ignore_ascii_case(id))
}

/// The entry of `entries`, which are sorted by their lowercase ids (`id_of`), whose id is `id` in
/// any case.
fn sorted_by_id<'a, T>(entries: &'a [T], id: &str, id_of: impl Fn(&T) -> &str) -> Option<&'a T> {
    let wanted = id.to_lowercase();
    entries
        .binary_search_by(|entry| id_of(entry).to_lowercase().cmp(&wanted))
        .ok()
        .map(|index| &entries[index])
}

impl QuestGuide {
    /// The bit of achievement `id` (any case) in the player's achievement bitset.
    pub fn achievement(&self, id: &str) -> Option<u32> {
        self.achievements.get(&id.to_lowercase()).copied()
    }

    /// Where the enemies of kill type `enemy` (any case) spawn, east and north, m.
    pub fn spawns_of(&self, enemy: &str) -> &[[f32; 2]] {
        self.spawns
            .get(&enemy.to_lowercase())
            .map_or(&[], Vec::as_slice)
    }

    /// The places of `task`, and for a kill that counts everywhere the spawn places of its enemy
    /// after them.
    pub fn places_of<'a>(&'a self, task: &'a GuideTask) -> impl Iterator<Item = [f32; 2]> + 'a {
        let spawns = match &task.kind {
            TaskKind::Kill {
                enemy,
                bound: false,
            } => self.spawns_of(enemy),
            _ => &[],
        };
        task.places.iter().chain(spawns).copied()
    }

    /// The objective whose lowercase id has the CRC-32 `crc`.
    pub fn objective_of_crc(&self, crc: u32) -> Option<&GuideObjective> {
        self.objectives
            .iter()
            .find(|objective| lowercase_crc32(&objective.id) == crc)
    }

    /// The objective of id `id` (any case).
    pub fn objective(&self, id: &str) -> Option<&GuideObjective> {
        by_id(&self.objectives, id, |objective| &objective.id)
    }

    /// The mission whose lowercase id has the CRC-32 `crc`.
    pub fn mission_of_crc(&self, crc: u32) -> Option<&GuideMission> {
        self.missions
            .iter()
            .find(|mission| lowercase_crc32(&mission.id) == crc)
    }

    /// The mission of id `id` (any case).
    pub fn mission(&self, id: &str) -> Option<&GuideMission> {
        sorted_by_id(&self.missions, id, |mission| &mission.id)
    }

    /// The NPC of id `id` (any case).
    pub fn npc(&self, id: &str) -> Option<&GuideNpc> {
        by_id(&self.npcs, id, |npc| &npc.id)
    }

    /// The best camp of the camping rank `rank`.
    pub fn camp(&self, rank: u32) -> Option<&GuideCamp> {
        self.camps.iter().rev().find(|camp| camp.rank <= rank)
    }

    /// The gatherable of id `id` (any case).
    pub fn gatherable(&self, id: &str) -> Option<&GuideGatherable> {
        by_id(&self.gatherables, id, |gatherable| &gatherable.id)
    }

    /// The elite chest `id` (any case).
    pub fn elite_chest(&self, id: &str) -> Option<&GuideGatherable> {
        self.elite_chests
            .iter()
            .find(|chest| chest.id.eq_ignore_ascii_case(id))
    }

    /// The sources of item `id` (any case); empty when the data gives none.
    pub fn item_sources(&self, id: &str) -> &[GuideSource] {
        self.item(id).map_or(&[], |item| &item.sources)
    }

    /// The client item index of item `id` (any case).
    pub fn item_index(&self, id: &str) -> Option<u32> {
        self.item(id)?.index
    }

    fn item(&self, id: &str) -> Option<&GuideItem> {
        sorted_by_id(&self.items, id, |item| &item.id)
    }

    /// The tool of tradeskill `tradeskill`; `None` for one that gathers with none.
    pub fn tool(&self, tradeskill: &str) -> Option<&GuideTool> {
        by_id(&self.tools, tradeskill, |tool| &tool.tradeskill)
    }

    /// The song of id `id` (any case).
    pub fn song(&self, id: &str) -> Option<&GuideSong> {
        by_id(&self.songs, id, |song| &song.id)
    }

    /// The recipe of id `id` (any case).
    pub fn recipe(&self, id: &str) -> Option<&GuideRecipe> {
        sorted_by_id(&self.recipes, id, |recipe| &recipe.id)
    }

    /// The game mode of id `id` (any case).
    pub fn mode(&self, id: &str) -> Option<&GuideMode> {
        by_id(&self.modes, id, |mode| &mode.id)
    }

    /// The event of the world map whose points have the type `kind`.
    pub fn event(&self, kind: u16) -> Option<&GuideEvent> {
        self.events.iter().find(|event| event.kind == kind)
    }

    /// The gates of the level script that game mode `mode` runs.
    pub fn gates_of(&self, mode: &str) -> Option<&GuideGates> {
        self.gates.iter().find(|script| {
            script
                .modes
                .iter()
                .any(|own| own.eq_ignore_ascii_case(mode))
        })
    }
}

/// An event of the world map.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideEvent {
    /// The type of its map point.
    pub kind: u16,
    /// The highest level of its creatures by the number of the point (a breach's difficulty; 0
    /// for an event without one).
    pub levels: BTreeMap<u32, u32>,
    /// The game events (`EventID`) that reward its end.
    pub rewards: Vec<String>,
}

/// The gates, bridges, levers, locks and pressure plates of one level script.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideGates {
    /// The game modes that run it.
    pub modes: Vec<String>,
    /// Its gates, in level-script order.
    pub gates: Vec<GuideGate>,
}

/// A gate, bridge, lever, lock or pressure plate of a level script. Its card is at its place;
/// its gatherable state says whether it is whole (a closed gate, an unused lever) or spent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideGate {
    /// The level-script entity that spawns it.
    pub name: String,
    /// Its place, east, north and height, m.
    pub place: [f32; 3],
    /// How a player works it.
    pub work: GateWork,
    /// What opens it, as retail captures of the level show it; empty when no capture does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opened_by: Vec<GateOpener>,
}

/// How a player works a gate-like object.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateWork {
    /// Not by itself.
    #[default]
    None,
    /// With a gather of this gatherable (`GatherableID`), which may ask for a key item.
    Gather(String),
    /// With a step on it.
    Step,
}

/// What opens a gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateOpener {
    /// The gate-like object of this name of the same level script; the gate itself, when it is
    /// its own.
    Gate(String),
    /// The fight at this place, m.
    Fight([f32; 3]),
}

/// An object of the level that a player uses.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideObject {
    /// Its place, east, north and height, m.
    pub place: [f32; 3],
    /// Its GDE id, when the level's records give it. An interaction names the object by the
    /// `GdeRef` of its card; the first 8 bytes of that are this id, little-endian.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// The interact tags it carries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// One gatherable and its objects in the level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideGatherable {
    /// `GatherableID`. Its interaction names the CRC-32 of the lowercase id.
    pub id: String,
    /// The `DisplayName` cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `Tradeskill`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tradeskill: Option<String>,
    /// `RequiredTradeskillLevel`.
    #[serde(default)]
    pub required_rank: u32,
    /// The tradeskill whose tool it needs (`Restriction` `ToolRequired`, `GatheringType`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// `BaseGatherTime`, ms.
    #[serde(default)]
    pub gather_ms: u64,
    /// The item a gather asks for and how many of it (`ItemRestrictionId`,
    /// `ItemRestrictionQuantity`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<(String, u32)>,
    /// Whether weapon hits break it, with no interaction (its variant's
    /// `MarkerCreatureTypeOverride` is `DamageableGatherable`).
    #[serde(default)]
    pub strike: bool,
    /// Its objects. A gatherable with many has only some of them, spread over the level.
    pub objects: Vec<GuideObject>,
}

/// One item and what gives it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideItem {
    /// `ItemID`.
    pub id: String,
    /// The client item index: the bag names the item by it.
    #[serde(default)]
    pub index: Option<u32>,
    /// What gives it, the source a player gets it from most surely first.
    pub sources: Vec<GuideSource>,
}

/// One way to get an item or to do a step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum GuideSource {
    /// Kill enemies of `enemy` (a kill type, as `KillEnemyType` names them).
    Kill {
        /// The kill type.
        enemy: String,
    },
    /// Skin the remains of enemies of `enemy`, whose gatherable is `gatherable`.
    Skin {
        /// The kill type.
        enemy: String,
        /// The `GatherableID` of the remains.
        gatherable: String,
    },
    /// Gather an object of `gatherable` ([`QuestGuide::gatherable`]); when `tag` is set, one
    /// that carries that interact tag, if any of its objects does.
    Gather {
        /// `GatherableID`.
        gatherable: String,
        /// The interact tag.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Use an object that is no gatherable.
    Use {
        /// The object.
        object: GuideObject,
    },
    /// Use the nearest town service of kind `kind` ([`QuestGuide::services`]).
    Service {
        /// The kind.
        kind: ServiceKind,
    },
    /// Use the nearest crafting station of station type `station`, of any tier
    /// ([`QuestGuide::stations`]).
    Station {
        /// The station type without its tier, lowercase (`alchemy`).
        station: String,
    },
    /// Craft `recipe` ([`QuestGuide::recipe`]).
    Craft {
        /// `RecipeID`.
        recipe: String,
    },
    /// Buy it at a shop.
    Buy {
        /// `ConversionID`: the shop's offer.
        offer: String,
        /// The coins of one purchase, hundredths.
        coins: u64,
        /// How many one purchase gives.
        quantity: u32,
        /// The NPCs that sell it.
        sellers: Vec<GuideNpc>,
    },
    /// Open loot containers near the task's places ([`QuestGuide::containers`]).
    Chest,
    /// Win game mode `mode` ([`QuestGuide::mode`]): it, or an enemy that only spawns in it.
    Play {
        /// `GameModeID`.
        mode: String,
    },
    /// Put a lore note into the journal.
    Lore {
        /// The name the interaction with it carries (`Title` of its `LoreData` row).
        name: String,
        /// The note.
        object: GuideObject,
    },
    /// Build the own camp near the task's places ([`QuestGuide::camps`]).
    Camp,
}

/// The camp of one rank of the camping skill.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideCamp {
    /// The rank that opens it, 1 for the first camp.
    pub rank: u32,
    /// `BlueprintID` (`CampT1`): the skin its placement names.
    pub id: String,
    /// What it is built with.
    pub cost: Vec<GuideIngredient>,
}

/// One recipe.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideRecipe {
    /// `RecipeID`.
    pub id: String,
    /// `ItemID`: what it makes.
    pub item: String,
    /// `OutputQty`.
    pub quantity: u32,
    /// Its ingredients, in column order.
    pub ingredients: Vec<GuideIngredient>,
    /// `StationType1` to `StationType4`.
    pub stations: Vec<String>,
    /// `Tradeskill`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tradeskill: Option<String>,
    /// `RecipeLevel`.
    #[serde(default)]
    pub level: u32,
    /// `CraftingFee`: the coins of one craft before the station's fee rate.
    #[serde(default)]
    pub fee: u32,
    /// The gear score a craft of a worn item starts from (`BaseGearScore`, else the item's own);
    /// 0 for an item that is not worn.
    #[serde(default)]
    pub gear_score: u16,
}

/// One ingredient of a recipe.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideIngredient {
    /// The items it takes: its item, or the items of its category, the lowest tier first (at
    /// most 20).
    pub items: Vec<String>,
    /// How many.
    pub quantity: u32,
}

/// The tool that a tradeskill gathers with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideTool {
    /// `Tradeskill`; the item class of an instrument (`InstrumentFlute`).
    pub tradeskill: String,
    /// The `ItemID` of the tool a new character can craft; the one of the lowest tier when no
    /// recipe makes any (the azoth staff: the story gives it).
    pub item: String,
    /// The client item indexes of every tool of the tradeskill.
    pub indexes: Vec<u32>,
}

/// A house a player can buy.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideHouse {
    /// Its plot: the object a player uses.
    pub object: GuideObject,
    /// `HouseTypeID`.
    pub house_type: String,
    /// `Cost`, in the coin unit of the wire.
    pub cost: u64,
    /// `TerritoryStandingRequiredLevel`.
    pub standing: u32,
}

/// A song that a task asks for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideSong {
    /// `SongId`.
    pub id: String,
    /// `Duration`, s.
    pub duration_s: f32,
    /// Its parts.
    pub sheets: Vec<GuideSheet>,
}

/// The part of one instrument in a [`GuideSong`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideSheet {
    /// `SheetId`.
    pub id: String,
    /// The instrument that plays it: its item class, the item a new character can craft and the
    /// client item indexes of its kind.
    pub instrument: GuideTool,
    /// Its notes, in order.
    pub notes: Vec<GuideNote>,
}

/// One note of a [`GuideSheet`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideNote {
    /// The key, 1 to 7.
    pub key: u8,
    /// When, seconds into the song.
    pub time_s: f32,
}

/// One crafting station.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideStation {
    /// The station types it can be, as recipes name them (`Camp1`; a settlement's slot has one
    /// for each tier).
    pub kinds: Vec<String>,
    /// The names its interaction carries, one for each of `kinds`.
    pub names: Vec<String>,
    /// The station.
    pub object: GuideObject,
}

/// The station type of `kind` without its tier, lowercase (`Alchemy2`: `alchemy`).
pub fn station_type(kind: &str) -> String {
    kind.trim_end_matches(|c: char| c.is_ascii_digit())
        .to_lowercase()
}

/// What a town offers at a [`GuideService`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceKind {
    /// The innkeeper.
    Inn,
    /// The storage shed.
    Storage,
    /// The town project board.
    TownBoard,
    /// The representative of a faction, who shows its mission board.
    FactionBoard,
}

/// One service of a town.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideService {
    /// What it is.
    pub kind: ServiceKind,
    /// The name its interaction carries.
    pub name: String,
    /// The object or the NPC a player uses.
    pub object: GuideObject,
    /// The faction it serves; `None` for every player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faction: Option<u8>,
}

/// One game mode.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideMode {
    /// `GameModeID`.
    pub id: String,
    /// `RequiredLevel`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_level: Option<u32>,
    /// `EntryAchievementConditional`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_achievement: Option<String>,
    /// `MatchmakingMinLevel`, zero-based: the queue takes a character of a level above it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_level: Option<u32>,
    /// `MatchmakingMinGS`: the least gear score the queue takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_gear_score: Option<u32>,
    /// `TeamCapacity`: 1 for a solo trial.
    pub capacity: u32,
    /// `MinGroupSize`.
    pub min_group: u32,
    /// Whether it may be entered from afar (`IsRemoteEntryAllowed`).
    pub remote_entry: bool,
    /// Whether players are matched into it (an arena, Outpost Rush).
    pub matched: bool,
    /// Its entrance in the level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub door: Option<GuideObject>,
}

/// One NPC of the level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideNpc {
    /// `NPCId`.
    pub id: String,
    /// The name an interaction with it carries (`@01_Grace`: `GenericName` of its `NPCData` row).
    pub name: String,
    /// Its place in the level, east, north and height, m.
    pub place: [f32; 3],
    /// The GDE id of the slice that spawns it at that place, when one does. A talk request names
    /// the NPC by it: its little-endian bytes, then 8 bytes (Observed: retail talks with
    /// `@01_Aelstrom`, `@12_RegentJinJae`, `@12_Lochnir` and `@12_AllyaMusa` name this id; the
    /// last 8 bytes were 0 for one and a value of Unknown source for the others).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<u64>,
}

/// One objective.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideObjective {
    /// `ObjectiveID`.
    pub id: String,
    /// `Type` (`MainStoryQuest`, `Mission`, `Journey`, ...).
    pub kind: String,
    /// `RequiredLevel`.
    pub required_level: Option<u32>,
    /// `DifficultyLevel`: the level it is made for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub difficulty: Option<u32>,
    /// `RequiredAchievementId`.
    pub required_achievement: Option<String>,
    /// `RequiredFaction`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_faction: Option<FactionNeed>,
    /// `CanBeAbandoned`: whether the player can give it up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_be_abandoned: Option<bool>,
    /// `AchievementId`: what its end gives.
    pub achievement: Option<String>,
    /// `ObjectiveReward`: the objective its end starts.
    pub next: Option<String>,
    /// The NPCs whose conversation states offer it (`NPCId`s).
    pub givers: Vec<String>,
    /// `NpcDestinationId`: the NPC it is handed in to.
    pub turn_in: Option<String>,
    /// The leaf tasks of its task tree, in tree order.
    pub tasks: Vec<GuideTask>,
}

/// The faction an objective asks for (0 none, 1 Syndicate, 2 Marauders, 3 Covenant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactionNeed {
    /// This one.
    Of(u8),
    /// Any but this one.
    NotOf(u8),
}

impl FactionNeed {
    /// Whether a player of faction `faction` meets it.
    #[must_use]
    pub const fn met_by(self, faction: u8) -> bool {
        match self {
            Self::Of(needed) => faction == needed,
            Self::NotOf(other) => faction != other,
        }
    }
}

/// One leaf task.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuideTask {
    /// `TaskID`.
    pub id: String,
    /// What the player does.
    pub kind: TaskKind,
    /// `TargetQty`; 1 when the row gives none.
    pub count: u32,
    /// The places the data gives the task, east and north, m: `OverrideLocation`, the map
    /// marker (`MapMarkerWorldPositionX`/`Y`), the quest volumes of its `TP_TargetTag` and
    /// `POITag`, the territories of its `POITag` and `TerritoryID`, the NPC of a talk, and the
    /// spawns of a kill's enemy (at most 20).
    pub places: Vec<[f32; 2]>,
    /// What the step can be done with, for a task that uses objects, wants items or counts a
    /// game event. For an item it holds the task's own quest drops; the item's other sources are
    /// [`QuestGuide::item_sources`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<GuideSource>,
    /// `GameModeID`: the game mode the step is done in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// The containers above the task of which one child is enough (`PartialTaskContainer`), each
    /// by the CRC-32 of its lowercase `TaskID` with the place of the child that holds the task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<(u32, usize)>,
}

/// What a task asks the player to do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskKind {
    /// Kill `count` enemies of `enemy` (`KillEnemyType`).
    Kill {
        /// `KillEnemyType`.
        enemy: String,
        /// Whether only kills at the places of the task count (`EnforceLocationRequirement`); else
        /// every spawn place of the enemy does ([`QuestGuide::places_of`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bound: bool,
    },
    /// Talk with the NPC `npc` (`NPCId`), about the conversation topic `topic` when the talk
    /// has one.
    Talk {
        /// The NPC.
        npc: String,
        /// The `ConversationTopicID`.
        topic: Option<String>,
    },
    /// Go into a place.
    #[default]
    Go,
    /// Go out of a place.
    Leave,
    /// Stay `seconds` in a place (`PatrolTask`).
    Patrol {
        /// `Duration`, rounded up.
        seconds: u32,
    },
    /// Use an object of the place (`InteractTag`).
    Interact {
        /// `InteractTag`.
        tag: Option<String>,
    },
    /// Have `count` of the item `item` (`ItemName`): from kills, gathering or the ground.
    Have {
        /// `ItemName`.
        item: Option<String>,
    },
    /// Have the game event `event` fired `count` times (`TaskGameEvent`).
    Event {
        /// The game event.
        event: String,
    },
    /// Wear the item `item`.
    Equip {
        /// `ItemName`.
        item: String,
    },
    /// Craft one of `recipes`, `count` times.
    Craft {
        /// The `RecipeID`s.
        recipes: Vec<String>,
    },
    /// Salvage `count` of the item `item`.
    Salvage {
        /// `ItemName`.
        item: String,
    },
    /// Use `count` of the item `item`.
    UseItem {
        /// `ItemName`.
        item: String,
    },
    /// Finish the game mode [`GuideTask::mode`].
    Play,
    /// Open the screen `screen`.
    Screen {
        /// `UIScreenTag`.
        screen: String,
    },
    /// Watch the cutscene `name` to its end.
    Cutscene {
        /// `ItemName`.
        name: String,
    },
    /// Start the cinematic `name`.
    CinematicStart {
        /// `ItemName`.
        name: String,
    },
    /// Watch the cinematic `name` to its end.
    CinematicEnd {
        /// `ItemName`.
        name: String,
    },
    /// Reach level `target` of `progression`; without one, of the character.
    Level {
        /// `ItemName`: the progression.
        progression: Option<String>,
        /// `TargetQty`.
        target: u32,
    },
    /// Hold the achievements of the expression `expression`.
    Achievement {
        /// `ItemName`.
        expression: String,
    },
    /// Turn the cyclic object `cyclic` to its state `state`.
    Cyclic {
        /// `ItemName`.
        cyclic: String,
        /// `ItemDropProbability`: the state.
        state: u32,
    },
    /// One part of fishing.
    Fish {
        /// The part.
        step: FishStep,
        /// `ItemName`: the fish.
        item: Option<String>,
    },
    /// Perform the song `song`.
    Song {
        /// `ItemName`.
        song: String,
    },
    /// Perform an emote.
    Emote {
        /// `ItemName`.
        emote: Option<String>,
    },
    /// Join the faction of the recruiter `npc` (`NPCId`).
    Faction {
        /// `ItemName`.
        npc: String,
    },
    /// Run the course `course`, or only to its checkpoint `section`.
    Course {
        /// `ItemName`.
        course: String,
        /// `MinGearScore`: the checkpoint.
        section: Option<u32>,
        /// The nodes of its path in order, east and north: the start, the checkpoints, the finish.
        nodes: Vec<[f32; 2]>,
        /// Whether it is a race on a mount.
        mounted: bool,
    },
    /// Take a faction control point.
    ControlPoint,
    /// Reach a house score.
    HouseScore,
    /// Finish the objective `objective`.
    Objective {
        /// `ObjectiveID`.
        objective: String,
    },
    /// A task the player does nothing for: the server ends it, or it is a limit of its
    /// neighbours (a timer, an achievement or item the quest gives or takes, a death that resets
    /// a step). `name` is its `Type`.
    Server {
        /// `Type`.
        name: String,
    },
    /// Any other `Type`, or a row without the cell its type needs.
    Other {
        /// `Type`.
        name: String,
    },
}

/// A part of fishing that a task counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FishStep {
    /// Take the pole in hand.
    Equip,
    /// Cast.
    Cast,
    /// Hook a fish.
    Hook,
    /// Reel it in.
    Reel,
    /// Catch a fish.
    #[default]
    Catch,
    /// Catch a fish at a hotspot.
    Hotspot,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_area_holds_the_points_of_its_turned_shape() {
        let area = |shape| GuideArea {
            id: 1,
            child: 3,
            component: 2,
            place: [10.0, 20.0, 5.0],
            yaw: std::f32::consts::FRAC_PI_2,
            shape,
            asleep: false,
            switches: Vec::new(),
            once: true,
        };
        let sphere = area(AreaShape::Sphere { radius: 2.0 });
        assert!(sphere.contains([11.0, 21.0, 6.0]));
        assert!(!sphere.contains([11.5, 21.5, 6.0]));
        // Turned a quarter, its long side goes north.
        let long = area(AreaShape::Box {
            half_extents: [4.0, 1.0, 1.0],
        });
        assert!(long.contains([10.5, 23.5, 5.0]));
        assert!(!long.contains([13.5, 20.5, 5.0]));
        let cylinder = area(AreaShape::Cylinder {
            radius: 2.0,
            half_height: 1.0,
        });
        assert!(cylinder.contains([12.0, 20.0, 6.0]));
        assert!(!cylinder.contains([10.0, 20.0, 6.5]));
        let capsule = area(AreaShape::Capsule {
            radius: 2.0,
            half_axis: 1.0,
        });
        assert!(capsule.contains([10.0, 20.0, 8.0]));
        assert!(!capsule.contains([12.0, 20.0, 7.0]));
    }

    #[test]
    fn a_guide_reads_back_and_finds_its_parts_in_any_case() {
        let guide = QuestGuide {
            areas: Vec::new(),
            level: "newworld_vitaeeterna".to_owned(),
            objectives: vec![GuideObjective {
                id: "01_Intro".to_owned(),
                kind: "MainStoryQuest".to_owned(),
                required_level: Some(1),
                can_be_abandoned: Some(false),
                achievement: Some("Intro_Done".to_owned()),
                givers: vec!["01_Grace".to_owned()],
                turn_in: Some("01_Grace".to_owned()),
                tasks: vec![
                    GuideTask {
                        id: "01_Intro_Kill".to_owned(),
                        kind: TaskKind::Kill {
                            enemy: "Undead_Grunt".to_owned(),
                            bound: false,
                        },
                        count: 3,
                        places: vec![[10.0, 20.0]],
                        sources: vec![GuideSource::Gather {
                            gatherable: "Quest_Bell".to_owned(),
                            tag: None,
                        }],
                        mode: None,
                        choices: Vec::new(),
                    },
                    GuideTask {
                        id: "01_Intro_Talk".to_owned(),
                        kind: TaskKind::Talk {
                            npc: "01_Grace".to_owned(),
                            topic: None,
                        },
                        count: 1,
                        places: Vec::new(),
                        sources: Vec::new(),
                        mode: None,
                        choices: Vec::new(),
                    },
                ],
                ..GuideObjective::default()
            }],
            npcs: vec![GuideNpc {
                id: "01_Grace".to_owned(),
                name: "@01_Grace".to_owned(),
                place: [1.0, 2.0, 3.0],
                actor: Some(0xcd48_5509_1949_635f),
            }],
            gatherables: vec![GuideGatherable {
                id: "Quest_Bell".to_owned(),
                objects: vec![GuideObject::default()],
                ..GuideGatherable::default()
            }],
            items: vec![GuideItem {
                id: "WoodT1".to_owned(),
                sources: vec![GuideSource::Chest],
                ..GuideItem::default()
            }],
            ..QuestGuide::default()
        };
        let text = serde_json::to_string(&guide).expect("a guide writes");
        let back: QuestGuide = serde_json::from_str(&text).expect("a guide reads");
        assert_eq!(back, guide);
        assert!(text.contains(r#""kind":"kill""#), "{text}");
        assert_eq!(
            back.objective("01_intro")
                .map(|objective| objective.tasks.len()),
            Some(2)
        );
        assert_eq!(
            back.npc("01_GRACE").map(|npc| npc.name.as_str()),
            Some("@01_Grace")
        );
        assert!(back.objective("02_next").is_none());
        assert_eq!(
            back.gatherable("quest_bell")
                .map(|gatherable| gatherable.objects.len()),
            Some(1)
        );
        assert_eq!(back.item_sources("woodt1"), [GuideSource::Chest]);
        assert!(back.item_sources("WoodT2").is_empty());
    }

    #[test]
    fn a_rank_opens_its_camp_and_those_below() {
        let camp = |rank: u32| GuideCamp {
            rank,
            id: format!("CampT{rank}"),
            ..GuideCamp::default()
        };
        let guide = QuestGuide {
            camps: vec![camp(1), camp(2)],
            ..QuestGuide::default()
        };
        let id = |rank| guide.camp(rank).map(|camp| camp.id.as_str());
        assert_eq!(id(0), None);
        assert_eq!(id(1), Some("CampT1"));
        assert_eq!(id(5), Some("CampT2"));
    }

    #[test]
    fn a_guide_without_the_newer_parts_still_reads() {
        let guide: QuestGuide =
            serde_json::from_str(r#"{"level":"a","objectives":[],"npcs":[]}"#).expect("reads");
        assert!(guide.gatherables.is_empty());
        assert!(guide.modes.is_empty());
    }
}
