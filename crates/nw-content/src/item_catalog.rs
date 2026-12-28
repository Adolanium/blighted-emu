// SPDX-License-Identifier: AGPL-3.0-or-later
//! Every item a game master can give, as the admin gear page lists it: the same items as the
//! sim's item index ([`crate::starter::StarterKits`]): the `MasterItemDefinitions` rows that are
//! not `HousingItem` rows, then the housing item rows ([`housing_item_rows`]). An id met twice
//! keeps its first row, as the sim's index does.
//!
//! Each item has its English name, the trading groups the game sorts it in (`TradingCategory`,
//! `TradingFamily`, `TradingGroup`), its tier, gear score, rarity, stack size and icon, its fixed
//! perks and the numbers of its stats row.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

use crate::Tables;
use crate::bundle::english;
use crate::generated::{
    ArmorItemDefinitions, MasterItemDefinitions, VariationData, WeaponItemDefinitions,
};
use crate::starter::{HOUSING_ITEM_TYPE, housing_item_rows};
use crate::table::Table;

/// The category of an item with no `TradingCategory` and no `ItemType` (our choice: the data
/// gives such an item no group).
pub const OTHER_CATEGORY: &str = "Other";
/// The trading category of each `ItemType` whose rows mostly name none (Observed: 26,150 of
/// 33,699 weapon and armor rows), so that one kind of gear is not in two groups.
const CATEGORY_OF_TYPE: [(&str, &str); 3] = [
    ("Weapon", "Weapons"),
    ("Armor", "Apparel"),
    ("Resource", "Resources"),
];
/// Steps a stat has in 1: the sheets hold the noise of their spreadsheet
/// (`6.4999999999999997E-3`).
const STAT_STEPS: f64 = 10_000.0;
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
    /// Whether the text has its name: the client shows no name for an item without one.
    pub named: bool,
    /// `TradingCategory`; else that of its `ItemType` ([`CATEGORY_OF_TYPE`]); else its
    /// `ItemType`; else [`OTHER_CATEGORY`].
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
    /// ([`icon_stem`]); a piece of gear without one has that of its appearance.
    pub icon: Option<String>,
    /// The English names of its fixed perks (`Perk1` to `Perk5`), or their ids.
    pub perks: Vec<String>,
    /// The numbers of its weapon or armor row, as short lines.
    pub stats: Vec<String>,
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
        let gear = GearRows::of(tables);
        let mut sheets: Vec<_> = tables.master_item_definitions.iter().collect();
        sheets.sort_by(|left, right| left.unique_id.as_bytes().cmp(right.unique_id.as_bytes()));
        let master = sheets
            .into_iter()
            .flat_map(|table| &table.rows)
            .filter(|row| row.item_type.as_deref() != Some(HOUSING_ITEM_TYPE))
            .map(|row| master_item(row, &gear, text));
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
/// or `-` (no file name of ours holds another). Spaces around the name go: build 25810808 has
/// `1hThrowingAxeLostT2 .png`, the look of the tier 2 throwing axes.
pub fn icon_stem(icon_path: &str) -> Option<String> {
    let name = icon_path
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem).trim();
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

fn name_of(key: Option<&str>, text: &BTreeMap<String, String>, id: &str) -> (String, bool) {
    let name = key.and_then(|key| english(text, key));
    (name.unwrap_or(id).to_owned(), name.is_some())
}

/// The rows that the gear of `MasterItemDefinitions` points to, each by its lower-case id.
struct GearRows<'a> {
    weapons: HashMap<String, &'a WeaponItemDefinitions>,
    armors: HashMap<String, &'a ArmorItemDefinitions>,
    /// The icon cell of each appearance.
    weapon_icons: HashMap<String, &'a str>,
    armor_icons: HashMap<String, &'a str>,
    /// The name key of each perk.
    perks: HashMap<String, &'a str>,
}

/// The rows of `sheets`, each with the lower-case id and the value that `read` gives.
fn rows_by_id<'a, Row, Value>(
    sheets: &'a [Table<Row>],
    read: impl Fn(&'a Row) -> Option<(&'a str, Value)>,
) -> HashMap<String, Value> {
    let mut rows = HashMap::new();
    for (id, value) in sheets.iter().flat_map(|table| &table.rows).filter_map(read) {
        rows.entry(id.to_lowercase()).or_insert(value);
    }
    rows
}

impl<'a> GearRows<'a> {
    fn of(tables: &'a Tables) -> Self {
        Self {
            weapons: rows_by_id(&tables.weapon_item_definitions, |row| {
                Some((&row.weapon_id, row))
            }),
            armors: rows_by_id(&tables.armor_item_definitions, |row| {
                Some((&row.weapon_id, row))
            }),
            weapon_icons: rows_by_id(&tables.weapon_appearance_definitions, |row| {
                Some((&row.weapon_appearance_id, row.icon_path.as_deref()?))
            }),
            armor_icons: rows_by_id(&tables.armor_appearance_definitions, |row| {
                Some((&row.item_id, row.icon_path.as_deref()?))
            }),
            perks: rows_by_id(&tables.perk_data, |row| {
                Some((&row.perk_id, row.display_name.as_deref()?))
            }),
        }
    }

    /// The icon of `row`: its own, else that of its appearance.
    fn icon(&self, row: &MasterItemDefinitions) -> Option<String> {
        let look = |icons: &HashMap<String, &str>, id: &Option<String>| {
            icons
                .get(&id.as_deref()?.to_lowercase())
                .copied()
                .and_then(icon_stem)
        };
        row.icon_path
            .as_deref()
            .and_then(icon_stem)
            .or_else(|| look(&self.weapon_icons, &row.weapon_appearance_override))
            .or_else(|| look(&self.armor_icons, &row.armor_appearance_m))
    }

    /// The numbers of the weapon or armor row of `row` that are not 0.
    fn stats(&self, row: &MasterItemDefinitions) -> Vec<String> {
        let Some(id) = row.item_stats_ref.as_deref().map(str::to_lowercase) else {
            return Vec::new();
        };
        let line = |name: &str, value: Option<f64>| {
            value
                .filter(|value| *value != 0.0)
                .map(|value| format!("{name} {}", (value * STAT_STEPS).round() / STAT_STEPS))
        };
        #[allow(clippy::cast_precision_loss, reason = "a weapon's damage")]
        let whole = |value: Option<i64>| value.map(|value| value as f64);
        if let Some(weapon) = self.weapons.get(&id) {
            return [
                line("Base damage", whole(weapon.base_damage)),
                line("Critical chance", weapon.crit_chance),
                line("Critical damage", weapon.crit_damage_multiplier),
                line("Strength scaling", weapon.scaling_strength),
                line("Dexterity scaling", weapon.scaling_dexterity),
                line("Intelligence scaling", weapon.scaling_intelligence),
                line("Focus scaling", weapon.scaling_focus),
                line("Block stability", whole(weapon.block_stability)),
                line(
                    "Physical armor factor",
                    weapon.physical_armor_set_scale_factor,
                ),
                line(
                    "Elemental armor factor",
                    weapon.elemental_armor_set_scale_factor,
                ),
                line("Weight", weapon.weight_override),
            ]
            .into_iter()
            .flatten()
            .collect();
        }
        let Some(armor) = self.armors.get(&id) else {
            return Vec::new();
        };
        armor
            .weight_class
            .iter()
            .filter(|class| !class.is_empty())
            .cloned()
            .chain(
                [
                    line(
                        "Physical armor factor",
                        armor.physical_armor_set_scale_factor,
                    ),
                    line(
                        "Elemental armor factor",
                        armor.elemental_armor_set_scale_factor,
                    ),
                    line("Weight", armor.weight_override),
                ]
                .into_iter()
                .flatten(),
            )
            .collect()
    }
}

fn category_of(trading_category: Option<&String>, item_type: Option<&String>) -> String {
    let given = |cell: Option<&String>| cell.filter(|text| !text.is_empty()).cloned();
    given(trading_category)
        .or_else(|| {
            let item_type = given(item_type)?;
            let category = CATEGORY_OF_TYPE.iter().find(|(own, _)| *own == item_type);
            Some(category.map_or(item_type, |(_, category)| (*category).to_owned()))
        })
        .unwrap_or_else(|| OTHER_CATEGORY.to_owned())
}

fn master_item(
    row: &MasterItemDefinitions,
    gear: &GearRows<'_>,
    text: &BTreeMap<String, String>,
) -> CatalogItem {
    let perks: Vec<String> = [&row.perk1, &row.perk2, &row.perk3, &row.perk4, &row.perk5]
        .into_iter()
        .filter_map(|perk| Some(perk.as_deref()?.trim()))
        .filter(|perk| !perk.is_empty())
        .map(|perk| {
            let key = gear.perks.get(&perk.to_lowercase()).copied();
            name_of(key, text, perk).0
        })
        .collect();
    let perk_rarity =
        u32::try_from(perks.len()).map_or(MAX_PERK_RARITY, |count| count.min(MAX_PERK_RARITY));
    let (name, named) = name_of(row.name.as_deref(), text, &row.item_id);
    CatalogItem {
        id: row.item_id.clone(),
        name,
        named,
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
        icon: gear.icon(row),
        perks,
        stats: gear.stats(row),
        housing: false,
    }
}

fn housing_item(row: &VariationData, text: &BTreeMap<String, String>) -> Option<CatalogItem> {
    let id = row.house_item_id.clone()?;
    let (name, named) = name_of(row.name.as_deref(), text, &id);
    Some(CatalogItem {
        name,
        named,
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
        perks: Vec::new(),
        stats: Vec::new(),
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

    /// Rows as the game's sheets have them: loot rows of gear name no trading category and no
    /// icon, and the client draws the icon of their appearance.
    #[test]
    fn a_gear_row_without_a_category_or_icon_takes_those_of_its_type_and_look() {
        let mut tables = tables();
        tables.master_item_definitions[1].rows.extend([
            master(serde_json::json!({
                "item_id": "Shield_Drop",
                "item_type": "Weapon",
                "item_stats_ref": "1hShieldAT5",
                "weapon_appearance_override": "1HSHIELD_LOOK",
                "perk1": "PerkID_Stat_Base",
                "perk2": "PerkID_Unknown",
            })),
            master(serde_json::json!({
                "item_id": "Hat_Drop",
                "item_type": "Armor",
                "item_stats_ref": "HeavyHeadAT2",
                "armor_appearance_m": "Hat_Look",
            })),
        ]);
        fn sheet<T: serde::de::DeserializeOwned>(row: serde_json::Value) -> Vec<Table<T>> {
            vec![table(
                "Sheet",
                vec![serde_json::from_value(row).expect("row")],
            )]
        }
        tables.weapon_item_definitions = sheet(serde_json::json!({
            "weapon_id": "1hShieldAT5",
            "base_damage": 63,
            "scaling_dexterity": 6.5e-3,
            "scaling_focus": 0.0,
            "weight_override": 27.225,
        }));
        tables.armor_item_definitions = sheet(serde_json::json!({
            "weapon_id": "HeavyHeadAT2",
            "weight_class": "Heavy",
            "physical_armor_set_scale_factor": 1.05,
        }));
        tables.weapon_appearance_definitions = sheet(serde_json::json!({
            "weapon_appearance_id": "1hShield_Look",
            "icon_path": "lyshineui/images/icons/items/Weapon/1hRoundShieldAbyssalT4.png",
        }));
        tables.armor_appearance_definitions = sheet(serde_json::json!({
            "item_id": "Hat_Look",
            "icon_path": "lyshineui/images/icons/items/armor/Cloth_Boots_T2.png",
            // the columns each row must have
            "hide_facial_hair": 0,
            "hide_hair": 0,
            "hide_legs": 0,
            "mask_b_dye": 0,
            "mask_g_dye": 0,
            "mask_r_dye": 0,
            "mask_a_gloss_shift": 0.0,
            "mask_a_spec": 0.0,
            "mask_a_spec_dye": 0.0,
            "mask_b": 0.0,
            "mask_b_dye_override": 0.0,
            "mask_b_override": 0.0,
            "mask_g": 0.0,
            "mask_g_dye_override": 0.0,
            "mask_g_override": 0.0,
            "mask_r": 0.0,
            "mask_r_dye_override": 0.0,
            "mask_r_override": 0.0,
            "mask_a_gloss": "0",
        }));
        tables.perk_data = sheet(serde_json::json!({
            "perk_id": "PerkID_Stat_Base",
            "perk_type": "Inherent",
            "channel": 0,
            "condition_event": "",
            "display_name": "@Perk_Base",
        }));
        let mut text = text();
        text.insert("Perk_Base".to_owned(), "of the Soldier".to_owned());
        let catalog = ItemCatalog::from_tables(&tables, &text);
        let item = |id: &str| {
            catalog
                .items()
                .iter()
                .find(|item| item.id == id)
                .expect("item")
        };
        let shield = item("Shield_Drop");
        assert_eq!(shield.category, item(SWORD).category);
        assert_eq!(shield.icon.as_deref(), Some("1hroundshieldabyssalt4"));
        assert_eq!(shield.perks, ["of the Soldier", "PerkID_Unknown"]);
        assert_eq!(
            shield.stats,
            [
                "Base damage 63",
                "Dexterity scaling 0.0065",
                "Weight 27.225"
            ]
        );
        assert!(!shield.named, "the client has no name for it");
        assert!(item(SWORD).named);
        let hat = item("Hat_Drop");
        assert_eq!(hat.category, "Apparel");
        assert_eq!(hat.icon.as_deref(), Some("cloth_boots_t2"));
        assert_eq!(hat.stats, ["Heavy", "Physical armor factor 1.05"]);
    }

    #[test]
    fn icon_stems_are_plain_lower_case_file_names() {
        assert_eq!(
            icon_stem("LyShineUI/Images/Icons/Items/Resource/OreT1.png").as_deref(),
            Some("oret1")
        );
        assert_eq!(icon_stem("icons\\items\\Bed_A").as_deref(), Some("bed_a"));
        assert_eq!(icon_stem("Mount-Lion_10").as_deref(), Some("mount-lion_10"));
        assert_eq!(
            icon_stem("items/Weapon/1hThrowingAxeLostT2 .png").as_deref(),
            Some("1hthrowingaxelostt2")
        );
        for bad in ["", "  ", "items/", "a b", "a.b.png", "a%2f"] {
            assert_eq!(icon_stem(bad), None, "{bad:?}");
        }
        assert!(!is_icon_stem(".."));
    }
}
