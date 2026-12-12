// SPDX-License-Identifier: AGPL-3.0-or-later
//! Every item a game master can give, as the admin gear page lists it: the same items as the
//! sim's item index ([`crate::starter::StarterKits`]): the `MasterItemDefinitions` rows that are
//! not `HousingItem` rows, then the housing item rows ([`housing_item_rows`]). An id met twice
//! keeps its first row, as the sim's index does.
//!
//! Each item has its English name, the trading groups the game sorts it in (`TradingCategory`,
//! `TradingFamily`, `TradingGroup`), its tier, gear score, rarity, stack size and icon.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use crate::Tables;
use crate::bundle::english;
use crate::generated::{MasterItemDefinitions, VariationData};
use crate::starter::{HOUSING_ITEM_TYPE, housing_item_rows};

/// The category of an item with no `TradingCategory` and no `ItemType` (our choice: the data
/// gives such an item no group).
pub const OTHER_CATEGORY: &str = "Other";
/// The highest rarity a count of fixed perks gives: legendary (our choice, as the client's item
/// tooltips: one rarity step per fixed perk, from common at none to legendary at four).
pub const MAX_PERK_RARITY: u32 = 4;

/// One item of the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CatalogItem {
    /// `ItemID` (`HouseItemID` of a housing item).
    pub id: String,
    /// The English text of `Name`; the id when the text has none.
    pub name: String,
    /// `TradingCategory`; else `ItemType`; else [`OTHER_CATEGORY`].
    pub category: String,
    /// `TradingFamily`.
    pub family: Option<String>,
    /// `TradingGroup`.
    pub group: Option<String>,
    /// `ItemType`.
    pub item_type: Option<String>,
    /// `Tier`.
    pub tier: Option<u32>,
    /// The gear score a given item has: `GearScoreOverride`, else `MinGearScore` (as the sim's
    /// item index).
    pub gear_score: Option<u32>,
    /// `MaxGearScore`.
    pub max_gear_score: Option<u32>,
    /// `ForceRarity`; else the count of fixed perks, at most [`MAX_PERK_RARITY`].
    pub rarity: u32,
    /// `MaxStackSize`.
    pub max_stack: Option<u32>,
    /// The icon file name: the last part of `IconPath` without its extension, lower case
    /// ([`icon_stem`]).
    pub icon: Option<String>,
    /// A housing item (furniture and other placed items).
    pub housing: bool,
}

/// Every item a game master can give, in the sim's index order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemCatalog {
    items: Vec<CatalogItem>,
}

impl ItemCatalog {
    /// The items of `tables`, named by the English `text`.
    pub fn from_tables(tables: &Tables, text: &BTreeMap<String, String>) -> Self {
        let mut sheets: Vec<_> = tables.master_item_definitions.iter().collect();
        sheets.sort_by(|left, right| left.unique_id.as_bytes().cmp(right.unique_id.as_bytes()));
        let master = sheets
            .into_iter()
            .flat_map(|table| &table.rows)
            .filter(|row| row.item_type.as_deref() != Some(HOUSING_ITEM_TYPE))
            .map(|row| master_item(row, text));
        let housing = housing_item_rows(tables).filter_map(|row| housing_item(row, text));
        let mut seen = HashSet::new();
        let items = master
            .chain(housing)
            .filter(|item| seen.insert(item.id.to_lowercase()))
            .collect();
        Self { items }
    }

    /// The catalog of `items`, as given.
    pub fn of_items(items: Vec<CatalogItem>) -> Self {
        Self { items }
    }

    /// Every item, in the sim's index order.
    pub fn items(&self) -> &[CatalogItem] {
        &self.items
    }
}

/// The icon file name of an `IconPath` cell: its last part without the extension, lower case;
/// `None` for an empty cell or one with a character other than an ASCII letter, a digit, `_`
/// or `-` (no file name of ours holds another).
pub fn icon_stem(icon_path: &str) -> Option<String> {
    let name = icon_path
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    is_icon_stem(stem).then(|| stem.to_ascii_lowercase())
}

/// Whether `stem` is a non-empty name of ASCII letters, digits, `_` and `-`.
pub fn is_icon_stem(stem: &str) -> bool {
    !stem.is_empty()
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn number(value: Option<i64>) -> Option<u32> {
    value.and_then(|value| u32::try_from(value).ok())
}

fn name_of(key: Option<&str>, text: &BTreeMap<String, String>, id: &str) -> String {
    key.and_then(|key| english(text, key))
        .map_or_else(|| id.to_owned(), str::to_owned)
}

fn category_of(trading_category: Option<&String>, item_type: Option<&String>) -> String {
    trading_category
        .or(item_type)
        .filter(|category| !category.is_empty())
        .map_or_else(|| OTHER_CATEGORY.to_owned(), Clone::clone)
}

fn master_item(row: &MasterItemDefinitions, text: &BTreeMap<String, String>) -> CatalogItem {
    let fixed_perks = [&row.perk1, &row.perk2, &row.perk3, &row.perk4, &row.perk5]
        .into_iter()
        .filter(|perk| perk.as_deref().is_some_and(|perk| !perk.trim().is_empty()))
        .count();
    let perk_rarity =
        u32::try_from(fixed_perks).map_or(MAX_PERK_RARITY, |count| count.min(MAX_PERK_RARITY));
    CatalogItem {
        id: row.item_id.clone(),
        name: name_of(row.name.as_deref(), text, &row.item_id),
        category: category_of(row.trading_category.as_ref(), row.item_type.as_ref()),
        family: row.trading_family.clone(),
        group: row.trading_group.clone(),
        item_type: row.item_type.clone(),
        tier: number(row.tier),
        gear_score: number(row.gear_score_override).or_else(|| number(row.min_gear_score)),
        max_gear_score: number(row.max_gear_score),
        rarity: number(row.force_rarity).unwrap_or(perk_rarity),
        max_stack: row
            .max_stack_size
            .as_deref()
            .and_then(|size| size.trim().parse().ok()),
        icon: row.icon_path.as_deref().and_then(icon_stem),
        housing: false,
    }
}

fn housing_item(row: &VariationData, text: &BTreeMap<String, String>) -> Option<CatalogItem> {
    let id = row.house_item_id.clone()?;
    Some(CatalogItem {
        name: name_of(row.name.as_deref(), text, &id),
        category: category_of(row.trading_category.as_ref(), row.item_type.as_ref()),
        family: row.trading_family.clone(),
        group: row.trading_group.clone(),
        item_type: row.item_type.clone(),
        tier: number(row.tier),
        gear_score: None,
        max_gear_score: None,
        rarity: number(row.force_rarity).unwrap_or_default(),
        max_stack: number(row.max_stack_size),
        icon: row.icon_path.as_deref().and_then(icon_stem),
        housing: true,
        id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::starter::StarterKits;
    use crate::table::Table;

    const SWORD: &str = "1hSwordT2";
    const SWORD_NAME_KEY: &str = "@1hSword_T2_Name";
    const SWORD_NAME: &str = "Iron Sword";
    const POTION: &str = "HealthPotionT1";
    const HOUSE_ROW_IN_MASTER: &str = "HousingRowOfTheMasterSheet";
    const CHAIR: &str = "House_HousingItem_Chair_A";
    const SWORD_GEAR_SCORE: i64 = 200;
    const SWORD_MAX_GEAR_SCORE: i64 = 300;

    fn table<T>(unique_id: &str, rows: Vec<T>) -> Table<T> {
        Table {
            source_path: String::new(),
            unique_id: unique_id.to_owned(),
            rows,
        }
    }

    fn master(value: serde_json::Value) -> MasterItemDefinitions {
        serde_json::from_value(value).expect("item row")
    }

    fn variation(value: serde_json::Value) -> VariationData {
        serde_json::from_value(value).expect("variation row")
    }

    /// A sword and a potion on two sheets (the potion's sheet first by unique id), a housing
    /// row of a master sheet, a chair on a housing sheet and a sheet with no housing item.
    fn tables() -> Tables {
        Tables {
            master_item_definitions: vec![
                table(
                    "MasterItemDefinitions_Crafting",
                    vec![
                        master(serde_json::json!({
                            "item_id": SWORD,
                            "name": SWORD_NAME_KEY,
                            "item_type": "Weapon",
                            "trading_category": "Weapons",
                            "trading_family": "OneHandedWeapons",
                            "trading_group": "Swords",
                            "tier": 2,
                            "min_gear_score": SWORD_GEAR_SCORE,
                            "max_gear_score": SWORD_MAX_GEAR_SCORE,
                            "perk1": "PerkID_Stat_Base",
                            "perk2": " ",
                            "icon_path": "lyshineui/images/icons/items/weapon/1hSwordT2.png",
                        })),
                        master(serde_json::json!({
                            "item_id": HOUSE_ROW_IN_MASTER,
                            "item_type": HOUSING_ITEM_TYPE,
                        })),
                    ],
                ),
                table(
                    "MasterItemDefinitions_Common",
                    vec![master(serde_json::json!({
                        "item_id": POTION,
                        "item_type": "Consumable",
                        "max_stack_size": "100",
                        "force_rarity": 1,
                        "icon_path": "HealthPotionT1",
                    }))],
                ),
            ],
            variation_data: vec![
                table(
                    "HouseItems",
                    vec![
                        variation(serde_json::json!({
                            "house_item_id": CHAIR,
                            "trading_category": "Furniture",
                            "max_stack_size": 5,
                            "tier": 3,
                        })),
                        variation(serde_json::json!({})),
                    ],
                ),
                table("Gatherables", vec![variation(serde_json::json!({}))]),
            ],
            ..Tables::default()
        }
    }

    fn text() -> BTreeMap<String, String> {
        BTreeMap::from([(
            SWORD_NAME_KEY.trim_start_matches('@').to_owned(),
            SWORD_NAME.to_owned(),
        )])
    }

    #[test]
    fn the_catalog_holds_the_items_of_the_sims_index_in_its_order() {
        let tables = tables();
        let catalog = ItemCatalog::from_tables(&tables, &text());
        let ids: Vec<&str> = catalog
            .items()
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        assert_eq!(ids, [POTION, SWORD, CHAIR]);
        let kits = StarterKits::from_tables(&tables);
        for item in catalog.items() {
            assert!(kits.item(&item.id).is_some(), "the sim gives {}", item.id);
        }
        assert!(kits.item(HOUSE_ROW_IN_MASTER).is_none());
    }

    #[test]
    fn an_item_has_its_name_groups_gear_score_rarity_and_icon() {
        let catalog = ItemCatalog::from_tables(&tables(), &text());
        let [potion, sword, chair] = catalog.items() else {
            panic!("three items");
        };
        assert_eq!(sword.name, SWORD_NAME);
        assert_eq!(
            (
                sword.category.as_str(),
                sword.family.as_deref(),
                sword.group.as_deref()
            ),
            ("Weapons", Some("OneHandedWeapons"), Some("Swords"))
        );
        assert_eq!(sword.tier, Some(2));
        assert_eq!(
            (sword.gear_score, sword.max_gear_score),
            (Some(200), Some(300))
        );
        assert_eq!(sword.rarity, 1, "one fixed perk, a blank cell is no perk");
        assert_eq!(sword.icon.as_deref(), Some("1hswordt2"));
        assert!(!sword.housing);

        assert_eq!(potion.name, POTION, "no text: the id");
        assert_eq!(
            potion.category, "Consumable",
            "no trading category: the type"
        );
        assert_eq!((potion.rarity, potion.max_stack), (1, Some(100)));
        assert_eq!(potion.icon.as_deref(), Some("healthpotiont1"));

        assert!(chair.housing);
        assert_eq!(chair.category, "Furniture");
        assert_eq!((chair.tier, chair.max_stack), (Some(3), Some(5)));
    }

    #[test]
    fn an_item_with_no_group_is_other_and_an_id_met_twice_keeps_its_first_row() {
        let mut tables = tables();
        tables.master_item_definitions[1]
            .rows
            .push(master(serde_json::json!({ "item_id": "Plain" })));
        tables.variation_data[0].rows.push(variation(
            serde_json::json!({ "house_item_id": POTION.to_lowercase() }),
        ));
        let catalog = ItemCatalog::from_tables(&tables, &BTreeMap::new());
        let plain = catalog
            .items()
            .iter()
            .find(|item| item.id == "Plain")
            .expect("plain");
        assert_eq!(plain.category, OTHER_CATEGORY);
        let potions = catalog
            .items()
            .iter()
            .filter(|item| item.id.eq_ignore_ascii_case(POTION))
            .count();
        assert_eq!(potions, 1);
    }

    #[test]
    fn icon_stems_are_plain_lower_case_file_names() {
        assert_eq!(
            icon_stem("LyShineUI/Images/Icons/Items/Resource/OreT1.png").as_deref(),
            Some("oret1")
        );
        assert_eq!(icon_stem("icons\\items\\Bed_A").as_deref(), Some("bed_a"));
        assert_eq!(icon_stem("Mount-Lion_10").as_deref(), Some("mount-lion_10"));
        for bad in ["", "  ", "items/", "a b", "a.b.png", "a%2f"] {
            assert_eq!(icon_stem(bad), None, "{bad:?}");
        }
        assert!(!is_icon_stem(".."));
    }
}
