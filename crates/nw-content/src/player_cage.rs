// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's CAGE grid (`combat/player-cage.json`, written by `content-tool player-cage`,
//! read here): every action list of the player grid (`player.grid`) with its alias map, the
//! grid's aliases and its transition rules, as the game's own files hold them.
//!
//! The server's player script runner reads it: the client runs these lists for every animation
//! layer of its own player (design note `2026-12-01-server-led-movement-rules.md`, sections 19
//! and 35). The weapon ability lists also stay in `combat/player-abilities.json`, which the live
//! ability runner reads.
//!
//! It also holds the Mannequin tags that two `SetMannequinTagFromSource` sources give the tag
//! state (`TagSourceOptions`, `FUN_142b91030`: `PaperdollSlot` 0, `InteractingGatherable` 1,
//! `InteractingCraftingStation` 2, `CurrentlyUsedQuickslot` 3, `Interaction` 4, `NoSource` 5):
//! the tag of each gathering action ([`PlayerCage::gather_tag`]) and of each crafting station
//! ([`PlayerCage::station_tag`]).
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nw_formats::mannequin::{Condition, GridAction, GridRule, ReactionRow, TagGroup};
use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, PLAYER_CAGE, write_atomic};
use crate::player_abilities::AbilityList;
use crate::player_attacks::{AttackMotion, sampled_at};

/// The tag sources of the gatherable and of the crafting station the player uses
/// (`SetMannequinTagFromSource TagSource`, `TagSourceOptions`, `FUN_142b91030`): the tag of the
/// gather's gathering action ([`PlayerCage::gather_tag`]) and of the station
/// ([`PlayerCage::station_tag`]); the gatherable's source also gives its `GatheringFragment`.
/// Inferred: the client reads the gatherable's `GatheringAction` and the station's
/// `m_craftingStationEntry` (the data rows' keys; the client function that answers the source
/// is Unknown).
pub const GATHERABLE_SOURCE: &str = "InteractingGatherable";
/// See [`GATHERABLE_SOURCE`].
pub const STATION_SOURCE: &str = "InteractingCraftingStation";
/// The tag source of the interaction the player asks for (`playeractions_interact`:
/// `InteractionAnimation`, `CommittedInteraction`, `DelayedInteraction`). For an interaction
/// animation (`PlayInteractionAnimation`) it gives the start fragment of the object's
/// `InteractionAnimationID` row of `javelindata_interactionanimations`
/// (`PlayerMannequinFragmentStartInteraction`). Observed (retail
/// `sitting_and_lying_down`, own ALC state): a chair started `Interact_Chair` (sequence 3794),
/// a bed `Interact_Bed` (3802); the action's own fragment is `Interact_Bed` for every object.
pub const INTERACTION_SOURCE: &str = "Interaction";

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum PlayerCageError {
    /// The file cannot be read or written.
    #[error("player cage table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table's JSON.
    #[error("player cage table: {0}")]
    Json(#[from] serde_json::Error),
}

/// One action list of the grid.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CageList {
    /// Its pak path.
    pub path: String,
    /// Its `<AliasMap>` entries, in file order.
    pub aliased: Vec<GridAction>,
    /// The list: its actions and the fragments they play, with `weapon_classes` empty for a
    /// list the character runs with any weapon ([`crate::player_abilities::AbilityList`]).
    pub list: AbilityList,
    /// The engine fields of each action of `list`, in the same order.
    #[serde(default)]
    pub engine: Vec<CageAction>,
}

/// The engine fields of one action ([`nw_formats::mannequin::Action`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CageAction {
    /// `Priority`: the client's queue starts the higher first; 0 when the action names none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub priority: i32,
}

const fn is_zero(value: &i32) -> bool {
    *value == 0
}

/// The player grid.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerCage {
    /// The grid's aliases, in file order.
    pub aliases: Vec<String>,
    /// The grid's transition rules, in file order (a later rule overrules an earlier one for the
    /// alias pairs it names).
    pub rules: Vec<GridRule>,
    /// The action lists, in grid order.
    pub lists: Vec<CageList>,
    /// The groups of the player's tag definition: at most one tag of a group is on at a time.
    #[serde(default)]
    pub tag_groups: Vec<TagGroup>,
    /// The names of the player settings in the order of their bits in the settings mask the
    /// client sends (message 2515): `IfPlayerSetting` reads the bit of its name.
    #[serde(default)]
    pub player_settings: Vec<String>,
    /// The player's reaction table (`playerreactiontableharness.actionlist`, its named conditions
    /// put in place): `SetReactionFragment` plays the fragment of its first row that holds for
    /// the hit.
    #[serde(default)]
    pub reactions: Vec<ReactionRow>,
    /// The pak path of that table: a `SetReactionFragment` that names another table finds no row.
    #[serde(default)]
    pub reaction_table: String,
    /// The Mannequin tag of each gathering action, by its name as the gatherable rows write
    /// their `GatheringAction` (`Mining`, `ChoppingVertical`): the `Gathering Actions` of
    /// `GatheringData` (`gatheringdatabase.gdb`, class registered at `FUN_14337a8c0`).
    #[serde(default)]
    pub gather_tags: BTreeMap<String, String>,
    /// The Mannequin tag of each crafting station, by its entry (`m_craftingStationEntry`,
    /// `Smelting3`): the `MannequinTag` of `CraftingStationData` (`craftingstations.craftstationdb`,
    /// class registered at `FUN_142e873a0`); a station whose row has no tag is left out.
    #[serde(default)]
    pub station_tags: BTreeMap<String, String>,
    /// The virtual inputs of the grid's virtual input lists (`<VirtualInputLists>`,
    /// `playerinput_*.actionlist`), each by its name with its condition (the other lists'
    /// named conditions put in place), in list order then file order.
    #[serde(default)]
    pub virtual_inputs: Vec<(String, Condition)>,
    /// The root motion of each fragment entry that an action with an `AnimationDrivenMotion`
    /// activity plays and that strikes no hit (the dodge rolls, the sprint turns, the landings):
    /// the body moves by it times the multiplier of the activity's entry that holds
    /// ([`nw_formats::mannequin::MotionActivity`]). An attack's root motion is its hit's
    /// ([`crate::player_attacks::AttackMotion`]). Empty in a table written before they were kept.
    #[serde(default)]
    pub fragment_roots: Vec<FragmentRoot>,
}

/// The root motion of one fragment entry ([`PlayerCage::fragment_roots`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FragmentRoot {
    /// The fragment's name.
    pub fragment: String,
    /// The tags of its entry, as its fragment row has them
    /// ([`crate::player_abilities::FragmentRow::tags`]).
    pub tags: Vec<String>,
    /// The root motion of the entry's main clip over the whole fragment.
    pub motion: AttackMotion,
    /// The yaw the root turns from the fragment's start, rad, counter-clockwise seen from above
    /// (the body's yaw convention), one per offset of [`Self::motion`]; empty for a root that
    /// does not turn (and in a table built before 2026-12-13).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub yaws_rad: Vec<f32>,
}

impl FragmentRoot {
    /// The yaw the root turned `since_start_ms` after the fragment starts, rad: between the two
    /// steps around it, the last after them, 0 without yaws ([`AttackMotion::offset_at`]).
    pub fn yaw_at(&self, since_start_ms: f32) -> f32 {
        sampled_at(
            &self.yaws_rad,
            self.motion.step_ms,
            since_start_ms,
            |from, to, share| from + (to - from) * share,
        )
        .unwrap_or_default()
    }

    /// When the root's yaw reaches its last value, ms from the fragment's start: the turn is
    /// done; `None` for a root that does not turn.
    pub fn turned_ms(&self) -> Option<f32> {
        let last = *self.yaws_rad.last()?;
        let first_at_last = self.yaws_rad.iter().position(|yaw| *yaw == last)?;
        // An offset count is small.
        #[allow(clippy::cast_precision_loss)]
        let steps = first_at_last as f32;
        (first_at_last > 0).then_some(steps * self.motion.step_ms)
    }
}

impl PlayerCage {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerCageError`] when the file is missing or bad.
    pub fn load(layout: &ContentLayout) -> Result<Self, PlayerCageError> {
        let path = layout.file(PLAYER_CAGE);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| PlayerCageError::Io { path, source })?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Writes the table at `path`, creating parent folders.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerCageError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), PlayerCageError> {
        let io = |source| PlayerCageError::Io {
            path: path.to_path_buf(),
            source,
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(io)?;
        }
        write_atomic(path, &serde_json::to_vec_pretty(self)?).map_err(io)
    }

    /// The alias of action `action` of list `list` (any case); `None` when its alias map has no
    /// such entry or the entry has no alias.
    pub fn alias_of(&self, list: usize, action: &str) -> Option<&str> {
        self.lists
            .get(list)?
            .aliased
            .iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(action))
            .and_then(|entry| entry.alias.as_deref())
    }

    /// The Mannequin tag of gathering action `action` (any case); `None` for an action the
    /// table does not name.
    pub fn gather_tag(&self, action: &str) -> Option<&str> {
        tag_of(&self.gather_tags, action)
    }

    /// The Mannequin tag of the crafting station of entry `entry` (any case); `None` for a
    /// station with no tag.
    pub fn station_tag(&self, entry: &str) -> Option<&str> {
        tag_of(&self.station_tags, entry)
    }
}

/// The tag of `name` (any case) in `tags`.
fn tag_of<'a>(tags: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    tags.iter()
        .find(|(own, _)| own.eq_ignore_ascii_case(name))
        .map(|(_, tag)| tag.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_writes_and_reads_back_and_names_each_action_s_alias() {
        let table = PlayerCage {
            aliases: vec!["Nav".to_owned()],
            rules: vec![GridRule {
                from: vec!["*".to_owned()],
                to: vec!["*".to_owned()],
                ..GridRule::default()
            }],
            lists: vec![CageList {
                path:
                    "sharedassets/springboardentitites/playerdata/cage/playeractions_nav.actionlist"
                        .to_owned(),
                aliased: vec![GridAction {
                    name: "Nav_Start".to_owned(),
                    alias: Some("Nav".to_owned()),
                    ..GridAction::default()
                }],
                list: AbilityList::default(),
                engine: vec![CageAction { priority: 2 }],
            }],
            tag_groups: vec![TagGroup {
                name: "Posture".to_owned(),
                tags: vec!["Stand".to_owned(), "Crouch".to_owned()],
            }],
            player_settings: vec!["LockedStrafeMovement".to_owned()],
            reactions: vec![ReactionRow {
                power_level: None,
                fragment: "r_B0".to_owned(),
                condition: nw_formats::mannequin::Condition::True,
            }],
            reaction_table:
                "sharedassets/springboardentitites/playerdata/playerreactiontableharness.actionlist"
                    .to_owned(),
            gather_tags: BTreeMap::from([(
                "ChoppingVertical".to_owned(),
                "Chopping_Vertical".to_owned(),
            )]),
            station_tags: BTreeMap::from([("Smelting3".to_owned(), "Smelting_Craft".to_owned())]),
            virtual_inputs: vec![(
                "ForwardNav".to_owned(),
                Condition::Any(vec![
                    Condition::Input(nw_formats::mannequin::InputTest::named("moveforward")),
                    Condition::Tag("AutoRun".to_owned()),
                ]),
            )],
            fragment_roots: vec![FragmentRoot {
                fragment: "Dodge_Roll".to_owned(),
                tags: vec!["BackNav".to_owned()],
                motion: AttackMotion {
                    step_ms: 1000.0 / 30.0,
                    offsets: vec![[0.0, 0.0], [0.0, -0.1]],
                    inherit_velocity: false,
                    inherit_max_mps: None,
                    decel_mps2: [0.0; 2],
                },
                yaws_rad: vec![0.0, 0.1],
            }],
        };
        let text = serde_json::to_string(&table).expect("json");
        assert_eq!(
            serde_json::from_str::<PlayerCage>(&text).expect("back"),
            table
        );
        let root = &table.fragment_roots[0];
        assert!(
            (root.yaw_at(1000.0 / 60.0) - 0.05).abs() < 1e-6,
            "half a step: half the turn"
        );
        assert!((root.yaw_at(1000.0) - 0.1).abs() < 1e-6, "the last after");
        let still = FragmentRoot {
            yaws_rad: Vec::new(),
            ..root.clone()
        };
        assert!(still.yaw_at(10.0).abs() < f32::EPSILON, "no yaws: no turn");
        assert!(
            !serde_json::to_string(&still)
                .expect("json")
                .contains("yaws_rad"),
            "a root that does not turn writes no yaws"
        );
        assert_eq!(table.alias_of(0, "nav_start"), Some("Nav"));
        assert_eq!(table.alias_of(0, "Nav"), None, "an action, not an alias");
        assert_eq!(table.alias_of(1, "Nav_Start"), None, "no such list");
    }

    #[test]
    fn a_gather_action_and_a_station_entry_give_their_tag_in_any_case() {
        let table = PlayerCage {
            gather_tags: BTreeMap::from([(
                "ChoppingVertical".to_owned(),
                "Chopping_Vertical".to_owned(),
            )]),
            station_tags: BTreeMap::from([("Smelting3".to_owned(), "Smelting_Craft".to_owned())]),
            ..PlayerCage::default()
        };
        assert_eq!(
            table.gather_tag("choppingvertical"),
            Some("Chopping_Vertical")
        );
        assert_eq!(table.gather_tag("Mining"), None);
        assert_eq!(table.station_tag("SMELTING3"), Some("Smelting_Craft"));
        assert_eq!(table.station_tag("Camp1"), None);
    }
}
