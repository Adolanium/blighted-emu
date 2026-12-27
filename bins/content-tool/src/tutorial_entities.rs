// SPDX-License-Identifier: AGPL-3.0-or-later
//! `ftue-entities`: makes the tutorial's entity table (`levels/ftue_v2/entities.json`,
//! [`nw_world::tutorial_level`]) from the level's capitals and the slices they spawn.
//!
//! **Observed** (build 25810808, the slices of the level):
//!
//! - A capital is a level entity: its card names only its id. So is the slice that a spawner of a
//!   capital's slice places, by the id of its place ([`nw_world::slice_data::spawned_gde_id`]).
//!   The client has both. What an encounter or an area spawner spawns is new: its card names the
//!   slice asset, and so do the cards of what it spawns in turn.
//! - The server sends a new entity when it has a replicated component, and a level entity when
//!   it has one besides its place. The temporary affiliation ([`TEMPORARY_AFFILIATION`]) has no
//!   server state in this level.
//! - A slice with a creature vitals component is a creature; the row is that of its spawner, else
//!   its own.
//! - What an entity does: its volumes, trigger areas, teleporter, container and delayed events
//!   send events ([`crate::slice_events`]) that start timelines and delays, spawn, or destroy
//!   the slice.
//! - An encounter's stages run in the order of its manager's list. One objective ends each.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use nw_content::Tables;
use nw_content::gathering::Gatherables;
use nw_content::layout::{ContentLayout, FTUE_ENTITIES, TUTORIAL_LEVEL};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::timeline_state::TimelineState;
use nw_messages::{
    BundleMember, DEPLETED_GATHERABLE, DYNAMIC_SLICE_SUB_ID, DelayedEventState,
    GatherableControllerState, Hands, MemberState, MessageError, PaperdollPublic, PaperdollState,
};
use nw_world::capitals::capital_id;
use nw_world::level_script::{
    Action, AssetRef, Objective, ObjectiveKind, ReplicatedKind, ScriptEntity, SliceScript,
    SpawnerKind, TRIGGER_AREA_TYPE, Transform, VitalsVariant,
};
use nw_world::prefab_slices::{GATHERABLE_CONTROLLER, PAPERDOLL};
use nw_world::slice_components::{ReplicatedComponent, SlicePart, replicated_components};
use nw_world::slice_data::spawned_gde_id;
use nw_world::slice_triggers::TriggerEvent;
use nw_world::tutorial_level::{
    Act, Cause, ComponentState, Cue, Encounter, EntityCard, PLAYER_IDS_LEN, Stage, StageEnd,
    TimedAct, TutorialCreature, TutorialEntity, TutorialLevel, TutorialLevelError,
};

use crate::collision::{PakIndex, types};
use crate::dungeon_scripts::{
    DungeonScriptsBuildError, PakSlices, SliceSource, affine_of, area_volume, position_of,
    read_script, script_capitals, vitals_levels,
};
use crate::extra_members::FTUE_ISLAND_TYPE_INDEX;
use crate::slice_events::{
    ACTIVATE, Event, EventSlice, Happening, SliceTimelines, TRIGGER, Timed, TimelineStart, event,
    events, field,
};
use crate::slice_states::{
    CONTAINER, ComponentClass, FIRST_LIST_VERSION, TEMPORARY_AFFILIATION, member, rest_state, uuid,
};
use crate::town_stations::place_state;

/// `Javelin::AoiComponent`.
const AOI: ComponentClass = uuid(0x0411_9a9d_fd5b_43ae_b8ba_1460_ca2c_2a95);
/// The component that sends events as a target comes into or leaves a detection volume (member
/// class 366).
pub(crate) const VOLUME_EVENTS: ComponentClass = uuid(0x7c84_dee6_f1df_4b85_8cd5_6bfb_970b_70d0);
/// The tutorial island component (member class 3194).
const FTUE_ISLAND: ComponentClass = uuid(0xb81f_c7b9_aeda_482e_80b6_3cee_5d74_8abf);
/// The component beside a trigger area that lists what the area triggers
/// (`m_entitiesToTrigger`).
const TRIGGER_LIST: ComponentClass = uuid(0x25fe_653b_f9e1_493a_b760_4dbf_3ade_560f);
/// The event lists of a [`VOLUME_EVENTS`] component for a target that comes in.
const ENTER_EVENTS: [&str; 2] = ["m_eventsOnFirstEnter", "m_eventsOnEnter"];
/// that for each target that goes out
const EXIT_EVENTS: [&str; 1] = ["m_eventsOnExit"];
/// The start of an island's body: slot 0, its first four children.
const ISLAND_HEAD: [u8; 2] = [0x01, 0x0f];
/// The end of an island's body: region x 0, y 0, and size 2048 (Inferred: the tutorial's one
/// region, `r_+00_+00`).
const ISLAND_REGION: [u8; 4] = [0x00, 0x00, 0x80, 0x10];
/// The list version of an empty paperdoll.
const PAPERDOLL_VERSION: u64 = 3;
/// The list versions of a timeline that starts, and that ended.
const TIMELINE_STARTS: u64 = FIRST_LIST_VERSION + 1;
const TIMELINE_ENDS: u64 = TIMELINE_STARTS + 1;
const MS_PER_S: f32 = 1000.0;

/// What the build made.
#[derive(Debug)]
pub struct TutorialEntitiesReport {
    /// The file.
    pub path: PathBuf,
    /// Its table.
    pub level: TutorialLevel,
    /// The slices that are not in the paks.
    pub missing: Vec<String>,
}

/// Why the table cannot be made.
#[derive(Debug, thiserror::Error)]
pub enum TutorialEntitiesError {
    /// The slices cannot be read.
    #[error(transparent)]
    Slices(#[from] DungeonScriptsBuildError),
    /// A state cannot be written.
    #[error(transparent)]
    State(#[from] MessageError),
    /// The table cannot be written.
    #[error(transparent)]
    Table(#[from] TutorialLevelError),
    /// Nothing the server knows ends a stage.
    #[error("{slice}: nothing ends the stage {stage}")]
    EndlessStage {
        /// The slice.
        slice: String,
        /// The stage's name.
        stage: String,
    },
}

type Result<T> = std::result::Result<T, TutorialEntitiesError>;

/// The volume that `part` watches, and what it sends as a target comes in; `None` when it is no
/// [`VOLUME_EVENTS`] component or names no volume.
pub(crate) fn entered(part: &SlicePart<'_>) -> Option<(u64, Vec<Event>)> {
    volume_events(part, &ENTER_EVENTS)
}

/// the same as a target goes out
pub(crate) fn left(part: &SlicePart<'_>) -> Option<(u64, Vec<Event>)> {
    volume_events(part, &EXIT_EVENTS)
}

/// The volume that `part` watches, and what its lists `lists` send.
fn volume_events(part: &SlicePart<'_>, lists: &[&str]) -> Option<(u64, Vec<Event>)> {
    if part.class != VOLUME_EVENTS {
        return None;
    }
    let lists = lists.iter().filter_map(|name| part.field(name));
    let sent = lists
        .flat_map(|list| &list.children)
        .filter_map(|entry| event(field(entry, "m_event")?))
        .collect();
    Some((part.entity_ref("m_detectionVolumeEntity")?, sent))
}

/// A slice to spawn: the entity of the spawning slice that it stands at, and what it is.
#[derive(Clone)]
struct SpawnedSlice {
    at: Transform,
    slice: AssetRef,
    variant: Option<VitalsVariant>,
    /// The client has it as a part of its level.
    of_level: bool,
}

/// Something a slice does, before the slices it spawns have a place in the table.
enum Step {
    State(ComponentState),
    Spawn(Box<SpawnedSlice>),
    Remove,
    MovePlayer { to: [f32; 3], yaw_rad: f32 },
}

type TimedStep = (u64, Step);

/// A stage before the slices it spawns have a place in the table.
struct StageSteps {
    component: u64,
    starts: Vec<TimedStep>,
    end: StageEnd,
    ends: Vec<TimedStep>,
}

/// What [`SliceReader`] reads of a slice.
struct SliceSteps {
    states: Vec<ComponentState>,
    sent: bool,
    aoi_radius_m: Option<f32>,
    cues: Vec<(Cause, Vec<TimedStep>)>,
    encounter: Option<(u64, Vec<StageSteps>)>,
}

fn millis(seconds: f32) -> u64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "delays of a slice, never below 0"
    )]
    let ms = (seconds.max(0.0) * MS_PER_S).round() as u64;
    ms
}

/// Reads what one slice does at its place.
struct SliceReader<'a> {
    path: &'a str,
    script: &'a SliceScript,
    slice: EventSlice<'a>,
    components: Vec<ReplicatedComponent<'a>>,
    place: &'a Transform,
    /// The client has the slice as a part of its level.
    of_level: bool,
    /// The length of each timeline, by its component.
    lengths: &'a HashMap<u64, f32>,
    gatherables: &'a Gatherables,
}

impl SliceReader<'_> {
    fn steps(&self) -> Result<SliceSteps> {
        let mut cues = vec![(Cause::Spawned, self.does(self.slice.loads(), true)?)];
        for part in self.parts() {
            match part.class {
                VOLUME_EVENTS => cues.extend(self.volume(part)?),
                types::TELEPORT => cues.extend(self.teleporter(part)),
                TRIGGER_AREA_TYPE => {
                    let entity = &self.slice.entities[&part.entity_id];
                    let lists = entity
                        .parts
                        .iter()
                        .filter(|part| part.class == TRIGGER_LIST);
                    let sent = lists.flat_map(|list| events(list, "m_entitiesToTrigger"));
                    cues.push((Cause::Passed, self.all_do(sent)?));
                }
                CONTAINER => {
                    let sent = events(part, "m_onContainerEmptied");
                    cues.push((Cause::Emptied, self.all_do(sent)?));
                }
                GATHERABLE_CONTROLLER => cues.extend(self.plate(part)?),
                _ => {}
            }
        }
        cues.retain(|(cause, steps)| {
            let tells = matches!(
                cause,
                Cause::Entered {
                    component: Some(_),
                    ..
                }
            );
            tells || !steps.is_empty()
        });
        Ok(SliceSteps {
            states: self.states()?,
            sent: self.components.iter().any(|component| {
                !self.of_level
                    || component.class != nw_world::level_script::NETWORK_POSITION_TYPE
                        && component.class != TEMPORARY_AFFILIATION
            }),
            aoi_radius_m: self
                .parts()
                .filter(|part| part.class == AOI)
                .find_map(|part| part.float("m_aoiRadius").filter(|radius| *radius > 0.0)),
            cues,
            encounter: self.encounter()?,
        })
    }

    fn parts(&self) -> impl Iterator<Item = &SlicePart<'_>> {
        self.slice
            .entities
            .values()
            .flat_map(|entity| &entity.parts)
    }

    /// The first state of each component; the encounter's own states are live.
    fn states(&self) -> Result<Vec<ComponentState>> {
        let mut states = Vec::new();
        for component in &self.components {
            let state = match component.class {
                nw_world::level_script::NETWORK_POSITION_TYPE => (!self.of_level)
                    .then(|| place_state(self.place))
                    .flatten()
                    .map(MemberState::Position),
                PAPERDOLL => Some(MemberState::Paperdoll(Box::new(PaperdollState {
                    owner: None,
                    public: Some(PaperdollPublic::of(
                        &[],
                        PAPERDOLL_VERSION,
                        Hands::default(),
                    )),
                }))),
                FTUE_ISLAND => {
                    states.push(island(u64::from(component.index)));
                    None
                }
                _ => rest_state(component),
            };
            if let Some(state) = state {
                states.push(ComponentState::of(&member(component, state))?);
            }
        }
        Ok(states)
    }

    /// What `events` do.
    fn all_do(&self, events: impl IntoIterator<Item = Event>) -> Result<Vec<TimedStep>> {
        let happens = events
            .into_iter()
            .flat_map(|event| self.slice.happens(event))
            .collect();
        self.does(happens, false)
    }

    /// The steps of `happens`, in order; `loading` when the first states of the components
    /// already tell what happens at once.
    fn does(&self, happens: Vec<Timed>, loading: bool) -> Result<Vec<TimedStep>> {
        let mut steps = Vec::new();
        let mut spawned = HashSet::new();
        for (what, at_s) in happens {
            let told = loading && at_s == 0.0;
            let at = millis(at_s);
            match what {
                Happening::Timeline(TimelineStart { component, .. }) => {
                    let length_s = self.lengths.get(&component).copied().unwrap_or_default();
                    if !told {
                        steps.push((
                            at,
                            timeline(component, &TimelineState::start(TIMELINE_STARTS))?,
                        ));
                    }
                    let end = TimelineState::end(TIMELINE_ENDS, length_s);
                    steps.push((millis(at_s + length_s), timeline(component, &end)?));
                }
                // no tutorial slice loops a timeline that the server sends
                Happening::TimelineStops { .. } | Happening::Plays { .. } => {}
                Happening::DelayStarts { component, delay_s } => {
                    if !told {
                        steps.push((at, delay(component, delay_s, false)?));
                    }
                }
                Happening::DelayEnds { component } => {
                    steps.push((at, delay(component, 0.0, true)?));
                }
                Happening::Reached { entity, kind } => {
                    let Some(entity) = self.script.entity(entity) else {
                        continue;
                    };
                    if kind == TRIGGER && entity.destroys_slice {
                        steps.push((at, Step::Remove));
                    }
                    if spawns(entity, kind) && spawned.insert(entity.id) {
                        let slices = self.spawns_of(entity).into_iter();
                        steps.extend(slices.map(|slice| (at, Step::Spawn(Box::new(slice)))));
                    }
                }
            }
        }
        steps.sort_by_key(|(at, _)| *at);
        Ok(steps)
    }

    /// The slices that the spawner `entity` places.
    fn spawns_of(&self, entity: &ScriptEntity) -> Vec<SpawnedSlice> {
        let Some(spawner) = &entity.spawner else {
            return Vec::new();
        };
        let Some(slice) = &spawner.slice else {
            return Vec::new();
        };
        let area = entity
            .rules
            .is_some_and(|rules| rules.kind == SpawnerKind::Area);
        let at = spawner.locations.first().copied().unwrap_or(entity.id);
        vec![SpawnedSlice {
            at: self.placed(at),
            slice: slice.clone(),
            variant: entity.variant.clone(),
            of_level: self.of_level && !area,
        }]
    }

    fn placed(&self, entity: u64) -> Transform {
        self.place.then(&self.script.spawned_placement_of(entity))
    }

    /// The volume of `entity`, or of the entity whose shape it takes.
    fn area(&self, entity: u64) -> Option<nw_world::dungeon_scripts::Detector> {
        let volume_of = |id: u64| {
            let at = affine_of(&self.placed(id));
            self.script
                .entity(id)
                .and_then(|entity| area_volume(entity, at))
        };
        volume_of(entity).or_else(|| {
            let mut parts = self.slice.entities.get(&entity)?.parts.iter();
            volume_of(parts.find_map(|part| part.entity_ref("m_shapeEntityID"))?)
        })
    }

    /// What a detection volume's events do as the player comes in.
    fn volume(&self, part: &SlicePart<'_>) -> Result<Option<(Cause, Vec<TimedStep>)>> {
        let entered =
            entered(part).and_then(|(volume, sent)| self.area(volume).map(|area| (area, sent)));
        let Some((area, sent)) = entered else {
            return Ok(None);
        };
        let cause = Cause::Entered {
            area,
            component: part.number("m_replicationIndex").map(u64::from),
        };
        Ok(Some((cause, self.all_do(sent)?)))
    }

    fn teleporter(&self, part: &SlicePart<'_>) -> Option<(Cause, Vec<TimedStep>)> {
        let to = self.placed(part.entity_ref("m_entityToTeleportTo")?);
        let delay_s = part.float("m_teleportDelayInSeconds").unwrap_or_default();
        #[allow(clippy::cast_possible_truncation, reason = "radians")]
        let yaw_rad = to.yaw_degrees().to_radians() as f32;
        let step = Step::MovePlayer {
            to: position_of(&to),
            yaw_rad,
        };
        let cause = Cause::Entered {
            area: self.area(part.entity_id)?,
            component: None,
        };
        Some((cause, vec![(millis(delay_s), step)]))
    }

    /// What a plate does as the player steps on it: it is gathered after its gather time.
    fn plate(&self, part: &SlicePart<'_>) -> Result<Option<(Cause, Vec<TimedStep>)>> {
        if !part.flag("m_isProximityGatherable") {
            return Ok(None);
        }
        let Some(area) = self.area(part.entity_id) else {
            return Ok(None);
        };
        let Some(component) = part.number("m_replicationIndex").map(u64::from) else {
            return Ok(None);
        };
        let row = part.text("m_gatherableEntryId").map(lowercase_crc32);
        let gather_ms = row
            .and_then(|row| self.gatherables.get(row))
            .map_or(0, |gatherable| gatherable.gather_ms);
        let depleted = BundleMember {
            component,
            state: MemberState::GatherableController(GatherableControllerState {
                gatherable_state: Some(DEPLETED_GATHERABLE),
            }),
        };
        let mut steps = vec![(gather_ms, Step::State(ComponentState::of(&depleted)?))];
        let end = part.field("m_gatheringEndEvent").and_then(event);
        for (at, step) in self.all_do(end)? {
            steps.push((gather_ms + at, step));
        }
        let cause = Cause::Entered {
            area,
            component: None,
        };
        Ok(Some((cause, steps)))
    }

    fn encounter(&self) -> Result<Option<(u64, Vec<StageSteps>)>> {
        let Some((root, manager)) = self.script.manager() else {
            return Ok(None);
        };
        let component = |entity: &ScriptEntity, kind: &ReplicatedKind| {
            let mut all = entity.replicated.iter();
            let own = all.find(|component| component.kind == *kind);
            own.map_or(0, |component| u64::from(component.index))
        };
        let mut stages = Vec::new();
        for entity in manager
            .stages
            .iter()
            .filter_map(|id| self.script.entity(*id))
        {
            let Some(stage) = &entity.stage else {
                continue;
            };
            let mut starts = self.actions(&stage.start_actions)?;
            for spawn in &stage.spawns {
                let Some(slice) = &spawn.slice else {
                    continue;
                };
                let at = millis(spawn.delay_s as f32);
                let own = [entity.id];
                let places = if spawn.locations.is_empty() {
                    &own[..]
                } else {
                    &spawn.locations
                };
                let count = usize::try_from(spawn.count).unwrap_or(usize::MAX);
                starts.extend(places.iter().cycle().take(count).map(|place| {
                    let spawned = SpawnedSlice {
                        at: self.placed(*place),
                        slice: slice.clone(),
                        variant: None,
                        of_level: false,
                    };
                    (at, Step::Spawn(Box::new(spawned)))
                }));
            }
            starts.sort_by_key(|(at, _)| *at);
            let end = stage.objectives.iter().find_map(stage_end).ok_or_else(|| {
                TutorialEntitiesError::EndlessStage {
                    slice: self.path.to_owned(),
                    stage: entity.name.clone(),
                }
            })?;
            stages.push(StageSteps {
                component: component(entity, &ReplicatedKind::Stage),
                starts,
                end,
                ends: self.actions(&stage.end_actions)?,
            });
        }
        Ok(Some((component(root, &ReplicatedKind::Manager), stages)))
    }

    fn actions(&self, actions: &[Action]) -> Result<Vec<TimedStep>> {
        self.all_do(actions.iter().filter_map(|action| match action {
            Action::EntityEvent {
                entity,
                event: TriggerEvent::Trigger,
                recursive,
                local_player_only,
                ..
            } => Some(Event {
                entity: *entity,
                kind: TRIGGER,
                recursive: *recursive,
                local_player_only: *local_player_only,
            }),
            Action::EntityEvent {
                entity,
                event: TriggerEvent::Activate,
                recursive,
                local_player_only,
                ..
            } => Some(Event {
                entity: *entity,
                kind: ACTIVATE,
                recursive: *recursive,
                local_player_only: *local_player_only,
            }),
            _ => None,
        }))
    }
}

/// Whether the event `kind` makes the spawner `entity` spawn on the server.
fn spawns(entity: &ScriptEntity, kind: u32) -> bool {
    let Some(spawner) = &entity.spawner else {
        return false;
    };
    let enabled = entity.rules.is_some_and(|rules| rules.spawn_on_enable);
    !spawner.client_spawned
        && match kind {
            ACTIVATE => spawner.on_initialize || enabled,
            TRIGGER => spawner.on_trigger,
            _ => false,
        }
}

fn delay(component: u64, total_s: f32, completed: bool) -> Result<Step> {
    let member = BundleMember {
        component,
        state: MemberState::DelayedEvent(DelayedEventState {
            total_delay_s: Some(total_s),
            completed: Some(completed),
        }),
    };
    Ok(Step::State(ComponentState::of(&member)?))
}

fn timeline(component: u64, state: &TimelineState) -> Result<Step> {
    let member = BundleMember {
        component,
        state: MemberState::Recorded {
            class: nw_messages::timeline_state::TIMELINE_TYPE_INDEX,
            body: state.body()?,
        },
    };
    Ok(Step::State(ComponentState::of(&member)?))
}

/// The state of an island component: the player's ids, and the region it is for.
fn island(component: u64) -> ComponentState {
    let mut body = ISLAND_HEAD.to_vec();
    body.extend([0; PLAYER_IDS_LEN]);
    body.extend(ISLAND_REGION);
    ComponentState {
        component,
        class: FTUE_ISLAND_TYPE_INDEX,
        body,
        player_at: Some(ISLAND_HEAD.len()),
    }
}

/// What ends a stage with `objective`; `None` for one that fails it or that nothing completes.
fn stage_end(objective: &Objective) -> Option<StageEnd> {
    if objective.failure {
        return None;
    }
    let limit_ms = u64::from(objective.time_limit_s) * 1000;
    Some(match &objective.kind {
        ObjectiveKind::SliceDestroyed { required, .. } => StageEnd::Destroyed(*required),
        ObjectiveKind::BossPhase { phase, .. } => StageEnd::BossPhase(*phase),
        ObjectiveKind::TimelineFinished { timeline } => StageEnd::Lesson(lowercase_crc32(timeline)),
        ObjectiveKind::CutsceneFinished { cutscene } => {
            StageEnd::Cutscene(lowercase_crc32(cutscene), limit_ms)
        }
        _ if objective.succeed_on_timeout => StageEnd::After(limit_ms),
        _ => return None,
    })
}

/// Makes the table, slice by slice.
struct Maker<'a> {
    assets: SliceTimelines<'a>,
    gatherables: Gatherables,
    /// The level of each vitals row.
    levels: HashMap<String, u32>,
    level: TutorialLevel,
    missing: Vec<String>,
}

impl Maker<'_> {
    /// The act that brings `spawned`; `None` when the server does nothing for it.
    fn spawn(&mut self, spawned: &SpawnedSlice) -> Result<Option<Act>> {
        let path = self.assets.slices.asset_path(&spawned.slice)?;
        let Some((root, script)) = self.read(&path)? else {
            return Ok(None);
        };
        if script.has_vitals() {
            let creature = self.creature(spawned, &script);
            self.level.creatures.push(creature);
            return Ok(Some(Act::Creature(self.level.creatures.len() - 1)));
        }
        let card = if spawned.of_level {
            let place = &spawned.at;
            EntityCard::Level(spawned_gde_id(
                place.translation,
                place.yaw_degrees(),
                &spawned.slice.guid,
            ))
        } else {
            EntityCard::Asset {
                id: spawned.slice.guid,
                sub_id: DYNAMIC_SLICE_SUB_ID,
            }
        };
        let entity = self.entity(&path, (&root, &script), &spawned.at, card, false)?;
        Ok(entity.map(Act::Spawn))
    }

    fn read(&mut self, path: &str) -> Result<Option<(Arc<Element>, Arc<SliceScript>)>> {
        let script = read_script(&mut self.assets.slices, path, &mut self.missing)?;
        Ok(self.assets.slices.root(path)?.zip(script))
    }

    fn creature(&self, spawned: &SpawnedSlice, script: &SliceScript) -> TutorialCreature {
        let of_spawner = spawned.variant.as_ref();
        let variant = of_spawner.filter(|variant| !variant.vitals_id.is_empty());
        let variant = variant.or_else(|| script.variant());
        let vitals = variant.map_or_else(
            || script.creature_vitals().unwrap_or_default().to_owned(),
            |variant| variant.vitals_id.clone(),
        );
        let level = variant
            .map(|variant| variant.level)
            .filter(|level| *level > 0);
        let of_row = || self.levels.get(&vitals.to_lowercase()).copied();
        TutorialCreature {
            level: level.or_else(of_row).unwrap_or_default(),
            category: variant.map_or_else(String::new, |variant| variant.category_id.clone()),
            vitals,
            asset: spawned.slice.guid,
            position: position_of(&spawned.at),
        }
    }

    /// Adds the slice at `path` and what it spawns; `None` when it does nothing on the server.
    fn entity(
        &mut self,
        path: &str,
        (root, script): (&Element, &SliceScript),
        place: &Transform,
        card: EntityCard,
        stands: bool,
    ) -> Result<Option<usize>> {
        let lengths = self.assets.timelines(script)?;
        let reader = SliceReader {
            path,
            script,
            slice: EventSlice::new(root, script, &self.assets.layers),
            components: replicated_components(root),
            place,
            of_level: matches!(card, EntityCard::Level(_)),
            lengths: &lengths
                .into_iter()
                .map(|timeline| (timeline.component, timeline.length_s))
                .collect(),
            gatherables: &self.gatherables,
        };
        let steps = reader.steps()?;
        let mut cues = Vec::new();
        for (cause, steps) in steps.cues {
            let acts = self.acts(steps)?;
            cues.push(Cue { cause, acts });
        }
        let encounter = match steps.encounter {
            Some((component, all)) => {
                let mut stages = Vec::new();
                for stage in all {
                    stages.push(Stage {
                        component: stage.component,
                        starts: self.acts(stage.starts)?,
                        end: stage.end,
                        ends: self.acts(stage.ends)?,
                    });
                }
                Some(Encounter { component, stages })
            }
            None => None,
        };
        cues.retain(|cue| {
            !cue.acts.is_empty()
                || matches!(
                    cue.cause,
                    Cause::Entered {
                        component: Some(_),
                        ..
                    }
                )
        });
        if !steps.sent && cues.is_empty() && encounter.is_none() {
            return Ok(None);
        }
        self.level.entities.push(TutorialEntity {
            slice: path.to_owned(),
            card,
            position: position_of(place),
            stands,
            sent: steps.sent,
            aoi_radius_m: steps.aoi_radius_m,
            states: steps.states,
            cues,
            encounter,
        });
        Ok(Some(self.level.entities.len() - 1))
    }

    fn acts(&mut self, steps: Vec<TimedStep>) -> Result<Vec<TimedAct>> {
        let mut acts = Vec::new();
        for (at, step) in steps {
            let act = match step {
                Step::State(state) => Some(Act::State(state)),
                Step::Spawn(spawned) => self.spawn(&spawned)?,
                Step::Remove => Some(Act::Remove),
                Step::MovePlayer { to, yaw_rad } => Some(Act::MovePlayer { to, yaw_rad }),
            };
            acts.extend(act.map(|act| (at, act)));
        }
        Ok(acts)
    }
}

/// Makes the table of `layout` from the paks of `index`.
///
/// # Errors
///
/// Returns [`TutorialEntitiesError`] when a slice cannot be read, a stage has no end, or the
/// table cannot be written.
pub fn build_tutorial_entities(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<TutorialEntitiesReport> {
    let mut maker = Maker {
        assets: SliceTimelines::new(PakSlices::new(index)),
        gatherables: Gatherables::from_tables(tables),
        levels: vitals_levels(tables),
        level: TutorialLevel::default(),
        missing: Vec::new(),
    };
    for capital in script_capitals(index, TUTORIAL_LEVEL, |_| true)? {
        let Some(id) = capital_id(&capital.guid) else {
            continue;
        };
        let Some((root, script)) = maker.read(&capital.script)? else {
            continue;
        };
        maker.entity(
            &capital.script,
            (&root, &script),
            &capital.place,
            EntityCard::Level(id),
            true,
        )?;
    }
    let path = layout.file(FTUE_ENTITIES);
    maker.level.write(&path)?;
    Ok(TutorialEntitiesReport {
        path,
        level: TutorialLevel::load(layout)?,
        missing: maker.missing,
    })
}

#[cfg(test)]
mod tests {
    use nw_world::level_script::slice_script;

    use super::*;
    use crate::slice_events::tests::{delay, triggers};
    use crate::slice_states::tests::{component, element, slice_of};

    const BAG: u64 = 1;
    const GOES: u64 = 2;
    const DELAY_COMPONENT: u32 = 7;
    const AOI_RADIUS_M: f32 = 75.0;

    fn objective(kind: ObjectiveKind) -> Objective {
        Objective {
            time_limit_s: 0,
            succeed_on_timeout: false,
            failure: false,
            kind,
        }
    }

    fn read<T>(root: &Element, of_level: bool, look: impl Fn(SliceSteps) -> T) -> T {
        let script = slice_script(root).expect("script");
        let layers = HashMap::new();
        let reader = SliceReader {
            path: "slices/bag.dynamicslice",
            script: &script,
            slice: EventSlice::new(root, &script, &layers),
            components: replicated_components(root),
            place: &Transform::default(),
            of_level,
            lengths: &HashMap::new(),
            gatherables: &Gatherables::from_tables(&Tables::default()),
        };
        look(reader.steps().expect("steps"))
    }

    #[test]
    fn an_emptied_bag_goes_after_its_delay() {
        let list = element("m_onContainerEmptied", &[], vec![triggers("element", BAG)]);
        let root = slice_of(vec![
            (
                BAG,
                true,
                vec![
                    component(CONTAINER, 2, vec![list]),
                    component(
                        AOI,
                        0,
                        vec![element(
                            "m_aoiRadius",
                            &AOI_RADIUS_M.to_be_bytes(),
                            Vec::new(),
                        )],
                    ),
                    delay(DELAY_COMPONENT, "m_startDelayOnTrigger", Some(GOES)),
                ],
            ),
            (
                GOES,
                true,
                vec![component(
                    nw_world::level_script::DESTROY_GDE_TYPE,
                    0,
                    Vec::new(),
                )],
            ),
        ]);
        read(&root, true, |steps| {
            assert!(steps.sent);
            assert_eq!(steps.aoi_radius_m, Some(AOI_RADIUS_M));
            assert!(steps.encounter.is_none());
            let [(Cause::Emptied, acts)] = steps.cues.as_slice() else {
                panic!("one cue");
            };
            let states = acts
                .iter()
                .filter(|(_, step)| {
                    matches!(step, Step::State(state) if state.component == u64::from(DELAY_COMPONENT))
                })
                .map(|(at, _)| *at);
            assert_eq!(states.collect::<Vec<_>>(), [0, 2_000], "it starts and ends");
            let goes: Vec<u64> = acts
                .iter()
                .filter(|(_, step)| matches!(step, Step::Remove))
                .map(|(at, _)| *at)
                .collect();
            assert_eq!(goes, [2_000]);
        });
    }

    #[test]
    fn a_level_entity_with_its_place_only_is_not_sent() {
        let place = component(nw_world::level_script::NETWORK_POSITION_TYPE, 3, Vec::new());
        let root = slice_of(vec![(BAG, true, vec![place])]);
        read(&root, true, |steps| {
            assert!(!steps.sent);
            assert!(steps.states.is_empty());
        });
        read(&root, false, |steps| {
            assert!(steps.sent, "a new entity is");
            assert_eq!(steps.states.len(), 1, "with its place");
        });
    }

    #[test]
    fn the_island_state_has_a_place_for_the_player() {
        let state = island(2);
        assert_eq!(state.player_at, Some(ISLAND_HEAD.len()));
        assert_eq!(
            state.body.len(),
            ISLAND_HEAD.len() + PLAYER_IDS_LEN + ISLAND_REGION.len()
        );
    }

    #[test]
    fn a_stage_ends_as_its_objective_says() {
        let lesson = || ObjectiveKind::TimelineFinished {
            timeline: "Lesson".to_owned(),
        };
        assert_eq!(
            stage_end(&objective(lesson())),
            Some(StageEnd::Lesson(lowercase_crc32("lesson")))
        );
        let timed = Objective {
            time_limit_s: 5,
            succeed_on_timeout: true,
            ..objective(ObjectiveKind::WaitForParent)
        };
        assert_eq!(stage_end(&timed), Some(StageEnd::After(5_000)));
        assert_eq!(stage_end(&objective(ObjectiveKind::WaitForParent)), None);
        let fails = Objective {
            failure: true,
            ..objective(lesson())
        };
        assert_eq!(stage_end(&fails), None);
    }
}
