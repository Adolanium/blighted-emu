// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a kill task counts: the kill types of the vitals tables (`VitalsBaseData`, its level
//! variants and the category groups of `VitalsCategoryData`) and the rule that tells whether an
//! enemy name of a task names a mob. The sim counts kills with it, and the quest guide finds a
//! kill task's places with it.

use std::collections::HashMap;

use nw_formats::objectstream::lowercase_crc32;

use crate::Tables;

/// Separates the categories of a `VitalsCategories` cell.
const CATEGORY_SEPARATOR: char = ',';
/// A vitals id that the level spawns in the place of a second one, and that second one. The tasks
/// of the Eternal Pool's boss key name `BearElemental_Named_ELITE_05WC10`; the level and three
/// retail recordings (capture list 901, 1026 and 1027) spawn its invulnerable form only.
const STANDS_FOR: [(&str, &str); 1] = [(
    "BearElemental_Named_ELITE_05WC10_Invulnerable",
    "BearElemental_Named_ELITE_05WC10",
)];

/// Whether `enemy` names a mob of `vitals_id`, `categories` and spawn categories
/// `spawn_categories` (CRC-32s of the lowercase ids, [`KillTypes::spawn_categories`]): one of
/// its categories or its vitals id, or its spawner's category or that category's group
/// (`Barbary_Lion_16BS12`, `Periville`). Case does not matter.
///
/// The start of an id does not count. The client's help text of `KillEnemyType` asks for a vitals
/// category (`0x143a8ee20`), and a retail kill of `Dynasty_Empress_Pedestal` did not count for
/// `Dynasty_Empress` (capture list 957, 2,038.10 s).
pub fn kills_count(
    enemy: &str,
    vitals_id: &str,
    categories: &[String],
    spawn_categories: &[u32],
) -> bool {
    vitals_id.eq_ignore_ascii_case(enemy)
        || categories
            .iter()
            .any(|category| category.eq_ignore_ascii_case(enemy))
        || spawn_categories.contains(&lowercase_crc32(enemy))
}

/// The categories of a `VitalsCategories` cell (also the recipe list of a multiple recipe task).
pub fn categories_of(cell: &str) -> Vec<String> {
    cell.split(CATEGORY_SEPARATOR)
        .map(str::trim)
        .filter(|category| !category.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The vitals id and categories of every mob type, by the CRC-32 of its lowercase vitals id: what
/// a kill task matches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KillTypes {
    by_vitals: HashMap<u32, (String, Vec<String>)>,
    /// The group of each vitals category (`GroupVitalsCategoryID`), by CRC-32 of the lowercase
    /// ids.
    groups: HashMap<u32, u32>,
    /// The text tag of the name of each vitals category and of each vitals id (`DisplayName`), by
    /// CRC-32 of the lowercase ids.
    names: [HashMap<u32, String>; 2],
}

impl KillTypes {
    /// The kill types of `VitalsBaseData` in `tables` and of their level variants
    /// (`VitalsLevelVariantData`), with the category groups of `VitalsCategoryData`.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::build(
            tables
                .vitals_base_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    let categories = row.vitals_categories.clone().unwrap_or_default();
                    (row.vitals_id.clone(), categories)
                }),
        )
        .with_variants(
            tables
                .vitals_level_variant_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (row.vitals_id.clone(), row.base_vitals_id.clone())),
        )
        .with_groups(
            tables
                .vitals_category_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let group = row
                        .group_vitals_category_id
                        .clone()
                        .filter(|group| !group.is_empty())?;
                    Some((row.vitals_category_id.clone(), group))
                }),
        )
        .with_names(
            tables
                .vitals_category_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (row.vitals_category_id.as_str(), row.display_name.as_deref())),
            tables
                .vitals_level_variant_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (row.vitals_id.as_str(), row.display_name.as_deref()))
                .chain(
                    tables
                        .vitals_base_data
                        .iter()
                        .flat_map(|table| &table.rows)
                        .map(|row| (row.vitals_id.as_str(), row.display_name.as_deref())),
                ),
        )
    }

    /// These kill types with the names (id, `DisplayName`) of the `categories` and of the `vitals`;
    /// of two rows of one id the later one counts.
    pub fn with_names<'a>(
        mut self,
        categories: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
        vitals: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Self {
        fn named<'a>(
            rows: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
        ) -> HashMap<u32, String> {
            rows.into_iter()
                .filter_map(|(id, name)| {
                    let name = name.filter(|name| !name.is_empty())?;
                    Some((lowercase_crc32(id), name.to_owned()))
                })
                .collect()
        }
        self.names = [named(categories), named(vitals)];
        self
    }

    /// The text tag of the name of a mob of vitals id `vitals_id` from a spawner of category
    /// `spawn_category`: the category's, else its own. Observed (retail, 167 death recaps whose
    /// killer the recording shows): `@VC_Damned_Rifleman_M-F_03GC09_ELITE`, and for a category
    /// without a name `@IceGolem_VitalsName`.
    pub fn name_of(&self, vitals_id: u32, spawn_category: Option<u32>) -> Option<&str> {
        let [categories, vitals] = &self.names;
        spawn_category
            .and_then(|category| categories.get(&category))
            .or_else(|| vitals.get(&vitals_id))
            .map(String::as_str)
    }

    /// These kill types with the level variants `variants` (variant vitals id, base vitals id):
    /// a variant is a kill type of its own id with its base type's categories. A variant id that
    /// is a base type too keeps its base row, and a variant of an unknown base is left out.
    /// Observed (data, build 25810808): 7,304 open-world spawns name a variant id only, among
    /// them the `Elk_Strange_48` of `Elk_Stag_Strange_03GC04`'s spawners that the retail capture
    /// `0332_0102_fabulousfurs` killed at 191.9 s and 209.7 s for its two pelts.
    pub fn with_variants(mut self, variants: impl IntoIterator<Item = (String, String)>) -> Self {
        let found: Vec<_> = variants
            .into_iter()
            .filter_map(|(variant, base)| {
                let key = lowercase_crc32(&variant);
                if self.by_vitals.contains_key(&key) {
                    return None;
                }
                let (_, categories) = self.by_vitals.get(&lowercase_crc32(&base))?;
                Some((key, (variant, categories.clone())))
            })
            .collect();
        self.by_vitals.extend(found);
        self
    }

    /// These kill types with the category groups `groups` (category id, group id).
    pub fn with_groups(mut self, groups: impl IntoIterator<Item = (String, String)>) -> Self {
        self.groups = groups
            .into_iter()
            .map(|(category, group)| (lowercase_crc32(&category), lowercase_crc32(&group)))
            .collect();
        self
    }

    /// The CRC-32s of spawn category `spawn_category` and of its groups, the group's group and
    /// on; empty without one.
    pub fn spawn_categories(&self, spawn_category: Option<u32>) -> Vec<u32> {
        let mut found = Vec::new();
        let mut next = spawn_category;
        while let Some(category) = next.filter(|category| !found.contains(category)) {
            found.push(category);
            next = self.groups.get(&category).copied();
        }
        found
    }

    /// The kill types of `rows`: (vitals id, `VitalsCategories` cell).
    pub fn build(rows: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            by_vitals: rows
                .into_iter()
                .map(|(vitals_id, cell)| {
                    let mut categories = categories_of(&cell);
                    categories.extend(
                        STANDS_FOR
                            .iter()
                            .filter(|(id, _)| id.eq_ignore_ascii_case(&vitals_id))
                            .map(|(_, second)| (*second).to_owned()),
                    );
                    (lowercase_crc32(&vitals_id), (vitals_id, categories))
                })
                .collect(),
            groups: HashMap::new(),
            names: Default::default(),
        }
    }

    /// Whether a mob of vitals id `vitals_id` from a spawner of category `spawn_category`
    /// (CRC-32s of the lowercase ids) counts as `enemy` ([`kills_count`]); `false` for vitals
    /// these kill types do not know.
    pub fn spawn_counts(&self, enemy: &str, vitals_id: u32, spawn_category: u32) -> bool {
        self.of(vitals_id).is_some_and(|(id, categories)| {
            kills_count(
                enemy,
                id,
                categories,
                &self.spawn_categories(Some(spawn_category)),
            )
        })
    }

    /// The vitals id and categories of vitals id `vitals_id`.
    pub fn of(&self, vitals_id: u32) -> Option<(&str, &[String])> {
        self.by_vitals
            .get(&vitals_id)
            .map(|(id, categories)| (id.as_str(), categories.as_slice()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build 25810808: the elite rifleman has a name by its category, the ice golem only its own.
    #[test]
    fn a_mob_has_the_name_of_its_category_else_its_own() {
        let types = KillTypes::default().with_names(
            [("Rifleman_Elite", Some("@VC_Rifleman")), ("IceGolem", None)],
            [
                ("Rifleman_60", Some("@Rifleman_VitalsName")),
                ("IceGolem_60", Some("@IceGolem_VitalsName")),
            ],
        );
        let name = |vitals: &str, category: Option<&str>| {
            types.name_of(lowercase_crc32(vitals), category.map(lowercase_crc32))
        };
        assert_eq!(
            name("rifleman_60", Some("rifleman_elite")),
            Some("@VC_Rifleman")
        );
        assert_eq!(name("rifleman_60", None), Some("@Rifleman_VitalsName"));
        assert_eq!(
            name("icegolem_60", Some("icegolem")),
            Some("@IceGolem_VitalsName")
        );
        assert_eq!(name("bear", None), None);
    }

    #[test]
    fn kill_types_name_categories_and_ids_not_their_starts() {
        let categories = categories_of("Corrupted_Sailor_1H_Club_FTUE, Hostile,Corrupted");
        assert!(kills_count(
            "corrupted",
            "Corrupted_Sailor_1H_Club_FTUE",
            &categories,
            &[]
        ));
        // Retail: the pedestal's kill does not count for the empress, and the tutorial's
        // legionnaire counts by the category its card carries.
        assert!(!kills_count(
            "Dynasty_Empress",
            "Dynasty_Empress_Pedestal",
            &categories_of("Dynasty_Empress_Pedestal,Hostile,Dynasty"),
            &[]
        ));
        assert!(!kills_count(
            "Legion_Legionnaire",
            "Legion_Legionnaire_FTUE",
            &[],
            &[]
        ));
        assert!(kills_count(
            "Legion_Legionnaire",
            "Legion_Legionnaire_FTUE",
            &[],
            &[lowercase_crc32("legion_legionnaire")]
        ));
        assert!(!kills_count(
            "Damned_Commander_FTUE",
            "Corruption_Entity",
            &categories,
            &[]
        ));
    }

    #[test]
    fn the_bear_of_the_eternal_pool_counts_for_its_key() {
        let types = KillTypes::build([(
            "BearElemental_Named_ELITE_05WC10_Invulnerable".to_owned(),
            "BearElemental_Named_ELITE_05WC10_Invulnerable,Hostile".to_owned(),
        )]);
        let bear = lowercase_crc32("bearelemental_named_elite_05wc10_invulnerable");
        assert!(types.spawn_counts("BearElemental_Named_ELITE_05WC10", bear, bear));
    }

    #[test]
    fn a_kill_counts_by_its_spawners_category_and_its_group() {
        // Client row `16_Side_20_d_03_gather_heart` drops from `Barbary_Lion_16BS12`, the
        // category 9 of the level's point spawners give their `Barbary_Lion` mobs.
        let spawner = [lowercase_crc32("barbary_lion_16bs12")];
        assert!(kills_count(
            "Barbary_Lion_16BS12",
            "Barbary_Lion",
            &[],
            &spawner
        ));
        assert!(!kills_count(
            "Barbary_Lion_16BS12",
            "Barbary_Lion",
            &[],
            &[]
        ));
        assert!(!kills_count(
            "Barbary_Lion_16BS12",
            "Barbary_Lion",
            &[],
            &[lowercase_crc32("barbary_lion_16bs05")]
        ));
        // `VitalsCategoryData`: `Bloated_Corpse_13WF08a` is in the group `Periville`.
        let types = KillTypes::default()
            .with_groups([("Bloated_Corpse_13WF08a".to_owned(), "Periville".to_owned())]);
        let corpse = types.spawn_categories(Some(lowercase_crc32("bloated_corpse_13wf08a")));
        assert!(kills_count("Periville", "Bloated_Corpse", &[], &corpse));
        assert!(types.spawn_categories(None).is_empty());
    }

    #[test]
    fn kill_types_are_found_by_vitals_crc() {
        let types = KillTypes::build([(
            "Corruption_Entity".to_owned(),
            "Corruption_Entity,Hostile,Corrupted".to_owned(),
        )]);
        let (id, categories) = types
            .of(lowercase_crc32("corruption_entity"))
            .expect("type");
        assert_eq!(id, "Corruption_Entity");
        assert_eq!(categories, ["Corruption_Entity", "Hostile", "Corrupted"]);
        assert_eq!(types.of(0), None);
    }

    #[test]
    fn a_level_variant_is_a_kill_type_with_its_base_categories() {
        // Client rows: `Elk_Strange_48` is a level variant of `Elk_Strange_40`; the spawners of
        // `0332_0102_fabulousfurs` give it the category `Elk_Stag_Strange_03GC04`.
        let types = KillTypes::build([
            ("Elk_Strange_40".to_owned(), "Elk,Beast,Prey".to_owned()),
            (
                "Barbary_Lion_62".to_owned(),
                "Barbary_Lion_62,Hostile".to_owned(),
            ),
        ])
        .with_variants([
            ("Elk_Strange_48".to_owned(), "Elk_Strange_40".to_owned()),
            ("Barbary_Lion_62".to_owned(), "Barbary_Lion_62".to_owned()),
            ("Ghost_Unknown_60".to_owned(), "Ghost_Unknown".to_owned()),
        ]);
        let (id, categories) = types
            .of(lowercase_crc32("elk_strange_48"))
            .expect("variant");
        assert_eq!(id, "Elk_Strange_48");
        assert_eq!(categories, ["Elk", "Beast", "Prey"]);
        let spawner = [lowercase_crc32("elk_stag_strange_03gc04")];
        assert!(kills_count(
            "Elk_Stag_Strange_03GC04",
            id,
            categories,
            &spawner
        ));
        assert!(kills_count("Elk", id, categories, &[]));
        let (lion, lion_categories) = types.of(lowercase_crc32("barbary_lion_62")).expect("base");
        assert_eq!(lion, "Barbary_Lion_62");
        assert_eq!(lion_categories, ["Barbary_Lion_62", "Hostile"]);
        assert_eq!(types.of(lowercase_crc32("ghost_unknown_60")), None);
    }

    #[test]
    fn the_content_level_variants_are_kill_types() {
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let types = KillTypes::from_tables(&bundle.tables);
        for (variant, category) in [
            ("Elk_Strange_48", "Elk"),
            ("Pig_Domestic_49", "Pig"),
            ("Legion_Sagittarii_61", "Legion_Sagittarii"),
            ("Elk_Stag_38", "Elk"),
        ] {
            let (id, categories) = types
                .of(lowercase_crc32(variant))
                .unwrap_or_else(|| panic!("{variant}"));
            assert!(kills_count(category, id, categories, &[]), "{variant}");
        }
    }

    #[test]
    fn a_spawn_counts_by_its_vitals_or_its_spawners_category() {
        // Data, build 25810808: `02A_Side06_01_Kill_Bears` names `Bear_Black_02BW08`, the
        // category of the spawners of the `Bear_Black_34` mobs the server's quest walk killed.
        let types = KillTypes::build([("Bear_Black_34".to_owned(), "Bear,Hostile".to_owned())]);
        let bear = lowercase_crc32("bear_black_34");
        let spawner = lowercase_crc32("bear_black_02bw08");
        assert!(types.spawn_counts("Bear_Black_02BW08", bear, spawner));
        assert!(types.spawn_counts("Bear", bear, 0), "by its categories");
        assert!(!types.spawn_counts("Bear_Black_02BW08", bear, 0));
        assert!(
            !types.spawn_counts("Bear_Black_02BW08", spawner, spawner),
            "vitals the kill types do not know"
        );
    }
}
