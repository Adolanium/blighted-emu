// SPDX-License-Identifier: AGPL-3.0-or-later
//! When the body of a creature goes ([`BodyTimes`]), from its slice's own events.
//!
//! **Observed** (build 25810808, slice fields): a slice removes itself when its `DestroyGDE` entity
//! gets a trigger. The vitals component names an event for the death (`m_onDeathEvent`,
//! `FUN_1468f81b0`) and one for a mob at death's door (`m_onDeathsDoorEvent`). A structure that
//! players build ([`BUILDABLE`]) names events for its ruin instead (`m_ruinStates`, a list for each
//! kind of damage).
//!
//! Inferred from the retail bodies that went at these times: the first of the three that gets to
//! the `DestroyGDE` entity gives the time. For a slice whose death no retail session shows, the
//! same fields are the only proof.
//!
//! A slice whose events do not get there has no time of its own ([`BodyRule`]).

use std::time::Duration;

use nw_content::measured::{DEFAULT_CORPSE_MS, MeasuredBody, measured_body};
use nw_world::level_script::CREATURE_VITALS_TYPE;
use nw_world::slice_components::SlicePart;

use crate::gatherable_states::{STATE_EVENTS, class_head};
use crate::slice_events::{Event, EventSlice, event, events_of, field};
use crate::slice_states::ComponentClass;

/// `{359F8468-0483-46EE-B1D4-BEB75C1048FD}`: the part of a structure that players build, with its
/// states and their events.
const BUILDABLE: ComponentClass = [
    0x35, 0x9f, 0x84, 0x68, 0x04, 0x83, 0x46, 0xee, 0xb1, 0xd4, 0xbe, 0xb7, 0x5c, 0x10, 0x48, 0xfd,
];
/// The entity of a gatherable's state ([`STATE_EVENTS`]) after its gather.
const DEPLETED_STATE: &str = "Depleted";

/// What says when a body goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum BodyRule {
    /// The events of its slice.
    Slice,
    /// The measured numbers ([`nw_content::measured::MEASURED_BODIES`]).
    Measured,
    /// Nothing removes a structure that players build: it stays. Observed for 19 of them (gates,
    /// wards, turrets, horns, a command post and a dropper): players healed the dead structure, or
    /// it came back dead 30 s or more later. Inferred for the others.
    Structure,
    /// Nothing: the default ([`DEFAULT_CORPSE_MS`], Inferred).
    #[default]
    Default,
}

/// When the body of a creature slice goes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct BodyTimes {
    pub(crate) rule: BodyRule,
    /// After the death, s; `None` for a body that stays.
    death_s: Option<f32>,
    /// After it is skinned, s; `None` for one nobody can skin.
    pub(crate) skinned_s: Option<f32>,
}

impl BodyTimes {
    /// The times of the slice `slice` at `path`.
    pub(crate) fn of(path: &str, slice: &EventSlice<'_>) -> Self {
        let (rule, death_s) = if let Some(death_s) = death_s(slice) {
            (BodyRule::Slice, Some(death_s))
        } else if let Some(body) = measured_body(&path.to_lowercase()) {
            let goes_s = match body {
                MeasuredBody::Stays => None,
                MeasuredBody::Goes(ms) => Some(seconds(ms)),
            };
            (BodyRule::Measured, goes_s)
        } else if parts_of(slice, BUILDABLE).next().is_some() {
            (BodyRule::Structure, None)
        } else {
            (BodyRule::Default, Some(seconds(DEFAULT_CORPSE_MS)))
        };
        let skinned: Vec<Event> = parts(slice)
            .filter(|part| part.entity == DEPLETED_STATE)
            .filter(|part| class_head(&part.class) == STATE_EVENTS)
            .filter_map(|part| part.field("m_onStateEnterEvent").and_then(event))
            .collect();
        Self {
            rule,
            death_s,
            skinned_s: slice.removal_s(&skinned),
        }
    }

    /// How long the body of a prefab stands after its death, s. An `object` does not die on the
    /// server, so it has no time but its slice's.
    pub(crate) fn after_death_s(&self, object: bool) -> Option<f32> {
        self.death_s
            .filter(|_| !object || self.rule == BodyRule::Slice)
    }
}

/// The parts of `slice`.
fn parts<'s, 'a>(slice: &'s EventSlice<'a>) -> impl Iterator<Item = &'s SlicePart<'a>> {
    slice.entities.values().flat_map(|entity| &entity.parts)
}

/// The parts of class `class` of `slice`.
fn parts_of<'s, 'a>(
    slice: &'s EventSlice<'a>,
    class: ComponentClass,
) -> impl Iterator<Item = &'s SlicePart<'a>> {
    parts(slice).filter(move |part| part.class == class)
}

/// How long after its death the creature `slice` removes itself, s.
fn death_s(slice: &EventSlice<'_>) -> Option<f32> {
    let of_vitals = |name: &str| -> Vec<Event> {
        parts_of(slice, CREATURE_VITALS_TYPE)
            .filter_map(|part| part.field(name).and_then(event))
            .collect()
    };
    let ruin = || -> Vec<Event> {
        parts_of(slice, BUILDABLE)
            .filter_map(|part| part.field("m_ruinStates"))
            .flat_map(|states| &states.children)
            .flat_map(|state| events_of(field(state, "m_events")))
            .collect()
    };
    slice
        .removal_s(&of_vitals("m_onDeathEvent"))
        .or_else(|| slice.removal_s(&of_vitals("m_onDeathsDoorEvent")))
        .or_else(|| slice.removal_s(&ruin()))
}

fn seconds(ms: u64) -> f32 {
    Duration::from_millis(ms).as_secs_f32()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use nw_formats::objectstream::{Element, lowercase_crc32};
    use nw_world::level_script::{
        ClipAction, DESTROY_GDE_TYPE, LAYER_ASSIGNMENTS_NAME, LAYER_ID_NAME, TimelineClip,
        TimelineLayer, slice_script,
    };

    use super::*;
    use crate::ai_data::tests::asset_value;
    use crate::slice_events::tests::{DELAY_S, delay, triggers};
    use crate::slice_states::TIMELINE;
    use crate::slice_states::tests::{component, element, slice_of};

    /// `{EA210BD0-1072-C3D6-25F0-82BBBECB0BFB}`.
    const EVENT_LIST: ComponentClass = [
        0xea, 0x21, 0x0b, 0xd0, 0x10, 0x72, 0xc3, 0xd6, 0x25, 0xf0, 0x82, 0xbb, 0xbe, 0xcb, 0x0b,
        0xfb,
    ];
    const PATH: &str = "slices/made_up.dynamicslice";
    const MAIN: u64 = 1;
    const DYING: u64 = 2;
    const WAITS: u64 = 3;
    const REMOVES: u64 = 4;
    const LAYER: [u8; 16] = [9; 16];
    const CLIP_S: f32 = 1.5;
    const TIMELINE_PATH: &str = "timelines/made_up.timeline";

    type Entity = (u64, bool, Vec<Element>);

    /// The entities that wait and then remove their slice.
    fn removal() -> [Entity; 2] {
        [
            (
                WAITS,
                true,
                vec![delay(3, "m_startDelayOnTrigger", Some(REMOVES))],
            ),
            (REMOVES, true, vec![component(DESTROY_GDE_TYPE, 0, vec![])]),
        ]
    }

    /// A slice whose main entity has the part `main`, and the entity [`DYING`] the part `dying`.
    fn times(path: &str, main: Element, dying: Option<Element>) -> BodyTimes {
        let mut entities = vec![(MAIN, true, vec![main])];
        entities.extend(dying.map(|part| (DYING, true, vec![part])));
        entities.extend(removal());
        let root = slice_of(entities);
        let script = slice_script(&root).expect("script");
        let layers = HashMap::from([(
            TIMELINE_PATH.to_owned(),
            vec![TimelineLayer {
                id: LAYER,
                clips: vec![TimelineClip {
                    start_s: CLIP_S,
                    end_s: CLIP_S,
                    action: ClipAction::Trigger { to_children: false },
                }],
            }],
        )]);
        BodyTimes::of(path, &EventSlice::new(&root, &script, &layers))
    }

    fn vitals(event: &str, entity: u64) -> Element {
        component(CREATURE_VITALS_TYPE, 1, vec![triggers(event, entity)])
    }

    /// A structure whose states `name` trigger `entity`.
    fn structure(name: &str, entity: u64) -> Element {
        let events = element("m_events", &[], vec![triggers("element", entity)]);
        let state = element("element", &[], vec![events]);
        component(BUILDABLE, 1, vec![element(name, &[], vec![state])])
    }

    /// The name of the first entity under `element`.
    fn first_name(element: &mut Element) -> Option<&mut Vec<u8>> {
        if element.name_crc == Some(lowercase_crc32("Name")) {
            return Some(&mut element.value);
        }
        element.children.iter_mut().find_map(first_name)
    }

    fn after(times: BodyTimes) -> (BodyRule, Option<f32>) {
        (times.rule, times.after_death_s(false))
    }

    const FROM_SLICE: (BodyRule, Option<f32>) = (BodyRule::Slice, Some(DELAY_S));

    #[test]
    fn a_death_sends_the_events_of_a_list() {
        let list = element("m_events", &[], vec![triggers("element", WAITS)]);
        let list = component(EVENT_LIST, 0, vec![list]);
        let times = times(PATH, vitals("m_onDeathEvent", DYING), Some(list));
        assert_eq!(after(times), FROM_SLICE);
    }

    #[test]
    fn a_death_plays_a_timeline_that_triggers_the_removal() {
        let layer = element(
            "element",
            &[],
            vec![
                Element::with_value(LAYER_ID_NAME, LAYER.to_vec()),
                element(
                    "entityID",
                    &[],
                    vec![element("id", &REMOVES.to_be_bytes(), vec![])],
                ),
            ],
        );
        let timeline = element(
            "element",
            &[],
            vec![
                asset_value("TimelineAsset", [1; 16], TIMELINE_PATH),
                element("OnTriggerAction", &1_u32.to_be_bytes(), vec![]),
                Element::with_children(LAYER_ASSIGNMENTS_NAME, vec![layer]),
            ],
        );
        let timelines = element("m_timelines", &[], vec![timeline]);
        let part = component(TIMELINE, 2, vec![timelines]);
        let times = times(PATH, vitals("m_onDeathEvent", DYING), Some(part));
        assert_eq!(after(times), (BodyRule::Slice, Some(CLIP_S)));
    }

    #[test]
    fn a_body_goes_by_its_death_s_door_event() {
        let times = times(PATH, vitals("m_onDeathsDoorEvent", WAITS), None);
        assert_eq!(after(times), FROM_SLICE);
    }

    #[test]
    fn a_ruin_goes_and_a_structure_not_built_yet_stays() {
        let ruin = times(PATH, structure("m_ruinStates", WAITS), None);
        assert_eq!(after(ruin), FROM_SLICE);
        for state in ["m_foundationStates", "m_placingStates"] {
            let stays = times(PATH, structure(state, WAITS), None);
            assert_eq!(after(stays), (BodyRule::Structure, None), "{state}");
        }
    }

    #[test]
    fn a_creature_whose_slice_says_nothing_goes_after_the_default() {
        let nothing = |path| times(path, vitals("m_onDeathEvent", DYING), None);
        let default_s = seconds(DEFAULT_CORPSE_MS);
        assert_eq!(after(nothing(PATH)), (BodyRule::Default, Some(default_s)));
        assert_eq!(nothing(PATH).after_death_s(true), None, "an object");
        let stays = "slices/characters/torso_boss.dynamicslice";
        assert_eq!(after(nothing(stays)), (BodyRule::Measured, None));
    }

    #[test]
    fn a_skinned_body_goes_by_its_depleted_state() {
        let mut state = [0; 16];
        state[..4].copy_from_slice(&STATE_EVENTS.to_be_bytes());
        let part = component(state, 0, vec![triggers("m_onStateEnterEvent", WAITS)]);
        let mut entities = vec![(DYING, true, vec![part])];
        entities.extend(removal());
        let mut root = slice_of(entities);
        *first_name(&mut root).expect("a name") = DEPLETED_STATE.as_bytes().to_vec();
        let script = slice_script(&root).expect("script");
        let times = BodyTimes::of(PATH, &EventSlice::new(&root, &script, &HashMap::new()));
        assert_eq!(times.skinned_s, Some(DELAY_S));
    }
}
