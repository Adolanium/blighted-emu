// SPDX-License-Identifier: AGPL-3.0-or-later
//! The structures of the Outpost Rush outposts (game mode helper B10, findings
//! `2026-11-13-outpost-rush-structures.md`): for each map the structure spawners of its layout
//! slice, for each structure slice the first members of it, and the blueprint values of the
//! `OR_*` rows.
//!
//! Observed (client slices, `oprdoors` over `outpostrush_layout_004_trench`,
//! `gamemode_outpostrush_005_vertical` and `outpostrush_layout_00`): each outpost has the spawners
//! `Armory<X>`, `CommandPost<X>`, `DefensiveStructure<X>1-4` (the turret slices themselves),
//! `Gate<X>1-2` (Trench `1-3`), `ProtectionWard<X>` (outposts A and C only), `StorageShed<X>` and
//! `AIObjectiveManager<X>`; none spawns on its own (`m_spawnOnInitialize` off): the game mode
//! spawns them. Each tier of a structure is its own slice (`or_commandpost_t1`, `_t2`, `_t3`).
//!
//! `content-tool outpost-structures` makes the table file: per slice the first states of its
//! components as a foundation (buildable state 4, or the slice as it stands when it has no
//! buildable state) and built (state 5), without the card, the place and the ownership.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Tables;
use crate::layout::{ContentLayout, OUTPOST_STRUCTURES};

/// The bytes of an asset id.
pub const ASSET_LEN: usize = 16;
/// The outposts of a map: A, B and C.
pub const OUTPOSTS: usize = 3;
/// The letters of the outposts in the spawners' names.
const OUTPOST_LETTERS: [char; OUTPOSTS] = ['A', 'B', 'C'];
/// The prefix of the Outpost Rush blueprint rows.
const BLUEPRINT_PREFIX: &str = "OR_";
/// The number of status slots before the first defensive structure and before the first gate
/// (Observed: the client's `OutpostRush_OutpostStructure` order Armory, CommandPost,
/// DefensiveStructure1-4, Gate1-4, ProtectionWard, StorageShed, AIObjectiveManager).
const DEFENSIVE_BASE: u32 = 1;
const GATE_BASE: u32 = 5;
const ARMORY_SLOT: u32 = 0;
const COMMAND_POST_SLOT: u32 = 1;
const WARD_SLOT: u32 = 10;
const STORAGE_SLOT: u32 = 11;
const AI_MANAGER_SLOT: u32 = 12;
/// The most defensive structures and gates of an outpost (four status slots each).
const MOST_NUMBERED: u8 = 4;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum OutpostStructuresError {
    /// The file cannot be read.
    #[error("outpost structures table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("outpost structures table: {0}")]
    Json(#[from] serde_json::Error),
}

/// The part a structure plays in its outpost (the spawner's name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructureRole {
    /// `Armory<X>`: the armory shop.
    Armory,
    /// `CommandPost<X>`.
    CommandPost,
    /// `DefensiveStructure<X><n>`: a turret.
    DefensiveStructure,
    /// `Gate<X><n>`.
    Gate,
    /// `ProtectionWard<X>`.
    ProtectionWard,
    /// `StorageShed<X>`.
    StorageShed,
    /// `AIObjectiveManager<X>`.
    AiObjectiveManager,
}

impl StructureRole {
    /// The roles by what their spawners' names start with, before the outpost's letter.
    const PREFIXES: [(&'static str, Self); 7] = [
        ("Armory", Self::Armory),
        ("CommandPost", Self::CommandPost),
        ("DefensiveStructure", Self::DefensiveStructure),
        ("Gate", Self::Gate),
        ("ProtectionWard", Self::ProtectionWard),
        ("StorageShed", Self::StorageShed),
        ("AIObjectiveManager", Self::AiObjectiveManager),
    ];

    /// The part, the outpost and the number of the spawner named `name` (`GateA1`: a gate of
    /// outpost 0, number 1; one with no number is number 1); `None` for another spawner.
    pub fn of_spawner(name: &str) -> Option<(Self, u8, u8)> {
        let (rest, role) = Self::PREFIXES
            .iter()
            .find_map(|(prefix, role)| Some((name.strip_prefix(prefix)?, *role)))?;
        let letter = rest.chars().next()?;
        let outpost = OUTPOST_LETTERS.iter().position(|one| *one == letter)?;
        let number = match &rest[letter.len_utf8()..] {
            "" => 1,
            digits => digits.parse().ok()?,
        };
        Some((role, u8::try_from(outpost).ok()?, number))
    }

    /// The status slot of the structure `number` (1 to 4 for defensive structures and gates) of
    /// this role in an outpost's structure status (three bits a slot; module doc); `None` for a
    /// number past four.
    pub const fn status_slot(self, number: u8) -> Option<u32> {
        match self {
            Self::Armory => Some(ARMORY_SLOT),
            Self::CommandPost => Some(COMMAND_POST_SLOT),
            Self::DefensiveStructure if number >= 1 && number <= MOST_NUMBERED => {
                Some(DEFENSIVE_BASE + number as u32)
            }
            Self::Gate if number >= 1 && number <= MOST_NUMBERED => Some(GATE_BASE + number as u32),
            Self::DefensiveStructure | Self::Gate => None,
            Self::ProtectionWard => Some(WARD_SLOT),
            Self::StorageShed => Some(STORAGE_SLOT),
            Self::AiObjectiveManager => Some(AI_MANAGER_SLOT),
        }
    }
}

/// The members of a structure slice in one state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Template {
    /// The component of its card.
    pub card_component: u64,
    /// The component of its place.
    pub place_component: u64,
    /// The component of its ownership, when it has one.
    pub ownership_component: Option<u64>,
    /// Every other member, each as one bundle member's bytes.
    #[serde(with = "crate::hex_list")]
    pub members: Vec<Vec<u8>>,
}

/// One structure slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureSlice {
    /// Its asset id.
    #[serde(with = "hex::serde")]
    pub asset: [u8; ASSET_LEN],
    /// Its pak path.
    pub slice: String,
    /// Its blueprint row (`OR_Outpost_Gate_T1`, ...); `None` for a slice that is not built.
    pub blueprint: Option<String>,
    /// Its tier (1 for a slice of one tier).
    pub tier: u8,
    /// The members of its foundation, or of the slice itself when nobody builds it.
    pub foundation: Template,
    /// The members of its built state; `None` for a slice that nobody builds.
    pub built: Option<Template>,
}

/// One structure spawner of a layout slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureSpawner {
    /// The spawner's name (`GateA1`, ...).
    pub name: String,
    /// The outpost: 0 for A, 1 for B, 2 for C.
    pub outpost: u8,
    /// Its part in the outpost.
    pub role: StructureRole,
    /// Its number among the defensive structures or gates of its outpost (1 for the others).
    pub number: u8,
    /// The slice it spawns (the first tier).
    #[serde(with = "hex::serde")]
    pub asset: [u8; ASSET_LEN],
    /// Its place in the layout slice, metres.
    pub place: [f32; 3],
    /// Its yaw, radians (`atan2(basis[1][0], basis[0][0])` of its world basis).
    pub yaw: f32,
}

/// The structures of one map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureMap {
    /// The map's level folder.
    pub folder: String,
    /// The structure spawners of its layout slice.
    pub spawners: Vec<StructureSpawner>,
}

/// The table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OutpostStructures {
    /// The structure slices.
    pub kinds: Vec<StructureSlice>,
    /// The maps.
    pub maps: Vec<StructureMap>,
}

impl OutpostStructures {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`OutpostStructuresError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout) -> Result<Self, OutpostStructuresError> {
        let path = layout.file(OUTPOST_STRUCTURES);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| OutpostStructuresError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`OutpostStructuresError`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, OutpostStructuresError> {
        Ok(serde_json::from_str(text)?)
    }

    /// The slice of asset `asset`.
    pub fn slice(&self, asset: &[u8; ASSET_LEN]) -> Option<&StructureSlice> {
        self.kinds.iter().find(|slice| &slice.asset == asset)
    }

    /// The structures of the map in level folder `folder`.
    pub fn map(&self, folder: &str) -> Option<&StructureMap> {
        self.maps
            .iter()
            .find(|map| map.folder.eq_ignore_ascii_case(folder))
    }

    /// The slice of the next tier of the structure slice `asset`: the slice whose blueprint is
    /// the same row family (`OR_Outpost_Gate_T1` -> `OR_Outpost_Gate_T2`) one tier up; `None` at
    /// the last tier or for a slice of one tier.
    pub fn next_tier(&self, asset: &[u8; ASSET_LEN]) -> Option<&StructureSlice> {
        let slice = self.slice(asset)?;
        let family = tier_family(slice.blueprint.as_deref()?, slice.tier)?;
        let wanted = format!("{family}{}", slice.tier + 1);
        self.kinds.iter().find(|next| {
            next.blueprint
                .as_deref()
                .is_some_and(|blueprint| blueprint.eq_ignore_ascii_case(&wanted))
        })
    }

    /// The number of structure slices.
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    /// Whether the table has no slice.
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }
}

/// The row family of `blueprint` of `tier`: the id without its tier digit (`OR_CommandPost_T`);
/// `None` for a row whose id does not end with its tier.
fn tier_family(blueprint: &str, tier: u8) -> Option<&str> {
    blueprint.strip_suffix(&tier.to_string())
}

/// The build values of one `OR_*` blueprint row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutpostBlueprint {
    /// `HP`: the health of the built structure.
    pub health: f32,
    /// `BuildingTime`: the seconds a build from nothing to whole takes.
    pub build_time_s: f32,
}

/// The `OR_*` rows of `BlueprintItemDefinitions` (their costs are in
/// [`crate::crafting::StructureCosts`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutpostBlueprints {
    by_id: HashMap<String, OutpostBlueprint>,
}

impl OutpostBlueprints {
    /// The `OR_*` rows of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::build(
            tables
                .blueprint_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| row.blueprint_id.starts_with(BLUEPRINT_PREFIX))
                .map(|row| {
                    (
                        row.blueprint_id.clone(),
                        OutpostBlueprint {
                            health: row.hp.unwrap_or_default() as f32,
                            build_time_s: row.building_time.unwrap_or_default() as f32,
                        },
                    )
                }),
        )
    }

    /// The rows `rows`: (blueprint id, values).
    pub fn build(rows: impl IntoIterator<Item = (String, OutpostBlueprint)>) -> Self {
        Self {
            by_id: rows
                .into_iter()
                .map(|(id, row)| (id.to_lowercase(), row))
                .collect(),
        }
    }

    /// The row `id` (any case).
    pub fn of(&self, id: &str) -> Option<OutpostBlueprint> {
        self.by_id.get(&id.to_lowercase()).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: [u8; ASSET_LEN] = [0xa1; ASSET_LEN];
    const SECOND: [u8; ASSET_LEN] = [0xa2; ASSET_LEN];

    fn table() -> OutpostStructures {
        let template = Template {
            card_component: 0,
            place_component: 6,
            ownership_component: Some(3),
            members: vec![vec![0x0a, 0x0b]],
        };
        let tier = |tier: u8, asset| StructureSlice {
            asset,
            slice: format!("slices/outpostrush/structures/or_commandpost_t{tier}.dynamicslice"),
            blueprint: Some(format!("OR_CommandPost_T{tier}")),
            tier,
            foundation: template.clone(),
            built: Some(template.clone()),
        };
        OutpostStructures {
            kinds: vec![tier(1, FIRST), tier(2, SECOND)],
            maps: vec![StructureMap {
                folder: "nw_opr_005_vertical".to_owned(),
                spawners: vec![StructureSpawner {
                    name: "CommandPostA".to_owned(),
                    outpost: 0,
                    role: StructureRole::CommandPost,
                    number: 1,
                    asset: FIRST,
                    place: [1.0, 2.0, 3.0],
                    yaw: 0.5,
                }],
            }],
        }
    }

    #[test]
    fn the_table_reads_back_and_a_tier_leads_to_the_next() {
        let table = table();
        let text = serde_json::to_string(&table).expect("text");
        assert!(text.contains(r#""members":["0a0b"]"#));
        assert_eq!(OutpostStructures::parse(&text).expect("table"), table);
        assert!(OutpostStructures::parse(&text.replace("a1a1a1", "a1a1")).is_err());
        let next = table.next_tier(&FIRST).expect("tier 2");
        assert_eq!(next.blueprint.as_deref(), Some("OR_CommandPost_T2"));
        assert!(table.next_tier(&SECOND).is_none());
        assert!(table.map("NW_OPR_005_Vertical").is_some());
    }

    #[test]
    fn a_spawners_name_gives_its_part_its_outpost_and_its_number() {
        let of = StructureRole::of_spawner;
        assert_eq!(of("GateB2"), Some((StructureRole::Gate, 1, 2)));
        assert_eq!(of("ArmoryC"), Some((StructureRole::Armory, 2, 1)));
        assert_eq!(
            of("AIObjectiveManagerA"),
            Some((StructureRole::AiObjectiveManager, 0, 1))
        );
        assert_eq!(of("GateD1"), None);
        assert_eq!(of("AzothPortalA"), None);
    }

    #[test]
    fn the_status_slots_follow_the_client_structure_order() {
        assert_eq!(StructureRole::Armory.status_slot(1), Some(0));
        assert_eq!(StructureRole::CommandPost.status_slot(1), Some(1));
        assert_eq!(StructureRole::DefensiveStructure.status_slot(1), Some(2));
        assert_eq!(StructureRole::DefensiveStructure.status_slot(4), Some(5));
        assert_eq!(StructureRole::Gate.status_slot(1), Some(6));
        assert_eq!(StructureRole::Gate.status_slot(4), Some(9));
        assert_eq!(StructureRole::Gate.status_slot(5), None);
        assert_eq!(StructureRole::ProtectionWard.status_slot(1), Some(10));
        assert_eq!(StructureRole::StorageShed.status_slot(1), Some(11));
        assert_eq!(StructureRole::AiObjectiveManager.status_slot(1), Some(12));
    }

    #[test]
    fn the_retail_or_rows_give_health_and_build_time() {
        let rows = OutpostBlueprints::build([(
            "OR_Outpost_Gate_T1".to_owned(),
            OutpostBlueprint {
                health: 45_000.0,
                build_time_s: 4.0,
            },
        )]);
        assert_eq!(
            rows.of("or_outpost_gate_t1").map(|row| row.build_time_s),
            Some(4.0)
        );
        assert!(rows.of("OR_Armory_T1").is_none());
    }

    /// The installed table (local data): every map has its structures and the slices of its
    /// spawners, and the gates lead to tier 3 (Observed slices `or_outpost_gate_t1..t3`).
    #[test]
    #[ignore = "needs local-data/content"]
    fn the_installed_table_holds_the_three_maps() {
        let table = OutpostStructures::load(&crate::layout::repo_layout()).expect("table");
        for folder in [
            "nw_opr_004_trench",
            "nw_opr_005_vertical",
            "newworld_vitaeeterna",
        ] {
            let map = table.map(folder).expect("map");
            assert!(map.spawners.len() >= 30, "{folder}");
            assert!(
                map.spawners
                    .iter()
                    .all(|spawner| table.slice(&spawner.asset).is_some())
            );
        }
        let gate = table
            .kinds
            .iter()
            .find(|slice| slice.blueprint.as_deref() == Some("OR_Outpost_Gate_T1"))
            .expect("gate");
        let second = table.next_tier(&gate.asset).expect("t2");
        assert!(table.next_tier(&second.asset).is_some());
    }
}
