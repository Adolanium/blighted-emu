// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the script of a player does to the world: its melee hits, shots, casts and item uses
//! ([`StepAction`]), landed in their order at the place the body had in their input record.
//!
//! **Observed** (build 25810808, C text of the `CAGEDamage` step): the client hits once each
//! update while the window is open, a target takes one hit per damage key and run of the
//! sequence, and a new pulse frees the targets again. So each event sweeps its shapes from the
//! time of the event before to its own.
//!
//! A hit whose row no table has a shape path for sweeps the step's own shape at the body, not at
//! the joint it names: the path of that joint is **Unknown** to the server, and each such hit is
//! in the log.

use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_common::logging::PLAY_TARGET;
use nw_content::combat::CombatData;
use nw_content::passive_abilities::Trigger;
use nw_content::player_attacks::{AttackHit, MeleeShape, ShapeKind};
use nw_content::player_slayer::PlayerSlayer;
use nw_content::script_hits::{PlayedSequence, ScriptShot};
use nw_content::status_effects::RowKey;
use nw_formats::mannequin::CastKind;
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::rigid::{Rigid, quat_from_euler_deg, rotate};
use nw_sim_core::slayer_script::layers::Layer;
use nw_sim_core::slayer_script::steps::{DamageStep, HitShape, RangedStep, StepAction, StepEvent};
use nw_sim_core::tick::nearest_ms;

use crate::combat::{AttackOutcome, AttackRefusal};
use crate::mobs::Capsule;

use super::abilities::fresh_aim;
use super::attack::{Aim, Pace, PlayerSwing, Vitals};
use super::hit_shape::{MetVolume, PLAYER_CAPSULE, SweptShape, bodies_overlap, body_frame};
use super::passives::EventCause;
use super::{Player, Position, SimWorld};

/// The hits a player's script keeps to know which targets each met: more than the hits of the
/// sequences that play at one time.
const KEPT_HITS: usize = 32;
/// Half, from a size to its extent on each side.
const HALF: f32 = 0.5;
/// The root joint of a character, at its feet.
const ROOT_JOINT: &str = "Xform";

/// What the script of a player asked of the world in one input record.
#[derive(Debug, Clone)]
pub(super) struct ScriptBatch {
    /// The player.
    pub(super) entity: Entity,
    /// Where its body stood after the record.
    pub(super) at: Position,
    /// The way its body faced, rad.
    pub(super) yaw: f32,
    /// The record's frame time, s.
    pub(super) frame_s: f32,
    /// What its layers played, the sequences of the record first, then those it ended.
    pub(super) layers: Vec<Layer>,
    /// The fragments its layers play after the record, by the CRC-32 of the lowercase name.
    pub(super) playing: Vec<u32>,
    /// Those of them that start in the record, each with its layer; `None` when each layer goes on
    /// as before it.
    pub(super) started: Option<Vec<(u8, u32)>>,
    /// The events, in order.
    pub(super) events: Vec<StepEvent>,
}

/// The layers a record's events can come from: those it left (`after`), then those it ended or
/// went on from (`before`), each moved on by the record's frame.
pub(super) fn event_layers(before: &[Layer], after: &[Layer], frame_s: f32) -> Vec<Layer> {
    let ended = before
        .iter()
        .filter(|old| {
            !after
                .iter()
                .any(|new| new.layer == old.layer && new.run == old.run)
        })
        .map(|old| Layer {
            time_s: old.time_s + frame_s,
            ..*old
        });
    after
        .iter()
        .copied()
        .chain(ended)
        .filter(|layer| layer.sequence.is_some())
        .collect()
}

/// A melee hit of a script: one damage key in one run of a sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScriptHit {
    mark: u32,
    key: u32,
    /// The time of its sequence it swept to last, ms.
    swept_ms: u64,
    /// The targets it met.
    met: Vec<u64>,
}

/// The melee hits a player's script made lately, oldest first.
#[derive(Debug, Clone, Default)]
pub(super) struct ScriptHitsMade(Vec<ScriptHit>);

impl ScriptHitsMade {
    /// Whether the hit `key` of the run `mark` is not made yet.
    fn is_new(&self, (mark, key): (u32, u32)) -> bool {
        !self.0.iter().any(|hit| (hit.mark, hit.key) == (mark, key))
    }

    /// The hit `key` of the run `mark` at `to_ms` of its sequence, which counts from `from_ms`
    /// when it is new; `new_pulse` frees its targets. Gives the hit and the span to sweep.
    fn go_on(
        &mut self,
        (mark, key): (u32, u32),
        new_pulse: bool,
        [from_ms, to_ms]: [u64; 2],
    ) -> (&mut ScriptHit, [u64; 2]) {
        let known = self
            .0
            .iter()
            .position(|hit| (hit.mark, hit.key) == (mark, key));
        let place = known.unwrap_or_else(|| {
            if self.0.len() == KEPT_HITS {
                self.0.remove(0);
            }
            self.0.push(ScriptHit {
                mark,
                key,
                swept_ms: from_ms,
                met: Vec::new(),
            });
            self.0.len() - 1
        });
        let hit = &mut self.0[place];
        if new_pulse {
            hit.met.clear();
        }
        // A loop's time starts over.
        let span = [hit.swept_ms.min(to_ms), to_ms];
        hit.swept_ms = to_ms;
        (hit, span)
    }
}

/// The shape of the hit `step` itself; `None` for the weapon's own shape, which the step does
/// not size.
fn own_shape(step: &DamageStep) -> Option<ShapeKind> {
    match step.shape {
        HitShape::Weapon => None,
        HitShape::Sphere => Some(ShapeKind::Sphere {
            radius_m: step.radius_m,
        }),
        HitShape::Capsule | HitShape::OtherCapsule => Some(ShapeKind::Capsule {
            radius_m: step.radius_m,
            half_height_m: step.half_height_m,
        }),
        HitShape::Box => Some(ShapeKind::Box {
            half_extents_m: step.box_m.map(|size| size * HALF),
        }),
    }
}

/// Where the client casts the shape of the hit `step` on its joint, with the camera `pitch_rad`
/// down (Observed, `FUN_1446050d0`): the look's pitch turns the offset about the joint's x and
/// goes on after the step's own turn; the shape's end as its middle comes last.
fn cast_place(step: &DamageStep, pitch_rad: f32) -> Rigid {
    let tilt = quat_from_euler_deg([-pitch_rad.to_degrees(), 0.0, 0.0]);
    let half_length_m = match own_shape(step) {
        Some(ShapeKind::Capsule { half_height_m, .. }) if step.end_as_center => half_height_m,
        Some(ShapeKind::Box { half_extents_m }) if step.end_as_center => half_extents_m[2],
        _ => 0.0,
    };
    Rigid::translation(rotate(tilt, step.offset_m))
        .then_local(&Rigid::rotation(quat_from_euler_deg(step.rotation_deg)))
        .then_local(&Rigid::rotation(tilt))
        .then_local(&Rigid::translation([0.0, 0.0, half_length_m]))
}

/// The change from a hit's place with a level look, as the tables hold it, to its place with the
/// camera `pitch_rad` down; `None` for a step that does not use the pitch.
fn pitch_change(step: &DamageStep, pitch_rad: f32) -> Option<Rigid> {
    step.camera_pitch.then(|| {
        cast_place(step, 0.0)
            .inverse()
            .then_local(&cast_place(step, pitch_rad))
    })
}

/// The shapes of a hit from the start of its span to its end, in the space of the body.
fn swept_in_body(shapes: &[MeleeShape], [from_ms, to_ms]: [u64; 2]) -> Vec<SweptShape> {
    shapes
        .iter()
        .filter_map(|shape| {
            let [opens, closes] = shape.window_ms;
            Some(SweptShape {
                shape: shape.shape,
                from: shape.pose_at(from_ms.clamp(opens, closes))?,
                to: shape.pose_at(to_ms.clamp(opens, closes))?,
            })
        })
        .collect()
}

/// The sequence of `layer` as the hit tables name it.
fn played<'a>(slayer: &'a PlayerSlayer, layer: &Layer) -> Option<PlayedSequence<'a>> {
    let sequence = layer.sequence?;
    Some(PlayedSequence {
        fragment: slayer.fragment_name(sequence)?,
        tags: slayer.sequence_tags(sequence),
    })
}

/// The time of `layer` in its sequence, ms.
fn layer_ms(layer: &Layer) -> u64 {
    nearest_ms(f64::from(layer.time_s))
}

impl SimWorld {
    /// Lands what the scripts of the players asked of the world since the last call, at `now_ms`.
    pub(super) fn script_batches_due(
        &mut self,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let mut results = Vec::new();
        for batch in std::mem::take(&mut self.script_batches) {
            results.extend(self.land_script_batch(&batch, now_ms));
        }
        results
    }

    fn land_script_batch(
        &mut self,
        batch: &ScriptBatch,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let entity = batch.entity;
        let Some((connection, number)) = self
            .world
            .get::<Player>(entity)
            .map(|player| (player.connection.clone(), player.number))
        else {
            return Vec::new();
        };
        let data = Arc::clone(&self.combat.data);
        let slayer = data.player_slayer();
        let mut results = Vec::new();
        if let Some(started) = &batch.started {
            self.plays_changed(entity, (&batch.playing, started), now_ms);
        }
        for event in &batch.events {
            // The dead hit nothing; one at death's door may still ask for its end.
            let ends = matches!(event.action, StepAction::GiveUp | StepAction::Die);
            if !ends
                && self
                    .world
                    .get::<Vitals>(entity)
                    .is_none_or(|vitals| vitals.health.is_dead())
            {
                continue;
            }
            match &event.action {
                StepAction::Hit {
                    damage,
                    mark,
                    new_pulse,
                } => results.extend(self.script_hit(
                    (batch, &connection),
                    (&data, slayer),
                    (damage, *mark, *new_pulse),
                    now_ms,
                )),
                StepAction::Shoot(shot) => results.extend(self.script_shot(
                    (batch, &connection),
                    (&data, slayer),
                    shot,
                    now_ms,
                )),
                StepAction::Cast {
                    spell,
                    takes_durability,
                } => {
                    let Some(row) = data.script_spell(*spell) else {
                        tracing::warn!(player = number, spell, step = ?event.step, "script spell unknown");
                        continue;
                    };
                    // A step that casts a spell with a channel time pays over it
                    // ([`StepAction::CastGoesOn`]); a cast without a step pays at once.
                    if event.step.is_none() || data.script_channel_s(*spell).is_none() {
                        self.pay_spell(entity, row.mana_cost.unwrap_or_default());
                    }
                    if *takes_durability {
                        self.wear_weapon(number);
                    }
                    if let Some(damage_row) = &row.damage_row {
                        let start = (damage_row.as_str(), batch.playing.as_slice());
                        self.action_attack_starts(entity, start, now_ms);
                    }
                    let action = batch
                        .layers
                        .iter()
                        .find_map(|layer| played(slayer, layer))
                        .map_or("", |sequence| sequence.fragment);
                    results.extend(self.cast_ability_spell(
                        entity,
                        action,
                        row,
                        CastKind::Plain,
                        now_ms,
                    ));
                }
                StepAction::CastGoesOn(spell, seconds) => {
                    if let Some(channel_s) = data.script_channel_s(*spell) {
                        let cost = data
                            .script_spell(*spell)
                            .and_then(|row| row.mana_cost)
                            .unwrap_or_default();
                        self.pay_spell(entity, cost / channel_s * seconds);
                    }
                }
                StepAction::WeaponUsed(_) => self.wear_weapon(number),
                StepAction::GritFull => {
                    if let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) {
                        vitals.grit.fill();
                    }
                }
                StepAction::LeaveCrafting => self.close_station(entity),
                StepAction::LeaveInteraction => self.leave_interaction(entity, now_ms),
                StepAction::TellSpells(message) => {
                    self.tell_pylons(entity, *message, now_ms);
                    self.tell_tomb(entity, *message, now_ms);
                }
                StepAction::GiveUp => {
                    self.give_up_deaths_door(entity, number, now_ms);
                }
                StepAction::Die => {
                    self.die_in_water(entity, number, now_ms);
                }
                StepAction::SummonMount => self.summon(entity, now_ms),
                StepAction::LeaveMount(reason) => self.leave_mount(entity, *reason, now_ms),
                StepAction::UseItem => {
                    let quick_slot = self
                        .world
                        .get::<Player>(entity)
                        .and_then(|player| player.script.quick_slot);
                    match quick_slot {
                        Some(quick_slot) => self.drink(number, quick_slot, now_ms, self.server_ms),
                        None => tracing::warn!(player = number, "script item use without a slot"),
                    }
                }
                StepAction::ActionGoesOn(_) => {
                    let waits = self
                        .world
                        .get::<Player>(entity)
                        .is_some_and(|player| player.plays.any());
                    if waits {
                        let cause = EventCause::default();
                        self.run_own_passives(entity, (Trigger::PlayedLongEnough, cause), now_ms);
                    }
                }
                StepAction::AfterAction(fragment) => {
                    self.play_ended_passives(entity, *fragment, now_ms);
                }
                // The gather moves the tool ([`super::gathering`]), and the client tells of its
                // loadout window itself.
                StepAction::ToolOut | StepAction::ToolAway | StepAction::ShowLoadout(_) => {}
                // The client's own hands, music and emotes: its messages tell the server of a
                // performance ([`super::music`]) and of an emote (`FUN_144895450`,
                // `FUN_143947c90`, `FUN_14395b5d0`, `FUN_143943880`, `FUN_14304e590`).
                StepAction::InstrumentOut
                | StepAction::InstrumentAway
                | StepAction::MusicEvent
                | StepAction::Emote(_) => {}
                // Observed: none of the 11 hits that 60 retail captures have on a player in an
                // open window was critical, and the client only keeps the flag.
                StepAction::CritWindow(_) => {}
                StepAction::Spawn(slice) => self.spawn_script_slice(batch, slice, now_ms),
                StepAction::Despawn => self.despawn_script_slice(entity, now_ms),
                // The player's own state, taken with the record ([`super::script_step`]).
                StepAction::AimSpell(_)
                | StepAction::AimEnds
                | StepAction::PlaceSpell(_)
                | StepAction::ManaRegen(_)
                | StepAction::HitsForgotten(_)
                | StepAction::TakeItem { .. }
                | StepAction::LoadAmmo(_)
                | StepAction::PayMana { .. }
                | StepAction::PayStamina { .. }
                | StepAction::MountStamina { .. }
                | StepAction::MountDash(_)
                | StepAction::AddCharge(_)
                | StepAction::GainCharge(_)
                | StepAction::ChargeOverTime { .. }
                | StepAction::AddComboPoints { .. }
                | StepAction::StaminaRegen(_)
                | StepAction::BlockRegenRate(_)
                | StepAction::StaminaDelay(_)
                | StepAction::Guard(_)
                | StepAction::Grit(..)
                | StepAction::NoReaction(_)
                | StepAction::ConsumeAmmo(_)
                | StepAction::Immune(..)
                | StepAction::Homing(_)
                | StepAction::HomingEnds
                | StepAction::HaltArc(_)
                | StepAction::AbilityStarts(_)
                | StepAction::AbilityEnds(_)
                | StepAction::Cooldown { .. }
                | StepAction::CooldownReady(_)
                | StepAction::Stealth(_)
                | StepAction::TakeFreeUse(_)
                | StepAction::FreeUsesBack(_) => {}
            }
        }
        results
    }

    /// Takes `cost` mana of player `entity`.
    fn pay_spell(&mut self, entity: Entity, cost: f32) {
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.abilities.mana.add(-cost);
        }
    }

    /// Lands one melee hit event.
    fn script_hit(
        &mut self,
        (batch, connection): (&ScriptBatch, &ConnectionRef),
        (data, slayer): (&CombatData, &PlayerSlayer),
        (damage, mark, new_pulse): (&DamageStep, u32, bool),
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let entity = batch.entity;
        let Some(row) = data.player_row(damage.row) else {
            tracing::warn!(attacker = ?connection, row = damage.row, "script hit of an unknown row");
            return Vec::new();
        };
        // Only `Sacrifice_DeathsDoor` hits its own player, and no player can have its ability
        // (`MusketSacrifice` has no row in the ability tables).
        if damage.hits_self {
            return Vec::new();
        }
        let starts = new_pulse
            || self
                .world
                .get::<Player>(entity)
                .is_some_and(|player| player.script.hits_made.is_new((mark, damage.key)));
        if starts {
            self.action_attack_starts(entity, (row, batch.playing.as_slice()), now_ms);
        }
        let frame_ms = nearest_ms(f64::from(batch.frame_s));
        let id = (damage.row, damage.key);
        // The run of the event's own mark first, then any layer whose sequence has the hit.
        let mut layers: Vec<&Layer> = batch.layers.iter().collect();
        layers.sort_by_key(|layer| layer.run != mark);
        let to_ms = layers.first().map_or(0, |layer| layer_ms(layer));
        let found = layers.iter().find_map(|layer| {
            let at_ms = layer_ms(layer);
            let span = [at_ms.saturating_sub(frame_ms), at_ms];
            let shapes = data.script_hits().melee(played(slayer, layer)?, id, span);
            (!shapes.is_empty()).then_some((shapes, span))
        });
        let known = found.is_some();
        let (shapes, first) =
            found.unwrap_or_else(|| (Vec::new(), [to_ms.saturating_sub(frame_ms), to_ms]));
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return Vec::new();
        };
        let (hit, span) = player
            .script
            .hits_made
            .go_on((mark, damage.key), new_pulse, first);
        let met = hit.met.clone();
        let pitch_rad = player.view.map_or(0.0, |view| view.pitch);
        let mut swept = swept_in_body(&shapes, span);
        if !known {
            // The place of a joint other than the root is not known: its shape goes at the middle
            // of the body.
            let joint_m = known_joint_m(damage).unwrap_or_else(|| {
                tracing::debug!(
                    attacker = ?connection,
                    row,
                    joint = damage.joint,
                    shape = ?damage.shape,
                    layers = ?batch.layers,
                    "script hit without a shape path"
                );
                PLAYER_CAPSULE.height_m * HALF
            });
            let place = Rigid::translation([0.0, 0.0, joint_m]).then_local(
                &Rigid::translation(damage.offset_m)
                    .then_local(&Rigid::rotation(quat_from_euler_deg(damage.rotation_deg))),
            );
            swept.extend(own_shape(damage).map(|shape| SweptShape {
                shape,
                from: place,
                to: place,
            }));
        }
        if let Some(change) = pitch_change(damage, pitch_rad) {
            for shape in &mut swept {
                shape.from = shape.from.then_local(&change);
                shape.to = shape.to.then_local(&change);
            }
        }
        let frame = body_frame(batch.at, batch.yaw);
        for shape in &mut swept {
            shape.from = frame.then_local(&shape.from);
            shape.to = frame.then_local(&shape.to);
        }
        let places = if damage.allies_only {
            self.friends_by_number(entity)
        } else {
            self.attack_places(entity)
        };
        let mut touched: Vec<(u64, Option<MetVolume>)> = Vec::new();
        for (target, at, body) in &places {
            if met.contains(target) || touched.iter().any(|(other, _)| other == target) {
                continue;
            }
            let hit_box = self.hit_box_of(*target);
            let Some(shape) = swept.iter().find(|shape| {
                bodies_overlap(batch.at, PLAYER_CAPSULE, *at, *body)
                    || hit_box.as_ref().map_or_else(
                        || shape.touches(*at, *body),
                        |hit_box| shape.touches_box(hit_box),
                    )
                    || self.swing_meets_volume(*target, *at, shape)
            }) else {
                continue;
            };
            let volume = self.met_volume(*target, *at, |volume| shape.gap_to(volume));
            touched.push((*target, volume));
        }
        tracing::debug!(
            attacker = ?connection,
            row,
            mark,
            ?span,
            shapes = swept.len(),
            yaw = batch.yaw,
            at = ?batch.at,
            ?touched,
            targets = places.len(),
            "script hit"
        );
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            let (hit, _) = player
                .script
                .hits_made
                .go_on((mark, damage.key), false, span);
            hit.met.extend(touched.iter().map(|(target, _)| *target));
        }
        if damage.allies_only {
            // The rows of these hits deal no damage: their abilities put their effects on the
            // friend (`1H_Flail_Ability_Blast_Ally`: `Status_Flail_AuraBlast_Haste_Ally`).
            let row = data
                .attack(row)
                .map(|row| RowKey::of(&row.table, &row.damage_id));
            for (friend, _) in touched {
                self.run_passives((entity, friend), &[Trigger::Hit], (row, 0), now_ms);
            }
            return Vec::new();
        }
        touched
            .into_iter()
            .map(|(target, volume)| {
                self.hit_paced(
                    connection,
                    target,
                    row,
                    None,
                    Pace::of(false).on(volume),
                    now_ms,
                )
            })
            .collect()
    }

    /// The friends of `entity` ([`SimWorld::friend_places`]) by their player numbers.
    fn friends_by_number(&mut self, entity: Entity) -> Vec<(u64, Position, Capsule)> {
        self.friend_places(entity)
            .into_iter()
            .filter_map(|(friend, at, body)| {
                let friend = self.world.get::<Player>(Entity::from_bits(friend))?;
                Some((friend.number, at, body))
            })
            .collect()
    }

    /// Fires one shot event along the player's aim. The hit scan of a weapon with a spread shot
    /// lands by its client's own shot request ([`SimWorld::spreadshot`]).
    fn script_shot(
        &mut self,
        (batch, connection): (&ScriptBatch, &ConnectionRef),
        (data, slayer): (&CombatData, &PlayerSlayer),
        shot: &RangedStep,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let entity = batch.entity;
        let Some(ScriptShot { attack, guessed }) = batch.layers.iter().find_map(|layer| {
            let played = played(slayer, layer)?;
            data.script_hits().shot(played, shot.name, shot.row)
        }) else {
            tracing::warn!(
                attacker = ?connection,
                name = shot.name,
                row = shot.row,
                layers = ?batch.layers,
                "script shot without a shot in the tables"
            );
            return Vec::new();
        };
        if guessed {
            tracing::warn!(
                name = shot.name,
                action = attack.action,
                damage_row = attack.damage_row,
                "script shot of a name the table does not have: the first of its row"
            );
        }
        let damage_row = attack.damage_row.as_str();
        self.action_attack_starts(entity, (damage_row, batch.playing.as_slice()), now_ms);
        let spread = self
            .held_weapon(entity)
            .is_some_and(|(weapon, _)| weapon.spread_shot);
        if spread && self.expect_spread_shot(entity, &attack) {
            return self
                .spread_shot_fired(entity, now_ms)
                .map_or_else(Vec::new, |early| {
                    self.spreadshot(connection, &early, now_ms)
                });
        }
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return Vec::new();
        };
        if let Some(taken) = shot.takes_ammo.filter(|_| shot.ammo_slot.is_none())
            && let Some(gear) = player.gear.as_mut()
        {
            gear.take_loaded(Some(taken), now_ms);
        }
        let aim = Aim {
            facing: player.view.map(|view| view.yaw),
            pitch: player.view.map(|view| view.pitch),
            lock_target: None,
            point: fresh_aim(player.aim, now_ms),
            camera: player.camera,
        };
        let aim = Aim {
            lock_target: self
                .world
                .get::<Vitals>(entity)
                .and_then(Vitals::lock_target),
            ..aim
        };
        tracing::info!(
            target: PLAY_TARGET,
            attacker = ?connection,
            action = attack.action,
            damage_row = attack.damage_row,
            "script shot"
        );
        debug_assert!(!matches!(attack.hit, AttackHit::Melee { .. }));
        let shot = PlayerSwing {
            attacker: connection.clone(),
            aim,
            attack,
        };
        self.land(&shot, now_ms)
    }
}

/// How high over the feet the joint of `damage` is, when no table has the hit: the player's own
/// root joint. `None`: only an animation knows it.
fn known_joint_m(damage: &DamageStep) -> Option<f32> {
    (damage.attached == 0 && damage.joint == lowercase_crc32(ROOT_JOINT)).then_some(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    const MARK: u32 = 4;
    const KEY: u32 = 9;
    const TARGET: u64 = 77;
    const AHEAD_M: f32 = 2.0;
    const HALF_LENGTH_M: f32 = 0.75;

    /// A hit with a capsule ahead of the body.
    fn step(camera_pitch: bool) -> DamageStep {
        DamageStep {
            key: KEY,
            row: 0,
            hits_self: false,
            scale: [1.0; 3],
            offset_m: [0.0, AHEAD_M, 0.0],
            rotation_deg: [0.0; 3],
            shape: HitShape::Capsule,
            radius_m: 1.0,
            half_height_m: HALF_LENGTH_M,
            box_m: [0.0; 3],
            attached: 0,
            joint: 0,
            weapon_slot: 0,
            ammo_slot: 0,
            through_walls: false,
            end_as_center: true,
            camera_pitch,
            takes_durability: true,
            allies_only: false,
        }
    }

    const ORIGIN: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// The joint of the flail's ally hits (retail script: joint 2085387840) is the root, at the
    /// feet. The joint of a weapon in the hand is not known here.
    #[test]
    fn the_root_joint_of_a_hit_is_at_the_feet() {
        const FLAIL_ALLY_JOINT: u32 = 2_085_387_840;
        let on = |attached, joint| {
            known_joint_m(&DamageStep {
                attached,
                joint,
                ..step(false)
            })
        };
        assert_eq!(on(0, FLAIL_ALLY_JOINT), Some(0.0));
        assert_eq!(on(1, FLAIL_ALLY_JOINT), None);
        assert_eq!(on(0, 0), None);
    }

    /// A hit goes on from where it swept to and keeps its targets; a pulse frees them, and
    /// another run is another hit.
    #[test]
    fn a_hit_goes_on_in_its_run() {
        let mut made = ScriptHitsMade::default();
        let (hit, span) = made.go_on((MARK, KEY), false, [100, 133]);
        assert_eq!(span, [100, 133]);
        hit.met.push(TARGET);
        let (hit, span) = made.go_on((MARK, KEY), false, [150, 166]);
        assert_eq!((span, hit.met.as_slice()), ([133, 166], &[TARGET][..]));
        assert!(made.go_on((MARK, KEY), true, [166, 200]).0.met.is_empty());
        assert!(made.go_on((MARK + 1, KEY), false, [0, 33]).0.met.is_empty());
    }

    /// The client turns the offset of a pitched hit, not only the shape (`FUN_1446050d0`): with
    /// the look straight up, a shape ahead of the joint is over it, and its length points back.
    #[test]
    fn a_look_up_lifts_a_pitched_hit() {
        const TOLERANCE_M: f32 = 1.0e-5;
        let look_up = -std::f32::consts::FRAC_PI_2;
        assert!(pitch_change(&step(false), look_up).is_none());
        let level = cast_place(&step(true), 0.0);
        let place = level.then_local(&pitch_change(&step(true), look_up).unwrap());
        let expected = [0.0, -HALF_LENGTH_M, AHEAD_M];
        for (got, want) in place.apply([0.0; 3]).into_iter().zip(expected) {
            assert!((got - want).abs() < TOLERANCE_M, "{place:?}");
        }
    }

    /// The hits kept stay bounded.
    #[test]
    fn old_hits_are_forgotten() {
        let mut made = ScriptHitsMade::default();
        for mark in 0..100 {
            made.go_on((mark, KEY), false, [0, 33]);
        }
        assert_eq!(made.0.len(), KEPT_HITS);
        assert_eq!(made.0.last().map(|hit| hit.mark), Some(99));
    }

    /// An event of a sequence that ended in its record still finds the sequence, a frame on;
    /// one that goes on is there once.
    #[test]
    fn the_ended_sequence_comes_after_the_new_one() {
        const FRAME_S: f32 = 0.5;
        let layer = |sequence, run| Layer {
            layer: 0,
            state: Some(1),
            sequence: Some(sequence),
            time_s: 1.0,
            run,
            started: 1,
        };
        let (old, new) = (layer(10, 1), layer(11, 2));
        let moved = Layer {
            time_s: 1.0 + FRAME_S,
            ..old
        };
        assert_eq!(event_layers(&[old], &[new], FRAME_S), [new, moved]);
        assert_eq!(event_layers(&[old], &[moved], FRAME_S), [moved]);
    }

    /// The end of the crafting state closes the station; the script's end of the interaction
    /// ends it as the client's own message does.
    #[test]
    fn the_script_closes_the_station_and_the_interaction() {
        use nw_sim_core::slayer_script::buses::Interaction;

        use super::super::LastInteraction;
        use super::super::tests::{NOW, connection, join, world_with_spawns};

        const NUMBER: u64 = 1;
        const OPENED_WITH: u64 = 5;
        const KIND: u8 = 3;
        const STATION: &str = "Blacksmith3";
        let mut world = world_with_spawns(Vec::new());
        join(&mut world, NUMBER, 0.0);
        let entity = world.by_connection[&connection(NUMBER)];
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        player.station = Some(STATION.to_owned());
        player.station_interaction = Some(OPENED_WITH);
        player.open_interaction = Some((OPENED_WITH, Vec::new()));
        player.last_interaction = Some(LastInteraction {
            asked: (KIND, OPENED_WITH),
            at_ms: NOW,
            cancelled: false,
        });
        let facts = world.script_world(entity).expect("facts");
        assert_eq!(facts.crafting_tag, Some("Blacksmithing_Craft"));
        assert_eq!(facts.interaction, Interaction::Entity);
        let mut land = |action| {
            let batch = ScriptBatch {
                entity,
                at: ORIGIN,
                yaw: 0.0,
                frame_s: 0.0,
                layers: Vec::new(),
                playing: Vec::new(),
                started: None,
                events: vec![StepEvent { step: None, action }],
            };
            world.land_script_batch(&batch, NOW);
            let player = world.world.get::<Player>(entity).expect("player");
            (
                player.station.is_some(),
                player.open_interaction.is_some(),
                player
                    .last_interaction
                    .as_ref()
                    .is_some_and(|last| last.cancelled),
            )
        };
        assert_eq!(land(StepAction::LeaveCrafting), (false, true, false));
        assert_eq!(land(StepAction::LeaveInteraction), (false, false, true));
    }

    /// a downed player's script may end it: retail names the full time after a give up and none
    /// after a death in water. an upright player stays alive
    #[test]
    fn a_downed_player_dies_when_its_script_asks() {
        use super::super::attack::tests::put_at_door;
        use super::super::tests::{NOW, connection, join, world_with_spawns};

        const NUMBER: u64 = 1;
        const DELAY_MS: u64 = 1_000;
        const LATER: u64 = NOW + 3_000;
        for (action, in_water) in [(StepAction::GiveUp, false), (StepAction::Die, true)] {
            let mut world = world_with_spawns(Vec::new());
            join(&mut world, NUMBER, 0.0);
            let entity = world.by_connection[&connection(NUMBER)];
            let batch = ScriptBatch {
                entity,
                at: ORIGIN,
                yaw: 0.0,
                frame_s: 0.0,
                layers: Vec::new(),
                playing: Vec::new(),
                started: None,
                events: vec![StepEvent { step: None, action }],
            };
            let died = |world: &SimWorld| {
                let vitals = world.world.get::<Vitals>(entity).expect("vitals");
                (vitals.dead_since_ms, vitals.deaths_door_ms)
            };
            world.land_script_batch(&batch, NOW);
            assert_eq!(died(&world), (None, None), "upright");
            put_at_door(&mut world, NUMBER, (NOW, DELAY_MS));
            let door_ms = world.content.deaths_door.time_ms;
            world.land_script_batch(&batch, LATER);
            let named = if in_water { 0 } else { door_ms };
            assert_eq!(died(&world), (Some(LATER), Some(named)));
        }
    }

    /// Retail (`WEAPON-CODEX` own and an Outpost Rush, 64 cards of these slices): the slice is an
    /// entity of its own with a place and, but for the 5 m one, an unfinished timer; it goes when
    /// its step ends. A name with no retail card spawns nothing.
    #[test]
    fn a_script_slice_stands_until_its_step_ends() {
        use nw_messages::MemberState;

        use super::super::tests::{NOW, connection, join, world_with_spawns};

        const NUMBER: u64 = 1;
        const STEP_MS: u64 = 115;
        /// Each name with its members, and its timer, s.
        const CARDS: [(&str, usize, Option<f32>); 3] = [
            ("VFX_Veg_Bend_2m.dynamicslice", 3, Some(1.0)),
            ("VFX_Veg_Bend_5m.dynamicslice", 2, None),
            ("Warhammer_AOE_01.dynamicslice", 0, None),
        ];
        let mut world = world_with_spawns(Vec::new());
        join(&mut world, NUMBER, 0.0);
        let entity = world.by_connection[&connection(NUMBER)];
        for (name, members, timer_s) in CARDS {
            let mut land = |action, now_ms| {
                let batch = ScriptBatch {
                    entity,
                    at: Position {
                        x: 1.0,
                        y: 2.0,
                        z: 3.0,
                    },
                    yaw: 0.0,
                    frame_s: 0.0,
                    layers: Vec::new(),
                    playing: Vec::new(),
                    started: None,
                    events: vec![StepEvent { step: None, action }],
                };
                world.land_script_batch(&batch, now_ms);
                world
                    .world
                    .get::<Player>(entity)
                    .expect("player")
                    .script
                    .slice
            };
            let slice = land(StepAction::Spawn(name.to_owned()), NOW);
            assert_eq!(land(StepAction::Despawn, NOW + STEP_MS), None);
            assert_eq!(slice.is_some(), members > 0, "{name}");
            let Some(slice) = slice else { continue };
            let card = world.stations.members(slice).expect("the card");
            assert_eq!(card.len(), members, "{name}");
            let timer = card.iter().find_map(|member| match &member.state {
                MemberState::DelayedEvent(timer) => Some(timer),
                _ => None,
            });
            assert_eq!(timer.and_then(|timer| timer.total_delay_s), timer_s);
            assert!(timer.is_none_or(|timer| timer.completed == Some(false)));
            assert!(world.spell_entities.contains(&(slice, NOW + STEP_MS)));
        }
    }
}
