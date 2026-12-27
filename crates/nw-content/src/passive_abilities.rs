// SPDX-License-Identifier: AGPL-3.0-or-later
//! The passive abilities that combat events trigger: the `AbilityData` rows with `OnHit`,
//! `OnCrit`, `OnKill`, `OnHitTaken`, `OnBlockedHit`, `OnBlockedHitTaken`, `OnBlockBreak`,
//! `OnTargetBlockBreak`, `OnHeadShot` or `OnHitBehind` set (1,249 rows of the player tables of build 25810808: weapon mastery
//! passives and upgrades, item, gem, artifact and set perks, attribute thresholds), and since
//! 2026-11-29 `OnHitTakenWhileInvulnerable` (32 rows: the dodge success perks),
//! `OnCritTaken` (12), `OnUsedConsumable` (21: the earring potion perks), `OnWeaponSwap`
//! (5), `OnGatheringComplete` (the tool perk `Global_Tools_HasteOnGather`), `OnSelfDamage`,
//! `OnFatalDamageTaken` and `OnProjPassedThrough`; and since 2026-12-22 `OnDismount`,
//! `OnLegShot` and `OnTargetStatusEffectRemoved`. `OnTargetSet`, `OnHasDied` and `OnDeath` are read
//! for the [`MOB_EVENT_ABILITIES`] only. Not read: `OnHealthChanged` and the others of
//! [`UNREAD_EVENTS`], which no item, mastery point or attribute of build 25810808 gives a player.
//!
//! A row is a trigger, the conditions of the event it needs and the effects it has. The engine
//! reads these columns (column names in the data, **Inferred** meaning from the names and the
//! values of the 1,249 rows, no retail capture of a passive):
//!
//! - Conditions: `ActivationCooldown` (seconds between two firings), `WeaponTag` (a tag of the
//!   held weapon's stance, `Rifle`, `Axe`), `AttackType` and `IgnoreDisabledAttackTypes` (the
//!   hit's `DamageData.AttackType`), `DamageTableRow` (the hit's damage row), `DamageIsMelee`,
//!   `DamageIsRanged` (`DamageData.IsRanged`), `DamageTypes`, `TargetHealthPercent`,
//!   `MyHealthPercent`, `MyStaminaPercent`, `MyManaPercent` with their comparisons,
//!   `TargetStatusEffect` / `TargetStatusEffectCategory` with `TargetStatusEffectComparison`
//!   and `TargetStatusEffectStackSize` (`NotEqual`: the other side holds none; a count: at
//!   least or exactly that many stacks; no comparison: holds one), `StatusEffect` /
//!   `StatusEffectCategories` the same on the own side (`CheckOwnedStatusEffects`,
//!   `CheckStatusEffectsOnTargetOwned`: only the effects the holder applied), `DontHaveStatusEffect`,
//!   `EquipLoadCategory`,
//!   `TargetVitalsCategory`, `AttackerVitalsCategory`, `DistFromDefender`,
//!   `RequiredAbilityID` and `RequiredEquippedAbilityID` (held abilities),
//!   `ExcludeFromGameModes`, and `RequireReaction` (the hit dealt damage).
//! - Effects: `SelfApplyStatusEffect`, `OtherApplyStatusEffect`, `RemoveStatusEffects`,
//!   `BaseDamage` (a share added to the hit's damage), `BaseDamageReduction` (a share taken from
//!   a hit taken), `CritChance`, `CritDamage`, `HeadshotDamage` and `HitFromBehindDamage` (a
//!   share added to a head shot, to a hit from behind), `DmgPctToHealth` (a share of the hit healed),
//!   `Mana` (a share of the mana max), `Stamina` (points), `Knockback` (metres the target goes
//!   back), and `CooldownTimer` seconds for
//!   `CooldownID` under `CDRImmediatelyOptions`.
//!
//! A row that names no event stands ([`PassiveAbility::standing`]) while its conditions hold:
//! every hit of the holder and every hit on it fire its hit changes ([`ALWAYS_ON_TRIGGERS`]),
//! and its status effects and its spell's stay on. An active ability's own row stands too
//! (`Ability_Sword_FinalStand`: `BaseDamageReduction` 0.3 while a `LastStand` effect is held;
//! its text: "for 8 s, reduce the incoming base damage by 30 %").
//!
//! The value of a row grows with what [`Scale`] names (Observed, `FUN_1467ead40`).
//!
//! A row can also need or follow what the holder plays: `InSequence` with `InSequenceTime`,
//! `OnInActionLongEnough` and `AfterSequence` ([`Condition::PlaysFor`],
//! [`Trigger::PlayedLongEnough`], [`Trigger::AfterSequence`]; Observed in the client's code).
//!
//! A row with any other condition column ([`PassiveAbility::unread_conditions`]) never fires:
//! the engine cannot tell whether it holds. Effect columns the engine does not carry out are
//! listed in [`PassiveAbility::unread_effects`].

use std::collections::{BTreeSet, HashMap};

use nw_formats::mannequin::StatusTest;
use nw_formats::objectstream::lowercase_crc32;

use crate::Tables;
use crate::combat::DamageCategory;
use crate::generated::{AbilityData, SpellData};
use crate::status_effects::{RowKey, StatusEffectRules};

/// Separates the entries of a list cell.
const LIST_SEPARATOR: char = ',';
/// A health, stamina or mana cell is a percent.
const PERCENT: f64 = 100.0;
/// Milliseconds per second of an `ActivationCooldown`.
const MS_PER_SECOND: f64 = 1000.0;
/// The copies of an ability that count when its row does not stack.
const ONE_COPY: u32 = 1;
/// The `TargetStatusEffectStackSize` of a row whose numbers grow with the target's stacks.
const PER_STACK_SIZE: i64 = 1;
/// The copies that count of an ability that stacks with no `IsStackableMax` (Observed:
/// `FUN_1467ead40` stops at a max alone when the row has one).
const EVERY_COPY: u32 = u32::MAX;
/// The points of a cell of a share that are the whole.
const WHOLE_POTENCY: f64 = 1.0;
/// The rows whose `KnockbackReduction` holds only while their holder blocks, by the text: "+30%
/// movement speed while blocking. And push and pull distances against you are reduced by 20%." No
/// column says so.
const BLOCKING_ROWS: [&str; 2] = [
    "Global_WeaponMelee_BlockingMove",
    "Ability_Perk_WeaponMelee_BlockingMove",
];
/// The `DamageData.IsRanged` cell of a ranged row (the others write `0` or nothing).
pub(crate) const RANGED_CELL: &str = "1";
/// The `DamageData.AttackType` of an ability's hit.
const ABILITY_ATTACK: &str = "Ability";
/// the ability rows that a weapon shoots with its own ammo, not a spell's projectile.
/// rapid shot Observed (retail level 26 to 34, one bow, 75 shots of the ranged attack
/// `TripleShot` under 30 m): a bonus step of 5 % moves its hit by 0.06, the arrow's 1.2 x 0.05,
/// and its last one's by 0.075; `ExplosionShot`'s 0.5 row by 0.025.
/// musket Observed: stopping power hits for 0.9000 of a normal shot (level 17, 2 hits), powder
/// burn for 1.1 of one (level 67, 9 of 11 hits) and power shot for 1.6 (5 of 7), all with the
/// ammo on both. bow Observed: the penetrating shot hits for 1.5 of a normal shot (6,137.997 and
/// 6,140.864 s) and the evade shot's `BowAttackKnockBack` for 0.9 (164.129 and 270.996 s), both the
/// row's own coefficient with the arrow on both; `Bow_Penetrating_AttackA1` is Inferred, the same
/// shot with an upgrade. `Musket_Damage_PowderBurn_Upg` and `Musket_Damage_StoppingPower_Hipfire`
/// are Inferred: same ability, same coefficient, and no hit tells the two rows apart. Unknown for
/// `Bow_Penetrating_AttackA2`, `BowAttackJumpBack` (no hit seen) and the blunderbuss's
const AMMO_ABILITY_ROWS: [&str; 10] = [
    "Bow_RapidAttack_Standard",
    "Bow_RapidAttack_KnockBack",
    "Bow_Penetrating_Attack",
    "Bow_Penetrating_AttackA1",
    "BowAttackKnockBack",
    "MusketAttack_ChargedShot",
    "Musket_Damage_PowderBurn",
    "Musket_Damage_PowderBurn_Upg",
    "Musket_Damage_StoppingPower",
    "Musket_Damage_StoppingPower_Hipfire",
];
/// The `CDRImmediatelyOptions` that shortens every ability of the held weapon.
const ACTIVE_WEAPON_SCOPE: &str = "ActiveWeapon";
/// The `CDRImmediatelyOptions` that shortens every ability but the named one.
const ALL_EXCEPT_SCOPE: &str = "AllExcept";
/// The `CDRImmediatelyOptions` that shortens every cooldown the holder has (build 25810808:
/// only `Foc_Bonus_350_1`, with no `CooldownId`).
const ALL_SCOPE: &str = "All";
/// The `RemoveStatusEffects` cell that removes the effects of `StatusEffectsList`.
const ABILITY_SPECIFIC: &str = "AbilitySpecific";
/// The `AbilityTrigger` cell of an ability's use.
const ON_PERFORM: &str = "OnPerform";
/// The `AbilityTrigger` cell of an ability's end.
const AFTER_PERFORM: &str = "AfterPerform";
/// The `AbilityOnCooldownOptions` cell that asks every mapped ability of the held weapon.
const ACTIVE_WEAPON_COOLDOWNS: &str = "ActiveWeapon";
/// The override row that is none (`Upgrade_Firestaff_Fireball_Mana`).
const NO_ROW: &str = "NO_ENTRY";
/// A comparison cell's stray character: `LessthanOrEqual&#160;` (4 rows).
const NO_BREAK_SPACE: &str = "&#160;";
/// The numbers of a `HealthDamageMitigation` cell: the share at full health is the third, the
/// share at none the fourth (`1,0.01,0.05,0.2`, text: "5% absorption at full health increasing
/// to 20%").
const MITIGATION_FULL: usize = 2;
const MITIGATION_EMPTY: usize = 3;
/// The `RangedAttackNameOverride` of the shot that hurts more with its way (build 25810808: the
/// javelin's upgrade alone, text: "Javelin deals 2.5% bonus damage per meter traveled. (Max
/// 100%.)"), and the share and the metres that text gives.
const FAR_SHOT: &str = "BonusDMGOverDistance";
const FAR_SHOT_MOST: f64 = 1.0;
const FAR_SHOT_MOST_AT_M: f64 = 40.0;
/// The rows whose effect holds only in the holder's own spell areas, for the holder and the
/// friends there, by the texts: no column says so. The row and the start of the names of the
/// spells.
const GROUND_ROWS: [(&str, &[&str]); 1] = [
    // "Allies gain 10% fortify while standing in your well."
    (
        "Upgrade_Greataxe_GravityWell_ArmorInWell",
        &["Spell_GreatAxe_GravityWell_Vortex"],
    ),
];
/// The rows whose effect on the holder the player's script puts on and takes off itself: the server
/// never gives it. Both of them on one effect made its icon blink (live 2026-12-26: on for 1 step,
/// off for 2). Observed: `FUN_1423984a0` holds the two Stifling effects while the record says
/// silenced ("Gain 10% absorb while silenced."), and `FUN_142154530` holds `IceMagic_QuickFrost`
/// while the player holds `IceMagic_Frost`, which the ground of the ice spells gives (14 retail
/// recordings with the frost and without the haste).
const SCRIPT_ROWS: [&str; 3] = [
    "AbilityTable_SetBonus_Infix_Stifling_Amulet",
    "AbilityTable_SetBonus_Infix_Stifling_Feet",
    "IceConjurorPass2",
];
/// The `ShapeTypes` of a volume that is no sphere.
const BOX_SHAPE: &str = "Box";
/// The `TargetTypes` of a volume that holds the friends.
const FRIEND_TARGET: &str = "Friend";

/// The events that fire a node that names none: the holder's hits and the hits on it.
pub const ALWAYS_ON_TRIGGERS: [Trigger; 2] = [Trigger::Hit, Trigger::HitTaken];

/// A combat event that fires passive abilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    /// The holder hit a target (`OnHit`).
    Hit,
    /// The holder's hit was a crit (`OnCrit`).
    Crit,
    /// The holder's hit killed its target (`OnKill`).
    Kill,
    /// The holder took a hit (`OnHitTaken`).
    HitTaken,
    /// The target blocked the holder's hit (`OnBlockedHit`).
    BlockedHit,
    /// The holder blocked a hit (`OnBlockedHitTaken`).
    BlockedHitTaken,
    /// The holder's guard broke (`OnBlockBreak`).
    BlockBreak,
    /// The holder broke the target's guard (`OnTargetBlockBreak`).
    TargetBlockBreak,
    /// The holder's ranged hit was a head shot (`OnHeadShot`).
    HeadShot,
    /// The holder hit the target from behind (`OnHitBehind`).
    HitBehind,
    /// A hit on the holder missed in its dodge's invulnerable time (`OnHitTakenWhileInvulnerable`;
    /// Inferred from the rows: the dodge success perks `Global_Weapon_DodgeSuccess_*`).
    HitTakenWhileInvulnerable,
    /// A hit on the holder was a crit (`OnCritTaken`).
    CritTaken,
    /// The holder used a consumable (`OnUsedConsumable`; Inferred from the rows: the earring
    /// perks `Global_Earring_HealthOnPotion` and the others name a potion).
    UsedConsumable,
    /// The holder swapped its weapon (`OnWeaponSwap`).
    WeaponSwap,
    /// A status effect was applied to the holder (`OnStatusEffectApplied`); the row's
    /// `StatusEffectBeingApplied` names which ([`Condition::BeingApplied`]).
    StatusEffectApplied,
    /// The holder's heal landed on another player (`OnHealed`; Inferred from the rows, the life
    /// staff and healer set perks with a target health condition).
    Healed,
    /// The holder used an ability (`AbilityTrigger` `OnPerform`); the row's `AbilityList`
    /// names which ([`Condition::Performed`]).
    Performed,
    /// The holder's ability ended (`AbilityTrigger` `AfterPerform`).
    AfterPerformed,
    /// The holder's hit killed its target (`OnExecuted`). Observed (own status effect maps of
    /// 1,220 retail ledgers, 2026-11-29): the effects of `Global_Weapon_OnKillHeal`,
    /// `OnKillFortify` and `OnKillEmpower` came within 1 s of an own kill (a 2071 with
    /// `DamageCausedDeath`) 7,983 of 9,253 times, a median 139 ms after it. Unknown: how it
    /// differs from `OnKill`.
    Executed,
    /// A target the holder's hits earned kill credit on died, by any player's hit
    /// (`OnContributedKill`). Inferred from the data: `Foc_Bonus_250_1`, the only row that sets
    /// it, also sets `OnExecuted`, so the holder's own kill fires it twice.
    ContributedKill,
    /// The holder's gather ended with its harvest (`OnGatheringComplete`; build 25810808:
    /// `Global_Tools_HasteOnGather`, the `EquipAbility` of `PerkID_Tools_HasteOnGather`,
    /// self-applies `Status_Perk_Tool_HasteOnGather`).
    GatheringComplete,
    /// The holder played a fragment of the row's `InSequence` for its `InSequenceTime`
    /// (`OnInActionLongEnough`), once in each play (Observed: `FUN_146880e60`).
    PlayedLongEnough,
    /// The holder's play of a fragment of the row's `AfterSequence` ended. Only a row with no
    /// other trigger starts so (Observed: `FUN_1467664f0`).
    AfterSequence,
    /// The holder hurt itself (`OnSelfDamage`: the void gauntlet's Harvest).
    SelfDamage,
    /// A hit would kill the holder (`OnFatalDamageTaken`).
    FatalDamageTaken,
    /// The holder's projectile passed a friend (`OnProjPassedThrough`: the life staff's).
    ProjectilePassed,
    /// The holder came off its mount (`OnDismount`); the row's `DismountReasons` name why
    /// ([`Condition::Dismounted`]).
    Dismount,
    /// The holder's ranged hit met the leg of its target (`OnLegShot`; Observed: the client's
    /// `FUN_1468eac40` reads it from the hit volume's `m_isLegshot`).
    LegShot,
    /// An effect of the holder took a debuff off a friend (`OnTargetStatusEffectRemoved`; Inferred
    /// from the texts: "every time you remove a debuff from an ally").
    TargetEffectRemoved,
    /// The holder, a mob, took the first target of a fight (`OnTargetSet`). Observed (retail: 96
    /// of 98 cold auras): once in a fight, and again only after the mob lost its target.
    TargetSet,
    /// The holder, a mob, died (`OnHasDied`).
    HasDied,
    /// The holder, a mob, died (`OnDeath`). Unknown: how it differs from `OnHasDied`; the retail
    /// objects of both come at the death.
    Death,
}

/// The abilities that the buffs of a mob equip or that its slice gives it (the grave digger's
/// `AI_Gravedigger_SiphonLifeSteal`) and that run on what the mob does or what becomes of it: its
/// landed hit, its first target, its death; and those of the meatbags, which give the vampire that
/// eats of one its colour (`OnHitTaken` of the row `Consume_Meatbag`, a hit of a mob on a mob).
///
/// This list is the one place that keeps the other rows of the AI tables with these events off.
/// Some spawns can hold one of two buffs whose name shows, as on retail, and whose ability does
/// nothing yet:
/// - `AI_ProjectileShield` (`AI_ProjectileShield_Buff`): no server code stops a shot at a shield.
/// - `AI_PillarGoat_Knockback` (`AI_PillarGoat_Buff`): no server code pushes a player off it.
///
/// The rest (`AI_Turret`, the `Mut_*` rows and others) is not proven against retail.
///
/// The powder barrels of the admiral: a hit of fire, or the blast of another barrel, sets one on
/// fire, and its death casts by the effect it holds. Observed (retail recordings 930 and 952, 38
/// barrels): a burning one loses 2,487 of its 9,948 health each second and leaves
/// `admiralbrute_blackpowder_barreldeathfire` as it dies; one that dies with no fire leaves
/// `admiralbrute_blackpowder_area`.
pub const MOB_EVENT_ABILITIES: [&str; 17] = [
    "AI_PoisonOnHit",
    "AI_SelfDestruct_OnDeath",
    "AI_SelfDestruct_Corruption_OnDeath",
    "AI_Corruption_Pool",
    "AI_Frost_Aura",
    "AI_RotatingBeam",
    "AI_Slime",
    "AI_Gravedigger_SiphonLifeSteal",
    "AI_Meatbag_Green_Consumed",
    "AI_Meatbag_Purple_Consumed",
    "AI_Meatbag_Red_Consumed",
    "AI_AdmiralBrute_BarrelFireDamage",
    "AI_AdmiralBrute_BarrelFireDamageBoss",
    "AI_AdmiralBrute_BarrelDeath",
    "AI_AdmiralBrute_BarrelDeath_NoFire",
    "AI_AdmiralBrute_WorldBoss_BarrelFireDamage",
    "AI_AdmiralBrute_WorldBoss_BarrelFireDamageBoss",
];

/// Whether ability `id` is one of [`MOB_EVENT_ABILITIES`].
pub fn runs_on_mob_events(id: &str) -> bool {
    MOB_EVENT_ABILITIES
        .iter()
        .any(|ability| ability.eq_ignore_ascii_case(id))
}

impl Trigger {
    /// Whether the holder made the hit of this event (else it took it).
    pub const fn by_holder(self) -> bool {
        matches!(
            self,
            Self::Hit
                | Self::Crit
                | Self::Kill
                | Self::BlockedHit
                | Self::TargetBlockBreak
                | Self::HeadShot
                | Self::HitBehind
                | Self::Executed
                | Self::LegShot
        )
    }
}

/// A comparison of a condition cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    /// `LessThan`.
    Less,
    /// `LessThanOrEqual`.
    LessOrEqual,
    /// `Equal`.
    Equal,
    /// `NotEqual`.
    NotEqual,
    /// `GreaterThanOrEqual`.
    GreaterOrEqual,
    /// `GreaterThan`.
    Greater,
}

impl Compare {
    /// The comparison a cell names; the case varies and two spellings are wrong in the data
    /// (`GreatherThanOrEqual`, `GreaterThanorEqual`). `None` for another word.
    pub fn of(cell: &str) -> Option<Self> {
        let cell = cell.replace(NO_BREAK_SPACE, "");
        match cell.trim().to_ascii_lowercase().as_str() {
            "lessthan" => Some(Self::Less),
            "lessthanorequal" => Some(Self::LessOrEqual),
            "equal" => Some(Self::Equal),
            "notequal" => Some(Self::NotEqual),
            "greaterthanorequal" | "greatherthanorequal" => Some(Self::GreaterOrEqual),
            "greaterthan" => Some(Self::Greater),
            _ => None,
        }
    }

    /// Whether `value` compares to `limit` so.
    pub fn holds(self, value: f64, limit: f64) -> bool {
        match self {
            Self::Less => value < limit,
            Self::LessOrEqual => value <= limit,
            Self::Equal => (value - limit).abs() < f64::EPSILON,
            Self::NotEqual => (value - limit).abs() >= f64::EPSILON,
            Self::GreaterOrEqual => value >= limit,
            Self::Greater => value > limit,
        }
    }

    /// Whether neither `count` nor any count over it compares to `limit` so.
    fn is_past(self, count: u8, limit: u8) -> bool {
        match self {
            Self::Less => count >= limit,
            Self::LessOrEqual | Self::Equal => count > limit,
            Self::NotEqual | Self::GreaterOrEqual | Self::Greater => false,
        }
    }
}

/// The side of an event a condition or an effect is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The ability's holder.
    Holder,
    /// The other one: the target of the holder's hit, or the attacker of a hit it took.
    Other,
}

/// A vital of a side, as a share of its max.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vital {
    /// Health.
    Health,
    /// Stamina.
    Stamina,
    /// Mana.
    Mana,
}

/// What status effects a condition looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectMatch {
    /// Effects of these `StatusID`s.
    Ids(Vec<String>),
    /// Effects of these categories.
    Categories(Vec<String>),
}

impl EffectMatch {
    /// What the status effect test `test` (`IfHasStatusEffect`) looks for: its effect id, else
    /// its category; `None` for a test that names neither.
    pub fn of_test(test: &StatusTest) -> Option<Self> {
        match (&test.effect, &test.category) {
            (Some(effect), _) => Some(Self::Ids(vec![effect.clone()])),
            (None, Some(category)) => Some(Self::Categories(vec![category.clone()])),
            (None, None) => None,
        }
    }

    /// Whether the effect of CRC-32 `crc` (of its lowercase id) is one it names: by its id, or
    /// by a category of its rule in `rules`.
    pub fn matches(&self, rules: &StatusEffectRules, crc: u32) -> bool {
        match self {
            Self::Ids(ids) => ids.iter().any(|id| lowercase_crc32(id) == crc),
            Self::Categories(categories) => rules.get(crc).is_some_and(|rule| {
                categories
                    .iter()
                    .any(|category| rule.has_category(&category.to_lowercase()))
            }),
        }
    }
}

/// How many stacks of the matched effects a condition needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StackRule {
    /// At least one.
    Any,
    /// None (`NotEqual` without a count).
    None,
    /// The stack count compares to the count.
    Count(Compare, u32),
}

impl StackRule {
    /// The rule of a comparison cell and a stack count cell.
    fn of(compare: Option<&str>, stacks: Option<i64>) -> Self {
        let count = stacks.and_then(|stacks| u32::try_from(stacks).ok());
        match (compare.and_then(Compare::of), count) {
            (Some(Compare::NotEqual), None) => Self::None,
            (Some(compare), Some(count)) => Self::Count(compare, count),
            _ => Self::Any,
        }
    }

    /// Whether `stacks` stacks meet it.
    pub fn holds(self, stacks: u32) -> bool {
        match self {
            Self::Any => stacks > 0,
            Self::None => stacks == 0,
            Self::Count(compare, count) => compare.holds(f64::from(stacks), f64::from(count)),
        }
    }
}

/// One condition of an event.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// A stance tag of the held weapon (`WeaponTag`).
    WeaponTag(String),
    /// The hit's attack type is one of these (`AttackType`).
    AttackTypes(Vec<String>),
    /// The hit's attack type is none of these (`IgnoreDisabledAttackTypes`).
    NotAttackTypes(Vec<String>),
    /// The hit's damage row is one of these (`DamageTableRow`, or `RemoteDamageTableRow` for the
    /// row of a hit the holder's spell or trap deals), by CRC-32 of the lowercase `DamageID`
    /// ([`RowKey::row`]). Inferred from the rows: no row fills both columns, and the remote
    /// lists name such rows (`GlobalPerk_Ability_Musket_Traps_Bleed`: `Musket_Trap_DMG,Musket_Trap`,
    /// the two rows of the musket's trap).
    DamageRows(Vec<u32>),
    /// The hit is melee (`DamageIsMelee`).
    Melee,
    /// The hit is ranged (`DamageIsRanged`).
    Ranged,
    /// The hit's damage type is one of these (`DamageTypes`).
    DamageTypes(Vec<String>),
    /// The hit's damage type is of this category (`DamageCategory`).
    DamageCategory(DamageCategory),
    /// A vital of a side compares to a share of its max.
    Vital {
        /// Whose vital.
        side: Side,
        /// Which vital.
        vital: Vital,
        /// How it compares.
        compare: Compare,
        /// The share of the max it compares to.
        share: f64,
    },
    /// A side holds the matched effects by the stack rule.
    Effects {
        /// Whose effects.
        side: Side,
        /// Which effects.
        matched: EffectMatch,
        /// How many stacks.
        stacks: StackRule,
        /// Only the effects the holder applied count (`CheckOwnedStatusEffects` on the own
        /// side, `CheckStatusEffectsOnTargetOwned` on the other).
        owned: bool,
    },
    /// The holder's equip load is one of these (`EquipLoadCategory`: `Fast`, `Normal`,
    /// `Slow`).
    EquipLoads(Vec<String>),
    /// The holder holds none of these effects (`DontHaveStatusEffect`).
    LacksEffects(Vec<String>),
    /// A side's vitals category is this one (`TargetVitalsCategory`, `AttackerVitalsCategory`).
    Category {
        /// Whose category.
        side: Side,
        /// The `VitalsCategory` (`Player`, `Hostile`).
        category: String,
    },
    /// The distance between the two compares to these metres (`DistFromDefender`).
    Distance {
        /// How it compares.
        compare: Compare,
        /// The metres it compares to.
        metres: f64,
    },
    /// The hit dealt damage (`RequireReaction`).
    Reaction,
    /// The world runs none of these game modes (`ExcludeFromGameModes`).
    NotInGameModes(Vec<String>),
    /// The status effect the event applied is one of these (`StatusEffectBeingApplied`), by
    /// CRC-32 of the lowercase id.
    BeingApplied(Vec<u32>),
    /// The ability the event used is one of these (`AbilityList`), by CRC-32 of the lowercase id.
    Performed(Vec<u32>),
    /// The consumable the event used is one of these items (`IsConsumableIds`), by CRC-32 of
    /// the lowercase item id (the rows write `serumregent5` and `SerumRegenT5`).
    UsedConsumable(Vec<u32>),
    /// The consumable the event used is none of these items (`IsNotConsumableIds`), by CRC-32
    /// of the lowercase item id.
    NotUsedConsumable(Vec<u32>),
    /// The holder has played one of these fragments (`InSequence`), by CRC-32 of the lowercase
    /// name, for this long (`InSequenceTime`). Observed (`FUN_1467a25c0`): a character that runs
    /// a compiled script checks these columns, and `InAction` with `InActionTime` count for the
    /// others only; every row that fills `InAction` fills `InSequence` too.
    PlaysFor {
        /// The fragments.
        fragments: Vec<u32>,
        /// How long, ms.
        ms: u64,
    },
    /// The play that ended was of one of these fragments (`AfterSequence`), by CRC-32 of the
    /// lowercase name.
    PlayEnded(Vec<u32>),
    /// The holder is in combat (`IsInCombatState`) or is not (`IsNotInCombatState`).
    InCombat(bool),
    /// The grit of a side is on (`HasGritActive`, `TargetHasGritActive`; Observed:
    /// `FUN_1467a2bc0`).
    Grit(Side),
    /// The script of a side sets this sequence marker (`MySequenceMarker`,
    /// `TargetSequenceMarker`; Observed: `FUN_1467a1400`, `FUN_1467a2bc0`).
    Marker {
        /// Whose script.
        side: Side,
        /// The marker (`sqmkrBlockEarly`).
        marker: String,
    },
    /// The holder wears an item of one of these classes in its off hand (`RequiredEquipment`:
    /// `RoundShield`).
    Equipment(Vec<String>),
    /// The shots left in the holder's weapon compare to a count (`LoadedAmmoCount`; an empty
    /// cell with a comparison is 0: `Blunderbuss_DeepLoad`, "the last shot loaded").
    LoadedAmmo {
        /// How they compare.
        compare: Compare,
        /// The count.
        shots: i64,
    },
    /// Every mapped ability of the held weapon is on its cooldown (`AbilityOnCooldownOptions`
    /// `ActiveWeapon`), or not (`NotEqual`).
    WeaponOnCooldown(bool),
    /// How many characters stand in the row's crowd volume (`NumAroundMe`, [`Scale::Crowd`]).
    Crowd {
        /// How they compare.
        compare: Compare,
        /// The count.
        count: i64,
    },
    /// The hits the holder counts for the row ([`HitRule`]).
    Hits(HitRule),
    /// The target is of one of these collision filters (`TargetCollisionFilters`: `Structure`).
    TargetFilters(Vec<String>),
    /// The script condition of this name, by CRC-32 of the lowercase name, holds for the holder
    /// (`SlayerScriptCondition`, `PostHitSlayerScriptCondition`): the client's own code tests it.
    Script(u32),
    /// The holder came off its mount for one of these reasons (`DismountReasons`), by CRC-32 of the
    /// lowercase name.
    Dismounted(Vec<u32>),
    /// The gather was of one of these trade skills (`GatheringTradeskill`), by CRC-32 of the
    /// lowercase id.
    Gathered(Vec<u32>),
    /// The heal is the first of its cast on its target (`LimitOnHealedToFirstCast`; the texts:
    /// "when Sacred Ground heals an ally for the first time").
    FirstHealOfCast,
}

impl Condition {
    /// Whether it asks something of the hit or of what the event used, which no lasting state has.
    const fn of_event(&self) -> bool {
        matches!(
            self,
            Self::AttackTypes(_)
                | Self::NotAttackTypes(_)
                | Self::DamageRows(_)
                | Self::Melee
                | Self::Ranged
                | Self::DamageTypes(_)
                | Self::DamageCategory(_)
                | Self::Reaction
                | Self::BeingApplied(_)
                | Self::Performed(_)
                | Self::UsedConsumable(_)
                | Self::NotUsedConsumable(_)
                | Self::PlayEnded(_)
                | Self::Hits(_)
                | Self::Dismounted(_)
                | Self::Gathered(_)
                | Self::FirstHealOfCast
        )
    }

    /// Whether it asks something of the other side.
    const fn of_other(&self) -> bool {
        matches!(
            self,
            Self::Vital {
                side: Side::Other,
                ..
            } | Self::Effects {
                side: Side::Other,
                ..
            } | Self::Category {
                side: Side::Other,
                ..
            } | Self::Marker {
                side: Side::Other,
                ..
            } | Self::Grit(Side::Other)
                | Self::Distance { .. }
                | Self::TargetFilters(_)
        )
    }
}

/// What a row asks of the hits its holder counts for it (Observed: `FUN_1468a32f0`,
/// `FUN_1467a0c40`; the count holds this hit already).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitRule {
    /// At least so many hits (`NumSuccessfulHits`); a success starts the count again.
    Successful(u8),
    /// At least so many hits in a row on one target (`NumConsecutiveHits`).
    InARow {
        /// How many.
        hits: u8,
        /// A success starts the count again (`ResetConsecutiveOnSuccess`).
        restarts: bool,
        /// The target's death does not end the row (`IgnoreResetConsecutiveOnDeath`).
        outlives_target: bool,
    },
    /// The hits of one attack compare to a count (`NumberOfTrackedHits`).
    Tracked(Compare, u8),
}

/// How the numbers of a row grow (Observed: `FUN_1467ead40`).
#[derive(Debug, Clone, PartialEq)]
pub enum Scale {
    /// They stay.
    One,
    /// With the characters in its crowd volume, at most `max` (`MaxNumAroundMe`).
    Crowd {
        /// The most that count.
        max: Option<u32>,
    },
    /// With the matched effects a side holds (`PerStatusEffectOnTarget`,
    /// `PerStatusEffectOnSelf`), or their stacks (`PerStatusEffectStackOnSelf`; Inferred), and
    /// with the target's stacks of the one effect a row names ([`stacked_target_effect`]).
    Effects {
        /// Whose effects.
        side: Side,
        /// Which effects.
        matched: EffectMatch,
        /// Their stacks count.
        stacks: bool,
        /// The most that count.
        max: Option<u32>,
    },
    /// With the hits in a row from the first success on (`MaxConsecutiveHits`, unless
    /// `DisableConsecutivePotency`; `Ability_Spear_BonusHvyDmgConsec`: "10% increased base damage
    /// on consecutive heavy attacks ... (Max 3 stacks)").
    HitsInARow {
        /// The hits of the first success.
        first: u8,
        /// The most that count.
        max: u8,
    },
    /// With the distance, whole at so many metres (`LinearlyScaleToDistance`; "up to a max of
    /// 25% at 20m or greater").
    Distance(f64),
}

/// What the effects a row puts on a target count as their hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppliedHit {
    /// The hit itself.
    Hit,
    /// The holder's weapon with this damage row (`StatusEffectDamageTableRowOverride`).
    Row(String),
}

/// Which cooldowns a cooldown effect changes (`CDRImmediatelyOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CooldownScope {
    /// The ability of this id (`AbilitySpecific`).
    Ability(String),
    /// Every ability of the held weapon (`ActiveWeapon`).
    ActiveWeapon,
    /// Every ability of the held weapon but this one (`AllExcept`).
    AllExcept(String),
    /// Every running cooldown of the holder (`All`).
    All,
}

/// How an `AdjustPointsAccumulatorSelf` cell starts (`ActiveWeaponComboPoints:1.0`, every row of
/// build 25810808 that fills it).
const COMBO_POINTS_CELL: &str = "ActiveWeaponComboPoints:";

/// One effect of a fired ability.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Status effects on a side (`SelfApplyStatusEffect`, `OtherApplyStatusEffect`).
    Apply {
        /// On whom.
        side: Side,
        /// The `StatusID`s.
        ids: Vec<String>,
    },
    /// Ends these effects on the holder (`RemoveStatusEffects`).
    RemoveOwn(Vec<String>),
    /// Ends effects on a side (`StatusEffectCategoriesList` on the holder,
    /// `RemoveTargetStatusEffectsList` and `RemoveTargetStatusEffectCats` on the other).
    Cleanse {
        /// On whom.
        side: Side,
        /// Which effects.
        matched: EffectMatch,
        /// How many of them; `None`: all.
        effects: Option<u32>,
        /// How many stacks of each; `None`: all.
        stacks: Option<u32>,
        /// What the damage they had left deals at once, as a share of it
        /// (`ConsumeTargetStatusEffectMult`; "consumes all rapier bleeds").
        burst: Option<f64>,
    },
    /// A share added to the holder's hit (`BaseDamage`).
    DamageShare(f64),
    /// A share taken from a hit on the holder (`BaseDamageReduction`).
    TakenShare(f64),
    /// Added to the holder's crit chance for the hit (`CritChance`).
    CritChance(f64),
    /// Added to the holder's crit multiplier for the hit (`CritDamage`).
    CritDamage(f64),
    /// A share added to the holder's head shot (`HeadshotDamage`).
    HeadshotShare(f64),
    /// A share added to the holder's hit from behind (`HitFromBehindDamage`).
    BehindShare(f64),
    /// A share of the target's armor the holder's hit passes by (`ArmorPenetration`; Inferred
    /// from `Passive_Musket_Trapper_StamDMGPenetrate`'s text: 0.1 "increases armor penetration
    /// ... by 10%", so the hit meets 0.9 of the armor, as a rend lowers it).
    ArmorPenetration(f64),
    /// A share added to the stamina the holder's blocked hit takes from the guard
    /// (`BlockDamage`; `Passive_Musket_Trapper_StamDMGPenetrate`'s text: 0.5 "increases the
    /// stamina damage ... dealt to enemies blocking with shields by 50%").
    BlockStamina(f64),
    /// A share of the hit's damage healed (`DmgPctToHealth`).
    LifeSteal(f64),
    /// A share of the mana max given (`Mana`; below 0 taken).
    ManaShare(f64),
    /// Stamina points given (`Stamina`).
    Stamina(f64),
    /// Combo points given to the weapon in the hand (`AdjustPointsAccumulatorSelf`).
    ComboPoints(f64),
    /// Metres the holder's hit knocks its target back (`Knockback`; Inferred unit: the player
    /// rows hold 1 to 4, the warhammer's 4).
    Knockback(f64),
    /// The spell its holder casts (`CastSpell`), a `SpellID`.
    CastSpell(String),
    /// Seconds added to the matched timed effects a side holds (below 0 shorter): the other side's
    /// (`TargetStatusEffectDurationMod`, the effects of `TargetStatusEffectDurationList`, else of
    /// `TargetStatusEffectDurationCats`) or the holder's own (`StatusEffectDurationMod`, those of
    /// `StatusEffectDurationCats`). Observed (retail, 7 musket ledgers): a mob's
    /// `Musket_PowderBurn_Burn` (`BaseDuration` 7) held 11.0 to 11.4 s, as
    /// `Upgrade_Musket_Burn_ExtendBurnOnHeadshot` adds 4 at the head shot that applied it.
    Lengthen {
        /// Whose effects.
        side: Side,
        /// Which effects.
        matched: EffectMatch,
        /// The seconds added.
        seconds: f64,
    },
    /// Seconds added to cooldowns (`CooldownTimer`; below 0 shorter).
    Cooldown {
        /// Which cooldowns.
        scope: CooldownScope,
        /// The seconds added.
        seconds: f64,
    },
    /// Cooldowns end (`ResetCooldownTimers`).
    ReadyCooldowns(CooldownScope),
    /// A share added to the threat of the holder's hit (`ThreatDamage`).
    ThreatShare(f64),
    /// A share taken from the extra damage of a crit on the holder (`CritDamageReduction`).
    CritTakenShare(f64),
    /// A share taken from the stamina a blocked hit takes from the holder
    /// (`BlockDamageReduction`; 1: none).
    BlockTakenShare(f64),
    /// The share of a hit on the holder it takes off, from full health to none
    /// (`HealthDamageMitigation`).
    Mitigation {
        /// At full health.
        full: f64,
        /// At no health.
        empty: f64,
    },
    /// The holder's hit is of this damage row instead (`DamageTableRowOverride`).
    HitRow(String),
    /// The holder's shot is this attack of its ranged profile instead
    /// (`RangedAttackNameOverride`).
    ShotAttack(String),
    /// The holder's hit puts these effects on its target instead of its row's
    /// (`DamageTableStatusEffectOverride`).
    HitEffects(Vec<String>),
    /// Shares added to the holder's armor (`PhysicalArmor`, `ElementalArmor`). Observed
    /// (`FUN_1467a2970`): every held row whose own side conditions hold counts, with no event.
    Armor {
        /// Against physical damage.
        physical: f64,
        /// Against elemental damage.
        elemental: f64,
    },
    /// A share added to the heals the holder gives (`HealScalingValueMultiplier`).
    HealShare(f64),
    /// A share added to the time of effects (below 0 shorter): at the row's event, of those a
    /// side holds; of a row that stands, of those the holder gives (`Side::Other`) or takes
    /// (`Side::Holder`).
    EffectTime {
        /// Whose effects.
        side: Side,
        /// Which effects.
        matched: EffectMatch,
        /// The share.
        share: f64,
        /// Only those the holder applied (`OnlyChangeOwnedStatusEffects`).
        owned: bool,
    },
    /// A share added to the mana that costs take (`ManaCostMult`).
    ManaCostShare {
        /// The share.
        share: f64,
        /// The costs of `ManaCostList`, by CRC-32 of the lowercase id; none: every cost.
        costs: Vec<u32>,
    },
    /// The holder's max health grows by a share of its physical armor
    /// (`PhysicalArmorMaxHealthMod`).
    ArmorHealth(f64),
    /// The holder's block stops projectiles (`CanBlockRangedOverride`).
    BlocksRanged,
    /// The health a fatal hit leaves the holder (`SetHealthOnFatalDamageTaken`).
    SurviveAt(u32),
    /// A share of the target's armor the holder's head shot passes by
    /// (`HeadshotArmorPenetration`).
    HeadshotArmorPenetration(f64),
    /// A share of the target's armor the holder's hit from behind passes by
    /// (`HitFromBehindArmorPenetration`).
    BehindArmorPenetration(f64),
    /// The power level of the holder's hit instead of its row's (`PowerLevelOverride`).
    PowerLevel(u32),
    /// The holder's max health grows by a share of its base value (`MaxHealth`; Observed:
    /// `FUN_146772650` takes the cell times the potency; the text: "increase max health by 3 % of
    /// the base value").
    MaxHealth(f64),
    /// A share added to the heals of the holder's consumables (`ConsumableHealMod`).
    ConsumableHeal(f64),
    /// A share taken from how far a hit pushes or pulls the holder (`KnockbackReduction`; the
    /// texts: "push and pull distances against you are reduced", "you cannot be displaced").
    KnockbackTaken {
        /// The share.
        share: f64,
        /// Only while the holder blocks ([`BLOCKING_ROWS`]).
        blocking: bool,
    },
    /// Effects of this category go from the holder to the other side, the oldest first
    /// (`StatusEffectCategoryToTransfer`, `NumStatusEffectsToTransfer`; "transfers 2 active debuffs
    /// from yourself to the target").
    Transfer {
        /// The category.
        category: String,
        /// How many effects.
        effects: u32,
    },
    /// The running cooldowns of a player the holder hits grow by a share of their whole time
    /// (`TargetCooldownsExtensionMultiplier`; "PvP Only: Smite hits against players extend their
    /// active cooldowns by 5%").
    ExtendCooldowns(f64),
    /// The chance that a ranged hit gives one shot back (`RefundAmmoPercentChance`; "chance to gain
    /// 1 ammo on hit with a ranged weapon").
    RefundAmmo(f64),
    /// The chance that a consumable is not used up (`RefundConsumablePercentChance`).
    RefundConsumable(f64),
    /// Azoth given, by a chance (`Azoth`, `GiveAzothPercentChance`).
    Azoth {
        /// How much.
        amount: u32,
        /// How often.
        chance: f64,
    },
    /// A share added to the potency of the matched effects the holder gives
    /// (`TargetStatusEffectPotencyMult`, `TargetStatusEffectPotencyCats`).
    GivenPotency {
        /// Which effects.
        matched: EffectMatch,
        /// The share.
        share: f64,
    },
    /// The hits of the holder's taunt rows taunt a mob (`EnableTaunt`; "Taunts are active").
    Taunts,
}

impl Effect {
    /// Whether it changes the hit itself, so it must be known before the hit lands.
    pub const fn changes_hit(&self) -> bool {
        matches!(
            self,
            Self::DamageShare(_)
                | Self::TakenShare(_)
                | Self::CritChance(_)
                | Self::CritDamage(_)
                | Self::HeadshotShare(_)
                | Self::BehindShare(_)
                | Self::ArmorPenetration(_)
                | Self::BlockStamina(_)
                | Self::ThreatShare(_)
                | Self::CritTakenShare(_)
                | Self::BlockTakenShare(_)
                | Self::Mitigation { .. }
                | Self::HitRow(_)
                | Self::ShotAttack(_)
                | Self::HitEffects(_)
                | Self::HeadshotArmorPenetration(_)
                | Self::BehindArmorPenetration(_)
                | Self::PowerLevel(_)
        )
    }

    /// Whether it lasts while its row's conditions hold and no event runs it.
    pub const fn lasts(&self) -> bool {
        matches!(
            self,
            Self::Armor { .. }
                | Self::HealShare(_)
                | Self::ManaCostShare { .. }
                | Self::ArmorHealth(_)
                | Self::BlocksRanged
                | Self::MaxHealth(_)
                | Self::ConsumableHeal(_)
                | Self::KnockbackTaken { .. }
                | Self::GivenPotency { .. }
                | Self::Taunts
        )
    }
}

/// One passive ability that combat events fire.
#[derive(Debug, Clone, PartialEq)]
pub struct PassiveAbility {
    /// `AbilityID`.
    pub id: String,
    /// The events that fire it.
    pub triggers: Vec<Trigger>,
    /// Abilities the holder must also hold (`RequiredAbilityID`, `RequiredEquippedAbilityID`).
    pub requires: Vec<String>,
    /// `RequiredEquippedAbilityID`: a helper row, held with that ability (**Inferred**: 59
    /// combat rows, `Passive_Flail_Crusader_Passive5_Helper1` among them, are no mastery point,
    /// perk or attribute ability, and name the ability they help here).
    pub helps: Option<String>,
    /// What the event must meet.
    pub conditions: Vec<Condition>,
    /// What must hold after the other rows of the event ran (`PostHitSlayerScriptCondition`;
    /// Observed: `FUN_1467a0c40` tests it apart from the others).
    pub after_hit: Vec<Condition>,
    /// What it does.
    pub effects: Vec<Effect>,
    /// The time between two firings (`ActivationCooldown`).
    pub cooldown_ms: u64,
    /// `Duration`: for a row of an `AfterSequence`, how long after the start of that play it can
    /// fire.
    pub duration_ms: u64,
    /// Its holder has it with its weapon in the hand and no point spent (`UnlockDefault` and
    /// `EquipWhenUnsheathed`: the daggers' `Core_Dagger_Combo`).
    pub held_by_default: bool,
    /// How many held copies count (`IsStackableAbility`, `IsStackableMax`): the numbers grow with
    /// the potency of the copies ([`PassiveAbility::potency`]).
    pub stack_max: u32,
    /// How much less each copy counts than the one before it (`IsStackableDiminishingModifier`).
    stack_loss: f64,
    /// It names no event: it stands while its conditions hold.
    pub standing: bool,
    /// How its numbers grow.
    pub scale: Scale,
    /// What the effects it puts on a target count as their hit.
    pub applied_hit: AppliedHit,
    /// The most hits counted for it (`TrackHitCount`, `MaxTrackedHitCounts`; `u8::MAX`: no
    /// limit), for a row whose hits are counted.
    pub counted_hits: Option<u8>,
    /// The effects its holder has while it holds it (`OnEquipStatusEffect` of a row of a
    /// weapon; [`crate::attribute_bonuses`] and [`crate::afflictions`] read the others).
    pub equip_effects: Vec<String>,
    /// The holder's own spell areas its effect holds in, for a row whose text says so.
    pub ground: Option<Ground>,
    /// Its hit count stays with its weapon out of the hand (`IsGlobalAbility`).
    pub global: bool,
    /// The condition columns its row fills that the engine does not check.
    pub unread_conditions: Vec<&'static str>,
    /// The effect columns its row fills that the engine does not carry out.
    pub unread_effects: Vec<&'static str>,
}

impl PassiveAbility {
    /// The ability of `row`; `None` for a row that does nothing the engine runs.
    pub fn of_row(row: &AbilityData) -> Option<Self> {
        let named = named_triggers(row);
        // The effects a side takes for longer or shorter ask no event (`OnStatusEffectApplied`
        // is the taking itself).
        let takes_time = nonzero(row.status_effect_duration_reduction).is_some();
        let unread_events = unread(row, UNREAD_EVENTS);
        let effects = effects_of(row, !named.is_empty());
        let counted_hits = counted_hits(row);
        let (triggers, standing) = if takes_time {
            (ALWAYS_ON_TRIGGERS.to_vec(), true)
        } else if !named.is_empty() {
            (named, false)
        } else if !unread_events.is_empty() {
            return None;
        } else if filled(row.after_sequence.as_deref()).is_some() {
            (vec![Trigger::AfterSequence], false)
        } else if !effects.is_empty() || counted_hits.is_some() {
            (ALWAYS_ON_TRIGGERS.to_vec(), true)
        } else {
            return None;
        };
        let after = triggers.contains(&Trigger::AfterSequence);
        let stackable = row.is_stackable_ability == Some(true);
        Some(Self {
            id: row.ability_id.clone(),
            requires: [&row.required_ability_id, &row.required_equipped_ability_id]
                .into_iter()
                .filter_map(|cell| filled(cell.as_deref()))
                .map(str::to_owned)
                .collect(),
            helps: filled(row.required_equipped_ability_id.as_deref()).map(str::to_owned),
            conditions: conditions_of(row, takes_time)
                .into_iter()
                .chain(after.then(|| Condition::PlayEnded(crcs_of(row.after_sequence.as_deref()))))
                .collect(),
            after_hit: filled(row.post_hit_slayer_script_condition.as_deref())
                .map(|name| Condition::Script(lowercase_crc32(name)))
                .into_iter()
                .collect(),
            triggers,
            effects,
            cooldown_ms: seconds_cell_ms(row.activation_cooldown),
            duration_ms: seconds_cell_ms(row.duration),
            held_by_default: row.unlock_default == Some(true)
                && row.equip_when_unsheathed == Some(true),
            stack_max: if stackable {
                whole(row.is_stackable_max).unwrap_or(EVERY_COPY)
            } else {
                ONE_COPY
            },
            // A cell of 1.
            stack_loss: row.is_stackable_diminishing_modifier.unwrap_or_default() as f64,
            standing,
            scale: scale_of(row),
            applied_hit: match filled(row.status_effect_damage_table_row_override.as_deref()) {
                Some(damage_row) if damage_row != NO_ROW => AppliedHit::Row(damage_row.to_owned()),
                _ => AppliedHit::Hit,
            },
            counted_hits,
            equip_effects: filled(row.weapon_tag.as_deref())
                .map(|_| list_of(row.on_equip_status_effect.as_deref()))
                .unwrap_or_default(),
            ground: Ground::of(&row.ability_id),
            global: row.is_global_ability == Some(true),
            unread_conditions: unread(row, UNREAD_CONDITIONS),
            unread_effects: unread(row, UNREAD_EFFECTS),
        })
    }

    /// Whether the engine can fire it: it checks every condition and has an effect.
    pub fn fires(&self) -> bool {
        self.unread_conditions.is_empty() && !self.effects.is_empty()
    }

    /// What the copies of it held with the potencies `copies` make of its numbers. Observed
    /// (`FUN_1467ead40`): the sum of the potencies of the copies that count, each copy a
    /// `IsStackableDiminishingModifier` less than the one before it; a sum of 0 is 1. Inferred: the
    /// strongest copies count.
    pub fn potency(&self, copies: &[f64]) -> f64 {
        let mut strongest = copies.to_vec();
        strongest.sort_by(|one, other| other.total_cmp(one));
        let most = usize::try_from(self.stack_max).unwrap_or(usize::MAX);
        let sum: f64 = strongest
            .iter()
            .take(most)
            .scan(WHOLE_POTENCY, |factor, potency| {
                let part = *factor * potency;
                let counts = *factor > 0.0;
                *factor -= self.stack_loss;
                counts.then_some(part)
            })
            .sum();
        if sum == 0.0 { WHOLE_POTENCY } else { sum }
    }

    /// Whether its lasting effects ([`Effect::lasts`]) need `condition`, with another side
    /// (`toward`) or without. Observed (`FUN_1467a2970`): the client tests the own side conditions
    /// of every held row, whatever event it names.
    pub const fn lasts_by(&self, condition: &Condition, toward: bool) -> bool {
        self.standing || !(condition.of_event() || (!toward && condition.of_other()))
    }

    /// Whether `trigger` fires it.
    pub fn fired_by(&self, trigger: Trigger) -> bool {
        self.triggers.contains(&trigger)
    }

    /// Whether the end of a play alone fires it.
    fn after_play(&self) -> bool {
        self.triggers == [Trigger::AfterSequence]
    }

    /// Whether its effects stay on while its conditions hold and are run by no event: the
    /// status effects on its holder and its spell's.
    pub fn holds_on(&self, effect: &Effect) -> bool {
        self.standing
            && matches!(
                effect,
                Effect::Apply {
                    side: Side::Holder,
                    ..
                } | Effect::CastSpell(_)
                    | Effect::EffectTime { .. }
            )
    }

    /// What it asks of the hits counted for it.
    pub fn hit_rule(&self) -> Option<HitRule> {
        self.conditions
            .iter()
            .find_map(|condition| match condition {
                Condition::Hits(rule) => Some(*rule),
                _ => None,
            })
    }

    /// Whether a hit of `triggers` counts for it: any hit of the holder for a row that names no
    /// event, else one that fires it.
    pub fn counts(&self, triggers: &[Trigger]) -> bool {
        self.counted_hits.is_some()
            && triggers.iter().any(|trigger| {
                if self.standing || self.after_play() {
                    *trigger == Trigger::Hit
                } else {
                    self.fired_by(*trigger)
                }
            })
    }

    /// Whether the start of the holder's next play ends the count of its hits: for a row with a
    /// timed `InSequence`. Observed (264 retail recordings):
    /// `Ability_Spear_Cyclone_BonusStaminaOnMultiHit` in 185 of 185,
    /// `Upgrade_WarHammer_PathOfDestiny_CDRPerHit` in 149 of 150.
    pub fn count_ends_with_play(&self) -> bool {
        self.counted_hits.is_some()
            && self
                .conditions
                .iter()
                .any(|condition| matches!(condition, Condition::PlaysFor { ms, .. } if *ms > 0))
    }

    /// Whether an attack of the holder with the damage row `row` (CRC-32 of its lowercase id) ends
    /// the count of its hits as it starts, hit or miss: for a row that asks for a number of
    /// tracked hits, an attack it does not name, or a new play of one it names when the count
    /// `earlier` of the plays before takes no more hits. Observed (264 retail recordings, the only
    /// proof): 73 of 79 attacks of another row that hit nothing ended the count, and 6 of 40 for
    /// the rows that ask for no number. A new play of a named row ended the count in 15 of 15 that
    /// had reached the number, and in 1 of 33 below it.
    pub fn count_ends_with_attack(&self, row: u32, earlier: Option<u8>) -> bool {
        let Some(HitRule::Tracked(compare, most)) = self.hit_rule() else {
            return false;
        };
        let full = earlier.is_some_and(|hits| compare.is_past(hits.saturating_add(1), most));
        self.conditions.iter().any(|condition| {
            matches!(condition, Condition::DamageRows(rows) if full || !rows.contains(&row))
        })
    }

    /// Whether its hit count stays while the weapon in the hand has the stance tags `drawn` (none
    /// for a sheathed one). Observed (264 retail recordings, the only proof): a put-away ended the
    /// count of a row with a `WeaponTag` in 368 of 399, of one without in 7 of 318, and never that
    /// of `Rapier_Slash_Mod2`, the one row with `IsGlobalAbility` that counts.
    pub fn keeps_count_with(&self, drawn: &[String]) -> bool {
        self.global
            || self.conditions.iter().all(|condition| match condition {
                Condition::WeaponTag(tag) => drawn.iter().any(|own| own.eq_ignore_ascii_case(tag)),
                _ => true,
            })
    }

    /// The conditions that a hit must meet to count for it: all but those on the count and on
    /// the play that ended.
    pub fn count_conditions(&self) -> impl Iterator<Item = &Condition> {
        self.conditions
            .iter()
            .filter(|condition| !matches!(condition, Condition::Hits(_) | Condition::PlayEnded(_)))
    }

    /// Whether its event must meet `condition`: a row that a play's end fires has no hit then, so
    /// its hit conditions only pick the hits it counts (`Rapier_Slash_Mod2`: "if Slash hits only 1
    /// target").
    pub fn runs_by(&self, condition: &Condition) -> bool {
        !(self.after_play() && matches!(condition, Condition::DamageRows(_) | Condition::Reaction))
    }
}

/// The spell areas of its holder that a row's effect holds in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ground {
    /// How the ids of the spells start.
    spells: &'static [&'static str],
}

impl Ground {
    /// The areas of ability `id`.
    fn of(id: &str) -> Option<Self> {
        GROUND_ROWS
            .iter()
            .find(|(row, _)| row.eq_ignore_ascii_case(id))
            .map(|(_, spells)| Self { spells })
    }

    /// Whether the areas of spell `spell` are of it.
    pub fn is_of(&self, spell: &str) -> bool {
        self.spells.iter().any(|start| spell.starts_with(start))
    }
}

/// The shape of a [`CrowdVolume`], m.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CrowdShape {
    /// Around its middle.
    Sphere {
        /// Its radius.
        radius: f32,
    },
    /// Ahead of its middle (Inferred from the names of its spells: "FacingTarget").
    Box {
        /// How far it goes to each side.
        half_width: f32,
        /// How far it goes ahead.
        length: f32,
        /// How far it goes up and down from its middle, together.
        height: f32,
    },
}

/// The volume whose characters count for an ability ([`Condition::Crowd`], [`Scale::Crowd`]): a
/// `SpellData` row with `TrackNumInVolume` that names the ability. Observed (`FUN_146768520`):
/// one that comes in or goes out tests the ability again.
#[derive(Debug, Clone, PartialEq)]
pub struct CrowdVolume {
    /// The `SpellID`.
    pub spell: String,
    /// Its shape.
    pub shape: CrowdShape,
    /// It counts the friends of the holder, else its enemies.
    pub friends: bool,
    /// The holder does not count.
    pub ignores_self: bool,
    /// It goes with the holder as long as it holds the ability; else it is there while its
    /// spell's area is.
    pub always: bool,
    /// The effects it gives to what it counts.
    pub effects: Vec<String>,
}

impl CrowdVolume {
    fn of(row: &SpellData) -> Option<(String, Self)> {
        let ability =
            filled(row.ability_id.as_deref()).filter(|_| row.track_num_in_volume == Some(true))?;
        // Volumes of a few metres.
        let metres = |cell: Option<f64>| cell.unwrap_or_default() as f32;
        let shape = if filled(row.shape_types.as_deref()) == Some(BOX_SHAPE) {
            CrowdShape::Box {
                half_width: metres(row.radius),
                length: metres(row.length),
                height: metres(row.height),
            }
        } else {
            CrowdShape::Sphere {
                radius: metres(row.radius),
            }
        };
        Some((
            ability.to_lowercase(),
            Self {
                spell: row.spell_id.clone(),
                shape,
                friends: filled(row.target_types.as_deref()) == Some(FRIEND_TARGET),
                ignores_self: row.ignore_self == Some(true),
                always: row.attach_to_owner == Some(true)
                    && row.duration.is_some_and(|duration| duration < 0),
                effects: list_of(row.status_effects.as_deref()),
            },
        ))
    }
}

/// The most hits counted for `row`; `None` when nobody asks for its hits.
fn counted_hits(row: &AbilityData) -> Option<u8> {
    let counted = row.track_hit_count == Some(true)
        || count(row.num_successful_hits)
        || count(row.num_consecutive_hits);
    counted.then(|| {
        row.max_tracked_hit_counts
            .and_then(|max| u8::try_from(max).ok())
            .filter(|max| *max > 0)
            .unwrap_or(u8::MAX)
    })
}

/// A small count cell; `None` for an empty one.
fn small(cell: Option<i64>) -> Option<u8> {
    cell.and_then(|count| u8::try_from(count).ok())
        .filter(|count| *count > 0)
}

/// A count cell; `None` for an empty one.
fn whole(cell: Option<i64>) -> Option<u32> {
    cell.and_then(|count| u32::try_from(count).ok())
        .filter(|count| *count > 0)
}

/// How the numbers of `row` grow.
fn scale_of(row: &AbilityData) -> Scale {
    let effects = [
        (
            row.per_status_effect_on_target,
            Side::Other,
            false,
            row.per_status_effect_on_target_max,
        ),
        (
            row.per_status_effect_on_self,
            Side::Holder,
            false,
            row.per_status_effect_on_self_max,
        ),
        (
            row.per_status_effect_stack_on_self,
            Side::Holder,
            true,
            row.per_status_effect_stack_on_self_max,
        ),
    ]
    .into_iter()
    .filter(|(on, ..)| *on == Some(true))
    .find_map(|(_, side, stacks, max)| {
        let (ids, categories) = match side {
            Side::Holder => (&row.status_effect, &row.status_effect_categories),
            Side::Other => (
                &row.target_status_effect,
                &row.target_status_effect_category,
            ),
        };
        Some(Scale::Effects {
            side,
            matched: match_of(ids.as_deref(), categories.as_deref())?,
            stacks,
            max: whole(max),
        })
    });
    if let Some(effects) = effects.or_else(|| stacked_target_effect(row)) {
        effects
    } else if count(row.num_around_me) {
        Scale::Crowd {
            max: whole(row.max_num_around_me),
        }
    } else if let Some(metres) = whole(row.linearly_scale_to_distance) {
        Scale::Distance(f64::from(metres))
    } else if far_shot(row) {
        Scale::Distance(FAR_SHOT_MOST_AT_M)
    } else if let (Some(first), Some(max), None | Some(false)) = (
        small(row.num_consecutive_hits),
        small(row.max_consecutive_hits),
        row.disable_consecutive_potency,
    ) {
        Scale::HitsInARow { first, max }
    } else {
        Scale::One
    }
}

/// The scale of a row that names one `TargetStatusEffect` with a `TargetStatusEffectStackSize`
/// of 1 and `GreaterThanOrEqual`: its numbers count each stack of it on the target, unless
/// `DisableScalePerTargetSEStack`. A row with no stack size ("targets with rapier's bleed") or
/// with a category does not grow.
///
/// Observed in the retail hits of one press: `Ability_Blunderbuss_SplittingGrenade` and
/// `Ability_Blunderbuss_AzothShrapnelBlast` lose their `BaseDamage` once more for each stack.
/// Inferred, from the game's text ("for each stack"), with no retail hit counted:
/// `Upgrade_Firestaff_PillarofFire_Dmg`, `GlobalPerk_Ability_Flail_Burst` and
/// `MasteryPerk_Ability_Flail_Eruption`. The flail's two texts:
/// `PerkID_Ability_Flail_Burst_Description` (2 %) and
/// `PerkID_WeaponMastery_Flail_Burst_Description` (8 %).
fn stacked_target_effect(row: &AbilityData) -> Option<Scale> {
    let ids = list_of(row.target_status_effect.as_deref());
    let at_least = row
        .target_status_effect_comparison
        .as_deref()
        .and_then(Compare::of)
        == Some(Compare::GreaterOrEqual);
    let grows = ids.len() == 1
        && row.target_status_effect_stack_size == Some(PER_STACK_SIZE)
        && at_least
        && row.disable_scale_per_target_se_stack != Some(true);
    grows.then(|| Scale::Effects {
        side: Side::Other,
        matched: EffectMatch::Ids(ids),
        stacks: true,
        // a row that consumes stacks counts the consumed ones ("for each consumed stack")
        max: whole(row.remove_target_status_effects_num_stacks),
    })
}

/// The effects of a list cell of ids, else of one of categories.
fn match_of(ids: Option<&str>, categories: Option<&str>) -> Option<EffectMatch> {
    let ids = list_of(ids);
    let categories = list_of(categories);
    if !ids.is_empty() {
        Some(EffectMatch::Ids(ids))
    } else if !categories.is_empty() {
        Some(EffectMatch::Categories(categories))
    } else {
        None
    }
}

/// The `AbilityTrigger` cell of an ability used: `OnPerform` at the use, `AfterPerform` at its
/// end; `None` for another cell.
fn perform_trigger(cell: Option<&str>) -> Option<Trigger> {
    match filled(cell)? {
        ON_PERFORM => Some(Trigger::Performed),
        AFTER_PERFORM => Some(Trigger::AfterPerformed),
        _ => None,
    }
}

/// The milliseconds of a cell of a few seconds; 0 for an empty one.
fn seconds_cell_ms(cell: Option<f64>) -> u64 {
    (cell.unwrap_or_default().max(0.0) * MS_PER_SECOND).round() as u64
}

/// The CRC-32 of each lowercase id of a list cell.
fn crcs_of(cell: Option<&str>) -> Vec<u32> {
    list_of(cell).iter().map(|id| lowercase_crc32(id)).collect()
}

/// A non-empty, trimmed cell.
fn filled(cell: Option<&str>) -> Option<&str> {
    cell.map(str::trim).filter(|cell| !cell.is_empty())
}

/// The entries of a list cell, trimmed; empty for an empty cell.
pub fn list_of(cell: Option<&str>) -> Vec<String> {
    filled(cell).map_or_else(Vec::new, |cell| {
        cell.split(LIST_SEPARATOR)
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

/// A number cell that holds something.
fn nonzero(value: Option<f64>) -> Option<f64> {
    value.filter(|value| *value != 0.0)
}

/// The conditions of `row`; with `takes_time`, its own status effect categories name the effects
/// whose time it changes and are no condition.
fn conditions_of(row: &AbilityData, takes_time: bool) -> Vec<Condition> {
    let mut conditions = Vec::new();
    if let Some(tag) = filled(row.weapon_tag.as_deref()) {
        conditions.push(Condition::WeaponTag(tag.to_owned()));
    }
    let attack_types = list_of(row.attack_type.as_deref());
    if !attack_types.is_empty() {
        conditions.push(Condition::AttackTypes(attack_types));
    }
    let ignored = list_of(row.ignore_disabled_attack_types.as_deref());
    if !ignored.is_empty() {
        conditions.push(Condition::NotAttackTypes(ignored));
    }
    let mut rows = crcs_of(row.damage_table_row.as_deref());
    rows.extend(crcs_of(row.remote_damage_table_row.as_deref()));
    if !rows.is_empty() {
        conditions.push(Condition::DamageRows(rows));
    }
    let applied = crcs_of(row.status_effect_being_applied.as_deref());
    if !applied.is_empty() {
        conditions.push(Condition::BeingApplied(applied));
    }
    let used = crcs_of(row.ability_list.as_deref());
    if !used.is_empty() {
        conditions.push(Condition::Performed(used));
    }
    let consumables = crcs_of(row.is_consumable_ids.as_deref());
    if !consumables.is_empty() {
        conditions.push(Condition::UsedConsumable(consumables));
    }
    let not_consumables = crcs_of(row.is_not_consumable_ids.as_deref());
    if !not_consumables.is_empty() {
        conditions.push(Condition::NotUsedConsumable(not_consumables));
    }
    if row.damage_is_melee == Some(true) {
        conditions.push(Condition::Melee);
    }
    if row.damage_is_ranged == Some(true) || far_shot(row) {
        conditions.push(Condition::Ranged);
    }
    let damage_types = list_of(row.damage_types.as_deref());
    if !damage_types.is_empty() {
        conditions.push(Condition::DamageTypes(damage_types));
    }
    let vitals = [
        (
            Side::Other,
            Vital::Health,
            &row.target_comparison_type,
            row.target_health_percent,
        ),
        (
            Side::Holder,
            Vital::Health,
            &row.my_comparison_type,
            row.my_health_percent,
        ),
        (
            Side::Holder,
            Vital::Stamina,
            &row.my_stamina_comparison_type,
            row.my_stamina_percent,
        ),
        (
            Side::Holder,
            Vital::Mana,
            &row.my_mana_comparison_type,
            row.my_mana_percent,
        ),
    ];
    for (side, vital, compare, percent) in vitals {
        // Observed in the texts of the 14 rows with a percent and no comparison: "below 50%
        // health".
        if let Some(percent) = percent.filter(|percent| *percent != 0) {
            conditions.push(Condition::Vital {
                side,
                vital,
                compare: compare
                    .as_deref()
                    .and_then(Compare::of)
                    .unwrap_or(Compare::Less),
                // A percent cell is 0 to 100.
                share: percent as f64 / PERCENT,
            });
        }
    }
    let target_stacks = StackRule::of(
        row.target_status_effect_comparison.as_deref(),
        row.target_status_effect_stack_size,
    );
    let own_stacks = StackRule::of(
        row.status_effect_comparison.as_deref(),
        row.status_effect_stack_size,
    );
    let target_owned = row.check_status_effects_on_target_owned == Some(true);
    let own_owned = row.check_owned_status_effects == Some(true);
    let effect_conditions = [
        (
            Side::Other,
            list_of(row.target_status_effect.as_deref()),
            EffectMatch::Ids as fn(Vec<String>) -> EffectMatch,
            target_stacks,
            target_owned,
        ),
        (
            Side::Other,
            list_of(row.target_status_effect_category.as_deref()),
            EffectMatch::Categories,
            target_stacks,
            target_owned,
        ),
        (
            Side::Holder,
            list_of(row.status_effect.as_deref()),
            EffectMatch::Ids,
            own_stacks,
            own_owned,
        ),
        (
            Side::Holder,
            if takes_time {
                Vec::new()
            } else {
                list_of(row.status_effect_categories.as_deref())
            },
            EffectMatch::Categories,
            own_stacks,
            own_owned,
        ),
    ];
    for (side, entries, matched, stacks, owned) in effect_conditions {
        if !entries.is_empty() {
            conditions.push(Condition::Effects {
                side,
                matched: matched(entries),
                stacks,
                owned,
            });
        }
    }
    let loads = list_of(row.equip_load_category.as_deref());
    if !loads.is_empty() {
        conditions.push(Condition::EquipLoads(loads));
    }
    let lacks = list_of(row.dont_have_status_effect.as_deref());
    if !lacks.is_empty() {
        conditions.push(Condition::LacksEffects(lacks));
    }
    for (side, cell) in [
        (Side::Other, &row.target_vitals_category),
        (Side::Holder, &row.attacker_vitals_category),
    ] {
        if let Some(category) = filled(cell.as_deref()) {
            conditions.push(Condition::Category {
                side,
                category: category.to_owned(),
            });
        }
    }
    if let (Some(compare), Some(metres)) = (
        row.dist_comparison_type.as_deref().and_then(Compare::of),
        row.dist_from_defender,
    ) {
        conditions.push(Condition::Distance { compare, metres });
    }
    if row.require_reaction == Some(true) {
        conditions.push(Condition::Reaction);
    }
    let modes = list_of(row.exclude_from_game_modes.as_deref());
    if !modes.is_empty() {
        conditions.push(Condition::NotInGameModes(modes));
    }
    let fragments = crcs_of(row.in_sequence.as_deref());
    if !fragments.is_empty() {
        conditions.push(Condition::PlaysFor {
            fragments,
            ms: seconds_cell_ms(row.in_sequence_time),
        });
    }
    for (cell, in_combat) in [
        (row.is_in_combat_state, true),
        (row.is_not_in_combat_state, false),
    ] {
        if cell == Some(true) {
            conditions.push(Condition::InCombat(in_combat));
        }
    }
    for (side, cell) in [
        (Side::Holder, row.has_grit_active),
        (Side::Other, row.target_has_grit_active),
    ] {
        if cell == Some(true) {
            conditions.push(Condition::Grit(side));
        }
    }
    for (side, cell) in [
        (Side::Holder, &row.my_sequence_marker),
        (Side::Other, &row.target_sequence_marker),
    ] {
        if let Some(marker) = filled(cell.as_deref()) {
            conditions.push(Condition::Marker {
                side,
                marker: marker.to_owned(),
            });
        }
    }
    let equipment = list_of(row.required_equipment.as_deref());
    if !equipment.is_empty() {
        conditions.push(Condition::Equipment(equipment));
    }
    if let Some(compare) = row
        .loaded_ammo_count_comparison_type
        .as_deref()
        .and_then(Compare::of)
    {
        conditions.push(Condition::LoadedAmmo {
            compare,
            shots: row.loaded_ammo_count.unwrap_or_default(),
        });
    }
    if filled(row.ability_on_cooldown_options.as_deref()) == Some(ACTIVE_WEAPON_COOLDOWNS) {
        let compare = row
            .ability_cooldown_comparison_type
            .as_deref()
            .and_then(Compare::of);
        conditions.push(Condition::WeaponOnCooldown(
            compare != Some(Compare::NotEqual),
        ));
    }
    if let Some(around) = row.num_around_me.filter(|count| *count != 0) {
        conditions.push(Condition::Crowd {
            compare: row
                .num_around_comparison_type
                .as_deref()
                .and_then(Compare::of)
                .unwrap_or(Compare::GreaterOrEqual),
            count: around,
        });
    }
    if let Some(hits) = small(row.num_successful_hits) {
        conditions.push(Condition::Hits(HitRule::Successful(hits)));
    } else if let Some(hits) = small(row.num_consecutive_hits) {
        conditions.push(Condition::Hits(HitRule::InARow {
            hits,
            restarts: row.reset_consecutive_on_success == Some(true),
            outlives_target: row.ignore_reset_consecutive_on_death == Some(true),
        }));
    } else if let Some(hits) = small(row.number_of_tracked_hits) {
        conditions.push(Condition::Hits(HitRule::Tracked(
            row.number_of_hits_comparison_type
                .as_deref()
                .and_then(Compare::of)
                .unwrap_or(Compare::GreaterOrEqual),
            hits,
        )));
    }
    let filters = list_of(row.target_collision_filters.as_deref());
    if !filters.is_empty() {
        conditions.push(Condition::TargetFilters(filters));
    }
    conditions.extend(
        filled(row.slayer_script_condition.as_deref())
            .map(|name| Condition::Script(lowercase_crc32(name))),
    );
    conditions.extend(
        filled(row.damage_category.as_deref())
            .map(|category| Condition::DamageCategory(DamageCategory::of(category))),
    );
    let reasons = crcs_of(row.dismount_reasons.as_deref());
    if !reasons.is_empty() {
        conditions.push(Condition::Dismounted(reasons));
    }
    let tradeskills = crcs_of(row.gathering_tradeskill.as_deref());
    if !tradeskills.is_empty() {
        conditions.push(Condition::Gathered(tradeskills));
    }
    if row.limit_on_healed_to_first_cast == Some(true) {
        conditions.push(Condition::FirstHealOfCast);
    }
    conditions
}

/// Whether the shots of `row`'s holder hurt more with their way ([`FAR_SHOT`]).
fn far_shot(row: &AbilityData) -> bool {
    filled(row.ranged_attack_name_override.as_deref()) == Some(FAR_SHOT)
}

/// The effects of `row`, which names an event or (`fired` false) stands: a standing row's
/// `CooldownTimer` and `Knockback` are stats of its holder ([`crate::attribute_bonuses`]) and no
/// event's effects.
fn effects_of(row: &AbilityData, fired: bool) -> Vec<Effect> {
    let mut effects = Vec::new();
    let by_script = SCRIPT_ROWS
        .iter()
        .any(|id| row.ability_id.eq_ignore_ascii_case(id));
    let own = row
        .self_apply_status_effect
        .as_deref()
        .filter(|_| !by_script);
    for (side, cell) in [
        (Side::Holder, own),
        (Side::Other, row.other_apply_status_effect.as_deref()),
    ] {
        let ids = list_of(cell);
        if !ids.is_empty() {
            effects.push(Effect::Apply { side, ids });
        }
    }
    // `AbilitySpecific` (141 of the 150 filled cells of build 25810808) removes the effects of
    // `StatusEffectsList`; the other cells name the effect (Observed, `CATACOMBS3` 948.154 s:
    // `AbilityID_Catacombs_ErosionLv0_v2`, whose list holds `Erosion_lv0_Indicator`, took that
    // indicator off 283 ms after it added the next one).
    let removed = match filled(row.remove_status_effects.as_deref()) {
        Some(ABILITY_SPECIFIC) => list_of(row.status_effects_list.as_deref()),
        cell => list_of(cell),
    };
    if !removed.is_empty() {
        effects.push(Effect::RemoveOwn(removed));
    }
    let effects_left = whole(row.num_status_effects_to_remove);
    let stacks_left = whole(row.num_status_effect_stacks_to_remove);
    let categories = list_of(row.status_effect_categories_list.as_deref());
    if filled(row.remove_status_effects.as_deref()) == Some(ABILITY_SPECIFIC)
        && !categories.is_empty()
    {
        effects.push(Effect::Cleanse {
            side: Side::Holder,
            matched: EffectMatch::Categories(categories),
            effects: effects_left,
            stacks: stacks_left,
            burst: None,
        });
    }
    if let Some(matched) = match_of(
        row.remove_target_status_effects_list.as_deref(),
        row.remove_target_status_effect_cats.as_deref(),
    ) {
        effects.push(Effect::Cleanse {
            side: Side::Other,
            matched,
            effects: whole(row.num_target_status_effects_to_remove),
            stacks: whole(row.remove_target_status_effects_num_stacks),
            burst: nonzero(row.consume_target_status_effect_mult),
        });
    }
    let shares = [
        (row.base_damage, Effect::DamageShare as fn(f64) -> Effect),
        (row.base_damage_reduction, Effect::TakenShare),
        (row.crit_chance, Effect::CritChance),
        (row.crit_damage, Effect::CritDamage),
        (row.headshot_damage, Effect::HeadshotShare),
        (row.hit_from_behind_damage, Effect::BehindShare),
        (row.armor_penetration, Effect::ArmorPenetration),
        (row.block_damage, Effect::BlockStamina),
        (row.dmg_pct_to_health, Effect::LifeSteal),
        (row.mana, Effect::ManaShare),
        (row.stamina.map(|points| points as f64), Effect::Stamina),
        (row.knockback.filter(|_| fired), Effect::Knockback),
        (row.threat_damage, Effect::ThreatShare),
        (row.crit_damage_reduction, Effect::CritTakenShare),
        (row.block_damage_reduction, Effect::BlockTakenShare),
        (row.heal_scaling_value_multiplier, Effect::HealShare),
        (row.physical_armor_max_health_mod, Effect::ArmorHealth),
        (
            row.headshot_armor_penetration,
            Effect::HeadshotArmorPenetration,
        ),
        (
            row.hit_from_behind_armor_penetration,
            Effect::BehindArmorPenetration,
        ),
        (row.max_health, Effect::MaxHealth),
        (row.consumable_heal_mod, Effect::ConsumableHeal),
        (
            row.target_cooldowns_extension_multiplier,
            Effect::ExtendCooldowns,
        ),
        (row.refund_ammo_percent_chance, Effect::RefundAmmo),
        (
            row.refund_consumable_percent_chance,
            Effect::RefundConsumable,
        ),
    ];
    effects.extend(
        shares
            .into_iter()
            .filter_map(|(value, effect)| nonzero(value).map(effect)),
    );
    effects.extend(
        nonzero(row.mana_cost_mult).map(|share| Effect::ManaCostShare {
            share,
            costs: crcs_of(row.mana_cost_list.as_deref()),
        }),
    );
    if far_shot(row) {
        effects.push(Effect::DamageShare(FAR_SHOT_MOST));
        effects.push(Effect::ShotAttack(FAR_SHOT.to_owned()));
    }
    effects.extend(whole(row.power_level_override).map(Effect::PowerLevel));
    effects.extend(
        nonzero(row.knockback_reduction).map(|share| Effect::KnockbackTaken {
            share,
            blocking: BLOCKING_ROWS.contains(&row.ability_id.as_str()),
        }),
    );
    if let Some(category) = filled(row.status_effect_category_to_transfer.as_deref()) {
        effects.extend(
            whole(row.num_status_effects_to_transfer).map(|count| Effect::Transfer {
                category: category.to_owned(),
                effects: count,
            }),
        );
    }
    effects.extend(whole(row.azoth).map(|amount| Effect::Azoth {
        amount,
        chance: row.give_azoth_percent_chance.unwrap_or(WHOLE_POTENCY),
    }));
    effects.extend(
        match_of(None, row.target_status_effect_potency_cats.as_deref())
            .zip(nonzero(row.target_status_effect_potency_mult))
            .map(|(matched, share)| Effect::GivenPotency { matched, share }),
    );
    if row.enable_taunt == Some(true) {
        effects.push(Effect::Taunts);
    }
    let points = filled(row.adjust_points_accumulator_self.as_deref())
        .and_then(|cell| cell.strip_prefix(COMBO_POINTS_CELL))
        .and_then(|points| points.parse().ok());
    effects.extend(points.map(Effect::ComboPoints));
    if let Some(spell) = filled(row.cast_spell.as_deref()) {
        effects.push(Effect::CastSpell(spell.to_owned()));
    }
    let lengthened = [
        (
            Side::Other,
            target_duration_match(row),
            row.target_status_effect_duration_mod,
        ),
        (
            Side::Holder,
            match_of(None, row.status_effect_duration_cats.as_deref()),
            row.status_effect_duration_mod,
        ),
    ];
    for (side, matched, seconds) in lengthened {
        if let Some((matched, seconds)) =
            matched.zip(seconds.filter(|seconds| fired && *seconds != 0))
        {
            // A few seconds.
            effects.push(Effect::Lengthen {
                side,
                matched,
                seconds: seconds as f64,
            });
        }
    }
    if let Some(seconds) = nonzero(row.cooldown_timer).filter(|_| fired) {
        let id = filled(row.cooldown_id.as_deref()).map(str::to_owned);
        let scope = match (filled(row.cdr_immediately_options.as_deref()), id) {
            (Some(ACTIVE_WEAPON_SCOPE), _) => Some(CooldownScope::ActiveWeapon),
            (Some(ALL_SCOPE), _) => Some(CooldownScope::All),
            (Some(ALL_EXCEPT_SCOPE), Some(id)) => Some(CooldownScope::AllExcept(id)),
            (_, Some(id)) => Some(CooldownScope::Ability(id)),
            (_, None) => None,
        };
        if let Some(scope) = scope {
            effects.push(Effect::Cooldown { scope, seconds });
        }
    }
    let [physical, elemental] =
        [row.physical_armor, row.elemental_armor].map(Option::unwrap_or_default);
    if physical != 0.0 || elemental != 0.0 {
        effects.push(Effect::Armor {
            physical,
            elemental,
        });
    }
    let mitigation: Vec<f64> = list_of(row.health_damage_mitigation.as_deref())
        .iter()
        .filter_map(|share| share.parse().ok())
        .collect();
    if let (Some(full), Some(empty)) = (
        mitigation.get(MITIGATION_FULL),
        mitigation.get(MITIGATION_EMPTY),
    ) {
        effects.push(Effect::Mitigation {
            full: *full,
            empty: *empty,
        });
    }
    if let Some(damage_row) = filled(row.damage_table_row_override.as_deref()) {
        effects.push(Effect::HitRow(damage_row.to_owned()));
    }
    let hit_effects = list_of(row.damage_table_status_effect_override.as_deref());
    if !hit_effects.is_empty() {
        effects.push(Effect::HitEffects(hit_effects));
    }
    let times = [
        // `Passive_Lifestaff_Protection_BuffDur` fills both sides' columns.
        (
            Side::Other,
            target_duration_match(row),
            row.target_status_effect_duration_mult,
        ),
        (
            Side::Holder,
            match_of(None, row.status_effect_duration_cats.as_deref()),
            row.status_effect_duration_mult.filter(|_| fired),
        ),
        (
            Side::Holder,
            match_of(
                None,
                row.status_effect_duration_cats
                    .as_deref()
                    .filter(|cell| !cell.trim().is_empty())
                    .or(row.status_effect_categories.as_deref()),
            ),
            row.status_effect_duration_reduction,
        ),
    ];
    for (side, matched, share) in times {
        if let Some((matched, share)) = matched.zip(nonzero(share)) {
            effects.push(Effect::EffectTime {
                side,
                matched,
                share,
                owned: row.only_change_owned_status_effects == Some(true),
            });
        }
    }
    if row.can_block_ranged_override == Some(true) {
        effects.push(Effect::BlocksRanged);
    }
    effects.extend(whole(row.set_health_on_fatal_damage_taken).map(Effect::SurviveAt));
    match filled(row.reset_cooldown_timers.as_deref()) {
        Some(ACTIVE_WEAPON_SCOPE) => {
            effects.push(Effect::ReadyCooldowns(CooldownScope::ActiveWeapon));
        }
        Some(ALL_SCOPE) => effects.push(Effect::ReadyCooldowns(CooldownScope::All)),
        _ => {}
    }
    effects
}

/// The effects whose duration `row` changes on the other side: those of
/// `TargetStatusEffectDurationList`, else of `TargetStatusEffectDurationCats`; `None` when it
/// names neither.
fn target_duration_match(row: &AbilityData) -> Option<EffectMatch> {
    match_of(
        row.target_status_effect_duration_list.as_deref(),
        row.target_status_effect_duration_cats.as_deref(),
    )
}

/// A column and whether a row fills it.
type Filled = (&'static str, fn(&AbilityData) -> bool);

/// The columns of `row` among `columns` that it fills.
/// The events that `row` names and the engine runs.
fn named_triggers(row: &AbilityData) -> Vec<Trigger> {
    let of_mob = |event: Option<bool>| event.filter(|_| runs_on_mob_events(&row.ability_id));
    [
        (row.on_hit, Trigger::Hit),
        (row.on_crit, Trigger::Crit),
        (row.on_kill, Trigger::Kill),
        (row.on_hit_taken, Trigger::HitTaken),
        (row.on_blocked_hit, Trigger::BlockedHit),
        (row.on_blocked_hit_taken, Trigger::BlockedHitTaken),
        (row.on_block_break, Trigger::BlockBreak),
        (row.on_target_block_break, Trigger::TargetBlockBreak),
        (row.on_head_shot, Trigger::HeadShot),
        (row.on_hit_behind, Trigger::HitBehind),
        (
            row.on_hit_taken_while_invulnerable,
            Trigger::HitTakenWhileInvulnerable,
        ),
        (row.on_crit_taken, Trigger::CritTaken),
        (row.on_used_consumable, Trigger::UsedConsumable),
        (row.on_weapon_swap, Trigger::WeaponSwap),
        (row.on_status_effect_applied, Trigger::StatusEffectApplied),
        (row.on_healed, Trigger::Healed),
        (row.on_executed, Trigger::Executed),
        (row.on_contributed_kill, Trigger::ContributedKill),
        (row.on_gathering_complete, Trigger::GatheringComplete),
        (row.on_in_action_long_enough, Trigger::PlayedLongEnough),
        (row.on_self_damage, Trigger::SelfDamage),
        (row.on_fatal_damage_taken, Trigger::FatalDamageTaken),
        (row.on_proj_passed_through, Trigger::ProjectilePassed),
        (row.on_dismount, Trigger::Dismount),
        (row.on_leg_shot, Trigger::LegShot),
        (
            row.on_target_status_effect_removed,
            Trigger::TargetEffectRemoved,
        ),
        (of_mob(row.on_target_set), Trigger::TargetSet),
        (of_mob(row.on_has_died), Trigger::HasDied),
        (of_mob(row.on_death), Trigger::Death),
    ]
    .into_iter()
    .filter(|(set, _)| *set == Some(true))
    .map(|(_, trigger)| trigger)
    .chain(perform_trigger(row.ability_trigger.as_deref()))
    .collect()
}

/// Whether `row` waits for an event, one the engine runs or not.
pub(crate) fn names_an_event(row: &AbilityData) -> bool {
    !named_triggers(row).is_empty()
        || !unread(row, UNREAD_EVENTS).is_empty()
        || [&row.ability_trigger, &row.after_action, &row.after_sequence]
            .into_iter()
            .any(text)
}

fn unread(row: &AbilityData, columns: &[Filled]) -> Vec<&'static str> {
    columns
        .iter()
        .filter(|(_, fills)| fills(row))
        .map(|(column, _)| *column)
        .collect()
}

fn text(cell: &Option<String>) -> bool {
    filled(cell.as_deref()).is_some()
}

fn number(cell: Option<f64>) -> bool {
    nonzero(cell).is_some()
}

fn count(cell: Option<i64>) -> bool {
    cell.is_some_and(|count| count != 0)
}

/// The event columns that the server runs no event for; the first three run for the
/// [`MOB_EVENT_ABILITIES`] alone.
const UNREAD_EVENTS: &[Filled] = &[
    ("OnTargetSet", |row| row.on_target_set == Some(true)),
    ("OnHasDied", |row| row.on_has_died == Some(true)),
    ("OnDeath", |row| row.on_death == Some(true)),
    ("OnDeathsDoor", |row| row.on_deaths_door == Some(true)),
    ("OnHealthChanged", |row| row.on_health_changed == Some(true)),
    ("OnManaChanged", |row| row.on_mana_changed == Some(true)),
    ("OnStatusEffectRemoved", |row| {
        row.on_status_effect_removed == Some(true)
    }),
    ("OnAttachedSpellTargetDied", |row| {
        row.on_attached_spell_target_died == Some(true)
    }),
    // Of the creatures (`AI_Fleeting`).
    ("OnEventPassiveConditionsPass", |row| {
        row.on_event_passive_conditions_pass == Some(true)
    }),
];

/// The condition columns that the engine does not check.
const UNREAD_CONDITIONS: &[Filled] = &[
    ("AbilityOnCooldownOptions", |row| {
        filled(row.ability_on_cooldown_options.as_deref())
            .is_some_and(|options| options != ACTIVE_WEAPON_COOLDOWNS)
    }),
    ("OnEventConditionalActivationChance", |row| {
        row.on_event_conditional_activation_chance == Some(true)
    }),
    ("MyAfflictionType", |row| text(&row.my_affliction_type)),
];

/// The effect columns that the engine does not carry out.
const UNREAD_EFFECTS: &[Filled] = &[
    ("RangedAttackNameOverride", |row| {
        text(&row.ranged_attack_name_override) && !far_shot(row)
    }),
    ("StaggerDamage", |row| number(row.stagger_damage)),
    ("StaggerDamageReduction", |row| {
        number(row.stagger_damage_reduction)
    }),
    ("ResetConsumableCooldowns", |row| {
        text(&row.reset_consumable_cooldowns)
    }),
];

/// What a hit's damage row tells the engine (`DamageData`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HitTraits {
    /// `AttackType` (`Light`, `Heavy`, `Ability`, `Heartgem`, ...).
    pub attack_type: Option<String>,
    /// `IsRanged`.
    pub ranged: bool,
    /// `DamageType` (`Slash`, `Fire`, ...).
    pub damage_type: Option<String>,
    /// The `Category` of that type.
    pub category: DamageCategory,
    /// It is an ability's row that the weapon shoots with its own ammo ([`AMMO_ABILITY_ROWS`]).
    pub ammo_ability: bool,
}

impl HitTraits {
    /// whether it hits by its ammo's factor: a normal shot, or an ability's that the weapon
    /// shoots with its own ammo. a spell's projectile does not (Observed, retail level 26 to 32:
    /// 14 hits of the bow's `Bow_ExplosionShot_Projectile` fit its 0.5 alone, none 0.5 x 1.2, and
    /// its crit adds 0.5 x 0.3, with normal shots of 1.0 x 1.2 in the same play)
    pub fn takes_ammo(&self) -> bool {
        self.ranged && (self.ammo_ability || self.attack_type.as_deref() != Some(ABILITY_ATTACK))
    }
}

/// What the rows say of one `AbilityID`. A hit asks for all of this for each ability that a
/// player holds: with the ids themselves, a player of 252 abilities paid 0.75 ms for a hit.
#[derive(Debug, Clone, Default, PartialEq)]
struct NumberedId {
    /// The index of its ability; `None` for an id that rows only require.
    ability: Option<usize>,
    /// The numbers of the ids its ability requires ([`PassiveAbility::requires`]).
    requires: Vec<usize>,
    /// The numbers of its helper abilities ([`PassiveAbility::helps`]).
    helpers: Vec<usize>,
}

/// Every passive ability that combat events fire, and the traits of every damage row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PassiveAbilities {
    abilities: Vec<PassiveAbility>,
    /// The number of each `AbilityID` that a row has or requires, as the rows write it and in
    /// lowercase: its place in the order of the lowercase ids.
    numbers: HashMap<String, usize>,
    /// The abilities of each number.
    numbered: Vec<NumberedId>,
    /// The traits of each damage row.
    hits: HashMap<RowKey, HitTraits>,
    /// The crowd volumes of each lowercase `AbilityID`.
    crowds: HashMap<String, Vec<CrowdVolume>>,
}

impl PassiveAbilities {
    /// The abilities of the `AbilityData` rows of `tables` and the hit traits of its
    /// `DamageData` rows.
    pub fn from_tables(tables: &Tables) -> Self {
        let categories = &DamageCategory::by_type(tables);
        let hits = tables.damage_data.iter().flat_map(|table| {
            table.rows.iter().map(move |row| {
                (
                    table.unique_id.as_str(),
                    row.damage_id.as_str(),
                    HitTraits {
                        attack_type: filled(row.attack_type.as_deref()).map(str::to_owned),
                        ranged: filled(row.is_ranged.as_deref()) == Some(RANGED_CELL),
                        damage_type: filled(row.damage_type.as_deref()).map(str::to_owned),
                        category: filled(row.damage_type.as_deref())
                            .and_then(|name| categories.get(name).copied())
                            .unwrap_or_default(),
                        ammo_ability: AMMO_ABILITY_ROWS
                            .iter()
                            .any(|shot| shot.eq_ignore_ascii_case(&row.damage_id)),
                    },
                )
            })
        });
        Self::build(
            tables.ability_data.iter().flat_map(|table| &table.rows),
            hits,
        )
        .with_crowds(tables.spell_data.iter().flat_map(|table| &table.rows))
    }

    /// Reads the crowd volumes of the spells `rows`.
    pub fn with_crowds<'a>(mut self, rows: impl IntoIterator<Item = &'a SpellData>) -> Self {
        for (ability, volume) in rows.into_iter().filter_map(CrowdVolume::of) {
            self.crowds.entry(ability).or_default().push(volume);
        }
        self
    }

    /// The crowd volumes of ability `id` (case does not matter).
    pub fn crowds(&self, id: &str) -> &[CrowdVolume] {
        self.crowds
            .get(&id.to_lowercase())
            .map_or(&[], Vec::as_slice)
    }

    /// The abilities of `rows` and the hit traits `hits` (table, damage id, traits).
    pub fn build<'a>(
        rows: impl IntoIterator<Item = &'a AbilityData>,
        hits: impl IntoIterator<Item = (&'a str, &'a str, HitTraits)>,
    ) -> Self {
        let abilities: Vec<PassiveAbility> = rows
            .into_iter()
            .filter_map(PassiveAbility::of_row)
            .collect();
        let ids: BTreeSet<&String> = abilities
            .iter()
            .flat_map(|ability| ability.requires.iter().chain([&ability.id]))
            .collect();
        let lowercase: BTreeSet<String> = ids.iter().map(|id| id.to_lowercase()).collect();
        let mut numbered = vec![NumberedId::default(); lowercase.len()];
        let mut numbers: HashMap<String, usize> = lowercase
            .into_iter()
            .enumerate()
            .map(|(number, id)| (id, number))
            .collect();
        for id in ids {
            let number = numbers[&id.to_lowercase()];
            numbers.insert(id.clone(), number);
        }
        for (index, ability) in abilities.iter().enumerate() {
            let number = numbers[&ability.id];
            // The first row of an id counts.
            if numbered[number].ability.is_none() {
                numbered[number].ability = Some(index);
                numbered[number].requires = ability.requires.iter().map(|id| numbers[id]).collect();
            }
            if let Some(helped) = &ability.helps {
                numbered[numbers[helped]].helpers.push(number);
            }
        }
        let hits = hits
            .into_iter()
            .map(|(table, id, traits)| (RowKey::of(table, id), traits))
            .collect();
        Self {
            abilities,
            numbers,
            numbered,
            hits,
            crowds: HashMap::new(),
        }
    }

    /// The fragments of each `InSequence` condition of the abilities.
    pub fn play_conditions(&self) -> impl Iterator<Item = &[u32]> {
        self.abilities
            .iter()
            .flat_map(|ability| &ability.conditions)
            .filter_map(|condition| match condition {
                Condition::PlaysFor { fragments, .. } => Some(fragments.as_slice()),
                _ => None,
            })
    }

    /// The ability of id `id` (case does not matter).
    pub fn get(&self, id: &str) -> Option<&PassiveAbility> {
        self.numbered_ability(self.number(id)?)
    }

    /// The number of `AbilityID` `id` (case does not matter): its place in the order of the
    /// lowercase ids. `None` for an id that no row has or requires.
    pub fn number(&self, id: &str) -> Option<usize> {
        self.numbers
            .get(id)
            .or_else(|| self.numbers.get(&id.to_lowercase()))
            .copied()
    }

    /// The ability of number `number` ([`Self::number`]).
    pub fn numbered_ability(&self, number: usize) -> Option<&PassiveAbility> {
        self.abilities.get(self.numbered.get(number)?.ability?)
    }

    /// The numbers of the abilities that ability `number` requires.
    pub fn required_numbers(&self, number: usize) -> &[usize] {
        self.numbered
            .get(number)
            .map_or(&[], |id| id.requires.as_slice())
    }

    /// The numbers of the helper abilities of ability `number`.
    pub fn helper_numbers(&self, number: usize) -> &[usize] {
        self.numbered
            .get(number)
            .map_or(&[], |id| id.helpers.as_slice())
    }

    /// The abilities a holder has with no point spent ([`PassiveAbility::held_by_default`]).
    pub fn held_by_default(&self) -> impl Iterator<Item = &PassiveAbility> {
        self.abilities
            .iter()
            .filter(|ability| ability.held_by_default)
    }

    /// The helper abilities of ability `id` (case does not matter).
    pub fn helpers_of(&self, id: &str) -> impl Iterator<Item = &PassiveAbility> {
        self.number(id)
            .into_iter()
            .flat_map(|number| self.helper_numbers(number))
            .filter_map(|number| self.numbered_ability(*number))
    }

    /// The script conditions that the abilities `held` (ids) and their helpers name.
    pub fn script_conditions_of<'a>(
        &self,
        held: impl IntoIterator<Item = &'a str>,
    ) -> BTreeSet<u32> {
        held.into_iter()
            .flat_map(|id| self.get(id).into_iter().chain(self.helpers_of(id)))
            .flat_map(|ability| ability.conditions.iter().chain(&ability.after_hit))
            .filter_map(|condition| match condition {
                Condition::Script(name) => Some(*name),
                _ => None,
            })
            .collect()
    }

    /// The traits of damage row `row`.
    pub fn hit(&self, row: RowKey) -> Option<&HitTraits> {
        self.hits.get(&row)
    }

    /// Every ability.
    pub fn all(&self) -> &[PassiveAbility] {
        &self.abilities
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(fields: serde_json::Value) -> AbilityData {
        serde_json::from_value(fields).expect("row")
    }

    #[test]
    fn an_id_has_its_number_in_every_spelling_in_the_order_of_the_lowercase_ids() {
        let of = |id: &str, required: Option<&str>, share: f64| {
            row(serde_json::json!({
                "ability_id": id, "on_hit": true, "base_damage": share,
                "required_equipped_ability_id": required,
            }))
        };
        let rows = [
            of("b_helper", Some("C_Helped"), 0.1),
            of("a_first", None, 0.2),
            of("A_FIRST", None, 0.3),
            of("d_helper", Some("c_helped"), 0.4),
        ];
        let book = PassiveAbilities::build(&rows, []);
        let numbers = ["A_first", "B_HELPER", "c_helped", "D_helper"].map(|id| book.number(id));
        assert_eq!(numbers, [Some(0), Some(1), Some(2), Some(3)]);
        assert_eq!(book.number("no_row"), None);
        assert_eq!(
            book.get("A_FIRST"),
            PassiveAbility::of_row(&rows[1]).as_ref(),
            "the first row of an id"
        );
        assert_eq!(book.numbered_ability(2), None, "an id that rows only name");
        assert_eq!(book.helper_numbers(2), [1, 3]);
        assert_eq!(book.required_numbers(1), [2]);
    }

    #[test]
    fn a_row_without_a_combat_trigger_is_no_passive() {
        assert_eq!(
            PassiveAbility::of_row(&row(serde_json::json!({
                "ability_id": "Foc_Bonus_100_1",
                "max_mana": 0.1
            }))),
            None
        );
    }

    /// Rows of build 25810808: a row of one named target effect from 1 stack on grows with its
    /// stacks. Tondo's bonus on a bleeding target (`Rapier_Slash_Mod3`, no stack size), a row of
    /// a category, one of 3 stacks and one that turns it off do not.
    #[test]
    fn a_row_of_one_target_effect_from_one_stack_on_counts_its_stacks() {
        const SMOLDER: &str = "FireStaff_Pyro_DOT";
        let scale = |fields: serde_json::Value| {
            let mut cells = serde_json::json!({
                "ability_id": "Stacked",
                "on_hit": true,
                "base_damage": 0.05
            });
            let columns = cells.as_object_mut().expect("columns");
            columns.extend(fields.as_object().expect("fields").clone());
            PassiveAbility::of_row(&row(cells))
                .expect("a passive")
                .scale
        };
        let from_one = serde_json::json!({
            "target_status_effect": SMOLDER,
            "target_status_effect_stack_size": 1,
            "target_status_effect_comparison": "GreaterThanOrEqual"
        });
        assert_eq!(
            scale(from_one.clone()),
            Scale::Effects {
                side: Side::Other,
                matched: EffectMatch::Ids(vec![SMOLDER.to_owned()]),
                stacks: true,
                max: None,
            }
        );
        let mut consuming = from_one.clone();
        consuming["remove_target_status_effects_list"] = SMOLDER.into();
        consuming["remove_target_status_effects_num_stacks"] = 1.into();
        assert!(matches!(
            scale(consuming),
            Scale::Effects { max: Some(1), .. }
        ));
        let mut disabled = from_one;
        disabled["disable_scale_per_target_se_stack"] = true.into();
        for fields in [
            disabled,
            serde_json::json!({"target_status_effect": "Rapier_Bleed_DOT"}),
            serde_json::json!({
                "target_status_effect_category": "Burn",
                "target_status_effect_stack_size": 1,
                "target_status_effect_comparison": "GreaterThanOrEqual"
            }),
            serde_json::json!({
                "target_status_effect": SMOLDER,
                "target_status_effect_stack_size": 3,
                "target_status_effect_comparison": "GreaterThanOrEqual"
            }),
        ] {
            assert_eq!(scale(fields.clone()), Scale::One, "{fields}");
        }
    }

    /// Rows of build 25810808: the start of the next play ends the count of a row with a timed
    /// `InSequence` only.
    #[test]
    fn the_next_play_ends_the_count_of_a_row_in_a_play() {
        const SLASH: &str = "Ability_Rapier_Slash";
        const PATH: &str = "Ability_WarHammer_PathOfDestiny";
        let tracks = |fields: serde_json::Value| {
            let mut cells = serde_json::json!({
                "ability_id": "Counts",
                "on_hit": true,
                "track_hit_count": true,
                "base_damage": 0.1
            });
            let columns = cells.as_object_mut().expect("columns");
            columns.extend(fields.as_object().expect("fields").clone());
            PassiveAbility::of_row(&row(cells)).expect("a passive")
        };
        for (fields, ends) in [
            (serde_json::json!({"after_sequence": SLASH}), false),
            (
                serde_json::json!({"in_sequence": PATH, "in_sequence_time": 0.1}),
                true,
            ),
            (serde_json::json!({}), false),
        ] {
            assert_eq!(
                tracks(fields.clone()).count_ends_with_play(),
                ends,
                "{fields}"
            );
        }
    }

    /// Rows of build 25810808: an attack with another damage row ends the count of
    /// `Passive_WarHammer_CrowdCrusher_HPOnCCHit`, which asks for a number, and leaves that of
    /// `GlobalPerk_Ability_Hatchet_RagingTorrent`. A new play of its own attack ends the first one
    /// from 3 hits on, and that of `Rapier_Slash_Mod2` from 1. Its weapon out of the hand ends the
    /// first one, and not that of a row with no weapon or of `Rapier_Slash_Mod2`.
    #[test]
    fn another_attack_and_a_put_away_end_counts() {
        const SHOCKWAVE: &str = "Warhammer_Damage_Shockwave";
        const TORRENT: &str = "Hatchet_Damage_RapidStrikes";
        const SLASH: &str = "1H_Rapier_Slash";
        const LIGHT: &str = "Warhammer_Light1";
        const MOST: u8 = 5;
        let hammer = ["Warhammer".to_owned()];
        for (cells, own, full_at, by_put_away) in [
            (
                serde_json::json!({"weapon_tag": "Warhammer", "damage_table_row": SHOCKWAVE,
                    "number_of_tracked_hits": 3,
                    "number_of_hits_comparison_type": "LessThanOrEqual"}),
                SHOCKWAVE,
                Some(3),
                true,
            ),
            (
                serde_json::json!({"damage_table_row": TORRENT}),
                TORRENT,
                None,
                false,
            ),
            (
                serde_json::json!({"weapon_tag": "Rapier", "damage_table_row": SLASH,
                    "number_of_tracked_hits": 1, "is_global_ability": true,
                    "number_of_hits_comparison_type": "Equal"}),
                SLASH,
                Some(1),
                false,
            ),
        ] {
            let mut fields = serde_json::json!({
                "ability_id": "Counts",
                "on_hit": true,
                "track_hit_count": true,
                "base_damage": 0.1
            });
            let columns = fields.as_object_mut().expect("columns");
            columns.extend(cells.as_object().expect("cells").clone());
            let ability = PassiveAbility::of_row(&row(fields)).expect("a passive");
            let ends =
                |attack, earlier| ability.count_ends_with_attack(lowercase_crc32(attack), earlier);
            assert_eq!(
                (ends(own, None), ends(LIGHT, None)),
                (false, full_at.is_some()),
                "{own}"
            );
            for hits in 1..=MOST {
                let full = full_at.is_some_and(|full_at| hits >= full_at);
                assert_eq!(ends(own, Some(hits)), full, "{own}: {hits} hits");
            }
            assert_eq!(!ability.keeps_count_with(&[]), by_put_away, "{own}");
            assert!(own != SHOCKWAVE || ability.keeps_count_with(&hammer));
        }
    }

    /// Rows of build 25810808 (`javelindata_ability_ai`): the six of the elite buffs run on their
    /// event. Every other row with such an event stays out, as before they were read.
    #[test]
    fn only_the_named_abilities_of_mobs_run_on_a_target_and_a_death() {
        let of = |id: &str, event: &str, spell: &str| {
            PassiveAbility::of_row(&row(serde_json::json!({
                "ability_id": id, event: true, "cast_spell": spell,
            })))
        };
        for (id, event, spell, trigger) in [
            (
                "AI_Frost_Aura",
                "on_target_set",
                "AI_FrostAura",
                Trigger::TargetSet,
            ),
            (
                "AI_RotatingBeam",
                "on_target_set",
                "AI_RotatingBeam",
                Trigger::TargetSet,
            ),
            ("AI_Slime", "on_target_set", "AI_Slime", Trigger::TargetSet),
            (
                "AI_SelfDestruct_OnDeath",
                "on_has_died",
                "AI_Explosion",
                Trigger::HasDied,
            ),
            (
                "AI_SelfDestruct_Corruption_OnDeath",
                "on_has_died",
                "AI_Corruption_Explosion",
                Trigger::HasDied,
            ),
            (
                "AI_Corruption_Pool",
                "on_death",
                "AI_Corruption_Pool",
                Trigger::Death,
            ),
        ] {
            let ability = of(id, event, spell).expect(id);
            assert_eq!(ability.triggers, [trigger], "{id}");
            assert_eq!(ability.effects, [Effect::CastSpell(spell.to_owned())]);
            assert!(ability.fires(), "{id}");
        }
        for id in ["AI_ProjectileShield", "AI_PillarGoat_Knockback"] {
            assert!(!runs_on_mob_events(id), "{id}: its effect is not built");
        }
        for (id, event) in [
            ("AI_ProjectileShield", "on_target_set"),
            ("AI_Turret", "on_target_set"),
            ("AI_Geyser", "on_target_set"),
            ("Mut_RotatingBeam", "on_target_set"),
            (
                "AI_SelfDestruct_Corruption_25Percent_OnDeath",
                "on_has_died",
            ),
            ("Mut_Fir_Death", "on_has_died"),
            ("AI_Haunted", "on_death"),
        ] {
            assert_eq!(of(id, event, "AI_Test"), None, "{id}");
        }
    }

    /// Build 25810808 `AI_PoisonOnHit`.
    #[test]
    fn the_poison_buff_needs_a_heavy_or_magic_hit_that_did_damage() {
        let poison = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "AI_PoisonOnHit",
            "on_hit": true,
            "require_reaction": true,
            "attack_type": "Heavy,Magic",
            "other_apply_status_effect": "AI_PoisonOnHit_Damage"
        })))
        .expect("passive");
        assert_eq!(poison.triggers, [Trigger::Hit]);
        assert!(poison.fires());
        assert!(poison.conditions.contains(&Condition::Reaction));
        assert!(poison.conditions.contains(&Condition::AttackTypes(vec![
            "Heavy".to_owned(),
            "Magic".to_owned()
        ])));
        assert_eq!(
            poison.effects,
            [Effect::Apply {
                side: Side::Other,
                ids: vec!["AI_PoisonOnHit_Damage".to_owned()],
            }]
        );
    }

    /// Build 25810808 `Core_Dagger_Combo`: a holder of the daggers has it with no point spent, and
    /// its hit gives a combo point.
    #[test]
    fn the_daggers_own_ability_gives_a_combo_point() {
        let combo = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Core_Dagger_Combo",
            "on_hit": true,
            "weapon_tag": "Dagger",
            "unlock_default": true,
            "equip_when_unsheathed": true,
            "adjust_points_accumulator_self": "ActiveWeaponComboPoints:1.0"
        })))
        .expect("passive");
        assert!(combo.held_by_default);
        assert_eq!(combo.effects, [Effect::ComboPoints(1.0)]);
    }

    /// Build 25810808 `Passive_Musket_StickyStamina` (Unflinching Walk): an `OnHit` of the
    /// sticky bomb's `RemoteDamageTableRow` alone; a hit of another row does not fire it.
    #[test]
    fn a_remote_damage_row_is_a_condition_on_the_hit_row() {
        const EXPLOSION_ROW: &str = "Musket_StickyBomb_Explosion";
        let ability = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Passive_Musket_StickyStamina",
            "on_hit": true,
            "weapon_tag": "Rifle",
            "remote_damage_table_row": EXPLOSION_ROW,
            "self_apply_status_effect": "Musket_Sticky_StaminaRegen"
        })))
        .expect("passive");
        assert_eq!(
            ability.conditions,
            [
                Condition::WeaponTag("Rifle".to_owned()),
                Condition::DamageRows(vec![lowercase_crc32(EXPLOSION_ROW)]),
            ]
        );
        assert!(
            ability.unread_effects.is_empty(),
            "{:?}",
            ability.unread_effects
        );
    }

    /// Build 25810808 `Upgrade_Musket_Burn_ExtendBurnOnHeadshot` (Chronic Trauma) lengthens the
    /// burn its list names by 4 s; `Ultimate_Lifestaff_Protection` lengthens the effects of its
    /// categories by 2 s.
    #[test]
    fn a_target_duration_mod_lengthens_the_listed_or_categorized_effects() {
        let trauma = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Upgrade_Musket_Burn_ExtendBurnOnHeadshot",
            "on_head_shot": true,
            "damage_table_row": "Musket_Damage_PowderBurn",
            "target_status_effect_duration_list": "Musket_PowderBurn_Burn",
            "target_status_effect_duration_mod": 4
        })))
        .expect("passive");
        assert_eq!(
            trauma.effects,
            [Effect::Lengthen {
                side: Side::Other,
                matched: EffectMatch::Ids(vec!["Musket_PowderBurn_Burn".to_owned()]),
                seconds: 4.0,
            }]
        );
        assert!(
            trauma.unread_effects.is_empty(),
            "{:?}",
            trauma.unread_effects
        );
        let protection = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Ultimate_Lifestaff_Protection",
            "on_healed": true,
            "target_status_effect_duration_cats": "Buff",
            "target_status_effect_duration_mod": 2
        })))
        .expect("passive");
        assert_eq!(
            protection.effects,
            [Effect::Lengthen {
                side: Side::Other,
                matched: EffectMatch::Categories(vec!["Buff".to_owned()]),
                seconds: 2.0,
            }]
        );
    }

    /// Build 25810808: 32 rows set `OnHitTakenWhileInvulnerable`, 12 `OnCritTaken`, 21
    /// `OnUsedConsumable` and 5 `OnWeaponSwap` (probe `abilitycols`, 2026-11-29).
    #[test]
    fn the_dodge_crit_taken_consumable_swap_and_gather_columns_fire_their_rows() {
        for (column, trigger) in [
            (
                "on_hit_taken_while_invulnerable",
                Trigger::HitTakenWhileInvulnerable,
            ),
            ("on_crit_taken", Trigger::CritTaken),
            ("on_used_consumable", Trigger::UsedConsumable),
            ("on_weapon_swap", Trigger::WeaponSwap),
            ("on_gathering_complete", Trigger::GatheringComplete),
        ] {
            let ability = PassiveAbility::of_row(&row(serde_json::json!({
                "ability_id": "Test_Event",
                column: true,
                "stamina": 5
            })))
            .expect("passive");
            assert_eq!(ability.triggers, [trigger], "{column}");
            assert!(!trigger.by_holder(), "{column}: no hit of the holder");
        }
    }

    /// Build 25810808: `Passive_Greatsword_Off_4` (`OnStatusEffectApplied`,
    /// `StatusEffectBeingApplied`), `GlobalPerk_Ability_Rapier_Evade` (`AbilityTrigger`
    /// `OnPerform`, `AbilityList`), `GlobalPerk_Ability_Musket_Traps` (`AfterPerform`), the
    /// healer perks (`OnHealed`), and `RemoveStatusEffects` `AbilitySpecific` with its
    /// `StatusEffectsList` (141 of 150 filled cells).
    #[test]
    fn the_applied_performed_healed_rows_and_the_ability_specific_removal_read() {
        let applied = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Passive_Greatsword_Off_4",
            "on_status_effect_applied": true,
            "status_effect_being_applied": "Greatsword_Stance_Offense",
            "self_apply_status_effect": "Greatsword_Passive_NextHitCrit"
        })))
        .expect("passive");
        assert_eq!(applied.triggers, [Trigger::StatusEffectApplied]);
        assert_eq!(
            applied.conditions,
            [Condition::BeingApplied(vec![lowercase_crc32(
                "Greatsword_Stance_Offense"
            )])]
        );
        for (cell, trigger) in [
            ("OnPerform", Trigger::Performed),
            ("AfterPerform", Trigger::AfterPerformed),
        ] {
            let used = PassiveAbility::of_row(&row(serde_json::json!({
                "ability_id": "Test_Perform",
                "ability_trigger": cell,
                "ability_list": "Ability_Rapier_Evasion,Rapier_Evasion_Mod3",
                "self_apply_status_effect": "Status_Perk_Rapier_Evade"
            })))
            .expect("passive");
            assert_eq!(used.triggers, [trigger], "{cell}");
            assert_eq!(
                used.conditions,
                [Condition::Performed(vec![
                    lowercase_crc32("Ability_Rapier_Evasion"),
                    lowercase_crc32("Rapier_Evasion_Mod3"),
                ])]
            );
        }
        let potion = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Test_OnPotion",
            "on_used_consumable": true,
            "is_consumable_ids": "PotionHealthT1,serumregent5",
            "is_not_consumable_ids": "PotionGypsumYellow",
            "self_apply_status_effect": "Status_A"
        })))
        .expect("passive");
        assert_eq!(
            potion.conditions,
            [
                Condition::UsedConsumable(vec![
                    lowercase_crc32("PotionHealthT1"),
                    lowercase_crc32("SerumRegenT5"),
                ]),
                Condition::NotUsedConsumable(vec![lowercase_crc32("PotionGypsumYellow")]),
            ]
        );
        let healed = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Test_Healed",
            "on_healed": true,
            "remove_status_effects": "AbilitySpecific",
            "status_effects_list": "Status_A,Status_B"
        })))
        .expect("passive");
        assert_eq!(healed.triggers, [Trigger::Healed]);
        let executed = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Global_Weapon_OnKillHeal",
            "on_executed": true,
            "self_apply_status_effect": "Status_ItemPerk_Weapon_OnKillHeal"
        })))
        .expect("passive");
        assert_eq!(executed.triggers, [Trigger::Executed]);
        let contributed = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Foc_Bonus_250_1",
            "on_contributed_kill": true,
            "on_executed": true,
            "self_apply_status_effect": "ATB_Foc_Bonus_250_1_Effect"
        })))
        .expect("passive");
        assert_eq!(
            contributed.triggers,
            [Trigger::Executed, Trigger::ContributedKill]
        );
        assert!(
            !Trigger::ContributedKill.by_holder(),
            "an own event: the kill may be another player's"
        );
        assert!(Trigger::Executed.by_holder(), "the holder's kill");
        assert_eq!(
            healed.effects,
            [Effect::RemoveOwn(vec![
                "Status_A".to_owned(),
                "Status_B".to_owned()
            ])]
        );
    }

    #[test]
    fn a_head_shot_and_a_hit_from_behind_fire_their_rows_and_raise_their_hits() {
        let head = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Test_HeadshotDamage",
            "on_head_shot": true,
            "headshot_damage": 0.1
        })))
        .expect("passive");
        assert_eq!(head.triggers, [Trigger::HeadShot]);
        assert_eq!(head.effects, [Effect::HeadshotShare(0.1)]);
        assert!(head.fires(), "{:?}", head.unread_effects);
        let behind = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Test_BackstabDamage",
            "hit_from_behind_damage": 0.2
        })))
        .expect("an always-on node");
        assert_eq!(behind.effects, [Effect::BehindShare(0.2)]);
        assert!(Trigger::HitBehind.by_holder() && Trigger::HeadShot.by_holder());
    }

    #[test]
    fn a_tree_node_without_a_trigger_that_changes_hits_fires_on_every_hit() {
        // Retail rows of build 25810808.
        let node = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Passive_Firestaff_FireMage_CritDmg",
            "crit_damage": 0.15,
            "tree_id": 1,
            "weapon_tag": "FireMagic"
        })))
        .expect("passive");
        assert_eq!(node.triggers, ALWAYS_ON_TRIGGERS);
        assert_eq!(node.effects, [Effect::CritDamage(0.15)]);
        assert!(
            node.conditions
                .contains(&Condition::WeaponTag("FireMagic".to_owned()))
        );
        assert!(node.fires());
        // An active ability's own row: "penetrates 35% of the target's armor", while it plays.
        let active = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Ability_Warhammer_ArmorBreaker",
            "armor_penetration": 0.35,
            "in_sequence": "Ability_WarHammer_BlockBreaker",
            "in_sequence_time": 0.1,
            "is_active_ability": true
        })))
        .expect("passive");
        assert_eq!(active.effects, [Effect::ArmorPenetration(0.35)]);
        assert!(active.standing && active.fires());
        let plain = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Ability_Spear_Sweep",
            "cooldown_id": "Ability_Spear_Sweep",
            "is_active_ability": true
        })));
        assert_eq!(plain, None, "an active ability that changes nothing");
    }

    #[test]
    fn a_weapon_passive_reads_its_trigger_conditions_and_effects() {
        // Retail row of build 25810808.
        let ability = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Upgrade_Dagger_Stealth_1_SurprisedSlow",
            "equip_when_unsheathed": true,
            "on_hit": true,
            "other_apply_status_effect": "Status_Dagger_Stealth_Surprised_Slow",
            "require_reaction": true,
            "required_ability_id": "Ability_Dagger_Stealth",
            "required_equipped_ability_id": "Upgrade_Dagger_Stealth_1",
            "target_status_effect": "Status_Dagger_Stealth_Surprised",
            "weapon_tag": "Dagger"
        })))
        .expect("passive");
        assert_eq!(ability.triggers, [Trigger::Hit]);
        assert_eq!(
            ability.requires,
            ["Ability_Dagger_Stealth", "Upgrade_Dagger_Stealth_1"]
        );
        assert_eq!(
            ability.conditions,
            [
                Condition::WeaponTag("Dagger".to_owned()),
                Condition::Effects {
                    side: Side::Other,
                    matched: EffectMatch::Ids(vec!["Status_Dagger_Stealth_Surprised".to_owned()]),
                    stacks: StackRule::Any,
                    owned: false,
                },
                Condition::Reaction,
            ]
        );
        assert_eq!(
            ability.effects,
            [Effect::Apply {
                side: Side::Other,
                ids: vec!["Status_Dagger_Stealth_Surprised_Slow".to_owned()],
            }]
        );
        assert!(ability.fires());
    }

    #[test]
    fn a_cast_spell_row_fires_its_spell() {
        // Retail row: Defensive Strike's second upgrade chains on a hit.
        let ability = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Upgrade_Flail_DefensiveStrike_Upgrade2",
            "on_hit": true,
            "require_reaction": true,
            "cast_spell": "Spell_Flail_DefensiveStrike_ConnectChain"
        })))
        .expect("passive");
        assert_eq!(
            ability.effects,
            [Effect::CastSpell(
                "Spell_Flail_DefensiveStrike_ConnectChain".to_owned()
            )]
        );
        assert!(ability.unread_effects.is_empty());
        assert!(ability.fires());
    }

    #[test]
    fn a_grit_cell_is_a_condition_on_the_holders_grit() {
        // Retail row.
        let ability = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Upgrade_WarHammer_ClearOut_CDRonHit",
            "cdr_immediately_options": "AbilitySpecific",
            "cooldown_id": "Ability_WarHammer_ClearOut",
            "cooldown_timer": -0.05,
            "has_grit_active": true,
            "on_hit": true
        })))
        .expect("passive");
        assert_eq!(
            ability.effects,
            [Effect::Cooldown {
                scope: CooldownScope::Ability("Ability_WarHammer_ClearOut".to_owned()),
                seconds: -0.05,
            }]
        );
        assert_eq!(ability.conditions, [Condition::Grit(Side::Holder)]);
        assert!(ability.fires(), "{:?}", ability.unread_conditions);
    }

    /// `HasGritActive` of the row above is read; an affliction of the holder is not.
    #[test]
    fn a_row_with_an_unread_condition_never_fires() {
        let ability = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Test_AfflictionCondition",
            "my_affliction_type": "SomeAffliction",
            "on_hit": true,
            "base_damage": 0.1
        })))
        .expect("passive");
        assert!(!ability.unread_conditions.is_empty());
        assert!(!ability.fires());
    }

    fn spell(fields: serde_json::Value) -> SpellData {
        serde_json::from_value(fields).expect("spell")
    }

    /// Build 25810808 `Passive_Greataxe_Mauler_ArmorWhenFoesNear`: "While holding a great axe,
    /// gain 20% armor when 3 or more foes are within 4m", with its volume, and the greataxe
    /// ultimate's box.
    #[test]
    fn a_row_with_no_event_stands_and_counts_the_foes_of_its_volume() {
        const MAULER: &str = "Passive_Greataxe_Mauler_ArmorWhenFoesNear";
        let mauler = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": MAULER,
            "num_around_comparison_type": "GreaterThan",
            "num_around_me": 2,
            "self_apply_status_effect": "Status_Passive_Greataxe_Mauler_ArmorWhenFoesNear",
            "weapon_tag": "GreatAxe"
        })))
        .expect("passive");
        assert!(mauler.standing && mauler.fires());
        assert!(mauler.effects.iter().all(|effect| mauler.holds_on(effect)));
        let book = PassiveAbilities::build(&[], []).with_crowds(&[
            spell(serde_json::json!({
                "spell_id": "Spell_Passive_Greataxe_Mauler_ArmorWhenFoesNear",
                "ability_id": MAULER,
                "attach_to_owner": true,
                "duration": -1,
                "radius": 4.0,
                "shape_types": "Sphere",
                "target_types": "Enemy",
                "track_num_in_volume": true
            })),
            spell(serde_json::json!({
                "spell_id": "Spell_Ultimate_Greataxe_Reaper",
                "ability_id": "Ultimate_Greataxe_Reaper",
                "attach_to_owner": true,
                "duration": -1,
                "height": 5.0,
                "length": 7.0,
                "radius": 1.25,
                "shape_types": "Box",
                "target_types": "Enemy",
                "track_num_in_volume": true
            })),
        ]);
        let [volume] = book.crowds(MAULER) else {
            panic!("one volume");
        };
        assert_eq!(volume.shape, CrowdShape::Sphere { radius: 4.0 });
        assert!(volume.always && !volume.friends);
        assert_eq!(
            book.crowds("ultimate_greataxe_reaper")[0].shape,
            CrowdShape::Box {
                half_width: 1.25,
                length: 7.0,
                height: 5.0
            }
        );
    }

    /// Build 25810808 `Upgrade_Greataxe_GravityWell_ArmorInWell`: "Allies gain 10% fortify while
    /// standing in your well."
    #[test]
    fn a_ground_row_is_of_the_spell_its_text_names() {
        let well = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Upgrade_Greataxe_GravityWell_ArmorInWell",
            "required_ability_id": "Ability_Greataxe_GravityWell",
            "self_apply_status_effect": "Status_Upgrade_Greataxe_GravityWell_ArmorInWell",
            "weapon_tag": "GreatAxe"
        })))
        .expect("passive");
        let ground = well.ground.expect("a ground row");
        assert!(ground.is_of("Spell_GreatAxe_GravityWell_Vortex_Upgrade"));
        assert!(!ground.is_of("IceMagic_Spell_Shower"));
    }

    /// Build 25810808: the script holds the effect of the Stifling amulet and shoes while the
    /// player is silenced, and the haste of `IceConjurorPass2` while the player holds the frost.
    #[test]
    fn an_effect_the_script_holds_is_not_given_by_its_row() {
        for (ability, effect) in [
            (
                "AbilityTable_SetBonus_Infix_Stifling_Amulet",
                "Status_SetBonusInfix_Stifling_Resolve",
            ),
            (
                "AbilityTable_SetBonus_Infix_Stifling_Feet",
                "Status_SetBonusInfix_Stifling_Energy",
            ),
            ("IceConjurorPass2", "IceMagic_QuickFrost"),
        ] {
            let row = row(serde_json::json!({
                "ability_id": ability, "self_apply_status_effect": effect,
            }));
            assert_eq!(PassiveAbility::of_row(&row), None, "{ability}");
        }
    }

    /// Build 25810808 `Ability_Spear_Javelin_BonusDmg_LongRng`: "Javelin deals 2.5% bonus damage
    /// per meter traveled. (Max 100%.)"
    #[test]
    fn the_javelins_far_shot_grows_with_the_way() {
        let javelin = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Ability_Spear_Javelin_BonusDmg_LongRng",
            "ranged_attack_name": "Basic",
            "ranged_attack_name_override": "BonusDMGOverDistance",
            "weapon_tag": "Spear"
        })))
        .expect("passive");
        assert_eq!(
            javelin.effects,
            [
                Effect::DamageShare(1.0),
                Effect::ShotAttack("BonusDMGOverDistance".to_owned())
            ]
        );
        assert_eq!(javelin.scale, Scale::Distance(1.0 / 0.025));
    }

    /// Build 25810808 `Passive_VoidGauntlet_ReducedManaCostHighMana`: "Mana costs are reduced by
    /// 25% while above 50% mana", for the costs its row lists.
    #[test]
    fn a_mana_cost_row_names_its_costs() {
        let gauntlet = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Passive_VoidGauntlet_ReducedManaCostHighMana",
            "mana_cost_list": "VoidGauntlet_Primary,VoidGauntlet_Heavy",
            "mana_cost_mult": -0.25,
            "my_mana_comparison_type": "GreaterThan",
            "my_mana_percent": 50,
            "weapon_tag": "VoidGauntlet"
        })))
        .expect("passive");
        assert_eq!(
            gauntlet.effects,
            [Effect::ManaCostShare {
                share: -0.25,
                costs: vec![
                    lowercase_crc32("VoidGauntlet_Primary"),
                    lowercase_crc32("VoidGauntlet_Heavy"),
                ],
            }]
        );
    }

    #[test]
    fn a_play_window_and_a_play_end_are_conditions() {
        // Retail rows (build 25810808).
        let blocks = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Passive_Greatsword_Def_5",
            "in_action": "Block_Upperbody",
            "in_action_time": 2.0,
            "in_sequence": "Block_UpperBody_Raise,Block_UpperBody",
            "in_sequence_time": 2.0,
            "is_in_combat_state": true,
            "on_in_action_long_enough": true,
            "stamina": 5
        })))
        .expect("passive");
        assert_eq!(blocks.triggers, [Trigger::PlayedLongEnough]);
        assert_eq!(
            blocks.conditions,
            [
                Condition::PlaysFor {
                    fragments: ["Block_UpperBody_Raise", "Block_UpperBody"]
                        .map(lowercase_crc32)
                        .to_vec(),
                    ms: 2_000,
                },
                Condition::InCombat(true),
            ]
        );
        assert!(blocks.fires());
        let dodges = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Global_Common_CDRonDodge",
            "after_action": "Dodge",
            "after_sequence": "Dodge_Roll,Dodge_Roll_Fast,Dodge_Roll_Slow",
            "duration": 2.0,
            "stamina": 5
        })))
        .expect("passive");
        assert_eq!(dodges.triggers, [Trigger::AfterSequence]);
        assert_eq!(dodges.duration_ms, 2_000);
        assert_eq!(
            dodges.conditions,
            [Condition::PlayEnded(
                ["Dodge_Roll", "Dodge_Roll_Fast", "Dodge_Roll_Slow"]
                    .map(lowercase_crc32)
                    .to_vec()
            )]
        );
    }

    #[test]
    fn an_all_cooldown_cut_with_no_cooldown_id_cuts_every_cooldown() {
        // Retail row: a heartrune use cuts every cooldown by 7%.
        let ability = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Foc_Bonus_350_1",
            "ability_list": "Ability_Rune_BeastMode,Ability_Rune_StoneForm",
            "ability_trigger": "OnPerform",
            "cdr_immediately_options": "All",
            "cooldown_timer": -0.07
        })))
        .expect("passive");
        assert_eq!(
            ability.effects,
            [Effect::Cooldown {
                scope: CooldownScope::All,
                seconds: -0.07,
            }]
        );
        assert!(ability.fires());
    }

    #[test]
    fn comparisons_read_every_spelling_and_stack_rules_follow_them() {
        assert_eq!(
            Compare::of("GreatherThanOrEqual"),
            Some(Compare::GreaterOrEqual)
        );
        assert_eq!(Compare::of("EQUAL"), Some(Compare::Equal));
        assert_eq!(Compare::of("Sometimes"), None);
        assert!(Compare::Less.holds(0.29, 0.3));
        assert!(!Compare::Less.holds(0.3, 0.3));
        assert!(StackRule::of(Some("NotEqual"), None).holds(0));
        assert!(!StackRule::of(Some("NotEqual"), None).holds(1));
        assert!(StackRule::of(Some("GreaterThanOrEqual"), Some(3)).holds(3));
        assert!(!StackRule::of(Some("GreaterThanOrEqual"), Some(3)).holds(2));
        assert!(StackRule::of(None, None).holds(1));
    }

    #[test]
    fn a_stackable_perk_counts_its_copies_and_a_health_cell_is_a_share() {
        let ability = PassiveAbility::of_row(&row(serde_json::json!({
            "ability_id": "Ability_Perk_Executioner",
            "on_hit": true,
            "base_damage": 0.1,
            "target_comparison_type": "LessThan",
            "target_health_percent": 30,
            "is_stackable_ability": true,
            "is_stackable_max": 2
        })))
        .expect("passive");
        assert_eq!(ability.stack_max, 2);
        assert_eq!(
            ability.conditions,
            [Condition::Vital {
                side: Side::Other,
                vital: Vital::Health,
                compare: Compare::Less,
                share: 0.3,
            }]
        );
        assert_eq!(ability.effects, [Effect::DamageShare(0.1)]);
        assert!(ability.effects[0].changes_hit());
    }

    #[test]
    fn the_book_finds_abilities_and_hit_traits_without_case() {
        let rows = [
            row(serde_json::json!({
                "ability_id": "Passive_Flail_Crusader_Passive5",
                "on_blocked_hit_taken": true,
                "self_apply_status_effect": "Status_Flail_Passive_BlockedHit_DurStacking"
            })),
            row(serde_json::json!({
                "ability_id": "Passive_Flail_Crusader_Passive5_Helper1",
                "on_hit_taken": true,
                "required_ability_id": "Passive_Flail_Crusader_Passive5",
                "required_equipped_ability_id": "Passive_Flail_Crusader_Passive5",
                "status_effect": "Status_Flail_Passive_BlockedHit_DurStacking"
            })),
        ];
        let book = PassiveAbilities::build(
            &rows,
            [(
                "DamageTable",
                "Flail_Light1",
                HitTraits {
                    attack_type: Some("Light".to_owned()),
                    ranged: false,
                    damage_type: Some("Strike".to_owned()),
                    category: DamageCategory::Physical,
                    ammo_ability: false,
                },
            )],
        );
        assert!(
            book.get("passive_flail_crusader_passive5")
                .is_some_and(|ability| ability.fired_by(Trigger::BlockedHitTaken))
        );
        assert_eq!(
            book.helpers_of("Passive_Flail_Crusader_Passive5")
                .map(|helper| helper.id.as_str())
                .collect::<Vec<_>>(),
            ["Passive_Flail_Crusader_Passive5_Helper1"]
        );
        assert_eq!(
            book.hit(RowKey::of("damagetable", "flail_light1"))
                .and_then(|traits| traits.attack_type.as_deref()),
            Some("Light")
        );
        assert!(!Trigger::BlockedHitTaken.by_holder());
        assert!(Trigger::TargetBlockBreak.by_holder());
    }

    #[test]
    fn a_normal_shot_takes_the_ammo_s_factor_and_an_ability_does_not() {
        let hit = |attack_type: &str, ranged| HitTraits {
            attack_type: Some(attack_type.to_owned()),
            ranged,
            damage_type: None,
            category: DamageCategory::Physical,
            ammo_ability: false,
        };
        assert!(hit("Light", true).takes_ammo());
        assert!(hit("Heavy", true).takes_ammo());
        assert!(!hit(ABILITY_ATTACK, true).takes_ammo());
        assert!(!hit("Light", false).takes_ammo());
    }

    /// The abilities of a `DamageTable` with the ranged ability rows `ids`.
    fn ranged_abilities(ids: &[&str]) -> PassiveAbilities {
        let rows: Vec<serde_json::Value> = ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "damage_id": id, "attack_type": ABILITY_ATTACK, "is_ranged": RANGED_CELL,
                })
            })
            .collect();
        PassiveAbilities::from_tables(&Tables {
            damage_data: vec![crate::table::Table {
                source_path: String::new(),
                unique_id: "DamageTable".to_owned(),
                rows: serde_json::from_value(rows.into()).expect("rows"),
            }],
            ..Tables::default()
        })
    }

    fn takes_ammo(book: &PassiveAbilities, row: &str) -> bool {
        book.hit(RowKey::of("DamageTable", row))
            .expect("the row")
            .takes_ammo()
    }

    /// The bow rows of build 25810808. Retail (level 27, one fight): rapid shot's 1.0 row hits
    /// for 1.284 = 1.2 x 1.07 and its crit adds 0.36; the explosive arrow's 0.5 row hits for
    /// 0.535 = 0.5 x 1.07 and its crit adds 0.15.
    #[test]
    fn the_bow_s_own_ability_shots_take_the_ammo_and_its_spells_do_not() {
        let book = ranged_abilities(&[
            "Bow_RapidAttack_Standard",
            "Bow_RapidAttack_KnockBack",
            "Bow_ExplosionShot_Projectile",
        ]);
        assert!(takes_ammo(&book, "Bow_RapidAttack_Standard"));
        assert!(takes_ammo(&book, "Bow_RapidAttack_KnockBack"));
        assert!(!takes_ammo(&book, "Bow_ExplosionShot_Projectile"));
    }

    /// build 25810808. retail: the penetrating shot 1.5 of a normal shot (6,137.997 s), the evade
    /// shot 0.9 (164.129 s). the two rows with no retail hit stay without the ammo
    #[test]
    fn the_penetrating_and_the_evade_shot_take_the_ammo() {
        let book = ranged_abilities(&[
            "Bow_Penetrating_Attack",
            "Bow_Penetrating_AttackA1",
            "BowAttackKnockBack",
            "Bow_Penetrating_AttackA2",
            "BowAttackJumpBack",
        ]);
        assert!(takes_ammo(&book, "Bow_Penetrating_Attack"));
        assert!(takes_ammo(&book, "Bow_Penetrating_AttackA1"));
        assert!(takes_ammo(&book, "BowAttackKnockBack"));
        assert!(!takes_ammo(&book, "Bow_Penetrating_AttackA2"));
        assert!(!takes_ammo(&book, "BowAttackJumpBack"));
    }

    /// The musket rows of build 25810808. Retail (level 17, one fight): the normal shot hits for
    /// 437.539 and stopping power's 0.9 row for 393.785, the same 0.9 with the ammo on both.
    #[test]
    fn the_musket_s_ability_shots_take_the_ammo_and_its_bomb_does_not() {
        let book = ranged_abilities(&[
            "MusketAttack_ChargedShot",
            "Musket_Damage_PowderBurn",
            "Musket_Damage_PowderBurn_Upg",
            "Musket_Damage_StoppingPower",
            "Musket_Damage_StoppingPower_Hipfire",
            "Musket_StickyBomb_Explosion",
        ]);
        assert!(takes_ammo(&book, "MusketAttack_ChargedShot"));
        assert!(takes_ammo(&book, "Musket_Damage_PowderBurn"));
        assert!(takes_ammo(&book, "Musket_Damage_PowderBurn_Upg"));
        assert!(takes_ammo(&book, "Musket_Damage_StoppingPower"));
        assert!(takes_ammo(&book, "Musket_Damage_StoppingPower_Hipfire"));
        assert!(!takes_ammo(&book, "Musket_StickyBomb_Explosion"));
    }
}
