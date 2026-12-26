// SPDX-License-Identifier: AGPL-3.0-or-later
//! The rows of the war fort table as its file holds them ([`super::WarForts::parse`] reads them,
//! `content-tool war-forts` writes them). Ids and facets are hex text.

#![allow(
    missing_docs,
    reason = "a field is the field of the same name of the type its row makes"
)]

use serde::{Deserialize, Serialize};

/// The table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TableFile {
    pub forts: Vec<FortRow>,
    #[serde(default)]
    pub turret_kinds: Vec<KindRow>,
    #[serde(default)]
    pub structure_kinds: Vec<StructureKindRow>,
    #[serde(default)]
    pub level_droppers: Vec<LevelDropperRow>,
    #[serde(default)]
    pub encounter_turrets: Vec<StructureRow>,
}

/// [`super::LevelDropper`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LevelDropperRow {
    pub capital: String,
    pub structure: StructureRow,
    pub kind: StructureKindRow,
}

/// [`super::FortStructure`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StructureRow {
    pub asset: String,
    /// `None`: the sim names the entity when it makes it.
    #[serde(default)]
    pub gde_ref: Option<String>,
    #[serde(default)]
    pub place: [f32; 3],
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub side: Option<u8>,
    pub card_component: u64,
    #[serde(default)]
    pub turret_component: Option<u64>,
    pub interact_component: Option<u64>,
    pub spawner_component: Option<u64>,
    pub ownership_component: Option<u64>,
    #[serde(default)]
    pub generator_component: Option<u64>,
    #[serde(default)]
    pub container_component: Option<u64>,
    pub members: Vec<String>,
    #[serde(default)]
    pub major: Option<u32>,
    #[serde(default)]
    pub upgrade: Option<u8>,
    #[serde(default)]
    pub required_level: u8,
    #[serde(default)]
    pub levels: Vec<String>,
    #[serde(default)]
    pub condition: u32,
    #[serde(default)]
    pub lanes: u8,
}

/// [`super::StructureKind`], without its role and tier (its slice names them).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StructureKindRow {
    pub asset: String,
    pub slice: String,
    pub template: Option<StructureRow>,
    #[serde(default)]
    pub trigger: Option<FacetRow>,
    #[serde(default)]
    pub use_timers: Option<Vec<TimerRow>>,
    #[serde(default)]
    pub drop: Option<DropRow>,
    #[serde(default)]
    pub area: Option<AreaRow>,
    #[serde(default)]
    pub use_interact: Option<u64>,
    #[serde(default)]
    pub gate: Option<GateRow>,
    #[serde(default)]
    pub weapon: Option<WeaponRow>,
}

/// [`super::SiegeWeaponRule`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WeaponRow {
    pub kind: u32,
    pub xor: String,
}

/// [`super::GateParts`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GateRow {
    pub physical_radius_m: Option<f32>,
    pub repair_delay: Option<TimerRow>,
    #[serde(default)]
    pub door_interact: Option<u64>,
}

/// [`super::SiegeTimer`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TimerRow {
    pub component: u64,
    pub delay_s: f32,
    pub on_open: bool,
}

/// [`super::AreaDamage`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DamageRow {
    pub table: String,
    pub row: String,
    pub base_damage: u32,
    pub rate_s: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_s: Option<f32>,
}

/// [`super::SiegeArea`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AreaRow {
    pub asset: String,
    pub ownership_component: Option<u64>,
    pub position_component: Option<u64>,
    pub timers: Vec<TimerRow>,
    pub radius_m: Option<f32>,
    pub once: bool,
    pub damage: Option<DamageRow>,
    pub effects: Vec<String>,
}

/// [`super::SiegeDrop`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DropRow {
    pub projectile: ProjectileRow,
    pub ownership_component: Option<u64>,
    pub gravity_mps2: f32,
    pub spawner_facet: FacetRow,
    pub pour: TimerRow,
}

/// [`super::FacetRule`], each part as big-endian hex.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FacetRow {
    pub xor: String,
    pub component: String,
}

/// [`super::TurretProjectile`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectileRow {
    pub asset: String,
    pub component: u64,
    pub ranged_attack: u64,
    pub damage_table_crc: u32,
    pub row_index: u16,
}

/// [`super::TurretKind`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KindRow {
    pub asset: String,
    pub slice: String,
    pub hold_to_fire: bool,
    pub repeat_fire_delay_s: f32,
    pub fire_speed_mps: f32,
    pub yaw_max_deg: f32,
    pub pitch_min_deg: f32,
    pub pitch_max_deg: f32,
    pub heat_capacity: f32,
    pub heat_gain_per_s: f32,
    pub heat_loss_per_s: f32,
    pub heat_loss_delay_s: f32,
    pub fire_cooldown_s: f32,
    pub gravity_mps2: f32,
    pub uses_ammo: bool,
    pub max_ammo: u16,
    #[serde(default)]
    pub ammo_refill: Option<u16>,
    pub repair_health: f32,
    pub damage_table: String,
    pub damage_row: String,
    pub range_m: f32,
    pub radius_m: f32,
    pub turret_facet: FacetRow,
    pub spawner_facet: FacetRow,
    pub projectile: Option<ProjectileRow>,
    #[serde(default)]
    pub area: Option<AreaRow>,
    #[serde(default)]
    pub ammo_effect: Option<String>,
    #[serde(default)]
    pub weapon: Option<WeaponRow>,
}

/// [`super::WarFort`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FortRow {
    pub territory: u16,
    pub frame: [f32; 4],
    pub arrivals: Vec<ArrivalRow>,
    pub siege: SiegeRow,
    pub points: Vec<PointRow>,
    #[serde(default)]
    pub structures: Vec<StructureRow>,
}

/// [`super::Arrival`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ArrivalRow {
    pub side: u8,
    pub position: [f32; 3],
}

/// [`super::SiegeEntity`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SiegeRow {
    pub asset: String,
    /// `None`: the sim names the entity when it makes it.
    #[serde(default)]
    pub gde_ref: Option<String>,
    pub card_component: u64,
    pub state_component: u64,
}

/// [`super::FortPoint`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PointRow {
    pub number: u32,
    pub asset: String,
    /// `None`: the sim names the entity when it makes it.
    #[serde(default)]
    pub gde_ref: Option<String>,
    pub facet: FacetRow,
    pub place: [f32; 3],
    pub kind: u8,
    pub position: String,
    pub card_component: u64,
    pub position_component: u64,
    pub ownership_component: u64,
    pub point_component: u64,
}
