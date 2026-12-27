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
//! - **The things of a spell** shoot too, as the suns of Horus and of the scarab: the hit names the
//!   sun, with the damage of its mob. The end of a line (3) walks on the ground of the caster, 5 to
//!   23 m from it along the way to the sun (6 of 6 razing beams); a circle (7) of no angles is the
//!   point straight below (52 of 52 beams of the small suns).
//!
//! Inferred: a beam whose collision filter meets the walls ends at the first solid on its way;
//! one clock times the hits of all who stand in it, and it waits while nobody does.

use std::collections::HashMap;

use nw_ai::data::{Beam, BeamSource};
use nw_content::player_attacks::ShapeKind;
use nw_formats::rigid::{Rigid, Vec3, add, length, rotate, scale, sub};
use nw_messages::NS_PER_MS;
use nw_messages::beam_attack::{BEAM_ATTACK_TYPE_INDEX, BeamElement, beam_change, beam_list};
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
/// `AimMode`: a walk along a line on the ground.
const ALONG_LINE: u32 = 3;
/// `AimMode`: a walk after the target.
const AFTER_TARGET: u32 = 6;
/// `AimMode`: a circle around the point below.
const IN_CIRCLE: u32 = 7;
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
    /// The point that walks.
    walker: Option<Vec3>,
    /// Where a line ends.
    line_end: Option<Vec3>,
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
    /// what the clients of a thing of a spell got
    told: ShownBeams,
    /// how many places the list of a thing has
    places: usize,
}

/// The line of a beam on the ground.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Line {
    /// the place of the caster
    start: Vec3,
    /// from there to the beam, on the ground
    way: Vec3,
}

/// The beams of the mobs and of the things of their spells, by entity number.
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

    /// the state of all `places` beams on `component`
    fn whole(&self, component: u64, places: usize) -> Result<BundleMember, MessageError> {
        let mut all = vec![BeamElement::default(); places];
        for beam in &self.beams {
            let place = usize::try_from(beam.index).ok();
            if let Some(element) = place.and_then(|place| all.get_mut(place)) {
                *element = beam.element;
            }
        }
        let version = self.beams.iter().map(|beam| beam.version).max();
        let version = version.unwrap_or(CARD_LIST_VERSION);
        let body = beam_list(version, all, self.target.map(raw_id_of_entity))?;
        Ok(beams_on(component, body))
    }
}

/// The state `body` of the beams on `component`.
const fn beams_on(component: u64, body: Vec<u8>) -> BundleMember {
    BundleMember {
        component,
        state: MemberState::Recorded {
            class: BEAM_ATTACK_TYPE_INDEX,
            body,
        },
    }
}

/// The component of the beams among the `members` of a card.
fn beam_component(members: &[BundleMember]) -> Option<u64> {
    members
        .iter()
        .find(|member| member.state.type_index() == BEAM_ATTACK_TYPE_INDEX)
        .map(|member| member.component)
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
        let Some(component) = beam_component(&look.first) else {
            return Ok(None);
        };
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
        let version = told.iter().map(|beam| beam.version).max().unwrap_or(0);
        let changes: Vec<_> = told.iter().map(|beam| (beam.index, beam.element)).collect();
        Ok(Some(beams_on(
            component,
            beam_change(version, &changes, target)?,
        )))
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

impl Line {
    /// The line of a beam that starts at `beam`, of a caster at `caster`.
    fn of(caster: Position, beam: Vec3) -> Self {
        let start = [caster.x, caster.y, caster.z];
        let [east, north, _] = sub(beam, start);
        Self {
            start,
            way: [east, north, 0.0],
        }
    }

    /// The point `aside` metres to the right and `along` metres on. Observed (client,
    /// `FUN_146862c40`): the way counts as one of 1 m
    fn point(&self, [aside, along]: [f32; 2]) -> Vec3 {
        let way_m = length(self.way);
        if way_m <= f32::EPSILON {
            return self.start;
        }
        let [east, north, _] = scale(self.way, way_m.recip());
        let off = [
            east * along + north * aside,
            north * along - east * aside,
            0.0,
        ];
        add(self.start, off)
    }
}

impl SimWorld {
    /// The trees of the mobs and of their things switched beams since the last tick, and the beams
    /// that are on step to `now_ms`: the hits on the players in them.
    pub(super) fn tick_mob_beams(&mut self, now_ms: u64) -> Vec<AttackOutcome> {
        for (mob, order) in self.mobs.take_beam_orders() {
            self.switch_beam(mob, order, now_ms);
        }
        let mut hits = Vec::new();
        let mut all = std::mem::take(&mut self.mob_beams.0);
        all.retain(|mob, one| {
            let health = self.mobs.health(*mob);
            let is_thing = health.is_none();
            let broke = is_thing && !self.mobs.thinks(*mob);
            if broke || health == Some(0) || self.beam_is_lost(*mob) {
                one.end_all(self.beam_clock_ns(now_ms));
            }
            for live in &mut one.live {
                if !live.aim.locked {
                    live.aim.target = self.mobs.aims_at(*mob).or(live.aim.target);
                }
                one.shown.target = live.aim.target;
                hits.extend(self.step_beam(*mob, live, now_ms));
            }
            if is_thing {
                self.tell_thing_beams(*mob, one);
            }
            !broke
        });
        self.mob_beams.0 = all;
        hits
    }

    /// A stun takes the attack of `mob` and a leash reset ends its fight: its tree may never
    /// come to the node that switches the beam off. A thing loses its beams as its mob goes home or
    /// is gone.
    fn beam_is_lost(&self, mob: u64) -> bool {
        let stunned = self
            .mob_effects
            .get(&mob)
            .is_some_and(|effects| !effects.control(&self.content.status_effects).may_fight());
        let master = self.mobs.get(self.mobs.master_of(mob));
        stunned || master.is_none_or(|found| found.returning(self.mobs.ai()))
    }

    /// The clients of the thing `thing` of a spell get its beams `one` when they changed. Observed:
    /// retail sends all of its list, off or on
    fn tell_thing_beams(&mut self, thing: u64, one: &mut OneMob) {
        // a broken one has no tree any more, but its clients still have its list
        one.places = one.places.max(self.mobs.beams(thing).len());
        if one.shown == one.told {
            return;
        }
        one.told = one.shown.clone();
        let Some(component) = beam_component(self.members_of_thing(thing)) else {
            return;
        };
        match one.shown.whole(component, one.places) {
            Ok(whole) => self.show_states(thing, vec![whole]),
            Err(error) => {
                tracing::warn!(thing, %error, "the beams of a thing cannot be written");
            }
        }
    }

    /// The tree of `mob`, or of a thing of its spell, gave `order` at `now_ms`.
    fn switch_beam(&mut self, mob: u64, order: BeamOrder, now_ms: u64) {
        let Some(beam) = self.mobs.beam(mob, order.beam).cloned() else {
            return;
        };
        let clock_ns = self.beam_clock_ns(now_ms);
        let Some(mut aim) = order.aim else {
            if let Some(one) = self.mob_beams.0.get_mut(&mob) {
                one.end(beam.index, clock_ns);
            }
            return;
        };
        let Some((start, _)) = self.beam_start(mob, &beam, now_ms) else {
            return;
        };
        aim.target = aim.target.or_else(|| self.mobs.aims_at(mob));
        let caster = self.mobs.places(self.mobs.master_of(mob));
        let line = caster
            .filter(|_| aim.mode == ALONG_LINE)
            .map(|(at, _)| Line::of(at, start));
        let [line_from, line_to] = beam.line_m;
        let walker = match aim.mode {
            AFTER_TARGET => self.beam_target(aim.target),
            ALONG_LINE => line.map(|line| line.point(line_from)),
            IN_CIRCLE => Some(sub(start, [0.0, 0.0, beam.length_m])),
            _ => None,
        };
        let shown_line = line.unwrap_or_default();
        let element = BeamElement {
            active: true,
            aim_mode: aim.mode,
            clock_ns,
            walks_from: walker.unwrap_or_default(),
            line_start: shown_line.start,
            line_way: shown_line.way,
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
            line_end: line.map(|line| line.point(line_to)),
            stepped_ms: now_ms,
        });
    }

    /// Where `beam` of `mob` starts at `now_ms`, and its way straight ahead.
    fn beam_start(&self, mob: u64, beam: &Beam, now_ms: u64) -> Option<(Vec3, Vec3)> {
        let (at, yaw, size) = self.mobs.launcher_stance(mob)?;
        let source = self.mobs.beam_source(mob, beam, now_ms)?;
        Some(placed(source, &body_frame(at, yaw), size))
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
        let goes_to = match live.aim.mode {
            AFTER_TARGET => target,
            _ => live.line_end,
        };
        if let (Some(walker), Some(goes_to)) = (&mut live.walker, goes_to) {
            *walker = walked(*walker, goes_to, live.beam.speed_mps * step_s);
        }
        let Some(hit) = live.beam.hit.filter(|_| now_ms >= live.next_hit_ms) else {
            return Vec::new();
        };
        let Some((start, ahead)) = self.beam_start(mob, &live.beam, now_ms) else {
            return Vec::new();
        };
        let end = match live.aim.mode {
            AT_TARGET => target,
            ALONG_LINE | AFTER_TARGET | IN_CIRCLE => live.walker,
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
        let master = self.mobs.master_of(mob);
        met.into_iter()
            .filter_map(|player| {
                let blow = RowHit {
                    beam_block: Some(hit.block_stamina),
                    spares_downed: hit.spares_downed,
                    thing: (master != mob).then_some(mob),
                    ..RowHit::of(&table, &row)
                };
                self.mob_row_hit(master, player, blow, now_ms)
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
    use std::sync::Arc;

    use nw_ai::data::{AiData, BeamHit, Creature, TreeAsset, TreeRef};
    use nw_ai::node::{Children, Node, NodeId, NodeKind};
    use nw_ai::value::{Param, Value};
    use nw_content::combat::{MobSpell, SpellPlace};
    use nw_content::player_abilities::SpellRow;
    use nw_content::spell_slices::SpellSlices;
    use nw_content::status_effects::{
        Control, EffectSourceRow, StatusEffectRules, StatusEffectSource,
    };
    use nw_formats::objectstream::lowercase_crc32;
    use nw_messages::ServerMessage;
    use nw_sim_core::Motion;

    use super::*;
    use crate::combat::test_support::{TEST_MOB, test_source};
    use crate::config::TICK_MS;
    use crate::mob_ai::test_support::{
        TEST_LEASH_M, TEST_MOB_ROW, TEST_MOB_TABLE, test_ai_data, test_ai_with,
    };
    use crate::mobs::mob_entity;
    use crate::world::passives::tests::effect_row;
    use crate::world::spell_areas::tests::{bomb, world_with_ai};
    use crate::world::tests::{
        NOW, connection, join, messages_for, table, test_spawn, tick, world_with_spawns,
    };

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

    /// The `EyeBeam` of a cyclops, with the damage row of the test mob.
    fn eye_beam(data: &AiData) -> Beam {
        let name = |text: &str| data.name_id(text).expect("a name of the test data");
        Beam {
            name: 0,
            index: 0,
            source: BeamSource {
                at: [0.0, 0.0, EYE_M],
                ahead: [0.0, 1.0, 0.0],
            },
            length_m: 100.0,
            radius_m: 0.25,
            speed_mps: SPEED_MPS,
            line_m: [[0.0; 2]; 2],
            delay_ms: 0,
            stopped_by_walls: true,
            hit: Some(BeamHit {
                table: name(TEST_MOB_TABLE),
                row: name(TEST_MOB_ROW),
                every_s: EVERY_S,
                block_stamina: 100.0,
                spares_downed: false,
            }),
        }
    }

    /// The `EyeBeam` of a cyclops is on, aimed at player 1 in `mode`.
    fn switch_on(world: &mut SimWorld, mode: u32) {
        let beam = eye_beam(world.mobs.ai().data());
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
            line_end: None,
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
            line_start: [0.0; 3],
            line_way: [0.0; 3],
            start: [0.0; 3],
        }
    }

    /// The slice asset, the spell and the life of the scarab's razing beam.
    const SUN: [u8; 16] = [0x6f; 16];
    const SUN_SPELL: &str = "Anubian_Lotus_Scarab_Razing_Beam";
    const SUN_MS: i64 = 10_000;
    /// `CharRelPosOffsetZ` of its row.
    const SUN_UP_M: f32 = 3.15;
    /// The line and the speed of its beam.
    const LINE_M: [[f32; 2]; 2] = [[0.0, 5.0], [0.0, 23.0]];
    const LINE_MPS: f32 = 23.0;
    /// a sun comes, thinks and shoots once in this many ticks
    const FIRST_TICKS: u64 = 8;

    /// A tree that switches beam 0 on in `mode` and leaves it on, as that of the mammoth's.
    fn add_beam_tree(data: &mut AiData, mode: u32) -> TreeRef {
        let mut node = |kind| {
            data.nodes.push(Node {
                name: 0,
                utility: 0.0,
                interruptable: true,
                kind,
            });
            NodeId::try_from(data.nodes.len() - 1).expect("node id")
        };
        let steps = [
            node(NodeKind::SetBeam {
                beam: 0,
                active: true,
                aim_mode: Param::literal(Value::Int(i64::from(mode))),
                lock_target: false,
            }),
            node(NodeKind::Fake { indefinitely: true }),
        ];
        let children = Children {
            first: u32::try_from(data.child_ids.len()).expect("few"),
            count: 2,
        };
        data.child_ids.extend(steps);
        let root = NodeId::try_from(data.nodes.len()).expect("node id");
        data.nodes.push(Node {
            name: 0,
            utility: 0.0,
            interruptable: true,
            kind: NodeKind::Sequencer(children),
        });
        data.trees.push(TreeAsset {
            path: 0,
            root: Some(root),
            expanded_nodes: 3,
        });
        TreeRef {
            path: 0,
            tree: Some(u32::try_from(data.trees.len() - 1).expect("few")),
        }
    }

    /// The next `ticks` ticks of `world`: whom each hit on player 1 named, and from where.
    fn go_on(world: &mut SimWorld, ticks: u64) -> Vec<(u64, [u32; 3])> {
        let mut attackers = Vec::new();
        for _ in 0..ticks {
            let now_ms = world.last_now_ms + TICK_MS;
            let output = tick(world, now_ms);
            let told = messages_for(&output.messages, &connection(1));
            attackers.extend(told.into_iter().filter_map(|message| match message {
                ServerMessage::OnDamage(damage) => Some((damage.u64_c, damage.triple)),
                _ => None,
            }));
        }
        attackers
    }

    /// The sun of [`sun_world`].
    fn sun_of(world: &SimWorld) -> u64 {
        world.spell_entities.last().expect("a sun").0
    }

    /// A mob that fights player 1, who came [`AWAY_M`] east of it, and that cast a sun with a beam
    /// in `mode` over itself; the spell has the damage row of the beam too, as the scarab's.
    fn sun_world(mode: u32) -> SimWorld {
        let mut data = test_ai_data();
        let mut sun = data.archetypes[0].clone();
        sun.trees = vec![add_beam_tree(&mut data, mode)];
        sun.beams = vec![Beam {
            source: BeamSource {
                at: [0.0; 3],
                ahead: [0.0, 1.0, 0.0],
            },
            speed_mps: LINE_MPS,
            line_m: LINE_M,
            ..eye_beam(&data)
        }];
        data.archetypes.push(sun);
        data.creatures.push(Creature {
            asset: SUN,
            archetype: u32::try_from(data.archetypes.len() - 1).expect("few"),
        });
        data.creatures.sort_by_key(|creature| creature.asset);
        let ai = Arc::new(test_ai_with(data, &[TEST_MOB]));
        let spell = MobSpell {
            row: SpellRow {
                id: SUN_SPELL.to_owned(),
                radius_m: Some(2.0 * AWAY_M),
                duration_ms: Some(SUN_MS),
                damage_row: Some(TEST_MOB_ROW.to_owned()),
                ..bomb("Enemy")
            },
            ranged: false,
            table: Some(TEST_MOB_TABLE.to_owned()),
            channel_s: None,
            place: SpellPlace::default(),
        };
        let mut source = test_source();
        source.mob_spells.push(spell.clone());
        let mut world = world_with_ai(source, test_spawn(MOB_X), ai);
        // the member of a beam that never fired, as the slices have it
        let never = format!("09832e010100010201{}", "00".repeat(74));
        let slices = serde_json::json!({ "spells": [{
            "spell": lowercase_crc32(SUN_SPELL),
            "asset": hex::encode(SUN),
            "spell_component": null,
            "ownership_component": null,
            "position_component": 3,
            "members": [never],
            "unfilled": [],
        }]});
        Arc::make_mut(&mut world.content).spell_slices =
            SpellSlices::parse(&slices.to_string()).expect("slices");
        join(&mut world, 1, MOB_X + AWAY_M);
        tick(&mut world, NOW);
        for _ in 0..FIRST_TICKS {
            if world.mobs.target(mob()).is_none() {
                go_on(&mut world, 1);
            }
        }
        assert_eq!(world.mobs.target(mob()), Some(1));
        let at = world.mobs.places(mob()).expect("a mob").0;
        let over = Position {
            z: at.z + SUN_UP_M,
            ..at
        };
        let now_ms = world.last_now_ms;
        world.cast_mob_spell(mob(), &spell, None, (over, now_ms));
        world
    }

    /// Retail (529 and 967): each hit of a sun named the sun as its attacker and no place. The spell
    /// of the scarab's has the row of its beam, and it hurt once for each hit of the beam.
    #[test]
    fn the_beam_of_a_sun_hurts_in_the_name_of_the_sun() {
        let mut world = sun_world(AFTER_TARGET);
        // the mob itself is too far away to hit in this time
        let attackers = go_on(&mut world, FIRST_TICKS);
        let sun = sun_of(&world);
        assert_eq!(world.mobs.master_of(sun), mob());
        assert_eq!(attackers, [(world.facet_of(sun), [0; 3])]);

        let shown = world.beams_of(sun);
        assert!(shown.any_on());
        assert_eq!(shown.target, Some(1));
        let card = world.stations.members(sun).expect("its card");
        let whole = shown.whole(9, 1).expect("a state");
        assert!(card.contains(&whole), "who comes later sees it on");

        let end_ms = world.last_now_ms + SUN_MS.unsigned_abs();
        world.tick_spell_areas(end_ms);
        world.forget_gone_objects();
        assert!(world.tick_mob_beams(end_ms).is_empty());
        assert!(!world.mob_beams.0.contains_key(&sun));
    }

    #[test]
    fn the_clients_of_a_broken_sun_hear_that_its_beam_is_off() {
        let mut world = sun_world(AFTER_TARGET);
        go_on(&mut world, FIRST_TICKS);
        let sun = sun_of(&world);
        assert!(world.beams_of(sun).any_on());
        world.mobs.stop_object(sun);
        world.tick_mob_beams(world.last_now_ms);
        assert!(!world.mob_beams.0.contains_key(&sun));
        let card = world.stations.members(sun).expect("its card");
        let list = card
            .iter()
            .find(|own| own.state.type_index() == BEAM_ATTACK_TYPE_INDEX);
        let off = ShownBeams::default().whole(9, 1).expect("a state");
        let (list, off) = (list.expect("its beams"), off);
        assert_eq!(list.component, off.component);
        // the place, the mode and the clock of the end stay in the list
        assert_ne!(list, &off);
    }

    /// Retail (962 and 967): the place of the scarab, the start of its beam and where the end of the
    /// beam began to walk.
    #[test]
    fn the_end_of_a_razing_beam_walks_from_five_metres_on() {
        const CLOSE_M: f32 = 0.01;
        let runs = [
            (
                [771.933, 1378.933, 896.811],
                [774.315, 1379.22, 899.959],
                [776.897, 1379.534, 896.811],
            ),
            (
                [801.395, 1364.608, 896.530],
                [799.719, 1366.324, 899.679],
                [797.901, 1368.185, 896.530],
            ),
            (
                [789.714, 1378.678, 896.514],
                [788.480, 1380.737, 899.665],
                [787.144, 1382.966, 896.514],
            ),
        ];
        let [from, to] = LINE_M;
        for (caster, start, walks_from) in runs {
            let line = Line::of(position_of(caster), start);
            assert!(length(sub(line.point(from), walks_from)) < CLOSE_M);
            assert!((length(sub(line.point(to), caster)) - LINE_M[1][1]).abs() < CLOSE_M);
        }
    }

    /// Retail: the beam of the scarab was on for 0.6 to 1.1 s, and its 18 m take 0.78 s.
    #[test]
    fn the_end_of_a_line_stops_at_its_end() {
        let mut world = sun_world(ALONG_LINE);
        go_on(&mut world, FIRST_TICKS);
        let sun = sun_of(&world);
        // straight over the scarab there is no way for the line: this one is 2.4 m off
        let mut live = world.mob_beams.0[&sun].live[0].clone();
        let caster = Position {
            x: MOB_X,
            y: 10.0,
            z: 50.0,
        };
        let line = Line::of(caster, [MOB_X - 2.4, 10.0, 50.0 + SUN_UP_M]);
        let [from, to] = LINE_M;
        (live.walker, live.line_end) = (Some(line.point(from)), Some(line.point(to)));
        let mut away_m = |after_ms: u64| {
            let now_ms = live.stepped_ms + after_ms;
            world.step_beam(sun, &mut live, now_ms);
            let walker = live.walker.expect("it walks");
            length(sub(walker, line.start))
        };
        assert!((away_m(400) - 14.2).abs() < 0.01);
        assert!((away_m(600) - 23.0).abs() < 0.01);
        assert!((away_m(600) - 23.0).abs() < 0.01);
    }

    /// Retail (658 and 962): each beam of the small suns ended 8.000 m straight below its start.
    #[test]
    fn a_circle_of_no_angles_is_the_point_below() {
        let mut world = sun_world(IN_CIRCLE);
        go_on(&mut world, FIRST_TICKS);
        let sun = sun_of(&world);
        let element = world.beams_of(sun).beams[0].element;
        let down = sub(element.start, element.walks_from);
        let length_m = world.mobs.beams(sun)[0].length_m;
        assert!(length(sub(down, [0.0, 0.0, length_m])) < 0.001);
        assert_eq!(element.aim_mode, IN_CIRCLE);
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
                control: Control {
                    stunned: true,
                    ..Control::default()
                },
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
