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
//!
//! The guide holds data only: which task counts, and when, stays the server's.

use serde::{Deserialize, Serialize};

/// The quests of one level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestGuide {
    /// The level id (`newworld_vitaeeterna`).
    pub level: String,
    /// The objectives, by `ObjectiveID` order of the tables.
    pub objectives: Vec<GuideObjective>,
    /// The NPCs that the objectives name, by `NPCId`.
    pub npcs: Vec<GuideNpc>,
}

impl QuestGuide {
    /// The objective of id `id` (any case).
    pub fn objective(&self, id: &str) -> Option<&GuideObjective> {
        self.objectives
            .iter()
            .find(|objective| objective.id.eq_ignore_ascii_case(id))
    }

    /// The NPC of id `id` (any case).
    pub fn npc(&self, id: &str) -> Option<&GuideNpc> {
        self.npcs.iter().find(|npc| npc.id.eq_ignore_ascii_case(id))
    }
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideObjective {
    /// `ObjectiveID`.
    pub id: String,
    /// `Type` (`MainStoryQuest`, `Mission`, `Journey`, ...).
    pub kind: String,
    /// `RequiredLevel`.
    pub required_level: Option<u32>,
    /// `RequiredAchievementId`.
    pub required_achievement: Option<String>,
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

/// One leaf task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
}

/// What a task asks the player to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskKind {
    /// Kill `count` enemies of `enemy` (`KillEnemyType`).
    Kill {
        /// `KillEnemyType`.
        enemy: String,
    },
    /// Talk with the NPC `npc` (`NPCId`), about the conversation topic `topic` when the talk
    /// has one.
    Talk {
        /// The NPC.
        npc: String,
        /// The `ConversationTopicID`.
        topic: Option<String>,
    },
    /// Go into (or out of) a place.
    Go,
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
    /// Any other `Type`: the bot cannot do it yet.
    Other {
        /// `Type`.
        name: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guide_reads_back_and_finds_its_parts_in_any_case() {
        let guide = QuestGuide {
            level: "newworld_vitaeeterna".to_owned(),
            objectives: vec![GuideObjective {
                id: "01_Intro".to_owned(),
                kind: "MainStoryQuest".to_owned(),
                required_level: Some(1),
                required_achievement: None,
                achievement: Some("Intro_Done".to_owned()),
                next: None,
                givers: vec!["01_Grace".to_owned()],
                turn_in: Some("01_Grace".to_owned()),
                tasks: vec![
                    GuideTask {
                        id: "01_Intro_Kill".to_owned(),
                        kind: TaskKind::Kill {
                            enemy: "Undead_Grunt".to_owned(),
                        },
                        count: 3,
                        places: vec![[10.0, 20.0]],
                    },
                    GuideTask {
                        id: "01_Intro_Talk".to_owned(),
                        kind: TaskKind::Talk {
                            npc: "01_Grace".to_owned(),
                            topic: None,
                        },
                        count: 1,
                        places: Vec::new(),
                    },
                ],
            }],
            npcs: vec![GuideNpc {
                id: "01_Grace".to_owned(),
                name: "@01_Grace".to_owned(),
                place: [1.0, 2.0, 3.0],
                actor: Some(0xcd48_5509_1949_635f),
            }],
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
    }
}
