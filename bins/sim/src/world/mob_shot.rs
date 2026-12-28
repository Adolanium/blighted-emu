// SPDX-License-Identifier: AGPL-3.0-or-later
//! The projectiles mobs fire. A `CAGE-RangedAttack` clip of the action a mob plays
//! ([`crate::mob_ai::RangedClip`]) fires the attack its `RangedAttackName` names in the ranged
//! profile of the mob's weapon (main hand, else mouth slot): the ranged attack database gives
//! its range and radius, the clip's projectile slice its flight. The mob aims at its target,
//! ahead of it when the clip leads (`AILeadTarget`, by at most `AILeadTargetMaxAngle`). Once it
//! flew as far as its aim point, it hits the target when the target's body is then on its way:
//! the straight line on to the attack's range, or the spot where a lobbed throw comes down, both
//! as wide as the projectile. It aims at the middle of the body. Before, the feet had to be at or
//! over the height they had when the shot left, so a player who walked downhill was never hit:
//! 22 of 30 misses passed within 0.6 m of the body's middle line (live 2026-12-26).
//!
//! Observed: retail Janszoon threw his anchor (`Officer_AnchorToss`, newchar-retail 1246273 ms,
//! the player 8.7 m away) and the player lost 40 health 1.53 s later, his table's `Anchor_Toss`
//! row (0.7 of the base 58 his axe hits show: `Damned_2H_GreatAxe_Melee_Light` 0.5 for 29,
//! `_Heavy` 1.2 for 69); the clip fires 1.27 s into the throw and the anchor slice flies at
//! 30 m/s. Inferred: the landing test on the body (the client's projectile collision is not
//! read), and a flight time of the slice's speed along the ground (its arc is not drawn).
//!
//! **Entity.** Every client sees a mob's projectile by its entity, as a player's
//! ([`super::shot_entity`]): when the clip fires, the server spawns a card of the clip's slice
//! with its ownership (when the slice has one) and its projectile state (the spawn point, the
//! velocity, the gravity of an arcing attack, the mob as its owner, the attack's index in the
//! ranged attack database, the CRC of the mob's damage table and the clip row's index in it),
//! each on the slice's own component. Observed (newchar-retail-2026-09-18): a grenadier's
//! `Drowned_Miner_Throw` at 800.471 s spawned `corrupted_miner_bomb` (`9bfbf59a…`) at 802.637 s,
//! the clip's 2.167 s, with ownership on 1 and the projectile on 2 (attack 198, table
//! `FTUEDamageTableMiner`, row 0, gravity 15); the first mate's anchor throw spawned
//! `corrupted_firstmate_anchor_projectile` at 1247.540 s, its projectile on 1 (attack 204, no
//! gravity). Before, the sim spawned none: a grenadier lit its bomb and threw nothing (live
//! 2026-11-26 01:50, 17 of 17 throws).
//!
//! **Arc.** An attack with arc settings ([`nw_ai::data::ArcTrajectory`]) is lobbed: it rises its
//! lob height under its gravity, both taken at the target's distance, and comes down on the
//! aim point; the flight is that throw's time. Observed: 9 of 12 retail grenadier bombs rose at
//! 3.46 m/s under a gravity of 15 (the 0.4 m lob of `Grenadier_Bomb` beyond 4 m), each one's
//! level speed its own; a bomb from 7.3 m and from 11.4 m hurt 1.16 s and 1.29 s after its
//! card (`12a_msq_15` 167.864 s, newchar-retail 802.637 s), where the sim's straight 20 m/s
//! flew 0.44 s. Inferred: a target above the thrower is cleared by the lob over its height (3
//! retail bombs rose faster, toward targets whose height is not known); an arc of no lob height
//! flies straight at the slice's speed (Observed: one retail bomb at 20 m/s down, with the
//! gravity of 10 of the near end).
//!
//! **Level.** a shot stops at the first solid or terrain before its target, and lands there.
//! Observed (169 retail recordings): 49 mob shots ended 2 m and more short of a player on their
//! line, 6 of the 25 longest on a solid with no entity, as `SQ-Elysian-Wilds-1` 344.49 s, 27.5 m
//! short. 171 that name the player end 0.36 m from its place (median)
//!
//! **Landing.** what a shot leaves ([`nw_ai::data::Landing`]) comes where it lands and hurts by
//! itself. it stands on when its shooter dies; one that goes with its shot ends with the entity of
//! that. Observed (retail): 6 of 6 pools stood on after their archer, up to 16 s
//!
//! **Impact.** A slice that spawns a slice with a damage area where it hits
//! ([`nw_ai::data::ProjectileImpact`]) explodes where it lands, hit or miss: the impact's entity
//! (card, ownership, position and its delayed events) spawns there and its row hits each player
//! within its radius once. A shot of a row of coefficient 0 lands no hit of its own. Observed:
//! the grenadier bomb's own row `Drowned_Miner_Bomb` has coefficient 0 (live 2026-11-26: 17
//! hits of 0); retail sent its explosion's card (`corrupted_miner_bomb_explosion`) 36 to 58 ms
//! after the one hit the player took of `Drowned_Miner_Bomb_Explosion` (coefficient 1: 295.86,
//! a fifth of it 60.3 for the grenadier's torch swing, `12a_msq_22` 135.678 s), and 5 misses
//! each spawned an explosion. a player whom the shot itself hit takes the explosion too: 1,146 of
//! an ice arrow and 421 of its blast 2 ms later (909), 2,319 twice of a shard spike (1011).
//! Inferred: the impact entity stays until its last delayed event ends (the slice's `destroy`);
//! an impact's hit needs its mob alive.

use nw_ai::data::{DelayedEvent, Landing, ProjectileEntity, ProjectileImpact, RangedAttackStream};
use nw_content::player_attacks::{Flight, ShapeKind};
use nw_content::status_effects::RowKey;
use nw_formats::mannequin::DeathActivity;
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::rigid::{Rigid, Vec3, add, length, scale, sub};
use nw_messages::facet::facet_entity;
use nw_messages::projectile_state::ProjectileState;
use nw_messages::{
    BundleMember, DelayedEventState, MemberState, PositionInTheWorldReplicatedState, Rotation,
    WorldPosition,
};
use nw_sim_core::{Damage, Ground, Position};

use super::Body;
use super::Player;
use super::SimWorld;
use super::arc_shot::ArcFlight;
use super::attack::{Life, MobHitStyle};
use super::crafting::unowned;
use super::hit_shape::{PLAYER_CAPSULE, SweptShape, turn};
use super::mob_timeline::yaw_toward;
use super::projectile::{AimLine, line_meets_level, muzzle_of};
use super::shot_entity::{AFTER_END_MS, ProjectileSpawn, velocity};
use super::slice_signals::Bringer;
use super::spell_areas::{PERMISSION_RULE, yaw_rotation};
use super::turrets::HeldHit;
use crate::combat::AttackOutcome;
use crate::mob_ai::{RangedClip, Strike};
use crate::mobs::MobAttackIntent;

/// Milliseconds per second.
const MS_PER_SECOND: f32 = 1_000.0;
/// The 2 of a throw's rise, `v² = 2 g h`.
const TWICE: f32 = 2.0;
/// How far over the feet of a mob its shot leaves, for what the level stops. Observed: the median of
/// 10,829 retail shots of 168 creatures (1.32 to 2.17 for the middle half). Lower, and a parapet
/// would stop a shot that goes over it
const SHOT_HEIGHT_M: f32 = 1.63;

/// A projectile a mob fired, on its way to where it aimed.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MobShot {
    mob: u64,
    target: u64,
    /// The hit it lands.
    amount: u32,
    style: MobHitStyle,
    /// Where it lands.
    aim: Position,
    /// the level stopped it there, before its target
    stopped: bool,
    /// What it meets on its way.
    way: SweptShape,
    /// When it lands.
    land_ms: u64,
    /// The slot key of its projectile entity, when it has one.
    entity: Option<u64>,
    /// What it spawns and hits with where it lands, and the yaw it flew along.
    impact: Option<(ProjectileImpact, f32)>,
    /// what stands where it lands, and that yaw
    lands: Option<(Landing, f32)>,
    /// how long its entity stands on once it landed
    stuck_ms: u64,
}

/// How a lobbed throw flies ([`lob`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Lob {
    /// Its speed along the ground, m/s.
    level_mps: f32,
    /// Its speed up when it leaves, m/s.
    up_mps: f32,
    /// How long it flies, s.
    flight_s: f32,
}

/// The throw from `from` to `to` that rises `lob_m` over the higher of the two under
/// `gravity_mps2` (module doc **Arc**); `None` for no lob height or no gravity.
fn lob(from: Position, to: Position, lob_m: f32, gravity_mps2: f32) -> Option<Lob> {
    if lob_m <= 0.0 || gravity_mps2 <= 0.0 {
        return None;
    }
    let rise_m = to.z - from.z;
    let up_mps = (TWICE * gravity_mps2 * (lob_m + rise_m.max(0.0))).sqrt();
    let flight_s =
        (up_mps + (up_mps * up_mps - TWICE * gravity_mps2 * rise_m).sqrt()) / gravity_mps2;
    Some(Lob {
        level_mps: from.horizontal_distance(to) / flight_s,
        up_mps,
        flight_s,
    })
}

/// The flight of a shot whose clip names no slice and whose mob has no ammo for it: straight at the
/// clip's `ProjectileSpeed`, the speed its aim leads with, until it passes the attack's range.
/// Inferred: retail shows no such shot.
fn straight_flight(speed_mps: f32, range_m: f32) -> Flight {
    Flight {
        base_speed_mps: speed_mps,
        extra_speed_mps: 0.0,
        time_for_max_speed_s: 0.0,
        gravity_mps2: 0.0,
        lifetime_s: range_m / speed_mps,
        launch: None,
    }
}

/// The point a shot from `from` aims at for a target at `target` that moves at `velocity` (m/s
/// on the ground) and that the shot reaches after `flight_s`: where the target will be, turned
/// back toward the target by what passes `max_turn_rad`.
pub(super) fn lead(
    from: Position,
    target: Position,
    velocity: [f32; 2],
    flight_s: f32,
    max_turn_rad: f32,
) -> Position {
    let ahead = Position {
        x: target.x + velocity[0] * flight_s,
        y: target.y + velocity[1] * flight_s,
        z: target.z,
    };
    let direct = yaw_toward(from, target);
    let led = turn(direct, yaw_toward(from, ahead));
    if led.abs() <= max_turn_rad {
        return ahead;
    }
    let yaw = direct + led.clamp(-max_turn_rad, max_turn_rad);
    let distance_m = from.horizontal_distance(ahead);
    // Yaw 0 faces +y; yaw grows toward -x (see `yaw_toward`).
    Position {
        x: from.x - yaw.sin() * distance_m,
        y: from.y + yaw.cos() * distance_m,
        z: target.z,
    }
}

/// A lifetime of `seconds` in whole milliseconds.
pub(super) fn whole_ms(seconds: f32) -> u64 {
    // A flight or a lifetime of at most a few seconds.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a flight or a lifetime of a few seconds"
    )]
    let ms = (seconds.max(0.0) * MS_PER_SECOND).round() as u64;
    ms
}

/// The ownership of a mob's projectile or impact on `component`: no one's, as retail's
/// (`RETAIL_OWNERSHIP` of the tests).
pub(super) fn ownership_member(component: u64) -> BundleMember {
    BundleMember {
        component,
        state: MemberState::Ownership(unowned(PERMISSION_RULE, "")),
    }
}

/// The entity and the area hit of an impact slice, its damage row by name: a projectile's impact
/// ([`ProjectileImpact`]) or the explosion of a gimmick object
/// ([`nw_world::seasonal_spawns::GimmickExplosion`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct AreaImpact<'a> {
    pub slice: ImpactSlice<'a>,
    /// The unique id of the damage table of its hit.
    pub table: &'a str,
    /// The row of its hit.
    pub row: &'a str,
    /// The radius of its damage shape, m.
    pub radius_m: f32,
    /// [`Strike::spares_downed`]
    pub spares_downed: bool,
}

/// The hit of a damage row that no clip of a mob names.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RowHit<'a> {
    /// The unique id of its damage table.
    pub table: &'a str,
    pub row: &'a str,
    /// Its base damage in place of the mob's.
    pub base_damage: Option<u32>,
    /// For a beam's: the stamina a block of it takes.
    pub beam_block: Option<f32>,
    /// A block does not stop it, whatever its row says.
    pub unblockable: bool,
    /// [`Strike::spares_downed`]
    pub spares_downed: bool,
    /// the thing of the mob that the hit names in its place
    pub thing: Option<u64>,
}

impl<'a> RowHit<'a> {
    /// The hit of `row` of `table` with the mob's own damage.
    pub(super) const fn of(table: &'a str, row: &'a str) -> Self {
        Self {
            table,
            row,
            base_damage: None,
            beam_block: None,
            unblockable: false,
            spares_downed: false,
            thing: None,
        }
    }

    /// The hit of `mob` on `target`, who is at `target_at`.
    pub(super) fn intent(&self, mob: u64, target: u64, target_at: Position) -> MobAttackIntent {
        MobAttackIntent {
            mob,
            target,
            target_at,
            mob_move: None,
            strike: Some(Strike {
                table: self.table.to_owned(),
                row: self.row.to_owned(),
                weapon: None,
                shape: None,
                ranged: None,
                open_until_ms: None,
                hit: None,
                base_damage: self.base_damage,
                beam_block: self.beam_block,
                spares_downed: self.spares_downed,
            }),
        }
    }
}

/// The slice that comes where a shot lands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ImpactSlice<'a> {
    /// Its asset GUID.
    pub asset: [u8; 16],
    /// The component of its ownership state, when it has one.
    pub ownership_component: Option<u64>,
    /// The component of its position state, when it has one.
    pub position_component: Option<u64>,
    /// Its delayed events, in component order.
    pub delayed_events: &'a [DelayedEvent],
    /// How long it stays; `None`: until its last delayed event ends.
    pub lasts_ms: Option<u64>,
}

/// The states of the impact entity of `impact` at `at`, turned by `turn` when it has a turn: its
/// ownership, its position and its delayed events, not yet run (Observed:
/// `corrupted_miner_bomb_explosion`'s delayed event `01 03 4500 00`, 5 s not completed,
/// newchar-retail-2026-09-18 803.988 s).
/// Observed: a Fire Cannon's impact is turned along the ball's flight at its end
/// ([`super::gathering::wall_cannon`]). Inferred: a mob shot's impact is turned to its yaw.
fn impact_members(
    impact: &ImpactSlice<'_>,
    at: WorldPosition,
    turn: Option<Rotation>,
) -> Vec<BundleMember> {
    let ownership = impact.ownership_component.map(ownership_member);
    let position = impact.position_component.map(|component| BundleMember {
        component,
        state: MemberState::Position(PositionInTheWorldReplicatedState {
            position: Some(at),
            rotation: turn,
            scale: None,
        }),
    });
    let events = impact.delayed_events.iter().map(|event| BundleMember {
        component: event.component,
        state: MemberState::DelayedEvent(DelayedEventState {
            total_delay_s: Some(event.delay_s),
            completed: Some(false),
        }),
    });
    ownership
        .into_iter()
        .chain(position)
        .chain(events)
        .collect()
}

/// How long the impact entity of `impact` stays.
fn impact_lasting_ms(impact: &ImpactSlice<'_>) -> u64 {
    let last_event_ms = || {
        impact
            .delayed_events
            .iter()
            .map(|event: &DelayedEvent| whole_ms(event.delay_s))
            .max()
    };
    impact
        .lasts_ms
        .or_else(last_event_ms)
        // Inferred: one without a delayed event stays as a shot entity after its end.
        .unwrap_or(AFTER_END_MS)
}

/// A shot's way: where it leaves, how it leaves (its velocity and the gravity of an arcing
/// attack), how long it flies to where it lands, and how long its flight may last
/// (`m_flyingLifetime`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct ShotWay {
    muzzle: Position,
    velocity: [f32; 3],
    gravity_mps2: Option<f32>,
    flight_s: f32,
    lifetime_s: f32,
}

impl ShotWay {
    /// What a projectile of `radius_m` meets when it gets to its aim point `aim`: the line from
    /// its muzzle through the middle of the body there and on to `range_m`; for a lobbed throw
    /// the way down through that body.
    fn meets(&self, aim: Position, radius_m: f32, range_m: f32) -> SweptShape {
        let middle = point(muzzle_of(aim));
        let (from, to) = if self.gravity_mps2.is_some() {
            (point(aim), middle)
        } else {
            let from = point(self.muzzle);
            let line = sub(middle, from);
            let on = range_m / length(line).max(f32::EPSILON);
            (from, add(from, scale(line, on)))
        };
        swept(from, to, radius_m)
    }

    /// what a projectile of `radius_m` meets that the level stops at `at`: the line to there; of a
    /// lobbed throw the place itself
    fn meets_until(&self, at: Position, radius_m: f32) -> SweptShape {
        let from = if self.gravity_mps2.is_some() {
            at
        } else {
            self.muzzle
        };
        swept(point(from), point(at), radius_m)
    }

    /// where `ground` stops the shot of mob `mob` at `from` before it gets within `reach_m` of its
    /// aim point `aim`, and after how long, s (module doc **Level**)
    fn stop(
        &self,
        ground: &dyn Ground,
        (mob, from): (u64, Position),
        aim: Position,
        reach_m: f32,
    ) -> Option<(Position, f32)> {
        let along_m = from.horizontal_distance(aim);
        if along_m <= reach_m {
            return None;
        }
        let muzzle = Position {
            z: from.z + SHOT_HEIGHT_M,
            ..from
        };
        let stop = if let Some(fall_mps2) = self.gravity_mps2 {
            let flight = ArcFlight {
                muzzle,
                velocity: self.velocity,
                fall_mps2,
                flying_ms: whole_ms(self.flight_s),
            };
            let hit = flight.hit(facet_entity(mob), ground)?;
            (hit.at, hit.after_s)
        } else {
            let start = point(muzzle);
            let way = sub(point(muzzle_of(aim)), start);
            let at = line_meets_level(ground, muzzle, along_m, |gone_m| {
                let [x, y, z] = add(start, scale(way, gone_m / along_m));
                Position { x, y, z }
            })?;
            (at, self.flight_s * muzzle.horizontal_distance(at) / along_m)
        };
        (stop.0.horizontal_distance(aim) > reach_m).then_some(stop)
    }
}

/// a sphere of `radius_m` that goes from `from` to `to`
fn swept(from: Vec3, to: Vec3, radius_m: f32) -> SweptShape {
    let pose = |translation| Rigid {
        translation,
        ..Rigid::IDENTITY
    };
    SweptShape {
        shape: ShapeKind::Sphere { radius_m },
        from: pose(from),
        to: pose(to),
    }
}

/// `at` as a vector.
const fn point(at: Position) -> Vec3 {
    [at.x, at.y, at.z]
}

impl SimWorld {
    /// The mob of `intent` at `from` fires the projectile of `clip` at its target at `now_ms`,
    /// to land `amount` in `style` ([`SimWorld::mob_shots_due`]); its slice's entity shows it
    /// (module doc **Entity**). A shot whose attack, profile or flight the data does not have is
    /// not fired; a target beyond its range is missed.
    pub(super) fn fire_mob_shot(
        &mut self,
        intent: &MobAttackIntent,
        clip: &RangedClip,
        amount: u32,
        style: MobHitStyle,
        from: Position,
        now_ms: u64,
    ) {
        let data = self.mobs.ai().data();
        let weapon = intent
            .strike
            .as_ref()
            .and_then(|strike| strike.weapon.as_deref());
        let profile = weapon.and_then(|weapon| self.combat.data.ranged_profile_of_item(weapon));
        let attack = profile
            .and_then(|profile| data.ranged_attack(profile, &clip.attack))
            .copied();
        let Some(attack) = attack else {
            tracing::warn!(
                mob = intent.mob,
                attack = clip.attack,
                reason = "no ranged attack",
                ?weapon,
                ?clip,
                "mob attack not started"
            );
            return;
        };
        let stream = profile
            .and_then(|profile| data.ranged_attack_stream(profile, &clip.attack))
            .copied();
        let entity = clip
            .slice
            .as_deref()
            .and_then(|slice| data.projectile_entity(slice))
            .cloned();
        let flight = if attack.hit_scan {
            None
        } else {
            let of_slice = clip.slice.as_deref();
            let of_slice = of_slice.and_then(|slice| data.projectile_flight(slice));
            // the slice of an ammo can have no flight of its own
            let flight = of_slice.or_else(|| {
                let speed_mps = clip.speed_mps?;
                Some(straight_flight(speed_mps, attack.range_m))
            });
            if flight.is_none() {
                tracing::warn!(
                    mob = intent.mob,
                    attack = clip.attack,
                    reason = "no flight",
                    ?clip,
                    "mob attack not started"
                );
                return;
            }
            flight
        };
        let Some((target_at, velocity)) = self.shot_target(intent.target) else {
            return;
        };
        let flight_to =
            |distance_m: f32| flight.map_or(Some(0.0), |flight| flight.time_to(distance_m));
        let aim = match flight_to(from.horizontal_distance(target_at)) {
            Some(flight_s) if clip.lead => {
                lead(from, target_at, velocity, flight_s, clip.lead_max_rad)
            }
            _ => target_at,
        };
        let distance_m = from.horizontal_distance(aim);
        let flight_s = flight_to(distance_m).filter(|_| distance_m <= attack.range_m);
        let Some(flight_s) = flight_s else {
            tracing::debug!(
                mob = intent.mob,
                attack = clip.attack,
                reason = "out of range",
                distance = distance_m,
                "mob attack not started"
            );
            return;
        };
        let way = Self::shot_way(from, aim, flight, stream.as_ref(), flight_s);
        let reach_m = PLAYER_CAPSULE.radius_m + attack.radius_m;
        let stop = way.stop(self.ground.as_ref(), (intent.mob, from), aim, reach_m);
        let (lands_at, flight_s) = stop.unwrap_or((aim, way.flight_s));
        let flight_ms = whole_ms(flight_s);
        tracing::debug!(
            mob = intent.mob,
            attack = clip.attack,
            distance = distance_m,
            flight_ms,
            stopped = stop.is_some(),
            "mob shot"
        );
        // A hit scan flies no projectile.
        let spawned = match (&entity, &stream, flight) {
            (Some(entity), Some(stream), Some(_)) => {
                self.spawn_mob_shot_entity(intent, entity, stream, way, now_ms)
            }
            _ => None,
        };
        let lands = entity.as_ref().and_then(|entity| entity.lands);
        let stuck_s = entity
            .as_ref()
            .map_or(0.0, |entity| entity.stuck_lifetime_s);
        self.mob_shots.push(MobShot {
            mob: intent.mob,
            target: intent.target,
            amount,
            style: style.fired(),
            aim: lands_at,
            stopped: stop.is_some(),
            way: if stop.is_some() {
                way.meets_until(lands_at, attack.radius_m)
            } else {
                way.meets(aim, attack.radius_m, attack.range_m)
            },
            land_ms: now_ms.saturating_add(flight_ms),
            entity: spawned,
            impact: entity
                .and_then(|entity| entity.impact)
                .map(|impact| (impact, yaw_toward(way.muzzle, aim))),
            lands: lands.map(|thing| (thing, yaw_toward(way.muzzle, aim))),
            stuck_ms: whole_ms(stuck_s).saturating_add(AFTER_END_MS),
        });
    }

    /// The way of a shot of `flight` (`None`: a hit scan) from a mob at `from` to `aim`, of the
    /// attack placed by `stream`, which flies `flight_s` straight: lobbed when the attack arcs
    /// (module doc **Arc**), else straight at the flight's speed along the line from the middle
    /// of the mob's body to the middle of the target's. Observed: 150 straight mob shots of 62
    /// retail recordings pass 1.18 m over the player's feet (median).
    fn shot_way(
        from: Position,
        aim: Position,
        flight: Option<Flight>,
        stream: Option<&RangedAttackStream>,
        flight_s: f32,
    ) -> ShotWay {
        let muzzle = muzzle_of(from);
        let arc = stream
            .and_then(|stream| stream.arc)
            .map(|arc| arc.at(muzzle.horizontal_distance(aim)));
        let lobbed = arc.and_then(|(lob_m, gravity_mps2)| lob(muzzle, aim, lob_m, gravity_mps2));
        let (velocity, flight_s) = match lobbed {
            Some(lob) => {
                let line = AimLine {
                    yaw: yaw_toward(muzzle, aim),
                    pitch: -lob.up_mps.atan2(lob.level_mps),
                };
                (
                    velocity(line, lob.level_mps.hypot(lob.up_mps)),
                    lob.flight_s,
                )
            }
            None => {
                let speed_mps = flight.map_or(0.0, |flight| flight.base_speed_mps);
                let line = AimLine::of(from, Some(muzzle_of(aim)), None, None);
                (
                    line.map_or([0.0; 3], |line| velocity(line, speed_mps)),
                    flight_s,
                )
            }
        };
        ShotWay {
            muzzle,
            velocity,
            gravity_mps2: arc.map(|(_, gravity_mps2)| gravity_mps2),
            flight_s,
            lifetime_s: flight.map_or(flight_s, |flight| flight.lifetime_s),
        }
    }

    /// Spawns the projectile entity of `entity`'s slice that the mob of `intent` fires along
    /// `way` at `now_ms` with the attack placed by `stream`; gives its slot key. `None` when the
    /// data has no index of the clip's row in the mob's damage table.
    fn spawn_mob_shot_entity(
        &mut self,
        intent: &MobAttackIntent,
        entity: &ProjectileEntity,
        stream: &RangedAttackStream,
        way: ShotWay,
        now_ms: u64,
    ) -> Option<u64> {
        let strike = intent.strike.as_ref()?;
        let data = self.mobs.ai().data();
        let Some(row) = data.damage_row_index(&strike.table, &strike.row) else {
            tracing::warn!(
                mob = intent.mob,
                table = strike.table,
                row = strike.row,
                "mob shot entity not spawned: row not in its table"
            );
            return None;
        };
        let ammo = strike.ranged.as_ref().and_then(|clip| clip.ammo.as_ref());
        let state = ProjectileState {
            velocity: Some(way.velocity),
            gravity_override: way.gravity_mps2,
            owner: Some(facet_entity(intent.mob)),
            ranged_attack: Some(stream.index),
            thrown_weapon: ammo
                .and_then(|item| self.content.kits.item(item))
                .map(|item| item.item_index),
            damage_table: Some(lowercase_crc32(&strike.table)),
            damage_row: Some(row),
            ..ProjectileState::default()
        };
        let spawn = ProjectileSpawn {
            asset: entity.asset,
            component: entity.projectile_component,
            position_component: None,
            state,
            muzzle: way.muzzle,
            flying_ms: whole_ms(way.lifetime_s),
            stuck_ms: whole_ms(entity.stuck_lifetime_s),
        };
        let ownership = entity.ownership_component.map(ownership_member);
        self.spawn_projectile_with(spawn, |_| ownership.into_iter().collect(), now_ms)
            .map(|(number, _)| number)
    }

    /// Lands the mob shots that got where they aimed at `now_ms`: each hits its target when the
    /// target's body is within its radius of that point, and one with an impact explodes there
    /// (module doc **Impact**).
    pub(super) fn mob_shots_due(&mut self, now_ms: u64) -> Vec<AttackOutcome> {
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.mob_shots)
            .into_iter()
            .partition(|shot| now_ms >= shot.land_ms);
        self.mob_shots = later;
        let mut outcomes = Vec::new();
        for shot in due {
            let met = self.shot_meets(&shot);
            if let Some(entity) = shot.entity {
                match met {
                    Some(body) => {
                        self.shot_entity_hit(entity, (shot.target, None), muzzle_of(body), now_ms);
                    }
                    None => self.shot_entity_impact(entity, None, shot.aim, now_ms),
                }
            }
            let leaves = shot.impact.is_some() || shot.lands.is_some();
            let own_hit = met
                .filter(|_| !(leaves && shot.style.is_harmless()))
                .and_then(|_| {
                    self.land_mob_hit(shot.target, shot.mob, shot.amount, shot.style, now_ms)
                });
            outcomes.extend(own_hit);
            if let Some((landing, yaw)) = shot.lands {
                self.leave_landing(&shot, (landing, yaw), now_ms);
            }
            if let Some((impact, yaw)) = &shot.impact {
                outcomes.extend(self.land_impact(&shot, (impact, *yaw), now_ms));
            }
        }
        outcomes
    }

    /// `landing` of `shot` comes where that landed, turned to `yaw`
    fn leave_landing(&mut self, shot: &MobShot, (landing, yaw): (Landing, f32), now_ms: u64) {
        let bringer = Bringer {
            landed: true,
            lasts_ms: landing.goes_with_shot.then_some(shot.stuck_ms),
            ..Bringer::mob(shot.mob)
        };
        let is_thing = self.bring_thing(&landing.asset, (shot.aim, yaw), bringer, now_ms);
        // retail (993 and 1007): of 14 shots of dead shooters no creature came
        if !is_thing && self.stands(shot.mob) {
            // a creature, as the fiend of the swamp beast's egg
            let Position { x, y, z } = shot.aim;
            let z = self.mob_ground.floor_at(x, y, z).unwrap_or(z);
            let stands = vec![(Position { x, y, z }, yaw)];
            self.mobs.bring_out(shot.mob, landing.asset, stands, now_ms);
        }
    }

    /// Where the target of `shot` stands when its body is on the shot's way; `None` when the
    /// shot missed it, or a solid of the level is between it and the shot's aim point.
    fn shot_meets(&mut self, shot: &MobShot) -> Option<Position> {
        let (body, _) = self.shot_target(shot.target)?;
        let is_behind = |shot: &MobShot| {
            !shot.stopped
                && self
                    .level_stop(muzzle_of(shot.aim), muzzle_of(body))
                    .is_some()
        };
        if !shot.way.touches(body, PLAYER_CAPSULE) || is_behind(shot) {
            tracing::debug!(
                mob = shot.mob,
                aside = body.horizontal_distance(shot.aim),
                dz = body.z - shot.aim.z,
                "mob shot missed"
            );
            return None;
        }
        Some(body)
    }

    /// The impact of `shot` where it landed, turned to `yaw`, at `now_ms`: its entity spawns
    /// and its row hits each player within its radius.
    fn land_impact(
        &mut self,
        shot: &MobShot,
        (impact, yaw): (&ProjectileImpact, f32),
        now_ms: u64,
    ) -> Vec<AttackOutcome> {
        let data = self.mobs.ai().data();
        let table = data.name(impact.table).to_owned();
        let row = data.name(impact.row).to_owned();
        let area = AreaImpact {
            slice: ImpactSlice {
                asset: impact.asset,
                ownership_component: impact.ownership_component,
                position_component: impact.position_component,
                delayed_events: &impact.delayed_events,
                lasts_ms: None,
            },
            table: &table,
            row: &row,
            radius_m: impact.radius_m,
            spares_downed: impact.spares_downed,
        };
        let place = (shot.aim, Some(yaw_rotation(yaw)));
        self.land_area_impact(shot.mob, place, &area, now_ms)
    }

    /// The area impact `impact` of mob `mob` at `at`, turned by `turn` when it has a turn, at
    /// `now_ms`: its entity spawns and its row hits each player within its radius.
    pub(super) fn land_area_impact(
        &mut self,
        mob: u64,
        (at, turn): (Position, Option<Rotation>),
        impact: &AreaImpact<'_>,
        now_ms: u64,
    ) -> Vec<AttackOutcome> {
        self.spawn_impact_slice(&impact.slice, (at, turn), now_ms);
        let inside: Vec<u64> = self
            .players_within(at, impact.radius_m)
            .into_iter()
            .filter_map(|entity| self.world.get::<Player>(entity).map(|player| player.number))
            .collect();
        let row = RowHit {
            spares_downed: impact.spares_downed,
            ..RowHit::of(impact.table, impact.row)
        };
        inside
            .into_iter()
            .filter_map(|target| self.mob_row_hit(mob, (target, at), row, now_ms))
            .collect()
    }

    /// The entity of the slice `impact` at `at`, turned by `turn` when it has a turn, spawned at
    /// `now_ms`.
    pub(super) fn spawn_impact_slice(
        &mut self,
        impact: &ImpactSlice<'_>,
        (at, turn): (Position, Option<Rotation>),
        now_ms: u64,
    ) {
        if let Some(place) = WorldPosition::from_metres(at.x, at.y, at.z) {
            let members = impact_members(impact, place, turn);
            self.spawn_impact_entity(
                impact.asset,
                members,
                at,
                (impact_lasting_ms(impact), now_ms),
            );
        }
    }

    /// the hit `row` of mob `mob` on mob `target`, from `at`: the slice
    /// of its spell names the mobs it takes, foe or not (`AI_Torso_Boss_SelfStun`)
    pub(super) fn mob_area_hit_on_mob(
        &mut self,
        mob: u64,
        (target, at): (u64, Position),
        row: RowHit<'_>,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let intent = row.intent(mob, target, at);
        let (amount, _, _) = self.mob_intent_hit(&intent, None, None)?;
        self.mob_hurts_mob(mob, target, (row.table, row.row), amount, now_ms)
    }

    /// the hit of the damage row `(table, row)` of mob `mob` on itself
    pub(super) fn mob_self_hit(
        &mut self,
        mob: u64,
        row: (&str, &str),
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let at = self.mobs.get(mob)?.position;
        let intent = RowHit::of(row.0, row.1).intent(mob, mob, at);
        let (amount, _, _) = self.mob_intent_hit(&intent, None, None)?;
        let added = self.combat.data.mob_attack(row.0, row.1);
        // `Kill_Self` adds more than any health
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "it saturates"
        )]
        let added = added.map_or(0, |row| row.added_damage.round() as u32);
        self.mob_hurts_mob(mob, mob, row, amount.saturating_add(added), now_ms)
    }

    /// `amount` of the damage row `(table, row)` of mob `mob` off the health of mob `target`, and
    /// the effects of the row on it; nothing of it lands on an immune one, but of a row with
    /// [`nw_content::combat::AttackRow::ignores_shields`]
    fn mob_hurts_mob(
        &mut self,
        mob: u64,
        target: u64,
        (table, row): (&str, &str),
        amount: u32,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let ignores_shields = self
            .combat
            .data
            .mob_attack(table, row)
            .is_some_and(|row| row.ignores_shields);
        let outcome = self.mob_takes_from_mob(mob, target, (amount, ignores_shields), now_ms)?;
        if matches!(outcome, AttackOutcome::Hit { .. }) {
            let row = RowKey::of(table, row);
            self.run_mob_hit_by_mob((target, mob), (row, amount), now_ms);
            self.player_hit_effects(target, mob, (row, None), amount);
        }
        Some(outcome)
    }

    /// `amount` of mob `mob`, which can be the target itself, off the health of mob `target`:
    /// no threat, and the kill is the player's that last hurt it. an immune one takes only damage
    /// that `ignores_shields`
    pub(super) fn mob_takes_from_mob(
        &mut self,
        mob: u64,
        target: u64,
        (amount, ignores_shields): (u32, bool),
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        if !ignores_shields && self.mobs.invulnerable(target).is_some() {
            return None;
        }
        let state = self.mobs.get_mut(target)?;
        let damage = state.health.take(amount);
        let left = state.health.current();
        tracing::debug!(mob = target, attacker = mob, amount, left, "mob hurt");
        match damage {
            Damage::Killed if self.goes_to_door(target, now_ms) => {
                Some(AttackOutcome::Hit { target, amount })
            }
            Damage::Killed => Some(self.mob_ended_by_mob(target, now_ms)),
            Damage::AlreadyDead => None,
            Damage::Hurt => Some(AttackOutcome::Hit { target, amount }),
        }
    }

    /// Mob `mob` has no health left: whether it goes to death's door ([`crate::mobs::Mobs::knock_down`]),
    /// which ends its effects with `RemoveOnDeathsDoor`.
    pub(super) fn goes_to_door(&mut self, mob: u64, now_ms: u64) -> bool {
        let down = self.mobs.knock_down(mob, now_ms);
        if down {
            self.kill_credits.fall(mob, self.last_now_ms);
            self.set_mob_life(mob, Life::DeathsDoor);
        }
        down
    }

    /// mob `target` has no health left and no player took the last of it: the kill is the player's
    /// that last hurt it
    fn mob_ended_by_mob(&mut self, target: u64, now_ms: u64) -> AttackOutcome {
        self.mobs.died(target, now_ms);
        if let Some(killer) = self.last_credited(target) {
            self.mob_killed(target, killer, now_ms);
        }
        // the next mob of its spawn has no fall
        self.kill_credits.leave_door(target);
        AttackOutcome::Killed { target }
    }

    /// the mobs whose own move killed them ([`nw_ai::data::CageAction::death`]) die, whatever
    /// guards their health
    pub(super) fn mob_own_deaths(&mut self, now_ms: u64) -> Vec<AttackOutcome> {
        self.mobs
            .take_own_deaths()
            .into_iter()
            .filter_map(|(mob, death)| self.mob_own_death(mob, death, now_ms))
            .collect()
    }

    /// the death that a move of mob `mob` gave it: with its credit cleared it is nobody's kill
    pub(super) fn mob_own_death(
        &mut self,
        mob: u64,
        death: DeathActivity,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let state = self.mobs.get_mut(mob)?;
        let damage = state.health.take(state.health.current());
        // one at death's door has no health left to take
        if damage != Damage::Killed && !self.mobs.at_door(mob) {
            return None;
        }
        tracing::debug!(
            mob,
            clears_credit = death.clears_credit,
            "mob killed by its move"
        );
        if death.clears_credit {
            self.kill_credits.forget(mob);
        }
        Some(self.mob_ended_by_mob(mob, now_ms))
    }

    /// the hits of mobs on themselves whose windows came
    pub(super) fn mob_self_hits(&mut self, now_ms: u64) -> Vec<AttackOutcome> {
        self.mobs
            .take_self_hits()
            .into_iter()
            .filter_map(|(mob, (table, row))| self.mob_self_hit(mob, (&table, &row), now_ms))
            .collect()
    }

    /// The hit `row` of mob `mob` on player `target`, who stands at `at`: the player's block and
    /// dodge take it as any other hit of the mob.
    pub(super) fn mob_row_hit(
        &mut self,
        mob: u64,
        (target, at): (u64, Position),
        row: RowHit<'_>,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let intent = row.intent(mob, target, at);
        let defender = self.player_by_number(target);
        let (amount, mut style, _) = self.mob_intent_hit(&intent, None, defender)?;
        style.blockable &= !row.unblockable;
        style.thing = row.thing;
        self.land_mob_hit(target, mob, amount, style, now_ms)
    }

    /// The hit `row` of mob `mob` on the structure `held`, from `at`.
    pub(super) fn mob_row_on_structure(
        &mut self,
        mob: u64,
        (held, at): ((u64, HeldHit), Position),
        row: RowHit<'_>,
    ) {
        let (number, held) = held;
        self.mob_hit_on_structure(&row.intent(mob, number, at), None, held);
    }

    /// Where the player `target` is and how it moves (m/s on the ground): a player of this sim
    /// by its body, a player ghost by its last place, standing.
    pub(super) fn shot_target(&mut self, target: u64) -> Option<(Position, [f32; 2])> {
        if let Some(entity) = self.player_by_number(target) {
            let motion = self.world.get::<Body>(entity)?.motion;
            return Some((motion.position(), motion.velocity()));
        }
        let (_, ghost) = self.ghost(target)?;
        ghost.mob.is_none().then_some((ghost.position, [0.0; 2]))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const FROM: Position = Position {
        x: 100.0,
        y: 100.0,
        z: 20.0,
    };
    const TOLERANCE: f32 = 1e-4;
    /// A target 8 m north of [`FROM`].
    const TARGET: Position = Position { y: 108.0, ..FROM };
    const FLIGHT_S: f32 = 0.5;

    #[test]
    fn a_lead_aims_where_the_target_will_be_within_its_angle() {
        // Running east at 4 m/s: 2 m ahead in the flight, 14 degrees off the direct line.
        let east = [4.0, 0.0];
        let wide = lead(FROM, TARGET, east, FLIGHT_S, 20_f32.to_radians());
        assert!((wide.x - 102.0).abs() < TOLERANCE && (wide.y - 108.0).abs() < TOLERANCE);
        // A 10 degree limit turns the aim back to 10 degrees east of the line, as far out.
        let narrow = lead(FROM, TARGET, east, FLIGHT_S, 10_f32.to_radians());
        let distance = FROM.horizontal_distance(wide);
        assert!((FROM.horizontal_distance(narrow) - distance).abs() < TOLERANCE);
        let off = turn(yaw_toward(FROM, TARGET), yaw_toward(FROM, narrow));
        assert!((off.abs() - 10_f32.to_radians()).abs() < TOLERANCE);
        assert!(narrow.x > FROM.x, "east of the line");
        assert_eq!(
            lead(FROM, TARGET, [0.0; 2], FLIGHT_S, 0.0),
            TARGET,
            "a still target"
        );
    }

    use nw_sim_core::Motion;

    use crate::combat::test_support::{
        TEST_RANGED_ITEM, TEST_STRONG_AMMO, TEST_STRONG_AMMO_DAMAGE,
    };
    use crate::mob_ai::Strike;
    use crate::mob_ai::test_support::{
        TEST_MOB_ROW, TEST_MOB_TABLE, TEST_RANGED_ATTACK, TEST_SHOT_RANGE_M, TEST_SHOT_SLICE,
        TEST_SHOT_SPEED_MPS,
    };
    use crate::mobs::mob_entity;
    use crate::world::Vitals;
    use crate::world::tests::{NOW, join, table, test_spawn, world_with_spawns};

    const MOB_X: f32 = 1024.0;
    /// The player stands this far east of the mob.
    const SHOT_M: f32 = 6.0;

    /// A world with one mob and player 1 [`SHOT_M`] east of it.
    fn range() -> SimWorld {
        let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, MOB_X + SHOT_M);
        world
    }

    /// The test mob's ranged clip at player 1, from the weapon item `weapon`, with the
    /// projectile slice `slice`.
    fn shot_from(weapon: Option<&str>, slice: Option<&str>) -> MobAttackIntent {
        MobAttackIntent {
            mob: mob_entity(0),
            target: 1,
            target_at: Position {
                x: MOB_X + SHOT_M,
                y: 10.0,
                z: 50.0,
            },
            mob_move: None,
            strike: Some(Strike {
                table: TEST_MOB_TABLE.to_owned(),
                row: TEST_MOB_ROW.to_owned(),
                weapon: weapon.map(str::to_owned),
                shape: None,
                ranged: Some(RangedClip {
                    attack: TEST_RANGED_ATTACK.to_owned(),
                    slice: slice.map(str::to_owned),
                    ammo: None,
                    lead: false,
                    lead_max_rad: 0.0,
                    speed_mps: Some(TEST_SHOT_SPEED_MPS),
                }),
                open_until_ms: None,
                hit: None,
                base_damage: None,
                beam_block: None,
                spares_downed: true,
            }),
        }
    }

    /// The test mob's ranged clip with its projectile slice at player 1, from `weapon`.
    fn shot_at(weapon: Option<&str>) -> MobAttackIntent {
        shot_from(weapon, Some(TEST_SHOT_SLICE))
    }

    fn health_of(world: &mut SimWorld) -> u32 {
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get::<Vitals>(entity)
            .expect("vitals")
            .health
            .current()
    }

    /// Puts player 1 at `x` on the mob's line.
    fn move_player(world: &mut SimWorld, x: f32, y: f32) {
        put_player(world, Position { x, y, z: 50.0 });
    }

    /// Puts player 1 at `at`.
    fn put_player(world: &mut SimWorld, at: Position) {
        let entity = world.player_by_number(1).expect("player");
        let limits = world.settings.limits;
        world.world.get_mut::<Body>(entity).expect("body").motion = Motion::new(at, NOW, &limits);
    }

    #[test]
    fn a_mob_shot_flies_and_hits_the_player_where_it_aimed() {
        let mut world = range();
        let full = health_of(&mut world);
        assert!(
            world
                .mob_hits(vec![(shot_at(Some(TEST_RANGED_ITEM)), None)], NOW)
                .is_empty(),
            "on its way"
        );
        // 6 m at 20 m/s.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "300 ms"
        )]
        let flight_ms = (SHOT_M / TEST_SHOT_SPEED_MPS * MS_PER_SECOND).round() as u64;
        assert!(world.mob_shots_due(NOW + flight_ms - 1).is_empty());
        assert_eq!(world.mob_shots_due(NOW + flight_ms).len(), 1);
        assert!(health_of(&mut world) < full);
        assert!(world.mob_shots.is_empty());
    }

    #[test]
    fn a_mob_shot_hits_by_its_ammo_s_factor() {
        let mut world = range();
        let player = world.player_by_number(1);
        let mut hit = |ammo: Option<&str>| {
            let mut shot = shot_at(Some(TEST_RANGED_ITEM));
            let clip = shot
                .strike
                .as_mut()
                .and_then(|strike| strike.ranged.as_mut());
            clip.expect("ranged").ammo = ammo.map(str::to_owned);
            let (amount, ..) = world.mob_intent_hit(&shot, None, player).expect("a hit");
            f64::from(amount)
        };
        let bare = hit(None);
        assert_eq!(hit(Some("no such ammo")), bare);
        let strong = bare * TEST_STRONG_AMMO_DAMAGE;
        assert!(
            (hit(Some(TEST_STRONG_AMMO)) - strong).abs() <= 1.0,
            "{bare}"
        );
    }

    /// a shot with no slice of its clip or of its ammo flies at its clip's `ProjectileSpeed`
    #[test]
    fn a_shot_without_a_slice_flies_at_its_clip_speed() {
        let mut world = range();
        let full = health_of(&mut world);
        world.mob_hits(vec![(shot_from(Some(TEST_RANGED_ITEM), None), None)], NOW);
        assert_eq!(world.mob_shots.len(), 1, "fired");
        // 6 m at 20 m/s, to the millisecond of the flight's time search.
        const FLIGHT_MS: u64 = 300;
        let land_ms = world.mob_shots[0].land_ms;
        assert!(land_ms.abs_diff(NOW + FLIGHT_MS) <= 1, "{land_ms}");
        assert!(world.mob_shots_due(land_ms - 1).is_empty());
        assert_eq!(world.mob_shots_due(land_ms).len(), 1);
        assert!(health_of(&mut world) < full);
        let flight = straight_flight(TEST_SHOT_SPEED_MPS, TEST_SHOT_RANGE_M);
        assert_eq!(
            flight.time_to(TEST_SHOT_RANGE_M + 1.0),
            None,
            "gone past its range"
        );
    }

    #[test]
    fn a_mob_shot_misses_a_player_who_stepped_aside() {
        let mut world = range();
        let full = health_of(&mut world);
        world.mob_hits(vec![(shot_at(Some(TEST_RANGED_ITEM)), None)], NOW);
        // 1 m aside: beyond the 0.5 m projectile and the body's radius.
        move_player(&mut world, MOB_X + SHOT_M, 11.0);
        assert!(world.mob_shots_due(NOW + 1_000).is_empty());
        assert_eq!(health_of(&mut world), full);
    }

    /// Live 2026-12-26: archers missed a player who stood still on a slope or ran in their line.
    #[test]
    fn a_mob_shot_hits_a_player_who_went_downhill_or_along_its_line() {
        for (east_m, height_m) in [(0.0, -0.3), (0.0, 0.3), (0.9, -0.1), (-0.9, 0.0)] {
            let mut world = range();
            let full = health_of(&mut world);
            world.mob_hits(vec![(shot_at(Some(TEST_RANGED_ITEM)), None)], NOW);
            put_player(
                &mut world,
                Position {
                    x: MOB_X + SHOT_M + east_m,
                    y: 10.0,
                    z: 50.0 + height_m,
                },
            );
            world.mob_shots_due(NOW + 1_000);
            assert!(health_of(&mut world) < full, "{east_m} {height_m}");
        }
        // A jump over it is a miss.
        let mut world = range();
        let full = health_of(&mut world);
        world.mob_hits(vec![(shot_at(Some(TEST_RANGED_ITEM)), None)], NOW);
        put_player(
            &mut world,
            Position {
                x: MOB_X + SHOT_M,
                y: 10.0,
                z: 53.0,
            },
        );
        assert!(world.mob_shots_due(NOW + 1_000).is_empty());
        assert_eq!(health_of(&mut world), full);
    }

    /// a rock across the line at `x`, up to `top_m`
    struct Rock {
        x: f32,
        top_m: f32,
    }

    impl Ground for Rock {
        fn height_at(&self, _x: f32, _y: f32) -> Option<f32> {
            Some(50.0)
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            let share = (self.x - from.x) / (to.x - from.x);
            let at = Position {
                x: self.x,
                y: from.y + (to.y - from.y) * share,
                z: from.z + (to.z - from.z) * share,
            };
            ((0.0..=1.0).contains(&share) && at.z <= self.top_m).then_some((at, None))
        }
    }

    /// discord bug: a ranged mob hurts a player behind a rock
    #[test]
    fn a_rock_stops_a_mob_shot_before_the_player_behind_it() {
        const HALF_WAY: f32 = MOB_X + SHOT_M / 2.0;
        let hurts = |data: AiData, shot: MobAttackIntent, rock: Rock| {
            let mut world = range_with(data);
            let x = rock.x;
            world.ground = Arc::new(rock);
            let full = health_of(&mut world);
            world.mob_hits(vec![(shot, None)], NOW);
            let (aim, stopped) = (world.mob_shots[0].aim, world.mob_shots[0].stopped);
            assert!(!stopped || (aim.x - x).abs() < 0.05, "{aim:?}");
            let land_ms = world.mob_shots[0].land_ms;
            world.mob_shots_due(land_ms);
            (stopped, health_of(&mut world) < full)
        };
        let arrow = || shot_at(Some(TEST_RANGED_ITEM));
        let rock = |top_m: f32| Rock { x: HALF_WAY, top_m };
        assert_eq!(
            hurts(data_with(anchor, None), arrow(), rock(53.0)),
            (true, false)
        );
        // over a parapet of 1 m
        assert_eq!(
            hurts(data_with(anchor, None), arrow(), rock(51.0)),
            (false, true)
        );
        // a bomb flies over the parapet, not over the rock
        let bombs = || data_with(bomb, Some(GRENADIER_ARC));
        assert_eq!(hurts(bombs(), bomb_throw(), rock(53.0)), (true, false));
        assert_eq!(hurts(bombs(), bomb_throw(), rock(51.0)), (false, true));
    }

    #[test]
    fn a_player_who_got_behind_a_rock_in_time_is_not_hit() {
        for (rock_x, is_hurt) in [(MOB_X + SHOT_M + 0.4, false), (MOB_X + 40.0, true)] {
            let mut world = range();
            let full = health_of(&mut world);
            world.ground = Arc::new(Rock {
                x: rock_x,
                top_m: 53.0,
            });
            world.mob_hits(vec![(shot_at(Some(TEST_RANGED_ITEM)), None)], NOW);
            move_player(&mut world, MOB_X + SHOT_M + 0.9, 10.0);
            world.mob_shots_due(NOW + 1_000);
            assert_eq!(health_of(&mut world) < full, is_hurt, "{rock_x}");
        }
    }

    #[test]
    fn a_mob_fires_no_shot_beyond_its_range_or_without_its_profile() {
        let mut world = range();
        move_player(&mut world, MOB_X + TEST_SHOT_RANGE_M + 1.0, 10.0);
        world.mob_hits(vec![(shot_at(Some(TEST_RANGED_ITEM)), None)], NOW);
        assert!(world.mob_shots.is_empty(), "out of range");
        move_player(&mut world, MOB_X + SHOT_M, 10.0);
        world.mob_hits(vec![(shot_at(None), None)], NOW);
        assert!(world.mob_shots.is_empty(), "no weapon, no ranged profile");
    }

    use std::sync::Arc;

    use nw_ai::data::{AiData, ArcTrajectory, DamageTableRows};
    use nw_content::combat::{AttackRow, CombatData, CombatRows, DamageCategory, RuneChargeRow};

    use crate::combat::test_support::{TEST_MOB, test_player_attacks, test_source};
    use crate::config::tests::committed;
    use crate::mob_ai::test_support::{TEST_RANGED_PROFILE, test_ai_data, test_ai_with};
    use crate::world::encounter_roots::EncounterObjects;
    use crate::world::tests::{MANY, MAX_PLAYERS, settings, world_with_combat};

    /// The grenadier's bomb row (coefficient 0) and its explosion's (coefficient 1), made-up
    /// names in the test table.
    const BOMB_ROW: &str = "Test_Bomb";
    const EXPLOSION_ROW: &str = "Test_Bomb_Explosion";
    /// `corrupted_miner_bomb.dynamicslice` and its explosion (asset GUIDs of build 25810808).
    const BOMB_ASSET: [u8; 16] = [
        0x9b, 0xfb, 0xf5, 0x9a, 0x8d, 0xd1, 0x5f, 0x24, 0x80, 0x48, 0xcf, 0x4a, 0x38, 0x57, 0x95,
        0x6f,
    ];
    const EXPLOSION_ASSET: [u8; 16] = [
        0xbc, 0xc4, 0x47, 0x3a, 0x21, 0x96, 0x59, 0x2c, 0xab, 0x4e, 0x4b, 0xb5, 0x98, 0x62, 0xbe,
        0x68,
    ];
    /// `corrupted_firstmate_anchor_projectile.dynamicslice`.
    const ANCHOR_ASSET: [u8; 16] = [
        0x89, 0x7f, 0xce, 0xa1, 0xee, 0x53, 0x59, 0x07, 0xb2, 0x8d, 0xaf, 0x77, 0x9e, 0xf9, 0xed,
        0xc7,
    ];
    /// `AI_Undead/Grenadier_Bomb`'s place in the ranged attack database.
    const GRENADIER_BOMB_INDEX: u64 = 198;
    /// `AI_Undead/Grenadier_Bomb`'s arc settings.
    const GRENADIER_ARC: ArcTrajectory = ArcTrajectory {
        lob_height_m: [0.0, 0.4],
        gravity_mps2: [10.0, 15.0],
        distance_m: [3.0, 4.0],
    };
    /// The explosion's radius and its delayed event.
    const EXPLOSION_RADIUS_M: f32 = 2.0;
    const EXPLOSION_DELAY_S: f32 = 5.0;
    /// The ownership member of the retail bomb and its explosion (component 1, class 3217),
    /// and the explosion's delayed event (component 3, class 3139), newchar-retail-2026-09-18
    /// 802.637 s and 803.988 s.
    const RETAIL_OWNERSHIP: &str = "01913201ff000000000000000000000000000000000000003f8000003f8000003f8000003f80000000003f8000003f8000003f8000003f800000000002010000000000000000000f00000000";
    const RETAIL_DELAYED_EVENT: &str = "0383310103450000";

    fn row(damage_id: &str, coefficient: f64) -> AttackRow {
        AttackRow {
            damage_id: damage_id.to_owned(),
            coefficient,
            added_damage: 0.0,
            can_crit: false,
            threat: 0,
            threat_multiplier: 1.0,
            taunt: None,
            damage_type: None,
            table: TEST_MOB_TABLE.to_owned(),
            block_stamina_mod: 0.0,
            blockable: true,
            category: DamageCategory::Physical,
            affix: None,
            backstab: false,
            headshot: false,
            ranged: false,
            rune_charge: RuneChargeRow::default(),
            power_level: 0,
            hit_stun: 0,
            creature_hit_stun: 0,
            creature: nw_content::combat::CreatureHit::default(),
            stagger_mod: 0.0,
            stun_breakout: 0.0,
            forced: false,
            ignores_shields: false,
            impact: nw_content::combat::ImpactRow::default(),
        }
    }

    /// The test AI data whose shot slice is `entity` (its names interned), whose test attack
    /// arcs by `arc`, and whose test table holds the bomb and explosion rows.
    fn data_with(
        entity: impl FnOnce(&mut AiData) -> ProjectileEntity,
        arc: Option<ArcTrajectory>,
    ) -> AiData {
        let mut data = test_ai_data();
        let entity = entity(&mut data);
        data.projectile_entities = vec![entity];
        data.ranged_attack_streams = vec![RangedAttackStream {
            profile: data.intern(TEST_RANGED_PROFILE),
            attack: data.intern(TEST_RANGED_ATTACK),
            index: GRENADIER_BOMB_INDEX,
            arc,
        }];
        data.damage_table_rows = vec![DamageTableRows {
            table: data.intern(TEST_MOB_TABLE),
            rows: vec![
                data.intern(BOMB_ROW),
                data.intern(EXPLOSION_ROW),
                data.intern(TEST_MOB_ROW),
            ],
        }];
        data
    }

    /// The grenadier bomb: ownership on 1, the projectile on 2, its explosion.
    fn bomb(data: &mut AiData) -> ProjectileEntity {
        ProjectileEntity {
            slice: data.intern(TEST_SHOT_SLICE),
            asset: BOMB_ASSET,
            projectile_component: 2,
            stuck_lifetime_s: 0.7,
            ownership_component: Some(1),
            impact: Some(ProjectileImpact {
                asset: EXPLOSION_ASSET,
                table: data.intern(TEST_MOB_TABLE),
                row: data.intern(EXPLOSION_ROW),
                radius_m: EXPLOSION_RADIUS_M,
                spares_downed: false,
                ownership_component: Some(1),
                position_component: Some(2),
                delayed_events: vec![DelayedEvent {
                    component: 3,
                    delay_s: EXPLOSION_DELAY_S,
                }],
            }),
            lands: None,
        }
    }

    /// The first mate's anchor: the projectile on 1, no ownership, no impact hit here.
    fn anchor(data: &mut AiData) -> ProjectileEntity {
        ProjectileEntity {
            slice: data.intern(TEST_SHOT_SLICE),
            asset: ANCHOR_ASSET,
            projectile_component: 1,
            stuck_lifetime_s: 2.5,
            ownership_component: None,
            impact: None,
            lands: None,
        }
    }

    /// A world of [`range`]'s place whose mobs think with `data` and whose test table holds the
    /// bomb (0) and explosion (1) rows.
    pub(in crate::world) fn range_with(data: AiData) -> SimWorld {
        let mut source = test_source();
        source
            .attacks
            .extend([row(BOMB_ROW, 0.0), row(EXPLOSION_ROW, 1.0)]);
        let combat_data = crate::combat::test_support::with_runner_tables(
            CombatData::build(source, &CombatRows::default())
                .expect("combat data")
                .with_player_attacks(test_player_attacks()),
        );
        let ai = Arc::new(test_ai_with(data, &[TEST_MOB]));
        let mut combat = committed().combat_settings(
            Arc::new(combat_data),
            Arc::from([]),
            ai,
            crate::combat::test_support::test_scripts(),
        );
        combat.spawns = vec![test_spawn(MOB_X)].into();
        let mut world = world_with_combat(settings(MANY, MAX_PLAYERS), combat);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, MOB_X + SHOT_M);
        world
    }

    /// The bomb's throw at player 1: the clip's row is the bomb's.
    fn bomb_throw() -> MobAttackIntent {
        let mut intent = shot_at(Some(TEST_RANGED_ITEM));
        if let Some(strike) = &mut intent.strike {
            strike.row = BOMB_ROW.to_owned();
        }
        intent
    }

    /// The members of the shot entity of slot key `number`, by component, encoded.
    fn members_of(world: &SimWorld, number: u64) -> Vec<(u64, Vec<u8>)> {
        world
            .stations
            .members(number)
            .expect("an entity")
            .iter()
            .map(|member| (member.component, member.encode().expect("encodes")))
            .collect()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The card asset of the entity of slot key `number`.
    fn card_asset(world: &SimWorld, number: u64) -> Option<[u8; 16]> {
        world
            .stations
            .members(number)?
            .iter()
            .find_map(|member| match &member.state {
                MemberState::GdeMetadata(card) => card.asset.map(|asset| asset.id),
                _ => None,
            })
    }

    #[test]
    fn a_lob_rises_its_height_and_comes_down_on_its_aim() {
        let from = Position { z: 50.0, ..FROM };
        // Level, 8 m: up 3.46 m/s (the retail grenadier bombs), 0.46 s.
        let level = lob(from, Position { y: 108.0, ..from }, 0.4, 15.0).expect("a lob");
        assert!((level.up_mps - 12_f32.sqrt()).abs() < TOLERANCE);
        assert!((level.flight_s - 2.0 * 12_f32.sqrt() / 15.0).abs() < TOLERANCE);
        assert!((level.level_mps * level.flight_s - 8.0).abs() < TOLERANCE);
        // 4.8 m down: the same rise, a longer fall.
        let down = lob(
            from,
            Position {
                y: 108.0,
                z: 45.2,
                ..from
            },
            0.4,
            15.0,
        )
        .expect("a lob");
        assert!((down.up_mps - level.up_mps).abs() < TOLERANCE);
        assert!((down.flight_s - (12_f32.sqrt() + 156_f32.sqrt()) / 15.0).abs() < TOLERANCE);
        assert!(
            lob(from, TARGET, 0.0, 10.0).is_none(),
            "no lob height: straight"
        );
    }

    /// The bomb lands no hit of its own row (coefficient 0); its explosion hits the player once
    /// where it stood, 1.6 m away, and not 3 m away.
    #[test]
    fn a_bomb_hurts_by_its_explosion_only_within_its_radius() {
        let explosion_hits = |aside_m: Option<f32>| {
            let mut world = range_with(data_with(bomb, Some(GRENADIER_ARC)));
            let full = health_of(&mut world);
            world.mob_hits(vec![(bomb_throw(), None)], NOW);
            let land_ms = world.mob_shots[0].land_ms;
            if let Some(aside_m) = aside_m {
                move_player(&mut world, MOB_X + SHOT_M, 10.0 + aside_m);
            }
            let outcomes = world.mob_shots_due(land_ms);
            let hurt = health_of(&mut world) < full;
            // A miss explodes too: its entity is there.
            let explosion = world
                .live_shots
                .iter()
                .any(|shot| card_asset(&world, shot.number) == Some(EXPLOSION_ASSET));
            assert!(explosion, "an explosion {aside_m:?}");
            (outcomes.len(), hurt)
        };
        assert_eq!(explosion_hits(None), (1, true), "one hit, the explosion's");
        assert_eq!(explosion_hits(Some(1.6)), (1, true), "within 2 m");
        assert_eq!(explosion_hits(Some(3.0)), (0, false), "beyond 2 m");
    }

    /// retail: 1297 (`Arrow_AI`) under the arrows of the archers, nothing under a slice without ammo
    #[test]
    fn a_shot_sends_the_number_of_its_ammo() {
        const ARROW: &str = "Arrow_AI";
        let kits = crate::world::gear::tests::kits_with(&[(ARROW, "Ammo+Arrow")]);
        let number = kits.item(ARROW).expect("the arrow").item_index;
        let mut world = range_with(data_with(anchor, None));
        world.content = Arc::new(crate::player_content::PlayerContent {
            kits,
            ..crate::player_content::PlayerContent::default()
        });
        for (ammo, wanted) in [(Some(ARROW), Some(number)), (None, None)] {
            let mut shot = shot_at(Some(TEST_RANGED_ITEM));
            let strike = shot.strike.as_mut().expect("a strike");
            strike.ranged.as_mut().expect("a clip").ammo = ammo.map(str::to_owned);
            world.mob_hits(vec![(shot, None)], NOW);
            let flying = world.mob_shots.last().and_then(|shot| shot.entity);
            let members = world.stations.members(flying.expect("an entity"));
            let states = members.expect("its members").iter();
            let sent: Vec<Option<u32>> = states
                .filter_map(|member| match &member.state {
                    MemberState::Projectile(state) => Some(state.thrown_weapon),
                    _ => None,
                })
                .collect();
            assert_eq!(sent, [wanted]);
        }
    }

    /// retail (548, 1790426828048): the unstable tissue of Fulgoris came out where his shot landed,
    /// not before
    #[test]
    fn a_shot_brings_its_thing_where_it_lands() {
        const TISSUE: &str = nw_content::tree_things::BROUGHT_THINGS[9];
        const TISSUE_ASSET: [u8; 16] = [9; 16];
        const NEAR_M: f32 = 0.05;
        let shot = |data: &mut AiData| ProjectileEntity {
            lands: Some(Landing {
                asset: TISSUE_ASSET,
                goes_with_shot: false,
            }),
            ..anchor(data)
        };
        let mut world = range_with(data_with(shot, Some(GRENADIER_ARC)));
        let table = serde_json::json!({ "props": [{
            "asset": hex(&TISSUE_ASSET),
            "slice": TISSUE,
            "members": [],
        }]});
        let table = nw_content::town_props::TownProps::parse(&table.to_string()).expect("table");
        world.encounter_objects = EncounterObjects::build(&table);
        world.mob_hits(vec![(bomb_throw(), None)], NOW);
        let (aim, land_ms) = (world.mob_shots[0].aim, world.mob_shots[0].land_ms);
        let stands = |world: &SimWorld| {
            let mut near = world.encounter_objects.numbers_near(aim, NEAR_M);
            near.next().is_some()
        };
        world.mob_shots_due(land_ms - 1);
        assert!(!stands(&world));
        let hits = world.mob_shots_due(land_ms);
        assert!(stands(&world));
        assert!(hits.is_empty(), "its own row does no damage");
    }

    /// retail (993 and 1007): of 14 shots of dead shooters no creature came
    #[test]
    fn a_shot_of_a_dead_shooter_brings_no_creature() {
        const EGG: [u8; 16] = [8; 16];
        let shot = |data: &mut AiData| ProjectileEntity {
            lands: Some(Landing {
                asset: EGG,
                goes_with_shot: false,
            }),
            ..anchor(data)
        };
        for (dead, orders) in [(false, 1), (true, 0)] {
            let mut world = range_with(data_with(shot, Some(GRENADIER_ARC)));
            world.mob_hits(vec![(bomb_throw(), None)], NOW);
            let (mob, land_ms) = (world.mob_shots[0].mob, world.mob_shots[0].land_ms);
            if dead {
                let shooter = world.mobs.get_mut(mob).expect("the shooter");
                shooter.health.take(u32::MAX);
            }
            world.mob_shots_due(land_ms);
            assert_eq!(world.mobs.take_thing_orders().len(), orders);
        }
    }

    /// retail (909): an ice arrow took 1,146 and its blast 421 more, 2 ms later
    #[test]
    fn a_shot_that_hurts_hits_with_its_blast_too() {
        let mut world = range_with(data_with(bomb, None));
        world.mob_hits(vec![(shot_at(Some(TEST_RANGED_ITEM)), None)], NOW);
        let land_ms = world.mob_shots[0].land_ms;
        assert_eq!(world.mob_shots_due(land_ms).len(), 2);
    }

    /// The bomb flies the lob's time, and its entity holds the card of its slice, the retail
    /// ownership on 1 and the projectile state on 2: the retail children (spawn point,
    /// velocity, gravity 15, owner, attack 198, table and row 0) with the test mob and table.
    #[test]
    fn a_thrown_bomb_spawns_its_slice_entity_with_the_retail_states() {
        let mut world = range_with(data_with(bomb, Some(GRENADIER_ARC)));
        world.mob_hits(vec![(bomb_throw(), None)], NOW);
        let shot = world.mob_shots[0].clone();
        let number = shot.entity.expect("an entity");
        assert_eq!(card_asset(&world, number), Some(BOMB_ASSET));
        let members = members_of(&world, number);
        assert_eq!(members[1], (1, hex_bytes(RETAIL_OWNERSHIP)));
        let (component, projectile) = &members[2];
        assert_eq!(*component, 2);
        let tail = format!(
            "4b8098{:016x}8603{:02x}{:08x}0000",
            facet_entity(mob_entity(0)),
            3,
            lowercase_crc32(TEST_MOB_TABLE)
        );
        assert!(
            hex(projectile).starts_with("0210018d"),
            "{}",
            hex(projectile)
        );
        assert!(hex(projectile).ends_with(&tail), "{}", hex(projectile));
        let MemberState::Projectile(state) =
            &world.stations.members(number).expect("members")[2].state
        else {
            panic!("a projectile state");
        };
        let up_mps = state.velocity.expect("a velocity")[2];
        assert!((up_mps - 12_f32.sqrt()).abs() < TOLERANCE, "{up_mps}");
        let lobbed = lob(
            muzzle_of(world.mobs.get(mob_entity(0)).expect("the mob").position),
            shot.aim,
            0.4,
            15.0,
        )
        .expect("a lob");
        assert!(shot.land_ms.abs_diff(NOW + whole_ms(lobbed.flight_s)) <= 1);
        world.mob_shots_due(shot.land_ms);
        let explosion = world
            .live_shots
            .iter()
            .find(|live| card_asset(&world, live.number) == Some(EXPLOSION_ASSET))
            .map(|live| live.number)
            .expect("the explosion");
        let members = members_of(&world, explosion);
        assert_eq!(members[1], (1, hex_bytes(RETAIL_OWNERSHIP)));
        assert_eq!(members[3], (3, hex_bytes(RETAIL_DELAYED_EVENT)));
    }

    /// The first mate's anchor shows by its entity too: its slice's card and its projectile
    /// state on 1, without a gravity; its own row hits as before.
    #[test]
    fn an_anchor_throw_spawns_its_entity_and_hits_by_its_row() {
        let mut world = range_with(data_with(anchor, None));
        let full = health_of(&mut world);
        world.mob_hits(vec![(shot_at(Some(TEST_RANGED_ITEM)), None)], NOW);
        let shot = world.mob_shots[0].clone();
        let number = shot.entity.expect("an entity");
        assert_eq!(card_asset(&world, number), Some(ANCHOR_ASSET));
        let members = members_of(&world, number);
        assert_eq!(members.len(), 2, "the card and the projectile");
        let (component, projectile) = &members[1];
        assert_eq!(*component, 1);
        assert!(
            hex(projectile).starts_with("01100185"),
            "{}",
            hex(projectile)
        );
        let MemberState::Projectile(state) =
            &world.stations.members(number).expect("members")[1].state
        else {
            panic!("a projectile state");
        };
        let [east, north, up] = state.velocity.expect("a velocity");
        let mob = world.mobs.get(mob_entity(0)).expect("the mob").position;
        let flight_s = mob.horizontal_distance(shot.aim) / east.hypot(north);
        let passes_m = muzzle_of(mob).z + up * flight_s;
        assert!(
            (passes_m - muzzle_of(shot.aim).z).abs() < TOLERANCE,
            "the middle of the body, not the feet: {passes_m}"
        );
        assert_eq!(world.mob_shots_due(shot.land_ms).len(), 1);
        assert!(health_of(&mut world) < full);
    }

    fn hex_bytes(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
            .collect()
    }
}

/// The retail AI data's mob projectile entities.
#[cfg(all(test, feature = "local-data"))]
mod retail_tests {
    use nw_ai::data::AiData;

    fn retail_data() -> AiData {
        AiData::load(&nw_content::layout::repo_layout()).expect("run `content-tool ai-data` first")
    }

    /// The grenadier bomb explodes with `Drowned_Miner_Bomb_Explosion` in 2 m, ownership on 1,
    /// the position on 2 and a 5 s delayed event on 3; its projectile is on 2 with ownership on
    /// 1 (newchar-retail-2026-09-18 802.637 s and 803.988 s). The first mate's anchor is on 1
    /// with no ownership; `Grenadier_Bomb` is attack 198 and arcs, `Officer_Anchor` 204 and does
    /// not; `Drowned_Miner_Bomb` is row 0 of `FTUEDamageTableMiner`.
    #[test]
    fn the_retail_bomb_and_anchor_slices_name_their_entities_and_impacts() {
        let data = retail_data();
        let bomb = data
            .projectile_entity("slices/items/weapons/corrupted_miner_bomb.dynamicslice")
            .expect("the bomb");
        assert_eq!(
            (bomb.projectile_component, bomb.ownership_component),
            (2, Some(1))
        );
        let impact = bomb.impact.as_ref().expect("an explosion");
        assert_eq!(data.name(impact.row), "Drowned_Miner_Bomb_Explosion");
        assert_eq!(data.name(impact.table), "UndeadGrenadierDamageTable");
        assert!((impact.radius_m - 2.0).abs() < f32::EPSILON);
        assert_eq!(
            (impact.ownership_component, impact.position_component),
            (Some(1), Some(2))
        );
        assert_eq!(impact.delayed_events.len(), 1);
        assert_eq!(impact.delayed_events[0].component, 3);
        assert!((impact.delayed_events[0].delay_s - 5.0).abs() < f32::EPSILON);
        let drowned = data
            .projectile_entity("slices/items/weapons/drowned_miner_bomb.dynamicslice")
            .and_then(|entity| entity.impact.as_ref())
            .expect("the drowned bomb's explosion");
        assert_eq!(data.name(drowned.row), "Drowned_Miner_Bomb_Explosion");
        let anchor = data
            .projectile_entity(
                "slices/characters/spellslices/corrupted_firstmate_anchor_projectile.dynamicslice",
            )
            .expect("the anchor");
        assert_eq!(
            (anchor.projectile_component, anchor.ownership_component),
            (1, None)
        );
        let bomb_attack = data
            .ranged_attack_stream("AI_Undead", "Grenadier_Bomb")
            .expect("Grenadier_Bomb");
        assert_eq!(bomb_attack.index, 198);
        assert!(bomb_attack.arc.is_some());
        let anchor_attack = data
            .ranged_attack_stream("AI_Undead", "Officer_Anchor")
            .expect("Officer_Anchor");
        assert_eq!((anchor_attack.index, anchor_attack.arc), (204, None));
        assert_eq!(
            data.damage_row_index("FTUEDamageTableMiner", "Drowned_Miner_Bomb"),
            Some(0)
        );
    }
}
