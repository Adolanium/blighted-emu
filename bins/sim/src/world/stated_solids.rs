// SPDX-License-Identifier: AGPL-3.0-or-later
//! The level solids that stand in one state of their entity only
//! ([`nw_world::collision::StatedBody`]): a Fire Cannon's wall while the cannon is healthy, a
//! swapped door's frame while it is depleted. The sim gives each such entity's state to the
//! level collision here, in one place, for the players' and the mobs' ground alike.
//!
//! A harvest whose timeline turns the entity's solids off and on again
//! ([`nw_world::collision::StateTimeline`]) changes them at the timeline's own times, and
//! moves the players in the timeline's teleport volumes to its points while a volume is on.
//! Observed (the Fire Cannon's timeline `gimmick_breakingwallscannon_01`, which plays from one tick
//! after the gather's end, [`TIMELINE_CLOCK_MS`]): the wall's collision is off from 2.45 to 29.8 s, and the `Teleporter_Volume`
//! in the gap is on from 29.65 to 29.85 s and sends its players to `Player_Teleporter_Point`.
//!
//! A body that a solid comes back on with no teleport volume around it is not held in it: it
//! goes to the nearest place where it stands ([`nw_sim_core::out_of_solid`]).

use bevy_ecs::entity::Entity;
use nw_sim_core::character::{PLAYER_CAPSULE_LINE_M, PLAYER_RADIUS_M};
use nw_sim_core::{CapsuleShape, Ground, Position, is_deep_in_solid, out_of_solid};
use nw_world::collision::{SliceState, SolidsTurn};
use nw_world::collision_index::{Bounds, HARVEST_PART};

use super::dungeon_script::seconds_to_ms;
use super::gathering::wall_cannon::TIMELINE_CLOCK_MS;
use super::{Body, Placement, Player, SimWorld};

/// The height of a standing player's capsule, m: its middle line and a radius at each end.
const PLAYER_HEIGHT_M: f32 = PLAYER_CAPSULE_LINE_M + 2.0 * PLAYER_RADIUS_M;

/// How a gather node's level entity turned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NodeTurn {
    /// It was harvested `ago_ms` ago (0: now; more when another sim tells of it): it is depleted
    /// and its timeline plays since then.
    Harvested { ago_ms: u64 },
    /// It is held depleted again from the world database: its timeline played before.
    Restored,
    /// It grew back (its respawn time, or a new instance).
    GrewBack,
}

/// What the timeline of a harvested entity still has to do, by when.
#[derive(Debug, Default)]
pub(super) struct TimelineSteps {
    steps: Vec<TimelineStep>,
}

/// One step of [`TimelineSteps`].
#[derive(Debug, Clone, Copy)]
struct TimelineStep {
    /// The sim ms from which it is due.
    at_ms: u64,
    /// The level entity whose timeline it is.
    entity: u64,
    action: StepAction,
}

/// What a [`TimelineStep`] does.
#[derive(Debug, Clone, Copy)]
enum StepAction {
    /// The entity's stated solids of a part ([`nw_world::collision_index::EntityStates`]) take this state.
    Solids { part: u16, state: SliceState },
    /// The players in the timeline's teleport volume of this index go to its point, until the
    /// sim ms `until_ms`.
    Teleport { index: usize, until_ms: u64 },
}

/// Whether a body with its feet at `at` reaches into `area`: from its feet up to a standing
/// capsule's top, and round its middle line by its radius.
fn body_reaches(at: Position, area: &Bounds) -> bool {
    let (min, max) = (area.min(), area.max());
    (min[0] - PLAYER_RADIUS_M..=max[0] + PLAYER_RADIUS_M).contains(&at.x)
        && (min[1] - PLAYER_RADIUS_M..=max[1] + PLAYER_RADIUS_M).contains(&at.y)
        && (min[2] - PLAYER_HEIGHT_M..=max[2]).contains(&at.z)
}

/// The state that makes stated solids stand or not ([`SolidsTurn::stands`]); timed solids stand
/// while their part is healthy.
const fn state_of_turn(turn: SolidsTurn) -> SliceState {
    if turn.stands {
        SliceState::Healthy
    } else {
        SliceState::Depleted
    }
}

impl SimWorld {
    /// Gather node entity `entity` turned at `now_ms`. A harvest turns the entity's stated
    /// solids that no timeline turns now, puts the others where its timeline has them by now and
    /// leaves them to its next times ([`nw_world::collision::StateTimeline`]); it also owes its
    /// teleports. A depletion held again from the world database puts the timed solids where the
    /// timeline left them (it played before). Growing back turns every solid back now and drops
    /// what the timeline still owed.
    pub(super) fn entity_turned(&mut self, entity: u64, turn: NodeTurn, now_ms: u64) {
        let timeline = self.entity_states.timeline_of(entity).cloned();
        match turn {
            NodeTurn::Harvested { ago_ms } => {
                self.timeline_steps
                    .steps
                    .retain(|step| step.entity != entity);
                let Some(timeline) = timeline else {
                    self.set_entity_state(entity, SliceState::Depleted, now_ms);
                    return;
                };
                self.set_entity_part(entity, HARVEST_PART, SliceState::Depleted, now_ms);
                let past = |seconds: f32| TIMELINE_CLOCK_MS + seconds_to_ms(seconds) <= ago_ms;
                let after = |seconds: f32| {
                    now_ms
                        .saturating_add(TIMELINE_CLOCK_MS)
                        .saturating_add(seconds_to_ms(seconds))
                        .saturating_sub(ago_ms)
                };
                for (part, solids) in (HARVEST_PART + 1..).zip(&timeline.solids) {
                    let (gone, next): (Vec<&SolidsTurn>, Vec<&SolidsTurn>) =
                        solids.turns.iter().partition(|turn| past(turn.at_s));
                    let state = gone
                        .last()
                        .map_or(SliceState::Healthy, |turn| state_of_turn(**turn));
                    self.set_entity_part(entity, part, state, now_ms);
                    for turn in next {
                        self.timeline_steps.steps.push(TimelineStep {
                            at_ms: after(turn.at_s),
                            entity,
                            action: StepAction::Solids {
                                part,
                                state: state_of_turn(*turn),
                            },
                        });
                    }
                }
                for (index, teleport) in timeline.teleports.iter().enumerate() {
                    if past(teleport.on_s[1]) {
                        continue;
                    }
                    self.timeline_steps.steps.push(TimelineStep {
                        at_ms: after(teleport.on_s[0]),
                        entity,
                        action: StepAction::Teleport {
                            index,
                            until_ms: after(teleport.on_s[1]),
                        },
                    });
                }
                self.timeline_steps_due(now_ms);
            }
            NodeTurn::Restored => {
                self.set_entity_part(entity, HARVEST_PART, SliceState::Depleted, now_ms);
                let timed = timeline.map(|timeline| timeline.solids).unwrap_or_default();
                for (part, solids) in (HARVEST_PART + 1..).zip(&timed) {
                    if let Some(last) = solids.turns.last() {
                        self.set_entity_part(entity, part, state_of_turn(*last), now_ms);
                    }
                }
            }
            NodeTurn::GrewBack => {
                self.timeline_steps
                    .steps
                    .retain(|step| step.entity != entity);
                self.set_entity_state(entity, SliceState::Healthy, now_ms);
            }
        }
    }

    /// The timeline steps due at `now_ms` run, oldest first: a solids step once, a teleport on
    /// each call until its volume turns off.
    pub(super) fn timeline_steps_due(&mut self, now_ms: u64) {
        let mut due: Vec<TimelineStep> = Vec::new();
        self.timeline_steps.steps.retain(|step| {
            if step.at_ms > now_ms {
                return true;
            }
            due.push(*step);
            matches!(step.action, StepAction::Teleport { until_ms, .. } if until_ms > now_ms)
        });
        due.sort_by_key(|step| step.at_ms);
        for step in due {
            match step.action {
                StepAction::Solids { part, state } => {
                    self.set_entity_part(step.entity, part, state, now_ms);
                }
                StepAction::Teleport { index, .. } => {
                    self.teleport_gap(step.entity, index, now_ms);
                }
            }
        }
    }

    /// The players in teleport volume `index` of entity `entity`'s timeline go to its point at
    /// `now_ms`, and fall from it to the floor ([`Placement::Drop`]).
    fn teleport_gap(&mut self, entity: u64, index: usize, now_ms: u64) {
        let Some(teleport) = self
            .entity_states
            .timeline_of(entity)
            .and_then(|timeline| timeline.teleports.get(index))
            .cloned()
        else {
            return;
        };
        let inside: Vec<Entity> = self
            .world
            .query::<(Entity, &Body, &Player)>()
            .iter(&self.world)
            .filter(|(_, body, _)| {
                let at = body.motion.position();
                teleport.volume.contains([at.x, at.y, at.z])
            })
            .map(|(entity, ..)| entity)
            .collect();
        let [x, y, z] = teleport.to;
        for player in inside {
            self.place_player(player, Position { x, y, z }, None, Placement::Drop, now_ms);
        }
    }

    /// The level entity with GDE id `entity` is in `state` at `now_ms`: its solids that stand
    /// in that state stand from now, its others go ([`Self::solids_turned`]). Nothing where no
    /// solid of the entity changes.
    pub(super) fn set_entity_state(&mut self, entity: u64, state: SliceState, now_ms: u64) {
        if let Some(area) = self.entity_states.set(entity, state) {
            self.solids_turned(area, now_ms);
        }
    }

    /// Part `part` of level entity `entity`'s stated solids ([`nw_world::collision_index::EntityStates`]) is in `state` at
    /// `now_ms`, as [`Self::set_entity_state`].
    fn set_entity_part(&mut self, entity: u64, part: u16, state: SliceState, now_ms: u64) {
        if let Some(area) = self.entity_states.set_part(entity, part, state) {
            self.solids_turned(area, now_ms);
        }
    }

    /// Solids in `area` turned at `now_ms`: the mobs' walk map judges the area again
    /// ([`Ground::solids_changed`]), and each player whose body the change leaves inside a solid
    /// goes out of it ([`Self::free_player`]).
    fn solids_turned(&mut self, area: Bounds, now_ms: u64) {
        let (min, max) = (area.min(), area.max());
        self.mob_ground
            .solids_changed([min[0], min[1]], [max[0], max[1]]);
        let inside: Vec<Entity> = self
            .world
            .query::<(Entity, &Body, &Player)>()
            .iter(&self.world)
            .filter(|(_, body, _)| body_reaches(body.motion.position(), &area))
            .map(|(entity, ..)| entity)
            .collect();
        for player in inside {
            self.free_player(player, now_ms);
        }
    }

    /// Player `entity` that came over a sim line at `now_ms` is not held in a solid: it goes out
    /// of a wall that a timeline turns ([`Self::free_player`]), and of any solid it is deep in. A
    /// body that only touches a solid of the level stays, as its walk left it.
    pub(super) fn free_arrival(&mut self, entity: Entity, now_ms: u64) {
        let states = &self.entity_states;
        let held = self
            .over_player_ground(entity, |ground, at, _| {
                states.timed_areas().any(|area| body_reaches(at, area))
                    || is_deep_in_solid(ground, at, self.shape_of(entity))
            })
            .unwrap_or(false);
        if held {
            self.free_player(entity, now_ms);
        }
    }

    /// The capsule shape that player `entity` has to be free in: its posture's, and on a mount
    /// the standing one, as the mount's own is no reason to move it.
    fn shape_of(&self, entity: Entity) -> CapsuleShape {
        match self
            .world
            .get::<Player>(entity)
            .map(|player| player.tracked.capsule_shape())
        {
            Some(CapsuleShape::Mount) | None => CapsuleShape::Default,
            Some(shape) => shape,
        }
    }

    /// Player `entity`'s body goes out of the solid it is in at `now_ms` (its capsule does not
    /// fit where it is, over its ground with the solids shown to it) to the nearest place where
    /// it stands; nothing where it fits or no place near it has room.
    pub(super) fn free_player(&mut self, entity: Entity, now_ms: u64) {
        let shape = self.shape_of(entity);
        let out = self
            .over_player_ground(entity, |ground, at, sea_level_m| {
                out_of_solid(ground, at, shape, sea_level_m)
            })
            .flatten();
        if let Some(place) = out {
            self.place_player(entity, place, None, Placement::Stand, now_ms);
        }
    }
}
