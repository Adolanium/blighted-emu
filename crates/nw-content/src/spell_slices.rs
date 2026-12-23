// SPDX-License-Identifier: AGPL-3.0-or-later
//! The slice the retail server spawns for a spell (spell entity study, 2026-11-10): Sacred
//! Ground's circle, an impact, a detection volume. A cast spawns an entity with a card of the
//! slice, a spell state (class 2912: the spell, its place, its caster) and the other states of
//! the slice. Without it a client shows nothing where the spell is (live 2026-11-10: "ground
//! spells are broken (the display and the actual effect)").
//!
//! The table file (`content-tool spell-slices`) holds, per spell data id, the slice asset, the
//! component numbers of the spell state, the ownership and the position, and the first states of
//! the slice's other components. A spell whose row names no slice has the one its caster's row
//! names (`SecondarySpellID` with `SecondaryPrefabPath`), so a row can hold the spell that casts
//! it (`parent`): one spell can show another slice for each.
//!
//! Each slice numbers its replicated components in its own order (Observed: the upgraded Flail
//! Slam sends its position on component 2 and its spell state on 4; Sacred Ground its spell
//! state on 1 and its ownership on 2). A state on another component's number is read by the
//! wrong component: the spell state on component 1 of the Flail Slam crashed the client in
//! `FUN_14361d110` (live 2026-11-10 and 2026-11-11).
//!
//! `unfilled` names the states (`component:class`) whose values are live (ALC 11, vitals 15): the
//! server fills them, or spawns no entity.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, SPELL_SLICES};
use crate::town_props::ASSET_ID_LEN;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum SpellSlicesError {
    /// The file cannot be read.
    #[error("spell slice table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("spell slice table: {0}")]
    Json(#[from] serde_json::Error),
    /// A spell's hex does not read.
    #[error("spell slice table: spell {spell}: {source}")]
    Hex {
        /// The spell data id.
        spell: u32,
        /// Why.
        source: hex::FromHexError,
    },
    /// A spell's asset id is not 16 bytes.
    #[error("spell slice table: spell {spell}: an asset id of {len} bytes")]
    AssetLen {
        /// The spell data id.
        spell: u32,
        /// The bytes it has.
        len: usize,
    },
}

/// The table's file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpellSliceFile {
    /// One row per spell, and per parent that gives it a slice.
    pub spells: Vec<SpellSliceRow>,
}

/// One row of the table's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpellSliceRow {
    /// The spell data id.
    pub spell: u32,
    /// The spell that casts it, when that one's row names the slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    /// The slice asset's id (hex).
    pub asset: String,
    /// The component of its spell state.
    pub spell_component: u64,
    /// The component of the caster's ownership.
    pub ownership_component: Option<u64>,
    /// The component of its position.
    pub position_component: Option<u64>,
    /// Its other states (hex of one bundle member each).
    pub members: Vec<String>,
    /// Its live states (`component:class`).
    pub unfilled: Vec<String>,
}

/// The slice of one spell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellSlice {
    /// The slice asset's id.
    pub asset: [u8; ASSET_ID_LEN],
    /// The component of its spell state.
    pub spell_component: u64,
    /// The component of the caster's ownership, when its spawn group holds one.
    pub ownership_component: Option<u64>,
    /// The component of its position, when its spawn group holds one.
    pub position_component: Option<u64>,
    /// Its other states, each as the bytes of one bundle member (component, class, body).
    pub members: Vec<Vec<u8>>,
    /// Its live states, which the server fills (`component:class`).
    pub unfilled: Vec<String>,
}

/// The slices of the spells, by spell data id (CRC-32 of the lowercase `SpellData` id).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpellSlices {
    by_spell: HashMap<(Option<u32>, u32), SpellSlice>,
}

impl SpellSlices {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`SpellSlicesError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout) -> Result<Self, SpellSlicesError> {
        let path = layout.file(SPELL_SLICES);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| SpellSlicesError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`SpellSlicesError`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, SpellSlicesError> {
        let file: SpellSliceFile = serde_json::from_str(text)?;
        let by_spell = file
            .spells
            .iter()
            .map(|row| {
                let spell = row.spell;
                let bytes = |text: &str| {
                    hex::decode(text).map_err(|source| SpellSlicesError::Hex { spell, source })
                };
                let asset = bytes(&row.asset)?;
                let asset = <[u8; ASSET_ID_LEN]>::try_from(asset.as_slice()).map_err(|_| {
                    SpellSlicesError::AssetLen {
                        spell,
                        len: asset.len(),
                    }
                })?;
                let members = row
                    .members
                    .iter()
                    .map(|member| bytes(member))
                    .collect::<Result<_, _>>()?;
                Ok((
                    (row.parent, spell),
                    SpellSlice {
                        asset,
                        spell_component: row.spell_component,
                        ownership_component: row.ownership_component,
                        position_component: row.position_component,
                        members,
                        unfilled: row.unfilled.clone(),
                    },
                ))
            })
            .collect::<Result<_, SpellSlicesError>>()?;
        Ok(Self { by_spell })
    }

    /// The slice of spell `spell`, cast by the spell `parent`: the one its own row names, else
    /// the one of its parent.
    pub fn of(&self, parent: Option<u32>, spell: u32) -> Option<&SpellSlice> {
        self.by_spell
            .get(&(None, spell))
            .or_else(|| self.by_spell.get(&(Some(parent?), spell)))
    }

    /// How many rows it holds.
    pub fn len(&self) -> usize {
        self.by_spell.len()
    }

    /// Whether it holds no spell.
    pub fn is_empty(&self) -> bool {
        self.by_spell.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CIRCLE: u32 = 11;
    const BLAST: u32 = 12;
    const HATCHET: u32 = 21;
    const FAR_HATCHET: u32 = 22;
    const TABLE: &str = r#"{"spells": [
        {"spell": 11, "asset": "000102030405060708090a0b0c0d0e0f", "spell_component": 1,
         "ownership_component": 2, "position_component": null,
         "members": ["0483310103000000", "05833101033c0000"], "unfilled": []},
        {"spell": 12, "parent": 21, "asset": "100102030405060708090a0b0c0d0e0f",
         "spell_component": 4, "ownership_component": null, "position_component": 2,
         "members": [], "unfilled": ["1:15"]},
        {"spell": 12, "parent": 22, "asset": "200102030405060708090a0b0c0d0e0f",
         "spell_component": 4, "ownership_component": null, "position_component": 2,
         "members": [], "unfilled": []}
    ]}"#;

    #[test]
    fn a_spell_reads_with_its_own_component_numbers_and_states() {
        let table = SpellSlices::parse(TABLE).expect("table");
        assert_eq!(table.len(), 3);
        let slice = table.of(None, CIRCLE).expect("slice");
        assert_eq!(
            (
                slice.spell_component,
                slice.ownership_component,
                slice.position_component
            ),
            (1, Some(2), None)
        );
        assert_eq!(slice.asset[..2], [0x00, 0x01]);
        assert_eq!(slice.members.len(), 2);
        assert_eq!(table.of(Some(HATCHET), CIRCLE), Some(slice), "its own row");
        assert_eq!(table.of(None, 1), None);
    }

    #[test]
    fn a_spell_without_its_own_slice_shows_the_one_of_its_parent() {
        let table = SpellSlices::parse(TABLE).expect("table");
        let asset = |parent| table.of(parent, BLAST).map(|slice| slice.asset[0]);
        assert_eq!(asset(Some(HATCHET)), Some(0x10));
        assert_eq!(asset(Some(FAR_HATCHET)), Some(0x20));
        assert_eq!(asset(None), None);
        assert_eq!(asset(Some(CIRCLE)), None);
    }

    #[test]
    fn a_bad_asset_is_an_error() {
        let short = r#"{"spells": [{"spell": 7, "asset": "09", "spell_component": 1,
            "ownership_component": null, "position_component": null, "members": [],
            "unfilled": []}]}"#;
        assert!(matches!(
            SpellSlices::parse(short),
            Err(SpellSlicesError::AssetLen { spell: 7, len: 1 })
        ));
    }
}
