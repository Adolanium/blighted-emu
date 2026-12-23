// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's Slayer sequences (`combat/player-slayer.json`, written by `content-tool
//! player-slayer`, read here): the Mannequin fragment and the tags of each sequence number.
//!
//! The client's player Slayer script is compiled into the game program: 5,059 sequences, each
//! with the sequence it builds on and the set of Mannequin tags it is for
//! ([`SLAYER_RECIPES`](crate::layout::SLAYER_RECIPES), read out of the program). The script picks
//! the sequence itself; the server looks up here what fragment and tags that sequence is for.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, PLAYER_SLAYER, write_atomic};

/// The separator of a fragment and each tag in a sequence's name (`Idle_1H_Melee_Flail`).
const NAME_SEPARATOR: char = '_';

/// A sequence number on the wire is the client's own number plus this (the client counts its
/// sequences from 0).
pub const CLIENT_SEQUENCE_OFFSET: u64 = 1;

/// How many sequences deep a sequence's entry is looked for along its first bases.
const BASES_DEEP: usize = 4;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum PlayerSlayerError {
    /// The file cannot be read or written.
    #[error("player slayer table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table's JSON.
    #[error("player slayer table: {0}")]
    Json(#[from] serde_json::Error),
}

/// A Mannequin fragment of the player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlayerFragment {
    /// Its name (`Idle`).
    pub name: String,
    /// The tags of each of its entries in the player's databases, as written, in file order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<Vec<String>>,
}

/// One sequence of the client's player script: its place in the list is its number, counted
/// from 0 as the client counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlayerRecipe {
    /// Its name, when it is one entry alone: the fragment, then each tag of the entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The sequences it builds on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bases: Vec<u32>,
    /// The tags it is for (the bits its code sets) beside those of the one it builds on; empty
    /// for a sequence that takes only the tags of the one it builds on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// The sequences of the recipes file text `text` ([`SLAYER_RECIPES`](crate::layout::SLAYER_RECIPES):
/// a map of sequence number to recipe; the other members of a row are not read), by number.
///
/// # Errors
///
/// Returns the JSON error when `text` is not the recipes file.
pub fn parse_recipes(text: &str) -> Result<Vec<SlayerRecipe>, serde_json::Error> {
    let rows: BTreeMap<u32, SlayerRecipe> = serde_json::from_str(text)?;
    let count = rows.keys().next_back().map_or(0, |last| *last as usize + 1);
    let mut sequences = vec![SlayerRecipe::default(); count];
    for (number, recipe) in rows {
        sequences[number as usize] = recipe;
    }
    Ok(sequences)
}

/// The table file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlayerTable {
    /// The fragments.
    pub fragments: Vec<SlayerFragment>,
    /// The sequences, by number.
    pub sequences: Vec<SlayerRecipe>,
}

/// What is known of one sequence.
#[derive(Debug, Clone, Default)]
struct Known {
    /// The fragment it plays (its place in the table); `None` when it is not known.
    fragment: Option<usize>,
    /// The tags it is for, lowercase: its own, else those of the sequence it builds on.
    tags: Vec<String>,
}

/// The table with its lookups.
#[derive(Debug, Clone, Default)]
pub struct PlayerSlayer {
    table: SlayerTable,
    /// Per sequence number, what is known of it.
    known: Vec<Known>,
}

impl PartialEq for PlayerSlayer {
    /// Two tables are the same when their files are: the lookups come from the file.
    fn eq(&self, other: &Self) -> bool {
        self.table == other.table
    }
}

impl Eq for PlayerSlayer {}

/// The name of the sequence of the entry of `fragment` with the tags `tags`, as written.
fn sequence_name(fragment: &str, tags: &[String]) -> String {
    let mut name = fragment.to_owned();
    for tag in tags {
        name.push(NAME_SEPARATOR);
        name.push_str(tag);
    }
    name
}

/// The lowercase form the lookups compare.
fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

impl PlayerSlayer {
    /// The table `table` with its lookups.
    #[must_use]
    pub fn new(table: SlayerTable) -> Self {
        let mut entries: HashMap<String, usize> = HashMap::new();
        for (index, fragment) in table.fragments.iter().enumerate() {
            for tags in &fragment.entries {
                let name = key(&sequence_name(&fragment.name, tags));
                entries.entry(name).or_insert(index);
            }
        }
        let known: Vec<Known> = table
            .sequences
            .iter()
            .map(|own| {
                // A sequence built on another plays that one's fragment and needs its tags
                // beside its own, some bases deep. Observed (live 2026-12-08, the void blade):
                // the client played `4511` (`365` and `TEMP_WeaponMaster`) and `185` (`364` and
                // `TEMP_WeaponMaster`) with the tags `MagicGauntlet`, `VoidGauntlet` and
                // `TEMP_WeaponMaster` on.
                let mut known = Known {
                    tags: own.tags.iter().map(|tag| key(tag)).collect(),
                    ..Known::default()
                };
                let mut recipe = own;
                for _ in 0..BASES_DEEP {
                    for tag in &recipe.tags {
                        let tag = key(tag);
                        if !known.tags.contains(&tag) {
                            known.tags.push(tag);
                        }
                    }
                    known.fragment = recipe
                        .name
                        .as_deref()
                        .and_then(|name| entries.get(&key(name)).copied());
                    let base = recipe
                        .bases
                        .first()
                        .and_then(|base| table.sequences.get(*base as usize));
                    match base {
                        Some(base) if known.fragment.is_none() || known.tags.is_empty() => {
                            recipe = base;
                        }
                        _ => break,
                    }
                }
                known
            })
            .collect();
        Self { table, known }
    }

    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerSlayerError`] when the file is missing or bad.
    pub fn load(layout: &ContentLayout) -> Result<Self, PlayerSlayerError> {
        let path = layout.file(PLAYER_SLAYER);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| PlayerSlayerError::Io { path, source })?;
        Ok(Self::new(serde_json::from_str(&text)?))
    }

    /// Writes `table` at `path`, creating parent folders.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerSlayerError`] when the file cannot be written.
    pub fn write(table: &SlayerTable, path: &Path) -> Result<(), PlayerSlayerError> {
        let io = |source| PlayerSlayerError::Io {
            path: path.to_path_buf(),
            source,
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(io)?;
        }
        write_atomic(path, &serde_json::to_vec(table)?).map_err(io)
    }

    /// The fragment of sequence `sequence` (counted from 0); `None` when it is not known.
    #[must_use]
    pub fn fragment_name(&self, sequence: u32) -> Option<&str> {
        self.known
            .get(sequence as usize)
            .and_then(|known| known.fragment)
            .map(|fragment| self.table.fragments[fragment].name.as_str())
    }

    /// The lowercase tags of sequence `sequence` (counted from 0); empty when not known.
    #[must_use]
    pub fn sequence_tags(&self, sequence: u32) -> &[String] {
        self.known
            .get(sequence as usize)
            .map_or(&[], |known| known.tags.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(name: Option<&str>, bases: &[u32], tags: &[&str]) -> SlayerRecipe {
        SlayerRecipe {
            name: name.map(str::to_owned),
            bases: bases.to_vec(),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        }
    }

    /// Live 2026-12-08: with the void blade's tags and `TEMP_WeaponMaster` on, the client
    /// played the heavy's `4511`, the sequence built on the named `365` with that one tag; it
    /// played `365` with the tag off.
    #[test]
    fn a_sequence_built_on_another_needs_that_ones_tags_and_its_own() {
        const BLADE: [&str; 2] = ["MagicGauntlet", "VoidGauntlet"];
        const MASTER: &str = "TEMP_WeaponMaster";
        const HEAVY: &str = "Ability_VoidGauntlet_Blade_Attack_Heavy";
        let table = PlayerSlayer::new(SlayerTable {
            fragments: vec![SlayerFragment {
                name: HEAVY.to_owned(),
                entries: vec![BLADE.map(str::to_owned).to_vec()],
            }],
            sequences: vec![
                recipe(
                    Some("Ability_VoidGauntlet_Blade_Attack_Heavy_MagicGauntlet_VoidGauntlet"),
                    &[],
                    &BLADE,
                ),
                recipe(None, &[0], &[MASTER]),
            ],
        });
        let tags = |tags: &[&str]| -> Vec<String> { tags.iter().map(|tag| key(tag)).collect() };
        assert_eq!(table.fragment_name(0), Some(HEAVY));
        assert_eq!(table.sequence_tags(0), tags(&BLADE));
        assert_eq!(
            table.fragment_name(1),
            Some(HEAVY),
            "a sequence with no name plays the fragment of the one it builds on"
        );
        assert_eq!(table.sequence_tags(1), tags(&[MASTER, BLADE[0], BLADE[1]]));
        assert_eq!(table.fragment_name(2), None, "no such sequence");
        assert!(table.sequence_tags(2).is_empty());
    }
}
