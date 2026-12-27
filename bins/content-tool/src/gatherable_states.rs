// SPDX-License-Identifier: AGPL-3.0-or-later
//! The gatherable parts of a gate slice ([`gate_parts`]): the state each has first, and which of
//! the slice's timelines start when its state changes or a player starts to use it.
//!
//! **Observed** (build 25810808, C text of the named functions):
//!
//! - `FUN_143372f70`: a part whose slice has a state entity named `Locked` is `Locked` (128)
//!   first, else `Healthy` (4), unless a script sets another state. That the server does the
//!   same is Inferred.
//! - `FUN_143376470`: a state entity is a child named after its state ([`STATE_WORDS`]). Its
//!   state component holds an event for the way in and one for the way out, and lists of events
//!   for the ways from or to the states of a mask.
//! - `FUN_14336a480`: a change runs the way out of the old state (`FUN_143375890`), then the way
//!   into the new one (`FUN_143375680`).
//! - What an event starts: [`crate::slice_events`].

use std::collections::{BTreeMap, HashMap};

use nw_content::dungeon_gates::{
    GateBox, GateBreak, GatePart, GateTrigger, StatePlay, StateStop, UsePlay,
};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::{DEPLETED_GATHERABLE, HEALTHY_GATHERABLE, LOCKED_GATHERABLE};
use nw_world::level_script::{
    AI_DAMAGEABLE_STRUCTURE_FILTER, CREATURE_VITALS_TYPE, GAME_RIGID_BODY_TYPE, SliceScript,
    TimelineLayer, Transform,
};
use nw_world::prefab_slices::GATHERABLE_CONTROLLER;
use nw_world::slice_components::SlicePart;
use nw_world::travel_slices::descendants;

use crate::dungeon_scripts::position_of;
use crate::slice_events::{
    Event, EventSlice, Timed, TimelineStart, event, field, number, timelines_in,
};
use crate::structure_boxes::structure_boxes;

/// The component of a state entity.
pub(crate) const STATE_EVENTS: u32 = 0xFBC2_6126;
/// The name of each state's entity, lower case.
const STATE_WORDS: [(&str, u8); 3] = [
    ("healthy", HEALTHY_GATHERABLE),
    ("depleted", DEPLETED_GATHERABLE),
    ("locked", LOCKED_GATHERABLE),
];
/// A timeline that starts, and when.
type Start = (TimelineStart, f32);

/// The first bytes of a class id, as the slices' readers name it.
pub(crate) fn class_head(class: &[u8]) -> u32 {
    class
        .first_chunk()
        .map_or(0, |head| u32::from_be_bytes(*head))
}

/// The events that a part with the state entities `states` sends when it goes `from` > `to`.
pub(crate) fn way_events(states: &[(u8, &Element)], from: u8, to: u8) -> Vec<Event> {
    let ways = [
        (
            from,
            to,
            "m_onStateExitEvent",
            "m_onStateExitTransitionEvents",
        ),
        (
            to,
            from,
            "m_onStateEnterEvent",
            "m_onStateEnterTransitionEvents",
        ),
    ];
    let mut sent = Vec::new();
    for (state, other, always, of_mask) in ways {
        for (_, component) in states.iter().filter(|(word, _)| *word == state) {
            let own = descendants(component);
            let find = |name: &str| {
                let crc = lowercase_crc32(name);
                own.iter()
                    .copied()
                    .find(|child| child.name_crc == Some(crc))
            };
            let masked = find(of_mask)
                .into_iter()
                .flat_map(|list| &list.children)
                .filter(|way| number(way, "m_transitioningState") & u32::from(other) != 0)
                .filter_map(|way| field(way, "m_events"))
                .flat_map(|list| &list.children);
            sent.extend(find(always).into_iter().chain(masked).filter_map(event));
        }
    }
    sent
}

/// every change of state of a part: from and to
fn state_ways() -> impl Iterator<Item = (u8, u8)> + Clone {
    STATE_WORDS
        .iter()
        .flat_map(|(_, from)| STATE_WORDS.iter().map(move |(_, to)| (*from, *to)))
        .filter(|(from, to)| from != to)
}

/// what each change of state of the one gatherable part of `slice` does: from, to, and what
/// happens; nothing for a slice with no part or more than one
pub(crate) fn state_changes(slice: &EventSlice<'_>) -> Vec<(u8, u8, Vec<Timed>)> {
    let parts = slice.entities.values().flat_map(|entity| &entity.parts);
    let gatherables = parts.filter(|part| part.class == GATHERABLE_CONTROLLER);
    if gatherables.count() != 1 {
        return Vec::new();
    }
    let states = gatherable_states(slice, |_| true);
    state_ways()
        .map(|(from, to)| {
            let events = way_events(&states, from, to).into_iter();
            (
                from,
                to,
                events.flat_map(|event| slice.happens(event)).collect(),
            )
        })
        .collect()
}

/// The timelines of `slice` that start when a part with the state entities `states` goes `from` >
/// `to`.
fn state_plays(
    slice: &EventSlice<'_>,
    states: &[(u8, &Element)],
    from: u8,
    to: u8,
) -> Vec<StatePlay> {
    let events = way_events(states, from, to).into_iter();
    first_of_each(events.flat_map(|event| slice.timelines(event)))
        .map(|(start, delay_s)| StatePlay {
            from,
            to,
            component: start.component,
            delay_s,
            every_s: start.every_s,
            resumes: start.resumes,
        })
        .collect()
}

/// The looped timelines of `slice` that stop at the same change.
fn state_stops(
    slice: &EventSlice<'_>,
    states: &[(u8, &Element)],
    from: u8,
    to: u8,
) -> Vec<StateStop> {
    let events = way_events(states, from, to).into_iter();
    events
        .flat_map(|event| slice.stops(event))
        .map(|(component, at, delay_s)| StateStop {
            from,
            to,
            component,
            delay_s,
            at,
        })
        .collect()
}

/// The first start of each timeline.
fn first_of_each(starts: impl IntoIterator<Item = Start>) -> impl Iterator<Item = Start> {
    let mut first: BTreeMap<u64, Start> = BTreeMap::new();
    for start in starts {
        let held = first.entry(start.0.component).or_insert(start);
        if start.1 < held.1 {
            *held = start;
        }
    }
    first.into_values()
}

/// How the players destroy the slice `root`, read as `script`: it has vitals, their death sends
/// an event, and no body of it takes the hits of creatures alone; `layers` and `placed` as for
/// [`gate_parts`].
pub(crate) fn gate_break<'a>(
    root: &'a Element,
    script: &'a SliceScript,
    layers: &'a HashMap<String, Vec<TimelineLayer>>,
    placed: &Transform,
) -> Option<GateBreak> {
    let slice = EventSlice::new(root, script, layers);
    // The configuration beside the body's own fields, not that of its server facet.
    let filter = |part: &SlicePart<'a>| {
        let config = part.element.child(lowercase_crc32("m_configuration"))?;
        field(config, "m_strFilter")?.as_string().ok()
    };
    let mut parts = slice.entities.values().flat_map(|entity| &entity.parts);
    if parts.any(|part| {
        part.class == GAME_RIGID_BODY_TYPE && filter(part) == Some(AI_DAMAGEABLE_STRUCTURE_FILTER)
    }) {
        return None;
    }
    let vitals = slice
        .entities
        .values()
        .flat_map(|entity| &entity.parts)
        .find(|part| part.class == CREATURE_VITALS_TYPE)?;
    let death = vitals
        .field("m_onDeathEvent")
        .and_then(event)
        .filter(|death| slice.entities.contains_key(&death.entity))?;
    let starts = slice.timelines(death);
    let (boxes, _) = structure_boxes(script, "", placed, None);
    Some(GateBreak {
        hit_box: boxes.first().map(|found| GateBox {
            centre: found.centre,
            half_extents: found.half_extents,
            yaw_deg: found.yaw_deg,
        }),
        component: u64::from(vitals.number("m_replicationIndex")?),
        vitals: script.creature_vitals()?.to_owned(),
        plays: use_plays(starts),
    })
}

/// the named triggers of the slice `root`, read as `script`, that start a timeline the server
/// controls; `layers` as for [`gate_parts`]
pub(crate) fn gate_triggers(
    root: &Element,
    script: &SliceScript,
    layers: &HashMap<String, Vec<TimelineLayer>>,
) -> Vec<GateTrigger> {
    let slice = EventSlice::new(root, script, layers);
    slice
        .named_triggers()
        .into_iter()
        .map(|(name, happens)| GateTrigger {
            name,
            plays: use_plays(timelines_in(happens)),
        })
        .filter(|trigger| !trigger.plays.is_empty())
        .collect()
}

/// The first start of each timeline of `starts`, after the start of a use, a death or a trigger.
fn use_plays(starts: Vec<Start>) -> Vec<UsePlay> {
    first_of_each(starts)
        .map(|(start, delay_s)| UsePlay {
            component: start.component,
            delay_s,
        })
        .collect()
}

/// The state events of `slice` with the gatherable state each stands for, of the entities that
/// `owned` picks.
pub(crate) fn gatherable_states<'a>(
    slice: &'a EventSlice<'a>,
    owned: impl Fn(&u64) -> bool,
) -> Vec<(u8, &'a Element)> {
    slice
        .entities
        .iter()
        .filter(|(id, _)| owned(id))
        .flat_map(|(_, entity)| entity.parts.iter().map(move |held| (entity, held)))
        .filter(|(_, held)| class_head(&held.class) == STATE_EVENTS)
        .filter_map(|(entity, held)| {
            let name = entity.name.to_lowercase();
            let (_, state) = STATE_WORDS.iter().find(|(word, _)| *word == name)?;
            Some((*state, held.element))
        })
        .collect()
}

/// The gatherable parts of the slice `root`, read as `script`, in entity order; `layers` holds
/// the layers of its timelines' assets by pak path. The slice stands at `placed`.
pub(crate) fn gate_parts(
    root: &Element,
    script: &SliceScript,
    layers: &HashMap<String, Vec<TimelineLayer>>,
    placed: &Transform,
) -> Vec<GatePart> {
    let slice = EventSlice::new(root, script, layers);
    let gatherables: Vec<&SlicePart<'_>> = slice
        .entities
        .values()
        .flat_map(|entity| &entity.parts)
        .filter(|part| part.class == GATHERABLE_CONTROLLER)
        .collect();
    let alone = gatherables.len() == 1;
    gatherables
        .iter()
        .filter_map(|part| {
            let component = u64::from(part.number("m_replicationIndex")?);
            let own = slice.under(part.entity_id);
            let states = gatherable_states(&slice, |id| alone || own.contains(id));
            let locked = states.iter().any(|(state, _)| *state == LOCKED_GATHERABLE);
            let plays = state_ways()
                .flat_map(|(from, to)| state_plays(&slice, &states, from, to))
                .collect();
            let stops = state_ways()
                .flat_map(|(from, to)| state_stops(&slice, &states, from, to))
                .collect();
            let use_starts = part
                .field("m_gatheringStartEvent")
                .and_then(event)
                .map(|start| slice.timelines(start))
                .unwrap_or_default();
            let entity = script.entity(part.entity_id);
            Some(GatePart {
                name: part.entity.to_owned(),
                position: position_of(&placed.then(&script.placement_of(part.entity_id))),
                component,
                gatherable: entity.and_then(|entity| entity.gatherable.clone()),
                first: if locked {
                    LOCKED_GATHERABLE
                } else {
                    HEALTHY_GATHERABLE
                },
                plays,
                stops,
                use_plays: use_plays(use_starts),
                plate_radius_m: part
                    .flag("m_isProximityGatherable")
                    .then(|| entity.and_then(|entity| entity.detection_radius_m))
                    .flatten(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use nw_world::level_script::ScriptEntity;
    use nw_world::travel_slices::ENTITY;

    use super::*;

    use nw_world::prefab_slices::DELAYED_EVENT;

    use crate::slice_events::TRIGGER;
    use crate::slice_states::tests::{component, element};
    use crate::slice_states::{ENVIRONMENT_SERVER_CONTROLLED, ENVIRONMENT_SERVER_STRICT, TIMELINE};

    const MAIN: u64 = 1;
    const HEALTHY_ID: u64 = 2;
    const DEPLETED_ID: u64 = 3;
    const LOCKED_ID: u64 = 4;
    const OPEN_ID: u64 = 5;
    const CLOSE_ID: u64 = 6;
    const PRESS_ID: u64 = 7;
    const DELAY_ID: u64 = 8;
    const GATHERABLE_INDEX: u32 = 2;
    const OPEN_INDEX: u32 = 3;
    const CLOSE_INDEX: u32 = 4;
    const PRESS_INDEX: u32 = 5;
    const LOOK_INDEX: u32 = 6;
    const DELAY_S: f32 = 1.5;
    const RADIUS_M: f32 = 3.0;
    const KIND: &str = "PressurePlate_Test";
    /// The environment of a timeline the server does not send.
    const CLIENT_ONLY: u32 = 0;
    const PLAY: u32 = 1;

    fn leaf(name: &str, value: &[u8]) -> Element {
        element(name, value, Vec::new())
    }

    fn to_entity(name: &str, id: u64) -> Element {
        element(name, &[], vec![leaf("id", &id.to_be_bytes())])
    }

    fn sends(name: &str, id: u64, kind: u32) -> Element {
        element(
            name,
            &[],
            vec![
                to_entity("m_entityRef", id),
                leaf("m_type", &kind.to_be_bytes()),
            ],
        )
    }

    fn state_events(fields: Vec<Element>) -> Element {
        let mut class = [0; 16];
        class[..4].copy_from_slice(&STATE_EVENTS.to_be_bytes());
        Element {
            type_id: class,
            ..element("element", &[], fields)
        }
    }

    fn timeline(index: u32, environment: u32) -> Element {
        let one = element(
            "element",
            &[],
            vec![
                leaf("OnTriggerAction", &PLAY.to_be_bytes()),
                leaf("Environment", &environment.to_be_bytes()),
            ],
        );
        component(
            TIMELINE,
            index,
            vec![element("m_timelines", &[], vec![one])],
        )
    }

    fn entity(id: u64, name: &str, mut components: Vec<Element>) -> Element {
        if id != MAIN {
            components.push(element("element", &[], vec![to_entity("m_parentId", MAIN)]));
        }
        Element {
            type_id: ENTITY,
            ..element(
                "element",
                &[],
                vec![
                    to_entity("Id", id),
                    leaf("Name", name.as_bytes()),
                    leaf("IsRuntimeActive", &[1]),
                    element("Components", &[], components),
                ],
            )
        }
    }

    /// A plate with a `Healthy` and a `Depleted` state entity, more entities `more`, and the
    /// timelines its states and its use start.
    fn plate(more: Vec<Element>) -> Vec<GatePart> {
        let gatherable = component(
            GATHERABLE_CONTROLLER,
            GATHERABLE_INDEX,
            vec![
                leaf("m_isProximityGatherable", &[1]),
                sends("m_gatheringStartEvent", PRESS_ID, TRIGGER),
            ],
        );
        // The way out of `Depleted` is only for a change to `Healthy`, and comes late.
        let to_healthy = element(
            "element",
            &[],
            vec![
                leaf(
                    "m_transitioningState",
                    &u32::from(HEALTHY_GATHERABLE).to_be_bytes(),
                ),
                element("m_events", &[], vec![sends("element", DELAY_ID, TRIGGER)]),
            ],
        );
        let delayed = component(
            DELAYED_EVENT,
            LOOK_INDEX + 1,
            vec![
                leaf("m_startDelayOnTrigger", &[1]),
                leaf("m_timeDelaySeconds", &DELAY_S.to_be_bytes()),
                sends("m_eventData", CLOSE_ID, TRIGGER),
            ],
        );
        let mut entities = vec![
            entity(MAIN, "Plate", vec![gatherable]),
            entity(HEALTHY_ID, "Healthy", vec![state_events(Vec::new())]),
            entity(
                DEPLETED_ID,
                "Depleted",
                vec![state_events(vec![
                    sends("m_onStateEnterEvent", OPEN_ID, TRIGGER),
                    element("m_onStateExitTransitionEvents", &[], vec![to_healthy]),
                ])],
            ),
            entity(
                OPEN_ID,
                "Open",
                vec![
                    timeline(OPEN_INDEX, ENVIRONMENT_SERVER_CONTROLLED),
                    timeline(LOOK_INDEX, CLIENT_ONLY),
                ],
            ),
            entity(
                CLOSE_ID,
                "Close",
                vec![timeline(CLOSE_INDEX, ENVIRONMENT_SERVER_CONTROLLED)],
            ),
            entity(
                PRESS_ID,
                "Press",
                vec![timeline(PRESS_INDEX, ENVIRONMENT_SERVER_STRICT)],
            ),
            entity(DELAY_ID, "Later", vec![delayed]),
        ];
        entities.extend(more);
        let root = element("", &[], entities);
        let script = SliceScript {
            entities: vec![ScriptEntity {
                id: MAIN,
                gatherable: Some(KIND.to_owned()),
                detection_radius_m: Some(RADIUS_M),
                ..ScriptEntity::default()
            }],
        };
        gate_parts(&root, &script, &HashMap::new(), &Transform::default())
    }

    #[test]
    fn a_plate_has_its_state_and_use_timelines() {
        let parts = plate(Vec::new());
        let [part] = parts.as_slice() else {
            panic!("one part: {parts:?}");
        };
        assert_eq!(part.component, u64::from(GATHERABLE_INDEX));
        assert_eq!(part.gatherable.as_deref(), Some(KIND));
        assert_eq!(part.first, HEALTHY_GATHERABLE);
        assert_eq!(part.plate_radius_m, Some(RADIUS_M));
        let play = |from, to, component: u32, delay_s| StatePlay {
            from,
            to,
            component: u64::from(component),
            delay_s,
            every_s: None,
            resumes: false,
        };
        let plays: Vec<StatePlay> = part
            .plays
            .iter()
            .filter(|play| play.from != LOCKED_GATHERABLE)
            .copied()
            .collect();
        assert_eq!(
            plays,
            [
                play(HEALTHY_GATHERABLE, DEPLETED_GATHERABLE, OPEN_INDEX, 0.0),
                play(
                    DEPLETED_GATHERABLE,
                    HEALTHY_GATHERABLE,
                    CLOSE_INDEX,
                    DELAY_S
                ),
            ],
            "no timeline of the looks only"
        );
        assert_eq!(
            part.use_plays,
            [UsePlay {
                component: u64::from(PRESS_INDEX),
                delay_s: 0.0
            }]
        );
    }

    #[test]
    fn a_part_with_a_locked_state_is_locked_first() {
        let locked = entity(LOCKED_ID, "Locked", vec![state_events(Vec::new())]);
        assert_eq!(plate(vec![locked])[0].first, LOCKED_GATHERABLE);
    }

    /// A slice with vitals whose death starts a timeline, and a body with collision filter
    /// `filter`; its body's server facet has a configuration of its own.
    fn breakable(filter: &str) -> Option<GateBreak> {
        const VITALS_INDEX: u32 = 9;
        const VITALS: &str = "Test_Ice";
        let config = |fields: Vec<Element>| element("m_configuration", &[], fields);
        let facet = element("m_serverFacetPtr", &[], vec![config(Vec::new())]);
        let body = Element {
            type_id: GAME_RIGID_BODY_TYPE,
            ..element(
                "element",
                &[],
                vec![facet, config(vec![leaf("m_strFilter", filter.as_bytes())])],
            )
        };
        let vitals = component(
            CREATURE_VITALS_TYPE,
            VITALS_INDEX,
            vec![sends("m_onDeathEvent", OPEN_ID, TRIGGER)],
        );
        let open = timeline(OPEN_INDEX, ENVIRONMENT_SERVER_CONTROLLED);
        let root = element(
            "",
            &[],
            vec![
                entity(MAIN, "Ice", vec![vitals, body]),
                entity(OPEN_ID, "Break", vec![open]),
            ],
        );
        let script = SliceScript {
            entities: vec![ScriptEntity {
                id: MAIN,
                creature_vitals: Some(VITALS.to_owned()),
                ..ScriptEntity::default()
            }],
        };
        let found = gate_break(&root, &script, &HashMap::new(), &Transform::default())?;
        assert_eq!(found.vitals, VITALS);
        assert_eq!(found.component, u64::from(VITALS_INDEX));
        Some(found)
    }

    #[test]
    fn the_death_of_a_breakable_slice_starts_its_timeline() {
        let found = breakable("Structure").expect("the players break it");
        assert_eq!(
            found.plays,
            [UsePlay {
                component: u64::from(OPEN_INDEX),
                delay_s: 0.0
            }]
        );
    }

    #[test]
    fn a_body_for_the_hits_of_creatures_is_none_the_players_break() {
        assert_eq!(breakable(AI_DAMAGEABLE_STRUCTURE_FILTER), None);
    }
}
