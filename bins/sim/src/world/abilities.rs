// SPDX-License-Identifier: AGPL-3.0-or-later
//! Weapon abilities: the ability state of a player (abilities design note, ability-use-wire
//! note). The player's script ([`super::script_step`]) runs on each input record, the ability
//! keys' included. What it asks of the ability state (cooldowns, mana, the abilities that start
//! and end) goes through [`AbilityRun::apply_script`], and the world carries out the events left
//! once a tick ([`SimWorld::tick_abilities`]).
//!
//! Observed (general-other-01): the cooldown change (2932 `cdmapN`, N the pressed key) and the
//! mana spend go out in one bundle; mana comes back at 3.259 per second in steps every 50 ms,
//! with no pause after a spend. Inferred: the cooldown starts when its action starts (retail
//! sends it at the cast, 160 to 935 ms after the press).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bevy_ecs::entity::Entity;
use nw_bus::{ConnectionRef, PlayerAbilityCooldown};
use nw_common::logging::PLAY_TARGET;
use nw_content::attribute_bonuses::AbilityStats;
use nw_content::character_points::FOCUS;
use nw_content::combat::CombatData;
use nw_content::passive_abilities::Trigger;
use nw_content::player_abilities::{SpellProjectile, SpellRow};
use nw_content::player_items::ComboRule;
use nw_content::shot_entities::ShotSource;
use nw_content::status_effects::{RowKey, StatusEffectRules};
use nw_formats::mannequin::CastKind;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::paperdoll::slot;
use nw_messages::player_components::{CHARGE_COMPONENT, CHARGE_TYPE_INDEX, ComboPointsChange};
use nw_messages::time_synch::NS_PER_MS;
use nw_messages::{AbilityCooldown, BundleMember, LookDir, MemberState, ServerMessage};
use nw_sim_core::slayer_script::components::{
    AbilityEnd, ComponentTables, MappedAbility, PlayerCooldowns,
};
use nw_sim_core::slayer_script::steps::{StepAction, StepEvent};
use nw_sim_core::{Ground, Position, weapon_damage_scale};

use super::ability_instances::AbilityInstances;
use super::attack::Aim;
use super::gear::Gear;
use super::hit_shape::PLAYER_CAPSULE;
use super::points::Attributes;
use super::progression::Masteries;
use super::projectile::{
    AimLine, Shot, ShotEnd, ShotHit, first_on_line, flight_ms, look_meets_level,
};
use super::spell_areas::{AreaHolder, SpellArea};
use super::status_effects::{Application, CastOf, SpellGiver, StatusEffects};
use super::{Player, SimWorld};
use crate::combat::{AttackOutcome, AttackRefusal};
use crate::mobs::Capsule;
use crate::player_content::PlayerContent;

/// Mana back per second at Focus 250 (Observed, general-other-01 and target-lock-test).
const RETAIL_MANA_REGEN_PER_S: f32 = 3.259;
/// The `ManaRate` share that Focus 250 holds: `Foc_Bonus_100_1` (0.2).
const RETAIL_MANA_RATE_SHARE: f32 = 0.2;
/// Mana back per second without a `ManaRate` share: the retail rate less its share (Inferred:
/// `ManaBaseRegenRate` is 2, the rule that gives the rest is Unknown).
pub(super) const MANA_REGEN_PER_S: f32 = RETAIL_MANA_REGEN_PER_S / (1.0 + RETAIL_MANA_RATE_SHARE);
/// `VitalsBaseData` row `Player`: `ManaBaseMax`.
pub(super) const MANA_MAX: f32 = 100.0;
/// Retail sends the mana every 50 ms while it changes (Observed).
const MANA_STEP_MS: u64 = 50;
/// The wait before mana comes back after it hit 0: `VitalsBaseData` row `Player`,
/// `ManaRegenDelayOnEmpty` 2 s (its `ManaRegenDelay` is 0).
const MANA_REGEN_DELAY_ON_EMPTY_MS: u64 = 2_000;
/// Milliseconds per second.
const MS_PER_S: f32 = 1_000.0;
/// Microseconds per millisecond.
const US_PER_MS: u64 = 1_000;
/// The end and the start of a cooldown that does not run, in a whole cooldown map (Observed:
/// every entry of retail's login maps is `(1, 1)`).
const NO_COOLDOWN_US: u64 = 1;

/// Status effects an ability or an action list puts on a player are of this potency (the
/// data's own).
pub(super) const OWN_EFFECT_POTENCY: f64 = 1.0;
/// The multiple of a heal that its healer does not scale.
const PLAIN_HEAL_SCALING: f64 = 1.0;
/// `TargetTypes` that take enemies, and those that take friends.
pub(super) const ENEMY_TARGETS: [&str; 2] = ["Enemy", "All"];
pub(super) const FRIEND_TARGETS: [&str; 4] = ["Friend", SELF_TARGET, GROUP_TARGET, "All"];
/// The `TargetTypes` of a spell on its caster only.
pub(super) const SELF_TARGET: &str = "Self";
/// The `TargetTypes` of a spell on its caster and the caster's group (Splash of Light,
/// `Spell_Ability_Lifestaff_SplashofLight`, the only such row).
pub(super) const GROUP_TARGET: &str = "Group";

/// The end of an endless cooldown (`SetCooldownTimer IndefiniteCooldown`) on either clock: the
/// end the client's `IsInfinite` test asks for ([`CooldownTest::holds`]).
const ENDLESS_END: u64 = nw_db::ENDLESS_COOLDOWN_END_US;

/// A running cooldown.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cooldown {
    /// CRC-32 of the lowercase ability id.
    ability: u32,
    /// When it ends.
    end_ms: u64,
    /// The key (0, 1 or 2) of the press that started it.
    key: usize,
    /// When it started on the client's clock (µs since 2000-01-01).
    start_us: u64,
    /// When it ends on the client's clock (µs since 2000-01-01).
    end_us: u64,
}

/// What the world must do for a player's abilities ([`AbilityRun::apply_script`]), in the order
/// the script asked for it.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum AbilityEvent {
    /// An action that started performs the ability whose lowercase id has CRC-32 `ability`
    /// (`PerformActiveAbility`): the `OnPerform` abilities of its player's curse effects and its
    /// held passives' `Performed` triggers fire ([`SimWorld::ability_performed`],
    /// [`SimWorld::performed_passives`]).
    Performed {
        /// CRC-32 of the lowercase ability id.
        ability: u32,
    },
    /// The action that performed ability `ability` stopped, and no transition clip of it handed
    /// it on to the action it asked for: the held passives' `AfterPerformed` triggers fire.
    AfterPerformed {
        /// CRC-32 of the lowercase ability id.
        ability: u32,
    },
}

/// One input record of a player as its ability state reads it ([`AbilityRun::apply_script`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct AbilityRecord {
    /// The player's number.
    pub(super) player: u64,
    /// What the player's abilities that are on add to its mana and cooldowns.
    pub(super) stats: AbilityStats,
    /// Its own state number ([`super::members::own_state_counter`]).
    pub(super) counter: u16,
    /// The sim time it came at, ms.
    pub(super) now_ms: u64,
    /// Its time on the client's clock, ms: as sim time and as server time (ms since 2000-01-01).
    pub(super) clock_ms: (u64, u64),
}

/// The most heart rune charge, in points: a point is a percent of the client's `chrgPcnt` (the
/// rune list tests `IfChargeAmount Equal 100`, a full charge).
pub(super) const MAX_CHARGE: f32 = 100.0;

/// The most charge of one gain: `javelin.heartgem-max-charge-per-gain`, the client's own value
/// (`FUN_14616d7b0`), which no config layer of ours sets.
const MOST_CHARGE_PER_GAIN: f32 = 6.0;

/// A player's heart rune charge (`MB::ChargeComponentReplicatedState`, own component 48): the
/// damage rows' `AttackRuneCharge` and `HitRuneCharge` points fill it (Observed: player attack
/// rows hold 0.3 to 2 points a hit, mob rows 0.1625 for the player they hit, and retail's own
/// `chrgPcnt` rose 1 to 4 a step in a fight), and a rune action's `ConsumeCharge` takes it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct RuneCharge {
    points: f32,
    /// The whole percent the client has; `None` before the first send.
    sent: Option<u8>,
    /// The drain that runs.
    drain: Option<ChargeDrain>,
}

/// A drain of the charge: the beast form's, which starts with the form (`FUN_141b26120`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct ChargeDrain {
    /// Points it takes in a second.
    per_s: f32,
    /// Points that may still come back while it runs.
    regains: f32,
    /// When it last took some.
    drained_ms: u64,
}

impl RuneCharge {
    /// Starts to drain the share `share_per_s` of the most a second from `now_ms` on, and lets
    /// the share `regained_share` come back until it ends. A drain that runs goes on
    /// (`FUN_1467daa30`).
    pub(super) fn start_drain(&mut self, share_per_s: f32, regained_share: f32, now_ms: u64) {
        self.drain.get_or_insert(ChargeDrain {
            per_s: share_per_s * MAX_CHARGE,
            regains: regained_share * MAX_CHARGE,
            drained_ms: now_ms,
        });
    }

    /// Whether a drain runs.
    pub(super) const fn drains(&self) -> bool {
        self.drain.is_some()
    }

    /// Drains up to `now_ms`; the drain ends with the charge (`FUN_1468970f0`).
    pub(super) fn step(&mut self, now_ms: u64) {
        let Some(drain) = &mut self.drain else {
            return;
        };
        let gone = Duration::from_millis(now_ms.saturating_sub(drain.drained_ms));
        drain.drained_ms = now_ms;
        let lost = drain.per_s * gone.as_secs_f32();
        self.add(-lost);
        if self.points <= 0.0 {
            self.drain = None;
        }
    }

    /// The charge now, points.
    pub(super) const fn points(&self) -> f32 {
        self.points
    }

    /// Adds `points` (a hit's rune charge), up to the most of one gain and of the charge; while
    /// a drain runs, no more than it lets come back (`FUN_146836050`).
    pub(super) fn gain(&mut self, points: f32) {
        let mut points = points.min(MOST_CHARGE_PER_GAIN);
        if let Some(drain) = &mut self.drain {
            points = points.min(drain.regains).min(MAX_CHARGE - self.points);
            drain.regains -= points.max(0.0);
        }
        if points > 0.0 {
            self.add(points);
        }
    }

    /// Changes the charge by `points`, between none and the most.
    pub(super) fn add(&mut self, points: f32) {
        self.points = (self.points + points).clamp(0.0, MAX_CHARGE);
    }

    /// The whole percent to send when it changed since the last send.
    pub(super) fn take_change(&mut self) -> Option<u8> {
        // The charge is clamped to 0 ..= 100.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a percent from 0 to 100"
        )]
        let percent = self.points.floor() as u8;
        (self.sent != Some(percent)).then(|| {
            self.sent = Some(percent);
            percent
        })
    }
}

/// The own charge state of `percent` (`chrgPcnt`; the own card's is `01 01 00`).
pub(super) fn charge_member(percent: u8) -> BundleMember {
    BundleMember {
        component: CHARGE_COMPONENT,
        state: MemberState::Recorded {
            class: CHARGE_TYPE_INDEX,
            body: vec![CHARGE_SLOT, CHARGE_CHILD, percent],
        },
    }
}

/// The combo points of a player: the script gives them at the hits of the drawn weapon, and
/// they clear a time after the last one ([`ComboRule`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct ComboPoints {
    now: ComboState,
    /// What the client has. The card has none of each.
    sent: ComboState,
    /// How long the points of the drawn weapon stay, ms.
    clear_ms: u64,
}

/// The points, the most, and the server time they clear.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ComboState {
    points: f32,
    most: u32,
    clears_ms: Option<u64>,
}

impl ComboPoints {
    /// The whole points.
    pub(super) fn whole(&self) -> u32 {
        // A few points, never below 0.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let whole = self.now.points as u32;
        whole
    }

    /// Adds `points` at server time `server_ms`, between none and the most; `restarts` starts
    /// the time they stay again (`FUN_143bb9ee0`).
    pub(super) fn add(&mut self, points: f32, restarts: bool, server_ms: u64) {
        // A few points.
        #[allow(clippy::cast_precision_loss)]
        let most = self.now.most as f32;
        self.now.points = (self.now.points + points).clamp(0.0, most);
        if self.now.points == 0.0 {
            self.now.clears_ms = None;
        } else if restarts {
            self.now.clears_ms = Some(server_ms + self.clear_ms);
        }
    }

    /// The drawn weapon gives the points of `rule`, and those whose time is over at `server_ms`
    /// clear. Gives what the client does not have yet. Observed (`WEAPON-CODEX` and a dagger
    /// capture): the most goes out as the daggers come out, and 0 as they go away.
    pub(super) fn step(
        &mut self,
        rule: Option<ComboRule>,
        server_ms: u64,
    ) -> Option<ComboPointsChange> {
        let rule = rule.unwrap_or(ComboRule {
            most: 0,
            clear_ms: 0,
        });
        self.clear_ms = rule.clear_ms;
        if rule.most != self.now.most || self.now.clears_ms.is_some_and(|at| at <= server_ms) {
            self.now = ComboState {
                most: rule.most,
                ..ComboState::default()
            };
        }
        let (now, sent) = (self.now, self.sent);
        self.sent = now;
        (now != sent).then(|| ComboPointsChange {
            points: (now.points != sent.points).then_some(now.points),
            most: (now.most != sent.most).then_some(now.most),
            clears_ns: (now.clears_ms != sent.clears_ms)
                .then(|| now.clears_ms.unwrap_or_default() * NS_PER_MS),
        })
    }
}

/// The slot byte of a charge state: slot 0.
const CHARGE_SLOT: u8 = 0x01;
/// The child mask of a charge state: child 0, `chrgPcnt`.
const CHARGE_CHILD: u8 = 0x01;

/// A player's mana.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Mana {
    /// Now.
    pub current: f32,
    /// Its max.
    pub max: f32,
    /// The value the client has; `None` before the first send.
    sent: Option<f32>,
    /// The time of its last regen step.
    regen_ms: Option<u64>,
    /// The time a regen step first found it empty; `None` while it holds mana.
    empty_ms: Option<u64>,
    /// Mana back per second.
    regen_per_s: f32,
    /// The script's stops of the regen that run ([`Mana::script_regen`]).
    regen_stops: i32,
}

impl Default for Mana {
    fn default() -> Self {
        Self {
            current: MANA_MAX,
            max: MANA_MAX,
            sent: None,
            regen_ms: None,
            empty_ms: None,
            regen_per_s: MANA_REGEN_PER_S,
            regen_stops: 0,
        }
    }
}

impl Mana {
    /// Sets the max and the regen to the shares of `stats` (`MaxMana`, `ManaRate`) of the base;
    /// the mana above a lower max is gone.
    fn set_stats(&mut self, stats: AbilityStats) {
        // Shares of a few tenths.
        #[allow(clippy::cast_possible_truncation)]
        let (max_share, rate_share) = (stats.max_mana as f32, stats.mana_rate as f32);
        self.max = MANA_MAX * (1.0 + max_share);
        self.regen_per_s = MANA_REGEN_PER_S * (1.0 + rate_share);
        self.current = self.current.min(self.max);
    }

    /// Gives back mana for the steps of [`MANA_STEP_MS`] since the last one, up to the max; an
    /// empty mana waits [`MANA_REGEN_DELAY_ON_EMPTY_MS`] first, and none comes back while a stop
    /// of the script runs.
    fn regen(&mut self, now_ms: u64) {
        if self.regen_stops > 0 {
            self.regen_ms = Some(now_ms);
            return;
        }
        if self.current <= 0.0 {
            let refill_ms = *self.empty_ms.get_or_insert(now_ms) + MANA_REGEN_DELAY_ON_EMPTY_MS;
            if now_ms < refill_ms {
                self.regen_ms = Some(refill_ms);
                return;
            }
        }
        let from = *self.regen_ms.get_or_insert(now_ms);
        let steps = now_ms.saturating_sub(from) / MANA_STEP_MS;
        if steps == 0 {
            return;
        }
        self.regen_ms = Some(from + steps * MANA_STEP_MS);
        // A count of 50 ms steps is small.
        #[allow(clippy::cast_precision_loss)]
        let back = self.regen_per_s * (steps * MANA_STEP_MS) as f32 / MS_PER_S;
        self.current = (self.current + back).min(self.max);
        self.empty_ms = None;
    }

    /// The script ends one of its stops of the regen (`runs`) or adds one: the component counts
    /// them (`0x14692bf50`), and the regen goes on while the count is under 1.
    fn script_regen(&mut self, runs: bool) {
        self.regen_stops += if runs { -1 } else { 1 };
    }

    /// The script that stopped the regen is gone, and its stops with it.
    pub(super) const fn drop_script_stops(&mut self) {
        self.regen_stops = 0;
    }

    /// Sets the mana a saved player had, from 0 to the max (a login).
    pub(super) fn restore(&mut self, current: f32) {
        self.current = current.clamp(0.0, self.max);
    }

    /// Gives `amount` of mana (below 0: takes it), from 0 to the max.
    pub(super) fn add(&mut self, amount: f32) {
        self.current = (self.current + amount).clamp(0.0, self.max);
    }

    /// The mana to send when it changed since the last send.
    pub fn take_change(&mut self) -> Option<f32> {
        (self.sent != Some(self.current)).then(|| {
            self.sent = Some(self.current);
            self.current
        })
    }
}

/// An ability a player holds (its `AbilityID`), with the potency of that copy of it: the numbers
/// of the ability are of it ([`nw_content::perk_effects`]).
pub(super) type HeldAbility<'a> = (&'a str, f64);

/// The potency of an ability no perk gives.
pub(super) const PLAIN_ABILITY: f64 = 1.0;

/// The abilities player `player` holds now: the points it spent in its weapon masteries (each an
/// `AbilityID`), the abilities of its worn perks and the threshold abilities of its attributes
/// (food adds its points).
/// The parts are the player's fields, so a caller may hold others of them.
pub(super) fn held_abilities<'a>(
    (masteries, gear, attributes, effects): (
        &'a Masteries,
        Option<&'a Gear>,
        &Attributes,
        &StatusEffects,
    ),
    content: &'a PlayerContent,
) -> Vec<HeldAbility<'a>> {
    let rules = &content.status_effects;
    // An attribute id is its place in `ATTRIBUTE_NAMES`.
    let of_attributes = content.attribute_bonuses.abilities(|attribute| {
        attributes
            .value(&content.progression.points, attribute)
            .saturating_add(effects.attribute_bonus(rules, attribute as usize))
    });
    let perks = &content.perk_effects;
    let of_perks = gear
        .into_iter()
        .flat_map(Gear::worn_perks)
        .flat_map(|(perk, gear_score)| {
            let potency = perks.ability_potency(perk, gear_score);
            perks
                .abilities_of(perk)
                .iter()
                .map(move |ability| (ability.as_str(), potency))
        });
    masteries
        .spent_points()
        .chain(of_attributes)
        .map(|ability| (ability, PLAIN_ABILITY))
        .chain(of_perks)
        .collect()
}

/// The markers of a player's running fragments that hold its body's moves, after one record
/// ([`super::script_step`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct MoveMarkers {
    /// A fragment shows the ability's aim view (`AimDownSightsAbility`).
    pub(super) aiming: bool,
    /// A fragment holds the body's moves in the strafe (`ForceStrafeNav`).
    pub(super) strafing: bool,
    /// A fragment holds the walk (`ForceWalk`).
    pub(super) force_walking: bool,
}

/// The ability state of one player.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct AbilityRun {
    /// The running cooldowns.
    cooldowns: Vec<Cooldown>,
    /// The cooldowns started since the last send, with the key of their press.
    cooldown_changes: Vec<(usize, AbilityCooldown)>,
    /// The free uses taken of each ability's cooldown since it last counted from 0
    /// (`NumFreeCooldownsPerUse`), by the CRC-32 of its lowercase id.
    free_uses_taken: BTreeMap<u32, u32>,
    /// The shares its passives add to one ability's cooldown each, by the CRC-32 of its
    /// lowercase id.
    cooldown_cuts: Vec<(u32, f64)>,
    /// The move markers of the running fragments after the newest record.
    markers: MoveMarkers,
    /// What the world must do, until the next tick takes it ([`AbilityRun::take_events`]).
    events: Vec<AbilityEvent>,
    /// The newest input record read: its own state number and the sim time its message came
    /// at ([`AbilityRecord`]). The time of an older record of that message counts back from it
    /// ([`AbilityRun::record_ms`]).
    newest_record: Option<(u16, u64)>,
    /// The mana.
    pub mana: Mana,
    /// The shares its passives add to its mana costs, each with the costs it is for (CRC-32 of
    /// the lowercase id; none: all; [`super::standing`]).
    mana_shares: Vec<(Vec<u32>, f64)>,
    /// The heart rune charge.
    pub charge: RuneCharge,
    /// The placed ability instances that are in the world ([`AbilityInstances`]).
    pub instances: AbilityInstances,
}

impl AbilityRun {
    /// What the world must do since the last call, in order.
    pub(super) fn take_events(&mut self) -> Vec<AbilityEvent> {
        std::mem::take(&mut self.events)
    }

    /// The cooldowns it holds: the CRC-32 of each lowercase ability id and the end, ms.
    pub(super) fn running_cooldowns(&self) -> Vec<(u32, u64)> {
        self.cooldowns
            .iter()
            .map(|cooldown| (cooldown.ability, cooldown.end_ms))
            .collect()
    }

    /// Its mana costs change by `shares` from now on.
    pub(super) fn set_mana_shares(&mut self, shares: Vec<(Vec<u32>, f64)>) {
        self.mana_shares = shares;
    }

    /// The multiple of mana cost `cost` (CRC-32 of the lowercase id).
    fn mana_scale(&self, cost: u32) -> f32 {
        let share: f64 = self
            .mana_shares
            .iter()
            .filter(|(costs, _)| costs.is_empty() || costs.contains(&cost))
            .map(|(_, share)| share)
            .sum();
        // A share of a few tenths.
        (1.0 + share).max(0.0) as f32
    }

    /// Sets the shares of one ability's cooldown each, for the cooldowns that start from here.
    pub(super) fn set_cooldown_cuts(&mut self, cuts: Vec<(u32, f64)>) {
        self.cooldown_cuts = cuts;
    }

    /// Takes the move markers of the running fragments after a record ([`MoveMarkers`]).
    pub(super) const fn set_markers(&mut self, markers: MoveMarkers) {
        self.markers = markers;
    }

    /// Starts the cooldown of `ability` for the press key `key`, `time_ms` long (`None`: no end),
    /// at `now_ms` and `server_ms`.
    fn begin_cooldown(
        &mut self,
        (ability, key): (u32, usize),
        time_ms: Option<u64>,
        (now_ms, server_ms): (u64, u64),
    ) {
        self.cooldowns
            .retain(|cooldown| cooldown.ability != ability && cooldown.end_ms > now_ms);
        let start_us = server_ms.saturating_mul(US_PER_MS);
        let (end_ms, end_us) = time_ms.map_or((ENDLESS_END, ENDLESS_END), |time_ms| {
            (now_ms + time_ms, start_us + time_ms * US_PER_MS)
        });
        self.cooldowns.push(Cooldown {
            ability,
            end_ms,
            key,
            start_us,
            end_us,
        });
        self.cooldown_changes.push((
            key,
            AbilityCooldown {
                ability,
                end_us,
                start_us,
            },
        ));
    }

    /// Takes in what the player's script asked for in input record `record` that changes the
    /// player's own ability state, in order: mana, cooldowns, free uses and the abilities that
    /// start and end. `mapped` are the abilities on the keys of its weapons and `tables` the
    /// costs and times. Gives back, in order, the events the world must do.
    pub(super) fn apply_script(
        &mut self,
        events: Vec<StepEvent>,
        (mapped, tables): (&[MappedAbility], &ComponentTables),
        record: &AbilityRecord,
    ) -> Vec<StepEvent> {
        self.newest_record = Some((record.counter, record.now_ms));
        let mut others = Vec::new();
        for event in events {
            match event.action {
                StepAction::PayMana { cost, .. } => {
                    if let Some(points) = tables.mana_costs.get(&cost) {
                        self.mana.add(-points * self.mana_scale(cost));
                    }
                }
                StepAction::ManaRegen(runs) => self.mana.script_regen(runs),
                StepAction::Cooldown { ability, endless } => {
                    self.start_script_cooldown((ability, endless), (mapped, tables), record);
                }
                StepAction::CooldownReady(ready) => {
                    self.ready_where(|ability| ability == ready, record.clock_ms);
                }
                StepAction::GainCharge(points) => self.charge.gain(points),
                StepAction::TakeFreeUse(ability) => {
                    *self.free_uses_taken.entry(ability).or_default() += 1;
                }
                StepAction::FreeUsesBack(ability) => {
                    self.free_uses_taken.remove(&ability);
                }
                StepAction::AbilityStarts(ability) => {
                    self.events.push(AbilityEvent::Performed { ability });
                }
                StepAction::AbilityEnds(ability) => {
                    self.events.push(AbilityEvent::AfterPerformed { ability });
                }
                _ => others.push(event),
            }
        }
        others
    }

    /// Starts the cooldown the script asked for: the table time of `ability` times 1 plus the
    /// `CooldownTimer` share of the record's stats, or no end when `endless`. The script asks for
    /// abilities on a key only ([`nw_sim_core::slayer_script::components::PlayerCooldowns`]).
    fn start_script_cooldown(
        &mut self,
        (ability, endless): (u32, bool),
        (mapped, tables): (&[MappedAbility], &ComponentTables),
        record: &AbilityRecord,
    ) {
        let on_key = |in_hand| {
            mapped
                .iter()
                .find(|own| own.ability == ability && own.in_hand == in_hand)
        };
        let Some(key) = on_key(true).or_else(|| on_key(false)).map(|own| own.key) else {
            return;
        };
        let time_ms = if endless {
            None
        } else {
            let Some(seconds) = tables.cooldowns_s.get(&ability) else {
                return;
            };
            let own: f64 = self
                .cooldown_cuts
                .iter()
                .filter(|(of, _)| *of == ability)
                .map(|(_, share)| share)
                .sum();
            let share = (1.0 + record.stats.cooldown + own).max(0.0);
            // A cooldown of some seconds.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let time_ms = (f64::from(*seconds) * f64::from(MS_PER_S) * share).round() as u64;
            Some(time_ms)
        };
        tracing::info!(
            target: PLAY_TARGET,
            player = record.player,
            ability,
            key,
            time_ms,
            "ability used"
        );
        self.begin_cooldown((ability, key), time_ms, record.clock_ms);
    }

    /// Ends the running cooldowns of the abilities `ends` names at `now_ms` and `server_ms`.
    pub(super) fn ready_where(
        &mut self,
        ends: impl Fn(u32) -> bool,
        (now_ms, server_ms): (u64, u64),
    ) {
        let end_us = server_ms.saturating_mul(US_PER_MS);
        let running = self
            .cooldowns
            .iter_mut()
            .filter(|cooldown| ends(cooldown.ability) && cooldown.end_ms > now_ms);
        for cooldown in running {
            cooldown.end_ms = now_ms;
            cooldown.end_us = end_us;
            self.cooldown_changes.push((
                cooldown.key,
                AbilityCooldown {
                    ability: cooldown.ability,
                    end_us,
                    start_us: cooldown.start_us,
                },
            ));
        }
    }

    /// Whether a use of the cooldown of `ability` is free now, where its abilities give `given`
    /// free ones.
    pub(super) fn free_use_left(&self, ability: u32, given: u32) -> bool {
        self.free_uses_taken
            .get(&ability)
            .copied()
            .unwrap_or_default()
            < given
    }

    /// Changes the end of each running cooldown whose ability `cut` names by `share` of its
    /// table time (`table_ms`, `Cooldowns_Player`; below 0: sooner, never before `now_ms`; a
    /// passive's `CooldownTimer`), at `now_ms` and `server_ms`; the client gets each changed one
    /// with the key of its press. Observed (retail `20260927-223955-324`, 661.697 s): a cut of
    /// 0.25 took 4.50 s off Shooter's Stance (18 s) 0.07 s after it started, and ended Powder
    /// Burn (15 s) that had 3.3 s left; `20261010-122623-479` (160.518 s): a cut of 0.1 took
    /// 1.80 s and 1.50 s off them. A cooldown whose ability has no table time (an activity's own
    /// time) is not cut: Unknown how retail cuts it.
    pub(super) fn cut_cooldowns(
        &mut self,
        (cut, table_ms): (impl Fn(u32) -> bool, impl Fn(u32) -> Option<u64>),
        share: f64,
        (now_ms, server_ms): (u64, u64),
    ) {
        for cooldown in &mut self.cooldowns {
            // An endless cooldown has no end to move.
            if !cut(cooldown.ability) || cooldown.end_ms <= now_ms || cooldown.end_ms == ENDLESS_END
            {
                continue;
            }
            let Some(table_ms) = table_ms(cooldown.ability) else {
                continue;
            };
            // A table time of some seconds; a share of a few tenths.
            #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
            let change_ms = (table_ms as f64 * share).round() as i64;
            let left_ms = (cooldown.end_ms - now_ms).saturating_add_signed(change_ms);
            cooldown.end_ms = now_ms + left_ms;
            let end_us = server_ms.saturating_add(left_ms).saturating_mul(US_PER_MS);
            cooldown.end_us = end_us;
            self.cooldown_changes.push((
                cooldown.key,
                AbilityCooldown {
                    ability: cooldown.ability,
                    end_us,
                    start_us: cooldown.start_us,
                },
            ));
        }
    }

    /// The cooldowns to save: each one that was started, with its press key and its start and
    /// end on the client's clock. One that ended stays until its ability starts again; the load
    /// leaves it out.
    pub(super) fn carried_cooldowns(&self) -> Vec<PlayerAbilityCooldown> {
        self.cooldowns
            .iter()
            .map(|cooldown| PlayerAbilityCooldown {
                ability: cooldown.ability,
                key: u8::try_from(cooldown.key).unwrap_or(u8::MAX),
                start_us: cooldown.start_us,
                end_us: cooldown.end_us,
            })
            .collect()
    }

    /// The cooldowns as the player's script reads them at server ms `server_ms`: on the
    /// client's clock, `mapped` the abilities on the keys of its weapons and `free_uses` the
    /// abilities with a free use left.
    pub(super) fn script_cooldowns(
        &self,
        server_ms: u64,
        (mapped, free_uses): (Vec<MappedAbility>, Vec<u32>),
    ) -> PlayerCooldowns {
        PlayerCooldowns {
            now_us: server_ms.saturating_mul(US_PER_MS),
            mapped,
            started: self
                .cooldowns
                .iter()
                .map(|cooldown| AbilityEnd {
                    ability: cooldown.ability,
                    key: cooldown.key,
                    end_us: if cooldown.end_us == ENDLESS_END {
                        u64::MAX
                    } else {
                        cooldown.end_us
                    },
                })
                .collect(),
            free_uses,
            free_uses_taken: self.free_uses_taken.clone(),
            ..PlayerCooldowns::default()
        }
    }

    /// Runs again the saved cooldowns `saved` that have not ended at sim ms `now_ms` (server
    /// ms `server_ms`): each goes on to its saved end, and the client gets it with the key of
    /// its press (retail sends a running cooldown as a 2932 change of that key).
    pub(super) fn restore_cooldowns(
        &mut self,
        saved: &[PlayerAbilityCooldown],
        (now_ms, server_ms): (u64, u64),
    ) {
        let server_us = server_ms.saturating_mul(US_PER_MS);
        for cooldown in saved.iter().filter(|cooldown| cooldown.end_us > server_us) {
            let key = usize::from(cooldown.key);
            self.cooldowns.push(Cooldown {
                ability: cooldown.ability,
                end_ms: if cooldown.end_us == ENDLESS_END {
                    ENDLESS_END
                } else {
                    now_ms + (cooldown.end_us - server_us) / US_PER_MS
                },
                key,
                start_us: cooldown.start_us,
                end_us: cooldown.end_us,
            });
            self.cooldown_changes.push((
                key,
                AbilityCooldown {
                    ability: cooldown.ability,
                    end_us: cooldown.end_us,
                    start_us: cooldown.start_us,
                },
            ));
        }
    }

    /// The cooldowns started since the last call, with the key (0, 1 or 2) of their press.
    pub fn take_cooldown_changes(&mut self) -> Vec<(usize, AbilityCooldown)> {
        std::mem::take(&mut self.cooldown_changes)
    }

    /// Each key's whole cooldown map for a first own state at `server_ms`: every ability of
    /// `abilities` (the `CooldownData` table) at [`NO_COOLDOWN_US`], and the cooldowns of that
    /// key that run on at their own times. The changes waiting go with them, so none is left.
    /// Observed (`general-other-01` 0.501, 169.824 and 458.665 s, each with a first own card):
    /// `cdmap1` to `cdmap3` each name the 98 abilities, all `(1, 1)`. Inferred: a cooldown that
    /// runs on keeps its end and start in its key's map (none ran at those cards). Ours sent no
    /// whole map: after a life staff cast and a swap the client showed cooldowns on the flail's
    /// keys that the server never started (live 2026-11-14).
    pub(super) fn whole_cooldown_maps(
        &mut self,
        abilities: &[u32],
        server_ms: u64,
    ) -> [Vec<AbilityCooldown>; nw_messages::MAX_MAPPED_SLOTS] {
        self.cooldown_changes.clear();
        let server_us = server_ms.saturating_mul(US_PER_MS);
        std::array::from_fn(|key| {
            abilities
                .iter()
                .map(|&ability| {
                    self.cooldowns
                        .iter()
                        .find(|cooldown| {
                            cooldown.key == key
                                && cooldown.ability == ability
                                && cooldown.end_us > server_us
                        })
                        .map_or(
                            AbilityCooldown {
                                ability,
                                end_us: NO_COOLDOWN_US,
                                start_us: NO_COOLDOWN_US,
                            },
                            |cooldown| AbilityCooldown {
                                ability,
                                end_us: cooldown.end_us,
                                start_us: cooldown.start_us,
                            },
                        )
                })
                .collect()
        })
    }
}

/// The abilities that are on for a player: those it holds ([`held_abilities`]) and the one its
/// worn heart rune grants (`Ability_Rune_Detonate`).
pub(super) fn abilities_on<'a>(
    (data, content): (&'a CombatData, &'a PlayerContent),
    (masteries, gear, attributes, effects): (
        &'a Masteries,
        Option<&'a Gear>,
        &Attributes,
        &StatusEffects,
    ),
) -> Vec<HeldAbility<'a>> {
    let mut abilities = held_abilities((masteries, gear, attributes, effects), content);
    abilities.extend(
        gear.and_then(|gear| gear.worn_item(slot::HEART_GEM))
            .and_then(|rune| data.equip_ability_of_item(rune))
            .map(|ability| (ability, PLAIN_ABILITY)),
    );
    abilities
}

/// A player that casts a spell.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Caster {
    pub(super) entity: Entity,
    pub(super) connection: ConnectionRef,
    pub(super) number: u64,
    from: Position,
    view: Option<LookDir>,
    camera: Option<Position>,
    /// The newest aim point of its input, and when it came.
    aim: Option<(Position, u64)>,
    lock_target: Option<u64>,
}

impl Caster {
    /// The caster with its shot leaving `from` ([`SimWorld::launch_aim`]).
    pub(super) fn launched_from(&self, from: Position) -> Self {
        Self {
            from,
            ..self.clone()
        }
    }

    /// The caster with its shot leaving `from` toward `target`: a thing it placed shoots.
    pub(super) fn shooting_at(&self, from: Position, target: Position, now_ms: u64) -> Self {
        Self {
            from,
            view: None,
            camera: None,
            aim: Some((target, now_ms)),
            lock_target: None,
            ..self.clone()
        }
    }

    /// Where it casts from.
    pub(super) const fn from(&self) -> Position {
        self.from
    }

    /// The yaw of its look; north without one.
    pub(super) fn yaw(&self) -> f32 {
        self.view.map_or(0.0, |view| view.yaw)
    }
}

/// The status effects of a friendly projectile spell on their way to the player it met.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct EffectFlight {
    target: Entity,
    effects: Vec<String>,
    /// The damage row of the spell, which the caster's passives read
    /// ([`Trigger::ProjectilePassed`]).
    row: Option<String>,
    /// The number of the caster.
    source: u64,
    /// The hit of their spell ([`SimWorld::spell_heal_base`]).
    hit_amount: f64,
    /// The radius around the player in which the other players take them too.
    splash_m: f32,
    /// When they get there.
    land_ms: u64,
}

impl SimWorld {
    /// Whether ability `ability` is on for player `entity` ([`abilities_on`]).
    pub(super) fn ability_on(&self, entity: Entity, ability: &str) -> bool {
        self.world.get::<Player>(entity).is_some_and(|player| {
            abilities_on(
                (&self.combat.data, &self.content),
                (
                    &player.masteries,
                    player.gear.as_ref(),
                    &player.attributes,
                    &player.status_effects,
                ),
            )
            .iter()
            .any(|(own, _)| own.eq_ignore_ascii_case(ability))
        })
    }

    /// Gives each player's mana back at `now_ms` (its max and regen by the stats of the
    /// abilities it holds), and carries out what its ability state asked since the last tick
    /// ([`AbilityRun::take_events`]): the casts go to [`SimWorld::cast_ability_spell`], the
    /// strikes start and stop, and a performed ability fires the `OnPerform` abilities of its
    /// player's curse effects ([`SimWorld::ability_performed`]) and the held passives'
    /// triggers. Gives the hits of the spells; lands the status effects of friendly projectiles
    /// due and runs the spell areas ([`super::spell_areas`]).
    pub(super) fn tick_abilities(
        &mut self,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let data = Arc::clone(&self.combat.data);
        let content = Arc::clone(&self.content);
        // The abilities performed and those whose action ended, by player (CRC-32 of the
        // lowercase id).
        let mut performed: Vec<(Entity, Trigger, u32)> = Vec::new();
        let mut query = self.world.query::<(Entity, &mut Player)>();
        for (entity, mut player) in query.iter_mut(&mut self.world) {
            let player = &mut *player;
            let stats = content.attribute_bonuses.stats_of(abilities_on(
                (&data, &content),
                (
                    &player.masteries,
                    player.gear.as_ref(),
                    &player.attributes,
                    &player.status_effects,
                ),
            ));
            player.abilities.mana.set_stats(stats);
            player.abilities.mana.regen(now_ms);
            for event in player.abilities.take_events() {
                match event {
                    AbilityEvent::Performed { ability } => {
                        performed.push((entity, Trigger::Performed, ability));
                    }
                    AbilityEvent::AfterPerformed { ability } => {
                        performed.push((entity, Trigger::AfterPerformed, ability));
                    }
                }
            }
        }
        // The `OnPerform` abilities of the curse effects ([`super::afflictions`]) and the
        // held passives' `AbilityTrigger` rows ([`super::passives`]).
        for (entity, trigger, ability) in performed {
            if trigger == Trigger::Performed {
                self.ability_performed(entity);
            }
            self.performed_passives(entity, (trigger, ability), now_ms);
        }
        self.effect_flights_due(now_ms);
        self.tick_spell_areas(now_ms)
    }
    /// Casts `spell` of ability action `action` for player `entity` at `now_ms`: a spell with a
    /// projectile flies ([`SimWorld::fire_ability_spell`]), any other opens its area at once
    /// ([`SimWorld::ability_spell_area`]).
    pub(super) fn cast_ability_spell(
        &mut self,
        entity: Entity,
        action: &str,
        spell: &SpellRow,
        kind: CastKind,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let Some(caster) = self.caster(entity) else {
            return Vec::new();
        };
        tracing::debug!(
            player = caster.number,
            action,
            spell = %spell.id,
            ?kind,
            projectile = spell.projectile.is_some(),
            "ability spell cast"
        );
        match spell.projectile {
            Some(projectile) => self.fire_ability_spell(&caster, spell, projectile, now_ms),
            None if self.place_pylon(&caster, spell, now_ms) => Vec::new(),
            None => {
                self.ability_spell_area(&caster, action, spell, now_ms);
                Vec::new()
            }
        }
    }

    /// Player `entity` as the caster of a spell.
    pub(super) fn caster(&self, entity: Entity) -> Option<Caster> {
        let player = self.world.get::<Player>(entity)?;
        let body = self.world.get::<super::Body>(entity)?;
        Some(Caster {
            entity,
            connection: player.connection.clone(),
            number: player.number,
            from: body.motion.position(),
            view: player.view,
            camera: player.camera,
            aim: player.aim,
            lock_target: self
                .world
                .get::<super::Vitals>(entity)
                .and_then(|vitals| vitals.lock_target()),
        })
    }

    /// Fires the `projectile` of `spell` from `caster` at `now_ms` along the line of a basic
    /// shot ([`SimWorld::shot_aim`]): toward its locked mob, else to the aim point of its input,
    /// else to the point under its crosshair among the bodies the spell can meet. A flying shot
    /// at enemies goes in the air ([`SimWorld::send_in_air`]). The first mob on its line takes
    /// the damage row and the status effects when its targets take enemies; the first other
    /// player on it the status effects when they take friends; both splash over the spell's
    /// radius (Inferred: a flying spell's `Radius` is its impact's). Its secondary spell opens
    /// where it ends: on what it met first, else at its range or the end of its flight
    /// (Inferred: no ground under the line is known).
    pub(super) fn fire_ability_spell(
        &mut self,
        caster: &Caster,
        spell: &SpellRow,
        projectile: SpellProjectile,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let places = self.attack_places(caster.entity);
        let splash_m = spell.radius_m.unwrap_or_default();
        let shot = projectile
            .flight
            .map_or(Shot::hit_scan(projectile.range_m), |flight| {
                Shot::projectile(projectile.range_m, projectile.radius_m, flight)
                    .with_drop_after(projectile.drop_after_m)
            })
            .with_splash(splash_m)
            .with_falloff(projectile.falloff);
        let targets = spell.target_types.as_deref().unwrap_or_default();
        let takes_enemies = ENEMY_TARGETS.contains(&targets);
        let enemy_row = spell.damage_row.as_deref().filter(|_| takes_enemies);
        // A spell on enemies with status effects and no damage row puts its effects on them.
        let reaches_enemies =
            takes_enemies && (enemy_row.is_some() || !spell.status_effects.is_empty());
        let friends = (!spell.status_effects.is_empty() && FRIEND_TARGETS.contains(&targets))
            .then(|| self.friend_places(caster.entity));
        // The crosshair meets the bodies the spell can meet: the mobs and foes when it reaches
        // enemies, the other players when it reaches friends. A lock aims at its mob, which is
        // among the mobs.
        let locked = caster.lock_target.is_some();
        let bodies: Vec<(u64, Position, Capsule)> = places
            .iter()
            .filter(|_| reaches_enemies || locked)
            .chain(friends.iter().flatten())
            .copied()
            .collect();
        let aim = Aim {
            facing: caster.view.map(|view| view.yaw),
            pitch: Some(caster.view.map_or(0.0, |view| view.pitch)),
            lock_target: caster.lock_target,
            point: fresh_aim(caster.aim, now_ms),
            camera: caster.camera,
        };
        let Some((from, aim)) = self.launch_aim(&shot, (caster.from, aim), &bodies) else {
            return vec![Err(AttackRefusal::NoAim)];
        };
        let caster = &caster.launched_from(from);
        let places = self.shot_places(&places, caster.from, aim);
        // A friend behind a solid of the level is not met: the shot stops at the solid, as a shot
        // at a mob does (a heal on a locked group member through a wall heals no one).
        let met_friend = friends.as_deref().and_then(|friends| {
            first_on_line(&shot, caster.from, aim, friends).filter(|met| {
                matches!(
                    self.shot_stop(&shot, (caster.from, aim), Some(*met), friends),
                    ShotEnd::Body { .. }
                )
            })
        });
        let effects = (!spell.status_effects.is_empty())
            .then_some((spell.status_effects.as_slice(), caster.number));
        let hit = ShotHit {
            source: Some(ShotSource::Spell(&spell.id)),
            damage_id: enemy_row,
            effects,
        };
        // A flying shot at enemies meets what stands on its way when it gets there, as a
        // weapon's does: retail's ability shots lie on the creature at the hit, not where it
        // stood at the shot (7,000 of them).
        if shot.flies() && reaches_enemies && met_friend.is_none() {
            let spell = Some((spell.clone(), caster.clone()));
            let line = (caster.from, aim);
            self.send_in_air(&caster.connection, (shot, hit), line, spell, now_ms);
            return Vec::new();
        }
        let met_mob = reaches_enemies
            .then(|| first_on_line(&shot, caster.from, aim, &places))
            .flatten();
        let mut results = Vec::new();
        let entity =
            self.shot_entity_of(&caster.connection, &shot, &hit, (caster.from, aim), now_ms);
        // Where the shot stops: the mob it met, a solid or the ground before it, or nowhere.
        // A spell on friends only flies to the same stop, where its secondary opens.
        let stop = self.shot_stop(&shot, (caster.from, aim), met_mob, &places);
        let end = reaches_enemies.then_some(stop);
        // The line and the end of each spell shot, to check them against the crosshair (live
        // 2026-12-08: light casts with the crosshair on a mob 14.7 m away hurt nothing).
        tracing::debug!(
            player = caster.number,
            spell = %spell.id,
            ?aim,
            ?end,
            friend = ?met_friend.map(|(friend, _)| friend),
            "ability spell fired"
        );
        match end {
            Some(ShotEnd::Body {
                target: mob,
                flight_s,
            }) => {
                self.launch(
                    &caster.connection,
                    (shot, hit),
                    (mob, entity),
                    ((caster.from, aim), &places),
                    flight_s,
                    now_ms,
                );
            }
            Some(ShotEnd::Level { stop, flight_s }) => {
                self.launch_to_level(
                    &caster.connection,
                    (shot, hit),
                    (stop, entity),
                    flight_s,
                    now_ms,
                );
                results.push(Ok(AttackOutcome::Missed));
            }
            Some(ShotEnd::Free) => results.push(Ok(AttackOutcome::Missed)),
            None => {}
        }
        if let Some((met, flight_s)) = met_friend {
            self.effect_flights.push(EffectFlight {
                target: Entity::from_bits(met),
                effects: spell.status_effects.clone(),
                row: spell.damage_row.clone(),
                source: caster.number,
                hit_amount: self.spell_heal_base(caster.entity),
                splash_m,
                land_ms: now_ms.saturating_add(flight_ms(flight_s)),
            });
        }
        self.open_inner_spells(caster, spell, (&shot, aim), (stop, met_friend), now_ms);
        results
    }

    /// Opens the secondary and tertiary spells of `spell` ([`SpellRow::inner_spells`]) where
    /// `shot` of `caster` along `aim` ends ([`SimWorld::shot_end`]: `stop`, or the friend it met
    /// first), when it gets there. A siphon spell ([`SpellRow::siphon`]) opens only when the shot
    /// met somebody to tie. The blasts of `spell` and of those go off there too, when the shot
    /// hit something ([`SpellRow::impacts`]).
    pub(super) fn open_inner_spells(
        &mut self,
        caster: &Caster,
        spell: &SpellRow,
        (shot, aim): (&Shot, AimLine),
        (stop, met_friend): (ShotEnd, Option<(u64, f32)>),
        now_ms: u64,
    ) {
        let inner: Vec<SpellRow> = spell.inner_spells().collect();
        let mut impacts: Vec<(u64, SpellRow)> = spell.impacts().collect();
        impacts.extend(inner.iter().flat_map(SpellRow::impacts));
        if stop == ShotEnd::Free && met_friend.is_none() {
            impacts.clear();
        }
        if inner.is_empty() && impacts.is_empty() {
            return;
        }
        let (at, flight_s, holder) = self.shot_end(caster, shot, aim, stop, met_friend);
        let opens_ms = now_ms.saturating_add(flight_ms(flight_s));
        let heal_base = self.spell_heal_base(caster.entity);
        for (after_ms, blast) in &impacts {
            let goes_off_ms = opens_ms.saturating_add(*after_ms);
            self.open_spell_area(
                SpellArea::new(caster, blast, at, goes_off_ms, heal_base).of_impact(),
            );
        }
        for mut inner in inner {
            if inner.siphon {
                if !matches!(holder, AreaHolder::Target(_) | AreaHolder::Friend(_)) {
                    continue;
                }
                // The shot dealt the row of the tie it opens: retail shows one hit for a Claw
                // Shot and for a tether, not two.
                if inner.damage_row == spell.damage_row {
                    inner.damage_row = None;
                }
            }
            self.open_spell_area(
                SpellArea::new(caster, &inner, at, opens_ms, heal_base)
                    .cast_by(spell)
                    .held_by(holder),
            );
        }
    }

    /// The living players but `caster` and its PvP foes ([`SimWorld::pvp_foes`]), with their
    /// bodies, as a shot meets them (by entity bits).
    pub(super) fn friend_places(&mut self, caster: Entity) -> Vec<(u64, Position, Capsule)> {
        let mut query = self.world.query::<(Entity, &super::Body, &super::Vitals)>();
        let living: Vec<(Entity, Position)> = query
            .iter(&self.world)
            .filter(|(other, _, vitals)| *other != caster && !vitals.health.is_dead())
            .map(|(other, body, _)| (other, body.motion.position()))
            .collect();
        living
            .into_iter()
            .filter(|(other, _)| !self.pvp_foes(caster, *other))
            .map(|(other, at)| (other.to_bits(), at, PLAYER_CAPSULE))
            .collect()
    }

    /// Where `shot` of `caster` along `aim` ends, after how long (seconds), and what it stuck
    /// to ([`AreaHolder`]): the friend it meets first, else its `stop` ([`SimWorld::shot_stop`]:
    /// the mob, or the solid or ground in front of it), else its end ([`Shot::end`]). Retail
    /// `general-other-01`: an Orb of Protection cast at the caster's feet spawned its impact
    /// (80.743 s) and the caster got its heal (80.826 s). Live 2026-12-12 03:27:55.356 (sim-4):
    /// the Orb stopped on the ground 1.17 m away and its heal area opened at the end of its
    /// reach, 48 m away.
    fn shot_end(
        &mut self,
        caster: &Caster,
        shot: &Shot,
        aim: AimLine,
        stop: ShotEnd,
        met_friend: Option<(u64, f32)>,
    ) -> (Position, f32, AreaHolder) {
        let stopped = match stop {
            ShotEnd::Body { target, flight_s } => self
                .target_at(target)
                .map(|at| (at, flight_s, AreaHolder::Target(target))),
            ShotEnd::Level { stop, flight_s } => Some((stop.at, flight_s, AreaHolder::Level)),
            ShotEnd::Free => None,
        };
        let friend = met_friend.and_then(|(bits, flight_s)| {
            let at = self
                .world
                .get::<super::Body>(Entity::from_bits(bits))?
                .motion
                .position();
            Some((at, flight_s, AreaHolder::Friend(bits)))
        });
        let first = match (stopped, friend) {
            (Some(stopped), Some(friend)) => Some(if friend.1 < stopped.1 {
                friend
            } else {
                stopped
            }),
            (one, other) => one.or(other),
        };
        first.unwrap_or_else(|| {
            let (distance_m, time_s) = shot.end();
            (
                ahead_of(caster.from, aim.yaw, distance_m),
                time_s,
                AreaHolder::Level,
            )
        })
    }

    /// Opens the area `spell` of `caster` at `now_ms` where the caster aims ([`aimed_point`]), or
    /// as far ahead of its feet as its box says ([`nw_content::player_abilities::AheadBox`])
    /// ([`super::spell_areas`]), and its secondary and tertiary spells' areas at the same place,
    /// within its own area ([`SpellRow::inner_spells`]). Observed in
    /// the data: the Slam upgrade `Spell_Flail_Slam_AOE_Upgrade` holds no status effect, and its
    /// damage over time is its secondary `Spell_Flail_Slam_AOE_DoT`'s `Status_Flail_HexDoT`
    /// (live 2026-11-12: without it the upgraded Slam left no damage over time). Inferred: an
    /// area that flies nowhere opens its secondary where it opens itself, as a projectile's
    /// opens where the projectile ends.
    fn ability_spell_area(&mut self, caster: &Caster, action: &str, spell: &SpellRow, now_ms: u64) {
        let reach_m = spell.cast_distance_m.unwrap_or_default().max(0.0);
        // Self-cast Life Staff spells (`*_SelfCast`, `*_SelfLoop`, `*_Self*` in
        // `player-abilities.json`: `Spell_LifeStaff_LightsEmbrace_Self`,
        // `Spell_LifeStaff_DivineEmbrace_Self*`, `Spell_LifeStaff_SacredGround_Self*`) carry
        // `cast_distance_m: 25.0` from the shared spell row, yet target the caster at `caster.from`.
        // Single-target friendly heals (`target_types: "Friend"`, `radius_m <= 1.0`, `reach_m > 0`,
        // i.e. `Spell_LifeStaff_LightsEmbrace` and `Spell_LifeStaff_DivineEmbrace*`) snap to a
        // friendly player near the aim point when one is present and default to `caster.from`
        // otherwise (live 2026-12-05 `live-20261205a` 01:00:26 UTC: `Spell_LifeStaff_LightsEmbrace`
        // with `radius_m = 0.5` landed 1.08 m ahead on the ground and missed the solo caster).
        let self_cast = action.ends_with("_SelfCast")
            || action.ends_with("_SelfLoop")
            || spell.id.contains("_Self");
        let single_friend_heal = spell.target_types.as_deref() == Some("Friend")
            && spell.radius_m.is_some_and(|radius| radius <= 1.0)
            && reach_m > 0.0;
        let at = if let Some(shape) = spell.ahead_box {
            ahead_of(caster.from, caster.yaw(), shape.ahead_m)
        } else if self_cast {
            caster.from
        } else if single_friend_heal {
            let aimed = aimed_point(&*self.ground, caster, reach_m, now_ms);
            const FRIEND_SNAP_M: f32 = 2.5;
            self.friend_places(caster.entity)
                .into_iter()
                .map(|(_, pos, _)| pos)
                .filter(|pos| {
                    pos.horizontal_distance(caster.from) <= reach_m
                        && pos.horizontal_distance(aimed) <= FRIEND_SNAP_M
                })
                .min_by(|a, b| {
                    a.horizontal_distance(aimed)
                        .total_cmp(&b.horizontal_distance(aimed))
                })
                .unwrap_or(caster.from)
        } else {
            aimed_point(&*self.ground, caster, reach_m, now_ms)
        };
        let heal_base = self.spell_heal_base(caster.entity);
        self.open_spell_area(SpellArea::new(caster, spell, at, now_ms, heal_base));
        for inner in spell.inner_spells() {
            self.open_spell_area(
                SpellArea::new(caster, &inner, at, now_ms, heal_base).cast_by(spell),
            );
        }
    }

    /// The base of the `HealthModifierDamageBased` heals of the spell effects of player
    /// `caster`: the damage of the weapon in its hand at its gear score (else the config's
    /// weapon, as a hit: [`SimWorld::hit_paced`]). Inferred from the data: Sacred Ground's effect
    /// holds 0.16 and Light's Embrace's 0.8, the shares of the weapon damage their tooltips
    /// name. The spell's damage row is not in it: the heal rows hold a coefficient of 0
    /// (`LifeStaff_SacredGround`, `LifeStaff_LightsEmbrace`, `LifeStaff_DivineEmbrace`), and
    /// with it those heals gave nothing (live 2026-11-10). An effect with `UseHealScalingValue`
    /// takes it times its healer's scaling ([`SimWorld::healer_scaling`]).
    pub(super) fn spell_heal_base(&self, caster: Entity) -> f64 {
        self.held_weapon(caster).map_or_else(
            || self.bare_hands(caster).base_damage,
            |(weapon, gear_score)| weapon.base_damage * weapon_damage_scale(gear_score),
        )
    }

    /// The base of the `HealthModifierDamageBased` damage of the spell effects of player
    /// `caster` on its enemies: the heal base ([`SimWorld::spell_heal_base`]) times the
    /// attribute scaling of the weapon in its hand (else the config's), as a hit of it scales
    /// ([`SimWorld::hit_paced`]). Inferred from the data: Ice Storm's damage row
    /// `IceMagic_IceStorm` holds `DmgCoef` 0.17 and its effect `IceMagic_IceStorm_Damage`
    /// `HealthModifierDamageBased` -0.17, so a tick takes what the storm's first hit takes
    /// before the target's armor.
    pub(super) fn spell_damage_base(&self, caster: Entity) -> f64 {
        let weapon = self.hand_weapon(caster);
        self.spell_heal_base(caster) * self.damage_scaling(caster, &weapon)
    }

    /// The living players within `radius` of `centre`.
    pub(super) fn players_within(&mut self, centre: Position, radius: f32) -> Vec<Entity> {
        let mut query = self.world.query::<(Entity, &super::Body, &super::Vitals)>();
        query
            .iter(&self.world)
            .filter(|(_, body, vitals)| {
                !vitals.health.is_dead()
                    && body.motion.position().horizontal_distance(centre) <= radius
            })
            .map(|(entity, _, _)| entity)
            .collect()
    }

    /// The connections of the players who see player `entity`: the other players within the
    /// interest radius of it.
    pub(super) fn seers_of(&mut self, entity: Entity) -> Vec<ConnectionRef> {
        let Some(position) = self
            .world
            .get::<super::Body>(entity)
            .map(|body| body.motion.position())
        else {
            return Vec::new();
        };
        self.players_within(position, self.settings.interest_radius_m)
            .into_iter()
            .filter(|seer| *seer != entity)
            .filter_map(|seer| Some(self.world.get::<Player>(seer)?.connection.clone()))
            .collect()
    }

    /// Sends `messages` to player `entity` and to the players that see it.
    pub(super) fn send_with_seers(&mut self, entity: Entity, messages: &[ServerMessage]) {
        let Some(owner) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.connection.clone())
        else {
            return;
        };
        for connection in std::iter::once(owner).chain(self.seers_of(entity)) {
            super::send_now(&mut self.combat_messages, &connection, messages);
        }
    }

    /// The cast of the spell of damage row `row` that opened or got to its target at `at_ms`.
    pub(super) fn cast_of(&self, row: Option<&str>, at_ms: u64) -> CastOf {
        CastOf {
            row: row
                .and_then(|row| self.combat.data.attack(row))
                .map(|row| RowKey::of(&row.table, &row.damage_id)),
            at_ms,
        }
    }

    /// Puts the spell `effects` of player `giver.source`, whose spell hits for
    /// `giver.hit_amount`, on player `entity`; with `keep_held`, an effect it holds stays as it is. An effect that scales with
    /// its healer (`UseHealScalingValue`) takes `giver.hit_amount` times the healer's scaling
    /// ([`SimWorld::healer_scaling`]).
    pub(super) fn spell_effects_on_player(
        &mut self,
        entity: Entity,
        effects: &[String],
        SpellGiver {
            source,
            hit_amount,
            cast,
        }: SpellGiver,
        keep_held: bool,
    ) {
        let content = Arc::clone(&self.content);
        let rules = &content.status_effects;
        let server_ms = self.server_ms;
        let Some(target) = self.world.get::<Player>(entity).map(|player| player.number) else {
            return;
        };
        for effect in effects {
            let application = Application {
                hit_amount: self.effect_heal(effect, (source, hit_amount), target),
                cast,
                ..self.given_by(source, lowercase_crc32(effect))
            };
            if let Some(mut player) = self.world.get_mut::<Player>(entity)
                && !(keep_held && holds_effect(&player.status_effects, rules, effect))
            {
                player
                    .status_effects
                    .add_named(rules, effect, application, server_ms);
            }
        }
    }

    /// The hit that `effect` of player `source`, whose spell hits for `hit_amount`, has on player
    /// `target`: one that scales with its healer (`UseHealScalingValue`) takes it times the
    /// healer's scaling ([`SimWorld::healer_scaling`]) and what its abilities add for that target.
    pub(super) fn effect_heal(
        &mut self,
        effect: &str,
        (source, hit_amount): (u64, f64),
        target: u64,
    ) -> f64 {
        let scales = self
            .content
            .status_effects
            .by_id(effect)
            .is_some_and(|rule| rule.scales_with_healer);
        if !scales {
            return hit_amount;
        }
        let share = self
            .player_by_number(source)
            .map_or(0.0, |healer| self.heal_share(healer, target));
        hit_amount * self.healer_scaling(source) * (1.0 + share)
    }

    /// The multiple of the heals of player `healer` whose effect scales with the healer
    /// (`UseHealScalingValue`): its level and Focus
    /// ([`nw_content::attribute_damage::AttributeDamage::heal_scaling`]) times its outgoing heal
    /// mods ([`StatusEffects::outgoing_heal_scale`]). A mob, or a player not here, heals by the
    /// plain base.
    pub(super) fn healer_scaling(&mut self, healer: u64) -> f64 {
        let Some(entity) = self.player_by_number(healer) else {
            return PLAIN_HEAL_SCALING;
        };
        let Some((level, values)) = self.level_and_attributes(entity) else {
            return PLAIN_HEAL_SCALING;
        };
        let focus = values
            .get(usize::try_from(FOCUS).unwrap_or(usize::MAX))
            .copied()
            .unwrap_or_default();
        let outgoing = self
            .world
            .get::<Player>(entity)
            .map_or(PLAIN_HEAL_SCALING, |player| {
                player
                    .status_effects
                    .outgoing_heal_scale(&self.content.status_effects)
            });
        self.content.attribute_damage.heal_scaling(level, focus) * outgoing
    }

    /// Puts the spell `effects` of `source`, whose spell hits for `hit_amount`, on mob `mob` of
    /// this sim (a mob of another sim holds its effects there: Unknown how retail moves them,
    /// so they stay off); with `keep_held`, an effect it holds stays as it is. An effect with
    /// `HealthModifierDamageBased` changes the mob's health by its share of `hit_amount` each
    /// tick: Ice Storm's `IceMagic_IceStorm_Damage` (-0.17 each 0.33 s). Before, live
    /// 2026-12-03: the mob's effects held no hit, so the storm's ticks took 0 and only its first
    /// hit hurt.
    pub(super) fn spell_effects_on_mob(
        &mut self,
        mob: u64,
        effects: &[String],
        (source, hit_amount): (u64, f64),
        keep_held: bool,
    ) {
        if effects.is_empty() || self.mobs.get(mob).is_none() {
            return;
        }
        let content = Arc::clone(&self.content);
        let rules = &content.status_effects;
        let server_ms = self.server_ms;
        for effect in effects {
            let application = Application {
                hit_amount,
                ..self.given_by(source, lowercase_crc32(effect))
            };
            let held = self.mob_effects.entry(mob).or_default();
            if keep_held && holds_effect(held, rules, effect) {
                continue;
            }
            held.add_named(rules, effect, application, server_ms);
        }
    }

    /// Takes the spell `effects` off player `entity` ([`StatusEffects::clear`]).
    pub(super) fn clear_spell_effects_on_player(&mut self, entity: Entity, effects: &[String]) {
        let content = Arc::clone(&self.content);
        let server_ms = self.server_ms;
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            for crc in effect_crcs(&content.status_effects, effects) {
                player
                    .status_effects
                    .clear(&content.status_effects, crc, server_ms);
            }
        }
    }

    /// Takes the spell `effects` off mob `mob` ([`StatusEffects::clear`]).
    pub(super) fn clear_spell_effects_on_mob(&mut self, mob: u64, effects: &[String]) {
        let content = Arc::clone(&self.content);
        let server_ms = self.server_ms;
        if let Some(held) = self.mob_effects.get_mut(&mob) {
            for crc in effect_crcs(&content.status_effects, effects) {
                held.clear(&content.status_effects, crc, server_ms);
            }
        }
    }

    /// Lands the status effects of the friendly projectiles that got to their player at
    /// `now_ms`: on it and the living players within the splash of it.
    fn effect_flights_due(&mut self, now_ms: u64) {
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.effect_flights)
            .into_iter()
            .partition(|flight| now_ms >= flight.land_ms);
        self.effect_flights = later;
        for flight in due {
            let Some(at) = self
                .world
                .get::<super::Body>(flight.target)
                .map(|body| body.motion.position())
            else {
                continue;
            };
            let mut takers = self.players_within(at, flight.splash_m);
            if let Some(source) = self.player_by_number(flight.source) {
                takers.retain(|taker| !self.pvp_foes(source, *taker));
            }
            if !takers.contains(&flight.target) {
                takers.push(flight.target);
            }
            let caster = self.player_by_number(flight.source);
            let cast = self.cast_of(flight.row.as_deref(), flight.land_ms);
            for taker in takers {
                let taker_number = self.world.get::<Player>(taker).map(|player| player.number);
                if let Some((caster, taker)) = caster.zip(taker_number) {
                    let passed = [Trigger::ProjectilePassed];
                    self.run_passives((caster, taker), &passed, (cast.row, 0), now_ms);
                }
                self.spell_effects_on_player(
                    taker,
                    &flight.effects,
                    SpellGiver {
                        source: flight.source,
                        hit_amount: flight.hit_amount,
                        cast: Some(cast),
                    },
                    false,
                );
            }
        }
    }
}

/// An aim point of the input counts for a cast for this long (retail: the point came 1 to 34
/// ms before its spell spawned in 6 casts; a point 21.9 s old was not the spell's place).
/// Inferred: the tick and the cast point of an action add to the retail 34 ms.
const AIM_POINT_MS: u64 = 200;

/// The aim point of the input `aim` (the point, when it came) that counts at `now_ms`.
pub(super) fn fresh_aim(aim: Option<(Position, u64)>, now_ms: u64) -> Option<Position> {
    aim.filter(|(_, came_ms)| now_ms.saturating_sub(*came_ms) <= AIM_POINT_MS)
        .map(|(at, _)| at)
}
/// A look this flat or higher meets no floor within reach (Inferred).
const MIN_AIM_PITCH: f32 = 0.01;
/// The smallest share of a look's length that counts as ground-plane reach: a look almost
/// straight down still gets a line of bounded length (Inferred).
const MIN_LOOK_LEVEL: f32 = 0.1;

/// Where `caster` aims a spell of reach `reach_m` at `now_ms` on `ground`, never farther than
/// the reach from the caster (Inferred: `CastDistance` is the most a cast goes). Observed in
/// the retail `general-other-01` (11 Sacred Ground and Orb of Protection area spells, their
/// `strtpos`): the aim point of the client's input (row 3) when one came with the cast (0.1 to
/// 0.5 m from the spell in 6 casts); else the point where the look from the camera meets the
/// floor (0.08 to 0.27 m in 3 casts). Rain of Arrows sends no aim point (the retail
/// `Hive_firestaff_and_bow_skill_tree` ledger at 230.128 s: the camera 5.2 m over the
/// caster's floor, the look 0.693 down, the rain 0.01 m from where that look meets the floor):
/// the look meets the level's real ground, its terrain or a solid of its structures
/// ([`look_meets_level`]), not a flat floor at the caster's height (live 2026-11-21: rains on
/// a slope opened where a flat floor would be). A ground with no data under the look falls back
/// to the caster's floor. Before, the area opened the whole reach ahead (Sacred Ground 25 m)
/// and healed nobody (live 2026-11-10); retail's were 1.7 to 20 m from the caster. Without a
/// camera or with a look that meets no floor it is the reach ahead.
fn aimed_point(ground: &dyn Ground, caster: &Caster, reach_m: f32, now_ms: u64) -> Position {
    let within_reach = |at: Position| {
        let distance_m = at.horizontal_distance(caster.from);
        if distance_m <= reach_m || distance_m <= f32::EPSILON {
            // The aim point is the client's word: its height stays within the reach too.
            return Position {
                z: at.z.clamp(caster.from.z - reach_m, caster.from.z + reach_m),
                ..at
            };
        }
        let share = reach_m / distance_m;
        let (x, y) = (
            caster.from.x + (at.x - caster.from.x) * share,
            caster.from.y + (at.y - caster.from.y) * share,
        );
        Position {
            x,
            y,
            z: ground.floor_at(x, y, at.z).unwrap_or(at.z),
        }
    };
    let yaw = caster.view.map_or(0.0, |view| view.yaw);
    let on_level = |camera: Position, view: LookDir| {
        let look = AimLine {
            yaw: view.yaw,
            pitch: view.pitch,
        };
        let range_m = (reach_m + camera.horizontal_distance(caster.from))
            / view.pitch.cos().max(MIN_LOOK_LEVEL);
        look_meets_level(ground, camera, look, range_m)
    };
    let hit = caster
        .camera
        .zip(caster.view)
        .and_then(|(camera, view)| on_level(camera, view));
    let (at, source) = if let Some(at) = fresh_aim(caster.aim, now_ms) {
        (within_reach(at), "the input's aim point")
    } else if let Some(hit) = hit {
        (within_reach(hit), "the camera's look on the level")
    } else {
        match (caster.camera, caster.view) {
            (Some(camera), Some(view))
                if view.pitch >= MIN_AIM_PITCH && camera.z > caster.from.z =>
            {
                // The pitch is positive down: the look falls `sin(pitch)` per metre.
                let along_m = (camera.z - caster.from.z) / view.pitch.sin() * view.pitch.cos();
                let floor = ahead_of(camera, yaw, along_m);
                (
                    within_reach(Position {
                        z: caster.from.z,
                        ..floor
                    }),
                    "the camera's look on the caster's floor",
                )
            }
            _ => (ahead_of(caster.from, yaw, reach_m), "the reach ahead"),
        }
    };
    // Which source placed the spell, to check each one against retail's spell places (live
    // 2026-11-21: a Rain of Arrows opened 3.8 m from its caster, from a source the log did not
    // name).
    tracing::debug!(
        player = caster.number,
        source,
        distance_m = at.horizontal_distance(caster.from),
        aim_age_ms = ?caster.aim.map(|(_, came_ms)| now_ms.saturating_sub(came_ms)),
        camera = caster.camera.is_some(),
        "spell aimed"
    );
    at
}

/// The point `distance_m` ahead of `from` along `yaw`, at its height.
pub(super) fn ahead_of(from: Position, yaw: f32, distance_m: f32) -> Position {
    Position {
        x: from.x - yaw.sin() * distance_m,
        y: from.y + yaw.cos() * distance_m,
        z: from.z,
    }
}

/// Whether `held` holds the status effect `effect` (any id `rules` knows).
fn holds_effect(
    held: &super::status_effects::StatusEffects,
    rules: &StatusEffectRules,
    effect: &str,
) -> bool {
    rules.by_id(effect).is_some_and(|rule| held.holds(rule.crc))
}

/// The CRCs of the status effects `effects` that `rules` knows.
fn effect_crcs(rules: &StatusEffectRules, effects: &[String]) -> Vec<u32> {
    effects
        .iter()
        .filter_map(|effect| rules.by_id(effect).map(|rule| rule.crc))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use nw_content::player_abilities::{AheadBox, SpellBlast, SpellLaunch};
    use nw_content::player_attacks::{Bounce, Flight};
    use nw_content::status_effects::{EffectSourceRow, StatusEffectSource};
    use nw_sim_core::Motion;

    use super::*;
    use crate::combat::test_support::TEST_SWORD_DAMAGE;
    use crate::mobs::mob_entity;
    use crate::world::Body;
    use crate::world::tests::{CELL_M, NOW, join, table, test_spawn, tick, world_with_spawns};

    /// One gain gives 6 points at most. While the charge drains, half of the most may come back,
    /// a second drain changes nothing, and the drain ends with the charge (`FUN_146836050`,
    /// `FUN_1467daa30`, `FUN_1468970f0`; the numbers are the upgraded beast form's of
    /// `FUN_141b26120` and the client's own value of `FUN_14616d7b0`).
    #[test]
    fn the_rune_charge_drains_and_half_of_it_may_come_back() {
        const BIG_HIT: f32 = 50.0;
        const ONE_GAIN: f32 = 6.0;
        const SHARE_PER_S: f32 = 0.05;
        const HALF: f32 = 0.5;
        const FULL_DRAIN_MS: u64 = 20_000;
        const HITS: u8 = 20;
        let near = |charge: &RuneCharge, points: f32| (charge.points() - points).abs() < 0.001;
        let mut charge = RuneCharge::default();
        charge.gain(BIG_HIT);
        assert!(near(&charge, ONE_GAIN));
        charge.add(MAX_CHARGE);
        charge.start_drain(SHARE_PER_S, HALF, 0);
        charge.gain(BIG_HIT);
        assert!(near(&charge, MAX_CHARGE), "a full charge gains nothing");
        charge.step(FULL_DRAIN_MS * 3 / 4);
        assert!(near(&charge, MAX_CHARGE / 4.0));
        charge.start_drain(1.0, 1.0, FULL_DRAIN_MS * 3 / 4);
        for _ in 0..HITS {
            charge.gain(BIG_HIT);
        }
        assert!(near(&charge, MAX_CHARGE * 3.0 / 4.0));
        assert!(charge.drains());
        charge.step(FULL_DRAIN_MS * 3 / 2);
        assert!(near(&charge, 0.0) && !charge.drains());
        charge.gain(BIG_HIT);
        assert!(near(&charge, ONE_GAIN));
    }

    /// The script's asks change the player's own state in order, and what the world must do
    /// comes back. A free use counts until the script gives the uses back.
    #[test]
    fn the_script_s_asks_change_mana_cooldowns_and_free_uses() {
        const ABILITY: u32 = 11;
        const LOADED_SHOT: u32 = 12;
        const NO_KEY: u32 = 13;
        const COST: u32 = 21;
        const COST_MANA: f32 = 30.0;
        const KEY: usize = 2;
        const SERVER_MS: u64 = 1_000_000;
        const SECONDS: f32 = 10.0;
        const SHARE: f64 = -0.25;
        const TIME_MS: u64 = 7_500;
        let tables = ComponentTables {
            mana_costs: BTreeMap::from([(COST, COST_MANA)]),
            cooldowns_s: BTreeMap::from([(ABILITY, SECONDS), (NO_KEY, SECONDS)]),
            ..ComponentTables::default()
        };
        let mapped = [ABILITY, LOADED_SHOT].map(|ability| MappedAbility {
            ability,
            key: KEY,
            in_hand: true,
        });
        let record = AbilityRecord {
            player: 1,
            stats: AbilityStats {
                cooldown: SHARE,
                ..AbilityStats::default()
            },
            counter: 5,
            now_ms: NOW,
            clock_ms: (NOW, SERVER_MS),
        };
        let mut run = AbilityRun::default();
        let ask = |run: &mut AbilityRun, actions: Vec<StepAction>| {
            let events = actions
                .into_iter()
                .map(|action| StepEvent { step: None, action })
                .collect();
            run.apply_script(events, (&mapped, &tables), &record)
        };
        let cooldown = |ability, endless| StepAction::Cooldown { ability, endless };
        let others = ask(
            &mut run,
            vec![
                StepAction::AbilityStarts(ABILITY),
                StepAction::PayMana {
                    cost: COST,
                    offhand: false,
                },
                cooldown(ABILITY, false),
                StepAction::UseItem,
                cooldown(LOADED_SHOT, true),
                cooldown(NO_KEY, false),
                StepAction::AbilityEnds(ABILITY),
            ],
        );
        assert_eq!(
            others,
            [StepEvent {
                step: None,
                action: StepAction::UseItem
            }]
        );
        assert!((run.mana.current - (MANA_MAX - COST_MANA)).abs() < f32::EPSILON);
        let ends = |run: &AbilityRun| {
            run.script_cooldowns(SERVER_MS, (Vec::new(), Vec::new()))
                .started
                .into_iter()
                .map(|end| (end.ability, end.key, end.end_us))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ends(&run),
            [
                (ABILITY, KEY, (SERVER_MS + TIME_MS) * US_PER_MS),
                (LOADED_SHOT, KEY, u64::MAX),
            ],
            "an ability on no key starts none"
        );
        assert_eq!(
            run.take_events(),
            [
                AbilityEvent::Performed { ability: ABILITY },
                AbilityEvent::AfterPerformed { ability: ABILITY },
            ]
        );
        assert!(ask(&mut run, vec![StepAction::CooldownReady(ABILITY)]).is_empty());
        assert_eq!(ends(&run)[0].2, SERVER_MS * US_PER_MS, "ready at once");

        assert!(run.free_use_left(ABILITY, 1));
        assert!(!run.free_use_left(ABILITY, 0));
        ask(&mut run, vec![StepAction::TakeFreeUse(ABILITY)]);
        assert!(!run.free_use_left(ABILITY, 1), "it is taken");
        ask(&mut run, vec![StepAction::FreeUsesBack(ABILITY)]);
        assert!(run.free_use_left(ABILITY, 1), "it is back");
    }

    #[test]
    fn a_first_own_state_gets_each_keys_whole_map_with_the_running_cooldowns() {
        const SERVER_MS: u64 = 1_000_000;
        const TRIP: u32 = 11;
        const SLAM: u32 = 12;
        const BLAST: u32 = 13;
        let end_us = (SERVER_MS + 5_000) * US_PER_MS;
        let start_us = (SERVER_MS - 1_000) * US_PER_MS;
        let mut run = AbilityRun::default();
        run.restore_cooldowns(
            &[
                PlayerAbilityCooldown {
                    ability: SLAM,
                    key: 1,
                    start_us,
                    end_us,
                },
                PlayerAbilityCooldown {
                    ability: BLAST,
                    key: 2,
                    start_us,
                    end_us: start_us + 1,
                },
            ],
            (0, SERVER_MS - 2_000),
        );
        let maps = run.whole_cooldown_maps(&[TRIP, SLAM, BLAST], SERVER_MS);
        let idle = |ability| AbilityCooldown {
            ability,
            end_us: NO_COOLDOWN_US,
            start_us: NO_COOLDOWN_US,
        };
        assert_eq!(maps[0], [idle(TRIP), idle(SLAM), idle(BLAST)]);
        assert_eq!(
            maps[1],
            [
                idle(TRIP),
                AbilityCooldown {
                    ability: SLAM,
                    end_us,
                    start_us,
                },
                idle(BLAST)
            ],
            "the running cooldown in its key's map"
        );
        assert_eq!(
            maps[2],
            [idle(TRIP), idle(SLAM), idle(BLAST)],
            "an ended one is idle"
        );
        assert!(
            run.take_cooldown_changes().is_empty(),
            "the maps carry the changes"
        );
    }
    const COST: f32 = 16.0;
    /// Yaw toward -x.
    const FACING_WEST: f32 = std::f32::consts::FRAC_PI_2;
    const MOB_X: f32 = CELL_M / 2.0;
    const CASTER_X: f32 = MOB_X + 10.0;
    /// A row of the test combat data.
    const DAMAGE_ROW: &str = "1H_Sword_Attack1";
    const BOLT_RANGE_M: f32 = 40.0;
    const BOLT_RADIUS_M: f32 = 0.15;
    const BOLT_SPEED_MPS: f32 = 30.0;
    const BOLT_LIFETIME_S: f32 = 2.0;
    /// The second mob stands this far east of the first, nearer the caster.
    const SPLASH_GAP_M: f32 = 1.5;
    /// To the near mob (10 - 1.5 m) at 30 m/s, and a little.
    const BOLT_FLIGHT_MS: u64 = 300;
    const SPLASH_M: f32 = 3.0;
    const FAR_M: f32 = 6.0;
    /// After the hit interval of the first bolt.
    const LATER_MS: u64 = 5_000;
    const TICK_MS: u64 = 33;

    const GROUND: &str = "Status_Ability_Lifestaff_SacredGround";
    const GROUND_EFFECT_S: f64 = 30.0;
    /// Sacred Ground's `Duration`.
    const GROUND_MS: i64 = 12_000;
    /// To the mob (10 m) at 30 m/s, and a little.
    const BOLT_TO_FAR_MS: u64 = 340;

    fn spell() -> SpellRow {
        SpellRow {
            id: "LifeStaff_Smite".to_owned(),
            types: None,
            shape: Some("Sphere".to_owned()),
            radius_m: Some(3.0),
            cast_distance_m: Some(20.0),
            duration_ms: Some(500),
            damage_row: None,
            status_effects: Vec::new(),
            target_types: Some("Enemy".to_owned()),
            mana_cost: Some(COST),
            projectile: None,
            clear_on_exit: false,
            clear_on_end: false,
            secondary: None,
            tertiary: None,
            slice_lasting_ms: None,
            attach_to_owner: false,
            siphon: false,
            blasts: Vec::new(),
            ahead_box: None,
            slice_life_ms: None,
            areas_from_ms: None,
            keeps_old_life: false,
            split: None,
            pulses: Vec::new(),
            structures: false,
            spares_downed: false,
            rain: None,
            touch: None,
            thrown: None,
            gifts: Vec::new(),
            trail: None,
            casts: Vec::new(),
        }
    }

    /// An area spell with a secondary spell opens both where it aims: the upgraded Slam's damage
    /// over time is its secondary's effect.
    #[test]
    fn an_area_spell_opens_its_secondary_spell_with_it() {
        let (mut world, caster) = spell_fight(&[MOB_X]);
        with_ground_effect(&mut world);
        let hex = SpellRow {
            radius_m: Some(SPLASH_M),
            damage_row: None,
            status_effects: vec![GROUND.to_owned()],
            ..spell()
        };
        let slam = SpellRow {
            radius_m: Some(SPLASH_M),
            cast_distance_m: Some(CASTER_X - MOB_X),
            secondary: Some(Box::new(hex)),
            ..spell()
        };
        world.cast_ability_spell(caster, "Test", &slam, CastKind::Plain, NOW);
        world.tick_spell_areas(NOW);
        let held = world.mob_effects.get(&mob_entity(0)).expect("effects");
        assert!(holds_effect(held, &world.content.status_effects, GROUND));
    }

    /// Oblivion (`VoidGauntlet_NullChamber_AoE`, client data): an area whose slice keeps it
    /// opens its secondary and its tertiary in its own area, with its radius, for as long as it
    /// lasts. Before, the damage over time took a point and one pass, and the empower never
    /// opened.
    #[test]
    fn an_area_opens_its_inner_spells_in_its_own_area_for_its_whole_life() {
        /// Off the aim, past a point's reach and inside the area.
        const OFF_AIM_M: f32 = 2.5;
        const LASTING_MS: u64 = 6_000;
        let (mut world, caster) = spell_fight(&[MOB_X, MOB_X + OFF_AIM_M]);
        with_ground_effect(&mut world);
        let inner = |id: &str, targets: &str| SpellRow {
            id: id.to_owned(),
            shape: None,
            radius_m: None,
            duration_ms: Some(-1),
            status_effects: vec![GROUND.to_owned()],
            target_types: Some(targets.to_owned()),
            ..spell()
        };
        let oblivion = SpellRow {
            radius_m: Some(SPLASH_M),
            cast_distance_m: Some(CASTER_X - MOB_X),
            duration_ms: Some(-1),
            target_types: Some("All".to_owned()),
            slice_lasting_ms: Some(LASTING_MS),
            secondary: Some(Box::new(inner("Dot", "Enemy"))),
            tertiary: Some(Box::new(inner("Empower", "Friend"))),
            ..spell()
        };
        world.cast_ability_spell(caster, "Test", &oblivion, CastKind::Plain, NOW);
        world.tick_spell_areas(NOW);
        assert_eq!(
            world.spell_areas.len(),
            3,
            "the area, its secondary and tertiary"
        );
        let rules = &world.content.status_effects;
        for mob in [mob_entity(0), mob_entity(1)] {
            let held = world.mob_effects.get(&mob).expect("effects");
            assert!(holds_effect(held, rules, GROUND), "mob {mob}");
        }
        world.tick_spell_areas(NOW + LASTING_MS - 1);
        assert_eq!(world.spell_areas.len(), 3, "open through its life");
        world.tick_spell_areas(NOW + LASTING_MS);
        assert!(world.spell_areas.is_empty(), "closed at its end");
    }

    /// Retail (`20261010-110909-222`, two walls): the haste of an Ice Shower (`BaseDuration` -1)
    /// goes off as its holder leaves the wall, and its remnant of 2 s goes on in the same change.
    /// Before, the haste never went off.
    #[test]
    fn the_haste_of_an_ice_shower_ends_as_its_holder_leaves_the_wall() {
        const HASTE: &str = "IceMagic_QuickShower";
        const REMNANT: &str = "IceMagic_QuickShower_Dur2";
        const REMNANT_S: f64 = 2.0;
        const WALL_MS: u64 = 7_000;
        const NO_END_S: f64 = -1.0;
        let (mut world, caster) = spell_fight(&[]);
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![
                    EffectSourceRow {
                        status_id: HASTE.to_owned(),
                        base_duration_s: Some(NO_END_S),
                        on_end: Some(REMNANT.to_owned()),
                        ..EffectSourceRow::default()
                    },
                    EffectSourceRow {
                        status_id: REMNANT.to_owned(),
                        base_duration_s: Some(REMNANT_S),
                        ..EffectSourceRow::default()
                    },
                ],
                ..StatusEffectSource::default()
            });
        let wall = SpellRow {
            cast_distance_m: Some(0.0),
            duration_ms: Some(-1),
            target_types: Some("All".to_owned()),
            slice_lasting_ms: Some(WALL_MS),
            clear_on_exit: true,
            clear_on_end: true,
            tertiary: Some(Box::new(SpellRow {
                shape: None,
                radius_m: None,
                duration_ms: Some(-1),
                status_effects: vec![HASTE.to_owned()],
                target_types: Some("Friend".to_owned()),
                ..spell()
            })),
            ..spell()
        };
        let held = |world: &SimWorld| {
            let player = world.world.get::<Player>(caster).expect("player");
            [HASTE, REMNANT]
                .map(|id| holds_effect(&player.status_effects, &world.content.status_effects, id))
        };
        world.cast_ability_spell(caster, "Test", &wall, CastKind::Plain, NOW);
        world.tick_spell_areas(NOW);
        assert_eq!(held(&world), [true, false], "in the wall");
        let limits = world.settings.limits;
        let mut body = world.world.get_mut::<Body>(caster).expect("body");
        let from = body.motion.position();
        let outside = Position {
            x: from.x + FAR_M,
            ..from
        };
        body.motion = Motion::new(outside, NOW, &limits);
        world.tick_spell_areas(NOW + TICK_MS);
        assert_eq!(held(&world), [false, true], "out of it");
    }

    /// No mana comes back while one stop of the script runs, nor for that time after it.
    #[test]
    fn a_stop_of_the_script_holds_the_mana() {
        const HALF_MANA: f32 = 50.0;
        const SECOND_MS: u64 = 1_000;
        let mut mana = Mana {
            current: HALF_MANA,
            ..Mana::default()
        };
        mana.regen(0);
        mana.script_regen(false);
        mana.script_regen(false);
        mana.regen(SECOND_MS);
        mana.script_regen(true);
        mana.regen(2 * SECOND_MS);
        assert!((mana.current - HALF_MANA).abs() < f32::EPSILON);
        mana.script_regen(true);
        mana.regen(3 * SECOND_MS);
        assert!((mana.current - (HALF_MANA + MANA_REGEN_PER_S)).abs() < 1e-3);
        mana.script_regen(false);
        mana.drop_script_stops();
        mana.regen(4 * SECOND_MS);
        assert!((mana.current - (HALF_MANA + 2.0 * MANA_REGEN_PER_S)).abs() < 1e-3);
    }

    #[test]
    fn mana_comes_back_in_steps_up_to_its_max() {
        let mut mana = Mana {
            current: 50.0,
            ..Mana::default()
        };
        mana.regen(0);
        mana.regen(1_000);
        assert!((mana.current - (50.0 + MANA_REGEN_PER_S)).abs() < 1e-3);
        assert_eq!(mana.take_change(), Some(mana.current));
        assert_eq!(mana.take_change(), None, "sent");
        mana.regen(100_000);
        assert!((mana.current - MANA_MAX).abs() < f32::EPSILON);
    }

    #[test]
    fn an_empty_mana_waits_its_delay_before_it_comes_back() {
        const EMPTY_AT_MS: u64 = 10_000;
        let mut mana = Mana {
            current: 0.0,
            ..Mana::default()
        };
        mana.regen(EMPTY_AT_MS);
        mana.regen(EMPTY_AT_MS + MANA_REGEN_DELAY_ON_EMPTY_MS - 1);
        assert_eq!(mana.current, 0.0, "in the delay");
        mana.regen(EMPTY_AT_MS + MANA_REGEN_DELAY_ON_EMPTY_MS + 1_000);
        assert!(
            (mana.current - MANA_REGEN_PER_S).abs() < 1e-3,
            "one second after the delay: {}",
            mana.current
        );
        mana.add(-mana.current);
        mana.regen(EMPTY_AT_MS + 2 * MANA_REGEN_DELAY_ON_EMPTY_MS);
        mana.regen(EMPTY_AT_MS + 3 * MANA_REGEN_DELAY_ON_EMPTY_MS - 1);
        assert_eq!(mana.current, 0.0, "a new delay at each empty");
    }

    /// the grenade's fuse (build 25810808)
    const GRENADE_FUSE_S: f32 = 1.5;
    const GRENADE_FUSE_MS: u64 = 1_500;

    /// A world with mobs at `xs` (the test spawns' line) and player 1 at [`CASTER_X`] looking
    /// west at them, after a tick that wakes them.
    fn spell_fight(xs: &[f32]) -> (SimWorld, Entity) {
        let mut world = world_with_spawns(xs.iter().map(|x| test_spawn(*x)).collect());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, CASTER_X);
        let entity = world.player_by_number(1).expect("player");
        world.world.get_mut::<Player>(entity).expect("player").view = Some(LookDir {
            yaw: FACING_WEST,
            pitch: 0.0,
        });
        tick(&mut world, NOW);
        (world, entity)
    }

    /// A bolt of [`BOLT_SPEED_MPS`] that hurts enemies by the sword row, splashing `splash_m`.
    fn bolt(splash_m: Option<f32>) -> SpellRow {
        SpellRow {
            id: "Spell_Test_Bolt".to_owned(),
            shape: None,
            radius_m: splash_m,
            cast_distance_m: None,
            damage_row: Some(DAMAGE_ROW.to_owned()),
            projectile: Some(SpellProjectile {
                range_m: BOLT_RANGE_M,
                radius_m: BOLT_RADIUS_M,
                drop_after_m: 0.0,
                flight: Some(Flight {
                    base_speed_mps: BOLT_SPEED_MPS,
                    extra_speed_mps: 0.0,
                    time_for_max_speed_s: 0.0,
                    gravity_mps2: 0.0,
                    lifetime_s: BOLT_LIFETIME_S,
                    launch: None,
                }),
                falloff: None,
                bounce: None,
            }),
            ..spell()
        }
    }

    /// The splitting grenade as a bolt: it bounces, and its three small grenades go off
    /// [`SMALL_BLAST_MS`] after they land.
    fn grenade() -> SpellRow {
        const SMALL_BLAST_MS: u64 = 1_000;
        let small = SpellRow {
            id: "Spell_Test_Small_Grenade".to_owned(),
            duration_ms: Some(100),
            blasts: vec![SpellBlast {
                after_ms: SMALL_BLAST_MS,
                until_ms: None,
                radius_m: SPLASH_M,
                damage_row: DAMAGE_ROW.to_owned(),
                on_impact: false,
                spares_downed: false,
            }],
            ..bolt(None)
        };
        let mut thrown = bolt(None);
        if let Some(projectile) = &mut thrown.projectile {
            projectile.bounce = Some(Bounce {
                count: 4,
                perpendicular: 0.46,
                parallel: 0.48,
            });
            if let Some(flight) = &mut projectile.flight {
                flight.lifetime_s = GRENADE_FUSE_S;
            }
        }
        SpellRow {
            secondary: Some(Box::new(small)),
            split: Some(SpellLaunch {
                angles_deg: vec![-120.0, 0.0, 120.0],
                min_up_m: vec![1.0; 3],
                max_up_m: vec![5.0; 3],
                z_offset_m: 0.2,
                distance_m: 10.0,
            }),
            ..thrown
        }
    }

    /// Casts the grenade after a press of ability key `key`.
    fn throw_grenade(world: &mut SimWorld, caster: Entity, key: usize) {
        world
            .world
            .get_mut::<Player>(caster)
            .expect("player")
            .ability_key = Some(key);
        world.cast_ability_spell(caster, "Test", &grenade(), CastKind::Plain, NOW);
        assert_eq!(world.bouncing_shots.len(), 1, "in the air");
    }

    /// Retail `8ff763d9bb3b605e`: the next press of its ability key sets a flying grenade off.
    #[test]
    fn a_second_press_sets_the_grenade_off_into_three() {
        let (mut world, caster) = spell_fight(&[]);
        throw_grenade(&mut world, caster, 1);
        world.player_swings_due(NOW + 100);
        world.ability_key_pressed(caster, 0, NOW + 100);
        assert_eq!(world.bouncing_shots.len(), 1, "another key");
        world.ability_key_pressed(caster, 1, NOW + 100);
        assert_eq!(world.bouncing_shots.len(), 3, "its small grenades");
    }

    #[test]
    fn a_grenade_goes_off_at_its_fuse_and_its_small_ones_open_where_they_end() {
        let (mut world, caster) = spell_fight(&[]);
        throw_grenade(&mut world, caster, 0);
        let fuse_ms = NOW + GRENADE_FUSE_MS;
        world.player_swings_due(fuse_ms - 1);
        assert_eq!(world.bouncing_shots.len(), 1, "not yet");
        world.player_swings_due(fuse_ms);
        assert_eq!(world.bouncing_shots.len(), 3, "its small grenades");
        world.player_swings_due(fuse_ms + LATER_MS);
        assert!(world.bouncing_shots.is_empty(), "the small ones ended");
        assert_eq!(world.spell_areas.len(), 3, "their blasts to come");
    }

    #[test]
    fn a_grenade_goes_off_on_a_mob_and_hits_it() {
        /// To the mob ([`CASTER_X`] - [`MOB_X`]) at [`BOLT_SPEED_MPS`], and a little.
        const GRENADE_FLIGHT_MS: u64 = 400;
        let (mut world, caster) = spell_fight(&[MOB_X]);
        throw_grenade(&mut world, caster, 0);
        assert_eq!(
            hit_mobs(world.player_swings_due(NOW + GRENADE_FLIGHT_MS)),
            vec![mob_entity(0)]
        );
        assert_eq!(world.bouncing_shots.len(), 3, "its small grenades");
    }

    /// The mobs hit in `results`.
    fn hit_mobs(results: Vec<Result<AttackOutcome, AttackRefusal>>) -> Vec<u64> {
        let mut mobs: Vec<u64> = results
            .into_iter()
            .filter_map(|result| match result {
                Ok(AttackOutcome::Hit { target, .. }) => Some(target),
                _ => None,
            })
            .collect();
        mobs.sort_unstable();
        mobs
    }

    #[test]
    fn a_projectile_spell_flies_to_the_first_mob_on_its_line_and_splashes() {
        let near = MOB_X + SPLASH_GAP_M;
        let (mut world, caster) = spell_fight(&[MOB_X, near]);
        let fired = world.cast_ability_spell(caster, "Test", &bolt(None), CastKind::Plain, NOW);
        assert!(fired.is_empty(), "on its way: {fired:?}");
        // 10 m less the near mob's gap at 30 m/s.
        let flight_ms = BOLT_FLIGHT_MS;
        assert!(
            hit_mobs(world.player_swings_due(NOW + flight_ms / 2)).is_empty(),
            "still flying"
        );
        assert_eq!(
            hit_mobs(world.player_swings_due(NOW + flight_ms)),
            vec![mob_entity(1)],
            "the nearer mob only"
        );
        let splash = bolt(Some(SPLASH_M));
        world.cast_ability_spell(caster, "Test", &splash, CastKind::Plain, NOW + LATER_MS);
        assert_eq!(
            hit_mobs(world.player_swings_due(NOW + LATER_MS + flight_ms)),
            vec![mob_entity(0), mob_entity(1)],
            "the splash takes the one behind"
        );
    }

    /// Live 2026-12-08 16:45:31.66 (input 3370 of the caster, a light cast of the life staff,
    /// no aim point): the camera 2.52 m over the feet, 6.94 m behind and 0.49 m right looked
    /// 0.119 rad down at a mob 14.65 m ahead and 0.51 m right, on a floor of the level. The
    /// orb flies to the point under the crosshair and meets the mob. Before, it flew along the
    /// camera's angles from the middle of the body and met the floor 8.3 m ahead: nine casts
    /// at 0.090 to 0.119 rad hurt nothing.
    #[test]
    fn a_projectile_spell_flies_to_the_mob_under_the_crosshair() {
        const LIVE_PITCH: f32 = 0.119_281_71;
        const MOB_AHEAD_M: f32 = 14.654_81;
        const CAMERA_BEHIND_M: f32 = 6.940_81;
        const CAMERA_UP_M: f32 = 2.520_29;
        /// The camera's place right of the mob's line (live: 0.487 m right of the caster, the
        /// mob 0.505 m right).
        const CAMERA_RIGHT_OF_MOB_M: f32 = 0.487_09 - 0.505_11;
        /// `Spell_LifeStaff_Light_Projectile_Heal` (build 25810808).
        const ORB_RANGE_M: f32 = 50.0;
        const ORB_RADIUS_M: f32 = 0.15;
        const ORB_SPEED_MPS: f32 = 100.0;
        const ORB_EXTRA_SPEED_MPS: f32 = 25.0;
        const ORB_LIFETIME_S: f32 = 0.5;
        let (mut world, caster) = spell_fight(&[CASTER_X - MOB_AHEAD_M]);
        let feet = world
            .world
            .get::<super::super::Body>(caster)
            .expect("body")
            .motion
            .position();
        world.ground = Arc::new(super::super::projectile::tests::SolidFloor(feet.z));
        {
            let mut player = world.world.get_mut::<Player>(caster).expect("player");
            player.view = Some(LookDir {
                yaw: FACING_WEST,
                pitch: LIVE_PITCH,
            });
            // Facing west, right is north.
            player.camera = Some(Position {
                x: feet.x + CAMERA_BEHIND_M,
                y: feet.y + CAMERA_RIGHT_OF_MOB_M,
                z: feet.z + CAMERA_UP_M,
            });
        }
        let orb = SpellRow {
            id: "Spell_LifeStaff_Light_Projectile_Heal".to_owned(),
            target_types: Some("All".to_owned()),
            projectile: Some(SpellProjectile {
                range_m: ORB_RANGE_M,
                radius_m: ORB_RADIUS_M,
                drop_after_m: 0.0,
                flight: Some(Flight {
                    base_speed_mps: ORB_SPEED_MPS,
                    extra_speed_mps: ORB_EXTRA_SPEED_MPS,
                    time_for_max_speed_s: 0.0,
                    gravity_mps2: 0.0,
                    lifetime_s: ORB_LIFETIME_S,
                    launch: None,
                }),
                falloff: None,
                bounce: None,
            }),
            ..bolt(None)
        };
        let fired = world.cast_ability_spell(caster, "Test", &orb, CastKind::Plain, NOW);
        assert!(fired.is_empty(), "on its way: {fired:?}");
        assert_eq!(
            hit_mobs(world.player_swings_due(NOW + BOLT_FLIGHT_MS)),
            vec![mob_entity(0)],
            "the orb meets the mob under the crosshair"
        );
    }

    /// A projectile spell on enemies with status effects and no damage row puts its effects on
    /// the mob it meets and hurts it not.
    #[test]
    fn an_effect_spell_without_a_damage_row_puts_its_effects_on_the_mob() {
        let (mut world, caster) = spell_fight(&[MOB_X]);
        with_ground_effect(&mut world);
        let curse = SpellRow {
            damage_row: None,
            status_effects: vec![GROUND.to_owned()],
            ..bolt(None)
        };
        let fired = world.cast_ability_spell(caster, "Test", &curse, CastKind::Plain, NOW);
        assert!(fired.is_empty(), "on its way: {fired:?}");
        assert!(
            hit_mobs(world.player_swings_due(NOW + LATER_MS)).is_empty(),
            "no hit"
        );
        let held = world.mob_effects.get(&mob_entity(0)).expect("effects");
        assert!(holds_effect(held, &world.content.status_effects, GROUND));
    }

    /// Ice Storm on a mob: its effect `IceMagic_IceStorm_Damage` (`HealthModifierDamageBased`
    /// -0.17, a tick each 0.33 s; build 25810808) takes the share of the caster's damage base
    /// each tick. Before, live 2026-12-03: the mob's effect held no hit, so the storm's ticks
    /// took nothing and only its first hit hurt.
    #[test]
    fn a_lasting_area_s_damage_effect_hurts_the_mob_each_tick_by_the_casters_damage() {
        const STORM_DAMAGE: &str = "IceMagic_IceStorm_Damage";
        const SHARE: f64 = -0.17;
        const TICK_S: f64 = 0.33;
        const STORM_MS: i64 = 10_000;
        const ONE_SECOND_MS: u64 = 1_000;
        /// Ticks at 0, 0.33, 0.66 and 0.99 s: the effect has no delay before its first tick.
        const TICKS_IN_ONE_SECOND: u32 = 4;
        let (mut world, caster) = spell_fight(&[MOB_X]);
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: STORM_DAMAGE.to_owned(),
                    tick_s: Some(TICK_S),
                    hit_share: Some(SHARE),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            });
        let storm = SpellRow {
            radius_m: Some(SPLASH_M),
            cast_distance_m: Some(CASTER_X - MOB_X),
            duration_ms: Some(STORM_MS),
            status_effects: vec![STORM_DAMAGE.to_owned()],
            ..spell()
        };
        world.cast_ability_spell(caster, "Test", &storm, CastKind::Raycast, NOW);
        world.tick_spell_areas(NOW);
        let mob = mob_entity(0);
        let health = |world: &SimWorld| world.mobs.get(mob).expect("mob").health.current();
        let before = health(&world);
        world.server_ms += ONE_SECOND_MS;
        world.tick_status_effects(NOW + ONE_SECOND_MS);
        // A tick of a few dozen points.
        let tick = (world.spell_damage_base(caster) * -SHARE).round() as u32;
        assert!(tick > 0, "the caster's damage base");
        assert_eq!(
            before - health(&world),
            tick * TICKS_IN_ONE_SECOND,
            "four ticks of {tick}"
        );
    }

    #[test]
    fn an_area_spell_hits_the_mobs_in_its_radius_ahead() {
        let (mut world, caster) = spell_fight(&[MOB_X, MOB_X - FAR_M]);
        let area = SpellRow {
            radius_m: Some(SPLASH_M),
            cast_distance_m: Some(CASTER_X - MOB_X),
            damage_row: Some(DAMAGE_ROW.to_owned()),
            ..spell()
        };
        let cast = world.cast_ability_spell(caster, "Test", &area, CastKind::Raycast, NOW);
        assert!(cast.is_empty(), "the area opens at the next pass");
        assert_eq!(
            hit_mobs(world.tick_spell_areas(NOW)),
            vec![mob_entity(0)],
            "not the far one"
        );
        assert!(
            hit_mobs(world.tick_spell_areas(NOW + TICK_MS)).is_empty(),
            "its row hits a mob once"
        );
    }

    /// The test world with the one status effect [`GROUND`] (30 s).
    fn with_ground_effect(world: &mut SimWorld) {
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: GROUND.to_owned(),
                    base_duration_s: Some(GROUND_EFFECT_S),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            });
    }

    fn holds_ground(world: &mut SimWorld, number: u64) -> bool {
        let entity = world.player_by_number(number).expect("player");
        let player = world.world.get::<Player>(entity).expect("player");
        holds_effect(
            &player.status_effects,
            &world.content.status_effects,
            GROUND,
        )
    }

    /// Retail (`FFA_KillNamedThenDie` 194 to 598 s, `Open World - file-sharing - GREATSWORD -
    /// BLUNDERBUSS cap` 219 s, `CTF_QueueAndJoin_PickUpSpeedHealthAndFlagThenDied` 274 s): the own
    /// player's place along and beside its Lingering Flow, and whether it held the effect then.
    #[test]
    fn a_box_ahead_of_its_caster_holds_the_players_retail_s_holds() {
        const AHEAD_M: f32 = 3.0;
        const PLACES: [([f32; 2], bool); 9] = [
            ([-3.0, 0.0], true),
            ([-0.82, -0.08], true),
            ([2.67, 2.21], true),
            ([-0.44, 1.60], true),
            ([5.35, 3.41], false),
            ([3.16, 4.46], false),
            ([-1.95, -4.31], false),
            ([7.06, 0.14], false),
            ([-6.54, 1.24], false),
        ];
        for ([along_m, beside_m], held) in PLACES {
            let (mut world, caster) = spell_fight(&[]);
            with_ground_effect(&mut world);
            let flow = SpellRow {
                shape: Some("Box".to_owned()),
                cast_distance_m: None,
                duration_ms: Some(GROUND_MS),
                status_effects: vec![GROUND.to_owned()],
                target_types: Some("Friend".to_owned()),
                ahead_box: Some(AheadBox {
                    ahead_m: AHEAD_M,
                    half_width_m: 3.0,
                    half_length_m: 5.0,
                }),
                ..spell()
            };
            world.cast_ability_spell(caster, "Test", &flow, CastKind::Plain, NOW);
            {
                let limits = world.settings.limits;
                let mut body = world.world.get_mut::<Body>(caster).expect("body");
                let from = body.motion.position();
                // Facing west, right is north.
                let at = Position {
                    x: from.x - AHEAD_M - along_m,
                    y: from.y + beside_m,
                    ..from
                };
                body.motion = Motion::new(at, NOW, &limits);
            }
            world.tick_spell_areas(NOW);
            assert_eq!(
                holds_ground(&mut world, 1),
                held,
                "{along_m} m along, {beside_m} m beside"
            );
        }
    }

    #[test]
    fn a_lasting_area_holds_its_effects_on_the_players_in_it_until_they_leave_or_it_ends() {
        let (mut world, caster) = spell_fight(&[]);
        with_ground_effect(&mut world);
        join(&mut world, 2, CASTER_X + 1.0);
        let ground = SpellRow {
            radius_m: Some(SPLASH_M),
            cast_distance_m: Some(0.0),
            duration_ms: Some(GROUND_MS),
            status_effects: vec![GROUND.to_owned()],
            target_types: Some("Friend".to_owned()),
            clear_on_exit: true,
            clear_on_end: true,
            ..spell()
        };
        world.cast_ability_spell(caster, "Test", &ground, CastKind::Raycast, NOW);
        world.tick_spell_areas(NOW);
        assert!(holds_ground(&mut world, 1) && holds_ground(&mut world, 2));
        let away = nw_bus::Point {
            x: CASTER_X + FAR_M,
            y: 10.0,
            z: 50.0,
        };
        world.teleport_player(2, away, NOW + TICK_MS);
        world.tick_spell_areas(NOW + TICK_MS);
        assert!(!holds_ground(&mut world, 2), "it left");
        assert!(holds_ground(&mut world, 1), "still in it");
        world.tick_spell_areas(NOW + GROUND_MS as u64);
        assert!(!holds_ground(&mut world, 1), "the area ended");
        assert!(world.spell_areas.is_empty());
    }

    /// A level with one wall across the caster's line west of it, at `wall_x`, over a floor at
    /// `floor_z`.
    struct WestWall {
        wall_x: f32,
        floor_z: f32,
    }

    impl nw_sim_core::Ground for WestWall {
        fn height_at(&self, _x: f32, _y: f32) -> Option<f32> {
            Some(self.floor_z)
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            let run = to.x - from.x;
            if run.abs() <= f32::EPSILON || (from.x - self.wall_x) * (to.x - self.wall_x) > 0.0 {
                return None;
            }
            let share = (self.wall_x - from.x) / run;
            let at = Position {
                x: self.wall_x,
                y: from.y + (to.y - from.y) * share,
                z: from.z + (to.z - from.z) * share,
            };
            Some((at, None))
        }
    }

    /// A heal bolt on friends puts its effects on the friend on its line, and not on one behind
    /// a wall: the bolt stops at the wall, as one at a mob does.
    #[test]
    fn a_heal_bolt_reaches_a_friend_in_the_open_and_not_one_behind_a_wall() {
        const FRIEND_AHEAD_M: f32 = 8.0;
        const WALL_AHEAD_M: f32 = 4.0;
        let heal = SpellRow {
            damage_row: None,
            status_effects: vec![GROUND.to_owned()],
            target_types: Some("Friend".to_owned()),
            ..bolt(None)
        };
        for (walled, heals) in [(false, true), (true, false)] {
            let (mut world, caster) = spell_fight(&[]);
            with_ground_effect(&mut world);
            join(&mut world, 2, CASTER_X - FRIEND_AHEAD_M);
            if walled {
                let floor_z = world
                    .world
                    .get::<super::super::Body>(caster)
                    .expect("body")
                    .motion
                    .position()
                    .z;
                world.ground = Arc::new(WestWall {
                    wall_x: CASTER_X - WALL_AHEAD_M,
                    floor_z,
                });
            }
            world.cast_ability_spell(caster, "Test", &heal, CastKind::Plain, NOW);
            world.tick_abilities(NOW + LATER_MS);
            assert_eq!(holds_ground(&mut world, 2), heals, "walled: {walled}");
        }
    }

    #[test]
    fn lifestaff_lights_embrace_self_cast_and_solo_cast_land_on_caster() {
        // Live 2026-12-05 (`live-20261205a` 01:00:26 UTC): `Spell_LifeStaff_LightsEmbrace`
        // (`radius_m = 0.5`, `cast_distance_m = 25.0`, `target_types = "Friend"`) landed 1.08 m
        // ahead on the ground and missed the solo caster, and `*_SelfCast` spells also carry
        // `cast_distance_m = 25.0`. Both must place the heal area on `caster.from` when solo.
        let (mut world, caster) = spell_fight(&[]);
        with_ground_effect(&mut world);
        let lights_embrace = SpellRow {
            id: "Spell_LifeStaff_LightsEmbrace".to_owned(),
            radius_m: Some(0.5),
            cast_distance_m: Some(25.0),
            duration_ms: Some(500),
            status_effects: vec![GROUND.to_owned()],
            target_types: Some("Friend".to_owned()),
            ..spell()
        };
        world.cast_ability_spell(
            caster,
            "Ability_Life_Staff_LightsEmbrace",
            &lights_embrace,
            CastKind::Raycast,
            NOW,
        );
        world.tick_spell_areas(NOW);
        assert!(
            holds_ground(&mut world, 1),
            "solo Light's Embrace must heal the caster"
        );

        let (mut self_world, self_caster) = spell_fight(&[]);
        with_ground_effect(&mut self_world);
        join(&mut self_world, 2, CASTER_X - 10.0);
        let self_embrace = SpellRow {
            id: "Spell_LifeStaff_LightsEmbrace_Self".to_owned(),
            ..lights_embrace
        };
        self_world.cast_ability_spell(
            self_caster,
            "Ability_Life_Staff_LightsEmbrace_SelfCast",
            &self_embrace,
            CastKind::Plain,
            NOW,
        );
        self_world.tick_spell_areas(NOW);
        assert!(
            holds_ground(&mut self_world, 1),
            "explicit SelfCast must heal the caster even when another friend is ahead"
        );
        assert!(
            !holds_ground(&mut self_world, 2),
            "explicit SelfCast must not jump to the far friend"
        );
    }

    /// A mob's spell area hits each player in it once by its row of the mob's damage table,
    /// and its self buff holds on the mob that cast it.
    #[test]
    fn a_mob_spell_area_hits_the_players_in_it_once_and_its_self_buff_holds_on_the_mob() {
        use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE};
        let (mut world, _) = spell_fight(&[MOB_X]);
        with_ground_effect(&mut world);
        join(&mut world, 2, MOB_X + 1.0);
        let mob = mob_entity(0);
        let at = world.mobs.get(mob).expect("mob").position;
        let blast = SpellRow {
            radius_m: Some(SPLASH_M),
            damage_row: Some(TEST_MOB_ROW.to_owned()),
            ..spell()
        };
        let area = |spell: &SpellRow| {
            SpellArea::of_mob(
                mob,
                Some(TEST_MOB_TABLE.to_owned()),
                spell,
                (at, 0.0),
                NOW,
                1.0,
            )
        };
        world.open_spell_area(area(&blast));
        assert!(world.tick_spell_areas(NOW).is_empty(), "no player attack");
        let hits = world.take_spell_area_mob_hits();
        assert!(
            matches!(hits.as_slice(), [AttackOutcome::Hit { target: 2, .. }]),
            "the near player only: {hits:?}"
        );
        world.tick_spell_areas(NOW + TICK_MS);
        assert!(world.take_spell_area_mob_hits().is_empty(), "once");
        let buff = SpellRow {
            status_effects: vec![GROUND.to_owned()],
            target_types: Some(SELF_TARGET.to_owned()),
            ..spell()
        };
        world.open_spell_area(area(&buff));
        world.tick_spell_areas(NOW + TICK_MS);
        let held = world.mob_effects.get(&mob).expect("effects");
        assert!(holds_effect(held, &world.content.status_effects, GROUND));
        assert!(!holds_ground(&mut world, 2), "not on the player");
    }

    /// Before, a spell's effects came without a heal base, so the life staff's heals
    /// (`HealthModifierDamageBased`) changed no health.
    #[test]
    fn the_heal_base_of_a_spell_is_the_casters_weapon_damage() {
        let (world, caster) = spell_fight(&[]);
        assert!((world.spell_heal_base(caster) - TEST_SWORD_DAMAGE).abs() < f64::EPSILON);
    }

    /// The healer and the healed of [`healed_in_a_second`].
    const HEALER: u64 = 1;
    /// `Status_Ability_Lifestaff_SacredGround`: `HealthModifierDamageBased` 0.16, `TickRate` 1,
    /// `UseHealScalingValue`.
    const SACRED_GROUND: &str = "Status_Ability_Lifestaff_SacredGround";
    const SACRED_GROUND_SHARE: f64 = 0.16;
    /// `Celestial_Heal_Self`: a heal without `UseHealScalingValue` (share 0.24).
    const PLAIN_HEAL: &str = "Celestial_Heal_Self";
    const PLAIN_HEAL_SHARE: f64 = 0.24;
    /// `Status_Ability_Lifestaff_SacredGround_Upgrade2`: `NonConsumableHealMod` 0.5.
    const UPGRADE_2: &str = "Status_Ability_Lifestaff_SacredGround_Upgrade2";
    /// `LifeStaff_IncreasedHealing_Passive`: `NonConsumableHealMod` 0.1.
    const STAFF_PASSIVE: &str = "LifeStaff_IncreasedHealing_Passive";
    /// `ATB_Foc_Bonus_250_1_Effect`: `HealScalingValueMultiplier` 0.01, `StackMax` 15; retail
    /// held 3 stacks from 717.507 s.
    const FOCUS_250_BONUS: &str = "ATB_Foc_Bonus_250_1_Effect";
    const FOCUS_250_STACKS: usize = 3;
    /// `Status_StatSwap_OutgoingHealing`: `HealScalingValueMultiplier` 0.01; the perk's
    /// `ScalingPerGearScore` `0,600:0.008,726:0.00` gives potency 1.2 at gear score 625.
    const OUTGOING_HEALING: &str = "Status_StatSwap_OutgoingHealing";
    const OUTGOING_HEALING_POTENCY: f64 = 1.2;
    /// `LifeStaffT5`: `BaseDamage`.
    const LIFE_STAFF_DAMAGE: f64 = 55.0;
    /// The gear score of retail's `2hStaffLife_ConquerorsMercyT5_V2` (`general-other-01`, the
    /// own paperdoll at 1792964398337).
    const RETAIL_STAFF_GEAR_SCORE: u32 = 625;
    /// `javelindata_attributefocus`: `ScalingValue` at Focus 5 and 250.
    const FOCUS_HEAL_AT_5: f64 = 0.0;
    const FOCUS_HEAL_AT_250: f64 = 5.619;
    const BASE_ATTRIBUTE: i64 = 5;
    const MAX_ATTRIBUTE: i64 = 500;
    /// The experience between two levels of the test progression.
    const LEVEL_STEP: u32 = 10;
    const LEVELS: u32 = 65;
    /// The health the player starts the heal with: two ticks fit below its max.
    const LEFT_HEALTH: u32 = 1;
    /// The heal's ticks run one a second (`TickRate` 1).
    const HEAL_TICK_MS: u64 = 1_000;
    const HEAL_TICK_S: f64 = 1.0;
    /// The server time of the cast.
    const HEAL_START_MS: u64 = 1_000;
    /// `NonConsumableHealMod` of [`UPGRADE_2`] and of [`STAFF_PASSIVE`].
    const UPGRADE_2_HEAL_MOD: f64 = 0.5;
    const STAFF_PASSIVE_HEAL_MOD: f64 = 0.1;
    /// `HealScalingValueMultiplier` of [`FOCUS_250_BONUS`] and of [`OUTGOING_HEALING`].
    const OUTGOING_HEAL_MOD: f64 = 0.01;
    /// `StackMax` of [`FOCUS_250_BONUS`].
    const FOCUS_250_STACK_MAX: i64 = 15;
    /// The Focus values of the `ScalingValue` rows.
    const BASE_FOCUS: u32 = 5;
    const RETAIL_FOCUS: u32 = 250;
    /// The VM player of 2026-11-26 01:46: level 22, its staff at gear score 800 (heal base
    /// 209.497 in the sim log).
    const VM_LEVEL: u32 = 22;
    const VM_STAFF_GEAR_SCORE: u32 = 800;

    /// The health player [`HEALER`] at `level` with `focus` Focus gets in one second from the
    /// spell `effect` it cast on itself with the heal base `heal_base`, while it holds `held`
    /// (id, potency, applications).
    fn healed_in_a_second(
        level: u32,
        focus: u32,
        heal_base: f64,
        effect: &str,
        held: &[(&str, f64, usize)],
    ) -> u32 {
        use nw_content::attribute_damage::AttributeDamage;
        use nw_content::character_points::{ATTRIBUTE_NAMES, CharacterPoints, PointRow};
        use nw_content::progression::Progression;

        use crate::world::Vitals;
        use crate::world::tests::world;

        let row = |id: &str| EffectSourceRow {
            status_id: id.to_owned(),
            ..EffectSourceRow::default()
        };
        let heal = |id: &str, share: f64, scales_with_healer: bool| EffectSourceRow {
            base_duration_s: Some(GROUND_EFFECT_S),
            tick_s: Some(HEAL_TICK_S),
            hit_share: Some(share),
            scales_with_healer,
            ..row(id)
        };
        let mut world = world();
        {
            let content = Arc::make_mut(&mut world.content);
            content.status_effects = StatusEffectRules::build(StatusEffectSource {
                effects: vec![
                    heal(SACRED_GROUND, SACRED_GROUND_SHARE, true),
                    heal(PLAIN_HEAL, PLAIN_HEAL_SHARE, false),
                    EffectSourceRow {
                        non_consumable_heal_mod: Some(UPGRADE_2_HEAL_MOD),
                        ..row(UPGRADE_2)
                    },
                    EffectSourceRow {
                        non_consumable_heal_mod: Some(STAFF_PASSIVE_HEAL_MOD),
                        ..row(STAFF_PASSIVE)
                    },
                    EffectSourceRow {
                        outgoing_heal_mod: Some(OUTGOING_HEAL_MOD),
                        stack_max: Some(FOCUS_250_STACK_MAX),
                        ..row(FOCUS_250_BONUS)
                    },
                    EffectSourceRow {
                        outgoing_heal_mod: Some(OUTGOING_HEAL_MOD),
                        ..row(OUTGOING_HEALING)
                    },
                ],
                ..StatusEffectSource::default()
            });
            let focus = usize::try_from(FOCUS).expect("index");
            content.attribute_damage = AttributeDamage::new([]).with_heal_values([
                (focus, BASE_FOCUS, FOCUS_HEAL_AT_5),
                (focus, RETAIL_FOCUS, FOCUS_HEAL_AT_250),
            ]);
            content.progression = Progression::build(
                (0..LEVELS).map(|level| (i64::from(level), i64::from(level * LEVEL_STEP))),
                [],
                [],
            );
            content.progression.points = CharacterPoints::build(
                Vec::new(),
                ATTRIBUTE_NAMES
                    .iter()
                    .flat_map(|name| [(*name, BASE_ATTRIBUTE), (*name, MAX_ATTRIBUTE)])
                    .collect::<Vec<_>>(),
                [],
                [],
                [],
                std::iter::empty::<PointRow<'_>>(),
            );
        }
        join(&mut world, HEALER, 0.0);
        let entity = world.player_by_number(HEALER).expect("player");
        let base = u32::try_from(BASE_ATTRIBUTE).expect("base");
        {
            let rules = Arc::clone(&world.content);
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.experience = (level - 1) * LEVEL_STEP;
            player.attributes = Attributes::of(&[(FOCUS, focus - base)], 0);
            for (id, potency, applications) in held {
                for _ in 0..*applications {
                    assert!(player.status_effects.add_by_id(
                        &rules.status_effects,
                        id,
                        *potency,
                        HEALER,
                        HEAL_START_MS
                    ));
                }
            }
        }
        let start = {
            let mut vitals = world.world.get_mut::<Vitals>(entity).expect("vitals");
            let hurt = vitals.health.max() - LEFT_HEALTH;
            vitals.health.take(hurt);
            vitals.health.current()
        };
        world.server_ms = HEAL_START_MS;
        world.spell_effects_on_player(
            entity,
            &[effect.to_owned()],
            SpellGiver::plain(HEALER, heal_base),
            false,
        );
        let health = |world: &mut SimWorld, at_ms: u64| {
            world.server_ms = at_ms;
            world.tick_status_effects(NOW);
            world
                .world
                .get::<Vitals>(entity)
                .expect("vitals")
                .health
                .current()
        };
        let first = health(&mut world, HEAL_START_MS);
        assert!(first > start, "the first tick heals at once");
        health(&mut world, HEAL_START_MS + HEAL_TICK_MS) - first
    }

    /// Retail `general-other-01` from 727.537 s: the own player (level 65, Focus 250, the
    /// gear score 625 life staff, Sacred Ground's `Upgrade2` and the staff passive held, 3
    /// stacks of the Focus 250 bonus and the staff's outgoing healing perk) healed 356.69 a
    /// second in its own Sacred Ground (727.203 to 728.172 s and 729.205 to 730.188 s). The rule
    /// gives 354.0, 0.75 % short (Unknown: the rest); before, the heal took the weapon damage
    /// alone and gave 33.5 a second to a level 22 player.
    #[test]
    fn a_heal_that_scales_with_its_healer_takes_its_level_focus_and_heal_mods() {
        /// Retail's heal a second.
        const RETAIL_HEAL: f64 = 356.69;
        /// What the rule gives for it, and how far from retail the test lets it be.
        const RULE_HEAL: u32 = 354;
        const RETAIL_GAP: f64 = 0.01;
        let staff = LIFE_STAFF_DAMAGE * weapon_damage_scale(RETAIL_STAFF_GEAR_SCORE);
        let retail = healed_in_a_second(
            LEVELS,
            RETAIL_FOCUS,
            staff,
            SACRED_GROUND,
            &[
                (UPGRADE_2, OWN_EFFECT_POTENCY, 1),
                (STAFF_PASSIVE, OWN_EFFECT_POTENCY, 1),
                (FOCUS_250_BONUS, OWN_EFFECT_POTENCY, FOCUS_250_STACKS),
                (OUTGOING_HEALING, OUTGOING_HEALING_POTENCY, 1),
            ],
        );
        assert!(retail.abs_diff(RULE_HEAL) <= 1, "{retail}");
        assert!((f64::from(retail) / RETAIL_HEAL - 1.0).abs() < RETAIL_GAP);
        // The VM player at Focus 5: 0.16 x 209.5 x 1.525.
        const LEVEL_22_HEAL: u32 = 51;
        let staff_800 = LIFE_STAFF_DAMAGE * weapon_damage_scale(VM_STAFF_GEAR_SCORE);
        assert_eq!(
            healed_in_a_second(VM_LEVEL, BASE_FOCUS, staff_800, SACRED_GROUND, &[]),
            LEVEL_22_HEAL
        );
        // A heal without `UseHealScalingValue` keeps the plain base: 0.24 x 209.5.
        const PLAIN_HEAL_AMOUNT: u32 = 50;
        assert_eq!(
            healed_in_a_second(VM_LEVEL, BASE_FOCUS, staff_800, PLAIN_HEAL, &[]),
            PLAIN_HEAL_AMOUNT
        );
    }

    /// `general-other-01` at 79.810 s: no aim point, the camera 4.70 m over the floor, the
    /// look 0.6977 down; retail's Sacred Ground opened 0.15 m from where that look meets the
    /// floor. At 663.957 s the input carried the aim point, 0.11 m from the spell.
    #[test]
    fn an_area_spell_opens_at_the_aim_point_or_where_the_look_meets_the_floor() {
        const REACH_M: f32 = 25.0;
        const CAMERA_HEIGHT_M: f32 = 4.70;
        const PITCH: f32 = 0.697_677_43;
        let (world, entity) = spell_fight(&[]);
        let caster = world.caster(entity).expect("caster");
        let from = caster.from;
        let looking = Caster {
            view: Some(LookDir {
                yaw: 0.0,
                pitch: PITCH,
            }),
            camera: Some(Position {
                z: from.z + CAMERA_HEIGHT_M,
                ..from
            }),
            aim: None,
            ..world.caster(entity).expect("caster")
        };
        let floor = aimed_point(&*world.ground, &looking, REACH_M, NOW);
        let along_m = CAMERA_HEIGHT_M / PITCH.tan();
        assert!((floor.y - (from.y + along_m)).abs() < 0.01 && (floor.x - from.x).abs() < 0.01);
        assert!((floor.z - from.z).abs() < f32::EPSILON);
        let aim = Position {
            x: from.x + 3.0,
            y: from.y + 4.0,
            z: from.z,
        };
        let aiming = Caster {
            aim: Some((aim, NOW)),
            ..world.caster(entity).expect("caster")
        };
        assert_eq!(
            aimed_point(&*world.ground, &aiming, REACH_M, NOW + AIM_POINT_MS),
            aim
        );
        let stale = aimed_point(&*world.ground, &aiming, REACH_M, NOW + AIM_POINT_MS + 1);
        assert_ne!(stale, aim, "an old aim point is not the cast's");
        let far = Caster {
            aim: Some((
                Position {
                    x: from.x + 2.0 * REACH_M,
                    ..from
                },
                NOW,
            )),
            ..world.caster(entity).expect("caster")
        };
        let clamped = aimed_point(&*world.ground, &far, REACH_M, NOW);
        assert!((clamped.horizontal_distance(from) - REACH_M).abs() < 0.01);
        let high = Caster {
            aim: Some((
                Position {
                    z: from.z + 2.0 * REACH_M,
                    ..aim
                },
                NOW,
            )),
            ..world.caster(entity).expect("caster")
        };
        let lowered = aimed_point(&*world.ground, &high, REACH_M, NOW);
        assert!((lowered.z - (from.z + REACH_M)).abs() < 0.01);
    }

    /// Ground that rises northward from the caster: `RISE` metres per metre.
    struct Slope {
        base_m: f32,
        from_y: f32,
    }

    /// The slope's rise per metre north.
    const RISE: f32 = 0.25;

    impl Ground for Slope {
        fn height_at(&self, _x: f32, y: f32) -> Option<f32> {
            Some(self.base_m + (y - self.from_y).max(0.0) * RISE)
        }
    }

    /// A look down a slope that rises ahead meets the slope, nearer than a flat floor at the
    /// caster's height would be (Rain of Arrows sends no aim point: the look on the level's real
    /// ground places it, [`look_meets_level`]). Live 2026-11-21: the server placed every rain on
    /// a flat floor at its caster's height.
    #[test]
    fn a_spell_without_an_aim_point_opens_where_the_look_meets_a_rising_ground() {
        const REACH_M: f32 = 50.0;
        const CAMERA_HEIGHT_M: f32 = 5.0;
        const PITCH: f32 = 0.3;
        /// The terrain walk finds the entry within its halvings.
        const NEAR_M: f32 = 0.01;
        let (world, entity) = spell_fight(&[]);
        let caster = world.caster(entity).expect("caster");
        let from = caster.from;
        let looking = Caster {
            view: Some(LookDir {
                yaw: 0.0,
                pitch: PITCH,
            }),
            camera: Some(Position {
                z: from.z + CAMERA_HEIGHT_M,
                ..from
            }),
            aim: None,
            ..caster
        };
        let slope = Slope {
            base_m: from.z,
            from_y: from.y,
        };
        let at = aimed_point(&slope, &looking, REACH_M, NOW);
        // The look falls `sin` per metre while the slope rises `RISE * cos`: they meet at `t`.
        let along_m = CAMERA_HEIGHT_M / (PITCH.sin() + RISE * PITCH.cos());
        let expected_y = from.y + along_m * PITCH.cos();
        assert!(
            (at.y - expected_y).abs() < NEAR_M && (at.x - from.x).abs() < NEAR_M,
            "on the slope: {at:?}, expected y {expected_y}"
        );
        let flat_y = from.y + CAMERA_HEIGHT_M / PITCH.tan();
        assert!(at.y < flat_y, "nearer than the flat floor at {flat_y}");
        assert!(
            (at.z - slope.height_at(at.x, at.y).expect("height")).abs() < NEAR_M,
            "on the ground's height"
        );
    }

    /// The retail Rain of Arrows of the `Hive_firestaff_and_bow_skill_tree` ledger at
    /// 230.128 s (`spellplace`, 2026-11-21): the camera at (4345.212, 6451.484, 133.646), the
    /// look yaw -0.9535 and pitch 0.6935, no aim point; the rain opened at (4350.21, 6455.00).
    /// The look on the real ground of the open world, its terrain and its solids, gives that
    /// place.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_retail_rain_of_arrows_opens_where_the_look_meets_the_real_ground() {
        const OPEN_WORLD_LEVEL: &str = "newworld_vitaeeterna";
        const REACH_M: f32 = 50.0;
        const CASTER: Position = Position {
            x: 4347.75,
            y: 6453.90,
            z: 128.422_74,
        };
        const CAMERA: Position = Position {
            x: 4345.212,
            y: 6451.484,
            z: 133.646_15,
        };
        const LOOK: LookDir = LookDir {
            yaw: -0.953_475_8,
            pitch: 0.693_490_1,
        };
        const RETAIL_RAIN: [f32; 2] = [4350.21, 6455.00];
        /// Within this of retail's place: the look and the camera of the input came 33 ms
        /// before the spell, and the look on the floor gave retail's places to 0.08 to 0.27 m in
        /// `general-other-01` (live 2026-11-21 study: 0.23 m here; on the terrain alone, under
        /// the structure the caster stood on, 2.06 m).
        const NEAR_M: f32 = 0.3;
        // The live sim's ground (`run::load_level`): the terrain and the level's solids. The
        // caster stood 1.6 m over the terrain, on a structure, and the rain opened on it.
        let (level, _) = nw_sim_core::test_support::installed_player_ground(OPEN_WORLD_LEVEL);
        let (world, entity) = spell_fight(&[]);
        let caster = Caster {
            from: CASTER,
            view: Some(LOOK),
            camera: Some(CAMERA),
            aim: None,
            ..world.caster(entity).expect("caster")
        };
        let at = aimed_point(&level, &caster, REACH_M, NOW);
        let off_m = (at.x - RETAIL_RAIN[0]).hypot(at.y - RETAIL_RAIN[1]);
        assert!(off_m < NEAR_M, "{off_m} m from retail's rain: {at:?}");
    }

    /// Retail spawns a projectile entity per shot (projectile study 2026-11-11): a card of the
    /// slice and its projectile state, the time anchor two ticks later, the hit on the state,
    /// and the entity gone its stuck lifetime and one second after the hit.
    #[test]
    fn a_shot_spawns_its_projectile_entity_and_shows_its_hit() {
        const SHOTS: &str = r#"{"shots": [
            {"damage_row": "BowAttack_Hipshot", "row_index": 178,
             "asset": "62020140260a501ba88c5f0f781b76e4", "component": 1,
             "position_component": null, "ranged_attack": 250, "weapon_effect": true,
             "base_speed_mps": 100.0, "flying_lifetime_s": 10.0, "stuck_lifetime_s": 8.0}]}"#;
        const ATTACK: u64 = 250;
        const ROW: &str = "BowAttack_Hipshot";
        const NEAR_M: f32 = 1.0;
        const ANCHOR_MS: u64 = 66;
        const FLIGHT_MS: u64 = 300;
        const STUCK_MS: u64 = 8_000;
        const AFTER_END_MS: u64 = 1_000;
        const MOB_NUMBER: u64 = 7;
        let (mut world, caster) = spell_fight(&[]);
        Arc::make_mut(&mut world.content).shot_entities =
            nw_content::shot_entities::ShotEntities::parse(SHOTS).expect("shots");
        let from = world.caster(caster).expect("caster").from;
        let north = AimLine {
            yaw: 0.0,
            pitch: 0.0,
        };
        assert_eq!(
            world.spawn_shot_entity(
                caster,
                (ShotSource::Clip("No_Such_Row", ATTACK), None),
                (from, north),
                NOW
            ),
            None,
            "a row without an entity"
        );
        let number = world
            .spawn_shot_entity(
                caster,
                (ShotSource::Clip(ROW, ATTACK), Some(ROW)),
                (from, north),
                NOW,
            )
            .expect("the arrow");
        assert_eq!(
            world
                .stations
                .numbers_near(from, NEAR_M)
                .collect::<Vec<_>>(),
            [number]
        );
        let state = |world: &SimWorld| {
            let slot = crate::world::slots::Slot {
                interest: 1,
                new: true,
            };
            let group = world.stations.group(number, slot).expect("its card");
            assert!(matches!(
                group.members[0].state,
                MemberState::GdeMetadata(_)
            ));
            group
                .members
                .iter()
                .find_map(|member| match member.state {
                    MemberState::Projectile(state) => Some((member.component, state)),
                    _ => None,
                })
                .expect("its projectile state")
        };
        let (component, card) = state(&world);
        assert_eq!(component, 1, "the slice's component");
        assert_eq!(
            (card.ranged_attack, card.damage_row),
            (Some(250), Some(178))
        );
        let velocity = card.velocity.expect("velocity");
        assert!(velocity[0].abs() < 0.01 && (velocity[1] - 100.0).abs() < 0.01);
        assert!(card.owner.is_some() && card.weapon_effect.is_some());
        assert_eq!(card.time_anchor_us, None, "the anchor comes later");
        let known = crate::world::slots::Slot {
            interest: 1,
            new: false,
        };
        assert_eq!(world.stations.group(number, known), None, "no change yet");
        world.tick_shot_entities(NOW + ANCHOR_MS);
        assert!(state(&world).1.time_anchor_us.is_some());
        let change = world.stations.group(number, known).expect("the anchor");
        assert_eq!(change.members.len(), 1, "the changed state alone");
        world.shot_entity_hit(number, (MOB_NUMBER, None), from, NOW + FLIGHT_MS);
        let hit = state(&world).1;
        assert!(hit.collided_with.is_some() && hit.flags.is_some());
        world.tick_shot_entities(NOW + FLIGHT_MS + STUCK_MS + AFTER_END_MS - 1);
        assert_eq!(world.stations.numbers_near(from, NEAR_M).count(), 1);
        world.tick_shot_entities(NOW + FLIGHT_MS + STUCK_MS + AFTER_END_MS);
        assert_eq!(
            world.stations.numbers_near(from, NEAR_M).count(),
            0,
            "gone after its stuck lifetime"
        );
    }

    /// A Sacred Ground entity (slice `spell_aoe_heal_foe`, `AbilityInstanceType` 3, limit 1 in
    /// the player slice) fills child 15 of the caster's state 2267 with its raw id while it is
    /// in the world (retail `20260927-223955-324` 234.425 to 246.422 s); a second one puts the
    /// first out.
    #[test]
    fn a_typed_spell_entity_is_tracked_as_an_ability_instance_of_its_caster() {
        use nw_messages::ability_instances::{AbilityInstance, AbilityInstanceTrackingState};
        const SLICES: &str = r#"{"spells": [{
            "spell": 2055668591,
            "asset": "094588f7778354589543449b79e2a386",
            "spell_component": 1,
            "ownership_component": 2,
            "position_component": null,
            "members": ["0483310103420000"],
            "unfilled": [],
            "cards": 1
        }]}"#;
        const INSTANCES: &str = r#"{"limits": {"3": 1}, "slices": {
            "094588f7778354589543449b79e2a386": {
                "path": "slices/items/weapons/spell_aoe_heal_foe.dynamicslice",
                "instance_type": 3
            }}}"#;
        const SACRED_GROUND_CHILD: u8 = 15;
        let (mut world, caster) = spell_fight(&[]);
        let ground = SpellRow {
            cast_distance_m: Some(0.0),
            duration_ms: Some(GROUND_MS),
            target_types: Some("Friend".to_owned()),
            ..spell()
        };
        let content = Arc::make_mut(&mut world.content);
        content.spell_slices =
            nw_content::spell_slices::SpellSlices::parse(SLICES).expect("slices");
        content.ability_instances = serde_json::from_str(INSTANCES).expect("instances");
        let sent = |world: &mut SimWorld| {
            let member = world
                .world
                .get_mut::<Player>(caster)
                .expect("caster")
                .abilities
                .instances
                .take_member(false)?;
            let MemberState::Recorded { body, .. } = member.state else {
                panic!("a recorded body");
            };
            let mut reader = nw_messages::wire::Reader::new(&body);
            AbilityInstanceTrackingState::read(&mut reader).ok()
        };
        // The raw id on the card of the spell entity of slot key `number`, while it is placed.
        let card_ref = |world: &SimWorld, number: u64| {
            world.stations.members(number)?.iter().find_map(|member| {
                match (&member.state, member.component) {
                    (MemberState::GdeMetadata(card), super::super::crafting::CARD_COMPONENT) => {
                        card.gde_ref
                    }
                    _ => None,
                }
            })
        };
        world.cast_ability_spell(caster, "Test", &ground, CastKind::Raycast, NOW);
        world.tick_spell_areas(NOW);
        let first = world.spell_entities[0].0;
        let made = sent(&mut world).expect("made");
        let [(child, slot)] = made.slots[..] else {
            panic!("one slot: {made:?}");
        };
        assert_eq!(child, SACRED_GROUND_CHILD);
        assert_eq!(card_ref(&world, first), Some(slot.raw_id));
        assert_eq!(
            slot,
            AbilityInstance::of_entity(slot.created_ns, slot.raw_id)
        );
        world.cast_ability_spell(caster, "Test", &ground, CastKind::Raycast, NOW + TICK_MS);
        world.tick_spell_areas(NOW + TICK_MS);
        let second = sent(&mut world).expect("the second");
        assert_eq!(second.slots[0].0, SACRED_GROUND_CHILD);
        assert_ne!(second.slots[0].1.raw_id, slot.raw_id, "the second entity");
        assert_eq!(card_ref(&world, first), None, "the first went");
        assert_eq!(world.spell_entities.len(), 1);
        world.tick_spell_areas(NOW + TICK_MS + GROUND_MS as u64);
        let gone = sent(&mut world).expect("emptied");
        assert_eq!(gone.slots, [(SACRED_GROUND_CHILD, AbilityInstance::EMPTY)]);
    }

    /// The upgraded Flail Slam's slice numbers its components its own way (retail, 59 of 59
    /// groups of the survey: position 2, spell state 4, delayed events 5 to 10). The spell
    /// state on component 1 crashed the client (live 2026-11-10 and 2026-11-11).
    #[test]
    fn a_spell_entity_sends_each_state_on_its_slice_s_component() {
        const SLICES: &str = r#"{"spells": [{
            "spell": 2055668591,
            "asset": "3e1b0819440a5b919418bd82cf136b90",
            "spell_component": 4,
            "ownership_component": null,
            "position_component": 2,
            "members": ["0583310103450000"],
            "unfilled": [],
            "cards": 1
        }]}"#;
        const NEAR_M: f32 = 1.0;
        const INTEREST: u16 = 5;
        let (mut world, caster) = spell_fight(&[]);
        let slam = SpellRow {
            cast_distance_m: Some(0.0),
            ..spell()
        };
        Arc::make_mut(&mut world.content).spell_slices =
            nw_content::spell_slices::SpellSlices::parse(SLICES).expect("slices");
        let at = world.caster(caster).expect("caster").from;
        world.cast_ability_spell(caster, "Test", &slam, CastKind::Plain, NOW);
        world.tick_spell_areas(NOW);
        let number = world
            .stations
            .numbers_near(at, NEAR_M)
            .next()
            .expect("its entity");
        let slot = super::super::slots::Slot {
            interest: INTEREST,
            new: true,
        };
        let group = world.stations.group(number, slot).expect("group");
        let component_of = |wanted: fn(&MemberState) -> bool| {
            group
                .members
                .iter()
                .find(|member| wanted(&member.state))
                .map(|member| member.component)
        };
        assert_eq!(
            component_of(|state| matches!(state, MemberState::Spell(_))),
            Some(4)
        );
        assert_eq!(
            component_of(|state| matches!(state, MemberState::Ownership(_))),
            None
        );
        let position = group
            .members
            .iter()
            .find_map(|member| match &member.state {
                MemberState::Position(position) => Some((member.component, *position)),
                _ => None,
            })
            .expect("its position");
        let spell_state = group
            .members
            .iter()
            .find_map(|member| match &member.state {
                MemberState::Spell(state) => Some(*state),
                _ => None,
            })
            .expect("its spell state");
        assert_eq!(position.0, 2);
        assert_eq!(position.1.position, spell_state.start, "the spell's start");
        assert_eq!(position.1.rotation, spell_state.start_rotation);
    }

    /// the sticky bomb's blast shows with the health state of a retail one (Outpost Rush
    /// capture `OPR---Tower-2-6273ac4012ef348f`), born now
    #[test]
    fn the_sticky_bomb_s_blast_spawns_with_its_retail_health() {
        const SLICES: &str = r#"{"spells": [{
            "spell": 2055668591,
            "asset": "e9c6f4bf430f560685da813db306cfdb",
            "spell_component": 2,
            "ownership_component": 3,
            "position_component": null,
            "members": ["058331010341cd00"],
            "health": {"state": "010f01ff41800000000000000000000000000000000000000000000000ff004180000000003f8000004b0000be8f7f33000000010010"},
            "unfilled": [],
            "cards": 90
        }]}"#;
        /// the retail state before and after the time of its birth
        const RETAIL: [&str; 2] = [
            "010f01ff418000000000000000",
            "0000000000000000ff004180000000003f8000004b0000be8f7f33000000010010",
        ];
        const SERVER_MS: u64 = 843_000_000_000;
        const VITALS_COMPONENT: u64 = 1;
        let (mut world, caster) = spell_fight(&[]);
        world.server_ms = SERVER_MS;
        let blast = SpellRow {
            cast_distance_m: Some(0.0),
            ..spell()
        };
        Arc::make_mut(&mut world.content).spell_slices =
            nw_content::spell_slices::SpellSlices::parse(SLICES).expect("slices");
        world.cast_ability_spell(caster, "Test", &blast, CastKind::Plain, NOW);
        world.tick_spell_areas(NOW);
        let (number, _) = *world.spell_entities.first().expect("the blast");
        let vitals = world
            .stations
            .members(number)
            .expect("its states")
            .iter()
            .find(|member| member.component == VITALS_COMPONENT)
            .expect("its health")
            .encode()
            .expect("bytes");
        let born = hex::encode((SERVER_MS * NS_PER_MS).to_be_bytes());
        assert_eq!(hex::encode(vitals), RETAIL.join(born.as_str()));
    }

    /// the ice of Entomb stands with half of its caster's most health, as the retail one
    /// (`Playthrough_Part_12` 219.129, but for its health), and goes as the script leaves it
    #[test]
    fn the_ice_of_entomb_has_half_its_caster_s_health_until_the_script_ends_it() {
        const SLICES: &str = r#"{"spells": [{
            "spell": 1535840369,
            "asset": "936323a80c2d52a4b3676921668fd72b",
            "spell_component": 4,
            "ownership_component": 5,
            "position_component": null,
            "members": ["0983310103493c00"],
            "health": {"state": "010f01ff45dc1161000000000000000000000000000000000000000000ff0045dc116100003f8000004b0000b267e85f0000003c1b83", "owner_share": 0.5},
            "unfilled": [],
            "cards": 723
        }]}"#;
        /// 7042.5 health, 7043 shown
        const CASTER_HEALTH: u32 = 14_085;
        const HEALTH: &str = "45dc1400";
        const SERVER_MS: u64 = 843_000_000_000;
        const VITALS_COMPONENT: u64 = 1;
        const LASTING_MS: u64 = 10_467;
        const LEFT_MS: u64 = NOW + 2_000;
        const OTHER_MESSAGE: &str = "Pylon_Dodge";
        for ends in ["Cancel_Entomb", "Burst_Entomb"] {
            let (mut world, caster) = spell_fight(&[]);
            world.server_ms = SERVER_MS;
            world
                .world
                .get_mut::<crate::world::Vitals>(caster)
                .expect("caster")
                .health = nw_sim_core::Health::at(CASTER_HEALTH, CASTER_HEALTH);
            let entomb = SpellRow {
                id: "IceMagic_Spell_Entomb".to_owned(),
                cast_distance_m: Some(0.0),
                duration_ms: Some(-1),
                slice_lasting_ms: Some(LASTING_MS),
                ..spell()
            };
            Arc::make_mut(&mut world.content).spell_slices =
                nw_content::spell_slices::SpellSlices::parse(SLICES).expect("slices");
            world.cast_ability_spell(caster, "Test", &entomb, CastKind::Plain, NOW);
            world.tick_spell_areas(NOW);
            let (number, _) = *world.spell_entities.first().expect("the ice");
            let vitals = world
                .stations
                .members(number)
                .expect("its states")
                .iter()
                .find(|member| member.component == VITALS_COMPONENT)
                .expect("its health")
                .encode()
                .expect("bytes");
            let born = hex::encode((SERVER_MS * NS_PER_MS).to_be_bytes());
            let retail = format!(
                "010f01ff{HEALTH}0000000000{born}0000000000000000ff00{HEALTH}00003f800000\
                 4b0000b267e85f0000003c1b83"
            );
            assert_eq!(hex::encode(vitals), retail);

            world.tell_tomb(caster, lowercase_crc32(OTHER_MESSAGE), LEFT_MS);
            world.tick_spell_areas(LEFT_MS);
            assert!(world.has_spell_entity(number), "not its message");
            world.tell_tomb(caster, lowercase_crc32(ends), LEFT_MS);
            world.tick_spell_areas(LEFT_MS);
            assert!(!world.has_spell_entity(number), "{ends}");
            assert!(world.stations.members(number).is_none(), "{ends}");
        }
    }

    /// A slice with a state the captures give no bytes for (a vitals state) spawns no entity.
    #[test]
    fn a_slice_with_an_unfilled_state_spawns_no_entity() {
        const SLICES: &str = r#"{"spells": [{
            "spell": 2055668591,
            "asset": "212b61e7576556b1b5604f5aaaccbb54",
            "spell_component": 3,
            "ownership_component": 4,
            "position_component": null,
            "members": [],
            "unfilled": ["1:15"],
            "cards": 1
        }]}"#;
        let (mut world, caster) = spell_fight(&[]);
        let area = SpellRow {
            cast_distance_m: Some(0.0),
            ..spell()
        };
        Arc::make_mut(&mut world.content).spell_slices =
            nw_content::spell_slices::SpellSlices::parse(SLICES).expect("slices");
        world.cast_ability_spell(caster, "Test", &area, CastKind::Plain, NOW);
        world.tick_spell_areas(NOW);
        assert!(world.spell_entities.is_empty());
    }

    #[test]
    fn a_projectile_opens_its_secondary_spell_where_it_hits() {
        let (mut world, caster) = spell_fight(&[MOB_X]);
        with_ground_effect(&mut world);
        let vortex = SpellRow {
            radius_m: Some(SPLASH_M),
            damage_row: None,
            status_effects: vec![GROUND.to_owned()],
            ..spell()
        };
        let well = SpellRow {
            secondary: Some(Box::new(vortex)),
            ..bolt(None)
        };
        world.cast_ability_spell(caster, "Test", &well, CastKind::Plain, NOW);
        world.tick_spell_areas(NOW);
        assert!(world.mob_effects.is_empty(), "not there yet");
        let landed = NOW + BOLT_TO_FAR_MS;
        world.player_swings_due(landed);
        world.tick_spell_areas(landed);
        let held = world.mob_effects.get(&mob_entity(0)).expect("effects");
        assert!(holds_effect(held, &world.content.status_effects, GROUND));
    }

    /// A mortar shell (`Blunderbuss_Mortar_Charge`): its blast hits one time where it lands, each
    /// mob in it, and nobody who comes later (retail: 790 of 820 hits in the first 0.1 s).
    #[test]
    fn a_shell_s_blast_hits_one_time_where_it_lands() {
        const BLAST_M: f32 = 3.0;
        const BESIDE_M: f32 = 2.5;
        const FAR_X: f32 = MOB_X - 20.0;
        let shell = SpellRow {
            blasts: vec![SpellBlast {
                after_ms: 0,
                until_ms: None,
                radius_m: BLAST_M,
                damage_row: DAMAGE_ROW.to_owned(),
                on_impact: true,
                spares_downed: false,
            }],
            ..bolt(None)
        };
        let (mut world, caster) = spell_fight(&[MOB_X, MOB_X - BESIDE_M, FAR_X]);
        world.cast_ability_spell(caster, "Test", &shell, CastKind::Plain, NOW);
        assert_eq!(world.tick_spell_areas(NOW).len(), 0, "in the air");
        let landed = NOW + BOLT_TO_FAR_MS;
        world.player_swings_due(landed);
        let mut hit = hit_mobs(world.tick_spell_areas(landed));
        hit.sort_unstable();
        assert_eq!(hit, [mob_entity(0), mob_entity(1)]);
        world.mobs.get_mut(mob_entity(2)).expect("mob").position =
            world.mobs.get(mob_entity(0)).expect("mob").position;
        assert_eq!(world.tick_spell_areas(landed + 1).len(), 0, "one time");
    }

    /// Live 2026-12-26: 5 Splitting Grenades hurt nobody. The small grenade's area lasts 0.1 s
    /// and its slice explodes after 1 s.
    #[test]
    fn a_blast_after_the_end_of_its_area_still_hits_one_time() {
        const BLAST_M: f32 = 3.0;
        const FUSE_MS: u64 = 1_000;
        const LASTING_MS: u64 = 100;
        let grenade = SpellRow {
            secondary: Some(Box::new(SpellRow {
                damage_row: None,
                duration_ms: Some(LASTING_MS.cast_signed()),
                blasts: vec![SpellBlast {
                    after_ms: FUSE_MS,
                    until_ms: None,
                    radius_m: BLAST_M,
                    damage_row: DAMAGE_ROW.to_owned(),
                    on_impact: false,
                    spares_downed: false,
                }],
                ..spell()
            })),
            ..bolt(None)
        };
        let (mut world, caster) = spell_fight(&[MOB_X]);
        world.cast_ability_spell(caster, "Test", &grenade, CastKind::Plain, NOW);
        let landed = NOW + BOLT_TO_FAR_MS;
        world.player_swings_due(landed);
        for waited in [0, LASTING_MS, FUSE_MS / 2] {
            assert_eq!(world.tick_spell_areas(landed + waited).len(), 0, "{waited}");
        }
        let blown = landed + FUSE_MS;
        assert_eq!(hit_mobs(world.tick_spell_areas(blown)), [mob_entity(0)]);
        assert_eq!(world.tick_spell_areas(blown + 1).len(), 0, "one time");
        world.tick_spell_areas(blown + LASTING_MS);
        assert!(world.spell_areas.is_empty());
    }

    /// Live 2026-12-26 05:49:04 UTC: one Claw Shot hurt 14 alligators up to 100 m away, because
    /// its tether (`Siphon`, `Radius` 100) was a damage area. In 24 retail ledgers a tether holds
    /// the one target its shot met, and the shot's hit is the only one.
    #[test]
    fn a_siphon_ties_only_the_target_its_shot_met() {
        const TIE_M: f32 = 100.0;
        /// Behind the mob that the shot meets, far inside the tie's radius.
        const BEHIND_M: f32 = 2.5;
        let claw = |siphon: bool| {
            let tie = SpellRow {
                radius_m: Some(TIE_M),
                damage_row: Some(DAMAGE_ROW.to_owned()),
                status_effects: vec![GROUND.to_owned()],
                siphon,
                ..spell()
            };
            SpellRow {
                secondary: Some(Box::new(tie)),
                ..bolt(None)
            }
        };
        let landed = NOW + BOLT_TO_FAR_MS;
        let shoot = |spell: &SpellRow, mobs: &[f32]| {
            let (mut world, caster) = spell_fight(mobs);
            with_ground_effect(&mut world);
            world.cast_ability_spell(caster, "Test", spell, CastKind::Plain, NOW);
            world.player_swings_due(landed);
            let hits = world.tick_spell_areas(landed).len();
            let held: Vec<bool> = (0..)
                .zip(mobs)
                .map(|(mob, _)| {
                    world.mob_effects.get(&mob_entity(mob)).is_some_and(|held| {
                        holds_effect(held, &world.content.status_effects, GROUND)
                    })
                })
                .collect();
            (hits, held)
        };
        let mobs = [MOB_X, MOB_X - BEHIND_M];
        assert_eq!(shoot(&claw(false), &mobs), (2, vec![true, true]), "an area");
        assert_eq!(shoot(&claw(true), &mobs), (0, vec![true, false]), "a tie");
        assert_eq!(shoot(&claw(true), &[]), (0, vec![]), "nobody to tie");
    }

    /// Live 2026-12-12 03:27:55.356 (sim-4): an Orb of Protection cast 0.72 rad down met the
    /// ground 1.17 m ahead and its heal area opened 48 m away, at the end of its reach, so the
    /// lone caster got no heal. Retail `general-other-01`: the impact spawned at 80.743 s and
    /// the caster got its heal at 80.826 s. The area opens where the shot meets the ground.
    #[test]
    fn a_projectile_into_the_ground_opens_its_secondary_spell_there() {
        /// The Orb's look down of the live cast.
        const LIVE_PITCH: f32 = 0.719_472_6;
        let (mut world, caster) = spell_fight(&[]);
        with_ground_effect(&mut world);
        let feet = world
            .world
            .get::<super::super::Body>(caster)
            .expect("body")
            .motion
            .position();
        world.ground = Arc::new(super::super::projectile::tests::SolidFloor(feet.z));
        world.world.get_mut::<Player>(caster).expect("player").view = Some(LookDir {
            yaw: FACING_WEST,
            pitch: LIVE_PITCH,
        });
        let heal_area = SpellRow {
            radius_m: Some(SPLASH_M),
            damage_row: None,
            status_effects: vec![GROUND.to_owned()],
            target_types: Some("Friend".to_owned()),
            ..spell()
        };
        let orb = SpellRow {
            target_types: Some("All".to_owned()),
            secondary: Some(Box::new(heal_area)),
            ..bolt(None)
        };
        world.cast_ability_spell(caster, "Test", &orb, CastKind::Plain, NOW);
        let landed = NOW + BOLT_FLIGHT_MS;
        world.player_swings_due(landed);
        world.tick_spell_areas(landed);
        assert!(
            holds_ground(&mut world, 1),
            "the caster stands in its heal (live: the area opened 48 m away)"
        );
    }
}
