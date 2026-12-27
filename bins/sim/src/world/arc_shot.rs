// SPDX-License-Identifier: AGPL-3.0-or-later
//! A shot that leaves a thing of the level at its own speed and falls until it meets the level:
//! the ball of a wall cannon ([`super::gathering::wall_cannon`]) and the shot of a mob's launcher
//! ([`super::launchers`]). Observed: each sends the spawner's 2900, then the shot's card.

use nw_bus::ConnectionRef;
use nw_content::war_forts::FacetRule;
use nw_messages::facet::FacetHeader;
use nw_messages::{BundleMember, CombatEffectMsg, Rotation, ServerMessage};
use nw_sim_core::{Ground, Position};

use super::projectile::terrain_entry_along;
use super::shot_entity::ProjectileSpawn;
use super::{Body, Player, SimWorld, send_now};

const MS_PER_SECOND: f32 = 1_000.0;
/// The step in which a shot's way is followed, s: one tick.
const FLIGHT_STEP_S: f32 = 1.0 / 30.0;

/// How a shot flies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ArcFlight {
    pub(super) muzzle: Position,
    /// m/s.
    pub(super) velocity: [f32; 3],
    /// m/s².
    pub(super) fall_mps2: f32,
    /// How long it flies when it hits nothing.
    pub(super) flying_ms: u64,
}

/// Where a shot hits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ArcHit {
    /// When, s from the shot.
    pub(super) after_s: f32,
    pub(super) at: Position,
    /// The way it flies then (Observed: `canonfire_marked` 131.881 s, 10.3 degrees down).
    pub(super) turn: Rotation,
}

/// A shot on its way.
#[derive(Debug, Clone, Copy)]
pub(super) struct FlyingShot {
    /// The slot key of its entity.
    pub(super) entity: u64,
    /// When its impact goes out.
    pub(super) lands_ms: u64,
    pub(super) hit: ArcHit,
}

/// What shoots.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shooter {
    /// Its facet entity, which is its level entity too.
    pub(super) facet: u64,
    /// The rule for the target of its spawner's 2900.
    pub(super) spawner: FacetRule,
    /// How much later than its flight a shot's impact goes out.
    pub(super) impact_late_ms: u64,
}

/// The first solid of `ground` on the line that is no body of level entity `shooter`.
fn first_other_solid(
    ground: &dyn Ground,
    shooter: u64,
    (mut from, to): (Position, Position),
) -> Option<Position> {
    /// How far behind a surface the line goes on, m.
    const PAST_M: f32 = 0.01;
    loop {
        let (at, entity) = ground.first_solid(from, to)?;
        if entity != Some(shooter) {
            return Some(at);
        }
        let way = [to.x - at.x, to.y - at.y, to.z - at.z];
        let left_m = way.iter().map(|part| part * part).sum::<f32>().sqrt();
        if left_m <= PAST_M {
            return None;
        }
        let share = PAST_M / left_m;
        from = Position {
            x: at.x + way[0] * share,
            y: at.y + way[1] * share,
            z: at.z + way[2] * share,
        };
    }
}

impl ArcFlight {
    /// Where it is `after_s` seconds after the shot.
    pub(super) fn place(&self, after_s: f32) -> Position {
        let [east, north, up] = self.velocity;
        Position {
            x: self.muzzle.x + east * after_s,
            y: self.muzzle.y + north * after_s,
            z: self.muzzle.z + (up - self.fall_mps2 * after_s / 2.0) * after_s,
        }
    }

    /// Its turn `after_s` seconds after the shot, along its flight.
    fn turn(&self, after_s: f32) -> Rotation {
        let [east, north, up] = self.velocity;
        let falls = up - self.fall_mps2 * after_s;
        let (yaw, pitch) = (
            (-east).atan2(north) / 2.0,
            falls.atan2(east.hypot(north)) / 2.0,
        );
        Rotation::of_quaternion([
            yaw.cos() * pitch.sin(),
            yaw.sin() * pitch.sin(),
            yaw.sin() * pitch.cos(),
            yaw.cos() * pitch.cos(),
        ])
    }

    /// Where it hits the terrain or a solid of `ground`; `None` when its flight ends before.
    /// Observed: the four retail balls of the wall cannons hit the terrain, behind the wall.
    ///
    /// It passes the bodies of its own `shooter`: a cannon's muzzle is in one of them, and those
    /// balls went 1 to 5 m past the next one, the wall's.
    pub(super) fn hit(&self, shooter: u64, ground: &dyn Ground) -> Option<ArcHit> {
        let [east, north, _] = self.velocity;
        let speed_mps = east.hypot(north);
        let end_s = self.flying_ms as f32 / MS_PER_SECOND;
        let terrain = terrain_entry_along(ground, end_s * speed_mps, |along_m| {
            self.place(along_m / speed_mps)
        })
        .map(|along_m| along_m / speed_mps);
        let end_s = terrain.unwrap_or(end_s);
        let mut from_s = 0.0;
        while from_s < end_s {
            let to_s = (from_s + FLIGHT_STEP_S).min(end_s);
            let from = self.place(from_s);
            if let Some(at) = first_other_solid(ground, shooter, (from, self.place(to_s))) {
                return Some(self.hit_at(from_s + from.horizontal_distance(at) / speed_mps, at));
            }
            from_s = to_s;
        }
        terrain.map(|after_s| self.hit_at(after_s, self.place(after_s)))
    }

    /// Its hit at `at`, `after_s` seconds after the shot.
    pub(super) fn hit_at(&self, after_s: f32, at: Position) -> ArcHit {
        ArcHit {
            after_s,
            at,
            turn: self.turn(after_s),
        }
    }
}

impl SimWorld {
    /// `shooter` shoots `spawn`, which falls at `fall_mps2`, at `now_ms`: its spawner's 2900 to
    /// the players near it, and the shot's entity with the ownership `ownership`. `None` for a
    /// shot that meets nothing.
    pub(super) fn shoot_arc(
        &mut self,
        shooter: Shooter,
        (spawn, ownership): (ProjectileSpawn, Option<BundleMember>),
        fall_mps2: f32,
        now_ms: u64,
    ) -> Option<FlyingShot> {
        let shot = ServerMessage::CombatEffect(CombatEffectMsg::ProjectileServerSpawn {
            header: FacetHeader {
                target: shooter.spawner.target(shooter.facet),
                entity: shooter.facet,
            },
        });
        for connection in self.connections_near(spawn.muzzle) {
            send_now(
                &mut self.combat_messages,
                &connection,
                std::slice::from_ref(&shot),
            );
        }
        let flight = ArcFlight {
            muzzle: spawn.muzzle,
            velocity: spawn.state.velocity?,
            fall_mps2,
            flying_ms: spawn.flying_ms,
        };
        let (entity, _) =
            self.spawn_projectile_with(spawn, |_| ownership.into_iter().collect(), now_ms)?;
        let hit = flight.hit(shooter.facet, self.ground.as_ref())?;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a flight of seconds"
        )]
        let flight_ms = (hit.after_s * MS_PER_SECOND) as u64;
        Some(FlyingShot {
            entity,
            lands_ms: now_ms.saturating_add(flight_ms + shooter.impact_late_ms),
            hit,
        })
    }

    /// The connections of the players within the interest radius of `at`.
    fn connections_near(&mut self, at: Position) -> Vec<ConnectionRef> {
        let radius_m = self.settings.interest_radius_m;
        self.world
            .query::<(&Body, &Player)>()
            .iter(&self.world)
            .filter(|(body, _)| body.motion.position().horizontal_distance(at) <= radius_m)
            .map(|(_, player)| player.connection.clone())
            .collect()
    }
}
