// SPDX-License-Identifier: MIT OR Apache-2.0
//! The player build table: what a character can wear and spend its weapon points on, taken from
//! the client's own data tables, for the light client bot (which reads no server crate).
//! `content-tool player-builds` writes it from the content bundle (`nw_content::player_builds`).
//!
//! - The top character level.
//! - Each weapon mastery (a `CategoricalProgressionData` row on the `WeaponMastery` rank table):
//!   its point pool, its top rank and the pool's `PointCap`, the nodes of its two trees (the pool's `ProgressionPointData` rows, placed by
//!   their `AbilityData` row), the attribute its weapons scale with most, whether its weapons take
//!   a shield, and the crafted items of the highest tier that train it.
//! - The crafted shields and the crafted armor of the highest tier, by slot and weight.
//! - The client item index of each of those items: the bag and the paperdoll name an item by it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Everything a bot picks its build from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerBuilds {
    /// The top character level, as the client shows it (1 is the first).
    pub max_level: u32,
    /// The weapon masteries, by pool id.
    pub weapons: Vec<WeaponMastery>,
    /// The shield item ids.
    pub shields: Vec<String>,
    /// The armor items.
    pub armor: Vec<ArmorItem>,
    /// The client item index of each item of the table, by item id.
    pub item_indexes: BTreeMap<String, u32>,
}

/// One weapon mastery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponMastery {
    /// `ProgressionPointPool`, also the mastery's id (`GreatSwordAbilityTable`).
    pub pool: String,
    /// The top rank, as the client shows it (1 is the first): `MaxLevel` of the mastery's
    /// `CategoricalProgressionData` row, plus one.
    pub max_rank: u16,
    /// `PointCap` of the pool (`ProgressionPoolData`): the points of a weapon at its top rank.
    pub point_cap: u32,
    /// The item ids of its weapons.
    pub items: Vec<String>,
    /// `IsShieldCompatible` of its weapons.
    pub takes_shield: bool,
    /// The attribute of the weapons' highest `Scaling*` column.
    pub attribute: Attribute,
    /// The nodes of its trees.
    pub nodes: Vec<TreeNode>,
}

/// One node of a weapon tree: a progression point of the pool that costs one point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeNode {
    /// `ProgressionPointId`, also the `AbilityID`.
    pub id: String,
    /// `TreeId`: 0 or 1.
    pub tree: u8,
    /// `TreeRowPosition`: 0 at the top.
    pub row: u8,
    /// `IsActiveAbility`: an ability a slot can hold.
    pub active: bool,
    /// `RequiredProgressionPointId`: the node that must be owned first.
    pub requires: Option<String>,
}

/// A character attribute (the client's attribute names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Attribute {
    /// Strength.
    Strength,
    /// Dexterity.
    Dexterity,
    /// Intelligence.
    Intelligence,
    /// Focus.
    Focus,
    /// Constitution.
    Constitution,
}

/// One armor item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmorItem {
    /// The item id.
    pub item: String,
    /// Where it is worn.
    pub slot: ArmorSlot,
    /// Its weight class.
    pub weight: ArmorWeight,
}

/// The armor slots (the `Equippable*` item classes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArmorSlot {
    /// `EquippableHead`.
    Head,
    /// `EquippableChest`.
    Chest,
    /// `EquippableHands`.
    Hands,
    /// `EquippableLegs`.
    Legs,
    /// `EquippableFeet`.
    Feet,
}

impl ArmorSlot {
    /// Every slot, head to feet.
    pub const ALL: [Self; 5] = [Self::Head, Self::Chest, Self::Hands, Self::Legs, Self::Feet];

    /// The slot of the item class `class`.
    #[must_use]
    pub fn of_class(class: &str) -> Option<Self> {
        match class {
            "EquippableHead" => Some(Self::Head),
            "EquippableChest" => Some(Self::Chest),
            "EquippableHands" => Some(Self::Hands),
            "EquippableLegs" => Some(Self::Legs),
            "EquippableFeet" => Some(Self::Feet),
            _ => None,
        }
    }
}

/// The armor weight classes (the `Light`, `Medium` and `Heavy` item classes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArmorWeight {
    /// `Light`.
    Light,
    /// `Medium`.
    Medium,
    /// `Heavy`.
    Heavy,
}

impl ArmorWeight {
    /// Every weight class.
    pub const ALL: [Self; 3] = [Self::Light, Self::Medium, Self::Heavy];

    /// The weight class of the item class `class`.
    #[must_use]
    pub fn of_class(class: &str) -> Option<Self> {
        match class {
            "Light" => Some(Self::Light),
            "Medium" => Some(Self::Medium),
            "Heavy" => Some(Self::Heavy),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_item_classes_name_their_slot_and_weight() {
        assert_eq!(
            ArmorSlot::of_class("EquippableHands"),
            Some(ArmorSlot::Hands)
        );
        assert_eq!(ArmorSlot::of_class("EquippableRing"), None);
        assert_eq!(ArmorWeight::of_class("Heavy"), Some(ArmorWeight::Heavy));
        assert_eq!(ArmorWeight::of_class("Armor"), None);
    }
}
