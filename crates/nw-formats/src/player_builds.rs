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
//! - Every item a character can wear, with its slot and its needs, and the items that heal.
//! - The gems and charms, each with the empty perk it fills, and the dyes with their color.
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
    /// Every item a character can wear, by client item index: what a bag item is worth.
    #[serde(default)]
    pub gear: BTreeMap<u32, GearItem>,
    /// The healing potions, by client item index.
    #[serde(default)]
    pub healing: BTreeMap<u32, HealingItem>,
    /// The gems and charms, by client item index: the wire index of the empty perk each fills.
    #[serde(default)]
    pub charms: BTreeMap<u32, u32>,
    /// The dyes of worn items, by client item index: the `ColorIndex` of each.
    #[serde(default)]
    pub dyes: BTreeMap<u32, u8>,
    /// The skins of armor, by the id the account's collection holds.
    #[serde(default)]
    pub armor_skins: BTreeMap<u32, ArmorSkin>,
    /// What one more gear score costs, by the gear score an item has.
    #[serde(default)]
    pub score_upgrades: BTreeMap<u32, ScoreUpgrade>,
    /// The `ColorIndex` of each mount dye.
    #[serde(default)]
    pub mount_dyes: Vec<u8>,
    /// The mounts that take no color on some channels (R, G, B, A), by the CRC-32 of the
    /// lowercase mount id.
    #[serde(default)]
    pub undyed_channels: BTreeMap<u32, [bool; MOUNT_DYE_CHANNELS]>,
    /// The key of the effect that gives a blunderbuss shot more pellets (`Blunderbuss_Nine`) in
    /// the status effects state.
    #[serde(default)]
    pub blunderbuss_nine: Option<u16>,
}

/// The color channels of a mount dye.
pub const MOUNT_DYE_CHANNELS: usize = 4;

/// A skin of an armor slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmorSkin {
    /// Where it is worn.
    pub slot: ArmorSlot,
    /// The ids that put it on (CRC-32 of the lowercase appearance id): male and female.
    pub looks: [u32; 2],
}

/// The price of one gear score.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoreUpgrade {
    /// `RequiredCurrencyId`: a progression whose points pay.
    pub currency: String,
    /// `RequiredCurrencyQuantity`.
    pub quantity: u64,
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
    /// Whether its weapons shoot: their rows have an `AmmoType` or a `RangedAttackProfile`.
    #[serde(default)]
    pub ranged: bool,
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
    /// Whether it heals (`UICategory` is `Heal`).
    #[serde(default)]
    pub heals: bool,
    /// `Time` of its `CooldownData` row, s (0: it has no row).
    #[serde(default)]
    pub cooldown_s: u32,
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

/// One item a character can wear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GearItem {
    /// `ItemID`.
    pub item: String,
    /// Where it is worn.
    pub slot: GearSlot,
    /// `RequiredLevel`: the character level it needs, as the client shows it (0: none).
    pub level: u32,
    /// `Tier`.
    pub tier: u32,
    /// The weight class of an armor piece.
    pub weight: Option<ArmorWeight>,
    /// The weapon mastery (its point pool) a weapon trains.
    pub mastery: Option<String>,
}

/// One healing potion: a consumable that heals in combat and has a wait before the next one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealingItem {
    /// `ItemID`.
    pub item: String,
    /// `RequiredLevel`: the character level it needs, as the client shows it (0: none).
    pub level: u32,
    /// `Health` of its status effect.
    pub health: u32,
    /// How long the player waits for the next one, ms.
    pub cooldown_ms: u64,
}

/// What a worn item is, by the part of its `ItemClass` that names its slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GearSlot {
    /// `EquippableMainHand` or `EquippableTwoHand`.
    Weapon,
    /// `EquippableOffHand`.
    Shield,
    /// An [`ArmorSlot`].
    Armor(ArmorSlot),
    /// `EquippableAmulet`.
    Amulet,
    /// `EquippableToken`.
    Earring,
    /// `EquippableRing`.
    Ring,
    /// `HeartGem`: a heart rune.
    HeartRune,
    /// `LoggingAxe`.
    LoggingAxe,
    /// `Sickle`.
    Sickle,
    /// `SkinningKnife`.
    SkinningKnife,
    /// `PickAxe`.
    PickAxe,
    /// `FishingPole`.
    FishingPole,
    /// `AzothStaff`.
    AzothStaff,
    /// An [`Instrument`].
    Instrument(Instrument),
}

impl GearSlot {
    /// The slot of the item class `class`.
    #[must_use]
    pub fn of_class(class: &str) -> Option<Self> {
        match class {
            "EquippableMainHand" | "EquippableTwoHand" => Some(Self::Weapon),
            "EquippableOffHand" => Some(Self::Shield),
            "EquippableAmulet" => Some(Self::Amulet),
            "EquippableToken" => Some(Self::Earring),
            "EquippableRing" => Some(Self::Ring),
            "HeartGem" => Some(Self::HeartRune),
            "LoggingAxe" => Some(Self::LoggingAxe),
            "Sickle" => Some(Self::Sickle),
            "SkinningKnife" => Some(Self::SkinningKnife),
            "PickAxe" => Some(Self::PickAxe),
            "FishingPole" => Some(Self::FishingPole),
            "AzothStaff" => Some(Self::AzothStaff),
            _ => ArmorSlot::of_class(class)
                .map(Self::Armor)
                .or_else(|| Instrument::of_class(class).map(Self::Instrument)),
        }
    }

    /// The tradeskill (`GatherableData` `Tradeskill`) that gathers with a tool of this slot.
    #[must_use]
    pub const fn tradeskill(self) -> Option<&'static str> {
        match self {
            Self::LoggingAxe => Some("Logging"),
            Self::Sickle => Some("Harvesting"),
            Self::SkinningKnife => Some("Skinning"),
            Self::PickAxe => Some("Mining"),
            Self::FishingPole => Some("Fishing"),
            Self::AzothStaff => Some("AzothStaff"),
            Self::Weapon
            | Self::Shield
            | Self::Armor(_)
            | Self::Amulet
            | Self::Earring
            | Self::Ring
            | Self::HeartRune
            | Self::Instrument(_) => None,
        }
    }
}

/// The musical instruments (the `Instrument*` item classes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Instrument {
    /// `InstrumentFlute`.
    Flute,
    /// `InstrumentGuitar`.
    Guitar,
    /// `InstrumentMandolin`.
    Mandolin,
    /// `InstrumentUprightBass`.
    UprightBass,
    /// `InstrumentDrums`.
    Drums,
}

impl Instrument {
    /// Every instrument.
    pub const ALL: [Self; 5] = [
        Self::Flute,
        Self::Guitar,
        Self::Mandolin,
        Self::UprightBass,
        Self::Drums,
    ];

    /// Its item class.
    #[must_use]
    pub const fn class(self) -> &'static str {
        match self {
            Self::Flute => "InstrumentFlute",
            Self::Guitar => "InstrumentGuitar",
            Self::Mandolin => "InstrumentMandolin",
            Self::UprightBass => "InstrumentUprightBass",
            Self::Drums => "InstrumentDrums",
        }
    }

    /// The paperdoll slot it is worn in (the client enum `PaperdollSlotTypes`; Observed in
    /// retail: the flute in 39).
    #[must_use]
    pub const fn paperdoll_slot(self) -> u32 {
        match self {
            Self::Flute => 39,
            Self::Guitar => 40,
            Self::Mandolin => 41,
            Self::UprightBass => 42,
            Self::Drums => 43,
        }
    }

    /// The instrument of the item class `class`.
    #[must_use]
    pub fn of_class(class: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.class() == class)
    }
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
        assert_eq!(GearSlot::of_class("EquippableRing"), Some(GearSlot::Ring));
        assert_eq!(
            GearSlot::of_class("EquippableHead"),
            Some(GearSlot::Armor(ArmorSlot::Head))
        );
        assert_eq!(GearSlot::of_class("EquippableTool"), None);
    }
}
