// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an event does in a slice ([`EventSlice::happens`]): the timelines and delayed events it
//! starts, the entities it spawns, switches or destroys, and when.
//!
//! **Observed** (build 25810808): an event triggers, untriggers, activates or deactivates an
//! entity (`m_type` 0 to 3), with its children when it is recursive. A triggered timeline does
//! its `OnTriggerAction`, an activated one plays when it has `RunOnActivate`; a delayed event
//! sends its own event later. A timeline that plays activates the entities its activate clips
//! name. `FUN_145c5ed50` and `FUN_145c62f30`: only a timeline the server controls sends its
//! state.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nw_content::dungeon_gates::GateTimeline;

use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::level_script::{
    ClipAction, SliceScript, TIMELINE_ASSET_NAME, TimelineClip, TimelineLayer, asset,
    timeline_asset_layers,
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
    })
}

/// The events of the list `name` of `part`.
pub(crate) fn events(part: &SlicePart<'_>, name: &str) -> Vec<Event> {
    let list = part.field(name).into_iter();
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

    /// The timelines of `script` with their lengths ([`SliceScript::timelines`]).
    pub(crate) fn timelines(
        &mut self,
        script: &SliceScript,
    ) -> Result<Vec<GateTimeline>, DungeonScriptsBuildError> {
        for asset in script.timeline_assets() {
            self.length(&asset.path)?;
        }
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

    /// Everything that happens as the slice loads: its active entities come on.
    pub(crate) fn loads(&self) -> Vec<Timed> {
        let roots = self
            .entities
            .iter()
            .filter(|(_, entity)| entity.active && entity.parent.is_none());
        roots
            .flat_map(|(id, _)| {
                self.happens(Event {
                    entity: *id,
                    kind: ACTIVATE,
                    recursive: true,
                })
            })
            .collect()
    }

    /// Everything `event` does.
    pub(crate) fn happens(&self, event: Event) -> Vec<Timed> {
        self.causes(event, 0.0, &BTreeSet::new())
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

    /// What the delayed event `part` does once it starts to count, `at_s` after the first event.
    fn counts(&self, part: &SlicePart<'_>, at_s: f32, done: &BTreeSet<(u64, u32)>) -> Vec<Timed> {
        let delay_s = part.float("m_timeDelaySeconds").unwrap_or_default();
        let ends_s = at_s + delay_s;
        let mut all = Vec::new();
        if let Some(component) = part.number("m_replicationIndex").map(u64::from) {
            all.push((Happening::DelayStarts { component, delay_s }, at_s));
            all.push((Happening::DelayEnds { component }, ends_s));
        }
        if let Some(next) = part.field("m_eventData").and_then(event) {
            all.extend(self.causes(next, ends_s, done));
        }
        all
    }

    /// What `event` does, `at_s` after its first cause.
    fn causes(&self, event: Event, at_s: f32, done: &BTreeSet<(u64, u32)>) -> Vec<Timed> {
        let mut all = Vec::new();
        let Some(entity) = self.entities.get(&event.entity) else {
            return all;
        };
        if done.contains(&(event.entity, event.kind)) || done.len() >= MOST_CAUSES {
            return all;
        }
        let mut done = done.clone();
        done.insert((event.entity, event.kind));
        let Event {
            entity: id,
            kind,
            recursive,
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
                    for (entity, clip_s) in self.activates(part) {
                        let next = Event {
                            entity,
                            kind: ACTIVATE,
                            recursive: true,
                        };
                        all.extend(self.causes(next, at_s + clip_s, &done));
                    }
                }
            } else if part.class == DELAYED_EVENT
                && (kind == TRIGGER && part.flag("m_startDelayOnTrigger")
                    || kind == ACTIVATE && part.flag("m_startDelayOnInit"))
            {
                all.extend(self.counts(part, at_s, &done));
            } else if kind == TRIGGER {
                // The parts that pass a trigger on: an event list, a proxy.
                for next in events(part, "m_events") {
                    all.extend(self.causes(next, at_s, &done));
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
                all.extend(self.causes(next, at_s, &done));
            }
        }
        all
    }

    /// The entities the activate clips of `part`, a timeline component, switch on, and when.
    fn activates(&self, part: &SlicePart<'_>) -> Vec<(u64, f32)> {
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
                    let on = |clip: &&TimelineClip| clip.action == ClipAction::Activate;
                    layer
                        .clips
                        .iter()
                        .filter(on)
                        .map(|clip| (*entity, clip.start_s))
                })
            })
            .collect()
    }
}
