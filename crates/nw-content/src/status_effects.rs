// SPDX-License-Identifier: AGPL-3.0-or-later
//! The rules of every status effect (`StatusEffectData`, all 36 tables of build 25810808, 4,517
//! rows) and the effects that attack rows put on their target (`DamageData.StatusEffect`).
//!
//! The wire names an effect by its key: the position of the CRC-32 of its lowercase id in the
//! ascending list of the CRC-32 of every row of every `StatusEffectData` table, repeated ids
//! kept, a repeated id at its first position (run-15 combat study, Observed on seven retail
//! captures: `Sanctuary` is in two tables at 1316 and 1317 and always sent as 1316; with the
//! repeats left out every key above 1316 names an unrelated effect). The key is a big-endian
//! `u16` on the wire (`ntohs` in the client's reader).
//!
//! An effect lasts its `BaseDuration` (none: -1 or 0), longer or shorter by the
//! `EffectDurationMods` of the effects the target has whose categories it shares, at most its
//! `DurationMax`. A new application of an effect the target has adds a stack up to `StackMax`
//! (retail `Status_Passive_Lifestaff_Healing_HealingBuffonBasic`: stacks 1, 2, 3, 3, 3 and the
//! application count 1 to 6) and moves its end when `RefreshDuration` is not false. Its potency
//! is one stack's potency times the stacks, at most `PotencyMax`, times one plus the
//! `EffectPotencyMods` of the target's other effects for its categories (retail `FoodRecoveryT5`
//! potency 9 rose to 27 while `Status_OutOfCombat_PassiveRegen`, `PassiveFoodRegen=2`, ran).

use std::collections::HashMap;

use nw_formats::objectstream::lowercase_crc32;

use crate::Tables;
use crate::character_points::ATTRIBUTE_COUNT;
use crate::combat::DamageCategory;
use crate::generated::{AbilityData, StatusEffectData};
use crate::mutations::non_empty;
use crate::passive_abilities::{Compare, list_of};

/// Separates the entries of a list cell (`EffectCategories`, `AddStatusEffects`, mods).
const LIST_SEPARATOR: char = '+';
/// Separates the effects of a `DamageData.StatusEffect` cell (a repeated id adds a stack).
const HIT_EFFECT_SEPARATOR: char = ',';
/// Separates a category from its value in a mod cell (`Root=-0.2`).
const MOD_SEPARATOR: char = '=';
/// The `HitCondition` of an effect that counts the hits its holder takes.
const HIT_TAKEN_CONDITION: &str = "OnHitTaken";
/// Milliseconds per second.
const MS_PER_SECOND: f64 = 1_000.0;
/// Separates the limits of a `ValueLimits` cell, and each value's column from its limit
/// (`PhysicalArmor:-0.7,ElementalArmor:-0.7`).
const LIMIT_SEPARATOR: char = ',';
const LIMIT_VALUE_SEPARATOR: char = ':';
/// The start of the column of a damage type's `Dmg*` and `Abs*` value in a `ValueLimits` cell.
const DAMAGE_LIMIT_PREFIX: &str = "DMG";
const ABSORPTION_LIMIT_PREFIX: &str = "ABS";
/// A `DMG*` limit is a multiple of the hit (`Weaken` 0.5), its column the share added to 1.
const PLAIN_DAMAGE: f64 = 1.0;
/// The stack limit of an effect whose `StackMax` is empty (567 rows): one stack.
const DEFAULT_STACK_MAX: u8 = 1;

/// The damage types that have an `Abs*` and a `Dmg*` column.
const DAMAGE_TYPE_COUNT: usize = 12;
/// The `TypeID` of the damage type of each `Abs*` and `Dmg*` column, in column order (the
/// `ABS*` and `WKN*` columns of a vitals row too).
pub(crate) const DAMAGE_TYPE_COLUMNS: [&str; DAMAGE_TYPE_COUNT] = [
    "Acid",
    "Arcane",
    "Corruption",
    "Fire",
    "Ice",
    "Lightning",
    "Nature",
    "Siege",
    "Slash",
    "Standard",
    "Strike",
    "Thrust",
];

/// The gathering tradeskill of each `EFF_*` column, in column order.
const GATHER_EFFICIENCY_COLUMNS: [&str; 4] = ["Harvesting", "Logging", "Mining", "Skinning"];
/// The crafting tradeskill of each `MGS_*` and `MaxGS_*` column pair, in column order.
const CRAFT_GEAR_SCORE_COLUMNS: [&str; 5] = [
    "Arcana",
    "Armoring",
    "Engineering",
    "Jewelcrafting",
    "Weaponsmithing",
];

/// The tradeskill of each `EXP_*` column, in column order (`EXP_Woodworking` is a text column).
const EXPERIENCE_COLUMNS: [&str; 10] = [
    "Fishing",
    "Harvesting",
    "Leatherworking",
    "Logging",
    "Mining",
    "Skinning",
    "Smelting",
    "Stonecutting",
    "Weaving",
    "Woodworking",
];
/// The gathering tradeskill of each `MULT_*` column, in column order.
const GATHER_YIELD_COLUMNS: [&str; 5] = ["Fishing", "Harvesting", "Logging", "Mining", "Skinning"];
/// The tradeskill of each `ROL_*` column, in column order.
const LUCK_COLUMNS: [&str; 12] = [
    "Cooking",
    "Fishing",
    "Harvesting",
    "Jewelcrafting",
    "Leatherworking",
    "Logging",
    "Mining",
    "Skinning",
    "Smelting",
    "Stonecutting",
    "Weaving",
    "Woodworking",
];
/// The gathering tradeskill of each `INS*` column, in column order.
const INSTANT_GATHER_COLUMNS: [&str; 4] = ["Harvesting", "Logging", "Mining", "Skinning"];
/// Separates the entries of an `EXPCategoricalProgression` cell (`2:1,4:1`).
const PROGRESSION_SEPARATOR: char = ',';
/// Separates a progression from its share in an `EXPCategoricalProgression` entry.
const PROGRESSION_SHARE_SEPARATOR: char = ':';
/// Separates the tags of a `LootTags` cell (Inferred: as the loot tables' `Conditions`; every
/// cell of build 25810808 holds one tag).
const LOOT_TAG_SEPARATOR: char = ',';
/// The category of the effects that change the holder's next jump (lowercase). Observed: the
/// client's jump conditions `FUN_1423f79d0` and `FUN_1423faab0` ask whether the player holds an
/// effect of the category whose CRC-32 is `0x3d56ef73`, the CRC-32 of `jumppads`; every row with
/// a `JumpModType` (`GM_JumpPad_*`, `CTF_JumpPad_*`, `CTF_Carrier_JumpPad_*`) holds
/// `EffectCategories` `JumpPads`.
pub const JUMP_PADS_CATEGORY: &str = "jumppads";

/// The reward and tradeskill bonus columns of a status effect (status effect bonuses study
/// 2026-11-11). Each value is a share added to 1 of the reward it names, or a bonus added to a
/// loot roll; every held effect adds its value times its potency.
///
/// Observed (`Playthrough_Part_02`, five token uses at 1792686628775 to 1792686639126, the
/// tokens held all through the ledger): `Token_Gather_1` (`EXP_*` 1.0) made a level-modified
/// `Gather_SkinningT1` (32 x 2.2030358, 70 rounded down) give Skinning 280 = 70 x 2 (remote
/// multiplier) x (1 + 1) at 3492.2 s; `Token_Weapon_1` (`EXPCategoricalProgression` 1.0 for every
/// weapon mastery) made a kill of raw 16 give the held sword 64 = 16 x 2 x 2 and the other
/// weapon 12 = ceil(16 x 0.15) x 2 x 2 at 1505.5 s; `Token_Territory_1` (1.0 for every territory
/// standing) made the kill's standing 5 give 30 = 5 x 3 x 2 and a chart's 50 give 300 at
/// 1626.6 s. The other columns keep this form (Inferred: no capture holds a reward with them).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RewardMods {
    /// The `EXP_*` and `EXPCategoricalProgression` columns: (lowercase
    /// `CategoricalProgressionId`, share added to its gains).
    pub progression: Vec<(String, f64)>,
    /// The `MULT_*` columns: (lowercase gathering tradeskill, share added to its yield).
    pub gather_yield: Vec<(String, f64)>,
    /// The `ROL_*` columns: (lowercase tradeskill, bonus added to its loot rolls).
    pub tradeskill_luck: Vec<(String, f64)>,
    /// `GlobalRollMod`: the bonus added to the other loot rolls.
    pub global_luck: f64,
    /// The `INS*` columns: (lowercase gathering tradeskill, chance that a gather of it is done
    /// in a single swing). Observed (texts of build 25810808): `ATB_Str_Bonus_300_2_Effect`
    /// `INSMining` 0.25 is the Strength 300 bonus "25% chance to mine an ore with a single swing"
    /// (`Str_Bonus_300_active`), `ATB_Con_Bonus_300_2_Effect` `INSLogging` 0.25 the Constitution
    /// 300 bonus "25% chance to chop down a tree in a single swing" (`Con_Bonus_300_active`).
    pub instant_gather: Vec<(String, f64)>,
    /// `TerritoryStandingMod`: the share added to territory standing gains.
    pub territory_standing: f64,
    /// `FactionReputationMod`: the share added to faction reputation gains.
    pub faction_reputation: f64,
    /// `FactionTokensMod`: the share added to faction token gains.
    pub faction_tokens: f64,
    /// `AzothMod`: the share added to azoth gains.
    pub azoth: f64,
    /// `LootTags`: the tags its holder's loot rolls hold (`ToolMoteFire`, `EtherealMining`).
    pub loot_tags: Vec<String>,
}

impl RewardMods {
    /// The bonus columns of datasheet row `row`.
    fn of(row: &StatusEffectData) -> Self {
        let by_skill = |skills: &[&str], values: &[Option<f64>]| -> Vec<(String, f64)> {
            skills
                .iter()
                .zip(values)
                .filter_map(|(skill, value)| {
                    value
                        .filter(|value| *value != 0.0)
                        .map(|value| (skill.to_lowercase(), value))
                })
                .collect()
        };
        // Luck bonuses of a few thousand.
        let luck = |value: Option<i64>| value.map(|value| value as f64);
        // `EXP_Woodworking`, `INSHarvesting` and `INSSkinning` are text columns: a number in
        // them counts, another text does not.
        let number = |cell: Option<&str>| cell.and_then(|cell| cell.trim().parse().ok());
        let woodworking = number(row.exp_woodworking.as_deref());
        let mut progression = by_skill(
            &EXPERIENCE_COLUMNS,
            &[
                row.exp_fishing,
                row.exp_harvesting,
                row.exp_leatherworking,
                row.exp_logging,
                row.exp_mining,
                row.exp_skinning,
                row.exp_smelting,
                row.exp_stonecutting,
                row.exp_weaving,
                woodworking,
            ],
        );
        progression.extend(progression_shares(
            row.exp_categorical_progression.as_deref(),
        ));
        Self {
            progression,
            gather_yield: by_skill(
                &GATHER_YIELD_COLUMNS,
                &[
                    row.mult_fishing,
                    row.mult_harvesting,
                    row.mult_logging,
                    row.mult_mining,
                    row.mult_skinning,
                ],
            ),
            tradeskill_luck: by_skill(
                &LUCK_COLUMNS,
                &[
                    luck(row.rol_cooking),
                    luck(row.rol_fishing),
                    luck(row.rol_harvesting),
                    luck(row.rol_jewelcrafting),
                    luck(row.rol_leatherworking),
                    luck(row.rol_logging),
                    luck(row.rol_mining),
                    luck(row.rol_skinning),
                    luck(row.rol_smelting),
                    luck(row.rol_stonecutting),
                    luck(row.rol_weaving),
                    luck(row.rol_woodworking),
                ],
            ),
            global_luck: row.global_roll_mod.unwrap_or(0.0),
            instant_gather: by_skill(
                &INSTANT_GATHER_COLUMNS,
                &[
                    number(row.ins_harvesting.as_deref()),
                    row.ins_logging,
                    row.ins_mining,
                    number(row.ins_skinning.as_deref()),
                ],
            ),
            territory_standing: row.territory_standing_mod.unwrap_or(0.0),
            faction_reputation: row.faction_reputation_mod.unwrap_or(0.0),
            faction_tokens: row.faction_tokens_mod.unwrap_or(0.0),
            azoth: row.azoth_mod.unwrap_or(0.0),
            loot_tags: row
                .loot_tags
                .as_deref()
                .unwrap_or_default()
                .split(LOOT_TAG_SEPARATOR)
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }

    /// The share it adds to the gains of progression `id` (any case).
    pub fn progression_share(&self, id: &str) -> f64 {
        share_of(&self.progression, id)
    }

    /// The share it adds to the yield of gathering tradeskill `tradeskill` (any case).
    pub fn yield_share(&self, tradeskill: &str) -> f64 {
        share_of(&self.gather_yield, tradeskill)
    }

    /// The bonus it adds to the loot rolls of tradeskill `tradeskill` (any case).
    pub fn luck_of(&self, tradeskill: &str) -> f64 {
        share_of(&self.tradeskill_luck, tradeskill)
    }

    /// The chance it gives a gather of gathering tradeskill `tradeskill` (any case) to be done
    /// in a single swing.
    pub fn instant_gather_chance(&self, tradeskill: &str) -> f64 {
        share_of(&self.instant_gather, tradeskill)
    }
}

/// The sum of the values of `values` (lowercase keys) for `key` (any case).
fn share_of(values: &[(String, f64)], key: &str) -> f64 {
    values
        .iter()
        .filter(|(own, _)| own.eq_ignore_ascii_case(key))
        .map(|(_, value)| value)
        .sum()
}

/// The (lowercase progression id, share) entries of an `EXPCategoricalProgression` cell
/// (`HatchetAbilityTable:1,SwordAbilityTable:1`, `2:0.15`); an entry without a number is left
/// out.
fn progression_shares(cell: Option<&str>) -> Vec<(String, f64)> {
    cell.unwrap_or_default()
        .split(PROGRESSION_SEPARATOR)
        .filter_map(|entry| {
            let (id, share) = entry.split_once(PROGRESSION_SHARE_SEPARATOR)?;
            let id = id.trim();
            let share: f64 = share.trim().parse().ok()?;
            (!id.is_empty() && share != 0.0).then(|| (id.to_lowercase(), share))
        })
        .collect()
}

/// a value of the held effects whose sum a category can limit (`ValueLimits` of
/// `StatusEffectCategoryData`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitedValue {
    /// `Dmg*` of a damage type (`IntID`)
    Damage(u8),
    /// `Abs*` of a damage type (`IntID`)
    Absorption(u8),
    /// `PhysicalArmor`
    PhysicalArmor,
    /// `ElementalArmor`
    ElementalArmor,
    /// `MoveSpeedMod`
    MoveSpeed,
    /// `SprintSpeedMod`
    SprintSpeed,
    /// `StaminaRate`
    StaminaRate,
    /// `MaxHealth`
    MaxHealth,
    /// `HealMod`
    Heal,
    /// `ConsumableHealMod`
    ConsumableHeal,
    /// `NonConsumableHealMod`
    NonConsumableHeal,
    /// `HealScalingValueMultiplier`
    OutgoingHeal,
    /// `FactionReputationMod`
    FactionReputation,
    /// `FactionTokensMod`
    FactionTokens,
    /// `AzothMod`
    Azoth,
}

impl LimitedValue {
    /// the value of `column`; `None` for a column no rule reads (the fishing rolls,
    /// `EffectDurationMods`: -0.9, no load goes past -0.2)
    fn of(column: &str, damage_type: impl Fn(&str) -> Option<u8>) -> Option<Self> {
        if let Some(name) = column.strip_prefix(DAMAGE_LIMIT_PREFIX) {
            return damage_type(name).map(Self::Damage);
        }
        if let Some(name) = column.strip_prefix(ABSORPTION_LIMIT_PREFIX) {
            return damage_type(name).map(Self::Absorption);
        }
        Some(match column {
            "PhysicalArmor" => Self::PhysicalArmor,
            "ElementalArmor" => Self::ElementalArmor,
            "MoveSpeedMod" => Self::MoveSpeed,
            "SprintSpeedMod" => Self::SprintSpeed,
            "StaminaRate" => Self::StaminaRate,
            "MaxHealth" => Self::MaxHealth,
            "HealMod" => Self::Heal,
            "ConsumableHealMod" => Self::ConsumableHeal,
            "NonConsumableHealMod" => Self::NonConsumableHeal,
            "HealScalingValueMultiplier" => Self::OutgoingHeal,
            "FactionReputationMod" => Self::FactionReputation,
            "FactionTokensMod" => Self::FactionTokens,
            "AzothMod" => Self::Azoth,
            _ => return None,
        })
    }
}

/// The rules of one status effect.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusEffectRule {
    /// `StatusID`.
    pub id: String,
    /// The CRC-32 of the lowercase id.
    pub crc: u32,
    /// The wire key ([`StatusEffectRules::key`]).
    pub key: u16,
    /// How long it lasts; `None`: until something removes it.
    pub duration_ms: Option<u64>,
    /// `BaseDuration` is 0 or not set: an instant effect, whose application plays its visual
    /// script (608) for its holder and the players that see it. Observed (1,267 retail ledgers,
    /// 68 scripts in 608s): 55 effects of `BaseDuration` 0 (`Rapier_BonusStamOnHit`, 16,180 on
    /// other players) and 3 without one; the other 10 are the potions (-1, a consumable's own
    /// script); none of the 2,671 timed effects.
    pub instant: bool,
    /// it ends by its one payment ([`one_payment_s`]), so no share of its time ends it sooner
    pub pays_once: bool,
    /// `DurationMax`: the longest it may last after the mods.
    pub duration_max_ms: Option<u64>,
    /// `TickRate`: the time between two of its vitals changes; `None`: it does not tick.
    pub tick_ms: Option<u64>,
    /// How long after the application the first change comes ([`first_tick_s`]).
    pub first_tick_ms: u64,
    /// `StackMax`, at least 1.
    pub stack_max: u8,
    /// A new application moves its end (`RefreshDuration` not false).
    pub refresh_duration: bool,
    /// `PotencyMax`: the most its stacks give.
    pub potency_max: Option<f64>,
    /// `PotencyPerLevel`: the potency a consumable's application of it gains per level
    /// (zero-based) of its user. Observed (retail held effects, 18 ledgers, users at the top
    /// level, 69): `SpringtideBloom_SpringtideCrumble` (0.7385) held 51.96875,
    /// `SummerMedley_GrilledFishPlate` and `WCConsumable_ConvergenceCake` (0.55) 38.9375: the
    /// half floats of 1 (the food's potency) + 69 x it; the `FoodRecoveryT3` of the same food
    /// (none) held 1. The client's item tooltip adds level x it to the potency the same way
    /// (`FUN_145c42bb0`).
    pub potency_per_level: Option<f64>,
    /// `EffectCategories`, lowercase.
    pub categories: Vec<String>,
    /// the `ValueLimits` of its categories, as sums: `Weaken` holds a `Dmg*` sum at -0.5
    pub value_limits: Vec<(LimitedValue, f64)>,
    /// `RemoveStatusEffectCategories`: its application ends the effects of these categories.
    pub remove_categories: Vec<String>,
    /// `RemoveStatusEffects`: its application ends these effects (CRC-32 of the lowercase ids).
    pub remove_effects: Vec<u32>,
    /// `AntirequisiteEffectCategories`: it does not apply while the holder has an effect of one
    /// of these categories.
    pub blocked_by: Vec<String>,
    /// `Health`: health per change.
    pub health: f64,
    /// `HealthModifierPercent`: the share of the max health per change.
    pub health_share: f64,
    /// `HealthMinPercent`: the share of its max health the holder's health does not go below
    /// while it holds the effect (`AI_Isabella_MinHealth_80` 0.8: "Sets Isabella's minimum
    /// health to 80%"); `None` for an effect without a floor.
    pub health_min_share: Option<f64>,
    /// `HealthMin`: the least health damage leaves its holder; 0 for an effect without one.
    pub health_min: u32,
    /// `HealthModifierDamageBased`: the share of the applying hit per change.
    pub hit_share: f64,
    /// `Stamina`: stamina per change.
    pub stamina: f64,
    /// The `DamageTypeData` `IntID` of its `DamageType`.
    pub damage_type: Option<u8>,
    /// which armor takes its damage off: the `Category` of its `DamageType`
    pub damage_category: DamageCategory,
    /// `RemoveOnDeath`.
    pub remove_on_death: bool,
    /// `RemoveOnRespawn`.
    pub remove_on_respawn: bool,
    /// `DisablePauseOnPersist`: its time runs on while its holder is away; without it the time
    /// pauses.
    pub runs_offline: bool,
    /// `AllowAddIfDead`.
    pub allow_add_if_dead: bool,
    /// `UseLightweightReplication`: it goes in the lightweight map of the 4236 state.
    pub lightweight: bool,
    /// Its row has something for other players: a nameplate text (`ShowTextInNameplates`), a
    /// nameplate icon (`ShowInNameplates`) or a look (`FxScriptOn`). Observed (retail captures,
    /// build 25810808): the cards of mobs carry only such effects, 483 of 483 seen; of the 99
    /// that mobs hold by their row or slice, the ones without any of the three never show
    /// (`AI_Elite_Unbreakable_Grit_Buff`: 0 of 7,370 mobs).
    pub shown_to_others: bool,
    /// `IsClientPredicted`: its lightweight value is a 30 Hz tick, not a time.
    pub client_predicted: bool,
    /// `StopOnHitCount` with the `OnHitTaken` condition: it ends after this many hits taken.
    pub stop_on_hits_taken: Option<u32>,
    /// `OnEndStatusEffect`: added when it ends (CRC-32 of the lowercase ids).
    pub on_end: Vec<u32>,
    /// `OnTickStatusEffect`: added at each change (CRC-32 of the lowercase ids).
    pub on_tick: Vec<u32>,
    /// `EffectPotencyMods`: (lowercase category, mod) for the holder's other effects.
    pub potency_mods: Vec<(String, f64)>,
    /// `EffectDurationMods`: (lowercase category, mod) for the effects the holder gets.
    pub duration_mods: Vec<(String, f64)>,
    /// The `Abs*` columns: (damage type `IntID`, share of the hit taken off).
    pub absorption: Vec<(u8, f64)>,
    /// The `Dmg*` columns: (damage type `IntID`, share added to the holder's hits).
    pub damage_mods: Vec<(u8, f64)>,
    /// The `EFF_*` columns: (gathering tradeskill, gathering efficiency added).
    pub gather_efficiency: Vec<(String, f64)>,
    /// `ItemClassWeightMods`: (lowercase item class, share added to the weight its items have
    /// in the holder's bag; `ATB_Str_Bonus_150_2_Effect` `Ore=-0.1+Stone=-0.1+Gem=-0.1`, the
    /// Strength 150 bonus "-10% weight of mined items").
    pub item_weight_mods: Vec<(String, f64)>,
    /// `Encumbrance`: what it adds to the holder's encumbrance limit (`ATB_Str_Bonus_50_2_Effect`
    /// 250, the Strength 50 bonus "+25 encumbrance": the limit's units are a tenth of the shown
    /// weight, as `EncumbranceBaseMax` 2000 of the player).
    pub encumbrance: f64,
    /// The `MGS_*` and `MaxGS_*` columns: (crafting tradeskill, gear score added to the least
    /// and to the most gear score of its crafts).
    pub craft_gear_score: Vec<(String, i64, i64)>,
    /// The `WKN*` columns: (damage type `IntID`, share added to the hits the holder takes;
    /// `Greatsword_Stance_Offense` 0.15, `Greatsword_Stance_Defense` -0.15).
    pub weakness: Vec<(u8, f64)>,
    /// `StaminaRate`: the share added to the holder's stamina regen (the `*_Exhaust` effects
    /// -0.1 to -0.2).
    pub stamina_rate: f64,
    /// `StaminaDamageModifier`: the share added to the stamina the holder's hits take from a
    /// blocker (the `AI_*_Empower` mob buffs 0.15 to 0.3).
    pub block_stamina_mod: f64,
    /// `StaggerDamageReduction` of its `EquipAbility` row: the share the holder's grit takes
    /// less of a hit's stagger (`AI_Staggered_StaggerDamageResist`, the effect after a mob's
    /// stagger, "Reduce stagger damage taken for a period after being staggered": 0.5).
    pub stagger_reduction: f64,
    /// `BaseDamage` of the ability it equips, when that ability asks for no event and no number
    /// of foes: the share its holder's hits gain (`AI_Damage_Buff`, `AI_Brutal`: 0.25). a mob's
    /// only: a player's equipped abilities run as passives
    pub equipped_damage: f64,
    /// the share its `EquipAbility` adds to what a block of the holder's hit costs
    /// (`AbilityData.BlockDamage` of an ability that asks for no event: `AI_Shattering` 0.5).
    /// for a mob: a player's block price reads its passives instead
    pub equipped_block_stamina: f64,
    /// `EquipAbility`: the ability its holder holds while it holds the effect
    /// (`VoidGauntlet_EssenceRupture` equips `VoidGauntlet_EssenceRupture_HealAttacker`).
    pub equip_ability: Option<String>,
    /// `OnEquipStatusEffect` of that ability: the effects a mob holds with it.
    /// a player's come with its own abilities
    pub on_equip: Vec<u32>,
    /// `CastSpell`: the spell its holder casts as it gets the effect
    /// (`AI_GraveDigger_SiphonSpell` casts `AI_GraveDigger_Siphon`).
    pub cast_spell: Option<String>,
    /// `TargetOwnsSpell`: that spell is the holder's, else that of who gave the effect
    pub target_owns_spell: bool,
    /// The `MOD*` columns: the points added to each attribute, in
    /// [`crate::character_points::ATTRIBUTE_NAMES`] order (the `Food*` meals 10 to 24).
    pub attribute_mods: [i64; ATTRIBUTE_COUNT],
    /// `CritChanceModifier`: the chance added to the holder's crits.
    pub crit_chance: f64,
    /// `CritDamageModifier`: the share added to the holder's crit damage.
    pub crit_damage: f64,
    /// `HealMod`: the share added to the heals the holder gets (the disease effects -0.01 to
    /// -0.3).
    pub heal_mod: f64,
    /// `ConsumableHealMod`: the share added to the heals of the holder's consumables.
    pub consumable_heal_mod: f64,
    /// `NonConsumableHealMod`: the share added to the other heals the holder gets (Sacred
    /// Ground's `Status_Ability_Lifestaff_SacredGround_Upgrade2` 0.5,
    /// `LifeStaff_IncreasedHealing_Passive` 0.1).
    pub non_consumable_heal_mod: f64,
    /// `HealScalingValueMultiplier`: the share the holder adds to the heals it gives whose
    /// effect scales with the healer ([`Self::scales_with_healer`]): the attribute threshold
    /// effect `ATB_Foc_Bonus_250_1_Effect` 0.01 a stack, the weapon perk
    /// `Status_StatSwap_OutgoingHealing` 0.01, a disease below 0.
    pub outgoing_heal_mod: f64,
    /// `UseHealScalingValue`: its `HealthModifierDamageBased` heal grows with the healer's level,
    /// Focus and outgoing heal mods (37 effects of build 25810808, the life staff's among them).
    pub scales_with_healer: bool,
    /// `PhysicalArmor`: the share added to the holder's physical armor (the rend effects -0.02
    /// to -0.1).
    pub physical_armor: f64,
    /// `ElementalArmor`: the share added to the holder's elemental armor.
    pub elemental_armor: f64,
    /// `HealthRate`: the share added to the holder's health regen (`Erosion_lv1` -0.5).
    pub health_rate: f64,
    /// `MaxHealthMod`: the share added to the holder's max health (`AI_Swamp_Dryad_Death_Buff`,
    /// the eaten bag's, 0.25).
    pub max_health_mod: f64,
    /// What it keeps its holder from doing.
    pub control: Control,
    /// `RemoveOnDeathsDoor`: it ends when its holder goes to death's door.
    pub remove_on_deaths_door: bool,
    /// `DamageSkipsDeathsDoor`: its damage kills a player at once, not to death's door first (the
    /// kill pits' `Dungeon_FallToDeath`).
    pub skips_deaths_door: bool,
    /// `IgnoreInvulnerable`: its damage reaches a holder that takes no damage else (a player in a
    /// cutscene)
    pub ignores_shields: bool,
    /// `RemoveOnDeathsDoorRevive`: it ends when its holder gets up from death's door.
    pub remove_on_deaths_door_revive: bool,
    /// `OnDeathStatusEffect`: added when its holder dies (CRC-32 of the lowercase ids).
    pub on_death: Vec<u32>,
    /// `InitialStackSize`: the stacks of its first application, when more than one.
    pub initial_stacks: Option<u8>,
    /// `GameEventID`: the game event its application fires (the mount foods'
    /// `Mount_GrantRidingXP_*`: riding experience, and the quest step `9401_TutorialFood`).
    pub game_event: Option<String>,
    /// `StackDuration` is set: a new application adds its duration to the time left
    /// (the `Token_*` boosts; Observed, `Playthrough_Part_02`: a `Token_Proficiency_1` use at
    /// 1792686639126 ended at 1792695508531, its 5,400 s after the 3,469 s the token held from an
    /// earlier session; the other four tokens, not held before, ended 7,200 s after their use).
    pub stack_duration: bool,
    /// `JumpModType` and `JumpModScalar`: how it changes the holder's next jump.
    pub jump: Option<JumpModifier>,
    /// Its reward and tradeskill bonuses.
    pub rewards: RewardMods,
    /// `MoveSpeedMod`: the share added to its holder's move speed (`Musket_Sticky_Slow` -0.15,
    /// `Musket_Pass_HasteOnDodge` 0.07).
    pub move_speed_mod: f64,
    /// `SprintSpeedMod`: the share added to its holder's sprint speed
    /// (`Traversal_RoadSprintBoost_Haste` 0.15, `ExhaustedState` -0.15).
    pub sprint_speed_mod: f64,
    /// `AddOnStackSize`, `AddOnStackSizeComparison` and `OnStackStatusEffect`: the effects an
    /// application adds when its stacks reach a count.
    pub on_stack: Option<OnStack>,
}

/// The effects an effect adds when its stacks reach a count (`OnStackStatusEffect`).
///
/// Observed (retail `20260927-223955-324` own state version 4864, 224.541 s): Quick Load's
/// `Musket_Pass_TwoHitStack_Trigger` (`AddOnStackSize` 2, `GreaterThanOrEqual`) changed in the
/// same state as `Musket_ReloadStartComplete`, its `OnStackStatusEffect`, came on, after a shot
/// that hit two targets.
#[derive(Debug, Clone, PartialEq)]
pub struct OnStack {
    /// How the stacks compare to [`Self::stacks`].
    pub compare: Compare,
    /// `AddOnStackSize`.
    pub stacks: u32,
    /// `OnStackStatusEffect`, by CRC-32 of the lowercase ids.
    pub effects: Vec<u32>,
}

impl OnStack {
    /// Whether an application that took the stacks from `before` to `after` adds the effects:
    /// the stacks meet the count now and did not before.
    pub fn reached(&self, before: u32, after: u32) -> bool {
        let meets = |stacks: u32| {
            self.compare
                .holds(f64::from(stacks), f64::from(self.stacks))
        };
        meets(after) && !meets(before)
    }
}

/// The jump kind of a `JumpModType` cell. Observed: the client keys its jump table by the CRC-32
/// of the lowercase type name and holds `High`, `Long` and `Super` (`FUN_1418cb800`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JumpKind {
    /// `Long`: far and low.
    Long,
    /// `High`: up.
    High,
    /// `Super`: far and high.
    Super,
}

impl JumpKind {
    /// The kind of the cell `name` (any case), if it names one.
    pub fn of(name: &str) -> Option<Self> {
        [Self::Long, Self::High, Self::Super]
            .into_iter()
            .find(|kind| kind.name().eq_ignore_ascii_case(name.trim()))
    }

    /// The kind's name, lowercase.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Long => "long",
            Self::High => "high",
            Self::Super => "super",
        }
    }
}

/// What an effect does to its holder's next jump: the kind of jump and its scalar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JumpModifier {
    /// `JumpModType`.
    pub kind: JumpKind,
    /// `JumpModScalar`: the share of the kind's motion the jump takes (`GM_JumpPad_Long` 0.85,
    /// `GM_JumpPad_Super` 0.7).
    pub scalar: f64,
}

/// What a status effect keeps its holder from doing (the flag columns of `StatusEffectData`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Control {
    /// `NoDodge`: no dodge (79 effects, the roots and tethers).
    pub no_dodge: bool,
    /// `Stunned`: no attack, dodge, block or ability (48 effects, `AI_Stun_2sec`).
    pub stunned: bool,
    /// `Silenced`: no ability (40 effects, `AI_Silence_6sec`).
    pub silenced: bool,
    /// `NoSprint`: no sprint (130 effects).
    pub no_sprint: bool,
    /// `NoHealthRegen`: no health regen (`IceMagic_Entombed`).
    pub no_health_regen: bool,
    /// `NoNav`: no walk.
    pub no_nav: bool,
    /// `NoRun`: no run.
    pub no_run: bool,
}

impl Control {
    /// Whether it keeps its holder from anything.
    pub const fn any(self) -> bool {
        self.no_dodge
            || self.stunned
            || self.silenced
            || self.no_sprint
            || self.no_health_regen
            || self.no_nav
            || self.no_run
    }

    /// What `self` and `other` keep the holder from together.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self {
            no_dodge: self.no_dodge || other.no_dodge,
            stunned: self.stunned || other.stunned,
            silenced: self.silenced || other.silenced,
            no_sprint: self.no_sprint || other.no_sprint,
            no_health_regen: self.no_health_regen || other.no_health_regen,
            no_nav: self.no_nav || other.no_nav,
            no_run: self.no_run || other.no_run,
        }
    }

    /// Whether the holder may dodge.
    pub const fn may_dodge(self) -> bool {
        !self.no_dodge && !self.stunned
    }

    /// Whether the holder may walk.
    pub const fn may_walk(self) -> bool {
        !self.no_nav && !self.stunned
    }

    /// Whether the holder may use an ability.
    pub const fn may_cast(self) -> bool {
        !self.silenced && !self.stunned
    }

    /// Whether the holder may attack or block.
    pub const fn may_fight(self) -> bool {
        !self.stunned
    }
}

impl StatusEffectRule {
    /// Whether one of its categories is `category` (lowercase).
    pub fn has_category(&self, category: &str) -> bool {
        self.categories.iter().any(|own| own == category)
    }

    /// what one stack adds to the sum of `value`
    pub fn limited(&self, value: LimitedValue) -> f64 {
        let of_type = |values: &[(u8, f64)], tag| {
            let own = values.iter().filter(|(own, _)| *own == tag);
            own.map(|(_, value)| value).sum::<f64>()
        };
        match value {
            LimitedValue::Damage(tag) => of_type(&self.damage_mods, tag),
            LimitedValue::Absorption(tag) => of_type(&self.absorption, tag),
            LimitedValue::PhysicalArmor => self.physical_armor,
            LimitedValue::ElementalArmor => self.elemental_armor,
            LimitedValue::MoveSpeed => self.move_speed_mod,
            LimitedValue::SprintSpeed => self.sprint_speed_mod,
            LimitedValue::StaminaRate => self.stamina_rate,
            LimitedValue::MaxHealth => self.max_health_mod,
            LimitedValue::Heal => self.heal_mod,
            LimitedValue::ConsumableHeal => self.consumable_heal_mod,
            LimitedValue::NonConsumableHeal => self.non_consumable_heal_mod,
            LimitedValue::OutgoingHeal => self.outgoing_heal_mod,
            LimitedValue::FactionReputation => self.rewards.faction_reputation,
            LimitedValue::FactionTokens => self.rewards.faction_tokens,
            LimitedValue::Azoth => self.rewards.azoth,
        }
    }

    /// the limits its categories give `value`, below 0 a lower one, above 0 an upper one
    pub fn limits_of(&self, value: LimitedValue) -> impl Iterator<Item = f64> + '_ {
        self.value_limits
            .iter()
            .filter(move |(own, _)| *own == value)
            .map(|(_, limit)| *limit)
    }

    /// Whether it changes the vitals at its changes.
    pub fn changes_vitals(&self) -> bool {
        self.health != 0.0
            || self.health_share != 0.0
            || self.hit_share != 0.0
            || self.stamina != 0.0
    }

    /// the health that one change gives a holder of `max_health`, below 0 a loss, before
    /// potency and heal mods; `hit_amount` is the hit that applied it
    pub fn health_per_change(&self, max_health: f64, hit_amount: f64) -> f64 {
        self.health + self.health_share * max_health + self.hit_share * hit_amount
    }

    /// whether it changes health as it comes: it has no time and no tick
    pub fn pays_at_once(&self) -> bool {
        self.instant
            && self.tick_ms.is_none()
            && (self.health != 0.0 || self.health_share != 0.0 || self.hit_share != 0.0)
    }
}

/// One `StatusEffectData` row, as the rules need it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EffectSourceRow {
    /// `StatusID`.
    pub status_id: String,
    /// `BaseDuration`, seconds.
    pub base_duration_s: Option<f64>,
    /// `DurationMax`, seconds.
    pub duration_max_s: Option<f64>,
    /// `TickRate`, seconds.
    pub tick_s: Option<f64>,
    /// `DelayInitialTick` ([`first_tick_s`]).
    pub delay_s: Option<f64>,
    /// `StackMax`.
    pub stack_max: Option<i64>,
    /// `RefreshDuration`.
    pub refresh_duration: Option<bool>,
    /// `PotencyMax`.
    pub potency_max: Option<f64>,
    /// `PotencyPerLevel`.
    pub potency_per_level: Option<f64>,
    /// `EffectCategories`.
    pub categories: Option<String>,
    /// `RemoveStatusEffectCategories`.
    pub remove_categories: Option<String>,
    /// `RemoveStatusEffects`.
    pub remove_effects: Option<String>,
    /// `AntirequisiteEffectCategories`.
    pub antirequisite_categories: Option<String>,
    /// `Health`.
    pub health: Option<f64>,
    /// `HealthModifierPercent`.
    pub health_share: Option<f64>,
    /// `HealthMinPercent`.
    pub health_min_share: Option<f64>,
    /// `HealthMin`.
    pub health_min: Option<i64>,
    /// `HealthModifierDamageBased`.
    pub hit_share: Option<f64>,
    /// `Stamina`.
    pub stamina: Option<f64>,
    /// `DamageType`.
    pub damage_type: Option<String>,
    /// `RemoveOnDeath` is set.
    pub remove_on_death: bool,
    /// `RemoveOnRespawn` is set.
    pub remove_on_respawn: bool,
    /// `DisablePauseOnPersist`.
    pub runs_offline: bool,
    /// `AllowAddIfDead`.
    pub allow_add_if_dead: bool,
    /// `UseLightweightReplication`.
    pub lightweight: bool,
    /// `ShowTextInNameplates` or `ShowInNameplates` is set, or it has an `FxScriptOn`.
    pub shown_to_others: bool,
    /// `IsClientPredicted`.
    pub client_predicted: bool,
    /// `StopOnHitCount`.
    pub stop_on_hit_count: Option<i64>,
    /// `HitCondition`.
    pub hit_condition: Option<String>,
    /// `OnEndStatusEffect`.
    pub on_end: Option<String>,
    /// `OnTickStatusEffect`.
    pub on_tick: Option<String>,
    /// `EffectPotencyMods`.
    pub potency_mods: Option<String>,
    /// `EffectDurationMods`.
    pub duration_mods: Option<String>,
    /// The `Abs*` columns: (damage type `TypeID`, value).
    pub absorption: Vec<(String, f64)>,
    /// The `Dmg*` columns: (damage type `TypeID`, value).
    pub damage_mods: Vec<(String, f64)>,
    /// The `EFF_*` columns: (gathering tradeskill, value).
    pub gather_efficiency: Vec<(String, f64)>,
    /// `ItemClassWeightMods`.
    pub item_weight_mods: Option<String>,
    /// `Encumbrance`.
    pub encumbrance: Option<i64>,
    /// The `MGS_*` and `MaxGS_*` columns: (crafting tradeskill, least, most).
    pub craft_gear_score: Vec<(String, i64, i64)>,
    /// The `WKN*` columns: (damage type `TypeID`, value).
    pub weakness: Vec<(String, f64)>,
    /// `StaminaRate`.
    pub stamina_rate: Option<f64>,
    /// `StaminaDamageModifier`.
    pub block_stamina_mod: Option<f64>,
    /// `StaggerDamageReduction` of the `AbilityData` row its `EquipAbility` names.
    pub stagger_reduction: Option<f64>,
    /// `BaseDamage` of the same row, when it asks for no event and no number of foes.
    pub equipped_damage: Option<f64>,
    /// `BlockDamage` of the same `EquipAbility`
    pub equipped_block_stamina: Option<f64>,
    /// `EquipAbility`.
    pub equip_ability: Option<String>,
    /// `OnEquipStatusEffect` of the `AbilityData` row its `EquipAbility` names.
    pub on_equip: Option<String>,
    /// `CastSpell`.
    pub cast_spell: Option<String>,
    /// `TargetOwnsSpell`.
    pub target_owns_spell: bool,
    /// The `MOD*` columns, in [`crate::character_points::ATTRIBUTE_NAMES`] order.
    pub attribute_mods: [Option<i64>; ATTRIBUTE_COUNT],
    /// `CritChanceModifier`.
    pub crit_chance: Option<f64>,
    /// `CritDamageModifier`.
    pub crit_damage: Option<f64>,
    /// `HealMod`.
    pub heal_mod: Option<f64>,
    /// `ConsumableHealMod`.
    pub consumable_heal_mod: Option<f64>,
    /// `NonConsumableHealMod`.
    pub non_consumable_heal_mod: Option<f64>,
    /// `HealScalingValueMultiplier`.
    pub outgoing_heal_mod: Option<f64>,
    /// `UseHealScalingValue` is set.
    pub scales_with_healer: bool,
    /// `PhysicalArmor`.
    pub physical_armor: Option<f64>,
    /// `ElementalArmor`.
    pub elemental_armor: Option<f64>,
    /// `HealthRate`.
    pub health_rate: Option<f64>,
    /// `MaxHealthMod`.
    pub max_health_mod: Option<f64>,
    /// The control flag columns.
    pub control: Control,
    /// `RemoveOnDeathsDoor` is set.
    pub remove_on_deaths_door: bool,
    /// `DamageSkipsDeathsDoor` is set.
    pub skips_deaths_door: bool,
    /// `IgnoreInvulnerable` is set.
    pub ignores_shields: bool,
    /// `RemoveOnDeathsDoorRevive` is set.
    pub remove_on_deaths_door_revive: bool,
    /// `OnDeathStatusEffect`.
    pub on_death: Option<String>,
    /// `InitialStackSize`.
    pub initial_stacks: Option<i64>,
    /// `GameEventID`.
    pub game_event: Option<String>,
    /// `StackDuration` is above 0.
    pub stack_duration: bool,
    /// `JumpModType`.
    pub jump_mod_type: Option<String>,
    /// `JumpModScalar`.
    pub jump_mod_scalar: Option<f64>,
    /// The reward and tradeskill bonus columns.
    pub rewards: RewardMods,
    /// `MoveSpeedMod`.
    pub move_speed_mod: Option<f64>,
    /// `SprintSpeedMod`.
    pub sprint_speed_mod: Option<f64>,
    /// `AddOnStackSize`.
    pub add_on_stack_size: Option<i64>,
    /// `AddOnStackSizeComparison`.
    pub add_on_stack_comparison: Option<String>,
    /// `OnStackStatusEffect`.
    pub on_stack: Option<String>,
}

impl EffectSourceRow {
    /// The rule content of the datasheet row `row`.
    fn of(row: &StatusEffectData) -> Self {
        let set = |value: Option<i64>| value.is_some_and(|value| value != 0);
        let absorption = [
            row.abs_acid,
            row.abs_arcane,
            row.abs_corruption,
            row.abs_fire,
            row.abs_ice,
            row.abs_lightning,
            row.abs_nature,
            row.abs_siege,
            row.abs_slash,
            row.abs_standard,
            row.abs_strike,
            row.abs_thrust,
        ];
        let damage = [
            row.dmg_acid,
            row.dmg_arcane,
            row.dmg_corruption,
            row.dmg_fire,
            row.dmg_ice,
            row.dmg_lightning,
            row.dmg_nature,
            row.dmg_siege,
            row.dmg_slash,
            row.dmg_standard,
            row.dmg_strike,
            row.dmg_thrust,
        ];
        // The weakness columns: every damage type but acid has one.
        let weakness = [
            None,
            row.wkn_arcane,
            row.wkn_corruption,
            row.wkn_fire,
            row.wkn_ice,
            row.wkn_lightning,
            row.wkn_nature,
            row.wkn_siege,
            row.wkn_slash,
            row.wkn_standard,
            row.wkn_strike,
            row.wkn_thrust,
        ];
        let by_type = |values: [Option<f64>; DAMAGE_TYPE_COUNT]| -> Vec<(String, f64)> {
            DAMAGE_TYPE_COLUMNS
                .iter()
                .zip(values)
                .filter_map(|(name, value)| {
                    value
                        .filter(|value| *value != 0.0)
                        .map(|value| ((*name).to_owned(), value))
                })
                .collect()
        };
        Self {
            status_id: row.status_id.clone(),
            base_duration_s: row.base_duration,
            duration_max_s: row.duration_max,
            tick_s: row.tick_rate,
            delay_s: row.delay_initial_tick,
            stack_max: row.stack_max,
            refresh_duration: row.refresh_duration,
            potency_max: row.potency_max,
            potency_per_level: row.potency_per_level,
            categories: row.effect_categories.clone(),
            remove_categories: row.remove_status_effect_categories.clone(),
            remove_effects: row.remove_status_effects.clone(),
            antirequisite_categories: row.antirequisite_effect_categories.clone(),
            // Health values of a few thousand.
            health: row.health.map(|health| health as f64),
            health_share: row.health_modifier_percent,
            health_min_share: row.health_min_percent,
            health_min: row.health_min,
            hit_share: row.health_modifier_damage_based,
            stamina: row.stamina,
            damage_type: row.damage_type.clone(),
            remove_on_death: set(row.remove_on_death),
            remove_on_respawn: set(row.remove_on_respawn),
            runs_offline: row.disable_pause_on_persist.unwrap_or(false),
            allow_add_if_dead: row.allow_add_if_dead.unwrap_or(false),
            lightweight: row.use_lightweight_replication.unwrap_or(false),
            shown_to_others: row.show_text_in_nameplates.unwrap_or(false)
                || row.show_in_nameplates.unwrap_or(false)
                || row.fx_script_on.as_deref().is_some_and(|fx| !fx.is_empty()),
            client_predicted: row.is_client_predicted.unwrap_or(false),
            stop_on_hit_count: row.stop_on_hit_count,
            hit_condition: row.hit_condition.clone(),
            on_end: row.on_end_status_effect.clone(),
            on_tick: row.on_tick_status_effect.clone(),
            potency_mods: row.effect_potency_mods.clone(),
            duration_mods: row.effect_duration_mods.clone(),
            absorption: by_type(absorption),
            damage_mods: by_type(damage),
            item_weight_mods: row.item_class_weight_mods.clone(),
            encumbrance: row.encumbrance,
            gather_efficiency: GATHER_EFFICIENCY_COLUMNS
                .iter()
                .zip([
                    row.eff_harvesting,
                    row.eff_logging,
                    row.eff_mining,
                    row.eff_skinning,
                ])
                .filter_map(|(skill, value)| {
                    value
                        .filter(|value| *value != 0.0)
                        .map(|value| ((*skill).to_owned(), value))
                })
                .collect(),
            craft_gear_score: CRAFT_GEAR_SCORE_COLUMNS
                .iter()
                .zip([
                    (row.mgs_arcana, row.max_gs_arcana),
                    (row.mgs_armoring, row.max_gs_armoring),
                    (row.mgs_engineering, row.max_gs_engineering),
                    (row.mgs_jewelcrafting, row.max_gs_jewelcrafting),
                    (row.mgs_weaponsmithing, row.max_gs_weaponsmithing),
                ])
                .filter(|(_, (least, most))| least.is_some() || most.is_some())
                .map(|(skill, (least, most))| {
                    (
                        (*skill).to_owned(),
                        least.unwrap_or_default(),
                        most.unwrap_or_default(),
                    )
                })
                .collect(),
            weakness: by_type(weakness),
            stamina_rate: row.stamina_rate,
            block_stamina_mod: row.stamina_damage_modifier,
            // Its equip ability's: the row alone does not have it ([`StatusEffectSource`]).
            stagger_reduction: None,
            equipped_damage: None,
            equipped_block_stamina: None,
            equip_ability: row.equip_ability.as_deref().and_then(non_empty),
            on_equip: None,
            target_owns_spell: row.target_owns_spell == Some(true),
            cast_spell: row.cast_spell.as_deref().and_then(non_empty),
            target_owns_spell: row.target_owns_spell == Some(true),
            attribute_mods: [
                row.mod_constitution,
                row.mod_focus,
                row.mod_strength,
                row.mod_dexterity,
                row.mod_intelligence,
            ],
            crit_chance: row.crit_chance_modifier,
            crit_damage: row.crit_damage_modifier,
            heal_mod: row.heal_mod,
            consumable_heal_mod: row.consumable_heal_mod,
            non_consumable_heal_mod: row.non_consumable_heal_mod,
            outgoing_heal_mod: row.heal_scaling_value_multiplier,
            scales_with_healer: row.use_heal_scaling_value.unwrap_or(false),
            physical_armor: row.physical_armor,
            elemental_armor: row.elemental_armor,
            health_rate: row.health_rate,
            max_health_mod: row.max_health_mod,
            control: Control {
                no_dodge: set(row.no_dodge),
                stunned: set(row.stunned),
                silenced: set(row.silenced),
                no_sprint: set(row.no_sprint),
                no_health_regen: set(row.no_health_regen),
                no_nav: set(row.no_nav),
                no_run: set(row.no_run),
            },
            remove_on_deaths_door: set(row.remove_on_deaths_door),
            skips_deaths_door: row.damage_skips_deaths_door == Some(true),
            ignores_shields: row.ignore_invulnerable == Some(true),
            remove_on_deaths_door_revive: set(row.remove_on_deaths_door_revive),
            on_death: row.on_death_status_effect.clone(),
            initial_stacks: row.initial_stack_size,
            game_event: row.game_event_id.clone().filter(|event| !event.is_empty()),
            stack_duration: row.stack_duration.is_some_and(|stack| stack > 0.0),
            jump_mod_type: row.jump_mod_type.clone(),
            jump_mod_scalar: row.jump_mod_scalar,
            rewards: RewardMods::of(row),
            move_speed_mod: row.move_speed_mod,
            sprint_speed_mod: row.sprint_speed_mod,
            add_on_stack_size: row.add_on_stack_size,
            add_on_stack_comparison: row.add_on_stack_size_comparison.clone(),
            on_stack: row.on_stack_status_effect.clone(),
        }
    }
}

/// One attack row that puts status effects on its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitEffectRow {
    /// The unique id of its damage table.
    pub table: String,
    /// `DamageID`.
    pub damage_id: String,
    /// `StatusEffect`: the effect ids, `,`-separated; a repeated id adds a stack.
    pub status_effects: String,
}

/// The plain content of the status effect sheets.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusEffectSource {
    /// Every `StatusEffectData` row of every table, in table order.
    pub effects: Vec<EffectSourceRow>,
    /// The `DamageTypeData` rows: (`TypeID`, `IntID`, `Category`).
    pub damage_types: Vec<(String, u8, DamageCategory)>,
    /// The attack rows that put effects on their target.
    pub hit_effects: Vec<HitEffectRow>,
    /// the `StatusEffectCategoryData` rows with limits: (`StatusEffectCategoryID`, `ValueLimits`)
    pub category_limits: Vec<(String, String)>,
}

impl StatusEffectSource {
    /// The status effect content of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        let stagger_reductions: HashMap<String, f64> = tables
            .ability_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| Some((row.ability_id.to_lowercase(), row.stagger_damage_reduction?)))
            .collect();
        let eventless = |cell: fn(&AbilityData) -> Option<f64>| -> HashMap<String, f64> {
            tables
                .ability_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| {
                    row.on_hit != Some(true)
                        && row.on_hit_taken != Some(true)
                        && row.num_around_me.is_none()
                })
                .filter_map(|row| Some((row.ability_id.to_lowercase(), cell(row)?)))
                .collect()
        };
        let on_equips: HashMap<String, String> = tables
            .ability_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let given = non_empty(row.on_equip_status_effect.as_deref()?)?;
                Some((row.ability_id.to_lowercase(), given))
            })
            .collect();
        let equipped_damages = eventless(|row| row.base_damage);
        let equipped_block_staminas = eventless(|row| row.block_damage);
        Self {
            effects: tables
                .status_effect_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    let ability = row
                        .equip_ability
                        .as_deref()
                        .map(|ability| ability.trim().to_lowercase());
                    let of_ability = |cells: &HashMap<String, f64>| {
                        ability.as_ref().and_then(|id| cells.get(id)).copied()
                    };
                    EffectSourceRow {
                        on_equip: ability.as_ref().and_then(|id| on_equips.get(id)).cloned(),
                        stagger_reduction: of_ability(&stagger_reductions),
                        equipped_damage: of_ability(&equipped_damages),
                        equipped_block_stamina: of_ability(&equipped_block_staminas),
                        ..EffectSourceRow::of(row)
                    }
                })
                .collect(),
            damage_types: tables
                .damage_type_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let tag = u8::try_from(row.int_id).ok()?;
                    let category = DamageCategory::of(&row.category);
                    Some((row.type_id.clone(), tag, category))
                })
                .collect(),
            hit_effects: tables
                .damage_data
                .iter()
                .flat_map(|table| table.rows.iter().map(move |row| (table, row)))
                .filter_map(|(table, row)| {
                    Some(HitEffectRow {
                        table: table.unique_id.clone(),
                        damage_id: row.damage_id.clone(),
                        status_effects: row
                            .status_effect
                            .clone()
                            .filter(|cell| !cell.trim().is_empty())?,
                    })
                })
                .collect(),
            category_limits: tables
                .status_effect_category_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let limits = row.value_limits.clone()?;
                    Some((row.status_effect_category_id.clone(), limits))
                })
                .collect(),
        }
    }
}

/// An attack row by the CRC-32 of its lowercase table and row ids: a small key that hit records
/// can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowKey {
    /// CRC-32 of the lowercase unique id of its damage table.
    pub table: u32,
    /// CRC-32 of the lowercase `DamageID`.
    pub row: u32,
}

impl RowKey {
    /// The key of row `damage_id` of table `table` (any case).
    pub fn of(table: &str, damage_id: &str) -> Self {
        Self {
            table: lowercase_crc32(table),
            row: lowercase_crc32(damage_id),
        }
    }
}

/// The rules of every status effect.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusEffectRules {
    /// Each effect, by the CRC-32 of its lowercase id (the first row of a repeated id).
    by_crc: HashMap<u32, StatusEffectRule>,
    /// The effects each attack row puts on its target.
    on_hit: HashMap<RowKey, Vec<u32>>,
}

impl StatusEffectRules {
    /// The rules of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::build(StatusEffectSource::from_tables(tables))
    }

    /// The rules of `source`.
    pub fn build(source: StatusEffectSource) -> Self {
        let mut sorted: Vec<u32> = source
            .effects
            .iter()
            .map(|row| lowercase_crc32(&row.status_id))
            .collect();
        sorted.sort_unstable();
        let damage_types: HashMap<String, (u8, DamageCategory)> = source
            .damage_types
            .iter()
            .map(|(name, id, category)| (name.to_lowercase(), (*id, *category)))
            .collect();
        let category_limits: HashMap<String, Vec<(LimitedValue, f64)>> = source
            .category_limits
            .iter()
            .map(|(category, cell)| (category.to_lowercase(), value_limits(cell, &damage_types)))
            .collect();
        let mut by_crc = HashMap::new();
        for row in &source.effects {
            let crc = lowercase_crc32(&row.status_id);
            if by_crc.contains_key(&crc) {
                continue;
            }
            // The first position of the CRC among the 4,517 sorted rows: below 2^16.
            let Ok(key) = u16::try_from(sorted.partition_point(|other| *other < crc)) else {
                continue;
            };
            let mut rule = rule(row, crc, key, &damage_types);
            rule.value_limits = rule
                .categories
                .iter()
                .filter_map(|category| category_limits.get(category))
                .flatten()
                .copied()
                .collect();
            by_crc.insert(crc, rule);
        }
        let on_hit = source
            .hit_effects
            .iter()
            .map(|row| {
                (
                    RowKey::of(&row.table, &row.damage_id),
                    row.status_effects
                        .split(HIT_EFFECT_SEPARATOR)
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(lowercase_crc32)
                        .collect(),
                )
            })
            .collect();
        Self { by_crc, on_hit }
    }

    /// The effect of CRC-32 `crc` (of its lowercase id).
    pub fn get(&self, crc: u32) -> Option<&StatusEffectRule> {
        self.by_crc.get(&crc)
    }

    /// The effect of id `id` (any case).
    pub fn by_id(&self, id: &str) -> Option<&StatusEffectRule> {
        self.get(lowercase_crc32(id))
    }

    /// The effects the attack row `row` puts on its target, one entry per stack.
    pub fn on_hit(&self, row: RowKey) -> &[u32] {
        self.on_hit.get(&row).map_or(&[], Vec::as_slice)
    }

    /// The effects of category `category` (lowercase), in no set order.
    pub fn in_category<'a>(
        &'a self,
        category: &'a str,
    ) -> impl Iterator<Item = &'a StatusEffectRule> + 'a {
        self.by_crc
            .values()
            .filter(move |rule| rule.has_category(category))
    }

    /// The effects the client puts on itself (`IsClientPredicted`), in no set order.
    pub fn client_predicted(&self) -> impl Iterator<Item = &StatusEffectRule> {
        self.by_crc.values().filter(|rule| rule.client_predicted)
    }

    /// The number of effects.
    pub fn len(&self) -> usize {
        self.by_crc.len()
    }

    /// Whether there is no effect.
    pub fn is_empty(&self) -> bool {
        self.by_crc.is_empty()
    }
}

/// the limits of a `ValueLimits` cell, as sums; a 0 is no limit (`FUN_1467f13a0` passes over it)

fn value_limits(

    cell: &str,

    damage_types: &HashMap<String, (u8, DamageCategory)>,

) -> Vec<(LimitedValue, f64)> {

    let damage_type = |name: &str| damage_types.get(&name.to_lowercase()).map(|(tag, _)| *tag);

    cell.split(LIMIT_SEPARATOR)

        .filter_map(|entry| {

            let (column, limit) = entry.split_once(LIMIT_VALUE_SEPARATOR)?;

            let value = LimitedValue::of(column.trim(), damage_type)?;

            let limit: f64 = limit.trim().parse().ok()?;

            (limit != 0.0).then_some(match value {

                LimitedValue::Damage(_) => (value, limit - PLAIN_DAMAGE),

                _ => (value, limit),

            })

        })

        .collect()

}



/// When the first change of an effect with a change each `tick_s` comes, s: at once, or with

/// `DelayInitialTick` set (`delay`) after one `TickRate`, whatever its number. The client reads the

/// column as a yes or no (`FUN_1444b5570`). Observed (retail, 30 whirls of the fire champion): the

/// balls of `AI_Evil_Knight_Fire_Champion_Spin_F`, `_R`, `_B` and `_L` (0.3 to 0.9 s long, a

/// `TickRate` of 0.2 to 0.8, all with a 1 here) come 0.2 s apart

pub fn first_tick_s(delay: Option<f64>, tick_s: Option<f64>) -> Option<f64> {

    tick_s.filter(|_| delay.is_some_and(|delay| delay != 0.0))

}



/// `BaseDuration` is 0 or not set.

fn is_instant(row: &EffectSourceRow) -> bool {

    row.base_duration_s

        .is_none_or(|seconds| seconds.abs() < f64::EPSILON)

}



/// a `TickRate` or `DurationMax` that is not set

const UNSET_S: f64 = 0.0;



/// an instant share of one hit pays once when its `DurationMax` holds one change only. a row

/// with room for more, or with no `DurationMax`, goes on as long as it is held

fn one_payment_s(row: &EffectSourceRow) -> Option<f64> {

    let set = |seconds: Option<f64>| seconds.filter(|seconds| *seconds > UNSET_S);

    let first = first_tick_s(row.delay_s, row.tick_s).unwrap_or(UNSET_S);

    let one_change = set(row.duration_max_s)

        .zip(set(row.tick_s))

        .is_some_and(|(max, tick)| first + tick > max);

    let share = row.hit_share.is_some_and(|share| share != 0.0);

    (is_instant(row) && share && one_change).then_some(first)

}

/// The rule of `row`, the effect of CRC-32 `crc` and wire key `key`.
fn rule(
    row: &EffectSourceRow,
    crc: u32,
    key: u16,
    damage_types: &HashMap<String, (u8, DamageCategory)>,
) -> StatusEffectRule {
    let ms = |seconds: f64| (seconds * MS_PER_SECOND).round() as u64;
    let positive_ms = |seconds: Option<f64>| seconds.filter(|seconds| *seconds > 0.0).map(ms);
    let payment_s = one_payment_s(row);
    let type_of = |name: &str| damage_types.get(&name.trim().to_lowercase()).copied();
    let own_type = row.damage_type.as_deref().and_then(type_of);
    let typed = |values: &[(String, f64)]| {
        values
            .iter()
            .filter_map(|(name, value)| Some((type_of(name)?.0, *value)))
            .collect()
    };
    StatusEffectRule {
        id: row.status_id.clone(),
        crc,
        key,
        duration_ms: positive_ms(row.base_duration_s).or_else(|| payment_s.map(ms)),
        instant: is_instant(row),
        pays_once: payment_s.is_some(),
        duration_max_ms: positive_ms(row.duration_max_s),
        // a rate that rounds to 0 ms would tick forever
        tick_ms: positive_ms(row.tick_s).filter(|ms| *ms > 0),
        first_tick_ms: positive_ms(first_tick_s(row.delay_s, row.tick_s)).unwrap_or(0),
        stack_max: row
            .stack_max
            .and_then(|max| u8::try_from(max).ok())
            .filter(|max| *max > 0)
            .unwrap_or(DEFAULT_STACK_MAX),
        refresh_duration: row.refresh_duration != Some(false),
        potency_max: row.potency_max.filter(|max| *max > 0.0),
        potency_per_level: row.potency_per_level.filter(|per_level| *per_level != 0.0),
        categories: names(row.categories.as_deref()),
        value_limits: Vec::new(),
        remove_categories: names(row.remove_categories.as_deref()),
        remove_effects: ids(row.remove_effects.as_deref()),
        blocked_by: names(row.antirequisite_categories.as_deref()),
        health: row.health.unwrap_or(0.0),
        health_share: row.health_share.unwrap_or(0.0),
        health_min_share: row.health_min_share.filter(|share| *share > 0.0),
        health_min: row
            .health_min
            .and_then(|health| u32::try_from(health).ok())
            .unwrap_or_default(),
        hit_share: row.hit_share.unwrap_or(0.0),
        stamina: row.stamina.unwrap_or(0.0),
        damage_type: own_type.map(|(tag, _)| tag),
        damage_category: own_type.map(|(_, category)| category).unwrap_or_default(),
        remove_on_death: row.remove_on_death,
        remove_on_respawn: row.remove_on_respawn,
        runs_offline: row.runs_offline,
        allow_add_if_dead: row.allow_add_if_dead,
        lightweight: row.lightweight,
        shown_to_others: row.shown_to_others,
        client_predicted: row.client_predicted,
        stop_on_hits_taken: (row.hit_condition.as_deref() == Some(HIT_TAKEN_CONDITION))
            .then_some(row.stop_on_hit_count)
            .flatten()
            .and_then(|count| u32::try_from(count).ok())
            .filter(|count| *count > 0),
        on_end: ids(row.on_end.as_deref()),
        on_tick: ids(row.on_tick.as_deref()),
        potency_mods: mods(row.potency_mods.as_deref()),
        duration_mods: mods(row.duration_mods.as_deref()),
        absorption: typed(&row.absorption),
        damage_mods: typed(&row.damage_mods),
        gather_efficiency: row.gather_efficiency.clone(),
        item_weight_mods: mods(row.item_weight_mods.as_deref()),
        // Encumbrance bonuses of a few thousand.
        encumbrance: row.encumbrance.map_or(0.0, |bonus| bonus as f64),
        craft_gear_score: row.craft_gear_score.clone(),
        weakness: typed(&row.weakness),
        stamina_rate: row.stamina_rate.unwrap_or(0.0),
        block_stamina_mod: row.block_stamina_mod.unwrap_or(0.0),
        stagger_reduction: row.stagger_reduction.unwrap_or(0.0),
        equipped_damage: row.equipped_damage.unwrap_or(0.0),
        equipped_block_stamina: row.equipped_block_stamina.unwrap_or(0.0),
        equip_ability: row.equip_ability.clone(),
        on_equip: list_of(row.on_equip.as_deref())
            .iter()
            .map(|id| lowercase_crc32(id))
            .filter(|given| *given != crc)
            .collect(),
        cast_spell: row.cast_spell.clone(),
        target_owns_spell: row.target_owns_spell,
        attribute_mods: row.attribute_mods.map(Option::unwrap_or_default),
        crit_chance: row.crit_chance.unwrap_or(0.0),
        crit_damage: row.crit_damage.unwrap_or(0.0),
        heal_mod: row.heal_mod.unwrap_or(0.0),
        consumable_heal_mod: row.consumable_heal_mod.unwrap_or(0.0),
        non_consumable_heal_mod: row.non_consumable_heal_mod.unwrap_or(0.0),
        outgoing_heal_mod: row.outgoing_heal_mod.unwrap_or(0.0),
        scales_with_healer: row.scales_with_healer,
        physical_armor: row.physical_armor.unwrap_or(0.0),
        elemental_armor: row.elemental_armor.unwrap_or(0.0),
        health_rate: row.health_rate.unwrap_or(0.0),
        max_health_mod: row.max_health_mod.unwrap_or(0.0),
        control: row.control,
        remove_on_deaths_door: row.remove_on_deaths_door,
        skips_deaths_door: row.skips_deaths_door,
        ignores_shields: row.ignores_shields,
        remove_on_deaths_door_revive: row.remove_on_deaths_door_revive,
        on_death: ids(row.on_death.as_deref()),
        initial_stacks: row
            .initial_stacks
            .and_then(|stacks| u8::try_from(stacks).ok())
            .filter(|stacks| *stacks > 1),
        game_event: row.game_event.clone(),
        stack_duration: row.stack_duration,
        jump: row
            .jump_mod_type
            .as_deref()
            .and_then(JumpKind::of)
            .map(|kind| JumpModifier {
                kind,
                scalar: row.jump_mod_scalar.unwrap_or(0.0),
            }),
        rewards: row.rewards.clone(),
        move_speed_mod: row.move_speed_mod.unwrap_or(0.0),
        sprint_speed_mod: row.sprint_speed_mod.unwrap_or(0.0),
        on_stack: on_stack(row),
    }
}

/// The stack count rule of `row`: `None` when it names no effect, no count or no comparison
/// it can read (`Catacombs_PowerUp_LivingArmor_Effect` names an effect and no count).
fn on_stack(row: &EffectSourceRow) -> Option<OnStack> {
    let effects = ids(row.on_stack.as_deref());
    let stacks = row
        .add_on_stack_size
        .and_then(|stacks| u32::try_from(stacks).ok())?;
    let compare = row
        .add_on_stack_comparison
        .as_deref()
        .and_then(Compare::of)?;
    (!effects.is_empty()).then_some(OnStack {
        compare,
        stacks,
        effects,
    })
}

/// The lowercase names of a `+`-separated cell.
pub(crate) fn names(cell: Option<&str>) -> Vec<String> {
    cell.unwrap_or_default()
        .split(LIST_SEPARATOR)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The CRC-32 of the lowercase ids of a `+`-separated cell.
fn ids(cell: Option<&str>) -> Vec<u32> {
    names(cell).iter().map(|id| lowercase_crc32(id)).collect()
}

/// The (lowercase category, value) pairs of a mod cell (`Root=-0.2+Stun=-0.2`); an entry without
/// a number is left out.
fn mods(cell: Option<&str>) -> Vec<(String, f64)> {
    names(cell)
        .iter()
        .filter_map(|entry| {
            let (category, value) = entry.split_once(MOD_SEPARATOR)?;
            Some((category.trim().to_owned(), value.trim().parse().ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `DamageTypeData` `Slash` (newchar retail capture: light sword items tag 4).
    const SLASH: u8 = 4;
    /// `DamageTypeData` `Standard`.
    const STANDARD: u8 = 1;

    fn row(id: &str) -> EffectSourceRow {
        EffectSourceRow {
            status_id: id.to_owned(),
            ..EffectSourceRow::default()
        }
    }

    fn source() -> StatusEffectSource {
        StatusEffectSource {
            effects: vec![
                // The retail `AI_Bleed_9` row.
                EffectSourceRow {
                    base_duration_s: Some(10.0),
                    tick_s: Some(2.0),
                    stack_max: Some(1),
                    categories: Some("Debuff+Bleed+Dot".to_owned()),
                    health_share: Some(-0.015),
                    hit_share: Some(-0.05),
                    damage_type: Some("Standard".to_owned()),
                    remove_on_death: true,
                    ..row("AI_Bleed_9")
                },
                // The retail `EquipLoad_CCDurReduction_Heavy` row.
                EffectSourceRow {
                    base_duration_s: Some(-1.0),
                    duration_mods: Some("Root=-0.2+Stun=-0.2+Slow=-0.2".to_owned()),
                    lightweight: true,
                    client_predicted: true,
                    ..row("EquipLoad_CCDurReduction_Heavy")
                },
                // The retail `Status_OutOfCombat_PassiveRegen` row.
                EffectSourceRow {
                    base_duration_s: Some(180.0),
                    delay_s: Some(1.0),
                    tick_s: Some(1.0),
                    health: Some(40.0),
                    potency_mods: Some("PassiveFoodRegen=2".to_owned()),
                    stop_on_hit_count: Some(1),
                    hit_condition: Some("OnHitTaken".to_owned()),
                    remove_on_respawn: true,
                    absorption: vec![("Slash".to_owned(), 0.5)],
                    ..row("Status_OutOfCombat_PassiveRegen")
                },
                // A repeated id, as retail `Sanctuary` in two tables.
                row("Sanctuary"),
                EffectSourceRow {
                    stack_max: Some(3),
                    ..row("Sanctuary")
                },
            ],
            damage_types: vec![
                ("Slash".to_owned(), SLASH, DamageCategory::Physical),
                ("Standard".to_owned(), STANDARD, DamageCategory::Physical),
            ],
            hit_effects: vec![HitEffectRow {
                table: "WolfDamageTable".to_owned(),
                damage_id: "Bite".to_owned(),
                status_effects: "AI_Bleed_9, AI_Bleed_9".to_owned(),
            }],
            category_limits: vec![
                // cells of the retail `Weaken`, `Slow` and `FishingBuff` rows
                (
                    "Weaken".to_owned(),
                    "DMGStandard:0.5,DMGSlash:0.5".to_owned(),
                ),
                (
                    "Slow".to_owned(),
                    "MoveSpeedMod:-0.5,SprintSpeedMod:-0.5".to_owned(),
                ),
                (
                    "FishingBuff".to_owned(),
                    "FishingLineStrength:3.0".to_owned(),
                ),
            ],
        }
    }

    #[test]
    fn an_effect_takes_the_value_limits_of_its_categories() {
        const HALF: f64 = -0.5;
        let mut source = source();
        source.effects.push(EffectSourceRow {
            categories: Some("Debuff+Weaken+Slow+FishingBuff".to_owned()),
            damage_mods: vec![("Slash".to_owned(), -0.8)],
            ..row("Both")
        });
        let rules = StatusEffectRules::build(source);
        let both = rules.by_id("Both").expect("rule");
        assert_eq!(
            both.value_limits,
            [
                (LimitedValue::Damage(STANDARD), HALF),
                (LimitedValue::Damage(SLASH), HALF),
                (LimitedValue::MoveSpeed, HALF),
                (LimitedValue::SprintSpeed, HALF),
            ],
            "a DMG limit is a multiple, a fishing limit has no rule"
        );
        let slash = LimitedValue::Damage(SLASH);
        assert_eq!(both.limits_of(slash).collect::<Vec<_>>(), [HALF]);
        assert!((both.limited(slash) + 0.8).abs() < f64::EPSILON);
        let bleed = rules.by_id("AI_Bleed_9").expect("rule");
        assert!(bleed.value_limits.is_empty());
    }

    /// Retail 608s (1,267 ledgers): instant effects (`BaseDuration` 0 or not set) play their
    /// script at each application; timed ones and those without an end (-1) do not.
    #[test]
    fn an_effect_without_a_time_is_instant() {
        let mut source = source();
        // The retail `Rapier_BonusStamOnHit` row (`BaseDuration` 0).
        source.effects.push(EffectSourceRow {
            base_duration_s: Some(0.0),
            ..row("Rapier_BonusStamOnHit")
        });
        let rules = StatusEffectRules::build(source);
        let instant = |id: &str| rules.by_id(id).expect("rule").instant;
        assert!(instant("Rapier_BonusStamOnHit"));
        assert!(instant("Sanctuary"), "no BaseDuration");
        assert!(!instant("AI_Bleed_9"), "timed");
        assert!(!instant("EquipLoad_CCDurReduction_Heavy"), "-1: no end");
    }

    /// retail (404, 1790271504597): the first dead eye took 34 % of 34,094 from the arm of the
    /// leviathan, at once
    #[test]
    fn an_effect_without_a_time_changes_the_health_once() {
        const ARM_HEALTH: f64 = 34_094.0;
        const LOSS: f64 = 34_094.0 - 22_502.04;
        let eye = |base_duration_s: f64, tick_s: Option<f64>| {
            let rules = StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    base_duration_s: Some(base_duration_s),
                    tick_s,
                    health_share: Some(-0.34),
                    ..row("AI_CorruptedLeviathan_EyeballDamage_Tentacle")
                }],
                ..StatusEffectSource::default()
            });
            let rule = rules.by_id("AI_CorruptedLeviathan_EyeballDamage_Tentacle");
            let rule = rule.expect("rule");
            rule.pays_at_once()
                .then(|| rule.health_per_change(ARM_HEALTH, 0.0))
        };
        let change = eye(0.0, Some(0.0)).expect("a change");
        assert!((change + LOSS).abs() < 0.1, "{change}");
        assert_eq!(eye(5.0, Some(1.0)), None, "one with a time");
    }

    #[test]
    fn a_share_of_one_hit_is_paid_once_when_one_change_fits() {
        const DISEASE: &str = "Status_Conqueror_Flail_DiseaseConsumption";
        const DODGE_BALL: &str = "Status_Conquerors_DodgeCorruptionBall_Damage";
        const HEAL_AREA: &str = "Celestial_Heal_Self";
        const RICOCHET: &str = "Musket_Pass_Ricochet_Damage";
        const DISEASE_DELAY_MS: u64 = 1_000;
        // retail rows: (id, `DurationMax`, `DelayInitialTick`, `TickRate`, share of the hit)
        let rows = [
            (DISEASE, 1.0, Some(1.0), Some(1.0), -0.3),
            (DODGE_BALL, 1.0, None, Some(1.0), -0.6),
            (HEAL_AREA, 0.0, None, Some(1.1), 0.24),
            (RICOCHET, 1.0, None, Some(0.0), -0.5),
        ];
        let mut source = source();
        source
            .effects
            .extend(rows.map(|(id, max, delay, tick, share)| EffectSourceRow {
                base_duration_s: Some(0.0),
                duration_max_s: Some(max),
                delay_s: delay,
                tick_s: tick,
                hit_share: Some(share),
                ..row(id)
            }));
        let rules = StatusEffectRules::build(source);
        let duration = |id: &str| rules.by_id(id).expect("rule").duration_ms;
        let once = [DISEASE, DODGE_BALL, HEAL_AREA, RICOCHET]
            .map(|id| rules.by_id(id).expect("rule").pays_once);
        assert_eq!(once, [true, false, false, false]);
        assert_eq!(duration(DISEASE), Some(DISEASE_DELAY_MS), "paid once");
        assert_eq!(duration(DODGE_BALL), None, "held by its area");
        assert_eq!(duration(HEAL_AREA), None, "no `DurationMax`: it goes on");
        assert_eq!(duration(RICOCHET), None, "no `TickRate`: as before");
    }

    #[test]
    fn a_jump_pad_row_gives_its_jump_kind_and_scalar_and_its_category() {
        const PAD_SCALAR: f64 = 0.85;
        let mut source = source();
        // The retail `GM_JumpPad_Long` row (`javelindata_statuseffects_jumppad`).
        source.effects.push(EffectSourceRow {
            categories: Some("JumpPads".to_owned()),
            jump_mod_type: Some("Long".to_owned()),
            jump_mod_scalar: Some(PAD_SCALAR),
            lightweight: true,
            ..row("GM_JumpPad_Long")
        });
        source.effects.push(EffectSourceRow {
            jump_mod_type: Some("Sideways".to_owned()),
            ..row("NoKind")
        });
        let rules = StatusEffectRules::build(source);
        assert_eq!(
            rules.by_id("GM_JumpPad_Long").expect("rule").jump,
            Some(JumpModifier {
                kind: JumpKind::Long,
                scalar: PAD_SCALAR,
            })
        );
        assert_eq!(rules.by_id("NoKind").expect("rule").jump, None);
        assert_eq!(rules.by_id("AI_Bleed_9").expect("rule").jump, None);
        let pads: Vec<&str> = rules
            .in_category(JUMP_PADS_CATEGORY)
            .map(|rule| rule.id.as_str())
            .collect();
        assert_eq!(pads, ["GM_JumpPad_Long"]);
        assert_eq!(JumpKind::of(" super "), Some(JumpKind::Super));
        assert_eq!(JumpKind::of("High"), Some(JumpKind::High));
    }

    /// Retail rows of build 25810808: Deadeye's tracker adds its timer at 2 stacks; a row with
    /// an `OnStackStatusEffect` and no count (`Catacombs_PowerUp_LivingArmor_Effect`) has none.
    #[test]
    fn a_row_gives_its_stack_count_rule_and_its_move_speed() {
        const DURATION: &str = "Musket_Ultimate_HeadshotTracker_Duration";
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    stack_max: Some(2),
                    add_on_stack_size: Some(2),
                    add_on_stack_comparison: Some("GreaterThanOrEqual".to_owned()),
                    on_stack: Some(DURATION.to_owned()),
                    ..row("Musket_Ultimate_HeadshotTracker")
                },
                EffectSourceRow {
                    on_stack: Some("Catacombs_PowerUp_Killjump_Sound".to_owned()),
                    ..row("Catacombs_PowerUp_LivingArmor_Effect")
                },
                EffectSourceRow {
                    move_speed_mod: Some(0.07),
                    ..row("Musket_Pass_HasteOnDodge")
                },
            ],
            ..StatusEffectSource::default()
        });
        let tracker = rules
            .by_id("Musket_Ultimate_HeadshotTracker")
            .and_then(|rule| rule.on_stack.clone())
            .expect("a stack rule");
        assert_eq!(tracker.effects, [lowercase_crc32(DURATION)]);
        assert!(tracker.reached(1, 2));
        assert!(!tracker.reached(0, 1));
        assert!(!tracker.reached(2, 2));
        assert_eq!(
            rules
                .by_id("Catacombs_PowerUp_LivingArmor_Effect")
                .map(|rule| rule.on_stack.clone()),
            Some(None)
        );
        assert!(
            rules
                .by_id("Musket_Pass_HasteOnDodge")
                .is_some_and(|rule| (rule.move_speed_mod - 0.07).abs() < f64::EPSILON)
        );
    }

    #[test]
    fn a_row_gives_its_health_floor_and_a_zero_floor_is_none() {
        let mut source = source();
        // The retail `AI_Isabella_MinHealth_80` row.
        source.effects.push(EffectSourceRow {
            health_min_share: Some(0.8),
            ..row("AI_Isabella_MinHealth_80")
        });
        source.effects.push(EffectSourceRow {
            health_min_share: Some(0.0),
            ..row("NoFloor")
        });
        let rules = StatusEffectRules::build(source);
        let floor = |id: &str| rules.by_id(id).expect("rule").health_min_share;
        assert_eq!(floor("AI_Isabella_MinHealth_80"), Some(0.8));
        assert_eq!(floor("NoFloor"), None);
        assert_eq!(floor("AI_Bleed_9"), None);
    }

    #[test]
    fn a_row_gives_its_weakness_stamina_stagger_attribute_heal_armor_and_control_columns() {
        let mut source = source();
        source.effects.push(EffectSourceRow {
            status_id: "Greatsword_Stance_Offense".to_owned(),
            weakness: vec![("Slash".to_owned(), 0.15), ("Nowhere".to_owned(), 1.0)],
            stamina_rate: Some(-0.15),
            block_stamina_mod: Some(0.2),
            stagger_reduction: Some(0.5),
            attribute_mods: [Some(18), None, Some(12), None, None],
            heal_mod: Some(-0.05),
            non_consumable_heal_mod: Some(0.5),
            outgoing_heal_mod: Some(0.01),
            scales_with_healer: true,
            physical_armor: Some(-0.1),
            control: Control {
                stunned: true,
                ..Control::default()
            },
            remove_on_deaths_door: true,
            skips_deaths_door: true,
            ignores_shields: true,
            remove_on_deaths_door_revive: true,
            on_death: Some("AI_Bleed_9".to_owned()),
            initial_stacks: Some(5),
            game_event: Some("Mount_GrantRidingXP_Small".to_owned()),
            ..EffectSourceRow::default()
        });
        let rules = StatusEffectRules::build(source);
        let rule = rules.by_id("Greatsword_Stance_Offense").expect("rule");
        assert_eq!(
            rule.weakness,
            vec![(SLASH, 0.15)],
            "an unknown type is left out"
        );
        assert_eq!(rule.stamina_rate, -0.15);
        assert_eq!(rule.block_stamina_mod, 0.2);
        assert_eq!(rule.stagger_reduction, 0.5);
        assert_eq!(rule.attribute_mods, [18, 0, 12, 0, 0]);
        assert_eq!((rule.heal_mod, rule.physical_armor), (-0.05, -0.1));
        assert_eq!(
            (rule.non_consumable_heal_mod, rule.outgoing_heal_mod),
            (0.5, 0.01)
        );
        assert!(rule.scales_with_healer);
        assert!(!rule.control.may_dodge() && !rule.control.may_cast() && !rule.control.may_fight());
        assert!(rule.remove_on_deaths_door && rule.remove_on_deaths_door_revive);
        assert!(rule.skips_deaths_door && rule.ignores_shields);
        assert_eq!(rule.on_death, vec![lowercase_crc32("ai_bleed_9")]);
        assert_eq!(rule.initial_stacks, Some(5));
        assert_eq!(
            rule.game_event.as_deref(),
            Some("Mount_GrantRidingXP_Small")
        );
        let bleed = rules.by_id("AI_Bleed_9").expect("bleed");
        assert!(!bleed.control.any() && bleed.initial_stacks.is_none());
    }

    #[test]
    fn a_key_is_the_first_place_of_the_crc_among_every_row() {
        let rules = StatusEffectRules::build(source());
        let mut crcs: Vec<u32> = source()
            .effects
            .iter()
            .map(|row| lowercase_crc32(&row.status_id))
            .collect();
        crcs.sort_unstable();
        for id in ["AI_Bleed_9", "Sanctuary", "Status_OutOfCombat_PassiveRegen"] {
            let rule = rules.by_id(id).expect("rule");
            let first = crcs
                .iter()
                .position(|crc| *crc == rule.crc)
                .expect("listed");
            assert_eq!(usize::from(rule.key), first, "{id}");
        }
        assert_eq!(rules.len(), 4, "a repeated id is one effect");
        assert_eq!(
            rules.by_id("sanctuary").map(|rule| rule.stack_max),
            Some(DEFAULT_STACK_MAX),
            "the first row of a repeated id"
        );
    }

    /// Rows of build 25810808, trimmed. Retail captures: the first four show on mob cards, the
    /// last never does (0 of 7,370 mobs that hold it).
    #[test]
    fn an_effect_with_a_nameplate_text_an_icon_or_a_look_is_shown_to_others() {
        let shown = |row: serde_json::Value| EffectSourceRow::of(&data_row(row)).shown_to_others;
        assert!(shown(serde_json::json!({
            "status_id": "AI_Damage_Buff", "show_text_in_nameplates": true,
        })));
        assert!(shown(serde_json::json!({
            "status_id": "AI_Bleed_9", "show_in_nameplates": true,
        })));
        assert!(shown(serde_json::json!({
            "status_id": "Stunned_Afflict", "fx_script_on": "StatFX_Stun_ON",
        })));
        assert!(shown(serde_json::json!({
            "status_id": "Dungeon_SunTurretAlert", "show_in_nameplates": true,
            "use_lightweight_replication": true,
        })));
        assert!(!shown(serde_json::json!({
            "status_id": "AI_Elite_Unbreakable_Grit_Buff", "fx_script_on": "",
            "show_in_nameplates": false, "show_text_in_nameplates": false,
        })));
    }

    #[test]
    fn a_tick_of_no_time_is_no_tick() {
        let tick_ms = |seconds: f64| {
            let row = EffectSourceRow {
                tick_s: Some(seconds),
                ..row("AI_Bleed_9")
            };
            rule(&row, 0, 0, &HashMap::new()).tick_ms
        };
        // `Blunderbuss_ClawShot_In_Air_Timer`, the smallest rate of the retail tables
        assert_eq!(tick_ms(0.011), Some(11));
        // `Blunderbuss_ChargeCooldown`
        assert_eq!(tick_ms(-1.0), None);
        assert_eq!(tick_ms(0.0), None);
        // no retail row is this small, but it would stop the sim
        assert_eq!(tick_ms(0.000_4), None);
    }

    #[test]
    fn an_effect_knows_the_armor_of_its_damage_type() {
        const NATURE: u8 = 14;
        const FALLING: u8 = 2;
        let of_type = |name: &str| EffectSourceRow {
            damage_type: Some(name.to_owned()),
            ..row(name)
        };
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: ["Nature", "Standard", "Falling"].map(of_type).to_vec(),
            damage_types: vec![
                ("Nature".to_owned(), NATURE, DamageCategory::Elemental),
                ("Standard".to_owned(), STANDARD, DamageCategory::Physical),
                ("Falling".to_owned(), FALLING, DamageCategory::True),
            ],
            ..StatusEffectSource::default()
        });
        let of = |id: &str| {
            let rule = rules.by_id(id).expect("rule");
            (rule.damage_type, rule.damage_category)
        };
        assert_eq!(of("Nature"), (Some(NATURE), DamageCategory::Elemental));
        assert_eq!(of("Standard"), (Some(STANDARD), DamageCategory::Physical));
        assert_eq!(of("Falling"), (Some(FALLING), DamageCategory::True));
    }

    #[test]
    fn the_rows_give_durations_ticks_mods_and_hit_effects() {
        let rules = StatusEffectRules::build(source());
        let bleed = rules.by_id("ai_bleed_9").expect("bleed");
        assert_eq!(bleed.duration_ms, Some(10_000));
        assert_eq!(bleed.tick_ms, Some(2_000));
        assert_eq!(bleed.damage_type, Some(STANDARD));
        assert!(bleed.has_category("dot") && bleed.changes_vitals());
        assert!(bleed.refresh_duration, "an empty RefreshDuration refreshes");
        let load = rules.by_id("EquipLoad_CCDurReduction_Heavy").expect("load");
        assert_eq!(load.duration_ms, None);
        assert!(load.lightweight && load.client_predicted);
        assert_eq!(
            load.duration_mods,
            vec![
                ("root".to_owned(), -0.2),
                ("stun".to_owned(), -0.2),
                ("slow".to_owned(), -0.2)
            ]
        );
        let regen = rules
            .by_id("Status_OutOfCombat_PassiveRegen")
            .expect("regen");
        assert_eq!(regen.first_tick_ms, 1_000);
        assert_eq!(regen.stop_on_hits_taken, Some(1));
        assert_eq!(
            regen.potency_mods,
            vec![("passivefoodregen".to_owned(), 2.0)]
        );
        assert_eq!(regen.absorption, vec![(SLASH, 0.5)]);
        assert_eq!(
            rules.on_hit(RowKey::of("wolfdamagetable", "BITE")),
            [bleed.crc, bleed.crc].as_slice(),
            "each repeat is one stack"
        );
        assert!(
            rules
                .on_hit(RowKey::of("WolfDamageTable", "Claw"))
                .is_empty()
        );
    }

    /// A `StatusEffectData` row of the cells `cells` (JSON names), the others empty.
    fn data_row(cells: serde_json::Value) -> StatusEffectData {
        serde_json::from_value(cells).expect("a status effect row")
    }

    #[test]
    fn the_bonus_columns_give_progression_yield_luck_and_reward_shares() {
        // Build 25810808 `Token_Weapon_1` (cut to two masteries), `Token_Territory_1` (two
        // standings), `Token_Gather_1`, `Token_Proficiency_1`, `PvP_Flag_Bonus` and
        // `Status_Perk_Bags_FactionGain`, as one made-up row.
        let row = data_row(serde_json::json!({
            "status_id": "Test_AllBonuses",
            "exp_categorical_progression": "SwordAbilityTable:1,HatchetAbilityTable:1,2:1,x,4:",
            "exp_mining": 1.0,
            "exp_woodworking": "1.4999999999999999E-2",
            "mult_mining": 0.1,
            "rol_mining": 3000,
            "ins_mining": 0.25,
            "ins_skinning": "0.5",
            "global_roll_mod": 1000.0,
            "faction_reputation_mod": 0.03,
            "faction_tokens_mod": 0.03,
            "territory_standing_mod": 0.05,
            "azoth_mod": 0.03,
            "loot_tags": "ToolMoteFire",
            "stack_duration": 1.0,
        }));
        let source = EffectSourceRow::of(&row);
        assert!(source.stack_duration);
        let mods = &source.rewards;
        assert_eq!(mods.progression_share("swordabilitytable"), 1.0);
        assert_eq!(mods.progression_share("2"), 1.0);
        assert_eq!(mods.progression_share("4"), 0.0, "an entry without a share");
        assert_eq!(mods.progression_share("Mining"), 1.0);
        assert!((mods.progression_share("Woodworking") - 0.015).abs() < 1e-12);
        assert_eq!(mods.progression_share("Skinning"), 0.0);
        assert_eq!(mods.yield_share("mining"), 0.1);
        assert_eq!(mods.luck_of("Mining"), 3_000.0);
        assert_eq!(mods.luck_of("Logging"), 0.0);
        assert_eq!(mods.global_luck, 1_000.0);
        assert_eq!(mods.instant_gather_chance("Mining"), 0.25);
        assert_eq!(
            mods.instant_gather_chance("skinning"),
            0.5,
            "a number in a text column"
        );
        assert_eq!(mods.instant_gather_chance("Logging"), 0.0);
        assert_eq!(
            (
                mods.faction_reputation,
                mods.faction_tokens,
                mods.territory_standing,
                mods.azoth
            ),
            (0.03, 0.03, 0.05, 0.03)
        );
        assert_eq!(mods.loot_tags, ["ToolMoteFire"]);
        // A text that is no number in `EXP_Woodworking` (`Mut_Base_Curse4_Minor_Silence`).
        let silence = data_row(serde_json::json!({
            "status_id": "Test_Silence",
            "exp_woodworking": "StatFX_Silence_ON",
        }));
        assert_eq!(EffectSourceRow::of(&silence).rewards, RewardMods::default());
    }

    /// rows of build 25810808: `AI_StaminaDamage_Buff` equips `AI_Shattering` (`BlockDamage` 0.5,
    /// no event). an ability of a landed hit is no part of a block's price
    #[test]
    fn an_equipped_ability_raises_the_price_of_a_block() {
        fn sheet<T>(rows: Vec<T>) -> crate::table::Table<T> {
            crate::table::Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }
        }
        let rules = StatusEffectRules::from_tables(&Tables {
            status_effect_data: vec![sheet(
                serde_json::from_value(serde_json::json!([
                    { "status_id": "AI_StaminaDamage_Buff", "equip_ability": "AI_Shattering" },
                    { "status_id": "Test_OnHit", "equip_ability": "Test_OnHit_Ability" },
                    { "status_id": "Test_Plain" },
                ]))
                .expect("rows"),
            )],
            ability_data: vec![sheet(
                serde_json::from_value(serde_json::json!([
                    { "ability_id": "AI_Shattering", "block_damage": 0.5 },
                    { "ability_id": "Test_OnHit_Ability", "block_damage": 0.5, "on_hit": true },
                ]))
                .expect("rows"),
            )],
            ..Tables::default()
        });
        for (effect, raise) in [
            ("AI_StaminaDamage_Buff", 0.5),
            ("Test_OnHit", 0.0),
            ("Test_Plain", 0.0),
        ] {
            let rule = rules.by_id(effect).expect(effect);
            assert_eq!(rule.equipped_block_stamina, raise, "{effect}");
            assert_eq!(rule.equipped_damage, 0.0, "{effect}");
        }
    }
}
