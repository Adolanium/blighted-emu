// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spread shot of a blunderbuss, as the client fires it (2719): the client itself throws the
//! pellets and names the bodies they hit; the server answers.
//!
//! Observed in 1,988 own shots of 19 retail captures (`Valoth Retail Fight` 1793044634077 ms is
//! one):
//!
//! - The frame of the call is the counter of the newest input, and its low byte the seed.
//! - The shot starts at the muzzle and goes to the point in the middle of the view.
//! - A pellet that hits a body names the hit in its first byte and the distance in its second, as
//!   a share of the range; one that hits nothing holds `ff ff`.
//! - Each hit names the body and one of its hit volumes, and has the time of the shown body.
//!
//! The pellets come from the client's own shot table (`rangedattackdatabase.radb` 224 to 239).
//! Where a pellet falls in its sector is random here (Inferred: the client takes it from the
//! seed; its formula is not known). The bot knows no walls: a pellet that a wall stops goes out
//! as one that hits nothing.

use std::f32::consts::TAU;
use std::sync::Arc;

use nw_formats::hit_volumes::{HitVolume, HitVolumes};
use nw_messages::RAW_ID_LEN;
use nw_messages::entity_ids::facet_of_raw_id;
use nw_messages::spreadshot::{DIRECTION_LEN, SpreadHit, SpreadshotRequestMsg};

use crate::camera::{BOOM_M, CAMERA_RISE_M, SHOULDER_RIGHT_M, yaw_axes};
use crate::rng::Rng;
use crate::scan::hex;
use crate::world::World;

/// The recipe of the shot.
pub const SPREAD_SHOT_RECIPE: &str = "spread_shot";
/// The range of a primary shot, m (`m_maxRange` of 230 to 239).
pub const PRIMARY_RANGE_M: f32 = 14.0;
/// The ranges of the azoth shrapnel blast, m: the plain one, and with its first upgrade.
const BLAST_RANGE_M: f32 = 12.0;
const FAR_BLAST_RANGE_M: f32 = 16.0;
/// The disc a primary shot fills: how far away it is, and its radius, m, free and with a target
/// lock (`m_discDistance`, `m_discRadius` of 230 and 239).
const DISC_AWAY_M: f32 = 10.0;
const DISC_RADIUS_M: f32 = 0.53;
const LOCKED_DISC_RADIUS_M: f32 = 0.83;
/// The rings of that disc, and the sectors of each: one pellet in each sector.
const RINGS: usize = 2;
const SECTORS: usize = 3;
const NINE_SECTORS: usize = 4;
/// The yaw of each pellet of the blast, degrees: the first 5, and all with its second upgrade.
const BLAST_YAWS: [f32; 9] = [0.0, 3.0, -3.0, 6.0, -6.0, 9.0, -9.0, 12.0, -12.0];
const PLAIN_BLAST_PELLETS: usize = 5;
/// Where the shot starts from the feet, m: ahead, to the right and up (Observed, medians: 1,632
/// primary shots and 356 blasts).
const PRIMARY_MUZZLE_M: [f32; 3] = [0.64, 0.21, 1.05];
const BLAST_MUZZLE_M: [f32; 3] = [0.28, 0.07, 1.31];
/// How long after its key the blast goes out, frames: 167 ms, and 200 ms with an upgrade (the
/// attack steps of script sequence 193).
const BLAST_FRAMES: usize = 5;
const UPGRADED_BLAST_FRAMES: usize = 6;
/// How long before the server clock the shown bodies are, ns (Observed: 81 ms, the median of 640
/// hits).
const SHOWN_LATE_NS: u64 = 81_000_000;
/// Nanoseconds per microsecond.
const NS_PER_US: u64 = 1_000;
/// Millimetres per metre.
const MM_PER_M: f32 = 1_000.0;
/// The steps of the distance byte over the range, the most a hit holds (254 and 255 say no hit),
/// and a pellet that hits nothing.
const DISTANCE_STEPS: f32 = 255.0;
const MAX_HIT_DISTANCE: f32 = 253.0;
const NO_HIT: [u8; 2] = [u8::MAX; 2];
/// The most hits one shot names: a pellet names its hit in 4 bits, and the highest is no hit.
const MAX_HITS: usize = 15;
/// The steps of a random share.
const SHARE_STEPS: u16 = 1 << 12;

/// How far the azoth shrapnel blast is upgraded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Blast {
    /// Not at all.
    #[default]
    Plain,
    /// Its first upgrade: farther.
    Far,
    /// Its second one: more pellets.
    Wide,
}

impl Blast {
    /// How many frames after its key press the blast goes out.
    pub const fn frames(self) -> usize {
        match self {
            Self::Plain => BLAST_FRAMES,
            Self::Far | Self::Wide => UPGRADED_BLAST_FRAMES,
        }
    }
}

/// The kind of a spread shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    /// The shot of the attack key; `nine` with the effect that adds pellets.
    Primary {
        /// The effect `Blunderbuss_Nine` is on.
        nine: bool,
    },
    /// The azoth shrapnel blast.
    Blast(Blast),
}

impl Shell {
    const fn range_m(self) -> f32 {
        match self {
            Self::Primary { .. } => PRIMARY_RANGE_M,
            Self::Blast(Blast::Plain) => BLAST_RANGE_M,
            Self::Blast(Blast::Far | Blast::Wide) => FAR_BLAST_RANGE_M,
        }
    }

    const fn muzzle_m(self) -> [f32; 3] {
        match self {
            Self::Primary { .. } => PRIMARY_MUZZLE_M,
            Self::Blast(_) => BLAST_MUZZLE_M,
        }
    }

    /// The ways its pellets go for the aim `aim`.
    fn pellets(self, aim: [f32; 3], locked: bool, rng: &mut Rng) -> Vec<[f32; 3]> {
        match self {
            Self::Primary { nine } => {
                let sectors = if nine { NINE_SECTORS } else { SECTORS };
                let radius = if locked {
                    LOCKED_DISC_RADIUS_M
                } else {
                    DISC_RADIUS_M
                };
                (0..RINGS)
                    .flat_map(|ring| (0..sectors).map(move |sector| (ring, sector)))
                    .map(|(ring, sector)| {
                        let away = (count(ring) + share(rng)) / count(RINGS) * radius;
                        let turn = (count(sector) + share(rng)) / count(sectors) * TAU;
                        let (sin, cos) = turn.sin_cos();
                        off_aim(aim, away * cos / DISC_AWAY_M, away * sin / DISC_AWAY_M)
                    })
                    .collect()
            }
            Self::Blast(blast) => {
                let pellets = match blast {
                    Blast::Plain | Blast::Far => PLAIN_BLAST_PELLETS,
                    Blast::Wide => BLAST_YAWS.len(),
                };
                BLAST_YAWS[..pellets]
                    .iter()
                    .map(|yaw| off_aim(aim, yaw.to_radians().tan(), 0.0))
                    .collect()
            }
        }
    }
}

/// A shot the bot means to fire: its bodies and its aim are those of the frame it goes out in.
#[derive(Debug, Clone, PartialEq)]
pub struct ShotPlan {
    /// The hit volumes of the creatures.
    pub volumes: Arc<HitVolumes>,
    /// Its kind.
    pub shell: Shell,
    /// The seed of its pellets.
    pub seed: u64,
}

/// What the client shows in the frame of a shot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// The counter of the newest input.
    pub frame: u16,
    /// The own feet.
    pub feet: [f32; 3],
    /// The yaw and the pitch of the view.
    pub turn: [f32; 2],
    /// Whether the bot is locked on a target.
    pub locked: bool,
}

/// A spread shot as 2719 says it.
#[derive(Debug, Clone, PartialEq)]
pub struct SpreadShot {
    /// The counter of the newest input.
    pub frame: u16,
    /// Where it starts.
    pub origin: [f32; 3],
    /// Its aim, a unit vector, as half floats.
    pub direction: [u8; DIRECTION_LEN],
    /// Its pellets.
    pub pellets: Vec<[u8; 2]>,
    /// The volumes they hit.
    pub hits: Vec<SpreadHit>,
    /// The time of each hit body, µs since 2000-01-01.
    pub times: Vec<u64>,
}

/// A hit volume of a body in view: its capsule in the world.
struct Target {
    hit: SpreadHit,
    from: [f32; 3],
    to: [f32; 3],
    radius: f32,
}

impl ShotPlan {
    /// The shot of this plan in the frame `view` of `world`.
    pub fn fire(&self, view: View, world: &World) -> SpreadShot {
        let targets = self.targets(world);
        let range = self.shell.range_m();
        let [yaw, pitch] = view.turn;
        let (forward, right) = yaw_axes(yaw);
        let from_feet = |[ahead, side, up]: [f32; 3]| {
            [
                view.feet[0] + forward[0] * ahead + right[0] * side,
                view.feet[1] + forward[1] * ahead + right[1] * side,
                view.feet[2] + up,
            ]
        };
        let (sin, cos) = pitch.sin_cos();
        let eye = from_feet([
            -BOOM_M * cos,
            SHOULDER_RIGHT_M,
            CAMERA_RISE_M + BOOM_M * sin,
        ]);
        let look = [forward[0] * cos, forward[1] * cos, -sin];
        let shown = first_hit(&targets, eye, look, BOOM_M + range);
        let point = along(eye, look, shown.map_or(BOOM_M + range, |(_, away)| away));
        let origin = from_feet(self.shell.muzzle_m());
        let aim = unit(sub(point, origin));
        let mut rng = Rng::new(self.seed);
        let mut hits: Vec<SpreadHit> = Vec::new();
        let pellets = self
            .shell
            .pellets(aim, view.locked, &mut rng)
            .into_iter()
            .map(|way| {
                let Some((target, away)) = first_hit(&targets, origin, way, range) else {
                    return NO_HIT;
                };
                let known = hits.iter().position(|hit| *hit == target.hit);
                let index = known.unwrap_or_else(|| {
                    hits.push(target.hit);
                    hits.len() - 1
                });
                // Below 254, and at most `MAX_HITS` hits: a shot has 9 pellets or less.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let distance = (away / range * DISTANCE_STEPS)
                    .round()
                    .min(MAX_HIT_DISTANCE) as u8;
                [
                    u8::try_from(index.min(MAX_HITS - 1)).unwrap_or(u8::MAX),
                    distance,
                ]
            })
            .collect();
        let shown_us = world.synced_clock().map_or(0, |clock| {
            clock.now_ns().saturating_sub(SHOWN_LATE_NS) / NS_PER_US
        });
        SpreadShot {
            frame: view.frame,
            origin,
            direction: SpreadshotRequestMsg::aim_bytes(aim),
            pellets,
            times: vec![shown_us; hits.len()],
            hits,
        }
    }

    /// The hit volumes of the living enemies in view.
    fn targets(&self, world: &World) -> Vec<Target> {
        world
            .enemies()
            .filter_map(|(_, seen)| {
                let raw_id = seen.id?;
                let place = seen.place?;
                let volumes = self.volumes.slices.get(&hex(&seen.asset?))?;
                let feet = [place.x, place.y, place.z()];
                let yaw = seen.yaw.unwrap_or_default();
                Some(
                    volumes
                        .iter()
                        .map(move |volume| Target::of(raw_id, volume, feet, yaw)),
                )
            })
            .flatten()
            .collect()
    }
}

impl Target {
    /// `volume` of the body `raw_id` that stands at `feet` and faces `yaw`.
    fn of(raw_id: [u8; RAW_ID_LEN], volume: &HitVolume, feet: [f32; 3], yaw: f32) -> Self {
        let (forward, right) = yaw_axes(yaw);
        let placed = |end: [i32; 3]| {
            // A point a few metres from the feet, in millimetres: exact in an f32.
            #[allow(clippy::cast_precision_loss)]
            let [side, ahead, up] = end.map(|mm| mm as f32 / MM_PER_M);
            [
                feet[0] + right[0] * side + forward[0] * ahead,
                feet[1] + right[1] * side + forward[1] * ahead,
                feet[2] + up,
            ]
        };
        let facet_entity = facet_of_raw_id(&raw_id);
        // At most a few metres.
        #[allow(clippy::cast_precision_loss)]
        let radius = volume.radius_mm as f32 / MM_PER_M;
        Self {
            hit: SpreadHit {
                raw_id,
                facet_entity,
                extra: volume.target(facet_entity),
            },
            from: placed(volume.from_mm),
            to: placed(volume.to_mm),
            radius,
        }
    }

    /// How far along the unit vector `way` from `from` the ray meets this capsule; `None` when
    /// it passes.
    fn met(&self, from: [f32; 3], way: [f32; 3]) -> Option<f32> {
        let core = sub(self.to, self.from);
        let start = sub(from, self.from);
        let (core_core, core_way, core_start) = (dot(core, core), dot(core, way), dot(core, start));
        // The wall of the cylinder, between the two ends.
        let a = core_core - core_way * core_way;
        let b = core_core * dot(start, way) - core_start * core_way;
        let c =
            core_core * (dot(start, start) - self.radius * self.radius) - core_start * core_start;
        let under = b * b - a * c;
        if a > f32::EPSILON && under >= 0.0 {
            let away = (-b - under.sqrt()) / a;
            let height = core_start + away * core_way;
            if (0.0..=core_core).contains(&height) {
                return (away >= 0.0).then_some(away);
            }
        }
        [self.from, self.to]
            .into_iter()
            .filter_map(|end| {
                let start = sub(from, end);
                let half = dot(start, way);
                let under = half * half - dot(start, start) + self.radius * self.radius;
                let away = -half - under.max(0.0).sqrt();
                (under >= 0.0 && away >= 0.0).then_some(away)
            })
            .min_by(f32::total_cmp)
    }
}

/// The first of `targets` on the ray from `from` along `way` within `range`, and how far it is.
fn first_hit(
    targets: &[Target],
    from: [f32; 3],
    way: [f32; 3],
    range: f32,
) -> Option<(&Target, f32)> {
    targets
        .iter()
        .filter_map(|target| Some((target, target.met(from, way)?)))
        .filter(|(_, away)| *away <= range)
        .min_by(|(_, one), (_, other)| one.total_cmp(other))
}

/// The unit vector `aim` moved by `side` to its right and `rise` up, both for 1 m ahead.
fn off_aim(aim: [f32; 3], side: f32, rise: f32) -> [f32; 3] {
    let level = aim[0].hypot(aim[1]).max(f32::EPSILON);
    let right = [aim[1] / level, -aim[0] / level, 0.0];
    let up = [-aim[0] * aim[2] / level, -aim[1] * aim[2] / level, level];
    unit(std::array::from_fn(|axis| {
        aim[axis] + right[axis] * side + up[axis] * rise
    }))
}

/// A random share of 1.
fn share(rng: &mut Rng) -> f32 {
    let step = u16::try_from(rng.below(usize::from(SHARE_STEPS))).unwrap_or_default();
    f32::from(step) / f32::from(SHARE_STEPS)
}

/// A small count as a float.
fn count(of: usize) -> f32 {
    f32::from(u8::try_from(of).unwrap_or(u8::MAX))
}

fn along(from: [f32; 3], way: [f32; 3], away: f32) -> [f32; 3] {
    std::array::from_fn(|axis| from[axis] + way[axis] * away)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn unit(a: [f32; 3]) -> [f32; 3] {
    let length = dot(a, a).sqrt().max(f32::EPSILON);
    a.map(|axis| axis / length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::aim_at;

    const ID: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];
    const ASSET: [u8; RAW_ID_LEN] = [9; RAW_ID_LEN];
    const FEET: [f32; 3] = [100.0, 200.0, 30.0];
    const CHEST_MM: i32 = 1_200;
    const NEAR_M: f32 = 5.0;

    /// The plan of a shot at creatures with one ball of radius `radius_mm` at the chest.
    fn plan(shell: Shell, radius_mm: u32) -> ShotPlan {
        let chest = [0, 0, CHEST_MM];
        let volume = HitVolume {
            child: 3,
            component: 4,
            from_mm: chest,
            to_mm: chest,
            radius_mm,
        };
        ShotPlan {
            volumes: Arc::new(HitVolumes {
                slices: [(hex(&ASSET), vec![volume])].into_iter().collect(),
            }),
            shell,
            seed: 5,
        }
    }

    /// A shot of `plan` at the chest of a creature `ahead` m to the north.
    fn shot(plan: &ShotPlan, ahead: f32) -> SpreadShot {
        let [x, y, z] = [FEET[0], FEET[1] + ahead, FEET[2]];
        let view = View {
            frame: 0x0102,
            feet: FEET,
            turn: aim_at(FEET, [x, y, z + 1.2]),
            locked: false,
        };
        plan.fire(view, &World::with_creature(ID, ASSET, [x, y, z]))
    }

    #[test]
    fn a_shot_at_a_near_body_names_its_volume_once_and_how_far_it_is() {
        for (shell, pellets) in [
            (Shell::Primary { nine: false }, 6),
            (Shell::Primary { nine: true }, 8),
            (Shell::Blast(Blast::Plain), 5),
            (Shell::Blast(Blast::Far), 5),
            (Shell::Blast(Blast::Wide), 9),
        ] {
            let shot = shot(&plan(shell, 1_500), NEAR_M);
            assert_eq!(shot.pellets.len(), pellets, "{shell:?}");
            let facet = facet_of_raw_id(&ID);
            let hit = SpreadHit {
                raw_id: ID,
                facet_entity: facet,
                extra: (facet ^ 3) + 4,
            };
            assert_eq!(shot.hits, [hit], "{shell:?}");
            assert_eq!(shot.times.len(), 1);
            for [index, distance] in shot.pellets {
                assert_eq!(index, 0);
                // The ball starts 1.5 m before the chest, and the shot under 1 m from the feet.
                let away = f32::from(distance) / DISTANCE_STEPS * shell.range_m();
                assert!((2.0..4.0).contains(&away), "{shell:?}: {away} m");
            }
        }
    }

    #[test]
    fn a_shot_out_of_range_or_beside_the_body_hits_nothing() {
        let primary = Shell::Primary { nine: false };
        let far = shot(&plan(primary, 300), PRIMARY_RANGE_M + 5.0);
        assert!(far.hits.is_empty() && far.times.is_empty());
        assert!(far.pellets.iter().all(|pellet| *pellet == NO_HIT));
        let none = plan(primary, 300).fire(
            View {
                frame: 1,
                feet: FEET,
                turn: [0.0, 0.0],
                locked: true,
            },
            &World::default(),
        );
        assert_eq!(none.pellets, [NO_HIT; RINGS * SECTORS]);
    }

    #[test]
    fn the_view_the_aim_and_the_muzzle_meet_at_the_body() {
        // A small ball: only a pellet near the middle of the view can hit it.
        let shot = shot(&plan(Shell::Blast(Blast::Plain), 100), NEAR_M);
        assert_eq!(shot.hits.len(), 1, "the blast's middle pellet");
        assert_eq!(shot.pellets[0][0], 0);
        assert_eq!(shot.pellets[4], NO_HIT, "6 degrees beside it");
        let start = sub(shot.origin, FEET);
        // The view turns a little, as the camera is beside the body.
        let [ahead, side, up] = BLAST_MUZZLE_M;
        assert!((start[0].hypot(start[1]) - side.hypot(ahead)).abs() < 0.01);
        assert!((start[2] - up).abs() < 0.01, "{start:?}");
    }
}
