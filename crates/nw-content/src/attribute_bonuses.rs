// SPDX-License-Identifier: AGPL-3.0-or-later
//! The abilities an attribute value turns on (abilities design note, 2026-10-31): each
//! `AttributeDefinition` row names, in `EquipAbilities`, the `AttributeThresholdAbilityTable`
//! abilities a value of its `Level` or more holds (Focus 100: `Foc_Bonus_100_1,Foc_Bonus_100_2`).
//! Their `AbilityData` cells change the mana and the cooldowns: `MaxMana` (Focus 100: 0.1),
//! `ManaRate` (Focus 100: 0.2) and `CooldownTimer` (Focus 25: -0.03), each a share added to 1.
//! **Observed** (retail `general-other-01`, Focus 250): a mana max of 110, the 100 of
//! `ManaBaseMax` and the 0.1 of `Foc_Bonus_100_1`.
//!
//! A threshold ability's `OnEquipStatusEffect` is the status effect its holder has while it
//! holds the ability ([`AttributeBonuses::equip_effects`]); Observed (build 25810808): the second
//! ability of each row names one (`Foc_Bonus_50_2`: `ATB_Foc_Bonus_50_2_Effect`), and some first
//! abilities too (`Foc_Bonus_50_1`: `ATB_Foc_Bonus_50_1_Effect`, `HealMod` 0.05). Those of the
//! second abilities hold lasting (`BaseDuration` -1) fishing and gathering stats: gathering efficiency (`EFF_*`, the 25 and 200
//! rows), yield (`MULT_*`, 250), luck (`ROL_*`, Constitution 50 and the 350 rows), the fish size
//! roll (Focus 25, 200, 250) and cast distance (Focus 50, [`crate::fishing`]).

use std::collections::HashMap;

use crate::Tables;
use crate::character_points::ATTRIBUTE_NAMES;
use crate::generated::AbilityData;
use crate::passive_abilities::names_an_event;

/// Separates the abilities of an `EquipAbilities` cell.
const ABILITY_SEPARATOR: char = ',';

/// What the held abilities add to the mana and the cooldowns, as shares of the base.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AbilityStats {
    /// `MaxMana`.
    pub max_mana: f64,
    /// `ManaRate`.
    pub mana_rate: f64,
    /// `CooldownTimer` of every cooldown (below 0: shorter cooldowns); a row with a
    /// `CooldownID` is in [`AttributeBonuses::cooldown_cuts_of`] instead.
    pub cooldown: f64,
}

impl AbilityStats {
    /// These stats of an ability held with potency `potency`.
    fn times(self, potency: f64) -> Self {
        Self {
            max_mana: self.max_mana * potency,
            mana_rate: self.mana_rate * potency,
            cooldown: self.cooldown * potency,
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            max_mana: self.max_mana + other.max_mana,
            mana_rate: self.mana_rate + other.mana_rate,
            cooldown: self.cooldown + other.cooldown,
        }
    }
}

/// The share that a held ability's `CooldownTimer` adds to the cooldowns it starts: none for a
/// row with `CDRImmediatelyOptions` and an event, whose timer cuts running cooldowns once at it
/// ([`crate::passive_abilities`]). A row with the option and no event stands while held: the gear
/// perk `Global_Common_CDR` among them (**Observed**: the client's `FUN_1467f4b70` adds up every
/// held row but the consumable ones; live 2026-12-27, three such perks at gear score 725 made the
/// client's Shockwave 17.8 s where ours sent 19.4 s). Build 25810808: the flail's
/// `Upgrade_Flail_Slam_Upgrade1` cuts its Slam on a hit; `Foc_Bonus_350_1` cuts all when a
/// heart rune is used. Ours once added those event rows to every cooldown: the server's flail
/// and life staff cooldowns ended before the client's, and the client played no animation for a
/// press the server took (live 2026-11-14). None either for a row `of_consumables`
/// (`OnUsedConsumable`): the client leaves it out of an ability's whole time. Build 25810808:
/// 7 rows, the potion perks of the earrings. Ours added them to every weapon cooldown, and the
/// client's icon shows no number for more than its whole time
/// (`GlobalPerk_Artifact_Set1_Earring1_2`: 0.25 more).
fn lasting_cooldown(row: &AbilityData) -> f64 {
    let once = row
        .cdr_immediately_options
        .as_deref()
        .is_some_and(|options| !options.trim().is_empty())
        && names_an_event(row);
    if once || row.on_used_consumable.unwrap_or_default() {
        return 0.0;
    }
    row.cooldown_timer.unwrap_or_default()
}

/// The `CooldownID` of `row`: the one ability its cooldown share is for.
fn cooldown_of(row: &AbilityData) -> Option<&str> {
    row.cooldown_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// How many held copies of the ability of `row` count (`IsStackableAbility`, `IsStackableMax`).
fn copies_of(row: &AbilityData) -> usize {
    if row.is_stackable_ability != Some(true) {
        return 1;
    }
    row.is_stackable_max
        .and_then(|max| usize::try_from(max).ok())
        .unwrap_or(usize::MAX)
}

/// The threshold abilities of every attribute and their stats.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AttributeBonuses {
    /// Attribute id, the `Level` from which they hold, and the abilities.
    thresholds: Vec<(u32, u32, Vec<String>)>,
    /// The stats of the abilities, by lowercase `AbilityID`.
    stats: HashMap<String, AbilityStats>,
    /// The `OnEquipStatusEffect` of the threshold abilities that have one, by lowercase
    /// `AbilityID`.
    equip_effects: HashMap<String, String>,
    /// The `NumFreeCooldownsPerUse` of the abilities that have some, with the `CooldownID` they
    /// give them to, by lowercase `AbilityID`. Build 25810808: `Ability_Musket_ShootersStance`
    /// 2 and `Upgrade_Musket_Shooters_ShootMore` 2 (`Ability_Musket_ShootersStance`),
    /// `Upgrade_Musket_DoubleTrap` 1 (`Ability_Musket_Traps`); no other row.
    free_cooldowns: HashMap<String, (String, u32)>,
    /// The `CooldownTimer` of the rows that name a `CooldownID`, with it, by lowercase
    /// `AbilityID`.
    cooldown_cuts: HashMap<String, (String, f64)>,
    /// How many held copies of an ability with stats count, by lowercase `AbilityID`; an ability
    /// without an entry counts every copy.
    copies: HashMap<String, usize>,
}

impl AttributeBonuses {
    /// The bonuses of `tables`: the `EquipAbilities` of each attribute table's rows, and the
    /// `MaxMana`, `ManaRate` and lasting `CooldownTimer` ([`lasting_cooldown`]) of every
    /// `AbilityData` row.
    pub fn from_tables(tables: &Tables) -> Self {
        let thresholds = tables.attribute_definition.iter().flat_map(|table| {
            let attribute = ATTRIBUTE_NAMES
                .iter()
                .position(|name| name.eq_ignore_ascii_case(&table.unique_id));
            table.rows.iter().filter_map(move |row| {
                let attribute = u32::try_from(attribute?).ok()?;
                Some((
                    attribute,
                    u32::try_from(row.level).ok()?,
                    row.equip_abilities.as_deref()?.to_owned(),
                ))
            })
        });
        let stats = tables
            .ability_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| {
                (
                    row.ability_id.clone(),
                    AbilityStats {
                        max_mana: row.max_mana.unwrap_or_default(),
                        mana_rate: row.mana_rate.unwrap_or_default(),
                        cooldown: cooldown_of(row).map_or_else(|| lasting_cooldown(row), |_| 0.0),
                    },
                )
            })
            .filter(|(_, stats)| *stats != AbilityStats::default());
        let equip_effects = tables
            .ability_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let effect = row.on_equip_status_effect.as_deref()?.trim();
                (!effect.is_empty()).then(|| (row.ability_id.clone(), effect.to_owned()))
            });
        let free_cooldowns = tables
            .ability_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let count = u32::try_from(row.num_free_cooldowns_per_use?).ok()?;
                let cooldown = row.cooldown_id.as_deref()?.trim();
                (count > 0 && !cooldown.is_empty())
                    .then(|| (row.ability_id.clone(), (cooldown.to_owned(), count)))
            });
        let rows = || tables.ability_data.iter().flat_map(|table| &table.rows);
        let cooldown_cuts = rows().filter_map(|row| {
            let share = lasting_cooldown(row);
            let id = cooldown_of(row).filter(|_| share != 0.0)?;
            Some((row.ability_id.clone(), (id.to_owned(), share)))
        });
        let copies = rows().map(|row| (row.ability_id.clone(), copies_of(row)));
        Self::build(thresholds, stats)
            .with_equip_effects(equip_effects)
            .with_free_cooldowns(free_cooldowns)
            .with_cooldown_cuts(cooldown_cuts)
            .with_copies(copies)
    }

    /// These bonuses with the cooldown shares `cuts` (ability id, its `CooldownID` and share).
    #[must_use]
    pub fn with_cooldown_cuts(
        mut self,
        cuts: impl IntoIterator<Item = (String, (String, f64))>,
    ) -> Self {
        self.cooldown_cuts = cuts
            .into_iter()
            .map(|(ability, cut)| (ability.to_lowercase(), cut))
            .collect();
        self
    }

    /// These bonuses with the counted copies `copies` (ability id, count).
    #[must_use]
    pub fn with_copies(mut self, copies: impl IntoIterator<Item = (String, usize)>) -> Self {
        self.copies = copies
            .into_iter()
            .map(|(ability, count)| (ability.to_lowercase(), count))
            .collect();
        self
    }

    /// Those of `abilities` (any case, each with its potency) that count, in lowercase: no more
    /// copies of one than its row allows.
    fn counted<'a>(
        &self,
        abilities: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> impl Iterator<Item = (String, f64)> {
        let mut held: HashMap<String, usize> = HashMap::new();
        abilities
            .into_iter()
            .map(|(ability, potency)| (ability.to_lowercase(), potency))
            .filter(move |(ability, _)| {
                let count = held.entry(ability.clone()).or_default();
                *count += 1;
                self.copies.get(ability).is_none_or(|most| *count <= *most)
            })
    }

    /// Each cooldown id that one of `abilities` (any case, with its potency) cuts, with the
    /// share.
    pub fn cooldown_cuts_of<'a>(
        &self,
        abilities: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> impl Iterator<Item = (&str, f64)> {
        self.counted(abilities).filter_map(|(ability, potency)| {
            let (id, share) = self.cooldown_cuts.get(&ability)?;
            Some((id.as_str(), share * potency))
        })
    }

    /// These bonuses with the free cooldowns `free` (ability id, its `CooldownID` and
    /// `NumFreeCooldownsPerUse`).
    #[must_use]
    pub fn with_free_cooldowns(
        mut self,
        free: impl IntoIterator<Item = (String, (String, u32))>,
    ) -> Self {
        self.free_cooldowns = free
            .into_iter()
            .map(|(ability, free)| (ability.to_lowercase(), free))
            .collect();
        self
    }

    /// Each cooldown id that one of `abilities` (any case) gives free uses of, with their count.
    pub fn free_cooldowns_of<'a>(
        &self,
        abilities: impl IntoIterator<Item = &'a str>,
    ) -> impl Iterator<Item = (&str, u32)> {
        abilities
            .into_iter()
            .filter_map(|ability| self.free_cooldowns.get(&ability.to_lowercase()))
            .map(|(id, count)| (id.as_str(), *count))
    }

    /// These bonuses with the `OnEquipStatusEffect` of their threshold abilities among
    /// `effects` (ability id, status id); an ability of no threshold is left out.
    #[must_use]
    pub fn with_equip_effects(
        mut self,
        effects: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        let threshold: std::collections::HashSet<String> = self
            .thresholds
            .iter()
            .flat_map(|(_, _, abilities)| abilities.iter().map(|ability| ability.to_lowercase()))
            .collect();
        self.equip_effects = effects
            .into_iter()
            .map(|(ability, effect)| (ability.to_lowercase(), effect))
            .filter(|(ability, _)| threshold.contains(ability))
            .collect();
        self
    }

    /// The bonuses of the `thresholds` (attribute id, level, `EquipAbilities` cell) and the
    /// ability `stats` (id, stats).
    pub fn build(
        thresholds: impl IntoIterator<Item = (u32, u32, String)>,
        stats: impl IntoIterator<Item = (String, AbilityStats)>,
    ) -> Self {
        Self {
            thresholds: thresholds
                .into_iter()
                .map(|(attribute, level, cell)| {
                    let abilities = cell
                        .split(ABILITY_SEPARATOR)
                        .map(str::trim)
                        .filter(|ability| !ability.is_empty())
                        .map(str::to_owned)
                        .collect();
                    (attribute, level, abilities)
                })
                .collect(),
            stats: stats
                .into_iter()
                .map(|(id, stats)| (id.to_lowercase(), stats))
                .collect(),
            equip_effects: HashMap::new(),
            free_cooldowns: HashMap::new(),
            cooldown_cuts: HashMap::new(),
            copies: HashMap::new(),
        }
    }

    /// The abilities that the attribute values `value_of` (attribute id to its value) hold.
    pub fn abilities(&self, value_of: impl Fn(u32) -> u32) -> Vec<&str> {
        self.thresholds
            .iter()
            .filter(|(attribute, level, _)| value_of(*attribute) >= *level)
            .flat_map(|(_, _, abilities)| abilities.iter().map(String::as_str))
            .collect()
    }

    /// The status effects that the threshold abilities among `abilities` (any case) hold.
    pub fn equip_effects<'a>(
        &'a self,
        abilities: impl IntoIterator<Item = &'a str>,
    ) -> impl Iterator<Item = &'a str> {
        abilities
            .into_iter()
            .filter_map(|ability| self.equip_effects.get(&ability.to_lowercase()))
            .map(String::as_str)
    }

    /// The summed stats of `abilities` (any case, each with the potency it is held with; one
    /// without stats adds nothing).
    pub fn stats_of<'a>(
        &self,
        abilities: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> AbilityStats {
        self.counted(abilities)
            .filter_map(|(ability, potency)| Some(self.stats.get(&ability)?.times(potency)))
            .fold(AbilityStats::default(), AbilityStats::plus)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOCUS: u32 = 1;
    const STRENGTH: u32 = 2;
    const PLAIN: f64 = 1.0;

    /// The Focus rows 25 and 100 and their abilities (build 25810808).
    fn bonuses() -> AttributeBonuses {
        AttributeBonuses::build(
            [
                (FOCUS, 25, "Foc_Bonus_25_1,Foc_Bonus_25_2".to_owned()),
                (FOCUS, 100, "Foc_Bonus_100_1, Foc_Bonus_100_2".to_owned()),
                (STRENGTH, 25, "Str_Bonus_25_1".to_owned()),
            ],
            [
                (
                    "Foc_Bonus_25_1".to_owned(),
                    AbilityStats {
                        cooldown: -0.03,
                        ..AbilityStats::default()
                    },
                ),
                (
                    "Foc_Bonus_100_1".to_owned(),
                    AbilityStats {
                        max_mana: 0.1,
                        mana_rate: 0.2,
                        ..AbilityStats::default()
                    },
                ),
            ],
        )
    }

    #[test]
    fn a_cooldown_share_counts_no_more_copies_than_its_row_allows() {
        const PERK: &str = "Global_Common_CDR";
        const SCOPED: &str = "Perk_Of_One_Ability";
        const MOST: usize = 3;
        const SHARE: f64 = -0.02;
        let bonuses = AttributeBonuses::build(
            [],
            [(
                PERK.to_owned(),
                AbilityStats {
                    cooldown: SHARE,
                    ..AbilityStats::default()
                },
            )],
        )
        .with_cooldown_cuts([(SCOPED.to_owned(), ("Ability_One".to_owned(), SHARE))])
        .with_copies([(PERK.to_owned(), MOST), (SCOPED.to_owned(), 1)]);
        let held = bonuses.stats_of([(PERK, PLAIN); MOST + 1]);
        assert!((held.cooldown - SHARE * MOST as f64).abs() < 1e-9);
        let cuts: Vec<_> = bonuses
            .cooldown_cuts_of([(SCOPED, 1.5), (SCOPED, 1.5)])
            .collect();
        assert_eq!(cuts, [("Ability_One", SHARE * 1.5)]);
    }

    /// Build 25810808: Shooter's Stance gives 2 free cooldowns and Shoot More 2 more; Double
    /// Trap gives the trap's 1. An ability that is not held gives none.
    #[test]
    fn the_held_abilities_add_up_their_free_cooldowns_of_one_cooldown() {
        const STANCE: &str = "Ability_Musket_ShootersStance";
        const SHOOT_MORE: &str = "Upgrade_Musket_Shooters_ShootMore";
        const TRAPS: &str = "Ability_Musket_Traps";
        const DOUBLE_TRAP: &str = "Upgrade_Musket_DoubleTrap";
        let bonuses = AttributeBonuses::default().with_free_cooldowns([
            (STANCE.to_owned(), (STANCE.to_owned(), 2)),
            (SHOOT_MORE.to_owned(), (STANCE.to_owned(), 2)),
            (DOUBLE_TRAP.to_owned(), (TRAPS.to_owned(), 1)),
        ]);
        let free = |abilities: &[&'static str], cooldown: &str| -> u32 {
            bonuses
                .free_cooldowns_of(abilities.iter().copied())
                .filter(|(id, _)| *id == cooldown)
                .map(|(_, count)| count)
                .sum()
        };
        assert_eq!(free(&[STANCE], STANCE), 2);
        assert_eq!(free(&[STANCE, SHOOT_MORE], STANCE), 4);
        assert_eq!(free(&[STANCE, DOUBLE_TRAP], TRAPS), 1);
        assert_eq!(free(&[STANCE, SHOOT_MORE], TRAPS), 0);
    }

    #[test]
    fn an_attribute_value_holds_the_abilities_of_its_rows_and_their_stats_add_up() {
        let bonuses = bonuses();
        let focus = |value: u32| move |attribute: u32| if attribute == FOCUS { value } else { 5 };
        assert!(bonuses.abilities(focus(24)).is_empty());
        assert_eq!(
            bonuses.abilities(focus(250)),
            [
                "Foc_Bonus_25_1",
                "Foc_Bonus_25_2",
                "Foc_Bonus_100_1",
                "Foc_Bonus_100_2"
            ]
        );
        let held = bonuses.abilities(focus(250));
        let stats = bonuses.stats_of(held.iter().map(|ability| (*ability, PLAIN)));
        assert!((stats.max_mana - 0.1).abs() < 1e-9);
        assert!((stats.mana_rate - 0.2).abs() < 1e-9);
        assert!((stats.cooldown + 0.03).abs() < 1e-9);
        assert_eq!(
            bonuses.stats_of([("foc_bonus_25_2", PLAIN)]),
            AbilityStats::default()
        );
        let perk = bonuses.stats_of([("Foc_Bonus_100_1", 2.5)]);
        assert!((perk.max_mana - 0.25).abs() < 1e-9, "a worn perk's potency");
    }

    fn row(mut cells: serde_json::Value) -> AbilityData {
        cells["ability_id"] = "row".into();
        serde_json::from_value(cells).expect("ability row")
    }

    #[test]
    fn a_cooldown_cut_at_an_event_is_no_lasting_share() {
        let share = |cells| lasting_cooldown(&row(cells));
        let held = serde_json::json!({ "cooldown_timer": -0.03 });
        assert!((share(held) + 0.03).abs() < 1e-9);
        let at_hit = serde_json::json!({
            "cooldown_timer": -0.05, "cdr_immediately_options": "AbilitySpecific", "on_hit": true
        });
        assert_eq!(share(at_hit), 0.0);
        // the gear perk: the option and no event stands while held
        let gear = serde_json::json!({
            "cooldown_timer": -0.07, "cdr_immediately_options": "All"
        });
        assert!((share(gear) + 0.07).abs() < 1e-9);
        assert_eq!(share(serde_json::json!({})), 0.0);
    }

    #[test]
    fn a_potion_perk_leaves_the_ability_cooldowns() {
        let potion = serde_json::json!({ "cooldown_timer": 0.25, "on_used_consumable": true });
        assert_eq!(lasting_cooldown(&row(potion)), 0.0);
    }

    /// The real rows: Focus 25 cuts every cooldown by 3 %; Focus 350 and the Slam's first
    /// upgrade cut only at their events (build 25810808).
    #[test]
    #[ignore = "needs the build 25810808 content bundle in NW_CONTENT_DIR"]
    fn the_real_event_cuts_are_no_lasting_share() {
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let bonuses = AttributeBonuses::from_tables(&bundle.tables);
        assert!((bonuses.stats_of([("Foc_Bonus_25_1", PLAIN)]).cooldown + 0.03).abs() < 1e-9);
        // three of the gear perk count, a fourth does not
        let worn = [("Global_Common_CDR", PLAIN); 4];
        assert!((bonuses.stats_of(worn).cooldown + 0.06).abs() < 1e-9);
        let stands = bonuses.stats_of([("Global_Shield_Kite", PLAIN)]);
        assert!((stands.cooldown + 0.01).abs() < 1e-9);
        let one_ability: Vec<_> = bonuses
            .cooldown_cuts_of([("GlobalPerk_Ability_IceGauntlet_DeadlyFrost", PLAIN)])
            .collect();
        assert_eq!(one_ability.len(), 1);
        assert!((one_ability[0].1 + 0.03).abs() < 1e-9);
        for event_cut in [
            "Global_Weapon_CDRBasic",
            "Blunderbuss_FuturePlanning",
            "CDROnDodgePerk1",
            "Foc_Bonus_350_1",
            "Ability_Perk_Earring_PotionCDR",
            "GlobalPerk_Artifact_Set1_Earring1_2",
            "GlobalPerk_RechargePotion",
            "Upgrade_Flail_Slam_Upgrade1",
            "Passive_Flail_Eldritch_Passive2",
            "GlobalPerk_Ability_Flail_DefensiveStrike",
        ] {
            let stats = bonuses.stats_of([(event_cut, PLAIN)]);
            assert_eq!(stats.cooldown, 0.0, "{event_cut}");
        }
    }

    #[test]
    fn a_held_threshold_ability_holds_its_equip_effect() {
        let bonuses = bonuses().with_equip_effects([
            (
                "Foc_Bonus_25_2".to_owned(),
                "ATB_Foc_Bonus_25_2_Effect".to_owned(),
            ),
            ("Not_A_Threshold".to_owned(), "Some_Effect".to_owned()),
        ]);
        let effects: Vec<&str> = bonuses
            .equip_effects(["foc_bonus_25_2", "Foc_Bonus_100_1", "Not_A_Threshold"])
            .collect();
        assert_eq!(effects, ["ATB_Foc_Bonus_25_2_Effect"]);
    }

    /// Focus 50 holds `Foc_Bonus_50_2`, whose effect makes the cast 3 % farther (build 25810808).
    #[test]
    #[ignore = "needs the build 25810808 content bundle in NW_CONTENT_DIR"]
    fn the_real_focus_50_bonus_holds_the_cast_distance_effect() {
        const FOCUS_50: u32 = 50;
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let bonuses = AttributeBonuses::from_tables(&bundle.tables);
        let abilities =
            bonuses.abilities(|attribute| if attribute == FOCUS { FOCUS_50 } else { 0 });
        let effects: Vec<&str> = bonuses.equip_effects(abilities).collect();
        assert_eq!(
            effects,
            [
                "ATB_Foc_Bonus_25_2_Effect",
                "ATB_Foc_Bonus_50_1_Effect",
                "ATB_Foc_Bonus_50_2_Effect"
            ]
        );
        let fishing = crate::fishing::FishingRules::from_tables(&bundle.tables);
        let stats = fishing.effect_stats(effects);
        assert!((stats.cast_distance - 0.03).abs() < 1e-9);
        assert!((stats.modifiers.size - 0.5).abs() < 1e-9);
    }
}
