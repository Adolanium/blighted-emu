// SPDX-License-Identifier: AGPL-3.0-or-later
//! quests the game gives with no npc: the ones marked `PushObjectiveOnReqMet`, once the level
//! and achievement fit, and the rank 1 quest at a faction pick. retail pushed the mount quest
//! the moment level 20 was reached (Playthrough_Part_01, 4155.5 s), and three level 65 quests
//! the moment `Quest_18026` set their achievement (NH-MSQ-10.3, 254.6 s). the tutorial starts
//! its own quest

use nw_content::factions::{COVENANT, MARAUDERS, SYNDICATE};

use super::*;
use crate::player_content::requirement_met;

/// the rank 1 quest of each faction. retail journals hold the 9806 row of each, never the
/// 9804, 9809 or 9812 one
const FIRST_RANK_QUESTS: [(u8, &str); 3] = [
    (SYNDICATE, "9806_S_0001_RankUp"),
    (MARAUDERS, "9806_M_0001_RankUp"),
    (COVENANT, "9806_C_0001_RankUp"),
];

/// what the last push test read
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PushSight {
    level: u32,
    achievements: u64,
}

impl SimWorld {
    /// tests each player whose level or achievements changed
    pub(super) fn tick_pushed_quests(&mut self, now_ms: u64) {
        let mut players = self.world.query::<(Entity, &Player)>();
        let changed: Vec<(u64, Entity, PushSight)> = players
            .iter(&self.world)
            .filter(|(_, player)| !self.tutorials.contains_key(&player.number))
            .filter_map(|(entity, player)| {
                let sight = PushSight {
                    level: self.content.progression.shown_level_of(player.experience),
                    achievements: player.flow.achievements_revision(),
                };
                (player.push_sight != Some(sight)).then_some((player.number, entity, sight))
            })
            .collect();
        for (number, entity, sight) in changed {
            self.give_pushed_quests(number, entity, sight, now_ms);
        }
    }

    /// starts the pushed quests that are due; a running or finished one stays as it is
    fn give_pushed_quests(&mut self, number: u64, entity: Entity, sight: PushSight, now_ms: u64) {
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let rules = &self.achievement_rules;
        let due: Vec<(String, bool)> = self
            .content
            .quests
            .pushed()
            .into_iter()
            .filter(|row| !row.id.eq_ignore_ascii_case(TUTORIAL_OBJECTIVE))
            .filter(|row| row.required_level.unwrap_or_default() <= i64::from(sight.level))
            .filter(|row| {
                row.requirement.as_deref().is_none_or(|requirement| {
                    requirement_met(requirement, |id| player.flow.has_achievement(rules, id))
                })
            })
            .filter(|row| {
                row.push_again
                    || !player
                        .pushed_quests
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&row.id))
            })
            .map(|row| (row.id.clone(), row.push_again))
            .collect();
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.push_sight = Some(sight);
        }
        for (objective, push_again) in due {
            if self.push_quest(number, &objective, now_ms)
                && !push_again
                && let Some(mut player) = self.world.get_mut::<Player>(entity)
            {
                let known = player.pushed_quests.contains(&objective);
                if !known {
                    player.pushed_quests.push(objective);
                    player.quests_unsaved = true;
                }
            }
        }
    }

    /// player `number` joined or changed to `faction`: its rank 1 quest starts, as retail's
    /// journal gets it at the pick (Covenant_complete 100.5 s, CAP-0087 254.7 s)
    pub(super) fn give_rank_quest(&mut self, number: u64, faction: u8, now_ms: u64) {
        if let Some((_, objective)) = FIRST_RANK_QUESTS
            .iter()
            .find(|(known, _)| *known == faction)
        {
            self.push_quest(number, objective, now_ms);
        }
    }

    /// whether the player has the quest now: started, or running or done before
    fn push_quest(&mut self, number: u64, objective: &str, now_ms: u64) -> bool {
        match self.start_quest(number, objective, now_ms) {
            Ok(()) => tracing::info!(player = number, objective, "quest pushed"),
            Err(QuestRefusal::Active | QuestRefusal::Done) => {}
            Err(refusal) => {
                tracing::debug!(player = number, objective, ?refusal, "no pushed quest");
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use nw_content::achievements::AchievementIndexes;
    use nw_content::progression::Progression;

    use super::*;
    use crate::objectives::{TaskBook, TaskRow};
    use crate::player_content::{ObjectiveRow, QuestBook};
    use crate::world::tests::{NOW, SERVER_TIME, admit_at, world_with_spawns};

    const PLAYER: u64 = 1;
    /// Experience for one level.
    const LEVEL_STEP: i64 = 100;
    const LEVELS: i64 = 4;
    const SECOND_LEVEL: i64 = 2;
    /// Pushed at level 1, never again.
    const ONCE: &str = "push_once";
    /// Pushed at level 2, again after a drop.
    const AT_LEVEL: &str = "push_at_level";
    /// Pushed with the achievement [`GATE`].
    const GATED: &str = "push_gated";
    const GATE: &str = "push_gate";
    const TASK: &str = "push_task";

    fn world() -> (SimWorld, Entity) {
        let mut world = world_with_spawns(Vec::new());
        let content = Arc::make_mut(&mut world.content);
        content.progression =
            Progression::build((0..LEVELS).map(|level| (level, level * LEVEL_STEP)), [], []);
        let pushed =
            |id: &str, required_level, requirement: Option<&str>, push_again| ObjectiveRow {
                id: id.to_owned(),
                root: TASK.to_owned(),
                pushed: true,
                required_level,
                requirement: requirement.map(str::to_owned),
                push_again,
                ..ObjectiveRow::default()
            };
        content.quests = QuestBook::build(
            [
                pushed(ONCE, None, None, false),
                pushed(AT_LEVEL, Some(SECOND_LEVEL), None, true),
                pushed(GATED, None, Some(GATE), true),
            ]
            .into_iter()
            .chain(FIRST_RANK_QUESTS.map(|(_, id)| ObjectiveRow {
                id: id.to_owned(),
                root: TASK.to_owned(),
                resets_on_faction_change: true,
                ..ObjectiveRow::default()
            })),
            TaskBook::new(vec![TaskRow {
                task_id: TASK.to_owned(),
                kind: "TaskKillContribution".to_owned(),
                ..TaskRow::default()
            }]),
        );
        world.achievement_rules =
            AchievementRules::of(&AchievementIndexes::build([(GATE.to_owned(), 100)]), &[]);
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let entity = world.player_by_number(PLAYER).expect("player");
        (world, entity)
    }

    fn running(world: &SimWorld) -> Vec<String> {
        let mut ids: Vec<String> = world
            .quests_of_player(PLAYER)
            .iter()
            .map(|quest| quest.def.id.clone())
            .collect();
        ids.sort();
        ids
    }

    fn drop_quest(world: &mut SimWorld, id: &str) {
        world.abandon_quest(PLAYER, instance_of(id, PLAYER));
    }

    fn reach_second_level(world: &mut SimWorld, entity: Entity) {
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .experience = u32::try_from(LEVEL_STEP).expect("experience");
    }

    #[test]
    fn a_pushed_quest_starts_at_its_level_and_only_once() {
        let (mut world, entity) = world();
        world.tick_pushed_quests(NOW);
        assert_eq!(running(&world), [ONCE]);
        reach_second_level(&mut world, entity);
        world.tick_pushed_quests(NOW);
        world.tick_pushed_quests(NOW);
        assert_eq!(running(&world), [AT_LEVEL, ONCE]);
    }

    #[test]
    fn a_pushed_quest_starts_when_its_achievement_is_set() {
        let (mut world, entity) = world();
        world.tick_pushed_quests(NOW);
        let rules = world.achievement_rules.clone();
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .flow
            .set_achievement(&rules, GATE);
        world.tick_pushed_quests(NOW);
        assert_eq!(running(&world), [GATED, ONCE]);
    }

    #[test]
    fn a_faction_pick_starts_its_rank_quest_and_a_switch_swaps_it() {
        let (mut world, entity) = world();
        world.set_faction(entity, PLAYER, COVENANT, NOW);
        assert_eq!(running(&world), ["9806_C_0001_RankUp"]);
        world.set_faction(entity, PLAYER, SYNDICATE, NOW);
        assert_eq!(running(&world), ["9806_S_0001_RankUp"]);
    }

    #[test]
    fn a_dropped_quest_comes_back_only_when_its_row_allows_it() {
        let (mut world, entity) = world();
        reach_second_level(&mut world, entity);
        world.tick_pushed_quests(NOW);
        drop_quest(&mut world, ONCE);
        drop_quest(&mut world, AT_LEVEL);
        let player = world.world.get::<Player>(entity).expect("player");
        assert_eq!(player.pushed_quests, [ONCE]);
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .push_sight = None;
        world.tick_pushed_quests(NOW);
        assert_eq!(running(&world), [AT_LEVEL]);
    }
}
