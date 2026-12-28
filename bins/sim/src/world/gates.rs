// SPDX-License-Identifier: AGPL-3.0-or-later
//! The gates, doors, light bridges, portal stones, switches, plates and arena blockers of the
//! running instance ([`nw_content::dungeon_gates`]; dungeon gates note 2026-11-11).
//!
//! Observed (retail captures): each one is a network entity of its own that the players of the
//! instance see: a card of its slice, its position, its `GatherableControllerReplicatedState`
//! and one `TimelineComponentReplicatedState` per timeline of the slice, on the slice's own
//! component numbers. A closed gate spawns with gatherable 4, its close timeline stopped at its
//! end and its open timeline stopped at 0 (Amrine tall gate at 243.836). When it opens, the
//! server sends gatherable 8 and the open timeline's start body in the same tick, then the end
//! body the timeline's length later; a close is the same with 4 and the close timeline (Amrine
//! boss door 349.098 and 356.931). A change that comes before the last one's timeline ended
//! drops that end (the Amrine boss door's close end never went out: its open came 7.8 s into the
//! 8 s close). Starstone's arena blocker spawns with a card and a position when the boss fight
//! starts and its slot stops at the boss encounter's success.
//!
//! A looped timeline ([`nw_content::dungeon_gates::GateTimeline::loops`]) sends no end: it plays
//! until a change stops it ([`GatePart::stops`]; Observed: the Ennead console's played for 337 s).
//! Each lap starts the timelines its clips name again, and one that still plays sends nothing for
//! that. What the last lap started plays to its own end after the loop stops (Observed: 5.83 s on
//! that console).
//!
//! What spawns, changes and removes a gate is the level's own script ([`super::level_scripts`]).
//! Which timelines a change of state starts is the slice's data ([`GatePart::plays`]).
//!
//! A gate is a gatherable: a player's use, or for a pressure plate the players who stand on it
//! ([`GatePart::plate_radius_m`]), makes it depleted after its gather time, and it is healthy
//! again after its respawn time (Observed: `FUN_14337d6a0`, `FUN_14336dff0`, `FUN_14337ed80`;
//! that a plate starts anew when too few stand on it is Inferred). Only a healthy one can be
//! used. The script hears of each change.
//!
//! A gate with vitals ([`GateBreak`]) breaks under the players' hits: it loses their health, and
//! at 0 the timelines of its death play, its solids go and the script hears that it is
//! destroyed. A gate that is a creature ([`Gate::creature`]) is a mob of the sim, and its death
//! is what the script hears.
//!
//! A script that runs under the main one (a puzzle's piece) has its state on the level's own
//! object ([`super::expedition_mode`]); a player's use of that object goes to the nearest piece.
//!
//! An object can run a script of its own ([`super::level_objects`]).
//!
//! A level without a script, whose script fails, or whose script needs what the players cannot do
//! yet ([`super::level_scripts::NEED_THROWN_ITEMS`]): every gate is open and no blocker spawns,
//! so a run can never be blocked (Inferred).
//!
//! While a gate stands, its slice's solids stand in every player's ground, those of its state
//! ([`crate::asset_solids`]; level-collision note section 5.2): the bridges the players cross,
//! the blockers and doors that stop them. So do its slice's effect areas ([`super::effect_areas`]):
//! an ice vent's cold, a brazier's cleansing; and a change of its state can turn one on
//! ([`nw_world::effect_areas::AreaTurn`]), and so can a named trigger of the slice that a fight
//! sends ([`SimWorld::trigger_gate`]: the lava of Isabella's arena rises). The areas of the level script's own slice are there as
//! long as the level's gates are, on or off as the script last switched each by its name.

use std::collections::BTreeMap;
use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_content::dungeon_gates::{
    Gate, GateBreak, GateLevel, GatePart, ObjectArea, StatePlay, StopPlace, TimelineRole,
};
use nw_content::gathering::Gatherables;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::combat::{DamageDealtMsg, DamageItem, HIT_TAG, NEUTRAL_SCALE};
use nw_messages::entity_ids::facet_of_raw_id;
use nw_messages::timeline_state::{TIMELINE_TYPE_INDEX, TimelineState};
use nw_messages::variation_state::{VARIATION_TYPE_INDEX, variation_body};
use nw_messages::{
    BundleMember, DEPLETED_GATHERABLE, DYNAMIC_SLICE_SUB_ID, GatherableControllerState,
    HEALTHY_GATHERABLE, InteractState, InteractionRequest, LOCKED_GATHERABLE, MemberState,
    RAW_ID_LEN, ServerMessage, VitalsState,
};
use nw_sim_core::Position;
use nw_sim_core::slayer_script::levels::{
    DEPLETED, HEALTHY, LOCKED, LevelAction, LevelEvent, Name, WHOLE,
};
use nw_world::collision::{Body, SliceState};
use nw_world::collision_index::CollisionIndex;
use nw_world::dungeon_scripts::START_AREA_ENTITY;
use nw_world::records::VitalsSpawn;

use super::attack::amount_of;
use super::crafting::{Station, dynamic_ref};
use super::dungeon_script::DungeonRun;
use super::effect_areas::yaw_place;
use super::encounter_roots::object_hits::OBJECT_BODY;
use super::encounter_roots::{card, place_member};
use super::gathering::GATHER_REACH_M;
use super::level_scripts::{AreaFights, NEED_THROWN_ITEMS, Roster, ScriptEvent, ScriptRun};
use super::{INTERACTION_ACCEPTED, Player, SimWorld, gather_answer};
use crate::asset_solids::{ShownSolids, SliceSolids};
use crate::combat::{AttackOutcome, AttackRefusal};
use crate::mob_ai::SpawnAi;
use crate::mobs::{Capsule, HitBox, UPRIGHT};

/// The namespace of the `GdeRef`s of gate entities ("gatesdor").
const GATE_NAMESPACE: u64 = 0x6761_7465_7364_6f72;
/// The versions each timeline of a gate takes before its spawn: the entity's version counter
/// starts at this many times its timeline count, and goes up by one with each change of one of
/// its states (its gatherable, its interact state, a timeline's start or end). Observed: 4 on
/// the closed Amrine tall gate (two timelines, 243.836 s) and on the catacomb hidden gate (two),
/// 2 on the catacomb wall torch lever (one); the hidden gate went to 8 and then played at 6
/// (`CATACOMBS2` 431.572 and 431.605 s), the lever took its interact state twice and its
/// gatherable, then played at 6 and ended at 7 (431.572 to 436.938 s), and the Amrine boss door
/// played at 6 and ended at 7 after its gatherable change. Inferred for the other timeline
/// counts.
const VERSIONS_PER_TIMELINE: u64 = 2;
/// The `HasInteractors` a switch's interact state takes when its use begins (Observed:
/// `CATACOMBS2` 431.572 s, the one retail lever pull).
const ONE_INTERACTOR: u32 = 1;
/// The gatherers a gatherable needs without a rule of its own.
const ONE_GATHERER: u32 = 1;
/// The target numbers of the gates that take hits start here, by gate; those of the volumes
/// that attacks meet ([`nw_world::dungeon_scripts::TriggerArea::struck`]) at the second, by
/// volume.
const STRUCK_GATE_BASE: u64 = 1 << 47;
const STRUCK_AREA_BASE: u64 = STRUCK_GATE_BASE | (1 << 32);
/// The numbers of the balls on objects that take hits
/// ([`nw_content::dungeon_gates::ObjectHits`]) start here.
const STRUCK_BALL_BASE: u64 = STRUCK_GATE_BASE | (1 << 33);
/// The end of those numbers.
const STRUCK_END: u64 = STRUCK_GATE_BASE | (1 << 34);
/// How near a level spawn of a creature's vitals row is that creature, metres (our engineering
/// limit for the rounding of the level file).
const SAME_PLACE_M: f32 = 1.0;
/// Milliseconds per second.
const MS_PER_S: f32 = 1_000.0;
/// Half of an angle.
const HALF: f32 = 0.5;

/// The words of a gate's states, as a script names them.
const STATE_NAMES: [(Name, u8); 3] = [
    (HEALTHY, HEALTHY_GATHERABLE),
    (DEPLETED, DEPLETED_GATHERABLE),
    (LOCKED, LOCKED_GATHERABLE),
];

/// A change of the gate entities for the sim to send.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum GateChange {
    /// Gate `gate` comes with its spawn members.
    Spawn {
        /// The gate's index in its level.
        gate: usize,
        /// Its card and states.
        members: Vec<BundleMember>,
    },
    /// The states of gate `gate` change.
    Change {
        /// The gate's index in its level.
        gate: usize,
        /// The changed states.
        members: Vec<BundleMember>,
    },
    /// Gate `gate` comes, a creature.
    Creature {
        /// The gate's index in its level.
        gate: usize,
    },
    /// Gate `gate`'s slot stops.
    Remove {
        /// The gate's index in its level.
        gate: usize,
    },
}

/// A timeline start or stop that goes out later.
#[derive(Debug, Clone, Copy, PartialEq)]
struct DueTimeline {
    due_ms: u64,
    /// The part whose change it belongs to.
    part: usize,
    component: u64,
    does: DueAct,
}

/// What a timeline does when it is due.
#[derive(Debug, Clone, Copy, PartialEq)]
enum DueAct {
    /// It starts; `every_s` and `resumes` as [`StatePlay`] has them.
    Start { every_s: Option<f32>, resumes: bool },
    /// It comes to its end; `of_lap` when a looped timeline started it.
    End { of_lap: bool },
    /// It is looped, and stops.
    Stop(StopPlace),
}

/// Where a looped timeline is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum LoopPlace {
    /// It plays since then, from there, seconds.
    Plays { since_ms: u64, at_s: f32 },
    /// It stands here, seconds.
    Stands { at_s: f32 },
}

impl LoopPlace {
    /// from where a timeline of `length_s` that is at `own` goes on, seconds; `None`: it plays
    pub(super) fn goes_on_s(own: Option<Self>, length_s: f32) -> Option<f32> {
        match own {
            Some(Self::Plays { .. }) => None,
            Some(Self::Stands { at_s }) => Some(in_lap(at_s, length_s)),
            None => Some(0.0),
        }
    }

    /// where a timeline of `length_s` that is at `own` stands once it stops at `place` at `at_ms`,
    /// seconds; `None` when its state does not change
    pub(super) fn stops_s(
        own: Option<Self>,
        place: StopPlace,
        length_s: f32,
        at_ms: u64,
    ) -> Option<f32> {
        match (place, own) {
            (StopPlace::Here, Some(Self::Plays { since_ms, at_s })) => {
                let played_ms = at_ms.saturating_sub(since_ms);
                Some(in_lap(at_s + seconds_of(played_ms), length_s))
            }
            (StopPlace::Off | StopPlace::Here, _) => None,
            (StopPlace::Start, _) => Some(0.0),
            (StopPlace::End, _) => Some(length_s),
        }
    }
}

/// How a gate's part is used: its gatherable's times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PartUse {
    /// How long a use takes, ms.
    gather_ms: u64,
    /// How many players it takes.
    needed: u32,
    /// How long the part stays depleted after it, ms.
    respawn_ms: u64,
}

/// One gatherable part of a gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LivePart {
    /// Its gatherable value.
    state: u8,
    /// Its gatherable's times; `None` when it names none.
    uses: Option<PartUse>,
    /// Since when enough players stand on it (a pressure plate).
    pressed_ms: Option<u64>,
    /// When it is healthy again.
    back_ms: Option<u64>,
}

/// The vitals of a gate that takes hits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct GateHealth {
    /// The CRC-32 of its vitals row.
    vitals_id: u32,
    level: u32,
    max: u32,
    now: u32,
}

/// One gate of the running instance.
#[derive(Debug, Clone, PartialEq)]
struct LiveGate {
    def: Gate,
    /// The CRC-32 of its name and of each part's.
    name: Name,
    part_names: Vec<Name>,
    gde_ref: [u8; RAW_ID_LEN],
    /// Its entity is in the world.
    present: bool,
    parts: Vec<LivePart>,
    /// The version of its timeline lists (one counter per entity).
    version: u64,
    due: Vec<DueTimeline>,
    /// Where each of its looped timelines is, once it played, by component.
    loops: BTreeMap<u64, LoopPlace>,
    /// Its slot key in [`super::crafting::Stations`].
    number: Option<u64>,
    /// The mob that is it, for a creature.
    mob: Option<u64>,
    /// Its vitals, when it takes hits.
    health: Option<GateHealth>,
    /// The players may use it.
    usable: bool,
    /// how many times it came into the world
    came: u32,
    /// the open effect areas of its slice
    areas: Option<GateAreas>,
}

/// the open effect areas of a gate's slice
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GateAreas {
    /// their handle ([`SimWorld::open_slice_areas_at`])
    handle: u64,
    /// the state of the gate that they know
    state: u8,
    /// [`LiveGate::came`] of the gate that they are of
    came: u32,
}

/// The gatherable state member of component `component`.
pub(super) fn gatherable_member(component: u64, state: u8) -> BundleMember {
    BundleMember {
        component,
        state: MemberState::GatherableController(GatherableControllerState {
            gatherable_state: Some(state),
        }),
    }
}

/// `seconds` in whole milliseconds (a timeline's length, a delay).
pub(super) fn seconds_ms(seconds: f32) -> u64 {
    // A length of at most a few minutes.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a length of a few seconds"
    )]
    let ms = (seconds.max(0.0) * MS_PER_S) as u64;
    ms
}

/// `ms` in seconds.
fn seconds_of(ms: u64) -> f32 {
    #[allow(
        clippy::cast_precision_loss,
        reason = "the hours of a run in milliseconds"
    )]
    let ms = ms as f32;
    ms / MS_PER_S
}

/// Where a looped timeline of `length_s` is after `played_s`.
fn in_lap(played_s: f32, length_s: f32) -> f32 {
    if length_s > 0.0 {
        played_s % length_s
    } else {
        0.0
    }
}

/// The 1647 member of component `component` in `state`; `None` (logged) when it cannot encode.
pub(super) fn timeline_member(component: u64, state: &TimelineState) -> Option<BundleMember> {
    match state.body() {
        Ok(body) => Some(BundleMember {
            component,
            state: MemberState::Recorded {
                class: TIMELINE_TYPE_INDEX,
                body,
            },
        }),
        Err(reason) => {
            tracing::warn!(component, %reason, "gate timeline body");
            None
        }
    }
}

/// The timeline role that stands at its end while a gate has `state`.
const fn role_of(state: u8) -> TimelineRole {
    match state {
        DEPLETED_GATHERABLE => TimelineRole::Open,
        HEALTHY_GATHERABLE => TimelineRole::Close,
        _ => TimelineRole::Other,
    }
}

/// Puts `changed` into `members`: each replaces the member of its component, or joins them.
pub(super) fn merge_members(members: &mut Vec<BundleMember>, changed: &[BundleMember]) {
    for change in changed {
        match members
            .iter_mut()
            .find(|member| member.component == change.component)
        {
            Some(member) => *member = change.clone(),
            None => members.push(change.clone()),
        }
    }
}

/// The version of `gate`'s timeline lists at its spawn ([`VERSIONS_PER_TIMELINE`]).
fn entry_version(gate: &Gate) -> u64 {
    VERSIONS_PER_TIMELINE.saturating_mul(u64::try_from(gate.timelines.len()).unwrap_or(u64::MAX))
}

/// The word a script has for `state`; 0 for another state.
fn state_name(state: u8) -> Name {
    STATE_NAMES
        .iter()
        .find(|(_, value)| *value == state)
        .map_or(0, |(name, _)| *name)
}

/// The state the word `name` stands for.
fn state_of(name: Name) -> Option<u8> {
    STATE_NAMES
        .iter()
        .find(|(word, _)| *word == name)
        .map(|(_, state)| *state)
}

impl LiveGate {
    /// The gate `def`, not in the world yet and without an id.
    fn of(def: Gate, uses: &dyn Fn(&str) -> Option<PartUse>) -> Self {
        Self {
            name: lowercase_crc32(&def.name),
            part_names: def
                .parts
                .iter()
                .map(|part| lowercase_crc32(&part.name))
                .collect(),
            gde_ref: [0; RAW_ID_LEN],
            present: false,
            parts: def
                .parts
                .iter()
                .map(|part| LivePart {
                    state: part.first,
                    uses: part.gatherable.as_deref().and_then(uses),
                    pressed_ms: None,
                    back_ms: None,
                })
                .collect(),
            version: entry_version(&def),
            due: Vec::new(),
            loops: BTreeMap::new(),
            number: None,
            mob: None,
            health: None,
            usable: true,
            came: 0,
            areas: None,
            def,
        }
    }

    fn position(&self) -> Position {
        position(self.def.position)
    }

    /// The state it stands in: its first part's; healthy without one.
    fn state(&self) -> u8 {
        self.parts
            .first()
            .map_or(HEALTHY_GATHERABLE, |part| part.state)
    }

    /// The parts the child `child` of a script names: all of them for [`WHOLE`] or for a child
    /// the slice does not have.
    fn parts_of(&self, child: Name) -> Vec<usize> {
        let named: Vec<usize> = (0..self.parts.len())
            .filter(|part| self.part_names[*part] == child)
            .collect();
        if named.is_empty() {
            (0..self.parts.len()).collect()
        } else {
            named
        }
    }

    /// The name a script hears for part `part`: [`WHOLE`] for the one part of a gate.
    fn child(&self, part: usize) -> Name {
        if self.parts.len() == 1 {
            WHOLE
        } else {
            self.part_names[part]
        }
    }

    /// It takes the look and the parts of `slice`, a gate at the origin, at its own place.
    fn take_slice(&mut self, slice: &Self) {
        let (sin, cos) = self.def.yaw_deg.to_radians().sin_cos();
        let [x, y, z] = self.def.position;
        let mut def = Gate {
            name: self.def.name.clone(),
            entity: self.def.entity,
            position: self.def.position,
            yaw_deg: self.def.yaw_deg,
            scale: self.def.scale,
            script: self.def.script,
            ..slice.def.clone()
        };
        let moved = |[east, north, up]: [f32; 3]| {
            [
                east.mul_add(cos, north.mul_add(-sin, x)),
                east.mul_add(sin, north.mul_add(cos, y)),
                z + up,
            ]
        };
        for part in &mut def.parts {
            part.position = moved(part.position);
        }
        if let Some(hit_box) = def
            .breaks
            .as_mut()
            .and_then(|breaks| breaks.hit_box.as_mut())
        {
            hit_box.centre = moved(hit_box.centre);
            hit_box.yaw_deg += self.def.yaw_deg;
        }
        self.part_names.clone_from(&slice.part_names);
        self.parts.clone_from(&slice.parts);
        self.version = self.version.max(slice.version);
        self.def = def;
    }

    /// It comes into the world with every part in `state`; `None` leaves each its first state.
    /// Gives its spawn members: card, position, gatherables and every timeline, the one of its
    /// state stopped at its end and the others at 0.
    fn spawn(&mut self, state: Option<u8>) -> Vec<BundleMember> {
        self.present = true;
        self.came += 1;
        self.usable = true;
        self.due.clear();
        self.loops.clear();
        for (part, def) in self.parts.iter_mut().zip(&self.def.parts) {
            *part = LivePart {
                state: state.unwrap_or(def.first),
                uses: part.uses,
                pressed_ms: None,
                back_ms: None,
            };
        }
        let mut members = vec![card(self.def.asset, self.gde_ref)];
        if let Some(component) = self.def.position_component {
            let half_yaw = self.def.yaw_deg.to_radians() * HALF;
            members.push(place_member(component, self.def.position, half_yaw));
        }
        members.extend(self.def.variation.map(|look| BundleMember {
            component: look.component,
            state: MemberState::Recorded {
                class: VARIATION_TYPE_INDEX,
                body: variation_body(look.row),
            },
        }));
        for (part, def) in self.parts.iter().zip(&self.def.parts) {
            members.push(gatherable_member(def.component, part.state));
        }
        if let (Some(health), Some(breaks)) = (&mut self.health, &self.def.breaks) {
            health.now = health.max;
            let state =
                VitalsState::creature(health.now, health.max, health.vitals_id, 0, health.level);
            members.push(vitals_member(breaks, state));
        }
        let current = role_of(self.state());
        for timeline in &self.def.timelines {
            let at_end = timeline.role() == current && current != TimelineRole::Other;
            let state = if at_end && !self.parts.is_empty() {
                TimelineState::end(self.version, timeline.length_s)
            } else {
                TimelineState::unplayed(self.version)
            };
            members.extend(timeline_member(timeline.component, &state));
        }
        members
    }

    /// Part `part` takes `state` at `now_ms` with the timelines its slice plays for the change;
    /// `None` when nothing changes.
    fn set(&mut self, part: usize, state: u8, now_ms: u64) -> Option<Vec<BundleMember>> {
        let live = self.parts.get_mut(part).filter(|_| self.present)?;
        let from = live.state;
        if from == state {
            return None;
        }
        live.state = state;
        live.pressed_ms = None;
        live.back_ms = None;
        self.version += 1;
        let def: &GatePart = &self.def.parts[part];
        let mut members = vec![gatherable_member(def.component, state)];
        // What a lap of a looped timeline started still comes to its end.
        self.due
            .retain(|due| due.part != part || due.does == DueAct::End { of_lap: true });
        let stops = def.stops.iter();
        let stops = stops.filter(|stop| stop.from == from && stop.to == state);
        self.due.extend(stops.map(|stop| DueTimeline {
            due_ms: now_ms.saturating_add(seconds_ms(stop.delay_s)),
            part,
            component: stop.component,
            does: DueAct::Stop(stop.at),
        }));
        let plays = def.plays.iter();
        let plays = plays.filter(|play| play.from == from && play.to == state);
        self.due.extend(plays.map(|play| {
            let StatePlay {
                component,
                delay_s,
                every_s,
                resumes,
                ..
            } = *play;
            DueTimeline {
                due_ms: now_ms.saturating_add(seconds_ms(delay_s)),
                part,
                component,
                does: DueAct::Start { every_s, resumes },
            }
        }));
        members.extend(self.run_timelines(now_ms));
        Some(members)
    }

    /// Starts the timelines `plays` (component, delay) for part `part`; gives the states of
    /// those that start now.
    fn play(&mut self, part: usize, plays: &[(u64, f32)], now_ms: u64) -> Vec<BundleMember> {
        self.due
            .extend(plays.iter().map(|(component, delay_s)| DueTimeline {
                due_ms: now_ms.saturating_add(seconds_ms(*delay_s)),
                part,
                component: *component,
                does: DueAct::Start {
                    every_s: None,
                    resumes: false,
                },
            }));
        self.run_timelines(now_ms)
    }

    /// the trigger `name` of its slice comes at `now_ms`: the states of the timelines that start now
    fn trigger(&mut self, name: &str, now_ms: u64) -> Vec<BundleMember> {
        let own = self.def.triggers.iter().filter(|own| own.name == name);
        let plays: Vec<(u64, f32)> = own
            .flat_map(|own| &own.plays)
            .map(|play| (play.component, play.delay_s))
            .collect();
        self.play(self.parts.len(), &plays, now_ms)
    }

    /// The states of the timelines that start or stop by `now_ms`.
    fn run_timelines(&mut self, now_ms: u64) -> Vec<BundleMember> {
        let mut members = Vec::new();
        while let Some(at) = self.next_due(now_ms) {
            let due = self.due.remove(at);
            let known = self.def.timelines.iter();
            let mut timeline = known
                .filter(|timeline| timeline.component == due.component)
                .map(|timeline| (timeline.length_s, timeline.loops));
            let (length_s, loops) = timeline.next().unwrap_or_default();
            let state = match due.does {
                DueAct::Start { every_s, resumes } if loops => {
                    self.lap(due, every_s);
                    self.start_loop(due, length_s, resumes)
                }
                DueAct::Start { every_s, .. } => {
                    self.lap(due, every_s);
                    self.start_once(due, length_s, every_s.is_some())
                }
                DueAct::End { .. } => Some(TimelineState::end(self.version + 1, length_s)),
                DueAct::Stop(place) => self.stop_loop(due, length_s, place),
            };
            if let Some(state) = state {
                self.version += 1;
                merge_members(
                    &mut members,
                    timeline_member(due.component, &state).as_slice(),
                );
            }
        }
        members
    }

    /// The place in `due` of the first change that is due by `now_ms`.
    fn next_due(&self, now_ms: u64) -> Option<usize> {
        let due = self.due.iter().enumerate();
        due.filter(|(_, due)| due.due_ms <= now_ms)
            .min_by_key(|(_, due)| due.due_ms)
            .map(|(at, _)| at)
    }

    /// The next lap of a looped timeline starts the timeline of `due` again, `every_s` later.
    fn lap(&mut self, due: DueTimeline, every_s: Option<f32>) {
        let lap_ms = every_s.map(seconds_ms).filter(|lap_ms| *lap_ms > 0);
        self.due.extend(lap_ms.map(|lap_ms| DueTimeline {
            due_ms: due.due_ms.saturating_add(lap_ms),
            ..due
        }));
    }

    /// The timeline of `due` plays from its start to its end; `None` when a lap starts one that
    /// still plays, which has that state already.
    fn start_once(
        &mut self,
        due: DueTimeline,
        length_s: f32,
        of_lap: bool,
    ) -> Option<TimelineState> {
        // A timeline that starts again drops its last end.
        let ends = |other: &DueTimeline| {
            other.component == due.component && matches!(other.does, DueAct::End { .. })
        };
        let plays = self.due.iter().any(ends);
        self.due.retain(|other| !ends(other));
        self.due.push(DueTimeline {
            due_ms: due.due_ms.saturating_add(seconds_ms(length_s)),
            does: DueAct::End { of_lap },
            ..due
        });
        (!of_lap || !plays).then(|| TimelineState::start(self.version + 1))
    }

    /// The looped timeline of `due` plays, from where it stands when it `resumes`; `None` when
    /// it plays already.
    fn start_loop(
        &mut self,
        due: DueTimeline,
        length_s: f32,
        resumes: bool,
    ) -> Option<TimelineState> {
        let own = self.loops.get(&due.component).filter(|_| resumes);
        let at_s = LoopPlace::goes_on_s(own.copied(), length_s)?;
        let plays = LoopPlace::Plays {
            since_ms: due.due_ms,
            at_s,
        };
        self.loops.insert(due.component, plays);
        Some(TimelineState::resumed(self.version + 1, at_s))
    }

    /// The looped timeline of `due` stops at `place`; `None` when its state does not change.
    fn stop_loop(
        &mut self,
        due: DueTimeline,
        length_s: f32,
        place: StopPlace,
    ) -> Option<TimelineState> {
        if place == StopPlace::Off {
            self.loops.remove(&due.component);
        }
        let own = self.loops.get(&due.component).copied();
        let at_s = LoopPlace::stops_s(own, place, length_s, due.due_ms)?;
        self.loops.insert(due.component, LoopPlace::Stands { at_s });
        Some(TimelineState::paused(self.version + 1, at_s))
    }

    /// It takes a hit of `amount` at `now_ms`; `None` when it takes none now. Gives the changes,
    /// and whether it broke.
    fn hit(&mut self, amount: u32, now_ms: u64) -> Option<(Vec<BundleMember>, bool)> {
        let breaks = self.def.breaks.clone().filter(|_| self.present)?;
        let health = self.health.as_mut().filter(|health| health.now > 0)?;
        let first = health.now == health.max;
        health.now = health.now.saturating_sub(amount);
        let now = health.now;
        let state = if first {
            VitalsState::creature_first_damage(now)
        } else {
            VitalsState::creature_health(now)
        };
        let mut members = vec![vitals_member(&breaks, state)];
        if now == 0 {
            let plays: Vec<(u64, f32)> = breaks
                .plays
                .iter()
                .map(|play| (play.component, play.delay_s))
                .collect();
            members.extend(self.play(self.parts.len(), &plays, now_ms));
        }
        Some((members, now == 0))
    }

    /// The players broke it.
    fn broken(&self) -> bool {
        self.health.is_some_and(|health| health.now == 0)
    }

    /// The box its hits meet.
    fn hit_box(&self) -> Option<HitBox> {
        let hit_box = self.def.breaks.as_ref()?.hit_box?;
        Some(HitBox {
            centre: position(hit_box.centre),
            half_extents: hit_box.half_extents,
            yaw_rad: hit_box.yaw_deg.to_radians(),
            spawn_yaw_rad: self.def.yaw_deg.to_radians(),
        })
    }

    /// Where an attack from `from` meets it, while it stands and takes hits: the face of its box,
    /// else the body of a start object at its place.
    fn struck_at(&self, from: Position) -> Option<(Position, Capsule)> {
        self.health
            .filter(|health| self.present && health.now > 0)?;
        let hit_box = self.hit_box();
        Some(hit_box.map_or_else(
            || (self.position(), OBJECT_BODY),
            |hit_box| hit_box.stand_in(from),
        ))
    }

    /// Its interact state changes to `state` (a switch's use begins or ends); `None` for a
    /// gate without an interact state or out of the world.
    fn interact(&mut self, state: InteractState) -> Option<BundleMember> {
        let component = self.def.interact_component.filter(|_| self.present)?;
        self.version += 1;
        Some(BundleMember {
            component,
            state: MemberState::Interact(state),
        })
    }

    /// The healthy part a player uses by hand that is nearest to `position`.
    fn usable_part(&self, position: Position) -> Option<usize> {
        let distance = |part: &usize| {
            super::gates::position(self.def.parts[*part].position).horizontal_distance(position)
        };
        (0..self.parts.len())
            .filter(|part| {
                self.present
                    && self.usable
                    && self.parts[*part].state == HEALTHY_GATHERABLE
                    && self.def.parts[*part].plate_radius_m.is_none()
            })
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
    }

    /// It has an interact state and no gatherable: a use of it is only what its script hears.
    fn plain_use(&self) -> bool {
        self.present
            && self.usable
            && self.parts.is_empty()
            && self.def.interact_component.is_some()
    }

    /// A use of part `part` is done at `now_ms`: it is depleted, for its respawn time.
    fn used(&mut self, part: usize, now_ms: u64) -> Option<Vec<BundleMember>> {
        let members = self.set(part, DEPLETED_GATHERABLE, now_ms)?;
        let live = &mut self.parts[part];
        live.back_ms = live.uses.map(|uses| now_ms.saturating_add(uses.respawn_ms));
        Some(members)
    }

    /// Whether enough of the players at `standing` stand on the plate `part` at `now_ms` for its
    /// gather time; the start of a press plays its use timelines into `members`.
    fn pressed(
        &mut self,
        part: usize,
        standing: &[[f32; 3]],
        now_ms: u64,
        members: &mut Vec<BundleMember>,
    ) -> bool {
        let def = &self.def.parts[part];
        let (Some(radius_m), Some(uses)) = (def.plate_radius_m, self.parts[part].uses) else {
            return false;
        };
        if self.parts[part].state != HEALTHY_GATHERABLE {
            return false;
        }
        let at = position(def.position);
        let on_it = standing
            .iter()
            .filter(|player| {
                let height = player[2] - at.z;
                let [x, y, _] = **player;
                (x - at.x).hypot(y - at.y).hypot(height) <= radius_m
            })
            .count();
        if on_it < usize::try_from(uses.needed).unwrap_or(usize::MAX) {
            self.parts[part].pressed_ms = None;
            return false;
        }
        let since = match self.parts[part].pressed_ms {
            Some(since) => since,
            None => {
                self.parts[part].pressed_ms = Some(now_ms);
                members.extend(self.start_use(part, now_ms));
                now_ms
            }
        };
        now_ms.saturating_sub(since) >= uses.gather_ms
    }

    /// The timelines the start of a use of part `part` plays.
    fn start_use(&mut self, part: usize, now_ms: u64) -> Vec<BundleMember> {
        let plays: Vec<(u64, f32)> = self.def.parts[part]
            .use_plays
            .iter()
            .map(|play| (play.component, play.delay_s))
            .collect();
        self.play(part, &plays, now_ms)
    }
}

/// The lowest creature level.
const LOWEST_LEVEL: u32 = 1;

const fn position([x, y, z]: [f32; 3]) -> Position {
    Position { x, y, z }
}

/// What spawns and changes the gates of the running instance.
#[derive(Clone)]
pub(super) enum GateRules {
    /// The level's own scripts.
    Scripts(Box<ScriptRun>),
    /// The secret doors of a catacombs run: (lever, door) by gate; the start of the lever's use
    /// opens the door.
    Levers(Vec<(usize, usize)>),
    /// None: every gate is open.
    Open,
}

/// What a player can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Used {
    /// A part of a gate, both by index.
    Part(usize, usize),
    /// A gate without a gatherable, by index.
    Object(usize),
    /// The entity that runs a script, by the script's place.
    Script(usize),
}

/// What a player did with a gate since the last step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Use {
    /// What it is of.
    of: Used,
    /// The number of the player.
    player: u64,
    /// The use ended; otherwise it began.
    done: bool,
}

/// The gates of the running instance.
#[derive(Clone)]
pub(super) struct LevelGates {
    gates: Vec<LiveGate>,
    rules: GateRules,
    /// The slices the scripts give gates themselves, each as a gate at the origin.
    slices: Vec<LiveGate>,
    /// The uses since the last step, in order.
    uses: Vec<Use>,
    /// The uses of things without a gatherable that run: the player and its interaction.
    running: Vec<(u64, u64, Used)>,
    /// The volumes that attacks meet: the volume's index in the level's areas and its place.
    struck: Vec<(usize, Position)>,
    /// The volumes players' attacks met since the last step, with the player.
    strikes: Vec<(usize, u64)>,
    /// The players of the run, by their participant numbers.
    roster: Roster,
    /// The gates the players broke since the last step.
    broke: Vec<usize>,
    /// The solids of the standing gates.
    solids: ShownSolids,
    /// the open effect areas of the level script's own slice
    script_areas: Option<ScriptAreas>,
    /// the fights of a level that goes without its script
    fights: Option<AreaFights>,
}

/// the open effect areas of a level script's own slice
#[derive(Clone)]
struct ScriptAreas {
    /// their handle ([`SimWorld::open_areas`])
    handle: u64,
    /// the name of each one's entity, and what the script last switched it to
    switched: Vec<(Name, Option<bool>)>,
}

impl ScriptAreas {
    /// the areas that `switches` turns now, each with whether it goes on
    fn follow(&mut self, switches: &BTreeMap<Name, bool>) -> Vec<(usize, u64, bool)> {
        let mut turns = Vec::new();
        for (area, (name, last)) in self.switched.iter_mut().enumerate() {
            let now = switches.get(name).copied();
            if let Some(on) = now.filter(|_| now != *last) {
                *last = now;
                turns.push((area, 0, on));
            }
        }
        turns
    }

    /// the areas that the script turned on: they go off when no script runs any more
    fn let_go(&mut self) -> Vec<(usize, u64, bool)> {
        let mut turns = Vec::new();
        for (area, (_, last)) in self.switched.iter_mut().enumerate() {
            if last.take() == Some(true) {
                turns.push((area, 0, false));
            }
        }
        turns
    }
}

impl LevelGates {
    /// The gates of `level` with their `rules`, their ids in `namespace`; and their first
    /// spawns (a script makes its own at its first step). `uses` gives the times of a
    /// gatherable.
    pub(super) fn new(
        level: &GateLevel,
        rules: GateRules,
        uses: &dyn Fn(&str) -> Option<PartUse>,
        namespace: u64,
    ) -> (Self, Vec<GateChange>) {
        let gates = level
            .gates
            .iter()
            .enumerate()
            .map(|(index, gate)| LiveGate {
                gde_ref: dynamic_ref(namespace, index),
                ..LiveGate::of(gate.clone(), uses)
            })
            .collect();
        let mut made = Self {
            gates,
            rules,
            uses: Vec::new(),
            running: Vec::new(),
            struck: Vec::new(),
            strikes: Vec::new(),
            roster: Roster::default(),
            broke: Vec::new(),
            slices: level
                .script_slices
                .values()
                .flatten()
                .map(|slice| LiveGate::of(slice.clone(), uses))
                .collect(),
            solids: ShownSolids::default(),
            script_areas: None,
            fights: None,
        };
        let spawns = match &made.rules {
            GateRules::Scripts(_) => Vec::new(),
            GateRules::Levers(_) => made.stand(None),
            GateRules::Open => made.stand(Some(DEPLETED_GATHERABLE)),
        };
        (made, spawns)
    }

    /// Every gate that has a part and is not in the world comes, in `state` or its first one.
    fn stand(&mut self, state: Option<u8>) -> Vec<GateChange> {
        self.gates
            .iter_mut()
            .enumerate()
            .filter(|(_, live)| {
                !live.present && !live.parts.is_empty() && !live.def.slice.is_empty()
            })
            .map(|(gate, live)| GateChange::Spawn {
                gate,
                members: live.spawn(state),
            })
            .collect()
    }

    /// Gate `gate`'s entity has slot key `number`.
    pub(super) fn set_number(&mut self, gate: usize, number: Option<u64>) {
        if let Some(live) = self.gates.get_mut(gate) {
            live.number = number;
        }
    }

    /// The slot key of gate `gate`.
    pub(super) fn number(&self, gate: usize) -> Option<u64> {
        self.gates.get(gate).and_then(|live| live.number)
    }

    /// The solids of the standing gates, each in its gatherable state (a gate without one stands
    /// as it spawns: healthy), from the level's deferred slices `solids`.
    fn standing_bodies(&self, solids: &SliceSolids) -> Vec<Body> {
        self.gates
            .iter()
            .filter(|live| live.present && !live.broken())
            .flat_map(|live| {
                let state = match live.state() {
                    DEPLETED_GATHERABLE => SliceState::Depleted,
                    _ => SliceState::Healthy,
                };
                solids.bodies_in(
                    live.def.asset,
                    DYNAMIC_SLICE_SUB_ID,
                    live.def.position,
                    state,
                )
            })
            .collect()
    }

    /// The slot keys of every gate in the world.
    pub(super) fn numbers(&self) -> impl Iterator<Item = u64> + '_ {
        self.gates.iter().filter_map(|live| live.number)
    }

    /// The `GdeRef` and place of gate `gate`.
    pub(super) fn identity(&self, gate: usize) -> Option<([u8; RAW_ID_LEN], Position)> {
        self.gates
            .get(gate)
            .map(|live| (live.gde_ref, live.position()))
    }

    /// The slot key of the standing gate with `GdeRef` `gde_ref` that has a healthy part within
    /// `reach_m` of `position` (a switch a player gathers).
    pub(super) fn switch_at(
        &self,
        gde_ref: &[u8; RAW_ID_LEN],
        at: Position,
        reach_m: f32,
    ) -> Option<u64> {
        let live = self.gates.iter().find(|live| live.gde_ref == *gde_ref)?;
        let part = live.usable_part(at)?;
        let near = [live.def.position, live.def.parts[part].position]
            .into_iter()
            .any(|place| position(place).horizontal_distance(at) <= reach_m);
        live.number.filter(|_| near)
    }

    /// Whether the gate of slot key `number` is a gathering node.
    pub(super) fn is_node(&self, number: u64) -> bool {
        let mut nodes = self
            .gates
            .iter()
            .filter(|live| live.def.variation.is_some());
        nodes.any(|live| live.number == Some(number))
    }

    /// Where the switch of slot key `number` stands.
    pub(super) fn switch_place(&self, number: u64) -> Option<Position> {
        self.gates
            .iter()
            .find(|live| live.number == Some(number))
            .map(LiveGate::position)
    }

    /// Player `player`, at `at`, began to use the gate of slot key `number` (its gather
    /// started), or its use is `done`.
    pub(super) fn switch_used(&mut self, number: u64, player: u64, at: Position, done: bool) {
        let found = self
            .gates
            .iter()
            .position(|live| live.number == Some(number));
        if let Some(gate) = found
            && let Some(part) = self.gates[gate].usable_part(at)
        {
            self.uses.push(Use {
                of: Used::Part(gate, part),
                player,
                done,
            });
        }
    }

    /// Player `player` starts interaction `interaction` with the object `target` at `at`: the
    /// gate without a gatherable of that `GdeRef`, or a script's entity on the level's own object
    /// `level_object`, within `reach_m`. Whether there is one.
    fn start_plain_use(
        &mut self,
        (player, interaction): (u64, u64),
        target: &[u8; RAW_ID_LEN],
        level_object: Option<[u8; RAW_ID_LEN]>,
        (at, reach_m): (Position, f32),
    ) -> bool {
        let gate = self.gates.iter().position(|live| {
            live.gde_ref == *target
                && live.plain_use()
                && live.position().horizontal_distance(at) <= reach_m
        });
        let of = match (gate, &self.rules) {
            (Some(gate), _) => Used::Object(gate),
            (None, GateRules::Scripts(run)) if level_object == Some(*target) => {
                match run.usable_at(at, reach_m) {
                    Some(script) => Used::Script(script),
                    None => return false,
                }
            }
            _ => return false,
        };
        self.running.push((player, interaction, of));
        self.uses.push(Use {
            of,
            player,
            done: false,
        });
        true
    }

    /// Interaction `interaction` of player `player` ended.
    fn end_plain_use(&mut self, player: u64, interaction: u64) {
        let ended = |run: &(u64, u64, Used)| run.0 == player && run.1 == interaction;
        if let Some(at) = self.running.iter().position(ended) {
            let (_, _, of) = self.running.remove(at);
            self.uses.push(Use {
                of,
                player,
                done: true,
            });
        }
    }

    /// What the players' attacks from `from` can meet here: the gates that take hits, the
    /// volumes for attacks and the balls of objects, by target number.
    fn struck_places(&self, from: Position) -> Vec<(u64, Position, Capsule)> {
        let gates = (STRUCK_GATE_BASE..).zip(&self.gates);
        gates
            .filter_map(|(number, live)| {
                let (at, body) = live.struck_at(from)?;
                Some((number, at, body))
            })
            .chain(self.struck.iter().filter_map(|(area, at)| {
                let number = STRUCK_AREA_BASE + u64::try_from(*area).ok()?;
                Some((number, *at, OBJECT_BODY))
            }))
            .chain(self.balls())
            .collect()
    }

    /// The balls of objects that take hits now, as [`Self::struck_places`] gives them.
    fn balls(&self) -> Vec<(u64, Position, Capsule)> {
        let GateRules::Scripts(run) = &self.rules else {
            return Vec::new();
        };
        run.balls()
            .filter_map(|(number, ball)| {
                let number = STRUCK_BALL_BASE + u64::try_from(number).ok()?;
                let (floor, body) = ball_body(ball);
                Some((number, floor, body))
            })
            .collect()
    }

    /// An attack of player `player` with `amount` of health meets the target `target`
    /// ([`Self::struck_places`]) at `now_ms`; `None` when it is none. Gives the change of a gate
    /// with its `GdeRef`, and whether it broke.
    fn strike(&mut self, (player, amount): (u64, u32), target: u64, now_ms: u64) -> Option<Struck> {
        if target >= STRUCK_BALL_BASE {
            let ball = usize::try_from(target - STRUCK_BALL_BASE).ok()?;
            let hit = self.scripts()?.hit_ball(ball, now_ms);
            return hit.then_some(Struck::Volume);
        }
        if target >= STRUCK_AREA_BASE {
            let area = usize::try_from(target - STRUCK_AREA_BASE).ok()?;
            self.struck.iter().find(|(held, _)| *held == area)?;
            self.strikes.push((area, player));
            return Some(Struck::Volume);
        }
        let gate = usize::try_from(target.checked_sub(STRUCK_GATE_BASE)?).ok()?;
        let live = self.gates.get_mut(gate)?;
        let (members, broke) = live.hit(amount, now_ms)?;
        if broke {
            self.broke.push(gate);
        }
        Some(Struck::Gate {
            gde_ref: live.gde_ref,
            change: GateChange::Change { gate, members },
            broke,
        })
    }

    /// The first state of each gate of the level, with the script it stands under.
    fn first_states(&self) -> Vec<(usize, Name, Name)> {
        self.gates
            .iter()
            .filter_map(|live| {
                let first = live.def.parts.first()?.first;
                Some((live.def.script, live.name, state_name(first)))
            })
            .collect()
    }

    /// The script run of these gates.
    fn scripts(&mut self) -> Option<&mut ScriptRun> {
        match &mut self.rules {
            GateRules::Scripts(run) => Some(run),
            GateRules::Levers(_) | GateRules::Open => None,
        }
    }

    /// What happened to the gates by `now_ms`: the uses since the last step, the plates the
    /// players at `standing` press, the parts that are healthy again, the timelines due, the
    /// gates the players broke and the creatures that are dead (`fell`). Gives the changes, and
    /// what a script hears of them; `participant` gives a player's number in the run.
    pub(super) fn happened(
        &mut self,
        standing: &[[f32; 3]],
        participant: &dyn Fn(u64) -> Option<u32>,
        fell: &dyn Fn(u64) -> bool,
        now_ms: u64,
    ) -> (Vec<GateChange>, Vec<ScriptEvent>) {
        let mut changes = Vec::new();
        let mut events: Vec<ScriptEvent> = Vec::new();
        for gate in std::mem::take(&mut self.broke) {
            let live = &self.gates[gate];
            events.push((Some(live.def.script), LevelEvent::Killed(live.name)));
        }
        for live in &mut self.gates {
            if live.mob.is_some_and(fell) {
                live.mob = None;
                live.present = false;
                events.push((Some(live.def.script), LevelEvent::Killed(live.name)));
            }
        }
        let mut depleted = Vec::new();
        for used in std::mem::take(&mut self.uses) {
            let (script, object) = match used.of {
                Used::Part(gate, _) | Used::Object(gate) => {
                    (self.gates[gate].def.script, self.gates[gate].name)
                }
                Used::Script(script) => (script, self.script_name(script)),
            };
            if let Some(participant) = participant(used.player) {
                let event = if used.done {
                    LevelEvent::InteractEnd {
                        object,
                        participant,
                    }
                } else {
                    LevelEvent::Interact {
                        object,
                        participant,
                    }
                };
                events.push((Some(script), event));
            }
            let (Used::Part(gate, _) | Used::Object(gate)) = used.of else {
                continue;
            };
            let live = &mut self.gates[gate];
            let state = match (used.of, used.done) {
                (_, false) => INTERACT_STARTED,
                (Used::Part(..), true) => INTERACT_DONE,
                (_, true) => INTERACT_LEFT,
            };
            let mut members: Vec<BundleMember> = live.interact(state).into_iter().collect();
            if let Used::Part(_, part) = used.of {
                if used.done {
                    depleted.push((gate, part));
                } else {
                    members.extend(live.start_use(part, now_ms));
                }
            }
            change(&mut changes, gate, members);
            if let (GateRules::Levers(levers), false) = (&self.rules, used.done) {
                let doors: Vec<usize> = levers
                    .iter()
                    .filter(|(lever, _)| *lever == gate)
                    .map(|(_, door)| *door)
                    .collect();
                for door in doors {
                    let opened = self.gates[door].set(0, DEPLETED_GATHERABLE, now_ms);
                    change(&mut changes, door, opened.unwrap_or_default());
                }
            }
        }
        for (index, live) in self.gates.iter_mut().enumerate() {
            if !live.present {
                continue;
            }
            let mut members = Vec::new();
            for part in 0..live.parts.len() {
                if live.pressed(part, standing, now_ms, &mut members) {
                    depleted.push((index, part));
                }
                if live.parts[part].back_ms.is_some_and(|back| back <= now_ms)
                    && let Some(back) = live.set(part, HEALTHY_GATHERABLE, now_ms)
                {
                    members.extend(back);
                    events.push((Some(live.def.script), live.changed(part)));
                }
            }
            change(&mut changes, index, members);
        }
        for (gate, part) in depleted {
            let live = &mut self.gates[gate];
            if let Some(members) = live.used(part, now_ms) {
                events.push((Some(live.def.script), live.changed(part)));
                change(&mut changes, gate, members);
            }
        }
        for (index, live) in self.gates.iter_mut().enumerate() {
            let members = live.run_timelines(now_ms);
            change(&mut changes, index, members);
        }
        (changes, events)
    }

    /// The name of the entity that runs script `script`.
    fn script_name(&self, script: usize) -> Name {
        match &self.rules {
            GateRules::Scripts(run) => run.name_of(script),
            GateRules::Levers(_) | GateRules::Open => 0,
        }
    }

    /// Does what the scripts did, `actions` (each with its script's place), at `now_ms`.
    fn act(&mut self, actions: &[(usize, LevelAction)], now_ms: u64) -> Vec<GateChange> {
        let mut changes = Vec::new();
        for (script, action) in actions {
            let (LevelAction::Spawn { object, .. }
            | LevelAction::Despawn(object)
            | LevelAction::SetState { object, .. }
            | LevelAction::SetUsable { object, .. }
            | LevelAction::Switch { object, .. }) = *action
            else {
                continue;
            };
            // Two gates of a level can have one name: the script means both.
            for (gate, live) in self.gates.iter_mut().enumerate() {
                if live.name != object || live.def.script != *script {
                    continue;
                }
                match *action {
                    LevelAction::Spawn { state, slice, .. } if !live.present => {
                        let given = slice.and_then(|asset| {
                            self.slices.iter().find(|given| given.def.asset == asset)
                        });
                        if let Some(given) = given {
                            live.take_slice(given);
                        }
                        if live.def.slice.is_empty() {
                            continue;
                        }
                        if live.def.creature.is_some() {
                            live.present = true;
                            live.came += 1;
                            changes.push(GateChange::Creature { gate });
                            continue;
                        }
                        changes.push(GateChange::Spawn {
                            gate,
                            members: live.spawn(state_of(state)),
                        });
                    }
                    LevelAction::Despawn(_) if live.present => {
                        live.present = false;
                        live.due.clear();
                        changes.push(GateChange::Remove { gate });
                    }
                    LevelAction::SetState { child, state, .. } => {
                        let Some(state) = state_of(state) else {
                            continue;
                        };
                        for part in live.parts_of(child) {
                            let members = live.set(part, state, now_ms);
                            change(&mut changes, gate, members.unwrap_or_default());
                        }
                    }
                    LevelAction::SetUsable { on, .. } if live.usable != on => {
                        live.usable = on;
                        let state = InteractState {
                            enabled: Some(on),
                            has_interactors: None,
                        };
                        change(
                            &mut changes,
                            gate,
                            live.interact(state).into_iter().collect(),
                        );
                    }
                    _ => {}
                }
            }
        }
        changes
    }

    /// The script failed: every gate opens and stays open, and no blocker stands.
    fn open_all(&mut self, now_ms: u64) -> Vec<GateChange> {
        self.rules = GateRules::Open;
        let mut changes = Vec::new();
        for (gate, live) in self.gates.iter_mut().enumerate() {
            if live.present && live.parts.is_empty() {
                live.present = false;
                changes.push(GateChange::Remove { gate });
            }
            for part in 0..live.parts.len() {
                let members = live.set(part, DEPLETED_GATHERABLE, now_ms);
                change(&mut changes, gate, members.unwrap_or_default());
            }
        }
        changes.extend(self.stand(Some(DEPLETED_GATHERABLE)));
        changes
    }
}

impl LiveGate {
    /// What a script hears when part `part` changed by itself.
    fn changed(&self, part: usize) -> LevelEvent {
        LevelEvent::StateChanged {
            object: self.name,
            child: self.child(part),
            state: state_name(self.parts[part].state),
        }
    }
}

/// Adds the change of gate `gate` to `members`, when it has some.
fn change(changes: &mut Vec<GateChange>, gate: usize, members: Vec<BundleMember>) {
    if !members.is_empty() {
        changes.push(GateChange::Change { gate, members });
    }
}

/// The interact state a switch takes when its use begins, and when it ends: one interactor, then
/// no longer enabled (Observed: the catacomb wall torch lever, `CATACOMBS2` 431.572 and
/// 433.574 s).
const INTERACT_STARTED: InteractState = InteractState {
    enabled: None,
    has_interactors: Some(ONE_INTERACTOR),
};
/// See [`INTERACT_STARTED`].
const INTERACT_DONE: InteractState = InteractState {
    enabled: Some(false),
    has_interactors: None,
};
/// The interact state of an object without a gatherable after a use: it can be used again unless
/// its script says no (Inferred: such a use changes nothing on the object).
const INTERACT_LEFT: InteractState = InteractState {
    enabled: None,
    has_interactors: Some(0),
};

/// The lowest point of `ball` and its body as an attack meets it.
fn ball_body(ball: &ObjectArea) -> (Position, Capsule) {
    let [x, y, z] = ball.centre;
    let radius_m = ball.radius_m;
    let body = Capsule {
        radius_m,
        height_m: radius_m + radius_m,
        half_line_m: UPRIGHT,
    };
    (position([x, y, z - radius_m]), body)
}

/// What an attack met.
enum Struck {
    /// A volume a script watches, or a ball of an object.
    Volume,
    /// A gate that takes hits.
    Gate {
        gde_ref: [u8; RAW_ID_LEN],
        change: GateChange,
        broke: bool,
    },
}

/// The vitals member of a gate that takes hits.
fn vitals_member(breaks: &GateBreak, state: VitalsState) -> BundleMember {
    BundleMember {
        component: breaks.component,
        state: MemberState::Vitals(state),
    }
}

impl SimWorld {
    /// The gates of game mode `game_mode`'s level for the instance whose ids take `salt` (a
    /// catacombs run's: its secret doors and levers, [`super::catacombs`]): the last instance's
    /// gates go, the new ones come.
    pub(super) fn start_gates(&mut self, game_mode: Option<&str>, salt: u64) {
        self.stop_gates();
        if let Some((level, levers)) = self
            .catacomb_run()
            .map(super::catacombs::CatacombRun::gates)
        {
            self.spawn_gates(&level, GateRules::Levers(levers), salt);
            return;
        }
        let content = std::sync::Arc::clone(&self.content);
        let Some(level) = game_mode.and_then(|mode| content.dungeon_gates.of_mode(mode)) else {
            return;
        };
        let mut modes = level.game_modes.iter();
        let waits = modes.any(|mode| NEED_THROWN_ITEMS.contains(&mode.as_str()));
        let scripts = content
            .level_scripts
            .filter(|_| !waits)
            .and_then(|scripts| ScriptRun::new(scripts, level, salt));
        let rules = scripts.map_or(GateRules::Open, |run| GateRules::Scripts(Box::new(run)));
        self.spawn_gates(level, rules, salt);
        if let Some(gates) = self.dungeon_gates.as_mut().filter(|_| waits) {
            gates.fights = Some(AreaFights::default());
        }
    }

    /// Whether the level goes without its script, and its fights are lost as the script says.
    pub(super) fn has_area_fights(&self) -> bool {
        let gates = self.dungeon_gates.as_ref();
        gates.is_some_and(|gates| gates.fights.is_some())
    }

    /// Whether a script of the game drives the level.
    pub(super) fn has_level_script(&self) -> bool {
        let gates = self.dungeon_gates.as_ref();
        gates.is_some_and(|gates| matches!(gates.rules, GateRules::Scripts(_)))
    }

    /// The gates of `level` with their `rules`, their ids salted with `salt`, in the world.
    fn spawn_gates(&mut self, level: &GateLevel, rules: GateRules, salt: u64) {
        tracing::info!(
            level = %level.script_slice,
            gates = level.gates.len(),
            scripted = matches!(rules, GateRules::Scripts(_)),
            "dungeon gates"
        );
        let namespace = GATE_NAMESPACE ^ self.me.generation ^ salt;
        let gatherables = &self.content.gatherables;
        let (gates, spawns) =
            LevelGates::new(level, rules, &|name| part_use(gatherables, name), namespace);
        let mut gates = self.with_health(gates, level);
        gates.script_areas = self.open_script_areas(&level.script_slice);
        self.dungeon_gates = Some(gates);
        self.apply_gate_changes(spawns);
        self.sync_gate_solids();
        self.sync_gate_areas();
    }

    /// opens the effect areas of the level script slice `slice`; `None` when it has none
    fn open_script_areas(&mut self, slice: &str) -> Option<ScriptAreas> {
        let content = Arc::clone(&self.content);
        let own = content.effect_areas.of_script(slice);
        (!own.is_empty()).then(|| ScriptAreas {
            handle: self.open_areas(own.iter().map(|own| own.area.clone()).collect()),
            switched: own
                .iter()
                .map(|own| (lowercase_crc32(&own.name), None))
                .collect(),
        })
    }

    /// the effect areas of the gates that stand, each as the gate's state turns it, and those of the
    /// level script's own slice, as the script switched them
    fn sync_gate_areas(&mut self) {
        let Some(mut gates) = self.dungeon_gates.take() else {
            return;
        };
        let content = Arc::clone(&self.content);
        for live in &mut gates.gates {
            let stands = live.present && !live.broken();
            let state = live.state();
            // one that went and came back in one tick is another one
            if let Some(old) = live.areas.filter(|old| !stands || old.came != live.came) {
                self.close_slice_areas(old.handle);
                live.areas = None;
            }
            if !stands {
                continue;
            }
            let def = &live.def;
            let turns = |from: u8| -> Vec<(usize, u64, bool)> {
                let turns = content.effect_areas.turns_of(&def.slice).iter();
                turns
                    .filter(|turn| (turn.from, turn.to) == (from, state))
                    .map(|turn| (turn.area, turn.at_ms, turn.on))
                    .collect()
            };
            if let Some(open) = &mut live.areas {
                if open.state != state {
                    self.turn_slice_areas(open.handle, &turns(open.state));
                    open.state = state;
                }
                continue;
            }
            let place = yaw_place(def.position, def.yaw_deg, def.scale.unwrap_or(1.0));
            let Some(handle) = self.open_slice_areas_at(&def.slice, &place) else {
                continue;
            };
            // a script can bring it in another state than its slice loads in: that change is over
            let mut over = def
                .parts
                .first()
                .map_or_else(Vec::new, |part| turns(part.first));
            over.sort_by_key(|(_, at_ms, _)| *at_ms);
            for (_, at_ms, _) in &mut over {
                *at_ms = 0;
            }
            self.turn_slice_areas(handle, &over);
            live.areas = Some(GateAreas {
                handle,
                state,
                came: live.came,
            });
        }
        if let Some(areas) = &mut gates.script_areas {
            let turns = match &gates.rules {
                GateRules::Scripts(run) => areas.follow(run.switches()),
                _ => areas.let_go(),
            };
            self.turn_slice_areas(areas.handle, &turns);
        }
        self.dungeon_gates = Some(gates);
    }

    /// the standing gates `name` get the trigger `trigger` of their slice at `now_ms`: it starts
    /// timelines and turns areas on and off
    pub(super) fn trigger_gate(&mut self, name: &str, trigger: &str, now_ms: u64) {
        let Some(mut gates) = self.dungeon_gates.take() else {
            return;
        };
        let content = Arc::clone(&self.content);
        let name = lowercase_crc32(name);
        let mut changes = Vec::new();
        let named = gates.gates.iter_mut().enumerate();
        for (gate, live) in named.filter(|(_, live)| live.present && live.name == name) {
            change(&mut changes, gate, live.trigger(trigger, now_ms));
            if let Some(open) = live.areas {
                let turns = content
                    .effect_areas
                    .trigger_turns_of(&live.def.slice, trigger);
                self.turn_slice_areas(open.handle, &turns);
            }
        }
        self.dungeon_gates = Some(gates);
        self.apply_gate_changes(changes);
    }

    /// `gates` with the health of those that take hits and the volumes attacks meet, on `level`.
    fn with_health(&self, mut gates: LevelGates, level: &GateLevel) -> LevelGates {
        for live in &mut gates.gates {
            if let Some(breaks) = &live.def.breaks {
                let vitals_id = lowercase_crc32(&breaks.vitals);
                let spawn = self.script_spawn(vitals_id, live.def.position);
                live.health = self
                    .mobs
                    .full_health_of(vitals_id, spawn.0.level)
                    .map(|max| GateHealth {
                        vitals_id,
                        level: spawn.0.level,
                        max,
                        now: max,
                    });
            }
        }
        let scripts = &self.content.dungeon_scripts;
        let areas = level
            .game_modes
            .iter()
            .find_map(|mode| scripts.game_mode(mode))
            .map_or(&[][..], |script| script.trigger_areas.as_slice());
        gates.struck = areas
            .iter()
            .enumerate()
            .filter(|(_, area)| area.struck)
            .map(|(index, area)| (index, position(area.volume.place_m())))
            .collect();
        gates
    }

    /// The level spawn that a level script makes itself of vitals id `vitals_id` at `at`, with
    /// its overrides; without one, a spawn of the level of the nearest creature (Inferred: the
    /// creatures of one place of an instance have one level).
    fn script_spawn(&self, vitals_id: u32, at: [f32; 3]) -> (VitalsSpawn, Option<SpawnAi>) {
        let place = position(at);
        let away = |spawn: &VitalsSpawn| {
            let [_, _, z] = spawn.position;
            let level = place.horizontal_distance(position(spawn.position));
            level.hypot(z - place.z)
        };
        let held = self.combat.script_spawns.iter();
        let own = held
            .filter(|(spawn, _)| spawn.vitals_id == vitals_id && away(spawn) <= SAME_PLACE_M)
            .min_by(|(a, _), (b, _)| away(a).total_cmp(&away(b)));
        own.cloned().unwrap_or_else(|| {
            let spawns = self.combat.spawns.iter();
            let nearest = spawns.min_by(|a, b| away(a).total_cmp(&away(b)));
            let spawn = VitalsSpawn {
                vitals_id,
                level: nearest.map_or(LOWEST_LEVEL, |spawn| spawn.level),
                position: at,
                ..VitalsSpawn::default()
            };
            (spawn, None)
        })
    }

    /// The gates of the instance that ended go, and their solids with them.
    pub(super) fn stop_gates(&mut self) {
        if let Some(gates) = self.dungeon_gates.take() {
            for mob in gates.gates.iter().filter_map(|live| live.mob) {
                self.mobs.remove_gm(mob);
            }
            for number in gates.numbers() {
                self.stations.remove_camp(number);
            }
            let of_gates = gates.gates.iter().filter_map(|live| live.areas);
            let of_script = gates.script_areas.iter().map(|areas| areas.handle);
            for handle in of_gates.map(|open| open.handle).chain(of_script) {
                self.close_slice_areas(handle);
            }
            if let Some(shown) = gates.solids.mob_index() {
                self.mob_solids.take_away(shown);
                if let Some(area) = shown.area() {
                    self.mob_solids_turned(&area);
                }
            }
        }
    }

    /// The solids of the standing gates, over the level's ground; `None` without any.
    pub(super) fn gate_solids(&self) -> Option<Arc<CollisionIndex>> {
        self.dungeon_gates.as_ref()?.solids.index().cloned()
    }

    /// The standing gates' solids, in every player's ground and in the mobs'. A catacombs run's
    /// players and mobs stand on its tiles' solids instead ([`super::catacombs`]), which its gates
    /// have none of.
    fn sync_gate_solids(&mut self) {
        if self.catacomb_run().is_some() {
            return;
        }
        let Some(gates) = &mut self.dungeon_gates else {
            return;
        };
        let bodies = gates.standing_bodies(&self.content.slice_solids);
        let before = gates.solids.mob_index().cloned();
        let turned = gates.solids.show(&self.content.slice_solids, bodies);
        if turned.is_some() {
            match (gates.solids.mob_index(), &before) {
                (Some(shown), _) => self.mob_solids.stand(Arc::clone(shown)),
                (None, Some(before)) => self.mob_solids.take_away(before),
                (None, None) => {}
            }
        }
        if let Some(area) = turned {
            self.solids_turned(area, self.last_now_ms);
        }
    }

    /// The gates' part of the tick at `now_ms`, after `run`'s step: what the players did with
    /// the gates, then the level's scripts.
    pub(super) fn tick_gates(&mut self, run: &mut DungeonRun, now_ms: u64) {
        let Some(mut gates) = self.dungeon_gates.take() else {
            return;
        };
        let mut roster = std::mem::take(&mut gates.roster);
        let people = self.level_people(&mut roster);
        let participant = |number: u64| roster.participant(number);
        let standing: Vec<[f32; 3]> = people
            .iter()
            .filter(|person| !person.dead)
            .map(|person| person.at)
            .collect();
        let mobs = &self.mobs;
        let fell = |mob: u64| !mobs.lives(mob);
        let (mut changes, mut events) = gates.happened(&standing, &participant, &fell, now_ms);
        let first_states = gates.first_states();
        let strikes = std::mem::take(&mut gates.strikes);
        let mut level_members = Vec::new();
        if let Some(scripts) = gates.scripts() {
            let mut sight = self.level_sight(run, &people, &strikes);
            sight.first_states = first_states;
            events.extend(
                scripts
                    .encounter_events(run)
                    .into_iter()
                    .map(|event| (None, event)),
            );
            if sight.entered(lowercase_crc32(START_AREA_ENTITY)) {
                self.start_run_clock();
            }
            let step = scripts.step(&sight, &events, now_ms);
            if self.level_object_ref().is_some() {
                level_members = scripts.changed_members();
            }
            self.follow_level_script(scripts.main_state(), scripts.objective());
            if let Ok(actions) = &step {
                self.move_by_script(scripts.moves(actions, &roster), now_ms);
            }
            changes.extend(match step {
                Ok(actions) => {
                    self.act_on_run(&actions, &roster);
                    run.follow_script(&actions, scripts.at_last_state());
                    let mut changes = gates.act(&actions, now_ms);
                    let states = gates.scripts().map(ScriptRun::changed_objects);
                    for (gate, state) in states.unwrap_or_default() {
                        change(&mut changes, gate, vec![state]);
                    }
                    changes
                }
                Err(error) => {
                    tracing::error!(%error, "the level script failed: every gate opens");
                    run.go_on_without_script();
                    gates.open_all(now_ms)
                }
            });
        }
        if let Some(fights) = &mut gates.fights {
            let sight = self.level_sight(run, &people, &[]);
            let actions = fights.step(&sight, now_ms);
            self.act_on_run(&actions, &roster);
            run.follow_script(&actions, false);
        }
        gates.roster = roster;
        self.dungeon_gates = Some(gates);
        self.apply_gate_changes(changes);
        self.change_level_object(level_members);
        self.sync_gate_solids();
        self.sync_gate_areas();
    }

    /// Player `entity` (`number`) starts interaction `request` with a gate without a gatherable or
    /// a puzzle's piece, and its client gets the answer. Whether the object is one.
    pub(super) fn gate_interaction(
        &mut self,
        entity: Entity,
        number: u64,
        request: InteractionRequest,
        name: &[u8],
    ) -> bool {
        let level_object = self.level_object_ref();
        let Some(at) = self
            .world
            .get::<super::Body>(entity)
            .map(|body| body.motion.position())
        else {
            return false;
        };
        let interaction = (number, request.interaction);
        let reach = (at, GATHER_REACH_M);
        let started = self.dungeon_gates.as_mut().is_some_and(|gates| {
            gates.start_plain_use(interaction, &request.target, level_object, reach)
        });
        if started {
            let answer = gather_answer(number, request, INTERACTION_ACCEPTED, name);
            self.send_to(entity, &[answer]);
        }
        started
    }

    /// Interaction `interaction` of player `entity` ended, that of a gate too.
    pub(super) fn gate_interaction_ended(&mut self, entity: Entity, interaction: u64) {
        let Some(number) = self.world.get::<Player>(entity).map(|player| player.number) else {
            return;
        };
        if let Some(gates) = &mut self.dungeon_gates {
            gates.end_plain_use(number, interaction);
        }
    }

    /// The things of the level script that an attack from `from` can meet, by target number.
    pub(super) fn gate_places(&self, from: Position) -> Vec<(u64, Position, Capsule)> {
        let gates = self.dungeon_gates.as_ref();
        gates.map_or_else(Vec::new, |gates| gates.struck_places(from))
    }

    /// The same within `radius_m` of `centre` (a spell area's pass).
    pub(super) fn gates_within(&self, centre: Position, radius_m: f32) -> Vec<u64> {
        self.gate_places(centre)
            .into_iter()
            .filter(|(_, at, body)| at.horizontal_distance(centre) <= radius_m + body.radius_m)
            // The balls hang high above the players.
            .filter(|(number, at, _)| *number < STRUCK_BALL_BASE || at.z - centre.z <= radius_m)
            .map(|(number, ..)| number)
            .collect()
    }

    /// The hit box of the target `target`: a mob's, or a gate's.
    pub(super) fn hit_box_of(&self, target: u64) -> Option<HitBox> {
        let gate = || {
            let gate = usize::try_from(target.checked_sub(STRUCK_GATE_BASE)?).ok()?;
            self.dungeon_gates.as_ref()?.gates.get(gate)?.hit_box()
        };
        self.mobs.hit_box(target).or_else(gate)
    }

    /// The target number of the gate that takes hits with the facet entity `facet`.
    pub(super) fn gate_target_of(&self, facet: u64) -> Option<u64> {
        let gates = &self.dungeon_gates.as_ref()?.gates;
        (STRUCK_GATE_BASE..)
            .zip(gates)
            .find(|(_, live)| live.def.breaks.is_some() && facet_of_raw_id(&live.gde_ref) == facet)
            .map(|(number, _)| number)
    }

    /// A hit of the player `number` of `attacker` with its attack `damage_id` on `target` at
    /// `now_ms`; `None` when `target` is nothing of the level script. A gate loses the hit's
    /// health, and the player gets the hit's 2071 as on a start object that takes the players'
    /// hits ([`super::encounter_roots`]); a volume only tells its script.
    pub(super) fn gate_hit(
        &mut self,
        attacker: &ConnectionRef,
        number: u64,
        target: u64,
        damage_id: &str,
        now_ms: u64,
    ) -> Option<Result<AttackOutcome, AttackRefusal>> {
        if !(STRUCK_GATE_BASE..STRUCK_END).contains(&target) {
            return None;
        }
        let Some(row) = self.combat.data.attack(damage_id) else {
            return Some(Err(AttackRefusal::NotWeaponAttack));
        };
        let tag = row.damage_type.unwrap_or(HIT_TAG);
        let amount = self.level_hit_amount(number, row.coefficient);
        let gates = self.dungeon_gates.as_mut();
        let Some(struck) = gates.and_then(|gates| gates.strike((number, amount), target, now_ms))
        else {
            return Some(Err(AttackRefusal::TargetDead));
        };
        if let Struck::Gate {
            gde_ref,
            change,
            broke,
        } = struck
        {
            self.apply_gate_changes(vec![change]);
            let item = DamageItem {
                tag,
                amount: amount_of(amount),
                scale: NEUTRAL_SCALE,
            };
            let card = (gde_ref, facet_of_raw_id(&gde_ref));
            let dealt = DamageDealtMsg::on_spawned_object(number, card, item, broke);
            self.send_reliable(attacker.clone(), &ServerMessage::DamageDealt(dealt));
        }
        Some(Ok(AttackOutcome::Hit { target, amount }))
    }

    /// The slot key of the switch with `GdeRef` `gde_ref` within `reach_m` of `position` that a
    /// player can use now.
    pub(super) fn gate_switch_at(
        &self,
        gde_ref: &[u8; RAW_ID_LEN],
        position: Position,
        reach_m: f32,
    ) -> Option<u64> {
        self.dungeon_gates
            .as_ref()
            .and_then(|gates| gates.switch_at(gde_ref, position, reach_m))
    }

    /// Where the switch of slot key `number` stands.
    pub(super) fn gate_switch_place(&self, number: u64) -> Option<Position> {
        self.dungeon_gates.as_ref()?.switch_place(number)
    }

    /// Player `player`'s gather of the gate of slot key `number` started, or is `done`.
    pub(super) fn gate_switch_used(&mut self, number: u64, player: u64, done: bool) {
        let at = self
            .player_by_number(player)
            .and_then(|entity| self.world.get::<super::Body>(entity))
            .map(|body| body.motion.position())
            .or_else(|| self.gate_switch_place(number));
        if let (Some(gates), Some(at)) = (&mut self.dungeon_gates, at) {
            gates.switch_used(number, player, at, done);
        }
    }

    fn apply_gate_changes(&mut self, changes: Vec<GateChange>) {
        for change in changes {
            let Some(gates) = &mut self.dungeon_gates else {
                return;
            };
            match change {
                GateChange::Spawn { gate, members } => {
                    let Some((gde_ref, position)) = gates.identity(gate) else {
                        continue;
                    };
                    let number = self.stations.place_camp(|_| Station {
                        gde_ref,
                        position,
                        station_type: String::new(),
                        name: Vec::new(),
                        members,
                    });
                    gates.set_number(gate, Some(number));
                }
                GateChange::Creature { gate } => {
                    let def = &gates.gates[gate].def;
                    let (asset, at) = (def.asset, def.position);
                    let vitals = def.creature.as_deref().map(lowercase_crc32);
                    let mob = vitals.and_then(|vitals| {
                        let (spawn, ai) = self.script_spawn(vitals, at);
                        self.mobs.spawn_gm(spawn, ai, Some(asset))
                    });
                    match mob {
                        Some(mob) => self.mobs.hold_gm(mob),
                        None => tracing::warn!(gate, "a script's creature has no combat rows"),
                    }
                    if let Some(gates) = &mut self.dungeon_gates {
                        gates.gates[gate].mob = mob;
                    }
                }
                GateChange::Change { gate, members } => {
                    if let Some(number) = gates.number(gate) {
                        self.stations.change_camp(
                            number,
                            |spawn| merge_members(spawn, &members),
                            members.clone(),
                        );
                    }
                }
                GateChange::Remove { gate } => {
                    if let Some(number) = gates.number(gate) {
                        self.stations.remove_camp(number);
                    }
                    gates.set_number(gate, None);
                    if let Some(mob) = gates.gates[gate].mob.take() {
                        self.mobs.remove_gm(mob);
                    }
                }
            }
        }
    }
}

/// The times of the gatherable `name`. Its respawn time is the shortest (which of the table's
/// two times a respawn takes is Unknown; those of the gates differ by no more than 2 s, or are
/// longer than a run).
fn part_use(gatherables: &Gatherables, name: &str) -> Option<PartUse> {
    let crc = lowercase_crc32(name);
    let gatherable = gatherables.get(crc)?;
    let (shortest, longest) = gatherable.respawn_ms;
    Some(PartUse {
        gather_ms: gatherable.gather_ms,
        needed: gatherables.gatherers_needed(crc).max(ONE_GATHERER),
        respawn_ms: shortest.min(longest),
    })
}

#[cfg(test)]
pub(in crate::world) mod tests {
    use nw_content::dungeon_gates::{GateTimeline, GateTrigger, StateStop, UsePlay};

    use super::super::crafting::{CARD_COMPONENT, Stations};
    use super::super::slots::Slot;
    use super::*;
    use nw_messages::timeline_state::{PLAYING, STOPPED};
    use nw_messages::wire::Reader;

    const NOW: u64 = 10_000;
    const GATE_S: f32 = 8.0;
    const GATE_MS: u64 = 8_000;
    const NAMESPACE: u64 = 7;
    const ORIGIN: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    const POSITION: u64 = 1;
    const GATHERABLE: u64 = 2;
    const CLOSE_TIMELINE: u64 = 3;
    const OPEN_TIMELINE: u64 = 4;
    /// An Amrine-shaped made-up level: an exit door, the boss door and the portal stone.
    const EXIT_DOOR: &str = "ChamberExitDoor";
    const BOSS_DOOR: &str = "ObeliskEntryDoor";
    const PORTAL: &str = "PortalStoneArt";
    /// The version of a test gate (two timelines) at its spawn: retail's 4 (Amrine 243.836 s).
    const ENTRY: u64 = 4;

    /// The one gatherable part of a test gate: each change plays the timeline of its way.
    pub(in crate::world) fn part(name: &str, position: [f32; 3]) -> GatePart {
        let play = |from, to, component| StatePlay {
            from,
            to,
            component,
            delay_s: 0.0,
            every_s: None,
            resumes: false,
        };
        GatePart {
            name: name.to_owned(),
            position,
            component: GATHERABLE,
            gatherable: None,
            first: HEALTHY_GATHERABLE,
            plays: vec![
                play(HEALTHY_GATHERABLE, DEPLETED_GATHERABLE, OPEN_TIMELINE),
                play(DEPLETED_GATHERABLE, HEALTHY_GATHERABLE, CLOSE_TIMELINE),
            ],
            use_plays: Vec::new(),
            plate_radius_m: None,
            stops: Vec::new(),
        }
    }

    fn gate(name: &str, at: [f32; 3]) -> Gate {
        Gate {
            name: name.to_owned(),
            entity: 1,
            slice: "slices/test/gate.dynamicslice".to_owned(),
            asset: [9; 16],
            position: at,
            yaw_deg: 90.0,
            position_component: Some(POSITION),
            parts: vec![part(name, at)],
            timelines: vec![
                GateTimeline {
                    name: "Timeline_Close".to_owned(),
                    component: CLOSE_TIMELINE,
                    length_s: GATE_S,
                    loops: false,
                },
                GateTimeline {
                    name: "Timeline_Open".to_owned(),
                    component: OPEN_TIMELINE,
                    length_s: GATE_S,
                    loops: false,
                },
            ],
            ..Gate::default()
        }
    }

    pub(in crate::world) fn level() -> GateLevel {
        GateLevel {
            script_slice: "slices/dungeon/levelscripts/test.dynamicslice".to_owned(),
            level: "nw_dungeon_test_00".to_owned(),
            game_modes: vec!["DungeonTest".to_owned()],
            gates: vec![
                gate(EXIT_DOOR, [895.5, 797.3, 145.2]),
                gate(BOSS_DOOR, [899.7, 861.6, 141.8]),
                gate(PORTAL, [868.2, 891.9, 142.6]),
            ],
            ..GateLevel::default()
        }
    }

    /// The gates of `level` closed, as levers with no door.
    fn closed(level: &GateLevel) -> (LevelGates, Vec<GateChange>) {
        LevelGates::new(level, GateRules::Levers(Vec::new()), &|_| None, NAMESPACE)
    }

    /// What a script does: `object` takes `state`.
    fn sets(object: &str, state: Name) -> (usize, LevelAction) {
        let set = LevelAction::SetState {
            object: lowercase_crc32(object),
            child: WHOLE,
            state,
        };
        (0, set)
    }

    fn quiet(gates: &mut LevelGates, now_ms: u64) -> Vec<GateChange> {
        gates.happened(&[], &|_| None, &|_| false, now_ms).0
    }

    fn body_of(members: &[BundleMember], component: u64) -> Option<Vec<u8>> {
        members.iter().find_map(|member| match &member.state {
            MemberState::Recorded { body, .. } if member.component == component => {
                Some(body.clone())
            }
            _ => None,
        })
    }

    fn gatherable_of(members: &[BundleMember]) -> Option<u8> {
        members.iter().find_map(|member| match &member.state {
            MemberState::GatherableController(state) if member.component == GATHERABLE => {
                state.gatherable_state
            }
            _ => None,
        })
    }

    fn change_of(changes: &[GateChange], wanted: usize) -> Option<&[BundleMember]> {
        changes.iter().find_map(|change| match change {
            GateChange::Change { gate, members } if *gate == wanted => Some(members.as_slice()),
            _ => None,
        })
    }

    #[test]
    fn a_script_opens_a_door_and_its_timeline_ends_later() {
        let (mut gates, spawns) = closed(&level());
        assert_eq!(spawns.len(), 3, "every gate stands closed");
        let changes = gates.act(&[sets(EXIT_DOOR, DEPLETED)], NOW);
        let opened = change_of(&changes, 0).expect("the exit door changes");
        assert_eq!(gatherable_of(opened), Some(DEPLETED_GATHERABLE));
        assert_eq!(
            body_of(opened, OPEN_TIMELINE),
            Some(TimelineState::start(ENTRY + 2).body().expect("start"))
        );
        assert!(change_of(&changes, 1).is_none(), "only the named door");
        assert!(quiet(&mut gates, NOW + GATE_MS - 1).is_empty());
        let ended = quiet(&mut gates, NOW + GATE_MS);
        assert_eq!(
            body_of(change_of(&ended, 0).expect("end"), OPEN_TIMELINE),
            Some(TimelineState::end(ENTRY + 3, GATE_S).body().expect("end"))
        );
    }

    /// A gate whose looped timeline plays while it is healthy and starts its other timeline each
    /// lap; its change to depleted stops the loop at `at`.
    fn looped(at: StopPlace, resumes: bool) -> LevelGates {
        let mut level = level();
        let gate = &mut level.gates[0];
        gate.timelines[0].length_s = LAP_S;
        gate.timelines[0].loops = true;
        let back = |component, delay_s, every_s, resumes| StatePlay {
            from: DEPLETED_GATHERABLE,
            to: HEALTHY_GATHERABLE,
            component,
            delay_s,
            every_s,
            resumes,
        };
        let part = &mut gate.parts[0];
        part.first = DEPLETED_GATHERABLE;
        part.plays = vec![
            back(CLOSE_TIMELINE, 0.0, None, resumes),
            back(OPEN_TIMELINE, CLIP_S, Some(LAP_S), false),
        ];
        part.stops = vec![StateStop {
            from: HEALTHY_GATHERABLE,
            to: DEPLETED_GATHERABLE,
            component: CLOSE_TIMELINE,
            delay_s: 0.0,
            at,
        }];
        closed(&level).0
    }

    const LAP_S: f32 = 6.0;
    const LAP_MS: u64 = 6_000;
    const CLIP_S: f32 = 0.5;
    const CLIP_MS: u64 = 500;

    /// The bytes of `state`.
    fn body(state: &TimelineState) -> Option<Vec<u8>> {
        Some(state.body().expect("body"))
    }

    #[test]
    fn a_looped_timeline_plays_until_a_change_stops_it() {
        const LAPS: u64 = 20;
        let mut gates = looped(StopPlace::Off, false);
        let changes = gates.act(&[sets(EXIT_DOOR, HEALTHY)], NOW);
        let on = change_of(&changes, 0).expect("the loop starts");
        let started = body(&TimelineState::start(ENTRY + 2));
        assert_eq!(body_of(on, CLOSE_TIMELINE), started);
        let clip = quiet(&mut gates, NOW + CLIP_MS);
        let clip = change_of(&clip, 0).expect("its clip starts the other");
        assert_eq!(
            body_of(clip, OPEN_TIMELINE),
            body(&TimelineState::start(ENTRY + 3))
        );
        let last = NOW + LAPS * LAP_MS + CLIP_MS;
        for now_ms in (NOW + CLIP_MS..=last).step_by(100) {
            assert_eq!(quiet(&mut gates, now_ms), [], "no end at {now_ms}");
        }
        let changes = gates.act(&[sets(EXIT_DOOR, DEPLETED)], last + 1);
        let off = change_of(&changes, 0).expect("the state changes");
        assert_eq!(off.len(), 1, "the loop stops without a state");
        assert_eq!(quiet(&mut gates, last + GATE_MS - 1), []);
        let ended = quiet(&mut gates, last + GATE_MS);
        assert_eq!(
            body_of(change_of(&ended, 0).expect("end"), OPEN_TIMELINE),
            body(&TimelineState::end(ENTRY + 5, GATE_S)),
            "what the last lap started plays to its end"
        );
        assert_eq!(quiet(&mut gates, last + LAPS * LAP_MS), [], "no more laps");
    }

    #[test]
    fn a_paused_loop_goes_on_from_where_it_stood() {
        const PLAYED_MS: u64 = LAP_MS + 1_500;
        const HEAD_S: f32 = 1.5;
        let mut gates = looped(StopPlace::Here, true);
        gates.act(&[sets(EXIT_DOOR, HEALTHY)], NOW);
        let changes = gates.act(&[sets(EXIT_DOOR, DEPLETED)], NOW + PLAYED_MS);
        let paused = body_of(change_of(&changes, 0).expect("it pauses"), CLOSE_TIMELINE);
        let changes = gates.act(&[sets(EXIT_DOOR, HEALTHY)], NOW + 2 * PLAYED_MS);
        let resumed = body_of(change_of(&changes, 0).expect("it goes on"), CLOSE_TIMELINE);
        let head = |body: Option<Vec<u8>>| {
            let body = body.expect("a state");
            let state = TimelineState::read(&mut Reader::new(&body)).expect("read");
            let plays = state.play_states.expect("states").elements[0];
            (plays, state.play_heads.expect("heads").elements[0])
        };
        assert_eq!(head(paused), (STOPPED, HEAD_S));
        assert_eq!(head(resumed), (PLAYING, HEAD_S));
    }

    #[test]
    fn a_place_a_script_fills_takes_the_look_and_the_parts_of_the_slice() {
        const LOOK: u64 = 6;
        const ROW: u16 = 3;
        const ASSET: [u8; 16] = [4; 16];
        const PART_EAST_M: f32 = 2.0;
        let at = [100.0, 200.0, 10.0];
        let mut place = gate(EXIT_DOOR, at);
        place.slice = String::new();
        place.parts.clear();
        place.timelines.clear();
        let mut given = gate("Slice", [0.0; 3]);
        given.asset = ASSET;
        given.yaw_deg = 0.0;
        given.parts = vec![part("Seed", [PART_EAST_M, 0.0, 0.0])];
        given.variation = Some(nw_content::dungeon_gates::GateVariation {
            component: LOOK,
            row: ROW,
        });
        let slice = "slices/test/seed.dynamicslice".to_owned();
        let level = GateLevel {
            gates: vec![place],
            script_slices: [(slice, vec![given])].into(),
            ..level()
        };
        let (mut gates, _) = closed(&level);
        gates.gates[0].present = false;
        let spawn = LevelAction::Spawn {
            object: lowercase_crc32(EXIT_DOOR),
            state: HEALTHY,
            slice: Some(ASSET),
        };
        let changes = gates.act(&[(0, spawn)], NOW);
        let [GateChange::Spawn { gate: 0, members }] = changes.as_slice() else {
            panic!("{changes:?}");
        };
        assert_eq!(body_of(members, LOOK), Some(variation_body(ROW)));
        let [x, y, _] = gates.gates[0].def.parts[0].position;
        // The place faces 90 degrees: the slice's east is its north.
        assert!((x - at[0]).abs() < 1e-3, "{x}");
        assert!((y - at[1] - PART_EAST_M).abs() < 1e-3, "{y}");
        assert_eq!(gates.gates[0].def.name, EXIT_DOOR);
    }

    #[test]
    fn a_change_before_the_last_timeline_ended_drops_its_end() {
        let (mut gates, _) = closed(&level());
        gates.act(&[sets(BOSS_DOOR, DEPLETED)], NOW);
        let closed = gates.act(&[sets(BOSS_DOOR, HEALTHY)], NOW + 1);
        let door = change_of(&closed, 1).expect("the boss door closes");
        assert_eq!(gatherable_of(door), Some(HEALTHY_GATHERABLE));
        assert!(body_of(door, CLOSE_TIMELINE).is_some());
        let ended = quiet(&mut gates, NOW + 1 + GATE_MS);
        let door = change_of(&ended, 1).expect("the close ends");
        assert!(body_of(door, CLOSE_TIMELINE).is_some());
        assert!(body_of(door, OPEN_TIMELINE).is_none(), "no end of the open");
    }

    #[test]
    fn a_level_without_a_script_is_open_from_the_start() {
        let (_, spawns) = LevelGates::new(&level(), GateRules::Open, &|_| None, NAMESPACE);
        assert_eq!(spawns.len(), 3);
        for spawn in &spawns {
            let GateChange::Spawn { members, .. } = spawn else {
                panic!("a spawn");
            };
            assert_eq!(gatherable_of(members), Some(DEPLETED_GATHERABLE));
        }
    }

    #[test]
    fn a_failed_script_opens_every_gate_and_takes_the_blocker() {
        const BLOCKER: &str = "BossArenaBlocker";
        let mut level = level();
        let mut blocker = gate(BLOCKER, [1.0, 2.0, 3.0]);
        blocker.parts.clear();
        blocker.timelines.clear();
        level.gates.push(blocker);
        let (mut gates, _) = closed(&level);
        gates.act(
            &[(
                0,
                LevelAction::Spawn {
                    object: lowercase_crc32(BLOCKER),
                    state: HEALTHY,
                    slice: None,
                },
            )],
            NOW,
        );
        let changes = gates.open_all(NOW);
        assert!(changes.contains(&GateChange::Remove { gate: 3 }));
        for gate in 0..3 {
            let members = change_of(&changes, gate).expect("it opens");
            assert_eq!(gatherable_of(members), Some(DEPLETED_GATHERABLE));
        }
    }

    /// A plate that takes one player 100 ms is depleted while a player stands on it, plays the
    /// timeline of its use, and is healthy again after its respawn time; a script hears both. A
    /// locked plate does nothing.
    #[test]
    fn a_player_on_a_plate_presses_it_until_it_comes_back() {
        const PLATE: &str = "PressurePlate01";
        const SEALED: &str = "PressurePlate02";
        const KIND: &str = "PressurePlate_Test";
        const AT: [f32; 3] = [10.0, 20.0, 30.0];
        const FAR: [f32; 3] = [10.0, 30.0, 30.0];
        const PRESS_MS: u64 = 100;
        const BACK_MS: u64 = 750;
        let plate = |name: &str, first: u8| {
            let mut plate = gate(name, AT);
            plate.parts[0].gatherable = Some(KIND.to_owned());
            plate.parts[0].first = first;
            plate.parts[0].plate_radius_m = Some(1.5);
            plate.parts[0].use_plays = vec![UsePlay {
                component: CLOSE_TIMELINE,
                delay_s: 0.0,
            }];
            plate
        };
        let level = GateLevel {
            gates: vec![
                plate(PLATE, HEALTHY_GATHERABLE),
                plate(SEALED, LOCKED_GATHERABLE),
            ],
            ..GateLevel::default()
        };
        let uses = |kind: &str| {
            (kind == KIND).then_some(PartUse {
                gather_ms: PRESS_MS,
                needed: 1,
                respawn_ms: BACK_MS,
            })
        };
        let (mut gates, _) =
            LevelGates::new(&level, GateRules::Levers(Vec::new()), &uses, NAMESPACE);
        let mut at =
            |players: &[[f32; 3]], now_ms| gates.happened(players, &|_| None, &|_| false, now_ms);
        let changed = |state: Name| LevelEvent::StateChanged {
            object: lowercase_crc32(PLATE),
            child: WHOLE,
            state,
        };
        assert!(at(&[FAR], NOW).0.is_empty(), "nobody on it");
        let (pressed, events) = at(&[AT], NOW);
        assert!(events.is_empty());
        let members = change_of(&pressed, 0).expect("its use starts");
        assert!(body_of(members, CLOSE_TIMELINE).is_some());
        let (down, events) = at(&[AT], NOW + PRESS_MS);
        assert_eq!(events, [(Some(0), changed(DEPLETED))]);
        assert_eq!(
            gatherable_of(change_of(&down, 0).expect("down")),
            Some(DEPLETED_GATHERABLE)
        );
        let (_, events) = at(&[AT], NOW + PRESS_MS + BACK_MS);
        assert_eq!(events, [(Some(0), changed(HEALTHY))]);
        assert!(change_of(&down, 1).is_none(), "the locked plate");
    }

    #[test]
    fn a_new_viewer_gets_card_position_gatherable_and_timelines_on_the_slice_components() {
        let (gates, spawns) = closed(&level());
        let GateChange::Spawn { gate, members } = spawns[0].clone() else {
            panic!("a spawn");
        };
        let (gde_ref, position) = gates.identity(gate).expect("identity");
        let mut stations = Stations::default();
        let number = stations.place_camp(|_| Station {
            gde_ref,
            position,
            station_type: String::new(),
            name: Vec::new(),
            members,
        });
        let group = stations
            .group(
                number,
                Slot {
                    interest: 5,
                    new: true,
                },
            )
            .expect("the spawn group");
        let components: Vec<u64> = group
            .members
            .iter()
            .map(|member| member.component)
            .collect();
        assert_eq!(
            components,
            [
                CARD_COMPONENT,
                POSITION,
                GATHERABLE,
                CLOSE_TIMELINE,
                OPEN_TIMELINE
            ]
        );
        assert!(matches!(
            &group.members[0].state,
            MemberState::GdeMetadata(card) if card.asset.is_some_and(|asset| asset.id == [9; 16])
        ));
        assert!(matches!(group.members[1].state, MemberState::Position(_)));
        assert_eq!(gatherable_of(&group.members), Some(HEALTHY_GATHERABLE));
        // Retail closed tall gate (Amrine 243.836): close at its end, open at 0.
        assert_eq!(
            body_of(&group.members, CLOSE_TIMELINE),
            Some(TimelineState::end(ENTRY, GATE_S).body().expect("end"))
        );
        assert_eq!(
            body_of(&group.members, OPEN_TIMELINE),
            Some(TimelineState::unplayed(ENTRY).body().expect("unplayed"))
        );
    }

    #[test]
    fn an_arena_blocker_comes_and_goes_with_its_script() {
        const BLOCKER: &str = "BossArenaBlockerInivs";
        let object = lowercase_crc32(BLOCKER);
        let mut level = level();
        let mut blocker = gate(BLOCKER, [401.2, 575.0, 335.8]);
        blocker.parts.clear();
        blocker.timelines.clear();
        level.gates.push(blocker);
        let (mut gates, spawns) = closed(&level);
        assert_eq!(spawns.len(), 3, "the blocker waits for its script");
        let spawned = gates.act(
            &[(
                0,
                LevelAction::Spawn {
                    object,
                    state: HEALTHY,
                    slice: None,
                },
            )],
            NOW,
        );
        let [GateChange::Spawn { gate: 3, members }] = spawned.as_slice() else {
            panic!("the blocker spawns: {spawned:?}");
        };
        assert_eq!(
            members
                .iter()
                .map(|member| member.component)
                .collect::<Vec<_>>(),
            [CARD_COMPONENT, POSITION],
            "Starstone form: card and position only"
        );
        let removed = gates.act(&[(0, LevelAction::Despawn(object))], NOW + 1);
        assert_eq!(removed, [GateChange::Remove { gate: 3 }]);
    }

    #[test]
    fn a_player_can_use_only_a_healthy_switch_in_reach() {
        const REACH_M: f32 = 3.0;
        let (mut gates, _) = closed(&level());
        gates.set_number(0, Some(42));
        let (gde_ref, position) = gates.identity(0).expect("switch");
        assert_eq!(gates.switch_at(&gde_ref, position, REACH_M), Some(42));
        let far = Position {
            x: position.x + REACH_M + 1.0,
            ..position
        };
        assert_eq!(gates.switch_at(&gde_ref, far, REACH_M), None);
        gates.switch_used(42, 1, position, true);
        let changes = quiet(&mut gates, NOW);
        assert_eq!(
            gatherable_of(change_of(&changes, 0).expect("the switch")),
            Some(DEPLETED_GATHERABLE)
        );
        assert_eq!(gates.switch_at(&gde_ref, position, REACH_M), None, "used");
    }

    /// The retail lever pull (`CATACOMBS2` 431.572 to 436.938 s): the lever (one timeline)
    /// spawns at version 2; the pull's start gives it one interactor (3); its end turns its
    /// interact state off (4) and its gatherable to 8 (5) and plays its timeline at 6, which
    /// ends at 7.
    #[test]
    fn a_lever_takes_its_interact_states_and_plays_at_the_retail_versions() {
        const LEVER: &str = "SecretLeverA@0";
        const INTERACT: u64 = 4;
        const LEVER_S: f32 = 3.325;
        const LEVER_MS: u64 = 3_325;
        let mut lever = gate(LEVER, [10.0, 20.0, 30.0]);
        lever.interact_component = Some(INTERACT);
        lever.timelines = vec![GateTimeline {
            name: "Timeline_Lever".to_owned(),
            component: CLOSE_TIMELINE,
            length_s: LEVER_S,
            loops: false,
        }];
        lever.parts[0].plays = vec![StatePlay {
            from: HEALTHY_GATHERABLE,
            to: DEPLETED_GATHERABLE,
            component: CLOSE_TIMELINE,
            delay_s: 0.0,
            every_s: None,
            resumes: false,
        }];
        let at = position(lever.position);
        let level = GateLevel {
            gates: vec![lever],
            ..level()
        };
        let (mut gates, spawns) = closed(&level);
        let GateChange::Spawn { members, .. } = &spawns[0] else {
            panic!("the lever spawns");
        };
        assert_eq!(
            body_of(members, CLOSE_TIMELINE),
            Some(TimelineState::unplayed(2).body().expect("unplayed"))
        );
        assert!(
            body_of(members, INTERACT).is_none(),
            "no interact state at the spawn"
        );
        gates.set_number(0, Some(7));
        gates.switch_used(7, 1, at, false);
        let started = quiet(&mut gates, NOW);
        let interact = |changes: &[GateChange]| {
            change_of(changes, 0).and_then(|members| {
                members.iter().find_map(|member| match &member.state {
                    MemberState::Interact(state) if member.component == INTERACT => Some(*state),
                    _ => None,
                })
            })
        };
        assert_eq!(
            interact(&started),
            Some(InteractState {
                enabled: None,
                has_interactors: Some(1),
            })
        );
        gates.switch_used(7, 1, at, true);
        let used = quiet(&mut gates, NOW + 2_000);
        let members: Vec<BundleMember> = used
            .iter()
            .filter_map(|change| match change {
                GateChange::Change { gate: 0, members } => Some(members.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(members.iter().any(|member| matches!(
            member.state,
            MemberState::Interact(InteractState {
                enabled: Some(false),
                ..
            })
        )));
        assert_eq!(gatherable_of(&members), Some(DEPLETED_GATHERABLE));
        assert_eq!(
            body_of(&members, CLOSE_TIMELINE),
            Some(TimelineState::start(6).body().expect("start"))
        );
        let ended = quiet(&mut gates, NOW + 2_000 + LEVER_MS);
        assert_eq!(
            body_of(change_of(&ended, 0).expect("end"), CLOSE_TIMELINE),
            Some(TimelineState::end(7, LEVER_S).body().expect("end"))
        );
    }

    /// A collision whose deferred slice at `at` is the test gate's slice ([`gate`]): a floor box
    /// of every state 1 m high, a blocker box 2 m high while healthy and a ledge 3 m high while
    /// depleted, all at `at`.
    fn gate_collision(at: [f32; 3]) -> nw_world::collision::LevelCollision {
        use nw_world::collision::{DeferredSlice, Geometry, IDENTITY_AFFINE, LevelCollision};
        let body = |geometry: u32, half_height: f32| {
            let mut place = IDENTITY_AFFINE;
            place[0][3] = at[0];
            place[1][3] = at[1];
            place[2][3] = at[2] + half_height;
            Body { geometry, place }
        };
        let slab = |half_height: f32| Geometry::Box {
            half_extents: [2.0, 2.0, half_height],
        };
        LevelCollision {
            geometries: vec![slab(0.5), slab(1.0), slab(1.5)],
            deferred: vec![DeferredSlice {
                slice: gate(EXIT_DOOR, at).asset,
                sub_id: DYNAMIC_SLICE_SUB_ID,
                origin: at,
                bodies: vec![body(0, 0.5)],
                healthy: vec![body(1, 1.0)],
                depleted: vec![body(2, 1.5)],
                passed_by_mobs: Vec::new(),
            }],
            ..LevelCollision::default()
        }
    }

    #[test]
    fn a_gate_that_takes_hits_breaks_once_and_its_script_hears_it() {
        const VITALS: u64 = 6;
        const HEALTH: u32 = 100;
        const PLAYER: u64 = 9;
        const TARGET: u64 = STRUCK_GATE_BASE;
        let mut level = level();
        level.gates.truncate(1);
        level.gates[0].breaks = Some(GateBreak {
            component: VITALS,
            vitals: "TestIce".to_owned(),
            hit_box: None,
            plays: vec![UsePlay {
                component: OPEN_TIMELINE,
                delay_s: 0.0,
            }],
        });
        let (mut gates, _) = closed(&level);
        assert!(
            gates.struck_places(ORIGIN).is_empty(),
            "no health, no target"
        );
        gates.gates[0].health = Some(GateHealth {
            vitals_id: 1,
            level: 1,
            max: HEALTH,
            now: HEALTH,
        });
        assert_eq!(gates.struck_places(ORIGIN).len(), 1);
        let hit = |gates: &mut LevelGates, amount| gates.strike((PLAYER, amount), TARGET, NOW);
        let Some(Struck::Gate { broke: false, .. }) = hit(&mut gates, HEALTH - 1) else {
            panic!("it holds");
        };
        assert!(gates.happened(&[], &|_| None, &|_| false, NOW).1.is_empty());
        let Some(Struck::Gate {
            change: GateChange::Change { members, .. },
            broke: true,
            ..
        }) = hit(&mut gates, HEALTH)
        else {
            panic!("it breaks");
        };
        assert!(
            body_of(&members, OPEN_TIMELINE).is_some(),
            "its break plays"
        );
        assert!(hit(&mut gates, 1).is_none(), "it is broken");
        assert!(gates.struck_places(ORIGIN).is_empty());
        let killed = LevelEvent::Killed(lowercase_crc32(EXIT_DOOR));
        let heard = |gates: &mut LevelGates| gates.happened(&[], &|_| None, &|_| false, NOW).1;
        assert_eq!(heard(&mut gates), [(Some(0), killed)]);
        assert!(heard(&mut gates).is_empty(), "once");
    }

    /// Two scripts of a level each have an object of one name.
    #[test]
    fn a_script_changes_only_the_gates_under_its_own_entity() {
        let mut level = level();
        let mut other = level.gates[0].clone();
        other.script = 1;
        level.gates.push(other);
        let (mut gates, _) = closed(&level);
        let (_, opens) = sets(EXIT_DOOR, DEPLETED);
        let changes = gates.act(&[(1, opens)], NOW);
        assert!(change_of(&changes, 0).is_none());
        assert!(change_of(&changes, 3).is_some());
    }

    #[test]
    fn an_object_without_a_gatherable_is_used_until_its_script_closes_it() {
        const INTERACT: u64 = 5;
        const PLAYER: u64 = 9;
        const INTERACTION: u64 = 77;
        const REACH_M: f32 = 3.0;
        let mut level = level();
        let relic = &mut level.gates[0];
        relic.parts.clear();
        relic.interact_component = Some(INTERACT);
        let at = position(relic.position);
        let object = lowercase_crc32(EXIT_DOOR);
        let (mut gates, _) = closed(&level);
        let (target, _) = gates.identity(0).expect("the relic");
        let start = |gates: &mut LevelGates| {
            gates.start_plain_use((PLAYER, INTERACTION), &target, None, (at, REACH_M))
        };
        assert!(!start(&mut gates), "it does not stand yet");
        let spawn = LevelAction::Spawn {
            object,
            state: HEALTHY,
            slice: None,
        };
        gates.act(&[(0, spawn)], NOW);
        assert!(start(&mut gates));
        gates.end_plain_use(PLAYER, INTERACTION);
        let participant = 0;
        let (changes, events) = gates.happened(&[], &|_| Some(participant), &|_| false, NOW);
        assert_eq!(
            events,
            [
                LevelEvent::Interact {
                    object,
                    participant
                },
                LevelEvent::InteractEnd {
                    object,
                    participant
                },
            ]
            .map(|event| (Some(0), event))
        );
        assert!(change_of(&changes, 0).is_some(), "its interact state");
        let close = LevelAction::SetUsable { object, on: false };
        gates.act(&[(0, close)], NOW);
        assert!(!start(&mut gates), "closed");
    }

    #[test]
    fn a_script_hears_the_death_of_the_creature_it_made() {
        const MOB: u64 = 31;
        let mut level = level();
        level.gates.truncate(1);
        level.gates[0].parts.clear();
        level.gates[0].creature = Some("TestCreature".to_owned());
        let object = lowercase_crc32(EXIT_DOOR);
        let (mut gates, _) = closed(&level);
        let spawn = LevelAction::Spawn {
            object,
            state: HEALTHY,
            slice: None,
        };
        let made = gates.act(&[(0, spawn)], NOW);
        assert_eq!(made, [GateChange::Creature { gate: 0 }]);
        gates.gates[0].mob = Some(MOB);
        let mut heard = |dead: bool| {
            gates
                .happened(&[], &|_| None, &|mob| dead && mob == MOB, NOW)
                .1
        };
        assert!(heard(false).is_empty());
        assert_eq!(heard(true), [(Some(0), LevelEvent::Killed(object))]);
        assert!(heard(true).is_empty(), "once");
    }

    #[test]
    fn a_standing_gate_s_solids_are_those_of_its_state() {
        use nw_world::collision_index::CollisionIndex;
        let level = level();
        let at = level.gates[0].position;
        let collision = gate_collision(at);
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let solids = SliceSolids::of(&collision, &index);
        let (mut gates, _) = LevelGates::new(&level, GateRules::Open, &|_| None, NAMESPACE);
        let geometries = |gates: &LevelGates| {
            gates
                .standing_bodies(&solids)
                .iter()
                .map(|body| body.geometry)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            geometries(&gates),
            [0, 2],
            "open: depleted, as no script runs"
        );
        gates.gates[0].set(0, HEALTHY_GATHERABLE, NOW);
        assert_eq!(geometries(&gates), [0, 1], "closed: healthy");
        gates.gates[0].present = false;
        assert!(geometries(&gates).is_empty(), "a gate out of the world");
    }

    #[test]
    fn the_standing_gates_solids_stand_in_every_player_s_ground_until_the_instance_ends() {
        use crate::player_content::PlayerContent;
        use crate::world::tests::{join, world_with_spawns};
        let level = level();
        let [x, y, z] = level.gates[0].position;
        let collision = gate_collision([x, y, z]);
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            slice_solids: SliceSolids::of(&collision, &index),
            ..PlayerContent::default()
        });
        join(&mut world, 1, 0.0);
        let floor = |world: &mut SimWorld| {
            let entity = world.player_by_number(1).expect("player");
            world
                .over_player_ground(entity, |ground, _, _| ground.floor_at(x, y, z + 4.0))
                .flatten()
        };
        world.spawn_gates(&level, GateRules::Open, 0);
        let open = floor(&mut world).expect("the open gate's solids");
        assert!(
            (open - (z + 3.0)).abs() < 1e-3,
            "the depleted ledge: {open}"
        );
        if let Some(gates) = &mut world.dungeon_gates {
            gates.gates[0].set(0, HEALTHY_GATHERABLE, NOW);
        }
        world.sync_gate_solids();
        let closed = floor(&mut world).expect("the closed gate's solids");
        assert!(
            (closed - (z + 2.0)).abs() < 1e-3,
            "the healthy blocker: {closed}"
        );
        world.stop_gates();
        assert_eq!(floor(&mut world), None, "no gate stands after the instance");
    }

    /// live 2026-12-28, the Lost Legacy trial: each tick took the gates out of the player's ground
    /// and put them back, which set him on the crown's solid again 69 times in 20 s
    #[test]
    fn a_tick_keeps_a_player_by_a_gate_where_he_is() {
        use crate::player_content::PlayerContent;
        use crate::world::tests::{join, world_with_spawns};
        use crate::world::{Body as PlayerBody, Motion};
        const PLAYER: u64 = 1;
        const TICK_MS: u64 = 33;
        const TICKS: u64 = 5;
        /// in the closed gate's side, as he sank into the crown's
        const IN_ITS_SIDE_M: f32 = 1.9;
        let level = level();
        let [x, y, z] = level.gates[0].position;
        let collision = gate_collision([x, y, z]);
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            slice_solids: SliceSolids::of(&collision, &index),
            ..PlayerContent::default()
        });
        join(&mut world, PLAYER, 0.0);
        world.spawn_gates(&level, GateRules::Open, 0);
        let entity = world.player_by_number(PLAYER).expect("player");
        let at = Position {
            x: x + IN_ITS_SIDE_M,
            y,
            z,
        };
        let limits = world.settings.limits;
        if let Some(mut body) = world.world.get_mut::<PlayerBody>(entity) {
            body.motion = Motion::new(at, NOW, &limits);
        }
        let floor = |world: &SimWorld| {
            world
                .over_player_ground(entity, |ground, _, _| ground.floor_at(x, y, z + 4.0))
                .flatten()
        };
        let open = floor(&world);
        assert!(open.is_some_and(|floor| (floor - (z + 3.0)).abs() < 1e-3));
        for tick in 1..=TICKS {
            let now_ms = NOW + tick * TICK_MS;
            world.tick(now_ms, now_ms).expect("tick");
            assert_eq!(floor(&world), open, "the gate stands after tick {tick}");
            world.sync_gate_solids();
            let now_at = world.world.get::<PlayerBody>(entity).expect("body");
            assert_eq!(now_at.motion.position(), at, "no push at tick {tick}");
        }
        if let Some(gates) = &mut world.dungeon_gates {
            gates.gates[0].set(0, HEALTHY_GATHERABLE, NOW);
        }
        world.sync_gate_solids();
        let now_at = world.world.get::<PlayerBody>(entity).expect("body");
        assert_ne!(now_at.motion.position(), at, "a gate that turns lets go");
    }

    /// the ice vents of the Great Cleave: the cold comes and goes with the gate
    #[test]
    fn a_gates_ground_gives_its_effect_only_while_the_gate_stands() {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;
        use nw_world::effect_areas::{AreaRules, AreaTargets, AreaTurn, EffectArea, TriggerTurn};

        use crate::world::Motion;
        use crate::world::afflictions::tests::effect_row;
        use crate::world::tests::{join, world_with_spawns};
        const COLD: &str = "Frozen_Wind_Debuff";
        const RADIUS_M: f32 = 4.0;
        const HALF_SIZE: f32 = 0.5;
        let mut level = level();
        level.gates.truncate(1);
        let [x, y, z] = level.gates[0].position;
        let slice = level.gates[0].slice.clone();
        let mut world = world_with_spawns(Vec::new());
        let content = Arc::make_mut(&mut world.content);
        content.status_effects =
            nw_content::status_effects::StatusEffectRules::from_tables(&nw_content::Tables {
                status_effect_data: vec![nw_content::table::Table {
                    source_path: String::new(),
                    unique_id: String::new(),
                    rows: vec![effect_row(COLD, -1.0)],
                }],
                ..nw_content::Tables::default()
            });
        let ground = EffectArea {
            effects: vec![COLD.to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Sphere { radius: RADIUS_M },
                place: IDENTITY_AFFINE,
            },
            rules: AreaRules {
                remove_on_exit: true,
                ..AreaRules::default()
            },
            targets: AreaTargets::All,
            plays: None,
            boxed: false,
        };
        content.effect_areas.slices.insert(slice, vec![ground]);
        join(&mut world, 1, 0.0);
        let entity = world.player_by_number(1).expect("player");
        let limits = world.settings.limits;
        let beside = position([x + RADIUS_M - 1.0, y, z]);
        world
            .world
            .get_mut::<crate::world::Body>(entity)
            .expect("body")
            .motion = Motion::new(beside, NOW, &limits);
        let cold = |world: &mut SimWorld| {
            world.sync_gate_areas();
            world.tick_effect_areas();
            let player = world.world.get::<Player>(entity).expect("player");
            player.status_effects.applications(lowercase_crc32(COLD))
        };
        let stands = |world: &mut SimWorld, stands: bool| {
            let gates = world.dungeon_gates.as_mut().expect("gates");
            gates.gates[0].present = stands;
        };
        world.spawn_gates(&level, GateRules::Open, 0);
        assert_eq!(cold(&mut world), Some(1));
        stands(&mut world, false);
        assert_eq!(cold(&mut world), None, "the gate is gone");
        stands(&mut world, true);
        assert_eq!(cold(&mut world), Some(1), "it is back");
        world.stop_gates();
        assert_eq!(cold(&mut world), None, "the run is over");
        level.gates[0].scale = Some(HALF_SIZE);
        world.spawn_gates(&level, GateRules::Open, 0);
        assert_eq!(cold(&mut world), None, "half the size");
        world.stop_gates();
        // its opening ends the cold half a second later
        let ends = AreaTurn {
            from: HEALTHY_GATHERABLE,
            to: DEPLETED_GATHERABLE,
            area: 0,
            at_ms: 500,
            on: false,
        };
        let turns = &mut Arc::make_mut(&mut world.content).effect_areas.turns;
        turns.insert(level.gates[0].slice.clone(), vec![ends]);
        level.gates[0].scale = None;
        world.spawn_gates(&level, GateRules::Open, 0);
        assert_eq!(cold(&mut world), None, "it came open");
        let gates = world.dungeon_gates.as_mut().expect("gates");
        gates.gates[0].present = false;
        gates.gates[0].spawn(Some(HEALTHY_GATHERABLE));
        assert_eq!(cold(&mut world), Some(1), "another one, closed");
        let ends = TriggerTurn {
            trigger: "Rise_1".to_owned(),
            area: 0,
            at_ms: 0,
            on: false,
        };
        let turns = &mut Arc::make_mut(&mut world.content).effect_areas.trigger_turns;
        turns.insert(level.gates[0].slice.clone(), vec![ends]);
        world.trigger_gate(&level.gates[0].name, "Rise_2", NOW);
        assert_eq!(cold(&mut world), Some(1), "another trigger");
        world.trigger_gate(&level.gates[0].name, "Rise_1", NOW);
        assert_eq!(cold(&mut world), None);
    }

    /// the lava of Isabella's arena: `Rise_1` plays its first timeline once to its end (4.065 s)
    #[test]
    fn a_trigger_of_a_gate_plays_its_timelines() {
        let (mut gates, _) = closed(&level());
        let live = &mut gates.gates[0];
        live.def.triggers = vec![GateTrigger {
            name: "Rise_1".to_owned(),
            plays: vec![UsePlay {
                component: OPEN_TIMELINE,
                delay_s: 0.0,
            }],
        }];
        let version = live.version;
        assert!(live.trigger("Rise_2", NOW).is_empty(), "another trigger");
        let started = live.trigger("Rise_1", NOW);
        assert_eq!(
            body_of(&started, OPEN_TIMELINE),
            body(&TimelineState::start(version + 1))
        );
        let timelines = live.def.timelines.iter();
        let length_s = timelines
            .filter(|timeline| timeline.component == OPEN_TIMELINE)
            .map(|timeline| timeline.length_s)
            .sum();
        let ended = live.run_timelines(NOW + seconds_ms(length_s));
        assert_eq!(
            body_of(&ended, OPEN_TIMELINE),
            body(&TimelineState::end(version + 2, length_s))
        );
    }

    #[test]
    fn a_level_scripts_areas_follow_only_its_new_switches() {
        const PORTAL: Name = 5;
        let mut areas = ScriptAreas {
            handle: 1,
            switched: vec![(4, None), (PORTAL, None)],
        };
        assert!(areas.follow(&BTreeMap::new()).is_empty());
        let on = BTreeMap::from([(PORTAL, true)]);
        assert_eq!(areas.follow(&on), [(1, 0, true)]);
        assert!(areas.follow(&on).is_empty(), "once");
        let mut failed = areas.clone();
        assert_eq!(failed.let_go(), [(1, 0, false)], "the script is gone");
        assert!(failed.let_go().is_empty());
        assert_eq!(
            areas.follow(&BTreeMap::from([(PORTAL, false)])),
            [(1, 0, false)]
        );
    }

    #[test]
    fn the_standing_gates_solids_stand_in_the_mobs_ground_too() {
        use crate::player_content::PlayerContent;
        use crate::world::tests::world_with_spawns;
        let level = level();
        let [x, y, z] = level.gates[0].position;
        let collision = gate_collision([x, y, z]);
        let index = Arc::new(CollisionIndex::new(collision.clone()));
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            slice_solids: SliceSolids::of(&collision, &index),
            ..PlayerContent::default()
        });
        // the way search threads hold the ground from before the gates
        let held = Arc::clone(&world.mob_ground);
        let floor = || held.floor_at(x, y, z + 4.0);
        let without = floor();
        let stands_at = |top_m: f32| floor().is_some_and(|at| (at - (z + top_m)).abs() < 1e-3);
        world.spawn_gates(&level, GateRules::Open, 0);
        assert!(stands_at(3.0), "the depleted ledge: {:?}", floor());
        if let Some(gates) = &mut world.dungeon_gates {
            gates.gates[0].set(0, HEALTHY_GATHERABLE, NOW);
        }
        world.sync_gate_solids();
        assert!(stands_at(2.0), "the healthy blocker: {:?}", floor());
        assert!(Arc::ptr_eq(&held, &world.mob_ground));
        world.stop_gates();
        assert_eq!(floor(), without, "no gate stands after the instance");
    }

    #[test]
    fn an_attack_meets_a_ball_around_its_centre() {
        const RADIUS_M: f32 = 0.5;
        let ball = ObjectArea {
            name: String::new(),
            centre: [1.0, 2.0, 8.0],
            radius_m: RADIUS_M,
        };
        let (floor, body) = ball_body(&ball);
        assert_eq!(floor, position([1.0, 2.0, 7.5]));
        assert_eq!((body.radius_m, body.height_m), (RADIUS_M, 1.0));
    }
}
