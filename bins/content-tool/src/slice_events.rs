// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an event does in a slice ([`EventSlice::happens`]): the timelines and delayed events it
//! starts, the entities it spawns, switches or destroys, and when.
//!
//! **Observed** (build 25810808): an event triggers, untriggers, activates or deactivates an
//! entity (`m_type` 0 to 3), with its children when it is recursive. A triggered timeline does
//! its `OnTriggerAction`, an activated one plays when it has `RunOnActivate`; a delayed event
//! sends its own event later. A timeline that plays activates the entities its activate clips
//! name, and triggers those of its trigger clips ([`nw_world::level_script::TRIGGER_CLIP_TYPE`]). A triggered event list
//! (`{EA210BD0-1072-C3D6-25F0-82BBBECB0BFB}`, `m_events`) sends its events. An event for the local player's client alone
//! (`m_localPlayerOnly`) does nothing on the server. `FUN_145c5ed50` and `FUN_145c62f30`: only a timeline the server controls sends its
//! state.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nw_content::dungeon_gates::GateTimeline;

use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::level_script::{
    ClipAction, DESTROY_GDE_TYPE, SliceScript, TIMELINE_ASSET_NAME, TimelineClip, TimelineLayer,
    asset, timeline_asset_layers,
};
use nw_world::prefab_slices::DELAYED_EVENT;
use nw_world::slice_components::{SlicePart, entity_ref, slice_parts};
use nw_world::travel_slices::descendants;

use crate::dungeon_gates::latest_clip_end;
use crate::dungeon_scripts::{DungeonScriptsBuildError, PakSlices, SliceSource};
use crate::slice_states::{ENVIRONMENT_SERVER_CONTROLLED, ENVIRONMENT_SERVER_STRICT, TIMELINE};

/// The kinds of an event (`m_type`).
pub(crate) const TRIGGER: u32 = 0;
const UNTRIGGER: u32 = 1;
pub(crate) const ACTIVATE: u32 = 2;
/// The actions of a triggered timeline that make it run: play, and play from its start.
const RUNS: [u32; 2] = [1, 3];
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
    Timeline {
        component: u64,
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

/// The causes of an event: what each did, and how many there are.
#[derive(Clone, Default)]
struct Causes {
    done: BTreeSet<(u64, u32)>,
    depth: usize,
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
                depth: 0,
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

    /// The server's timelines that `event` starts.
    pub(crate) fn timelines(&self, event: Event) -> Vec<(u64, f32)> {
        let all = self.happens(event).into_iter();
        all.filter_map(|(what, at_s)| match what {
            Happening::Timeline { component } => Some((component, at_s)),
            _ => None,
        })
        .collect()
    }

    /// When the first of `events`, all sent at one time, removes the slice: the first trigger of a
    /// [`DESTROY_GDE_TYPE`] entity; `None` when none does.
    pub(crate) fn removal_s(&self, events: &[Event]) -> Option<f32> {
        let removes = |id: u64| {
            let mut parts = self.entities.get(&id).into_iter().flat_map(|e| &e.parts);
            parts.any(|part| part.class == DESTROY_GDE_TYPE)
        };
        let all = events.iter().flat_map(|event| self.happens(*event));
        all.filter(|(what, _)| {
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
        let sent = !event.local_player_only;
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
        for part in &entity.parts {
            if part.class == TIMELINE {
                let timelines = part.field("m_timelines");
                for timeline in timelines.iter().flat_map(|list| &list.children) {
                    let runs = match kind {
                        TRIGGER => RUNS.contains(&number(timeline, "OnTriggerAction")),
                        UNTRIGGER => RUNS.contains(&number(timeline, "OnUntriggerAction")),
                        ACTIVATE => flag(timeline, "RunOnActivate"),
                        _ => false,
                    };
                    if !runs {
                        continue;
                    }
                    let server = [ENVIRONMENT_SERVER_CONTROLLED, ENVIRONMENT_SERVER_STRICT]
                        .contains(&number(timeline, "Environment"));
                    if let Some(component) = part.number("m_replicationIndex").filter(|_| server) {
                        let component = u64::from(component);
                        all.push((Happening::Timeline { component }, at_s));
                    }
                    for (next, clip_s) in self.clip_events(part) {
                        all.extend(self.causes(next, at_s + clip_s, &causes));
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
        if recursive {
            for child in self.children.get(&id).into_iter().flatten() {
                if kind == ACTIVATE && !self.entities[child].active {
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

    /// The events that the activate and trigger clips of `part`, a timeline component, send, and
    /// when.
    fn clip_events(&self, part: &SlicePart<'_>) -> Vec<(Event, f32)> {
        let layers = descendants(part.element)
            .into_iter()
            .find(|element| element.name_crc == Some(TIMELINE_ASSET_NAME))
            .and_then(|element| asset(Some(element)).ok().flatten())
            .and_then(|asset| self.layers.get(&asset.path));
        let bound = self
            .script
            .entity(part.entity_id)
            .map_or(&[][..], |entity| entity.timeline_layers.as_slice());
        layers
            .into_iter()
            .flatten()
            .flat_map(|layer| {
                let entities = bound.iter().filter(|(id, _)| *id == layer.id);
                entities.flat_map(|(_, entity)| {
                    let sent = |clip: &TimelineClip| {
                        let (kind, recursive) = match clip.action {
                            ClipAction::Activate => (ACTIVATE, true),
                            ClipAction::Trigger { to_children } => (TRIGGER, to_children),
                            ClipAction::Deactivate | ClipAction::Other => return None,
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
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nw_world::level_script::slice_script;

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
