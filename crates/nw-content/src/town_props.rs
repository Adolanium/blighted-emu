// SPDX-License-Identifier: AGPL-3.0-or-later
//! The props of the settlements and forts that the retail server spawns (empty towns study,
//! 2026-11-10): station buildings, the trading post building, lanterns, torches, fireplaces
//! and house plots. None is a level object for the client: retail sends each one a spawn card
//! with its slice asset and its place, and a client that gets no card shows nothing there
//! (live 2026-11-10: no trading post in Prydwen, and towns that looked empty).
//!
//! `content-tool town-stations` makes the table from the game paks: one row per spawner that
//! spawns such a slice, with its level, its slice asset, its place and the first states of the
//! slice's components. A prop that hangs under one tier of a crafting station names that
//! station ([`PropStation`]): it stands only while the station shows that tier.
//!
//! The open world's encounter roots (encounter states note, 2026-11-10) use the same table
//! form in their own file ([`crate::layout::ENCOUNTER_ROOTS`]): one row per encounter slice,
//! with its slice path and the usual states of its root group; so do their start objects
//! ([`crate::layout::ENCOUNTER_OBJECTS`]).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::layout::{BuildFile, ContentLayout};
use crate::slice_signals::{SliceSignals, StageSignals};
use crate::spell_slices::SliceMark;

/// The bytes of an asset id.
pub const ASSET_ID_LEN: usize = 16;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum TownPropsError {
    /// The file cannot be read.
    #[error("town props table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("town props table: {0}")]
    Json(#[from] serde_json::Error),
    /// A prop's hex does not read.
    #[error("town props table: prop {index}: {source}")]
    Hex {
        /// The prop's place in the file.
        index: usize,
        /// Why.
        source: hex::FromHexError,
    },
    /// A prop's asset id is not 16 bytes.
    #[error("town props table: prop {index}: an asset id of {len} bytes")]
    AssetLen {
        /// The prop's place in the file.
        index: usize,
        /// The bytes it has.
        len: usize,
    },
}

/// The table file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TownPropsFile {
    /// The props.
    pub props: Vec<TownPropRow>,
    /// the creatures whose own triggers do something on the server
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub creatures: Vec<CreatureSignals>,
    /// what gathering a level object brings out
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gathered: Vec<GatheredSpawn>,
}

/// a prop that stands from the gather of a level object until that object grows back: the lore
/// page of a beast glyph lock. its row of the table is the one of `slice`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatheredSpawn {
    /// the capital of the gathered object
    pub capital: u64,
    /// the pak path of the prop's slice
    pub slice: String,
    /// where the prop stands
    pub at: [f32; 3],
    /// its turn, a quaternion x, y, z, w
    pub turn: [f32; 4],
}

/// what the triggers of a creature do in its own slice, as its tree or its moves run them
/// (`TriggerEntity`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreatureSignals {
    /// the asset of its slice
    #[serde(with = "hex::serde")]
    pub asset: [u8; ASSET_ID_LEN],
    /// the pak path of its slice
    pub slice: String,
    /// what they do
    pub signals: SliceSignals,
}

/// One row of the table file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TownPropRow {
    /// The folder of its level; `None` in a table that names slices, not places.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// The slice asset's id, as hex.
    pub asset: String,
    /// Its slice's pak path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<String>,
    /// The station tier it hangs under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub station: Option<PropStation>,
    /// Its states, each as the hex of one bundle member.
    pub members: Vec<String>,
    /// The title of the lore note that a player reads on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lore_title: Option<String>,
    /// The networked tags of its slice (`NWTagComponent`), by which the trees of the mobs find it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nw_tags: Vec<String>,
    /// where the tagged entity stands off the slice's middle, metres; none for one at the middle
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_off: Option<[f32; 3]>,
    /// what the signals of the trees do in its slice
    #[serde(default, skip_serializing_if = "SliceSignals::is_empty")]
    pub signals: SliceSignals,
    /// what the slice of an encounter brings for its stages
    #[serde(default, skip_serializing_if = "StageSignals::is_empty")]
    pub stages: StageSignals,
    /// the places where its tree spawns
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<SliceMark>,
}

/// The crafting station, at one tier, whose slice spawns a prop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropStation {
    /// The territory of the station's settlement.
    pub territory: u16,
    /// The station's upgrade.
    pub upgrade: u8,
    /// The tier of the station type it shows.
    pub tier: u8,
}

/// One prop: its slice asset and the states of its spawn group, each as the bytes of one
/// bundle member (component, class, body).
#[derive(Debug, Clone, PartialEq)]
pub struct TownProp {
    /// The slice asset's id.
    pub asset: [u8; ASSET_ID_LEN],
    /// Its states.
    pub members: Vec<Vec<u8>>,
    /// Its slice's pak path, when the table names it.
    pub slice: Option<String>,
    /// The folder of its level, when the table names places.
    pub level: Option<String>,
    /// The station tier it hangs under; `None` for a prop that always stands.
    pub station: Option<PropStation>,
    /// The title of the lore note that a player reads on it.
    pub lore_title: Option<String>,
    /// The networked tags of its slice.
    pub nw_tags: Vec<String>,
    /// where the tagged entity stands off the slice's middle, metres
    pub tag_off: Option<[f32; 3]>,
    /// what the signals of the trees do in its slice
    pub signals: SliceSignals,
    /// what the slice of an encounter brings for its stages
    pub stages: StageSignals,
    /// the places where its tree spawns
    pub marks: Vec<SliceMark>,
}

/// The props of a level.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TownProps {
    props: Vec<TownProp>,
    creatures: Vec<CreatureSignals>,
    gathered: Vec<GatheredSpawn>,
}

impl TownProps {
    /// The table of file `file` of `layout`: the town props ([`crate::layout::TOWN_PROPS`]) or
    /// a file of the same form (the encounter roots and start objects).
    ///
    /// # Errors
    ///
    /// Returns [`TownPropsError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout, file: BuildFile) -> Result<Self, TownPropsError> {
        let path = layout.file(file);
        let text =
            std::fs::read_to_string(&path).map_err(|source| TownPropsError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`TownPropsError`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, TownPropsError> {
        let file: TownPropsFile = serde_json::from_str(text)?;
        let props = file
            .props
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let bytes = |text: &str| {
                    hex::decode(text).map_err(|source| TownPropsError::Hex { index, source })
                };
                let asset = bytes(&row.asset)?;
                let asset = <[u8; ASSET_ID_LEN]>::try_from(asset.as_slice()).map_err(|_| {
                    TownPropsError::AssetLen {
                        index,
                        len: asset.len(),
                    }
                })?;
                let members = row
                    .members
                    .iter()
                    .map(|member| bytes(member))
                    .collect::<Result<_, _>>()?;
                Ok(TownProp {
                    asset,
                    members,
                    slice: row.slice.clone(),
                    level: row.level.clone(),
                    station: row.station,
                    lore_title: row.lore_title.clone(),
                    nw_tags: row.nw_tags.clone(),
                    tag_off: row.tag_off,
                    signals: row.signals.clone(),
                    stages: row.stages.clone(),
                    marks: row.marks.clone(),
                })
            })
            .collect::<Result<_, TownPropsError>>()?;
        Ok(Self {
            props,
            creatures: file.creatures,
            gathered: file.gathered,
        })
    }

    /// the creatures whose own triggers do something on the server
    pub fn creatures(&self) -> &[CreatureSignals] {
        &self.creatures
    }

    /// what gathering a level object brings out
    pub fn gathered(&self) -> &[GatheredSpawn] {
        &self.gathered
    }

    /// Its props of the level whose folder is `level`.
    #[must_use]
    pub fn of_level(mut self, level: &str) -> Self {
        self.props
            .retain(|prop| prop.level.as_deref() == Some(level));
        self
    }

    /// The props.
    pub fn iter(&self) -> impl Iterator<Item = &TownProp> {
        self.props.iter()
    }

    /// How many props it holds.
    pub const fn len(&self) -> usize {
        self.props.len()
    }

    /// Whether it holds no prop.
    pub const fn is_empty(&self) -> bool {
        self.props.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Prydwen trading post building of the retail captures.
    const TABLE: &str = r#"{"props": [{
        "asset": "8ef76855695d54529c2cb3e727280bbf",
        "slice": "slices/structures/crafting/trading/craftingstation_t5_tradingpost_complete.dynamicslice",
        "members": ["010d010345e5aba94569fb6d19c803986b"],
        "cards": 74
    }]}"#;

    #[test]
    fn a_prop_reads_with_its_asset_and_states() {
        let table = TownProps::parse(TABLE).expect("table");
        assert_eq!(table.len(), 1);
        let prop = table.iter().next().expect("prop");
        assert_eq!(prop.asset[..2], [0x8e, 0xf7]);
        assert_eq!(
            prop.members,
            [hex::decode("010d010345e5aba94569fb6d19c803986b").expect("hex")]
        );
    }

    #[test]
    fn what_a_gather_brings_reads_with_its_place() {
        let table = TownProps::parse(
            r#"{"props": [], "gathered": [{
                "capital": 14157994039341050835,
                "slice": "slices/pois/lore_page_alt.dynamicslice",
                "at": [9100.8, 5123.7, 149.6],
                "turn": [0.0, 0.0, 0.6, 0.8]
            }]}"#,
        )
        .expect("table");
        let brought = &table.gathered()[0];
        assert_eq!(brought.capital, 14_157_994_039_341_050_835);
        assert_eq!(brought.turn, [0.0, 0.0, 0.6, 0.8]);
    }

    #[test]
    fn a_creature_reads_with_what_its_own_triggers_do() {
        let table = TownProps::parse(
            r#"{"props": [], "creatures": [{
                "asset": "8ef76855695d54529c2cb3e727280bbf",
                "slice": "slices/characters/ai_fl_adiana_shadow.dynamicslice",
                "signals": {"named": [{
                    "name": "DeathTrigger", "child": 1, "component": 2,
                    "deeds": {"gone_ms": 1500}
                }]}
            }]}"#,
        )
        .expect("table");
        let [shadow] = table.creatures() else {
            panic!("one creature");
        };
        let mut goes = shadow.signals.named("deathtrigger");
        assert_eq!(goes.next().and_then(|own| own.deeds.gone_ms), Some(1_500));
    }

    #[test]
    fn a_level_keeps_its_own_props() {
        let row = |level: &str| {
            format!(
                r#"{{"level": "{level}", "asset": "8ef76855695d54529c2cb3e727280bbf", "members": []}}"#
            )
        };
        let table = format!(r#"{{"props": [{}, {}]}}"#, row("town"), row("cave"));
        let props = TownProps::parse(&table).expect("table").of_level("cave");
        let levels: Vec<_> = props.iter().map(|prop| prop.level.as_deref()).collect();
        assert_eq!(levels, [Some("cave")]);
    }

    #[test]
    fn a_bad_asset_or_hex_is_an_error() {
        let short = r#"{"props": [{"asset": "8ef7", "members": []}]}"#;
        assert!(matches!(
            TownProps::parse(short),
            Err(TownPropsError::AssetLen { index: 0, len: 2 })
        ));
        let bad = r#"{"props": [{"asset": "zz", "members": []}]}"#;
        assert!(matches!(
            TownProps::parse(bad),
            Err(TownPropsError::Hex { index: 0, .. })
        ));
    }
}
