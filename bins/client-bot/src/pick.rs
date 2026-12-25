// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which quest a bot takes next, when no list names its quests: what a player reads on its map
//! and in its journal. A quest the server gave the bot comes first, the main story before the
//! rest. Then the bot takes a quest it may have: its level, its faction and its achievements
//! allow it and a giver stands in the level; again the main story first, then the nearest giver.
//! With none of them it fights near its place, at the enemies of quests of its level, until its
//! level opens a quest.
//!
//! A quest that did not go on is put aside for [`ASIDE_MS`] and then tried again.

use std::collections::BTreeMap;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{FactionNeed, GuideObjective, QuestGuide, TaskKind};

use crate::brain::distance;
use crate::quest::{MAIN_STORY_KIND, flat};
use crate::world::World;

/// How long a quest that did not go on is put aside, ms.
pub const ASIDE_MS: u64 = 1_200_000;
/// How many levels under the own one the quests whose enemies the bot fights for experience are.
const HUNT_LEVELS: u32 = 5;
/// How many levels over the own one a quest a bot takes from an NPC may be made for. A new
/// character that took the soulwardens' story at level 7 died 54 times on the way to its giver
/// (2026-12-25).
const HARDER_LEVELS: u32 = 5;
/// The `Type`s of the objectives a bot takes from an NPC on its own, beside the faction stories.
const PICKED_KINDS: [&str; 5] = [
    MAIN_STORY_KIND,
    "MountUnlock",
    "Journey",
    "SkillProgression",
    ARTIFACT_KIND,
];
/// The `Type` of the quest of an artifact. No NPC gives it: the bot gets it when it wears the item.
pub const ARTIFACT_KIND: &str = "Artifact";
/// The start of the lowercase `Type` of a faction's story (`FactionStory_Covenant`).
const FACTION_STORY: &str = "factionstory_";
/// The faction of a player that joined none.
const NO_FACTION: u8 = 0;

/// The quests a bot put aside.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pick {
    /// By CRC-32 of the lowercase objective id: until when, ms.
    aside: BTreeMap<u32, u64>,
}

impl Pick {
    /// The objective `id` did not go on at `now_ms`.
    pub fn put_aside(&mut self, id: &str, now_ms: u64) {
        self.aside.insert(lowercase_crc32(id), now_ms + ASIDE_MS);
    }

    /// The objective to play next at `now_ms`, standing at `here`.
    pub fn next(
        &mut self,
        guide: &QuestGuide,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
    ) -> Option<String> {
        self.aside.retain(|_, until| now_ms < *until);
        let free =
            |objective: &&GuideObjective| !self.aside.contains_key(&lowercase_crc32(&objective.id));
        let story_last =
            |objective: &GuideObjective| !objective.kind.eq_ignore_ascii_case(MAIN_STORY_KIND);
        // A mission goes by its own id: many missions share one objective.
        let active = world
            .own_objectives()
            .iter()
            .filter_map(|record| {
                guide
                    .mission_of_crc(record.mission)
                    .map(|mission| (&mission.id, &mission.objective))
                    .or_else(|| {
                        let objective = guide.objective_of_crc(record.objective)?;
                        Some((&objective.id, objective))
                    })
            })
            .filter(|(id, _)| !self.aside.contains_key(&lowercase_crc32(id)))
            .min_by_key(|(_, objective)| story_last(objective));
        if let Some((active, _)) = active {
            return Some(active.clone());
        }
        guide
            .objectives
            .iter()
            .filter(free)
            .filter(|objective| open_to(guide, objective, world))
            .filter_map(|objective| Some((objective, giver_distance(guide, objective, here)?)))
            .min_by(|(a, a_m), (b, b_m)| {
                story_last(a)
                    .cmp(&story_last(b))
                    .then_with(|| a_m.total_cmp(b_m))
            })
            .map(|(objective, _)| objective.id.clone())
    }
}

/// The place, nearest to `here`, of the enemies of a quest a little under the own level.
pub fn hunting_place(guide: &QuestGuide, world: &World, here: [f32; 2]) -> Option<[f32; 2]> {
    let level = world.level();
    guide
        .objectives
        .iter()
        .filter(|objective| {
            objective.required_level.is_some_and(|needed| {
                needed <= level && needed.saturating_add(HUNT_LEVELS) >= level
            })
        })
        .flat_map(|objective| &objective.tasks)
        .filter(|task| matches!(task.kind, TaskKind::Kill { .. }))
        .flat_map(|task| guide.places_of(task))
        .min_by(|a, b| distance(here, *a).total_cmp(&distance(here, *b)))
}

/// Whether the own character may take `objective` from an NPC now.
fn open_to(guide: &QuestGuide, objective: &GuideObjective, world: &World) -> bool {
    let has = |id: &str| {
        guide
            .achievement(id)
            .is_some_and(|bit| world.has_achievement(bit))
    };
    // The story that leads into a faction is for a bot without one: a bot stays in its faction.
    let faction_story = objective.kind.to_lowercase().starts_with(FACTION_STORY)
        && (world.faction() == NO_FACTION
            || matches!(objective.required_faction, Some(FactionNeed::Of(_))));
    let picked = PICKED_KINDS
        .iter()
        .any(|kind| objective.kind.eq_ignore_ascii_case(kind));
    (picked || faction_story)
        && objective
            .required_level
            .is_none_or(|needed| needed <= world.level())
        && objective
            .difficulty
            .is_none_or(|made_for| made_for <= world.level().saturating_add(HARDER_LEVELS))
        && objective
            .required_faction
            .is_none_or(|needed| needed.met_by(world.faction()))
        && !objective.achievement.as_deref().is_some_and(has)
        && objective
            .required_achievement
            .as_deref()
            .is_none_or(|needed| requirement_met(needed, &has))
}

/// How far the nearest giver of `objective` with a place is from `here`, m.
fn giver_distance(guide: &QuestGuide, objective: &GuideObjective, here: [f32; 2]) -> Option<f32> {
    objective
        .givers
        .iter()
        .filter_map(|npc| guide.npc(npc))
        .map(|npc| distance(here, flat(npc.place)))
        .min_by(f32::total_cmp)
}

/// Whether the achievements that `has` names meet `expression`, a `RequiredAchievementId` cell:
/// ids joined by `&&` and `||` (`&&` binds closer), with `!` and brackets. A cell that does not
/// read is not met.
pub fn requirement_met(expression: &str, has: &dyn Fn(&str) -> bool) -> bool {
    let mut rest = expression;
    let met = any_of(&mut rest, has);
    met.unwrap_or_default() && rest.trim().is_empty()
}

/// Takes `sign` off the start of `rest`, if it is there.
fn take(rest: &mut &str, sign: &str) -> bool {
    let found = rest.trim_start().strip_prefix(sign);
    if let Some(after) = found {
        *rest = after;
    }
    found.is_some()
}

/// Terms joined by `||`.
fn any_of(rest: &mut &str, has: &dyn Fn(&str) -> bool) -> Option<bool> {
    let mut met = all_of(rest, has)?;
    while take(rest, "||") {
        met |= all_of(rest, has)?;
    }
    Some(met)
}

/// Terms joined by `&&`.
fn all_of(rest: &mut &str, has: &dyn Fn(&str) -> bool) -> Option<bool> {
    let mut met = one_of(rest, has)?;
    while take(rest, "&&") {
        met &= one_of(rest, has)?;
    }
    Some(met)
}

/// One id, one bracket or the negation of one.
fn one_of(rest: &mut &str, has: &dyn Fn(&str) -> bool) -> Option<bool> {
    if take(rest, "!") {
        return one_of(rest, has).map(|met| !met);
    }
    if take(rest, "(") {
        let met = any_of(rest, has)?;
        return take(rest, ")").then_some(met);
    }
    let text = rest.trim_start();
    let end = text
        .find(|c: char| c.is_whitespace() || "&|!()".contains(c))
        .unwrap_or(text.len());
    let (name, after) = text.split_at(end);
    *rest = after;
    (!name.is_empty()).then(|| has(name))
}

#[cfg(test)]
mod tests {
    use nw_formats::quest_guide::{GuideNpc, GuideTask};

    use super::*;

    const DONE: &str = "Story_1_Done";
    const DONE_BIT: u32 = 9;
    const HERE: [f32; 2] = [0.0, 0.0];

    fn objective(id: &str, kind: &str, giver: &str) -> GuideObjective {
        GuideObjective {
            id: id.to_owned(),
            kind: kind.to_owned(),
            givers: vec![giver.to_owned()],
            ..GuideObjective::default()
        }
    }

    fn npc(id: &str, east: f32) -> GuideNpc {
        GuideNpc {
            id: id.to_owned(),
            name: String::new(),
            place: [east, 0.0, 0.0],
            actor: None,
        }
    }

    fn guide() -> QuestGuide {
        QuestGuide {
            objectives: vec![
                objective("Side_Far", "Journey", "far"),
                objective("Side_Near", "Journey", "near"),
                GuideObjective {
                    achievement: Some(DONE.to_owned()),
                    ..objective("Story_1", MAIN_STORY_KIND, "far")
                },
                GuideObjective {
                    required_achievement: Some(DONE.to_owned()),
                    required_level: Some(2),
                    ..objective("Story_2", MAIN_STORY_KIND, "far")
                },
                GuideObjective {
                    required_faction: Some(FactionNeed::Of(1)),
                    ..objective("Side_Faction", "Journey", "here")
                },
            ],
            npcs: vec![npc("here", 1.0), npc("near", 10.0), npc("far", 100.0)],
            achievements: [(DONE.to_lowercase(), DONE_BIT)].into(),
            ..QuestGuide::default()
        }
    }

    #[test]
    fn the_story_comes_first_and_a_quest_put_aside_waits() {
        let guide = guide();
        let world = World::default();
        let mut pick = Pick::default();
        let mut next = |now_ms| pick.next(&guide, &world, HERE, now_ms);
        assert_eq!(next(0).as_deref(), Some("Story_1"));
        pick.put_aside("Story_1", 0);
        assert_eq!(
            pick.next(&guide, &world, HERE, 1).as_deref(),
            Some("Side_Near")
        );
        assert_eq!(
            pick.next(&guide, &world, HERE, ASIDE_MS).as_deref(),
            Some("Story_1")
        );
    }

    #[test]
    fn an_ended_quest_does_not_come_again_and_a_level_opens_the_next() {
        let guide = guide();
        let pick = |world: &World| Pick::default().next(&guide, world, HERE, 0);
        assert_eq!(
            pick(&World::with_progress(1, &[DONE_BIT])).as_deref(),
            Some("Side_Near")
        );
        assert_eq!(
            pick(&World::with_progress(2, &[DONE_BIT])).as_deref(),
            Some("Story_2")
        );
    }

    #[test]
    fn a_story_far_over_the_own_level_waits() {
        let mut guide = guide();
        guide.objectives[2].difficulty = Some(2 + HARDER_LEVELS);
        let pick = |level| Pick::default().next(&guide, &World::with_progress(level, &[]), HERE, 0);
        assert_eq!(pick(1).as_deref(), Some("Side_Near"));
        assert_eq!(pick(2).as_deref(), Some("Story_1"));
    }

    #[test]
    fn the_bot_hunts_the_enemies_of_quests_of_its_level() {
        let kill = |level, east| GuideObjective {
            required_level: Some(level),
            tasks: vec![GuideTask {
                kind: TaskKind::Kill {
                    enemy: String::new(),
                    bound: false,
                },
                places: vec![[east, 0.0]],
                ..GuideTask::default()
            }],
            ..GuideObjective::default()
        };
        let guide = QuestGuide {
            objectives: vec![kill(1, 5.0), kill(10, 50.0), kill(11, 20.0)],
            ..QuestGuide::default()
        };
        let place = |level| hunting_place(&guide, &World::with_progress(level, &[]), HERE);
        assert_eq!(place(1), Some([5.0, 0.0]));
        assert_eq!(place(10), Some([50.0, 0.0]));
    }

    #[test]
    fn a_requirement_reads_the_forms_of_the_data() {
        let has = |id: &str| matches!(id, "A" | "B");
        for (expression, met) in [
            ("A", true),
            ("C", false),
            ("A && B", true),
            ("A&&C", false),
            ("C || B", true),
            ("A && !B && !C", false),
            ("A && (C || B)", true),
            ("A && !(C || D)", true),
            ("!(A || B)", false),
            ("C||(A&&!D)", true),
            ("A  && B", true),
            ("A &&", false),
            ("(A", false),
        ] {
            assert_eq!(requirement_met(expression, &has), met, "{expression}");
        }
    }
}
