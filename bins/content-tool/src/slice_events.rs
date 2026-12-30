// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an event does in a slice ([`EventSlice::happens`]): the timelines and delayed events it
//! starts, the entities it spawns, switches or destroys, and when.
//!
//! **Observed** (build 25810808): an event triggers, untriggers, activates or deactivates an
//! entity (`m_type` 0 to 3), with its children when it is recursive. A triggered timeline does
//! its `OnTriggerAction`, an activated one plays when it has `RunOnActivate`; a delayed event
//! sends its own event later. A timeline that plays activates the entities its activate clips
//! name, turns off those of its deactivate clips, and triggers those of its trigger clips ([`nw_world::level_script::TRIGGER_CLIP_TYPE`]). A triggered event list
//! (`{EA210BD0-1072-C3D6-25F0-82BBBECB0BFB}`, `m_events`) sends its events. An event for the local player's client alone
//! (`m_localPlayerOnly`) does nothing on the server, except for the player that caused it
//! ([`EventSlice::happens_for_player`]). `FUN_145c5ed50` and `FUN_145c62f30`: only a timeline the server controls sends its
//! state.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nw_content::dungeon_gates::{GateTimeline, StopPlace};

use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::level_script::{
    ClipAction, DESTROY_GDE_TYPE, SliceScript, TIMELINE_ASSET_NAME, TimelineClip, TimelineLayer,
    asset, timeline_asset_layers,
};
use nw_world::prefab_slices::DELAYED_EVENT;
use nw_world::slice_components::{SlicePart, entity_ref, slice_parts};
use nw_world::slice_triggers::{TRIGGER_ENTITY_COMPONENT_TYPE, TriggerEvent};
use nw_world::travel_slices::descendants;

use crate::dungeon_gates::latest_clip_end;
use crate::dungeon_scripts::{DungeonScriptsBuildError, PakSlices, SliceSource};
use crate::slice_states::{ENVIRONMENT_SERVER_CONTROLLED, ENVIRONMENT_SERVER_STRICT, TIMELINE};

/// The kinds of an event (`m_type`).
pub(crate) const TRIGGER: u32 = 0;
pub(crate) const UNTRIGGER: u32 = 1;
pub(crate) const ACTIVATE: u32 = 2;
pub(crate) const DEACTIVATE: u32 = 3;
/// The timeline actions (Observed: `FUN_145cbc400` names each).
const PLAY: u32 = 1;
const PAUSE: u32 = 2;
const RESET_AND_PLAY: u32 = 3;
const RESET_AND_PAUSE: u32 = 4;
const RESET_TO_END_AND_PAUSE: u32 = 5;
const SIMULATE_TO_END_AND_PAUSE: u32 = 6;
/// How deep an event can cause another.
const MOST_CAUSES: usize = 16;

/// What an event does: its entity, its kind, and whether the entity's children take it too.
#[derive(Clone, Copy)]
pub(crate) struct Event {
    pub(crate) entity: u64,
    pub(crate) kind: u32,
    pub(crate) recursive: bool,
    pub(crate) local_player_only: bool,
}

/// What happens to an entity or component.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Happening {
    /// A timeline the server controls starts.
    Timeline(TimelineStart),
    /// A looped timeline the server controls stops.
    TimelineStops {
        component: u64,
        at: StopPlace,
    },
    /// A delayed event starts to count, or sends its event.
    DelayStarts {
        component: u64,
        delay_s: f32,
    },
    DelayEnds {
        component: u64,
    },
    /// The event of kind `kind` gets to `entity`.
    Reached {
        entity: u64,
        kind: u32,
    },
    /// a timeline of `entity` plays, on the server or not: its component is the part `part`
    Plays {
        entity: u64,
        part: usize,
        loops: bool,
    },
}

/// The start of a timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TimelineStart {
    pub(crate) component: u64,
    /// The lap of the looped timeline whose clip starts it, seconds.
    pub(crate) every_s: Option<f32>,
    /// It goes on from where it paused.
    pub(crate) resumes: bool,
}

/// Something that happens, and when: seconds after the first event.
pub(crate) type Timed = (Happening, f32);

pub(crate) fn field<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    element.child(lowercase_crc32(name))
}

pub(crate) fn number(element: &Element, name: &str) -> u32 {
    field(element, name)
        .and_then(|value| {
            value
                .as_u32()
                .or_else(|_| value.as_u8().map(u32::from))
                .ok()
        })
        .unwrap_or_default()
}

pub(crate) fn flag(element: &Element, name: &str) -> bool {
    field(element, name).is_some_and(|value| value.as_bool().unwrap_or_default())
}

/// The `m_type` value of `event`.
pub(crate) const fn event_value(event: TriggerEvent) -> u32 {
    match event {
        TriggerEvent::Trigger => TRIGGER,
        TriggerEvent::UnTrigger => UNTRIGGER,
        TriggerEvent::Activate => ACTIVATE,
        TriggerEvent::Deactivate => DEACTIVATE,
        TriggerEvent::Unnamed(value) => value,
    }
}

/// The event of the event reference `element`; `None` when it names no entity.
pub(crate) fn event(element: &Element) -> Option<Event> {
    Some(Event {
        entity: entity_ref(field(element, "m_entityRef")?)?,
        kind: number(element, "m_type"),
        recursive: flag(element, "m_applyRecursively"),
        local_player_only: flag(element, "m_localPlayerOnly"),
    })
}

/// The events of the list `name` of `part`.
pub(crate) fn events(part: &SlicePart<'_>, name: &str) -> Vec<Event> {
    events_of(part.field(name))
}

/// The events of `list`; none without one.
pub(crate) fn events_of(list: Option<&Element>) -> Vec<Event> {
    let list = list.into_iter();
    list.flat_map(|list| &list.children)
        .filter_map(event)
        .collect()
}

/// The slices of the paks, and the length and layers of each timeline asset they name.
pub(crate) struct SliceTimelines<'a> {
    pub(crate) slices: PakSlices<'a>,
    lengths: HashMap<String, f32>,
    pub(crate) layers: HashMap<String, Vec<TimelineLayer>>,
    /// The timeline assets that are not in the paks.
    pub(crate) unread: usize,
}

impl<'a> SliceTimelines<'a> {
    pub(crate) fn new(slices: PakSlices<'a>) -> Self {
        Self {
            slices,
            lengths: HashMap::new(),
            layers: HashMap::new(),
            unread: 0,
        }
    }

    /// The length of the timeline asset at `path`, seconds; 0 when it is not in the paks.
    pub(crate) fn length(&mut self, path: &str) -> Result<f32, DungeonScriptsBuildError> {
        if let Some(known) = self.lengths.get(path) {
            return Ok(*known);
        }
        let length = match self.slices.root(path)? {
            Some(root) => {
                let layers = timeline_asset_layers(&root).map_err(|source| {
                    DungeonScriptsBuildError::Script {
                        path: path.to_owned(),
                        source,
                    }
                })?;
                self.layers.insert(path.to_owned(), layers);
                latest_clip_end(&root).unwrap_or_default()
            }
            None => {
                self.unread += 1;
                0.0
            }
        };
        self.lengths.insert(path.to_owned(), length);
        Ok(length)
    }

    /// Reads the timeline assets of `script`.
    pub(crate) fn read(&mut self, script: &SliceScript) -> Result<(), DungeonScriptsBuildError> {
        for asset in script.timeline_assets() {
            self.length(&asset.path)?;
        }
        Ok(())
    }

    /// The timelines of `script` with their lengths ([`SliceScript::timelines`]).
    pub(crate) fn timelines(
        &mut self,
        script: &SliceScript,
    ) -> Result<Vec<GateTimeline>, DungeonScriptsBuildError> {
        self.read(script)?;
        Ok(script.timelines(|path| self.lengths.get(path).copied().unwrap_or_default()))
    }
}

/// An entity of a slice.
#[derive(Default)]
pub(crate) struct EventEntity<'a> {
    pub(crate) name: String,
    pub(crate) active: bool,
    parent: Option<u64>,
    pub(crate) parts: Vec<SlicePart<'a>>,
}

/// What an event makes a timeline do.
#[derive(Clone, Copy)]
enum TimelineAct {
    /// It plays; `resumes` as for [`TimelineStart::resumes`].
    Plays {
        resumes: bool,
    },
    Stops(StopPlace),
}

/// The causes of an event: what each did, and how many there are.
#[derive(Clone, Default)]
struct Causes {
    done: BTreeSet<(u64, u32)>,
    depth: usize,
    /// The lap of the looped timeline among them, seconds.
    lap_s: Option<f32>,
    /// a clip of a timeline is among them
    by_clip: bool,
    /// a player caused the first event, so the events for the local player go on too
    by_player: bool,
}

/// A slice, and the layers of its timelines' assets by pak path.
pub(crate) struct EventSlice<'a> {
    script: &'a SliceScript,
    pub(crate) entities: BTreeMap<u64, EventEntity<'a>>,
    children: HashMap<u64, Vec<u64>>,
    layers: &'a HashMap<String, Vec<TimelineLayer>>,
}

impl<'a> EventSlice<'a> {
    pub(crate) fn new(
        root: &'a Element,
        script: &'a SliceScript,
        layers: &'a HashMap<String, Vec<TimelineLayer>>,
    ) -> Self {
        let mut entities: BTreeMap<u64, EventEntity<'a>> = BTreeMap::new();
        for part in slice_parts(root) {
            let entity = entities.entry(part.entity_id).or_default();
            part.entity.clone_into(&mut entity.name);
            entity.active = part.active;
            entity.parent = entity.parent.or_else(|| part.entity_ref("m_parentId"));
            entity.parts.push(part);
        }
        let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
        for (id, entity) in &entities {
            if let Some(parent) = entity.parent {
                children.entry(parent).or_default().push(*id);
            }
        }
        Self {
            script,
            entities,
            children,
            layers,
        }
    }

    /// `entity` and everything under it.
    pub(crate) fn under(&self, entity: u64) -> BTreeSet<u64> {
        let mut all = BTreeSet::new();
        let mut open = vec![entity];
        while let Some(id) = open.pop() {
            if all.insert(id) {
                open.extend(self.children.get(&id).into_iter().flatten());
            }
        }
        all
    }

    /// Everything that happens as the slice loads: its active entities come on, and an entity
    /// that is on does not come on again.
    pub(crate) fn loads(&self) -> Vec<Timed> {
        let mut on = BTreeSet::new();
        let roots = self.entities.iter();
        let mut open: Vec<u64> = roots
            .filter(|(_, entity)| entity.parent.is_none())
            .map(|(id, _)| *id)
            .collect();
        while let Some(id) = open.pop() {
            if self.entities.get(&id).is_some_and(|entity| entity.active) && on.insert(id) {
                open.extend(self.children.get(&id).into_iter().flatten());
            }
        }
        let comes_on = |entity: u64| {
            let others = on.iter().filter(|other| **other != entity);
            let causes = Causes {
                done: others.map(|other| (*other, ACTIVATE)).collect(),
                ..Causes::default()
            };
            let event = Event {
                entity,
                kind: ACTIVATE,
                recursive: false,
                local_player_only: false,
            };
            self.causes(event, 0.0, &causes)
        };
        on.iter().flat_map(|entity| comes_on(*entity)).collect()
    }

    /// Everything `event` does.
    pub(crate) fn happens(&self, event: Event) -> Vec<Timed> {
        self.causes(event, 0.0, &Causes::default())
    }

    /// Everything `event` does when a player's act caused it: the events for that local player
    /// alone go on as well.
    ///
    /// Observed (retail `unseal_ancient_glyph`, 1781651955514 to 1781651955782 ms): the end of
    /// the gather of the glyph lock `lore_glyphtablet_ancientruins_13_04` sent the new entity of
    /// its `lore_spawner`'s page (asset `1ed6ee37afb550d0a990e91fbb5f1f60`) to the gatherer
    /// 268 ms later, while every event from its `Depleted` state to that spawner is
    /// `m_localPlayerOnly`. Observed (retail `20261203-131304-193`, 1796300968587 ms): a player
    /// that gathered no glyph got the page `lore_tales_of_brimstone_sands_13_21` all the same, so
    /// what the events bring is one entity every player near it sees.
    pub(crate) fn happens_for_player(&self, event: Event) -> Vec<Timed> {
        let causes = Causes {
            by_player: true,
            ..Causes::default()
        };
        self.causes(event, 0.0, &causes)
    }

    /// the named triggers of the slice, each with everything it does
    pub(crate) fn named_triggers(&self) -> Vec<(String, Vec<Timed>)> {
        let parts = self.entities.values().flat_map(|entity| &entity.parts);
        parts
            .filter(|part| part.class == TRIGGER_ENTITY_COMPONENT_TYPE)
            .filter_map(|part| {
                let sent = events(part, "m_entitiesToTrigger").into_iter();
                let name = part.text("m_triggerName")?.to_owned();
                Some((name, sent.flat_map(|event| self.happens(event)).collect()))
            })
            .collect()
    }

    /// The server's timelines that `event` starts.
    pub(crate) fn timelines(&self, event: Event) -> Vec<(TimelineStart, f32)> {
        timelines_in(self.happens(event))
    }

    /// The server's looped timelines that `event` stops, where, and when.
    pub(crate) fn stops(&self, event: Event) -> Vec<(u64, StopPlace, f32)> {
        let all = self.happens(event).into_iter();
        all.filter_map(|(what, at_s)| match what {
            Happening::TimelineStops { component, at } => Some((component, at, at_s)),
            _ => None,
        })
        .collect()
    }

    /// When the first of `events`, all sent at one time, removes the slice: the first trigger of a
    /// [`DESTROY_GDE_TYPE`] entity; `None` when none does.
    pub(crate) fn removal_s(&self, events: &[Event]) -> Option<f32> {
        self.first_removal_s(events.iter().flat_map(|event| self.happens(*event)))
    }

    /// When the slice removes itself after it loads ([`Self::loads`]), as [`Self::removal_s`].
    pub(crate) fn load_removal_s(&self) -> Option<f32> {
        self.first_removal_s(self.loads())
    }

    /// The first time in `happens` that a [`DESTROY_GDE_TYPE`] entity is triggered.
    fn first_removal_s(&self, happens: impl IntoIterator<Item = Timed>) -> Option<f32> {
        let removes = |id: u64| {
            let mut parts = self.entities.get(&id).into_iter().flat_map(|e| &e.parts);
            parts.any(|part| part.class == DESTROY_GDE_TYPE)
        };
        happens
            .into_iter()
            .filter(|(what, _)| {
                matches!(what, Happening::Reached { entity, kind: TRIGGER } if removes(*entity))
            })
            .map(|(_, at_s)| at_s)
            .min_by(f32::total_cmp)
    }

    /// What the delayed event `part` does once it starts to count, `at_s` after the first event.
    fn counts(&self, part: &SlicePart<'_>, at_s: f32, causes: &Causes) -> Vec<Timed> {
        let delay_s = part.float("m_timeDelaySeconds").unwrap_or_default();
        let ends_s = at_s + delay_s;
        let mut all = Vec::new();
        if let Some(component) = part.number("m_replicationIndex").map(u64::from) {
            all.push((Happening::DelayStarts { component, delay_s }, at_s));
            all.push((Happening::DelayEnds { component }, ends_s));
        }
        if let Some(next) = part.field("m_eventData").and_then(event) {
            all.extend(self.causes(next, ends_s, causes));
        }
        all
    }

    /// What `event` does, `at_s` after its first cause.
    fn causes(&self, event: Event, at_s: f32, causes: &Causes) -> Vec<Timed> {
        let mut all = Vec::new();
        let sent = !event.local_player_only || causes.by_player;
        let Some(entity) = self.entities.get(&event.entity).filter(|_| sent) else {
            return all;
        };
        let mut causes = causes.clone();
        if !causes.done.insert((event.entity, event.kind)) || causes.depth >= MOST_CAUSES {
            return all;
        }
        causes.depth += 1;
        let Event {
            entity: id,
            kind,
            recursive,
            ..
        } = event;
        all.push((Happening::Reached { entity: id, kind }, at_s));
        for (number_of, part) in entity.parts.iter().enumerate() {
            if part.class == TIMELINE {
                let timelines = part.field("m_timelines");
                for timeline in timelines.iter().flat_map(|list| &list.children) {
                    let Some(act) = timeline_act(timeline, kind) else {
                        continue;
                    };
                    let loops = flag(timeline, "LOOP");
                    let server = [ENVIRONMENT_SERVER_CONTROLLED, ENVIRONMENT_SERVER_STRICT]
                        .contains(&number(timeline, "Environment"));
                    let component = part.number("m_replicationIndex").filter(|_| server);
                    let component = component.map(u64::from);
                    let resumes = match act {
                        TimelineAct::Plays { resumes } => resumes,
                        TimelineAct::Stops(at) => {
                            all.extend(component.filter(|_| loops).map(|component| {
                                (Happening::TimelineStops { component, at }, at_s)
                            }));
                            continue;
                        }
                    };
                    all.extend(component.map(|component| {
                        let start = TimelineStart {
                            component,
                            every_s: causes.lap_s,
                            resumes: loops && resumes,
                        };
                        (Happening::Timeline(start), at_s)
                    }));
                    let plays = Happening::Plays {
                        entity: id,
                        part: number_of,
                        loops,
                    };
                    all.push((plays, at_s));
                    let (clips, length_s) = self.clip_events(part);
                    let causes = Causes {
                        lap_s: causes
                            .lap_s
                            .or((loops && length_s > 0.0).then_some(length_s)),
                        by_clip: true,
                        ..causes.clone()
                    };
                    for (next, clip_s) in clips {
                        let clip_s = at_s + clip_s;
                        if next.kind == DEACTIVATE {
                            // it is told only: what it stops is not asked for by anyone
                            let off = self.under(next.entity).into_iter();
                            all.extend(off.map(|entity| {
                                let kind = DEACTIVATE;
                                (Happening::Reached { entity, kind }, clip_s)
                            }));
                        } else {
                            all.extend(self.causes(next, clip_s, &causes));
                        }
                    }
                }
            } else if part.class == DELAYED_EVENT
                && (kind == TRIGGER && part.flag("m_startDelayOnTrigger")
                    || kind == ACTIVATE && part.flag("m_startDelayOnInit"))
            {
                all.extend(self.counts(part, at_s, &causes));
            } else if kind == TRIGGER {
                // The parts that pass a trigger on: an event list, a proxy. A list deeper in a part
                // belongs to one of its states.
                for next in events_of(field(part.element, "m_events")) {
                    all.extend(self.causes(next, at_s, &causes));
                }
            }
        }
        // Observed (retail): the eye of the leviathan's arm turns `Damage Ctrl` on as it dies,
        // whose three areas are off in the slice, and the effects of all three came 37 to 53 ms
        // later (6 of 6 eyes). what a clip of a timeline turns on is not observed and leaves the
        // children that are off
        if recursive {
            for child in self.children.get(&id).into_iter().flatten() {
                if kind == ACTIVATE && causes.by_clip && !self.entities[child].active {
                    continue;
                }
                let next = Event {
                    entity: *child,
                    ..event
                };
                all.extend(self.causes(next, at_s, &causes));
            }
        }
        all
    }

    /// Everything that one round of `part`, a timeline component, does, and how long the round is,
    /// seconds.
    pub(crate) fn round(&self, part: &SlicePart<'_>) -> (Vec<Timed>, f32) {
        let (clips, length_s) = self.clip_events(part);
        let clips = clips.into_iter();
        let all = clips.flat_map(|(event, at_s)| self.causes(event, at_s, &Causes::default()));
        (all.collect(), length_s)
    }

    /// The events that the activate, deactivate and trigger clips of `part`, a timeline component,
    /// send, and when; and the timeline's length, seconds: its latest clip end.
    fn clip_events(&self, part: &SlicePart<'_>) -> (Vec<(Event, f32)>, f32) {
        let layers = timeline_path(part)
            .and_then(|path| self.layers.get(&path))
            .map_or(&[][..], Vec::as_slice);
        let clips = layers.iter().flat_map(|layer| &layer.clips);
        let length_s = clips.map(|clip| clip.end_s).fold(0.0, f32::max);
        let bound = self
            .script
            .entity(part.entity_id)
            .map_or(&[][..], |entity| entity.timeline_layers.as_slice());
        let events = layers
            .iter()
            .flat_map(|layer| {
                let entities = bound.iter().filter(|(id, _)| *id == layer.id);
                entities.flat_map(|(_, entity)| {
                    let sent = |clip: &TimelineClip| {
                        let (kind, recursive) = match clip.action {
                            ClipAction::Activate => (ACTIVATE, true),
                            ClipAction::Trigger { to_children } => (TRIGGER, to_children),
                            ClipAction::Deactivate => (DEACTIVATE, true),
                            ClipAction::Other => return None,
                        };
                        let event = Event {
                            entity: *entity,
                            kind,
                            recursive,
                            local_player_only: false,
                        };
                        Some((event, clip.start_s))
                    };
                    layer.clips.iter().filter_map(sent)
                })
            })
            .collect();
        (events, length_s)
    }
}

/// the server's timelines that start in `happens`
pub(crate) fn timelines_in(happens: Vec<Timed>) -> Vec<(TimelineStart, f32)> {
    let all = happens.into_iter();
    all.filter_map(|(what, at_s)| match what {
        Happening::Timeline(start) => Some((start, at_s)),
        _ => None,
    })
    .collect()
}

/// the pak path of the asset of `part`, a timeline component
pub(crate) fn timeline_path(part: &SlicePart<'_>) -> Option<String> {
    let named = descendants(part.element)
        .into_iter()
        .find(|element| element.name_crc == Some(TIMELINE_ASSET_NAME))?;
    Some(asset(Some(named)).ok()??.path)
}

/// What an event of `kind` makes `timeline` do; `None` when it does nothing.
fn timeline_act(timeline: &Element, kind: u32) -> Option<TimelineAct> {
    let action = match kind {
        TRIGGER => number(timeline, "OnTriggerAction"),
        UNTRIGGER => number(timeline, "OnUntriggerAction"),
        ACTIVATE if flag(timeline, "RunOnActivate") => RESET_AND_PLAY,
        DEACTIVATE => return Some(TimelineAct::Stops(StopPlace::Off)),
        _ => return None,
    };
    match action {
        PLAY => Some(TimelineAct::Plays { resumes: true }),
        RESET_AND_PLAY => Some(TimelineAct::Plays { resumes: false }),
        PAUSE => Some(TimelineAct::Stops(StopPlace::Here)),
        RESET_AND_PAUSE => Some(TimelineAct::Stops(StopPlace::Start)),
        RESET_TO_END_AND_PAUSE | SIMULATE_TO_END_AND_PAUSE => {
            Some(TimelineAct::Stops(StopPlace::End))
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nw_world::level_script::{LAYER_ASSIGNMENTS_NAME, LAYER_ID_NAME, slice_script};

    use crate::ai_data::tests::asset_value;
    use crate::slice_states::tests::{component, element, slice_of};

    pub(crate) const DELAY_S: f32 = 2.0;
    const FIRST: u64 = 1;
    const SECOND: u64 = 2;

    fn set(name: &str) -> Element {
        element(name, &[1], Vec::new())
    }

    /// The event reference `name`: a trigger of `entity`.
    pub(crate) fn triggers(name: &str, entity: u64) -> Element {
        let id = element("id", &entity.to_be_bytes(), Vec::new());
        let to = element("m_entityRef", &[], vec![id]);
        element(name, &[], vec![to])
    }

    /// The delayed event number `index` that starts by `start` and then triggers `next`.
    pub(crate) fn delay(index: u32, start: &str, next: Option<u64>) -> Element {
        let mut fields = vec![
            element("m_timeDelaySeconds", &DELAY_S.to_be_bytes(), Vec::new()),
            set(start),
        ];
        fields.extend(next.map(|next| triggers("m_eventData", next)));
        component(DELAYED_EVENT, index, fields)
    }

    fn starts(component: u64) -> Happening {
        Happening::DelayStarts {
            component,
            delay_s: DELAY_S,
        }
    }

    const fn ends(component: u64) -> Happening {
        Happening::DelayEnds { component }
    }

    const fn reached(entity: u64, kind: u32) -> Happening {
        Happening::Reached { entity, kind }
    }

    /// `quest_isabella_lavaplane`: `Rise_1` triggers a timeline and a delayed event
    #[test]
    fn a_named_trigger_does_what_its_events_do() {
        const NAME: &str = "Rise_1";
        let trigger = component(
            TRIGGER_ENTITY_COMPONENT_TYPE,
            3,
            vec![
                element("m_triggerName", NAME.as_bytes(), Vec::new()),
                element(
                    "m_entitiesToTrigger",
                    &[],
                    vec![triggers("element", SECOND)],
                ),
            ],
        );
        let root = slice_of(vec![
            (FIRST, true, vec![trigger]),
            (SECOND, true, vec![delay(4, "m_startDelayOnTrigger", None)]),
        ]);
        let script = slice_script(&root).expect("script");
        let layers = HashMap::new();
        let does = vec![
            (reached(SECOND, TRIGGER), 0.0),
            (starts(4), 0.0),
            (ends(4), DELAY_S),
        ];
        assert_eq!(
            EventSlice::new(&root, &script, &layers).named_triggers(),
            [(NAME.to_owned(), does)]
        );
    }

    #[test]
    fn a_delay_passes_its_event_on_at_its_end() {
        let root = slice_of(vec![
            (
                FIRST,
                true,
                vec![delay(4, "m_startDelayOnTrigger", Some(SECOND))],
            ),
            (
                SECOND,
                true,
                vec![delay(5, "m_startDelayOnTrigger", Some(FIRST))],
            ),
        ]);
        let script = slice_script(&root).expect("script");
        let layers = HashMap::new();
        let slice = EventSlice::new(&root, &script, &layers);
        let happens = slice.happens(Event {
            entity: FIRST,
            kind: TRIGGER,
            recursive: false,
            local_player_only: false,
        });
        assert_eq!(
            happens,
            [
                (reached(FIRST, TRIGGER), 0.0),
                (starts(4), 0.0),
                (ends(4), DELAY_S),
                (reached(SECOND, TRIGGER), DELAY_S),
                (starts(5), DELAY_S),
                (ends(5), 2.0 * DELAY_S),
            ],
            "and an event does not cause itself"
        );
    }

    /// The timeline component number `index` with `action` on a trigger, that stops at an
    /// untrigger.
    fn timeline(index: u32, action: u32, more: Vec<Element>) -> Element {
        let number = |name: &str, value: u32| element(name, &value.to_be_bytes(), Vec::new());
        let mut fields = vec![
            number("Environment", ENVIRONMENT_SERVER_CONTROLLED),
            number("OnTriggerAction", action),
            number("OnUntriggerAction", PAUSE),
        ];
        fields.extend(more);
        let one = element("element", &[], fields);
        component(
            TIMELINE,
            index,
            vec![element("m_timelines", &[], vec![one])],
        )
    }

    pub(crate) const LAP_S: f32 = 9.0;
    pub(crate) const CLIP_S: f32 = 0.5;

    /// The timeline component number `index` that goes round in [`LAP_S`] and triggers `target` at
    /// [`CLIP_S`] of each round, and the layers of its asset.
    pub(crate) fn looped(
        index: u32,
        target: u64,
    ) -> (Element, HashMap<String, Vec<TimelineLayer>>) {
        const LAYER: [u8; 16] = [7; 16];
        const PATH: &str = "libs/timeline/test_loop.timeline";
        let id = element("id", &target.to_be_bytes(), Vec::new());
        let layer = element(
            "element",
            &[],
            vec![
                Element::with_value(LAYER_ID_NAME, LAYER.to_vec()),
                element("entityID", &[], vec![id]),
            ],
        );
        let more = vec![
            set("LOOP"),
            asset_value("TimelineAsset", [1; 16], PATH),
            Element::with_children(LAYER_ASSIGNMENTS_NAME, vec![layer]),
        ];
        let clip = |start_s, end_s, action| TimelineClip {
            start_s,
            end_s,
            action,
        };
        let layers = HashMap::from([(
            PATH.to_owned(),
            vec![TimelineLayer {
                id: LAYER,
                clips: vec![
                    clip(CLIP_S, CLIP_S, ClipAction::Trigger { to_children: false }),
                    clip(0.0, LAP_S, ClipAction::Other),
                ],
            }],
        )]);
        (timeline(index, PLAY, more), layers)
    }

    /// A looped timeline whose clip triggers another one.
    #[test]
    fn a_looped_timeline_starts_what_its_clips_name_each_lap() {
        const LOOPED: u32 = 3;
        const CLIP: u32 = 4;
        let (looped, layers) = looped(LOOPED, SECOND);
        let root = slice_of(vec![
            (FIRST, true, vec![looped]),
            (
                SECOND,
                true,
                vec![timeline(CLIP, RESET_AND_PLAY, Vec::new())],
            ),
        ]);
        let script = slice_script(&root).expect("script");
        let looped = script.timelines(|_| LAP_S);
        let marks: Vec<bool> = looped.iter().map(|timeline| timeline.loops).collect();
        assert_eq!(marks, [true, false]);
        let slice = EventSlice::new(&root, &script, &layers);
        let event = |entity, kind| Event {
            entity,
            kind,
            recursive: false,
            local_player_only: false,
        };
        let start = |component: u32, every_s, resumes| TimelineStart {
            component: u64::from(component),
            every_s,
            resumes,
        };
        assert_eq!(
            slice.timelines(event(FIRST, TRIGGER)),
            [
                (start(LOOPED, None, true), 0.0),
                (start(CLIP, Some(LAP_S), false), CLIP_S),
            ]
        );
        for (kind, at) in [(UNTRIGGER, StopPlace::Here), (DEACTIVATE, StopPlace::Off)] {
            assert_eq!(
                slice.stops(event(FIRST, kind)),
                [(u64::from(LOOPED), at, 0.0)]
            );
            assert_eq!(slice.stops(event(SECOND, kind)), [], "it does not loop");
        }
    }

    /// `corruptedleviathan_eyeball`: the areas under `Damage Ctrl` are off in the slice and come on
    /// with it
    #[test]
    fn a_recursive_activate_wakes_the_children_that_are_off() {
        let parent = element("id", &FIRST.to_be_bytes(), Vec::new());
        let under_first = component(TIMELINE, 0, vec![element("m_parentId", &[], vec![parent])]);
        let root = slice_of(vec![
            (FIRST, false, vec![component(TIMELINE, 0, Vec::new())]),
            (SECOND, false, vec![under_first]),
        ]);
        let script = slice_script(&root).expect("script");
        let layers = HashMap::new();
        let on = Event {
            entity: FIRST,
            kind: ACTIVATE,
            recursive: true,
            local_player_only: false,
        };
        let slice = EventSlice::new(&root, &script, &layers);
        assert_eq!(
            slice.happens(on),
            [
                (reached(FIRST, ACTIVATE), 0.0),
                (reached(SECOND, ACTIVATE), 0.0),
            ]
        );
    }

    /// `lore_glyphtablet_ancientruins_13_04` (retail `unseal_ancient_glyph`, 1781651955782 ms):
    /// the `Depleted` state's events, all for the local player, bring the page to the gatherer
    #[test]
    fn an_event_for_the_local_player_goes_on_only_for_the_player_that_caused_it() {
        let root = slice_of(vec![
            (FIRST, true, Vec::new()),
            (SECOND, true, vec![delay(4, "m_startDelayOnTrigger", None)]),
        ]);
        let script = slice_script(&root).expect("script");
        let layers = HashMap::new();
        let slice = EventSlice::new(&root, &script, &layers);
        let for_the_gatherer = Event {
            entity: SECOND,
            kind: TRIGGER,
            recursive: false,
            local_player_only: true,
        };
        assert!(slice.happens(for_the_gatherer).is_empty(), "not on its own");
        assert_eq!(
            slice.happens_for_player(for_the_gatherer),
            [
                (reached(SECOND, TRIGGER), 0.0),
                (starts(4), 0.0),
                (ends(4), DELAY_S),
            ]
        );
    }

    #[test]
    fn a_slice_loads_its_active_entities_only() {
        let root = slice_of(vec![
            (FIRST, true, vec![delay(4, "m_startDelayOnInit", None)]),
            (SECOND, false, vec![delay(5, "m_startDelayOnInit", None)]),
        ]);
        let script = slice_script(&root).expect("script");
        let layers = HashMap::new();
        let loads = EventSlice::new(&root, &script, &layers).loads();
        assert_eq!(
            loads,
            [
                (reached(FIRST, ACTIVATE), 0.0),
                (starts(4), 0.0),
                (ends(4), DELAY_S),
            ]
        );
    }
}
