// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player build table ([`nw_formats::player_builds`]) from the content bundle's client
//! tables, for the light client bot, which loads no bundle. `content-tool player-builds` writes
//! it.
//!
//! The items are those of the crafted item table (`javelindata_itemdefinitions_master_crafting`:
//! every weapon kind and every armor weight and slot at each tier), at the highest tier it has.
//! A weapon item that is no shield trains the mastery that its `ItemStatsRef` weapon row names
//! (`WeaponMasteryCategoryId`; the ids match in any case, as the client's lowercase lookups do:
//! the war hammer items name `2HHammerT5`, the row is `2HhammerT5`); an armor item has its slot
//! and weight in its `ItemClass`. An item of a class the gameplay config disables
//! (`javelin.disabled-item-classes`, the remote config every client gets; the client checks it in
//! `FUN_14443ea80`) is left out: a player cannot wear it. Each item gets its client item index
//! ([`crate::starter::StarterKits`]); an item with none is left out.
//!
//! The gear list has every item a character can wear, of any tier, and the healing list every
//! potion that gives health: a player that finds an item
//! sees in its tooltip what it is.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::player_builds::{
    ArmorItem, ArmorSkin, ArmorSlot, ArmorWeight, Attribute, GearItem, GearSlot, HealingItem,
    MOUNT_DYE_CHANNELS, PlayerBuilds, ScoreUpgrade, TreeNode, WeaponMastery,
};

use crate::Tables;
use crate::charms::empty_perk;
use crate::gameplay_config::GameplayConfig;
use crate::mounts::MountRules;
use crate::perks::PerkTable;
use crate::progression::Progression;
use crate::service_table::{self, ServiceTableError};
use crate::skins::SkinCatalog;
use crate::starter::StarterKits;
use crate::status_effects::StatusEffectRules;

/// The rank table of the weapon masteries (`CategoricalProgressionData.RankTableId`).
const WEAPON_MASTERY_RANK_TABLE: &str = "WeaponMastery";
/// The file of the crafted item table.
const CRAFTED_ITEMS_FILE: &str = "javelindata_itemdefinitions_master_crafting.datasheet";
/// The separator of an `ItemClass` list.
const CLASS_SEPARATOR: char = '+';
/// The item classes of a weapon, an armor piece and a shield.
const WEAPON_CLASS: &str = "Weapon";
const ARMOR_CLASS: &str = "Armor";
const SHIELD_CLASS: &str = "Shield";
/// The attributes of the `ScalingStrength`, `ScalingDexterity`, `ScalingIntelligence` and
/// `ScalingFocus` columns, in that order.
const SCALED_ATTRIBUTES: [Attribute; 4] = [
    Attribute::Strength,
    Attribute::Dexterity,
    Attribute::Intelligence,
    Attribute::Focus,
];

/// Milliseconds in a second.
const MS_PER_S: u64 = 1_000;
/// The effect that gives a blunderbuss shot more pellets.
const BLUNDERBUSS_NINE: &str = "Blunderbuss_Nine";

/// The offset of a level or rank as the client shows it from its zero-based value.
const SHOWN_OFFSET: u32 = 1;

/// A weapon mastery: its pool, the pool's point cap and its top rank as the client shows it.
pub type MasteryRow<'a> = (&'a str, u32, u16);
/// A progression point row: its id, its pool and the point it requires.
pub type PointRow<'a> = (&'a str, &'a str, Option<&'a str>);
/// Where an `AbilityData` row sits: its tree, its row, whether a slot can hold it, whether it
/// heals and its cooldown, s.
pub type NodePlace = (u8, u8, bool, bool, u32);
/// The `UICategory` of an ability that heals.
const HEAL_CATEGORY: &str = "Heal";
/// A weapon row: its id, its mastery, whether it takes a shield, whether it shoots and its four
/// scalings.
pub type WeaponRow<'a> = (&'a str, &'a str, bool, bool, [f64; 4]);
/// A crafted item row: its id, its item classes, its weapon row and its tier.
pub type ItemRow<'a> = (&'a str, &'a str, Option<&'a str>, i64);

/// The build table of `tables`, with no item of a class `gameplay` disables.
#[must_use]
pub fn from_tables(tables: &Tables, gameplay: &GameplayConfig) -> PlayerBuilds {
    let progression = Progression::of_tables(tables);
    let shown = |zero_based: u32| zero_based.saturating_add(SHOWN_OFFSET);
    let caps: HashMap<&str, i64> = tables
        .progression_pool_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| (row.progression_pool_id.as_str(), row.point_cap))
        .collect();
    let masteries = tables
        .categorical_progression_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|row| row.rank_table_id.as_deref() == Some(WEAPON_MASTERY_RANK_TABLE))
        .filter_map(|row| {
            let pool = row.progression_point_pool.as_deref()?;
            let max_rank = progression
                .mastery(&row.categorical_progression_id)?
                .max_rank;
            Some((
                pool,
                u32::try_from(*caps.get(pool)?).ok()?,
                u16::try_from(shown(u32::from(max_rank))).ok()?,
            ))
        });
    let points = tables
        .progression_point_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            Some((
                row.progression_point_id.as_str(),
                row.point_pool_id.as_deref()?,
                row.required_progression_point_id.as_deref(),
            ))
        });
    let cooldowns: HashMap<String, u32> = tables
        .cooldown_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| Some((row.ability_id.to_lowercase(), u32::try_from(row.time).ok()?)))
        .collect();
    let places: HashMap<&str, NodePlace> = tables
        .ability_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|row| row.unlock_default != Some(true))
        .filter_map(|row| {
            Some((
                row.ability_id.as_str(),
                (
                    u8::try_from(row.tree_id?).ok()?,
                    u8::try_from(row.tree_row_position?).ok()?,
                    row.is_active_ability == Some(true),
                    row.ui_category.as_deref() == Some(HEAL_CATEGORY),
                    cooldowns
                        .get(&row.ability_id.to_lowercase())
                        .copied()
                        .unwrap_or_default(),
                ),
            ))
        })
        .collect();
    let weapons = tables
        .weapon_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            Some((
                row.weapon_id.as_str(),
                row.weapon_mastery_category_id.as_deref()?,
                row.is_shield_compatible == Some(true),
                row.ammo_type
                    .as_deref()
                    .or(row.ranged_attack_profile.as_deref())
                    .is_some_and(|cell| !cell.is_empty()),
                [
                    row.scaling_strength.unwrap_or_default(),
                    row.scaling_dexterity.unwrap_or_default(),
                    row.scaling_intelligence.unwrap_or_default(),
                    row.scaling_focus.unwrap_or_default(),
                ],
            ))
        });
    let items = tables
        .master_item_definitions
        .iter()
        .filter(|table| table.source_path.ends_with(CRAFTED_ITEMS_FILE))
        .flat_map(|table| &table.rows)
        .filter(|row| {
            row.item_class
                .as_deref()
                .is_none_or(|class| !gameplay.is_class_disabled(class))
        })
        .filter_map(|row| {
            Some((
                row.item_id.as_str(),
                row.item_class.as_deref()?,
                row.item_stats_ref.as_deref(),
                row.tier?,
            ))
        });
    let kits = StarterKits::from_tables(tables);
    let index_of = |item: &str| kits.item(item).map(|kit| kit.item_index);
    let builds = with_item_indexes(
        build(
            shown(progression.max_level()),
            masteries,
            points,
            &places,
            weapons,
            items,
        ),
        index_of,
    );
    PlayerBuilds {
        gear: gear(tables, gameplay, index_of),
        healing: healing(tables, index_of),
        charms: charms(tables, index_of),
        dyes: dyes(tables, index_of),
        armor_skins: armor_skins(tables),
        score_upgrades: score_upgrades(tables),
        mount_dyes: mount_dyes(tables),
        undyed_channels: undyed_channels(tables),
        blunderbuss_nine: StatusEffectRules::from_tables(tables)
            .get(lowercase_crc32(BLUNDERBUSS_NINE))
            .map(|rule| rule.key),
        ..builds
    }
}

/// Every item of `tables` a character can wear, of no class `gameplay` disables, by the client
/// item index `index_of` gives it.
fn gear(
    tables: &Tables,
    gameplay: &GameplayConfig,
    index_of: impl Fn(&str) -> Option<u32>,
) -> BTreeMap<u32, GearItem> {
    let masteries: HashMap<String, &str> = tables
        .weapon_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            Some((
                row.weapon_id.to_ascii_lowercase(),
                row.weapon_mastery_category_id.as_deref()?,
            ))
        })
        .collect();
    tables
        .master_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let classes = row.item_class.as_deref()?;
            if gameplay.is_class_disabled(classes) {
                return None;
            }
            let slot = classes
                .split(CLASS_SEPARATOR)
                .find_map(GearSlot::of_class)?;
            let mastery = (slot == GearSlot::Weapon)
                .then(|| masteries.get(&row.item_stats_ref.as_deref()?.to_ascii_lowercase()))
                .flatten();
            let gear = GearItem {
                item: row.item_id.clone(),
                slot,
                level: whole(row.required_level),
                tier: whole(row.tier),
                weight: classes
                    .split(CLASS_SEPARATOR)
                    .find_map(ArmorWeight::of_class),
                mastery: mastery.map(|pool| (*pool).to_owned()),
            };
            Some((index_of(&row.item_id)?, gear))
        })
        .collect()
}

/// The items of `tables` whose use puts an effect on the player that gives health, by the client
/// item index `index_of` gives them.
fn healing(tables: &Tables, index_of: impl Fn(&str) -> Option<u32>) -> BTreeMap<u32, HealingItem> {
    let effects: HashMap<String, u32> = tables
        .status_effect_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let health = u32::try_from(row.health?)
                .ok()
                .filter(|health| *health > 0)?;
            Some((row.status_id.to_ascii_lowercase(), health))
        })
        .collect();
    // A potion has a wait before the next one; raw food heals a little and has none.
    let potions: HashMap<String, (u32, u64)> = tables
        .consumable_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|row| row.disable_use_in_combat != Some(true))
        .filter_map(|row| {
            let wait_s = u64::try_from(row.cooldown_duration?).ok()?;
            let health = row
                .add_status_effects
                .as_deref()?
                .split(CLASS_SEPARATOR)
                .filter_map(|effect| effects.get(&effect.trim().to_ascii_lowercase()))
                .max()?;
            (wait_s > 0).then(|| {
                (
                    row.consumable_id.to_ascii_lowercase(),
                    (*health, wait_s * MS_PER_S),
                )
            })
        })
        .collect();
    tables
        .master_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let stats = row.item_stats_ref.as_ref().unwrap_or(&row.item_id);
            let (health, cooldown_ms) = *potions.get(&stats.to_ascii_lowercase())?;
            let healing = HealingItem {
                item: row.item_id.clone(),
                level: whole(row.required_level),
                health,
                cooldown_ms,
            };
            Some((index_of(&row.item_id)?, healing))
        })
        .collect()
}

/// The wire index of the empty perk that each gem and charm of `tables` fills
/// (`ResourceItemDefinitions.SocketType`), by the client item index `index_of` gives them.
fn charms(tables: &Tables, index_of: impl Fn(&str) -> Option<u32>) -> BTreeMap<u32, u32> {
    let perks = PerkTable::from_tables(tables);
    tables
        .resource_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let perk = empty_perk(row.socket_type.as_deref()?)?;
            Some((index_of(&row.resource_id)?, perks.wire_index(perk)?))
        })
        .collect()
}

/// The color of each dye of `tables`, by the client item index `index_of` gives it.
fn dyes(tables: &Tables, index_of: impl Fn(&str) -> Option<u32>) -> BTreeMap<u32, u8> {
    tables
        .dye_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            Some((
                index_of(&row.dye_item_id)?,
                u8::try_from(row.color_index).ok()?,
            ))
        })
        .collect()
}

/// The armor skins of `tables`, by the id of the account's collection.
fn armor_skins(tables: &Tables) -> BTreeMap<u32, ArmorSkin> {
    SkinCatalog::from_tables(tables)
        .armor_skins()
        .filter_map(|(skin, slot, looks)| {
            let slot = *ArmorSlot::ALL.get(slot)?;
            Some((skin, ArmorSkin { slot, looks }))
        })
        .collect()
}

/// What one more gear score costs (`GearScoreUpgradeDefinition`).
fn score_upgrades(tables: &Tables) -> BTreeMap<u32, ScoreUpgrade> {
    tables
        .gear_score_upgrade_definition
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let upgrade = ScoreUpgrade {
                currency: row.required_currency_id.clone(),
                quantity: u64::try_from(row.required_currency_quantity).ok()?,
            };
            Some((u32::try_from(row.level).ok()?, upgrade))
        })
        .collect()
}

/// The colors of the mount dyes (`MountDyeItemDefinitions`).
fn mount_dyes(tables: &Tables) -> Vec<u8> {
    tables
        .mount_dye_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| u8::try_from(row.color_index).ok())
        .collect()
}

/// The dye channels that the mounts turn off (`MountData`), of the mounts that turn one off.
fn undyed_channels(tables: &Tables) -> BTreeMap<u32, [bool; MOUNT_DYE_CHANNELS]> {
    let rules = MountRules::from_tables(tables);
    tables
        .mount_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| rules.mount(lowercase_crc32(&row.mount_id)))
        .filter(|mount| mount.disabled_dye_channels.contains(&true))
        .map(|mount| (mount.crc, mount.disabled_dye_channels))
        .collect()
}

/// A cell's count (none or below zero: 0).
fn whole(cell: Option<i64>) -> u32 {
    cell.and_then(|count| u32::try_from(count).ok())
        .unwrap_or_default()
}

/// `builds` with the client item index `index_of` gives each item; an item with none is left
/// out (the client could not name it), and so is a mastery left with no item.
pub fn with_item_indexes(
    mut builds: PlayerBuilds,
    index_of: impl Fn(&str) -> Option<u32>,
) -> PlayerBuilds {
    let mut indexes = BTreeMap::new();
    let mut indexed = |item: &String| match index_of(item) {
        Some(index) => {
            indexes.insert(item.clone(), index);
            true
        }
        None => false,
    };
    for mastery in &mut builds.weapons {
        mastery.items.retain(&mut indexed);
    }
    builds.weapons.retain(|mastery| !mastery.items.is_empty());
    builds.shields.retain(&mut indexed);
    builds.armor.retain(|armor| indexed(&armor.item));
    builds.item_indexes = indexes;
    builds
}

/// The build table of the top character level `max_level`, the weapon masteries `masteries`,
/// the progression points `points`, the tree places `places` (by ability id), the weapon rows
/// `weapons` and the crafted items `items`. A mastery with no weapon item or no tree node is
/// left out.
pub fn build<'a>(
    max_level: u32,
    masteries: impl IntoIterator<Item = MasteryRow<'a>>,
    points: impl IntoIterator<Item = PointRow<'a>>,
    places: &HashMap<&str, NodePlace>,
    weapons: impl IntoIterator<Item = WeaponRow<'a>>,
    items: impl IntoIterator<Item = ItemRow<'a>>,
) -> PlayerBuilds {
    let items: Vec<ItemRow<'a>> = items.into_iter().collect();
    let at_top = |class: &'static str| top_tier_items(&items, class);
    let weapons: HashMap<String, WeaponRow<'a>> = weapons
        .into_iter()
        .map(|weapon| (weapon.0.to_ascii_lowercase(), weapon))
        .collect();
    let mut nodes: BTreeMap<&str, Vec<TreeNode>> = BTreeMap::new();
    for (id, pool, requires) in points {
        if let Some(&(tree, row, active, heals, cooldown_s)) = places.get(id) {
            nodes.entry(pool).or_default().push(TreeNode {
                id: id.to_owned(),
                tree,
                row,
                active,
                heals,
                cooldown_s,
                requires: requires.filter(|text| !text.is_empty()).map(str::to_owned),
            });
        }
    }
    let mut trained: BTreeMap<&str, Vec<(&str, &WeaponRow<'a>)>> = BTreeMap::new();
    for (item, classes, stats, _) in at_top(WEAPON_CLASS) {
        if has_class(classes, SHIELD_CLASS) {
            continue;
        }
        if let Some(weapon) = stats.and_then(|stats| weapons.get(&stats.to_ascii_lowercase())) {
            trained.entry(weapon.1).or_default().push((item, weapon));
        }
    }
    let mut masteries: Vec<MasteryRow<'a>> = masteries.into_iter().collect();
    masteries.sort_unstable();
    masteries.dedup_by_key(|(pool, _, _)| *pool);
    let weapons = masteries
        .into_iter()
        .filter_map(|(pool, point_cap, max_rank)| {
            let trained = trained.get(pool)?;
            let nodes = nodes.remove(pool)?;
            let (_, first) = trained.first()?;
            Some(WeaponMastery {
                pool: pool.to_owned(),
                max_rank,
                point_cap,
                items: sorted(trained.iter().map(|(item, _)| *item)),
                takes_shield: first.2,
                ranged: first.3,
                attribute: scaled_attribute(first.4),
                nodes,
            })
        })
        .collect();
    let shields = sorted(at_top(SHIELD_CLASS).into_iter().map(|(item, _, _, _)| item));
    let mut armor: Vec<ArmorItem> = at_top(ARMOR_CLASS)
        .into_iter()
        .filter_map(|(item, classes, _, _)| {
            let mut parts = classes.split(CLASS_SEPARATOR);
            let slot = parts.clone().find_map(ArmorSlot::of_class)?;
            let weight = parts.find_map(ArmorWeight::of_class)?;
            Some(ArmorItem {
                item: item.to_owned(),
                slot,
                weight,
            })
        })
        .collect();
    armor.sort_by(|left, right| left.item.cmp(&right.item));
    PlayerBuilds {
        max_level,
        weapons,
        shields,
        armor,
        item_indexes: BTreeMap::new(),
        gear: BTreeMap::new(),
        ..PlayerBuilds::default()
    }
}

/// The rows of `items` of the item class `class` at the highest tier that class has.
fn top_tier_items<'a>(items: &[ItemRow<'a>], class: &str) -> Vec<ItemRow<'a>> {
    let of_class = || {
        items
            .iter()
            .filter(|(_, classes, _, _)| has_class(classes, class))
    };
    let tier = of_class().map(|(_, _, _, tier)| *tier).max();
    of_class()
        .filter(|(_, _, _, item_tier)| Some(*item_tier) == tier)
        .copied()
        .collect()
}

/// Whether the `ItemClass` list `classes` names `class`.
fn has_class(classes: &str, class: &str) -> bool {
    classes.split(CLASS_SEPARATOR).any(|part| part == class)
}

/// The attribute of the highest of `scalings` (strength, dexterity, intelligence, focus); the
/// first on a tie.
fn scaled_attribute(scalings: [f64; 4]) -> Attribute {
    SCALED_ATTRIBUTES
        .into_iter()
        .zip(scalings)
        .reduce(|best, next| if next.1 > best.1 { next } else { best })
        .map_or(Attribute::Strength, |(attribute, _)| attribute)
}

/// `ids` as owned strings, sorted.
fn sorted<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut ids: Vec<String> = ids.map(str::to_owned).collect();
    ids.sort_unstable();
    ids
}

/// Writes `builds` to `path`, creating parent folders.
///
/// # Errors
///
/// Returns [`ServiceTableError`] when the file cannot be written.
pub fn write(builds: &PlayerBuilds, path: &Path) -> Result<(), ServiceTableError> {
    service_table::write(builds, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{ContentLayout, PLAYER_BUILDS};

    const GREAT_SWORD: &str = "GreatSwordAbilityTable";
    const SWORD: &str = "SwordAbilityTable";
    const NO_ITEMS: &str = "MusketAbilityTable";
    const POINT_CAP: u32 = 20;
    const MAX_RANK: u16 = 20;
    const MAX_LEVEL: u32 = 65;

    fn places() -> HashMap<&'static str, NodePlace> {
        HashMap::from([
            ("Ability_Greatsword_Combo", (0, 0, true, false, 20)),
            ("Upgrade_Greatsword_Combo_1", (0, 1, false, false, 0)),
            ("Ability_Sword_Leap", (1, 2, true, false, 0)),
        ])
    }

    fn builds() -> PlayerBuilds {
        build(
            MAX_LEVEL,
            [
                (GREAT_SWORD, POINT_CAP, MAX_RANK),
                (SWORD, POINT_CAP, MAX_RANK),
                (NO_ITEMS, POINT_CAP, MAX_RANK),
                (GREAT_SWORD, POINT_CAP, MAX_RANK),
            ],
            [
                ("Ability_Greatsword_Combo", GREAT_SWORD, None),
                (
                    "Upgrade_Greatsword_Combo_1",
                    GREAT_SWORD,
                    Some("Ability_Greatsword_Combo"),
                ),
                ("Ability_Sword_Leap", SWORD, Some("")),
                ("Ability_Musket_Shot", NO_ITEMS, None),
                ("Info_Greatsword_Stance", GREAT_SWORD, None),
            ],
            &places(),
            [
                (
                    "2hGreatSwordT5",
                    GREAT_SWORD,
                    false,
                    false,
                    [1.0, 0.0, 0.0, 0.0],
                ),
                ("SwordT5", SWORD, true, false, [0.65, 0.65, 0.0, 0.0]),
                ("SwordT4", SWORD, true, false, [0.65, 0.65, 0.0, 0.0]),
                ("ShieldT5", SWORD, true, false, [0.0, 0.0, 0.0, 0.0]),
            ],
            [
                (
                    "2hGreatSword_A",
                    "Weapon+EquippableTwoHand+GreatSword",
                    Some("2hGreatSwordT5"),
                    5,
                ),
                (
                    "1hSword_A",
                    "Weapon+EquippableMainHand+Sword",
                    Some("swordt5"),
                    5,
                ),
                (
                    "1hSword_Old",
                    "Weapon+EquippableMainHand+Sword",
                    Some("SwordT4"),
                    4,
                ),
                (
                    "1hShield_A",
                    "Weapon+EquippableOffHand+Shield",
                    Some("ShieldT5"),
                    5,
                ),
                ("HeavyHead_A", "EquippableHead+Armor+Heavy", None, 5),
                ("LightFeet_A", "EquippableFeet+Armor+Light", None, 5),
                ("LightFeet_Old", "EquippableFeet+Armor+Light", None, 4),
            ],
        )
    }

    #[test]
    fn each_mastery_has_its_top_tier_items_and_its_placed_nodes() {
        let builds = builds();
        let pools: Vec<&str> = builds
            .weapons
            .iter()
            .map(|weapon| weapon.pool.as_str())
            .collect();
        assert_eq!(pools, [GREAT_SWORD, SWORD]);
        assert_eq!(builds.max_level, MAX_LEVEL);
        let great_sword = &builds.weapons[0];
        assert_eq!(great_sword.point_cap, POINT_CAP);
        assert_eq!(great_sword.max_rank, MAX_RANK);
        assert_eq!(great_sword.items, ["2hGreatSword_A"]);
        assert!(!great_sword.takes_shield);
        assert_eq!(great_sword.attribute, Attribute::Strength);
        assert_eq!(
            great_sword.nodes,
            [
                TreeNode {
                    id: "Ability_Greatsword_Combo".to_owned(),
                    tree: 0,
                    row: 0,
                    active: true,
                    heals: false,
                    cooldown_s: 20,
                    requires: None,
                },
                TreeNode {
                    id: "Upgrade_Greatsword_Combo_1".to_owned(),
                    tree: 0,
                    row: 1,
                    active: false,
                    heals: false,
                    cooldown_s: 0,
                    requires: Some("Ability_Greatsword_Combo".to_owned()),
                },
            ]
        );
        let sword = &builds.weapons[1];
        assert_eq!(sword.items, ["1hSword_A"]);
        assert!(sword.takes_shield);
        assert_eq!(sword.nodes[0].requires, None);
    }

    #[test]
    fn the_shields_and_armor_are_of_the_top_tier() {
        let builds = builds();
        assert_eq!(builds.shields, ["1hShield_A"]);
        assert_eq!(
            builds.armor,
            [
                ArmorItem {
                    item: "HeavyHead_A".to_owned(),
                    slot: ArmorSlot::Head,
                    weight: ArmorWeight::Heavy,
                },
                ArmorItem {
                    item: "LightFeet_A".to_owned(),
                    slot: ArmorSlot::Feet,
                    weight: ArmorWeight::Light,
                },
            ]
        );
    }

    #[test]
    fn each_item_gets_its_client_index_and_an_item_with_none_is_left_out() {
        const FIRST_INDEX: u32 = 11;
        let indexed = with_item_indexes(builds(), |item| {
            (item != "1hSword_A" && item != "LightFeet_A")
                .then(|| FIRST_INDEX + u32::try_from(item.len()).expect("a short id"))
        });
        let pools: Vec<&str> = indexed
            .weapons
            .iter()
            .map(|weapon| weapon.pool.as_str())
            .collect();
        assert_eq!(pools, [GREAT_SWORD], "the sword has no indexed item");
        assert_eq!(indexed.armor.len(), 1);
        assert_eq!(
            indexed.item_indexes.keys().collect::<Vec<_>>(),
            ["1hShield_A", "2hGreatSword_A", "HeavyHead_A"]
        );
        assert_eq!(indexed.item_indexes["HeavyHead_A"], FIRST_INDEX + 11);
    }

    #[test]
    fn the_table_reads_back_what_was_written() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "25810808");
        let builds = with_item_indexes(builds(), |item| u32::try_from(item.len()).ok());
        write(&builds, &layout.file(PLAYER_BUILDS)).expect("write");
        let read: PlayerBuilds = service_table::load(&layout, PLAYER_BUILDS).expect("load");
        assert_eq!(read, builds);
    }
}
