// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tiers of the unique items (`MasterItemDefinitions.IsUniqueItem`): a player holds one tier
//! of a unique item family, and a higher tier given replaces the lower ones it holds. A family
//! is one `ItemClass`, ordered by `Tier` (build 25810808: the five `Darkness_AzothStaff_T1` to
//! `T5` share `Weapon+EquippableTool+Axe+AzothStaff+Named`; `Omega_AzothStaff_T5` and
//! `MSQ_Heartgem_V2` are each alone in their class).
//!
//! Observed: the reward bundle of a staff tier takes the worn lower tier off the player in the
//! same state as the new tier enters the bag (retail `99b_msq_10_cleansefort` 590.515 s: the
//! hidden paperdoll slot 2 that held item 136 is emptied, sync reason 5, while item 137 enters
//! bag slot 36, sync reason 20, and the `AzothStaff` categorical rank goes from 1 to 2;
//! `99e_msq_09_themotherwell` 418.378 s: the same with items 138 and 139). Inferred from
//! `IsUniqueItem`: a lower tier in the bag goes as well.

use std::collections::HashMap;

use crate::Tables;

/// One unique item: its family and its tier.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UniqueTier {
    /// The `ItemId` as the row names it.
    item_id: String,
    /// The `ItemClass`: its family.
    family: String,
    /// The `Tier`.
    tier: i64,
}

/// The unique items by lowercase item id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UniqueTiers {
    by_item: HashMap<String, UniqueTier>,
}

impl UniqueTiers {
    /// The unique items `rows` (item id, item class, tier).
    pub fn new<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str, i64)>) -> Self {
        let by_item = rows
            .into_iter()
            .map(|(item_id, family, tier)| {
                (
                    item_id.to_lowercase(),
                    UniqueTier {
                        item_id: item_id.to_owned(),
                        family: family.to_owned(),
                        tier,
                    },
                )
            })
            .collect();
        Self { by_item }
    }

    /// The unique items of `tables`. A row without a class or a tier is in no family.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::new(
            tables
                .master_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| row.is_unique_item.is_some_and(|unique| unique != 0))
                .filter_map(|row| {
                    Some((row.item_id.as_str(), row.item_class.as_deref()?, row.tier?))
                }),
        )
    }

    /// The item ids of the lower tiers of `item_id`'s family: the items it replaces when a
    /// player gets it (none for an item that is not unique).
    pub fn replaced_by(&self, item_id: &str) -> Vec<&str> {
        let Some(given) = self.by_item.get(&item_id.to_lowercase()) else {
            return Vec::new();
        };
        self.by_item
            .values()
            .filter(|other| other.family == given.family && other.tier < given.tier)
            .map(|other| other.item_id.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAFF_CLASS: &str = "Weapon+EquippableTool+Axe+AzothStaff+Named";
    const OTHER_CLASS: &str = "Weapon+EquippableTool+Axe+AzothStaff";

    fn tiers() -> UniqueTiers {
        UniqueTiers::new([
            ("Darkness_AzothStaff_T1", STAFF_CLASS, 1),
            ("Darkness_AzothStaff_T2", STAFF_CLASS, 2),
            ("Darkness_AzothStaff_T3", STAFF_CLASS, 3),
            ("Omega_AzothStaff_T5", OTHER_CLASS, 5),
        ])
    }

    #[test]
    fn a_tier_replaces_the_lower_tiers_of_its_family() {
        let tiers = tiers();
        let mut replaced = tiers.replaced_by("darkness_azothstaff_t3");
        replaced.sort_unstable();
        assert_eq!(
            replaced,
            ["Darkness_AzothStaff_T1", "Darkness_AzothStaff_T2"]
        );
        assert!(
            tiers.replaced_by("Darkness_AzothStaff_T1").is_empty(),
            "nothing is lower than the first tier"
        );
    }

    #[test]
    fn another_family_or_a_plain_item_replaces_nothing() {
        let tiers = tiers();
        assert!(tiers.replaced_by("Omega_AzothStaff_T5").is_empty());
        assert!(tiers.replaced_by("FlintT1").is_empty());
    }
}
