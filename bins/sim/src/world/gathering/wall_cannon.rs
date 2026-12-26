// SPDX-License-Identifier: AGPL-3.0-or-later
//! The timeline and the cannonball of the Fire Cannon of a breaking walls vignette
//! ([`NodeLayout::BreakingWallsCannon`]).
//!
//! Observed in every retail use (8 uses of 4 cannons: `canonfire_marked`, `quests-cannon`,
//! `12a_msq_08_destroyrune`, `12a_msq_09_returnregent`, `S8_ledger`), from the card that shows the
//! cannon depleted with its timeline stopped:
//! - 47 to 70 ms: the timeline plays, a state of that member alone;
//! - 2.00 to 2.07 s: the spawner's 2900, and with it or up to two ticks later the ball's card;
//! - the ball's impact state, and with the next message the impact slice's entity, at the place the
//!   ball's arc meets the terrain behind the wall;
//! - 30.03 s: the timeline is stopped at its end, again a state of that member alone.
//!
//! The server's timeline thus starts one tick after the harvest ([`TIMELINE_CLOCK_MS`]) and shows
//! one tick after that: the clip `Cannon_Projectile_Damaging` of `gimmick_breakingwallscannon_01`
//! starts at 2.0 s and the timeline is 30 s long. The wall and its teleport volume follow the
//! same clock ([`super::super::stated_solids`]); the ball turns no solid.
//!
//! Each sim that knows of the use shows the ball to its own players, as its entities go to nobody
//! else: a player on either side of a line sees one ball ([`super::node_share`]).

use nw_ai::data::DelayedEvent;
use nw_content::war_forts::FacetRule;
use nw_messages::projectile_state::ProjectileState;

use super::super::arc_shot::{ArcFlight, ArcHit, FlyingShot, Shooter};
use super::super::mob_shot::{ImpactSlice, ownership_member};
use super::super::shot_entity::ProjectileSpawn;
use super::*;
use crate::player_content::CAPITAL_ON_POINT_M;

/// When the server's timeline of a harvested node starts, from the harvest: one tick.
pub(in crate::world) const TIMELINE_CLOCK_MS: u64 = 33;
/// When its playing state goes out, from the start of the timeline: one tick.
pub(super) const TIMELINE_SHOWN_MS: u64 = 33;
/// How long the cannon's timeline plays.
pub(super) const CANNON_TIMELINE_MS: u64 = 30_000;
/// When the timeline fires the cannon.
const SHOT_MS: u64 = 2_000;
/// How much later than its flight the ball's impact state came: two ticks and the rest of one
/// (Observed: 69 to 101 ms in 5 uses).
const IMPACT_LATE_MS: u64 = 66;

/// The cannon timeline's play head at its end, seconds.
#[allow(clippy::cast_precision_loss, reason = "a timeline of seconds")]
pub(super) fn cannon_timeline_end_s() -> f32 {
    CANNON_TIMELINE_MS as f32 / MS_PER_SECOND
}

/// The cannon timeline of one harvest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CannonPlay {
    /// When it starts.
    starts_ms: u64,
    /// The clients know that it plays.
    pub(super) shown: bool,
    /// Its shot is over.
    fired: bool,
}

/// What a [`CannonPlay`] does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CannonStep {
    /// The clients get its playing state.
    Show,
    /// It fires the cannon.
    Fire,
    /// It stops at its end.
    End,
}

impl CannonPlay {
    /// The timeline of a harvest `ago_ms` before `now_ms`; `None` when it is over. A shot that is
    /// over by now is not fired again.
    pub(super) fn of_harvest(now_ms: u64, ago_ms: u64) -> Option<Self> {
        let past_ms = ago_ms.saturating_sub(TIMELINE_CLOCK_MS);
        (past_ms < CANNON_TIMELINE_MS).then(|| Self {
            starts_ms: now_ms
                .saturating_add(TIMELINE_CLOCK_MS)
                .saturating_sub(ago_ms),
            shown: false,
            fired: past_ms > SHOT_MS,
        })
    }

    /// The next step due at `now_ms`, oldest first; each comes once, and nothing after the end.
    pub(super) fn step(&mut self, now_ms: u64) -> Option<CannonStep> {
        let due = |after_ms: u64| now_ms >= self.starts_ms.saturating_add(after_ms);
        if !self.shown && due(TIMELINE_SHOWN_MS) {
            self.shown = true;
            return Some(CannonStep::Show);
        }
        if !self.fired && due(SHOT_MS) {
            self.fired = true;
            return Some(CannonStep::Fire);
        }
        due(CANNON_TIMELINE_MS).then_some(CannonStep::End)
    }
}

/// The projectile spawner's rule for the target of its 2900: the main entity XOR `ProjectileSpawner`
/// and its component of the cannon's slice (the same in the six slices; Observed: the targets of the
/// four cannons that retail captures show fire).
const SPAWNER_FACET: FacetRule = FacetRule {
    xor: 0x0000_01e9_0000_0000,
    component: 0x0781_ce01_7e65_30c1,
};
/// The ball's slice, `gimmick_breakingwallscannon_ammo`, and the components of its ownership and
/// its projectile state.
const BALL_ASSET: [u8; 16] = 0x0310_ade2_4a3b_5af1_86e9_0e01_32c7_618a_u128.to_be_bytes();
const BALL_OWNERSHIP_COMPONENT: u64 = 1;
const BALL_COMPONENT: u64 = 2;
/// The fall of the ball (`m_accel`), m/s².
const BALL_FALL_MPS2: f32 = 30.0;
/// How long the ball flies when it hits nothing (`m_flyingLifetime`), and how long it stays where
/// it hit (`m_stuckLifetime`).
const BALL_FLYING_MS: u64 = 500;
const BALL_STUCK_MS: u64 = 0;
/// The ranged attack `Basic` of `BombTurret`, by its index (Observed: every ball's card).
const BALL_RANGED_ATTACK: u64 = 249;
/// The hit of the ball, `Cannon_Projectile`: a row of the damage table of the structures.
const BALL_DAMAGE_TABLE: &str = "DamageTable_Structures";
const BALL_DAMAGE_ROW: u16 = 6;
/// The slice the ball spawns where it hits, `gimmick_breakingwallscannon_aoe`: its ownership, its
/// place and its `DestroyTimer` of 6 s.
const BALL_IMPACT: ImpactSlice<'static> = ImpactSlice {
    asset: 0x37a6_2c38_d891_5edd_aa24_eef7_b1be_7776_u128.to_be_bytes(),
    ownership_component: Some(1),
    position_component: Some(2),
    delayed_events: &[DelayedEvent {
        component: 4,
        delay_s: 6.0,
    }],
    lasts_ms: None,
};
/// How the ball of one placed cannon leaves, m and m/s.
struct CannonBall {
    /// The gather point of the cannon, where its capital stands.
    point: [f32; 3],
    /// Where the ball leaves: the place of the slice's `ProjectileSpawner`.
    muzzle: [f32; 3],
    /// How it leaves: 30 m/s (`m_baseSpeed`) along the spawner's forward axis, raised by its 6
    /// degrees.
    velocity: [f32; 3],
}

/// The balls of the six placed cannons, from their capitals and slices (build 25810808). Observed:
/// the first four are the values of the balls' cards in retail captures.
const CANNON_BALLS: [CannonBall; 6] = [
    // `canonfire_marked`, 131.457 s.
    CannonBall {
        point: [7_813.305, 3_606.887, 187.552],
        muzzle: [7_810.936, 3_611.325, 188.075],
        velocity: [14.679_688, -25.531_25, 5.691_406],
    },
    // `quests-cannon`, 40.116 s.
    CannonBall {
        point: [7_806.966, 3_568.29, 187.601],
        muzzle: [7_811.799_3, 3_569.651_4, 188.46],
        velocity: [-28.546_875, -7.757_813, 4.984_375],
    },
    // `99d_msq_04_destroymines`, 83.438 s.
    CannonBall {
        point: [9_684.493, 7_621.463, 332.005],
        muzzle: [9_679.496, 7_621.278_3, 332.818],
        velocity: [29.687_5, 1.096_68, 4.171_875],
    },
    // `99d_msq_04_destroymines`, 150.567 s.
    CannonBall {
        point: [9_838.781, 7_685.158, 366.208],
        muzzle: [9_838.28, 7_680.12, 366.688],
        velocity: [-0.815_918, 29.437_5, 5.722_656],
    },
    // In no capture: the slices alone.
    CannonBall {
        point: [9_803.736, 7_686.452, 369.339],
        muzzle: [9_803.666, 7_690.864, 371.828],
        velocity: [0.485, -29.328, -6.294],
    },
    // In no capture: the slices alone.
    CannonBall {
        point: [7_834.915, 4_279.057, 93.965],
        muzzle: [7_830.078, 4_279.766, 95.322],
        velocity: [29.748, -3.725, 1.094],
    },
];

/// The level position `point`.
const fn position_of([x, y, z]: [f32; 3]) -> Position {
    Position { x, y, z }
}

impl CannonBall {
    /// The ball of the cannon whose gather point stands at `at`.
    fn of_cannon_at(at: Position) -> Option<&'static Self> {
        CANNON_BALLS.iter().find(|ball| {
            let point = position_of(ball.point);
            point.horizontal_distance(at) <= CAPITAL_ON_POINT_M
                && (point.z - at.z).abs() <= CAPITAL_ON_POINT_M
        })
    }

    /// How it flies.
    const fn flight(&self) -> ArcFlight {
        ArcFlight {
            muzzle: position_of(self.muzzle),
            velocity: self.velocity,
            fall_mps2: BALL_FALL_MPS2,
            flying_ms: BALL_FLYING_MS,
        }
    }
}

impl SimWorld {
    /// The cannons that their timelines fired by `now_ms` shoot, and the balls whose time came hit:
    /// the ball's state gets its impact and the impact slice's entity comes.
    ///
    /// Unknown: whether the ball or its impact hurts a player. No retail player stood within the 3 m
    /// of an impact, so no hit is made.
    pub(super) fn cannon_shots_due(&mut self, now_ms: u64) {
        for (gde_ref, point) in self.nodes.take_fired() {
            let ball = self
                .content
                .gather_points
                .position_of(point)
                .and_then(CannonBall::of_cannon_at);
            match ball {
                Some(ball) => self.shoot_ball(facet_of_raw_id(&gde_ref), ball, now_ms),
                None => tracing::warn!(point, "no ball is known for this cannon"),
            }
        }
        let (landed, flying): (Vec<_>, Vec<_>) = std::mem::take(&mut self.cannon_balls)
            .into_iter()
            .partition(|ball: &FlyingShot| now_ms >= ball.lands_ms);
        self.cannon_balls = flying;
        for ball in landed {
            let ArcHit { at, turn, .. } = ball.hit;
            self.shot_entity_impact(ball.entity, None, at, now_ms);
            self.spawn_impact_slice(&BALL_IMPACT, (at, Some(turn)), now_ms);
        }
    }

    /// The cannon of facet entity `cannon` shoots `ball` at `now_ms`.
    fn shoot_ball(&mut self, cannon: u64, ball: &CannonBall, now_ms: u64) {
        let flight = ball.flight();
        let spawn = ProjectileSpawn {
            asset: BALL_ASSET,
            component: BALL_COMPONENT,
            position_component: None,
            state: ProjectileState {
                velocity: Some(flight.velocity),
                owner: Some(cannon),
                ranged_attack: Some(BALL_RANGED_ATTACK),
                damage_table: Some(lowercase_crc32(BALL_DAMAGE_TABLE)),
                damage_row: Some(BALL_DAMAGE_ROW),
                ..ProjectileState::default()
            },
            muzzle: flight.muzzle,
            flying_ms: flight.flying_ms,
            stuck_ms: BALL_STUCK_MS,
        };
        let shooter = Shooter {
            facet: cannon,
            spawner: SPAWNER_FACET,
            impact_late_ms: IMPACT_LATE_MS,
        };
        let ownership = ownership_member(BALL_OWNERSHIP_COMPONENT);
        let flying = self.shoot_arc(shooter, (spawn, Some(ownership)), flight.fall_mps2, now_ms);
        self.cannon_balls.extend(flying);
    }
}

#[cfg(test)]
mod tests;
