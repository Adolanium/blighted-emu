// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tutorial level of one player ([`TutorialLevel`]): its entities do what their slices say.
//!
//! The entities that stand in the level come as the player's copy of the level starts,
//! [`LEVEL_LEAD_MS`] before the player. Every other one comes as an act of another entity spawns
//! it. The acts of a cue happen once, after its cause; the stages of an encounter run one after
//! the other.
//!
//! What the player sees: a new entity (one with its own slice asset) within its view distance,
//! the larger of the sim's interest radius and the slice's `m_aoiRadius`. An entity goes out of
//! view [`HIDE_MARGIN_M`] farther away. The level entities the client has itself show only after
//! the player left the ship: with the ship's, the live client showed a black world (2026-09-12).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nw_messages::encounter_state::{
    History, MANAGER_CLASS, STAGE_CLASS, STATUS_IN_PROGRESS, STATUS_SUCCEEDED, manager_body,
};
use nw_messages::{BundleMember, MemberState, facet_of_raw_id, raw_id_of_entity};
use nw_sim_core::Position;
use nw_world::tutorial_level::{
    Act, Cause, ComponentState, EntityCard, PLAYER_IDS_LEN, StageEnd, TimedAct, TutorialEntity,
    TutorialLevel,
};

/// How long the level runs before its player is in it. Measured: the first sailor's card came
/// 15,882 ms after the player's first own state, and the ship encounter spawns it 20 s after its
/// start (its first stage lasts 5 s, the spawner of the next waits 15 s).
pub(super) const LEVEL_LEAD_MS: u64 = 4_118;
/// How much farther than it came into view an entity goes out of view, m (own rule: a player who
/// stands at the edge does not see it come and go).
const HIDE_MARGIN_M: f32 = 10.0;
/// `DetectionVolumeEventReplicatedState`: when the player came into a volume and left it, each
/// time twice, in microseconds since 2000-01-01.
const VOLUME_EVENT_CLASS: u64 = 366;
/// The slot byte of its body, and its child mask before and after the player first left.
const VOLUME_EVENT_SLOT: u8 = 0x01;
const VOLUME_ENTERED: u8 = 0b0101;
const VOLUME_ENTERED_AND_LEFT: u8 = 0b1111;
const MICROS_PER_MS: u64 = 1_000;

/// What the tutorial has to do for the level.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum LevelStep {
    /// Show this entity with these states.
    Show(usize, Vec<BundleMember>),
    /// Send these states of this shown entity.
    Change(usize, Vec<BundleMember>),
    /// Hide this entity.
    Hide(usize),
    /// This creature comes; `held`: it waits for the end of a quick-time lesson.
    Creature {
        /// Its place in [`TutorialLevel::creatures`].
        index: usize,
        /// Whether it waits.
        held: bool,
    },
    /// The player goes to this place and faces this way (yaw, radians).
    MovePlayer(Position, f32),
}

/// The player, for one step of the level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PlayerAt {
    /// Its place.
    pub(super) position: Position,
    /// The sim's interest radius, m.
    pub(super) view_m: f32,
    /// The server time, ms since 2000-01-01.
    pub(super) server_ms: u64,
}

/// When the player came into a volume and left it (µs since 2000-01-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Visit {
    entered_us: u64,
    left_us: Option<u64>,
    inside: bool,
}

impl Visit {
    fn body(&self) -> Vec<u8> {
        let mask = if self.left_us.is_some() {
            VOLUME_ENTERED_AND_LEFT
        } else {
            VOLUME_ENTERED
        };
        let mut body = vec![VOLUME_EVENT_SLOT, mask];
        let times = std::iter::once(self.entered_us).chain(self.left_us);
        let times: Vec<u8> = times.flat_map(u64::to_be_bytes).collect();
        body.extend(times.repeat(2));
        body
    }
}

/// Where an encounter stands.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stages {
    /// The running stage; the number of stages once it is over.
    at: usize,
    histories: Vec<History>,
    /// Its spawns that died or went and ended no stage yet.
    destroyed: u32,
}

/// An entity that is in the level now.
#[derive(Debug, Clone, PartialEq)]
struct Live {
    spawner: Option<usize>,
    states: BTreeMap<u64, BundleMember>,
    shown: bool,
    /// Its cues that ran, by place.
    ran: BTreeSet<usize>,
    /// The visits of the player to its volumes, by component.
    visits: BTreeMap<u64, Visit>,
    stages: Option<Stages>,
}

/// Something that happens later.
#[derive(Debug, Clone, PartialEq)]
enum Due {
    /// An act of entity `entity`, which stage `stage` started.
    Act {
        entity: usize,
        stage: Option<usize>,
        act: Act,
    },
    /// The time of stage `stage` of entity `entity` is over.
    StageOver { entity: usize, stage: usize },
}

/// The tutorial level of one player.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct TutorialFlow {
    level: Arc<TutorialLevel>,
    /// The player's ids, as the states name it.
    player_ids: [u8; PLAYER_IDS_LEN],
    /// The sim time at which the level started, less its lead.
    started_ms: u64,
    live: BTreeMap<usize, Live>,
    /// What happens later, by level time and order.
    due: BTreeMap<(u64, u64), Due>,
    next_due: u64,
    /// What spawned each creature.
    creatures: BTreeMap<usize, usize>,
    /// The level moved the player: it left the ship.
    moved: bool,
    steps: Vec<LevelStep>,
}

impl TutorialFlow {
    /// The level `level` of player `owner`, who comes in at `now_ms`.
    pub(super) fn start(level: &Arc<TutorialLevel>, owner: u64, now_ms: u64) -> Self {
        let gde_ref = raw_id_of_entity(owner);
        let mut player_ids = [0; PLAYER_IDS_LEN];
        let (id, facet) = player_ids.split_at_mut(gde_ref.len());
        id.copy_from_slice(&gde_ref);
        facet.copy_from_slice(&facet_of_raw_id(&gde_ref).to_be_bytes());
        let mut flow = Self {
            level: Arc::clone(level),
            player_ids,
            started_ms: now_ms,
            live: BTreeMap::new(),
            due: BTreeMap::new(),
            next_due: 0,
            creatures: BTreeMap::new(),
            moved: false,
            steps: Vec::new(),
        };
        for (index, entity) in level.entities.iter().enumerate() {
            if entity.stands {
                flow.spawn(index, None, 0);
            }
        }
        flow
    }

    /// The level's table.
    pub(super) const fn level(&self) -> &Arc<TutorialLevel> {
        &self.level
    }

    /// The level time of the sim time `now_ms`.
    const fn clock(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.started_ms) + LEVEL_LEAD_MS
    }

    /// Runs the level to `now_ms` with the player at `player`.
    pub(super) fn tick(&mut self, now_ms: u64, player: PlayerAt) -> Vec<LevelStep> {
        let now = self.clock(now_ms);
        self.run_due(now);
        self.visit(now, player);
        self.run_due(now);
        self.look(player);
        std::mem::take(&mut self.steps)
    }

    /// The client ended the quick-time lesson `lesson` at `now_ms`. A lesson that ends before the
    /// creatures of its stage came brings them at once (own rule). Whether a stage waited for it.
    pub(super) fn lesson_done(&mut self, lesson: u32, now_ms: u64) -> Option<Vec<LevelStep>> {
        let now = self.clock(now_ms);
        let (entity, stage) = self.stage_that(|end| *end == StageEnd::Lesson(lesson))?;
        let waiting: Vec<(u64, u64)> = self
            .due
            .iter()
            .filter(|(_, due)| {
                matches!(due, Due::Act { entity: of, stage: Some(at), act }
                    if (*of, *at) == (entity, stage) && matches!(act, Act::Spawn(_) | Act::Creature(_)))
            })
            .map(|(key, _)| *key)
            .collect();
        for key in waiting {
            if let Some(due) = self.due.remove(&key) {
                self.later(now, due);
            }
        }
        self.run_due(now);
        self.end_stage(entity, stage, now);
        self.run_due(now);
        Some(std::mem::take(&mut self.steps))
    }

    /// The client's cutscene `cutscene` ended at `now_ms`.
    pub(super) fn cutscene_ended(&mut self, cutscene: u32, now_ms: u64) -> Vec<LevelStep> {
        self.end_stage_that(
            |end| matches!(end, StageEnd::Cutscene(waited, _) if *waited == cutscene),
            now_ms,
        )
    }

    /// The boss of the level gets to phase `phase` at `now_ms`.
    pub(super) fn boss_phase(&mut self, phase: u32, now_ms: u64) -> Vec<LevelStep> {
        self.end_stage_that(|end| *end == StageEnd::BossPhase(phase), now_ms)
    }

    /// Creature `creature` died at `now_ms`.
    pub(super) fn died(&mut self, creature: usize, now_ms: u64) -> Vec<LevelStep> {
        let now = self.clock(now_ms);
        if let Some(spawner) = self.creatures.remove(&creature) {
            self.destroyed(spawner, now);
        }
        self.run_due(now);
        std::mem::take(&mut self.steps)
    }

    /// The client says at `now_ms` that the player came into a trigger area of the level entity
    /// with GDE id `id`.
    pub(super) fn passed(&mut self, id: u64, now_ms: u64) -> Vec<LevelStep> {
        let entities = self.level.entities.iter();
        let found = entities
            .enumerate()
            .find(|(_, entity)| entity.card == EntityCard::Level(id))
            .map(|(index, _)| index);
        found.map_or_else(Vec::new, |index| self.cue(index, &Cause::Passed, now_ms))
    }

    /// The player emptied the container of entity `index` at `now_ms`.
    pub(super) fn emptied(&mut self, index: usize, now_ms: u64) -> Vec<LevelStep> {
        self.cue(index, &Cause::Emptied, now_ms)
    }

    fn cue(&mut self, index: usize, cause: &Cause, now_ms: u64) -> Vec<LevelStep> {
        let now = self.clock(now_ms);
        let level = Arc::clone(&self.level);
        for (at, cue) in level.entities[index].cues.iter().enumerate() {
            if cue.cause == *cause {
                self.run_cue(index, at, now);
            }
        }
        self.run_due(now);
        std::mem::take(&mut self.steps)
    }

    /// Moves the player off the ship at `now_ms`, before the teleporter's time (own rule: the
    /// video that hides the move ended); nothing once it moved.
    pub(super) fn move_now(&mut self, now_ms: u64) -> Vec<LevelStep> {
        let now = self.clock(now_ms);
        if self.moved {
            return Vec::new();
        }
        let level = Arc::clone(&self.level);
        let moves = |index: usize| {
            level.entities[index]
                .cues
                .iter()
                .enumerate()
                .find_map(|(at, cue)| {
                    let mut acts = cue.acts.iter();
                    acts.find(|(_, act)| matches!(act, Act::MovePlayer { .. }))
                        .map(|(_, act)| (at, act))
                })
        };
        let found = self.due.iter().find_map(|(key, due)| match due {
            Due::Act { entity, act, .. } => match act {
                Act::MovePlayer { .. } => Some((*key, *entity, None)),
                Act::Spawn(index) => moves(*index).map(|cue| (*key, *entity, Some((*index, cue)))),
                _ => None,
            },
            Due::StageOver { .. } => None,
        });
        let Some((key, entity, teleporter)) = found else {
            return Vec::new();
        };
        let due = self.due.remove(&key);
        if let Some((index, (cue, act))) = teleporter {
            self.spawn(index, Some(entity), now);
            if let Some(live) = self.live.get_mut(&index) {
                live.ran.insert(cue);
            }
            self.act(index, None, act, now);
        } else if let Some(Due::Act { entity, stage, act }) = due {
            self.act(entity, stage, &act, now);
        }
        self.run_due(now);
        std::mem::take(&mut self.steps)
    }

    fn later(&mut self, at: u64, due: Due) {
        self.due.insert((at, self.next_due), due);
        self.next_due += 1;
    }

    fn acts_later(&mut self, entity: usize, stage: Option<usize>, acts: &[TimedAct], now: u64) {
        for (after_ms, act) in acts {
            let act = act.clone();
            self.later(now + after_ms, Due::Act { entity, stage, act });
        }
    }

    /// Does what is due at level time `now`, each thing at its own time.
    fn run_due(&mut self, now: u64) {
        while let Some(entry) = self.due.first_entry() {
            let (at, _) = *entry.key();
            if at > now {
                break;
            }
            match entry.remove() {
                Due::Act { entity, stage, act } => self.act(entity, stage, &act, at),
                Due::StageOver { entity, stage } => self.end_stage(entity, stage, at),
            }
        }
    }

    /// Entity `entity` does `act`; nothing once it went.
    fn act(&mut self, entity: usize, stage: Option<usize>, act: &Act, at: u64) {
        if !self.live.contains_key(&entity) {
            return;
        }
        match act {
            Act::State(state) => {
                let member = self.member(state);
                self.set(entity, member);
            }
            Act::Spawn(index) => self.spawn(*index, Some(entity), at),
            Act::Creature(index) => {
                self.creatures.insert(*index, entity);
                let held = self.encounter_of(entity).is_some_and(|encounter| {
                    let stage = self.running(encounter);
                    stage.is_some_and(|stage| matches!(stage.end, StageEnd::Lesson(_)))
                });
                self.steps.push(LevelStep::Creature {
                    index: *index,
                    held,
                });
            }
            Act::Remove => {
                let gone = self.live.remove(&entity);
                if gone.as_ref().is_some_and(|gone| gone.shown) {
                    self.steps.push(LevelStep::Hide(entity));
                }
                if let Some(spawner) = gone.and_then(|gone| gone.spawner) {
                    self.destroyed(spawner, at);
                }
            }
            Act::MovePlayer { to, yaw_rad } => {
                self.moved = true;
                let to = Position::of_point(*to);
                self.steps.push(LevelStep::MovePlayer(to, *yaw_rad));
            }
        }
        tracing::debug!(
            slice = self.level.entities[entity].slice,
            ?stage,
            ?act,
            "tutorial level"
        );
    }

    /// The bundle member of `state`, with the player's ids in it.
    fn member(&self, state: &ComponentState) -> BundleMember {
        let mut body = state.body.clone();
        let ids = state.player_at.and_then(|at| {
            let end = at.checked_add(PLAYER_IDS_LEN)?;
            body.get_mut(at..end)
        });
        if let Some(ids) = ids {
            ids.copy_from_slice(&self.player_ids);
        }
        BundleMember {
            component: state.component,
            state: MemberState::Recorded {
                class: state.class,
                body,
            },
        }
    }

    /// The state `member` of entity `entity` changes; the states that change one after the other
    /// go out in one group.
    fn set(&mut self, entity: usize, member: BundleMember) {
        let Some(live) = self.live.get_mut(&entity) else {
            return;
        };
        live.states.insert(member.component, member.clone());
        if !live.shown {
            return;
        }
        match self.steps.last_mut() {
            Some(LevelStep::Change(last, members))
                if *last == entity
                    && members
                        .iter()
                        .all(|other| other.component != member.component) =>
            {
                members.push(member);
            }
            _ => self.steps.push(LevelStep::Change(entity, vec![member])),
        }
    }

    /// Entity `index` comes at level time `at`.
    fn spawn(&mut self, index: usize, spawner: Option<usize>, at: u64) {
        if self.live.contains_key(&index) {
            return;
        }
        let level = Arc::clone(&self.level);
        let entity = &level.entities[index];
        let states = entity.states.iter().map(|state| self.member(state));
        let live = Live {
            spawner,
            states: states.map(|member| (member.component, member)).collect(),
            shown: false,
            ran: BTreeSet::new(),
            visits: BTreeMap::new(),
            stages: entity.encounter.as_ref().map(|encounter| Stages {
                at: 0,
                histories: vec![History::default(); encounter.stages.len()],
                destroyed: 0,
            }),
        };
        self.live.insert(index, live);
        for (cue, spawned) in entity.cues.iter().enumerate() {
            if spawned.cause == Cause::Spawned {
                self.run_cue(index, cue, at);
            }
        }
        if let Some(encounter) = &entity.encounter {
            for (stage, of) in encounter.stages.iter().enumerate() {
                self.tell_stage(index, stage, of.component);
            }
            self.set(
                index,
                recorded(
                    encounter.component,
                    MANAGER_CLASS,
                    manager_body(STATUS_IN_PROGRESS),
                ),
            );
            self.start_stage(index, 0, at);
        }
    }

    /// The acts of cue `cue` of entity `index` start, the first time only.
    fn run_cue(&mut self, index: usize, cue: usize, at: u64) {
        let first = self
            .live
            .get_mut(&index)
            .is_some_and(|live| live.ran.insert(cue));
        if first {
            let level = Arc::clone(&self.level);
            self.acts_later(index, None, &level.entities[index].cues[cue].acts, at);
        }
    }

    /// The state of stage `stage` of entity `entity`, by its component.
    fn tell_stage(&mut self, entity: usize, stage: usize, component: u64) {
        let history = self
            .live
            .get(&entity)
            .and_then(|live| live.stages.as_ref()?.histories.get(stage));
        if let Some(body) = history.map(History::body) {
            self.set(entity, recorded(component, STAGE_CLASS, body));
        }
    }

    /// Stage `stage` of entity `entity` gets status `status`.
    fn set_stage(&mut self, entity: usize, stage: usize, component: u64, status: u32) {
        let history = self
            .live
            .get_mut(&entity)
            .and_then(|live| live.stages.as_mut()?.histories.get_mut(stage));
        if history.is_some_and(|history| history.set(status)) {
            self.tell_stage(entity, stage, component);
        }
    }

    /// Stage `stage` of encounter `entity` starts; past the last one the encounter is over.
    fn start_stage(&mut self, entity: usize, stage: usize, at: u64) {
        let level = Arc::clone(&self.level);
        let Some(encounter) = &level.entities[entity].encounter else {
            return;
        };
        let Some(starts) = encounter.stages.get(stage) else {
            let over = manager_body(STATUS_SUCCEEDED);
            self.set(entity, recorded(encounter.component, MANAGER_CLASS, over));
            return;
        };
        self.set_stage(entity, stage, starts.component, STATUS_IN_PROGRESS);
        self.acts_later(entity, Some(stage), &starts.starts, at);
        match starts.end {
            StageEnd::After(ms) | StageEnd::Cutscene(_, ms) => {
                self.later(at + ms, Due::StageOver { entity, stage });
            }
            StageEnd::Destroyed(_) => self.count_destroyed(entity, at),
            StageEnd::BossPhase(_) | StageEnd::Lesson(_) => {}
        }
    }

    /// Stage `stage` of encounter `entity` ends when it runs, and the next one starts.
    fn end_stage(&mut self, entity: usize, stage: usize, at: u64) {
        let live = self.live.get_mut(&entity);
        let Some(stages) = live
            .and_then(|live| live.stages.as_mut())
            .filter(|stages| stages.at == stage)
        else {
            return;
        };
        stages.at += 1;
        let level = Arc::clone(&self.level);
        let ended = level.entities[entity]
            .encounter
            .as_ref()
            .and_then(|encounter| encounter.stages.get(stage));
        if let Some(ended) = ended {
            self.set_stage(entity, stage, ended.component, STATUS_SUCCEEDED);
            self.acts_later(entity, None, &ended.ends, at);
            self.start_stage(entity, stage + 1, at);
        }
    }

    /// The running stage of encounter `entity`.
    fn running(&self, entity: usize) -> Option<&nw_world::tutorial_level::Stage> {
        let at = self.live.get(&entity)?.stages.as_ref()?.at;
        let encounter = self.level.entities[entity].encounter.as_ref()?;
        encounter.stages.get(at)
    }

    /// The running stage, with its entity, whose end is `ends`.
    fn stage_that(&self, ends: impl Fn(&StageEnd) -> bool) -> Option<(usize, usize)> {
        self.live.iter().find_map(|(entity, live)| {
            let at = live.stages.as_ref()?.at;
            ends(&self.running(*entity)?.end).then_some((*entity, at))
        })
    }

    fn end_stage_that(&mut self, ends: impl Fn(&StageEnd) -> bool, now_ms: u64) -> Vec<LevelStep> {
        let now = self.clock(now_ms);
        if let Some((entity, stage)) = self.stage_that(ends) {
            self.end_stage(entity, stage, now);
            self.run_due(now);
        }
        std::mem::take(&mut self.steps)
    }

    /// The encounter that spawned entity `entity`, or is it.
    fn encounter_of(&self, entity: usize) -> Option<usize> {
        let mut at = Some(entity);
        while let Some(index) = at {
            let live = self.live.get(&index)?;
            if live.stages.is_some() {
                return Some(index);
            }
            at = live.spawner;
        }
        None
    }

    /// A spawn of entity `spawner` died or went: its encounter counts it.
    fn destroyed(&mut self, spawner: usize, at: u64) {
        let Some(encounter) = self.encounter_of(spawner) else {
            return;
        };
        let live = self.live.get_mut(&encounter);
        if let Some(stages) = live.and_then(|live| live.stages.as_mut()) {
            stages.destroyed += 1;
        }
        self.count_destroyed(encounter, at);
    }

    /// The running stage of encounter `entity` ends when enough of its spawns are gone.
    fn count_destroyed(&mut self, entity: usize, at: u64) {
        let Some(StageEnd::Destroyed(needed)) = self.running(entity).map(|stage| stage.end.clone())
        else {
            return;
        };
        let live = self.live.get_mut(&entity);
        let Some(stages) = live.and_then(|live| live.stages.as_mut()) else {
            return;
        };
        if let Some(left) = stages.destroyed.checked_sub(needed) {
            stages.destroyed = left;
            let stage = stages.at;
            self.end_stage(entity, stage, at);
        }
    }

    /// The volumes the player came into or left.
    fn visit(&mut self, now: u64, player: PlayerAt) {
        let level = Arc::clone(&self.level);
        let Position { x, y, z } = player.position;
        let point = [x, y, z];
        let now_us = player.server_ms.saturating_mul(MICROS_PER_MS);
        let live: Vec<usize> = self.live.keys().copied().collect();
        for index in live {
            for (at, cue) in level.entities[index].cues.iter().enumerate() {
                let Cause::Entered { area, component } = &cue.cause else {
                    continue;
                };
                let inside = area.contains(point);
                if inside {
                    self.run_cue(index, at, now);
                }
                if let Some(component) = component {
                    self.tell_visit(index, *component, inside, now_us);
                }
            }
        }
    }

    /// The volume of component `component` of entity `entity` tells that the player came or left.
    fn tell_visit(&mut self, entity: usize, component: u64, inside: bool, now_us: u64) {
        let Some(live) = self.live.get_mut(&entity) else {
            return;
        };
        let visit = match live.visits.get(&component) {
            Some(visit) if visit.inside == inside => return,
            None if !inside => return,
            Some(visit) if !inside => Visit {
                left_us: Some(now_us),
                inside,
                ..*visit
            },
            visit => Visit {
                entered_us: now_us,
                left_us: visit.and_then(|visit| visit.left_us),
                inside,
            },
        };
        live.visits.insert(component, visit);
        self.set(
            entity,
            recorded(component, VOLUME_EVENT_CLASS, visit.body()),
        );
    }

    /// The entities that come into view of the player, or go out of it.
    fn look(&mut self, player: PlayerAt) {
        let seen: Vec<(usize, bool)> = self
            .live
            .keys()
            .map(|index| (*index, self.sees(*index, player)))
            .collect();
        for (index, sees) in seen {
            let Some(live) = self.live.get_mut(&index) else {
                continue;
            };
            if live.shown == sees {
                continue;
            }
            live.shown = sees;
            self.steps.push(if sees {
                LevelStep::Show(index, live.states.values().cloned().collect())
            } else {
                LevelStep::Hide(index)
            });
        }
    }

    /// Whether the player sees live entity `index`.
    fn sees(&self, index: usize, player: PlayerAt) -> bool {
        let entity = &self.level.entities[index];
        entity.sent
            && (self.moved || matches!(entity.card, EntityCard::Asset { .. }))
            && self.in_view(index, entity, player)
    }

    fn in_view(&self, index: usize, entity: &TutorialEntity, player: PlayerAt) -> bool {
        let Some(live) = self.live.get(&index) else {
            return false;
        };
        let Some(radius_m) = entity.aoi_radius_m else {
            return live.spawner.is_none_or(|spawner| {
                self.in_view(spawner, &self.level.entities[spawner], player)
            });
        };
        let margin_m = if live.shown { HIDE_MARGIN_M } else { 0.0 };
        let away_m = Position::of_point(entity.position).distance(player.position);
        away_m <= radius_m.max(player.view_m) + margin_m
    }
}

const fn recorded(component: u64, class: u64, body: Vec<u8>) -> BundleMember {
    BundleMember {
        component,
        state: MemberState::Recorded { class, body },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use nw_world::collision::{Geometry, IDENTITY_AFFINE};
    use nw_world::dungeon_scripts::Detector;
    use nw_world::tutorial_level::{Cue, Encounter, Stage, TutorialCreature};

    use super::*;

    const OWNER: u64 = 1;
    const NOW: u64 = 1_000;
    const VIEW_M: f32 = 100.0;
    const SERVER_MS: u64 = 5_000;
    const DELAY_CLASS: u64 = 3139;
    /// The entities of [`level`].
    const SHIP: usize = 0;
    const MARKER: usize = 1;
    const TELEPORTER: usize = 2;
    const RUIN: usize = 3;
    const BAG: usize = 4;
    const CHEST: usize = 5;
    const DOOR: usize = 6;
    const ARENA: usize = 7;
    /// Its creatures.
    pub(crate) const LEGIONNAIRE: usize = 3;
    pub(crate) const THORPE: usize = 4;
    const FIRST_STAGE_MS: u64 = 5_000;
    const SAILOR_WAIT_MS: u64 = 15_000;
    /// When the first sailor comes after the player.
    pub(crate) const FIRST_SAILOR_MS: u64 = FIRST_STAGE_MS + SAILOR_WAIT_MS - LEVEL_LEAD_MS;
    /// When the last sailor comes after the first one's death.
    pub(crate) const LAST_SAILOR_MS: u64 = 1_000;
    const TELEPORTER_WAIT_MS: u64 = 15_000;
    const TELEPORT_MS: u64 = 2_000;
    const AMBUSH_MS: u64 = 100;
    pub(crate) const BAG_GONE_MS: u64 = 1_250;
    const DOOR_GONE_MS: u64 = 6_000;
    const ARENA_TIME_MS: u64 = 56_000;
    const VOLUME_COMPONENT: u64 = 13;
    pub(crate) const LESSON: u32 = 7;
    pub(crate) const FOUNTAIN: u32 = 8;
    pub(crate) const END_PHASE: u32 = 3;
    pub(crate) const BAG_ID: u64 = 0xd598_2801_6500_b42f;
    pub(crate) const CHEST_ID: u64 = 0x5870_3581_9fa0_a5ef;
    const DOOR_ID: u64 = 0xab80_2c01_7240_b307;
    const SHIP_AT: [f32; 3] = [478.5, 849.7, 89.5];
    pub(crate) const RUIN_AT: [f32; 3] = [719.0, 369.0, 23.0];
    pub(crate) const CHEST_AT: [f32; 3] = [663.0, 415.0, 26.0];
    const ARENA_AT: [f32; 3] = [484.0, 219.0, 22.0];
    pub(crate) const WATER_AT: [f32; 3] = [793.0, 337.0, 26.0];
    pub(crate) const WATER_YAW: f32 = 1.4;

    fn state(component: u64, class: u64, body: &[u8]) -> ComponentState {
        ComponentState {
            component,
            class,
            body: body.to_vec(),
            player_at: None,
        }
    }

    fn sphere(at: [f32; 3], radius: f32) -> Detector {
        let mut place = IDENTITY_AFFINE;
        for (row, along) in place.iter_mut().zip(at) {
            row[3] = along;
        }
        Detector {
            shape: Geometry::Sphere { radius },
            place,
        }
    }

    fn entity(name: &str, card: EntityCard, position: [f32; 3], stands: bool) -> TutorialEntity {
        TutorialEntity {
            slice: format!("slices/{name}.dynamicslice"),
            card,
            position,
            stands,
            sent: true,
            aoi_radius_m: Some(10.0),
            states: Vec::new(),
            cues: Vec::new(),
            encounter: None,
        }
    }

    const fn asset(first: u8) -> EntityCard {
        EntityCard::Asset {
            id: [first; 16],
            sub_id: 2,
        }
    }

    const fn cue(cause: Cause, acts: Vec<TimedAct>) -> Cue {
        Cue { cause, acts }
    }

    const fn stage(component: u64, starts: Vec<TimedAct>, end: StageEnd) -> Stage {
        Stage {
            component,
            starts,
            end,
            ends: Vec::new(),
        }
    }

    fn creature(vitals: &str, position: [f32; 3]) -> TutorialCreature {
        TutorialCreature {
            vitals: vitals.to_owned(),
            category: String::new(),
            level: 1,
            asset: [9; 16],
            position,
        }
    }

    /// A made-up level in the shape of the tutorial: the ship's fight and its teleporter, an
    /// ambush at the ruin, the bag, the chest, the door and the arena.
    pub(crate) fn level() -> Arc<TutorialLevel> {
        let sailor = |along: f32| {
            let [x, y, z] = SHIP_AT;
            creature("Corrupted_Sailor_1H_Club_FTUE", [x - along, y, z])
        };
        let ship = TutorialEntity {
            encounter: Some(Encounter {
                component: 2,
                stages: vec![
                    stage(6, Vec::new(), StageEnd::After(FIRST_STAGE_MS)),
                    stage(
                        9,
                        vec![(SAILOR_WAIT_MS, Act::Spawn(MARKER))],
                        StageEnd::Lesson(LESSON),
                    ),
                    stage(7, Vec::new(), StageEnd::Destroyed(1)),
                    stage(
                        10,
                        vec![(0, Act::Creature(1)), (LAST_SAILOR_MS, Act::Creature(2))],
                        StageEnd::Destroyed(2),
                    ),
                    stage(
                        8,
                        vec![(TELEPORTER_WAIT_MS, Act::Spawn(TELEPORTER))],
                        StageEnd::After(2 * TELEPORTER_WAIT_MS),
                    ),
                ],
            }),
            ..entity("ship", asset(1), SHIP_AT, true)
        };
        let marker = TutorialEntity {
            cues: vec![cue(Cause::Spawned, vec![(0, Act::Creature(0))])],
            ..entity("marker", asset(2), SHIP_AT, false)
        };
        let to_water = Act::MovePlayer {
            to: WATER_AT,
            yaw_rad: WATER_YAW,
        };
        let entered = |at, radius, component| Cause::Entered {
            area: sphere(at, radius),
            component,
        };
        let teleporter = TutorialEntity {
            aoi_radius_m: None,
            cues: vec![cue(
                entered(SHIP_AT, 50.0, None),
                vec![(TELEPORT_MS, to_water)],
            )],
            ..entity("teleporter", asset(3), SHIP_AT, false)
        };
        let ruin = TutorialEntity {
            states: vec![ComponentState {
                player_at: Some(2),
                ..state(2, 3194, &[0; 2 + PLAYER_IDS_LEN])
            }],
            cues: vec![cue(
                entered(RUIN_AT, 10.0, Some(VOLUME_COMPONENT)),
                vec![(AMBUSH_MS, Act::Creature(LEGIONNAIRE))],
            )],
            ..entity("ruin", EntityCard::Level(1), RUIN_AT, true)
        };
        let bag = TutorialEntity {
            cues: vec![cue(Cause::Emptied, vec![(BAG_GONE_MS, Act::Remove)])],
            ..entity(
                "ftue_captainlootbag",
                EntityCard::Level(BAG_ID),
                RUIN_AT,
                true,
            )
        };
        let chest = TutorialEntity {
            states: vec![state(4, 2930, &[1, 2, 0, 0, 0, 0])],
            ..entity(
                "master_lootcontainer",
                EntityCard::Level(CHEST_ID),
                CHEST_AT,
                true,
            )
        };
        let door = TutorialEntity {
            states: vec![state(4, DELAY_CLASS, &[0])],
            cues: vec![cue(
                Cause::Passed,
                vec![
                    (0, Act::State(state(4, DELAY_CLASS, &[1]))),
                    (0, Act::State(state(3, DELAY_CLASS, &[2]))),
                    (DOOR_GONE_MS, Act::Remove),
                ],
            )],
            ..entity("door", EntityCard::Level(DOOR_ID), RUIN_AT, true)
        };
        let arena = TutorialEntity {
            encounter: Some(Encounter {
                component: 2,
                stages: vec![
                    stage(
                        8,
                        Vec::new(),
                        StageEnd::Cutscene(FOUNTAIN, FIRST_STAGE_MS + ARENA_TIME_MS),
                    ),
                    stage(
                        7,
                        vec![(0, Act::Creature(THORPE))],
                        StageEnd::BossPhase(END_PHASE),
                    ),
                ],
            }),
            ..entity("arena", asset(4), ARENA_AT, true)
        };
        Arc::new(TutorialLevel {
            entities: vec![ship, marker, teleporter, ruin, bag, chest, door, arena],
            creatures: vec![
                sailor(5.0),
                sailor(6.0),
                sailor(7.0),
                creature("Legion_Legionnaire_FTUE", RUIN_AT),
                creature("Damned_Commander_FTUE", ARENA_AT),
            ],
        })
    }

    /// The player at `at`.
    pub(crate) const fn player(at: [f32; 3]) -> PlayerAt {
        PlayerAt {
            position: Position::of_point(at),
            view_m: VIEW_M,
            server_ms: SERVER_MS,
        }
    }

    fn started() -> TutorialFlow {
        TutorialFlow::start(&level(), OWNER, NOW)
    }

    fn shown(steps: &[LevelStep]) -> Vec<usize> {
        steps
            .iter()
            .filter_map(|step| match step {
                LevelStep::Show(index, _) => Some(*index),
                _ => None,
            })
            .collect()
    }

    const fn comes(index: usize, held: bool) -> LevelStep {
        LevelStep::Creature { index, held }
    }

    fn water_move() -> LevelStep {
        LevelStep::MovePlayer(Position::of_point(WATER_AT), WATER_YAW)
    }

    /// The status of each stage of entity `index`, and its encounter's.
    fn statuses(flow: &TutorialFlow, index: usize) -> (Vec<u32>, Vec<u8>) {
        let live = &flow.live[&index];
        let stages = live.stages.as_ref().expect("stages");
        let manager = match &live.states[&2].state {
            MemberState::Recorded { body, .. } => body.clone(),
            other => panic!("{other:?}"),
        };
        (
            stages.histories.iter().map(History::status).collect(),
            manager,
        )
    }

    #[test]
    fn the_ship_fight_goes_from_stage_to_stage_and_ends_in_the_water() {
        let mut flow = started();
        let on_ship = player(SHIP_AT);
        let first = flow.tick(NOW, on_ship);
        assert_eq!(shown(&first), [SHIP], "no level entity on the ship");
        assert!(
            !flow
                .tick(NOW + FIRST_SAILOR_MS - 1, on_ship)
                .contains(&comes(0, true))
        );
        let due = flow.tick(NOW + FIRST_SAILOR_MS, on_ship);
        assert!(due.contains(&comes(0, true)), "it waits: {due:?}");
        assert_eq!(shown(&due), [MARKER]);
        let at = NOW + 2 * FIRST_SAILOR_MS;
        assert_eq!(flow.lesson_done(LESSON + 1, at), None, "another lesson");
        assert!(flow.lesson_done(LESSON, at).is_some());
        assert_eq!(flow.lesson_done(LESSON, at), None, "once");
        assert!(flow.died(0, at).contains(&comes(1, false)));
        assert!(
            flow.tick(at + LAST_SAILOR_MS, on_ship)
                .contains(&comes(2, false))
        );
        flow.died(1, at + LAST_SAILOR_MS);
        let over = at + 2 * LAST_SAILOR_MS;
        flow.died(2, over);
        let comes_at = over + TELEPORTER_WAIT_MS;
        assert_eq!(shown(&flow.tick(comes_at, on_ship)), [TELEPORTER]);
        assert!(
            !flow
                .tick(comes_at + TELEPORT_MS - 1, on_ship)
                .contains(&water_move())
        );
        assert!(
            flow.tick(comes_at + TELEPORT_MS, on_ship)
                .contains(&water_move())
        );
        assert!(flow.moved);
        assert!(
            flow.move_now(comes_at + TELEPORT_MS).is_empty(),
            "one move only"
        );
        let water = flow.tick(comes_at + TELEPORT_MS + 1, player(WATER_AT));
        assert_eq!(shown(&water), [RUIN, BAG, DOOR], "the chest is too far");
        for gone in [SHIP, MARKER, TELEPORTER] {
            assert!(water.contains(&LevelStep::Hide(gone)), "{gone}: {water:?}");
        }
        flow.tick(over + 2 * TELEPORTER_WAIT_MS, player(WATER_AT));
        let (stages, manager) = statuses(&flow, SHIP);
        assert!(stages.iter().all(|status| *status == STATUS_SUCCEEDED));
        assert_eq!(manager, manager_body(STATUS_SUCCEEDED));
    }

    #[test]
    fn a_lesson_that_ends_early_brings_its_sailor_at_once() {
        let mut flow = started();
        let at = NOW + FIRST_STAGE_MS;
        flow.tick(at, player(SHIP_AT));
        let steps = flow.lesson_done(LESSON, at).expect("the stage runs");
        assert!(steps.contains(&comes(0, true)));
        assert!(
            !flow
                .tick(NOW + FIRST_SAILOR_MS, player(SHIP_AT))
                .contains(&comes(0, true)),
            "once"
        );
        assert!(flow.died(0, at).contains(&comes(1, false)));
    }

    #[test]
    fn the_end_of_the_video_moves_the_player_before_the_teleporter() {
        let mut flow = started();
        let at = NOW + FIRST_SAILOR_MS;
        flow.tick(at, player(SHIP_AT));
        assert!(flow.move_now(at).is_empty(), "no teleporter comes yet");
        flow.lesson_done(LESSON, at);
        for (sailor, after) in [(0, 1), (1, 2), (2, 3)] {
            let killed = at + after * LAST_SAILOR_MS;
            flow.tick(killed, player(SHIP_AT));
            flow.died(sailor, killed);
        }
        let skipped = at + 4 * LAST_SAILOR_MS;
        assert_eq!(flow.move_now(skipped), [water_move()]);
        let later = flow.tick(skipped + 2 * TELEPORTER_WAIT_MS, player(SHIP_AT));
        assert!(!later.contains(&water_move()), "once: {later:?}");
    }

    #[test]
    fn a_volume_tells_each_visit_and_starts_its_acts_once() {
        let mut flow = started();
        flow.moved = true;
        let told = |steps: &[LevelStep]| {
            steps.iter().find_map(|step| match step {
                LevelStep::Change(RUIN, members) => match &members[0].state {
                    MemberState::Recorded { body, .. } => Some(body.clone()),
                    _ => None,
                },
                _ => None,
            })
        };
        let near = player([RUIN_AT[0] + 20.0, RUIN_AT[1], RUIN_AT[2]]);
        let before = flow.tick(NOW, near);
        let Some(LevelStep::Show(_, states)) = before
            .iter()
            .find(|step| matches!(step, LevelStep::Show(RUIN, _)))
        else {
            panic!("the ruin: {before:?}");
        };
        let MemberState::Recorded { body, .. } = &states[0].state else {
            panic!("a state");
        };
        assert_eq!(states.len(), 1, "no visit yet");
        assert_eq!(body[2..18], raw_id_of_entity(OWNER), "it names the player");
        let entered = flow.tick(NOW + 1, player(RUIN_AT));
        let time = (SERVER_MS * MICROS_PER_MS).to_be_bytes();
        assert_eq!(
            told(&entered).expect("entered"),
            [&[1, 0b0101][..], &time, &time].concat()
        );
        assert!(
            flow.tick(NOW + 1 + AMBUSH_MS, player(RUIN_AT))
                .contains(&comes(LEGIONNAIRE, false))
        );
        let left = told(&flow.tick(NOW + 200, near)).expect("left");
        assert_eq!(left[..2], [1, 0b1111]);
        assert!(told(&flow.tick(NOW + 300, player(RUIN_AT))).is_some());
        assert!(
            !flow
                .tick(NOW + 400 + AMBUSH_MS, player(RUIN_AT))
                .contains(&comes(LEGIONNAIRE, false)),
            "one ambush"
        );
    }

    #[test]
    fn a_passed_door_changes_and_goes() {
        let mut flow = started();
        flow.moved = true;
        let [x, y, z] = RUIN_AT;
        let beside = player([x + 20.0, y, z]);
        flow.tick(NOW, beside);
        assert!(flow.passed(DOOR_ID + 1, NOW).is_empty());
        let steps = flow.passed(DOOR_ID, NOW);
        let [LevelStep::Change(DOOR, members)] = steps.as_slice() else {
            panic!("one group: {steps:?}");
        };
        assert_eq!(members.len(), 2);
        assert!(flow.passed(DOOR_ID, NOW).is_empty(), "once");
        assert_eq!(
            flow.tick(NOW + DOOR_GONE_MS, beside),
            [LevelStep::Hide(DOOR)]
        );
        let gone = flow.emptied(BAG, NOW + DOOR_GONE_MS);
        assert!(gone.is_empty());
        assert_eq!(
            flow.tick(NOW + DOOR_GONE_MS + BAG_GONE_MS, beside),
            [LevelStep::Hide(BAG)]
        );
    }

    #[test]
    fn an_entity_goes_out_of_view_farther_away_than_it_came() {
        let mut flow = started();
        flow.moved = true;
        let away = |metres: f32| player([CHEST_AT[0], CHEST_AT[1] + metres, CHEST_AT[2]]);
        let sees = |flow: &mut TutorialFlow, metres: f32| {
            flow.tick(NOW, away(metres));
            flow.live[&CHEST].shown
        };
        assert!(!sees(&mut flow, VIEW_M + 1.0));
        assert!(sees(&mut flow, VIEW_M - 1.0));
        assert!(sees(&mut flow, VIEW_M + 1.0));
        assert!(!sees(&mut flow, VIEW_M + HIDE_MARGIN_M + 1.0));
    }

    #[test]
    fn thorpe_comes_after_the_cutscene_or_its_time() {
        let mut flow = started();
        flow.tick(NOW, player(ARENA_AT));
        assert!(flow.cutscene_ended(FOUNTAIN + 1, NOW).is_empty());
        assert!(
            flow.cutscene_ended(FOUNTAIN, NOW)
                .contains(&comes(THORPE, false))
        );
        assert!(flow.boss_phase(END_PHASE - 1, NOW).is_empty());
        flow.boss_phase(END_PHASE, NOW);
        assert_eq!(
            statuses(&flow, ARENA).1,
            manager_body(STATUS_SUCCEEDED),
            "the encounter is over"
        );
        let mut skipped = started();
        let steps = skipped.tick(NOW + FIRST_STAGE_MS + ARENA_TIME_MS, player(ARENA_AT));
        assert!(steps.contains(&comes(THORPE, false)));
    }
}
