// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the player's Slayer script asks of an item's rows: its classes
//! (`MasterItemDefinitions.ItemClass`) and, for an item with a weapon row (`ItemStatsRef`), the
//! tags the item gives each hand and the gathering types of a tool.

use std::collections::{BTreeMap, HashMap, HashSet};

use nw_formats::objectstream::lowercase_crc32;

use crate::combat::CombatSource;
use crate::player_attacks::stance_tags;

/// Between the names of an `ItemClass` cell and of a `GatheringTypes` cell
/// (`DrumPlaying+MusicalPerformances`).
const NAME_SEPARATOR: char = '+';

/// One item as the script knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerItem {
    /// Its classes.
    pub classes: Vec<String>,
    /// It has a weapon row: a weapon, a shield or a tool.
    pub weapon: bool,
    /// The weapon row's `MannequinTag` tags.
    pub tags: Vec<String>,
    /// The weapon row's `OffHandMannequinTag` tags.
    pub off_hand_tags: Vec<String>,
    /// The CRC-32 of the lowercase name of each of the weapon row's `GatheringTypes`.
    pub gathers: Vec<u32>,
    /// The weapon row's `AmmoType`; `None` for a weapon that shoots nothing.
    pub ammo_type: Option<String>,
    /// The weapon row's combo points; `None` for a weapon with none.
    pub combo: Option<ComboRule>,
}

/// The combo points of a weapon (build 25810808: the daggers alone, 6 for 10 s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComboRule {
    /// The most points (`MaxNumComboPoints`).
    pub most: u32,
    /// How long they stay after the last one (`ComboPointsClearDuration`), ms.
    pub clear_ms: u64,
}

/// The items by lowercase id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerItems {
    items: BTreeMap<String, PlayerItem>,
}

/// The names of a cell, trimmed, none empty.
fn names(cell: &str) -> impl Iterator<Item = &str> {
    cell.split(NAME_SEPARATOR)
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

impl PlayerItems {
    /// The items of `source`.
    #[must_use]
    pub fn of(source: &CombatSource) -> Self {
        let by_weapon = |cells: &[(String, String)]| -> HashMap<String, String> {
            cells
                .iter()
                .map(|(weapon, cell)| (weapon.to_lowercase(), cell.clone()))
                .collect()
        };
        let weapons: HashSet<String> = source
            .weapons
            .iter()
            .map(|(id, _)| id.to_lowercase())
            .collect();
        let tags = by_weapon(&source.weapon_tags);
        let off_hand_tags = by_weapon(&source.off_hand_tags);
        let gathers = by_weapon(&source.gathering_types);
        let ammo_types = by_weapon(&source.ammo_types);
        let combos: HashMap<String, ComboRule> = source
            .combo_rules
            .iter()
            .map(|(weapon, rule)| (weapon.to_lowercase(), *rule))
            .collect();
        let mut items: BTreeMap<String, PlayerItem> = BTreeMap::new();
        for (id, classes) in &source.item_classes {
            items.entry(id.to_lowercase()).or_default().classes =
                names(classes).map(str::to_owned).collect();
        }
        for (id, stats) in &source.item_stats {
            let weapon = stats.to_lowercase();
            let item = items.entry(id.to_lowercase()).or_default();
            if !weapons.contains(&weapon) {
                continue;
            }
            let tags_of = |cells: &HashMap<String, String>| {
                cells
                    .get(&weapon)
                    .map(|cell| stance_tags(cell))
                    .unwrap_or_default()
            };
            item.weapon = true;
            item.tags = tags_of(&tags);
            item.off_hand_tags = tags_of(&off_hand_tags);
            item.gathers = gathers
                .get(&weapon)
                .map(|cell| names(cell).map(lowercase_crc32).collect())
                .unwrap_or_default();
            item.ammo_type = ammo_types.get(&weapon).cloned();
            item.combo = combos.get(&weapon).copied();
        }
        Self { items }
    }

    /// Every item with its lowercase id.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &PlayerItem)> {
        self.items.iter().map(|(id, item)| (id.as_str(), item))
    }

    /// The item `item_id` (any case); `None` for an id with no row.
    #[must_use]
    pub fn get(&self, item_id: &str) -> Option<&PlayerItem> {
        self.items.get(&item_id.to_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::Tables;
    use crate::table::Table;

    fn table<T>(rows: Vec<T>) -> Table<T> {
        Table {
            source_path: String::new(),
            unique_id: String::new(),
            rows,
        }
    }

    /// No weapon of the build needs an attribute, so the server has no rule for them.
    #[test]
    #[ignore = "needs the build 25810808 content bundle in NW_CONTENT_DIR"]
    fn no_weapon_needs_an_attribute() {
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let tables = &bundle.tables.weapon_item_definitions;
        for row in tables.iter().flat_map(|table| &table.rows) {
            let needs = [
                row.required_strength,
                row.required_dexterity,
                row.required_intelligence,
                row.required_focus,
            ];
            let needs = needs.into_iter().flatten().any(|need| need > 0);
            assert!(!needs, "{}", row.weapon_id);
        }
    }

    /// An item with a weapon row gives that row's tags and types; one with none gives its
    /// classes alone. The case of an id does not matter.
    #[test]
    fn an_item_gives_its_classes_and_its_weapon_row() {
        const PICK: &str = "PickT1";
        const POTION: &str = "PotionT1";
        let master = |id: &str, class: &str, stats: Option<&str>| {
            serde_json::from_value(serde_json::json!({
                "item_id": id, "item_class": class, "item_stats_ref": stats,
            }))
            .expect("item row")
        };
        let weapon = serde_json::from_value(serde_json::json!({
            "weapon_id": "picks", "mannequin_tag": "2H_Melee, Pick", "ammo_type": "Thrown",
            "gathering_types": "Mining+Cutting",
        }))
        .expect("weapon row");
        let items = PlayerItems::of(&CombatSource::from_tables(&Tables {
            master_item_definitions: vec![table(vec![
                master(PICK, "EquippableTool+PickAxe", Some("Picks")),
                master(POTION, "Consumable", None),
            ])],
            weapon_item_definitions: vec![table(vec![weapon])],
            ..Tables::default()
        }));
        let own = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(
            items.get("pickt1"),
            Some(&PlayerItem {
                classes: own(&["EquippableTool", "PickAxe"]),
                weapon: true,
                tags: own(&["2H_Melee", "Pick"]),
                off_hand_tags: Vec::new(),
                gathers: vec![lowercase_crc32("mining"), lowercase_crc32("cutting")],
                ammo_type: Some("Thrown".to_owned()),
                combo: None,
            })
        );
        let potion = items.get(POTION).expect("the potion");
        assert!(!potion.weapon && potion.classes == ["Consumable"]);
        assert_eq!(items.get("none"), None);
    }
}
