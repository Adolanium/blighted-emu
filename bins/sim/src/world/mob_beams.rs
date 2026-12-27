// SPDX-License-Identifier: AGPL-3.0-or-later
//! The beams of the mobs: a boss's tree switches one on, its clients draw it, and it hurts who
//! stands in it until the tree switches it off, or the mob dies, is stunned or starts a leash
//! reset.
//!
//! Observed (retail, 3,693 beam runs):
//!
//! - **On the wire**: one change when it goes on, one when it goes off, no place between them.
//!   Each goes out three times, a bundle apart.
//! - **Its end** (client, `FUN_1467f7390`): the middle of its target (aim mode 1), its length
//!   straight ahead of the thing it starts from (2), along its bone (5), or a point that walks
//!   after the target at the beam's speed from the target's place at the start (6).
//! - **Its hits**: the first within a tick or two of the start, the next ones each time its rate
//!   is over, at the next tick: a cyclops hits each 0.265 s with a rate of 0.25 s. The hit names
//!   no place of its attacker. A player a metre or more aside took none in 28 runs.
//!
//! Inferred: a beam whose collision filter meets the walls ends at the first solid on its way;
//! one clock times the hits of all who stand in it, and it waits while nobody does.

use std::collections::HashMap;

use nw_ai::data::{Beam, BeamSource};
use nw_content::player_attacks::ShapeKind;
use nw_formats::rigid::{Rigid, Vec3, add, length, rotate, scale, sub};
use nw_messages::NS_PER_MS;
use nw_messages::beam_attack::{BEAM_ATTACK_TYPE_INDEX, BeamElement, beam_change};
use nw_messages::{BundleMember, MemberState, MessageError, raw_id_of_entity};
use nw_sim_core::Position;

use super::hit_shape::{PLAYER_CAPSULE, SweptShape, body_frame};
use super::mob_shot::RowHit;
use super::projectile::line_meets_level;
use super::{Body, Player, SimWorld, server_time_of};
use crate::combat::AttackOutcome;
use crate::mob_ai::{BeamAim, BeamOrder};
use crate::player_content::MobLook;

/// `AimMode`: the target.
const AT_TARGET: u32 = 1;
/// `AimMode`: a walk after the target.
const AFTER_TARGET: u32 = 6;
/// The middle of a target over its place. Observed: 1.12 to 1.30 m over the feet of the
/// recorded player at the start of 8 cyclops beams.
const TARGET_MIDDLE_M: f32 = 1.24;
const MS_PER_SECOND: f32 = 1_000.0;
/// The version of a list on a mob's card (`content-tool`'s `FIRST_LIST_VERSION`).
pub(super) const CARD_LIST_VERSION: u64 = 2;
/// How many bundles carry one change.
pub(super) const CHANGE_SENDS: u8 = 3;

/// A beam that is on.
#[derive(Debug, Clone, PartialEq)]
struct LiveBeam {
    beam: Beam,
    aim: BeamAim,
    /// The point that walks after its target.
    walker: Option<Vec3>,
    /// When it last stepped.
    stepped_ms: u64,
    next_hit_ms: u64,
}

/// A beam as the clients of its mob have it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ShownBeam {
    /// Its place in the list.
    index: u32,
    /// The list version of its last change.
    version: u64,
    element: BeamElement,
}

/// The beams that a mob showed, on or off, and the entity they aim at.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ShownBeams {
    beams: Vec<ShownBeam>,
    target: Option<u64>,
}

/// What the clients of a mob got of its beams, and how many bundles still carry it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ToldBeams {
    /// The place and the version of each beam.
    beams: Vec<(u32, u64, u8)>,
    target: Option<u64>,
    target_sends: u8,
}

/// The beams on the card of a mob.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct CardBeams {
    shown: ShownBeams,
    /// The places of the beams that changed.
    changed: Vec<u32>,
    target_changed: bool,
}

/// The beams of one mob.
#[derive(Debug, Default)]
struct OneMob {
    live: Vec<LiveBeam>,
    shown: ShownBeams,
}

/// The beams of the mobs, by entity number.
#[derive(Debug, Default)]
pub(super) struct MobBeams(HashMap<u64, OneMob>);

impl MobBeams {
    /// The beams that mob `mob` showed.
    fn shown(&self, mob: u64) -> ShownBeams {
        self.0
            .get(&mob)
            .map(|one| one.shown.clone())
            .unwrap_or_default()
    }
}

impl ShownBeams {
    /// The beam at place `index` changed to `element`.
    fn change(&mut self, index: u32, element: BeamElement) {
        let last = self.beams.iter().map(|beam| beam.version).max();
        let now = ShownBeam {
            index,
            version: last.unwrap_or(CARD_LIST_VERSION) + 1,
            element,
        };
        match self.beams.iter_mut().find(|beam| beam.index == index) {
            Some(beam) => *beam = now,
            None => self.beams.push(now),
        }
    }

    /// Whether a beam is on.
    fn any_on(&self) -> bool {
        self.beams.iter().any(|beam| beam.element.active)
    }
}

impl OneMob {
    /// The beam at place `index` goes off at `clock_ns`. Observed: retail keeps its places.
    fn end(&mut self, index: u32, clock_ns: u64) {
        self.live.retain(|live| live.beam.index != index);
        let on = self
            .shown
            .beams
            .iter()
            .find(|beam| beam.index == index && beam.element.active);
        if let Some(element) = on.map(|beam| beam.element) {
            let off = BeamElement {
                active: false,
                aim_mode: 0,
                clock_ns,
                ..element
            };
            self.shown.change(index, off);
        }
        if !self.shown.any_on() {
            self.shown.target = None;
        }
    }

    /// All its beams go off at `clock_ns`.
    fn end_all(&mut self, clock_ns: u64) {
        let on: Vec<u32> = self.live.iter().map(|live| live.beam.index).collect();
        for index in on {
            self.end(index, clock_ns);
        }
    }
}

impl ToldBeams {
    /// What the card of a mob with the beams `shown` tells its clients now.
    pub(super) fn tell(&mut self, shown: ShownBeams) -> CardBeams {
        let mut changed = Vec::new();
        for beam in &shown.beams {
            let told = self.beams.iter_mut().find(|told| told.0 == beam.index);
            let sends = match told {
                Some(told) => {
                    if told.1 != beam.version {
                        (told.1, told.2) = (beam.version, CHANGE_SENDS);
                    }
                    &mut told.2
                }
                // a beam that was off before anyone looked is no news
                None if !beam.element.active => continue,
                None => {
                    self.beams.push((beam.index, beam.version, CHANGE_SENDS));
                    let Some(told) = self.beams.last_mut() else {
                        continue;
                    };
                    &mut told.2
                }
            };
            if *sends > 0 {
                *sends -= 1;
                changed.push(beam.index);
            }
        }
        if self.target != shown.target {
            self.target = shown.target;
            self.target_sends = CHANGE_SENDS;
        }
        let target_changed = self.target_sends > 0 && self.target.is_some();
        self.target_sends = self.target_sends.saturating_sub(1);
        CardBeams {
            shown,
            changed,
            target_changed,
        }
    }
}

impl CardBeams {
    /// No beams.
    pub(super) const fn new() -> Self {
        Self {
            shown: ShownBeams {
                beams: Vec::new(),
                target: None,
            },
            changed: Vec::new(),
            target_changed: false,
        }
    }

    /// The state of the beams for the clients of a mob that looks like `look`, on the component
    /// of its prefab: those that are on for a client that gets its card (`carded`), else what
    /// changed. `None`: there is nothing to tell.
    pub(super) fn member(
        &self,
        look: &MobLook,
        carded: bool,
    ) -> Result<Option<BundleMember>, MessageError> {
        let tells = |beam: &&ShownBeam| {
            (carded && beam.element.active) || self.changed.contains(&beam.index)
        };
        let mut told: Vec<&ShownBeam> = self.shown.beams.iter().filter(tells).collect();
        told.sort_by_key(|beam| beam.index);
        let target = self
            .shown
            .target
            .filter(|_| carded || self.target_changed)
            .map(raw_id_of_entity);
        if told.is_empty() && target.is_none() {
            return Ok(None);
        }
        let component = look
            .first
            .iter()
            .find(|member| member.state.type_index() == BEAM_ATTACK_TYPE_INDEX)
            .map(|member| member.component);
        let Some(component) = component else {
            return Ok(None);
        };
        let version = told.iter().map(|beam| beam.version).max().unwrap_or(0);
        let changes: Vec<_> = told.iter().map(|beam| (beam.index, beam.element)).collect();
        Ok(Some(BundleMember {
            component,
            state: MemberState::Recorded {
                class: BEAM_ATTACK_TYPE_INDEX,
                body: beam_change(version, &changes, target)?,
            },
        }))
    }
}

/// The place and the way straight ahead of a beam that starts at `source` of a mob whose body is
/// at `frame` with a model of `model_scale`.
fn placed(source: BeamSource, frame: &Rigid, model_scale: f32) -> (Vec3, Vec3) {
    (
        frame.apply(scale(source.at, model_scale)),
        rotate(frame.rotation, scale(source.ahead, model_scale)),
    )
}

/// `from` moved toward `to` by at most `step_m`.
fn walked(from: Vec3, to: Vec3, step_m: f32) -> Vec3 {
    let way = sub(to, from);
    let away_m = length(way);
    if away_m <= step_m {
        to
    } else {
        add(from, scale(way, step_m / away_m))
    }
}

const fn position_of([x, y, z]: Vec3) -> Position {
    Position { x, y, z }
}

impl SimWorld {
    /// The mobs' trees switched beams since the last tick, and the beams that are on step to
    /// `now_ms`: the hits on the players in them.
    pub(super) fn tick_mob_beams(&mut self, now_ms: u64) -> Vec<AttackOutcome> {
        for (mob, order) in self.mobs.take_beam_orders() {
            self.switch_beam(mob, order, now_ms);
        }
        let mut hits = Vec::new();
        let mut all = std::mem::take(&mut self.mob_beams.0);
        all.retain(|mob, one| {
            let Some(health) = self.mobs.health(*mob) else {
                return false;
            };
            if health == 0 || self.beam_is_lost(*mob) {
                one.end_all(self.beam_clock_ns(now_ms));
            }
            for live in &mut one.live {
                if !live.aim.locked {
                    live.aim.target = self.mobs.target(*mob).or(live.aim.target);
                }
                one.shown.target = live.aim.target;
                hits.extend(self.step_beam(*mob, live, now_ms));
            }
            true
        });
        self.mob_beams.0 = all;
        hits
    }

    /// A stun takes the attack of `mob` and a leash reset ends its fight: its tree may never
    /// come to the node that switches the beam off.
    fn beam_is_lost(&self, mob: u64) -> bool {
        let stunned = self
            .mob_effects
            .get(&mob)
            .is_some_and(|effects| !effects.control(&self.content.status_effects).may_fight());
        stunned
            || self
                .mobs
                .get(mob)
                .is_some_and(|found| found.returning(self.mobs.ai()))
    }

    /// The tree of `mob` gave `order` at `now_ms`.
    fn switch_beam(&mut self, mob: u64, order: BeamOrder, now_ms: u64) {
        let Some(beam) = self.mobs.beam(mob, order.beam).cloned() else {
            return;
        };
        let clock_ns = self.beam_clock_ns(now_ms);
        let Some(aim) = order.aim else {
            if let Some(one) = self.mob_beams.0.get_mut(&mob) {
                one.end(beam.index, clock_ns);
            }
            return;
        };
        let Some((start, _)) = self.beam_start(mob, &beam, now_ms) else {
            return;
        };
        let walker = if aim.mode == AFTER_TARGET {
            self.beam_target(aim.target)
        } else {
            None
        };
        let element = BeamElement {
            active: true,
            aim_mode: aim.mode,
            clock_ns,
            walks_from: walker.unwrap_or_default(),
            start,
        };
        tracing::debug!(
            mob,
            beam = beam.index,
            aim = aim.mode,
            target = aim.target,
            "mob beam on"
        );
        let one = self.mob_beams.0.entry(mob).or_default();
        one.live.retain(|live| live.beam.index != beam.index);
        one.shown.change(beam.index, element);
        one.shown.target = aim.target;
        one.live.push(LiveBeam {
            next_hit_ms: now_ms + u64::from(beam.delay_ms),
            beam,
            aim,
            walker,
            stepped_ms: now_ms,
        });
    }

    /// Where `beam` of `mob` starts at `now_ms`, and its way straight ahead.
    fn beam_start(&self, mob: u64, beam: &Beam, now_ms: u64) -> Option<(Vec3, Vec3)> {
        let tree = self.mobs.tree(mob)?;
        let (at, _) = self.mobs.places(mob)?;
        Some(placed(
            tree.beam_source(beam, now_ms),
            &body_frame(at, tree.yaw()),
            tree.scale(),
        ))
    }

    /// The middle of the mob or player `target`.
    fn beam_target(&mut self, target: Option<u64>) -> Option<Vec3> {
        let target = target?;
        let at = match self.mobs.places(target) {
            Some((at, _)) => at,
            None => self.player_place(target)?,
        };
        Some([at.x, at.y, at.z + TARGET_MIDDLE_M])
    }

    /// The beam `live` of `mob` steps to `now_ms`: its hits on the players in it.
    fn step_beam(&mut self, mob: u64, live: &mut LiveBeam, now_ms: u64) -> Vec<AttackOutcome> {
        // A tick is some tens of milliseconds.
        #[allow(clippy::cast_precision_loss, reason = "a few milliseconds")]
        let step_s = now_ms.saturating_sub(live.stepped_ms) as f32 / MS_PER_SECOND;
        live.stepped_ms = now_ms;
        let target = self.beam_target(live.aim.target);
        if let (Some(walker), Some(target)) = (&mut live.walker, target) {
            *walker = walked(*walker, target, live.beam.speed_mps * step_s);
        }
        let Some(hit) = live.beam.hit.filter(|_| now_ms >= live.next_hit_ms) else {
            return Vec::new();
        };
        let Some((start, ahead)) = self.beam_start(mob, &live.beam, now_ms) else {
            return Vec::new();
        };
        let end = match live.aim.mode {
            AT_TARGET => target,
            AFTER_TARGET => live.walker,
            _ => Some(add(start, scale(ahead, live.beam.length_m))),
        };
        let Some(end) = end else {
            return Vec::new();
        };
        let met = self.players_in_beam(&live.beam, start, end, live.aim.target);
        if met.is_empty() {
            return Vec::new();
        }
        // A rate of a few tenths of a second.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let every_ms = (hit.every_s * MS_PER_SECOND) as u64;
        live.next_hit_ms = now_ms + every_ms;
        let data = self.mobs.ai().data();
        let (table, row) = (
            data.name(hit.table).to_owned(),
            data.name(hit.row).to_owned(),
        );
        met.into_iter()
            .filter_map(|player| {
                let blow = RowHit {
                    beam_block: Some(hit.block_stamina),
                    ..RowHit::of(&table, &row)
                };
                self.mob_row_hit(mob, player, blow, now_ms)
            })
            .collect()
    }

    /// The players, with their places, that `beam` touches from `start` to `end`: those of this
    /// sim, and its target when that is a player of the next one.
    fn players_in_beam(
        &mut self,
        beam: &Beam,
        start: Vec3,
        end: Vec3,
        target: Option<u64>,
    ) -> Vec<(u64, Position)> {
        let from = position_of(start);
        let way_m = length(sub(end, start));
        let end = if beam.stopped_by_walls && way_m > 0.0 {
            let way = scale(sub(end, start), way_m.recip());
            let wall = line_meets_level(&*self.ground, from, way_m, |along_m| {
                position_of(add(start, scale(way, along_m)))
            });
            wall.map_or(end, |at| [at.x, at.y, at.z])
        } else {
            end
        };
        let line = SweptShape {
            shape: ShapeKind::Sphere {
                radius_m: beam.radius_m,
            },
            from: Rigid::translation(start),
            to: Rigid::translation(end),
        };
        let touches = |feet| line.touches(feet, PLAYER_CAPSULE);
        let mut met: Vec<(u64, Position)> = self
            .players_met((from, way_m + beam.radius_m), touches)
            .into_iter()
            .filter_map(|entity| {
                let at = self.world.get::<Body>(entity)?.motion.position();
                Some((self.world.get::<Player>(entity)?.number, at))
            })
            .collect();
        let next_sim = target
            .filter(|number| self.player_by_number(*number).is_none())
            .and_then(|number| Some((number, self.player_place(number)?)))
            .filter(|(_, at)| touches(*at));
        met.extend(next_sim);
        met
    }

    /// The beams of `mob` for its clients.
    pub(super) fn beams_of(&self, mob: u64) -> ShownBeams {
        self.mob_beams.shown(mob)
    }

    /// `now_ms` on the server clock, ns.
    const fn beam_clock_ns(&self, now_ms: u64) -> u64 {
        server_time_of(now_ms, (self.server_ms_at, self.server_ms)) * NS_PER_MS
    }
}

#[cfg(test)]
mod tests {
    use nw_ai::data::BeamHit;
    use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
    use nw_sim_core::Motion;

    use super::*;
    use crate::config::TICK_MS;
    use crate::mob_ai::test_support::{TEST_LEASH_M, TEST_MOB_ROW, TEST_MOB_TABLE};
    use crate::mobs::mob_entity;
    use crate::world::passives::tests::effect_row;
    use crate::world::tests::{NOW, join, table, test_spawn, tick, world_with_spawns};

    const MOB_X: f32 = 1024.0;
    /// Player 1 stands this far east of the mob.
    const AWAY_M: f32 = 8.0;
    /// `m_beamSpeed` and `m_damageRate` of the cyclops's `EyeBeam`.
    const SPEED_MPS: f32 = 4.0;
    const EVERY_S: f32 = 0.25;
    const EYE_M: f32 = 3.7;
    const CLOCK_NS: u64 = 7;

    fn mob() -> u64 {
        mob_entity(0)
    }

    /// A mob with player 1 [`AWAY_M`] east of it.
    fn pair() -> SimWorld {
        let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, MOB_X + AWAY_M);
        world
    }

    fn place(world: &mut SimWorld) -> Position {
        world.player_place(1).expect("player")
    }

    fn put(world: &mut SimWorld, at: Position) {
        let entity = world.player_by_number(1).expect("player");
        let limits = world.settings.limits;
        world.world.get_mut::<Body>(entity).expect("body").motion = Motion::new(at, NOW, &limits);
    }

    /// The `EyeBeam` of a cyclops is on, aimed at player 1 in `mode`.
    fn switch_on(world: &mut SimWorld, mode: u32) {
        let data = world.mobs.ai().data();
        let name = |text: &str| data.name_id(text).expect("a name of the test data");
        let beam = Beam {
            name: 0,
            index: 0,
            source: BeamSource {
                at: [0.0, 0.0, EYE_M],
                ahead: [0.0, 1.0, 0.0],
            },
            length_m: 100.0,
            radius_m: 0.25,
            speed_mps: SPEED_MPS,
            delay_ms: 0,
            stopped_by_walls: true,
            hit: Some(BeamHit {
                table: name(TEST_MOB_TABLE),
                row: name(TEST_MOB_ROW),
                every_s: EVERY_S,
                block_stamina: 100.0,
            }),
        };
        let mut one = OneMob::default();
        one.shown.change(0, on());
        one.live.push(LiveBeam {
            beam,
            aim: BeamAim {
                mode,
                target: Some(1),
                locked: true,
            },
            walker: (mode == AFTER_TARGET).then(|| world.beam_target(Some(1)).expect("target")),
            stepped_ms: NOW,
            next_hit_ms: NOW,
        });
        world.mob_beams.0.insert(mob(), one);
    }

    const fn on() -> BeamElement {
        BeamElement {
            active: true,
            aim_mode: AFTER_TARGET,
            clock_ns: CLOCK_NS,
            walks_from: [0.0; 3],
            start: [0.0; 3],
        }
    }

    /// The ticks after the start, of `ticks`, in which the beam hits; `walk` puts the player
    /// somewhere before each.
    fn hit_ticks(
        world: &mut SimWorld,
        ticks: std::ops::Range<u64>,
        walk: impl Fn(u64) -> Option<Position>,
    ) -> Vec<u64> {
        ticks
            .filter(|tick| {
                if let Some(at) = walk(*tick) {
                    put(world, at);
                }
                !world.tick_mob_beams(NOW + tick * TICK_MS).is_empty()
            })
            .collect()
    }

    /// Retail (recording 467, from 148.430 s): the first hit 29 ms after the beam goes on, then
    /// one each 0.265 s.
    #[test]
    fn a_beam_hits_at_once_and_then_at_its_rate() {
        for mode in [AT_TARGET, AFTER_TARGET] {
            let mut world = pair();
            switch_on(&mut world, mode);
            assert_eq!(hit_ticks(&mut world, 0..25, |_| None), [0, 8, 16, 24]);
        }
    }

    /// Retail: a player who is 1 m or more beside the beam takes no hit (28 cyclops beams). A
    /// player who runs is faster than the 4 m/s of its end.
    #[test]
    fn a_beam_that_walks_loses_a_player_who_runs_across_it() {
        const RUN_MPS: f32 = 7.0;
        let mut world = pair();
        let from = place(&mut world);
        switch_on(&mut world, AFTER_TARGET);
        #[allow(clippy::cast_precision_loss, reason = "a few ticks")]
        let run = |tick: u64| {
            let north_m = (tick * TICK_MS) as f32 / MS_PER_SECOND * RUN_MPS;
            Some(Position {
                y: from.y + north_m,
                ..from
            })
        };
        assert_eq!(hit_ticks(&mut world, 0..60, run), [0]);
        let mut world = pair();
        switch_on(&mut world, AT_TARGET);
        assert_eq!(
            hit_ticks(&mut world, 0..25, run),
            [0, 8, 16, 24],
            "one that holds its target does not"
        );
    }

    #[test]
    fn a_beam_ahead_hits_who_stands_in_its_way_only() {
        const AHEAD: u32 = 2;
        let mut world = pair();
        switch_on(&mut world, AHEAD);
        let live = &world.mob_beams.0[&mob()].live[0];
        let (start, ahead) = world.beam_start(mob(), &live.beam, NOW).expect("a start");
        let way = |along_m: f32| {
            let [x, y, z] = add(start, scale(ahead, along_m));
            Position {
                x,
                y,
                z: z - TARGET_MIDDLE_M,
            }
        };
        let aside = Position {
            x: way(5.0).x + ahead[1],
            y: way(5.0).y - ahead[0],
            ..way(5.0)
        };
        assert_eq!(hit_ticks(&mut world, 0..5, |_| Some(aside)), [0_u64; 0]);
        assert_eq!(hit_ticks(&mut world, 5..10, |_| Some(way(5.0))), [5]);
    }

    #[test]
    fn a_beam_ends_with_its_mob_and_its_clients_hear_it() {
        let mut world = pair();
        switch_on(&mut world, AT_TARGET);
        world.tick_mob_beams(NOW);
        assert!(world.beams_of(mob()).any_on());
        let health = &mut world.mobs.get_mut(mob()).expect("mob").health;
        health.take(health.max());
        assert_eq!(hit_ticks(&mut world, 1..20, |_| None), [0_u64; 0]);
        let shown = world.beams_of(mob());
        assert!(!shown.any_on());
        assert_eq!(shown.beams[0].version, CARD_LIST_VERSION + 2);
        assert_eq!(shown.target, None);
    }

    #[test]
    fn a_stun_takes_the_beam_off() {
        const STUN: &str = "AI_Stun_2sec";
        let mut world = pair();
        let content = std::sync::Arc::make_mut(&mut world.content);
        content.status_effects = StatusEffectRules::build(StatusEffectSource {
            effects: vec![EffectSourceRow {
                base_duration_s: Some(2.0),
                categories: Some("Debuff+Stun+CC".to_owned()),
                ..effect_row(STUN)
            }],
            ..StatusEffectSource::default()
        });
        switch_on(&mut world, AT_TARGET);
        let rules = world.content.status_effects.clone();
        let server_ms = world.server_ms;
        assert!(world.mob_effects.entry(mob()).or_default().add_by_id(
            &rules,
            STUN,
            1.0,
            mob(),
            server_ms
        ));
        assert_eq!(hit_ticks(&mut world, 0..20, |_| None), [0_u64; 0]);
        assert!(!world.beams_of(mob()).any_on());
    }

    #[test]
    fn a_leash_reset_takes_the_beam_off() {
        const PAST_M: f32 = 5.0;
        let mut world = pair();
        switch_on(&mut world, AT_TARGET);
        world.mobs.get_mut(mob()).expect("mob").position.x += TEST_LEASH_M + PAST_M;
        tick(&mut world, NOW + TICK_MS);
        let found = world.mobs.get(mob()).expect("mob");
        assert!(found.returning(world.mobs.ai()), "past its leash");
        tick(&mut world, NOW + 2 * TICK_MS);
        assert!(!world.beams_of(mob()).any_on());
    }

    /// Retail sends a change three times.
    #[test]
    fn a_change_goes_out_three_times_and_a_beam_off_before_is_no_news() {
        let mut told = ToldBeams::default();
        let mut one = OneMob::default();
        one.shown.change(0, on());
        one.shown.target = Some(1);
        let mut news = |shown: &ShownBeams| {
            (0..5)
                .map(|_| told.tell(shown.clone()))
                .take_while(|card| !card.changed.is_empty())
                .count()
        };
        assert_eq!(news(&one.shown), usize::from(CHANGE_SENDS));
        one.end(0, CLOCK_NS + 1);
        let off = one.shown.beams[0].element;
        assert_eq!((off.active, off.aim_mode), (false, 0));
        assert_eq!(news(&one.shown), usize::from(CHANGE_SENDS));
        let card = ToldBeams::default().tell(one.shown.clone());
        assert_eq!(card.changed, [0_u32; 0], "who comes later never saw it");
        assert!(!card.target_changed);
    }
}
