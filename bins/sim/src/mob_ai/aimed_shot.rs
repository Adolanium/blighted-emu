// SPDX-License-Identifier: AGPL-3.0-or-later
//! When a mob takes a shot at its target: only while the target is inside its combat vision
//! (`m_combatVisionProfile`). A shot it began still flies when the target leaves meanwhile.
//!
//! Observed (hits on the recording player in the retail ledgers): the attacks of the mobs with
//! 30 m of combat vision land at most 39.2 m away, those of a 25 m rifleman 30.3 m, those of
//! the 60 and 70 m riflemen 35.2 and 41.4 m. A 30 m pistoleer hit a rider 34.7 m away and never
//! again, up to 100 m. The metres past the vision are what a player covers during one shot
//! (Inferred). Without the limit an undead pistoleer hit a rider 97.6 m away (live 2026-12-23
//! 22:08:49).

use nw_ai::data::CageAction;

use super::{MobAi, PARAM_TRUE, param_of};

/// Whether `action` shoots or casts at the target: a ranged clip, or a spell clip that aims at
/// it (`AIAimAtTarget`).
pub(super) fn aims_at_target(ai: &MobAi, action: &CageAction) -> bool {
    action
        .variants
        .iter()
        .chain(&action.weapon_variants)
        .flat_map(|variant| &variant.windows)
        .any(|window| {
            let kind = Some(window.kind);
            kind == ai.names.ranged_clip
                || (kind == ai.names.cast_clip
                    && param_of(window, ai.names.aim_at_target)
                        .is_some_and(|value| ai.name(value).trim() == PARAM_TRUE))
        })
}
