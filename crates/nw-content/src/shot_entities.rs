// SPDX-License-Identifier: AGPL-3.0-or-later
//! The projectile entity the retail server spawns for a player's shot (projectile study,
//! 2026-11-11: 203,948 projectiles of 670 retail ledgers). Each shot of a bow, a musket, a
//! staff, a gauntlet or a thrown weapon is a new entity: a card of the projectile's slice and
//! one projectile state (class 16) on the slice's own component number. The shooter's client
//! gets the same entity as every other client. Without it no player sees a shot fly.
//!
//! The table file (`content-tool shot-entities`) holds one entry per spell that fires a
//! projectile, and one per damage row and attack of the weapons' own clips: the slice asset, the component of the projectile state, the flat index of the
//! ranged attack in the ranged attack database, the row's index in the damage table, whether
//! the card names the weapon's effect, and the slice's speed and lifetimes. A damage row of a hit
//! scan has no entity here. An ability of the shooter can put another attack or damage row in a
//! shot's place: each such shot is a [`ShotVariantRow`] of its entry.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, SHOT_ENTITIES};
use crate::town_props::ASSET_ID_LEN;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum ShotEntitiesError {
    /// The file cannot be read.
    #[error("shot entity table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("shot entity table: {0}")]
    Json(#[from] serde_json::Error),
    /// A row's asset id is not 16 bytes of hex.
    #[error("shot entity table: damage row {damage_row}: a bad asset id")]
    Asset {
        /// The damage row.
        damage_row: String,
    },
}

/// The table's file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShotEntityFile {
    /// One row per spell, and per damage row and attack of the weapons' clips.
    pub shots: Vec<ShotEntityRow>,
}

/// One row of the table's file ([`ShotEntity`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShotEntityRow {
    /// The spell that fires the shot; `None` for the shot of a weapon's own clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spell: Option<String>,
    /// The damage row a shot hits with.
    pub damage_row: String,
    /// Its place in the player damage table.
    pub row_index: u16,
    /// The projectile slice asset's id (hex).
    pub asset: String,
    /// The component of the projectile state.
    pub component: u64,
    /// The component of the position.
    pub position_component: Option<u64>,
    /// The flat index of the attack in the ranged attack database.
    pub ranged_attack: u64,
    /// The card names the weapon's damage effect.
    pub weapon_effect: bool,
    /// The start speed, m/s.
    pub base_speed_mps: f32,
    /// How long it flies, s.
    pub flying_lifetime_s: f32,
    /// How long it stays where it hit, s.
    pub stuck_lifetime_s: f32,
    /// What the shot is with an ability that changes it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<ShotVariantRow>,
}

/// A shot as an ability of its shooter changes it: its slice, speed and lifetimes stay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShotVariantRow {
    /// The attack put in its attack's place (`RangedAttackNameOverride`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack: Option<String>,
    /// The damage row put in its row's place (`DamageTableRowOverride`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_row: Option<String>,
    /// The place of its damage row in the player damage table.
    pub row_index: u16,
    /// The flat index of its attack in the ranged attack database.
    pub ranged_attack: u64,
    /// The card names the weapon's damage effect.
    pub weapon_effect: bool,
}

/// What the shooter's abilities put in a shot's place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShotChange<'a> {
    /// The attack (`RangedAttackNameOverride`).
    pub attack: Option<&'a str>,
    /// The damage row (`DamageTableRowOverride`).
    pub damage_row: Option<&'a str>,
}

impl ShotVariantRow {
    /// Whether it is the shot `change` makes (names in any case).
    fn is_of(&self, change: ShotChange<'_>) -> bool {
        let same = |own: &Option<String>, other: Option<&str>| match (own, other) {
            (Some(own), Some(other)) => own.eq_ignore_ascii_case(other),
            (None, None) => true,
            _ => false,
        };
        same(&self.attack, change.attack) && same(&self.damage_row, change.damage_row)
    }
}

/// The entity of the shots of one source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShotEntity {
    /// `damageTableRowIndex`: the row's place in the player damage table.
    pub row_index: u16,
    /// The projectile slice asset's id.
    pub asset: [u8; ASSET_ID_LEN],
    /// The component of its projectile state.
    pub component: u64,
    /// The component of its position, when its spawn group holds one (the ice gauntlet's
    /// heavy bolt).
    pub position_component: Option<u64>,
    /// `rangedAttackIndex`: the flat index of its attack in the ranged attack database.
    pub ranged_attack: u64,
    /// Its card names the weapon's damage effect (`weaponEffectCRC`: a bow, a musket, a thrown
    /// weapon).
    pub weapon_effect: bool,
    /// The length of its spawn velocity, m/s.
    pub base_speed_mps: f32,
    /// `m_flyingLifetime`: how long it flies when it hits nothing, s.
    pub flying_lifetime_s: f32,
    /// `m_stuckLifetime`: how long it stays where it hit, s.
    pub stuck_lifetime_s: f32,
}

/// What fired a shot: it picks the shot's entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotSource<'a> {
    /// The spell of this id.
    Spell(&'a str),
    /// A clip of the weapon: its damage row and its attack's flat index in the ranged attack
    /// database.
    Clip(&'a str, u64),
}

/// The shot entities, by what fires them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShotEntities {
    /// By lowercase spell id.
    by_spell: HashMap<String, Shots>,
    /// By lowercase damage row and attack index.
    by_clip: HashMap<(String, u64), Shots>,
}

/// The entity of a source's plain shots, and its shots with an ability that changes them.
type Shots = (ShotEntity, Vec<ShotVariantRow>);

impl ShotEntities {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`ShotEntitiesError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout) -> Result<Self, ShotEntitiesError> {
        let path = layout.file(SHOT_ENTITIES);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| ShotEntitiesError::Io { path, source })?;
        Self::parse(&text)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`ShotEntitiesError`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, ShotEntitiesError> {
        let file: ShotEntityFile = serde_json::from_str(text)?;
        let mut table = Self::default();
        for row in file.shots {
            let asset = hex::decode(&row.asset)
                .ok()
                .and_then(|bytes| <[u8; ASSET_ID_LEN]>::try_from(bytes.as_slice()).ok())
                .ok_or_else(|| ShotEntitiesError::Asset {
                    damage_row: row.damage_row.clone(),
                })?;
            let entity = ShotEntity {
                row_index: row.row_index,
                asset,
                component: row.component,
                position_component: row.position_component,
                ranged_attack: row.ranged_attack,
                weapon_effect: row.weapon_effect,
                base_speed_mps: row.base_speed_mps,
                flying_lifetime_s: row.flying_lifetime_s,
                stuck_lifetime_s: row.stuck_lifetime_s,
            };
            match row.spell {
                Some(spell) => table
                    .by_spell
                    .insert(spell.to_lowercase(), (entity, row.variants)),
                None => table.by_clip.insert(
                    (row.damage_row.to_lowercase(), row.ranged_attack),
                    (entity, row.variants),
                ),
            };
        }
        Ok(table)
    }

    /// The entity of the shots that `source` fires, as `change` makes them (names in any case);
    /// a change the table does not know leaves the plain shot.
    pub fn of(&self, source: ShotSource<'_>, change: ShotChange<'_>) -> Option<ShotEntity> {
        let (plain, variants) = match source {
            ShotSource::Spell(spell) => self.by_spell.get(&spell.to_lowercase()),
            ShotSource::Clip(damage_row, attack) => {
                self.by_clip.get(&(damage_row.to_lowercase(), attack))
            }
        }?;
        let variant = variants.iter().find(|variant| variant.is_of(change));
        Some(variant.map_or(*plain, |variant| ShotEntity {
            row_index: variant.row_index,
            ranged_attack: variant.ranged_attack,
            weapon_effect: variant.weapon_effect,
            ..*plain
        }))
    }

    /// How many shots it holds.
    pub fn len(&self) -> usize {
        self.by_spell.len() + self.by_clip.len()
    }

    /// Whether it holds no shot.
    pub fn is_empty(&self) -> bool {
        self.by_spell.is_empty() && self.by_clip.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clip's arrow and a spell's bolt with the same damage row and attack.
    const TABLE: &str = r#"{
        "shots": [
            {"damage_row": "Arrow_Row", "row_index": 178,
             "asset": "62020140260a501ba88c5f0f781b76e4", "component": 1,
             "position_component": null, "ranged_attack": 250, "weapon_effect": true,
             "base_speed_mps": 100.0, "flying_lifetime_s": 10.0, "stuck_lifetime_s": 8.0,
             "variants": [{"damage_row": "Arrow_Knockback", "row_index": 175,
                           "ranged_attack": 250, "weapon_effect": false},
                          {"attack": "Far", "damage_row": "Arrow_Knockback", "row_index": 175,
                           "ranged_attack": 251, "weapon_effect": false}]},
            {"spell": "Bolt_Spell", "damage_row": "Arrow_Row", "row_index": 178,
             "asset": "000102030405060708090a0b0c0d0e0f", "component": 2,
             "position_component": 1, "ranged_attack": 250, "weapon_effect": false,
             "base_speed_mps": 50.0, "flying_lifetime_s": 5.0, "stuck_lifetime_s": 1.0}
        ]
    }"#;

    #[test]
    fn a_shot_entity_is_found_by_what_fires_it_in_any_case() {
        let table = ShotEntities::parse(TABLE).expect("table");
        assert_eq!(table.len(), 2);
        let arrow = table
            .of(ShotSource::Clip("arrow_row", 250), ShotChange::default())
            .expect("the arrow");
        assert_eq!((arrow.row_index, arrow.component), (178, 1));
        assert!(arrow.weapon_effect);
        let bolt = table
            .of(ShotSource::Spell("bolt_spell"), ShotChange::default())
            .expect("the bolt");
        assert_eq!((bolt.row_index, bolt.component), (178, 2));
        assert_eq!(
            table.of(ShotSource::Clip("arrow_row", 251), ShotChange::default()),
            None
        );
    }

    #[test]
    fn an_ability_changes_the_row_and_the_attack_of_a_shot() {
        let table = ShotEntities::parse(TABLE).expect("table");
        let shot = |attack, damage_row| {
            let change = ShotChange { attack, damage_row };
            let shot = table
                .of(ShotSource::Clip("Arrow_Row", 250), change)
                .expect("the arrow");
            assert_eq!((shot.component, shot.base_speed_mps), (1, 100.0));
            (shot.row_index, shot.ranged_attack, shot.weapon_effect)
        };
        assert_eq!(shot(None, Some("arrow_knockback")), (175, 250, false));
        assert_eq!(
            shot(Some("far"), Some("Arrow_Knockback")),
            (175, 251, false)
        );
        assert_eq!(
            shot(Some("Far"), None),
            (178, 250, true),
            "not in the table"
        );
    }

    #[test]
    fn a_bad_asset_id_is_an_error() {
        let bad = TABLE.replace("62020140260a501ba88c5f0f781b76e4", "6202");
        assert!(matches!(
            ShotEntities::parse(&bad),
            Err(ShotEntitiesError::Asset { .. })
        ));
    }
}
