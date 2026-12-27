// SPDX-License-Identifier: AGPL-3.0-or-later
//! The hit reaction (stagger) of a player that a mob hits (findings
//! `2026-11-11-package-1-combat-truth.md`, part "Player hit reaction on the wire").
//!
//! Observed (`playeractions_reaction.actionlist`, build 25810808), the two full-body actions the
//! server starts:
//!
//! - `Reaction`: a damaging hit (not a deflect) that is a blocked hit which took the last
//!   stamina (a guard break), an unblocked hit of power level 1 to 3, or a hit of level 0 when
//!   the grit broke; and no grit on with a value above 0 (unless stunned); and not a hit of level
//!   10 that may break out of a stun; and not `Uninterruptible` (unless the guard broke); and not
//!   `Frozen`.
//! - `Reaction_Knockdown`: an unblocked hit of power level 4 or more, not `Uninterruptible`, not
//!   `Frozen`.
//!
//! A hit with no reaction (flag `08`, as each one that grit holds) starts neither, whatever its power
//! level: the lists' damage tests fail on it by themselves. Of these two only the guard break of
//! `Reaction` gets through, as its tests say `FailOnNoReactionDamage="false"`. So do the tests of
//! `Pushable`, `Gather`, `TeamWipe_Death_Reaction`, the end of the road sprint boost, the four
//! `RapierHitDetected` and `Rune_BeastMode_AddCharge`, which start no hit reaction of this file.
//! The compiled script asks the same (`FUN_142179300`, `FUN_142178fd0`). The reaction table's rows
//! for a block write `FailifDamageSettoNoReaction`, a name the client does not read, so they fail on
//! such a guard break and it plays the side row of its power level. Not seen in retail: none of the
//! 39 guard breaks in 15,641 hits has the flag.
//!
//! Both clear the attack, aim, ability and quick slot inputs on their start, take
//! `InstantSwap_Cooldown` off, put the sprint delay of the equip load on a melee hit that was not
//! blocked, hold the movement keys (`CharacterRelativeMovement` speed 0) and move the body by
//! the reaction's root motion (`ReactionMotion`). Their fragment is the first row of the player
//! reaction table (`playerreactiontableharness.actionlist`) whose power level and hit facts hold
//! ([`nw_content::player_attacks::Stance::reaction`]); they end at `IfFragmentDone`. The grid
//! (`player.grid`, `From="Reaction"`) lets the movement, the attacks, the dodge and the block
//! start again at the fragment's `CanTransition` marker, else at its end.
//!
//! - `UpperBodyReaction` (additive, holds nothing): a blocked hit that kept the guard, a hit of
//!   level 0 that broke no guard, or a hit of level 10 while a reaction plays. Of the hits with no
//!   reaction only that one of level 10 (the compiled `FUN_142179750`; the list does not say it), so
//!   the test for a hit above level 0 while grit holds never passes. It plays in the fourth slot (`super::slayer`, `upper_reaction`).
//!
//! A dodge breaks a reaction out (`Dodge_Stunlock`) once the reaction count reached its
//! breakout ([`ReactionCount`]). The level-10 breakout of `Reaction` (not `Equal 10` with
//! `IfCanBreakReaction StunToBreakout=1`) never decides: the same action takes only levels 1 to
//! 3 (Observed), so a hit of level 10 starts `Reaction_Knockdown` (`GreaterThanOrEqual 4`) with
//! the table's `r_R1` fragment, and in a reaction also the upper-body shake.

use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_content::player_attacks::stance_key;
use nw_content::status_effects::StatusEffectRules;
use nw_formats::mannequin::{CageWorld, EngineTest, StatusTest};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::player_components::{HitReactionState, hit_reaction_member};
use nw_sim_core::hit_tests::{Damage, GritLevel, STUNNED_TEST};
use nw_sim_core::slayer_script::components::PlayerHit;
use nw_sim_core::{EquipLoad, yaw_gap, yaw_toward};

use super::attack::{Blow, INPUT_RECORD_MS, Vitals};
use super::gear::Gear;
use super::script_step::ScriptTags;
use super::stamina::Guard;
use super::status_effects::StatusEffects;
use super::{Body, Player, Position, SimWorld};

/// The lowest power level whose unblocked hit knocks the player down (`Reaction_Knockdown`:
/// `IfDamagedByPowerLevel GreaterThanOrEqual 4`).
const KNOCKDOWN_POWER_LEVEL: u32 = 4;
/// The power levels whose unblocked hit staggers the player (`Reaction`: greater than 0, less
/// than 4).
const STAGGER_POWER_LEVELS: std::ops::RangeInclusive<u32> = 1..=3;
/// The power level whose hit staggers only once the grit broke (`Reaction`: `Equal 0` with
/// `GRIT_Broken`).
const GRIT_POWER_LEVEL: u32 = 0;
/// The power level of the breakout hit (`UpperBodyReaction`: `Equal 10` in a reaction).
const BREAKOUT_POWER_LEVEL: u32 = 10;

/// The status effect categories the reaction actions read (lowercase, as the rules hold them).
mod category {
    /// `IfHasStatusEffect StatusEffectCategory="Stun"`.
    pub(super) const STUN: &str = "stun";
    /// `Uninterruptible` (the named condition: `IfHasStatusEffect StatusEffectCategory`).
    pub(super) const UNINTERRUPTIBLE: &str = "uninterruptible";
    /// `IfHasStatusEffect StatusEffectCategory="Frozen"`.
    pub(super) const FROZEN: &str = "frozen";
}

/// The status effects the reaction actions change.
mod effect {
    /// Taken off on the start (`EffectsToRemoveOnEnter`).
    pub(super) const INSTANT_SWAP_COOLDOWN: &str = "InstantSwap_Cooldown";
    /// The stagger's sprint delays by equip load: fast, normal, slow.
    pub(super) const STAGGER_SPRINT_DELAYS: [&str; 3] = [
        "Sprint_Delay_Combat_Timer_Light",
        "Sprint_Delay_Combat_Timer_Medium",
        "Sprint_Delay_Combat_Timer_Heavy",
    ];
    /// The knockdown's: fast and normal (it has none for a slow load).
    pub(super) const KNOCKDOWN_SPRINT_DELAYS: [&str; 2] = [
        "Sprint_Delay_Combat_Timer_Light",
        "Sprint_Delay_Combat_Timer_Normal",
    ];
    /// The potency of an action's `EffectsToApplyOnEnter` effect.
    pub(super) const POTENCY: f64 = 1.0;
}

/// The player's grit: its `GritComponent` of `slices/player.dynamicslice` (Observed fields of
/// the client's reflection `FUN_1468e90f0`: `m_initMax` 10,000, `m_maxNoHitTime` 30,
/// `m_useStaminaAsValue` false, `m_setNoReactionWhenActive` true; `m_min` 1,000, whose use is
/// Unknown). Inferred: a hit while grit is on takes its stagger from the value, and the value is
/// whole again `m_maxNoHitTime` seconds after the last such hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Grit {
    value: f32,
    last_hit_ms: Option<u64>,
    /// The hits that took it from above 0 to 0, counted round from 255 to 0 (the own and
    /// remote states' `gritBrokenCounter`, `nw_messages::PlayerExtras::grit_breaks`).
    breaks: u8,
}

/// `m_initMax`.
pub(super) const GRIT_MAX: f32 = 10_000.0;
/// `m_maxNoHitTime`, ms.
const GRIT_REFILL_AFTER_MS: u64 = 30_000;

impl Grit {
    /// A whole grit.
    pub(super) const FULL: Self = Self {
        value: GRIT_MAX,
        last_hit_ms: None,
        breaks: 0,
    };

    /// The script fills it again; the breaks stay counted.
    pub(super) const fn fill(&mut self) {
        self.value = GRIT_MAX;
        self.last_hit_ms = None;
    }

    /// Its value at `now_ms`.
    pub(super) fn value_at(self, now_ms: u64) -> f32 {
        match self.last_hit_ms {
            Some(hit_ms) if now_ms.saturating_sub(hit_ms) < GRIT_REFILL_AFTER_MS => self.value,
            _ => GRIT_MAX,
        }
    }

    /// A hit of `stagger` at `now_ms` while grit is on: the value left.
    fn take(&mut self, stagger: f32, now_ms: u64) -> f32 {
        let before = self.value_at(now_ms);
        self.value = (before - stagger).max(0.0);
        self.last_hit_ms = Some(now_ms);
        if before > 0.0 && self.value <= 0.0 {
            self.breaks = self.breaks.wrapping_add(1);
        }
        self.value
    }

    /// The hits that took it from above 0 to 0 ([`Grit`]).
    pub(super) const fn breaks(self) -> u8 {
        self.breaks
    }
}

/// The count of a player's hits in a row (`IfCanBreakReaction StunToBreakout`): the sum of the damage
/// rows' `StunBreakoutIncrement` cells (0 to 1). A dodge ends the row, and so does the end of the last
/// hit reaction. Observed in 30 retail ledgers: each hit adds its row's cell, with a flinch (982
/// hits) as with a stagger (824), and the count is 0 again in the record in which the reaction ends.
/// A hit in that same record still adds to it (22 of 28): the client drops the count at the end of
/// its update. 2 records later a new hit starts at its own cell (24 of 30).
/// A hit that grit holds starts no reaction: with none on, nothing keeps the count and it is 0 in the
/// next record (29 of 42 that did not kill, 5 more in their own); one that plays goes on and keeps
/// it (a flinch with 3 records or more to go ended at once in 2 of 70). A hit of a `NoReaction` row
/// starts the light reaction for one record, which cuts a flinch that plays (62 of 76), but no stagger.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct ReactionCount {
    count: f32,
    /// When the last flinch ends. A hit adds to the count until this and [`Self::stagger_until_ms`]
    /// are over.
    flinch_until_ms: u64,
    /// When the last full-body reaction ends.
    stagger_until_ms: u64,
}

impl ReactionCount {
    /// No hit since the last dodge.
    pub(super) const NONE: Self = Self {
        count: 0.0,
        flinch_until_ms: 0,
        stagger_until_ms: 0,
    };

    /// The flinch of the last hit goes on until `until_ms`.
    fn flinches_until(&mut self, until_ms: u64) {
        self.flinch_until_ms = self.flinch_until_ms.max(until_ms);
    }

    /// The full-body reaction of the last hit goes on until `until_ms`.
    fn staggers_until(&mut self, until_ms: u64) {
        self.stagger_until_ms = self.stagger_until_ms.max(until_ms);
    }

    /// The count that a hit at `now_ms` adds to.
    fn at(self, now_ms: u64) -> f32 {
        if now_ms <= self.flinch_until_ms.max(self.stagger_until_ms) {
            self.count
        } else {
            0.0
        }
    }
}

/// Which full-body reaction action starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReactionAction {
    /// `Reaction`.
    Stagger,
    /// `Reaction_Knockdown`.
    Knockdown,
}

/// What the engine knows of one hit on a player, as the starts of the reaction actions read it
/// ([`HitFacts::action`], [`HitFacts::upper_body`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HitFacts {
    blocked: bool,
    /// The block took the last stamina.
    depleted: bool,
    /// It plays no reaction (flag `08`): grit holds it, its row has `NoReaction`, or the script
    /// says so.
    no_reaction: bool,
    /// Grit is on with a value above 0.
    grit_holds: bool,
    /// Grit is on with a value of 0.
    grit_broken: bool,
    stunned: bool,
    uninterruptible: bool,
    frozen: bool,
    /// A reaction plays, a full-body or an additive one (the tags `Reaction` and `Reaction_UB`;
    /// the compiled `FUN_142179750` takes both).
    reacting: bool,
}

/// The answers to the tests of the reaction table's rows for one hit on a player: the table's
/// named conditions come resolved into their tests (`blocked`: `IfDamaged
/// RequireDamageWasBlocked`; `damaged_front`: `IfDamagedByAngle`; `GRIT_Broken`: `IfGritValue`;
/// `Stagger_Resisted`: grit, `IsStunned` and the `Uninterruptible` and `Frozen` categories;
/// `allow_additive`: no `AttackAction`, `AimDownSights`, `HipAim` or `Reaction` tag), and each
/// test has the answer the client's own test gives over the same facts.
struct HitAnswers<'a> {
    /// The hit.
    damage: &'a Damage,
    /// A status effect stuns the player (`IsStunned`).
    stunned: bool,
    /// The grit after the hit (`IfGritValue`).
    grit: GritLevel,
    /// The tags of the player's script.
    tags: ScriptTags,
    /// The player's status effects, their rules and the player's number (`IfHasStatusEffect`).
    effects: (&'a StatusEffects, &'a StatusEffectRules, u64),
}

impl CageWorld for HitAnswers<'_> {
    fn tag(&self, tag: &str) -> bool {
        self.tags.holds(tag)
    }

    fn marker(&self, _marker: &str) -> bool {
        false
    }

    fn input(&self, _input: &str) -> bool {
        false
    }

    fn status_effect(&self, test: &StatusTest) -> bool {
        let (effects, rules, owner) = self.effects;
        effects.holds_test(rules, test, owner)
    }

    fn damaged_by_angle(&self, min_deg: i32, max_deg: i32, tolerance_centi_deg: i32) -> bool {
        self.damage.from_side(min_deg, max_deg, tolerance_centi_deg)
    }

    fn other(&self, test: &EngineTest) -> bool {
        self.damage
            .answer(test)
            .or_else(|| self.grit.answer(test))
            .unwrap_or(self.stunned && test.name == STUNNED_TEST)
    }
}

impl HitFacts {
    /// Whether it starts the light reaction for one record, which cuts a flinch that plays
    /// (`FUN_142178e50`).
    fn cuts_flinch(self) -> bool {
        self.no_reaction && !self.grit_holds && !self.uninterruptible
    }

    /// The full-body action a hit of `power_level` starts; `None`: none (an upper-body shake
    /// or nothing).
    fn action(self, power_level: u32) -> Option<ReactionAction> {
        let guard_broke = self.blocked && self.depleted;
        let reacts = !self.no_reaction;
        if power_level >= KNOCKDOWN_POWER_LEVEL
            && reacts
            && !self.blocked
            && !self.uninterruptible
            && !self.frozen
        {
            return Some(ReactionAction::Knockdown);
        }
        let shakes = guard_broke
            || (reacts && !self.blocked && STAGGER_POWER_LEVELS.contains(&power_level))
            || (reacts && power_level == GRIT_POWER_LEVEL && self.grit_broken);
        let unresisted = !self.grit_holds || self.stunned;
        let interruptible = !self.uninterruptible || (guard_broke && reacts);
        (shakes && unresisted && interruptible && !self.frozen).then_some(ReactionAction::Stagger)
    }

    /// Whether a hit of `power_level` that starts no full-body action plays the upper-body
    /// reaction (`UpperBodyReaction`'s activation).
    fn upper_body(self, power_level: u32) -> bool {
        let guard_broke = self.blocked && self.depleted;
        (power_level == BREAKOUT_POWER_LEVEL && self.reacting)
            || (!self.no_reaction
                && ((self.blocked && !self.depleted)
                    || (power_level == GRIT_POWER_LEVEL && !guard_broke)))
    }
}

/// When a reaction that stuns for `stun_ms` ends on the wire (`16=2d`), ms after the hit: in the
/// record before the stun is over (the hit's record counts as the stun's first; Observed, newchar
/// 2026-09-18: `2960` of a `HitStun` 18 hit ended 17 records after its start).
fn reaction_end_ms(stun_ms: u64) -> u64 {
    stun_ms.saturating_sub(u64::from(INPUT_RECORD_MS))
}

/// The unit vector from the attacker at `from` to the player at `to`; none when they stand on
/// one point.
fn way_of_hit(from: Position, to: Position) -> [f32; 3] {
    let way = [to.x - from.x, to.y - from.y, to.z - from.z];
    let length = way.map(|part| part * part).iter().sum::<f32>().sqrt();
    if length <= f32::EPSILON {
        return [0.0; 3];
    }
    way.map(|part| part / length)
}

impl SimWorld {
    /// Plays the hit reaction of the hit `blow` of `attacker` (a mob, or a player's PvP hit)
    /// that landed on player `entity` at `now_ms`, which `guard` met
    /// ([`super::attack::SimWorld::defend`]). The player's script takes the hit
    /// ([`super::script_step::PlayerScript`]) and plays its reaction on the wire. A full-body reaction here: the held keys and the motion, the dropped
    /// combo step and the cancelled quick slot use, the sprint delay, the reaction count
    /// ([`ReactionCount`]) and, for a player who blocked, no stamina regen until its end. An
    /// upper-body reaction: the sprint delay; it holds nothing. A hit with no reaction entry in
    /// the stance (no player database has one) holds nothing (logged).
    pub(super) fn react_to_hit(
        &mut self,
        entity: Entity,
        attacker: u64,
        blow: Blow,
        guard: Option<Guard>,
        now_ms: u64,
    ) {
        let data = Arc::clone(&self.combat.data);
        let [x, y, z] = self.attacker_position(attacker);
        let from = Position { x, y, z };
        let changed = self.incoming_hit(attacker, entity, &blow);
        let blow = changed.map_or(blow, |(hit, _)| Blow {
            power_level: hit.power_level,
            hit_stun: hit.hit_stun,
            ..blow
        });
        // the client changes the hit by the same rule, and only when it hears a level
        let attacker_level = changed.map_or(0, |(_, level)| u8::try_from(level).unwrap_or(u8::MAX));
        let rules = &self.content.status_effects;
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let number = player.number;
        let held = player.status_effects.held_view(rules);
        let has = |name: &str| held.categories.iter().any(|own| own == name);
        let (stunned, uninterruptible, frozen) = (
            has(category::STUN) || held.control.stunned,
            has(category::UNINTERRUPTIBLE),
            has(category::FROZEN),
        );
        let (grit_on, reactions_off) = (player.script.grit, player.script.no_reaction);
        let tags = player.slayer.script_tags();
        let facing = player.view.map(|view| view.yaw);
        // The stance of the drawn weapon; a sheathed one plays the reactions of no weapon.
        let drawn = player.gear.as_ref().and_then(Gear::drawn).is_some();
        let stance_key = if drawn {
            self.held_weapon(entity)
                .map_or(data.weapon().stance, |(weapon, _)| weapon.stance)
        } else {
            stance_key("")
        };
        let at = self
            .world
            .get::<Body>(entity)
            .map(|body| body.motion.position());
        let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) else {
            return;
        };
        let grit_left = grit_on.then(|| vitals.grit.take(blow.stagger, now_ms));
        let grit_value = vitals.grit.value_at(now_ms);
        let grit_holds = grit_left.is_some_and(|left| left > 0.0);
        let impact_row = blow.row.and_then(|row| Some((row, data.impact(row)?)));
        let row_reacts = impact_row.is_none_or(|(_, impact)| !impact.no_reaction);
        let no_reaction = grit_holds || reactions_off || !row_reacts;
        // The script runner's damage tests read every hit ([`Damage`]): its side in degrees
        // clockwise of the facing (`IfDamagedByAngle`: `damaged_right` is 45 to 135), its grit
        // (`m_setNoReactionWhenActive`: grit that holds plays no reaction). The sim marks no head
        // hit on a player and no deflect.
        let angle_deg = facing.zip(at).map_or(0.0, |(yaw, at)| {
            -yaw_gap(yaw, yaw_toward(at, from)).to_degrees()
        });
        let damage = Damage {
            power_level: blow.power_level,
            blocked: guard.is_some(),
            depleted_stamina: guard == Some(Guard::Broken),
            deflected: false,
            critical: blow.critical,
            ranged: blow.ranged,
            no_reaction,
            hit_volume: None,
            angle_deg,
        };
        let hit = HitFacts {
            blocked: guard.is_some(),
            depleted: guard == Some(Guard::Broken),
            no_reaction,
            grit_holds,
            grit_broken: grit_left.is_some_and(|left| left <= 0.0),
            stunned,
            uninterruptible,
            frozen,
            reacting: tags.reacting || tags.upper_reacting,
        };
        let action = hit.action(blow.power_level);
        let breakout = vitals.reaction_count.at(now_ms) + blow.breakout;
        vitals.reaction_count.count = breakout;
        if no_reaction {
            // no reaction plays: the script hears the hit in the next record and drops the count
            let count = &mut vitals.reaction_count;
            if hit.cuts_flinch() {
                count.flinch_until_ms = 0;
            }
            count.flinches_until(now_ms + u64::from(INPUT_RECORD_MS));
        }
        // The row of the reaction table: the first whose power level and tests hold, each test
        // with the runner's answer ([`HitAnswers`]).
        let row = {
            let Some(mut player) = self.world.get_mut::<Player>(entity) else {
                return;
            };
            let impact = impact_row
                .map(|(_, impact)| impact.of_hit(hit.blocked, blow.critical))
                .unwrap_or_default();
            // The stun a level gap set holds for each outcome (`FUN_14683ebe0`).
            let stun = if impact_row.is_some() && changed.is_none() {
                impact.stun
            } else {
                blow.hit_stun
            };
            let push_scale = player.standing.push_scale(hit.blocked);
            // Metres and rates of a table cell.
            #[allow(clippy::cast_possible_truncation, reason = "a push of a few metres")]
            let (push_m, push_decay) = (
                impact.push_m.map(|metres| (metres * push_scale) as f32),
                impact.decay as f32,
            );
            let taken = PlayerHit {
                breakout,
                power_level: blow.power_level.try_into().unwrap_or(i32::MAX),
                blocked: hit.blocked,
                depleted_stamina: hit.depleted,
                deflected: false,
                no_reaction,
                critical: blow.critical,
                ranged: blow.ranged,
                forced: blow.forced,
                hit_volume: None,
                angle_deg,
                // observed: every hit that grit holds has it, 305 of 305. inferred for reactions
                // that the script turned off: no retail hit shows them without grit
                no_push: grit_holds || reactions_off,
                way: at.map_or([0.0; 3], |at| way_of_hit(from, at)),
                push_m,
                push_decay,
                stun_frames: stun as f32,
            };
            // The client runs the same script: it must hear of the hit to move with the server.
            if let Some((row, impact)) = impact_row {
                let count = player.script.hits_told.checked_add(1).unwrap_or(1);
                player.script.hits_told = count;
                let state = HitReactionState {
                    count,
                    damage_table: row.table,
                    damage_row: impact.index,
                    way: taken.way,
                    push_m,
                    stun_to_breakout: breakout,
                    flags: taken.flags(),
                    attacker_level,
                };
                player.extra_members.push(hit_reaction_member(&state));
            }
            player.script.hit = Some(taken);
            if action.is_none() && !hit.upper_body(blow.power_level) {
                return;
            }
            let Some(stance) = data.stance(stance_key) else {
                tracing::debug!(player = number, stance_key, "no stance for the reaction");
                return;
            };
            let answers = HitAnswers {
                damage: &damage,
                stunned: player.status_effects.control(rules).stunned,
                grit: GritLevel {
                    active: grit_on,
                    value: f64::from(grit_value),
                    max: f64::from(GRIT_MAX),
                },
                tags,
                effects: (&player.status_effects, rules, number),
            };
            stance.reaction(blow.power_level, |test| test.holds_in(&answers))
        };
        let Some(row) = row else {
            tracing::debug!(
                player = number,
                power_level = blow.power_level,
                angle_deg,
                "no reaction row"
            );
            return;
        };
        let Some(entry) = row.entry.as_ref() else {
            tracing::debug!(
                player = number,
                fragment = row.fragment,
                "reaction without an entry"
            );
            return;
        };
        let melee_unblocked = !blow.ranged && guard.is_none();
        let Some(action) = action else {
            // `UpperBodyReaction`: it plays its whole fragment
            let end_after_ms = entry.length_ms;
            if let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) {
                vitals.reaction_count.flinches_until(now_ms + end_after_ms);
            }
            tracing::debug!(
                player = number,
                fragment = row.fragment,
                end_after_ms,
                "upper-body hit reaction"
            );
            if melee_unblocked {
                self.add_sprint_delay(entity, attacker, &effect::STAGGER_SPRINT_DELAYS);
            }
            return;
        };
        let stun_ms = entry.stun_ms(blow.hit_stun);
        let end_after_ms = reaction_end_ms(stun_ms);
        let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) else {
            return;
        };
        // the count goes on a record longer than the reaction on the wire
        vitals.reaction_count.staggers_until(now_ms + stun_ms);
        tracing::debug!(
            player = number,
            fragment = row.fragment,
            end_after_ms,
            "hit reaction"
        );
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let player = &mut *player;
        player
            .status_effects
            .remove(lowercase_crc32(effect::INSTANT_SWAP_COOLDOWN));
        if action == ReactionAction::Stagger && guard.is_some() {
            // `BlockingReaction`: the player blocked as the hit came (its `Blocking` tag).
            player
                .stamina
                .hold_regen_until(now_ms.saturating_add(end_after_ms));
        }
        if melee_unblocked {
            let delays: &[&str] = match action {
                ReactionAction::Stagger => &effect::STAGGER_SPRINT_DELAYS,
                ReactionAction::Knockdown => &effect::KNOCKDOWN_SPRINT_DELAYS,
            };
            self.add_sprint_delay(entity, attacker, delays);
        }
    }

    /// Puts on player `entity` the sprint delay of `delays` (fast, normal, slow) for its equip
    /// load (none when overburdened, or when `delays` has none for its load), from `attacker`'s
    /// hit now.
    fn add_sprint_delay(&mut self, entity: Entity, attacker: u64, delays: &[&str]) {
        let server_ms = self.server_ms;
        let rules = &self.content.status_effects;
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let delay = match player.tracked.equip_load() {
            EquipLoad::Fast => delays.first(),
            EquipLoad::Normal => delays.get(1),
            EquipLoad::Slow => delays.get(2),
            EquipLoad::Overburdened => None,
        };
        let number = player.number;
        if let Some(delay) = delay
            && !player
                .status_effects
                .add_by_id(rules, delay, effect::POTENCY, attacker, server_ms)
        {
            tracing::debug!(player = number, delay, "sprint delay not in the data");
        }
    }
}

/// The great sword's reaction rows of the retail table, for the tests.
#[cfg(test)]
pub(super) mod test_support {
    use nw_content::combat::CombatData;
    use nw_content::player_attacks::{PlayerAttacks, Stance, stance_key};

    /// The great sword's stance (its retail `MannequinTag`).
    pub(crate) const GREATSWORD_STANCE: &str = "2H_Melee,GreatSword";

    /// The great sword's stance of the retail table: its reaction rows are the guard break,
    /// the held block, the reactions of each power level and side, and the shakes (the
    /// sequences Observed in newchar 2026-09-18, [`super::super::slayer`] `upper_reaction`).
    pub(crate) fn greatsword() -> Stance {
        let key = stance_key(GREATSWORD_STANCE);
        crate::combat::test_support::test_stances()
            .into_iter()
            .find(|stance| stance_key(&stance.tags) == key)
            .expect("the great sword stance")
    }

    /// `data` with the great sword's reaction rows in every stance of the retail attack table.
    pub(crate) fn with_reactions(data: CombatData) -> CombatData {
        let rows = greatsword().reactions;
        let stances = crate::combat::test_support::test_stances()
            .into_iter()
            .map(|stance| Stance {
                reactions: rows.clone(),
                ..stance
            })
            .collect();
        crate::combat::test_support::with_runner_tables(
            data.with_player_attacks(PlayerAttacks::of_stances(stances)),
        )
    }
}

#[cfg(test)]
mod tests {
    use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
    use nw_formats::objectstream::lowercase_crc32;

    use super::*;
    use crate::world::tests::{NOW, join, runner_world};

    /// The retail `Sprint_Delay_Combat_Timer_Light` row lasts 0.85 s. The sim's own clock gave
    /// it an end in the year 2000, so the next tick took it off.
    #[test]
    fn a_hit_keeps_a_light_player_from_sprinting_for_its_delay() {
        const DELAY: &str = effect::STAGGER_SPRINT_DELAYS[0];
        const DELAY_S: f64 = 0.85;
        const DELAY_MS: u64 = 850;
        const SERVER_MS: u64 = 849_398_400_000;
        const PLAYER: u64 = 1;
        const ATTACKER: u64 = 2;
        let mut world = runner_world();
        Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: DELAY.to_owned(),
                    base_duration_s: Some(DELAY_S),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            });
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        player.tracked.set_equip_load(EquipLoad::Fast);
        world.server_ms = SERVER_MS;
        world.add_sprint_delay(entity, ATTACKER, &effect::STAGGER_SPRINT_DELAYS);
        let mut held_at = |server_ms: u64| {
            world.server_ms = server_ms;
            world.tick_status_effects(NOW);
            let player = world.world.get::<Player>(entity).expect("player");
            player.status_effects.holds(lowercase_crc32(DELAY))
        };
        assert!(held_at(SERVER_MS + DELAY_MS - 1));
        assert!(!held_at(SERVER_MS + DELAY_MS));
    }

    /// A hit that no block, grit or effect met.
    const PLAIN: HitFacts = HitFacts {
        blocked: false,
        depleted: false,
        no_reaction: false,
        grit_holds: false,
        grit_broken: false,
        stunned: false,
        uninterruptible: false,
        frozen: false,
        reacting: false,
    };

    /// A hit that grit holds: it plays no reaction.
    const HELD: HitFacts = HitFacts {
        no_reaction: true,
        grit_holds: true,
        ..PLAIN
    };

    #[test]
    fn the_upper_body_reaction_starts_as_the_action_list_says() {
        assert!(PLAIN.upper_body(0), "a level 0 hit");
        assert!(!PLAIN.upper_body(2), "a stagger's level is no shake");
        let blocked = HitFacts {
            blocked: true,
            ..PLAIN
        };
        assert!(blocked.upper_body(2), "a block that held");
        assert!(
            !HitFacts {
                depleted: true,
                ..blocked
            }
            .upper_body(0),
            "a guard break is the full reaction"
        );
        for level in [0, 3] {
            assert!(!HELD.upper_body(level), "no shake when grit holds");
        }
        assert!(
            !HitFacts {
                blocked: true,
                ..HELD
            }
            .upper_body(2),
            "nor behind a block"
        );
        let reacting = HitFacts {
            reacting: true,
            ..PLAIN
        };
        assert!(reacting.upper_body(BREAKOUT_POWER_LEVEL));
        assert!(
            HitFacts {
                reacting: true,
                ..HELD
            }
            .upper_body(BREAKOUT_POWER_LEVEL),
            "even a hit with no reaction"
        );
        assert!(!PLAIN.upper_body(BREAKOUT_POWER_LEVEL));
        assert_eq!(
            PLAIN.action(BREAKOUT_POWER_LEVEL),
            Some(ReactionAction::Knockdown),
            "level 10 is past the knockdown's level"
        );
    }

    #[test]
    fn the_reaction_actions_start_as_the_action_list_says() {
        assert_eq!(PLAIN.action(0), None, "level 0 shakes the upper body only");
        assert_eq!(PLAIN.action(2), Some(ReactionAction::Stagger));
        assert_eq!(PLAIN.action(4), Some(ReactionAction::Knockdown));
        let blocked = HitFacts {
            blocked: true,
            ..PLAIN
        };
        assert_eq!(blocked.action(2), None, "a held block");
        assert_eq!(blocked.action(5), None, "no knockdown through a block");
        let broken = HitFacts {
            depleted: true,
            ..blocked
        };
        assert_eq!(
            broken.action(0),
            Some(ReactionAction::Stagger),
            "a guard break"
        );
        for level in [0, 3, 4, 5, BREAKOUT_POWER_LEVEL] {
            assert_eq!(HELD.action(level), None, "grit holds level {level}");
            // the list lets a stun past the grit, but its power level test still fails
            let stunned = HitFacts {
                stunned: true,
                ..HELD
            };
            assert_eq!(stunned.action(level), None, "stunned, level {level}");
        }
        let held_break = HitFacts {
            blocked: true,
            depleted: true,
            ..HELD
        };
        assert_eq!(held_break.action(2), None, "and a guard break");
        assert_eq!(
            HitFacts {
                stunned: true,
                ..held_break
            }
            .action(2),
            Some(ReactionAction::Stagger),
            "but not that one while stunned"
        );
        assert_eq!(
            HitFacts {
                no_reaction: true,
                ..broken
            }
            .action(0),
            Some(ReactionAction::Stagger),
            "a guard break needs no reaction of the hit"
        );
        let grit_broken = HitFacts {
            grit_broken: true,
            ..PLAIN
        };
        assert_eq!(grit_broken.action(0), Some(ReactionAction::Stagger));
        let uninterruptible = HitFacts {
            uninterruptible: true,
            ..PLAIN
        };
        assert_eq!(uninterruptible.action(2), None);
        assert_eq!(uninterruptible.action(4), None);
        assert_eq!(
            HitFacts {
                uninterruptible: true,
                ..broken
            }
            .action(0),
            Some(ReactionAction::Stagger),
            "a guard break interrupts anyway"
        );
        assert_eq!(
            HitFacts {
                frozen: true,
                ..PLAIN
            }
            .action(2),
            None
        );
    }

    #[test]
    fn grit_takes_each_hits_stagger_and_is_whole_again_after_a_quiet_spell() {
        const STAGGER: f32 = 4_000.0;
        let mut grit = Grit::FULL;
        assert!((grit.take(STAGGER, 0) - (GRIT_MAX - STAGGER)).abs() < f32::EPSILON);
        assert!(grit.take(STAGGER, 1_000) > 0.0);
        assert_eq!(grit.breaks(), 0);
        assert!(grit.take(STAGGER, 2_000) <= 0.0, "the third breaks it");
        assert_eq!(grit.breaks(), 1, "the break counts");
        assert!(grit.take(STAGGER, 2_500) <= 0.0);
        assert_eq!(grit.breaks(), 1, "a hit on broken grit breaks nothing more");
        assert!(
            (grit.take(STAGGER, 2_500 + GRIT_REFILL_AFTER_MS) - (GRIT_MAX - STAGGER)).abs()
                < f32::EPSILON,
            "whole again after the no-hit time"
        );
    }
}
