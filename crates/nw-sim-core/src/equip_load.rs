// SPDX-License-Identifier: AGPL-3.0-or-later
//! The equip load category of a character (dodge study 2026-09-20): the weight of its equipped
//! items against its equip load maximum (`javelindata_encumbrancelimits.datasheet`, row
//! `Player`: `EquipLoadBaseMax` 500 and the category ratios in percent, `EquipLoadRatioNormal`
//! 26, `EquipLoadRatioSlow` 46, `EquipLoadRatioOverburdened` 100). The category picks the dodge
//! (`playeractions_dodge.actionlist` `ActionConditionEquipLoadCategory`), and an overburdened
//! character neither sprints nor dodges.

use nw_content::equip_load::{EquipLoadRatios, EquipLoads};
use nw_messages::paperdoll::slot::{
    CHEST, FEET, HANDS, HEAD, LEGS, OFF_HAND_OPTION_1, OFF_HAND_OPTION_3,
};

/// Percent of a whole.
const PERCENT: f32 = 100.0;

/// The paperdoll slots whose items count toward the equip load: the armor and the off hand (a
/// shield only with a weapon that takes one: `FUN_146957d50`). The main-hand weapons do not
/// count (live 2026-11-17: the Musketeer kit's light armor weighs 100.6 and its rapier and musket
/// 95, the Ranger kit's medium armor 178.4 and its spear and bow 120; both clients dodged as
/// their armor, light and medium, and with the weapons the server played the medium and heavy
/// dodges. The tutorial swordsman's heavy armor alone, 268.5, is slow as retail's dodges were).
pub const EQUIP_LOAD_SLOTS: [u32; 7] = [
    HEAD,
    CHEST,
    HANDS,
    LEGS,
    FEET,
    OFF_HAND_OPTION_1,
    OFF_HAND_OPTION_3,
];

/// The equip load category of a character wearing `items` (item ids and their perks), by the
/// worn weights and the player's limits of `loads`; `None` without the player's limits. The
/// server and a client's check both use it.
pub fn category_of<'a>(
    loads: &EquipLoads,
    items: impl IntoIterator<Item = (&'a str, &'a [String])>,
) -> Option<EquipLoad> {
    let limits = EquipLoadLimits::of(loads.limits.as_ref()?);
    // A load of a few hundred.
    #[allow(clippy::cast_possible_truncation)]
    let load = loads.load(items) as f32;
    Some(limits.category(load))
}

/// The equip load category, in the client's order: the paperdoll's category numbers 0 to 3
/// (`FUN_1467f7da0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EquipLoad {
    /// Under the normal ratio: the light roll.
    Fast,
    /// From the normal ratio: the quick step.
    #[default]
    Normal,
    /// From the slow ratio: the heavy quick step.
    Slow,
    /// Over the overburdened ratio: no sprint, no dodge.
    Overburdened,
}

/// The limits of the categories.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EquipLoadLimits {
    /// The equip load maximum (`EquipLoadBaseMax`).
    pub base_max: f32,
    /// Percent of the maximum from which the load is normal (`EquipLoadRatioNormal`).
    pub normal_percent: f32,
    /// Percent from which it is slow (`EquipLoadRatioSlow`).
    pub slow_percent: f32,
    /// Percent from which it is overburdened (`EquipLoadRatioOverburdened`).
    pub overburdened_percent: f32,
}

impl EquipLoadLimits {
    /// The limits of the player's `ratios`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the equip load maximum and ratios are a few hundred"
    )]
    pub const fn of(ratios: &EquipLoadRatios) -> Self {
        Self {
            base_max: ratios.base_max as f32,
            normal_percent: ratios.normal_percent as f32,
            slow_percent: ratios.slow_percent as f32,
            overburdened_percent: ratios.overburdened_percent as f32,
        }
    }

    /// The category of an equip load of `load` (`FUN_1467f7da0`: a load on a ratio is in the higher
    /// category, but only one over the last ratio is overburdened).
    pub fn category(&self, load: f32) -> EquipLoad {
        let from = |percent: f32| self.base_max * percent / PERCENT;
        if load > from(self.overburdened_percent) {
            EquipLoad::Overburdened
        } else if load >= from(self.slow_percent) {
            EquipLoad::Slow
        } else if load >= from(self.normal_percent) {
            EquipLoad::Normal
        } else {
            EquipLoad::Fast
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::equip_load::EquipLoadDamage;

    use super::*;

    #[test]
    fn the_main_hand_weapons_weigh_nothing_in_the_equip_load() {
        use nw_messages::paperdoll::slot::{
            MAIN_HAND_OPTION_1, MAIN_HAND_OPTION_2, MAIN_HAND_OPTION_3,
        };
        for slot in [MAIN_HAND_OPTION_1, MAIN_HAND_OPTION_2, MAIN_HAND_OPTION_3] {
            assert!(!EQUIP_LOAD_SLOTS.contains(&slot), "slot {slot}");
        }
        for slot in [HEAD, CHEST, HANDS, LEGS, FEET] {
            assert!(EQUIP_LOAD_SLOTS.contains(&slot), "armor slot {slot}");
        }
    }

    /// The player row of the retail encumbrance limits.
    const PLAYER: EquipLoadLimits = EquipLoadLimits {
        base_max: 500.0,
        normal_percent: 26.0,
        slow_percent: 46.0,
        overburdened_percent: 100.0,
    };

    #[test]
    fn the_retail_ratios_split_the_loads() {
        assert_eq!(PLAYER.category(0.0), EquipLoad::Fast);
        assert_eq!(PLAYER.category(129.0), EquipLoad::Fast);
        assert_eq!(PLAYER.category(130.0), EquipLoad::Normal);
        assert_eq!(PLAYER.category(229.0), EquipLoad::Normal);
        assert_eq!(PLAYER.category(230.0), EquipLoad::Slow);
        assert_eq!(PLAYER.category(499.0), EquipLoad::Slow);
        assert_eq!(PLAYER.category(500.0), EquipLoad::Slow);
        assert_eq!(PLAYER.category(501.0), EquipLoad::Overburdened);
    }

    #[test]
    fn the_live_starter_kits_armor_is_light_and_medium() {
        // Live 2026-11-17, `WeightOverride` of the armor: the Musketeer kit's light set
        // (15.09, 35.20, 15.09, 20.11, 15.09) and the Ranger kit's medium set (26.76, 62.44,
        // 26.76, 35.68, 26.76). With their weapons (rapier 25 and musket 70, spear 60 and bow 60)
        // they would be medium and heavy, which their clients did not dodge as.
        const LIGHT_SET: f32 = 15.09 + 35.20 + 15.09 + 20.11 + 15.09;
        const MEDIUM_SET: f32 = 26.76 + 62.44 + 26.76 + 35.68 + 26.76;
        assert_eq!(PLAYER.category(LIGHT_SET), EquipLoad::Fast);
        assert_eq!(PLAYER.category(MEDIUM_SET), EquipLoad::Normal);
    }

    /// Live 2026-12-26, medium armor with a longsword and a kite shield: 10 of 10 dodges of the
    /// client were the normal one, the server's slow (records 7565 to 59499).
    #[test]
    fn medium_armor_with_a_kite_shield_is_normal() {
        const WORN: [(&str, f64); 6] = [
            ("head", 26.758),
            ("chest", 62.436),
            ("hands", 26.758),
            ("legs", 35.678),
            ("feet", 26.758),
            ("shield", 54.45),
        ];
        let loads = EquipLoads::new(
            WORN.map(|(item, weight)| (item, Some(weight), None)),
            [],
            Some(EquipLoadRatios {
                base_max: 500.0,
                normal_percent: 26.0,
                slow_percent: 46.0,
                overburdened_percent: 100.0,
                damage_mods: EquipLoadDamage::default(),
            }),
        );
        let category = category_of(&loads, WORN.map(|(item, _)| (item, &[][..])));
        assert_eq!(category, Some(EquipLoad::Normal));
    }

    #[test]
    fn the_tutorial_swordsman_is_slow() {
        // The Swordsman kit's heavy chest, hands, legs and feet (`WeightOverride` 110.56, 47.38,
        // 63.17, 47.38): 268.5, 53.7 %; retail's newchar dodges fit the slow clips.
        const TUTORIAL_LOAD: f32 = 110.56 + 47.38 + 63.17 + 47.38;
        assert_eq!(PLAYER.category(TUTORIAL_LOAD), EquipLoad::Slow);
    }
}
