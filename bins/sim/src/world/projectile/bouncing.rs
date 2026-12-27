// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's spell shot that bounces off the level ([`Bounce`], `m_bounceCountMax` of its
//! ranged attack): the blunderbuss's splitting grenade, and the small grenades that leave it.
//!
//! Observed (retail `8ff763d9bb3b605e`, 49 grenades): the grenade falls once it flew its
//! `m_projectileAccelDelayDist`, on a tick (99 to 100 ms). A surface turns back
//! `perpendicular` of its speed across it and keeps `parallel` of its speed along it, and it
//! falls again from the bounce; each bounce sends its place, velocity and time. It goes off on
//! an enemy's body, at the end of its flight (1.5 s), or when the ability key that cast it is
//! pressed again (no message of its own, only the input). Its small grenades leave from
//! `SecondaryProjectileLaunchZOffset` above the blast, turned by the launch angles from its
//! heading, each toward a point `CastDistance` ahead and between the launch heights high. A
//! small grenade goes through bodies (their pierce records), stays where it lands, and its
//! blast comes from there.

use nw_formats::rigid::{Vec3, add, dot, length, scale, sub};
use nw_sim_core::tick::TICKS_PER_SECOND;

use super::*;

/// Milliseconds per second, for whole ticks.
const MS_PER_S: u64 = 1_000;

/// How far off a surface a bounced shot starts its next way, m, so that it does not meet the
/// same face again.
const CLEAR_OF_SURFACE_M: f32 = 0.01;
/// The step the terrain's slope is read over, m.
const SLOPE_STEP_M: f32 = 0.1;

/// The way of a bouncing shot since it left or since its last bounce.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Arc {
    from: Position,
    velocity: Vec3,
    from_ms: u64,
    /// when it starts to fall
    falls_ms: u64,
    gravity_mps2: f32,
}

impl Arc {
    /// how long it has been falling at `now_ms`, s
    fn fall_s(&self, now_ms: u64) -> f32 {
        seconds(now_ms.saturating_sub(self.falls_ms.max(self.from_ms)))
    }

    fn at(&self, now_ms: u64) -> Position {
        let flown_s = seconds(now_ms.saturating_sub(self.from_ms));
        let fall_s = self.fall_s(now_ms);
        let [east, north, up] = self.velocity;
        Position {
            x: self.from.x + east * flown_s,
            y: self.from.y + north * flown_s,
            z: self.from.z + up * flown_s - HALF * self.gravity_mps2 * fall_s * fall_s,
        }
    }

    fn velocity_at(&self, now_ms: u64) -> Vec3 {
        let [east, north, up] = self.velocity;
        [east, north, up - self.gravity_mps2 * self.fall_s(now_ms)]
    }
}

#[allow(clippy::cast_precision_loss, reason = "a flight of a few seconds")]
fn seconds(ms: u64) -> f32 {
    ms as f32 / MS_PER_SECOND
}

/// When a shot of `speed_mps` starts to fall after it leaves, ms: on the first tick of the 30 Hz
/// clock once it flew `drop_after_m` (whole ticks of 1/30 s, not of the rounded
/// [`TICK_MS`]). Retail `8ff763d9bb3b605e`: 99 to 100 ms for 2 m at 25 m/s.
fn falls_after_ms(drop_after_m: f32, speed_mps: f32) -> u64 {
    let ticks = flight_ms(drop_after_m / speed_mps)
        .saturating_mul(TICKS_PER_SECOND)
        .div_ceil(MS_PER_S);
    ticks.saturating_mul(MS_PER_S) / TICKS_PER_SECOND
}

/// The velocity a shot of `velocity` leaves a surface of outward normal `normal` with.
fn bounced(velocity: Vec3, normal: Vec3, bounce: Bounce) -> Vec3 {
    let across = scale(normal, dot(velocity, normal));
    let along = sub(velocity, across);
    sub(
        scale(along, bounce.parallel),
        scale(across, bounce.perpendicular),
    )
}

/// The line a small grenade leaves along from a blast heading `yaw`: turned `angle_deg` from
/// it, toward a point `distance_m` ahead and `up_m` high, from `z_offset_m` above the blast.
fn split_aim(yaw: f32, angle_deg: f32, (up_m, z_offset_m, distance_m): (f32, f32, f32)) -> AimLine {
    AimLine {
        yaw: yaw + angle_deg.to_radians(),
        // a positive pitch looks down
        pitch: -(up_m - z_offset_m).atan2(distance_m),
    }
}

fn point(at: Position) -> Vec3 {
    [at.x, at.y, at.z]
}

fn between([from, to]: [Position; 2], share: f32) -> Position {
    Position {
        x: from.x + (to.x - from.x) * share,
        y: from.y + (to.y - from.y) * share,
        z: from.z + (to.z - from.z) * share,
    }
}

/// Where a piece of a shot's way met the level.
struct LevelMet {
    /// the share of the piece at which it did
    share: f32,
    at: Position,
    /// the unit normal of the surface, toward the shot
    normal: Vec3,
    entity: Option<u64>,
}

/// What a small grenade is of: it goes through bodies and stays where it lands.
#[derive(Debug, Clone, PartialEq)]
struct Small {
    /// the spell that split into it
    parent: SpellRow,
    /// the bodies it went through
    through: Vec<u64>,
}

/// A bouncing shot in the air or stuck.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::world) struct BouncingShot {
    load: ShotLoad,
    /// its spell and caster: it opens its areas where it goes off
    spell: SpellRow,
    caster: Caster,
    shot: Shot,
    arc: Arc,
    launched_ms: u64,
    /// the end of its flight, when it goes off
    fuse_ms: u64,
    /// how far it has flown
    flown_ms: u64,
    bounce: Option<Bounce>,
    bounces_left: u32,
    /// where it stays once it has no bounce left
    stuck: Option<Position>,
    /// the ability key that cast it: the next press of it sets it off
    key: Option<usize>,
    small: Option<Small>,
}

impl SimWorld {
    /// Throws the bouncing shot `shot` of `spell` of `caster` with `load` from `from` at
    /// `now_ms`, along `velocity`.
    fn throw_bouncing(
        &mut self,
        load: ShotLoad,
        (spell, caster): (SpellRow, Caster),
        shot: Shot,
        (from, velocity): (Position, Vec3),
        small: Option<Small>,
        now_ms: u64,
    ) {
        let Some(flight) = shot.flight else {
            return;
        };
        let falls_after_ms = falls_after_ms(shot.drop_after_m, flight.base_speed_mps);
        if let Some(entity) = load.entity {
            self.shot_entity_falls_after(entity, falls_after_ms);
        }
        let bounce = spell.projectile.and_then(|projectile| projectile.bounce);
        let key = small.is_none().then(|| {
            self.world
                .get::<Player>(caster.entity)
                .and_then(|player| player.ability_key)
        });
        self.bouncing_shots.push(BouncingShot {
            load,
            spell,
            caster,
            shot,
            arc: Arc {
                from,
                velocity,
                from_ms: now_ms,
                falls_ms: now_ms.saturating_add(falls_after_ms),
                gravity_mps2: flight.gravity_mps2,
            },
            launched_ms: now_ms,
            fuse_ms: now_ms.saturating_add(flight_ms(flight.lifetime_s)),
            flown_ms: now_ms,
            bounce,
            bounces_left: bounce.map_or(0, |bounce| bounce.count),
            stuck: None,
            key: key.flatten(),
            small,
        });
    }

    /// Sends the bouncing shot `shot` of `spell` with `load` along `line` at `now_ms`.
    pub(super) fn send_bouncing(
        &mut self,
        load: ShotLoad,
        (spell, caster): (SpellRow, Caster),
        shot: Shot,
        (from, aim): ShotLine,
        now_ms: u64,
    ) {
        let speed_mps = shot.flight.map_or(0.0, |flight| flight.base_speed_mps);
        self.throw_bouncing(
            load,
            (spell, caster),
            shot,
            (muzzle_of(from), velocity(aim, speed_mps)),
            None,
            now_ms,
        );
    }

    /// Flies the bouncing shots on to `now_ms`: their hits on bodies go to `due`; the ones that
    /// went off or landed for good leave.
    pub(super) fn bouncing_shots_fly(
        &mut self,
        mobs: &[(u64, Position, Capsule)],
        now_ms: u64,
        due: &mut Vec<ProjectileFlight>,
    ) {
        for shot in std::mem::take(&mut self.bouncing_shots) {
            if let Some(shot) = self.bouncing_shot_flies(shot, mobs, now_ms, due) {
                self.bouncing_shots.push(shot);
            }
        }
    }

    /// Flies `shot` on to `now_ms`, a tick's piece at a time; `None` once it went off or landed
    /// for good, or its caster left.
    fn bouncing_shot_flies(
        &mut self,
        mut shot: BouncingShot,
        mobs: &[(u64, Position, Capsule)],
        now_ms: u64,
        due: &mut Vec<ProjectileFlight>,
    ) -> Option<BouncingShot> {
        let shooter = self.by_connection.get(&shot.load.attacker).copied()?;
        let end_ms = now_ms.min(shot.fuse_ms);
        while shot.stuck.is_none() && shot.flown_ms < end_ms {
            let next_ms = end_ms.min(shot.flown_ms.saturating_add(TICK_MS));
            let way = [shot.arc.at(shot.flown_ms), shot.arc.at(next_ms)];
            let level = self.level_met(way, shot.shot.radius_m);
            let level_share = level.as_ref().map_or(1.0, |met| met.share);
            let body = self
                .body_met((shooter, &shot), way, mobs, now_ms)
                .filter(|(share, _)| *share <= level_share);
            if let Some((share, struck)) = body {
                due.push(ProjectileFlight {
                    load: ShotLoad {
                        entity: None,
                        ..shot.load.clone()
                    },
                    end: FlightEnd::Struck {
                        target: struck.target,
                        on_head: struck.on_head,
                        volume: struck.volume,
                    },
                    land_ms: now_ms,
                });
                match &mut shot.small {
                    Some(small) => small.through.push(struck.target),
                    None => {
                        self.set_off(shot, between(way, share), now_ms);
                        return None;
                    }
                }
            }
            let Some(met) = level else {
                shot.flown_ms = next_ms;
                continue;
            };
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "a share of a piece of a tick"
            )]
            let met_ms = shot.flown_ms + ((next_ms - shot.flown_ms) as f32 * met.share) as u64;
            let Some(bounce) = shot.bounce.filter(|_| shot.bounces_left > 0) else {
                if let Some(entity) = shot.load.entity {
                    self.shot_entity_on_level(entity, met.entity, met.at, now_ms);
                }
                if shot.small.is_some() {
                    self.open_landed(&shot, met.at, now_ms);
                    return None;
                }
                shot.stuck = Some(met.at);
                continue;
            };
            let out = bounced(shot.arc.velocity_at(met_ms), met.normal, bounce);
            let [x, y, z] = add(point(met.at), scale(met.normal, CLEAR_OF_SURFACE_M));
            shot.arc = Arc {
                from: Position { x, y, z },
                velocity: out,
                from_ms: met_ms,
                falls_ms: met_ms,
                ..shot.arc
            };
            shot.bounces_left -= 1;
            // the loop goes on past a bounce at the start of its piece
            shot.flown_ms = met_ms.max(shot.flown_ms + 1);
            if let Some(entity) = shot.load.entity {
                let since_ms = met_ms.saturating_sub(shot.launched_ms);
                self.shot_entity_bounced(entity, (met.at, out), since_ms);
            }
        }
        if now_ms >= shot.fuse_ms {
            let at = shot.stuck.unwrap_or_else(|| shot.arc.at(shot.fuse_ms));
            self.set_off(shot, at, now_ms);
            return None;
        }
        Some(shot)
    }

    /// `shot` goes off at `at` at `now_ms`: its entity goes, its small grenades leave it, and
    /// its areas open there. A small grenade opens its own blast.
    fn set_off(&mut self, shot: BouncingShot, at: Position, now_ms: u64) {
        if let Some(entity) = shot.load.entity {
            self.end_shot_entity(entity);
        }
        if shot.small.is_some() {
            self.open_landed(&shot, at, now_ms);
            return;
        }
        let [east, north, _] = shot.arc.velocity_at(shot.flown_ms);
        // Yaw 0 faces +y; yaw grows toward -x (see `yaw_toward`).
        let yaw = (-east).atan2(north);
        let mut spell = shot.spell;
        if let Some(launch) = spell.split.take()
            && let Some(small) = spell.secondary.take()
        {
            let caster = (&shot.load.attacker, &shot.caster);
            self.throw_split(caster, (&spell, &small, &launch), (at, yaw), now_ms);
        }
        let end = ShotEnd::Level {
            stop: LevelStop {
                at,
                along_m: 0.0,
                entity: None,
            },
            flight_s: 0.0,
        };
        let aim = AimLine { yaw, pitch: 0.0 };
        self.open_inner_spells(&shot.caster, &spell, (&shot.shot, aim), (end, None), now_ms);
    }

    /// Throws the shots of `launch` of the spell `small` of `parent` from a blast at `at`
    /// heading `yaw`.
    fn throw_split(
        &mut self,
        (attacker, caster): (&ConnectionRef, &Caster),
        (parent, small, launch): (&SpellRow, &SpellRow, &SpellLaunch),
        (at, yaw): (Position, f32),
        now_ms: u64,
    ) {
        let Some((projectile, flight)) = small
            .projectile
            .and_then(|projectile| Some((projectile, projectile.flight?)))
        else {
            return;
        };
        let Some(damage_row) = small.damage_row.as_deref() else {
            return;
        };
        let from = Position {
            z: at.z + launch.z_offset_m,
            ..at
        };
        let heights = launch.min_up_m.iter().zip(&launch.max_up_m);
        for (angle_deg, (min_m, max_m)) in launch.angles_deg.iter().zip(heights) {
            #[allow(clippy::cast_possible_truncation, reason = "a share of 0 to 1")]
            let up_m = min_m + self.dice.fraction() as f32 * (max_m - min_m);
            let lengths = (up_m, launch.z_offset_m, launch.distance_m);
            let aim = split_aim(yaw, *angle_deg, lengths);
            let shot = Shot::projectile(projectile.range_m, projectile.radius_m, flight)
                .with_drop_after(projectile.drop_after_m);
            let hit = ShotHit {
                source: Some(ShotSource::Spell(&small.id)),
                ..ShotHit::plain(damage_row)
            };
            let line = (stance_of(from), aim);
            let entity = self.shot_entity_of(attacker, &shot, &hit, line, now_ms);
            let load = self.load_of(attacker, (shot, hit), entity);
            self.throw_bouncing(
                load,
                (small.clone(), caster.clone()),
                shot,
                (from, velocity(aim, flight.base_speed_mps)),
                Some(Small {
                    parent: parent.clone(),
                    through: Vec::new(),
                }),
                now_ms,
            );
        }
    }

    /// Opens the spell of the small grenade `shot` where it lies, at `at`: its blast comes its
    /// time after.
    fn open_landed(&mut self, shot: &BouncingShot, at: Position, now_ms: u64) {
        let Some(small) = &shot.small else {
            return;
        };
        let heal_base = self.spell_heal_base(shot.caster.entity);
        let area = SpellArea::new(&shot.caster, &shot.spell, at, now_ms, heal_base);
        self.open_spell_area(area.cast_by(&small.parent));
    }

    /// Player `entity` pressed ability key `key`: its bouncing shot that the key cast goes off
    /// where it is.
    pub(in crate::world) fn ability_key_pressed(
        &mut self,
        entity: Entity,
        key: usize,
        now_ms: u64,
    ) {
        let (pressed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.bouncing_shots)
            .into_iter()
            .partition(|shot| shot.caster.entity == entity && shot.key == Some(key));
        self.bouncing_shots = kept;
        for shot in pressed {
            let at = shot.stuck.unwrap_or_else(|| shot.arc.at(shot.flown_ms));
            self.set_off(shot, at, now_ms);
        }
    }

    /// Where the piece `way` of a shot first meets the level: a solid of its structures, or the
    /// terrain.
    fn level_met(&self, way: [Position; 2], radius_m: f32) -> Option<LevelMet> {
        let [from, to] = way;
        let piece_m = from.distance(to);
        if piece_m <= f32::EPSILON {
            return None;
        }
        let solid = self
            .ground
            .first_solid(from, to)
            .map(|(at, entity)| LevelMet {
                share: from.distance(at) / piece_m,
                at,
                normal: self.face_at(at, way, radius_m),
                entity,
            });
        let terrain = terrain_entry_along(&*self.ground, piece_m, |along_m| {
            between(way, along_m / piece_m)
        })
        .map(|along_m| {
            let at = between(way, along_m / piece_m);
            LevelMet {
                share: along_m / piece_m,
                at,
                normal: self.terrain_normal(at),
                entity: None,
            }
        });
        solid
            .into_iter()
            .chain(terrain)
            .min_by(|a, b| a.share.total_cmp(&b.share))
    }

    /// The normal of the face of a solid that the piece `way` met at `at`, turned toward where
    /// it came from.
    fn face_at(&self, at: Position, [from, to]: [Position; 2], radius_m: f32) -> Vec3 {
        let way = sub(point(to), point(from));
        let back = scale(way, -1.0 / length(way));
        let [x, y, z] = add(point(at), scale(back, radius_m));
        let near = Position { x, y, z };
        let mut contacts = Vec::new();
        self.ground
            .capsule_contacts([near, near], radius_m, radius_m, &mut contacts);
        contacts
            .iter()
            .min_by(|a, b| a.gap_m.total_cmp(&b.gap_m))
            .map_or(back, |contact| contact.face)
    }

    fn terrain_normal(&self, at: Position) -> Vec3 {
        let height = |x, y| self.ground.height_at(x, y).unwrap_or(at.z);
        let slope = |ahead: f32, behind: f32| (ahead - behind) / (2.0 * SLOPE_STEP_M);
        let east = slope(
            height(at.x + SLOPE_STEP_M, at.y),
            height(at.x - SLOPE_STEP_M, at.y),
        );
        let north = slope(
            height(at.x, at.y + SLOPE_STEP_M),
            height(at.x, at.y - SLOPE_STEP_M),
        );
        let normal = [-east, -north, 1.0];
        scale(normal, 1.0 / length(normal))
    }

    /// The first body that the piece `way` of `shot` of the player `shooter` meets, with the
    /// share of the piece at which it does; a small grenade meets a body one time.
    fn body_met(
        &mut self,
        (shooter, shot): (Entity, &BouncingShot),
        way: [Position; 2],
        mobs: &[(u64, Position, Capsule)],
        now_ms: u64,
    ) -> Option<(f32, Struck)> {
        let [from, to] = way;
        let radius_m = shot.shot.radius_m;
        let piece_m = from.distance(to);
        let near = mobs
            .iter()
            .copied()
            .filter(|&(mob, at, body)| {
                let parts = self.mobs.hit_volumes(mob).zip(self.mobs.places(mob));
                let reach_m = parts.map_or(body.radius_m, |((volumes, _, size), _)| {
                    self.posed_reach_m(mob, volumes, size)
                });
                self.hit_box_of(mob).is_some()
                    || (at.x - from.x).hypot(at.y - from.y) <= reach_m + radius_m + piece_m
            })
            .collect();
        let through = shot.small.as_ref().map(|small| small.through.as_slice());
        let ends = [point(from), point(to)];
        self.places_met_by(shooter, near)
            .into_iter()
            .filter(|(target, _, _)| through.is_none_or(|through| !through.contains(target)))
            .filter_map(|(target, at, body)| {
                let posed = self
                    .hit_box_of(target)
                    .is_none()
                    .then(|| self.volumes_now(target, now_ms))
                    .flatten();
                let (share, on_head, volume) = if let Some(volumes) = posed {
                    let (volume, share) = first_touched(&volumes, ends, radius_m)?;
                    (share, volume.headshot, Some(volume))
                } else {
                    let capsule = [PlacedVolume::standing(at, body)];
                    let (_, share) = first_touched(&capsule, ends, radius_m)?;
                    let height_m = between(way, share).z - at.z;
                    (share, height_m >= body.height_m * (1.0 - HEAD_SHARE), None)
                };
                Some((
                    share,
                    Struck {
                        along_m: share * piece_m,
                        target,
                        on_head,
                        volume,
                    },
                ))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Retail `8ff763d9bb3b605e`: a grenade's second bounce, off a wall facing -y.
    #[test]
    fn a_bounce_is_the_retail_grenade_bounce() {
        let grenade = Bounce {
            count: 4,
            perpendicular: 0.46,
            parallel: 0.48,
        };
        // its first bounce's velocity after 99 ms of its gravity
        let in_wall = [-5.0, 10.234_375, 1.619_140_6 - 13.0 * 0.099];
        let out = bounced(in_wall, [0.0, -1.0, 0.0], grenade);
        let retail = [-2.40, -4.71, 0.16];
        for (ours, retail) in out.into_iter().zip(retail) {
            assert!((ours - retail).abs() < 0.01, "{out:?}");
        }
    }

    #[test]
    fn the_grenade_starts_to_fall_on_the_tick_after_two_metres() {
        assert_eq!(falls_after_ms(2.0, 25.0), 100);
        assert_eq!(falls_after_ms(0.0, 5.0), 0);
    }

    /// Retail: the small grenades' `tan` of their rise spans 0.08 to 0.48 (launch heights 1 to
    /// 5 m over 10 m, from 0.2 m up).
    #[test]
    fn a_small_grenade_rises_toward_its_launch_height() {
        for (up_m, rise) in [(1.0, 0.08), (5.0, 0.48)] {
            let aim = split_aim(0.0, 120.0, (up_m, 0.2, 10.0));
            let [east, north, up] = velocity(aim, 5.0);
            assert!((up / east.hypot(north) - rise).abs() < 1e-4);
            assert!((length([east, north, up]) - 5.0).abs() < 1e-4);
            assert!((aim.yaw - 120.0_f32.to_radians()).abs() < 1e-6);
        }
    }
}
