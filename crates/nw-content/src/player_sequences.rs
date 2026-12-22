// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player slayer sequence table (`combat/player-sequences.json`; run-15 lock and aim study,
//! 2026-09-22), mined from the own ALC states of the retail capture ledgers of the pinned client
//! build. The player's slayer states come from the game's own action lists (the script runner);
//! the server reads only these parts of the mined table:
//!
//! - which stances shoot ([`StanceSequences::shoots`]): the bow, the musket and the blunderbuss
//!   send no input row 1 for their shots, and retail's server sent an aimed shot or a hip shot
//!   for them (ranged shot study 2026-11-18);
//! - which client sequences retail's server followed at once, not at the release ([`FollowUp`]);
//! - the client's own sequence rule it carries ([`PlayerSequences::with_slayer`]).
//!
//! The file holds more mined rows (attack steps, abilities, reactions, riders, fragments,
//! interactions, crafting stations, gathers): the table reads past them.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::layout::{ContentLayout, PLAYER_SEQUENCES};
use crate::player_attacks::stance_key;
use crate::player_slayer::PlayerSlayer;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum PlayerSequencesError {
    /// The file cannot be read.
    #[error("player sequence table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table's JSON.
    #[error("player sequence table: {0}")]
    Json(#[from] serde_json::Error),
}

/// Where the movement keys point when a dodge or a jump starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Forward (with or without a side key).
    Forward,
    /// Back.
    Back,
    /// Left alone.
    Left,
    /// Right alone.
    Right,
    /// No movement key.
    None,
}

impl Direction {
    /// The direction of the held keys.
    pub const fn of_keys(forward: bool, back: bool, left: bool, right: bool) -> Self {
        if back {
            Self::Back
        } else if forward {
            Self::Forward
        } else if left {
            Self::Left
        } else if right {
            Self::Right
        } else {
            Self::None
        }
    }
}

/// The mined row of one weapon stance, as far as the server reads it: whether the stance has a
/// press start, an aimed shot and a hip shot (the row's other parts are not read).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StanceSequences {
    /// The weapon's `MannequinTag` cell (empty: no weapon).
    tags: String,
    /// What an attack key press started when no attack or ability ran: a melee weapon's charge
    /// start in the first slot, a staff's or gauntlet's cast in the second.
    #[serde(default)]
    press: Option<IgnoredAny>,
    /// What an attack key press with the right-click held sent while a shot was loaded: the
    /// aimed shot (retail blunderbuss `18=5e 48=29`, 30 to 80 ms after the press).
    #[serde(default)]
    alt_fire: Option<IgnoredAny>,
    /// The shot of an attack key press without the right-click (from the hip): the server's,
    /// the client names none in row 1 (Observed, ranged shot study 2026-11-18: 4 of 362 own bow
    /// hip presses had a row 1).
    #[serde(default)]
    hip: Option<IgnoredAny>,
}

impl StanceSequences {
    /// The stance shoots with its basic attacks (bow, musket, blunderbuss): its shots are an aimed
    /// shot (the row's `alt_fire`) or a hip shot (its `hip`), with no melee/staff press chain
    /// (its `press`). A melee weapon that also has an aimed
    /// throw (hatchet with `Passive_Hatchet_ThrowingAxe_AimedThrow`) keeps `press` for its melee
    /// combo and is not a firearm.
    pub fn shoots(&self) -> bool {
        self.press.is_none() && (self.alt_fire.is_some() || self.hip.is_some())
    }
}

/// A server follow-up of an action the client started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct FollowUp {
    /// The client's sequence (input row 1).
    pub client: u64,
    /// The server starts it at the attack key's next release (else one own state after).
    pub at_release: bool,
}

/// The parts of the table file the server reads.
#[derive(Debug, Deserialize)]
struct TableFile {
    stances: Vec<StanceSequences>,
    follow_ups: Vec<FollowUp>,
}

/// The table.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerSequences {
    by_key: HashMap<u32, StanceSequences>,
    follow_ups: HashMap<u64, FollowUp>,
    /// The client's own sequence of each fragment and tag state
    /// ([`PlayerSlayer::sequence_for`]), when its table is there.
    slayer: Option<std::sync::Arc<PlayerSlayer>>,
}

/// A sequence number on the wire is the client's own number plus this (the client counts its
/// sequences from 0).
pub const CLIENT_SEQUENCE_OFFSET: u64 = 1;

impl PlayerSequences {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerSequencesError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout) -> Result<Self, PlayerSequencesError> {
        let path = layout.file(PLAYER_SEQUENCES);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| PlayerSequencesError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerSequencesError::Json`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, PlayerSequencesError> {
        let file: TableFile = serde_json::from_str(text)?;
        Ok(Self {
            by_key: file
                .stances
                .into_iter()
                .map(|stance| (stance_key(&stance.tags), stance))
                .collect(),
            follow_ups: file
                .follow_ups
                .into_iter()
                .map(|follow_up| (follow_up.client, follow_up))
                .collect(),
            slayer: None,
        })
    }

    /// The same table with the client's own sequence rule (`slayer`), shared: the moves of a
    /// player take their sequences from it.
    #[must_use]
    pub fn with_slayer(mut self, slayer: std::sync::Arc<PlayerSlayer>) -> Self {
        self.slayer = (!slayer.is_empty()).then_some(slayer);
        self
    }

    /// The client's own sequence rule, when the table has it, shared: for a holder that
    /// outlives the borrow of the table.
    #[must_use]
    pub fn slayer_shared(&self) -> Option<std::sync::Arc<PlayerSlayer>> {
        self.slayer.clone()
    }

    /// The row of the stance of key `key` ([`stance_key`]).
    pub fn stance(&self, key: u32) -> Option<&StanceSequences> {
        self.by_key.get(&key)
    }

    /// The server's follow-up of the client's sequence `client`.
    pub fn follow_up(&self, client: u64) -> Option<FollowUp> {
        self.follow_ups.get(&client).copied()
    }

    /// Stances in the table.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// Whether it has no stance.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three stances, a follow-up and rows the server does not read, as the table file holds
    /// them (values of the mined table).
    const TABLE: &str = r#"{
        "stances": [
            {"tags": "2H_Melee,GreatSword",
             "press": {"slot": "first", "sequence": 4120, "state": 10, "marker": 1},
             "releases": [{"after": {"slot": "first", "sequence": 4120},
                           "start": {"slot": "first", "sequence": 4510}}],
             "alt_start": {"second_sequence": 2351},
             "dodge": {"forward": {"state": 7, "sequence": 4007},
                       "back": {"state": 7, "sequence": 2100}}},
            {"tags": "2H_Ranged,Blunderbuss",
             "alt_start": {"second_sequence": 4248, "third_state": 46, "third_sequence": 407,
                           "marker": 40},
             "alt_fire": {"second_sequence": 94, "marker": 41},
             "reload": {"second_state": 36, "second_sequence": 4225}},
            {"tags": "Bow,LongBow",
             "hip": {"start": {"second_state": 33, "second_sequence": 4720, "marker": 3},
                     "end": {"after_ms": 1000, "second_state": 45, "second_sequence": 0}}}
        ],
        "follow_ups": [{"client": 5051, "server": 484, "at_release": true, "seen": 9}],
        "abilities": [
            {"ability": "Ability_Flail_Trip", "first": {"state": 8, "sequence": 2344},
             "slots": {"marker": 1}, "seen": 15}
        ],
        "reactions": [{"animations": "unarmed_r2_f+grtswrd_r2_f", "sequence": 2960}],
        "fragments": [{"sequence": 3998, "fragment": "Idle", "tags": ["Crouch"]}]
    }"#;

    #[test]
    fn the_table_reads_by_stance_key() {
        let table = PlayerSequences::parse(TABLE).expect("table");
        assert_eq!(table.len(), 3);
        assert!(!table.is_empty());
        let shoots = |tags: &str| table.stance(stance_key(tags)).map(StanceSequences::shoots);
        assert_eq!(
            shoots("2H_Melee,GreatSword"),
            Some(false),
            "a press start: a melee weapon"
        );
        assert_eq!(shoots("2H_Ranged,Blunderbuss"), Some(true), "an aimed shot");
        assert_eq!(shoots("Bow,LongBow"), Some(true), "a hip shot");
        assert_eq!(shoots("1H_Melee,Flail"), None, "no row");
        assert_eq!(
            table.follow_up(5051),
            Some(FollowUp {
                client: 5051,
                at_release: true,
            })
        );
        assert_eq!(table.follow_up(1), None);
    }

    #[test]
    fn the_held_keys_give_their_direction() {
        assert_eq!(
            Direction::of_keys(true, false, true, false),
            Direction::Forward
        );
        assert_eq!(
            Direction::of_keys(false, false, false, true),
            Direction::Right
        );
        assert_eq!(
            Direction::of_keys(true, true, false, false),
            Direction::Back
        );
        assert_eq!(
            Direction::of_keys(false, false, false, false),
            Direction::None
        );
    }

    #[test]
    fn a_missing_file_is_an_io_error() {
        let missing = PlayerSequences::load(&ContentLayout::new("/nonexistent", "0"));

        assert!(matches!(missing, Err(PlayerSequencesError::Io { .. })));
    }
}
