// SPDX-License-Identifier: AGPL-3.0-or-later
//! The attacks of ranged and magic weapons (staffs, gauntlets, bows, muskets): the server casts
//! their projectile. A retail client sends no hit request for them, only its inputs (Observed:
//! the fire staff and bow capture holds 293 hits and no client message but inputs around them),
//! and the projectiles are server data: the attack's `CAGE-RangedAttack` clip or its spell
//! (`SpellData`), the ranged attack database's range and radius, the projectile slice's flight
//! ([`nw_content::player_attacks`]). So an attack flies along the player's aim.
//!
//! **In the air.** A weapon's flying shot meets the first body that it touches on its way, with
//! each creature where it is and as it stands at that moment ([`SimWorld::shot_flies`]). Retail
//! does this: of 2,273 shots of the retail recordings at creatures that moved over 1 m/s, the impact
//! lies 0.10 m (middle value) from the hit parts of the creature at its place 0.1 s before the hit,
//! and 0.29 m from them at its place 0.1 s before the shot; of 240 with 0.3 s of flight or more,
//! 0.11 m and 0.79 m. A hit scan, and a spell's shot with a friend on its line or on friends
//! only, take their body when they are fired.
//!
//! **Level stops.** A solid of the level on the way stops the shot there ([`LevelStop`]): it
//! meets no body behind it, and its projectile entity names the level entity of the solid as its
//! `collidedWithGDEId`, with no hit volume. Observed (`opr_que_and_lost`, projectile states of
//! class 16): 940 states of shots on the OPR Vertical outer perimeter wall `d2667a566f022663` (a
//! capital, [`nw_world::collision::BodyEntity`]) send children 0, 7 and 9 and no child 8; a hit of
//! the world (a solid of no entity) sends 0 and 9 only (projectile study 2026-11-11). A turret's
//! shot names the same id as its 2720 target with result `ff` (helpers B15 and B19). Inferred: the
//! shot's way to the solid is its arc from its muzzle to where it ends (the body it meets, else
//! the end of its reach), and a splash meets the bodies around the solid's point.
//!
//! **Crosshair.** A shot without a lock or an aim point (a weapon's shot and a projectile spell
//! alike, [`SimWorld::shot_aim`]) flies from the shooter toward the point under the crosshair: the
//! first body, solid or terrain of the level that the camera's look meets, else the end of the
//! shot's range on that look ([`SimWorld::crosshair_point`]). The client sends the aim point (input
//! row 3) only while its camera lock is on (Observed: the input builder `FUN_142a24660` asks for
//! row 3 only when it set flag bit 8 from the lock test). Observed (`bowaim`, 1,195 retail ledgers,
//! own arrows of `Bow/Basic` to `Bow/Basic_Plus_Heavy`): of 2,673 arrows that hit a mob 3 m or more
//! away, the spawn velocity was 0.42 degrees (median) off the line to the point of the camera's
//! look nearest the mob, and 1.80 degrees off the camera's own angles; the arrow flew straight at
//! that point (0.06 to 0.29 degrees, median per 10 m of distance, with no climb to make up for its
//! fall). An example: `20261004-175416-488` 601,916 ms, the camera looked down 0.125 rad and the
//! arrow flew down 0.091 rad to the mob it hit 5.5 m away. No retail input carried an aim point
//! (row 3) with an own arrow (0 of 9,770). Before, a shot without an aim point flew along the
//! camera's angles from the middle of the body, 1.6 to 1.8 m under the camera: aimed at a boar 30 m
//! away, it passed 1.2 to 1.4 m under its feet (live 2026-11-19, two shots at 17:35:43 and 17:35:46
//! with the camera's look 0.03 to 0.14 m beside the boar), and the old rule met 2,245 of 2,876 of
//! those retail hits, the new one 2,568.

use std::sync::PoisonError;

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_content::creature_animations::HitVolume;
use nw_content::player_abilities::SpellRow;
use nw_content::player_attacks::{DamageFalloff, Flight, ShotLaunch};
use nw_content::shot_entities::ShotSource;
use nw_formats::rigid::Rigid;
use nw_sim_core::{Ground, Position};

use super::abilities::Caster;
use super::attack::{Aim, Pace};
use super::hit_shape::{
    MetVolume, PLAYER_CAPSULE, PlacedVolume, first_touched, nearest_volume, posed_volumes,
    volumes_reach_m,
};
use super::mob_timeline::yaw_toward;
use super::status_effects::SpellGiver;
use super::turrets::{GROUND_STEP_M, body_on_line, ground_along_path, point_on};
use super::{Body, SimWorld, server_time_of};
use crate::combat::{AttackOutcome, AttackRefusal};
use crate::config::TICK_MS;
use crate::mobs::{Capsule, spawn_index};

/// Milliseconds per second.
const MS_PER_SECOND: f32 = 1_000.0;
/// The level is tested along straight pieces of a shot's arc, each what it flies in one tick,
/// s: a piece is at most 1.2 cm from the arc at the steepest fall of a shot (85 m/s²).
#[allow(clippy::cast_precision_loss, reason = "a tick of some milliseconds")]
const PIECE_S: f32 = TICK_MS as f32 / MS_PER_SECOND;
/// The radius of the crosshair's look: a line (Inferred: the client's camera ray; no retail
/// value).
const CROSSHAIR_RAY_RADIUS_M: f32 = 0.0;
/// The most bodies one passing shot hits (Observed: the piercing hits of 8,000 retail shots name
/// at most 3 creatures).
const PASSED_BODIES_MOST: usize = 3;
/// How far a pose can take a hit part from its creature's place, as a multiple of the reach of its
/// parts at rest (Inferred). It only picks the creatures whose pose a shot or a swing reads.
const POSED_REACH_SHARE: f32 = 2.0;
/// The top share of the height of a body without hit volumes that is its head (Inferred: a 1.8 m body's head is about
/// 0.27 m).
const HEAD_SHARE: f32 = 0.15;
/// Halvings of the walk's last step that find where a look enters the terrain: 0.5 m over 2^8
/// is 2 mm (retail's rain opened 0.01 m from the look's meeting with the floor).
const TERRAIN_HALVINGS: u32 = 8;

/// How a projectile or hit scan of one attack meets bodies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Shot {
    /// `m_maxRange`.
    range_m: f32,
    /// `m_projectileRadius`; 0 for a hit scan.
    radius_m: f32,
    /// How it flies; `None` for a hit scan, which is there at once.
    flight: Option<Flight>,
    /// The radius around the body it meets in which every mob is hit; 0: that body only.
    splash_m: f32,
    /// how it loses damage over distance ([`Shot::with_falloff`])
    falloff: Option<DamageFalloff>,
    /// `m_projectileAccelDelayDist`: gravity starts once it flew so far
    drop_after_m: f32,
    /// It goes on through the bodies it touches.
    passes_bodies: bool,
}

impl Shot {
    /// A projectile of `range_m` and `radius_m` that flies as `flight`
    /// ([`AttackHit::Projectile`]).
    pub(super) const fn projectile(range_m: f32, radius_m: f32, flight: Flight) -> Self {
        Self {
            range_m,
            radius_m,
            flight: Some(flight),
            splash_m: 0.0,
            falloff: None,
            drop_after_m: 0.0,
            passes_bodies: false,
        }
    }

    /// the shot, with no drop for its first `drop_after_m` metres
    pub(super) const fn with_drop_after(self, drop_after_m: f32) -> Self {
        Self {
            drop_after_m,
            ..self
        }
    }

    /// how far it fell after `time_s`
    fn drop_at(&self, time_s: f32) -> f32 {
        self.flight.map_or(0.0, |flight| {
            let level_s = flight
                .time_to(self.drop_after_m)
                .unwrap_or(flight.lifetime_s);
            flight.drop_at((time_s - level_s).max(0.0))
        })
    }

    /// Where it leaves its shooter ([`Flight::launch`]); `None`: the middle of the body.
    fn launch(&self) -> Option<ShotLaunch> {
        self.flight.and_then(|flight| flight.launch)
    }

    /// A hit scan of `range_m` ([`AttackHit::HitScan`]).
    pub(super) const fn hit_scan(range_m: f32) -> Self {
        Self {
            range_m,
            radius_m: 0.0,
            flight: None,
            splash_m: 0.0,
            falloff: None,
            drop_after_m: 0.0,
            passes_bodies: false,
        }
    }

    /// How far it goes when it meets nothing, and when it ends there (seconds): its range, or
    /// where its flight's lifetime ends before it.
    pub(super) fn end(&self) -> (f32, f32) {
        match &self.flight {
            None => (self.range_m, 0.0),
            Some(flight) => {
                let distance_m = self.range_m.min(flight.distance_at(flight.lifetime_s));
                let time_s = flight.time_to(distance_m).unwrap_or(flight.lifetime_s);
                (distance_m, time_s)
            }
        }
    }

    /// Whether it takes time to get there; a hit scan does not.
    pub(super) const fn flies(&self) -> bool {
        self.flight.is_some()
    }

    /// The shot, going on through the bodies it touches when `passes_bodies`. One with a splash
    /// stops at the first (Inferred: its splash is its impact's).
    pub(super) const fn with_passing(self, passes_bodies: bool) -> Self {
        Self {
            passes_bodies,
            ..self
        }
    }

    /// Whether a body it touches does not end it.
    fn passes(&self) -> bool {
        self.passes_bodies && self.splash_m <= 0.0
    }

    /// The shot, hitting every mob within `splash_m` of the body it meets.
    pub(super) const fn with_splash(self, splash_m: f32) -> Self {
        Self { splash_m, ..self }
    }

    /// the shot, losing damage on the mob it flies to as `falloff` says
    pub(super) const fn with_falloff(self, falloff: Option<DamageFalloff>) -> Self {
        Self { falloff, ..self }
    }
}

/// What a shot does to the mobs it hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ShotHit<'a> {
    /// What fired the shot; it picks the shot's entity.
    pub(super) source: Option<ShotSource<'a>>,
    /// The `DamageData` row of the hit; `None` for a spell of status effects alone, which hurts
    /// no one.
    pub(super) damage_id: Option<&'a str>,
    /// The status effects it puts on a mob it hurts, with the number of the player they come
    /// from (an ability spell's `StatusEffects`).
    pub(super) effects: Option<(&'a [String], u64)>,
}

impl<'a> ShotHit<'a> {
    /// A hit of the row `damage_id` and nothing more.
    pub(super) const fn plain(damage_id: &'a str) -> Self {
        Self {
            source: None,
            damage_id: Some(damage_id),
            effects: None,
        }
    }
}

/// Where a shot meets the level's solids first ([`SimWorld::level_stop`], module doc **Level
/// stops**).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LevelStop {
    /// Where it meets the solid.
    pub(super) at: Position,
    /// How far from where it left, in the ground plane (the distance of its flight).
    pub(super) along_m: f32,
    /// The GDE id of the level entity whose solid it is; `None` for a solid of no entity.
    pub(super) entity: Option<u64>,
}

/// Where a shot ends ([`SimWorld::shot_stop`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ShotEnd {
    /// On the body `target`, after `flight_s` seconds.
    Body { target: u64, flight_s: f32 },
    /// On a solid of the level, after `flight_s` seconds.
    Level { stop: LevelStop, flight_s: f32 },
    /// Nowhere within its reach.
    Free,
}

/// Where a shot leaves its shooter, and along what line.
type ShotLine = (Position, AimLine);

/// What a projectile flies to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FlightEnd {
    /// A mob or a PvP foe.
    Body {
        /// Its number.
        target: u64,
        /// The shot, and where it left and along what line.
        shot: Shot,
        line: ShotLine,
        /// It passes the top of the body: the head of one without hit volumes.
        on_head: bool,
    },
    /// A solid of the level.
    Level(LevelStop),
    /// A shot in the air met the body `target`.
    Struck {
        /// Its number.
        target: u64,
        /// The shot met its head.
        on_head: bool,
        /// The hit volume it met.
        volume: Option<MetVolume>,
    },
}

/// A weapon's shot in the air: what it meets is found on its way.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct AirShot {
    load: ShotLoad,
    /// The flying spell of the shot and its caster: it opens its inner spells where the shot ends.
    spell: Option<Box<(SpellRow, Caster)>>,
    shot: Shot,
    line: ShotLine,
    /// Where it ends when it meets no body: on a solid of the level or the terrain, or free.
    stop: ShotEnd,
    fired_ms: u64,
    /// How far along the ground it got at the last look.
    flown_m: f32,
    /// The bodies a passing shot went through.
    passed: Vec<u64>,
}

/// Where a shot in the air got at a tick.
enum Flew {
    /// Still in the air.
    On(AirShot),
    /// It met a body that ends it.
    Struck(ProjectileFlight),
    /// It met none: it lies on the level, or its flight ended in the air.
    Missed(Option<ProjectileFlight>),
    /// The same after it went through a body.
    Passed(Option<ProjectileFlight>),
}

/// What a shot in the air met first.
struct Struck {
    along_m: f32,
    target: u64,
    on_head: bool,
    volume: Option<MetVolume>,
}

/// What a projectile carries to what it hits.
#[derive(Debug, Clone, PartialEq)]
struct ShotLoad {
    attacker: ConnectionRef,
    /// [`ShotHit::damage_id`].
    damage_id: Option<String>,
    /// [`Shot::with_splash`].
    splash_m: f32,
    /// [`Shot::with_falloff`], with where its shooter stood
    fall: Option<(DamageFalloff, Position)>,
    /// [`ShotHit::effects`].
    effects: Option<(Vec<String>, u64)>,
    /// The slot key of its projectile entity ([`super::shot_entity`]), when it has one. The entity
    /// goes when its own time is up ([`SimWorld::tick_shot_entities`]).
    entity: Option<u64>,
}

/// A projectile on its way to what it hits.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ProjectileFlight {
    load: ShotLoad,
    end: FlightEnd,
    /// When it gets there.
    land_ms: u64,
}

/// A flight of `flight_s` seconds in whole milliseconds.
pub(super) fn flight_ms(flight_s: f32) -> u64 {
    // A flight of at most its lifetime, a few seconds.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a flight of at most a few seconds"
    )]
    let flight_ms = (flight_s.max(0.0) * MS_PER_SECOND) as u64;
    flight_ms
}

/// Where an attack is aimed: the camera's yaw and pitch (the input's view angles; a positive
/// pitch looks down, Observed: the retail `lookDir` z is `-sin(pitch)`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct AimLine {
    pub(super) yaw: f32,
    pub(super) pitch: f32,
}

/// Half of a height.
pub(super) const HALF: f32 = 0.5;

impl AimLine {
    /// The line of a shot from a shooter standing at `from`: to the point under the crosshair
    /// `point` (the aim point of the client's input) when the input sent one, else along the
    /// camera's `yaw` and `pitch`; `None` without a yaw or a pitch. The camera stands over the
    /// shooter's shoulder, so its angles from the shooter's own place pass beside or under the
    /// body under the crosshair (live 2026-11-10: 13 of 69 life staff casts met no mob, with
    /// the crosshair on it); the line to the point leaves the middle of the shooter's body.
    pub(super) fn of(
        from: Position,
        point: Option<Position>,
        yaw: Option<f32>,
        pitch: Option<f32>,
    ) -> Option<Self> {
        point
            .and_then(|point| {
                let along_m = from.horizontal_distance(point);
                let rise_m = point.z - (from.z + PLAYER_CAPSULE.height_m * HALF);
                (along_m > f32::EPSILON).then(|| Self {
                    yaw: yaw_toward(from, point),
                    pitch: -(rise_m / along_m).atan(),
                })
            })
            .or_else(|| {
                Some(Self {
                    yaw: yaw?,
                    pitch: pitch?,
                })
            })
    }
}

/// Where `shot` from a shooter standing at `from` along `aim` passes a body at `at`: how far
/// along its line (m), how far beside it (m), how long it flies there (s) and how far its line
/// rose from where it left the shooter (m; below 0 it sank); `None` behind the shooter or
/// beyond its flight. It climbs or sinks with the aim's pitch and falls by its gravity.
fn line_at(
    shot: &Shot,
    from: Position,
    aim: AimLine,
    at: Position,
) -> Option<(f32, f32, f32, f32)> {
    let yaw = aim.yaw;
    // Yaw 0 faces +y; yaw grows toward -x (see `yaw_toward`).
    let (east, north) = (-yaw.sin(), yaw.cos());
    let (dx, dy) = (at.x - from.x, at.y - from.y);
    let along = dx * east + dy * north;
    if along < 0.0 {
        return None;
    }
    let aside = (dx * north - dy * east).abs();
    let (time_s, drop_m) = match &shot.flight {
        Some(flight) => {
            let time_s = flight.time_to(along)?;
            (time_s, shot.drop_at(time_s))
        }
        None => (0.0, 0.0),
    };
    Some((along, aside, time_s, along * (-aim.pitch).tan() - drop_m))
}

/// How far along its line `shot` touches the edge of a body of `radius_m` whose middle is `along_m`
/// along and `aside_m` beside the line.
fn touch_along(shot: &Shot, along_m: f32, aside_m: f32, radius_m: f32) -> f32 {
    let touch_m = shot.radius_m + radius_m;
    let before_m = (touch_m * touch_m - aside_m * aside_m).max(0.0).sqrt();
    (along_m - before_m).max(0.0)
}

/// The point `along_m` metres (in the ground plane) along the line of `shot` that leaves
/// `muzzle` along `aim`: it climbs or sinks with the aim's pitch and falls by its gravity until
/// then ([`line_at`]).
fn point_along(shot: &Shot, muzzle: Position, aim: AimLine, along_m: f32) -> Position {
    let (east, north) = (-aim.yaw.sin(), aim.yaw.cos());
    let drop_m = shot.flight.as_ref().map_or(0.0, |flight| {
        shot.drop_at(flight.time_to(along_m).unwrap_or(flight.lifetime_s))
    });
    Position {
        x: muzzle.x + east * along_m,
        y: muzzle.y + north * along_m,
        z: muzzle.z + along_m * (-aim.pitch).tan() - drop_m,
    }
}

/// How long `shot` flies to `along_m` metres (in the ground plane): 0 for a hit scan; the end of
/// its lifetime when its flight does not get that far.
fn flight_time_to(shot: &Shot, along_m: f32) -> f32 {
    shot.flight.as_ref().map_or(0.0, |flight| {
        flight.time_to(along_m).unwrap_or(flight.lifetime_s)
    })
}

/// The place a shot leaves from a shooter standing at `from`: the middle of its body.
pub(super) fn muzzle_of(from: Position) -> Position {
    Position {
        z: from.z + PLAYER_CAPSULE.height_m * HALF,
        ..from
    }
}

/// How far along `path` (the place `along_m` metres along it, in the ground plane) it enters
/// the terrain within `range_m`: the walk ([`ground_along_path`]) finds the step under the
/// terrain, and halving the step before it finds the entry point; `None` when the path stays
/// above it.
pub(super) fn terrain_entry_along(
    ground: &dyn Ground,
    range_m: f32,
    path: impl Fn(f32) -> Position,
) -> Option<f32> {
    let under = |along_m: f32| {
        let at = path(along_m);
        ground
            .height_at(at.x, at.y)
            .is_some_and(|height| at.z <= height)
    };
    let along_m = ground_along_path(range_m, |x, y| ground.height_at(x, y), &path)?;
    let (mut above_m, mut below_m) = ((along_m - GROUND_STEP_M).max(0.0), along_m);
    for _ in 0..TERRAIN_HALVINGS {
        let middle_m = (above_m + below_m) * HALF;
        if under(middle_m) {
            below_m = middle_m;
        } else {
            above_m = middle_m;
        }
    }
    Some(below_m)
}

/// Where the look of a camera at `camera` along `look` first meets the level within
/// `range_m` of the camera: a solid of its structures ([`Ground::first_solid`]) or the terrain
/// ([`terrain_entry_along`]), whichever is nearer; `None` when it meets neither. The one rule for the
/// level under the crosshair: the shots' point ([`SimWorld::crosshair_point`]) and the area
/// spells' place ([`super::abilities`]) both take it.
pub(super) fn look_meets_level(
    ground: &dyn Ground,
    camera: Position,
    look: AimLine,
    range_m: f32,
) -> Option<Position> {
    line_meets_level(ground, camera, range_m, |along_m| {
        point_on(camera, look, along_m)
    })
}

/// Where the straight way `point` (the place some metres along it) from `from` first meets the
/// level within `range_m`; `None` when it meets nothing.
pub(super) fn line_meets_level(
    ground: &dyn Ground,
    from: Position,
    range_m: f32,
    point: impl Fn(f32) -> Position,
) -> Option<Position> {
    let solid = ground.first_solid(from, point(range_m)).map(|(at, _)| at);
    let terrain = terrain_entry_along(ground, range_m, &point).map(&point);
    let away = |at: &Position| {
        let (dx, dy, dz) = (at.x - from.x, at.y - from.y, at.z - from.z);
        dx * dx + dy * dy + dz * dz
    };
    match (solid, terrain) {
        (Some(solid), Some(terrain)) => Some(if away(&solid) <= away(&terrain) {
            solid
        } else {
            terrain
        }),
        (one, other) => one.or(other),
    }
}

/// The first body of `bodies` (mob, place, capsule) that `shot` from a shooter standing at `from`
/// along `aim` meets, with how long it flies to it (seconds); `None` when it meets none. It meets
/// a body whose edge is within its range and its radius of its line, before its flight ends,
/// while it is level with the body: it leaves within the shooter's body height ([`line_at`]).
pub(super) fn first_on_line(
    shot: &Shot,
    from: Position,
    aim: AimLine,
    bodies: &[(u64, Position, Capsule)],
) -> Option<(u64, f32)> {
    bodies
        .iter()
        .filter_map(|(mob, at, body)| {
            let (along, aside, time_s, rise_m) = line_at(shot, from, aim, *at)?;
            if along > shot.range_m + body.radius_m || aside > shot.radius_m + body.radius_m {
                return None;
            }
            let low = from.z + rise_m - shot.radius_m;
            let high = from.z + PLAYER_CAPSULE.height_m + rise_m + shot.radius_m;
            let level = low < at.z + body.height_m && at.z < high;
            level.then_some((*mob, along, time_s))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(mob, _, time_s)| (mob, time_s))
}

/// Whether `shot` from `from` along `aim` meets `target` of `bodies`, a body without hit volumes,
/// on its head: its line, which leaves the middle of the shooter's body, passes in the top
/// [`HEAD_SHARE`] of the body.
fn meets_head(
    shot: &Shot,
    (from, aim): ShotLine,
    target: u64,
    bodies: &[(u64, Position, Capsule)],
) -> bool {
    bodies
        .iter()
        .find(|(mob, _, _)| *mob == target)
        .is_some_and(|(_, at, body)| {
            line_at(shot, from, aim, *at).is_some_and(|(_, _, _, rise_m)| {
                let height = from.z + PLAYER_CAPSULE.height_m * HALF + rise_m;
                height >= at.z + body.height_m * (1.0 - HEAD_SHARE)
            })
        })
}

impl SimWorld {
    /// The hit volumes of mob `target` where it stands and as it is posed at `now_ms`; `None` for
    /// a body without hit volumes.
    fn volumes_now(&self, target: u64, now_ms: u64) -> Option<Vec<PlacedVolume>> {
        let place = self.mobs.places(target)?.0;
        self.volumes_posed(target, place, now_ms)
    }

    /// The hit volumes of mob `mob` with its root at `root`, posed as at `now_ms`; `None` for a
    /// body without hit volumes. Shots and swings both meet these.
    pub(super) fn volumes_posed(
        &self,
        mob: u64,
        root: Position,
        now_ms: u64,
    ) -> Option<Vec<PlacedVolume>> {
        let (volumes, facing, size) = self.mobs.hit_volumes(mob)?;
        let moves = self.pose_moves(mob, now_ms);
        Some(posed_volumes(volumes, &moves, root, facing, size))
    }

    /// The move of each hit volume of mob `mob` from its bind pose at `now_ms`, read once a tick;
    /// none for a mob without poses.
    fn pose_moves(&self, mob: u64, now_ms: u64) -> Vec<Rigid> {
        // a map that only holds what it can read again: no panic leaves it wrong
        let mut cache = self
            .pose_moves
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (read_ms, poses) = &mut *cache;
        if *read_ms != now_ms {
            *read_ms = now_ms;
            poses.clear();
        }
        poses
            .entry(mob)
            .or_insert_with(|| {
                let server_ms = server_time_of(now_ms, (self.server_ms_at, self.server_ms));
                self.mobs
                    .pose(mob)
                    .zip(self.mob_timelines.shown_entry(mob, server_ms))
                    .map(|(pose, (fragment, tail, tags, time_s))| {
                        let speed_mps = self.mob_trails.speed_mps(mob, now_ms);
                        pose.moves((fragment, tail, &tags), time_s, speed_mps)
                    })
                    .unwrap_or_default()
            })
            .clone()
    }

    /// How far from its place the parts `volumes` of a creature at model scale `size` can be in
    /// some pose.
    pub(super) fn posed_reach_m(volumes: &[HitVolume], size: f32) -> f32 {
        volumes_reach_m(volumes, size) * POSED_REACH_SHARE
    }

    /// Whether `shot` along `line` meets mob `target` on a head when it lands at `now_ms`, and the
    /// hit volume it meets: the first that its sphere (`m_projectileRadius`, a ray at 0) touches
    /// on the mob as it is then ([`SimWorld::volumes_now`]); when it touches none, no head and the
    /// nearest one. The volume says whether it is a head: 4,562 of 4,563 retail head shots on
    /// creatures were on a volume whose slice says `m_isHeadshot`. `None` for a target without hit
    /// volumes.
    pub(super) fn met_part(
        &self,
        (shot, (from, aim)): (&Shot, ShotLine),
        target: u64,
        now_ms: u64,
    ) -> Option<(bool, Option<MetVolume>)> {
        let volumes = self.volumes_now(target, now_ms)?;
        let place = self.mobs.places(target)?.0;
        // the part of the way that can reach a volume
        let (east, north) = (-aim.yaw.sin(), aim.yaw.cos());
        let along_m = (place.x - from.x) * east + (place.y - from.y) * north;
        let reach_m = volumes
            .iter()
            .map(|volume| volume.reach_m(place))
            .fold(0.0, f32::max)
            + shot.radius_m;
        let ends = [along_m - reach_m, along_m + reach_m].map(|along_m| {
            let point = point_along(shot, muzzle_of(from), aim, along_m.max(0.0));
            [point.x, point.y, point.z]
        });
        Some(match first_touched(&volumes, ends, shot.radius_m) {
            Some((volume, _)) => (volume.headshot, Some(volume)),
            None => (
                false,
                nearest_volume(&volumes, |volume| volume.gap_to_segment(ends)),
            ),
        })
    }

    /// Whether `shot` along `line` can meet the mob at `at` with body `body` between `from_m` and
    /// `to_m` along the ground: its hit volumes, posed, reach that stretch, or its capsule does. A
    /// mob with a hit box always can: the shot's line says where it stands.
    fn near_stretch(
        &self,
        (mob, at, body): (u64, Position, Capsule),
        shot: &Shot,
        (from, aim): ShotLine,
        (from_m, to_m): (f32, f32),
    ) -> bool {
        if self.hit_box_of(mob).is_some() {
            return true;
        }
        let parts = self.mobs.hit_volumes(mob).zip(self.mobs.places(mob));
        let (middle, reach_m) = match parts {
            Some(((volumes, _, size), (root, _))) => (root, Self::posed_reach_m(volumes, size)),
            None => (at, body.radius_m),
        };
        let reach_m = reach_m + shot.radius_m;
        let (east, north) = (-aim.yaw.sin(), aim.yaw.cos());
        let (dx, dy) = (middle.x - from.x, middle.y - from.y);
        let along_m = dx * east + dy * north;
        (dx * north - dy * east).abs() <= reach_m
            && along_m >= from_m - reach_m
            && along_m <= to_m + reach_m
    }

    /// The first body that `shot` of the player `shooter` along `line` meets between `from_m` and
    /// `to_m` along the ground, with each mob of `mobs` as it is at `now_ms`: a mob with hit
    /// volumes by the first of them that the shot's sphere touches, any other body by its capsule
    /// ([`first_on_line`]).
    fn first_struck(
        &mut self,
        shooter: Entity,
        (shot, line): (&Shot, ShotLine),
        (from_m, to_m): (f32, f32),
        (mobs, passed): (&[(u64, Position, Capsule)], &[u64]),
        now_ms: u64,
    ) -> Option<Struck> {
        let (from, aim) = line;
        let near = mobs
            .iter()
            .copied()
            .filter(|&mob| self.near_stretch(mob, shot, line, (from_m, to_m)))
            .collect();
        let places = self.places_met_by(shooter, near);
        let places = self.shot_places(&places, from, aim);
        let muzzle = muzzle_of(from);
        let stretch = [from_m, to_m].map(|along_m| {
            let point = point_along(shot, muzzle, aim, along_m);
            [point.x, point.y, point.z]
        });
        places
            .iter()
            .filter(|(target, _, _)| !passed.contains(target))
            .filter_map(|&(target, at, body)| {
                let posed = self
                    .hit_box_of(target)
                    .is_none()
                    .then(|| self.volumes_now(target, now_ms))
                    .flatten();
                if let Some(volumes) = posed {
                    let (volume, share) = first_touched(&volumes, stretch, shot.radius_m)?;
                    return Some(Struck {
                        along_m: from_m + share * (to_m - from_m),
                        target,
                        on_head: volume.headshot,
                        volume: Some(volume),
                    });
                }
                let alone = [(target, at, body)];
                first_on_line(shot, from, aim, &alone)?;
                let (along_m, aside_m, _, _) = line_at(shot, from, aim, at)?;
                let touch_m = touch_along(shot, along_m, aside_m, body.radius_m);
                (touch_m <= to_m && along_m + body.radius_m >= from_m).then(|| Struck {
                    along_m: touch_m,
                    target,
                    on_head: meets_head(shot, line, target, &alone),
                    volume: None,
                })
            })
            .min_by(|a, b| a.along_m.total_cmp(&b.along_m))
    }

    /// Flies the shot `air` on to where it is at `now_ms`, among the mobs `mobs`, and opens the
    /// inner spells of its spell where it ends. A passing shot's hits on the bodies it goes
    /// through land in `through`. `None` when its shooter left.
    fn shot_flies(
        &mut self,
        mut air: AirShot,
        mobs: &[(u64, Position, Capsule)],
        now_ms: u64,
        through: &mut Vec<ProjectileFlight>,
    ) -> Option<Flew> {
        let shooter = self.by_connection.get(&air.load.attacker).copied()?;
        let projectile = air.shot.flight?;
        #[allow(
            clippy::cast_precision_loss,
            reason = "a flight of at most a few seconds"
        )]
        let flown_s = now_ms.saturating_sub(air.fired_ms) as f32 / MS_PER_SECOND;
        let (range_m, range_s) = air.shot.end();
        let stop_m = match air.stop {
            ShotEnd::Level { stop, .. } => stop.along_m,
            ShotEnd::Body { .. } | ShotEnd::Free => range_m,
        };
        let to_m = projectile
            .distance_at(flown_s.min(projectile.lifetime_s))
            .min(stop_m);
        let stretch = (air.flown_m, to_m);
        let struck = if air.shot.passes() {
            while air.passed.len() < PASSED_BODIES_MOST {
                let among = (mobs, air.passed.as_slice());
                let Some(struck) =
                    self.first_struck(shooter, (&air.shot, air.line), stretch, among, now_ms)
                else {
                    break;
                };
                air.passed.push(struck.target);
                // its projectile flies on
                through.push(ProjectileFlight {
                    load: ShotLoad {
                        entity: None,
                        ..air.load.clone()
                    },
                    end: FlightEnd::Struck {
                        target: struck.target,
                        on_head: struck.on_head,
                        volume: struck.volume,
                    },
                    land_ms: now_ms,
                });
            }
            None
        } else {
            self.first_struck(shooter, (&air.shot, air.line), stretch, (mobs, &[]), now_ms)
        };
        let (end, met) = if let Some(struck) = struck {
            let end = ShotEnd::Body {
                target: struck.target,
                flight_s: flight_time_to(&air.shot, struck.along_m),
            };
            (end, (struck.on_head, struck.volume))
        } else if to_m >= stop_m || flown_s >= range_s {
            (
                self.on_quest_object(&air.load.attacker, air.stop),
                (false, None),
            )
        } else {
            air.flown_m = to_m;
            return Some(Flew::On(air));
        };
        if let Some(spell) = air.spell.take() {
            let (spell, caster) = *spell;
            let (_, aim) = air.line;
            // from the shot: `end` holds how long it flew
            self.open_inner_spells(&caster, &spell, (&air.shot, aim), (end, None), air.fired_ms);
        }
        let flight = |end| ProjectileFlight {
            load: air.load,
            end,
            land_ms: now_ms,
        };
        let ended = if air.passed.is_empty() {
            Flew::Missed
        } else {
            Flew::Passed
        };
        Some(match end {
            ShotEnd::Body { target, .. } => {
                let (on_head, volume) = met;
                Flew::Struck(flight(FlightEnd::Struck {
                    target,
                    on_head,
                    volume,
                }))
            }
            ShotEnd::Level { stop, .. } => ended(Some(flight(FlightEnd::Level(stop)))),
            ShotEnd::Free => ended(None),
        })
    }

    /// Sends the flying shot `shot` with the hit `hit` of the player of `attacker` along `line` at
    /// `now_ms`, with the flying spell of the attack and its caster. What it meets is found on its
    /// way ([`SimWorld::shot_flies`]).
    pub(super) fn send_in_air(
        &mut self,
        attacker: &ConnectionRef,
        (shot, hit): (Shot, ShotHit<'_>),
        line: ShotLine,
        spell: Option<(SpellRow, Caster)>,
        now_ms: u64,
    ) {
        let stop = self.shot_stop(&shot, line, None, &[]);
        tracing::debug!(attacker = ?attacker, damage_id = ?hit.damage_id, aim = ?line.1, stop = ?stop, "player shot");
        let entity = self.shot_entity_of(attacker, &shot, &hit, line, now_ms);
        let load = self.load_of(attacker, (shot, hit), entity);
        self.shots_in_air.push(AirShot {
            load,
            spell: spell.map(Box::new),
            shot,
            line,
            stop,
            fired_ms: now_ms,
            flown_m: 0.0,
            passed: Vec::new(),
        });
    }

    /// The player of `attacker` at `position` fires the hit scan `shot` of the attack whose hit is
    /// `hit` at `now_ms`, along `aim`. The mob it meets of `places` is hit in this tick
    /// ([`SimWorld::projectile_flights_due`]). Gives the outcomes and where the shot ends.
    pub(super) fn cast(
        &mut self,
        attacker: &ConnectionRef,
        (shot, hit): (Shot, ShotHit<'_>),
        (position, aim): ShotLine,
        places: &[(u64, Position, Capsule)],
        now_ms: u64,
    ) -> (Vec<Result<AttackOutcome, AttackRefusal>>, ShotEnd) {
        let shot_places = self.shot_places(places, position, aim);
        let places = shot_places.as_slice();
        let met = first_on_line(&shot, position, aim, places);
        let end = self.on_quest_object(
            attacker,
            self.shot_stop(&shot, (position, aim), met, places),
        );
        tracing::debug!(attacker = ?attacker, damage_id = ?hit.damage_id, ?aim, end = ?end, "player cast");
        let entity = self.shot_entity_of(attacker, &shot, &hit, (position, aim), now_ms);
        match end {
            ShotEnd::Body { target, flight_s } => {
                self.launch(
                    attacker,
                    (shot, hit),
                    (target, entity),
                    ((position, aim), places),
                    flight_s,
                    now_ms,
                );
                (Vec::new(), end)
            }
            ShotEnd::Level { stop, flight_s } => {
                self.launch_to_level(attacker, (shot, hit), (stop, entity), flight_s, now_ms);
                (vec![Ok(AttackOutcome::Missed)], end)
            }
            ShotEnd::Free => (vec![Ok(AttackOutcome::Missed)], end),
        }
    }

    /// `end` of a shot of the player of `attacker`, with a stop on a solid of a quest object
    /// that the player can hit as a hit on that object ([`SimWorld::quest_object_of_solid`]).
    fn on_quest_object(&self, attacker: &ConnectionRef, end: ShotEnd) -> ShotEnd {
        let ShotEnd::Level {
            stop: LevelStop {
                entity: Some(solid),
                ..
            },
            flight_s,
        } = end
        else {
            return end;
        };
        self.by_connection
            .get(attacker)
            .and_then(|shooter| self.quest_object_of_solid(*shooter, solid))
            .map_or(end, |target| ShotEnd::Body { target, flight_s })
    }

    /// `places` as a shot from a shooter at `from` along `aim` meets them: a mob with a hit box
    /// (a damageable structure) stands at the point of its box's footprint where the shot's line
    /// enters it, else at the point nearest that line ([`crate::mobs::HitBox::on_line`]), as a
    /// body of no radius as tall as the box; the others as they are.
    pub(super) fn shot_places(
        &self,
        places: &[(u64, Position, Capsule)],
        from: Position,
        aim: AimLine,
    ) -> Vec<(u64, Position, Capsule)> {
        // Yaw 0 faces +y; yaw grows toward -x (see `yaw_toward`).
        let direction = (-aim.yaw.sin(), aim.yaw.cos());
        places
            .iter()
            .map(|(mob, at, body)| match self.hit_box_of(*mob) {
                Some(hit_box) => (
                    *mob,
                    hit_box.on_line(from, direction),
                    hit_box.stand_in(from).1,
                ),
                None => (*mob, *at, *body),
            })
            .collect()
    }

    /// The first solid of the level on the straight line from `from` to `to` (module doc
    /// **Level stops**); `None` when the line meets none.
    pub(super) fn level_stop(&self, from: Position, to: Position) -> Option<LevelStop> {
        let (at, entity) = self.ground.first_solid(from, to)?;
        Some(LevelStop {
            at,
            along_m: from.horizontal_distance(at),
            entity,
        })
    }

    /// The first solid of the level that `shot` from `muzzle` along `aim` meets on its way to
    /// `way_m` along the ground: along its arc, in the pieces it flies in a tick ([`PIECE_S`]),
    /// as it meets its bodies ([`SimWorld::shot_flies`]). A hit scan is one straight piece.
    fn arc_stop(
        &self,
        shot: &Shot,
        muzzle: Position,
        aim: AimLine,
        way_m: f32,
    ) -> Option<LevelStop> {
        let piece = |from_m, to_m| {
            let [from, to] = [from_m, to_m].map(|along_m| point_along(shot, muzzle, aim, along_m));
            self.level_stop(from, to).map(|stop| LevelStop {
                along_m: muzzle.horizontal_distance(stop.at),
                ..stop
            })
        };
        let Some(flight) = shot.flight else {
            return piece(0.0, way_m);
        };
        // A flight of at most its lifetime, a few seconds.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let (pieces, time_s) = (
            (flight_time_to(shot, way_m) / PIECE_S).ceil().max(1.0) as u32,
            |count: u32| count as f32 * PIECE_S,
        );
        let along_m = |count| {
            if count == pieces {
                way_m
            } else {
                flight.distance_at(time_s(count))
            }
        };
        (1..=pieces).find_map(|count| piece(along_m(count - 1), along_m(count)))
    }

    /// Where `shot` from a shooter standing at `position` along `aim` ends: on the body `met`
    /// ([`first_on_line`] of `places`) unless a solid of the level stands on the way to it,
    /// else on the first solid within its reach (module doc **Level stops**). The way to the
    /// body ends where the shot touches it, not at its middle (Inferred: a shot aimed at the
    /// floor just before a body's feet touches the body before the floor). Live 2026-12-08: the
    /// look of a light cast passed 0.05 m under the feet of a mob 14.7 m away and met the floor
    /// 0.07 m before the edge of the mob's body; a way to the body's middle ended on the floor.
    pub(super) fn shot_stop(
        &self,
        shot: &Shot,
        (position, aim): ShotLine,
        met: Option<(u64, f32)>,
        places: &[(u64, Position, Capsule)],
    ) -> ShotEnd {
        let muzzle = muzzle_of(position);
        // The shot flies along its own line ([`point_along`]) up to the body it met, or to the
        // end of its reach: a solid of the level on that way stops it first.
        let body = met.and_then(|(target, flight_s)| {
            let (_, at, capsule) = places.iter().find(|(number, _, _)| *number == target)?;
            let (along_m, aside_m, _, _) = line_at(shot, position, aim, *at)?;
            let touch_m = touch_along(shot, along_m, aside_m, capsule.radius_m);
            Some((target, flight_s, touch_m))
        });
        let way_m = body.map_or(shot.end().0, |(_, _, along_m)| along_m);
        if let Some(stop) = self.arc_stop(shot, muzzle, aim, way_m) {
            return ShotEnd::Level {
                stop,
                flight_s: flight_time_to(shot, stop.along_m),
            };
        }
        if let Some(body) = body {
            let (target, flight_s, _) = body;
            return ShotEnd::Body { target, flight_s };
        }
        // A projectile that meets nothing comes down on the terrain along its arc: the level
        // stop sees only the structures' solids. Observed (live 2026-12-09 02:07:24 and
        // 02:08:11 UTC): two musket trap tosses (20 m/s, fall 20 m/s², 4 s) over open ground
        // ended nowhere, and no trap landed.
        if shot.flight.is_none() {
            return ShotEnd::Free;
        }
        terrain_entry_along(self.ground.as_ref(), way_m, |along_m| {
            point_along(shot, muzzle, aim, along_m)
        })
        .map_or(ShotEnd::Free, |along_m| {
            let at = point_along(shot, muzzle, aim, along_m);
            ShotEnd::Level {
                stop: LevelStop {
                    at,
                    along_m,
                    entity: None,
                },
                flight_s: flight_time_to(shot, along_m),
            }
        })
    }

    /// Spawns the projectile entity of `shot` with the hit `hit`, which the player of
    /// `attacker` fires from `position` along `aim` at `now_ms` ([`super::shot_entity`]); gives
    /// its slot key. A hit scan and a shot of effects alone have none.
    pub(super) fn shot_entity_of(
        &mut self,
        attacker: &ConnectionRef,
        shot: &Shot,
        hit: &ShotHit<'_>,
        origin: ShotLine,
        now_ms: u64,
    ) -> Option<u64> {
        shot.flight?;
        let shooter = self.by_connection.get(attacker).copied()?;
        self.spawn_shot_entity(shooter, (hit.source?, hit.damage_id), origin, now_ms)
    }

    /// Sends `shot` of `attacker` with the hit `hit` to `target`, which it gets to after
    /// `flight_s` from `now_ms`; `entity` is the slot key of its projectile entity.
    pub(super) fn launch(
        &mut self,
        attacker: &ConnectionRef,
        (shot, hit): (Shot, ShotHit<'_>),
        (target, entity): (u64, Option<u64>),
        (line, places): (ShotLine, &[(u64, Position, Capsule)]),
        flight_s: f32,
        now_ms: u64,
    ) {
        let end = FlightEnd::Body {
            target,
            shot,
            line,
            on_head: meets_head(&shot, line, target, places),
        };
        self.push_flight(attacker, (shot, hit), (end, entity), flight_s, now_ms);
    }

    /// Sends `shot` of `attacker` with the hit `hit` to the solid of the level at `stop`, which
    /// it gets to after `flight_s` from `now_ms`; `entity` is the slot key of its projectile
    /// entity. A shot with neither an entity nor a splash leaves nothing to show.
    pub(super) fn launch_to_level(
        &mut self,
        attacker: &ConnectionRef,
        (shot, hit): (Shot, ShotHit<'_>),
        (stop, entity): (LevelStop, Option<u64>),
        flight_s: f32,
        now_ms: u64,
    ) {
        if entity.is_none() && shot.splash_m <= 0.0 {
            return;
        }
        self.push_flight(
            attacker,
            (shot, hit),
            (FlightEnd::Level(stop), entity),
            flight_s,
            now_ms,
        );
    }

    fn push_flight(
        &mut self,
        attacker: &ConnectionRef,
        (shot, hit): (Shot, ShotHit<'_>),
        (end, entity): (FlightEnd, Option<u64>),
        flight_s: f32,
        now_ms: u64,
    ) {
        let load = self.load_of(attacker, (shot, hit), entity);
        self.projectile_flights.push(ProjectileFlight {
            load,
            end,
            land_ms: now_ms.saturating_add(flight_ms(flight_s)),
        });
    }

    /// What `shot` with the hit `hit` of the player of `attacker` carries, fired now; `entity` is
    /// the slot key of its projectile entity.
    fn load_of(
        &self,
        attacker: &ConnectionRef,
        (shot, hit): (Shot, ShotHit<'_>),
        entity: Option<u64>,
    ) -> ShotLoad {
        let shooter = self
            .by_connection
            .get(attacker)
            .and_then(|shooter| self.world.get::<Body>(*shooter))
            .map(|body| body.motion.position());
        ShotLoad {
            attacker: attacker.clone(),
            entity,
            damage_id: hit.damage_id.map(str::to_owned),
            splash_m: shot.splash_m,
            fall: shot.falloff.zip(shooter),
            effects: hit
                .effects
                .map(|(effects, source)| (effects.to_vec(), source)),
        }
    }

    /// The line of `shot` that a player standing at `from` fires with `aim` (`bodies`: the mobs
    /// and foes it can meet): along the yaw of a lock and the camera's pitch; else to the aim
    /// point of the input; else to the point under the crosshair of the input's camera
    /// ([`SimWorld::crosshair_point`], module doc **Crosshair**); else along the camera's
    /// angles. `None` without a yaw or a pitch.
    pub(super) fn shot_aim(
        &self,
        shot: &Shot,
        (from, aim): (Position, Aim),
        bodies: &[(u64, Position, Capsule)],
    ) -> Option<AimLine> {
        let yaw = Self::aim_yaw(aim.lock_target, aim.facing, from, bodies);
        let unlocked = aim.lock_target.is_none();
        let point = aim.point.filter(|_| unlocked).or_else(|| {
            let camera = aim.camera.filter(|_| unlocked)?;
            let look = AimLine {
                yaw: aim.facing?,
                pitch: aim.pitch?,
            };
            Some(self.crosshair_point(shot, from, (camera, look), bodies))
        });
        AimLine::of(from, point, yaw, aim.pitch)
    }

    /// The place and the line of `shot` that a player standing at `from` fires with `aim`
    /// ([`SimWorld::shot_aim`]). A shot that leaves from the character ([`ShotLaunch`]) leaves
    /// its offset, turned with the yaw of the aim, and climbs its pitch above the line from there
    /// to the aim; the place is the one whose body middle ([`muzzle_of`]) is that point, so the
    /// shot's way, its crosshair point and the shot other players see all start there.
    pub(super) fn launch_aim(
        &self,
        shot: &Shot,
        (from, aim): (Position, Aim),
        bodies: &[(u64, Position, Capsule)],
    ) -> Option<ShotLine> {
        let Some(launch) = shot.launch() else {
            return self
                .shot_aim(shot, (from, aim), bodies)
                .map(|line| (from, line));
        };
        let yaw = Self::aim_yaw(aim.lock_target, aim.facing, from, bodies)?;
        let [right_m, ahead_m, up_m] = launch.offset_m;
        let (sin, cos) = yaw.sin_cos();
        let place = Position {
            x: from.x + right_m * cos - ahead_m * sin,
            y: from.y + right_m * sin + ahead_m * cos,
            z: from.z + up_m - PLAYER_CAPSULE.height_m * HALF,
        };
        let line = self.shot_aim(shot, (place, aim), bodies)?;
        Some((
            place,
            AimLine {
                pitch: line.pitch - launch.pitch_deg.to_radians(),
                ..line
            },
        ))
    }

    /// The point under the crosshair of a camera at `camera` that looks along `look`, for `shot`
    /// of a shooter standing at `from`: where the look meets the first body of `bodies` (the
    /// point of the look nearest the body's middle, [`body_on_line`]) or, before it, the level
    /// (a solid or the terrain, [`look_meets_level`]); else the end of the shot's range on the
    /// look. Inferred: the client's crosshair ray stops on the terrain as on a solid; the end of
    /// the range under the floor would aim the shot through the floor. The look counts from the
    /// shooter's own depth on it (Inferred: a body between the camera and the shooter is not
    /// under the crosshair), and the range counts from there (Inferred: `m_maxRange` is the
    /// shot's reach from its shooter).
    pub(super) fn crosshair_point(
        &self,
        shot: &Shot,
        from: Position,
        (camera, look): ShotLine,
        bodies: &[(u64, Position, Capsule)],
    ) -> Position {
        let ahead = point_on(camera, look, 1.0);
        let muzzle = muzzle_of(from);
        let depth_m = ((muzzle.x - camera.x) * (ahead.x - camera.x)
            + (muzzle.y - camera.y) * (ahead.y - camera.y)
            + (muzzle.z - camera.z) * (ahead.z - camera.z))
            .max(0.0);
        let start = point_on(camera, look, depth_m);
        let reach_m = body_on_line(start, look, (shot.range_m, CROSSHAIR_RAY_RADIUS_M), bodies)
            .map_or(shot.range_m, |(_, along_m)| along_m);
        look_meets_level(&*self.ground, start, look, reach_m)
            .unwrap_or_else(|| point_on(start, look, reach_m))
    }

    /// The yaw of an attack from `from` with the aim of a lock on `lock_target` (toward it when it
    /// is among `places`) or the camera yaw `facing`.
    pub(super) fn aim_yaw(
        lock_target: Option<u64>,
        facing: Option<f32>,
        from: Position,
        places: &[(u64, Position, Capsule)],
    ) -> Option<f32> {
        lock_target
            .and_then(|target| {
                places
                    .iter()
                    .find(|(mob, _, _)| *mob == target)
                    .map(|(_, at, _)| yaw_toward(from, *at))
            })
            .or(facing)
    }

    /// Lands the projectiles that got to their target (a mob, a PvP foe or a solid of the level)
    /// at `now_ms`: a splash also hits the other living mobs and foes within its radius of that
    /// target, and each one it hurts takes its effects; a projectile of effects alone puts them
    /// on each living target it reaches. One on the level hurts only by its splash.
    pub(super) fn projectile_flights_due(
        &mut self,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let (mut due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.projectile_flights)
            .into_iter()
            .partition(|flight| now_ms >= flight.land_ms);
        self.projectile_flights = later;
        let mut results = Vec::new();
        let in_air = std::mem::take(&mut self.shots_in_air);
        if !in_air.is_empty() {
            // One list for all shots of the tick: their hits land below, after every shot flew,
            // so no mob of the list dies while they fly.
            let mobs = self.mob_places_now();
            for air in in_air {
                match self.shot_flies(air, &mobs, now_ms, &mut due) {
                    Some(Flew::On(air)) => self.shots_in_air.push(air),
                    Some(Flew::Struck(flight)) => due.push(flight),
                    Some(Flew::Missed(flight)) => {
                        results.push(Ok(AttackOutcome::Missed));
                        due.extend(flight);
                    }
                    Some(Flew::Passed(flight)) => due.extend(flight),
                    None => {}
                }
            }
        }
        for flight in due {
            // the head and the volume it meets are decided now, when it gets there
            let mut met = (false, None);
            let (first, centre) = match flight.end {
                FlightEnd::Body {
                    target,
                    shot,
                    line,
                    on_head,
                } => {
                    met = self
                        .met_part((&shot, line), target, now_ms)
                        .unwrap_or((on_head, None));
                    (
                        Some(target),
                        self.shot_hit_shown(flight.load.entity, target, met.1, now_ms),
                    )
                }
                FlightEnd::Struck {
                    target,
                    on_head,
                    volume,
                } => {
                    met = (on_head, volume);
                    (
                        Some(target),
                        self.shot_hit_shown(flight.load.entity, target, volume, now_ms),
                    )
                }
                FlightEnd::Level(stop) => {
                    if let Some(entity) = flight.load.entity {
                        self.shot_entity_on_level(entity, stop.entity, stop.at, now_ms);
                    }
                    (None, Some(stop.at))
                }
            };
            let splashed = centre.map_or_else(Vec::new, |centre| {
                self.splashed(&flight.load, centre, first)
            });
            if flight.load.damage_id.as_deref() == Some("Musket_Trap_Toss")
                && let Some(land_at) = centre
            {
                self.place_musket_trap(&flight.load.attacker, land_at, now_ms);
            }
            // from the shooter's place at the shot to the target at the hit, through the air. of 58
            // far retail shots 42 to 43 fit that way, 32 the way over the ground
            let kept = flight
                .load
                .fall
                .zip(centre)
                .map_or(1.0, |((falloff, from), at)| falloff.kept(from.distance(at)));
            let first = first.into_iter().map(|target| (target, true));
            for (target, flown_to) in first.chain(splashed.into_iter().map(|other| (other, false)))
            {
                let Some(damage_id) = &flight.load.damage_id else {
                    if let Some((effects, source)) = &flight.load.effects {
                        self.spell_effects_on_target(
                            &flight.load.attacker,
                            target,
                            effects,
                            *source,
                        );
                    }
                    continue;
                };
                // Only the target it flew to takes it on the head; the splash does not.
                let pace = Pace {
                    // the server fired the shot, so its hit is no attack of its own. retail hit
                    // one creature again within 400 ms in 62,104 of 153,174 pairs of hits
                    paced: false,
                    headshot: flown_to && met.0,
                    input: true,
                    volume: met.1.filter(|_| flown_to),
                    pull_to: None,
                    // Unknown whether a splash loses damage over distance: it keeps all
                    distance_scale: if flown_to { f64::from(kept) } else { 1.0 },
                    base_damage: None,
                };
                let result =
                    self.hit_paced(&flight.load.attacker, target, damage_id, None, pace, now_ms);
                if let (Ok(AttackOutcome::Hit { target, .. }), Some((effects, source))) =
                    (&result, &flight.load.effects)
                {
                    self.spell_effects_on_target(&flight.load.attacker, *target, effects, *source);
                }
                results.push(result);
            }
        }
        results
    }

    /// Shows the hit on the projectile entity `entity` where its target is now; gives that place.
    fn shot_hit_shown(
        &mut self,
        entity: Option<u64>,
        target: u64,
        volume: Option<MetVolume>,
        now_ms: u64,
    ) -> Option<Position> {
        let at = self.target_at(target);
        if let Some((entity, at)) = entity.zip(at) {
            let impact = Position {
                z: at.z + PLAYER_CAPSULE.height_m * HALF,
                ..at
            };
            self.shot_entity_hit(entity, (target, volume), impact, now_ms);
        }
        at
    }

    /// The living targets within the splash of `flight` around `centre`, besides the target it
    /// flew to (`flown_to`): mobs, and the PvP foes of its attacker.
    fn splashed(&mut self, load: &ShotLoad, centre: Position, flown_to: Option<u64>) -> Vec<u64> {
        if load.splash_m <= 0.0 {
            return Vec::new();
        }
        let foes = self
            .by_connection
            .get(&load.attacker)
            .copied()
            .map_or_else(Vec::new, |attacker| self.foe_places(attacker));
        let mobs = self
            .mob_states()
            .filter(|(_, _, state)| state.health > 0)
            .map(|(mob, at, _)| (mob, self.mobs.distance_from(mob, at, centre)));
        mobs.chain(
            foes.into_iter()
                .map(|(foe, at, _)| (foe, at.horizontal_distance(centre))),
        )
        .filter(|(other, distance)| Some(*other) != flown_to && *distance <= load.splash_m)
        .map(|(other, _)| other)
        .collect()
    }

    /// Puts the spell `effects` of player `source`, whose connection is `attacker`, on the
    /// living target `target` of its attack: a mob, with the caster's damage base
    /// ([`SimWorld::spell_damage_base`]), or a player.
    pub(super) fn spell_effects_on_target(
        &mut self,
        attacker: &ConnectionRef,
        target: u64,
        effects: &[String],
        source: u64,
    ) {
        if spawn_index(target).is_some() {
            let alive = self
                .mob_states()
                .any(|(mob, _, state)| mob == target && state.health > 0);
            let damage_base = self
                .by_connection
                .get(attacker)
                .map_or(0.0, |caster| self.spell_damage_base(*caster));
            if alive {
                self.spell_effects_on_mob(target, effects, (source, damage_base), false);
            }
            return;
        }
        let Some(entity) = self.player_by_number(target) else {
            return;
        };
        let hit_amount = self
            .by_connection
            .get(attacker)
            .copied()
            .map_or(0.0, |caster| self.spell_heal_base(caster));
        self.spell_effects_on_player(
            entity,
            effects,
            SpellGiver::plain(source, hit_amount),
            false,
        );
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
    const BODY: Capsule = Capsule {
        radius_m: 0.5,
        height_m: 1.8,
        half_line_m: crate::mobs::UPRIGHT,
    };
    const NORTH: AimLine = AimLine {
        yaw: 0.0,
        pitch: 0.0,
    };
    /// The ice gauntlet's light bolt (`IceMagic` / `Primary`: 50 m, radius 0.15;
    /// `icemagic_primary_proj`: 100 m/s, 25 more over 1 s, no gravity, 0.5 s).
    const BOLT: Shot = Shot::projectile(
        50.0,
        0.15,
        Flight {
            base_speed_mps: 100.0,
            extra_speed_mps: 25.0,
            time_for_max_speed_s: 1.0,
            gravity_mps2: 0.0,
            lifetime_s: 0.5,
            launch: None,
        },
    );
    /// The bow's hip shot (`Bow` / `Basic`: 100 m, radius 0.15; `basic_arrow`: gravity 9.8, 10 s).
    const ARROW: Shot = Shot::projectile(
        100.0,
        0.15,
        Flight {
            base_speed_mps: 100.0,
            extra_speed_mps: 25.0,
            time_for_max_speed_s: 1.0,
            gravity_mps2: 9.8,
            lifetime_s: 10.0,
            launch: None,
        },
    );

    fn at(dx: f32, dy: f32) -> Position {
        Position {
            x: FROM.x + dx,
            y: FROM.y + dy,
            ..FROM
        }
    }

    #[test]
    fn a_projectile_meets_the_first_body_on_its_line() {
        let bodies = [
            (1, at(0.0, 15.0), BODY),
            (2, at(0.3, 8.0), BODY),
            (3, at(3.0, 5.0), BODY),
            (4, at(0.0, -5.0), BODY),
        ];
        assert_eq!(
            first_on_line(&BOLT, FROM, NORTH, &bodies).map(|(mob, _)| mob),
            Some(2),
            "the nearer one on the line; not the one aside nor behind"
        );
        let east = [(7, at(10.0, 0.0), BODY)];
        let yaw_east = AimLine {
            yaw: yaw_toward(FROM, at(10.0, 0.0)),
            pitch: 0.0,
        };
        assert_eq!(
            first_on_line(&BOLT, FROM, yaw_east, &east).map(|(mob, _)| mob),
            Some(7),
            "the yaw convention of yaw_toward"
        );
    }

    #[test]
    fn a_bolt_in_the_top_of_a_body_is_a_head_shot() {
        // The bolt's line leaves 0.9 m over the shooter's feet and stays level: on a body whose
        // feet are 0.72 m lower it passes in the top 0.27 m; on a level body, at its middle.
        let low = Position {
            z: FROM.z - 0.72,
            ..at(0.0, 20.0)
        };
        let head = [(1, low, BODY)];
        assert_eq!(
            first_on_line(&BOLT, FROM, NORTH, &head).map(|(mob, _)| mob),
            Some(1)
        );
        assert!(meets_head(&BOLT, (FROM, NORTH), 1, &head));
        let level = [(1, at(0.0, 20.0), BODY)];
        assert!(!meets_head(&BOLT, (FROM, NORTH), 1, &level));
        assert!(!meets_head(&BOLT, (FROM, NORTH), 2, &head), "no such mob");
    }

    /// Retail: 4,562 of 4,563 head shots on creatures named a volume of `m_isHeadshot`.
    #[test]
    fn a_head_shot_is_a_shot_on_the_head_of_the_creature() {
        use std::sync::Arc;

        use nw_content::creature_animations::{HitVolume, VolumeForm};

        use crate::combat::test_support::TEST_MOB;
        use crate::mob_ai::test_support::test_ai_data;

        // a creature that holds its head low, as a boar
        const HEAD_MM: i32 = 900;
        const BACK_MM: i32 = 1_700;
        let ball = |name: &str, height_mm: i32, headshot: bool| HitVolume {
            name: name.to_owned(),
            from_mm: [0, 0, height_mm],
            to_mm: [0, 0, height_mm],
            radius_mm: 200,
            form: VolumeForm::Round,
            headshot,
            legshot: false,
        };
        let mob = crate::mobs::mob_entity(0);
        let mut world = super::super::mob_shot::tests::range_with(test_ai_data());
        let (place, _) = world.mobs.places(mob).expect("a mob");
        let shot_at = |world: &SimWorld, height_mm: i32| {
            let from = Position {
                y: place.y - 10.0,
                z: place.z + height_mm as f32 / 1_000.0 - PLAYER_CAPSULE.height_m * HALF,
                ..place
            };
            world
                .met_part((&BOLT, (from, NORTH)), mob, 0)
                .map(|(headshot, met)| (headshot, met.map(|volume| volume.index)))
        };
        assert_eq!(shot_at(&world, HEAD_MM), None, "no volumes known");
        world.mobs.set_bodies(Arc::new(
            crate::mobs::MobBodies::default().with_hit_volumes(crate::mobs::ByLook::new(
                [],
                [(
                    nw_formats::objectstream::lowercase_crc32(TEST_MOB),
                    Arc::from([ball("Back", BACK_MM, false), ball("Head", HEAD_MM, true)]),
                )],
            )),
        ));
        assert_eq!(shot_at(&world, HEAD_MM), Some((true, Some(1))));
        assert_eq!(
            shot_at(&world, BACK_MM),
            Some((false, Some(0))),
            "its top is its back"
        );
    }

    #[test]
    fn gravity_starts_after_the_drop_distance_of_the_row() {
        let height = |shot: &Shot, along_m| point_along(shot, muzzle_of(FROM), NORTH, along_m).z;
        let flat = ARROW.with_drop_after(20.0);
        let muzzle_m = muzzle_of(FROM).z;
        assert_eq!(height(&flat, 15.0), muzzle_m, "level up to there");
        assert!(height(&ARROW, 15.0) < muzzle_m);
        assert!(height(&flat, 40.0) < muzzle_m, "then it falls");
        assert!(height(&flat, 40.0) > height(&ARROW, 40.0));
    }

    #[test]
    fn a_projectile_flies_until_its_lifetime_ends() {
        // 0.5 s of the bolt: 50 m plus 3.125 m of its gained speed.
        let (_, time_s) =
            first_on_line(&BOLT, FROM, NORTH, &[(1, at(0.0, 40.0), BODY)]).expect("in reach");
        // 100 t + 12.5 t^2 = 40: t = 0.382 s.
        assert!((time_s - 0.382).abs() < 0.002, "{time_s}");
        assert_eq!(
            first_on_line(&BOLT, FROM, NORTH, &[(1, at(0.0, 54.0), BODY)]),
            None,
            "beyond its flight"
        );
    }

    #[test]
    fn a_falling_projectile_passes_under_a_high_body() {
        // An arrow at 80 m flies about 0.73 s and falls about 2.6 m: aimed level it passes under
        // a level body, aimed up by 2.6 m over 80 m it meets it.
        let up = AimLine {
            yaw: 0.0,
            pitch: -(2.6_f32 / 80.0).atan(),
        };
        let level = [(1, at(0.0, 80.0), BODY)];
        assert_eq!(first_on_line(&ARROW, FROM, NORTH, &level), None);
        assert!(first_on_line(&ARROW, FROM, up, &level).is_some());
        let high = [(
            1,
            Position {
                z: FROM.z + PLAYER_CAPSULE.height_m + BODY.radius_m,
                ..at(0.0, 80.0)
            },
            BODY,
        )];
        let below = [(
            1,
            Position {
                z: FROM.z - 3.0,
                ..at(0.0, 80.0)
            },
            BODY,
        )];
        assert_eq!(first_on_line(&ARROW, FROM, up, &high), None);
        assert!(
            first_on_line(&ARROW, FROM, NORTH, &below).is_some(),
            "it fell to the body"
        );
        let bolt_below = [(
            1,
            Position {
                z: FROM.z - 3.0,
                ..at(0.0, 40.0)
            },
            BODY,
        )];
        assert_eq!(
            first_on_line(&BOLT, FROM, NORTH, &bolt_below),
            None,
            "a bolt does not fall"
        );
    }

    #[test]
    fn a_shot_flies_to_the_point_under_the_crosshair() {
        // A mob 8 m ahead whose middle is 0.9 m beside the shooter's own line of the camera's
        // yaw (the camera stands over the shoulder): the camera's angles from the shooter's
        // place pass beside it, the line to the aim point on it meets it.
        const DOWN: f32 = 0.1;
        let mob = at(0.9, 8.0);
        let bodies = [(1, mob, BODY)];
        let point = Position {
            z: mob.z + BODY.height_m * HALF,
            ..mob
        };
        let camera = AimLine::of(FROM, None, Some(0.0), Some(DOWN)).expect("angles");
        assert_eq!(first_on_line(&BOLT, FROM, camera, &bodies), None);
        let aimed = AimLine::of(FROM, Some(point), Some(0.0), Some(DOWN)).expect("point");
        assert!(first_on_line(&BOLT, FROM, aimed, &bodies).is_some());
        assert_eq!(AimLine::of(FROM, None, None, Some(DOWN)), None);
        assert_eq!(
            AimLine::of(FROM, Some(FROM), Some(0.0), Some(DOWN)),
            Some(camera)
        );
    }

    /// How far north of [`FROM`] the test wall stands, m.
    const WALL_M: f32 = 10.0;
    /// The level entity of the test wall: the capital id of the OPR Vertical outer perimeter
    /// (the retail 2720 target).
    const PERIMETER: u64 = 0xd266_7a56_6f02_2663;

    /// A flat level with one wall across the north at [`WALL_M`], a solid of [`PERIMETER`].
    struct WallGround;

    impl nw_sim_core::Ground for WallGround {
        fn height_at(&self, _x: f32, _y: f32) -> Option<f32> {
            Some(0.0)
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            let wall = FROM.y + WALL_M;
            let rise = to.y - from.y;
            if rise.abs() <= f32::EPSILON || (from.y - wall) * (to.y - wall) > 0.0 {
                return None;
            }
            let share = (wall - from.y) / rise;
            let at = Position {
                x: from.x + (to.x - from.x) * share,
                y: wall,
                z: from.z + (to.z - from.z) * share,
            };
            Some((at, Some(PERIMETER)))
        }
    }

    /// A world on the level of `ground`.
    fn world_on(ground: impl nw_sim_core::Ground + Send + Sync + 'static) -> SimWorld {
        use std::sync::Arc;

        use super::super::tests::{MANY, MAX_PLAYERS, settings, slot};
        use crate::combat::tests::test_combat;
        use crate::login::WorldIds;

        SimWorld::new(
            settings(MANY, MAX_PLAYERS),
            WorldIds::random(0).expect("ids"),
            Arc::new(ground),
            slot("sim-a"),
            test_combat(),
            Arc::default(),
        )
    }

    /// A world on the level of [`WallGround`].
    fn wall_world() -> SimWorld {
        world_on(WallGround)
    }

    /// A level whose floor at the height it holds is a solid (as a floor of the level's
    /// collision), with nothing over it.
    pub(in crate::world) struct SolidFloor(pub(in crate::world) f32);

    impl nw_sim_core::Ground for SolidFloor {
        fn height_at(&self, _x: f32, _y: f32) -> Option<f32> {
            Some(self.0)
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            let fall = from.z - to.z;
            if fall <= f32::EPSILON || from.z < self.0 || to.z > self.0 {
                return None;
            }
            let share = (from.z - self.0) / fall;
            let at = Position {
                x: from.x + (to.x - from.x) * share,
                y: from.y + (to.y - from.y) * share,
                z: self.0,
            };
            Some((at, None))
        }
    }

    /// A floor at height 0 with a wall across the north at [`WALL_M`] / 2 up to `top_m`.
    struct LowWall {
        top_m: f32,
    }

    impl nw_sim_core::Ground for LowWall {
        fn height_at(&self, _x: f32, _y: f32) -> Option<f32> {
            Some(0.0)
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            let wall = FROM.y + WALL_M / 2.0;
            let share = (wall - from.y) / (to.y - from.y);
            let met = Position {
                x: from.x + (to.x - from.x) * share,
                y: wall,
                z: from.z + (to.z - from.z) * share,
            };
            ((0.0..=1.0).contains(&share) && met.z <= self.top_m)
                .then_some((met, Some(PERIMETER)))
                .or_else(|| SolidFloor(0.0).first_solid(from, to))
        }
    }

    /// A thrown spell as its row and its prefab have it: speed (m/s), fall (m/s²), the metres
    /// before the fall, the height it leaves over the feet and its launch pitch (degrees up).
    type Throw = (&'static str, f32, f32, f32, f32, f32);
    /// The throws that reach a body 10 m away at a flat aim.
    const THROWS: [Throw; 6] = [
        ("sticky bomb", 20.0, 18.0, 0.0, 1.75, 10.0),
        ("mortar charge", 30.0, 30.0, 5.0, 0.9, 0.0),
        ("fire grenade", 25.0, 13.0, 0.0, 0.9, 0.0),
        ("splitting grenade", 25.0, 13.0, 2.0, 0.9, 0.0),
        ("fireball", 40.0, 15.0, 2.0, 1.6, 0.0),
        ("thrown torch", 20.0, 5.0, 2.0, 1.6, 0.0),
    ];

    /// Where `throw` ends on `ground` at a flat aim with a body 10 m north of the thrower.
    fn thrown(ground: impl nw_sim_core::Ground + Send + Sync + 'static, throw: Throw) -> ShotEnd {
        let (_, base_speed_mps, gravity_mps2, drop_after_m, height_m, pitch_deg) = throw;
        let shot = Shot::projectile(
            50.0,
            0.33,
            Flight {
                base_speed_mps,
                extra_speed_mps: 0.0,
                time_for_max_speed_s: 0.0,
                gravity_mps2,
                lifetime_s: 10.0,
                launch: None,
            },
        )
        .with_drop_after(drop_after_m);
        let feet = Position { z: 0.0, ..FROM };
        let from = Position {
            z: height_m - PLAYER_CAPSULE.height_m * HALF,
            ..feet
        };
        let aim = AimLine {
            yaw: 0.0,
            pitch: -pitch_deg.to_radians(),
        };
        let body = [(
            1,
            Position {
                y: FROM.y + 10.0,
                ..feet
            },
            BODY,
        )];
        let met = first_on_line(&shot, from, aim, &body);
        assert!(met.is_some(), "{} passes over the body", throw.0);
        world_on(ground).shot_stop(&shot, (from, aim), met, &body)
    }

    #[test]
    fn a_throw_on_a_floor_of_the_level_reaches_the_body_in_line() {
        for throw in THROWS {
            let end = thrown(SolidFloor(0.0), throw);
            assert!(matches!(end, ShotEnd::Body { .. }), "{}: {end:?}", throw.0);
        }
    }

    #[test]
    fn a_wall_stops_a_lob_only_when_the_arc_meets_it() {
        // The sticky bomb passes [`WALL_M`] / 2 about 2 m up, the straight line to its end 1.5 m.
        let under = thrown(LowWall { top_m: 1.8 }, THROWS[0]);
        assert!(matches!(under, ShotEnd::Body { .. }), "{under:?}");
        let in_it = thrown(LowWall { top_m: 2.5 }, THROWS[0]);
        assert!(
            matches!(in_it, ShotEnd::Level { stop, .. } if stop.entity == Some(PERIMETER)),
            "{in_it:?}"
        );
    }

    #[test]
    fn a_wall_of_the_level_stops_a_shot_before_the_body_behind_it() {
        let world = wall_world();
        let behind = [(1, at(0.0, 15.0), BODY)];
        let met = first_on_line(&BOLT, FROM, NORTH, &behind);
        assert!(met.is_some(), "the body is on the bolt's line");
        let ShotEnd::Level { stop, flight_s } = world.shot_stop(&BOLT, (FROM, NORTH), met, &behind)
        else {
            panic!("the wall stops the bolt");
        };
        assert_eq!(stop.entity, Some(PERIMETER));
        assert!((stop.along_m - WALL_M).abs() < 1e-3, "{stop:?}");
        assert!(
            (stop.at.z - (FROM.z + PLAYER_CAPSULE.height_m * HALF)).abs() < 1e-3,
            "the bolt leaves the middle of the shooter's body and stays level: {stop:?}"
        );
        // 100 t + 12.5 t^2 = 10: t = 0.0990 s.
        assert!((flight_s - 0.099).abs() < 0.001, "{flight_s}");
        let before = [(2, at(0.0, 8.0), BODY)];
        let met = first_on_line(&BOLT, FROM, NORTH, &before);
        assert_eq!(
            world.shot_stop(&BOLT, (FROM, NORTH), met, &before),
            ShotEnd::Body {
                target: 2,
                flight_s: met.expect("met").1
            },
            "a body before the wall takes the bolt"
        );
    }

    #[test]
    fn a_shot_that_meets_no_body_ends_on_the_wall_within_its_reach() {
        let world = wall_world();
        assert!(matches!(
            world.shot_stop(&BOLT, (FROM, NORTH), None, &[]),
            ShotEnd::Level { stop, .. } if stop.entity == Some(PERIMETER)
        ));
        let south = AimLine {
            yaw: std::f32::consts::PI,
            pitch: 0.0,
        };
        assert_eq!(
            world.shot_stop(&BOLT, (FROM, south), None, &[]),
            ShotEnd::Free,
            "away from the wall"
        );
        let short = Shot::hit_scan(WALL_M / 2.0);
        assert_eq!(
            world.shot_stop(&short, (FROM, NORTH), None, &[]),
            ShotEnd::Free,
            "the wall is beyond its reach"
        );
    }

    /// The speed and the fall of [`TOSS`].
    const TOSS_SPEED_MPS: f32 = 20.0;
    const TOSS_FALL_MPS2: f32 = 20.0;
    /// The musket's trap toss (`Musket_Trap_Toss_DMG`: 100 m, radius 0.33; 20 m/s, fall
    /// 20 m/s², 4 s).
    const TOSS: Shot = Shot::projectile(
        100.0,
        0.33,
        Flight {
            base_speed_mps: TOSS_SPEED_MPS,
            extra_speed_mps: 0.0,
            time_for_max_speed_s: 0.1,
            gravity_mps2: TOSS_FALL_MPS2,
            lifetime_s: 4.0,
            launch: None,
        },
    );

    /// A falling shot that meets no body and no solid comes down on the terrain under its arc
    /// (live 2026-12-09: two trap tosses over open ground ended nowhere and placed no trap); a
    /// level one that stays over the terrain ends nowhere.
    #[test]
    fn a_falling_shot_that_meets_nothing_ends_on_the_terrain_under_its_arc() {
        let world = wall_world();
        let south = AimLine {
            yaw: std::f32::consts::PI,
            pitch: 0.0,
        };
        let ShotEnd::Level { stop, flight_s } = world.shot_stop(&TOSS, (FROM, south), None, &[])
        else {
            panic!("the toss lands");
        };
        assert_eq!(stop.entity, None, "on the terrain: {stop:?}");
        assert!(stop.at.z.abs() < 0.01, "at the terrain's height: {stop:?}");
        let fall_s = (2.0 * muzzle_of(FROM).z / TOSS_FALL_MPS2).sqrt();
        assert!((flight_s - fall_s).abs() < 0.01, "{flight_s} s");
        assert!(
            (stop.along_m - TOSS_SPEED_MPS * fall_s).abs() < 0.1,
            "{stop:?}"
        );
        assert_eq!(
            world.shot_stop(&BOLT, (FROM, south), None, &[]),
            ShotEnd::Free,
            "the bolt does not fall"
        );
    }

    #[test]
    fn a_falling_shot_reaches_the_place_of_its_flight_and_its_time() {
        // The arrow at 80 m: 0.73 s and a fall of about 2.6 m.
        let muzzle = muzzle_of(FROM);
        let end = point_along(&ARROW, muzzle, NORTH, 80.0);
        assert!((end.y - (FROM.y + 80.0)).abs() < 1e-3, "{end:?}");
        assert!((muzzle.z - end.z - 2.6).abs() < 0.1, "{end:?}");
        assert!((flight_time_to(&ARROW, 80.0) - 0.73).abs() < 0.01);
        assert_eq!(flight_time_to(&Shot::hit_scan(14.0), 10.0), 0.0);
        assert_eq!(
            flight_time_to(&BOLT, 1_000.0),
            0.5,
            "a flight that does not get there ends with its lifetime"
        );
    }

    #[test]
    fn a_shot_on_the_level_with_nothing_to_show_flies_nowhere() {
        let mut world = wall_world();
        let attacker = super::super::tests::connection(1);
        let stop = LevelStop {
            at: at(0.0, WALL_M),
            along_m: WALL_M,
            entity: Some(PERIMETER),
        };
        world.launch_to_level(
            &attacker,
            (BOLT, ShotHit::plain("Test_Row")),
            (stop, None),
            0.1,
            0,
        );
        assert!(world.projectile_flights.is_empty(), "no entity, no splash");
        world.launch_to_level(
            &attacker,
            (BOLT.with_splash(3.0), ShotHit::plain("Test_Row")),
            (stop, None),
            0.1,
            0,
        );
        assert_eq!(world.projectile_flights.len(), 1, "its splash lands");
        assert!(
            world
                .projectile_flights_due(MS_PER_SECOND as u64)
                .is_empty(),
            "no body stands in the splash"
        );
        assert!(world.projectile_flights.is_empty());
    }

    /// The boar of the live 2026-11-19 shots (mob 17179883780 at 17:35:59, the server's default
    /// body).
    const LIVE_BOAR: (u64, Position, Capsule) = (
        17_179_883_780,
        Position {
            x: 7_316.661_6,
            y: 3_117.923_3,
            z: 45.786_087,
        },
        crate::mobs::DEFAULT_MOB_CAPSULE,
    );

    /// The aim of a live input: the camera's look and point, no lock, no aim point.
    fn live_aim(yaw: f32, pitch: f32, camera: Position) -> Aim {
        Aim {
            facing: Some(yaw),
            pitch: Some(pitch),
            lock_target: None,
            point: None,
            camera: Some(camera),
        }
    }

    #[test]
    fn a_shot_at_the_boar_under_the_crosshair_meets_it() {
        // Live 2026-11-19 17:35:43.74 (input 5467 of player 183, `BowAttack1`): the camera
        // 2.6 m over the feet looked 0.057 rad down at the boar 30 m away, 0.14 m beside its
        // middle and 0.05 m over its feet. Along the camera's angles from the middle of the body
        // the arrow passed 1.4 m under its feet and met nothing (`end=Free`).
        let world = wall_world();
        let body = Position {
            x: 7_302.975,
            y: 3_096.334_2,
            z: 44.907_288,
        };
        let camera = Position {
            x: 7_301.08,
            y: 3_092.295,
            z: 47.539_474,
        };
        let (yaw, pitch) = (-0.550_917_3, 0.056_706_02);
        let boar = [LIVE_BOAR];
        assert_eq!(
            first_on_line(&ARROW, body, AimLine { yaw, pitch }, &boar),
            None,
            "the camera's angles from the body pass under the boar"
        );
        let aim = world
            .shot_aim(&ARROW, (body, live_aim(yaw, pitch, camera)), &boar)
            .expect("aim");
        let met = first_on_line(&ARROW, body, aim, &boar);
        assert_eq!(met.map(|(mob, _)| mob), Some(LIVE_BOAR.0), "{aim:?}");
        assert!(matches!(
            world.shot_stop(&ARROW, (body, aim), met, &boar),
            ShotEnd::Body { target, .. } if target == LIVE_BOAR.0
        ));
        // 17:35:57.17: the look 1 m over the boar's feet; that shot met it before and still does.
        let body = Position {
            x: 7_302.792_5,
            y: 3_096.244_4,
            z: 44.914_318,
        };
        let camera = Position {
            x: 7_302.531,
            y: 3_094.860_8,
            z: 46.599_518,
        };
        let aim = world
            .shot_aim(
                &ARROW,
                (body, live_aim(-0.549_958_2, -0.006_171_383, camera)),
                &boar,
            )
            .expect("aim");
        assert_eq!(
            first_on_line(&ARROW, body, aim, &boar).map(|(mob, _)| mob),
            Some(LIVE_BOAR.0)
        );
    }

    #[test]
    fn the_crosshair_meets_the_first_body_or_solid_ahead_of_the_shooter() {
        let world = wall_world();
        // The camera 4 m behind and 1.7 m over the shooter's feet, looking level north.
        let camera = Position {
            z: FROM.z + 1.7,
            ..at(0.0, -4.0)
        };
        let look = NORTH;
        let ahead = (1, at(0.0, 6.0), BODY);
        let point = world.crosshair_point(&ARROW, FROM, (camera, look), &[ahead]);
        assert!((point.y - (FROM.y + 6.0)).abs() < 1e-3, "{point:?}");
        assert!((point.z - camera.z).abs() < 1e-3, "on the look: {point:?}");
        let behind = (2, at(0.0, -2.0), BODY);
        let point = world.crosshair_point(&ARROW, FROM, (camera, look), &[behind]);
        assert!(
            (point.y - (FROM.y + WALL_M)).abs() < 1e-3,
            "a body between the camera and the shooter is not under the crosshair; the wall is: \
             {point:?}"
        );
        let beyond = (3, at(0.0, WALL_M + 5.0), BODY);
        let point = world.crosshair_point(&ARROW, FROM, (camera, look), &[beyond]);
        assert!(
            (point.y - (FROM.y + WALL_M)).abs() < 1e-3,
            "the wall first: {point:?}"
        );
        let south = AimLine {
            yaw: std::f32::consts::PI,
            pitch: 0.0,
        };
        let camera = Position {
            z: FROM.z + 1.7,
            ..at(0.0, 4.0)
        };
        let point = world.crosshair_point(&BOLT, FROM, (camera, south), &[]);
        assert!(
            (point.y - (FROM.y - BOLT.range_m)).abs() < 1e-3,
            "nothing under it: the end of the range from the shooter: {point:?}"
        );
    }

    /// A shot that leaves from the character (the musket's Sticky Bomb, `Musket/StickyBomb`:
    /// 0.4 m right, 0.1 m ahead, 1.75 m up, 10 degrees) starts at that offset, turned with the
    /// aim's yaw, and climbs 10 degrees above its line. Retail (18 throws): it spawned 0.40 m
    /// right, 0.11 m ahead and 1.73 m up, 9.5 degrees above the look. A shot without a launch
    /// keeps the shooter's place and its line.
    #[test]
    fn a_shot_from_the_character_leaves_its_offset_and_climbs_its_pitch() {
        const RIGHT_M: f32 = 0.4;
        const AHEAD_M: f32 = 0.1;
        const UP_M: f32 = 1.75;
        const PITCH_DEG: f32 = 10.0;
        const FACING_WEST: f32 = std::f32::consts::FRAC_PI_2;
        let bomb = Shot::projectile(
            ARROW.range_m,
            ARROW.radius_m,
            Flight {
                launch: Some(ShotLaunch {
                    offset_m: [RIGHT_M, AHEAD_M, UP_M],
                    pitch_deg: PITCH_DEG,
                }),
                ..ARROW.flight.expect("a flight")
            },
        );
        let world = wall_world();
        let camera = Position {
            z: FROM.z + 1.7,
            ..at(4.0, 0.0)
        };
        let west = Aim {
            camera: None,
            ..live_aim(FACING_WEST, 0.0, camera)
        };
        let (place, line) = world.launch_aim(&bomb, (FROM, west), &[]).expect("a line");
        let muzzle = muzzle_of(place);
        // West: ahead is -x and right is +y.
        assert!((muzzle.x - (FROM.x - AHEAD_M)).abs() < 1e-4, "{muzzle:?}");
        assert!((muzzle.y - (FROM.y + RIGHT_M)).abs() < 1e-4, "{muzzle:?}");
        assert!((muzzle.z - (FROM.z + UP_M)).abs() < 1e-4, "{muzzle:?}");
        assert!(
            (line.pitch + PITCH_DEG.to_radians()).abs() < 1e-4,
            "{line:?}"
        );
        assert_eq!(
            world.launch_aim(&ARROW, (FROM, west), &[]),
            world
                .shot_aim(&ARROW, (FROM, west), &[])
                .map(|line| (FROM, line))
        );
    }

    #[test]
    fn an_aim_without_a_camera_or_with_a_lock_keeps_its_line() {
        let world = wall_world();
        let camera = Position {
            z: FROM.z + 1.7,
            ..at(0.0, -4.0)
        };
        let bodies = [(1, at(0.0, 6.0), BODY)];
        let angles = Aim {
            camera: None,
            ..live_aim(0.0, 0.1, camera)
        };
        assert_eq!(
            world.shot_aim(&ARROW, (FROM, angles), &bodies),
            Some(AimLine {
                yaw: 0.0,
                pitch: 0.1
            })
        );
        let locked = Aim {
            lock_target: Some(1),
            ..live_aim(1.0, 0.1, camera)
        };
        assert_eq!(
            world.shot_aim(&ARROW, (FROM, locked), &bodies),
            Some(AimLine {
                yaw: 0.0,
                pitch: 0.1
            }),
            "toward the lock with the camera's pitch"
        );
        let pointed = Aim {
            point: Some(at(3.0, 6.0)),
            ..live_aim(0.0, 0.1, camera)
        };
        let line = world
            .shot_aim(&ARROW, (FROM, pointed), &bodies)
            .expect("aim");
        assert!(
            (line.yaw - yaw_toward(FROM, at(3.0, 6.0))).abs() < 1e-6,
            "the input's aim point first"
        );
        assert_eq!(
            world.shot_aim(&ARROW, (FROM, Aim::default()), &bodies),
            None
        );
    }

    /// The life staff's light orb (`Spell_LifeStaff_Light_Projectile_Heal`, build 25810808:
    /// 50 m, radius 0.15; 100 m/s, 25 more at once, no gravity, 0.5 s).
    const LIGHT_ORB: Shot = Shot::projectile(
        50.0,
        0.15,
        Flight {
            base_speed_mps: 100.0,
            extra_speed_mps: 25.0,
            time_for_max_speed_s: 0.0,
            gravity_mps2: 0.0,
            lifetime_s: 0.5,
            launch: None,
        },
    );

    /// The floor of the live 2026-12-08 light casts: the caster and the mob stood on it.
    const LIVE_FLOOR_Z: f32 = 42.568_59;

    /// The mob of the live 2026-12-08 light casts (mob 17179883464, the server's default body),
    /// 14.66 m from the caster.
    const LIVE_STAFF_MOB: (u64, Position, Capsule) = (
        17_179_883_464,
        Position {
            x: 6_811.835_4,
            y: 2_293.874_8,
            z: LIVE_FLOOR_Z,
        },
        crate::mobs::DEFAULT_MOB_CAPSULE,
    );

    #[test]
    fn a_life_staff_orb_with_the_crosshair_on_a_mob_s_feet_meets_the_mob() {
        // Live 2026-12-08 16:45:31.66 (input 3370 of the caster, a light cast of the life staff,
        // no aim point): the camera 2.52 m over the feet and 6.94 m behind looked 0.119 rad down
        // at the mob 14.66 m away. Along the camera's angles from the middle of the body the orb
        // met the floor 8.3 m ahead; nine casts at 0.090 to 0.119 rad hurt nothing.
        let world = world_on(SolidFloor(LIVE_FLOOR_Z));
        let body = Position {
            x: 6_825.720_7,
            y: 2_298.588_4,
            z: LIVE_FLOOR_Z,
        };
        let camera = Position {
            x: 6_832.04,
            y: 2_301.500_2,
            z: 45.088_882,
        };
        let (yaw, pitch) = (1.932_514_4, 0.119_281_71);
        let mob = [LIVE_STAFF_MOB];
        let angles = AimLine { yaw, pitch };
        let ShotEnd::Level { stop, .. } = world.shot_stop(
            &LIGHT_ORB,
            (body, angles),
            first_on_line(&LIGHT_ORB, body, angles, &mob),
            &mob,
        ) else {
            panic!("the camera's angles from the body meet the floor");
        };
        let floor_m = PLAYER_CAPSULE.height_m * HALF / pitch.tan();
        assert!((stop.along_m - floor_m).abs() < 0.01, "{stop:?}");
        let aim = world
            .shot_aim(&LIGHT_ORB, (body, live_aim(yaw, pitch, camera)), &mob)
            .expect("aim");
        let met = first_on_line(&LIGHT_ORB, body, aim, &mob);
        assert_eq!(met.map(|(mob, _)| mob), Some(LIVE_STAFF_MOB.0), "{aim:?}");
        assert!(
            matches!(
                world.shot_stop(&LIGHT_ORB, (body, aim), met, &mob),
                ShotEnd::Body { target, .. } if target == LIVE_STAFF_MOB.0
            ),
            "the orb touches the mob before the floor under the crosshair: {aim:?}"
        );
    }

    #[test]
    fn the_crosshair_stops_on_the_terrain() {
        // A level of terrain only, 1 m under the shooter's feet: a look 0.2 rad down from a
        // camera 2 m over the feet meets it, not the end of the range under it.
        const LOOK_DOWN: f32 = 0.2;
        let world = world_on(nw_sim_core::test_support::FlatGround(FROM.z - 1.0));
        let camera = Position {
            z: FROM.z + 2.0,
            ..at(0.0, -4.0)
        };
        let look = AimLine {
            yaw: 0.0,
            pitch: LOOK_DOWN,
        };
        let point = world.crosshair_point(&BOLT, FROM, (camera, look), &[]);
        assert!((point.z - (FROM.z - 1.0)).abs() < 0.01, "{point:?}");
        let along_m = 3.0 / LOOK_DOWN.tan();
        assert!((point.y - (camera.y + along_m)).abs() < 0.05, "{point:?}");
    }

    #[test]
    fn a_hit_scan_is_there_at_once_within_its_range() {
        // The blunderbuss's spread (`BlunderbussPrimaryFire_Spread`: hit scan, 14 m).
        let spread = Shot::hit_scan(14.0);
        assert_eq!(
            first_on_line(&spread, FROM, NORTH, &[(1, at(0.0, 10.0), BODY)]),
            Some((1, 0.0))
        );
        assert_eq!(
            first_on_line(&spread, FROM, NORTH, &[(1, at(0.0, 15.0), BODY)]),
            None
        );
    }
}
