// SPDX-License-Identifier: AGPL-3.0-or-later
//! The trigger areas the client reports: when the player walks into one, the client tells the
//! server so (560) by itself. The server then opens the tutorial's temple door, wakes its stag,
//! or starts a fight. The guide holds the areas of the level data.
//!
//! The client's component gets the event of its area, on the way in only, and passes on its own
//! facet target (`FUN_143072e30`; it has no `once` of its own, the area has). Events of the
//! area's slice turn it on and off as the player's achievements change. The bot names an area
//! that is off when it stands in it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{GuideArea, GuideStep, QuestGuide};
use nw_messages::entity_ids::{RAW_ID_LEN, facet_of_raw_id, phased_gde_ref};
use nw_messages::objectives::TaskWireState;

use crate::pick::requirement_met;
use crate::quest::{LevelGuides, record_of};
use crate::sends::ObjectRef;
use crate::world::World;

/// Whether an area is on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AreaState {
    on: bool,
    /// Whether the player met the condition of each of its switches at the last look.
    met: Vec<bool>,
}

impl AreaState {
    /// The state of `area` once the events of its load ran; `met` says whether a condition is met.
    fn loaded(area: &GuideArea, met: &dyn Fn(&str) -> bool) -> Self {
        let mut state = Self {
            on: !area.asleep,
            met: Vec::new(),
        };
        for switch in &area.switches {
            let is_met = met(&switch.needed);
            if is_met && switch.at_load {
                state.on = switch.on;
            }
            state.met.push(is_met);
        }
        state
    }

    /// Runs the switches of `area` whose condition changed.
    fn update(&mut self, area: &GuideArea, met: &dyn Fn(&str) -> bool) {
        for (switch, was_met) in area.switches.iter().zip(&mut self.met) {
            let is_met = met(&switch.needed);
            if is_met && !*was_met {
                self.on = switch.on;
            } else if !is_met && *was_met && switch.reversed {
                self.on = !switch.on;
            }
            *was_met = is_met;
        }
    }
}

/// The areas the bot is in and those it reported.
#[derive(Debug, Default)]
pub struct Areas {
    guides: Arc<LevelGuides>,
    /// The level the client loaded, and the number of its entry.
    loaded: Option<(&'static str, u32)>,
    /// The state of each area of the level, by facet target.
    states: BTreeMap<u64, AreaState>,
    /// The facet targets of the areas the bot is in.
    inside: BTreeSet<u64>,
    /// The facet targets of the areas that work only once and did.
    spent: BTreeSet<u64>,
    /// The facet targets of the areas the bot stood in while they were off.
    asleep: BTreeSet<u64>,
    lines: Vec<String>,
}

impl Areas {
    /// The areas of the levels of `guides`.
    pub fn new(guides: Arc<LevelGuides>) -> Self {
        Self {
            guides,
            ..Self::default()
        }
    }

    /// The areas the bot walked into since the last look, which it reports now.
    pub fn look(&mut self, world: &World, now_ms: u64) -> Vec<ObjectRef> {
        let loaded = world.level_folder().map(|level| (level, world.entries()));
        if self.loaded != loaded {
            self.loaded = loaded;
            self.states.clear();
            self.inside.clear();
            self.spent.clear();
            self.asleep.clear();
        }
        let (Some(guide), Some(place)) = (
            loaded.and_then(|(level, _)| self.guides.get(level)),
            world.own_place(),
        ) else {
            return Vec::new();
        };
        let has = |id: &str| has_achievement(guide, world, id);
        let met = |needed: &str| requirement_met(needed, &has);
        let here = [place.x, place.y, place.z()];
        let mut reports = Vec::new();
        for area in &guide.areas {
            let target = area.target();
            // The area works as it is stored before the events of its load run (Observed: 21
            // players came out of a done trial into its entrance, and each client reported it).
            let on = if let Some(state) = self.states.get_mut(&target) {
                state.update(area, &met);
                state.on
            } else {
                self.states.insert(target, AreaState::loaded(area, &met));
                !area.asleep
            };
            if !area.contains(here) {
                self.inside.remove(&target);
                continue;
            }
            if !on {
                self.inside.remove(&target);
                if self.asleep.insert(target) {
                    self.lines
                        .push(format!("area {:016x} not: it is off", area.id));
                }
                continue;
            }
            if !self.inside.insert(target) || self.spent.contains(&target) {
                continue;
            }
            if area.once {
                self.spent.insert(target);
            }
            let id = id_of(area, world);
            self.lines.push(format!(
                "area {:016x} at {now_ms} ms, ({:.1}, {:.1}, {:.1})",
                area.id, here[0], here[1], here[2]
            ));
            reports.push(ObjectRef {
                id,
                entity: facet_of_raw_id(&id),
                target,
            });
        }
        reports
    }

    /// The bot logs in again: the client loads the level anew.
    pub fn leave(&mut self) {
        self.loaded = None;
    }

    /// Each report so far, one line each.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }
}

/// Whether the player has achievement `id`. One that no server saves holds from the end of its
/// step on, also after the quest (Inferred: the client watches the task and the quest's own
/// achievement for it, `FUN_1443b6650`).
fn has_achievement(guide: &QuestGuide, world: &World, id: &str) -> bool {
    let saved = |id: &str| {
        guide
            .achievement(id)
            .is_some_and(|bit| world.has_achievement(bit))
    };
    let Some(step) = guide.unsaved.get(&id.to_lowercase()) else {
        return saved(id);
    };
    let quest_done = guide
        .objective(&step.objective)
        .and_then(|objective| objective.achievement.as_deref())
        .is_some_and(saved);
    quest_done || task_done(guide, world, step)
}

/// Whether the player's quest holds the task of `step` as done.
fn task_done(guide: &QuestGuide, world: &World, step: &GuideStep) -> bool {
    let task = lowercase_crc32(&step.task);
    record_of(guide, world, &step.objective).is_some_and(|record| {
        world.own_tasks().iter().any(|entry| {
            entry.instance == record.instance
                && entry.task == task
                && matches!(
                    entry.state,
                    TaskWireState::Complete | TaskWireState::CompleteActive
                )
        })
    })
}

/// The raw id of `area`: its card in view, or its level id in the phase of the level's instance.
fn id_of(area: &GuideArea, world: &World) -> [u8; RAW_ID_LEN] {
    world
        .card_of(area.id)
        .unwrap_or_else(|| phased_gde_ref(area.id, world.instance_phase()))
}

#[cfg(test)]
mod tests {
    use nw_formats::quest_guide::{AreaShape, AreaSwitch};
    use nw_messages::objectives::{ObjectiveRecord, TaskEntry};

    use super::*;

    const LEVEL: &str = "ftue_v2";
    const DOOR: u64 = 0xab80_2c01_7240_b307;
    const WAKE: &str = "FTUE_AncientRuins_Door";
    const WAKE_BIT: u32 = 11;
    /// The component of the temple door's area, as its slice stores it.
    const DOOR_COMPONENT: u64 = 0xa917_f2c4_0d3e_a2fa;
    /// The XOR of the ids of the slice's top entity and its `Trigger`.
    const DOOR_CHILD: u64 = 0xb << 32;
    const DOOR_TARGET: u64 = 0x5498_1ece_7f7f_5601;
    const PHASE: u64 = 0x79bb_231b_6ad2_7648;

    fn switch(on: bool) -> AreaSwitch {
        AreaSwitch {
            needed: WAKE.to_owned(),
            on,
            at_load: true,
            reversed: true,
        }
    }

    fn door() -> GuideArea {
        GuideArea {
            id: DOOR,
            child: DOOR_CHILD,
            component: DOOR_COMPONENT,
            place: [702.0, 378.0, 23.0],
            yaw: 0.0,
            shape: AreaShape::Sphere { radius: 11.0 },
            asleep: true,
            switches: vec![switch(true)],
            once: true,
        }
    }

    fn areas(area: GuideArea) -> Areas {
        let guide = QuestGuide {
            level: LEVEL.to_owned(),
            areas: vec![area],
            achievements: [(WAKE.to_lowercase(), WAKE_BIT)].into(),
            ..QuestGuide::default()
        };
        Areas::new(Arc::new([(LEVEL.to_owned(), Arc::new(guide))].into()))
    }

    fn at(east: f32, awake: bool) -> World {
        let bits: &[u32] = if awake { &[WAKE_BIT] } else { &[] };
        World::with_progress(1, bits).in_instance(LEVEL, PHASE, [east, 378.0, 23.0])
    }

    /// Our report of the temple door is the retail one (`newchar-linux-2026-09-12` 1792415247486
    /// ms).
    #[test]
    fn the_temple_door_is_reported_once_by_an_armed_bot() {
        let mut areas = areas(door());
        assert_eq!(areas.look(&at(720.0, true), 0), []);
        assert_eq!(
            areas.look(&at(712.0, false), 1),
            [],
            "it has no weapon on yet"
        );
        let retail = ObjectRef {
            id: 0x07b3_4072_012c_80ab_4876_d26a_1b23_bb79_u128.to_be_bytes(),
            entity: DOOR,
            target: DOOR_TARGET,
        };
        assert_eq!(areas.look(&at(712.0, true), 2), [retail]);
        assert_eq!(areas.look(&at(711.0, true), 3), []);
        assert_eq!(areas.look(&at(720.0, true), 4), []);
        assert_eq!(areas.look(&at(712.0, true), 5), [], "it works once");
        assert_eq!(areas.lines().len(), 2);
    }

    #[test]
    fn an_area_that_works_again_is_reported_at_each_entry() {
        let mut areas = areas(GuideArea {
            asleep: false,
            switches: Vec::new(),
            once: false,
            ..door()
        });
        assert_eq!(areas.look(&at(712.0, false), 0).len(), 1);
        assert_eq!(areas.look(&at(720.0, false), 1), []);
        assert_eq!(areas.look(&at(712.0, false), 2).len(), 1);
    }

    #[test]
    fn an_area_that_stays_off_is_named_and_not_reported() {
        let mut areas = areas(GuideArea {
            switches: Vec::new(),
            ..door()
        });
        assert_eq!(areas.look(&at(712.0, true), 0), []);
        assert_eq!(areas.look(&at(711.0, true), 1), []);
        assert_eq!(areas.lines().len(), 1);
    }

    /// As at the entrance of a solo trial, which closes when the trial is done.
    #[test]
    fn an_achievement_turns_an_area_off_and_its_loss_turns_it_on() {
        let mut areas = areas(GuideArea {
            asleep: false,
            switches: vec![switch(false)],
            once: false,
            ..door()
        });
        assert_eq!(areas.look(&at(712.0, false), 0).len(), 1);
        assert_eq!(areas.look(&at(712.0, true), 1), []);
        assert_eq!(areas.look(&at(712.0, false), 2).len(), 1);
    }

    /// The entrance of the Morgaine trial after the trial: the capture of 1790193356915 ms has no
    /// report.
    #[test]
    fn a_done_step_of_the_own_quest_counts_as_its_unsaved_achievement() {
        const TRIAL_DONE: &str = "*17_MSQ_Quest_18022_MorgaineTrialComplete";
        const QUEST: &str = "Quest_18022";
        const TASK: &str = "Quest_18022_Task_5";
        const INSTANCE: u64 = 5;
        let entrance = GuideArea {
            asleep: false,
            switches: vec![AreaSwitch {
                needed: TRIAL_DONE.to_owned(),
                ..switch(false)
            }],
            once: false,
            ..door()
        };
        let step = GuideStep {
            objective: QUEST.to_owned(),
            task: TASK.to_owned(),
        };
        let guide = QuestGuide {
            level: LEVEL.to_owned(),
            areas: vec![entrance],
            unsaved: [(TRIAL_DONE.to_lowercase(), step)].into(),
            ..QuestGuide::default()
        };
        let mut areas = Areas::new(Arc::new([(LEVEL.to_owned(), Arc::new(guide))].into()));
        let world = |east, state| {
            let task = TaskEntry {
                instance: INSTANCE,
                index: 4,
                task: lowercase_crc32(TASK),
                progress: 0,
                state,
            };
            let quest = ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE);
            World::with_objectives(vec![quest], vec![task]).in_instance(
                LEVEL,
                PHASE,
                [east, 378.0, 23.0],
            )
        };
        let running = world(712.0, TaskWireState::Active);
        assert_eq!(areas.look(&running, 0).len(), 1);
        assert_eq!(
            areas.look(&world(720.0, TaskWireState::Complete), 1),
            [],
            "out of the area"
        );
        assert_eq!(
            areas.look(&world(712.0, TaskWireState::Complete), 2),
            [],
            "the trial is done"
        );
    }

    #[test]
    fn a_new_login_loads_the_areas_anew() {
        let mut areas = areas(GuideArea {
            asleep: false,
            switches: vec![switch(false)],
            ..door()
        });
        assert_eq!(areas.look(&at(712.0, true), 0).len(), 1);
        assert_eq!(areas.look(&at(712.0, true), 1), []);
        areas.leave();
        assert_eq!(areas.look(&at(712.0, true), 2).len(), 1);
    }

    #[test]
    fn a_switch_that_does_not_reverse_leaves_the_area_as_it_is() {
        let kept = AreaSwitch {
            reversed: false,
            ..switch(true)
        };
        let mut areas = areas(GuideArea {
            switches: vec![kept.clone()],
            ..door()
        });
        assert_eq!(areas.look(&at(720.0, true), 0), []);
        assert_eq!(areas.look(&at(712.0, false), 1).len(), 1);
        let late = AreaSwitch {
            at_load: false,
            ..kept
        };
        let mut areas = self::areas(GuideArea {
            switches: vec![late],
            ..door()
        });
        assert_eq!(areas.look(&at(712.0, true), 0), [], "met before the load");
        assert_eq!(areas.look(&at(712.0, false), 1), []);
        assert_eq!(areas.look(&at(712.0, true), 2).len(), 1);
    }
}
