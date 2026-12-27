// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status effects of the players and the mobs (run-15 combat study): buffs, debuffs, damage
//! and heals over time, stacks, durations, immunities and the crowd-control effects, from the
//! `StatusEffectData` rules ([`StatusEffectRules`]), and the owner's
//! `StatusEffectsComponentReplicatedState` (4236, own component 44).
//!
//! Effects come from attack rows (`DamageData.StatusEffect`: a mob's hit on a player, a player's
//! hit on a mob), from used consumables (`AddStatusEffects`; their health and stamina changes
//! stay with [`super::item_calls`]), from other effects (`OnTickStatusEffect`,
//! `OnEndStatusEffect`), from the equip load (`EquipLoad_*` effects, retail newchar spawn) and
//! from the player's action lists (`ModifyStatusEffects`, which the script runner runs: such as
//! the global list's out-of-combat regen `Status_OutOfCombat_PassiveRegen`).
//!
//! Retail sends the owner's state on each change only (no periodic resend), in the own group;
//! this server sends the whole map at each change (a full list is what the client reads when
//! it has no base, and it reads one at any time; the retail writer sends one when the delta
//! would be empty or too long).

use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_bus::{EffectRepeat, PlayerStatusEffect};
use nw_content::combat::DamageCategory;
use nw_content::item_rules::Consumable;
use nw_content::passive_abilities::{EffectMatch, Trigger, runs_on_mob_events};
use nw_content::perk_effects::PerkEffects;
use nw_content::status_effects::{
    Control, LimitedValue, RowKey, StatusEffectRule, StatusEffectRules,
};
use nw_formats::mannequin::{StatusTest, holds_stacks};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::keyed_list::KeyedList;
use nw_messages::stat_multipliers::{
    MOVE_SPEED_STAT, PLAIN_STAT_MULTIPLIER, SPRINT_SPEED_STAT, StatMultiplierTableState,
    stat_multiplier,
};
use nw_messages::{
    BundleMember, DamageDealtMsg, DamageItem, EffectMap, HIT_TAG, LocalEffect, MemberState,
    NEUTRAL_SCALE, OnDamageMsg, RemoteEffect, STATUS_EFFECTS_COMPONENT, ServerMessage,
    StatusEffectsState,
};
use nw_sim_core::EquipLoad;
use nw_sim_core::slayer_script::components::StatMultipliers;

use super::attack::{Life, MobHitStyle, TickEffect, Vitals};
use super::gear::{server_ms_of, unix_ns};
use super::governance::claim_of;
use super::mob_effects::Stepped;
use super::passives::EventCause;
use super::standing::StandingState;
use super::tradeskill::ONE_FIRING;
use super::{MAX_INPUT_CLOCK_LAG_MS, Player, SimWorld, send_now};
use crate::combat::AttackOutcome;
use crate::mob_ai::{EffectChange, HeldEffects};
use crate::objectives::Event;

/// The effect of a hurt player out of combat (`BaseDuration` 180, `Health` 40 a second; retail
/// removed it at the first hit taken). It starts out of combat below the max health (retail
/// `newchar-retail-2026-09-18`: 32 to 66 ms after the combat flag went to 0 at 766.472 s,
/// 791.036 s and 806.387 s) and ends at the max health: retail removed it with or after the heal
/// that filled the health, 0 to 68 ms later (`newchar-retail-2026-09-18` 767.570 s, 792.120 s,
/// 808.469 s; `general-other-01` 148.707 s, 227.769 s, 504.178 s, 694.308 s, 746.453 s,
/// 1216.654 s, 1244.685 s).
const OUT_OF_COMBAT_REGEN: &str = "Status_OutOfCombat_PassiveRegen";
/// The equip-load effects: the prefix of each, then the load's suffix (retail newchar spawn:
/// `EquipLoad_CCDurReduction_Heavy` and `EquipLoad_CritDmgReduction_Heavy` on a slow load; an
/// open-world light load had the two `_Light` ones).
const EQUIP_LOAD_EFFECTS: [&str; 2] = ["EquipLoad_CCDurReduction_", "EquipLoad_CritDmgReduction_"];
const LIGHT_LOAD: &str = "Light";
const MEDIUM_LOAD: &str = "Medium";
const HEAVY_LOAD: &str = "Heavy";
/// The tick rate of a predicted lightweight value (Observed: 30 a second, median error 0.5 tick
/// over 1,242 pairs of retail values).
const TICKS_PER_SECOND: u64 = 30;
/// The tick of the own spawn (retail: `65507` = tick 1 less 30 at the newchar spawn).
const SPAWN_TICK: u64 = 1;
/// How far a predicted lightweight effect without an end reads before its add, in ticks.
const NO_END_LEAD_TICKS: u64 = 30;
/// Predicted lightweight values are 16-bit ticks (retail never above 65535).
const TICK_WRAP: u64 = 1 << 16;
/// Milliseconds per second.
const MS_PER_SECOND: u64 = 1_000;
/// A PC that slept or a clock set forward skips hours of server time in one tick. Effects pay
/// only the ticks of its newest part. Retail's own limit: Unknown.
const LONGEST_PAID_STANDSTILL_MS: u64 = 10 * MS_PER_SECOND;
/// The version of the state a player gets before the first change.
const FIRST_VERSION: u64 = 1;
/// The potency of an effect that nothing scales.
pub(super) const PLAIN_POTENCY: f64 = 1.0;

/// What added an effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// A used consumable: its health and stamina changes are [`super::item_calls`]'.
    Consumable,
    /// A hit, another effect or a rule of the world.
    World,
}

/// The kind of a categorical progression gain, for the bonus columns of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GainKind {
    /// A tradeskill, a weapon mastery or another progression.
    Progression,
    /// A territory's standing.
    Standing,
    /// A faction's reputation.
    FactionReputation,
    /// A faction's tokens.
    FactionTokens,
    /// The azoth currency.
    Azoth,
}

/// The cast whose spell gave an effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct CastOf {
    /// The damage row of the spell.
    pub(super) row: Option<RowKey>,
    /// When the spell opened or got to its target: the same for all it gives its effects to.
    pub(super) at_ms: u64,
}

/// Who gives the effects of a spell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SpellGiver {
    /// The entity number of the caster.
    pub(super) source: u64,
    /// The hit of the spell, for `HealthModifierDamageBased`.
    pub(super) hit_amount: f64,
    /// The cast; `None` for effects that no `OnHealed` row asks the spell of.
    pub(super) cast: Option<CastOf>,
}

impl SpellGiver {
    /// The caster `source` of a spell that hits for `hit_amount`.
    pub(super) const fn plain(source: u64, hit_amount: f64) -> Self {
        Self {
            source,
            hit_amount,
            cast: None,
        }
    }
}

/// The category of the effects a friend's spell takes off (`Debuff`), lowercase.
const DEBUFF_CATEGORY: &str = "debuff";

/// One application of an effect that changes health as it comes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct AtOnce {
    crc: u32,
    source: u64,
    potency: f64,
    hit_amount: f64,
}

/// One application of an effect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Application {
    /// The entity number of what applied it (the holder itself for its own effects).
    pub(super) source: u64,
    /// What added it.
    pub(super) origin: Origin,
    /// The potency of one stack (`StatusEffectMod`; 1 for a hit).
    pub(super) potency: f64,
    /// A duration that replaces the effect's own (`DurationOverrides`).
    pub(super) duration_ms: Option<u64>,
    /// The hit that applied it, for `HealthModifierDamageBased`: a mob's plain hit, without its
    /// row's factor and before armor ([`SimWorld::mob_plain_hit`]). 0: no hit applied it, and no
    /// armor takes its damage off.
    pub(super) hit_amount: f64,
    /// It is the holder's own hit that a mob gives back: no armor takes its damage off
    /// ([`SimWorld::run_mob_hit_taken`]).
    pub(super) given_back: bool,
    /// The share the abilities of what applied it add to its time ([`super::standing`]).
    pub(super) time_share: f64,
    /// The cast that applied it.
    pub(super) cast: Option<CastOf>,
    /// The input record in which the holder's script put it on: its end is a record too.
    pub(super) record: Option<OwnRecord>,
}

impl Application {
    /// An application by `source` of plain potency, without a hit.
    pub(super) const fn plain(source: u64) -> Self {
        Self {
            source,
            origin: Origin::World,
            potency: PLAIN_POTENCY,
            duration_ms: None,
            hit_amount: 0.0,
            given_back: false,
            time_share: 0.0,
            cast: None,
            record: None,
        }
    }
}

/// An input record in which a player's script puts an effect on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OwnRecord {
    /// Its number.
    pub(super) counter: u16,
    /// How many records the client makes in a second.
    pub(super) per_second: u64,
}

impl OwnRecord {
    /// The record in which an effect of `duration_ms` is over: the client counts its whole records,
    /// rounded (`FUN_142a29f30`, half up). `None` for a time past the span a number can tell.
    fn end_of(self, duration_ms: u64) -> Option<u16> {
        let records = (duration_ms * self.per_second + MS_PER_SECOND / 2) / MS_PER_SECOND;
        let records = u16::try_from(records).ok()?;
        (records < RECORDS_AHEAD).then(|| self.counter.wrapping_add(records))
    }
}

/// Half the span of the record numbers: a number is past another below this distance
/// (`FUN_142a28a50`).
const RECORDS_AHEAD: u16 = 0x7fff;

/// One effect a holder has.
#[derive(Debug, Clone, PartialEq)]
struct Held {
    crc: u32,
    key: u16,
    source: u64,
    origin: Origin,
    /// When it was added (server ms).
    added_ms: u64,
    /// When it ends; `None`: until something removes it.
    ends_ms: Option<u64>,
    /// The potency of one stack.
    potency: f64,
    stacks: u8,
    applications: u8,
    /// When its next vitals change comes.
    next_tick_ms: Option<u64>,
    hit_amount: f64,
    /// [`Application::given_back`]
    given_back: bool,
    /// The cast that applied it last.
    cast: Option<CastOf>,
    /// The input record in which it is over ([`Application::record`]).
    ends_record: Option<u16>,
    hits_taken: u32,
    /// What a save and a handoff keep of it: set for a used consumable's effect.
    kept: Option<Kept>,
    /// the held effect whose ability gives it ([`StatusEffectRule::on_equip`])
    given_by: Option<u32>,
}

impl Held {
    /// When it is over by the clock (server ms). The records end what the script put on; without
    /// records it ends at the most their clock may lag.
    fn over_ms(&self) -> Option<u64> {
        let late_ms = if self.ends_record.is_some() {
            MAX_INPUT_CLOCK_LAG_MS
        } else {
            0
        };
        Some(self.ends_ms?.saturating_add(late_ms))
    }

    /// The armor that takes its damage off, when a hit gave it; `None` without a hit and for one
    /// given back. Observed (retail): a share of the holder's own health loses it too
    /// (`AI_SulfurBurn`, 0.02 of 14,085: 281.7, and 225.2 of them land); the effects without a
    /// type never do ([`SimWorld::tick_landing`])
    fn armor_against(&self, rule: &StatusEffectRule) -> Option<DamageCategory> {
        (self.hit_amount > 0.0 && !self.given_back).then_some(rule.damage_category)
    }

    /// What it passes on to an effect it adds: its source, its cast and its hit. Observed (retail
    /// 3601): the ticks of `AI_Thorpe_Burn` are 0.03 of 16,863, those of `AI_Thorpe_Burn_Apply`,
    /// whose ticks add it, 0.115 of the same, with no other hit near
    fn passed_on(&self) -> Application {
        Application {
            hit_amount: self.hit_amount,
            given_back: self.given_back,
            cast: self.cast,
            ..Application::plain(self.source)
        }
    }

    /// Whether it is over in the input record `counter` of the script that put it on.
    fn is_over_in(&self, counter: u16) -> bool {
        self.ends_record
            .is_some_and(|end| counter.wrapping_sub(end) < RECORDS_AHEAD)
    }
}

/// What a save and a handoff keep of a used consumable's or a spent token's effect (world
/// migration 0026; retail `target-lock-test`: `FoodRecoveryT2` held with 303.5 s left 1.5 s
/// after the login; the `Token_*` boosts have `ReapplyAfterPersistenceReload`, and
/// `Playthrough_Part_02` held a `Token_Proficiency_1` from an earlier session).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    /// The `ConsumableID` of the consumable that added it, the entitlement of the token, or
    /// the game event ([`SimWorld::add_event_effect`]).
    consumable_id: String,
    /// Its `StatusID`.
    status_id: String,
    /// `DisablePauseOnPersist`.
    runs_offline: bool,
}

/// An effect that another adds, by CRC-32, with what that one passes on ([`Held::passed_on`]).
type FollowUp = (u32, Application);

/// One vitals change of a holder's effect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct VitalsTick {
    /// the effect, by the CRC-32 of its lowercase id
    pub(super) effect: u32,
    /// What applied the effect.
    pub(super) source: u64,
    /// The health it gives (below 0: it takes).
    pub(super) health: f64,
    /// The stamina it gives.
    pub(super) stamina: f64,
    /// The `IntID` of its damage type.
    pub(super) damage_type: Option<u8>,
    /// the armor that takes its damage off ([`Held::armor_against`])
    pub(super) armor: Option<DamageCategory>,
    /// The cast that applied the effect.
    pub(super) cast: Option<CastOf>,
}

/// One effect a standing source holds on a player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Standing {
    /// The effect.
    pub(super) crc: u32,
    /// Its potency.
    pub(super) potency: f64,
    /// Who gives it.
    pub(super) source: u64,
}

/// The clock of the owner's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct EffectClock {
    /// The server time of the own spawn (the start of the own clock).
    pub(super) spawned_ms: Option<u64>,
}

impl EffectClock {
    /// The 30 Hz own tick at server time `at_ms`, below 2^16.
    fn tick(self, at_ms: u64) -> u64 {
        let since_ms = self
            .spawned_ms
            .map_or(0, |spawned| at_ms.saturating_sub(spawned));
        (SPAWN_TICK + since_ms * TICKS_PER_SECOND / MS_PER_SECOND) % TICK_WRAP
    }
}

/// What the held effects make of its holder's speeds, in ten-thousandths: the script and the
/// client's table (1525) get the same values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SpeedMultipliers {
    move_speed: u32,
    sprint_speed: u32,
}

impl Default for SpeedMultipliers {
    fn default() -> Self {
        Self {
            move_speed: PLAIN_STAT_MULTIPLIER,
            sprint_speed: PLAIN_STAT_MULTIPLIER,
        }
    }
}

impl SpeedMultipliers {
    /// The stats the script asks for. No effect row changes a mana cost or a mount's dash.
    pub(super) fn stats(self) -> StatMultipliers {
        // A multiple of a few units, in ten-thousandths.
        #[allow(clippy::cast_precision_loss)]
        let scale = |value: u32| value as f32 / PLAIN_STAT_MULTIPLIER as f32;
        StatMultipliers {
            move_speed: scale(self.move_speed),
            sprint_speed: scale(self.sprint_speed),
            ..StatMultipliers::default()
        }
    }

    /// The stats that are not as in `sent`.
    fn changes_since(self, sent: Self) -> Vec<(u8, u32)> {
        [
            (MOVE_SPEED_STAT, sent.move_speed, self.move_speed),
            (SPRINT_SPEED_STAT, sent.sprint_speed, self.sprint_speed),
        ]
        .into_iter()
        .filter(|(_, sent, now)| sent != now)
        .map(|(stat, _, now)| (stat, now))
        .collect()
    }
}

/// The status effects of one holder.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct StatusEffects {
    held: Vec<Held>,
    /// The effects changed since the last state.
    changed: bool,
    /// The holder's life at the last tick.
    life: Life,
    /// The equip load whose effects it holds.
    equip_load: Option<EquipLoad>,
    /// The effects its worn perks hold, by effect.
    perk_effects: Vec<Standing>,
    /// The effects the trophies of its houses hold, by effect.
    trophy_effects: Vec<Standing>,
    /// The effects its abilities and those of the players near it hold ([`super::standing`]).
    ability_effects: Vec<Standing>,
    /// The shares its own abilities add to the time of the effects it takes.
    time_shares: Vec<(EffectMatch, f64)>,
    /// The share its own abilities add to the heals of its consumables.
    consumable_heal_share: f64,
    /// The newest state, and whether its client has not got it yet.
    state: Option<StatusEffectsState>,
    state_due: bool,
    /// The speeds its client has.
    sent_speeds: SpeedMultipliers,
    /// The running lifestyle buffs of the territory the holder is in (CRC-32 of the lowercase
    /// buff id, end in ns since 1970-01-01), by end; `None` outside every territory.
    territory_effects: Option<Vec<(u32, u64)>>,
    /// The maps of the newest state were not empty: an emptied map is sent once more, empty.
    local_shown: bool,
    lightweight_shown: bool,
    /// The effects applied since the last [`Self::take_applied`], by CRC-32, one per application.
    applied: Vec<u32>,
    /// applications of effects that change health as they come, not paid yet
    at_once: Vec<AtOnce>,
    /// The debuffs taken off since the last [`Self::take_debuffs_removed`]: what took each off, and
    /// its cast.
    debuffs_removed: Vec<(u64, Option<CastOf>)>,
}

impl StatusEffects {
    fn index(&self, crc: u32) -> Option<usize> {
        self.held.iter().position(|held| held.crc == crc)
    }

    /// Whether it holds effect `crc`.
    pub(super) fn holds(&self, crc: u32) -> bool {
        self.index(crc).is_some()
    }

    /// Who applied the held effect `crc` last, by number.
    pub(super) fn source_of(&self, crc: u32) -> Option<u64> {
        self.index(crc).map(|index| self.held[index].source)
    }

    /// It passes the status effect test `test` (`IfHasStatusEffect`) of the player whose
    /// number is `owner`: the stacks of the effects the test names (by id, else by category; a
    /// test with neither names none), of those the player applied when the test asks for its
    /// own, pass its stack test ([`holds_stacks`]).
    pub(super) fn holds_test(
        &self,
        rules: &StatusEffectRules,
        test: &StatusTest,
        owner: u64,
    ) -> bool {
        EffectMatch::of_test(test).is_some_and(|matched| {
            let stacks = self.stacks_of(rules, &matched, test.owned_only.then_some(owner));
            holds_stacks(test.stack, stacks)
        })
    }

    /// The stacks of its effects that `matched` names (by `StatusID` or category), of those
    /// `source` applied when it names one.
    pub(super) fn stacks_of(
        &self,
        rules: &StatusEffectRules,
        matched: &EffectMatch,
        source: Option<u64>,
    ) -> u32 {
        self.held
            .iter()
            .filter(|held| source.is_none_or(|source| held.source == source))
            .filter(|held| matched.matches(rules, held.crc))
            .map(|held| u32::from(held.stacks))
            .sum()
    }

    /// How many of its effects `matched` names.
    pub(super) fn count_of(&self, rules: &StatusEffectRules, matched: &EffectMatch) -> u32 {
        let count = self
            .held
            .iter()
            .filter(|held| matched.matches(rules, held.crc))
            .count();
        // A holder has a few dozen effects.
        count as u32
    }

    /// The equip load whose effects it holds.
    pub(super) const fn equip_load(&self) -> Option<EquipLoad> {
        self.equip_load
    }

    /// The rules of the effects it holds.
    pub(super) fn rules<'a>(
        &'a self,
        rules: &'a StatusEffectRules,
    ) -> impl Iterator<Item = &'a StatusEffectRule> {
        self.stacked_rules(rules).map(|(rule, _)| rule)
    }

    /// The rules of the effects it holds, each with its stacks.
    pub(super) fn stacked_rules<'a>(
        &'a self,
        rules: &'a StatusEffectRules,
    ) -> impl Iterator<Item = (&'a StatusEffectRule, u8)> {
        self.held
            .iter()
            .filter_map(move |held| Some((rules.get(held.crc)?, held.stacks)))
    }

    /// The duration `ms` of `rule` after the `EffectDurationMods` of the held effects for its
    /// categories, the shares its holder's abilities add and the giver's `given`, at most its
    /// `DurationMax`. One that ends by its one payment keeps its time.
    fn scaled_duration(
        &self,
        rules: &StatusEffectRules,
        rule: &StatusEffectRule,
        (ms, given): (u64, f64),
    ) -> u64 {
        if rule.pays_once {
            return ms;
        }
        let factor: f64 = self
            .rules(rules)
            .flat_map(|held| &held.duration_mods)
            .filter(|(category, _)| rule.has_category(category))
            .map(|(_, value)| 1.0 + value)
            .product();
        let factor = factor * (1.0 + share_of(rules, &self.time_shares, rule.crc)) * (1.0 + given);
        // A duration of hours at most.
        let scaled = (ms as f64 * factor.max(0.0)).round() as u64;
        rule.duration_max_ms.map_or(scaled, |max| scaled.min(max))
    }

    /// The potency of `held` (of `rule`): one stack's times the stacks, at most `PotencyMax`,
    /// times its [`Self::potency_factor`].
    fn potency(&self, rules: &StatusEffectRules, held: &Held, rule: &StatusEffectRule) -> f64 {
        self.capped_potency(rules, rule, held.potency * f64::from(held.stacks))
    }

    /// `potency` at most the `PotencyMax` of `rule`, times its [`Self::potency_factor`].
    fn capped_potency(
        &self,
        rules: &StatusEffectRules,
        rule: &StatusEffectRule,
        potency: f64,
    ) -> f64 {
        let capped = rule.potency_max.map_or(potency, |max| potency.min(max));
        capped * self.potency_factor(rules, rule)
    }

    /// The health that each application not paid yet gives a holder of `max_health`, with who
    /// gave it, scaled as a tick is: each by its own potency, whatever the stacks.
    pub(super) fn take_health_at_once(
        &mut self,
        rules: &StatusEffectRules,
        max_health: f64,
    ) -> Vec<(u64, f64)> {
        let applications = std::mem::take(&mut self.at_once);
        let heal_scale = self.heal_scale(rules, false);
        applications
            .into_iter()
            .filter_map(|own| {
                let rule = rules.get(own.crc)?;
                let health = rule.health_per_change(max_health, own.hit_amount)
                    * self.capped_potency(rules, rule, own.potency);
                let scale = if health > 0.0 {
                    heal_scale
                } else {
                    PLAIN_POTENCY
                };
                Some((own.source, health * scale))
            })
            .collect()
    }

    /// One plus the `EffectPotencyMods` of the held effects other than `rule`'s for its
    /// categories, multiplied.
    fn potency_factor(&self, rules: &StatusEffectRules, rule: &StatusEffectRule) -> f64 {
        self.held
            .iter()
            .filter(|other| other.crc != rule.crc)
            .filter_map(|other| rules.get(other.crc))
            .flat_map(|other| &other.potency_mods)
            .filter(|(category, _)| rule.has_category(category))
            .map(|(_, value)| 1.0 + value)
            .product()
    }

    /// The multiple the held effects give the vitals changes of the effect named `id` (a
    /// `StatusID`): its [`Self::potency_factor`], 1 for an id the data does not have. Retail
    /// `general-other-01`: a `FoodRecoveryT2` heal was 187.03 at 502.111 s and 561.10 (3 times)
    /// at 1212.654 s and 1214.685 s, while `Status_OutOfCombat_PassiveRegen` (`PassiveFoodRegen=2`)
    /// ran.
    pub(super) fn potency_scale(&self, rules: &StatusEffectRules, id: &str) -> f64 {
        rules
            .by_id(id)
            .map_or(PLAIN_POTENCY, |rule| self.potency_factor(rules, rule))
    }

    /// Adds effect `crc` by `application` at server time `now_ms`: a new effect, or one more
    /// stack and application of a held one; an application whose stacks reach the effect's
    /// `AddOnStackSize` adds its `OnStackStatusEffect`s ([`nw_content::status_effects::OnStack`]),
    /// applied by the same source. `false`, changing nothing, for an unknown effect, a
    /// dead holder the effect does not allow, or an effect a held one blocks (its
    /// `AntirequisiteEffectCategories`: the holder's immunity). Its application ends the held
    /// effects it removes (`RemoveStatusEffects`, `RemoveStatusEffectCategories`).
    pub(super) fn add(
        &mut self,
        rules: &StatusEffectRules,
        crc: u32,
        application: Application,
        now_ms: u64,
    ) -> bool {
        let Some(rule) = rules.get(crc) else {
            return false;
        };
        if self.life == Life::Dead && !rule.allow_add_if_dead {
            return false;
        }
        let blocked = self.rules(rules).any(|held| {
            held.categories
                .iter()
                .any(|category| rule.blocked_by.contains(category))
        });
        if blocked {
            return false;
        }
        let debuffs_removed = &mut self.debuffs_removed;
        self.held.retain(|held| {
            let Some(held_rule) = rules.get(held.crc).filter(|_| held.crc != crc) else {
                return true;
            };
            let removed = rule.remove_effects.contains(&held_rule.crc)
                || held_rule
                    .categories
                    .iter()
                    .any(|category| rule.remove_categories.contains(category));
            if removed && held_rule.has_category(DEBUFF_CATEGORY) {
                debuffs_removed.push((application.source, application.cast));
            }
            !removed
        });
        let duration_ms = application
            .duration_ms
            .or(rule.duration_ms)
            .map(|ms| self.scaled_duration(rules, rule, (ms, application.time_share)));
        let ends_ms = duration_ms.map(|ms| now_ms.saturating_add(ms));
        let ends_record = |ends_ms: Option<u64>| {
            let left_ms = ends_ms?.saturating_sub(now_ms);
            application.record?.end_of(left_ms)
        };
        let stacks_before = self.index(crc).map_or(0, |index| self.held[index].stacks);
        match self.index(crc) {
            Some(index) => {
                let held = &mut self.held[index];
                held.stacks = held.stacks.saturating_add(1).min(rule.stack_max);
                // The wire count is one byte.
                held.applications = held.applications.wrapping_add(1);
                if rule.stack_duration {
                    held.ends_ms = match (held.ends_ms, duration_ms) {
                        (Some(end), Some(ms)) => Some(end.max(now_ms).saturating_add(ms)),
                        (_, _) => ends_ms,
                    };
                } else if rule.refresh_duration {
                    held.ends_ms = ends_ms;
                }
                held.source = application.source;
                held.potency = application.potency;
                // Inferred: an area without a hit (the sandworm's acid pool) leaves that of the
                // hit before it
                if application.hit_amount > 0.0 {
                    held.hit_amount = application.hit_amount;
                    held.given_back = application.given_back;
                }
                held.cast = application.cast;
                if rule.stack_duration || rule.refresh_duration {
                    held.ends_record = ends_record(held.ends_ms);
                }
            }
            None => self.held.push(Held {
                crc,
                key: rule.key,
                source: application.source,
                origin: application.origin,
                added_ms: now_ms,
                ends_ms,
                potency: application.potency,
                stacks: rule.initial_stacks.unwrap_or(1).min(rule.stack_max),
                applications: 1,
                next_tick_ms: rule
                    .tick_ms
                    .map(|_| now_ms.saturating_add(rule.first_tick_ms)),
                hit_amount: application.hit_amount,
                given_back: application.given_back,
                cast: application.cast,
                ends_record: ends_record(ends_ms),
                hits_taken: 0,
                kept: None,
                given_by: None,
            }),
        }
        self.changed = true;
        self.applied.push(crc);
        if rule.pays_at_once() {
            self.at_once.push(AtOnce {
                crc,
                source: application.source,
                potency: application.potency,
                hit_amount: application.hit_amount,
            });
        }
        let after = self.index(crc).map(|index| &self.held[index]);
        let stacks_after = after.map_or(0, |held| held.stacks);
        let passed_on = after.map(Held::passed_on);
        if let Some(on_stack) = &rule.on_stack
            && let Some(passed_on) = passed_on
            && on_stack.reached(u32::from(stacks_before), u32::from(stacks_after))
        {
            for follow in &on_stack.effects {
                self.add(rules, *follow, passed_on, now_ms);
            }
        }
        true
    }

    /// The effects applied since the last call, one per application, oldest first: the
    /// `OnStatusEffectApplied` events of the holder's passives
    /// ([`SimWorld::run_applied_effects`]).
    pub(super) fn take_applied(&mut self) -> Vec<u32> {
        // a holder that no one pays for must not keep the list
        self.at_once.clear();
        std::mem::take(&mut self.applied)
    }

    /// The debuffs taken off it since the last call: the entity number of what took each off, and
    /// the cast it did so with (the `OnTargetStatusEffectRemoved` events of that player).
    pub(super) fn take_debuffs_removed(&mut self) -> Vec<(u64, Option<CastOf>)> {
        std::mem::take(&mut self.debuffs_removed)
    }

    /// The abilities its held effects equip (`EquipAbility`), one per held effect.
    pub(super) fn equip_abilities<'a>(&self, rules: &'a StatusEffectRules) -> Vec<&'a str> {
        self.held
            .iter()
            .filter_map(|held| rules.get(held.crc)?.equip_ability.as_deref())
            .collect()
    }

    /// When the held effect `crc` ends (server ms); `None` when it is not held or has no end.
    pub(super) fn ends_ms(&self, crc: u32) -> Option<u64> {
        self.held
            .iter()
            .find(|held| held.crc == crc)
            .and_then(|held| held.ends_ms)
    }

    /// How many times the held effect `crc` was applied (the wire's count); `None` when it is
    /// not held.
    #[cfg(test)]
    pub(super) fn applications(&self, crc: u32) -> Option<u8> {
        self.held
            .iter()
            .find(|held| held.crc == crc)
            .map(|held| held.applications)
    }

    /// Marks the held effect of `rule` as one that consumable `consumable_id` (or the token of
    /// that entitlement) added: a save and a handoff keep it.
    fn keep(&mut self, rule: &StatusEffectRule, consumable_id: &str) {
        if let Some(index) = self.index(rule.crc) {
            self.held[index].kept = Some(Kept {
                consumable_id: consumable_id.to_owned(),
                status_id: rule.id.clone(),
                runs_offline: rule.runs_offline,
            });
        }
    }

    /// The held effects of used consumables that have an end, as a save and a handoff keep
    /// them; `repeat` gives the next change and the end (server ms) of the running repeats of
    /// the consumable's vitals change of a `StatusID`.
    pub(super) fn kept(
        &self,
        repeat: impl Fn(&str) -> Option<(u64, u64)>,
    ) -> Vec<PlayerStatusEffect> {
        self.held
            .iter()
            .filter_map(|held| {
                let kept = held.kept.as_ref()?;
                Some(PlayerStatusEffect {
                    consumable_id: kept.consumable_id.clone(),
                    status_id: kept.status_id.clone(),
                    ends_ns: unix_ns(held.ends_ms?),
                    stacks: held.stacks,
                    runs_offline: kept.runs_offline,
                    repeat: repeat(&kept.status_id).map(|(next_ms, ends_ms)| EffectRepeat {
                        next_ns: unix_ns(next_ms),
                        ends_ns: unix_ns(ends_ms),
                    }),
                })
            })
            .collect()
    }

    /// Holds again, from server time `now_ms`, the kept effect `kept` that a consumable or a
    /// token added, as it was: its end, stacks and the potency `potency` of one stack, applied
    /// by `source`. `false`, changing nothing, for an effect the data does not have, one that
    /// ended, or one it already holds.
    fn restore(
        &mut self,
        rules: &StatusEffectRules,
        kept: &PlayerStatusEffect,
        potency: f64,
        source: u64,
        now_ms: u64,
    ) -> bool {
        let Some(rule) = rules.by_id(&kept.status_id) else {
            return false;
        };
        let ends_ms = server_ms_of(kept.ends_ns);
        if ends_ms <= now_ms || self.holds(rule.crc) {
            return false;
        }
        self.held.push(Held {
            crc: rule.crc,
            key: rule.key,
            source,
            origin: Origin::Consumable,
            added_ms: now_ms,
            ends_ms: Some(ends_ms),
            potency,
            stacks: kept.stacks.clamp(1, rule.stack_max.max(1)),
            applications: 1,
            next_tick_ms: rule
                .tick_ms
                .map(|_| now_ms.saturating_add(rule.first_tick_ms)),
            hit_amount: 0.0,
            given_back: false,
            cast: None,
            ends_record: None,
            hits_taken: 0,
            kept: Some(Kept {
                consumable_id: kept.consumable_id.clone(),
                status_id: rule.id.clone(),
                runs_offline: rule.runs_offline,
            }),
            given_by: None,
        });
        self.changed = true;
        true
    }

    /// Adds the effect `id` (a `StatusID`) that `source` starts (the entitlement of a spent
    /// token, or a game event: [`SimWorld::add_event_effect`]), applied by `holder` at server
    /// time `now_ms` ([`Self::add`]); a save and a handoff keep it as `source`'s. `false` for
    /// an id the data does not have.
    pub(super) fn add_kept(
        &mut self,
        rules: &StatusEffectRules,
        source: &str,
        id: &str,
        holder: u64,
        now_ms: u64,
    ) -> bool {
        let Some(rule) = rules.by_id(id) else {
            return false;
        };
        let added = self.add(rules, rule.crc, Application::plain(holder), now_ms);
        if added {
            self.keep(rule, source);
        }
        added
    }

    /// Holds the effect `id` (a `StatusID`) while `on`, applied by `holder` at server time
    /// `now_ms`, and ends it otherwise (a rule of the world, such as `PvP_Flag_Bonus` while a PvP
    /// flag is on).
    pub(super) fn hold_while(
        &mut self,
        rules: &StatusEffectRules,
        id: &str,
        on: bool,
        holder: u64,
        now_ms: u64,
    ) {
        let Some(rule) = rules.by_id(id) else {
            return;
        };
        match (on, self.holds(rule.crc)) {
            (true, false) => {
                self.add(rules, rule.crc, Application::plain(holder), now_ms);
            }
            (false, true) => {
                self.remove(rule.crc);
            }
            _ => {}
        }
    }

    /// Adds the effect named `id` (a `StatusID`) of potency `potency`, applied by `source`, at
    /// server time `now_ms` ([`Self::add`]); `false` for an id the data does not have.
    pub(super) fn add_by_id(
        &mut self,
        rules: &StatusEffectRules,
        id: &str,
        potency: f64,
        source: u64,
        now_ms: u64,
    ) -> bool {
        let application = Application {
            potency,
            ..Application::plain(source)
        };
        self.add_named(rules, id, application, now_ms)
    }

    /// Adds the effect named `id` by `application` ([`Self::add`]); `false` for an id the data
    /// does not have.
    pub(super) fn add_named(
        &mut self,
        rules: &StatusEffectRules,
        id: &str,
        application: Application,
        now_ms: u64,
    ) -> bool {
        rules
            .by_id(id)
            .is_some_and(|rule| self.add(rules, rule.crc, application, now_ms))
    }

    /// Ends held effect `crc` at server time `now_ms`, before its time: its `OnEndStatusEffect`
    /// effects follow, applied by `source` (Inferred: an action's `EffectsToRemoveOnExit`
    /// ends its effect as its time would). Nothing for an effect it does not hold.
    pub(super) fn end(&mut self, rules: &StatusEffectRules, crc: u32, source: u64, now_ms: u64) {
        let (Some(rule), Some(index)) = (rules.get(crc), self.index(crc)) else {
            return;
        };
        let passed_on = Application {
            source,
            ..self.held[index].passed_on()
        };
        self.remove(crc);
        for follow in &rule.on_end {
            self.add(rules, *follow, passed_on, now_ms);
        }
    }

    /// Adds effect `crc` of a potency that the holder's script (its number) puts on in its input
    /// record `record` of server time `now_ms` ([`Self::add`]); `false` for an id the data does
    /// not have.
    pub(super) fn add_own(
        &mut self,
        rules: &StatusEffectRules,
        crc: u32,
        (potency, holder): (f64, u64),
        (record, now_ms): (OwnRecord, u64),
    ) -> bool {
        let application = Application {
            potency,
            record: Some(record),
            ..Application::plain(holder)
        };
        rules.get(crc).is_some() && self.add(rules, crc, application, now_ms)
    }

    /// Takes held effect `crc` off `holder` at server time `now_ms` as an action's
    /// `ModifyStatusEffects` removal asks: with `one_stack` (`OnlyRemoveOneStack`) one stack
    /// comes off and the effect stays while it has stacks left; with `owned_only`
    /// (`OnlyRemoveOwnedStatusEffects`) only an effect that `holder` applied comes off. A whole
    /// removal ends the effect ([`Self::end`]). Nothing for an effect it does not hold.
    pub(super) fn take_off(
        &mut self,
        rules: &StatusEffectRules,
        crc: u32,
        holder: u64,
        (one_stack, owned_only): (bool, bool),
        now_ms: u64,
    ) {
        let Some(index) = self.index(crc) else {
            return;
        };
        let held = &mut self.held[index];
        if owned_only && held.source != holder {
            return;
        }
        if one_stack && held.stacks > 1 {
            held.stacks -= 1;
            self.changed = true;
            return;
        }
        self.end(rules, crc, holder, now_ms);
    }

    /// Takes `count` applications of held effect `crc` back: the effect stays while it has
    /// applications left, and ends (as [`Self::remove`]) when it has none. An effect area that a
    /// holder leaves takes back the applications it gave ([`super::effect_areas`]).
    ///
    /// **Observed** (`99a_msq_05_unblockfountain`, the own `ApplyCurseL1` of the Everfall curse
    /// patches, local map): the wire count rose 1, 2, 3, 4 (104.353 s to 106.236 s) and fell to 1
    /// at 108.389 s, and from 3 to 2 at 111.636 s, with the effect held all the time; the effect
    /// went at 161.374 s and its next application, 171.007 s, was 1 again.
    pub(super) fn withdraw(&mut self, crc: u32, count: u8) {
        let Some(index) = self.index(crc) else {
            return;
        };
        let held = &mut self.held[index];
        if held.applications > count {
            held.applications -= count;
            self.changed = true;
        } else {
            self.remove(crc);
        }
    }

    pub(super) fn remove(&mut self, crc: u32) -> bool {
        let before = self.held.len();
        self.held.retain(|held| held.crc != crc);
        let removed = self.held.len() != before;
        self.changed |= removed;
        removed
    }

    /// Takes the first `count` of its effects of `category` off at `now_ms` for the holder `giver`
    /// to give another: each with the application that holds it there, one for each stack, for the
    /// time it had left ([`nw_content::passive_abilities::Effect::Transfer`]).
    pub(super) fn give_away(
        &mut self,
        rules: &StatusEffectRules,
        (category, count): (&str, u32),
        giver: u64,
        now_ms: u64,
    ) -> Vec<(u32, Application)> {
        let matched = EffectMatch::Categories(vec![category.to_owned()]);
        let given: Vec<Held> = self
            .held
            .iter()
            .filter(|held| matched.matches(rules, held.crc))
            .take(count as usize)
            .cloned()
            .collect();
        for held in &given {
            self.remove(held.crc);
        }
        given
            .iter()
            .flat_map(|held| {
                let application = Application {
                    potency: held.potency,
                    duration_ms: held.ends_ms.map(|ends_ms| ends_ms.saturating_sub(now_ms)),
                    hit_amount: held.hit_amount,
                    given_back: held.given_back,
                    ..Application::plain(giver)
                };
                std::iter::repeat_n((held.crc, application), usize::from(held.stacks))
            })
            .collect()
    }

    /// Adds `ms` to the end of each timed effect it holds that `matched` names (a passive's
    /// [`nw_content::passive_abilities::Effect::Lengthen`]): a longer one to at most its
    /// `DurationMax` after `now_ms` as [`Self::add`] caps a new duration, a shorter one (`ms`
    /// below 0) to `now_ms` at the least. One that ends by its one payment keeps its time.
    pub(super) fn lengthen(
        &mut self,
        rules: &StatusEffectRules,
        matched: &EffectMatch,
        ms: i64,
        now_ms: u64,
    ) {
        for held in &mut self.held {
            let Some(rule) = rules.get(held.crc) else {
                continue;
            };
            let Some(ends_ms) = held.ends_ms else {
                continue;
            };
            if rule.pays_once || !matched.matches(rules, held.crc) {
                continue;
            }
            let changed = ends_ms.saturating_add_signed(ms);
            held.ends_ms = Some(if changed < ends_ms {
                changed.max(now_ms)
            } else {
                rule.duration_max_ms
                    .map_or(changed, |max| changed.min(now_ms.saturating_add(max)))
                    .max(ends_ms)
            });
            self.changed = true;
        }
    }

    /// Changes the time left at `now_ms` of each timed effect it holds that `matched` names, of
    /// those `source` applied when it names one, by `share` of it (Inferred), to at most its
    /// `DurationMax` when that lengthens it. One that ends by its one payment keeps its time.
    pub(super) fn change_time(
        &mut self,
        rules: &StatusEffectRules,
        (matched, source): (&EffectMatch, Option<u64>),
        share: f64,
        now_ms: u64,
    ) {
        for held in &mut self.held {
            let (Some(rule), Some(ends_ms)) = (rules.get(held.crc), held.ends_ms) else {
                continue;
            };
            if rule.pays_once
                || source.is_some_and(|source| held.source != source)
                || !matched.matches(rules, held.crc)
            {
                continue;
            }
            let left_ms = ends_ms.saturating_sub(now_ms);
            // A duration of hours at most.
            let changed_ms = (left_ms as f64 * (1.0 + share).max(0.0)).round() as u64;
            let most_ms = rule
                .duration_max_ms
                .map_or(changed_ms, |max| changed_ms.min(max.max(left_ms)));
            held.ends_ms = Some(now_ms.saturating_add(most_ms));
            self.changed = true;
        }
    }

    /// Takes the effects it holds that `matched` names off at `now_ms`, the oldest first: at most
    /// `effects` of them and `stacks` stacks of each (`None`: all), for `by`, whose debuffs
    /// removed count ([`Self::take_debuffs_removed`]). Gives back how many effects it took from
    /// and the damage a holder of `max_health` still had to take from what went.
    pub(super) fn cleanse(
        &mut self,
        rules: &StatusEffectRules,
        (matched, by): (&EffectMatch, u64),
        (effects, stacks): (Option<u32>, Option<u32>),
        (now_ms, max_health): (u64, f64),
    ) -> (usize, Vec<VitalsTick>) {
        let named: Vec<u32> = self
            .held
            .iter()
            .filter(|held| matched.matches(rules, held.crc))
            .map(|held| held.crc)
            .take(effects.map_or(usize::MAX, |most| most as usize))
            .collect();
        let taken_from = named.len();
        let mut left = Vec::new();
        for crc in named {
            let (Some(index), Some(rule)) = (self.index(crc), rules.get(crc)) else {
                continue;
            };
            let held = &self.held[index];
            let taken = stacks.map_or(held.stacks, |most| {
                u8::try_from(most).map_or(held.stacks, |most| most.min(held.stacks))
            });
            let health = self.health_change(rules, held, rule, max_health);
            if let (Some(every_ms), Some(next_ms), Some(ends_ms)) =
                (rule.tick_ms, held.next_tick_ms, held.ends_ms)
                && health < 0.0
                && ends_ms > now_ms
                && ends_ms >= next_ms
            {
                let ticks = 1 + (ends_ms - next_ms) / every_ms.max(1);
                let share = f64::from(taken) / f64::from(held.stacks.max(1));
                left.push(VitalsTick {
                    effect: crc,
                    source: held.source,
                    // A few dozen ticks.
                    health: health * ticks as f64 * share,
                    stamina: 0.0,
                    damage_type: rule.damage_type,
                    armor: held.armor_against(rule),
                    cast: None,
                });
            }
            if taken < held.stacks {
                self.held[index].stacks -= taken;
                self.changed = true;
            } else {
                self.remove(crc);
                if rule.has_category(DEBUFF_CATEGORY) {
                    self.debuffs_removed.push((by, None));
                }
            }
        }
        (taken_from, left)
    }

    /// The health one change of `held` (of `rule`) gives a holder of `max_health`, before the
    /// holder's heal mods.
    fn health_change(
        &self,
        rules: &StatusEffectRules,
        held: &Held,
        rule: &StatusEffectRule,
        max_health: f64,
    ) -> f64 {
        rule.health_per_change(max_health, held.hit_amount) * self.potency(rules, held, rule)
    }

    /// Ends the held effects of any of `categories` (lowercase: a consumable's
    /// `RemoveStatusEffectCategories`).
    pub(super) fn remove_categories(&mut self, rules: &StatusEffectRules, categories: &[String]) {
        if categories.is_empty() {
            return;
        }
        self.remove_where(rules, |rule| {
            rule.categories
                .iter()
                .any(|category| categories.contains(category))
        });
    }

    /// Ends the held effects whose rule `ends` picks.
    fn remove_where(
        &mut self,
        rules: &StatusEffectRules,
        ends: impl Fn(&StatusEffectRule) -> bool,
    ) {
        let before = self.held.len();
        self.held
            .retain(|held| !rules.get(held.crc).is_some_and(&ends));
        self.changed |= self.held.len() != before;
    }

    /// The holder took a hit: the effects that end after a number of hits taken count it
    /// (`StopOnHitCount` with `OnHitTaken`; retail ended `Status_OutOfCombat_PassiveRegen` at the
    /// first hit).
    pub(super) fn hit_taken(&mut self, rules: &StatusEffectRules) {
        let before = self.held.len();
        self.held.retain_mut(|held| {
            let Some(stop) = rules.get(held.crc).and_then(|rule| rule.stop_on_hits_taken) else {
                return true;
            };
            held.hits_taken += 1;
            held.hits_taken < stop
        });
        self.changed |= self.held.len() != before;
    }

    /// The holder's life is `life` now, at server time `now_ms`. Death's door ends the effects
    /// with `RemoveOnDeathsDoor`, getting up from it those with `RemoveOnDeathsDoorRevive`. A
    /// death ends those with `RemoveOnDeath` and adds the `OnDeathStatusEffect`s of the held
    /// ones, a respawn ends those with `RemoveOnRespawn`. Observed, 19 retail quest runs: an
    /// effect with `RemoveOnDeath` alone stays at death's door and ends with the dead head.
    pub(super) fn set_life(&mut self, rules: &StatusEffectRules, life: Life, now_ms: u64) {
        let before = self.life;
        if life == before {
            return;
        }
        if life == Life::DeathsDoor {
            self.remove_where(rules, |rule| rule.remove_on_deaths_door);
        } else if life == Life::Dead {
            // The effects a death adds (`OnDeathStatusEffect`) come from the effects held at it,
            // and go on while the holder still counts as alive.
            let added: Vec<FollowUp> = self
                .held
                .iter()
                .filter_map(|held| Some((rules.get(held.crc)?, held.passed_on())))
                .flat_map(|(rule, passed_on)| {
                    rule.on_death.iter().map(move |crc| (*crc, passed_on))
                })
                .collect();
            self.remove_where(rules, |rule| rule.remove_on_death);
            self.add_follow_ups(rules, added, now_ms);
        } else if before == Life::DeathsDoor {
            self.remove_where(rules, |rule| rule.remove_on_deaths_door_revive);
        } else {
            self.remove_where(rules, |rule| rule.remove_on_respawn);
        }
        self.life = life;
    }

    /// When [`Self::tick`] has something to do next (server ms): a change over time or an end of a
    /// held effect; `None` when nothing it holds has either.
    pub(super) fn due_ms(&self, rules: &StatusEffectRules) -> Option<u64> {
        let changes = self.held.iter().filter_map(|held| {
            rules.get(held.crc)?.tick_ms?;
            held.next_tick_ms
        });
        let ends = self.held.iter().filter_map(Held::over_ms);
        changes.chain(ends).min()
    }

    /// The vitals changes due at server time `now_ms` for a holder of `max_health`, the effects
    /// that ended gone; the effects their changes and ends add (`OnTickStatusEffect`,
    /// `OnEndStatusEffect`) are added. A consumable's effects change no vitals here.
    pub(super) fn tick(
        &mut self,
        rules: &StatusEffectRules,
        now_ms: u64,
        max_health: f64,
    ) -> Vec<VitalsTick> {
        let mut changes = Vec::new();
        let mut follow_ups: Vec<FollowUp> = Vec::new();
        // A heal is scaled by the held `HealMod`s, the out-of-combat regen also by the
        // `HealthRate`s (and stops under `NoHealthRegen`).
        let heal_scale = self.heal_scale(rules, false);
        let regen_scale = heal_scale * self.health_regen_scale(rules);
        for index in 0..self.held.len() {
            let held = &self.held[index];
            let Some(rule) = rules.get(held.crc) else {
                continue;
            };
            let (Some(every_ms), Some(mut next_ms)) = (rule.tick_ms, held.next_tick_ms) else {
                continue;
            };
            let potency = self.potency(rules, held, rule);
            let ends_ms = held.ends_ms;
            let effect = held.crc;
            let (source, origin, cast) = (held.source, held.origin, held.cast);
            let passed_on = held.passed_on();
            let armor = held.armor_against(rule);
            let unpaid_ms = now_ms
                .saturating_sub(LONGEST_PAID_STANDSTILL_MS)
                .saturating_sub(next_ms);
            next_ms += unpaid_ms.div_ceil(every_ms) * every_ms;
            let health = self.health_change(rules, held, rule, max_health);
            while next_ms <= now_ms && ends_ms.is_none_or(|ends| next_ms <= ends) {
                if origin == Origin::World && rule.changes_vitals() {
                    let scale = match (health > 0.0, rule.id == OUT_OF_COMBAT_REGEN) {
                        (false, _) => PLAIN_POTENCY,
                        (true, false) => heal_scale,
                        (true, true) => regen_scale,
                    };
                    changes.push(VitalsTick {
                        effect,
                        source,
                        health: health * scale,
                        stamina: rule.stamina * potency,
                        damage_type: rule.damage_type,
                        armor,
                        cast,
                    });
                }
                follow_ups.extend(rule.on_tick.iter().map(|crc| (*crc, passed_on)));
                next_ms = next_ms.saturating_add(every_ms);
            }
            self.held[index].next_tick_ms = Some(next_ms);
        }
        follow_ups.extend(self.take_ended(rules, |held| {
            held.over_ms().is_some_and(|over| over <= now_ms)
        }));
        self.add_follow_ups(rules, follow_ups, now_ms);
        changes
    }

    /// Takes off, at server time `now_ms`, the effects of the abilities that their holder lost, and
    /// those of an ability that are over, before their last change. Observed (retail, the second
    /// spin of the siren, three rounds of each): four gusts 0.2 s apart in 1.1 s, those of `_B` to
    /// `_E`; `_A` has its one change at its end (0.1 s), `_F` as its ability ends (1.0 s)
    fn end_given(&mut self, now_ms: u64) {
        let is_over = |held: &Held| held.over_ms().is_some_and(|over| over <= now_ms);
        let stays: Vec<u32> = self
            .held
            .iter()
            .filter(|held| !is_over(held))
            .map(|held| held.crc)
            .collect();
        let count = self.held.len();
        self.held.retain(|held| {
            held.given_by
                .is_none_or(|giver| stays.contains(&giver) && !is_over(held))
        });
        self.changed |= self.held.len() != count;
    }

    /// The effects that came on the mob since the last call, one per application, with those their
    /// abilities give it at server time `now_ms` ([`StatusEffectRule::on_equip`]).
    fn take_equipped(&mut self, rules: &StatusEffectRules, now_ms: u64) -> Vec<u32> {
        let mut applied = self.take_applied();
        let mut next = 0;
        while let Some(&giver) = applied.get(next) {
            let is_new = !applied[..next].contains(&giver);
            next += 1;
            let Some(rule) = rules.get(giver).filter(|_| is_new) else {
                continue;
            };
            let Some(source) = self.source_of(giver) else {
                continue;
            };
            for given in &rule.on_equip {
                self.add(rules, *given, Application::plain(source), now_ms);
                if let Some(index) = self.index(*given) {
                    self.held[index].given_by = Some(giver);
                }
            }
            applied.extend(self.take_applied());
        }
        applied
    }

    /// One step of a living mob of `max_health` at server time `now_ms`: its vitals changes
    /// ([`Self::tick`]), the effects that came on it since the last step, and what became of them.
    pub(super) fn step(
        &mut self,
        rules: &StatusEffectRules,
        now_ms: u64,
        max_health: f64,
    ) -> (Vec<VitalsTick>, Vec<u32>, Stepped) {
        if self.held.is_empty() {
            return (Vec::new(), Vec::new(), Stepped::Gone);
        }
        self.end_given(now_ms);
        let ticks = self.tick(rules, now_ms, max_health);
        let applied = self.take_equipped(rules, now_ms);
        // no state goes out for a mob, so only this reads its flag
        let stepped = if std::mem::take(&mut self.changed) {
            Stepped::Changed
        } else {
            Stepped::Same
        };
        (ticks, applied, stepped)
    }

    /// Whether held effect `crc`, which the holder's script put on, is over in its input record
    /// `counter`. The client ends it by the number of the record too (`FUN_142a28a50`), so the pace
    /// of the records changes nothing.
    pub(super) fn is_over_in(&self, crc: u32, counter: u16) -> bool {
        self.index(crc)
            .is_some_and(|index| self.held[index].is_over_in(counter))
    }

    /// Ends the effects that are over in the holder's input record `counter` of server time
    /// `now_ms`, after its script ran it: the client's script ends them in its own update
    /// (`FUN_144036cd0`), and the record's keys still tell of them (`FUN_142a2e1a0`).
    pub(super) fn end_by_record(&mut self, rules: &StatusEffectRules, counter: u16, now_ms: u64) {
        let follow_ups = self.take_ended(rules, |held| held.is_over_in(counter));
        self.add_follow_ups(rules, follow_ups, now_ms);
    }

    /// Takes effect `crc` off at server time `now_ms`, as the area of its spell does with a
    /// holder that leaves it. One without a time of its own ends there: its `OnEndStatusEffect`s
    /// follow. Observed (retail, one change each): `IceMagic_QuickShower` off with its `_Dur2` on
    /// (two walls), `IceMagic_Frostbite_Rend` off with its `_Dur3_Rend` on. Unknown for one with a
    /// time of its own: nothing follows.
    pub(super) fn clear(&mut self, rules: &StatusEffectRules, crc: u32, now_ms: u64) {
        if rules
            .get(crc)
            .is_some_and(|rule| rule.duration_ms.is_none())
        {
            let follow_ups = self.take_ended(rules, |held| held.crc == crc);
            self.add_follow_ups(rules, follow_ups, now_ms);
        } else {
            self.remove(crc);
        }
    }

    /// Takes off the effects that are `over`; what their ends add (`OnEndStatusEffect`) comes
    /// back.
    fn take_ended(
        &mut self,
        rules: &StatusEffectRules,
        over: impl Fn(&Held) -> bool,
    ) -> Vec<FollowUp> {
        let mut follow_ups = Vec::new();
        let count = self.held.len();
        self.held.retain(|held| {
            let over = over(held);
            if let Some(rule) = rules.get(held.crc).filter(|_| over) {
                let passed_on = held.passed_on();
                follow_ups.extend(rule.on_end.iter().map(|follow| (*follow, passed_on)));
            }
            !over
        });
        self.changed |= self.held.len() != count;
        follow_ups
    }

    /// Adds the effects that the changes and the ends of others add, at server time `now_ms`.
    fn add_follow_ups(
        &mut self,
        rules: &StatusEffectRules,
        follow_ups: Vec<FollowUp>,
        now_ms: u64,
    ) {
        for (crc, application) in follow_ups {
            self.add(rules, crc, application, now_ms);
        }
    }

    /// The share of a hit of damage type `tag` the held effects let through: one less their
    /// absorption (`Abs*`) plus their weakness (`WKN*`), at least 0 (Inferred: the two add, as
    /// the stance pair `Greatsword_Stance_Offense` 0.15 and `_Defense` -0.15 of one type does).
    pub(super) fn taken_share(&self, rules: &StatusEffectRules, tag: u8) -> f64 {
        let absorbed = self.limited_sum(rules, LimitedValue::Absorption(tag));
        let weakness = self.sum_of(rules, |rule| {
            let own = rule.weakness.iter().filter(|(own, _)| *own == tag);
            own.map(|(_, value)| value).sum::<f64>()
        });
        (PLAIN_POTENCY - absorbed + weakness).max(0.0)
    }

    /// One plus the sum of `value` over the held effects, at least 0: the multiple of a rate the
    /// effects raise or lower.
    fn scale_of(&self, rules: &StatusEffectRules, value: impl Fn(&StatusEffectRule) -> f64) -> f64 {
        (PLAIN_POTENCY + self.sum_of(rules, value)).max(0.0)
    }

    /// one plus the limited sum of `value`, at least 0
    fn limited_scale(&self, rules: &StatusEffectRules, value: LimitedValue) -> f64 {
        (PLAIN_POTENCY + self.limited_sum(rules, value)).max(0.0)
    }

    /// The multiples of the holder's speeds: one plus the sum of `MoveSpeedMod` and one plus the
    /// sum of `SprintSpeedMod`. The shares add (retail pairs 11000 and 9500, 12800 and 11300: an
    /// exhausted player's sprint is 0.15 below its move speed).
    pub(super) fn speed_multipliers(&self, rules: &StatusEffectRules) -> SpeedMultipliers {
        SpeedMultipliers {
            move_speed: stat_multiplier(self.limited_scale(rules, LimitedValue::MoveSpeed)),
            sprint_speed: stat_multiplier(self.limited_scale(rules, LimitedValue::SprintSpeed)),
        }
    }

    /// The change of the owner's stat multipliers for its next bundle, at `version`. The first
    /// card holds each at 1.0, so a change goes after it.
    pub(super) fn take_speed_member(
        &mut self,
        rules: &StatusEffectRules,
        first: bool,
        version: u64,
    ) -> Option<BundleMember> {
        let speeds = if first {
            SpeedMultipliers::default()
        } else {
            self.speed_multipliers(rules)
        };
        let sent = std::mem::replace(&mut self.sent_speeds, speeds);
        let changes = speeds.changes_since(sent);
        (!first && !changes.is_empty())
            .then(|| StatMultiplierTableState::own_changes(version, &changes).own_member())
    }

    /// The multiple of the holder's stamina regen (`StaminaRate`: the exhaust effects).
    pub(super) fn stamina_regen_scale(&self, rules: &StatusEffectRules) -> f64 {
        self.limited_scale(rules, LimitedValue::StaminaRate)
    }

    /// The multiple of the stamina the holder's hits take from a blocker
    /// (`StaminaDamageModifier`: the mob empower buffs).
    pub(super) fn block_stamina_scale(&self, rules: &StatusEffectRules) -> f64 {
        self.scale_of(rules, |rule| rule.block_stamina_mod)
    }

    /// The points the held effects add to attribute `index` (`MOD*`, in
    /// `ATTRIBUTE_NAMES` order: food), at least 0 in sum.
    pub(super) fn attribute_bonus(&self, rules: &StatusEffectRules, index: usize) -> u32 {
        let points = self.sum_of(rules, |rule| {
            // Attribute points: a few dozen.
            rule.attribute_mods.get(index).copied().unwrap_or(0) as f64
        });
        // A few dozen points.
        points.max(0.0).round() as u32
    }

    /// The chance and the damage share the held effects add to the holder's crits
    /// (`CritChanceModifier`, `CritDamageModifier`).
    pub(super) fn crit_mods(&self, rules: &StatusEffectRules) -> (f64, f64) {
        (
            self.sum_of(rules, |rule| rule.crit_chance),
            self.sum_of(rules, |rule| rule.crit_damage),
        )
    }

    /// The multiple of a heal the holder gets (`HealMod`; a consumable's heal also
    /// `ConsumableHealMod`, any other heal `NonConsumableHealMod`: retail `general-other-01`
    /// healed 356.69 a second in its own Sacred Ground while it held `Upgrade2`'s 0.5 and the
    /// staff passive's 0.1, see [`nw_content::attribute_damage::AttributeDamage::heal_scaling`]).
    ///
    /// The `ConsumableHealMod` of the holder's abilities adds to those of its effects (Inferred: the
    /// amulet perk's 0.02 is the text's "2%", as an effect's cell is).
    pub(super) fn heal_scale(&self, rules: &StatusEffectRules, consumable: bool) -> f64 {
        let (of_kind, own) = if consumable {
            (LimitedValue::ConsumableHeal, self.consumable_heal_share)
        } else {
            (LimitedValue::NonConsumableHeal, 0.0)
        };
        let mods = self.limited_sum(rules, LimitedValue::Heal) + self.limited_sum(rules, of_kind);
        (PLAIN_POTENCY + mods + own).max(0.0)
    }

    /// The multiple of the heals the holder gives whose effect scales with the healer
    /// (`HealScalingValueMultiplier`, each times its potency: 3 stacks of
    /// `ATB_Foc_Bonus_250_1_Effect` 0.03, `Status_StatSwap_OutgoingHealing` of a gear score 625
    /// weapon 0.012). Inferred: it multiplies the whole heal (the fit of
    /// [`nw_content::attribute_damage::AttributeDamage::heal_scaling`]).
    pub(super) fn outgoing_heal_scale(&self, rules: &StatusEffectRules) -> f64 {
        self.limited_scale(rules, LimitedValue::OutgoingHeal)
    }

    /// The multiple of the holder's armor against a hit of physical (`true`) or elemental damage
    /// (`PhysicalArmor`, `ElementalArmor`: the rend effects).
    pub(super) fn armor_scale(&self, rules: &StatusEffectRules, physical: bool) -> f64 {
        let armor = if physical {
            LimitedValue::PhysicalArmor
        } else {
            LimitedValue::ElementalArmor
        };
        self.limited_scale(rules, armor)
    }

    /// The least health damage leaves the holder (`HealthMin`: the hatchet's last stand and the
    /// amulet's, 50); 0 without one.
    pub(super) fn health_floor(&self, rules: &StatusEffectRules) -> u32 {
        self.rules(rules)
            .map(|rule| rule.health_min)
            .max()
            .unwrap_or_default()
    }

    /// The multiple of the holder's health regen (`HealthRate`; 0 under `NoHealthRegen`).
    pub(super) fn health_regen_scale(&self, rules: &StatusEffectRules) -> f64 {
        if self.control(rules).no_health_regen {
            return 0.0;
        }
        self.scale_of(rules, |rule| rule.health_rate)
    }

    /// The held effects as a mob's tree and body read them: their ids, categories and stacks, what
    /// they keep it from doing, the sum of their `StaminaRate` (its guard's regen) and of their
    /// `MoveSpeedMod` (its speed).
    pub(super) fn held_view(&self, rules: &StatusEffectRules) -> HeldEffects {
        // A rate of a few units.
        #[allow(clippy::cast_possible_truncation, reason = "a rate of a few units")]
        let stamina_rate = self.limited_sum(rules, LimitedValue::StaminaRate) as f32;
        // A share of 1 or less.
        #[allow(clippy::cast_possible_truncation, reason = "a share of 1 or less")]
        let stagger_reduction = self.sum_of(rules, |rule| rule.stagger_reduction) as f32;
        // A share of 1 or less.
        #[allow(clippy::cast_possible_truncation, reason = "a share of 1 or less")]
        let move_speed_mod = self.limited_sum(rules, LimitedValue::MoveSpeed) as f32;
        let mut held = HeldEffects {
            control: self.control(rules),
            stamina_rate,
            stagger_reduction,
            move_speed_mod,
            max_health_mod: self.limited_sum(rules, LimitedValue::MaxHealth),
            ..HeldEffects::default()
        };
        for (rule, stacks) in self.stacked_rules(rules) {
            let stacks = u32::from(stacks);
            held.effects.push((rule.id.clone(), stacks));
            let categories = rule.categories.iter().cloned();
            held.categories
                .extend(categories.map(|category| (category, stacks)));
        }
        held
    }

    /// What the held effects keep the holder from doing.
    pub(super) fn control(&self, rules: &StatusEffectRules) -> Control {
        self.rules(rules).fold(Control::default(), |control, rule| {
            control.with(rule.control)
        })
    }

    /// The multiple the held effects give the holder's hits of damage type `tag` (`Dmg*`).
    pub(super) fn damage_scale(&self, rules: &StatusEffectRules, tag: u8) -> f64 {
        self.limited_scale(rules, LimitedValue::Damage(tag))
    }

    /// the share the abilities of the held effects add to a mob's hits
    /// ([`StatusEffectRule::equipped_damage`])
    fn equipped_damage(&self, rules: &StatusEffectRules) -> f64 {
        self.sum_of(rules, |rule| rule.equipped_damage)
    }

    /// the share the abilities of the held effects add to what a block of a mob's hit costs
    /// ([`StatusEffectRule::equipped_block_stamina`])
    fn equipped_block_stamina(&self, rules: &StatusEffectRules) -> f64 {
        self.sum_of(rules, |rule| rule.equipped_block_stamina)
    }

    /// The gathering efficiency the held effects add to gathers of tradeskill `tradeskill`
    /// (`EFF_*`: food and the music buffs, `MusicBuff_GatheringSpeed_*` 0.75).
    pub(super) fn gather_efficiency(&self, rules: &StatusEffectRules, tradeskill: &str) -> f64 {
        self.sum_of(rules, |rule| {
            rule.gather_efficiency
                .iter()
                .filter(|(skill, _)| skill.eq_ignore_ascii_case(tradeskill))
                .map(|(_, value)| *value)
                .sum()
        })
    }

    /// The bag weight shares of the held effects (`ItemClassWeightMods`: lowercase item class,
    /// share times the effect's potency; the bag perks' `Status_Perk_Bags_*Weight` -0.05).
    pub(super) fn item_weight_mods(&self, rules: &StatusEffectRules) -> Vec<(String, f64)> {
        self.held
            .iter()
            .filter_map(|held| Some((held, rules.get(held.crc)?)))
            .flat_map(|(held, rule)| {
                let potency = self.potency(rules, held, rule);
                rule.item_weight_mods
                    .iter()
                    .map(move |(class, share)| (class.clone(), share * potency))
            })
            .collect()
    }

    /// What the held effects add to the holder's encumbrance limit (`Encumbrance`: the
    /// encumbrance potions, `MajorPotionEncumbrance` 500), each times its potency.
    pub(super) fn encumbrance(&self, rules: &StatusEffectRules) -> f64 {
        self.sum_of(rules, |rule| rule.encumbrance)
    }

    /// The chance the held effects give a gather of gathering tradeskill `tradeskill` to be
    /// done in a single swing (`INS*`, [`nw_content::status_effects::RewardMods::instant_gather`]).
    pub(super) fn instant_gather_chance(&self, rules: &StatusEffectRules, tradeskill: &str) -> f64 {
        self.sum_of(rules, |rule| rule.rewards.instant_gather_chance(tradeskill))
    }

    /// The gear score the held effects add to the least and the most gear score of crafts of
    /// tradeskill `tradeskill` (`MGS_*`, `MaxGS_*`: the `FoodArmorer*` meals 5 to 15).
    pub(super) fn craft_gear_score(
        &self,
        rules: &StatusEffectRules,
        tradeskill: &str,
    ) -> (f64, f64) {
        let column = |most: bool| {
            self.sum_of(rules, |rule| {
                rule.craft_gear_score
                    .iter()
                    .filter(|(skill, _, _)| skill.eq_ignore_ascii_case(tradeskill))
                    // Gear scores of a few tens.
                    .map(|(_, least, top)| (if most { *top } else { *least }) as f64)
                    .sum()
            })
        };
        (column(false), column(true))
    }

    /// The multiple the held effects give a gain of `kind` of categorical progression `id`: one
    /// plus their shares for it (`EXP_*`, `EXPCategoricalProgression`) and for its kind
    /// (`TerritoryStandingMod`, `FactionReputationMod`, `FactionTokensMod`, `AzothMod`); see
    /// [`nw_content::status_effects::RewardMods`] for the retail numbers.
    pub(super) fn gain_scale(&self, rules: &StatusEffectRules, id: &str, kind: GainKind) -> f64 {
        let of_kind = match kind {
            GainKind::Progression => 0.0,
            GainKind::Standing => self.sum_of(rules, |rule| rule.rewards.territory_standing),
            GainKind::FactionReputation => self.limited_sum(rules, LimitedValue::FactionReputation),
            GainKind::FactionTokens => self.limited_sum(rules, LimitedValue::FactionTokens),
            GainKind::Azoth => self.limited_sum(rules, LimitedValue::Azoth),
        };
        let progression = self.sum_of(rules, |rule| rule.rewards.progression_share(id));
        (PLAIN_POTENCY + progression + of_kind).max(0.0)
    }

    /// The multiple the held effects give the yield of gathers of tradeskill `tradeskill`
    /// (`MULT_*`: `Token_Proficiency_1` 0.1, the tool and armor yield perks).
    pub(super) fn yield_scale(&self, rules: &StatusEffectRules, tradeskill: &str) -> f64 {
        self.scale_of(rules, |rule| rule.rewards.yield_share(tradeskill))
    }

    /// The luck the held effects give the loot rolls of tradeskill `tradeskill` (`ROL_*`:
    /// `PvP_Flag_Bonus` 3000 for each gathering tradeskill), or, for `None`, the other rolls
    /// (`GlobalRollMod`: `PvP_Flag_Bonus` 1000), on the tables' `MaxRoll` scale; at least 0.
    pub(super) fn luck(&self, rules: &StatusEffectRules, tradeskill: Option<&str>) -> u32 {
        let luck = self.sum_of(rules, |rule| match tradeskill {
            Some(tradeskill) => rule.rewards.luck_of(tradeskill),
            None => rule.rewards.global_luck,
        });
        // A luck of a few thousand on a 100,000 roll.
        luck.max(0.0).round() as u32
    }

    /// The loot tags the held effects give the holder's loot rolls (`LootTags`).
    pub(super) fn loot_tags(&self, rules: &StatusEffectRules) -> Vec<String> {
        self.rules(rules)
            .flat_map(|rule| rule.rewards.loot_tags.iter().cloned())
            .collect()
    }

    /// The sum over the held effects of `value`, each times its potency.
    fn sum_of(&self, rules: &StatusEffectRules, value: impl Fn(&StatusEffectRule) -> f64) -> f64 {
        self.held
            .iter()
            .filter_map(|held| Some((held, rules.get(held.crc)?)))
            .map(|(held, rule)| value(rule) * self.potency(rules, held, rule))
            .sum()
    }

    /// the sum over the held effects of `value`, each times its potency, held inside one limit
    /// from the `ValueLimits` of their categories: the first effect picks its side, a wider one
    /// of that side takes its place, one of the other side does nothing. effects without a limit
    /// count with their own sum (`FUN_146835320`, `FUN_1467f13a0`, `FUN_146834bf0`)
    ///
    /// the newest effect is the first (Inferred: under a food of 0.07 held before slows of -0.5
    /// and -0.3 retail sent 0.5, not 0.27)
    ///
    /// Observed: a 0.5 haste gives a speed of 1.4 (531 changes of two recordings), slows of
    /// -0.07 (limit -0.5) and -0.6 (no limit) one of 0.4, a creature weakened by 0.86 hits for
    /// half, a rend of 1.11 leaves 0.3 of the armor
    fn limited_sum(&self, rules: &StatusEffectRules, value: LimitedValue) -> f64 {
        let mut whole = 0.0;
        let mut limit = None::<f64>;
        // the sums below and above 0 of the effects without a limit
        let (mut free_below, mut free_above) = (0.0, 0.0);
        for held in self.held.iter().rev() {
            let Some(rule) = rules.get(held.crc) else {
                continue;
            };
            let own = rule.limited(value);
            if own == 0.0 {
                continue;
            }
            let own = own * self.potency(rules, held, rule);
            whole += own;
            let mut limits = rule.limits_of(value).peekable();
            let free = limits.peek().is_none().then(|| {
                let side = if own < 0.0 {
                    &mut free_below
                } else {
                    &mut free_above
                };
                *side += own;
                *side
            });
            for next in limits.chain(free) {
                if limit.is_none_or(|limit| limit * next > 0.0 && next.abs() > limit.abs()) {
                    limit = Some(next);
                }
            }
        }
        match limit {
            Some(limit) if limit < 0.0 => whole.max(limit),
            Some(limit) => whole.min(limit),
            None => whole,
        }
    }

    /// Keeps the held equip-load effects those of `load` (`EQUIP_LOAD_EFFECTS` with the load's
    /// suffix; an overburdened load has none), at server time `now_ms`; `holder` adds them.
    pub(super) fn set_equip_load(
        &mut self,
        rules: &StatusEffectRules,
        load: EquipLoad,
        holder: u64,
        now_ms: u64,
    ) {
        if self.equip_load == Some(load) {
            return;
        }
        if let Some(old) = self.equip_load {
            for crc in equip_load_effects(rules, old) {
                self.remove(crc);
            }
        }
        self.equip_load = Some(load);
        for crc in equip_load_effects(rules, load) {
            self.add(rules, crc, Application::plain(holder), now_ms);
        }
    }

    /// The running lifestyle buffs of the territory the holder is in are `buffs` (`None`
    /// outside every territory); the next state carries them when they changed.
    /// The running lifestyle buffs of the territory the holder is in; `None` outside every
    /// territory.
    pub(super) fn territory_effects(&self) -> Option<&[(u32, u64)]> {
        self.territory_effects.as_deref()
    }

    pub(super) fn set_territory_effects(&mut self, buffs: Option<Vec<(u32, u64)>>) {
        if self.territory_effects != buffs {
            self.territory_effects = buffs;
            self.changed = true;
        }
    }

    /// Keeps the held perk effects those of `wanted` (effect, potency, by effect), added by
    /// `holder` at server time `now_ms`: an effect whose potency changed goes and comes back,
    /// and one that something else ended (a death) comes back.
    pub(super) fn set_perk_effects(
        &mut self,
        rules: &StatusEffectRules,
        wanted: Vec<(u32, f64)>,
        holder: u64,
        now_ms: u64,
    ) {
        let old = std::mem::take(&mut self.perk_effects);
        self.perk_effects = self.keep_standing(rules, old, own_standing(wanted, holder), now_ms);
    }

    /// Keeps the held trophy effects those of `wanted` (effect, potency, by effect), added by
    /// `holder` at server time `now_ms`, as [`Self::set_perk_effects`] does for the perks.
    pub(super) fn set_trophy_effects(
        &mut self,
        rules: &StatusEffectRules,
        wanted: Vec<(u32, f64)>,
        holder: u64,
        now_ms: u64,
    ) {
        let old = std::mem::take(&mut self.trophy_effects);
        self.trophy_effects = self.keep_standing(rules, old, own_standing(wanted, holder), now_ms);
    }

    /// Keeps the held effects of abilities those of `wanted`, by effect, at server time
    /// `now_ms`, as [`Self::set_perk_effects`] does for the perks, and the shares the holder's
    /// abilities add to the time of the effects it takes `time_shares` and to the heals of its
    /// consumables `consumable_heal`.
    pub(super) fn set_ability_effects(
        &mut self,
        rules: &StatusEffectRules,
        wanted: Vec<Standing>,
        (time_shares, consumable_heal): (Vec<(EffectMatch, f64)>, f64),
        now_ms: u64,
    ) {
        self.time_shares = time_shares;
        self.consumable_heal_share = consumable_heal;
        let old = std::mem::take(&mut self.ability_effects);
        self.ability_effects = self.keep_standing(rules, old, wanted, now_ms);
    }

    /// Changes the held effects of a standing source from `old` to `wanted`, by effect, at
    /// server time `now_ms`, and returns the source's new list.
    fn keep_standing(
        &mut self,
        rules: &StatusEffectRules,
        old: Vec<Standing>,
        wanted: Vec<Standing>,
        now_ms: u64,
    ) -> Vec<Standing> {
        if old == wanted && wanted.iter().all(|effect| self.holds(effect.crc)) {
            return old;
        }
        for held in old.iter().filter(|held| !wanted.contains(held)) {
            self.remove(held.crc);
        }
        let missing: Vec<Standing> = wanted
            .iter()
            .filter(|effect| !old.contains(effect) || !self.holds(effect.crc))
            .copied()
            .collect();
        for effect in missing {
            let application = Application {
                potency: effect.potency,
                ..Application::plain(effect.source)
            };
            self.add(rules, effect.crc, application, now_ms);
        }
        wanted
    }

    /// The owner's state of the held effects at own clock `clock`, with `version`: the local and the lightweight maps by key, a map that is empty only when it
    /// was not before (to clear it), the local map at least when both are empty (retail never
    /// sends the one-byte empty state).
    fn owner_state(
        &mut self,
        rules: &StatusEffectRules,
        version: u64,
        clock: EffectClock,
    ) -> StatusEffectsState {
        let mut local = Vec::new();
        let mut lightweight = Vec::new();
        for held in &self.held {
            let Some(rule) = rules.get(held.crc) else {
                continue;
            };
            if rule.lightweight {
                let value = match (rule.client_predicted, held.ends_ms) {
                    (true, Some(ends)) => clock.tick(ends),
                    (true, None) => {
                        (clock.tick(held.added_ms) + TICK_WRAP - NO_END_LEAD_TICKS) % TICK_WRAP
                    }
                    (false, Some(ends)) => unix_ns(ends),
                    (false, None) => 0,
                };
                lightweight.push((held.key, value));
            } else {
                // A potency of a few dozen at most.
                let potency = self.potency(rules, held, rule) as f32;
                local.push((
                    held.key,
                    LocalEffect {
                        end_unix_ns: held.ends_ms.map_or(0, unix_ns),
                        potency,
                        stacks: held.stacks,
                        applications: held.applications,
                    },
                ));
            }
        }
        local.sort_by_key(|(key, _)| *key);
        lightweight.sort_by_key(|(key, _)| *key);
        let send_lightweight = !lightweight.is_empty() || self.lightweight_shown;
        let send_local = !local.is_empty() || self.local_shown || !send_lightweight;
        self.local_shown = !local.is_empty();
        self.lightweight_shown = !lightweight.is_empty();
        StatusEffectsState {
            local: send_local.then(|| EffectMap::full(version, local)),
            lightweight: send_lightweight.then(|| EffectMap::full(version, lightweight)),
            territory: self
                .territory_effects
                .clone()
                .map(|buffs| KeyedList::full(version, buffs)),
            remote: None,
        }
    }

    /// The effects others see on a player: every held effect that is not lightweight.
    pub(super) fn remote_entries(&self, rules: &StatusEffectRules) -> Vec<(u16, RemoteEffect)> {
        self.entries_where(rules, |rule| !rule.lightweight)
    }

    /// The effects others see on a mob: every held effect whose row has something for them
    /// ([`StatusEffectRule::shown_to_others`]), lightweight or not. Observed: retail sent the
    /// lightweight `Dungeon_SunTurretAlert` on a mob's card.
    pub(super) fn mob_remote_entries(&self, rules: &StatusEffectRules) -> Vec<(u16, RemoteEffect)> {
        self.entries_where(rules, |rule| rule.shown_to_others)
    }

    /// The held effects whose rule `shown` holds for, as others see them (`m_remoteEffectsMap`,
    /// by key): the stacks and whether the potency is above 0 (Observed: retail sent a mob's
    /// `Status_Flail_HexDoT` with stacks 1 to 3, `AI_FireResist_Buff`, `ResetAI`).
    fn entries_where(
        &self,
        rules: &StatusEffectRules,
        shown: impl Fn(&StatusEffectRule) -> bool,
    ) -> Vec<(u16, RemoteEffect)> {
        let mut entries: Vec<(u16, RemoteEffect)> = self
            .held
            .iter()
            .filter_map(|held| {
                let rule = rules.get(held.crc).filter(|rule| shown(rule))?;
                // A potency of a few dozen at most.
                let potency = self.potency(rules, held, rule) as f32;
                Some((held.key, RemoteEffect::of(held.stacks, potency)))
            })
            .collect();
        entries.sort_by_key(|(key, _)| *key);
        entries
    }

    /// Makes the owner's state anew when its effects changed, with the next version of
    /// `version`, at own clock `clock`.
    pub(super) fn refresh_state(
        &mut self,
        rules: &StatusEffectRules,
        version: &mut u64,
        clock: EffectClock,
    ) {
        if !std::mem::take(&mut self.changed) && self.state.is_some() {
            return;
        }
        *version += 1;
        let state = self.owner_state(rules, *version, clock);
        self.state = Some(state);
        self.state_due = true;
    }

    /// The member of the owner's state for its next bundle: the newest state after a change,
    /// and with the first card (a first state of [`FIRST_VERSION`] when no state was made yet).
    pub(super) fn take_member(&mut self, first: bool) -> Option<BundleMember> {
        let due = std::mem::take(&mut self.state_due);
        if !due && !first {
            return None;
        }
        let state = self.state.clone().unwrap_or_else(|| StatusEffectsState {
            local: Some(EffectMap::full(FIRST_VERSION, Vec::new())),
            ..StatusEffectsState::default()
        });
        Some(BundleMember {
            component: STATUS_EFFECTS_COMPONENT,
            state: MemberState::StatusEffects(state),
        })
    }
}

/// The equip-load effects of `load` that `rules` has.
fn equip_load_effects(rules: &StatusEffectRules, load: EquipLoad) -> Vec<u32> {
    let suffix = match load {
        EquipLoad::Fast => LIGHT_LOAD,
        EquipLoad::Normal => MEDIUM_LOAD,
        EquipLoad::Slow => HEAVY_LOAD,
        EquipLoad::Overburdened => return Vec::new(),
    };
    EQUIP_LOAD_EFFECTS
        .iter()
        .filter_map(|prefix| rules.by_id(&format!("{prefix}{suffix}")))
        .map(|rule| rule.crc)
        .collect()
}

/// The potency `consumable` gives effect `rule` on a user of zero-based level `level`: its
/// `StatusEffectMod`, plus `level` times the effect's `PotencyPerLevel`
/// ([`StatusEffectRule::potency_per_level`]; an effect without one keeps the plain potency).
fn consumable_potency(consumable: &Consumable, rule: Option<&StatusEffectRule>, level: u32) -> f64 {
    rule.and_then(|rule| rule.potency_per_level)
        .map_or(consumable.potency, |per_level| {
            consumable.potency + f64::from(level) * per_level
        })
}

impl SimWorld {
    /// Player `entity` used `consumable` at `now_ms` (sim ms): the held effects of the
    /// consumable's remove categories end, and it holds the effects the consumable adds, of its
    /// potency at the player's level ([`consumable_potency`]) and duration override, from the
    /// server time now. Each
    /// added effect with a game event fires it: its grant (a mount food's riding experience) and
    /// the quest steps that count it (`9401_TutorialFood`).
    pub(super) fn add_consumable_effects(
        &mut self,
        entity: Entity,
        consumable: &Consumable,
        now_ms: u64,
    ) {
        let server_ms = self.server_ms;
        let content = Arc::clone(&self.content);
        let rules = &content.status_effects;
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let mut fired = Vec::new();
        let level = content.progression.level_of(player.experience);
        let application = Application {
            origin: Origin::Consumable,
            potency: consumable.potency,
            duration_ms: consumable.duration_override_ms,
            ..Application::plain(player.number)
        };
        let number = player.number;
        player
            .status_effects
            .remove_categories(rules, &consumable.remove_categories);
        for crc in &consumable.status_effects {
            let application = Application {
                potency: consumable_potency(consumable, rules.get(*crc), level),
                ..application
            };
            let added = player
                .status_effects
                .add(rules, *crc, application, server_ms);
            if let Some(rule) = rules.get(*crc).filter(|_| added) {
                player.status_effects.keep(rule, &consumable.id);
                fired.extend(rule.game_event.as_deref());
            }
            let ends_ms = player.status_effects.ends_ms(*crc);
            tracing::debug!(
                player = number,
                consumable = %consumable.id,
                effect = rules.get(*crc).map_or("", |rule| rule.id.as_str()),
                added,
                server_ms,
                ?ends_ms,
                "consumable effect"
            );
        }
        for event in fired {
            self.grant_event(number, event, ONE_FIRING, now_ms);
            self.quest_event(number, Event::GameEvent(event), now_ms);
        }
    }

    /// Player `number` fired game event `event`: its held effects of the event's
    /// `RemoveStatusEffectCategories` end and it holds the event's `StatusEffectId` from the
    /// server time now ([`nw_content::rewards::EventGrant::status_effect`]; Observed, retail
    /// `20261010-113829-464`: a song's reward buff 1 h, its grade's celebration 3 s). A save and
    /// a handoff keep the effect as the event's (the `MusicBuff_*` rows have
    /// `ReapplyAfterPersistenceReload`). The categories end first, so the new effect of such a
    /// category stays (Observed: the second song's buff held, the first one's ended 52 ms
    /// later).
    pub(super) fn add_event_effect(&mut self, number: u64, event: &str) {
        let content = Arc::clone(&self.content);
        let Some(grant) = content.event_grants.get(event) else {
            return;
        };
        let server_ms = self.server_ms;
        let Some(mut player) = self
            .player_by_number(number)
            .and_then(|entity| self.world.get_mut::<Player>(entity))
        else {
            return;
        };
        let rules = &content.status_effects;
        player
            .status_effects
            .remove_categories(rules, &grant.removes_categories);
        if let Some(effect) = &grant.status_effect {
            let added = player
                .status_effects
                .add_kept(rules, event, effect, number, server_ms);
            tracing::debug!(player = number, event, effect, added, "game event effect");
        }
    }

    /// Player `entity` holds again the used consumables', the spent tokens' and the game events'
    /// effects `kept` that it had (at a login, from the save; at a handoff, from the sim before),
    /// with the repeats of the consumables' vitals changes, from the server time now; a
    /// consumable's effect of its potency at the player's level now ([`consumable_potency`]). An
    /// effect whose consumable the data does not have, or that its consumable, token or game event
    /// does not add, is dropped.
    pub(super) fn restore_consumable_effects(
        &mut self,
        entity: Entity,
        kept: &[PlayerStatusEffect],
    ) {
        let now_ms = self.server_ms;
        let rules = &self.content.status_effects;
        let items = &self.content.item_rules;
        let tokens = &self.content.effect_tokens;
        let events = &self.content.event_grants;
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let player = &mut *player;
        let level = self.content.progression.level_of(player.experience);
        for effect in kept {
            let crc = lowercase_crc32(&effect.status_id);
            let Some(consumable) = items.consumable(&effect.consumable_id) else {
                let started = tokens
                    .effect_of(&effect.consumable_id)
                    .or_else(|| {
                        events
                            .get(&effect.consumable_id)
                            .and_then(|grant| grant.status_effect.as_deref())
                    })
                    .is_some_and(|id| id.eq_ignore_ascii_case(&effect.status_id));
                if !started
                    || !player.status_effects.restore(
                        rules,
                        effect,
                        PLAIN_POTENCY,
                        player.number,
                        now_ms,
                    )
                {
                    tracing::debug!(player = player.number, consumable = %effect.consumable_id, "kept effect of an unknown consumable, token or game event");
                }
                continue;
            };
            if !consumable.status_effects.contains(&crc)
                || !player.status_effects.restore(
                    rules,
                    effect,
                    consumable_potency(consumable, rules.get(crc), level),
                    player.number,
                    now_ms,
                )
            {
                continue;
            }
            let repeats = effect.repeat.zip(
                consumable
                    .effects
                    .iter()
                    .find(|vitals| vitals.status_id.eq_ignore_ascii_case(&effect.status_id)),
            );
            if let Some((repeat, vitals)) = repeats {
                let ends_ms = server_ms_of(repeat.ends_ns);
                if ends_ms > now_ms {
                    let next_ms = server_ms_of(repeat.next_ns).max(now_ms);
                    player.item_effects.resume(vitals, next_ms, ends_ms);
                }
            }
        }
    }

    /// `attacker` (a mob or a PvP foe) hit player `entity` for `amount` with the attack row
    /// `row`: the player holds the effects and the affliction the row puts on its target, or the
    /// effects `instead` of the row's.
    pub(super) fn player_hit_effects_taken(
        &mut self,
        entity: Entity,
        attacker: u64,
        (row, instead): (Option<RowKey>, Option<&[String]>),
        amount: u32,
    ) {
        let now_ms = self.server_ms;
        let content = std::sync::Arc::clone(&self.content);
        let effects = self.hit_effects(attacker, (row, instead), amount);
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        for (crc, application) in effects {
            player
                .status_effects
                .add(&content.status_effects, crc, application, now_ms);
        }
        self.affliction_hit_by(entity, row);
    }

    /// Player `entity` took a hit: its effects that end at a hit count it, and its erosion
    /// effects' hit abilities fire ([`super::afflictions`]).
    pub(super) fn player_hit_taken(&mut self, entity: Entity) {
        let rules = &self.content.status_effects;
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.status_effects.hit_taken(rules);
        }
        self.erosion_hit_taken(entity);
    }

    /// The effects a hit of `attacker` for `amount` puts on its target: those of the attack row
    /// `row`, or `instead` of them. those of a mob take their share of its plain hit, on a mob too
    /// (Inferred). Observed
    /// (retail 3601): the ticks of a scorpion are 0.02 of the health and 0.04 of 4,853, its hits
    /// 0.6 and 0.35 of 4,853
    fn hit_effects(
        &self,
        attacker: u64,
        (row, instead): (Option<RowKey>, Option<&[String]>),
        amount: u32,
    ) -> Vec<(u32, Application)> {
        let rules = &self.content.status_effects;
        let hit_amount = self
            .mob_plain_hit(attacker)
            .unwrap_or_else(|| f64::from(amount));
        let effects: Vec<u32> = match instead {
            Some(instead) => instead.iter().map(|id| lowercase_crc32(id)).collect(),
            None => row.map_or(&[][..], |row| rules.on_hit(row)).to_vec(),
        };
        effects
            .into_iter()
            .map(|crc| {
                let application = Application {
                    hit_amount,
                    ..self.given_by(attacker, crc)
                };
                (crc, application)
            })
            .collect()
    }

    /// The application of effect `crc` by `giver`, a player or a mob, with what the giver's
    /// abilities add to its time and its potency ([`super::standing`]).
    pub(super) fn given_by(&self, giver: u64, crc: u32) -> Application {
        let player = self
            .player_entity(giver)
            .and_then(|entity| self.world.get::<Player>(entity));
        let share = |shares: fn(&StandingState) -> &[(EffectMatch, f64)]| {
            player.as_ref().map_or(0.0, |player| {
                share_of(&self.content.status_effects, shares(&player.standing), crc)
            })
        };
        Application {
            time_share: share(|standing| &standing.given_times),
            potency: PLAIN_POTENCY + share(|standing| &standing.given_potencies),
            ..Application::plain(giver)
        }
    }

    /// Player `attacker` hit mob `mob` for `amount` with the attack row `row`: the mob took a
    /// hit, and holds the effects the row puts on its target, or the effects `instead` of them.
    pub(super) fn player_hit_effects(
        &mut self,
        mob: u64,
        attacker: u64,
        (row, instead): (RowKey, Option<&[String]>),
        amount: u32,
    ) {
        let now_ms = self.server_ms;
        let content = std::sync::Arc::clone(&self.content);
        let rules = &content.status_effects;
        let given = self.hit_effects(attacker, (Some(row), instead), amount);
        let effects = self.mob_effects.entry(mob).or_default();
        effects.hit_taken(rules);
        for (crc, application) in given {
            effects.add(rules, crc, application, now_ms);
        }
    }

    /// The share of a hit of damage type `tag` on player `entity` that its effects let through.
    pub(super) fn player_taken_share(&self, entity: Entity, tag: u8) -> f64 {
        self.world
            .get::<Player>(entity)
            .map_or(PLAIN_POTENCY, |player| {
                player
                    .status_effects
                    .taken_share(&self.content.status_effects, tag)
            })
    }

    /// The multiple the effects of player `entity` give its hits of damage type `tag`, times the
    /// share mob `mob`'s effects let through.
    pub(super) fn player_hit_scale(&self, entity: Entity, mob: u64, tag: u8) -> f64 {
        let rules = &self.content.status_effects;
        let own = self
            .world
            .get::<Player>(entity)
            .map_or(PLAIN_POTENCY, |player| {
                player.status_effects.damage_scale(rules, tag)
            });
        let through = self
            .mob_effects
            .get(&mob)
            .map_or(PLAIN_POTENCY, |effects| effects.taken_share(rules, tag));
        own * through
    }

    /// The multiple the effects of mob `mob` give its hits of damage type `tag`.
    pub(super) fn mob_hit_scale(&self, mob: u64, tag: u8) -> f64 {
        let rules = &self.content.status_effects;
        self.mob_effects
            .get(&mob)
            .map_or(PLAIN_POTENCY, |effects| effects.damage_scale(rules, tag))
            * (PLAIN_POTENCY + self.mob_equipped_damage(mob))
    }

    /// the share the abilities of mob `mob`'s effects add to its hits (`AI_Damage_Buff` 0.25)
    pub(super) fn mob_equipped_damage(&self, mob: u64) -> f64 {
        self.mob_effects.get(&mob).map_or(0.0, |effects| {
            effects.equipped_damage(&self.content.status_effects)
        })
    }

    /// the share the abilities of mob `mob`'s effects add to what a block of its hits costs
    /// (`AI_StaminaDamage_Buff` 0.5): one sum with the player's own reductions
    pub(super) fn mob_block_stamina_raise(&self, mob: u64) -> f64 {
        self.mob_effects.get(&mob).map_or(0.0, |effects| {
            effects.equipped_block_stamina(&self.content.status_effects)
        })
    }

    /// Gives each mob whose effects changed those this sim holds on it, for its tick: its tree reads
    /// them (`SE_` keys, `StatusEffectDecorator` conditions) and its control holds it
    /// ([`crate::mob_ai::TreeMind::step`]), and its max health is as they make it.
    pub(super) fn share_mob_effects(&mut self) {
        let changed = self.mob_effects.take_changed(&self.content.status_effects);
        self.mobs.set_held_effects(changed);
    }

    /// Puts the status effects the mobs' trees and engine actions put on them (fire resist,
    /// empower, the stagger's tracker) with the effects this sim holds on them, each its own
    /// mob's (so that they change its damage and show to the clients), and ends those they took
    /// off; an effect that ends so adds its `OnEndStatusEffect` (Inferred from the stagger's
    /// `AI_Staggered_Tracker`, which `Reaction_Staggered` removes on exit and whose follow-up
    /// `AI_Staggered_StaggerDamageResist` notes "for a period after being staggered").
    pub(super) fn add_tree_statuses(&mut self) {
        let changes = self.mobs.take_status_changes();
        if changes.is_empty() {
            return;
        }
        let server_ms = self.server_ms;
        let content = std::sync::Arc::clone(&self.content);
        let rules = &content.status_effects;
        for (mob, effect, change) in changes {
            let Some(rule) = rules.by_id(&effect) else {
                tracing::debug!(mob, effect, "tree status effect without a row");
                continue;
            };
            match change {
                EffectChange::On => {
                    self.mob_effects.entry(mob).or_default().add(
                        rules,
                        rule.crc,
                        Application::plain(mob),
                        server_ms,
                    );
                    if self.mobs.own_abilities(mob).any(runs_on_mob_events) {
                        self.mob_effects.holds_own_ability(mob);
                    }
                }
                EffectChange::Off(removal) => {
                    if let Some(held) = self.mob_effects.get_mut(&mob) {
                        let how = (removal.one_stack, removal.owned_only);
                        held.take_off(rules, rule.crc, mob, how, server_ms);
                    }
                }
            }
        }
    }

    /// Puts the effects the instance's mutation queued ([`SimWorld::take_mutation_effects`]) on
    /// their holders, players and mobs; the mutation applies them, so each is its own source.
    fn add_mutation_effects(&mut self) {
        let queued = self.take_mutation_effects();
        if queued.is_empty() {
            return;
        }
        let now_ms = self.server_ms;
        let content = std::sync::Arc::clone(&self.content);
        let rules = &content.status_effects;
        for (number, effect) in queued {
            let added = match self.player_by_number(number) {
                Some(entity) => self
                    .world
                    .get_mut::<Player>(entity)
                    .is_some_and(|mut player| {
                        player.status_effects.add_by_id(
                            rules,
                            &effect.status_id,
                            effect.potency,
                            number,
                            now_ms,
                        )
                    }),
                None => self.mob_effects.entry(number).or_default().add_by_id(
                    rules,
                    &effect.status_id,
                    effect.potency,
                    number,
                    now_ms,
                ),
            };
            if !added {
                tracing::warn!(
                    number,
                    effect = %effect.status_id,
                    "mutation effect not added"
                );
            }
        }
    }

    /// The status effects of every player and mob at `now_ms`: deaths and new lives, the
    /// equip-load effects, the changes over time and the ends, then the owners' states.
    pub(super) fn tick_status_effects(&mut self, now_ms: u64) {
        self.buff_new_mobs();
        self.add_mutation_effects();
        self.tick_standing(now_ms);
        let server_ms = self.server_ms;
        let content = std::sync::Arc::clone(&self.content);
        let rules = &content.status_effects;
        let mut due: Vec<(Entity, u64, Vec<VitalsTick>)> = Vec::new();
        let projects = self.territories.dominion().projects();
        let mut query = self.world.query::<(Entity, &mut Player, &Vitals)>();
        for (entity, mut player, vitals) in query.iter_mut(&mut self.world) {
            let player = &mut *player;
            player
                .status_effects
                .set_life(rules, vitals.life(), server_ms);
            let load = player
                .gear
                .as_ref()
                .and_then(|gear| content.equip_load(gear.equip_load_items()));
            if let Some(load) = load {
                let number = player.number;
                player
                    .status_effects
                    .set_equip_load(rules, load, number, server_ms);
            }
            let perks = player.gear.as_ref().map_or_else(Vec::new, |gear| {
                perk_effects(&content.perk_effects, rules, &gear.worn_perks())
            });
            let number = player.number;
            player
                .status_effects
                .set_perk_effects(rules, perks, number, server_ms);
            let buffs = claim_of(&player.territories, &content.charting)
                .map(|territory| projects.running_buffs(territory, unix_ns(server_ms)));
            player.status_effects.set_territory_effects(buffs);
            let max_health = f64::from(vitals.health.max());
            let ticks = player.status_effects.tick(rules, server_ms, max_health);
            if !ticks.is_empty() {
                due.push((entity, player.number, ticks));
            }
            let clock = EffectClock {
                spawned_ms: player.own_spawned_ms,
            };
            player
                .status_effects
                .refresh_state(rules, &mut player.list_version, clock);
        }
        for (entity, number, ticks) in due {
            for tick in ticks {
                self.player_vitals_tick(entity, number, tick, now_ms);
            }
        }
        self.run_applied_effects(now_ms);
        self.tick_mob_effects(now_ms);
        self.refresh_carry_bonuses();
    }

    /// Applies the change `tick` of an effect of player `number` (`entity`) at `now_ms`: a heal
    /// and a stamina gain at once, without a heal number (retail sends its 4298 to a healer of
    /// another player only: none of 8,991 retail 4298 in 14 ledgers names the player it goes to,
    /// and `newchar-retail-2026-09-18` got none for the out-of-combat heal at 807.435 s or the
    /// food heal at 1015.028 s); damage as an over-time 3601 (retail flags `08 00`), or as a hit
    /// when it kills, which runs the death. A player at death's door (health 0) takes none
    /// (Observed: 69 of retail's 371 stays there began with an over-time hit, none got another
    /// before the player was up again, and none of the 45 hits that ended a stay was one). A mob's
    /// lands as [`SimWorld::tick_landing`] says.
    pub(super) fn player_vitals_tick(
        &mut self,
        entity: Entity,
        number: u64,
        tick: VitalsTick,
        now_ms: u64,
    ) {
        // The number shows at its source: a mob, or the player whose effect it is.
        let source_at = self
            .mobs
            .get(tick.source)
            .map(|mob| mob.position)
            .or_else(|| self.target_at(tick.source))
            .map_or([0.0; 3], |at| [at.x, at.y, at.z]);
        let Some(connection) = self.world.get_mut::<Player>(entity).map(|mut player| {
            // Stamina values of a few dozen.
            player.stamina.gain(tick.stamina as f32);
            player.connection.clone()
        }) else {
            return;
        };
        let landing = (tick.health < 0.0)
            .then(|| self.tick_landing(entity, number, &tick))
            .flatten();
        // Health values of a few thousand.
        let dealt = (tick.health.abs() * landing.map_or(1.0, |lands| lands.dealt)).round() as u32;
        let amount = (f64::from(dealt) * landing.map_or(1.0, |lands| lands.through)).round() as u32;
        let effect = self.tick_effect(tick.effect);
        let damage_proof = self.is_shielded(entity, effect.ignores_shields);
        let floor = self.health_floor(entity);
        // The max health after a damage that does not kill; `None` for a kill.
        let survived = {
            let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) else {
                return;
            };
            if vitals.health.is_dead() || amount == 0 {
                return;
            }
            if tick.health > 0.0 {
                let before = vitals.health.current();
                let healed = vitals.health.heal(amount).saturating_sub(before);
                self.outpost_rush_healed(tick.source, number, healed);
                self.healed_passives((tick.source, number), (healed, tick.cast), now_ms);
                return;
            }
            // A player in god mode, in a dodge or in a shielding cutscene takes no damage over time.
            if damage_proof {
                return;
            }
            let amount = amount.min(vitals.health.current().saturating_sub(floor));
            (amount < vitals.health.current()).then(|| {
                vitals.health.take(amount);
                vitals.health.max()
            })
        };
        if tick.source == number {
            self.run_own_passives(entity, (Trigger::SelfDamage, EventCause::default()), now_ms);
        }
        let Some(max_health) = survived else {
            let style = MobHitStyle::of_tick(landing, effect);
            self.apply_hit_with(number, tick.source, dealt, 0, now_ms, Some(&style));
            return;
        };
        // Health of a few thousand: f32 holds it.
        let max_health = max_health as f32;
        let item = DamageItem {
            tag: tick.damage_type.unwrap_or(HIT_TAG),
            amount: amount as f32,
            scale: landing.map_or(NEUTRAL_SCALE, |lands| lands.scale),
        };
        let message = OnDamageMsg::over_time(number, tick.source, source_at, item, max_health);
        send_now(
            &mut self.combat_messages,
            &connection,
            &[ServerMessage::OnDamage(message)],
        );
    }

    /// The effects of the mobs at `now_ms`: dead and gone mobs lose theirs; one that came on a
    /// mob and changes its health at once does so; damage over time
    /// lands as hits of the player that applied it, who gets a 2071 with the status-effect flag;
    /// a heal heals the mob. An effect that came on a mob casts its spell
    /// ([`SimWorld::cast_mob_effects`]) and fires its abilities ([`SimWorld::run_mob_applied`]).
    pub(super) fn tick_mob_effects(&mut self, now_ms: u64) {
        self.run_mob_events(now_ms);
        let server_ms = self.server_ms;
        let content = std::sync::Arc::clone(&self.content);
        let rules = &content.status_effects;
        for mob in self.mobs.take_ended() {
            self.mob_effects.touch(mob);
        }
        for mob in self.mobs.take_risen() {
            self.kill_credits.leave_door(mob);
            self.set_mob_life(mob, Life::Alive);
        }
        let mobs = &self.mobs;
        let mut due: Vec<(u64, VitalsTick)> = Vec::new();
        let mut at_once: Vec<(u64, (u64, f64))> = Vec::new();
        let mut came: Vec<(u64, Vec<u32>)> = Vec::new();
        self.mob_effects.step_due(rules, server_ms, |mob, effects| {
            let Some(alive) = mobs.get(mob).filter(|_| mobs.lives(mob)) else {
                return Stepped::Gone;
            };
            let max = alive.health.max().into();
            let changes = effects.take_health_at_once(rules, max);
            at_once.extend(changes.into_iter().map(|change| (mob, change)));
            let (ticks, applied, stepped) = effects.step(rules, server_ms, max);
            due.extend(ticks.into_iter().map(|tick| (mob, tick)));
            if !applied.is_empty() {
                came.push((mob, applied));
            }
            stepped
        });
        let holders = &self.mob_effects;
        self.mob_passives.retain(|mob, _| holders.contains_key(mob));
        for (mob, change) in at_once {
            self.change_mob_health(mob, change, None, now_ms);
        }
        for (mob, applied) in &came {
            self.cast_meal_spells(*mob, applied, now_ms);
        }
        for (mob, tick) in due {
            self.mob_vitals_tick(mob, tick, now_ms);
        }
        for (mob, applied) in came {
            self.cast_mob_effects(mob, &applied, now_ms);
            self.run_mob_applied(mob, &applied, now_ms);
        }
    }

    /// pays the effects that came on mob `mob` and change its health as they come, now and not
    /// at the next step
    ///
    /// Observed (404, the dead eyes of the leviathan): the arm loses 34 % and the boss 10 % of its
    /// maximum in one change, and no hit message names it
    pub(super) fn pay_at_once(&mut self, mob: u64, now_ms: u64) {
        let content = Arc::clone(&self.content);
        let Some(max) = self.mobs.get(mob).map(|mob| mob.health.max()) else {
            return;
        };
        let Some(held) = self.mob_effects.get_mut(&mob) else {
            return;
        };
        for change in held.take_health_at_once(&content.status_effects, max.into()) {
            self.change_mob_health(mob, change, None, now_ms);
        }
    }

    /// `health` of `source` comes on mob `mob` at `now_ms`, below 0 a loss, by the damage over time
    /// `tick`: what the loss is, and whether the mob dies of it
    fn change_mob_health(
        &mut self,
        mob: u64,
        (source, health): (u64, f64),
        tick: Option<TickEffect>,
        now_ms: u64,
    ) -> Option<(u32, bool)> {
        // Health values of a few thousand.
        let amount = health.abs().round() as u32;
        if amount == 0 {
            return None;
        }
        if health > 0.0 {
            // no heal stands a mob up from death's door, and none of the same step as the death
            if let Some(mob) = self.mobs.get_mut(mob).filter(|mob| !mob.health.is_dead()) {
                mob.health.heal(amount);
            }
            return None;
        }
        let outcome = match tick {
            // an effect of a mob, its own too (`TerminateAI`, `GruntFrenzy`), gives no threat
            Some(effect) if self.mobs.get(source).is_some() => {
                let amount = self.floored_hit(mob, source, amount);
                self.mob_takes_from_mob(source, mob, (amount, effect.ignores_shields), now_ms);
                return None;
            }
            Some(effect) => {
                let style = MobHitStyle::of_tick(None, effect);
                self.apply_hit_with(mob, source, amount, 0, now_ms, Some(&style))
            }
            None => self.apply_hit(mob, source, amount, 0, now_ms),
        };
        Some((
            amount,
            matches!(outcome, Some(AttackOutcome::Killed { .. })),
        ))
    }

    /// what the damage over time of effect `crc` (CRC-32 of its lowercase id) goes through
    fn tick_effect(&self, crc: u32) -> TickEffect {
        let rule = self.content.status_effects.get(crc);
        TickEffect {
            crc,
            skips_deaths_door: rule.is_some_and(|rule| rule.skips_deaths_door),
            ignores_shields: rule.is_some_and(|rule| rule.ignores_shields),
        }
    }

    /// the life of mob `mob` is `life` now, for its effects ([`StatusEffects::set_life`])
    pub(super) fn set_mob_life(&mut self, mob: u64, life: Life) {
        let server_ms = self.server_ms;
        let rules = &self.content.status_effects;
        if let Some(effects) = self.mob_effects.get_mut(&mob) {
            effects.set_life(rules, life, server_ms);
        }
    }

    /// Applies the change `tick` of an effect of mob `mob` at `now_ms`.
    pub(super) fn mob_vitals_tick(&mut self, mob: u64, tick: VitalsTick, now_ms: u64) {
        let change = (tick.source, tick.health);
        let effect = Some(self.tick_effect(tick.effect));
        let Some((amount, killed)) = self.change_mob_health(mob, change, effect, now_ms) else {
            return;
        };
        let Some(connection) = self
            .player_by_number(tick.source)
            .and_then(|attacker| self.world.get::<Player>(attacker))
            .map(|player| player.connection.clone())
        else {
            return;
        };
        let item = DamageItem {
            tag: tick.damage_type.unwrap_or(HIT_TAG),
            // A hit of a few thousand points.
            amount: amount as f32,
            scale: NEUTRAL_SCALE,
        };
        send_now(
            &mut self.combat_messages,
            &connection,
            &[ServerMessage::DamageDealt(DamageDealtMsg::over_time(
                tick.source,
                mob,
                item,
                killed,
            ))],
        );
    }
}

/// The effects `wanted` (effect, potency) that `holder` gives itself.
fn own_standing(wanted: Vec<(u32, f64)>, holder: u64) -> Vec<Standing> {
    wanted
        .into_iter()
        .map(|(crc, potency)| Standing {
            crc,
            potency,
            source: holder,
        })
        .collect()
}

/// The share `shares` add for effect `crc`, of its time or its potency.
pub(super) fn share_of(rules: &StatusEffectRules, shares: &[(EffectMatch, f64)], crc: u32) -> f64 {
    shares
        .iter()
        .filter(|(matched, _)| matched.matches(rules, crc))
        .map(|(_, share)| share)
        .sum()
}

/// The effects of the worn `perks` (perk id, its item's gear score) under `perk_effects`, by
/// effect: one entry per effect, its potency the sum over the perks that hold it (Inferred: two
/// worn items with one perk hold it once, twice as strong).
fn perk_effects(
    perk_effects: &PerkEffects,
    rules: &StatusEffectRules,
    perks: &[(&str, u32)],
) -> Vec<(u32, f64)> {
    let mut held: Vec<(u32, f64)> = Vec::new();
    for (perk, gear_score) in perks {
        let Some(effect) = perk_effects.of(perk) else {
            continue;
        };
        let Some(rule) = rules.by_id(&effect.status_effect) else {
            continue;
        };
        let potency = effect.potency(*gear_score);
        match held.iter_mut().find(|(crc, _)| *crc == rule.crc) {
            Some((_, sum)) => *sum += potency,
            None => held.push((rule.crc, potency)),
        }
    }
    held.sort_by_key(|(crc, _)| *crc);
    held
}

#[cfg(test)]
mod tests {
    use nw_content::status_effects::{EffectSourceRow, StatusEffectSource};

    use super::*;

    const BLEED: &str = "AI_Bleed_9";
    const REGEN: &str = OUT_OF_COMBAT_REGEN;
    const FOOD: &str = "FoodRecoveryT5";
    const STUN: &str = "AI_Stun_2sec";
    const IMMUNE: &str = "Status_Immune_Stun";
    const BUFF: &str = "Status_Passive_Lifestaff_Healing_HealingBuffonBasic";
    const SPRINT: &str = "Sprint_Delay_Timer";
    const LOAD: &str = "EquipLoad_CCDurReduction_Heavy";
    const RESET: &str = "ResetAI";
    const RESET_TICK_MS: u64 = 150;
    const MOB: u64 = (1 << 34) + 7;
    const PLAYER: u64 = 3;
    const START_MS: u64 = 1_000_000;
    const MAX_HEALTH: f64 = 2_000.0;
    const HIT: f64 = 300.0;

    fn row(id: &str) -> EffectSourceRow {
        EffectSourceRow {
            status_id: id.to_owned(),
            ..EffectSourceRow::default()
        }
    }

    /// Rows of the retail tables (build 25810808), trimmed to the columns the rules read.
    fn rules() -> StatusEffectRules {
        StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    base_duration_s: Some(10.0),
                    tick_s: Some(2.0),
                    stack_max: Some(1),
                    categories: Some("Debuff+Bleed+Dot".to_owned()),
                    health_share: Some(-0.015),
                    hit_share: Some(-0.05),
                    damage_type: Some("Standard".to_owned()),
                    remove_on_death: true,
                    ..row(BLEED)
                },
                EffectSourceRow {
                    base_duration_s: Some(180.0),
                    delay_s: Some(1.0),
                    tick_s: Some(1.0),
                    health: Some(40.0),
                    potency_mods: Some("PassiveFoodRegen=2".to_owned()),
                    stop_on_hit_count: Some(1),
                    hit_condition: Some("OnHitTaken".to_owned()),
                    remove_on_death: true,
                    remove_on_respawn: true,
                    ..row(REGEN)
                },
                EffectSourceRow {
                    base_duration_s: Some(1200.0),
                    tick_s: Some(2.0),
                    categories: Some("Recovery+PassiveFoodRegen+FoodUtility+Food".to_owned()),
                    health_share: Some(0.01),
                    ..row(FOOD)
                },
                EffectSourceRow {
                    base_duration_s: Some(2.0),
                    categories: Some("Debuff+Stun+CC".to_owned()),
                    antirequisite_categories: Some("StunImmunity".to_owned()),
                    remove_on_death: true,
                    ..row(STUN)
                },
                EffectSourceRow {
                    base_duration_s: Some(5.0),
                    categories: Some("StunImmunity".to_owned()),
                    remove_categories: Some("Stun".to_owned()),
                    ..row(IMMUNE)
                },
                EffectSourceRow {
                    base_duration_s: Some(10.0),
                    duration_max_s: Some(15.0),
                    stack_max: Some(3),
                    potency_max: Some(3.0),
                    refresh_duration: Some(true),
                    ..row(BUFF)
                },
                EffectSourceRow {
                    base_duration_s: Some(0.85),
                    lightweight: true,
                    client_predicted: true,
                    ..row(SPRINT)
                },
                EffectSourceRow {
                    base_duration_s: Some(-1.0),
                    duration_mods: Some("Stun=-0.2".to_owned()),
                    lightweight: true,
                    client_predicted: true,
                    ..row(LOAD)
                },
            ],
            damage_types: vec![("Standard".to_owned(), 1, DamageCategory::Physical)],
            ..StatusEffectSource::default()
        })
    }

    fn crc(rules: &StatusEffectRules, id: &str) -> u32 {
        rules.by_id(id).expect("rule").crc
    }

    fn hit_by(source: u64) -> Application {
        Application {
            hit_amount: HIT,
            ..Application::plain(source)
        }
    }

    /// The retail `ResetAI` row (build 25810808): no end, a third of the health each 0.15 s. A
    /// mob's tree puts it on while the mob walks home.
    fn reset_rules() -> StatusEffectRules {
        StatusEffectRules::build(StatusEffectSource {
            effects: vec![EffectSourceRow {
                base_duration_s: Some(-1.0),
                tick_s: Some(0.15),
                health_share: Some(0.33),
                ..row(RESET)
            }],
            ..StatusEffectSource::default()
        })
    }

    /// A mob that walks home in the first tick of a new sim got `ResetAI` at server time 0, and
    /// the same tick paid it 5.6 billion ticks (34 GB).
    #[test]
    fn a_mob_that_walks_home_in_the_first_tick_owes_no_old_ticks() {
        use crate::mob_ai::test_support::TEST_LEASH_M;
        use crate::world::tests::{NOW, join, table, test_spawn, world_with_spawns};

        const FIRST_SERVER_MS: u64 = 849_398_400_034;
        const PAST_LEASH_M: f32 = TEST_LEASH_M + 5.0;
        let mut world = world_with_spawns(vec![test_spawn(0.0)]);
        world.set_table(&table(&["sim-a"])).expect("table");
        std::sync::Arc::make_mut(&mut world.content).status_effects = reset_rules();
        join(&mut world, PLAYER, PAST_LEASH_M + 1.0);
        let mob = crate::mobs::mob_entity(0);
        world.mobs.get_mut(mob).expect("mob").position.x += PAST_LEASH_M;
        world.tick(NOW, FIRST_SERVER_MS).expect("tick");
        let held = &world.mob_effects.get(&mob).expect("effects").held[0];
        assert_eq!(
            (held.added_ms, held.next_tick_ms),
            (FIRST_SERVER_MS, Some(FIRST_SERVER_MS + RESET_TICK_MS))
        );
    }

    #[test]
    fn a_night_of_sleep_pays_only_its_newest_ticks() {
        const NIGHT_MS: u64 = 8 * 3_600 * MS_PER_SECOND;
        let rules = reset_rules();
        let mut mob = StatusEffects::default();
        mob.add(
            &rules,
            crc(&rules, RESET),
            Application::plain(MOB),
            START_MS,
        );
        let paid = mob.tick(&rules, START_MS + NIGHT_MS, MAX_HEALTH).len() as u64;
        assert_eq!(paid, LONGEST_PAID_STANDSTILL_MS.div_ceil(RESET_TICK_MS));
        assert_eq!(
            mob.held[0].next_tick_ms,
            Some(START_MS + NIGHT_MS + RESET_TICK_MS),
            "its beat goes on"
        );
    }

    /// `AI_Bleed_9` (build 25810808): a tick at its start and each 2 s to its end at 10 s, each
    /// 1.5 % of the health and 5 % of the hit. A cleanse at 5 s gives the 3 ticks it had left.
    #[test]
    fn a_cleanse_gives_the_damage_the_effect_had_left() {
        const AFTER_THREE_TICKS_MS: u64 = START_MS + 5_000;
        let rules = rules();
        let mut held = StatusEffects::default();
        held.add_named(&rules, BLEED, hit_by(MOB), START_MS);
        let ticks = held.tick(&rules, AFTER_THREE_TICKS_MS, MAX_HEALTH);
        assert_eq!(ticks.len(), 3);
        let every = EffectMatch::Ids(vec![BLEED.to_lowercase()]);
        let (taken_from, left) = held.cleanse(
            &rules,
            (&every, PLAYER),
            (None, None),
            (AFTER_THREE_TICKS_MS, MAX_HEALTH),
        );
        assert_eq!(taken_from, 1);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].source, MOB);
        assert!((left[0].health + 3.0 * (0.015 * MAX_HEALTH + 0.05 * HIT)).abs() < 1e-6);
        assert!(!held.holds(lowercase_crc32(BLEED)));
    }

    /// The bow's "damage over time effects last 20% longer" shape: the giver's share lengthens
    /// the effect it gives, and a share of the time left changes a held one.
    #[test]
    fn a_share_changes_the_time_of_a_given_and_of_a_held_effect() {
        let rules = rules();
        let crc = lowercase_crc32(BLEED);
        let mut held = StatusEffects::default();
        let given = Application {
            time_share: 0.2,
            ..hit_by(MOB)
        };
        held.add(&rules, crc, given, START_MS);
        let ends = |held: &StatusEffects| held.held.iter().find_map(|held| held.ends_ms);
        assert_eq!(ends(&held), Some(START_MS + 12_000));
        let every = EffectMatch::Ids(vec![BLEED.to_lowercase()]);
        held.change_time(&rules, (&every, Some(PLAYER)), -0.5, START_MS);
        assert_eq!(ends(&held), Some(START_MS + 12_000), "not of that source");
        held.change_time(&rules, (&every, Some(MOB)), -0.5, START_MS);
        assert_eq!(ends(&held), Some(START_MS + 6_000));
    }

    /// retail: no over-time hit reached a downed player in 371 stays, 69 of which one began
    #[test]
    fn a_downed_player_takes_no_damage_over_time() {
        use crate::world::attack::tests::put_at_door;
        use crate::world::tests::{NOW, join, world_with_spawns};
        const PLAYER: u64 = 41;
        const DELAY_MS: u64 = 1_000;
        let mut world = world_with_spawns(Vec::new());
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        put_at_door(&mut world, PLAYER, (NOW, DELAY_MS));
        let burn = VitalsTick {
            effect: 0,
            source: 7,
            health: -50.0,
            stamina: 0.0,
            damage_type: None,
            armor: None,
            cast: None,
        };
        let _ = world.take_messages();
        world.player_vitals_tick(entity, PLAYER, burn, NOW + 2 * DELAY_MS);
        let vitals = world.world.get::<Vitals>(entity).expect("vitals");
        assert!(vitals.downed(), "still down");
        assert!(world.take_messages().is_empty());
    }

    /// retail 3601: a poison without `IgnoreInvulnerable` misses the tick in a dodge (126 chains), a
    /// broodmother's with it does not
    #[test]
    fn a_dodge_stops_only_the_damage_over_time_that_does_not_ignore_shields() {
        use crate::world::tests::{NOW, join, world_with_spawns};
        const PLAYER: u64 = 41;
        const POISON: &str = "Test_Poison";
        const GUNK: &str = "Test_Gunk";
        let mut world = world_with_spawns(Vec::new());
        let gunk = EffectSourceRow {
            ignores_shields: true,
            ..row(GUNK)
        };
        let content = std::sync::Arc::make_mut(&mut world.content);
        content.status_effects = StatusEffectRules::build(StatusEffectSource {
            effects: vec![row(POISON), gunk],
            ..StatusEffectSource::default()
        });
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .action_shields = nw_messages::Shields::one(true);
        let mut lost = |effect: &str| {
            let health = |world: &SimWorld| {
                let vitals = world.world.get::<Vitals>(entity).expect("vitals");
                vitals.health.current()
            };
            let before = health(&world);
            let tick = VitalsTick {
                effect: lowercase_crc32(effect),
                source: 7,
                health: -50.0,
                stamina: 0.0,
                damage_type: None,
                armor: None,
                cast: None,
            };
            world.player_vitals_tick(entity, PLAYER, tick, NOW);
            before - health(&world)
        };
        assert_eq!(lost(POISON), 0);
        assert_eq!(lost(GUNK), 50);
    }

    /// `Sprint_Delay_Timer` (build 25810808, `BaseDuration` 0.85), which the sprint lists test
    /// (`playeractions_sprint.actionlist`), holds for its time and stops at its end.
    #[test]
    fn a_player_in_god_mode_takes_no_damage_over_time() {
        use crate::world::admin::GodMode;
        use crate::world::tests::{NOW, join, world_with_spawns};
        const PLAYER: u64 = 41;
        const SOURCE: u64 = 7;
        const BURN: f64 = -50.0;
        let mut world = world_with_spawns(Vec::new());
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        let health = |world: &SimWorld| {
            world
                .world
                .get::<Vitals>(entity)
                .expect("vitals")
                .health
                .current()
        };
        let burn = VitalsTick {
            effect: 0,
            source: SOURCE,
            health: BURN,
            stamina: 0.0,
            damage_type: None,
            armor: None,
            cast: None,
        };
        let full = health(&world);
        world.world.entity_mut(entity).insert(GodMode);
        world.player_vitals_tick(entity, PLAYER, burn, NOW);
        assert_eq!(health(&world), full, "god mode takes no damage over time");
        world.world.entity_mut(entity).remove::<GodMode>();
        world.player_vitals_tick(entity, PLAYER, burn, NOW);
        assert!(health(&world) < full, "without it the effect hurts");
    }

    /// Retail `20261010-113829-464`: a song's reward event put its 1 h buff on the performer
    /// (134.328 s); the next song's reward event put another `MusicBuff` on and ended the first
    /// (223.289 s and 223.341 s). The `MusicBuff_*` rows have `ReapplyAfterPersistenceReload`:
    /// a handoff keeps the buff as the event's and the next sim holds it again.
    #[test]
    fn a_game_event_puts_its_effect_on_the_player_and_ends_its_categories() {
        use nw_content::rewards::{EventGrant, EventGrants};

        use crate::player_content::PlayerContent;
        use crate::world::tests::{NOW, join, world_with_spawns};
        const YIELD_EVENT: &str = "MusicReward_Amazing_Buff_05";
        const SPEED_EVENT: &str = "MusicReward_Amazing_Buff_07";
        const YIELD: &str = "MusicBuff_GatheringYield_T4_Amazing";
        const SPEED: &str = "MusicBuff_GatheringSpeed_T4_Amazing";
        const CATEGORY: &str = "MusicBuff";
        const YIELD_S: f64 = 3_600.0;
        const SPEED_S: f64 = 5_400.0;
        let buff = |id: &str, duration_s: f64| EffectSourceRow {
            base_duration_s: Some(duration_s),
            categories: Some(CATEGORY.to_owned()),
            ..row(id)
        };
        let reward = |effect: &str| EventGrant {
            status_effect: Some(effect.to_owned()),
            removes_categories: vec![CATEGORY.to_lowercase()],
            ..EventGrant::default()
        };
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            status_effects: StatusEffectRules::build(StatusEffectSource {
                effects: vec![buff(YIELD, YIELD_S), buff(SPEED, SPEED_S)],
                ..StatusEffectSource::default()
            }),
            event_grants: EventGrants::build([
                (YIELD_EVENT.to_owned(), reward(YIELD)),
                (SPEED_EVENT.to_owned(), reward(SPEED)),
            ]),
            ..(*world.content).clone()
        });
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        let holds = |world: &SimWorld, entity: Entity, id: &str| {
            let player = world.world.get::<Player>(entity).expect("player");
            player.status_effects.holds(lowercase_crc32(id))
        };
        world.fire_game_event(PLAYER, YIELD_EVENT, NOW);
        assert!(holds(&world, entity, YIELD));
        world.fire_game_event(PLAYER, SPEED_EVENT, NOW);
        assert!(holds(&world, entity, SPEED), "the new buff stays");
        assert!(!holds(&world, entity, YIELD), "the buff before ends");
        let kept = world
            .world
            .get::<Player>(entity)
            .expect("player")
            .status_effects
            .kept(|_| None);
        assert_eq!(kept.len(), 1);
        assert_eq!(
            (kept[0].consumable_id.as_str(), kept[0].status_id.as_str()),
            (SPEED_EVENT, SPEED)
        );
        let mut next = world_with_spawns(Vec::new());
        next.content = Arc::clone(&world.content);
        join(&mut next, PLAYER, 0.0);
        let arrived = next.player_by_number(PLAYER).expect("player");
        next.restore_consumable_effects(arrived, &kept);
        assert!(holds(&next, arrived, SPEED), "the next sim holds it again");
    }

    /// The number of a damage tick shows at its source; a player's effect on another player
    /// names the place of that player, not 0, 0, 0.
    #[test]
    fn a_players_damage_tick_names_the_place_of_its_source_player() {
        use crate::world::tests::{NOW, join, messages_to, world_with_spawns};
        const TARGET: u64 = 41;
        const SOURCE: u64 = 42;
        const SOURCE_X: f32 = 5.0;
        const BURN: f64 = -50.0;
        let mut world = world_with_spawns(Vec::new());
        join(&mut world, TARGET, 0.0);
        join(&mut world, SOURCE, SOURCE_X);
        let entity = world.player_by_number(TARGET).expect("player");
        let source_at = world.target_at(SOURCE).expect("source place");
        world.take_messages();
        let burn = VitalsTick {
            effect: 0,
            source: SOURCE,
            health: BURN,
            stamina: 0.0,
            damage_type: None,
            armor: None,
            cast: None,
        };
        world.player_vitals_tick(entity, TARGET, burn, NOW);
        let sent = messages_to(&world.take_messages(), TARGET);
        let Some(ServerMessage::OnDamage(message)) = sent.first() else {
            panic!("a damage number: {sent:?}");
        };
        assert_eq!(
            message.triple,
            [source_at.x, source_at.y, source_at.z].map(f32::to_bits)
        );
    }

    /// Retail (1,267 ledgers): the 608 of an instant effect on another player
    /// (`Rapier_BonusStamOnHit` 16,180 times), with that player's header; none for a timed one.
    /// The holder and each player that sees it get one per application; ours sent none.
    #[test]
    fn an_instant_effect_plays_its_script_for_its_holder_and_the_players_that_see_it() {
        use nw_messages::AdjustFxScriptsMsg;

        use crate::world::tests::{NOW, join, messages_to, world_with_spawns};
        const HOLDER: u64 = 41;
        const SEER: u64 = 42;
        const INSTANT: &str = "Rapier_BonusStamOnHit";
        let mut world = world_with_spawns(Vec::new());
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![
                    EffectSourceRow {
                        base_duration_s: Some(0.0),
                        ..row(INSTANT)
                    },
                    EffectSourceRow {
                        base_duration_s: Some(10.0),
                        ..row(BLEED)
                    },
                ],
                ..StatusEffectSource::default()
            });
        join(&mut world, HOLDER, 0.0);
        join(&mut world, SEER, 1.0);
        let entity = world.player_by_number(HOLDER).expect("holder");
        let rules = world.content.status_effects.clone();
        world.take_messages();
        {
            let mut player = world.world.get_mut::<Player>(entity).expect("holder");
            for id in [INSTANT, BLEED] {
                assert!(player.status_effects.add_by_id(&rules, id, 1.0, SEER, NOW));
            }
        }
        world.run_applied_effects(NOW);
        let sent = world.take_messages();
        let scripts = |number: u64| -> Vec<AdjustFxScriptsMsg> {
            messages_to(&sent, number)
                .into_iter()
                .filter_map(|message| match message {
                    ServerMessage::AdjustFxScripts(script) => Some(script),
                    _ => None,
                })
                .collect()
        };
        let played = [AdjustFxScriptsMsg::on(HOLDER, crc(&rules, INSTANT))];
        assert_eq!(scripts(HOLDER), played);
        assert_eq!(scripts(SEER), played);
    }

    /// `Traversal_RoadSprintBoost_Haste` (`SprintSpeedMod` 0.15): retail sent stat `0x35` as
    /// 11500 when it started and 10000 when it ended (`Playthrough_Part_14` ledger offsets
    /// 7556578 and 7588071). With 0.1 on both speeds and `ExhaustedState` (-0.15) retail sent
    /// 11000 and 9500 (`NH-MSQ-1` offset 2927833).
    #[test]
    fn the_client_gets_each_change_of_its_speeds() {
        const ROAD: &str = "Traversal_RoadSprintBoost_Haste";
        const EXHAUSTED: &str = "ExhaustedState";
        const HASTE: &str = "Haste";
        const VERSION: u64 = 4;
        let speeds = |id: &str, move_speed_mod, sprint_speed_mod| EffectSourceRow {
            move_speed_mod,
            sprint_speed_mod,
            ..row(id)
        };
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                speeds(ROAD, None, Some(0.15)),
                speeds(EXHAUSTED, None, Some(-0.15)),
                speeds(HASTE, Some(0.1), Some(0.1)),
            ],
            ..StatusEffectSource::default()
        });
        let sent = |changes: &[(u8, u32)]| {
            Some(StatMultiplierTableState::own_changes(VERSION, changes).own_member())
        };
        let mut held = StatusEffects::default();
        assert!(held.add_by_id(&rules, ROAD, PLAIN_POTENCY, PLAYER, START_MS));
        assert_eq!(held.take_speed_member(&rules, true, VERSION), None);
        assert_eq!(
            held.take_speed_member(&rules, false, VERSION),
            sent(&[(SPRINT_SPEED_STAT, 11_500)])
        );
        assert_eq!(held.take_speed_member(&rules, false, VERSION), None);
        held.end(&rules, crc(&rules, ROAD), PLAYER, START_MS);
        assert_eq!(
            held.take_speed_member(&rules, false, VERSION),
            sent(&[(SPRINT_SPEED_STAT, 10_000)])
        );
        for id in [HASTE, EXHAUSTED] {
            assert!(held.add_by_id(&rules, id, PLAIN_POTENCY, PLAYER, START_MS));
        }
        assert_eq!(
            held.take_speed_member(&rules, false, VERSION),
            sent(&[(MOVE_SPEED_STAT, 11_000), (SPRINT_SPEED_STAT, 9_500)])
        );
        let stats = held.speed_multipliers(&rules).stats();
        assert_eq!((stats.move_speed, stats.sprint_speed), (1.1, 0.95));
    }

    #[test]
    fn the_sprint_delay_holds_for_its_time() {
        const DELAY_MS: u64 = 850;
        let rules = rules();
        let sprint = crc(&rules, SPRINT);
        let mut held = StatusEffects::default();
        assert!(!held.holds(sprint));
        assert!(held.add_by_id(&rules, SPRINT, 1.0, PLAYER, START_MS));
        assert!(held.holds(sprint));
        held.tick(&rules, START_MS + DELAY_MS, MAX_HEALTH);
        assert!(!held.holds(sprint), "gone at its end");
    }

    /// The client traces of 2026-12-23: the script put `Sprint_Delay_Timer` (0.85 s) on in records
    /// 1178 and 7384 of the first, 12367 and 15824 of the second, and it is over in the 26th
    /// record after each. The world's clock runs ahead of the records, and theirs is not even. At
    /// 20 records a second the client counts 17 (`FUN_142a29f30`).
    #[test]
    fn the_script_s_sprint_delay_ends_by_its_records() {
        const DELAY_MS: u64 = 850;
        const RECORD_LAG_MS: u64 = 60;
        const WRAPS: u16 = u16::MAX - 5;
        let rules = rules();
        let sprint = crc(&rules, SPRINT);
        let put_on = |counter, per_second| {
            let mut held = StatusEffects::default();
            let record = OwnRecord {
                counter,
                per_second,
            };
            assert!(held.add_own(&rules, sprint, (PLAIN_POTENCY, PLAYER), (record, START_MS)));
            held
        };
        for (counter, per_second, records) in [
            (1178, 30, 26),
            (7384, 30, 26),
            (12367, 30, 26),
            (15824, 30, 26),
            (WRAPS, 30, 26),
            (1178, 20, 17),
        ] {
            let mut held = put_on(counter, per_second);
            for after in 1..records {
                // the clock of the records passes the whole time one record early
                let record_ms = START_MS + DELAY_MS * u64::from(after) / u64::from(records - 1);
                held.end_by_record(&rules, counter.wrapping_add(after), record_ms);
                held.tick(&rules, record_ms + RECORD_LAG_MS, MAX_HEALTH);
                assert!(held.holds(sprint), "record {counter} + {after}");
            }
            let last = counter.wrapping_add(records);
            assert!(held.is_over_in(sprint, last));
            held.end_by_record(&rules, last, START_MS + DELAY_MS);
            assert!(!held.holds(sprint), "over in record {counter} + {records}");
        }

        let mut held = put_on(1178, 30);
        let latest_ms = START_MS + DELAY_MS + MAX_INPUT_CLOCK_LAG_MS;
        held.tick(&rules, latest_ms, MAX_HEALTH);
        assert!(!held.holds(sprint), "a client without records keeps none");
    }

    /// `Status_Ability_Lifestaff_LightsEmbrace` (build 25810808): `BaseDuration` 1,
    /// `TickRate` 2, `HealthModifierDamageBased` 0.8. It heals once, when it comes, by its share
    /// of the spell's hit.
    #[test]
    fn a_spell_effect_heals_by_its_share_of_the_spells_hit() {
        const EMBRACE: &str = "Status_Ability_Lifestaff_LightsEmbrace";
        const SHARE: f64 = 0.8;
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![EffectSourceRow {
                base_duration_s: Some(1.0),
                tick_s: Some(2.0),
                hit_share: Some(SHARE),
                ..row(EMBRACE)
            }],
            ..StatusEffectSource::default()
        });
        let mut held = StatusEffects::default();
        assert!(held.add_named(&rules, EMBRACE, hit_by(PLAYER), START_MS));
        let ticks = held.tick(&rules, START_MS, MAX_HEALTH);
        assert_eq!(ticks.len(), 1);
        assert!((ticks[0].health - SHARE * HIT).abs() < f64::EPSILON);
        assert_eq!(ticks[0].source, PLAYER);
        assert!(!held.add_named(&rules, "Status_Unknown", hit_by(PLAYER), START_MS));
    }

    /// `Status_Ability_Lifestaff_SacredGround_Upgrade2` (`NonConsumableHealMod` 0.5): the
    /// holder's heals of effects grow by half (retail `general-other-01` from 727.537 s, see
    /// [`nw_content::attribute_damage::AttributeDamage::heal_scaling`]); a consumable's heal
    /// does not, and the heals the holder gives grow by its `HealScalingValueMultiplier` alone.
    #[test]
    fn a_non_consumable_heal_mod_leaves_a_consumable_heal_as_it_was() {
        const UPGRADE_2: &str = "Status_Ability_Lifestaff_SacredGround_Upgrade2";
        const HEAL_MOD: f64 = 0.5;
        const OWN_POTENCY: f64 = 1.0;
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![EffectSourceRow {
                non_consumable_heal_mod: Some(HEAL_MOD),
                ..row(UPGRADE_2)
            }],
            ..StatusEffectSource::default()
        });
        let mut held = StatusEffects::default();
        assert!(held.add_by_id(&rules, UPGRADE_2, OWN_POTENCY, PLAYER, START_MS));
        let scale = |consumable| held.heal_scale(&rules, consumable);
        assert!((scale(false) - (OWN_POTENCY + HEAL_MOD)).abs() < f64::EPSILON);
        assert!((scale(true) - OWN_POTENCY).abs() < f64::EPSILON);
        assert!((held.outgoing_heal_scale(&rules) - OWN_POTENCY).abs() < f64::EPSILON);
    }

    #[test]
    fn the_categories_of_the_held_effects_limit_their_sum() {
        const SLASH: u8 = 4;
        const TYPE: &str = "Slash";
        let effect = |id: &str, categories: &str| EffectSourceRow {
            categories: Some(categories.to_owned()),
            ..row(id)
        };
        let speed = |id: &str, categories: &str, value: f64| EffectSourceRow {
            move_speed_mod: Some(value),
            ..effect(id, categories)
        };
        let damage = |id: &str, categories: &str, value: f64| EffectSourceRow {
            damage_mods: vec![(TYPE.to_owned(), value)],
            ..effect(id, categories)
        };
        let armor = |id: &str, categories: &str, value: f64| EffectSourceRow {
            physical_armor: Some(value),
            ..effect(id, categories)
        };
        let absorption = |id: &str, categories: &str, value: f64| EffectSourceRow {
            absorption: vec![(TYPE.to_owned(), value)],
            ..effect(id, categories)
        };
        let limit = |category: &str, cell: &str| (category.to_owned(), cell.to_owned());
        // values and limits of retail rows (build 25810808)
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                speed("Blunderbuss_Run_And_Gun", "Buff+Haste", 0.5),
                speed("Blunderbuss_SplittingGrenade_Movespeed", "Haste", 0.15),
                speed("AI_Cryptkeeper_ReaperEmbrace", "Slow", -0.5),
                speed("LightChest", "Slow", -0.07),
                speed("AI_Slime_Slow", "Debuff", -0.6),
                speed("OutpostRush_FoodSpeed", "Haste", 0.07),
                speed("Spear_Cyclone_Slow", "Slow", -0.3),
                damage("Weak", "Debuff+Weaken", -0.86),
                damage("Weak_Held", "NonDispellableWeaken", -0.2),
                damage("Weak_Less", "Weaken", -0.3),
                damage("Weak_Unclamped", "UnclampedWeaken", -0.3),
                damage("Sandworm_Agitated", "Buff", 0.2),
                armor("Armor_Rend", "ArmorRend", -0.96),
                armor("Status_Flail_Trip_Rend", "Rend", -0.15),
                absorption("Fortified", "Fortify", 0.8),
                absorption("Stasis", "Rend", 100.0),
            ],
            damage_types: vec![(TYPE.to_owned(), SLASH, DamageCategory::Physical)],
            category_limits: vec![
                limit("Haste", "MoveSpeedMod:0.4"),
                limit("Slow", "MoveSpeedMod:-0.5"),
                limit("Weaken", "DMGSlash:0.5"),
                limit("NonDispellableWeaken", "DMGSlash:0.5"),
                limit("UnclampedWeaken", "DMGSlash:0"),
                limit("ArmorRend", "PhysicalArmor:-0.7"),
                limit("Rend", "ABSSlash:-0.3"),
                limit("Fortify", "ABSSlash:0.5"),
            ],
            ..StatusEffectSource::default()
        });
        let holder = |ids: &[&str]| {
            let mut held = StatusEffects::default();
            for id in ids {
                assert!(held.add_by_id(&rules, id, PLAIN_POTENCY, PLAYER, START_MS));
            }
            held
        };
        let speeds: [(&[&str], u32); 7] = [
            (&["Blunderbuss_Run_And_Gun"], 14_000),
            (
                &[
                    "Blunderbuss_Run_And_Gun",
                    "Blunderbuss_SplittingGrenade_Movespeed",
                ],
                14_000,
            ),
            // both ways: one sum
            (
                &[
                    "AI_Cryptkeeper_ReaperEmbrace",
                    "LightChest",
                    "Blunderbuss_SplittingGrenade_Movespeed",
                ],
                5_800,
            ),
            (&["AI_Cryptkeeper_ReaperEmbrace", "LightChest"], 5_000),
            // no limit of its own: it goes past the other's
            (&["LightChest", "AI_Slime_Slow"], 4_000),
            // the newest picks the side of the one limit
            (
                &[
                    "OutpostRush_FoodSpeed",
                    "AI_Cryptkeeper_ReaperEmbrace",
                    "Spear_Cyclone_Slow",
                ],
                5_000,
            ),
            (
                &[
                    "AI_Cryptkeeper_ReaperEmbrace",
                    "Spear_Cyclone_Slow",
                    "OutpostRush_FoodSpeed",
                ],
                2_700,
            ),
        ];
        for (ids, speed) in speeds {
            assert_eq!(
                holder(ids).speed_multipliers(&rules).move_speed,
                speed,
                "{ids:?}"
            );
        }
        let near = |value: f64, expected: f64| assert!((value - expected).abs() < 1e-9, "{value}");
        for ids in [
            &["Weak"][..],
            &["Weak", "Weak_Held"],
            &["Sandworm_Agitated", "Weak"],
            // a limit of 0 is none
            &["Weak_Less", "Weak_Unclamped"],
            &["Weak_Unclamped", "Weak_Less"],
        ] {
            near(holder(ids).damage_scale(&rules, SLASH), 0.5);
        }
        near(holder(&["Weak_Held"]).damage_scale(&rules, SLASH), 0.8);
        let rent = holder(&["Armor_Rend", "Status_Flail_Trip_Rend"]);
        near(rent.armor_scale(&rules, true), 0.3);
        near(holder(&["Fortified"]).taken_share(&rules, SLASH), 0.5);
        // a rend category does not limit an absorption
        near(
            holder(&["Fortified", "Stasis"]).taken_share(&rules, SLASH),
            0.0,
        );
    }

    /// A mob's held effects heal it scaled by its `HealMod`s (the ticks [`SimWorld`] heals mobs
    /// with), and its tree reads their ids, categories and control.
    #[test]
    fn a_mob_heal_takes_its_heal_mods_and_the_tree_reads_the_held_effects() {
        const DISEASE: &str = "AI_PlagueRat_Disease";
        const HEAL_MOD: f64 = -0.5;
        const TICK_MS: u64 = 2_000;
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    base_duration_s: Some(1200.0),
                    tick_s: Some(2.0),
                    health_share: Some(0.01),
                    ..row(FOOD)
                },
                EffectSourceRow {
                    base_duration_s: Some(30.0),
                    heal_mod: Some(HEAL_MOD),
                    categories: Some("Debuff+Disease".to_owned()),
                    ..row(DISEASE)
                },
            ],
            ..StatusEffectSource::default()
        });
        let mut mob = StatusEffects::default();
        mob.add(&rules, crc(&rules, FOOD), Application::plain(MOB), START_MS);
        mob.add(
            &rules,
            crc(&rules, DISEASE),
            Application::plain(PLAYER),
            START_MS,
        );
        let ticks = mob.tick(&rules, START_MS + TICK_MS, MAX_HEALTH);
        assert!(!ticks.is_empty());
        for tick in ticks {
            assert!(
                (tick.health - 0.01 * MAX_HEALTH * (1.0 + HEAL_MOD)).abs() < 1e-6,
                "{}",
                tick.health
            );
        }
        let held = mob.held_view(&rules);
        assert_eq!(held.effect_stacks(DISEASE), 1);
        assert_eq!(held.category_stacks("Disease"), 1);
        assert!(!held.control.any());
    }

    /// the mammoth's tree counts its elements: five effects of one category, one stack each
    #[test]
    fn a_category_counts_every_effect_of_it() {
        const EMPOWERED: &str = "MammothEmpowered";
        const ELEMENTS: [&str; 3] = [
            "Mammoth_Arcane_Empowered",
            "Mammoth_Fire_Empowered",
            "Mammoth_Ice_Empowered",
        ];
        let empowered = |id| EffectSourceRow {
            categories: Some(format!("AI_Neutral+{EMPOWERED}")),
            ..row(id)
        };
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: ELEMENTS.map(empowered).to_vec(),
            ..StatusEffectSource::default()
        });
        let mut mob = StatusEffects::default();
        for (count, element) in (1..).zip(ELEMENTS) {
            mob.add(
                &rules,
                crc(&rules, element),
                Application::plain(MOB),
                START_MS,
            );
            let held = mob.held_view(&rules);
            assert_eq!(held.category_stacks(EMPOWERED), count);
            assert_eq!(held.effect_stacks(element), 1);
        }
    }

    /// Quick Load (retail rows of build 25810808): a shot that hits two targets gives
    /// `Musket_Pass_TwoHitStack_Trigger` its second stack, which adds `Musket_ReloadStartComplete`
    /// (`AddOnStackSize` 2, `GreaterThanOrEqual`; retail `20260927-223955-324` 224.541 s). A
    /// third application at the most stacks adds nothing more; one stack adds nothing.
    #[test]
    fn a_second_stack_adds_the_on_stack_effect_once() {
        const TRIGGER: &str = "Musket_Pass_TwoHitStack_Trigger";
        const COOLDOWN: &str = "Musket_Pass_TwoHitStack_Trigger_Cooldown";
        const RELOAD: &str = "Musket_ReloadStartComplete";
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    base_duration_s: Some(0.3),
                    duration_max_s: Some(1.0),
                    stack_max: Some(2),
                    add_on_stack_size: Some(2),
                    add_on_stack_comparison: Some("GreaterThanOrEqual".to_owned()),
                    on_stack: Some(RELOAD.to_owned()),
                    on_end: Some(COOLDOWN.to_owned()),
                    ..row(TRIGGER)
                },
                EffectSourceRow {
                    base_duration_s: Some(4.0),
                    ..row(COOLDOWN)
                },
                EffectSourceRow {
                    base_duration_s: Some(-1.0),
                    stack_max: Some(1),
                    ..row(RELOAD)
                },
            ],
            ..StatusEffectSource::default()
        });
        let (trigger, reload) = (crc(&rules, TRIGGER), crc(&rules, RELOAD));
        let mut player = StatusEffects::default();
        player.add(&rules, trigger, Application::plain(PLAYER), START_MS);
        assert!(!player.holds(reload), "one target: no reload yet");
        player.add(&rules, trigger, Application::plain(PLAYER), START_MS);
        assert!(player.holds(reload), "the second target's stack");
        player.remove(reload);
        player.add(&rules, trigger, Application::plain(PLAYER), START_MS);
        assert!(
            !player.holds(reload),
            "the stacks stay at 2: no new crossing"
        );
        player.tick(&rules, START_MS + 300, MAX_HEALTH);
        assert!(!player.holds(trigger));
        assert!(
            player.holds(crc(&rules, COOLDOWN)),
            "its end starts the cooldown"
        );
    }

    /// Inferred: a pool without a hit leaves the hit of the bite before it, and its armor.
    #[test]
    fn an_application_without_a_hit_keeps_the_hit_before_it() {
        let rules = rules();
        let bleed = crc(&rules, BLEED);
        let mut held = StatusEffects::default();
        for application in [hit_by(MOB), Application::plain(MOB)] {
            assert!(held.add(&rules, bleed, application, START_MS));
        }
        let ticks = held.tick(&rules, START_MS, MAX_HEALTH);
        let [tick] = ticks[..] else {
            panic!("one tick: {ticks:?}");
        };
        let expected = -(0.015 * MAX_HEALTH + 0.05 * HIT);
        assert!((tick.health - expected).abs() < 1e-9, "{}", tick.health);
        assert_eq!(tick.armor, Some(DamageCategory::Physical));
    }

    /// Retail 3601: `AI_Thorpe_Burn` ticks with 0.03 of 16,863 and `AI_Thorpe_Burn_Apply`, whose
    /// ticks add it, with 0.115 of the same, both less armor. The other ways to add one are
    /// Inferred. Before, the added effect had no hit.
    #[test]
    fn an_effect_that_another_adds_keeps_its_hit() {
        const APPLY: &str = "AI_Thorpe_Burn_Apply";
        const BURN: &str = "AI_Thorpe_Burn";
        const APPLY_MS: u64 = 1_000;
        let adds = || Some(BURN.to_owned());
        let applies = [
            EffectSourceRow {
                on_tick: adds(),
                tick_s: Some(5.0),
                ..row(APPLY)
            },
            EffectSourceRow {
                on_end: adds(),
                ..row(APPLY)
            },
            EffectSourceRow {
                add_on_stack_size: Some(1),
                add_on_stack_comparison: Some("GreaterThanOrEqual".to_owned()),
                on_stack: adds(),
                ..row(APPLY)
            },
            EffectSourceRow {
                on_death: adds(),
                remove_on_death: true,
                ..row(APPLY)
            },
        ];
        for apply in applies {
            let dies = apply.on_death.is_some();
            let rules = StatusEffectRules::build(StatusEffectSource {
                effects: vec![
                    EffectSourceRow {
                        base_duration_s: Some(1.0),
                        ..apply
                    },
                    EffectSourceRow {
                        base_duration_s: Some(10.0),
                        tick_s: Some(1.0),
                        hit_share: Some(-0.03),
                        ..row(BURN)
                    },
                ],
                ..StatusEffectSource::default()
            });
            let mut held = StatusEffects::default();
            assert!(held.add(&rules, crc(&rules, APPLY), hit_by(MOB), START_MS));
            if dies {
                held.set_life(&rules, Life::Dead, START_MS);
            }
            held.tick(&rules, START_MS + APPLY_MS, MAX_HEALTH);
            let ticks = held.tick(&rules, START_MS + 2 * APPLY_MS, MAX_HEALTH);
            let burn = crc(&rules, BURN);
            let tick = ticks.iter().find(|tick| tick.effect == burn);
            let tick = tick.expect("the burn ticks");
            assert!((tick.health + 0.03 * HIT).abs() < 1e-9, "{}", tick.health);
            assert_eq!(tick.source, MOB);
            assert!(tick.armor.is_some());
        }
    }

    /// `MoveSpeedMod` of the held effects (retail rows: `Musket_Sticky_Slow` -0.15,
    /// `Musket_StoppingPower_Slow` -0.1) slows the mob that holds them.
    #[test]
    fn a_held_slow_scales_a_mobs_speed() {
        const STICKY: &str = "Musket_Sticky_Slow";
        const STOPPING: &str = "Musket_StoppingPower_Slow";
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    base_duration_s: Some(3.0),
                    move_speed_mod: Some(-0.15),
                    ..row(STICKY)
                },
                EffectSourceRow {
                    base_duration_s: Some(8.0),
                    move_speed_mod: Some(-0.1),
                    ..row(STOPPING)
                },
            ],
            ..StatusEffectSource::default()
        });
        let mut mob = StatusEffects::default();
        let plain = mob.held_view(&rules);
        assert!((HeldEffects::speed_scale(Some(&plain)) - 1.0).abs() < f32::EPSILON);
        mob.add(
            &rules,
            crc(&rules, STICKY),
            Application::plain(PLAYER),
            START_MS,
        );
        let slowed = mob.held_view(&rules);
        assert!((HeldEffects::speed_scale(Some(&slowed)) - 0.85).abs() < 1e-6);
        mob.add(
            &rules,
            crc(&rules, STOPPING),
            Application::plain(PLAYER),
            START_MS,
        );
        let both = mob.held_view(&rules);
        assert!((HeldEffects::speed_scale(Some(&both)) - 0.75).abs() < 1e-6);
    }

    /// Build 25810808: Chronic Trauma adds 4 s to the held `Musket_PowderBurn_Burn` (7 s,
    /// `DurationMax` 20): it ends 11 s after it came on, as retail mobs held it. A lengthening
    /// past `DurationMax` stops there; an effect it does not name keeps its end.
    #[test]
    fn a_lengthening_adds_to_the_named_effects_up_to_their_max() {
        const BURN: &str = "Musket_PowderBurn_Burn";
        const OTHER: &str = "Musket_Trap_Root";
        const TRAUMA_MS: u64 = 4_000;
        const BURN_MS: u64 = 7_000;
        const MAX_MS: u64 = 20_000;
        const LONG_MS: u64 = 30_000;
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    base_duration_s: Some(7.0),
                    duration_max_s: Some(20.0),
                    categories: Some("Debuff+Burn+PowderBurn+Dot+Trapper".to_owned()),
                    ..row(BURN)
                },
                EffectSourceRow {
                    base_duration_s: Some(3.0),
                    ..row(OTHER)
                },
            ],
            ..StatusEffectSource::default()
        });
        let mut mob = StatusEffects::default();
        for id in [BURN, OTHER] {
            mob.add(
                &rules,
                crc(&rules, id),
                Application::plain(PLAYER),
                START_MS,
            );
        }
        let other_end = mob.ends_ms(crc(&rules, OTHER));
        let burn = EffectMatch::Ids(vec![BURN.to_owned()]);
        mob.lengthen(&rules, &burn, TRAUMA_MS.cast_signed(), START_MS);
        assert_eq!(
            mob.ends_ms(crc(&rules, BURN)),
            Some(START_MS + BURN_MS + TRAUMA_MS)
        );
        assert_eq!(mob.ends_ms(crc(&rules, OTHER)), other_end);
        let by_category = EffectMatch::Categories(vec!["Burn".to_owned()]);
        mob.lengthen(&rules, &by_category, LONG_MS.cast_signed(), START_MS);
        assert_eq!(mob.ends_ms(crc(&rules, BURN)), Some(START_MS + MAX_MS));
        mob.lengthen(&rules, &burn, -LONG_MS.cast_signed(), START_MS);
        assert_eq!(
            mob.ends_ms(crc(&rules, BURN)),
            Some(START_MS),
            "a shortening stops at now"
        );
    }

    /// A mob's stagger: its tracker holds the regen (`StaminaRate` -100); taken off by the
    /// stagger's end, it ends into the stagger resist, whose equip ability's
    /// `StaggerDamageReduction` (0.5) and `StaminaRate` (5) the tree reads. An effect it does
    /// not hold ends into nothing.
    #[test]
    fn a_staggered_mobs_tracker_ends_into_the_stagger_resist() {
        const TRACKER: &str = "AI_Staggered_Tracker";
        const RESIST: &str = "AI_Staggered_StaggerDamageResist";
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    stamina_rate: Some(-100.0),
                    on_end: Some(RESIST.to_owned()),
                    ..row(TRACKER)
                },
                EffectSourceRow {
                    base_duration_s: Some(10.0),
                    stamina_rate: Some(5.0),
                    stagger_reduction: Some(0.5),
                    ..row(RESIST)
                },
            ],
            ..StatusEffectSource::default()
        });
        let mut mob = StatusEffects::default();
        mob.end(&rules, crc(&rules, TRACKER), MOB, START_MS);
        assert!(
            mob.held_view(&rules).effects.is_empty(),
            "nothing held, nothing follows"
        );
        mob.add(
            &rules,
            crc(&rules, TRACKER),
            Application::plain(MOB),
            START_MS,
        );
        let staggered = mob.held_view(&rules);
        assert!((staggered.stamina_rate + 100.0).abs() < f32::EPSILON);
        assert!(staggered.stagger_reduction.abs() < f32::EPSILON);
        mob.end(&rules, crc(&rules, TRACKER), MOB, START_MS);
        let after = mob.held_view(&rules);
        assert_eq!(after.effects, [(RESIST.to_owned(), 1)]);
        assert!((after.stamina_rate - 5.0).abs() < f32::EPSILON);
        assert!((after.stagger_reduction - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn held_effects_change_damage_taken_stamina_attributes_heals_armor_and_control() {
        // Values of the retail rows of the same names (build 25810808).
        const STANDARD: u8 = 1;
        let typed = |value: f64| vec![("Standard".to_owned(), value)];
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    weakness: typed(0.15),
                    ..row("Greatsword_Stance_Offense")
                },
                EffectSourceRow {
                    absorption: typed(0.25),
                    ..row("Absorb_Standard")
                },
                EffectSourceRow {
                    stamina_rate: Some(-0.15),
                    ..row("Status_Dagger_Exhaust")
                },
                EffectSourceRow {
                    block_stamina_mod: Some(0.15),
                    ..row("AI_AnubianGuardian_Goliath_Empower")
                },
                EffectSourceRow {
                    attribute_mods: [Some(20), None, None, None, None],
                    ..row("FoodCONT3")
                },
                EffectSourceRow {
                    heal_mod: Some(-0.04),
                    ..row("AI_PlagueRat_Disease")
                },
                EffectSourceRow {
                    consumable_heal_mod: Some(0.03),
                    ..row("Status_Perk_Armor_ConsumableHealing")
                },
                EffectSourceRow {
                    physical_armor: Some(-0.1),
                    ..row("WarHammer_WeakenVictim")
                },
                EffectSourceRow {
                    health_rate: Some(-0.5),
                    ..row("Erosion_lv1")
                },
                EffectSourceRow {
                    control: Control {
                        stunned: true,
                        ..Control::default()
                    },
                    remove_on_deaths_door: true,
                    ..row("AI_Stun_2sec")
                },
                EffectSourceRow {
                    control: Control {
                        no_health_regen: true,
                        ..Control::default()
                    },
                    ..row("IceMagic_Entombed")
                },
                EffectSourceRow {
                    on_death: Some("Status_SeasonalServer_DeathCount".to_owned()),
                    remove_on_death: true,
                    ..row("Status_SeasonalServer_DeathTracker")
                },
                row("Status_SeasonalServer_DeathCount"),
                EffectSourceRow {
                    stack_max: Some(10),
                    initial_stacks: Some(5),
                    ..row("AI_Dahut_DoD_Count")
                },
            ],
            damage_types: vec![("Standard".to_owned(), STANDARD, DamageCategory::Physical)],
            ..StatusEffectSource::default()
        });
        let mut effects = StatusEffects::default();
        let add = |effects: &mut StatusEffects, id: &str| {
            assert!(effects.add(
                &rules,
                crc(&rules, id),
                Application::plain(PLAYER),
                START_MS
            ));
        };
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(effects.taken_share(&rules, STANDARD), 1.0));
        assert_eq!(effects.control(&rules), Control::default());
        for id in [
            "Greatsword_Stance_Offense",
            "Absorb_Standard",
            "Status_Dagger_Exhaust",
            "AI_AnubianGuardian_Goliath_Empower",
            "FoodCONT3",
            "AI_PlagueRat_Disease",
            "Status_Perk_Armor_ConsumableHealing",
            "WarHammer_WeakenVictim",
            "Erosion_lv1",
            "AI_Stun_2sec",
        ] {
            add(&mut effects, id);
        }
        assert!(
            close(effects.taken_share(&rules, STANDARD), 0.9),
            "1 - 0.25 + 0.15"
        );
        assert!(close(effects.stamina_regen_scale(&rules), 0.85));
        assert!(
            (effects.held_view(&rules).stamina_rate + 0.15).abs() < 1e-6,
            "a mob's guard regen reads the same sum"
        );
        assert!(close(effects.block_stamina_scale(&rules), 1.15));
        assert_eq!(effects.attribute_bonus(&rules, 0), 20, "Constitution");
        assert_eq!(effects.attribute_bonus(&rules, 1), 0, "Focus");
        assert!(close(effects.heal_scale(&rules, false), 0.96));
        assert!(close(effects.heal_scale(&rules, true), 0.99));
        assert!(close(effects.armor_scale(&rules, true), 0.9));
        assert!(close(effects.armor_scale(&rules, false), 1.0));
        assert!(close(effects.health_regen_scale(&rules), 0.5));
        let control = effects.control(&rules);
        assert!(!control.may_dodge() && !control.may_cast() && !control.may_fight());
        effects.set_life(&rules, Life::DeathsDoor, START_MS);
        assert!(
            !effects.holds(crc(&rules, "AI_Stun_2sec")),
            "RemoveOnDeathsDoor"
        );
        assert!(effects.control(&rules).may_fight());
        add(&mut effects, "IceMagic_Entombed");
        assert!(
            close(effects.health_regen_scale(&rules), 0.0),
            "NoHealthRegen"
        );
        add(&mut effects, "Status_SeasonalServer_DeathTracker");
        effects.set_life(&rules, Life::Dead, START_MS);
        assert!(!effects.holds(crc(&rules, "Status_SeasonalServer_DeathTracker")));
        assert!(
            effects.holds(crc(&rules, "Status_SeasonalServer_DeathCount")),
            "OnDeathStatusEffect"
        );
        let mut counts = StatusEffects::default();
        add(&mut counts, "AI_Dahut_DoD_Count");
        let held = counts.held.first().expect("held");
        assert_eq!(held.stacks, 5, "InitialStackSize");
    }

    #[test]
    fn held_effects_lighten_bag_classes_raise_encumbrance_and_give_single_swings() {
        // Retail rows `Status_Perk_Bags_MiningOre` (`Ore=-0.05+Ingot=-0.05+PickAxe=-0.05`),
        // `MajorPotionEncumbrance` (`Encumbrance` 500) and `ATB_Str_Bonus_300_2_Effect`
        // (`INSMining` 0.25).
        const BAG: &str = "Status_Perk_Bags_MiningOre";
        const POTION: &str = "MajorPotionEncumbrance";
        const SWING: &str = "ATB_Str_Bonus_300_2_Effect";
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    item_weight_mods: Some("Ore=-0.05+Ingot=-0.05+PickAxe=-0.05".to_owned()),
                    ..row(BAG)
                },
                EffectSourceRow {
                    base_duration_s: Some(1800.0),
                    encumbrance: Some(500),
                    ..row(POTION)
                },
                EffectSourceRow {
                    rewards: nw_content::status_effects::RewardMods {
                        instant_gather: vec![("mining".to_owned(), 0.25)],
                        ..nw_content::status_effects::RewardMods::default()
                    },
                    ..row(SWING)
                },
            ],
            ..StatusEffectSource::default()
        });
        let mut effects = StatusEffects::default();
        assert!(effects.item_weight_mods(&rules).is_empty());
        assert_eq!(effects.encumbrance(&rules), 0.0);
        assert_eq!(effects.instant_gather_chance(&rules, "Mining"), 0.0);
        for effect in [BAG, POTION, SWING] {
            effects.add(
                &rules,
                crc(&rules, effect),
                Application::plain(PLAYER),
                START_MS,
            );
        }
        let mods = effects.item_weight_mods(&rules);
        assert_eq!(mods.len(), 3);
        assert!(
            mods.iter()
                .any(|(class, share)| class == "ore" && (share + 0.05).abs() < 1e-9)
        );
        assert!((effects.encumbrance(&rules) - 500.0).abs() < 1e-9);
        assert!((effects.instant_gather_chance(&rules, "mining") - 0.25).abs() < 1e-9);
        assert_eq!(effects.instant_gather_chance(&rules, "Logging"), 0.0);
    }

    #[test]
    fn held_tradeskill_effects_add_gather_speed_and_craft_gear_score() {
        // Retail rows `MusicBuff_GatheringSpeed_T4_Amazing` (`EFF_Mining` 0.75, also Logging,
        // Harvesting, Skinning) and `FoodArmorerT5` (`MGS_Armoring` and `MaxGS_Armoring` 15).
        const SPEED: &str = "MusicBuff_GatheringSpeed_T4_Amazing";
        const MEAL: &str = "FoodArmorerT5";
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    base_duration_s: Some(5400.0),
                    gather_efficiency: vec![("Mining".to_owned(), 0.75)],
                    ..row(SPEED)
                },
                EffectSourceRow {
                    base_duration_s: Some(2400.0),
                    craft_gear_score: vec![("Armoring".to_owned(), 15, 15)],
                    ..row(MEAL)
                },
            ],
            ..StatusEffectSource::default()
        });
        let mut effects = StatusEffects::default();
        assert_eq!(effects.gather_efficiency(&rules, "Mining"), 0.0);
        effects.add(
            &rules,
            crc(&rules, SPEED),
            Application::plain(PLAYER),
            START_MS,
        );
        effects.add(
            &rules,
            crc(&rules, MEAL),
            Application::plain(PLAYER),
            START_MS,
        );
        assert!((effects.gather_efficiency(&rules, "mining") - 0.75).abs() < f64::EPSILON);
        assert_eq!(effects.gather_efficiency(&rules, "Logging"), 0.0);
        assert_eq!(effects.craft_gear_score(&rules, "Armoring"), (15.0, 15.0));
        assert_eq!(effects.craft_gear_score(&rules, "Arcana"), (0.0, 0.0));
    }

    #[test]
    fn held_bonus_effects_scale_gains_yield_and_luck_and_a_token_stacks_its_time() {
        use nw_content::status_effects::RewardMods;
        // Build 25810808 rows: `Token_Weapon_1` (cut to one mastery), `Token_Gather_1` (cut to
        // Skinning), `Token_Proficiency_1` (5,400 s, `StackDuration` 1), `PvP_Flag_Bonus`,
        // `Status_Perk_Bags_FactionGain`.
        const WEAPON: &str = "Token_Weapon_1";
        const GATHER: &str = "Token_Gather_1";
        const PROFICIENCY: &str = "Token_Proficiency_1";
        const PVP: &str = "PvP_Flag_Bonus";
        const FACTION: &str = "Status_Perk_Bags_FactionGain";
        const TOKEN_S: f64 = 7_200.0;
        const PROFICIENCY_S: f64 = 5_400.0;
        const PROFICIENCY_MS: u64 = 5_400_000;
        const ENTITLEMENT: &str = "Ent_StatusEffect_Token_Proficiency_1";
        let token = |id: &str, seconds: f64, rewards: RewardMods| EffectSourceRow {
            base_duration_s: Some(seconds),
            lightweight: true,
            stack_duration: true,
            rewards,
            ..row(id)
        };
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                token(
                    WEAPON,
                    TOKEN_S,
                    RewardMods {
                        progression: vec![("swordabilitytable".to_owned(), 1.0)],
                        ..RewardMods::default()
                    },
                ),
                token(
                    GATHER,
                    TOKEN_S,
                    RewardMods {
                        progression: vec![("skinning".to_owned(), 1.0)],
                        ..RewardMods::default()
                    },
                ),
                token(
                    PROFICIENCY,
                    PROFICIENCY_S,
                    RewardMods {
                        gather_yield: vec![("mining".to_owned(), 0.1)],
                        ..RewardMods::default()
                    },
                ),
                EffectSourceRow {
                    lightweight: true,
                    rewards: RewardMods {
                        tradeskill_luck: vec![("mining".to_owned(), 3_000.0)],
                        global_luck: 1_000.0,
                        ..RewardMods::default()
                    },
                    ..row(PVP)
                },
                EffectSourceRow {
                    rewards: RewardMods {
                        faction_reputation: 0.03,
                        faction_tokens: 0.03,
                        loot_tags: vec!["EtherealMining".to_owned()],
                        ..RewardMods::default()
                    },
                    ..row(FACTION)
                },
            ],
            ..StatusEffectSource::default()
        });
        let mut effects = StatusEffects::default();
        let scale = |effects: &StatusEffects, id: &str, kind: GainKind| {
            effects.gain_scale(&rules, id, kind)
        };
        assert_eq!(
            scale(&effects, "SwordAbilityTable", GainKind::Progression),
            1.0
        );
        assert!(effects.add_by_id(&rules, WEAPON, PLAIN_POTENCY, PLAYER, START_MS));
        assert!(effects.add_by_id(&rules, GATHER, PLAIN_POTENCY, PLAYER, START_MS));
        assert!(effects.add_by_id(&rules, FACTION, PLAIN_POTENCY, PLAYER, START_MS));
        // Retail `Playthrough_Part_02`: the held sword 16 x 2 x 2 = 64, Skinning 70 x 2 x 2 = 280.
        assert_eq!(
            scale(&effects, "SwordAbilityTable", GainKind::Progression),
            2.0
        );
        assert_eq!(scale(&effects, "Skinning", GainKind::Progression), 2.0);
        assert_eq!(scale(&effects, "Mining", GainKind::Progression), 1.0);
        assert!((scale(&effects, "Covenant", GainKind::FactionReputation) - 1.03).abs() < 1e-12);
        assert_eq!(scale(&effects, "6", GainKind::Standing), 1.0);
        assert_eq!(effects.loot_tags(&rules), ["EtherealMining"]);
        // The PvP flag bonus: held while the flag is on.
        assert_eq!(effects.luck(&rules, Some("Mining")), 0);
        effects.hold_while(&rules, PVP, true, PLAYER, START_MS);
        assert_eq!(effects.luck(&rules, Some("Mining")), 3_000);
        assert_eq!(effects.luck(&rules, Some("Logging")), 0);
        assert_eq!(effects.luck(&rules, None), 1_000);
        effects.hold_while(&rules, PVP, false, PLAYER, START_MS);
        assert_eq!(effects.luck(&rules, None), 0);
        // A token use adds its time to what is left (retail: 3,469 s left + 5,400 s).
        const LEFT_MS: u64 = 3_469_000;
        assert!(effects.add_kept(&rules, ENTITLEMENT, PROFICIENCY, PLAYER, START_MS));
        assert!((effects.yield_scale(&rules, "Mining") - 1.1).abs() < 1e-12);
        let first_end = START_MS + PROFICIENCY_MS;
        assert_eq!(effects.ends_ms(crc(&rules, PROFICIENCY)), Some(first_end));
        let later = first_end - LEFT_MS;
        assert!(effects.add_kept(&rules, ENTITLEMENT, PROFICIENCY, PLAYER, later));
        assert_eq!(
            effects.ends_ms(crc(&rules, PROFICIENCY)),
            Some(later + LEFT_MS + PROFICIENCY_MS)
        );
        let kept = effects.kept(|_| None);
        assert_eq!(kept.len(), 1, "a save keeps the token's effect");
        assert_eq!(kept[0].consumable_id, ENTITLEMENT);
        let mut restored = StatusEffects::default();
        assert!(restored.restore(&rules, &kept[0], PLAIN_POTENCY, PLAYER, later));
        assert_eq!(
            restored.ends_ms(crc(&rules, PROFICIENCY)),
            effects.ends_ms(crc(&rules, PROFICIENCY))
        );
    }

    #[test]
    fn trophies_hold_their_effects_and_go_with_their_house() {
        // Build 25810808 `HousingRollBonusMiningT3` (`ROL_Mining` 1500, three stacks at most).
        const TROPHY: &str = "HousingRollBonusMiningT3";
        const TWO_HOUSES: f64 = 2.0;
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![EffectSourceRow {
                stack_max: Some(3),
                rewards: nw_content::status_effects::RewardMods {
                    tradeskill_luck: vec![("mining".to_owned(), 1_500.0)],
                    ..nw_content::status_effects::RewardMods::default()
                },
                ..row(TROPHY)
            }],
            ..StatusEffectSource::default()
        });
        let trophy = crc(&rules, TROPHY);
        let mut effects = StatusEffects::default();
        effects.set_trophy_effects(&rules, vec![(trophy, TWO_HOUSES)], PLAYER, START_MS);
        assert_eq!(effects.luck(&rules, Some("Mining")), 3_000);
        effects.set_trophy_effects(&rules, Vec::new(), PLAYER, START_MS);
        assert!(!effects.holds(trophy));
    }

    #[test]
    fn worn_perks_hold_their_effects_scaled_by_gear_score_and_keep_them_over_a_death() {
        use nw_content::perk_effects::{PerkEffect, PerkEffects};
        // Build 25810808: `PerkID_Tools_Efficiency_Mining` holds
        // `Status_Perk_Tools_Efficiency_Mining` (an `EFF_Mining`), scale 7.27E-3 per gear score.
        const PERK: &str = "PerkID_Tools_Efficiency_Mining";
        const EFFECT: &str = "Status_Perk_Tools_Efficiency_Mining";
        const EFFICIENCY: f64 = 0.1;
        const SCALE: &str = "7.2727272727272727E-3";
        const GEAR_SCORE: u32 = 210;
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![EffectSourceRow {
                gather_efficiency: vec![("Mining".to_owned(), EFFICIENCY)],
                remove_on_death: true,
                ..row(EFFECT)
            }],
            ..StatusEffectSource::default()
        });
        let perks = PerkEffects::build([(PERK.to_owned(), PerkEffect::new(EFFECT, Some(SCALE)))]);
        let scale: f64 = SCALE.parse().expect("scale");
        let potency = 1.0 + scale * f64::from(GEAR_SCORE - 100);
        let wanted = perk_effects(&perks, &rules, &[(PERK, GEAR_SCORE), ("PerkID_Other", 600)]);
        assert_eq!(wanted.len(), 1, "a perk without an effect holds none");
        assert!((wanted[0].1 - potency).abs() < 1e-9);
        let mut effects = StatusEffects::default();
        effects.set_perk_effects(&rules, wanted.clone(), PLAYER, START_MS);
        let gathers = |effects: &StatusEffects| effects.gather_efficiency(&rules, "Mining");
        assert!((gathers(&effects) - EFFICIENCY * potency).abs() < 1e-9);
        effects.set_life(&rules, Life::Dead, START_MS);
        effects.set_life(&rules, Life::Alive, START_MS);
        effects.set_perk_effects(&rules, wanted, PLAYER, START_MS);
        assert!(
            (gathers(&effects) - EFFICIENCY * potency).abs() < 1e-9,
            "back after the death"
        );
        effects.set_perk_effects(&rules, Vec::new(), PLAYER, START_MS);
        assert_eq!(gathers(&effects), 0.0, "the tool came off");
    }

    #[test]
    fn a_bleed_ticks_its_share_of_the_max_health_and_the_hit_until_it_ends() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        assert!(effects.add(&rules, crc(&rules, BLEED), hit_by(MOB), START_MS));
        let first = effects.tick(&rules, START_MS, MAX_HEALTH);
        let expected = -0.015 * MAX_HEALTH - 0.05 * HIT;
        assert_eq!(
            first,
            vec![VitalsTick {
                effect: crc(&rules, BLEED),
                source: MOB,
                health: expected,
                stamina: 0.0,
                damage_type: Some(1),
                armor: Some(DamageCategory::Physical),
                cast: None,
            }],
            "no DelayInitialTick: the first change at the application"
        );
        let all = effects.tick(&rules, START_MS + 10_000, MAX_HEALTH);
        assert_eq!(all.len(), 5, "every 2 s up to its end at 10 s");
        assert!(!effects.holds(crc(&rules, BLEED)), "it ended");
    }

    /// retail: the same poison takes armor from a scorpion's hit and none from an earth wolf's area
    #[test]
    fn only_an_effect_that_a_hit_gave_takes_armor() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        assert!(effects.add(
            &rules,
            crc(&rules, BLEED),
            Application::plain(MOB),
            START_MS
        ));
        let ticks = effects.tick(&rules, START_MS, MAX_HEALTH);
        let [tick] = ticks.as_slice() else {
            panic!("one tick: {ticks:?}");
        };
        assert_eq!(tick.armor, None);
        assert_eq!(tick.health, -0.015 * MAX_HEALTH, "only the health's share");
    }

    /// retail: a scorpion's ticks are 0.02 of the health and 0.04 of its plain hit 4,853, whatever
    /// the factor of the row that hit
    #[test]
    fn a_mob_s_hit_gives_its_effect_the_plain_hit_and_a_player_s_what_it_dealt() {
        use crate::mobs::mob_entity;
        use crate::world::tests::{CELL_M, table, test_spawn, world_with_spawns};
        const PLAYER: u64 = 41;
        const DEALT: u32 = 7;
        let mut world = world_with_spawns(vec![test_spawn(CELL_M / 2.0)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        let given = |attacker: u64| {
            let effects = world.hit_effects(attacker, (None, Some(&[BLEED.to_owned()])), DEALT);
            effects[0].1.hit_amount
        };
        let plain = world.mob_plain_hit(mob_entity(0)).expect("a mob");
        assert!((plain - f64::from(DEALT)).abs() > 1.0, "{plain}");
        assert_eq!(given(mob_entity(0)), plain);
        assert_eq!(given(PLAYER), f64::from(DEALT));
    }

    #[test]
    fn an_immunity_blocks_and_removes_the_stun() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        let stun = crc(&rules, STUN);
        assert!(effects.add(&rules, stun, hit_by(MOB), START_MS));
        assert!(effects.add(
            &rules,
            crc(&rules, IMMUNE),
            Application::plain(PLAYER),
            START_MS
        ));
        assert!(!effects.holds(stun), "RemoveStatusEffectCategories Stun");
        assert!(
            !effects.add(&rules, stun, hit_by(MOB), START_MS),
            "AntirequisiteEffectCategories"
        );
    }

    #[test]
    fn a_consumable_s_remove_categories_end_the_held_effects_of_them() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        let (food, stun) = (crc(&rules, FOOD), crc(&rules, STUN));
        assert!(effects.add(&rules, food, Application::plain(PLAYER), START_MS));
        assert!(effects.add(&rules, stun, hit_by(MOB), START_MS));
        effects.remove_categories(&rules, &[]);
        assert!(
            effects.holds(food) && effects.holds(stun),
            "no category ends nothing"
        );
        effects.remove_categories(&rules, &["foodutility".to_owned()]);
        assert!(!effects.holds(food), "the food is of FoodUtility");
        assert!(effects.holds(stun), "the stun is not");
    }

    #[test]
    fn stacks_rise_to_the_max_and_applications_go_on() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        let buff = crc(&rules, BUFF);
        for _ in 0..6 {
            effects.add(&rules, buff, Application::plain(PLAYER), START_MS);
        }
        let held = &effects.held[0];
        assert_eq!((held.stacks, held.applications), (3, 6));
        let rule = rules.get(buff).expect("rule");
        assert_eq!(effects.potency(&rules, held, rule), 3.0);
    }

    #[test]
    fn a_withdrawal_lowers_the_applications_and_ends_the_effect_at_none() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        let buff = crc(&rules, BUFF);
        for _ in 0..4 {
            effects.add(&rules, buff, Application::plain(PLAYER), START_MS);
        }
        effects.withdraw(buff, 3);
        assert_eq!(
            effects.applications(buff),
            Some(1),
            "three areas left, one holds it"
        );
        effects.withdraw(buff, 1);
        assert!(!effects.holds(buff), "the last area left");
        effects.add(&rules, buff, Application::plain(PLAYER), START_MS);
        assert_eq!(
            effects.applications(buff),
            Some(1),
            "a new entry counts from 1"
        );
        effects.withdraw(crc(&rules, FOOD), 1);
    }

    #[test]
    fn an_action_takes_one_stack_or_only_its_own_effect_off() {
        const OTHER: u64 = PLAYER + 1;
        let rules = rules();
        let mut effects = StatusEffects::default();
        let buff = crc(&rules, BUFF);
        for _ in 0..2 {
            effects.add(&rules, buff, Application::plain(PLAYER), START_MS);
        }
        effects.take_off(&rules, buff, PLAYER, (true, false), START_MS);
        assert_eq!(effects.held[0].stacks, 1, "one stack off, the effect stays");
        let own = |effects: &StatusEffects| effects.held_view(&rules).effects;
        assert_eq!(own(&effects)[0].1, 1, "a mob's tree reads the stacks");
        effects.take_off(&rules, buff, OTHER, (false, true), START_MS);
        assert!(effects.holds(buff), "another holder's action leaves it");
        effects.take_off(&rules, buff, PLAYER, (true, true), START_MS);
        assert!(!effects.holds(buff), "the last stack off ends it");
        effects.take_off(&rules, buff, PLAYER, (false, false), START_MS);
    }

    #[test]
    fn the_out_of_combat_effect_triples_the_food_and_ends_at_a_hit() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        let food = crc(&rules, FOOD);
        effects.add(&rules, food, Application::plain(PLAYER), START_MS);
        let alone = effects.potency(&rules, &effects.held[0], rules.get(food).expect("food"));
        effects.add(
            &rules,
            crc(&rules, REGEN),
            Application::plain(PLAYER),
            START_MS,
        );
        let with_regen = effects.potency(&rules, &effects.held[0], rules.get(food).expect("food"));
        assert_eq!((alone, with_regen), (1.0, 3.0), "PassiveFoodRegen=2");
        effects.hit_taken(&rules);
        assert!(!effects.holds(crc(&rules, REGEN)));
        assert!(effects.holds(food));
    }

    #[test]
    fn a_consumable_effect_changes_no_vitals_here() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        let application = Application {
            origin: Origin::Consumable,
            ..Application::plain(PLAYER)
        };
        effects.add(&rules, crc(&rules, FOOD), application, START_MS);
        assert!(
            effects
                .tick(&rules, START_MS + 10_000, MAX_HEALTH)
                .is_empty()
        );
    }

    #[test]
    fn a_death_ends_the_effects_that_end_at_death_and_a_new_life_those_of_respawn() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        effects.add(&rules, crc(&rules, BLEED), hit_by(MOB), START_MS);
        effects.add(
            &rules,
            crc(&rules, FOOD),
            Application::plain(PLAYER),
            START_MS,
        );
        effects.set_life(&rules, Life::Dead, START_MS);
        assert!(!effects.holds(crc(&rules, BLEED)));
        assert!(effects.holds(crc(&rules, FOOD)), "no RemoveOnDeath");
        assert!(
            !effects.add(&rules, crc(&rules, BLEED), hit_by(MOB), START_MS),
            "dead"
        );
    }

    #[test]
    fn death_s_door_ends_its_own_effects_and_a_death_the_others() {
        const DOOR: &str = "Hatchet_Berserk";
        const REVIVE: &str = "AI_SirenQueen_Asleep";
        const RESPAWN: &str = "Catacombs_Erosion_OnHitTaken";
        const DEATH: &str = "AI_Rend";
        const STAYS: &str = "ATB_Con_Bonus_50_2_Effect";
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    remove_on_deaths_door: true,
                    remove_on_death: true,
                    ..row(DOOR)
                },
                EffectSourceRow {
                    remove_on_deaths_door_revive: true,
                    ..row(REVIVE)
                },
                EffectSourceRow {
                    remove_on_respawn: true,
                    ..row(RESPAWN)
                },
                EffectSourceRow {
                    remove_on_death: true,
                    ..row(DEATH)
                },
                row(STAYS),
            ],
            ..StatusEffectSource::default()
        });
        let ids = [DOOR, REVIVE, RESPAWN, DEATH, STAYS];
        let add = |effects: &mut StatusEffects, id| {
            effects.add_by_id(&rules, id, PLAIN_POTENCY, PLAYER, START_MS)
        };
        let after = |lives: &[Life]| {
            let mut effects = StatusEffects::default();
            for id in ids {
                assert!(add(&mut effects, id));
            }
            for life in lives {
                effects.set_life(&rules, *life, START_MS);
            }
            ids.map(|id| effects.holds(crc(&rules, id)))
        };
        assert_eq!(after(&[Life::DeathsDoor]), [false, true, true, true, true]);
        assert_eq!(
            after(&[Life::DeathsDoor, Life::Alive]),
            [false, false, true, true, true],
            "a revive is no respawn"
        );
        assert_eq!(
            after(&[Life::DeathsDoor, Life::Dead]),
            [false, true, true, false, true]
        );
        assert_eq!(
            after(&[Life::DeathsDoor, Life::Dead, Life::Alive]),
            [false, true, false, false, true]
        );
        // retail: the chest perk's effect comes back at the door, 54 ms after it ended
        let mut downed = StatusEffects::default();
        downed.set_life(&rules, Life::DeathsDoor, START_MS);
        assert!(add(&mut downed, DOOR));
        downed.set_life(&rules, Life::Dead, START_MS);
        assert!(!add(&mut downed, DOOR), "dead");
    }

    #[test]
    fn the_equip_load_shortens_a_stun_by_its_duration_mod() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        effects.add(
            &rules,
            crc(&rules, LOAD),
            Application::plain(PLAYER),
            START_MS,
        );
        effects.add(&rules, crc(&rules, STUN), hit_by(MOB), START_MS);
        let stun = &effects.held[effects.index(crc(&rules, STUN)).expect("stun")];
        assert_eq!(stun.ends_ms, Some(START_MS + 1_600), "2 s x (1 - 0.2)");
    }

    /// The flail's disease payment comes 1 s after the hit, also under the warhammer's debuff cut.
    #[test]
    fn a_debuff_cut_does_not_take_a_one_payment_effect_away() {
        const DISEASE: &str = "Status_Conqueror_Flail_DiseaseConsumption";
        const CUT: &str = "Warhammer_Pass_DebuffShorten";
        const SHARE: f64 = -0.3;
        const PAID_MS: u64 = 1_000;
        const CUT_MS: u64 = 750;
        const LATER_MS: u64 = 5_000;
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                EffectSourceRow {
                    base_duration_s: Some(0.0),
                    duration_max_s: Some(1.0),
                    delay_s: Some(1.0),
                    tick_s: Some(1.0),
                    hit_share: Some(SHARE),
                    categories: Some("Debuff".to_owned()),
                    ..row(DISEASE)
                },
                EffectSourceRow {
                    base_duration_s: Some(-1.0),
                    duration_mods: Some("Debuff=-0.25".to_owned()),
                    ..row(CUT)
                },
            ],
            ..StatusEffectSource::default()
        });
        let mut held = StatusEffects::default();
        held.add(
            &rules,
            crc(&rules, CUT),
            Application::plain(PLAYER),
            START_MS,
        );
        held.add(&rules, crc(&rules, DISEASE), hit_by(PLAYER), START_MS);
        // nor does a passive that shortens the time left
        let every = EffectMatch::Categories(vec!["debuff".to_owned()]);
        held.change_time(&rules, (&every, None), -0.5, START_MS);
        held.lengthen(&rules, &every, -CUT_MS.cast_signed(), START_MS);
        let mut paid_after = |ms: u64| -> Vec<f64> {
            held.tick(&rules, START_MS + ms, MAX_HEALTH)
                .iter()
                .map(|tick| tick.health)
                .collect()
        };
        assert_eq!(paid_after(CUT_MS), [] as [f64; 0], "not yet");
        assert_eq!(paid_after(PAID_MS), [SHARE * HIT]);
        assert_eq!(paid_after(LATER_MS), [] as [f64; 0], "one payment");
        assert!(held.index(crc(&rules, DISEASE)).is_none(), "gone");
    }

    /// Retail own bodies (component 44 of open world ledgers): every own state carries the
    /// territory's running lifestyle buffs in full, empty where none runs, with the state's
    /// version; outside every territory the group is not sent.
    #[test]
    fn the_owner_state_carries_the_territory_s_lifestyle_buffs() {
        const CHEFS_PASSION: u32 = 0xc36a_43b4;
        const ENDS_NS: u64 = 0x18d4_731c_5867_a230;
        let rules = rules();
        let mut effects = StatusEffects::default();
        let clock = EffectClock {
            spawned_ms: Some(START_MS),
        };
        let mut version = 0;
        let territory_of = |effects: &mut StatusEffects, version: &mut u64| {
            effects.refresh_state(&rules, version, clock);
            let member = effects.take_member(false)?;
            let MemberState::StatusEffects(state) = member.state else {
                panic!("status effects member");
            };
            Some(state.territory)
        };
        assert_eq!(
            territory_of(&mut effects, &mut version),
            Some(None),
            "no territory"
        );
        effects.set_territory_effects(Some(vec![(CHEFS_PASSION, ENDS_NS)]));
        assert_eq!(
            territory_of(&mut effects, &mut version),
            Some(Some(KeyedList::full(2, vec![(CHEFS_PASSION, ENDS_NS)])))
        );
        effects.set_territory_effects(Some(vec![(CHEFS_PASSION, ENDS_NS)]));
        assert_eq!(territory_of(&mut effects, &mut version), None, "no change");
        effects.set_territory_effects(Some(Vec::new()));
        assert_eq!(
            territory_of(&mut effects, &mut version),
            Some(Some(KeyedList::full(3, Vec::new()))),
            "the buff ended: an empty map"
        );
    }

    /// Retail captures, build 25810808: a mob's card shows the effects whose row has something for
    /// other players, the lightweight `Dungeon_SunTurretAlert` too, and never
    /// `AI_Elite_Unbreakable_Grit_Buff`. A player's effects keep the lightweight rule.
    #[test]
    fn a_mob_shows_the_effects_with_a_look_and_a_player_the_heavy_ones() {
        const GRIT: &str = "AI_Elite_Unbreakable_Grit_Buff";
        const DAMAGE: &str = "AI_Damage_Buff";
        const ALERT: &str = "Dungeon_SunTurretAlert";
        let endless = |id: &str, shown_to_others, lightweight| EffectSourceRow {
            base_duration_s: Some(-1.0),
            shown_to_others,
            lightweight,
            ..row(id)
        };
        let rules = StatusEffectRules::build(StatusEffectSource {
            effects: vec![
                endless(GRIT, false, false),
                endless(DAMAGE, true, false),
                endless(ALERT, true, true),
            ],
            damage_types: Vec::new(),
            ..StatusEffectSource::default()
        });
        let mut held = StatusEffects::default();
        for id in [GRIT, DAMAGE, ALERT] {
            assert!(held.add(&rules, crc(&rules, id), Application::plain(MOB), START_MS));
        }
        let keys = |ids: &[&str]| {
            let mut keys: Vec<u16> = ids
                .iter()
                .map(|id| rules.by_id(id).expect("rule").key)
                .collect();
            keys.sort_unstable();
            keys
        };
        let shown = |entries: Vec<(u16, RemoteEffect)>| -> Vec<u16> {
            entries.into_iter().map(|(key, _)| key).collect()
        };
        assert_eq!(
            shown(held.mob_remote_entries(&rules)),
            keys(&[DAMAGE, ALERT])
        );
        assert_eq!(shown(held.remote_entries(&rules)), keys(&[GRIT, DAMAGE]));
    }

    #[test]
    fn the_owner_state_puts_predicted_timers_in_ticks_and_others_in_unix_ns() {
        let rules = rules();
        let mut effects = StatusEffects::default();
        let clock = EffectClock {
            spawned_ms: Some(START_MS),
        };
        effects.add(
            &rules,
            crc(&rules, LOAD),
            Application::plain(PLAYER),
            START_MS,
        );
        let mut version = 0;
        effects.refresh_state(&rules, &mut version, clock);
        let member = effects.take_member(false).expect("due");
        let MemberState::StatusEffects(state) = member.state else {
            panic!("status effects member");
        };
        assert_eq!(
            state.local, None,
            "only the lightweight map, as retail at the spawn"
        );
        assert_eq!(
            state.lightweight,
            Some(EffectMap::full(
                1,
                vec![(rules.by_id(LOAD).expect("load").key, 65_507)]
            )),
            "retail: tick 1 less 30"
        );
        effects.add(
            &rules,
            crc(&rules, SPRINT),
            Application::plain(PLAYER),
            START_MS + 1_000,
        );
        effects.add(&rules, crc(&rules, BLEED), hit_by(MOB), START_MS + 1_000);
        effects.refresh_state(&rules, &mut version, clock);
        let MemberState::StatusEffects(state) = effects.take_member(false).expect("due").state
        else {
            panic!("status effects member");
        };
        let Some(EffectMap::Full(lightweight)) = state.lightweight else {
            panic!("lightweight map");
        };
        let sprint_key = rules.by_id(SPRINT).expect("sprint").key;
        assert!(
            lightweight.elements.contains(&(
                sprint_key,
                SPAWN_TICK + 1_850 * TICKS_PER_SECOND / MS_PER_SECOND
            )),
            "the end tick"
        );
        let Some(EffectMap::Full(local)) = state.local else {
            panic!("local map");
        };
        assert_eq!(local.elements.len(), 1);
        assert_eq!(local.elements[0].1.end_unix_ns, unix_ns(START_MS + 11_000));
        assert!(effects.take_member(false).is_none(), "sent once");
        assert!(
            effects.take_member(true).is_some(),
            "again with the first card"
        );
    }

    #[test]
    fn an_effect_by_its_id_is_held_and_an_unknown_id_is_not() {
        const MUTATION_POTENCY: f64 = 2.0;
        const SOURCE: u64 = 7;
        let rules = rules();
        let mut effects = StatusEffects::default();
        assert!(effects.add_by_id(&rules, BLEED, MUTATION_POTENCY, SOURCE, 0));
        assert!(effects.holds(crc(&rules, BLEED)));
        assert!(!effects.add_by_id(&rules, "NotAnEffect", MUTATION_POTENCY, SOURCE, 0));
    }

    /// Retail `newchar-retail-2026-09-18`: `Status_OutOfCombat_PassiveRegen` came at 806.419 s,
    /// healed 40 at 807.435 s and filled the health at 808.436 s, and was gone at 808.469 s; no
    /// 4298 came for its heals. The effect is the global list's `OutOfCombat_PassiveRegen`
    /// action's (`playeractions_global`, build 25810808): the script runner applies it at the
    /// hurt player's record and takes it off at the first record with the health full.
    #[test]
    fn the_out_of_combat_regen_ends_at_the_max_health_and_sends_no_heal_number() {
        use std::sync::Arc;

        use nw_messages::LookDir;

        use crate::world::tests::{
            NOW, camera_record, connection, join, messages_to, runner_world, standing,
        };

        /// Its heal (`Health` 40).
        const REGEN_HEAL: u32 = 40;
        /// Less than two of its heals.
        const HURT: u32 = 50;
        /// The tick after the heal that fills the health.
        const NEXT_TICK_MS: u64 = 33;
        /// The counter of the record before the first one.
        const RECORDS_FROM: u16 = 40;
        let mut world = runner_world();
        Arc::make_mut(&mut world.content).status_effects = rules();
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        let client = connection(PLAYER);
        let body = world
            .world
            .get::<crate::world::Body>(entity)
            .expect("body")
            .motion
            .position();
        let view = LookDir {
            yaw: 0.0,
            pitch: 0.0,
        };
        let regen = crc(&world.content.status_effects, REGEN);
        let max = {
            let mut vitals = world.world.get_mut::<Vitals>(entity).expect("vitals");
            vitals.health.take(HURT);
            vitals.health.max()
        };
        let mut counter = RECORDS_FROM;
        let mut state = |world: &mut SimWorld, at_ms: u64| {
            counter += 1;
            world.server_ms = at_ms;
            let record = camera_record(counter, body, view, [0.0; 2], &standing(), &standing());
            let _ = world.move_from_input(&client, &[record], NOW);
            world.tick_status_effects(NOW);
            let health = world.world.get::<Vitals>(entity).expect("vitals").health;
            let holds = world
                .world
                .get::<Player>(entity)
                .expect("player")
                .status_effects
                .holds(regen);
            (health.current(), holds)
        };
        let _ = world.take_messages();
        assert_eq!(state(&mut world, START_MS), (max - HURT, true), "hurt");
        assert_eq!(
            state(&mut world, START_MS + MS_PER_SECOND),
            (max - HURT + REGEN_HEAL, true),
            "its first heal a second later"
        );
        assert_eq!(
            state(&mut world, START_MS + 2 * MS_PER_SECOND),
            (max, true),
            "the heal that fills the health"
        );
        assert_eq!(
            state(&mut world, START_MS + 2 * MS_PER_SECOND + NEXT_TICK_MS),
            (max, false),
            "gone at the next record"
        );
        assert!(
            !messages_to(&world.take_messages(), PLAYER)
                .iter()
                .any(|message| matches!(message, ServerMessage::OnHealed(_))),
            "no heal number"
        );
    }
}
