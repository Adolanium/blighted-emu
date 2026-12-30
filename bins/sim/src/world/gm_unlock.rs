// SPDX-License-Identifier: AGPL-3.0-or-later
//! A game master's progression unlocks (`!unlock`, [`nw_bus::AdminAction::Unlock`]), so a late
//! quest can be tested without playing every quest before it (owner 2026-12-29 20:37 Eastern:
//! "a GM command where someone can grant themselves all of the unlocks").
//!
//! The unlocks follow the game data, never a list of our own:
//! - a quest id: its `RequiredAchievementID` expression is met (of `||` ways the first that can
//!   hold, [`requirement_to_meet`]), each achievement it names as below;
//! - an achievement id: the quest whose `AchievementId` it is (its end sets it) ends, after the
//!   achievements of that quest's own requirement (so the chain back to its start); an
//!   achievement no quest end sets (a quest step's, a lore page's) is set alone.
//!
//! A quest ends as its turn-in ends it ([`SimWorld::end_quest`]): it joins the done list, its
//! achievement is set, and its rewards come with it, the success game event's categorical
//! progression too. So the Azoth staff quests give `AzothStaff` one level each
//! (`99A_MSQ_11_ForgeStaff_success` to `99G_MSQ_SM_PrepareWarfare_success`,
//! `CategoricalProgressionReward 1`), as the glyph locks of Brimstone Sands need. A quest that
//! runs ends through its own end; one that never ran takes back no items. Live 2026-12-29: the
//! glyph quest `16_Side_01_Glyphs` needs `16_BSMSQ_06`, the end of `1625_0202_pastprologue`,
//! the sixth Brimstone Sands main story quest; `!quest` started it without the five before it.

use std::collections::{BTreeMap, HashSet};

use nw_bus::AdminReply;

use super::close_ids::with_close_ids;
use super::gm_chat::first_typed_rank;
use super::{Player, QuestEnding, SimWorld};
use crate::player_content::requirement_to_meet;

/// The answer for an id that is neither a quest nor an achievement of the content.
const NO_SUCH_UNLOCK: &str = "no such quest or achievement";
/// The separator of the names of an answer line.
const NAMES: &str = ", ";

/// What one unlock gave, for its answer.
#[derive(Debug, Default)]
struct Unlocked {
    /// The quests it ended, in order.
    quests: Vec<String>,
    /// The achievements it set (each quest's own one too), in order.
    achievements: Vec<String>,
    /// What it could not give.
    notes: Vec<String>,
    /// The lowercase achievements it is giving or gave: a requirement that names one of them
    /// again is not followed again.
    seen: HashSet<String>,
}

impl SimWorld {
    /// Gives player `number` the unlocks of quest or achievement `id` at `now_ms` (module note):
    /// [`AdminReply::Lines`] with what it gave.
    pub(super) fn gm_unlock(&mut self, number: u64, id: &str, now_ms: u64) -> AdminReply {
        if self.player_by_number(number).is_none() {
            return AdminReply::NotMine;
        }
        let before = self.carried_progressions(number);
        let mut unlocked = Unlocked::default();
        if let Some(quest) = self.content.quests.quest(id) {
            self.unlock_requirement(number, quest.requirement.as_deref(), &mut unlocked, now_ms);
        } else if self.achievement_rules.bit(id).is_some() {
            self.unlock_achievement(number, id, &mut unlocked, now_ms);
        } else {
            let quests = self.content.quests.ids();
            let achievements = self.achievement_rules.ids();
            return AdminReply::Failed {
                reason: with_close_ids(NO_SUCH_UNLOCK, id, quests.chain(achievements)),
            };
        }
        let progressions = self.changed_progressions(&before, number);
        AdminReply::Lines {
            lines: unlocked.lines(id, &progressions),
        }
    }

    /// Meets quest requirement `requirement` for player `number`: each achievement it needs
    /// ([`Self::unlock_achievement`]).
    fn unlock_requirement(
        &mut self,
        number: u64,
        requirement: Option<&str>,
        unlocked: &mut Unlocked,
        now_ms: u64,
    ) {
        let Some(requirement) = requirement else {
            return;
        };
        let Some(entity) = self.player_by_number(number) else {
            return;
        };
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let rules = &self.achievement_rules;
        let needed =
            requirement_to_meet(requirement, |name| player.flow.has_achievement(rules, name));
        let Some(needed) = needed else {
            unlocked.notes.push(format!(
                "the requirement {requirement} does not read, or needs an achievement cleared"
            ));
            return;
        };
        for name in needed {
            self.unlock_achievement(number, &name, unlocked, now_ms);
        }
    }

    /// Gives player `number` achievement `name`: the quest whose end sets it ends, after its own
    /// requirement is met, else the achievement is set alone (module note).
    fn unlock_achievement(
        &mut self,
        number: u64,
        name: &str,
        unlocked: &mut Unlocked,
        now_ms: u64,
    ) {
        if !unlocked.seen.insert(name.to_ascii_lowercase()) || self.has_achievement(number, name) {
            return;
        }
        if self.achievement_rules.bit(name).is_none() {
            unlocked
                .notes
                .push(format!("the content has no achievement {name}"));
            return;
        }
        let ending = self
            .content
            .quests
            .ending_with(name)
            .and_then(|objective| self.content.quests.quest(objective));
        if let Some(quest) = ending
            && !self.quest_done(number, &quest.id)
        {
            self.unlock_requirement(number, quest.requirement.as_deref(), unlocked, now_ms);
            let id = quest.id.clone();
            let running = self.quests.get(&number).is_some_and(|quests| {
                quests
                    .iter()
                    .any(|running| running.def.id.eq_ignore_ascii_case(&id))
            });
            if running {
                self.complete_quest(number, &id);
            } else {
                self.end_quest(number, quest, QuestEnding::default());
            }
            unlocked.quests.push(id);
        }
        if !self.has_achievement(number, name) {
            self.earn_achievement(number, name, now_ms);
        }
        unlocked.achievements.push(name.to_owned());
    }

    /// Whether player `number` has achievement `name`.
    fn has_achievement(&mut self, number: u64, name: &str) -> bool {
        self.player_by_number(number)
            .and_then(|entity| self.world.get::<Player>(entity))
            .is_some_and(|player| player.flow.has_achievement(&self.achievement_rules, name))
    }

    /// Whether player `number` finished quest `objective`.
    fn quest_done(&mut self, number: u64, objective: &str) -> bool {
        self.player_by_number(number)
            .and_then(|entity| self.world.get::<Player>(entity))
            .is_some_and(|player| {
                player
                    .done_quests
                    .iter()
                    .any(|done| done.eq_ignore_ascii_case(objective))
            })
    }

    /// The experience of each categorical progression of player `number`.
    fn carried_progressions(&mut self, number: u64) -> BTreeMap<String, u32> {
        self.player_by_number(number)
            .and_then(|entity| self.world.get::<Player>(entity))
            .map(|player| player.masteries.carried())
            .unwrap_or_default()
    }

    /// Each categorical progression of player `number` whose experience is not the one of
    /// `before`, with its rank as a game master types it ([`first_typed_rank`]).
    fn changed_progressions(&mut self, before: &BTreeMap<String, u32>, number: u64) -> Vec<String> {
        self.carried_progressions(number)
            .into_iter()
            .filter(|(id, experience)| before.get(id) != Some(experience))
            .filter_map(|(id, experience)| {
                let mastery = self.content.progression.categorical(&id)?;
                let (rank, _) = mastery.rank_of(experience);
                let typed = rank.saturating_add(first_typed_rank(mastery.kind));
                Some(format!("{id} {typed}"))
            })
            .collect()
    }
}

impl Unlocked {
    /// The answer lines of the unlock of `id` with the changed progressions `progressions`.
    fn lines(&self, id: &str, progressions: &[String]) -> Vec<String> {
        let mut lines = vec![if self.quests.is_empty() && self.achievements.is_empty() {
            format!("unlock {id}: nothing to give")
        } else {
            format!(
                "unlock {id}: {} quests ended, {} achievements set",
                self.quests.len(),
                self.achievements.len()
            )
        }];
        let named = [
            ("quests", self.quests.as_slice()),
            ("achievements", self.achievements.as_slice()),
            ("progressions", progressions),
        ];
        for (kind, names) in named {
            if !names.is_empty() {
                lines.push(format!("{kind}: {}", names.join(NAMES)));
            }
        }
        lines.extend(self.notes.iter().cloned());
        lines
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_bus::{AdminAction, AdminCommand};
    use nw_content::achievements::AchievementIndexes;
    use nw_content::progression::{Progression, ProgressionSource};
    use nw_content::rewards::{EventGrant, EventGrants};
    use uuid::Uuid;

    use super::*;
    use crate::objectives::{TaskBook, TaskRow};
    use crate::player_content::{ObjectiveRow, PlayerContent, QuestBook};
    use crate::world::level_flow::AchievementRules;
    use crate::world::tests::{NOW, SERVER_TIME, admit_at, world_with_spawns};

    const PLAYER: u64 = 41;
    /// The progression the staff quests raise, levels 0 to 5 of one point each
    /// (`javelindata_tradeskillazothstaff`).
    const AZOTH_STAFF: &str = "AzothStaff";
    const AZOTH_STAFF_TOP: i64 = 5;
    const AZOTH_STAFF_LEVEL_POINTS: i64 = 1;
    /// A chain of three quests as the Brimstone Sands main story writes them: each requires the
    /// achievement of the one before; the last one's achievement opens the side quest.
    const CHAIN: [(&str, &str); 3] = [
        ("1625_0200_first", "16_BSMSQ_04"),
        ("1625_0201_ablossomingthreat", "16_BSMSQ_05"),
        ("1625_0202_pastprologue", "16_BSMSQ_06"),
    ];
    const SIDE_QUEST: &str = "16_Side_01_Glyphs";
    const SIDE_ACHIEVEMENT: &str = "16_Side_01";
    /// A lore page that no quest end sets.
    const LORE_PAGE: &str = "Lore_unlock_Tales_of_Brimstone_Sands_Title_13_19";
    /// The success event of the last chain quest: one level of [`AZOTH_STAFF`].
    const STAFF_EVENT: &str = "1625_0202_pastprologue_success";
    const STAFF_EVENT_POINTS: f64 = 1.0;
    /// The task tree every test quest runs: one step.
    const ROOT: &str = "s_root";
    const STEP: &str = "s_emote";

    fn row(id: &str, achievement: &str, requirement: Option<&str>) -> ObjectiveRow {
        ObjectiveRow {
            id: id.to_owned(),
            root: ROOT.to_owned(),
            achievement: Some(achievement.to_owned()),
            requirement: requirement.map(str::to_owned),
            ..ObjectiveRow::default()
        }
    }

    fn world() -> SimWorld {
        let mut world = world_with_spawns(Vec::new());
        let mut rows: Vec<ObjectiveRow> = Vec::new();
        let mut before = None;
        for (id, achievement) in CHAIN {
            rows.push(row(id, achievement, before));
            before = Some(achievement);
        }
        if let Some(last) = rows.last_mut() {
            last.success_event = Some(STAFF_EVENT.to_owned());
        }
        rows.push(row(SIDE_QUEST, SIDE_ACHIEVEMENT, before));
        let achievements = CHAIN
            .iter()
            .map(|(_, achievement)| *achievement)
            .chain([SIDE_ACHIEVEMENT, LORE_PAGE]);
        let indexes = AchievementIndexes::build(
            (0..)
                .zip(achievements)
                .map(|(bit, id)| (id.to_owned(), bit)),
        );
        world.achievement_rules = AchievementRules::of(&indexes, &[]);
        let content = PlayerContent {
            quests: QuestBook::build(
                rows,
                TaskBook::new(vec![
                    TaskRow {
                        task_id: ROOT.to_owned(),
                        kind: "ConsecutiveTaskContainer".to_owned(),
                        sub_tasks: vec![STEP.to_owned()],
                        ..TaskRow::default()
                    },
                    TaskRow {
                        task_id: STEP.to_owned(),
                        kind: "TaskPerformEmote".to_owned(),
                        ..TaskRow::default()
                    },
                ]),
            ),
            progression: Progression::default().with_progressions([ProgressionSource {
                id: AZOTH_STAFF.to_owned(),
                max_level: AZOTH_STAFF_TOP,
                auto_rank_up: true,
                ranks: (0..=AZOTH_STAFF_TOP)
                    .map(|level| (level, AZOTH_STAFF_LEVEL_POINTS))
                    .collect(),
            }]),
            event_grants: EventGrants::build([(
                STAFF_EVENT.to_owned(),
                EventGrant {
                    progression: Some((AZOTH_STAFF.to_owned(), STAFF_EVENT_POINTS)),
                    ..EventGrant::default()
                },
            )]),
            ..PlayerContent::default()
        };
        world.content = Arc::new(content);
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("player");
        world
    }

    fn unlock(world: &mut SimWorld, id: &str) -> AdminReply {
        world.admin(
            &AdminCommand {
                request: Uuid::from_u128(1),
                actor: None,
                action: AdminAction::Unlock {
                    entity: PLAYER,
                    id: id.to_owned(),
                },
            },
            NOW,
        )
    }

    /// Live 2026-12-29 20:46 Eastern: `16_Side_01_Glyphs` requires `16_BSMSQ_06`, which only
    /// the end of the main story quest before it sets; the unlock ends that quest and each one
    /// before it, in order, with their rewards.
    #[test]
    fn a_quest_s_unlock_ends_the_chain_before_it_in_order() {
        let mut world = world();
        let AdminReply::Lines { lines } = unlock(&mut world, SIDE_QUEST) else {
            panic!("lines");
        };
        assert_eq!(
            lines,
            [
                format!("unlock {SIDE_QUEST}: 3 quests ended, 3 achievements set"),
                format!("quests: {}", CHAIN.map(|(id, _)| id).join(NAMES)),
                format!(
                    "achievements: {}",
                    CHAIN.map(|(_, achievement)| achievement).join(NAMES)
                ),
                format!("progressions: {AZOTH_STAFF} 1"),
            ]
        );
        for (id, achievement) in CHAIN {
            assert!(world.quest_done(PLAYER, id), "{id}");
            assert!(world.has_achievement(PLAYER, achievement), "{achievement}");
        }
        assert!(
            !world.has_achievement(PLAYER, SIDE_ACHIEVEMENT),
            "the quest itself is still to take"
        );
        assert_eq!(
            unlock(&mut world, SIDE_QUEST),
            AdminReply::Lines {
                lines: vec![format!("unlock {SIDE_QUEST}: nothing to give")]
            },
            "a met requirement needs nothing"
        );
    }

    #[test]
    fn an_achievement_s_unlock_ends_its_quest_or_sets_it_alone() {
        let mut world = world();
        let (first, first_achievement) = CHAIN[0];
        let AdminReply::Lines { lines } = unlock(&mut world, first_achievement) else {
            panic!("lines");
        };
        assert_eq!(lines[1], format!("quests: {first}"));
        assert!(world.quest_done(PLAYER, first));
        let AdminReply::Lines { lines } = unlock(&mut world, LORE_PAGE) else {
            panic!("lines");
        };
        assert_eq!(
            lines,
            [
                format!("unlock {LORE_PAGE}: 0 quests ended, 1 achievements set"),
                format!("achievements: {LORE_PAGE}"),
            ]
        );
        assert!(world.has_achievement(PLAYER, LORE_PAGE));
    }

    /// Live 2026-12-30 01:38:03: `!quest 16_Side_01` said only "no such quest".
    #[test]
    fn an_unknown_id_names_the_close_quests_and_achievements() {
        let mut world = world();
        assert_eq!(
            unlock(&mut world, "16_Side_01_Glyps"),
            AdminReply::Failed {
                reason: format!("{NO_SUCH_UNLOCK}; close ids: {SIDE_QUEST}")
            }
        );
    }
}
