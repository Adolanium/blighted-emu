// SPDX-License-Identifier: AGPL-3.0-or-later
//! The carry weight that worn items add to a player's encumbrance limit: a bag's
//! `ArmorItemDefinitions.Encumbrance` (through its item's `ItemStatsRef`) and its
//! `EncumbrancePerGS` for each gear score point above its item's `MinGearScore`, and each worn
//! perk whose `Affix` row has an `Encumbrance` (`Affix_Bags_WeightAdd` 500, the perk
//! `PerkID_Bags_WeightAdd`), grown by the perk's `ScalingPerGearScore`
//! ([`crate::perk_effects::GearScoreScale`]). Each part is rounded down.
//!
//! **Observed** (106 retail ledgers, the player bag's container state, `bonusMaxEncumbrance`, next
//! to the bags of the own paperdoll): the sum of those parts plus a multiple of 250 (the held
//! effects' and the attribute thresholds' `Encumbrance`, which go up and down by 250 in one
//! session) is the state's value in every ledger. `general-other-01`: `BagAT4` at 525 and at 430
//! and `CRX_MSQ2EG_GuardiansSatchel` (`BagAT5`, `MinGearScore` 560) at 580, each with
//! `PerkID_Bags_WeightAdd`, give 2,750 + 886 + 2,370 + 800 + 3,120 + 936 = 10,862; the state
//! held 11,862.

use std::collections::HashMap;

use crate::Tables;
use crate::perk_effects::GearScoreScale;

/// The carry weight of one item that adds some.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ItemCarry {
    /// `Encumbrance`.
    base: f64,
    /// `EncumbrancePerGS`.
    per_gear_score: f64,
    /// The item's `MinGearScore`.
    min_gear_score: u32,
}

/// The carry weight of one perk that adds some.
#[derive(Debug, Clone, PartialEq)]
struct PerkCarry {
    /// Its affix's `Encumbrance`.
    base: f64,
    /// Its `ScalingPerGearScore`.
    scale: GearScoreScale,
}

/// The items and perks that add carry weight, by lowercase id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CarryBonuses {
    items: HashMap<String, ItemCarry>,
    perks: HashMap<String, PerkCarry>,
}

impl CarryBonuses {
    /// The carry weights of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        let stats: HashMap<String, (f64, f64)> = tables
            .armor_item_definitions
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let base = row.encumbrance.filter(|value| *value > 0)?;
                #[allow(clippy::cast_precision_loss, reason = "weights of a few thousand")]
                let carry = (
                    base as f64,
                    row.encumbrance_per_gs.unwrap_or_default() as f64,
                );
                Some((row.weapon_id.to_lowercase(), carry))
            })
            .collect();
        let items = tables
            .master_item_definitions
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let (base, per_gear_score) =
                    *stats.get(&row.item_stats_ref.as_deref()?.to_lowercase())?;
                let carry = ItemCarry {
                    base,
                    per_gear_score,
                    min_gear_score: row
                        .min_gear_score
                        .and_then(|score| u32::try_from(score).ok())
                        .unwrap_or_default(),
                };
                Some((row.item_id.to_lowercase(), carry))
            })
            .collect();
        let affixes: HashMap<String, f64> = tables
            .affix_stat_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let base = row.encumbrance.filter(|value| *value > 0.0)?;
                Some((row.status_id.to_lowercase(), base))
            })
            .collect();
        let perks = tables
            .perk_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let base = *affixes.get(&row.affix.as_deref()?.to_lowercase())?;
                let carry = PerkCarry {
                    base,
                    scale: GearScoreScale::of_cell(row.scaling_per_gear_score.as_deref()),
                };
                Some((row.perk_id.to_lowercase(), carry))
            })
            .collect();
        Self { items, perks }
    }

    /// The carry weight item `item_id` (any case) of gear score `gear_score` adds with its perks
    /// `perks` (perk ids, any case).
    pub fn of_item<'a>(
        &self,
        item_id: &str,
        gear_score: u32,
        perks: impl IntoIterator<Item = &'a str>,
    ) -> u32 {
        let item = self.items.get(&item_id.to_lowercase()).map_or(0, |carry| {
            let above = gear_score.saturating_sub(carry.min_gear_score);
            whole(carry.base + carry.per_gear_score * f64::from(above))
        });
        perks.into_iter().fold(item, |sum, perk| {
            let carry = self.perks.get(&perk.to_lowercase()).map_or(0, |carry| {
                whole(carry.base * carry.scale.potency(gear_score))
            });
            sum.saturating_add(carry)
        })
    }
}

/// `weight` rounded down, none below 0.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "weights of a few thousand, floored and clamped at 0"
)]
pub(crate) fn whole(weight: f64) -> u32 {
    weight.max(0.0).floor() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The retail bag bonus of `general-other-01` (module notes).
    const RETAIL_BONUS: u32 = 11_862;
    /// The part of it from the player's effects and attributes: four steps of 250.
    const RETAIL_OTHER: u32 = 1_000;
    const WEIGHT_ADD: &str = "PerkID_Bags_WeightAdd";
    const LUCK: &str = "PerkID_Common_Luck";

    #[test]
    fn the_retail_bags_and_their_weight_perks_give_the_retail_bonus() {
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let carry = CarryBonuses::from_tables(&bundle.tables);
        assert_eq!(
            carry.of_item("BagAT4", 525, [WEIGHT_ADD, LUCK]),
            2_750 + 886
        );
        assert_eq!(
            carry.of_item("BagAT4", 430, [WEIGHT_ADD, LUCK]),
            2_370 + 800
        );
        assert_eq!(
            carry.of_item("CRX_MSQ2EG_GuardiansSatchel", 580, [WEIGHT_ADD, LUCK]),
            3_120 + 936
        );
        let bags = [
            ("BagAT4", 525),
            ("BagAT4", 430),
            ("CRX_MSQ2EG_GuardiansSatchel", 580),
        ];
        let total: u32 = bags
            .iter()
            .map(|(bag, score)| carry.of_item(bag, *score, [WEIGHT_ADD, LUCK]))
            .sum();
        assert_eq!(total + RETAIL_OTHER, RETAIL_BONUS);
    }

    #[test]
    fn an_item_without_carry_weight_adds_none_and_a_low_gear_score_adds_only_the_base() {
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let carry = CarryBonuses::from_tables(&bundle.tables);
        assert_eq!(carry.of_item("FlintT1", 600, [LUCK]), 0);
        assert_eq!(
            carry.of_item("bagat4", 300, []),
            2_250,
            "below its MinGearScore"
        );
    }
}
