// SPDX-License-Identifier: AGPL-3.0-or-later
//! The entities of the tutorial level that the server sends, and what makes each one change
//! (`levels/ftue_v2/entities.json`, made by `content-tool ftue-entities` from the game paks).
//!
//! The level's capitals and the slices they spawn are level entities: the client has them, and
//! their card names only their id ([`EntityCard::Level`]). The slices of an encounter, and those
//! they spawn, are new entities whose card names a slice asset ([`EntityCard::Asset`]).
//!
//! An entity of a capital stands in the level from its start; every other one comes when an act
//! spawns it. What an entity does by itself is in its cues; an encounter also has stages, which
//! run one after the other.

use std::path::{Path, PathBuf};

use nw_content::layout::{ContentLayout, FTUE_ENTITIES, write_atomic};
use nw_content::mob_prefabs::ASSET_ID_LEN;
use nw_messages::{BundleMember, MemberState, MessageError};
use serde::{Deserialize, Serialize};

use crate::dungeon_scripts::Detector;

/// Something that happens to an entity, and when: milliseconds after its cause.
pub type TimedAct = (u64, Act);

/// How the card of an entity names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityCard {
    /// The GDE id of a level entity.
    Level(u64),
    /// The slice asset of a new entity.
    Asset {
        /// Its id.
        #[serde(with = "hex::serde")]
        id: [u8; ASSET_ID_LEN],
        /// Its sub id.
        sub_id: u32,
    },
}

/// The state of one component.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentState {
    /// The component number.
    pub component: u64,
    /// The class of the state.
    pub class: u64,
    /// Its body.
    #[serde(with = "hex::serde")]
    pub body: Vec<u8>,
    /// Where the body holds the player's `GdeRef` and, after it, its facet entity id; `None` for
    /// a body without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_at: Option<usize>,
}

impl ComponentState {
    /// The state of `member`.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the state cannot be written.
    pub fn of(member: &BundleMember) -> Result<Self, MessageError> {
        let class = member.state.type_index();
        let head = BundleMember {
            component: member.component,
            state: MemberState::Recorded {
                class,
                body: Vec::new(),
            },
        };
        let head_len = head.encode()?.len();
        Ok(Self {
            component: member.component,
            class,
            body: member.encode()?.split_off(head_len),
            player_at: None,
        })
    }
}

/// What an act does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    /// The entity sends this state.
    State(ComponentState),
    /// This entity comes, by its place in [`TutorialLevel::entities`].
    Spawn(usize),
    /// This creature comes, by its place in [`TutorialLevel::creatures`].
    Creature(usize),
    /// The entity goes.
    Remove,
    /// The player goes to a place.
    MovePlayer {
        /// The place, world metres.
        to: [f32; 3],
        /// The way the player faces there, radians about +z.
        yaw_rad: f32,
    },
}

/// What makes the acts of a cue happen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// The entity comes.
    Spawned,
    /// The player comes into a volume of the entity.
    Entered {
        /// The volume.
        area: Detector,
        /// The component that tells when the player came and went; `None` for a volume that only
        /// starts its acts.
        component: Option<u64>,
    },
    /// The player's client says that the player came into a trigger area of the entity.
    Passed,
    /// The player emptied the entity's container.
    Emptied,
}

/// Acts and their cause.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    /// The cause.
    pub cause: Cause,
    /// The acts, in the order they happen.
    pub acts: Vec<TimedAct>,
}

/// What ends a stage of an encounter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageEnd {
    /// This many milliseconds.
    After(u64),
    /// This many of its spawns die or go.
    Destroyed(u32),
    /// Its boss gets to this phase.
    BossPhase(u32),
    /// The quick-time lesson with this name CRC ends.
    Lesson(u32),
    /// The cutscene with this name CRC ends, or this many milliseconds.
    Cutscene(u32, u64),
}

/// A stage of an encounter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    /// The component of its state.
    pub component: u64,
    /// What happens after it starts.
    pub starts: Vec<TimedAct>,
    /// What ends it.
    pub end: StageEnd,
    /// What happens after it ends.
    pub ends: Vec<TimedAct>,
}

/// The stages of an encounter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Encounter {
    /// The component of its status.
    pub component: u64,
    /// Its stages, in order.
    pub stages: Vec<Stage>,
}

/// An entity of the level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TutorialEntity {
    /// The pak path of its slice.
    pub slice: String,
    /// Its card.
    pub card: EntityCard,
    /// Its place, world metres.
    pub position: [f32; 3],
    /// It stands in the level from its start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stands: bool,
    /// The server sends it; else it only does its cues.
    pub sent: bool,
    /// The `m_aoiRadius` of its slice, metres; `None` for a slice without one: the player sees it
    /// from any distance, as long as the player sees what spawned it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aoi_radius_m: Option<f32>,
    /// Its states as it comes.
    pub states: Vec<ComponentState>,
    /// What it does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cues: Vec<Cue>,
    /// Its stages; `None` for an entity that is no encounter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encounter: Option<Encounter>,
}

/// A creature that the level spawns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TutorialCreature {
    /// Its vitals row.
    pub vitals: String,
    /// Its vitals category row; empty for none.
    pub category: String,
    /// Its level.
    pub level: u32,
    /// Its slice asset.
    #[serde(with = "hex::serde")]
    pub asset: [u8; ASSET_ID_LEN],
    /// Its place, world metres.
    pub position: [f32; 3],
}

/// The tutorial level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TutorialLevel {
    /// Its entities.
    pub entities: Vec<TutorialEntity>,
    /// The creatures they spawn.
    pub creatures: Vec<TutorialCreature>,
}

/// Why the table cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum TutorialLevelError {
    /// The file cannot be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The text is not the table.
    #[error("the tutorial's entities: {0}")]
    Json(#[from] serde_json::Error),
    /// An act names an entity or creature that the table does not have, or a state has no room
    /// for the player's ids.
    #[error("the tutorial's entities: {slice}: {what} is not in the table")]
    Reference {
        /// The slice of the entity.
        slice: String,
        /// What it names.
        what: String,
    },
}

impl TutorialEntity {
    /// Every act of its cues and stages.
    pub fn acts(&self) -> impl Iterator<Item = &TimedAct> {
        let stages = self
            .encounter
            .iter()
            .flat_map(|encounter| &encounter.stages);
        let of_stages = stages.flat_map(|stage| stage.starts.iter().chain(&stage.ends));
        self.cues.iter().flat_map(|cue| &cue.acts).chain(of_stages)
    }
}

impl TutorialLevel {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`TutorialLevelError`] when the file is missing or bad.
    pub fn load(layout: &ContentLayout) -> Result<Self, TutorialLevelError> {
        let path = layout.file(FTUE_ENTITIES);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| TutorialLevelError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The table `text`.
    ///
    /// # Errors
    ///
    /// Returns [`TutorialLevelError`] when it is not the table, or names something it does not
    /// have.
    pub fn parse(text: &str) -> Result<Self, TutorialLevelError> {
        let level: Self = serde_json::from_str(text)?;
        for entity in &level.entities {
            if let Some(what) = level.unknown_reference(entity) {
                return Err(TutorialLevelError::Reference {
                    slice: entity.slice.clone(),
                    what,
                });
            }
        }
        Ok(level)
    }

    /// The first thing `entity` names that is not in the table.
    fn unknown_reference(&self, entity: &TutorialEntity) -> Option<String> {
        let of_acts = entity.acts().find_map(|(_, act)| match act {
            Act::Spawn(index) if *index >= self.entities.len() => Some(format!("entity {index}")),
            Act::Creature(index) if *index >= self.creatures.len() => {
                Some(format!("creature {index}"))
            }
            _ => None,
        });
        let no_room = |state: &&ComponentState| {
            state
                .player_at
                .is_some_and(|at| at + PLAYER_IDS_LEN > state.body.len())
        };
        of_acts.or_else(|| {
            let state = entity.states.iter().find(no_room)?;
            Some(format!("the player in component {}", state.component))
        })
    }

    /// Writes the table to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`TutorialLevelError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), TutorialLevelError> {
        let text = serde_json::to_string_pretty(self)?;
        write_atomic(path, text.as_bytes()).map_err(|source| TutorialLevelError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// Bytes of the player's `GdeRef` and facet entity id in a state.
pub const PLAYER_IDS_LEN: usize = nw_messages::wire::RAW_ID_LEN + size_of::<u64>();

#[cfg(test)]
mod tests {
    use super::*;

    const BUILD: &str = "25810808";

    fn entity(acts: Vec<TimedAct>) -> TutorialEntity {
        TutorialEntity {
            slice: "slices/door.dynamicslice".to_owned(),
            card: EntityCard::Level(7),
            position: [1.0, 2.0, 3.0],
            stands: true,
            sent: true,
            aoi_radius_m: Some(50.0),
            states: vec![ComponentState {
                component: 2,
                class: 3194,
                body: vec![0; PLAYER_IDS_LEN + 2],
                player_at: Some(2),
            }],
            cues: vec![Cue {
                cause: Cause::Passed,
                acts,
            }],
            encounter: None,
        }
    }

    fn written(level: &TutorialLevel) -> Result<TutorialLevel, TutorialLevelError> {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), BUILD);
        level.write(&layout.file(FTUE_ENTITIES)).expect("write");
        TutorialLevel::load(&layout)
    }

    #[test]
    fn a_state_keeps_the_body_of_its_member() {
        const COMPONENT: u64 = 300;
        const CLASS: u64 = 3194;
        let member = BundleMember {
            component: COMPONENT,
            state: MemberState::Recorded {
                class: CLASS,
                body: vec![1, 2, 3],
            },
        };
        let state = ComponentState::of(&member).expect("state");
        assert_eq!((state.component, state.class), (COMPONENT, CLASS));
        assert_eq!(state.body, [1, 2, 3]);
    }

    #[test]
    fn the_table_reads_back() {
        let level = TutorialLevel {
            entities: vec![entity(vec![(6_000, Act::Remove), (0, Act::Spawn(0))])],
            creatures: Vec::new(),
        };
        assert_eq!(written(&level).expect("load"), level);
    }

    #[test]
    fn a_spawn_of_an_entity_that_is_not_there_is_refused() {
        for act in [Act::Spawn(1), Act::Creature(0)] {
            let level = TutorialLevel {
                entities: vec![entity(vec![(0, act)])],
                creatures: Vec::new(),
            };
            assert!(matches!(
                written(&level),
                Err(TutorialLevelError::Reference { .. })
            ));
        }
    }
}
