// SPDX-License-Identifier: AGPL-3.0-or-later
//! The combat rows a `sim` keeps (M6-A spec section 3). [`CombatSource`] is the plain content of
//! the datasheets that combat reads; [`CombatData`] is what a `sim` looks up during a tick.
//!
//! A mob type is found by the crc32 of its lower-case vitals id, as the world file stores it: in
//! `VitalsBaseData` first, then `VitalsData` (no mods: 1.0), then `VitalsLevelVariantData`, whose
//! row names the base type it varies. A type's mods are its own times the category mods of its
//! creature type (`VitalsModifierData`, for example `Solo+`: health 2, damage 1.2).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use thiserror::Error;

use crate::Tables;
use crate::character_points::{ATTRIBUTE_COUNT, DEXTERITY, FOCUS, INTELLIGENCE, STRENGTH};
use crate::gameplay_config::ITEM_CLASS_SEPARATOR;
use crate::generated::{AffixStatData, DamageData, SpellData, VitalsBaseData};
use crate::mutations::CHAIN_CASTING;
use crate::passive_abilities::RANGED_CELL;
use crate::perk_effects::GearScoreScale;
use crate::player_abilities::{PlayerAbilities, SpellRow, hits_in_own_volume};
use crate::player_attacks::{PlayerAttacks, Stance, stance_key, stance_tags};
use crate::player_items::{ComboRule, PlayerItems};
use crate::player_slayer::PlayerSlayer;
use crate::script_hits::ScriptHits;
use crate::status_effects::{DAMAGE_TYPE_COLUMNS, RowKey};
use crate::tree_things::tree_thing_rows;

/// Separates the status effects of an `AddStatusEffects` cell.
const EFFECT_SEPARATOR: char = '+';
/// Health and damage mod of a type without them.
const PLAIN_MOD: f64 = 1.0;
/// What an empty `StunBreakoutIncrement` cell adds. Observed (retail, class 1927): 93 of 93 hits of
/// such rows (`Attack_Rampage`, `Vomit_Ball`) raised the count by 1.
const EMPTY_BREAKOUT: f64 = 1.0;

/// the rows of a thing a creature's spell or shot leaves in the world, which hits without the
/// parts of the effects the creature holds. Observed (retail 3601): each hit of them by a
/// creature that shows a damage buff is whole (13 of falling rocks, 4 of the acolyte's mine, 6
/// of the summoner's swords, 7 of the shard's explosion, 2 of a commander's grenades), while the
/// shards and claws of the same creatures are split. the first two spells are the `Meteor` ones
/// (`CastingTypes`)
const PLAIN_OBJECT_ROWS: [&str; 7] = [
    "Rock_Fall_Player",
    "Rock_Fall_Phase3",
    "Acolyte_Mine_AOE",
    "Dynasty_Summoner_Execution_Sword",
    "Dynasty_Summoner_Phantom_Blade",
    "ShardSpikeExplosion",
    "grenade_explosion",
];

/// Every `SpellData` row of `tables` as a spell cast by id (a creature's clip, a passive's or
/// a status effect's `CastSpell`), with its secondary and tertiary spells (`SecondarySpellID`,
/// `TertiarySpellID`; theirs left out). Client data: `VoidGauntlet_SiphonAura_AoE` casts
/// `VoidGauntlet_SiphonAura_DoT` and `VoidGauntlet_SiphonAura_Heal` in its area. The things that
/// trees make are among them ([`tree_thing_rows`]).
fn spells_by_id(tables: &Tables) -> Vec<MobSpell> {
    let sheet = || {
        let sheets = tables.spell_data.iter().flat_map(|table| &table.rows);
        sheets.chain(tree_thing_rows())
    };
    let rows: HashMap<String, &SpellData> = sheet()
        .map(|row| (row.spell_id.to_lowercase(), row))
        .collect();
    let plain = |row: &SpellData| {
        SpellRow::of_data(
            row,
            None,
            None,
            [None, None],
            (None, Vec::new(), Vec::new()),
        )
    };
    let inner = |id: Option<&str>| rows.get(&id?.trim().to_lowercase()).map(|row| plain(row));
    sheet()
        .map(|row| MobSpell {
            row: SpellRow::of_data(
                row,
                None,
                None,
                [
                    inner(row.secondary_spell_id.as_deref()),
                    inner(row.tertiary_spell_id.as_deref()),
                ],
                (None, Vec::new(), Vec::new()),
            ),
            ranged: row.ranged_attack_profile.is_some(),
            table: row.damage_table.clone(),
            // A time of some seconds.
            channel_s: row.channel_time.map(|seconds| seconds as f32),
            place: SpellPlace::of(row),
        })
        .collect()
}

/// the item sheet of the AI
const AI_ITEMS: &str = "MasterItemDefinitions_AI";
/// the `AmmoType` of a weapon that throws itself
const THROWN_AMMO: &str = "Thrown";

/// the weapons of the AI in `tables` that throw themselves, each with its row
fn thrown_weapons(tables: &Tables) -> Vec<(String, u32)> {
    let thrown: BTreeSet<String> = tables
        .weapon_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|row| row.ammo_type.as_deref() == Some(THROWN_AMMO))
        .map(|row| row.weapon_id.to_lowercase())
        .collect();
    let sheets = tables.master_item_definitions.iter();
    sheets
        .filter(|table| table.unique_id == AI_ITEMS)
        .flat_map(|table| (1..).zip(&table.rows))
        .filter(|(_, row)| {
            let stats = row.item_stats_ref.as_ref();
            stats.is_some_and(|stats| thrown.contains(&stats.to_lowercase()))
        })
        .map(|(number, row)| (row.item_id.clone(), number))
        .collect()
}

/// The player row of `VitalsBaseData` (M6-A spec section 9).
pub const DEFAULT_PLAYER_VITALS_ID: &str = "Player";
/// The player sword of `WeaponItemDefinitions`.
pub const DEFAULT_WEAPON_ID: &str = "SwordT1";
/// The `WeaponItemDefinitions` row of a player's bare hands (`BaseDamage` 175 in build
/// 25810808; the damage rows `Unarmed_Punch_Attack1` and on).
const UNARMED_WEAPON_ID: &str = "Unarmed";
/// The `RangedAttackProfile` of a weapon that fires spread shots.
const SPREAD_SHOT_PROFILE: &str = "Blunderbuss";
/// The end of the name of the slash twin of a damage row (`Damned_1H_Melee_Heavy_Slash` beside
/// `Damned_1H_Melee_Heavy`: 11 such pairs in the damage tables of build 25810808).
const SLASH_ROW_SUFFIX: &str = "_Slash";
/// The player's damage table: the unique id of the datasheet that the player slice names
/// (`slices/player.dynamicslice` refers to `datatables/javelindata_damagetable`, whose unique id
/// is `DamageTable`; build 25810808). A damage row id is unique within one table only.
pub const DEFAULT_PLAYER_DAMAGE_TABLE: &str = "DamageTable";
/// The separator of a damage row's `Affixes` cell.
const AFFIX_SEPARATOR: char = ',';
/// A block stability is a percentage.
const PERCENT: f64 = 100.0;
/// The `BalanceCategory` of the open-world PvP balance rows that adjust a weapon class
/// (`javelindata_pvpbalance_openworld`).
const PVP_BALANCE_ITEM_CLASS: &str = "ItemClass";
/// A `TRUE` cell of a text column (`LevelDisparityData` `AdjustPowerLevel`).
const TRUE_CELL: &str = "TRUE";

/// The config rows a `sim` needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombatRows {
    /// The player row of `VitalsBaseData`.
    pub player_vitals_id: String,
    /// The player weapon row of `WeaponItemDefinitions`.
    pub weapon_id: String,
    /// The unique id of the player's damage table, where its attack rows are.
    pub damage_table: String,
}

impl Default for CombatRows {
    fn default() -> Self {
        Self {
            player_vitals_id: DEFAULT_PLAYER_VITALS_ID.to_owned(),
            weapon_id: DEFAULT_WEAPON_ID.to_owned(),
            damage_table: DEFAULT_PLAYER_DAMAGE_TABLE.to_owned(),
        }
    }
}

/// The `VitalsModifierData` mods of one creature type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CategoryMods {
    /// Health multiplier.
    pub health: f64,
    /// Damage multiplier.
    pub damage: f64,
    /// `CategoryStaminaMod`: multiplies the guard's `StaminaBaseMax` and `StaminaInitial`
    /// ([`MobGuard::in_category`]).
    pub stamina: f64,
}

/// The vitals row cells that the first vitals state of a mob carries (Observed on the first
/// states of 3,792 retail prefabs of build 25810808).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CardVitals {
    /// `HealthBaseTickRate`: the state's `HealthTickRate` is its binary16 (0, or 500 as
    /// `0x5fd0`).
    pub health_tick_rate: f32,
    /// Its stamina; `None` for a row of `StaminaBaseMax` 0, whose mobs send none.
    pub stamina: Option<CardStamina>,
}

/// The stamina of a [`CardVitals`]: the row's cells without the category mod (Observed, all
/// 1,194 distinct ledgers, 2026-11-13: the cards of `Evil_Knight_Heavy_Named_DG_GreatCleave_00`,
/// 250 x `Dungeon+` 6, send 250 of 250 while their child 44 shows a guard of 1,500;
/// `FL_DG_FirstLight_01_Chameleon`, 500 x `Dungeon-` 2, sends 500 with 200 segments of 5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardStamina {
    /// `StaminaInitial`.
    pub initial: f32,
    /// `StaminaBaseMax`.
    pub max: f32,
    /// `StaminaBaseTickRate` (Observed: `0x4000`, 2, on the damned pistoleer's card, vitals id
    /// `0501e946`, beside a stamina of 50 of 50; the player's 40 is `0x5100`).
    pub tick_rate: f32,
}

impl CardVitals {
    /// The cells of `row`.
    fn of(row: &VitalsBaseData) -> Self {
        // Cells of a few thousand at most.
        let cell = |value: Option<i64>| value.unwrap_or_default() as f32;
        let max = cell(row.stamina_base_max);
        Self {
            health_tick_rate: cell(row.health_base_tick_rate),
            stamina: (max > 0.0).then(|| CardStamina {
                initial: cell(row.stamina_initial),
                max,
                tick_rate: cell(row.stamina_base_tick_rate),
            }),
        }
    }
}

/// ms in a second of a `DeathsDoorTime`.
const DOOR_MS_PER_S: f64 = 1_000.0;
/// the longest death's door that a mob goes to, s. the longest that ends by its time is 30
const LONGEST_DOOR_S: f64 = 60.0;
/// the rows with a door of hours whose end comes: a player pulls the azoth out of Isabella as she
/// lies there, and her last move kills her 18.25 s after its start (`Death_Interact_End`)
const ENDED_DOORS: [&str; 1] = ["Isabella_DG_ShatterMtn_Phase2_00"];

/// A mob type.
#[derive(Debug, Clone, PartialEq)]
pub struct MobType {
    /// Multiplies the level's base health (`HealthMod`).
    pub health_mod: f64,
    /// Multiplies that health again: the creature type's `CategoryHealthMod` (each product
    /// loses its fraction, as on the retail cards).
    pub category_health_mod: f64,
    /// Multiplies the level's base damage (`DamageMod`).
    pub damage_mod: f64,
    /// Multiplies that damage again: the creature type's `CategoryDamageMod` (each product
    /// loses its fraction, as the health: `nw_sim_core::combat::mob_base_hit`).
    pub category_damage_mod: f64,
    /// The creature type, for the vision offset.
    pub creature_type: Option<String>,
    /// Its guard, for a type that can block.
    pub guard: Option<MobGuard>,
    /// What its first vitals state carries of its row.
    pub card_vitals: CardVitals,
    /// Its `CharacterScale`: the size of its model against the slice's own ([`PLAIN_SCALE`]
    /// without one). 5,620 of the 7,408 rows of build 25810808 set another size (0.15 to 1.9).
    pub scale: f32,
    /// Its `DifficultyTierOverride`: the difficulty tier its trees read (the engine key
    /// `Difficulty_Tier`) over its slice's own, when its row sets one (3,711 of the rows of
    /// build 25810808 do).
    pub difficulty_tier: Option<u32>,
    /// Its `WKN*` cell less its `ABS*` cell of each damage type that has one of the two:
    /// (`DamageTypeData` `IntID`, share added to the hits of that type it takes). Observed on
    /// retail: a thrust hit on a row with `WKNThrust` 0.2 has 1.2 times the scale of a slash hit
    /// of the same weapon on the same mob (own captures of 2026-09-18 and 2026-11-30).
    pub taken_by_type: Vec<(u8, f64)>,
    /// Its `DeathsDoorTime`: the longest it stays at death's door; 0 without one.
    pub door_ms: u64,
}

/// a `DeathsDoorTime` of `seconds` of the row `vitals_id` in ms.
///
/// only a signal of the fight ends a door of hours (9,999 and 99,999 s), and the sim does not send
/// those of the two tigers of Ebonscale, the arms of a leviathan and Yonas. these die at health 0, or
/// nobody could end the fight
fn door_ms_of(vitals_id: &str, seconds: Option<f64>) -> u64 {
    let ends = ENDED_DOORS.contains(&vitals_id);
    let seconds = seconds.filter(|seconds| ends || *seconds <= LONGEST_DOOR_S);
    // whole seconds or parts of one: a u64 holds it
    seconds.map_or(0, |seconds| (seconds * DOOR_MS_PER_S) as u64)
}

impl MobType {
    /// A type without mods.
    pub const PLAIN: Self = Self {
        health_mod: PLAIN_MOD,
        category_health_mod: PLAIN_MOD,
        damage_mod: PLAIN_MOD,
        category_damage_mod: PLAIN_MOD,
        creature_type: None,
        guard: None,
        card_vitals: CardVitals {
            health_tick_rate: 0.0,
            stamina: None,
        },
        scale: PLAIN_SCALE,
        difficulty_tier: None,
        taken_by_type: Vec::new(),
        door_ms: 0,
    };

    /// The share of a hit of damage type `tag` (`DamageTypeData` `IntID`) the type takes: one
    /// plus its weakness less its absorption, at least 0 (`ABS*` 1 takes none of the hit, as
    /// the rows of the relics that only one type can hurt).
    pub fn taken_share(&self, tag: u8) -> f64 {
        let added: f64 = self
            .taken_by_type
            .iter()
            .filter(|(damage_type, _)| *damage_type == tag)
            .map(|(_, share)| share)
            .sum();
        (PLAIN_MOD + added).max(0.0)
    }
}

/// The (damage type `IntID`, `WKN*` less `ABS*`) of the damage types whose cells of `row` change
/// the hits it takes. Acid has no `WKN*` column; `ABSRangedDamage` is no damage type.
fn taken_by_type(row: &VitalsBaseData, damage_types: &HashMap<&str, u8>) -> Vec<(u8, f64)> {
    // A cell of a few whole points: f64 holds it.
    #[allow(clippy::cast_precision_loss, reason = "a cell of a few whole points")]
    let whole = |cell: i64| cell as f64;
    let absorbed = [
        row.abs_acid.map(whole),
        row.abs_arcane,
        row.abs_corruption,
        row.abs_fire,
        row.abs_ice,
        row.abs_lightning,
        row.abs_nature,
        row.abs_siege.map(whole),
        row.abs_slash,
        row.abs_standard,
        row.abs_strike,
        row.abs_thrust,
    ];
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
        row.wkn_standard.map(whole),
        row.wkn_strike,
        row.wkn_thrust,
    ];
    DAMAGE_TYPE_COLUMNS
        .iter()
        .zip(absorbed.into_iter().zip(weakness))
        .filter_map(|(name, (absorbed, weakness))| {
            let added = weakness.unwrap_or_default() - absorbed.unwrap_or_default();
            (added != 0.0).then_some((*damage_types.get(name)?, added))
        })
        .collect()
}

/// The `CharacterScale` of a row that sets none: the slice's own size.
pub const PLAIN_SCALE: f32 = 1.0;

/// The guard of a mob type that can block (`VitalsBaseData`; Observed in the rows of build
/// 25810808: the shield and guard pose kinds that retail showed blocking, `Damned_1H_Swordsman_*`,
/// `Lost_Knight_Tank_*`, `Dryad_Soldier_*`, `Invasion_Swordsman`, have `StaminaBaseMax` 50,
/// `StaminaBaseTickRate` 2, `StaminaTickDelay` 1 and `BlockDamageMitigation` 1; the boar has
/// `StaminaBaseMax` 1 and mitigation 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MobGuard {
    /// `StaminaBaseMax` times its category's `CategoryStaminaMod` (Observed: the
    /// `Evil_Knight_Mace_DG_GreatCleave01_00` row, max 50 and creature type `Dungeon` of mod 4,
    /// showed 40 guard segments of 5 points, 200, on its cards of the Empyrean Forge ledgers).
    pub stamina_max: f32,
    /// `StaminaInitial` times the same mod (the same cards started at 40 segments).
    pub stamina_initial: f32,
    /// Stamina back per second with no status effect: `StaminaBaseTickRate` per
    /// `StaminaTickDelay` seconds, a delay of 0 counting as 1 (Observed: the mob's ALC child 44,
    /// its stamina in segments of 5, rose one segment every 2.5 s with no hit between in the
    /// steps of the rows with 2 per 1 and of the `Inquisitor_Warden_*` rows with 2 per 0;
    /// the child 44 traces of five guards from a blocked hit to the next segment fit a smooth
    /// 2 per second, Playthrough_Part_01 interest 58 from 4040.47 s, interest 76 from 2390.95 s,
    /// interest 81 from 5575.78 s, Playthrough_Part_04 interest 62 from 97.61 s,
    /// Playthrough_Part_07 interest 110 from 1749.04 s). The category mod leaves it as it is (the
    /// `Dungeon` row above rose one segment every 2.5 s with no effect held).
    pub regen_per_s: f32,
    /// `BlockDamageMitigation`: the share of a blocked hit it stops (1: all; retail sent 3,315
    /// of 4,586 direct hits on a raised mob block as `Resisted` with 0 damage).
    pub mitigation: f32,
    /// Its vitals row's `VitalsCategories` hold `Beast` ([`MobGuard::in_vitals_categories`]):
    /// a beast's grit takes hits as a large body ([`GritBody::of`]).
    pub beast: bool,
}

/// The share of a blocked hit's block stamina (the attacker's weapon `BlockStaminaDamage` x the
/// attack row's `BlockStaminaDmgMod`) that a mob guard loses ([`MobGuard::blocked_loss`]).
/// **Inferred**, fitted: the child 44 traces of the five guards of [`MobGuard::regen_per_s`]
/// give 0.746 to 0.749 per point (hatchet lights 30 x 0.4: 8.95 to 8.99 lost per hit; sword
/// lights 36 x 0.4: 10.70 to 10.79; flail lights 39 x 0.4: about 11.8), 0.75 within the 0.05 s
/// the hit and state times of the ledgers can be off. The rows' `BlockStaminaCost` (0.8) is not
/// this share: the player row holds the same 0.8, and a player's block loses the hit's block
/// stamina with no such factor (`AttackRow::block_stamina`). A guard row of `BlockStaminaCost` 0
/// (the 29 `VitalsBaseData` guard rows such as `Evil_Knight_Heavy`, 250, and
/// `OR_Corrupted_Brute`, 1,000) takes the same share: **Inferred**, as no ledger lets it be
/// fitted (search 2026-11-13 over all 1,195 ledgers of `local-data/capture-index.tsv` with
/// `blighted-emu-tools` `scratch-work/guardshow` `zerocost` and `cardline`: 140 cards of 13
/// such rows in 31 ledgers). Only `Sand_Elemental_Heavy_Sandworm` (20,000, `Raid20+`) raised
/// a block, in 10 cards of `WURM-41815e8e778735be`; its bar (ALC child 44) is full at 254 and
/// falls to 0 at the guard break (interest 43: 0 at 1068.79 s, the block down at 1069.02 s),
/// but the own player's hits on it (interest 45: four at 140.39 to 140.90 s) fall inside one
/// bar step, and the other raid players' hits send this client no `DamageDealt`. The other
/// rows' mobs never raised a block; their bar still falls under unblocked hits and fills to
/// full about 2 s after 0 (Observed, `EXP-Empyrian-Forge-M1` interest 91,
/// `Evil_Knight_Heavy_Named_DG_GreatCleave_01`: 0 at 279.45 s, 254 at 281.35 s), which is not
/// this rule.
pub const MOB_GUARD_STAMINA_SHARE: f32 = 0.75;
/// A guard needs more stamina than this to block at all (the boar's `StaminaBaseMax` 1).
const MIN_GUARD_STAMINA: f32 = 1.0;
/// The share of a hit's stagger (the attacker's weapon `BaseStaggerDamage` x the attack row's
/// `StaggerDmgModifier`, [`AttackRow::stagger`]) that a mob whose grit is on loses from its
/// stamina ([`MobGuard::grit_loss`]). **Inferred**, fitted over the own direct unblocked hits of
/// all 1,195 ledgers of `local-data/capture-index.tsv` on cards of slices whose grit is their
/// stamina (`blighted-emu-tools` `scratch-work/guardshow` `hitdrop3`, 2026-11-13): great sword
/// heavies (60 x 1.85 = 111) took 19 segments of 5 (95) from the dungeon corruption heavies of
/// `EXP-The-Depths` (14 hits) and 16 segments of 1,500 / 254 (94.5) from the Mute Seraph (67 of
/// 70 heavies), charged spear heavies (46 x 2.4 = 110.4) 18 to 19 segments (93) from the
/// Ebonscale dynasty heavies, and the hatchet, sword and bow lights (30 to 38 x 0.4) 2 to 3
/// segments; 0.85 fits each within one segment. The 14 to 15 segments (72) the same heavies
/// took from brutes and bears are the large body share ([`LARGE_BODY_GRIT_SHARE`]); the
/// slices' `m_defaultStaggerResistRating` (0, 10, 20) did not change the loss.
pub const GRIT_STAMINA_SHARE: f32 = 0.85;
/// The share of [`GRIT_STAMINA_SHARE`] that the grit of a large body takes ([`GritBody::Large`]).
/// **Inferred**, fitted (2026-11-13, `blighted-emu-tools` `scratch-work/guardshow` `gritclip`
/// over the 1,194 retail ledgers of `local-data/capture-index.tsv`, 41,648 own direct hits):
/// of the own unblocked great sword heavies (60 x 1.85) and charged spear heavies (46 x 2.4)
/// with a known drawn weapon, 508 lowered a grit stamina bar by the full share or by 0.75 of
/// it (great sword 94 against 71 points, spear 94 against 70); 5 of them fell while the mob's
/// `r_Stagger` played (its `AI_Staggered_Tracker` `StaminaRate` -100 drains the bar then) and
/// are left out. Of the 503 others, 490 fit the rule of [`GritBody::of`]: 316 at 0.75 (bears,
/// alligators, dragons, chameleons, mammoths, ogres, cyclops, tendrils, Anubian, invasion and
/// withered brutes, the bog monster, the remnant, and the elk and werewolf lords through
/// `Beast`) and 174 full (Seraph bosses, corruption, dynasty and sand elemental heavies,
/// Anubian Horus). Not fitted: 2 heavies on `CK_Undead_Pirate_Brute_Named_10WS06b` (one
/// ledger) took the full share though its slice holds the list (its `GritComponent` fields are
/// those of `undead_brute`, which took 0.75), and 1 on `Inquisitor_Warden_Named_17DW01_20332`
/// took 0.75 with neither; 10 hit cards of the Crassus encounter (`CorruptedLegion_Cyclops_*
/// _Crassus_Minion`, `Legion_GeneralCrassus`) whose slice the probe did not know. No data
/// field sets the share: no `AbilityData` row holds 0.25 or 0.75 of `StaggerDamage`, the
/// client has no take-grit math, and the server's is not in Server.pak (Unknown).
pub const LARGE_BODY_GRIT_SHARE: f32 = 0.75;
/// The share of a body that takes all of [`GRIT_STAMINA_SHARE`].
const FULL_BODY_GRIT_SHARE: f32 = 1.0;
/// The `VitalsCategories` entry of the beasts ([`MobGuard::in_vitals_categories`]).
const BEAST_VITALS_CATEGORY: &str = "Beast";
/// Between the entries of a `VitalsCategories` cell.
const VITALS_CATEGORY_SEPARATOR: char = ',';

/// How a mob's grit takes a hit's stagger ([`MobGuard::grit_loss`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GritBody {
    /// Humanoid heavies and Seraphim: all of [`GRIT_STAMINA_SHARE`].
    Standard,
    /// Beasts and big bodies: [`LARGE_BODY_GRIT_SHARE`] of it.
    Large,
}

impl GritBody {
    /// The body of a mob whose slice holds the FX list `fxscriptlist_npc_statuseffects_large`
    /// (`large_status_effects_fx`, the `FxScriptComponent` of 248 slices) or whose vitals row
    /// is a `Beast` (`beast`): [`GritBody::Large`]; else [`GritBody::Standard`]. **Inferred**,
    /// the best fit of [`LARGE_BODY_GRIT_SHARE`]: the list alone misses the elk and the werewolf
    /// lords (`fxscriptlist_npc_statuseffects`, `Beast`), `Beast` alone misses the brutes, ogres,
    /// cyclops, tendrils and the remnant (the list, no `Beast`); the vitals cells
    /// `CharacterScale`, `CreatureType`, `Family`, `PhysicalMitigation`, the slice
    /// `GritComponent` fields and the initial status effects each split a group.
    pub fn of(large_status_effects_fx: bool, beast: bool) -> Self {
        if large_status_effects_fx || beast {
            Self::Large
        } else {
            Self::Standard
        }
    }

    /// The share of [`GRIT_STAMINA_SHARE`] its grit takes.
    pub fn share(self) -> f32 {
        match self {
            Self::Standard => FULL_BODY_GRIT_SHARE,
            Self::Large => LARGE_BODY_GRIT_SHARE,
        }
    }
}

impl MobGuard {
    /// The guard of the vitals cells (max, initial, tick rate, tick delay) and
    /// `BlockDamageMitigation`; `None` for a type whose stamina is too small. A type whose block
    /// stops nothing (`BlockDamageMitigation` 0: the bears, brutes and heavies) still has the
    /// stamina its grit takes hits from ([`MobGuard::blocks`]).
    pub fn of(
        (max, initial, tick_rate, tick_delay): (i64, i64, i64, i64),
        mitigation: i64,
    ) -> Option<Self> {
        // Stamina cells of a few dozen points.
        let stamina_max = max as f32;
        let delay = (tick_delay as f32).max(1.0);
        let stamina_initial = (initial as f32).clamp(0.0, stamina_max);
        (stamina_max > MIN_GUARD_STAMINA).then(|| Self {
            stamina_max,
            stamina_initial,
            regen_per_s: tick_rate as f32 / delay,
            // `BlockDamageMitigation` is 0 or 1 in every row.
            mitigation: (mitigation as f32).clamp(0.0, 1.0),
            beast: false,
        })
    }

    /// The guard of a mob whose vitals row has the `VitalsCategories` list `categories`
    /// (comma separated, Observed: `Elk_Motherwell_Stag,Hostile,Beast,Elemental,Elk,AngryEarth`):
    /// [`MobGuard::beast`] when one of them is `Beast`.
    #[must_use]
    pub fn in_vitals_categories(self, categories: Option<&str>) -> Self {
        Self {
            beast: categories.is_some_and(|categories| {
                categories
                    .split(VITALS_CATEGORY_SEPARATOR)
                    .any(|category| category.trim() == BEAST_VITALS_CATEGORY)
            }),
            ..self
        }
    }

    /// How its grit takes hits on a mob whose slice holds the large status effect FX list when
    /// `large_status_effects_fx` ([`GritBody::of`]).
    pub fn grit_body(&self, large_status_effects_fx: bool) -> GritBody {
        GritBody::of(large_status_effects_fx, self.beast)
    }

    /// The guard of a mob whose category has `CategoryStaminaMod` `stamina_mod`: its max and
    /// initial stamina times the mod (its row's cells stay as they are).
    #[must_use]
    pub fn in_category(self, stamina_mod: f64) -> Self {
        // A mod of a few units.
        let scale = stamina_mod as f32;
        Self {
            stamina_max: self.stamina_max * scale,
            stamina_initial: self.stamina_initial * scale,
            ..self
        }
    }

    /// The stamina a blocked hit of block stamina `block_stamina` takes from the guard
    /// ([`MOB_GUARD_STAMINA_SHARE`]).
    pub fn blocked_loss(block_stamina: f32) -> f32 {
        block_stamina * MOB_GUARD_STAMINA_SHARE
    }

    /// Its block stops some of a hit (`BlockDamageMitigation` above 0): only such a guard is
    /// raised against hits.
    pub fn blocks(&self) -> bool {
        self.mitigation > 0.0
    }

    /// The stamina a hit of stagger `stagger` takes from a mob of body `body` whose grit is on,
    /// while its status effects take `reduction` of it off (`StaggerDamageReduction`, at most
    /// all): [`GRIT_STAMINA_SHARE`] of the rest, times the body's share ([`GritBody::share`]).
    pub fn grit_loss(stagger: f32, reduction: f32, body: GritBody) -> f32 {
        stagger * GRIT_STAMINA_SHARE * body.share() * (1.0 - reduction).max(0.0)
    }

    /// Its stamina back per second while its holder's status effects hold `stamina_rate` in sum
    /// (`StaminaRate`): the plain regen times `1 + stamina_rate`, at least 0 (Observed: the
    /// `Inquisitor_Warden_*` cards rose one segment every 0.4 s, 2 x (1 + 5) per second, in 54
    /// steps, each while they held `AI_Staggered_StaggerDamageResist` (`StaminaRate` 5, 10 s);
    /// the `Evil_Knight_Mace_*` cards rose so in 364 steps, 268 of them within 15 s of an
    /// `AI_EvilKnight_Rally` (`StaminaRate` 5, `BaseDuration` 15) on their list and the others
    /// after their own `Attack_Rally`, which leaves no add on the caster's list (Arvaysa
    /// empyrean M1 run 4 interest 34: `Attack_Rally` at 59.86 s and 91.39 s, 0.4 s steps from
    /// 61.19 s and from 91.99 s to 107.43 s, 2.5 s steps from 107.72 s); no step of 2.5 s fell
    /// while one of those effects was held, over the 68 dungeon and Catacomb ledgers).
    pub fn regen_with(&self, stamina_rate: f32) -> f32 {
        self.regen_per_s * (1.0 + stamina_rate).max(0.0)
    }
}

/// One level of `VitalsLevelData`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelRow {
    /// Base max health.
    pub base_max_health: f64,
    /// Base damage of one hit.
    pub base_damage: f64,
    /// Physical armor rating of a mob of this level.
    pub physical_armor_rating: f64,
    /// Elemental armor rating of a mob of this level.
    pub elemental_armor_rating: f64,
    /// `GearScore`: the gear score of a mob of this level, against which a player's armor
    /// mitigates its hits.
    pub gear_score: u32,
}

/// The armor of an armor item (`ArmorItemDefinitions`) or of a shield (the same columns of
/// `WeaponItemDefinitions`, as `1hShieldAT2`: 0.25 of a set, set scales 0.055): its share of a full set's rating and the
/// scale of each kind (the set's physical and elemental scale factors).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArmorRow {
    /// `ArmorRatingScaleFactor`: the item's share of a full set (the five heavy starter pieces:
    /// head 0.15, chest 0.35, hands 0.15, legs 0.2, feet 0.15).
    pub rating_share: f64,
    /// `PhysicalArmorSetScaleFactor`.
    pub physical_scale: f64,
    /// `ElementalArmorSetScaleFactor`.
    pub elemental_scale: f64,
}

/// Milliseconds per second.
const MS_PER_SECOND: f64 = 1_000.0;

/// The `Scaling*` cells `cells` (attribute id, cell) of a weapon row, by attribute id; an empty
/// cell is 0.
fn weapon_scaling(cells: [(u32, Option<f64>); 4]) -> [f64; ATTRIBUTE_COUNT] {
    let mut scaling = [0.0; ATTRIBUTE_COUNT];
    for (attribute, cell) in cells {
        scaling[attribute as usize] = cell.unwrap_or(0.0);
    }
    scaling
}

/// The player weapon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponRow {
    /// Base damage.
    pub base_damage: f64,
    /// Crit chance, 0 to 1.
    pub crit_chance: f64,
    /// Crit damage multiplier.
    pub crit_multiplier: f64,
    /// `ScalingStrength`, `ScalingDexterity`, `ScalingIntelligence` and `ScalingFocus`, by
    /// attribute id ([`crate::character_points::ATTRIBUTE_NAMES`]; Constitution scales no
    /// weapon): the share of its damage each point of the attribute's `ModifierValueSum` adds
    /// ([`crate::attribute_damage`]).
    pub scaling: [f64; ATTRIBUTE_COUNT],
    /// It fires spread shots (a blunderbuss): its attacks come as 2719 requests.
    pub spread_shot: bool,
    /// The shots it holds when loaded (`MaxLoadedAmmo`; the blunderbuss 2, melee weapons 0).
    pub max_loaded_ammo: u8,
    /// How long it takes to load again (`AutoReloadAmmoSeconds`; the blunderbuss 1.46 s).
    pub reload_ms: u64,
    /// The key of its stance: its `MannequinTag` ([`crate::player_attacks::stance_key`]).
    pub stance: u32,
    /// `BlockStaminaDamage`: the stamina its hits take from a blocker, before the attack's mod.
    pub block_stamina_damage: f64,
    /// `BlockStability`: the share (percent) of a blocked hit's stamina it takes off.
    pub block_stability: f64,
    /// How it blocks a projectile; `None` without `CanBlockRanged`: a projectile passes its
    /// block.
    pub ranged_block: Option<RangedBlock>,
    /// `BaseStaggerDamage`: the grit its hits take from a target whose grit is on, before the
    /// attack's `StaggerDmgModifier` ([`AttackRow::stagger`]); 0 for an empty cell.
    pub stagger_damage: f64,
    /// the `DamageModifier` of the ammo it shoots with none in its slot (`DefaultArrow`,
    /// `DefaultShot`), on each of its normal shots; 1 for a weapon that shoots no ammo item.
    /// Observed (retail captures of build 25810808; no player there holds an ammo item): the
    /// bow's row `BowAttack1` of 1.0 hits for 1.2, and a musket's crit adds 0.3 x 1.2. A
    /// blunderbuss pellet of 0.19 hits for 0.205 and 0.239: 0.19 x 1.2, by 0.90 (the share the
    /// same player's greatsword hits have there) and by 1.05 (that share and the crit's 0.15)
    pub shot_damage: f64,
}

/// How a weapon with `CanBlockRanged` blocks a projectile (build 25810808: shields 0 and 1,
/// swords 0.5 and 0.5, great axes 0.3 and 0.7).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangedBlock {
    /// `RangedBlockHealthDamageScaling`: the share of the hit's health that passes the block
    /// (Inferred: 0 without the cell, as on the shields that have one).
    pub health_scale: f64,
    /// `RangedBlockStaminaDamageScaling`: the share of the block's stamina the hit takes
    /// (Inferred: 1 without the cell).
    pub stamina_scale: f64,
}

/// the ammo item of an `AmmoType` that needs no item in the slot: this, then the type
const DEFAULT_AMMO: &str = "Default";

/// the factor of the default ammo of `ammo_type` among `ammo_damage` (each ammo item's
/// `DamageModifier`)
fn default_ammo_damage(ammo_damage: &[(String, f64)], ammo_type: Option<&str>) -> f64 {
    ammo_type
        .map(|kind| format!("{DEFAULT_AMMO}{kind}"))
        .and_then(|ammo| {
            ammo_damage
                .iter()
                .find(|(id, _)| id.eq_ignore_ascii_case(&ammo))
        })
        .map_or(PLAIN_MOD, |(_, factor)| *factor)
}

/// The health share of a ranged block without `RangedBlockHealthDamageScaling`.
const RANGED_BLOCK_HEALTH: f64 = 0.0;
/// The stamina share of a ranged block without `RangedBlockStaminaDamageScaling`.
const RANGED_BLOCK_STAMINA: f64 = 1.0;

/// A consumable that heals: a potion.
#[derive(Debug, Clone, PartialEq)]
pub struct HealingConsumable {
    /// `ConsumableItemDefinitions.CooldownDuration`, in seconds.
    pub cooldown_s: u32,
    /// `CooldownId`: consumables of one id share the cooldown.
    pub cooldown_id: String,
    /// The heal of its status effect (`StatusEffectData.Health`).
    pub health: f64,
    /// Its share of max health (`HealthModifierPercent`).
    pub health_share: f64,
    /// Its `MannequinTag`: the item use it plays (`Potion`); empty for none.
    pub use_tag: String,
    /// The CRC-32 of the lowercase id of its healing status effect: the visual script its use
    /// plays (608; retail `PotionHealT5` for a `PotionHealthT5`, 5,234 times).
    pub script: u32,
}

/// One row of `ConsumableItemDefinitions` that has a cooldown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumableRow {
    /// `ConsumableID`.
    pub id: String,
    /// `CooldownDuration`, seconds.
    pub cooldown_s: u32,
    /// `CooldownId`.
    pub cooldown_id: String,
    /// `AddStatusEffects`.
    pub status_effects: String,
    /// `MannequinTag`; empty for none.
    pub use_tag: String,
}

/// The extra damage of an affix (`AffixStatData`) of an attack or of an effect its attacker
/// holds: its share of the hit and its type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AffixDamage {
    /// `DamagePercentage`, 0 to 1.
    pub share: f64,
    /// The `IntID` of its `DamageType` in `DamageTypeData`.
    pub damage_type: u8,
    /// The category of its `DamageType`.
    pub category: DamageCategory,
    /// `IsAdditiveDamage`: it comes on top of the hit, else it takes its share from it.
    pub additive: bool,
}

/// The affix rows with damage (`AffixStatData`) by lower-case `StatusID`: a damage row names one
/// in another case (`AI_LIghtningDMG_75`), and retail applies it.
fn affix_damages(
    tables: &Tables,
    damage_types: &HashMap<&str, u8>,
    categories: &HashMap<&str, DamageCategory>,
) -> HashMap<String, AffixDamage> {
    tables
        .affix_stat_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let damage_type = row.damage_type.as_deref()?;
            Some((
                row.status_id.to_lowercase(),
                AffixDamage {
                    share: row.damage_percentage?,
                    damage_type: *damage_types.get(damage_type)?,
                    category: categories.get(damage_type).copied().unwrap_or_default(),
                    additive: row.is_additive_damage == Some(true),
                },
            ))
        })
        .collect()
}

/// what a perk takes off the hits on its wearer (`ABS*` of its affix: the ward gems)
#[derive(Debug, Clone, PartialEq)]
pub struct PerkWard {
    /// `PerkID`
    pub perk: String,
    /// `ScalingPerGearScore`
    pub scale: GearScoreScale,
    /// (damage type `IntID`, share taken off)
    pub absorbed: Vec<(u8, f64)>,
    /// `OnlyInOpenWorld`: it gives nothing in an instance
    pub only_in_open_world: bool,
}

/// the perks of `tables` whose affix has `ABS*` cells
fn perk_wards(tables: &Tables, damage_types: &HashMap<&str, u8>) -> Vec<PerkWard> {
    let absorbed: HashMap<String, Vec<(u8, f64)>> = tables
        .affix_stat_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| {
            (
                row.status_id.to_lowercase(),
                absorbed_by_type(row, damage_types),
            )
        })
        .filter(|(_, absorbed)| !absorbed.is_empty())
        .collect();
    tables
        .perk_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let affix = row.affix.as_deref()?.trim().to_lowercase();
            Some(PerkWard {
                perk: row.perk_id.clone(),
                scale: GearScoreScale::of_cell(row.scaling_per_gear_score.as_deref()),
                absorbed: absorbed.get(&affix)?.clone(),
                only_in_open_world: row.only_in_open_world.unwrap_or(false),
            })
        })
        .collect()
}

/// the (damage type `IntID`, `ABS*`) of the filled cells of `row`
fn absorbed_by_type(row: &AffixStatData, damage_types: &HashMap<&str, u8>) -> Vec<(u8, f64)> {
    let cells = [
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
    DAMAGE_TYPE_COLUMNS
        .iter()
        .zip(cells)
        .filter_map(|(name, cell)| Some((*damage_types.get(name)?, cell.filter(|it| *it != 0.0)?)))
        .collect()
}

/// The first affix with damage that the list cell `cell` names.
fn affix_of(affixes: &HashMap<String, AffixDamage>, cell: Option<&str>) -> Option<AffixDamage> {
    cell?
        .split(AFFIX_SEPARATOR)
        .find_map(|affix| affixes.get(&affix.trim().to_lowercase()).copied())
}

/// The `Category` of a `DamageTypeData` row: which armor takes a hit of the type off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DamageCategory {
    /// `True` (`True`, `Falling`, `Brimstone`): no armor.
    True,
    /// `Physical` (`Standard`, `Slash`, `Thrust`, `Strike`, `PhysFire`, `Siege`).
    #[default]
    Physical,
    /// `Elemental` (`Arcane`, `Fire`, `Lightning`, `Corruption`, `Ice`, `Nature`, `Acid`).
    Elemental,
}

impl DamageCategory {
    /// The category of each damage type of `tables`, by its `TypeID`.
    pub(crate) fn by_type(tables: &Tables) -> HashMap<&str, Self> {
        tables
            .damage_type_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| (row.type_id.as_str(), Self::of(&row.category)))
            .collect()
    }

    /// The category of a `Category` cell.
    pub(crate) fn of(cell: &str) -> Self {
        match cell {
            "True" => Self::True,
            "Elemental" => Self::Elemental,
            _ => Self::Physical,
        }
    }
}

/// One attack of `DamageData`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttackRow {
    /// Its row id.
    pub damage_id: String,
    /// Damage coefficient.
    pub coefficient: f64,
    /// `AddDmg`, the points it adds to a hit; 0 for an empty cell. only a mob's hit on itself takes
    /// them: retail Isabella lost her last 1,557,129 health to one `Kill_Self`
    pub added_damage: f64,
    /// Whether it can crit (an empty cell allows it).
    pub can_crit: bool,
    /// Threat it adds besides its damage.
    pub threat: u64,
    /// The `IntID` of its `DamageType` in `DamageTypeData`, when the row names a known one.
    pub damage_type: Option<u8>,
    /// The unique id of its table.
    pub table: String,
    /// `BlockStaminaDmgMod`: multiplies the attacker weapon's `BlockStaminaDamage` when a blocker
    /// takes the hit; 0 without a number.
    pub block_stamina_mod: f64,
    /// Whether a block stops it: not `Unblockable` and not `CanBeBlocked` false.
    pub blockable: bool,
    /// `IsRanged`: a block takes it with the blocking weapon's [`RangedBlock`].
    pub ranged: bool,
    /// The `Category` of its damage type (physical when the row names none).
    pub category: DamageCategory,
    /// The extra damage of its first affix with one (`Affixes`, `AffixStatData`).
    pub affix: Option<AffixDamage>,
    /// A hit of it from behind the target is a crit (not `NoBackstab`; Observed: 510 of 560
    /// retail melee hits that could crit from behind a mob were crits, 857 of 3,772 from its
    /// front, 160 open world ledgers).
    pub backstab: bool,
    /// A ranged hit of it on the head is a head shot (not `NoHeadshot`).
    pub headshot: bool,
    /// The heart rune charge points its hit gives: to the attacker (`AttackRuneCharge`,
    /// `AttackBlockedRuneCharge` when blocked) and to the target (`HitRuneCharge`,
    /// `HitBlockedRuneCharge`); 0 without a number.
    pub rune_charge: RuneChargeRow,
    /// `PowerLevel`: how hard its hit shakes a player (the reaction table's levels); 0 for an
    /// empty cell. Observed (client `FUN_14692b9a0`): the client reads each power column as a
    /// pair, the base column and its `_AI` twin, and a creature's hit on a player takes the base
    /// column (the tutorial: `Damned_1H_Melee_*` rows of level 0 gave no reaction, the club and
    /// axe rows of levels 1 to 3 did).
    pub power_level: u32,
    /// `HitStun`: how long its hit stuns a player it shakes, in frames of 1/30 s
    /// ([`crate::player_attacks::ReactionEntry::stun_ms`]); 0 for an empty cell. A creature's
    /// hit takes the base column, as the power level.
    pub hit_stun: u32,
    /// How long its hit stuns a creature it shakes, in frames of 1/30 s
    /// ([`creature_hit_stun`]). Observed (plain boar ALC states of 7 retail ledgers, 121
    /// reactions with no hit during them): after 5 to 6 scope ticks at its own speed, the
    /// `r_R2_F` entry (25 ticks) takes a speed that ends it 15, 18, 20, 22, 25 or 28 frames
    /// after it started (14, 55, 30, 11, 9 and 2 times), the `HitStun_AI` cells of the player
    /// table; the same attacker sequence (own ALC child 15) gave the same length in every
    /// ledger.
    pub creature_hit_stun: u32,
    /// What its hit does to a creature.
    pub creature: CreatureHit,
    /// `StaggerDmgModifier`: multiplies the attacker weapon's `BaseStaggerDamage` when it hits a
    /// target whose grit is on; 0 without a number (Observed cells: `0` to `40`, one bad
    /// `0.0.5`).
    pub stagger_mod: f64,
    /// `StunBreakoutIncrement`: what its hit adds to the reaction count of a player it shakes
    /// (Inferred from the name and `IfCanBreakReaction StunToBreakout`; Observed cells 0, 0.1,
    /// 0.25, 0.5 and 1); 0 for an empty cell. A creature's hit takes the base column, as the
    /// power level.
    pub stun_breakout: f64,
    /// `ForceAttackToHit`: its hit is forced.
    pub forced: bool,
    /// `IgnoreInvulnerable` (727 rows): its hit lands on a target that takes no hits. retail: 14
    /// of 58,638 direct hits came in a dodge, each of a creature with such rows
    pub ignores_shields: bool,
    /// How its hit moves its target ([`ImpactRow`]).
    pub impact: ImpactRow,
    /// `ThreatMultiplier`: multiplies the threat of its hit; 1 for an empty cell.
    pub threat_multiplier: f64,
    /// How its hit taunts a mob, for a taunt (`IsTaunt`: 76 rows).
    pub taunt: Option<TauntRow>,
}

/// How a hit of a taunt row of `DamageData` taunts a mob, for a player whose taunts are active
/// (`EnableTaunt`; the tip: "Socket a Carnelian Gem into a weapon to unlock Taunts on some
/// abilities").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TauntRow {
    /// How long the mob is taunted (`TauntDuration`).
    pub duration_ms: u64,
    /// The threat the attacker has at least after it (`TauntMinimumThreatValue`).
    pub least_threat: u64,
    /// The share by which that threat is above the highest of the others
    /// (`TauntThreatBoostPercentage`; Inferred from the name).
    pub boost: f64,
}

impl TauntRow {
    fn of(row: &DamageData) -> Option<Self> {
        (row.is_taunt == Some(true)).then(|| Self {
            // A few seconds.
            duration_ms: (row.taunt_duration.unwrap_or_default().max(0.0) * MS_PER_SECOND).round()
                as u64,
            least_threat: row
                .taunt_minimum_threat_value
                .and_then(|threat| u64::try_from(threat).ok())
                .unwrap_or_default(),
            boost: row.taunt_threat_boost_percentage.unwrap_or_default(),
        })
    }
}

/// How a damage row's attack counts for a creature's reaction (`AttackType`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HitKind {
    /// `Light`.
    Light,
    /// `Heavy`.
    Heavy,
    /// `Ability`.
    Ability,
    /// Every other cell (`Magic`, `Heartgem`) and an empty one.
    #[default]
    Other,
}

impl HitKind {
    /// The kind of the `AttackType` cell `cell`.
    fn of(cell: Option<&str>) -> Self {
        match cell {
            Some("Light") => Self::Light,
            Some("Heavy") => Self::Heavy,
            Some("Ability") => Self::Ability,
            _ => Self::Other,
        }
    }
}

/// What a damage row does to a creature: each cell is the `_AI` one, else the base one (the pair
/// rule of [`AttackRow::power_level`]).
///
/// Observed (retail, a reeling mob's way along the hit in 0.8 s, median, single hits of one known
/// row): cell 1.5 1.17 m (2,830 hits), 1.25 1.12 m (44), 1.0 0.82 m (108), 0.5 0.41 m (99), 0
/// 0.00 m (92); 5,656 hits without a reaction 0.00 m.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CreatureHit {
    /// Its kind.
    pub kind: HitKind,
    /// `PowerLevel_AI` and `BlockPowerLevel_AI` ([`Self::power_level`]).
    power_level: u32,
    blocked_power_level: u32,
    /// `NoReaction`: it starts no full-body reaction.
    pub no_reaction: bool,
    /// `StunBreakoutIncrement_AI`: what a reaction to it adds to the creature's
    /// `Chained_Reaction_Count`. Observed (retail, chains of one weapon on solo creatures, whose
    /// limiter starts at 3): a hatchet's light attacks (0.75) reeled a fourth time in 74 of 74
    /// chains and a fifth in 3 of 42, a great sword's heavy ones (1.0) a fourth in 6 of 72, a
    /// great axe's (1.5) a third in 0 of 6.
    pub breakout: f64,
    /// `ImpactDistanceY_AI`, `BlockImpactDistanceY_AI` and `CritImpactDistanceY_AI`: the push
    /// along the hit's way, m.
    push_m: f64,
    blocked_push_m: f64,
    crit_push_m: f64,
    /// `ImpactDecayRate`, `BlockImpactDecayRate` and `CritImpactDecayRate` (every `_AI` decay
    /// cell of build 25810808 is empty).
    decay: f64,
    blocked_decay: f64,
    crit_decay: f64,
}

impl CreatureHit {
    /// The cells of `row`.
    pub fn of_row(row: &DamageData) -> Self {
        let either = |ai: Option<f64>, base: Option<f64>| ai.or(base).unwrap_or_default();
        let level = |ai: Option<i64>, base: Option<i64>| {
            ai.or(base)
                .and_then(|level| u32::try_from(level).ok())
                .unwrap_or_default()
        };
        Self {
            kind: HitKind::of(row.attack_type.as_deref()),
            power_level: level(row.power_level_ai, row.power_level),
            blocked_power_level: level(row.block_power_level_ai, row.block_power_level),
            no_reaction: row.no_reaction == Some(true),
            breakout: row
                .stun_breakout_increment_ai
                .or(row.stun_breakout_increment)
                .unwrap_or(EMPTY_BREAKOUT),
            push_m: either(row.impact_distance_y_ai, row.impact_distance_y),
            blocked_push_m: either(row.block_impact_distance_y_ai, row.block_impact_distance_y),
            crit_push_m: either(row.crit_impact_distance_y_ai, row.crit_impact_distance_y),
            decay: row.impact_decay_rate.unwrap_or_default(),
            blocked_decay: row.block_impact_decay_rate.unwrap_or_default(),
            crit_decay: row.crit_impact_decay_rate.unwrap_or_default(),
        }
    }

    /// The power level of a hit that was `blocked` or not (Observed: 11 of 11 blocked shield bashes
    /// and rushes, level 3 and blocked 2, played the creature's `r_B2`).
    pub const fn power_level(&self, blocked: bool) -> u32 {
        if blocked {
            self.blocked_power_level
        } else {
            self.power_level
        }
    }

    /// The push, m, and its decay of a hit that was `blocked` or a `crit`
    /// ([`ImpactRow::of_hit`]).
    pub const fn push(&self, blocked: bool, crit: bool) -> (f64, f64) {
        if crit {
            (self.crit_push_m, self.crit_decay)
        } else if blocked {
            (self.blocked_push_m, self.blocked_decay)
        } else {
            (self.push_m, self.decay)
        }
    }
}

/// How a hit of a `DamageData` row moves and stuns the player it hits, by the hit's outcome, and
/// how far it pulls a mob.
///
/// Observed (the damage tables of build 25810808): the cells are metres, and a negative
/// `ImpactDistanceY` is toward the attacker. The great axe's Reap pull rows hold -2, -4 and -6
/// (`GreatAxe_JudgementsReach_Pull`, `_upgrade`, `_upgrade2`) for pull capsules of its fragment
/// 2.7 to 3.0 m, 4.2 to 4.5 m and 5.8 to 6.1 m ahead: each pull ends about a metre or less in
/// front of the attacker. The brute's `Attack_Pull_1` to `Attack_Pull_8` step -1, -3 ... -17, one
/// row for each 2 m of distance, and their block cells are 0: a blocked hit of them does not
/// pull. Observed (`FUN_1448a1e70`, `ReactionMotion::OnUpdate`): the client moves a player by the
/// push over its reaction, the more of it the longer the reaction plays.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ImpactRow {
    /// Its place in its table: how the client names the row (`damageTableRow`).
    pub index: u16,
    /// A plain hit's.
    pub hit: Impact,
    /// A blocked hit's.
    pub blocked: Impact,
    /// A crit's.
    pub crit: Impact,
    /// `NoReaction`: a player plays no reaction to it.
    pub no_reaction: bool,
}

/// How a hit moves and stuns its target.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Impact {
    /// The push, metres: to the right of the hit's way, along it and up (`ImpactDistanceX`, `Y`
    /// and `Z`); 0 for an empty cell.
    pub push_m: [f64; 3],
    /// How the push fades (`ImpactDecayRate`); 0 for an empty cell, as the client reads it
    /// (`FUN_14677e190`).
    pub decay: f64,
    /// `HitStun`, frames of 1/30 s; 0 for an empty cell.
    pub stun: u32,
}

impl Impact {
    /// How far it pulls its target toward the attacker, metres; 0 for a push.
    pub fn pull_m(&self) -> f64 {
        let [_, along_m, _] = self.push_m;
        (-along_m).max(0.0)
    }

    /// The impact of a row's cells of one outcome.
    fn of_cells(push_m: [Option<f64>; 3], decay: Option<f64>, stun: Option<i64>) -> Self {
        Self {
            push_m: push_m.map(Option::unwrap_or_default),
            decay: decay.unwrap_or_default(),
            stun: stun
                .and_then(|frames| u32::try_from(frames).ok())
                .unwrap_or(0),
        }
    }
}

impl ImpactRow {
    /// The impacts of row `row`, the `index`th of its table.
    fn of_row(index: usize, row: &DamageData) -> Self {
        Self {
            // The client's own row number has 16 bits.
            index: u16::try_from(index).unwrap_or(u16::MAX),
            hit: Impact::of_cells(
                [
                    row.impact_distance_x,
                    row.impact_distance_y,
                    row.impact_distance_z,
                ],
                row.impact_decay_rate,
                row.hit_stun,
            ),
            blocked: Impact::of_cells(
                [
                    row.block_impact_distance_x,
                    row.block_impact_distance_y,
                    row.block_impact_distance_z,
                ],
                row.block_impact_decay_rate,
                row.block_hit_stun,
            ),
            crit: Impact::of_cells(
                [
                    row.crit_impact_distance_x,
                    row.crit_impact_distance_y,
                    row.crit_impact_distance_z,
                ],
                row.crit_impact_decay_rate,
                row.crit_hit_stun,
            ),
            no_reaction: row.no_reaction == Some(true),
        }
    }

    /// The impact of a hit that was `blocked` or a `crit`: the client takes a crit's cells over
    /// a blocked hit's (`FUN_14683ebe0`).
    pub fn of_hit(&self, blocked: bool, crit: bool) -> Impact {
        if crit {
            self.crit
        } else if blocked {
            self.blocked
        } else {
            self.hit
        }
    }
}

/// The stun in frames that a hit of a damage row of `HitStun_AI` cell `ai_cell` and `HitStun`
/// cell `base_cell` gives a creature: the `_AI` cell, else (an empty cell) the base cell, else
/// 0. The fallback is Inferred from the pair rule of [`AttackRow::power_level`] and the retail
/// boar reactions of 15 frames (14 of 121): the only melee rows of `HitStun_AI` 15 are the
/// rapier's light attack and two unarmed ones of `NoReaction`, while the spear's, hatchet's and
/// club's light attacks have no `HitStun_AI` and a `HitStun` of 15.
fn creature_hit_stun(ai_cell: Option<i64>, base_cell: Option<i64>) -> u32 {
    ai_cell
        .or(base_cell)
        .and_then(|frames| u32::try_from(frames).ok())
        .unwrap_or(0)
}

/// A `LevelDisparityData` row that changes the power level of a hit: an attacker this many
/// levels above its target turns a hit of `required` into one of `adjusted` that stuns for
/// `adjusted_hit_stun` (`AdjustPowerLevel`; Observed rows of build 25810808: 10 to 20 levels
/// above turn level 0 into level 1 with a stun of 20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerLevelShift {
    /// `LevelDisparity`: the attacker's level minus the target's
    /// ([`crate::progression::Progression::level_gap`]).
    pub disparity: i64,
    /// `RequiredPowerLevel`.
    pub required: u32,
    /// `AdjustedPowerLevel`.
    pub adjusted: u32,
    /// `AdjustedHitStun`.
    pub adjusted_hit_stun: u32,
}

/// How a hit shakes its target: its power level and its stun in frames
/// ([`CombatData::incoming_hit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IncomingHit {
    /// The power level.
    pub power_level: u32,
    /// The stun, frames of 1/30 s.
    pub hit_stun: u32,
}

/// The heart rune charge points of a `DamageData` row.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RuneChargeRow {
    /// `AttackRuneCharge`.
    pub attack: f64,
    /// `AttackBlockedRuneCharge`.
    pub attack_blocked: f64,
    /// `HitRuneCharge`.
    pub hit: f64,
    /// `HitBlockedRuneCharge`.
    pub hit_blocked: f64,
}

impl AttackRow {
    /// The stamina it takes from a blocker of `block_stability` (percent) when the attacker's
    /// weapon is `weapon` (retail: 14.6 and 25.55 from the legionnaire's and Thorpe's stabs on a
    /// warhammer of stability 27, `100 x 0.2 x 0.73` and `125 x 0.28 x 0.73`).
    pub fn block_stamina(&self, weapon: &WeaponRow, block_stability: f64) -> f64 {
        self.block_price(weapon.block_stamina_damage, block_stability)
    }

    /// The stamina it takes from a blocker of `block_stability` (percent) when what hits takes
    /// `base` from an unarmored one: a weapon's or a beam's.
    pub fn block_price(&self, base: f64, block_stability: f64) -> f64 {
        base * self.block_stamina_mod * (1.0 - block_stability / PERCENT)
    }

    /// The grit its hit takes from a target whose grit is on, by an attacker with `weapon`
    /// (Inferred from the column names: `BaseStaggerDamage` times `StaggerDmgModifier`; the
    /// client's `totalStaggerDamage` debug field, `FUN_146701570`, sums such hits).
    pub fn stagger(&self, weapon: &WeaponRow) -> f64 {
        weapon.stagger_damage * self.stagger_mod
    }

    /// whether the effects its attacker holds add their parts to its hit
    /// (every row but [`PLAIN_OBJECT_ROWS`])
    pub fn takes_held_affixes(&self) -> bool {
        !PLAIN_OBJECT_ROWS
            .iter()
            .any(|row| row.eq_ignore_ascii_case(&self.damage_id))
    }
}

/// A spell a creature casts: the `SpellData` row a `CAGE-CastSpell` clip names by `SpellName`
/// (Observed: 744 of the 765 names of the creature clips have a row, most in
/// `javelindata_spelltable_ai`).
#[derive(Debug, Clone, PartialEq)]
pub struct MobSpell {
    /// Its row, without a projectile flight (the ranged attack database is not in the tables).
    pub row: SpellRow,
    /// it has a `RangedAttackProfile`: it opens on its target at once, however far, when the mob does
    /// not throw it ([`SpellRow::thrown`]). Observed (retail, 3,900 casts of 63 spells): the card came
    /// as long after the start of the action near the caster as 58 m away (a median 0.0 ms more for
    /// each metre, where the `ProjectileSpeed` of 40 to 125 m/s of their clips would give 8 to 25)
    pub ranged: bool,
    /// `DamageTable`: the unique id of the damage table its row is in, when it names one
    /// ([`CombatData::mob_spell_table`]).
    pub table: Option<String>,
    /// `ChannelTime`, seconds: a cast of this long pays its mana over it.
    pub channel_s: Option<f32>,
    /// where it stands and what it goes with
    pub place: SpellPlace,
}

/// where the area of a mob's spell stands and what it goes with
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SpellPlace {
    /// it opens on its caster, whatever the cast aims at. Observed (retail, 24,495 casts of 585
    /// spells): an area with no `RangedAttackProfile` stood a median 0.0 m from its caster and the
    /// offset, 6,780 casts on foes; one with a profile stood on its target, past its `CastDistance`
    /// too (`AI_Evil_Knight_Fire_Champion_Eruption`: 1 m, at up to 25 m)
    pub on_caster: bool,
    /// how far from there it opens, m: to the right of the caster's look, along it, up. Observed
    /// (retail): `AI_Evil_Knight_Fire_Champion_Execution` stood 3.3 m from its caster (`Y` 3.25);
    /// the mines of `Acolyte_Summon_Mine_R` 0.9 m from their target and the offset turned by the
    /// caster's look, 5.8 m by the target's
    pub offset_m: [f32; 3],
    /// `UseDirectTargetAsAttachOwner`: an attached one hangs on its target
    pub on_target: bool,
    /// `EndOnCasterDeath`. Observed (retail): 200 of 201 areas with it went within 0.3 s of the
    /// death of their caster, 36 of 742 without it
    pub ends_with_caster: bool,
    /// it is for the one friend it aims at, not for its caster nor for others near
    /// ([`ONE_FRIEND_SPELLS`])
    pub one_friend: bool,
    /// it goes from target to target
    pub chain: Option<SpellChain>,
    /// `UseStatusEffectDuration` with a `Duration` of -1: it stands as long as the effect that casts
    /// it. Observed (retail): 237 `Dungeon_BrimstoneSands00_SunTurretAlert` stood 0.05 to 1 s, 30
    /// `AI_Broodmother_MushroomInfection_Spread` 3 to 28 s
    pub lasts_as_effect: bool,
}

/// how a spell goes from target to target (`CastingTypes` `Chain`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpellChain {
    /// `MaxChainNum`: how many targets it takes at most
    pub most: usize,
    /// `ChainDelayDuration`, ms: from one target to the next
    pub step_ms: u64,
    /// `IgnoreSelf`: it does not take its caster
    pub spares_caster: bool,
    /// it takes the target of its move and no other: a chain of one for [`ALL_TARGETS`].
    /// Observed (retail, `Legion_Signifer_HeroOfLegion`, 8 of 8 with a known holder): a mob got
    /// it, once 6.2 m away with a player at 1.0 m. Its move stands under `FindAllyForHol`
    pub at_target: bool,
}

impl SpellChain {
    fn of(row: &SpellData) -> Option<Self> {
        (row.casting_types.as_deref() == Some(CHAIN_CASTING)).then(|| {
            let step_ms = row.chain_delay_duration.unwrap_or_default().max(0.0) * MS_PER_SECOND;
            let most = row
                .max_chain_num
                .and_then(|most| usize::try_from(most).ok())
                .unwrap_or_default();
            Self {
                most,
                // some seconds
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                step_ms: step_ms.round() as u64,
                spares_caster: row.ignore_self == Some(true),
                at_target: most == 1 && row.target_types.as_deref() == Some(ALL_TARGETS),
            }
        })
    }
}

/// the `TargetTypes` of a spell for friends and enemies
const ALL_TARGETS: &str = "All";
/// the `CastingTypes` of an area that opens where it is cast
const AREA_CASTS: [&str; 5] = ["AoE", "Aoe", "Burnout", "Meteor", PROJECTILE_CAST];
/// the `Duration` of a spell without an end of its own
const ENDLESS_MS: i64 = -1;
/// the `CastingTypes` of a projectile
const PROJECTILE_CAST: &str = "Projectile";
/// the `CastingTypes` of a beam
const BEAM_CAST: &str = "BeamAttack";
/// the spells of a vampire on its meatbag (`Friend`, `IgnoreSelf`; `Direct`, or a `Chain` of one).
/// Observed (retail): each of 37 calls (radius 5 m) called one meatbag, but one
/// `Undead_Brute_Consume` killed two friends in the same frame: that is an area. The seeds of
/// `elephant_h` (radius 1 m) had one creature in reach each time, so one or all is Unknown: areas
const ONE_FRIEND_SPELLS: [&str; 4] = [
    "AI_Upyr_Call_Meatbag",
    "AI_Upyr_Consume_Meatbag",
    "AI_Upyr_Consume_Meatbag_Beam",
    "AI_Upyr_Consume_Meatbag_Pushback",
];

impl SpellPlace {
    fn of(row: &SpellData) -> Self {
        let casts = |kind: &str| row.casting_types.as_deref() == Some(kind);
        let on_caster = row.ranged_attack_profile.is_none() && AREA_CASTS.into_iter().any(casts);
        let from_caster = [
            row.char_rel_pos_offset_x,
            row.char_rel_pos_offset_y,
            row.char_rel_pos_offset_z,
        ];
        // a projectile that its own slice moves starts at its launch place, and so does a beam.
        // Observed (retail, 962): 16 of 16 beams 5.0 m over the scarab's sun (`ProjPosOffsetZ` 5)
        let launched = casts(BEAM_CAST) || (on_caster && casts(PROJECTILE_CAST));
        let of_launch = [
            row.proj_pos_offset_x,
            row.proj_pos_offset_y,
            row.proj_pos_offset_z,
        ]
        .map(|offset| offset.filter(|_| launched));
        // offsets of metres
        let offset_m = std::array::from_fn(|axis| {
            (from_caster[axis].unwrap_or_default() + of_launch[axis].unwrap_or_default()) as f32
        });
        Self {
            on_caster,
            offset_m,
            on_target: row.use_direct_target_as_attach_owner == Some(true),
            ends_with_caster: row.end_on_caster_death == Some(true),
            one_friend: ONE_FRIEND_SPELLS.contains(&row.spell_id.as_str()),
            chain: SpellChain::of(row),
            lasts_as_effect: row.use_status_effect_duration == Some(true)
                && row.duration == Some(ENDLESS_MS),
        }
    }
}

/// The row ids a creature's strike row `damage_id` is read as in its own damage table, in order:
/// the row itself, then, for a row named `<base>_Slash`, the row `<base>`
/// ([`CombatData::mob_attack`]).
pub fn mob_row_ids(damage_id: &str) -> impl Iterator<Item = &str> {
    let slash_base = damage_id
        .len()
        .checked_sub(SLASH_ROW_SUFFIX.len())
        .filter(|base| {
            damage_id
                .get(*base..)
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(SLASH_ROW_SUFFIX))
        })
        .and_then(|base| damage_id.get(..base));
    std::iter::once(damage_id).chain(slash_base)
}

/// The plain content of the combat datasheets.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CombatSource {
    /// `VitalsBaseData` rows by id.
    pub base_types: Vec<(String, MobType)>,
    /// `VitalsData` ids.
    pub plain_types: Vec<String>,
    /// `VitalsLevelVariantData`: (id, base id).
    pub variants: Vec<(String, String)>,
    /// `VitalsLevelVariantData`: (id, `Level`).
    pub own_levels: Vec<(String, u32)>,
    /// the `VitalsBaseData` rows that come out below their max health: (id, `HealthInitial`)
    pub start_shares: Vec<(String, f64)>,
    /// `VitalsLevelData` by level.
    pub levels: Vec<(u32, LevelRow)>,
    /// `WeaponItemDefinitions` by id.
    pub weapons: Vec<(String, WeaponRow)>,
    /// `WeaponItemDefinitions`: (id, `RangedAttackProfile`) of the weapons that have a profile.
    pub ranged_profiles: Vec<(String, String)>,
    /// `WeaponItemDefinitions`: (id, `OffHandMannequinTag`) of the weapons that give the
    /// Mannequin tags in the off hand.
    pub off_hand_tags: Vec<(String, String)>,
    /// `WeaponItemDefinitions`: (id, `MannequinTag`) of the weapons that have tags.
    pub weapon_tags: Vec<(String, String)>,
    /// `WeaponItemDefinitions`: (id, `GatheringTypes`) of the tools.
    pub gathering_types: Vec<(String, String)>,
    /// `WeaponItemDefinitions`: (id, `AmmoType`) of the weapons that shoot.
    pub ammo_types: Vec<(String, String)>,
    /// `AmmoItemDefinitions`: (id, `DamageModifier`) of every ammo item.
    pub ammo_damage: Vec<(String, f64)>,
    /// `StatusEffectData`: (`StatusID`, its `OnHitAffixes` damage) of the effects that add some
    /// to the hits of their holder.
    pub effect_affixes: Vec<(String, AffixDamage)>,
    /// `PerkData`: the perks that take a share off the hits on their wearer
    pub perk_wards: Vec<PerkWard>,
    /// `WeaponItemDefinitions`: (id, combo points) of the weapons that have some.
    pub combo_rules: Vec<(String, ComboRule)>,
    /// `MasterItemDefinitions`: (item id, `ItemStatsRef`) of the items that have stats.
    pub item_stats: Vec<(String, String)>,
    /// the weapons of [`AI_ITEMS`] that throw themselves ([`THROWN_AMMO`]), each with its row there
    /// from 1
    pub thrown_weapons: Vec<(String, u32)>,
    /// `WeaponItemDefinitions`: (id, `EquipAbility`) of the rows that grant an ability while
    /// worn (a heart rune's `Ability_Rune_Detonate`).
    pub equip_abilities: Vec<(String, String)>,
    /// `ArmorItemDefinitions` and the `WeaponItemDefinitions` rows with an armor share, by id.
    pub armors: Vec<(String, ArmorRow)>,
    /// `SpellData`: every spell row, as a creature casts it.
    pub mob_spells: Vec<MobSpell>,
    /// `ConsumableItemDefinitions`: the consumables with a cooldown.
    pub consumables: Vec<ConsumableRow>,
    /// `StatusEffectData`: (status id, health, health share) of the effects that heal.
    pub heals: Vec<(String, f64, f64)>,
    /// `DamageData` rows.
    pub attacks: Vec<AttackRow>,
    /// `AITargetingData`: the senses for a stealthed player by creature type.
    pub stealth_senses: Vec<(String, StealthSenses)>,
    /// `VitalsBaseData` initial health by id (rows whose cell is a whole number).
    pub player_health: Vec<(String, u32)>,
    /// `VitalsModifierData` by category (creature type).
    pub categories: Vec<(String, CategoryMods)>,
    /// `MasterItemDefinitions`: (item id, `ItemClass` cell) of the items that have classes.
    pub item_classes: Vec<(String, String)>,
    /// The open-world PvP balance: (item class, `WeaponBaseDamageAdjustment`) of each weapon
    /// class row.
    pub pvp_weapon_adjustments: Vec<(String, f64)>,
    /// The `LevelDisparityData` rows that change a hit's power level.
    pub power_level_shifts: Vec<PowerLevelShift>,
}

/// What a stealthed player takes off the senses of a mob out of a fight (`AITargetingData`,
/// `OutOfCombatVisionDistanceOffset` and `OutOfCombatAudioRadiusOffset`: -9.5 m and -100 m for a
/// `Solo` mob). The server's settings `ai-perception-adjust-vision-distance-for-stealth-enabled`
/// and `ai-perception-adjust-audio-radius-for-stealth-enabled` name the use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StealthSenses {
    /// The change of the sight distance, m.
    pub sight_m: f32,
    /// The change of the hearing radii, m.
    pub hearing_m: f32,
}

impl CombatSource {
    /// The combat content of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        let base_rows = || tables.vitals_base_data.iter().flat_map(|table| &table.rows);
        let damage_types: HashMap<&str, u8> = tables
            .damage_type_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| Some((row.type_id.as_str(), u8::try_from(row.int_id).ok()?)))
            .collect();
        let categories = DamageCategory::by_type(tables);
        let affixes = affix_damages(tables, &damage_types, &categories);
        let ammo_damage: Vec<(String, f64)> = tables
            .ammo_item_definitions
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| (row.ammo_id.clone(), row.damage_modifier))
            .collect();
        Self {
            base_types: base_rows()
                .map(|row| {
                    (
                        row.vitals_id.clone(),
                        MobType {
                            health_mod: row.health_mod.unwrap_or(PLAIN_MOD),
                            category_health_mod: PLAIN_MOD,
                            damage_mod: row.damage_mod.unwrap_or(PLAIN_MOD),
                            category_damage_mod: PLAIN_MOD,
                            creature_type: row.creature_type.clone(),
                            guard: MobGuard::of(
                                (
                                    row.stamina_base_max.unwrap_or_default(),
                                    row.stamina_initial.unwrap_or_default(),
                                    row.stamina_base_tick_rate.unwrap_or_default(),
                                    row.stamina_tick_delay.unwrap_or_default(),
                                ),
                                row.block_damage_mitigation.unwrap_or_default(),
                            )
                            .map(|guard| {
                                guard.in_vitals_categories(row.vitals_categories.as_deref())
                            }),
                            card_vitals: CardVitals::of(row),
                            // A model size of about 1: f32 holds it.
                            scale: row
                                .character_scale
                                .map_or(PLAIN_SCALE, |scale| scale as f32),
                            difficulty_tier: row
                                .difficulty_tier_override
                                .and_then(|tier| u32::try_from(tier).ok()),
                            taken_by_type: taken_by_type(row, &damage_types),
                            door_ms: door_ms_of(&row.vitals_id, row.deaths_door_time),
                        },
                    )
                })
                .collect(),
            plain_types: tables
                .vitals_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| row.vitals_id.clone())
                .collect(),
            variants: tables
                .vitals_level_variant_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (row.vitals_id.clone(), row.base_vitals_id.clone()))
                .collect(),
            own_levels: tables
                .vitals_level_variant_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.vitals_id.clone(), u32::try_from(row.level?).ok()?)))
                .collect(),
            // a cell of a creature is a share of its max health, one of a player's or a siege
            // weapon's a number
            start_shares: base_rows()
                .filter_map(|row| Some((row.vitals_id.clone(), row.health_initial.parse().ok()?)))
                .filter(|(_, share): &(String, f64)| *share > 0.0 && *share < 1.0)
                .collect(),
            levels: tables
                .vitals_level_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let level = u32::try_from(row.level).ok()?;
                    Some((
                        level,
                        LevelRow {
                            base_max_health: row.base_max_health,
                            base_damage: row.base_damage,
                            physical_armor_rating: row.physical_armor_rating,
                            elemental_armor_rating: row.elemental_armor_rating,
                            gear_score: u32::try_from(row.gear_score).unwrap_or(0),
                        },
                    ))
                })
                .collect(),
            weapons: tables
                .weapon_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    (
                        row.weapon_id.clone(),
                        WeaponRow {
                            base_damage: row.base_damage.map_or(0.0, |damage| damage as f64),
                            crit_chance: row.crit_chance.unwrap_or(0.0),
                            crit_multiplier: row.crit_damage_multiplier.unwrap_or(PLAIN_MOD),
                            scaling: weapon_scaling([
                                (FOCUS, row.scaling_focus),
                                (STRENGTH, row.scaling_strength),
                                (DEXTERITY, row.scaling_dexterity),
                                (INTELLIGENCE, row.scaling_intelligence),
                            ]),
                            spread_shot: row.ranged_attack_profile.as_deref()
                                == Some(SPREAD_SHOT_PROFILE),
                            max_loaded_ammo: row
                                .max_loaded_ammo
                                .and_then(|ammo| u8::try_from(ammo).ok())
                                .unwrap_or(0),
                            // A reload of a few seconds.
                            reload_ms: row
                                .auto_reload_ammo_seconds
                                .map_or(0, |seconds| (seconds * MS_PER_SECOND).round() as u64),
                            stance: stance_key(row.mannequin_tag.as_deref().unwrap_or_default()),
                            block_stamina_damage: row
                                .block_stamina_damage
                                .map_or(0.0, |damage| damage as f64),
                            block_stability: row
                                .block_stability
                                .map_or(0.0, |stability| stability as f64),
                            stagger_damage: row
                                .base_stagger_damage
                                .map_or(0.0, |damage| damage as f64),
                            shot_damage: default_ammo_damage(
                                &ammo_damage,
                                row.ammo_type.as_deref(),
                            ),
                            ranged_block: row.can_block_ranged.unwrap_or_default().then(|| {
                                RangedBlock {
                                    health_scale: row
                                        .ranged_block_health_damage_scaling
                                        .unwrap_or(RANGED_BLOCK_HEALTH),
                                    stamina_scale: row
                                        .ranged_block_stamina_damage_scaling
                                        .unwrap_or(RANGED_BLOCK_STAMINA),
                                }
                            }),
                        },
                    )
                })
                .collect(),
            ranged_profiles: tables
                .weapon_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.weapon_id.clone(), row.ranged_attack_profile.clone()?)))
                .collect(),
            off_hand_tags: tables
                .weapon_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let cell = row.off_hand_mannequin_tag.as_deref()?;
                    (!stance_tags(cell).is_empty())
                        .then(|| (row.weapon_id.clone(), cell.to_owned()))
                })
                .collect(),
            weapon_tags: tables
                .weapon_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.weapon_id.clone(), row.mannequin_tag.clone()?)))
                .collect(),
            gathering_types: tables
                .weapon_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.weapon_id.clone(), row.gathering_types.clone()?)))
                .collect(),
            ammo_types: tables
                .weapon_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.weapon_id.clone(), row.ammo_type.clone()?)))
                .collect(),
            ammo_damage,
            effect_affixes: tables
                .status_effect_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let affix = affix_of(&affixes, row.on_hit_affixes.as_deref())?;
                    Some((row.status_id.clone(), affix))
                })
                .collect(),
            perk_wards: perk_wards(tables, &damage_types),
            combo_rules: tables
                .weapon_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let most = u32::try_from(row.max_num_combo_points?).ok()?;
                    let clear_s = u32::try_from(row.combo_points_clear_duration?).ok()?;
                    let clear_ms = (f64::from(clear_s) * MS_PER_SECOND) as u64;
                    (most > 0).then(|| (row.weapon_id.clone(), ComboRule { most, clear_ms }))
                })
                .collect(),
            consumables: tables
                .consumable_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    Some(ConsumableRow {
                        id: row.consumable_id.clone(),
                        cooldown_s: u32::try_from(row.cooldown_duration?).ok()?,
                        cooldown_id: row.cooldown_id.clone()?,
                        status_effects: row.add_status_effects.clone()?,
                        use_tag: row.mannequin_tag.clone().unwrap_or_default(),
                    })
                })
                .collect(),
            heals: tables
                .status_effect_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let health = row.health?;
                    (health > 0).then(|| {
                        (
                            row.status_id.clone(),
                            health as f64,
                            row.health_modifier_percent.unwrap_or(0.0),
                        )
                    })
                })
                .collect(),
            armors: tables
                .armor_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    (
                        row.weapon_id.clone(),
                        ArmorRow {
                            rating_share: row.armor_rating_scale_factor.unwrap_or(0.0),
                            physical_scale: row.physical_armor_set_scale_factor.unwrap_or(0.0),
                            elemental_scale: row.elemental_armor_set_scale_factor.unwrap_or(0.0),
                        },
                    )
                })
                .chain(
                    tables
                        .weapon_item_definitions
                        .iter()
                        .flat_map(|table| &table.rows)
                        .filter_map(|row| {
                            Some((
                                row.weapon_id.clone(),
                                ArmorRow {
                                    rating_share: row.armor_rating_scale_factor?,
                                    physical_scale: row
                                        .physical_armor_set_scale_factor
                                        .unwrap_or(0.0),
                                    elemental_scale: row
                                        .elemental_armor_set_scale_factor
                                        .unwrap_or(0.0),
                                },
                            ))
                        }),
                )
                .collect(),
            mob_spells: spells_by_id(tables),
            equip_abilities: tables
                .weapon_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.weapon_id.clone(), row.equip_ability.clone()?)))
                .collect(),
            item_stats: tables
                .master_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.item_id.clone(), row.item_stats_ref.clone()?)))
                .collect(),
            thrown_weapons: thrown_weapons(tables),
            attacks: tables
                .damage_data
                .iter()
                .flat_map(|table| {
                    let rows = table.rows.iter().enumerate();
                    rows.map(move |(index, row)| (table, index, row))
                })
                .map(|(table, index, row)| AttackRow {
                    damage_id: row.damage_id.clone(),
                    coefficient: row.dmg_coef.unwrap_or(PLAIN_MOD),
                    added_damage: row.add_dmg.unwrap_or_default(),
                    can_crit: row.can_crit.unwrap_or(true),
                    threat: row
                        .add_threat
                        .and_then(|threat| u64::try_from(threat).ok())
                        .unwrap_or(0),
                    damage_type: row
                        .damage_type
                        .as_deref()
                        .and_then(|name| damage_types.get(name).copied()),
                    table: table.unique_id.clone(),
                    block_stamina_mod: row
                        .block_stamina_dmg_mod
                        .as_deref()
                        .and_then(|cell| cell.trim().parse().ok())
                        .unwrap_or(0.0),
                    // 145 rows are `Unblockable` (boss wipes, howls, spells) and 5 not
                    // `CanBeBlocked` (the admiral's cannon storm).
                    blockable: row.unblockable != Some(true) && row.can_be_blocked != Some(false),
                    ranged: row.is_ranged.as_deref().map(str::trim) == Some(RANGED_CELL),
                    category: row
                        .damage_type
                        .as_deref()
                        .and_then(|name| categories.get(name).copied())
                        .unwrap_or_default(),
                    affix: affix_of(&affixes, row.affixes.as_deref()),
                    backstab: row.no_backstab != Some(true),
                    headshot: row.no_headshot != Some(true),
                    rune_charge: RuneChargeRow {
                        attack: row.attack_rune_charge.unwrap_or_default(),
                        attack_blocked: row.attack_blocked_rune_charge.unwrap_or_default(),
                        hit: row.hit_rune_charge.unwrap_or_default(),
                        hit_blocked: row.hit_blocked_rune_charge.unwrap_or_default(),
                    },
                    power_level: row
                        .power_level
                        .and_then(|level| u32::try_from(level).ok())
                        .unwrap_or(0),
                    hit_stun: row
                        .hit_stun
                        .and_then(|frames| u32::try_from(frames).ok())
                        .unwrap_or(0),
                    creature_hit_stun: creature_hit_stun(row.hit_stun_ai, row.hit_stun),
                    creature: CreatureHit::of_row(row),
                    stun_breakout: row.stun_breakout_increment.unwrap_or(0.0),
                    forced: row.force_attack_to_hit.unwrap_or(false),
                    ignores_shields: row.ignore_invulnerable == Some(true),
                    impact: ImpactRow::of_row(index, row),
                    threat_multiplier: row.threat_multiplier.unwrap_or(PLAIN_MOD),
                    taunt: TauntRow::of(row),
                    stagger_mod: row
                        .stagger_dmg_modifier
                        .as_deref()
                        .and_then(|cell| cell.trim().parse().ok())
                        .unwrap_or(0.0),
                })
                .collect(),
            stealth_senses: tables
                .ai_targeting_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    // Offsets of a few metres; f32 holds them exactly enough.
                    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
                    let senses = StealthSenses {
                        sight_m: row.out_of_combat_vision_distance_offset as f32,
                        hearing_m: row.out_of_combat_audio_radius_offset as f32,
                    };
                    (row.creature_type.clone(), senses)
                })
                .collect(),
            categories: tables
                .vitals_modifier_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    (
                        row.category_id.clone(),
                        CategoryMods {
                            health: row.category_health_mod,
                            damage: row.category_damage_mod,
                            stamina: row.category_stamina_mod,
                        },
                    )
                })
                .collect(),
            player_health: base_rows()
                .filter_map(|row| {
                    Some((
                        row.vitals_id.clone(),
                        row.health_initial.trim().parse().ok()?,
                    ))
                })
                .collect(),
            item_classes: tables
                .master_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.item_id.clone(), row.item_class.clone()?)))
                .collect(),
            pvp_weapon_adjustments: tables
                .open_world_balance_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| row.balance_category == PVP_BALANCE_ITEM_CLASS)
                .filter_map(|row| {
                    Some((
                        row.balance_target.clone(),
                        row.weapon_base_damage_adjustment?,
                    ))
                })
                .collect(),
            power_level_shifts: tables
                .level_disparity_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter(|row| row.adjust_power_level.eq_ignore_ascii_case(TRUE_CELL))
                .filter_map(|row| {
                    Some(PowerLevelShift {
                        disparity: row.level_disparity,
                        required: u32::try_from(row.required_power_level).ok()?,
                        adjusted: u32::try_from(row.adjusted_power_level).ok()?,
                        adjusted_hit_stun: u32::try_from(row.adjusted_hit_stun).ok()?,
                    })
                })
                .collect(),
        }
    }
}

/// A config row that the datasheets do not have.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CombatDataError {
    /// No `VitalsBaseData` row with a whole initial health.
    #[error("no player vitals row `{0}`")]
    MissingPlayer(String),
    /// No `WeaponItemDefinitions` row.
    #[error("no weapon row `{0}`")]
    MissingWeapon(String),
    /// Two rows of one damage table whose ids differ only in case.
    #[error("damage table `{table}` has two rows `{damage_id}` (ids differ only in case)")]
    DuplicateAttackRow {
        /// The table's unique id.
        table: String,
        /// The row id.
        damage_id: String,
    },
}

/// What a `sim` looks up during a tick.
#[derive(Debug, Clone, PartialEq)]
pub struct CombatData {
    mob_types: HashMap<u32, MobType>,
    /// the level of each vitals row that has one
    own_levels: HashMap<u32, u32>,
    /// the share of its max health that a mob of a vitals row comes out with, when not all
    start_shares: HashMap<u32, f64>,
    levels: HashMap<u32, LevelRow>,
    weapon: WeaponRow,
    /// The row of the bare hands ([`UNARMED_WEAPON_ID`]); `None` when the tables lack it.
    unarmed: Option<WeaponRow>,
    /// The weapon row of each item that is a weapon, by lower-case item id.
    item_weapons: HashMap<String, WeaponRow>,
    /// The armor row of each item that is armor, by lower-case item id.
    item_armors: HashMap<String, ArmorRow>,
    /// The ranged attack profile of each weapon item that has one, by lower-case item id.
    item_ranged_profiles: HashMap<String, String>,
    /// the row of each weapon that throws itself, by lower-case item id
    thrown_weapons: HashMap<String, u32>,
    /// The damage factor of each ammo item, by lower-case item id.
    ammo_damage: HashMap<String, f64>,
    /// The affix of each status effect that adds damage to its holder's hits, by the CRC-32 of
    /// its lower-case id.
    effect_affixes: Vec<(u32, AffixDamage)>,
    /// the ward of each perk that has one, by lower-case perk id
    perk_wards: HashMap<String, PerkWard>,
    /// The healing consumable of each item that is one, by lower-case item id.
    item_heals: HashMap<String, HealingConsumable>,
    /// The open-world PvP damage factor of each weapon item whose class the balance table
    /// adjusts (1 + `WeaponBaseDamageAdjustment`), by lower-case item id.
    item_pvp_damage: HashMap<String, f64>,
    /// Every attack row, by lower-case table unique id and lower-case row id. The game data names
    /// rows in other cases than their tables do (the flail stance's `1h_Flail_LightAttack1` for
    /// the row `1H_Flail_LightAttack1`), and retail flail hits land, so a row id matches in any
    /// case.
    table_attacks: HashMap<(String, String), AttackRow>,
    /// The heart rune charge of every attack row, by its row key (a hit names its row so).
    rune_charges: HashMap<RowKey, RuneChargeRow>,
    /// the attack rows with [`AttackRow::ignores_shields`]
    ignores_shields: HashSet<RowKey>,
    /// The impact of every attack row, by its row key.
    impacts: HashMap<RowKey, ImpactRow>,
    /// The ability each item grants while worn (its stats row's `EquipAbility`), by lower-case
    /// item id.
    item_equip_abilities: HashMap<String, String>,
    /// The spells creatures cast, by lower-case spell id.
    mob_spells: HashMap<String, MobSpell>,
    /// The lower-case id of each spell of `mob_spells`, by its CRC-32.
    spell_names: HashMap<u32, String>,
    /// The player's damage table (lower-case unique id).
    player_table: String,
    /// The id of each row of the player's damage table, by the CRC-32 of its lower case.
    player_rows: HashMap<u32, String>,
    /// What the hits, shots and casts of the players' script are.
    script_hits: ScriptHits,
    /// The basic attacks of each weapon stance.
    player_attacks: PlayerAttacks,
    /// The player's ability table.
    player_abilities: PlayerAbilities,
    /// The item classes of each weapon item (`ItemClass`, split), by lower-case item id.
    item_weapon_classes: HashMap<String, Vec<String>>,
    /// What the players' script asks of each item.
    player_items: PlayerItems,
    /// The slayer sequences the server starts for each weapon stance.
    player_slayer: Arc<PlayerSlayer>,
    stealth_senses: HashMap<String, StealthSenses>,
    player_base_health: u32,
    /// [`CombatSource::power_level_shifts`].
    power_level_shifts: Vec<PowerLevelShift>,
}

impl CombatData {
    /// The combat data of `tables` for the config `rows`.
    ///
    /// # Errors
    ///
    /// Returns [`CombatDataError`] when a config row is missing.
    pub fn from_tables(tables: &Tables, rows: &CombatRows) -> Result<Self, CombatDataError> {
        Self::build(CombatSource::from_tables(tables), rows)
    }

    /// The combat data of `source` for the config `rows`.
    ///
    /// # Errors
    ///
    /// Returns [`CombatDataError`] when a config row is missing.
    pub fn build(source: CombatSource, rows: &CombatRows) -> Result<Self, CombatDataError> {
        let player_items = PlayerItems::of(&source);
        let player_base_health = source
            .player_health
            .iter()
            .find(|(id, _)| *id == rows.player_vitals_id)
            .map(|(_, health)| *health)
            .ok_or_else(|| CombatDataError::MissingPlayer(rows.player_vitals_id.clone()))?;
        let weapon = source
            .weapons
            .iter()
            .find(|(id, _)| *id == rows.weapon_id)
            .map(|(_, weapon)| *weapon)
            .ok_or_else(|| CombatDataError::MissingWeapon(rows.weapon_id.clone()))?;
        let unarmed = source
            .weapons
            .iter()
            .find(|(id, _)| id == UNARMED_WEAPON_ID)
            .map(|(_, weapon)| *weapon);
        let mut table_attacks: HashMap<(String, String), AttackRow> = HashMap::new();
        for row in &source.attacks {
            let key = (row.table.to_lowercase(), row.damage_id.to_lowercase());
            if table_attacks.insert(key, row.clone()).is_some() {
                return Err(CombatDataError::DuplicateAttackRow {
                    table: row.table.clone(),
                    damage_id: row.damage_id.clone(),
                });
            }
        }
        let equip_abilities: HashMap<&str, &str> = source
            .equip_abilities
            .iter()
            .map(|(weapon, ability)| (weapon.as_str(), ability.as_str()))
            .collect();
        let item_equip_abilities = source
            .item_stats
            .iter()
            .filter_map(|(item, stats)| {
                Some((
                    item.to_lowercase(),
                    (*equip_abilities.get(stats.as_str())?).to_owned(),
                ))
            })
            .collect();
        let rune_charges = source
            .attacks
            .iter()
            .map(|row| (RowKey::of(&row.table, &row.damage_id), row.rune_charge))
            .collect();
        let ignores_shields = source
            .attacks
            .iter()
            .filter(|row| row.ignores_shields)
            .map(|row| RowKey::of(&row.table, &row.damage_id))
            .collect();
        let impacts = source
            .attacks
            .iter()
            .map(|row| (RowKey::of(&row.table, &row.damage_id), row.impact))
            .collect();
        let player_table = rows.damage_table.to_lowercase();
        let player_rows = source
            .attacks
            .iter()
            .filter(|row| row.table.eq_ignore_ascii_case(&player_table))
            .map(|row| (lowercase_crc32(&row.damage_id), row.damage_id.clone()))
            .collect();
        let weapons: HashMap<String, WeaponRow> = source
            .weapons
            .iter()
            .map(|(id, weapon)| (id.to_lowercase(), *weapon))
            .collect();
        let pvp_adjustments: HashMap<String, f64> = source
            .pvp_weapon_adjustments
            .iter()
            .map(|(class, adjustment)| (class.to_lowercase(), *adjustment))
            .collect();
        let item_pvp_damage = source
            .item_classes
            .iter()
            .filter_map(|(item, classes)| {
                let adjustment = classes
                    .split(ITEM_CLASS_SEPARATOR)
                    .find_map(|class| pvp_adjustments.get(&class.trim().to_lowercase()))?;
                Some((item.to_lowercase(), PLAIN_MOD + adjustment))
            })
            .collect();
        let item_weapons: HashMap<String, WeaponRow> = source
            .item_stats
            .iter()
            .filter_map(|(item, stats)| {
                Some((item.to_lowercase(), *weapons.get(&stats.to_lowercase())?))
            })
            .collect();
        let armors: HashMap<String, ArmorRow> = source
            .armors
            .iter()
            .map(|(id, armor)| (id.to_lowercase(), *armor))
            .collect();
        let item_armors = source
            .item_stats
            .iter()
            .filter_map(|(item, stats)| {
                Some((item.to_lowercase(), *armors.get(&stats.to_lowercase())?))
            })
            .collect();
        let item_weapon_classes = source
            .item_classes
            .iter()
            .filter(|(item, _)| item_weapons.contains_key(&item.to_lowercase()))
            .map(|(item, classes)| {
                (
                    item.to_lowercase(),
                    classes
                        .split(ITEM_CLASS_SEPARATOR)
                        .map(str::trim)
                        .filter(|class| !class.is_empty())
                        .map(str::to_owned)
                        .collect(),
                )
            })
            .collect();
        let profiles: HashMap<String, &String> = source
            .ranged_profiles
            .iter()
            .map(|(id, profile)| (id.to_lowercase(), profile))
            .collect();
        let item_ranged_profiles = source
            .item_stats
            .iter()
            .filter_map(|(item, stats)| {
                Some((
                    item.to_lowercase(),
                    (*profiles.get(&stats.to_lowercase())?).clone(),
                ))
            })
            .collect();
        let ammo_damage = source
            .ammo_damage
            .iter()
            .map(|(id, factor)| (id.to_lowercase(), *factor))
            .collect();
        let effect_affixes = source
            .effect_affixes
            .iter()
            .map(|(id, affix)| (lowercase_crc32(id), *affix))
            .collect();
        let perk_wards = source
            .perk_wards
            .into_iter()
            .map(|ward| (ward.perk.to_lowercase(), ward))
            .collect();
        let heals: HashMap<String, (f64, f64)> = source
            .heals
            .iter()
            .map(|(id, health, share)| (id.to_lowercase(), (*health, *share)))
            .collect();
        let consumables: HashMap<String, HealingConsumable> = source
            .consumables
            .iter()
            .filter_map(|row| {
                let (effect, (health, health_share)) = row
                    .status_effects
                    .split(EFFECT_SEPARATOR)
                    .find_map(|effect| {
                    let effect = effect.trim().to_lowercase();
                    let heal = heals.get(&effect)?;
                    Some((effect, heal))
                })?;
                Some((
                    row.id.to_lowercase(),
                    HealingConsumable {
                        cooldown_s: row.cooldown_s,
                        cooldown_id: row.cooldown_id.clone(),
                        health: *health,
                        health_share: *health_share,
                        use_tag: row.use_tag.clone(),
                        script: lowercase_crc32(&effect),
                    },
                ))
            })
            .collect();
        // A consumable's id is its item id: every retail health potion has no `ItemStatsRef`
        // (live 2026-09-16: `PotionHealthT1` never healed). An item that names a consumable by
        // its stats is kept too; its own consumable row wins.
        let item_heals = source
            .item_stats
            .iter()
            .filter_map(|(item, stats)| {
                Some((
                    item.to_lowercase(),
                    consumables.get(&stats.to_lowercase())?.clone(),
                ))
            })
            .chain(consumables.clone())
            .collect();
        let categories: HashMap<String, CategoryMods> = source.categories.into_iter().collect();
        let base: HashMap<u32, MobType> = source
            .base_types
            .into_iter()
            .map(|(id, mut kind)| {
                if let Some(mods) = kind
                    .creature_type
                    .as_ref()
                    .and_then(|kind| categories.get(kind))
                {
                    kind.category_health_mod = mods.health;
                    kind.category_damage_mod = mods.damage;
                    kind.guard = kind.guard.map(|guard| guard.in_category(mods.stamina));
                }
                (lowercase_crc32(&id), kind)
            })
            .collect();
        let mut mob_types = base.clone();
        for id in source.plain_types {
            mob_types
                .entry(lowercase_crc32(&id))
                .or_insert(MobType::PLAIN);
        }
        let base_shares = source.start_shares.into_iter();
        let mut start_shares: HashMap<u32, f64> = base_shares
            .map(|(id, share)| (lowercase_crc32(&id), share))
            .collect();
        for (id, base_id) in source.variants {
            let (id, base_id) = (lowercase_crc32(&id), lowercase_crc32(&base_id));
            if let Some(share) = start_shares.get(&base_id).copied() {
                start_shares.insert(id, share);
            }
            match base.get(&base_id) {
                // the base row a variant names counts before a base row of the variant's own id
                // (retail health of Wereraven_20211 and Werewolf_20211)
                Some(kind) if id != base_id => {
                    mob_types.insert(id, kind.clone());
                }
                kind => {
                    mob_types
                        .entry(id)
                        .or_insert_with(|| kind.cloned().unwrap_or(MobType::PLAIN));
                }
            }
        }
        Ok(Self {
            mob_types,
            own_levels: source
                .own_levels
                .into_iter()
                .map(|(id, level)| (lowercase_crc32(&id), level))
                .collect(),
            start_shares,
            levels: source.levels.into_iter().collect(),
            weapon,
            unarmed,
            item_weapons,
            item_armors,
            item_ranged_profiles,
            thrown_weapons: source
                .thrown_weapons
                .iter()
                .map(|(item, row)| (item.to_lowercase(), *row))
                .collect(),
            ammo_damage,
            effect_affixes,
            perk_wards,
            item_heals,
            item_pvp_damage,
            table_attacks,
            rune_charges,
            ignores_shields,
            impacts,
            item_equip_abilities,
            spell_names: source
                .mob_spells
                .iter()
                .map(|spell| spell.row.id.to_lowercase())
                .map(|id| (lowercase_crc32(&id), id))
                .collect(),
            mob_spells: source
                .mob_spells
                .into_iter()
                .map(|spell| (spell.row.id.to_lowercase(), spell))
                .collect(),
            player_rows,
            script_hits: ScriptHits::default(),
            player_table,
            player_attacks: PlayerAttacks::default(),
            player_abilities: PlayerAbilities::default(),
            item_weapon_classes,
            player_items,
            player_slayer: Arc::default(),
            stealth_senses: source.stealth_senses.into_iter().collect(),
            player_base_health,
            power_level_shifts: source.power_level_shifts,
        })
    }

    /// what the level gap `gap` ([`crate::progression::Progression::level_gap`]) makes of a hit
    /// of `power_level` ([`PowerLevelShift`]); `None` when it leaves the hit as it is. a gap past
    /// the table's last row takes that row (Observed, client `FUN_14443c720`)
    pub fn incoming_hit(&self, power_level: u32, gap: Option<i64>) -> Option<IncomingHit> {
        let shifts = &self.power_level_shifts;
        let gap = gap?.min(shifts.iter().map(|shift| shift.disparity).max()?);
        shifts
            .iter()
            .find(|shift| shift.disparity == gap && shift.required == power_level)
            .map(|shift| IncomingHit {
                power_level: shift.adjusted,
                hit_stun: shift.adjusted_hit_stun,
            })
    }

    /// The mob type of a vitals id crc32.
    pub fn mob_type(&self, vitals_crc: u32) -> Option<&MobType> {
        self.mob_types.get(&vitals_crc)
    }

    /// the level the row of a vitals id crc32 gives
    pub fn own_level(&self, vitals_crc: u32) -> Option<u32> {
        self.own_levels.get(&vitals_crc).copied()
    }

    /// the share of its max health that a mob of a vitals id crc32 comes out with
    pub fn start_share(&self, vitals_crc: u32) -> f64 {
        let share = self.start_shares.get(&vitals_crc).copied();
        share.unwrap_or(1.0)
    }

    /// The weapon row of item `item_id` (its `ItemStatsRef`); `None` for an item that is no
    /// weapon. Case does not matter.
    pub fn weapon_of_item(&self, item_id: &str) -> Option<&WeaponRow> {
        self.item_weapons.get(&item_id.to_lowercase())
    }

    /// The armor row of item `item_id` (its `ItemStatsRef`); `None` for an item that is no armor.
    /// Case does not matter.
    pub fn armor_of_item(&self, item_id: &str) -> Option<&ArmorRow> {
        self.item_armors.get(&item_id.to_lowercase())
    }

    /// The ranged attack profile (`RangedAttackProfile`) of weapon item `item_id`; `None` for an
    /// item that has none. Case does not matter.
    pub fn ranged_profile_of_item(&self, item_id: &str) -> Option<&str> {
        self.item_ranged_profiles
            .get(&item_id.to_lowercase())
            .map(String::as_str)
    }

    /// the row of weapon item `item_id` in the item sheet of the AI, when it throws itself
    pub fn thrown_weapon(&self, item_id: &str) -> Option<u32> {
        self.thrown_weapons.get(&item_id.to_lowercase()).copied()
    }

    /// The damage factor (`DamageModifier`) of ammo item `ammo_id`, which multiplies each shot
    /// fired with it; 1 for an item that is no ammo. Case does not matter. Observed (retail
    /// captures of build 25810808): mobs with `ShotT2` (1.2) hit for 1.2 times their row, the
    /// musket's 0.4 for 0.48 and the pistol's 0.33 and 0.17 for 0.4 and 0.2.
    pub fn ammo_damage(&self, ammo_id: &str) -> f64 {
        self.ammo_damage
            .get(&ammo_id.to_lowercase())
            .copied()
            .unwrap_or(PLAIN_MOD)
    }

    /// The status effects that add damage to their holder's hits (`OnHitAffixes`): the CRC-32
    /// of each lower-case `StatusID` and its affix. Observed (retail captures of build
    /// 25810808): the hits of a musketeer with `AI_FireDamage_Buff` are half `Fire`.
    pub fn effect_affixes(&self) -> &[(u32, AffixDamage)] {
        &self.effect_affixes
    }

    /// the share that the worn `perks` (each with its item's gear score) take off a hit of
    /// damage type `tag`: the sum of all copies. Observed (retail 3601, build 25810808): the
    /// scales of two element parts of one hit are apart by the sum of the ward gems, 12 of 19
    /// hits exactly, the other 7 nearer than without gems. outside the open world
    /// (`in_open_world` false) the perks that work only there take nothing off
    pub fn worn_ward(&self, perks: &[(&str, u32)], tag: u8, in_open_world: bool) -> f64 {
        perks
            .iter()
            .filter_map(|(perk, gear_score)| {
                let ward = self
                    .perk_wards
                    .get(&perk.to_lowercase())
                    .filter(|ward| in_open_world || !ward.only_in_open_world)?;
                let share: f64 = ward
                    .absorbed
                    .iter()
                    .filter(|(damage_type, _)| *damage_type == tag)
                    .map(|(_, share)| share)
                    .sum();
                Some(share * ward.scale.potency(*gear_score))
            })
            .sum()
    }

    /// The open-world PvP damage factor of weapon item `item_id`: 1 plus its class's
    /// `WeaponBaseDamageAdjustment`, 1 for a class the balance table does not adjust. Case does
    /// not matter.
    pub fn pvp_damage_factor(&self, item_id: &str) -> f64 {
        self.item_pvp_damage
            .get(&item_id.to_lowercase())
            .copied()
            .unwrap_or(PLAIN_MOD)
    }

    /// The healing consumable of item `item_id`; `None` for an item that is none. Case does not
    /// matter.
    pub fn heal_of_item(&self, item_id: &str) -> Option<&HealingConsumable> {
        self.item_heals.get(&item_id.to_lowercase())
    }

    /// The row of `level`.
    pub fn level(&self, level: u32) -> Option<&LevelRow> {
        self.levels.get(&level)
    }

    /// Every level row.
    pub fn levels(&self) -> impl Iterator<Item = (u32, &LevelRow)> {
        self.levels.iter().map(|(level, row)| (*level, row))
    }

    /// The player weapon.
    pub const fn weapon(&self) -> &WeaponRow {
        &self.weapon
    }

    /// The id of the row of the player's damage table whose lower case has CRC-32 `row`.
    #[must_use]
    pub fn player_row(&self, row: u32) -> Option<&str> {
        self.player_rows.get(&row).map(String::as_str)
    }

    /// The spell a player's script casts, by the CRC-32 of its lower-case id. `None` for an
    /// unknown id, and for a spell that flies and has no flight in the data.
    #[must_use]
    pub fn script_spell(&self, id: u32) -> Option<&SpellRow> {
        self.script_hits.spell(id)
    }

    /// The time, seconds, over which the spell `id` of a player's script (CRC-32 of its
    /// lower-case id) takes its mana; `None` when it takes it at once. **Inferred**: the row's
    /// field the client's cast step divides the cost by (`FUN_14460cc80`) is `ChannelTime`.
    #[must_use]
    pub fn script_channel_s(&self, id: u32) -> Option<f32> {
        self.mob_spells
            .get(self.spell_names.get(&id)?)?
            .channel_s
            .filter(|seconds| *seconds > 0.0)
    }

    /// What the hits, shots and casts of the players' script are.
    #[must_use]
    pub const fn script_hits(&self) -> &ScriptHits {
        &self.script_hits
    }

    /// The player attack row `damage_id` of the player's damage table.
    pub fn attack(&self, damage_id: &str) -> Option<&AttackRow> {
        self.table_attack(&self.player_table, damage_id)
    }

    /// The attack row `damage_id` of the table of unique id `table` (both in any case).
    pub fn table_attack(&self, table: &str, damage_id: &str) -> Option<&AttackRow> {
        self.table_attacks
            .get(&(table.to_lowercase(), damage_id.to_lowercase()))
    }

    /// The attack row of a mob's strike: the row `damage_id` of its damage table `table`, else,
    /// for a row named `<base>_Slash` that the table does not hold, the table's own row `<base>`.
    ///
    /// Bug, game VM 2026-11-28: the dryad soldier's heavy attack names
    /// `Damned_1H_Melee_Heavy_Slash` (the Damned animations it plays), but
    /// `DryadSoldierDamageTable` holds only `Damned_1H_Melee_Heavy`; the hit landed with no row
    /// (859 times in one bot run): coefficient 1 and no damage type. Build 25810808: that own row
    /// has the slash damage type and the coefficient 1.63, the values of
    /// `Damned_1H_Melee_Heavy_Slash` in `Invasion_Priest_DamageTable`, so it is this attack's row
    /// (Inferred: what retail does with a row its table lacks is Unknown).
    pub fn mob_attack(&self, table: &str, damage_id: &str) -> Option<&AttackRow> {
        mob_row_ids(damage_id).find_map(|row| self.table_attack(table, row))
    }

    /// The damage table a creature's spell `spell` hits with: the creature's own table
    /// `creature_table` when it holds the spell's row ([`CombatData::mob_attack`]), else the
    /// spell's own `DamageTable`.
    ///
    /// Bug, game VM 2026-11-28: a creature's spell hit read its row in the creature's table only.
    /// The gorilla boss's `Victory_CAGE_Task` (its `Server.pak` tree) casts
    /// `AI_Boss_Victory_Wipe`, whose row `Victory_Wipe` `GorillaBossDamageTable` lacks; the hit
    /// landed with no row: coefficient 1, physical. Build 25810808, `SpellData`: that spell names
    /// `GenericBossDamageTable`, the only table with `Victory_Wipe`, and
    /// `corrupted_priest_ground_aoe` names `DamnedPriestDamageTable` for its row
    /// `Damned_Priest_Ranged_AOE_Spell`. Inferred: the creature's table first, so that a spell
    /// row both tables hold keeps the creature's value (no retail hit of such a pair is seen).
    pub fn mob_spell_table<'a>(
        &self,
        creature_table: Option<&'a str>,
        spell: &'a MobSpell,
    ) -> Option<&'a str> {
        let row = spell.row.damage_row.as_deref();
        creature_table
            .filter(|table| row.is_some_and(|row| self.mob_attack(table, row).is_some()))
            .or(spell.table.as_deref())
            .or(creature_table)
    }

    /// The heart rune charge of the attack row of key `row` (all 0 for a row it does not know).
    pub fn rune_charge(&self, row: RowKey) -> RuneChargeRow {
        self.rune_charges.get(&row).copied().unwrap_or_default()
    }

    /// whether a hit of the attack row of key `row` lands on a target that takes no hits
    pub fn ignores_shields(&self, row: RowKey) -> bool {
        self.ignores_shields.contains(&row)
    }

    /// The impact of the attack row of key `row`; `None` for a row it does not know.
    pub fn impact(&self, row: RowKey) -> Option<ImpactRow> {
        self.impacts.get(&row).copied()
    }

    /// This data with the basic attacks of the weapon stances, `attacks`.
    #[must_use]
    pub fn with_player_attacks(self, attacks: PlayerAttacks) -> Self {
        let script_hits = ScriptHits::of(&attacks, &self.player_abilities);
        Self {
            player_attacks: attacks,
            script_hits,
            ..self
        }
    }

    /// This data with the player's ability table `abilities`. A creature's spell of
    /// [`crate::player_abilities::OWN_VOLUME_SPELLS`] gets the damage volumes the table has for
    /// it, and each the damage volumes of its slice ([`SpellRow::pulses`], and the damage row that
    /// it hits with beside them), whether it meets a fort's structures
    /// ([`SpellRow::structures`]), its rain, its trail, its touch, the effects that its slice gives,
    /// the spells that it casts and how it is thrown; the rest of it stays as its `SpellData` row
    /// makes it.
    #[must_use]
    pub fn with_player_abilities(self, abilities: PlayerAbilities) -> Self {
        let script_hits = ScriptHits::of(&self.player_attacks, &abilities);
        let mut mob_spells = self.mob_spells;
        for row in &abilities.spells {
            let hits_by_slice = hits_in_own_volume(&row.id);
            if let Some(spell) = mob_spells.get_mut(&row.id.to_lowercase()) {
                if hits_by_slice {
                    spell.row.blasts.clone_from(&row.blasts);
                }
                if !row.pulses.is_empty() {
                    spell.row.damage_row.clone_from(&row.damage_row);
                }
                spell.row.pulses.clone_from(&row.pulses);
                spell.row.gifts.clone_from(&row.gifts);
                spell.row.areas_from_ms = row.areas_from_ms;
                spell.row.trail.clone_from(&row.trail);
                spell.row.casts.clone_from(&row.casts);
                spell.row.slice_life_ms = row.slice_life_ms;
                spell.row.structures = row.structures;
                spell.row.rain.clone_from(&row.rain);
                spell.row.touch.clone_from(&row.touch);
                spell.row.thrown.clone_from(&row.thrown);
            }
        }
        Self {
            mob_spells,
            player_abilities: abilities,
            script_hits,
            ..self
        }
    }

    /// The player's ability table.
    #[must_use]
    pub const fn player_abilities(&self) -> &PlayerAbilities {
        &self.player_abilities
    }

    /// The stance tags of weapon item `item_id` (`1H_Melee`, `Sword`; any case); `None` for an
    /// item of no stance.
    pub fn weapon_tags_of_item(&self, item_id: &str) -> Option<Vec<String>> {
        self.weapon_of_item(item_id)
            .and_then(|weapon| self.stance(weapon.stance))
            .map(|stance| stance_tags(&stance.tags))
    }

    /// The item classes (`ItemClass`, split) of weapon item `item_id` (any case): a shield's
    /// too (`KiteShield`); empty for an item that is no weapon.
    pub fn weapon_item_classes(&self, item_id: &str) -> &[String] {
        self.item_weapon_classes
            .get(&item_id.to_lowercase())
            .map_or(&[], Vec::as_slice)
    }

    /// What the players' script asks of each item.
    #[must_use]
    pub const fn player_items(&self) -> &PlayerItems {
        &self.player_items
    }

    /// The ability item `item_id` (any case) grants while worn (a heart rune's).
    pub fn equip_ability_of_item(&self, item_id: &str) -> Option<&str> {
        self.item_equip_abilities
            .get(&item_id.to_lowercase())
            .map(String::as_str)
    }

    /// The spell `name` (any case): one a creature's `CAGE-CastSpell` clip, a passive's or a
    /// status effect's `CastSpell` casts ([`spells_by_id`]).
    pub fn spell_by_id(&self, name: &str) -> Option<&MobSpell> {
        self.mob_spells.get(&name.to_lowercase())
    }

    /// The same data with the player's Slayer sequences `slayer`.
    #[must_use]
    pub fn with_player_slayer(self, slayer: Arc<PlayerSlayer>) -> Self {
        Self {
            player_slayer: slayer,
            ..self
        }
    }

    /// The player's Slayer sequences.
    pub fn player_slayer(&self) -> &PlayerSlayer {
        &self.player_slayer
    }

    /// The stance of key `key` ([`WeaponRow::stance`]).
    pub fn stance(&self, key: u32) -> Option<&Stance> {
        self.player_attacks.stance(key)
    }

    /// The stance of a character with no weapon.
    pub fn unarmed_stance(&self) -> Option<&Stance> {
        self.stance(stance_key(""))
    }

    /// The weapon row of a player's bare hands (`Unarmed`); `None` when the tables lack it.
    pub const fn unarmed_weapon(&self) -> Option<&WeaponRow> {
        self.unarmed.as_ref()
    }

    /// What a stealthed player takes off the senses of a mob of `creature_type`; `None` without
    /// a row.
    pub fn stealth_senses(&self, creature_type: Option<&str>) -> Option<StealthSenses> {
        self.stealth_senses.get(creature_type?).copied()
    }

    /// The player's base health: its max at level 0 without Constitution.
    pub const fn player_base_health(&self) -> u32 {
        self.player_base_health
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::Table;
    use nw_formats::datasheet::{Column, ColumnKind, Datasheet};

    /// A datasheet of `type_name` with `columns` and `rows`.
    fn sheet(type_name: &str, columns: &[(&str, ColumnKind)], rows: &[&[&str]]) -> Datasheet {
        Datasheet {
            type_name: type_name.to_owned(),
            unique_id: format!("{type_name}_1"),
            columns: columns
                .iter()
                .map(|(name, kind)| Column {
                    name: (*name).to_owned(),
                    kind: *kind,
                })
                .collect(),
            rows: rows
                .iter()
                .map(|row| row.iter().map(|value| (*value).to_owned()).collect())
                .collect(),
        }
    }

    #[test]
    fn an_attack_has_the_int_id_of_its_damage_type() {
        use ColumnKind::{Number, String as Text};
        let types = slash_and_thrust();
        // Retail rows of `javelindata_damagetable_damned_commander_ftue`: the stab's phase-two row
        // has a quarter fire, its phase-one row none.
        let attacks = sheet(
            "DamageData",
            &[
                ("DamageID", Text),
                ("DamageType", Text),
                ("BlockStaminaDmgMod", Text),
                ("Affixes", Text),
            ],
            &[
                &["1H_Sword_Attack1", "Slash", "0.4", ""],
                &[
                    "1H_Sword_Attack2",
                    "Thrust",
                    "0.28000000000000003",
                    "AI_FIreDMG_25",
                ],
                &["Unknown_Type", "Mystery", "", "No_Such_Affix"],
                &["No_Type", "", "x", ""],
            ],
        );
        let affixes = sheet(
            "AffixStatData",
            &[
                ("StatusID", Text),
                ("DamagePercentage", Number),
                ("DamageType", Text),
            ],
            &[&["AI_FireDMG_25", "0.25", "Thrust"]],
        );
        let tables = Tables {
            damage_type_data: vec![Table::fill("types", &types).expect("types")],
            damage_data: vec![Table::fill("attacks", &attacks).expect("attacks")],
            affix_stat_data: vec![Table::fill("affixes", &affixes).expect("affixes")],
            ..Tables::default()
        };
        let source = CombatSource::from_tables(&tables);
        let types: Vec<(&str, Option<u8>)> = source
            .attacks
            .iter()
            .map(|row| (row.damage_id.as_str(), row.damage_type))
            .collect();
        assert_eq!(
            types,
            [
                ("1H_Sword_Attack1", Some(4)),
                ("1H_Sword_Attack2", Some(5)),
                ("Unknown_Type", None),
                ("No_Type", None),
            ]
        );
        let stab = &source.attacks[1];
        assert_eq!(stab.table, "DamageData_1", "the sheet's unique id");
        assert!((stab.block_stamina_mod - 0.28).abs() < 1e-9);
        assert_eq!(
            stab.affix,
            Some(AffixDamage {
                share: 0.25,
                damage_type: 5,
                category: DamageCategory::Physical,
                additive: false,
            }),
            "the row writes the affix in another case, as `Attack_Swipe_Water` of build 25810808"
        );
        assert_eq!(source.attacks[0].affix, None);
        assert_eq!(source.attacks[2].affix, None, "an affix without a row");
        assert_eq!(source.attacks[3].block_stamina_mod, 0.0, "not a number");
    }

    /// `1H_Sword_Attack2` (build 25810808): base push 0.5 m, against a creature 1.25 m.
    #[test]
    fn a_creature_takes_the_ai_cells_of_a_hit() {
        let hit = |push_ai: Option<f64>| {
            let row: DamageData = serde_json::from_value(serde_json::json!({
                "damage_id": "1H_Sword_Attack2",
                "attack_type": "Light",
                "power_level": 1,
                "power_level_ai": 2,
                "block_power_level": 1,
                "impact_distance_y": 0.5,
                "impact_distance_y_ai": push_ai,
                "impact_decay_rate": 0.8,
            }))
            .expect("a row");
            CreatureHit::of_row(&row)
        };
        let creature = hit(Some(1.25));
        assert_eq!(creature.kind, HitKind::Light);
        assert_eq!(
            (creature.power_level(false), creature.power_level(true)),
            (2, 1)
        );
        assert_eq!(creature.push(false, false), (1.25, 0.8));
        assert_eq!(
            hit(None).push(false, false),
            (0.5, 0.8),
            "an empty cell takes the base one"
        );
    }

    /// Retail 3601 (build 25810808): the sand elemental's shard under a fire and an arcane buff
    /// hit in three parts and its explosion, in the same tick, in one.
    #[test]
    fn an_object_a_creature_leaves_hits_without_the_parts_of_its_effects() {
        let takes = |damage_id: &str| {
            AttackRow {
                damage_id: damage_id.to_owned(),
                ..source().attacks[0].clone()
            }
            .takes_held_affixes()
        };
        assert!(takes("ShardSpike"));
        assert!(!takes("ShardSpikeExplosion"));
        assert!(!takes("rock_fall_player"));
        // retail 3601: both grenade hits of a commander under a fire buff have one part
        assert!(!takes("grenade_explosion"));
    }

    #[test]
    fn an_attacker_far_above_its_target_turns_a_level_0_hit_into_level_1() {
        // `LevelDisparityData` (build 25810808): 10 to 20 levels above, level 0 becomes 1; the
        // test table holds the row of 10.
        let data = data();
        let shifted = Some(IncomingHit {
            power_level: 1,
            hit_stun: 20,
        });
        for (power_level, gap, expected, why) in [
            (0, Some(10), shifted, "ten above"),
            (0, Some(25), shifted, "past the last row"),
            (0, Some(9), None, "no row of 9"),
            (0, Some(-30), None, "far below"),
            (0, None, None, "a player without a row"),
            (2, Some(10), None, "the row shifts level 0 only"),
        ] {
            assert_eq!(data.incoming_hit(power_level, gap), expected, "{why}");
        }
    }

    /// Build 25810808 player table: `2H_Spear_PrimaryAttack_End` has `HitStun_AI` 20 and
    /// `HitStun` 15; `2H_Spear_PrimaryAttack` has no `HitStun_AI` and `HitStun` 15.
    #[test]
    fn a_creature_takes_the_ai_stun_of_a_row_else_its_base_stun() {
        assert_eq!(
            creature_hit_stun(Some(20), Some(15)),
            20,
            "the spear's third light"
        );
        assert_eq!(
            creature_hit_stun(None, Some(15)),
            15,
            "the spear's first light"
        );
        assert_eq!(creature_hit_stun(None, None), 0, "no stun");
    }

    /// Build 25810808: the brute's `Attack_Pull_2` (-5, block 0, crit -5) and Wind Chill's push
    /// `IceMagic_WindChill` (15, block 12).
    #[test]
    fn a_rows_impact_goes_by_the_hits_outcome() {
        let along = |metres| Impact {
            push_m: [0.0, metres, 0.0],
            ..Impact::default()
        };
        let row = |hit, blocked, crit| ImpactRow {
            index: 0,
            hit: along(hit),
            blocked: along(blocked),
            crit: along(crit),
            no_reaction: false,
        };
        let brute = row(-5.0, 0.0, -5.0);
        assert!((brute.of_hit(false, true).pull_m() - 5.0).abs() < 1e-9);
        assert!(brute.of_hit(true, false).pull_m().abs() < 1e-9, "blocked");
        let wind_chill = row(15.0, 12.0, 15.0);
        assert!(wind_chill.of_hit(false, false).pull_m().abs() < 1e-9);
        assert_eq!(wind_chill.of_hit(true, false), along(12.0), "a push");
    }

    /// Build 25810808: 684 of 4,924 damage rows have `NoReaction`, as `Undead_GraveDigger_Siphon`.
    #[test]
    fn an_impact_knows_a_row_with_no_reaction() {
        let no_reaction = |cell: Option<bool>| {
            let row: DamageData = serde_json::from_value(serde_json::json!({
                "damage_id": "Undead_GraveDigger_Siphon",
                "no_reaction": cell,
            }))
            .expect("a row");
            ImpactRow::of_row(0, &row).no_reaction
        };
        assert!(no_reaction(Some(true)));
        assert!(!no_reaction(Some(false)) && !no_reaction(None));
    }

    #[test]
    fn a_hit_takes_its_weapons_stagger_damage_times_its_rows_modifier() {
        let row = AttackRow {
            stagger_mod: 0.5,
            stun_breakout: 0.0,
            forced: false,
            ..source().attacks[0].clone()
        };
        let weapon = WeaponRow {
            stagger_damage: 100.0,
            ..sword_row()
        };
        assert!((row.stagger(&weapon) - 50.0).abs() < 1e-9);
    }

    #[test]
    fn a_blocked_hit_takes_the_retail_stamina() {
        // Retail tutorial, warhammer of `BlockStability` 27: the legionnaire's
        // `Legionnaire_LightStab` (0.2) with `Legion_1HSpear` (100) took 14.6, Thorpe's
        // `Attack_Stab_02` (0.28) with his sword (125) 25.55.
        let warhammer = 27.0;
        let row = |mod_: f64| AttackRow {
            block_stamina_mod: mod_,
            blockable: true,
            ranged: false,
            category: DamageCategory::Physical,
            ..source().attacks[0].clone()
        };
        let weapon = |damage: f64| WeaponRow {
            block_stamina_damage: damage,
            ..sword_row()
        };
        assert!((row(0.2).block_stamina(&weapon(100.0), warhammer) - 14.6).abs() < 1e-9);
        assert!((row(0.28).block_stamina(&weapon(125.0), warhammer) - 25.55).abs() < 1e-9);
    }

    const PLAYER_HEALTH: u32 = 856;
    const LEVEL: u32 = 20;
    const LEVEL_HEALTH: f64 = 1872.2;
    const LEVEL_DAMAGE: f64 = 686.1;
    const LEVEL_ARMOR: f64 = 109.336;
    const SWORD_ITEM: &str = "1hSwordT1";
    /// The swordsman's starter chest and its stats row (build 25810808).
    const CHEST_ITEM: &str = "SwordsmanArchetypeChest";
    const CHEST_STATS: &str = "HeavyChest_Balanced";
    const CHEST: ArmorRow = ArmorRow {
        rating_share: 0.35,
        physical_scale: 0.874_996_5,
        elemental_scale: 0.874_996_5,
    };
    /// A sword's open-world PvP adjustment in the test table.
    const SWORD_PVP_ADJUSTMENT: f64 = -0.1;
    /// The bow's (retail -0.253); no test item is a bow.
    const BOW_PVP_ADJUSTMENT: f64 = -0.253;
    const POTION_COOLDOWN_S: u32 = 25;
    const POTION_HEAL: f64 = 400.0;
    const POTION_SHARE: f64 = 0.1;
    const BOAR_HEALTH_MOD: f64 = 0.5;
    const BOAR_DAMAGE_MOD: f64 = 0.8;
    const SWORD_BASE: f64 = 64.0;
    const LIGHT: &str = "1H_Sword_Attack1";
    const HEAVY: &str = "1H_Sword_Attack2";
    const PELLET: &str = "Blunderbuss_Primary_Attack";
    const PLAYER_TABLE: &str = "DamageTable";
    const STEALTH_SENSES: StealthSenses = StealthSenses {
        sight_m: -9.5,
        hearing_m: -100.0,
    };

    fn rows() -> CombatRows {
        CombatRows {
            player_vitals_id: "Player".to_owned(),
            weapon_id: "SwordT1".to_owned(),
            damage_table: PLAYER_TABLE.to_owned(),
        }
    }

    fn boar() -> MobType {
        MobType {
            health_mod: BOAR_HEALTH_MOD,
            category_health_mod: 1.0,
            damage_mod: BOAR_DAMAGE_MOD,
            category_damage_mod: 1.0,
            creature_type: Some("Beast".to_owned()),
            guard: None,
            card_vitals: CardVitals::default(),
            scale: PLAIN_SCALE,
            difficulty_tier: None,
            taken_by_type: Vec::new(),
            door_ms: 0,
        }
    }

    /// game data: 6 s of a skeleton, 9.2 s of Imhotep, 9,999 s of a tiger of Ebonscale and Isabella
    #[test]
    fn a_door_of_hours_is_none_but_that_of_isabella() {
        const TIGER: &str = "Corrupted_Tiger_Named_DG_Ebonscale_00_01";
        const ISABELLA: &str = "Isabella_DG_ShatterMtn_Phase2_00";
        let doors = [None, Some(6.0), Some(9.2), Some(9_999.0)];
        let of = |row: &str| doors.map(|seconds| door_ms_of(row, seconds));
        assert_eq!(of(TIGER), [0, 6_000, 9_200, 0]);
        assert_eq!(of(ISABELLA), [0, 6_000, 9_200, 9_999_000]);
    }

    #[test]
    fn a_shield_mobs_vitals_give_its_guard_and_a_boars_none() {
        // Retail rows (build 25810808): `Damned_1H_Swordsman_M-F_42` and `Boar`.
        let guard = MobGuard::of((50, 50, 2, 1), 1).expect("a guard");
        assert!(
            (guard.regen_per_s - 2.0).abs() < 1e-4,
            "2 per 1 s: {}",
            guard.regen_per_s
        );
        assert!((guard.mitigation - 1.0).abs() < f32::EPSILON);
        assert_eq!(MobGuard::of((1, 0, 0, 0), 0), None);
        assert!(guard.blocks());
    }

    #[test]
    fn a_bears_stamina_is_a_guard_that_never_blocks_and_its_grit_takes_most_of_a_hits_stagger() {
        // Retail row `Bear_Grizzly_Named_00` (build 25810808): stamina 1,000, tick rate 2 per 0,
        // `BlockDamageMitigation` 0.
        let bear = MobGuard::of((1_000, 1_000, 2, 0), 0).expect("a stamina");
        assert!(!bear.blocks(), "its block stops nothing");
        assert!((bear.stamina_max - 1_000.0).abs() < f32::EPSILON);
        // A great sword heavy: 60 x 1.85.
        const GREAT_SWORD_HEAVY: f32 = 111.0;
        const AFTER_A_STAGGER: f32 = 0.5;
        // A Seraph boss or a humanoid heavy: all of the 0.85; the bear (a large body): 0.75 of it.
        const FULL: GritBody = GritBody::Standard;
        assert!((MobGuard::grit_loss(GREAT_SWORD_HEAVY, 0.0, FULL) - 94.35).abs() < 1e-3);
        assert!(
            (MobGuard::grit_loss(GREAT_SWORD_HEAVY, AFTER_A_STAGGER, FULL) - 47.175).abs() < 1e-3
        );
        assert_eq!(
            MobGuard::grit_loss(GREAT_SWORD_HEAVY, 2.0, FULL),
            0.0,
            "never a gain"
        );
        let large = bear.in_vitals_categories(Some("Bear_Grizzly_Named_00,Hostile,Beast,Predator"));
        assert_eq!(large.grit_body(true), GritBody::Large);
        assert!(
            (MobGuard::grit_loss(GREAT_SWORD_HEAVY, 0.0, large.grit_body(true)) - 70.7625).abs()
                < 1e-3,
            "14 segments of 5 and a part: retail 70.9 to 75"
        );
    }

    /// The large body rule ([`GritBody::of`]) for each group of the fit of
    /// [`LARGE_BODY_GRIT_SHARE`] (retail slices and `VitalsCategories` of build 25810808).
    #[test]
    fn beasts_and_slices_of_the_large_status_effect_fx_take_three_quarters_of_the_grit_share() {
        let guard = MobGuard::of((1_500, 1_500, 2, 0), 0).expect("a stamina");
        let body = |categories: &str, large_fx: bool| {
            guard
                .in_vitals_categories(Some(categories))
                .grit_body(large_fx)
        };
        // The bear: the list and `Beast`.
        assert_eq!(
            body("Bear_Black_59,Hostile,Beast,Predator", true),
            GritBody::Large
        );
        // The Anubian brute, an ogre, a tendril, the remnant: the list, no `Beast`.
        assert_eq!(
            body("Ancient_Amalgam_Remnant,Hostile,Ancient", true),
            GritBody::Large
        );
        // The Motherwell stag and the werewolf lords: `fxscriptlist_npc_statuseffects`, `Beast`.
        assert_eq!(
            body(
                "Elk_Motherwell_Stag,Hostile,Beast,Elemental,Elk,AngryEarth",
                false
            ),
            GritBody::Large
        );
        assert_eq!(
            body(
                "Werewolf_Asena_MSQ_Pt1,Hostile,Beast,Predator,Werewolf",
                false
            ),
            GritBody::Large
        );
        // The Mute Seraph, the dynasty and corruption heavies, Anubian Horus: neither.
        assert_eq!(
            body("Dynasty_Heavy,Hostile,Corrupted", false),
            GritBody::Standard
        );
        assert_eq!(
            body(
                "AnubianGuardian_Horus_DG_BrimstoneSands_00,Hostile,Ancient,AnubianIdol",
                false
            ),
            GritBody::Standard
        );
        // A category that only holds the word is not `Beast`; spaces around an entry are.
        assert_eq!(body("Hostile,BeastBoss", false), GritBody::Standard);
        assert_eq!(body("Hostile, Beast", false), GritBody::Large);
        assert_eq!(
            MobGuard::of((1_500, 1_500, 2, 0), 0)
                .expect("a stamina")
                .in_vitals_categories(None)
                .grit_body(false),
            GritBody::Standard,
            "a row without categories"
        );
        assert!((GritBody::Large.share() - LARGE_BODY_GRIT_SHARE).abs() < f32::EPSILON);
        assert!((GritBody::Standard.share() - 1.0).abs() < f32::EPSILON);
    }

    /// The regen of each kind of guard: 2 per 1 s and 2 per 0 s (`Inquisitor_Warden`) are 2 per
    /// second; a held `StaminaRate` of 5 (`AI_EvilKnight_Rally`) makes it 12 per second, one
    /// segment of 5 points in 0.417 s; a rate below -1 stops it.
    #[test]
    fn a_guards_regen_is_its_tick_rate_per_delay_times_one_plus_the_held_stamina_rate() {
        const PLAIN_REGEN: f32 = 2.0;
        const RALLY_RATE: f32 = 5.0;
        const RALLY_REGEN: f32 = 12.0;
        const EXHAUST_RATE: f32 = -1.5;
        let close = |left: f32, right: f32| (left - right).abs() < 1e-4;
        let common = MobGuard::of((50, 50, 2, 1), 1).expect("a guard");
        let warden = MobGuard::of((75, 75, 2, 0), 1).expect("a guard");
        for guard in [common, warden] {
            assert!(close(guard.regen_with(0.0), PLAIN_REGEN), "{guard:?}");
            assert!(
                close(guard.regen_with(RALLY_RATE), RALLY_REGEN),
                "{guard:?}"
            );
            assert!(close(guard.regen_with(EXHAUST_RATE), 0.0), "{guard:?}");
        }
    }

    /// A guard's category multiplies its max and initial stamina, not its regen
    /// (`Evil_Knight_Mace_DG_GreatCleave01_00`: max 50, `Dungeon` mod 4, 40 segments of 5).
    #[test]
    fn a_guards_category_stamina_mod_multiplies_its_max_and_initial_stamina() {
        const DUNGEON_STAMINA_MOD: f64 = 4.0;
        const DUNGEON_GUARD_MAX: f32 = 200.0;
        let guard = MobGuard::of((50, 50, 2, 1), 1).expect("a guard");
        let dungeon = guard.in_category(DUNGEON_STAMINA_MOD);
        assert!((dungeon.stamina_max - DUNGEON_GUARD_MAX).abs() < f32::EPSILON);
        assert!((dungeon.stamina_initial - DUNGEON_GUARD_MAX).abs() < f32::EPSILON);
        assert!((dungeon.regen_per_s - guard.regen_per_s).abs() < f32::EPSILON);
        let mut source = source();
        source.base_types = vec![(
            "Knight_20".to_owned(),
            MobType {
                creature_type: Some("Dungeon".to_owned()),
                guard: Some(guard),
                ..boar()
            },
        )];
        source.categories = vec![(
            "Dungeon".to_owned(),
            CategoryMods {
                health: 1.0,
                damage: 1.0,
                stamina: DUNGEON_STAMINA_MOD,
            },
        )];
        let data = CombatData::build(source, &rows()).expect("data");
        let knight = data.mob_type(lowercase_crc32("Knight_20")).expect("knight");
        assert_eq!(knight.guard, Some(dungeon), "the content applies the mod");
    }

    /// A guard loses 0.75 of a blocked hit's block stamina: a hatchet light (30 x 0.4) takes 9.
    #[test]
    fn a_blocked_hit_takes_three_quarters_of_its_block_stamina_from_a_mob_guard() {
        const HATCHET_LIGHT_BLOCK_STAMINA: f32 = 30.0 * 0.4;
        const HATCHET_LIGHT_LOSS: f32 = 9.0;
        assert!(
            (MobGuard::blocked_loss(HATCHET_LIGHT_BLOCK_STAMINA) - HATCHET_LIGHT_LOSS).abs() < 1e-4
        );
    }

    /// A `VitalsBaseData` guard row of `BlockStaminaCost` 0 (retail `Evil_Knight_Heavy`: 250,
    /// 250, 2 per 0, mitigation 1) gives the same guard as one of 0.8 (the guards the share was
    /// fitted to), so a blocked hit takes the same share from it ([`MOB_GUARD_STAMINA_SHARE`]).
    #[test]
    fn a_guard_row_of_block_stamina_cost_0_gives_the_same_guard_as_one_of_0_8() {
        use ColumnKind::{Boolean, Number, String as Text};
        const ZERO_COST: &str = "Evil_Knight_Heavy";
        const FITTED_COST: &str = "Fitted_Guard";
        let rows = sheet(
            "VitalsBaseData",
            &[
                ("VitalsID", Text),
                ("CanDropLoot", Boolean),
                ("HealthInitial", Text),
                ("HealthMin", Number),
                ("StaminaBaseMax", Number),
                ("StaminaInitial", Number),
                ("StaminaBaseTickRate", Number),
                ("StaminaTickDelay", Number),
                ("BlockDamageMitigation", Number),
                ("BlockStaminaCost", Number),
            ],
            &[
                &[ZERO_COST, "1", "100", "0", "250", "250", "2", "0", "1", "0"],
                &[
                    FITTED_COST,
                    "1",
                    "100",
                    "0",
                    "250",
                    "250",
                    "2",
                    "0",
                    "1",
                    "0.8",
                ],
            ],
        );
        let tables = Tables {
            vitals_base_data: vec![Table::fill("vitals", &rows).expect("vitals")],
            ..Tables::default()
        };
        let source = CombatSource::from_tables(&tables);
        let guard = |id: &str| {
            source
                .base_types
                .iter()
                .find(|(row, _)| row == id)
                .and_then(|(_, mob)| mob.guard)
        };
        let zero = guard(ZERO_COST).expect("a guard");
        assert_eq!(Some(zero), guard(FITTED_COST));
        assert!((zero.stamina_max - 250.0).abs() < f32::EPSILON);
    }

    /// A `VitalsBaseData` row's `VitalsCategories` make its guard a beast's (retail cells:
    /// `Werewolf_Asena_MSQ_Pt1` and `Dynasty_Heavy`, build 25810808).
    #[test]
    fn a_vitals_row_whose_categories_hold_beast_gives_a_beasts_guard() {
        use ColumnKind::{Boolean, Number, String as Text};
        const WEREWOLF: &str = "Werewolf_Asena_MSQ_Pt1";
        const DYNASTY_HEAVY: &str = "Dynasty_Heavy";
        let rows = sheet(
            "VitalsBaseData",
            &[
                ("VitalsID", Text),
                ("CanDropLoot", Boolean),
                ("HealthInitial", Text),
                ("HealthMin", Number),
                ("StaminaBaseMax", Number),
                ("StaminaInitial", Number),
                ("StaminaBaseTickRate", Number),
                ("StaminaTickDelay", Number),
                ("BlockDamageMitigation", Number),
                ("VitalsCategories", Text),
            ],
            &[
                &[
                    WEREWOLF,
                    "1",
                    "100",
                    "0",
                    "1500",
                    "1500",
                    "2",
                    "0",
                    "0",
                    "Werewolf_Asena_MSQ_Pt1,Hostile,Beast,Predator,Werewolf",
                ],
                &[
                    DYNASTY_HEAVY,
                    "1",
                    "100",
                    "0",
                    "500",
                    "500",
                    "2",
                    "0",
                    "1",
                    "Dynasty_Heavy,Hostile,Corrupted",
                ],
            ],
        );
        let tables = Tables {
            vitals_base_data: vec![Table::fill("vitals", &rows).expect("vitals")],
            ..Tables::default()
        };
        let source = CombatSource::from_tables(&tables);
        let guard = |id: &str| {
            source
                .base_types
                .iter()
                .find(|(row, _)| row == id)
                .and_then(|(_, mob)| mob.guard)
                .expect("a guard")
        };
        assert!(guard(WEREWOLF).beast);
        assert!(!guard(DYNASTY_HEAVY).beast);
    }

    /// The occultist's starter ice gauntlet, its stats row and the row's `MannequinTag` (retail
    /// rows, build 25810808).
    const ICE_GAUNTLET_ITEM: &str = "OccultistArchetype_1hGauntletIce";
    const ICE_GAUNTLET_STATS: &str = "1hElementalGauntlet_IceT2";
    const ICE_GAUNTLET_TAGS: &str = "MagicGauntlet,Ice";
    /// The ice gauntlet's `RangedAttackProfile`.
    const ICE_PROFILE: &str = "IceMagic";
    /// The shot of the gun mobs, with its `DamageModifier`.
    const SHOT_AMMO: &str = "ShotT2";
    const SHOT_AMMO_DAMAGE: f64 = 1.2;

    fn sword_row() -> WeaponRow {
        WeaponRow {
            base_damage: SWORD_BASE,
            crit_chance: 0.03,
            crit_multiplier: 1.3,
            scaling: [0.0; ATTRIBUTE_COUNT],
            spread_shot: false,
            max_loaded_ammo: 0,
            reload_ms: 0,
            stance: stance_key("1H_Melee,Sword"),
            block_stamina_damage: 0.0,
            block_stability: 0.0,
            ranged_block: None,
            stagger_damage: 0.0,
            shot_damage: PLAIN_MOD,
        }
    }

    /// A heart rune of the build: its stats row grants its ability while worn.
    const RUNE_ITEM: &str = "RuneDetonateT3A";
    const RUNE_STATS: &str = "RuneDetonateT1";
    const RUNE_ABILITY: &str = "Ability_Rune_Detonate";

    /// The dryad shaman's bomb (`javelindata_spelltable_ai`, build 25810808).
    const MOB_SPELL: &str = "Dryad_Bomb";
    const MOB_SPELL_ROW: &str = "Mushroom";
    const MOB_SPELL_RADIUS_M: f32 = 3.0;

    /// The cells of four rows of build 25810808.
    #[test]
    fn an_area_without_a_ranged_profile_opens_on_its_caster() {
        let of =
            |cells: serde_json::Value| SpellPlace::of(&serde_json::from_value(cells).expect("row"));
        let slam = of(serde_json::json!({
            "spell_id": "AI_Evil_Knight_Fire_Champion_Execution",
            "casting_types": "AoE", "char_rel_pos_offset_y": 3.25, "cast_distance": 1.0,
        }));
        assert!(slam.on_caster && !slam.on_target && !slam.ends_with_caster);
        assert_eq!(slam.offset_m, [0.0, 3.25, 0.0]);
        let eruption = of(serde_json::json!({
            "spell_id": "AI_Evil_Knight_Fire_Champion_Eruption", "casting_types": "AoE",
            "ranged_attack_profile": "AI_Ranged_AOE", "end_on_caster_death": true,
        }));
        assert!(!eruption.on_caster && eruption.ends_with_caster);
        let wave = of(serde_json::json!({
            "spell_id": "AI_Thorpe_MistShockwave_Projectile_Cleave1",
            "casting_types": "Projectile", "proj_pos_offset_x": 0.5, "proj_pos_offset_z": -0.85,
        }));
        assert!(wave.on_caster, "its slice moves it");
        assert_eq!(wave.offset_m, [0.5, 0.0, -0.85]);
        let fission = of(serde_json::json!({
            "spell_id": "AI_PalatineArcher_Lost_Fission", "casting_types": "Direct",
            "use_direct_target_as_attach_owner": true,
        }));
        assert!(!fission.on_caster && fission.on_target);
    }

    #[test]
    fn only_the_spells_of_a_vampire_on_its_meatbag_take_one_friend() {
        let of = |id: &str| {
            let cells = serde_json::json!({
                "spell_id": id, "casting_types": "Direct", "target_types": "Friend",
                "ignore_self": true,
            });
            SpellPlace::of(&serde_json::from_value(cells).expect("row")).one_friend
        };
        assert!(ONE_FRIEND_SPELLS.into_iter().all(of));
        assert!(!of("Undead_Brute_Consume"), "retail: two at once");
    }

    /// Build 25810808: the lightning of the undead shaman, and the alert of a sun turret.
    #[test]
    fn a_chain_has_its_most_targets_and_its_step() {
        let of =
            |cells: serde_json::Value| SpellPlace::of(&serde_json::from_value(cells).expect("row"));
        let lightning = of(serde_json::json!({
            "spell_id": "Undead_Shaman_Chain_Lightning", "casting_types": "Chain",
            "max_chain_num": 3, "chain_delay_duration": 0.3, "ignore_self": true,
            "use_status_effect_duration": true,
        }));
        let rule = SpellChain {
            most: 3,
            step_ms: 300,
            spares_caster: true,
            at_target: false,
        };
        assert_eq!(lightning.chain, Some(rule));
        assert!(!lightning.lasts_as_effect && !lightning.on_caster);
        let alert = of(serde_json::json!({
            "spell_id": "Dungeon_BrimstoneSands00_SunTurretAlert", "casting_types": "Aoe",
            "duration": -1, "use_status_effect_duration": true,
        }));
        assert!(alert.lasts_as_effect && alert.chain.is_none());
    }

    /// Build 25810808: the buff of a signifer, its mate the meatbag beam, and a ball lightning.
    #[test]
    fn a_chain_of_one_for_all_takes_the_target_of_its_move() {
        let at_target = |targets: &str, most: u32| {
            let cells = serde_json::json!({
                "spell_id": "Legion_Signifer_HeroOfLegion", "casting_types": "Chain",
                "target_types": targets, "max_chain_num": most,
            });
            let place = SpellPlace::of(&serde_json::from_value(cells).expect("row"));
            place.chain.expect("chain").at_target
        };
        assert!(at_target(ALL_TARGETS, 1));
        assert!(!at_target(ALL_TARGETS, 5) && !at_target("Friend", 1) && !at_target("Enemy", 1));
    }

    fn mob_bomb() -> MobSpell {
        let row: crate::generated::SpellData = serde_json::from_value(serde_json::json!({
            "spell_id": MOB_SPELL,
            "radius": MOB_SPELL_RADIUS_M,
            "damage_table_row": MOB_SPELL_ROW,
            "status_effects": "Slow, Rooted",
            "target_types": "Enemy",
            "ranged_attack_profile": "AI_Ranged_AOE",
        }))
        .expect("row");
        MobSpell {
            row: SpellRow::of_data(
                &row,
                None,
                None,
                [None, None],
                (None, Vec::new(), Vec::new()),
            ),
            ranged: row.ranged_attack_profile.is_some(),
            table: row.damage_table.clone(),
            channel_s: None,
            place: SpellPlace::of(&row),
        }
    }

    /// Slice `Elite_Explosion` of build 25810808. The damage volumes of a player's spell stay out of
    /// the creature's copy.
    #[test]
    fn only_a_self_destruct_blast_takes_its_volumes_from_the_ability_table() {
        use crate::player_abilities::{
            GiftVolume, PulseBase, PulsePath, PulseShape, PulseTargets, PulseVolume, SliceTouch,
            SpellBlast, SpellProjectile, SpellTrail,
        };
        use crate::slice_signals::SignalArea;
        use crate::spell_throws::{SpellThrow, ThrowStart};
        const BLAST: &str = "AI_Explosion";
        let named = |id: &str| {
            let mut spell = mob_bomb();
            id.clone_into(&mut spell.row.id);
            spell
        };
        let volume = SpellBlast {
            after_ms: 1_700,
            until_ms: Some(1_900),
            radius_m: 5.0,
            damage_row: "Explosion".to_owned(),
            on_impact: false,
            spares_downed: false,
        };
        let pulse = PulseVolume {
            every_ms: Some(350),
            damage_table: None,
            damage_row: "Undead_GraveDigger_Siphon".to_owned(),
            base: PulseBase::Fixed(6_000),
            from_ms: 0,
            until_ms: None,
            hits: PulseTargets::Players,
            needs_sight: false,
            unblockable: false,
            spares_downed: false,
            shape: PulseShape::Prism {
                corners: vec![[-0.25, 0.5], [0.25, 0.5], [0.0, 3.0]],
                height_m: 3.25,
            },
            path: PulsePath::default(),
            entity: None,
        };
        let gift = GiftVolume {
            from_ms: 0,
            until_ms: None,
            area: SignalArea {
                entity: 1,
                effects: vec!["AI_SulfurBurn".to_owned()],
                removes: Vec::new(),
                remove_on_exit: false,
                initial_delay_ms: 500,
                reapply_ms: 500,
                hits: PulseTargets::Players,
                shape: pulse.shape.clone(),
                path: PulsePath::default(),
            },
        };
        let trail = SpellTrail {
            step_m: 3.0,
            dropped: Box::new(named("AI_Slime_Spawn").row),
        };
        let touch = Box::new(SliceTouch {
            from_ms: 0,
            shape: PulseShape::OfItsSpell,
            path: PulsePath::default(),
            pulses: Vec::new(),
            gifts: Vec::new(),
            gone_ms: 500,
        });
        let projectile = SpellProjectile {
            range_m: 100.0,
            radius_m: 0.3,
            drop_after_m: 0.0,
            flight: Some(crate::player_attacks::Flight {
                base_speed_mps: 20.0,
                extra_speed_mps: 0.0,
                time_for_max_speed_s: 0.0,
                gravity_mps2: 0.0,
                lifetime_s: 5.0,
                launch: None,
            }),
            falloff: None,
            bounce: None,
        };
        let thrown = SpellThrow {
            attack: 63,
            flight: projectile.flight.expect("a flight"),
            range_m: 100.0,
            radius_m: 0.1,
            passes_bodies: true,
            start: ThrowStart::Place([4.0, 0.0, 0.5]),
            turn_rad: 0.0,
            unaimed_pitch_rad: None,
            half_box_m: [3.5, 1.2, 1.0],
            names_spell: true,
            second: None,
            split: None,
        };
        let data = CombatData::build(
            CombatSource {
                mob_spells: vec![named(BLAST), named(MOB_SPELL)],
                ..source()
            },
            &rows(),
        )
        .expect("data")
        .with_player_abilities(PlayerAbilities {
            spells: [BLAST, MOB_SPELL]
                .map(|id| SpellRow {
                    blasts: vec![volume.clone()],
                    pulses: vec![pulse.clone()],
                    gifts: vec![gift.clone()],
                    trail: Some(Box::new(trail.clone())),
                    structures: true,
                    touch: Some(touch.clone()),
                    projectile: Some(projectile),
                    thrown: Some(Box::new(thrown.clone())),
                    ..named(id).row
                })
                .to_vec(),
            ..PlayerAbilities::default()
        });
        let blasts = |id: &str| data.spell_by_id(id).expect("spell").row.blasts.clone();
        assert_eq!(blasts(BLAST), [volume]);
        assert_eq!(blasts(MOB_SPELL), []);
        let spell = data.spell_by_id(MOB_SPELL).expect("spell");
        assert_eq!(spell.row.pulses, [pulse]);
        assert_eq!(spell.row.gifts, [gift]);
        assert_eq!(spell.row.trail.as_deref(), Some(&trail));
        assert!(spell.row.structures);
        assert_eq!(spell.row.touch, Some(touch));
        assert_eq!(spell.row.thrown.as_deref(), Some(&thrown));
    }

    #[test]
    fn a_creature_clip_finds_its_spell_by_name_in_any_case() {
        let data = CombatData::build(source(), &rows()).expect("data");
        let spell = data.spell_by_id("dryad_bomb").expect("spell");
        assert!(spell.ranged);
        assert_eq!(spell.row.damage_row.as_deref(), Some(MOB_SPELL_ROW));
        assert_eq!(spell.row.radius_m, Some(MOB_SPELL_RADIUS_M));
        assert_eq!(spell.row.status_effects, ["Slow", "Rooted"]);
        assert!(data.spell_by_id("Dryad_Unknown").is_none());
    }

    #[test]
    fn a_worn_heart_rune_grants_its_stats_row_ability() {
        let data = CombatData::build(source(), &rows()).expect("data");
        assert_eq!(
            data.equip_ability_of_item("runedetonatet3a"),
            Some(RUNE_ABILITY)
        );
        assert_eq!(data.equip_ability_of_item(SWORD_ITEM), None);
    }

    /// as `Hercyne_Broodmother_HercyneEgg`, whose level row has the id of its base row
    #[test]
    fn a_variant_starts_with_the_share_of_its_base_row() {
        let data = CombatData::build(source(), &rows()).expect("data");
        for (id, share) in [("Boar_20", 0.5), ("Boar_20_Elite", 0.5), ("Grunt", 1.0)] {
            let start = data.start_share(lowercase_crc32(id));
            assert!((start - share).abs() < f64::EPSILON, "{id}: {start}");
        }
    }

    fn source() -> CombatSource {
        CombatSource {
            base_types: vec![("Boar_20".to_owned(), boar())],
            plain_types: vec!["Grunt".to_owned(), "Boar_20".to_owned()],
            variants: vec![("Boar_20_Elite".to_owned(), "Boar_20".to_owned())],
            own_levels: vec![("Boar_20_Elite".to_owned(), LEVEL)],
            start_shares: vec![("Boar_20".to_owned(), 0.5)],
            levels: vec![(
                LEVEL,
                LevelRow {
                    base_max_health: LEVEL_HEALTH,
                    base_damage: LEVEL_DAMAGE,
                    physical_armor_rating: LEVEL_ARMOR,
                    elemental_armor_rating: LEVEL_ARMOR,
                    gear_score: 0,
                },
            )],
            weapons: vec![
                ("SwordT1".to_owned(), sword_row()),
                (
                    ICE_GAUNTLET_STATS.to_owned(),
                    WeaponRow {
                        stance: stance_key(ICE_GAUNTLET_TAGS),
                        ..sword_row()
                    },
                ),
            ],
            ranged_profiles: vec![(ICE_GAUNTLET_STATS.to_owned(), ICE_PROFILE.to_owned())],
            off_hand_tags: Vec::new(),
            weapon_tags: vec![(ICE_GAUNTLET_STATS.to_owned(), ICE_GAUNTLET_TAGS.to_owned())],
            gathering_types: Vec::new(),
            ammo_types: Vec::new(),
            ammo_damage: vec![(SHOT_AMMO.to_owned(), SHOT_AMMO_DAMAGE)],
            effect_affixes: Vec::new(),
            perk_wards: Vec::new(),
            combo_rules: Vec::new(),
            consumables: vec![ConsumableRow {
                id: "PotionHealthT1".to_owned(),
                cooldown_s: POTION_COOLDOWN_S,
                cooldown_id: "SurvivalPotion".to_owned(),
                status_effects: "PotionHeal".to_owned(),
                use_tag: "Potion".to_owned(),
            }],
            heals: vec![("PotionHeal".to_owned(), POTION_HEAL, POTION_SHARE)],
            // As in the retail tables: the potion has no stats row.
            item_classes: vec![(
                SWORD_ITEM.to_owned(),
                "EquippableMainHand+Sword+Melee".to_owned(),
            )],
            pvp_weapon_adjustments: vec![
                ("Sword".to_owned(), SWORD_PVP_ADJUSTMENT),
                ("Bow".to_owned(), BOW_PVP_ADJUSTMENT),
            ],
            power_level_shifts: vec![PowerLevelShift {
                disparity: 10,
                required: 0,
                adjusted: 1,
                adjusted_hit_stun: 20,
            }],
            equip_abilities: vec![(RUNE_STATS.to_owned(), RUNE_ABILITY.to_owned())],
            mob_spells: vec![mob_bomb()],
            item_stats: vec![
                (SWORD_ITEM.to_owned(), "SwordT1".to_owned()),
                ("Shield".to_owned(), "NoWeaponRow".to_owned()),
                (ICE_GAUNTLET_ITEM.to_owned(), ICE_GAUNTLET_STATS.to_owned()),
                (CHEST_ITEM.to_owned(), CHEST_STATS.to_owned()),
                (RUNE_ITEM.to_owned(), RUNE_STATS.to_owned()),
            ],
            thrown_weapons: Vec::new(),
            armors: vec![(CHEST_STATS.to_owned(), CHEST)],
            attacks: [(LIGHT, 1.0, 0), (HEAVY, 1.2, 1), (PELLET, 0.19, 0)]
                .map(|(id, coefficient, threat)| AttackRow {
                    damage_id: id.to_owned(),
                    coefficient,
                    added_damage: 0.0,
                    can_crit: true,
                    threat,
                    threat_multiplier: 1.0,
                    taunt: None,
                    damage_type: None,
                    table: PLAYER_TABLE.to_owned(),
                    block_stamina_mod: 0.0,
                    blockable: true,
                    ranged: false,
                    category: DamageCategory::Physical,
                    affix: None,
                    backstab: true,
                    headshot: true,
                    rune_charge: RuneChargeRow::default(),
                    power_level: 0,
                    hit_stun: 0,
                    creature_hit_stun: 0,
                    creature: CreatureHit::default(),
                    stagger_mod: 0.0,
                    stun_breakout: 0.0,
                    forced: false,
                    ignores_shields: false,
                    impact: ImpactRow::default(),
                })
                .to_vec(),
            stealth_senses: vec![("Beast".to_owned(), STEALTH_SENSES)],
            player_health: vec![("Player".to_owned(), PLAYER_HEALTH)],
            categories: Vec::new(),
        }
    }

    fn data() -> CombatData {
        CombatData::build(source(), &rows()).expect("data")
    }

    #[test]
    fn a_weapon_item_has_the_row_of_its_stats() {
        let data = data();
        assert_eq!(
            data.weapon_of_item("1HSWORDT1")
                .map(|weapon| weapon.base_damage),
            Some(SWORD_BASE)
        );
        assert_eq!(data.weapon_of_item("Shield"), None, "no weapon row");
        assert_eq!(
            data.heal_of_item("potionhealtht1"),
            Some(&HealingConsumable {
                cooldown_s: POTION_COOLDOWN_S,
                cooldown_id: "SurvivalPotion".to_owned(),
                health: POTION_HEAL,
                health_share: POTION_SHARE,
                use_tag: "Potion".to_owned(),
                script: lowercase_crc32("PotionHeal"),
            })
        );
        assert_eq!(
            data.level(LEVEL).map(|level| level.physical_armor_rating),
            Some(LEVEL_ARMOR)
        );
    }

    #[test]
    fn an_attack_is_found_in_its_own_table() {
        let mut source = source();
        // Retail: `1H_Sword_Attack1` is in the player table (1.0) and in NPC tables (0.15).
        source.attacks.push(AttackRow {
            coefficient: 0.15,
            table: "DamnedDamageTable_Damned_FTUE".to_owned(),
            ..source.attacks[0].clone()
        });
        let data = CombatData::build(source, &rows()).expect("data");
        assert_eq!(data.attack(LIGHT).map(|row| row.coefficient), Some(1.0));
        assert_eq!(
            data.table_attack("damneddamagetable_damned_ftue", LIGHT)
                .map(|row| row.coefficient),
            Some(0.15)
        );
        assert_eq!(data.table_attack("NoTable", LIGHT), None);
    }

    /// Build 25810808: `DryadSoldierDamageTable` holds `Damned_1H_Melee_Heavy` (1.63) and no
    /// `Damned_1H_Melee_Heavy_Slash`; `DamnedDamageTable` holds both, with their own values.
    #[test]
    fn a_mob_strike_of_a_slash_row_its_table_lacks_takes_the_table_s_base_row() {
        const HEAVY: &str = "Damned_1H_Melee_Heavy";
        const HEAVY_SLASH: &str = "Damned_1H_Melee_Heavy_Slash";
        const DRYAD: &str = "DryadSoldierDamageTable";
        const DAMNED: &str = "DamnedDamageTable";
        let mut source = source();
        let row = |table: &str, damage_id: &str, coefficient: f64| AttackRow {
            coefficient,
            table: table.to_owned(),
            damage_id: damage_id.to_owned(),
            ..source.attacks[0].clone()
        };
        let rows_of_tables = [
            row(DRYAD, HEAVY, 1.63),
            row(DAMNED, HEAVY, 1.05),
            row(DAMNED, HEAVY_SLASH, 0.75),
        ];
        source.attacks.extend(rows_of_tables);
        let data = CombatData::build(source, &rows()).expect("data");
        let coefficient =
            |table, damage_id| data.mob_attack(table, damage_id).map(|row| row.coefficient);
        assert_eq!(coefficient(DRYAD, HEAVY_SLASH), Some(1.63), "the base row");
        assert_eq!(coefficient(DAMNED, HEAVY_SLASH), Some(0.75), "its own row");
        assert_eq!(coefficient(DRYAD, "Beam"), None, "no row of another table");
        assert_eq!(coefficient(DRYAD, "_Slash"), None);
    }

    #[test]
    fn a_strike_row_is_read_as_itself_then_as_the_base_of_its_slash_name() {
        let ids = |damage_id| mob_row_ids(damage_id).collect::<Vec<_>>();
        assert_eq!(
            ids("Damned_1H_Melee_Heavy_Slash"),
            ["Damned_1H_Melee_Heavy_Slash", "Damned_1H_Melee_Heavy"]
        );
        assert_eq!(ids("Attack_slash"), ["Attack_slash", "Attack"], "any case");
        assert_eq!(ids("Beam"), ["Beam"]);
        assert_eq!(ids("_Slash"), ["_Slash", ""]);
    }

    /// Build 25810808: `AI_Boss_Victory_Wipe` names `GenericBossDamageTable` (`Victory_Wipe`,
    /// coefficient 999); the gorilla boss's own `GorillaBossDamageTable` lacks the row.
    #[test]
    fn a_creature_spell_hits_with_its_own_table_when_the_creature_s_table_lacks_its_row() {
        const WIPE: &str = "Victory_Wipe";
        const GORILLA: &str = "GorillaBossDamageTable";
        const BOSS: &str = "GenericBossDamageTable";
        const DRYAD: &str = "DryadShamanDamageTable";
        let mut source = source();
        let row = |table: &str, damage_id: &str| AttackRow {
            table: table.to_owned(),
            damage_id: damage_id.to_owned(),
            ..source.attacks[0].clone()
        };
        let rows_of_tables = [row(BOSS, WIPE), row(DRYAD, MOB_SPELL_ROW)];
        source.attacks.extend(rows_of_tables);
        let data = CombatData::build(source, &rows()).expect("data");
        let spell = |damage_row: &str, table: Option<&str>| MobSpell {
            row: SpellRow {
                damage_row: Some(damage_row.to_owned()),
                ..mob_bomb().row
            },
            table: table.map(str::to_owned),
            ..mob_bomb()
        };
        let wipe = spell(WIPE, Some(BOSS));
        assert_eq!(data.mob_spell_table(Some(GORILLA), &wipe), Some(BOSS));
        let bomb = spell(MOB_SPELL_ROW, Some(BOSS));
        assert_eq!(
            data.mob_spell_table(Some(DRYAD), &bomb),
            Some(DRYAD),
            "the creature's table holds the row"
        );
        let tableless = spell(WIPE, None);
        assert_eq!(
            data.mob_spell_table(Some(GORILLA), &tableless),
            Some(GORILLA),
            "a spell that names no table"
        );
        assert_eq!(data.mob_spell_table(None, &wipe), Some(BOSS));
    }

    /// The flail stance names `1h_Flail_LightAttack1`; the player table holds
    /// `1H_Flail_LightAttack1` (build 25810808).
    #[test]
    fn an_attack_row_id_matches_in_any_case() {
        let data = CombatData::build(source(), &rows()).expect("data");
        let stance_spelling = LIGHT.to_lowercase();
        assert_eq!(
            data.attack(&stance_spelling)
                .map(|row| row.damage_id.as_str()),
            Some(LIGHT)
        );
    }

    #[test]
    fn two_rows_of_one_table_that_differ_only_in_case_are_refused() {
        let mut source = source();
        source.attacks.push(AttackRow {
            damage_id: LIGHT.to_uppercase(),
            ..source.attacks[0].clone()
        });
        assert!(matches!(
            CombatData::build(source, &rows()),
            Err(CombatDataError::DuplicateAttackRow { .. })
        ));
    }

    /// build 25810808: `Boss_Breath` and 726 other rows have `IgnoreInvulnerable`
    #[test]
    fn a_row_says_that_its_hit_ignores_shields() {
        const BREATH: &str = "Boss_Breath";
        let mut source = source();
        source.attacks.push(AttackRow {
            damage_id: BREATH.to_owned(),
            ignores_shields: true,
            ..source.attacks[0].clone()
        });
        let data = CombatData::build(source, &rows()).expect("data");
        assert!(data.ignores_shields(RowKey::of(PLAYER_TABLE, BREATH)));
        assert!(!data.ignores_shields(RowKey::of(PLAYER_TABLE, LIGHT)));
    }

    #[test]
    fn a_weapon_finds_its_stance() {
        let stance = Stance {
            tags: "1H_Melee,Sword".to_owned(),
            light: None,
            heavy: None,
            charged: None,
            combo: Vec::new(),
            variants: Vec::new(),
            aimed: None,
            aimed_charged: None,
            reactions: Vec::new(),
        };
        let unarmed = Stance {
            tags: String::new(),
            ..stance.clone()
        };
        let data = data().with_player_attacks(PlayerAttacks::of_stances(vec![stance, unarmed]));
        let sword = data.weapon_of_item(SWORD_ITEM).expect("sword");
        assert_eq!(data.armor_of_item("swordsmanarchetypechest"), Some(&CHEST));
        assert_eq!(data.armor_of_item(SWORD_ITEM), None, "a weapon is no armor");
        assert_eq!(
            data.stance(sword.stance).map(|stance| stance.tags.as_str()),
            Some("1H_Melee,Sword")
        );
        assert_eq!(
            data.unarmed_stance().map(|stance| stance.tags.as_str()),
            Some("")
        );
        // The starter ice gauntlet's stats id names no weapon; its row's tags do.
        assert_eq!(
            data.weapon_of_item(ICE_GAUNTLET_ITEM)
                .map(|weapon| weapon.stance),
            Some(stance_key(ICE_GAUNTLET_TAGS))
        );
    }

    /// Retail `DamageTypeData` (build 25810808): Slash 4, Thrust 5.
    fn slash_and_thrust() -> Datasheet {
        use ColumnKind::{Number, String as Text};
        sheet(
            "DamageTypeData",
            &[
                ("TypeID", Text),
                ("IntID", Number),
                ("Category", Text),
                ("DamageBonusAgainst", Text),
                ("DisplayName", Text),
                ("AfflictionFrac", Number),
                ("DamageBonusFrac", Number),
                ("DefenseBonusFrac", Number),
                ("MitigationBonusFrac", Number),
            ],
            &[
                &[
                    "Slash", "4", "Physical", "None", "Slash", "0", "0", "0", "0",
                ],
                &[
                    "Thrust", "5", "Physical", "None", "Thrust", "0", "0", "0", "0",
                ],
            ],
        )
    }

    /// A `VitalsBaseData` row's `WKN*` and `ABS*` cells give the share of a hit of each damage
    /// type it takes (retail cells, build 25810808: `Boar_StarterBeach` `WKNThrust` 0.2,
    /// `Medusa_Maze_01` `ABSThrust` 0.3, `IoN_Lost_Thorpe_Relic` `ABSSlash` 1).
    #[test]
    fn a_vitals_row_gives_the_share_of_each_damage_type_it_takes() {
        use ColumnKind::{Boolean, Number, String as Text};
        const BOAR: &str = "Boar_StarterBeach";
        const MEDUSA: &str = "Medusa_Maze_01";
        const RELIC: &str = "IoN_Lost_Thorpe_Relic";
        const SLASH: u8 = 4;
        const THRUST: u8 = 5;
        let rows = sheet(
            "VitalsBaseData",
            &[
                ("VitalsID", Text),
                ("CanDropLoot", Boolean),
                ("HealthInitial", Text),
                ("HealthMin", Number),
                ("WKNThrust", Number),
                ("ABSThrust", Number),
                ("ABSSlash", Number),
            ],
            &[
                &[BOAR, "1", "100", "0", "0.2", "0", "0"],
                &[MEDUSA, "1", "100", "0", "0", "0.3", "0"],
                &[RELIC, "1", "100", "0", "0", "0", "1"],
            ],
        );
        let tables = Tables {
            vitals_base_data: vec![Table::fill("vitals", &rows).expect("vitals")],
            damage_type_data: vec![Table::fill("types", &slash_and_thrust()).expect("types")],
            ..Tables::default()
        };
        let source = CombatSource::from_tables(&tables);
        let share = |id: &str, tag: u8| {
            source
                .base_types
                .iter()
                .find(|(row, _)| row == id)
                .map(|(_, mob)| mob.taken_share(tag))
                .expect("the row")
        };
        let near = |share: f64, wanted: f64| (share - wanted).abs() < f64::EPSILON;
        assert!(near(share(BOAR, THRUST), 1.2), "a weakness adds its share");
        assert!(near(share(BOAR, SLASH), 1.0), "another type is plain");
        assert!(
            near(share(MEDUSA, THRUST), 0.7),
            "an absorption takes its share"
        );
        assert!(
            near(share(RELIC, SLASH), 0.0),
            "a full absorption takes all"
        );
        assert!(near(share(RELIC, THRUST), 1.0));
    }

    #[test]
    fn mob_types_come_from_vitals_base_first() {
        let data = data();
        assert_eq!(data.mob_type(lowercase_crc32("boar_20")), Some(&boar()));
        assert_eq!(data.mob_type(lowercase_crc32("BOAR_20")), Some(&boar()));
    }

    #[test]
    fn a_creature_type_multiplies_the_mods() {
        let mut source = source();
        source.categories = vec![(
            "Beast".to_owned(),
            CategoryMods {
                health: 2.0,
                damage: 1.5,
                stamina: 1.0,
            },
        )];
        let data = CombatData::build(source, &rows()).expect("data");
        let boar = data.mob_type(lowercase_crc32("Boar_20")).expect("boar");
        assert_eq!(boar.health_mod, BOAR_HEALTH_MOD);
        assert_eq!(boar.category_health_mod, 2.0);
        assert_eq!(boar.damage_mod, BOAR_DAMAGE_MOD);
        assert_eq!(boar.category_damage_mod, 1.5);
        let elite = data
            .mob_type(lowercase_crc32("Boar_20_Elite"))
            .expect("variant");
        assert_eq!(elite.category_health_mod, 2.0, "a variant too");
    }

    #[test]
    fn a_type_only_in_vitals_data_gets_mods_of_one() {
        let grunt = data()
            .mob_type(lowercase_crc32("Grunt"))
            .cloned()
            .expect("grunt");
        assert_eq!(grunt, MobType::PLAIN);
    }

    #[test]
    fn a_variant_takes_the_type_of_its_base() {
        assert_eq!(
            data().mob_type(lowercase_crc32("Boar_20_Elite")),
            Some(&boar())
        );
        assert_eq!(data().mob_type(lowercase_crc32("Nobody")), None);
    }

    #[test]
    fn a_variant_that_names_another_row_counts_before_its_own_base_row() {
        const DOUBLE: &str = "Boar_Double";
        let mut source = source();
        source.base_types.push((DOUBLE.to_owned(), MobType::PLAIN));
        source.variants.extend([
            (DOUBLE.to_owned(), "Boar_20".to_owned()),
            (DOUBLE.to_owned(), DOUBLE.to_owned()),
        ]);
        let data = CombatData::build(source, &rows()).expect("data");
        assert_eq!(data.mob_type(lowercase_crc32(DOUBLE)), Some(&boar()));
    }

    #[test]
    fn levels_are_read_by_level() {
        let data = data();
        assert_eq!(
            data.level(LEVEL).map(|row| row.base_damage),
            Some(LEVEL_DAMAGE)
        );
        assert_eq!(data.level(LEVEL + 1), None);
    }

    #[test]
    fn missing_config_rows_are_errors() {
        let mut no_player = rows();
        no_player.player_vitals_id = "Ghost".to_owned();
        assert!(matches!(
            CombatData::build(source(), &no_player),
            Err(CombatDataError::MissingPlayer(_))
        ));
        let mut no_weapon = rows();
        no_weapon.weapon_id = "Spoon".to_owned();
        assert!(matches!(
            CombatData::build(source(), &no_weapon),
            Err(CombatDataError::MissingWeapon(_))
        ));
        assert!(matches!(
            CombatData::from_tables(&Tables::default(), &rows()),
            Err(CombatDataError::MissingPlayer(_))
        ));
    }

    #[test]
    fn the_player_health_is_the_initial_of_its_row() {
        assert_eq!(data().player_base_health(), PLAYER_HEALTH);
    }

    #[test]
    fn the_weapon_and_its_attacks_are_kept() {
        let data = data();
        assert_eq!(data.weapon().base_damage, SWORD_BASE);
        assert_eq!(data.attack(HEAVY).map(|row| row.threat), Some(1));
        assert_eq!(data.attack("Other"), None);
    }

    #[test]
    fn stealth_hides_from_the_creature_types_of_the_table() {
        let data = data();
        assert_eq!(data.stealth_senses(Some("Beast")), Some(STEALTH_SENSES));
        assert_eq!(data.stealth_senses(Some("Dragon")), None);
        assert_eq!(data.stealth_senses(None), None);
    }

    #[test]
    fn a_weapon_item_has_the_item_classes_of_its_row() {
        let data = CombatData::build(source(), &rows()).expect("data");
        assert!(
            data.weapon_item_classes("1hswordt1")
                .iter()
                .any(|class| class == "Sword")
        );
        assert!(data.weapon_item_classes("NoSuchItem").is_empty());
    }

    #[test]
    fn a_weapon_class_in_the_pvp_balance_scales_its_pvp_damage() {
        let data = CombatData::build(source(), &rows()).expect("data");
        assert!((data.pvp_damage_factor("1HSWORDT1") - (1.0 + SWORD_PVP_ADJUSTMENT)).abs() < 1e-9);
        assert!((data.pvp_damage_factor(ICE_GAUNTLET_ITEM) - 1.0).abs() < 1e-9);
        assert!((data.pvp_damage_factor("NoSuchItem") - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_weapon_item_has_the_ranged_profile_of_its_stats_row() {
        let data = CombatData::build(source(), &rows()).expect("data");
        assert_eq!(
            data.ranged_profile_of_item(&ICE_GAUNTLET_ITEM.to_uppercase()),
            Some(ICE_PROFILE)
        );
        assert_eq!(data.ranged_profile_of_item("1hSwordT1"), None, "no profile");
        assert_eq!(data.ranged_profile_of_item("NoSuchItem"), None);
    }

    /// `Legion_Inspire_Buff` and its affix as build 25810808 has them.
    #[test]
    fn an_effect_with_on_hit_damage_has_its_affix() {
        use ColumnKind::{Boolean, Number, String as Text};
        const EFFECT: &str = "Legion_Inspire_Buff";
        let affixes = sheet(
            "AffixStatData",
            &[
                ("StatusID", Text),
                ("DamagePercentage", Number),
                ("DamageType", Text),
                ("IsAdditiveDamage", Boolean),
            ],
            &[&["AI_CorruptionDMG_10_Additive", "0.1", "Slash", "1"]],
        );
        let effects = serde_json::json!([
            { "status_id": EFFECT, "on_hit_affixes": "AI_CorruptionDMG_10_Additive" },
            { "status_id": "No_Affix" },
        ]);
        let tables = Tables {
            damage_type_data: vec![Table::fill("types", &slash_and_thrust()).expect("types")],
            affix_stat_data: vec![Table::fill("affixes", &affixes).expect("affixes")],
            status_effect_data: vec![Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: serde_json::from_value(effects).expect("rows"),
            }],
            ..Tables::default()
        };
        let affix = AffixDamage {
            share: 0.1,
            damage_type: 4,
            category: DamageCategory::Physical,
            additive: true,
        };
        let effect_affixes = CombatSource::from_tables(&tables).effect_affixes;
        assert_eq!(effect_affixes, [(EFFECT.to_owned(), affix)]);
        let data = CombatData::build(
            CombatSource {
                effect_affixes,
                ..source()
            },
            &rows(),
        )
        .expect("data");
        assert_eq!(data.effect_affixes(), [(lowercase_crc32(EFFECT), affix)]);
    }

    /// the shape of `PerkID_Gem_IceWard4` (build 25810808: `ABSIce` 0.04, no scale by gear
    /// score); retail 3601: each worn copy adds
    #[test]
    fn worn_ward_gems_add_by_damage_type() {
        use ColumnKind::{Number, String as Text};
        const GEM: &str = "PerkID_Gem_Test";
        const OPEN_WORLD_WARD: &str = "PerkID_Open_World_Ward";
        const GEAR_SCORE: u32 = 800;
        const SLASH: u8 = 4;
        const THRUST: u8 = 5;
        let affixes = sheet(
            "AffixStatData",
            &[("StatusID", Text), ("ABSSlash", Number)],
            &[&["Test_Ward", "0.04"], &["No_Ward", ""]],
        );
        let perks = serde_json::json!([
            { "perk_id": GEM, "affix": "test_ward", "channel": 0, "condition_event": "", "perk_type": "Gem" },
            { "perk_id": "PerkID_Other", "affix": "No_Ward", "channel": 0, "condition_event": "", "perk_type": "Gem" },
            { "perk_id": OPEN_WORLD_WARD, "affix": "Test_Ward", "channel": 0, "condition_event": "", "perk_type": "Generated", "only_in_open_world": true },
        ]);
        let tables = Tables {
            damage_type_data: vec![Table::fill("types", &slash_and_thrust()).expect("types")],
            affix_stat_data: vec![Table::fill("affixes", &affixes).expect("affixes")],
            perk_data: vec![Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: serde_json::from_value(perks).expect("rows"),
            }],
            ..Tables::default()
        };
        let perk_wards = CombatSource::from_tables(&tables).perk_wards;
        assert_eq!(perk_wards.len(), 2);
        let data = CombatData::build(
            CombatSource {
                perk_wards,
                ..source()
            },
            &rows(),
        )
        .expect("data");
        let worn = [(GEM, GEAR_SCORE), (GEM, GEAR_SCORE), ("PerkID_Other", 1)];
        for in_open_world in [true, false] {
            let ward = data.worn_ward(&worn, SLASH, in_open_world);
            assert!((ward - 0.08).abs() < 1e-9, "a gem works in every place");
        }
        assert_eq!(data.worn_ward(&worn, THRUST, true), 0.0);
        assert_eq!(data.worn_ward(&[], SLASH, true), 0.0);
        let open_world_only = [(OPEN_WORLD_WARD, GEAR_SCORE)];
        assert!((data.worn_ward(&open_world_only, SLASH, true) - 0.04).abs() < 1e-9);
        assert_eq!(data.worn_ward(&open_world_only, SLASH, false), 0.0);
    }

    #[test]
    fn an_ammo_item_has_its_damage_factor() {
        let data = CombatData::build(source(), &rows()).expect("data");
        assert_eq!(
            data.ammo_damage(&SHOT_AMMO.to_uppercase()),
            SHOT_AMMO_DAMAGE
        );
        assert_eq!(data.ammo_damage("NoSuchAmmo"), PLAIN_MOD);
    }

    #[test]
    fn only_a_weapon_that_shoots_ammo_has_the_default_ammo_s_factor() {
        const ARROW_DAMAGE: f64 = 1.2;
        let ammo = [("DefaultArrow".to_owned(), ARROW_DAMAGE)];
        assert_eq!(default_ammo_damage(&ammo, Some("arrow")), ARROW_DAMAGE);
        assert_eq!(default_ammo_damage(&ammo, Some("Thrown")), PLAIN_MOD);
        assert_eq!(default_ammo_damage(&ammo, None), PLAIN_MOD, "a fire staff");
    }
}
