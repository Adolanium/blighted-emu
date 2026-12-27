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
//! `health` is the first vitals state (class 15) of a slice with health, as its vitals row gives
//! it; the server puts in its birth and what its caster changes. `unfilled` names the other live
//! states (`component:class`): a slice with one spawns no entity.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, SPELL_SLICES};
use crate::slice_signals::SliceSignals;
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
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpellSliceFile {
    /// One row per spell, and per parent that gives it a slice.
    pub spells: Vec<SpellSliceRow>,
}

/// One row of the table's file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellSliceRow {
    /// The spell data id.
    pub spell: u32,
    /// The spell that casts it, when that one's row names the slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    /// The slice asset's id (hex).
    pub asset: String,
    /// the component of its spell state; many things of spells have none, as the shot of a rain
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spell_component: Option<u64>,
    /// The component of the caster's ownership.
    pub ownership_component: Option<u64>,
    /// The component of its position.
    pub position_component: Option<u64>,
    /// Its other states (hex of one bundle member each).
    pub members: Vec<String>,
    /// The health of the thing it is, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<SliceHealthRow>,
    /// how it walks, for a thing that moves as a mob does
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walk: Option<SliceWalk>,
    /// the projectile it is, when a mob throws it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot: Option<SliceShot>,
    /// its networked tags, by which the trees of the mobs find it
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nw_tags: Vec<String>,
    /// where the things that its tree makes come out
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<SliceMark>,
    /// what the signals of the trees do in it, for a slice with a tag
    #[serde(default, skip_serializing_if = "SliceSignals::is_empty")]
    pub signals: SliceSignals,
    /// Its live states that no table fills (`component:class`).
    pub unfilled: Vec<String>,
}

/// a place of a slice where its tree spawns: a location of its `m_minionSpawnerEntity`
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SliceMark {
    /// from the slice's place, m
    pub at: [f32; 3],
    /// its turn, radians
    pub yaw_rad: f32,
    /// its share among the free ones (`m_probability`)
    pub share: f32,
}

/// a slice that is a projectile
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SliceShot {
    /// the component of its projectile state
    pub component: u64,
    /// how long it stays where it ended, seconds (`m_stuckLifetime`)
    pub stuck_s: f32,
}

/// how a thing walks: along the tree of its slice when it has one, else its `run`; with neither it
/// stands, or goes with what it hangs on
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SliceWalk {
    /// the component of its movement state
    pub component: u64,
    /// the straight run of its own action
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<SliceRun>,
}

/// a straight run (`CharacterRelativeMovement`, `Forced`)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SliceRun {
    /// `Speed` ahead, m/s
    pub speed_mps: f32,
    /// `Accel` ahead, m/s²
    pub accel_mps2: f32,
}

/// The health of a slice, as the table's file has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SliceHealthRow {
    /// Its first vitals state at the level of its row (hex of one bundle member).
    pub state: String,
    /// `HealthOverridePercentSpellOwnerMaxHealth`: its most health is this share of its caster's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_share: Option<f32>,
    /// What breaks it; `None` for a thing that nothing breaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breaks: Option<SliceBreak>,
}

/// what the hits that break a thing meet on it, and what its death does
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SliceBreak {
    /// the body that the hits meet
    pub body: SliceBody,
    /// the volumes for mobs of this category break it, and no player does (`AncientGuardian`, the
    /// boulder of the angry earth naga). Observed (retail): both boulders broke 8.0 s after the
    /// card of `AI_Naga_AngryEarth_MassiveAOE`, whose last volume takes that category
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// the solid that keeps a blast from what is behind it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<SliceBody>,
    /// the delayed events that its death starts, by component
    pub timers: Vec<SliceTimer>,
    /// from its death until it goes, ms
    pub gone_ms: u64,
}

/// an upright body on a thing
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SliceBody {
    /// its lowest point over the thing's place, m
    pub lift_m: f32,
    /// its radius, m
    pub radius_m: f32,
    /// its height, m
    pub height_m: f32,
}

/// a delayed event of a thing
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SliceTimer {
    /// its component
    pub component: u8,
    /// how long it counts, s
    pub runs_s: f32,
}

/// The health of a slice.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceHealth {
    /// Its first vitals state at the level of its row, as the bytes of one bundle member.
    pub state: Vec<u8>,
    /// Its most health is this share of its caster's.
    pub owner_share: Option<f32>,
    /// What breaks it; `None` for a thing that nothing breaks.
    pub breaks: Option<SliceBreak>,
}

/// The slice of one spell.
#[derive(Debug, Clone, PartialEq)]
pub struct SpellSlice {
    /// The slice asset's id.
    pub asset: [u8; ASSET_ID_LEN],
    /// the component of its spell state; many things of spells have none, as the shot of a rain
    pub spell_component: Option<u64>,
    /// The component of the caster's ownership, when its spawn group holds one.
    pub ownership_component: Option<u64>,
    /// The component of its position, when its spawn group holds one.
    pub position_component: Option<u64>,
    /// Its other states, each as the bytes of one bundle member (component, class, body).
    pub members: Vec<Vec<u8>>,
    /// The health of the thing it is, when it has one.
    pub health: Option<SliceHealth>,
    /// how it walks
    pub walk: Option<SliceWalk>,
    /// the projectile it is
    pub shot: Option<SliceShot>,
    /// its networked tags
    pub nw_tags: Vec<String>,
    /// where the things that its tree makes come out
    pub marks: Vec<SliceMark>,
    /// what the signals of the trees do in it
    pub signals: SliceSignals,
    /// Its live states that no table fills (`component:class`).
    pub unfilled: Vec<String>,
}

/// The slices of the spells, by spell data id (CRC-32 of the lowercase `SpellData` id).
#[derive(Debug, Clone, Default, PartialEq)]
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
                let health = row
                    .health
                    .as_ref()
                    .map(|health| {
                        bytes(&health.state).map(|state| SliceHealth {
                            state,
                            owner_share: health.owner_share,
                            breaks: health.breaks.clone(),
                        })
                    })
                    .transpose()?;
                Ok((
                    (row.parent, spell),
                    SpellSlice {
                        asset,
                        spell_component: row.spell_component,
                        ownership_component: row.ownership_component,
                        position_component: row.position_component,
                        members,
                        health,
                        walk: row.walk,
                        shot: row.shot,
                        nw_tags: row.nw_tags.clone(),
                        marks: row.marks.clone(),
                        signals: row.signals.clone(),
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

    /// the slices of the things that walk
    pub fn walkers(&self) -> impl Iterator<Item = [u8; ASSET_ID_LEN]> + '_ {
        self.by_spell
            .values()
            .filter(|slice| slice.walk.is_some())
            .map(|slice| slice.asset)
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
         "members": [], "nw_tags": ["Spew"], "unfilled": ["1:15"]},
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
            (Some(1), Some(2), None)
        );
        assert_eq!(slice.asset[..2], [0x00, 0x01]);
        assert_eq!(slice.members.len(), 2);
        assert!(slice.nw_tags.is_empty());
        let tagged = table.of(Some(HATCHET), BLAST).expect("slice");
        assert_eq!(tagged.nw_tags, ["Spew"]);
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
