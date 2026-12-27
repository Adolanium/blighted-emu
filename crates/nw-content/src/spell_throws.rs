// SPDX-License-Identifier: AGPL-3.0-or-later
//! the thrown spells of the mobs ([`SpellThrow`]): a spell whose `RangedAttackProfile` begins with
//! [`MOB_PROFILE`] and whose slice has a flight. its thing is the projectile itself: a wave, an orb,
//! a hatchet.
//!
//! Observed (retail, 1,557 shots of 34 slices in 96 recordings): each is an entity of its own with a
//! projectile state (the waves of Isabella, 1793222322079 unix ms; of the mute seraph,
//! 1792431280031; the sticky hatchets, 1790273673978).

use serde::{Deserialize, Serialize};

use crate::player_abilities::SpellRow;
use crate::player_attacks::Flight;

/// how the profile of a mob's ranged attack begins
pub const MOB_PROFILE: &str = "AI_";

/// where a thrown spell starts, m: to the right of its caster's look, along it, up
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ThrowStart {
    /// from the caster's place, as big as the caster (`m_fireFromCharacterOffset`)
    Character([f32; 3]),
    /// the same for one that leaves a joint on the caster's own place (`Xform`)
    Place([f32; 3]),
    /// from the caster's place, of a joint that the clip moves ([`crate::measured::throws`])
    Joint([f32; 3]),
}

/// a spell that a mob throws
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellThrow {
    /// its flat index in the ranged attack database
    pub attack: u64,
    /// how it flies
    pub flight: Flight,
    /// `m_maxRange`, m: one from [`ThrowStart::Character`] that aims at nobody goes to the ground
    /// this far ahead. Observed (retail): 100 m for a range of 100, 50.2 for 50, 19.6 for 20
    pub range_m: f32,
    /// `m_projectileRadius`, m
    pub radius_m: f32,
    /// it goes through bodies and hits each one time in its box; else it ends on the first body
    pub passes_bodies: bool,
    /// where it starts
    pub start: ThrowStart,
    /// `ProjRotOffsetZ` in radians: how far its way turns from its caster's look
    pub turn_rad: f32,
    /// `ProjRotOffsetX` in radians, up, of one whose ranged attack is a hit scan: that one flies too,
    /// but never aims. It goes along its caster's look. Observed (retail): 44 of 44 waves of the ice
    /// commander at 0 degrees, 57 of 57 of the mindthief at -3, 95 of 95 of Morgaine at -5, though the
    /// clips of the first two say to aim
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unaimed_pitch_rad: Option<f32>,
    /// half its box: to each side, ahead and back, up and down, m (`Radius`, `Length`, `Height`).
    /// Observed (retail): the waves of Isabella and of the mute seraph hit up to their `Radius` to
    /// each side. the two others are Inferred, as [`crate::player_abilities::AheadBox`]
    pub half_box_m: [f32; 3],
    /// its thing names its spell
    pub names_spell: bool,
    /// what opens where it meets a body or the level
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second: Option<SpellRow>,
    /// what it splits into at the end of its flight
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SpellSplit>,
}

/// the shots that a thrown spell splits into at the end of its flight. Observed (retail,
/// `Savage-f7f920487d004b95`): the lightning orb of 1793395067677 split 2,131 ms later into four; the
/// one of 1793395042577 met a wall before its end and did not
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellSplit {
    /// from the end of the flight to the shots, ms
    pub after_ms: u64,
    /// how far each shot turns from the way of the first, rad
    pub turns_rad: Vec<f32>,
    /// the spell of each shot, thrown too
    pub spell: String,
}
