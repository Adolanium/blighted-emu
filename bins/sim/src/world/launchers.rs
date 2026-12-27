// SPDX-License-Identifier: AGPL-3.0-or-later
//! The launchers of the mobs: a machine whose tree shoots at a place (`SpawnProjectile`), and
//! what burns where its shot comes down.
//!
//! Observed (414 retail shots of the invasion's fire cannon and cow launcher, the cannons of the
//! dynasty shipyard and the core of Yonas):
//!
//! - **The aim**: the place of the target raised by the launcher's offset, then up to its
//!   accuracy radius aside, each distance and each direction as likely.
//! - **The flight**: the shot leaves at the launcher's fire angle with the speed that brings it
//!   to its aim under the launcher's gravity, and falls at its own.
//! - **The impact**: its state goes out 44 to 58 ms after the flight ends, and what it spawns
//!   comes with it.
//! - **The hits** of a fire cannon: at 862.68, 863.18, 863.68 and 864.19 s of recording 1001,
//!   1,125 points each, `m_baseDamage` 1,200 x the row's 1.325 x what the armor kept. Its fire
//!   goes off 4 s after it came, by a timer of its slice, which stands for 30 s.
//! - **The field** of the core of Yonas: its shot has no base damage and its slice no vitals, so
//!   the shot itself hurts nobody. What it leaves gives `AI_Weaken` and `AI_Yonas_Arcane`, from
//!   1 s after the landing on, to who stays in it for half a second.
//!
//! Inferred: a shot stops at the first player it touches; one that spawns something hurts by
//! that alone.

use std::f32::consts::TAU;

use nw_ai::data::{Launcher, LauncherField, LauncherHit, LauncherImpact};
use nw_content::player_attacks::ShapeKind;
use nw_content::war_forts::FacetRule;
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::rigid::{Rigid, scale};
use nw_messages::projectile_state::ProjectileState;
use nw_sim_core::Position;
use nw_world::collision::Geometry;
use nw_world::dungeon_scripts::Detector;
use nw_world::effect_areas::{AreaRules, AreaTargets, EffectArea};

use super::arc_shot::{ArcFlight, ArcHit, FlyingShot, Shooter};
use super::hit_shape::{PLAYER_CAPSULE, SweptShape, body_frame};
use super::mob_shot::{ImpactSlice, RowHit, ownership_member, whole_ms};
use super::shot_entity::ProjectileSpawn;
use super::{Body, Player, SimWorld};
use crate::combat::AttackOutcome;

const MS_PER_SECOND: f32 = 1_000.0;
/// How much later than its flight a shot's impact goes out: one tick, and the rest of another.
const IMPACT_LATE_MS: u64 = 33;

/// The shots of the launchers and what they left where they landed.
#[derive(Debug, Default)]
pub(super) struct Launches {
    shots: Vec<LauncherShot>,
    areas: Vec<LauncherArea>,
    fields: Vec<FieldRun>,
}

/// A launcher's shot on its way.
#[derive(Debug)]
struct LauncherShot {
    mob: u64,
    launcher: Launcher,
    flight: ArcFlight,
    fired_ms: u64,
    /// Until when its way is followed for players.
    followed_ms: u64,
    flying: FlyingShot,
}

/// What a launcher's shot spawned.
#[derive(Debug)]
struct LauncherArea {
    mob: u64,
    at: Position,
    /// Its damage volumes that still hurt.
    hits: Vec<AreaHits>,
}

/// A damage volume that hurts at `next_ms`, and until `until_ms`.
#[derive(Debug)]
struct AreaHits {
    hit: LauncherHit,
    next_ms: u64,
    until_ms: u64,
}

/// A status effect area that a shot left at `at`.
#[derive(Debug)]
struct FieldRun {
    field: LauncherField,
    at: Position,
    opens_ms: u64,
    closes_ms: u64,
    /// Its open area ([`SimWorld::open_areas`]).
    open: Option<u64>,
}

/// The velocity that brings a shot from `muzzle` to `aim`, raised by `angle_deg`, under
/// `gravity_mps2`; `None` when no speed does.
fn velocity_to(
    muzzle: Position,
    aim: Position,
    angle_deg: f32,
    gravity_mps2: f32,
) -> Option<[f32; 3]> {
    let away_m = muzzle.horizontal_distance(aim);
    let slope = angle_deg.to_radians().tan();
    let falls_m = away_m * slope - (aim.z - muzzle.z);
    if away_m <= 0.0 || falls_m <= 0.0 {
        return None;
    }
    let level_mps = away_m * (gravity_mps2 / (2.0 * falls_m)).sqrt();
    let share = level_mps / away_m;
    Some([
        (aim.x - muzzle.x) * share,
        (aim.y - muzzle.y) * share,
        level_mps * slope,
    ])
}

/// `seconds` between two times of the sim, s.
#[allow(clippy::cast_precision_loss, reason = "a flight of seconds")]
fn seconds(from_ms: u64, to_ms: u64) -> f32 {
    to_ms.saturating_sub(from_ms) as f32 / MS_PER_SECOND
}

impl LauncherArea {
    /// What `impact` of a shot of `mob` does at `at` from `now_ms` on.
    fn of(mob: u64, impact: &LauncherImpact, at: Position, now_ms: u64) -> Self {
        let hits = impact
            .hits
            .iter()
            .map(|hit| AreaHits {
                next_ms: now_ms + whole_ms(hit.from_s),
                until_ms: now_ms + whole_ms(hit.until_s),
                hit: hit.clone(),
            })
            .collect();
        Self { mob, at, hits }
    }
}

impl AreaHits {
    /// It hurts at `now_ms`; the next time is one rate later, if it hurts again.
    fn due(&mut self, now_ms: u64) -> bool {
        if now_ms < self.next_ms || now_ms >= self.until_ms {
            return false;
        }
        self.next_ms = match self.hit.every_s {
            Some(every_s) => self.next_ms + whole_ms(every_s),
            None => self.until_ms,
        };
        true
    }
}

impl SimWorld {
    /// The launchers whose trees shot since the last tick shoot at `now_ms`, and their shots and
    /// what those left hurt who they meet.
    pub(super) fn tick_launchers(&mut self, now_ms: u64) -> Vec<AttackOutcome> {
        for (mob, target) in self.mobs.take_launch_orders() {
            self.shoot_launcher(mob, target, now_ms);
        }
        let mut outcomes = Vec::new();
        for mut shot in std::mem::take(&mut self.launches.shots) {
            let met = self.player_on_way(&mut shot, now_ms);
            let end = match &met {
                Some((_, hit)) => Some(*hit),
                None => (now_ms >= shot.flying.lands_ms).then_some(shot.flying.hit),
            };
            match end {
                Some(end) => outcomes.extend(self.land_launch(&shot, end, met, now_ms)),
                None => self.launches.shots.push(shot),
            }
        }
        for mut area in std::mem::take(&mut self.launches.areas) {
            for part in &mut area.hits {
                if part.due(now_ms) {
                    outcomes.extend(self.launch_area_hits(area.mob, area.at, &part.hit, now_ms));
                }
            }
            area.hits.retain(|part| part.next_ms < part.until_ms);
            if !area.hits.is_empty() {
                self.launches.areas.push(area);
            }
        }
        self.tick_launch_fields(now_ms);
        outcomes
    }

    /// The status effect areas that the shots left open and close as their slices say.
    fn tick_launch_fields(&mut self, now_ms: u64) {
        for mut run in std::mem::take(&mut self.launches.fields) {
            if now_ms >= run.closes_ms {
                if let Some(open) = run.open {
                    self.close_slice_areas(open);
                }
                continue;
            }
            if run.open.is_none() && now_ms >= run.opens_ms {
                let area = self.launch_field(&run.field, run.at);
                run.open = Some(self.open_areas(vec![area]));
            }
            self.launches.fields.push(run);
        }
    }

    /// The area of `field` around `at`.
    fn launch_field(&self, field: &LauncherField, at: Position) -> EffectArea {
        let data = self.mobs.ai().data();
        EffectArea {
            effects: field
                .effects
                .iter()
                .map(|effect| data.name(*effect).to_owned())
                .collect(),
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Sphere {
                    radius: field.radius_m,
                },
                place: [
                    [1.0, 0.0, 0.0, at.x],
                    [0.0, 1.0, 0.0, at.y],
                    [0.0, 0.0, 1.0, at.z],
                ],
            },
            rules: AreaRules {
                remove_on_exit: field.remove_on_exit,
                initial_delay_ms: field.initial_delay_ms,
                reapply_ms: field.reapply_ms,
            },
            targets: AreaTargets::All,
            plays: None,
            boxed: false,
        }
    }

    /// The launcher of `mob` shoots at `target`.
    fn shoot_launcher(&mut self, mob: u64, target: Position, now_ms: u64) {
        let Some(launcher) = self.mobs.launcher(mob).cloned() else {
            return;
        };
        let Some((at, yaw_rad, size)) = self.mobs.launcher_stance(mob) else {
            return;
        };
        let [x, y, z] = body_frame(at, yaw_rad).apply(scale(launcher.muzzle, size));
        let muzzle = Position { x, y, z };
        let aim = self.launcher_aim(&launcher, target);
        let velocity = velocity_to(muzzle, aim, launcher.angle_deg, launcher.gravity_mps2);
        let Some(velocity) = velocity else {
            tracing::debug!(mob, ?aim, "no speed brings a launcher's shot to its aim");
            return;
        };
        let shot = &launcher.shot;
        let facet = self.facet_of(mob);
        let spawn = ProjectileSpawn {
            asset: shot.asset,
            component: shot.component,
            position_component: None,
            state: ProjectileState {
                velocity: Some(velocity),
                owner: Some(facet),
                ranged_attack: Some(shot.ranged_attack),
                damage_table: Some(lowercase_crc32(self.mobs.ai().data().name(shot.table))),
                damage_row: Some(shot.row_index),
                ..ProjectileState::default()
            },
            muzzle,
            flying_ms: whole_ms(shot.flying_s),
            stuck_ms: whole_ms(shot.stuck_s),
        };
        let shooter = Shooter {
            facet,
            spawner: FacetRule {
                xor: launcher.child,
                component: launcher.component,
            },
            impact_late_ms: IMPACT_LATE_MS,
        };
        let ownership = shot.ownership_component.map(ownership_member);
        let fall_mps2 = shot.fall_mps2;
        let flying = self.shoot_arc(shooter, (spawn, ownership), fall_mps2, now_ms);
        tracing::debug!(mob, ?aim, lands = ?flying.map(|shot| shot.hit.at), "launcher shot");
        if let Some(flying) = flying {
            self.launches.shots.push(LauncherShot {
                mob,
                flight: ArcFlight {
                    muzzle,
                    velocity,
                    fall_mps2,
                    flying_ms: spawn.flying_ms,
                },
                launcher,
                fired_ms: now_ms,
                followed_ms: now_ms,
                flying,
            });
        }
    }

    /// Where `launcher` aims for a target at `target`.
    fn launcher_aim(&mut self, launcher: &Launcher, target: Position) -> Position {
        #[allow(clippy::cast_possible_truncation, reason = "a fraction from 0 to 1")]
        let mut fraction = || self.dice.fraction() as f32;
        let (sin, cos) = (fraction() * TAU).sin_cos();
        let aside_m = launcher.accuracy_m * fraction();
        let [x, y, z] = launcher.target_offset;
        Position {
            x: target.x + x + aside_m * cos,
            y: target.y + y + aside_m * sin,
            z: target.z + z,
        }
    }

    /// The nearest player that `shot` touches on its way to `now_ms`, and where; it is followed
    /// until then.
    fn player_on_way(&mut self, shot: &mut LauncherShot, now_ms: u64) -> Option<(u64, ArcHit)> {
        let end_s = shot.flying.hit.after_s;
        let from_s = seconds(shot.fired_ms, shot.followed_ms).min(end_s);
        let to_s = seconds(shot.fired_ms, now_ms).min(end_s);
        shot.followed_ms = now_ms;
        if to_s <= from_s {
            return None;
        }
        let (from, to) = (shot.flight.place(from_s), shot.flight.place(to_s));
        let radius_m = shot.launcher.shot.radius_m;
        let pose = |at: Position| Rigid::translation([at.x, at.y, at.z]);
        let way = SweptShape {
            shape: ShapeKind::Sphere { radius_m },
            from: pose(from),
            to: pose(to),
        };
        let reach_m = from.horizontal_distance(to) + radius_m;
        let away_m = |feet: Position| from.horizontal_distance(feet);
        let (number, feet) = self
            .players_met((from, reach_m), |feet| way.touches(feet, PLAYER_CAPSULE))
            .into_iter()
            .filter_map(|entity| {
                let feet = self.world.get::<Body>(entity)?.motion.position();
                Some((self.world.get::<Player>(entity)?.number, feet))
            })
            .min_by(|(_, one), (_, other)| away_m(*one).total_cmp(&away_m(*other)))?;
        let share = (away_m(feet) / from.horizontal_distance(to).max(f32::EPSILON)).min(1.0);
        let after_s = from_s + (to_s - from_s) * share;
        Some((
            number,
            shot.flight.hit_at(after_s, shot.flight.place(after_s)),
        ))
    }

    /// `shot` ends at `end`, on the player of `met` when it touched one.
    fn land_launch(
        &mut self,
        shot: &LauncherShot,
        ArcHit { at, turn, .. }: ArcHit,
        met: Option<(u64, ArcHit)>,
        now_ms: u64,
    ) -> Option<AttackOutcome> {
        let entity = shot.flying.entity;
        match met {
            Some((player, _)) => self.shot_entity_hit(entity, (player, None), at, now_ms),
            None => self.shot_entity_impact(entity, None, at, now_ms),
        }
        if let Some(impact) = &shot.launcher.shot.impact {
            let slice = ImpactSlice {
                asset: impact.asset,
                ownership_component: impact.ownership_component,
                position_component: impact.position_component,
                delayed_events: &impact.delayed_events,
                lasts_ms: Some(whole_ms(impact.lasts_s)),
            };
            self.spawn_impact_slice(&slice, (at, Some(turn)), now_ms);
            self.lay_egg(shot.mob, at);
            let fields = impact.fields.iter().map(|field| FieldRun {
                at,
                opens_ms: now_ms + whole_ms(field.from_s),
                closes_ms: now_ms + whole_ms(field.until_s),
                field: field.clone(),
                open: None,
            });
            self.launches.fields.extend(fields);
            let area = LauncherArea::of(shot.mob, impact, at, now_ms);
            if !area.hits.is_empty() {
                self.launches.areas.push(area);
                return None;
            }
        }
        let (player, _) = met?;
        let data = self.mobs.ai().data();
        let (table, row) = (
            data.name(shot.launcher.shot.table).to_owned(),
            data.name(shot.launcher.shot.row).to_owned(),
        );
        let blow = RowHit {
            spares_downed: shot.launcher.shot.spares_downed,
            ..RowHit::of(&table, &row)
        };
        self.mob_row_hit(shot.mob, (player, at), blow, now_ms)
    }

    /// The damage volume `hit` around `at` hurts the players and, by its filter, the structures
    /// of the fort in it, as a hit of `mob`.
    fn launch_area_hits(
        &mut self,
        mob: u64,
        at: Position,
        hit: &LauncherHit,
        now_ms: u64,
    ) -> Vec<AttackOutcome> {
        let data = self.mobs.ai().data();
        let (table, row) = (
            data.name(hit.table).to_owned(),
            data.name(hit.row).to_owned(),
        );
        let blow = RowHit {
            base_damage: hit.base_damage,
            spares_downed: hit.spares_downed,
            ..RowHit::of(&table, &row)
        };
        if hit.structures {
            for held in self.fort_structures_within(at, hit.radius_m) {
                self.mob_row_on_structure(mob, (held, at), blow);
            }
        }
        let inside: Vec<u64> = self
            .players_in_sphere(at, hit.radius_m)
            .into_iter()
            .filter_map(|entity| Some(self.world.get::<Player>(entity)?.number))
            .collect();
        inside
            .into_iter()
            .filter_map(|player| self.mob_row_hit(mob, (player, at), blow, now_ms))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_ai::data::{AiData, LauncherShot as Shot};
    use nw_sim_core::Motion;
    use nw_sim_core::test_support::FlatGround;

    use super::*;
    use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE, test_ai_data};
    use crate::mobs::mob_entity;
    use crate::world::mob_shot::tests::range_with;
    use crate::world::tests::NOW;

    const TICK_MS: u64 = 33;
    /// The fire cannon of an invasion: where its shots leave, its angle and its gravity.
    const MUZZLE: [f32; 3] = [0.0, 7.245, 8.85];
    const ANGLE_DEG: f32 = 45.0;
    const GRAVITY_MPS2: f32 = 13.0;
    /// Its shot at 118.305 s of recording 1001: where it left and how, and where and when it
    /// landed.
    const RETAIL_MUZZLE: Position = Position {
        x: 5_684.068,
        y: 7_462.555,
        z: 176.5,
    };
    const RETAIL_VELOCITY: [f32; 3] = [21.5625, -13.148, 25.25];
    const RETAIL_IMPACT: Position = Position {
        x: 5_768.18,
        y: 7_411.25,
        z: 176.125,
    };
    const RETAIL_FLIGHT_S: f32 = 3.935;

    fn retail_flight() -> ArcFlight {
        ArcFlight {
            muzzle: RETAIL_MUZZLE,
            velocity: RETAIL_VELOCITY,
            fall_mps2: GRAVITY_MPS2,
            flying_ms: 10_000,
        }
    }

    #[test]
    fn a_shot_lands_where_and_when_retail_s_did() {
        const NEAR_M: f32 = 1.0;
        const NEAR_S: f32 = 0.07;
        let hit = retail_flight()
            .hit(0, &FlatGround(RETAIL_IMPACT.z))
            .expect("it lands");
        assert!(
            hit.at.horizontal_distance(RETAIL_IMPACT) < NEAR_M,
            "{hit:?}"
        );
        assert!((hit.after_s - RETAIL_FLIGHT_S).abs() < NEAR_S, "{hit:?}");
    }

    /// The aim is 2 m over the ground: retail's shot goes through it on its way down.
    #[test]
    fn a_shot_leaves_as_retail_s_did() {
        const DOWN_S: f32 = 3.83;
        const NEAR_MPS: f32 = 0.05;
        let aim = retail_flight().place(DOWN_S);
        let velocity =
            velocity_to(RETAIL_MUZZLE, aim, ANGLE_DEG, GRAVITY_MPS2).expect("a velocity");
        for (ours, retail) in velocity.into_iter().zip(RETAIL_VELOCITY) {
            assert!((ours - retail).abs() < NEAR_MPS, "{velocity:?}");
        }
        let above = Position {
            z: RETAIL_MUZZLE.z + RETAIL_MUZZLE.horizontal_distance(aim) + 1.0,
            ..aim
        };
        assert_eq!(
            velocity_to(RETAIL_MUZZLE, above, ANGLE_DEG, GRAVITY_MPS2),
            None
        );
    }

    /// A world whose mob is a launcher with `angle_deg`, whose shot spawns `hits` where it
    /// lands; with none it spawns nothing.
    fn world_with(angle_deg: f32, hits: &[LauncherHit]) -> SimWorld {
        let mut data: AiData = test_ai_data();
        let (table, row) = (data.intern(TEST_MOB_TABLE), data.intern(TEST_MOB_ROW));
        let hits: Vec<LauncherHit> = hits
            .iter()
            .map(|hit| LauncherHit {
                table,
                row,
                ..hit.clone()
            })
            .collect();
        let launcher = Launcher {
            child: 1,
            component: 2,
            muzzle: MUZZLE,
            angle_deg,
            gravity_mps2: GRAVITY_MPS2,
            accuracy_m: 0.0,
            target_offset: [0.0, 0.0, 2.0],
            shot: Shot {
                asset: [1; 16],
                component: 2,
                ownership_component: Some(1),
                fall_mps2: GRAVITY_MPS2,
                flying_s: 10.0,
                stuck_s: 0.0,
                ranged_attack: 277,
                radius_m: 0.25,
                table,
                row,
                row_index: 17,
                spares_downed: false,
                impact: (!hits.is_empty()).then(|| LauncherImpact {
                    asset: [2; 16],
                    ownership_component: Some(1),
                    position_component: Some(2),
                    delayed_events: Vec::new(),
                    lasts_s: 30.0,
                    hits,
                    fields: Vec::new(),
                }),
            },
        };
        for archetype in &mut data.archetypes {
            archetype.launcher = Some(launcher.clone());
        }
        let mut world = range_with(data);
        world.ground = Arc::new(FlatGround(place(&mut world).z));
        world
    }

    /// The fire of a fire cannon: 0.5 s between two hits, for 4 s, 4 m wide.
    fn fire(base_damage: Option<u32>) -> LauncherHit {
        LauncherHit {
            table: 0,
            row: 0,
            base_damage,
            radius_m: 4.0,
            every_s: Some(0.5),
            from_s: 0.0,
            until_s: 4.0,
            structures: true,
            spares_downed: false,
        }
    }

    fn place(world: &mut SimWorld) -> Position {
        world.player_place(1).expect("player")
    }

    fn put(world: &mut SimWorld, at: Position) {
        let entity = world.player_by_number(1).expect("player");
        let limits = world.settings.limits;
        world.world.get_mut::<Body>(entity).expect("body").motion = Motion::new(at, NOW, &limits);
    }

    /// The times and the amounts of the hits on player 1 up to `until_ms`, from a shot at
    /// `target`.
    fn hits_of(
        world: &mut SimWorld,
        target: Position,
        until_ms: u64,
        mut each: impl FnMut(&mut SimWorld, u64),
    ) -> Vec<(u64, u32)> {
        world.shoot_launcher(mob_entity(0), target, NOW);
        let mut hits = Vec::new();
        for ms in (0..until_ms).step_by(usize::try_from(TICK_MS).expect("a tick")) {
            each(world, ms);
            for outcome in world.tick_launchers(NOW + ms) {
                if let AttackOutcome::Hit { amount, .. } = outcome {
                    hits.push((ms, amount));
                }
            }
        }
        hits
    }

    #[test]
    fn a_fire_burns_who_stands_in_it_each_half_second_for_four() {
        const RUN_MS: u64 = 12_000;
        const AWAY_M: f32 = 60.0;
        let mut world = world_with(ANGLE_DEG, &[fire(Some(10))]);
        let target = Position {
            y: place(&mut world).y + AWAY_M,
            ..place(&mut world)
        };
        put(&mut world, target);
        let hits = hits_of(&mut world, target, RUN_MS, |_, _| {});
        let from_ms = hits.first().expect("it burns").0;
        let after: Vec<u64> = hits.iter().map(|(ms, _)| ms - from_ms).collect();
        assert_eq!(after.len(), 8, "{hits:?}");
        for (index, ms) in (0_u64..).zip(after) {
            assert!(ms.abs_diff(index * 500) <= TICK_MS, "{hits:?}");
        }
        assert!(world.launches.areas.is_empty(), "it burned out");
        let mut world = world_with(ANGLE_DEG, &[fire(Some(20))]);
        put(&mut world, target);
        let twice = hits_of(&mut world, target, RUN_MS, |_, _| {});
        assert!(
            twice[0].1.abs_diff(hits[0].1 * 2) <= 1,
            "by its own base damage"
        );
        let mut world = world_with(ANGLE_DEG, &[fire(Some(10))]);
        put(&mut world, target);
        let left = hits_of(&mut world, target, RUN_MS, |world, ms| {
            if ms >= from_ms + 1_100 {
                put(
                    world,
                    Position {
                        x: target.x + 5.0,
                        ..target
                    },
                );
            }
        });
        assert_eq!(left.len(), 3, "one who walks out is safe");
    }

    #[test]
    fn a_shot_without_a_fire_hits_the_first_player_on_its_way() {
        const LEVEL_DEG: f32 = 0.0;
        const RUN_MS: u64 = 3_000;
        let mut world = world_with(LEVEL_DEG, &[]);
        let player = place(&mut world);
        let target = Position {
            x: player.x + 30.0,
            ..player
        };
        world.shoot_launcher(mob_entity(0), target, NOW);
        let shot = world.launches.shots.pop().expect("a shot");
        let on_way = shot.flight.place(shot.flying.hit.after_s * 0.95);
        put(
            &mut world,
            Position {
                z: on_way.z - 1.0,
                ..on_way
            },
        );
        let hits = hits_of(&mut world, target, RUN_MS, |_, _| {});
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(world.launches.shots.is_empty(), "it ends there");
    }

    /// The field that the core of Yonas leaves (`ai_yonas_ranged_aoe`): on from 1 to 8 s, 2.5 m
    /// wide, its effects half a second after the entry, and they go with who leaves.
    #[test]
    fn a_field_gives_its_effects_to_who_stays_in_it() {
        const LANDS_BY_MS: u64 = 2_000;
        let field = |effect| LauncherField {
            effects: vec![effect],
            radius_m: 2.5,
            remove_on_exit: true,
            initial_delay_ms: 500,
            reapply_ms: 0,
            from_s: 1.0,
            until_s: 8.0,
        };
        let mut world = world_with(ANGLE_DEG, &[]);
        let effect = world.mobs.ai().data().name_id(TEST_MOB_ROW);
        let effect = effect.expect("a name");
        let at = place(&mut world);
        let run = FieldRun {
            at,
            opens_ms: NOW + 1_000,
            closes_ms: NOW + 8_000,
            field: field(effect),
            open: None,
        };
        let area = world.launch_field(&run.field, at);
        assert_eq!(area.effects, [TEST_MOB_ROW]);
        assert!(
            area.contains([at.x + 2.4, at.y, at.z]) && !area.contains([at.x + 2.6, at.y, at.z])
        );
        world.launches.fields.push(run);
        world.tick_launch_fields(NOW + 999);
        assert_eq!(world.launches.fields[0].open, None, "it waits a second");
        world.tick_launch_fields(NOW + LANDS_BY_MS);
        assert!(world.launches.fields[0].open.is_some());
        world.tick_launch_fields(NOW + 8_000);
        assert!(world.launches.fields.is_empty(), "it goes at 8 s");
    }
}
