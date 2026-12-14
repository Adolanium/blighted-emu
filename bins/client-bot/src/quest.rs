// SPDX-License-Identifier: AGPL-3.0-or-later
//! The quests of a bot: a list of objectives played one after the other, as a player plays them
//! from the client's own data ([`QuestGuide`], written by `content-tool quest-guide`) and the own
//! objectives state the server sends.
//!
//! For each objective the bot walks to an NPC that offers it and talks (interaction kind 63, the
//! accept 3772), plays each active task of the own objectives state that the guide knows (a kill:
//! it fights near the task's place; a talk: it talks with the task's NPC, about its topic; a
//! go-to: it walks to the task's places), then walks to the turn-in NPC and talks (the hand-in
//! 794). Which task counts and when stays the server's: the bot reads the task states back. An
//! objective the bot cannot play gets a report line that says why, and the bot goes on to the
//! next one.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{GuideNpc, GuideObjective, GuideTask, QuestGuide, TaskKind};
use nw_messages::RAW_ID_LEN;
use nw_messages::client_input::{Bit8, InteractionRequest, TALK_KIND};
use nw_messages::conversation_client::{FINISHED_TOPICS_TYPE_INDEX, REQUEST_TOPIC_TYPE_INDEX};
use nw_messages::facet::{
    ACCEPT_OBJECTIVE_TYPE_INDEX, CANCEL_INTERACTION_TYPE_INDEX, COMPLETE_OBJECTIVE_TYPE_INDEX,
    UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX,
};
use nw_messages::facet_of_raw_id;
use nw_messages::objectives::{ObjectiveRecord, TaskWireState};

use crate::brain::distance;
use crate::rng::Rng;
use crate::sends::{Choices, Fill};
use crate::world::World;

/// The recipe of a talk with a quest giver: the accept, the hand-in or neither.
pub const TALK_RECIPE: &str = "talk";
/// The recipe of a talk about one conversation topic.
pub const TOPIC_RECIPE: &str = "talk_topic";
/// How near the bot walks to an NPC before it talks, m (Inferred: the retail newchar talk
/// started a step from the NPC).
pub const TALK_REACH_M: f32 = 2.5;
/// The longest wait for the own objectives state to show an accept or a hand-in, from the start
/// of the talk, ms: the retail talk recipe lasts about 20 s.
pub const ANSWER_WAIT_MS: u64 = 60_000;
/// How near a go-to place counts as reached, m.
pub const GO_REACH_M: f32 = 3.0;
/// The wait at a go-to place for the task to count before the bot tries the next place, ms.
pub const GO_WAIT_MS: u64 = 10_000;
/// A task with no progress for this long stops the objective, ms.
pub const TASK_STALL_MS: u64 = 600_000;
/// A kill task's bot fights the enemies within this distance of the task's place, m.
pub const KILL_AREA_M: f32 = 40.0;
/// The wait at a kill place with no kill before the bot tries the next place, ms (Inferred: a
/// fight with one enemy ends within it; live 2026-12-14: a kill place of the guide had no enemy).
pub const KILL_WAIT_MS: u64 = 60_000;
/// The `Type` of the main story objectives.
pub const MAIN_STORY_KIND: &str = "MainStoryQuest";
/// The bytes of a GDE id in a talk target.
const ACTOR_ID_LEN: usize = 8;
/// The negation of an achievement expression (`!Archetype_Warmonger`).
const NEGATION: char = '!';
/// The one sign in an achievement name besides letters and digits.
const ACHIEVEMENT_NAME_MARK: char = '_';

/// What the quests ask of the body next.
#[derive(Debug, Clone, PartialEq)]
pub enum QuestNext {
    /// Walk to `to` (east and north, m) until within `arrive_m`.
    Walk {
        /// The place.
        to: [f32; 2],
        /// How near counts as there, m.
        arrive_m: f32,
    },
    /// Fight the enemies within [`KILL_AREA_M`] of `at`; with none in view, walk there.
    Fight {
        /// The task's place.
        at: [f32; 2],
    },
    /// Face `face` and play the recipe `recipe` with `choices`.
    Play {
        /// The recipe's name.
        recipe: &'static str,
        /// The object it names and its own values.
        choices: Choices,
        /// The place of the object it names.
        face: [f32; 2],
    },
    /// Stand and wait for the server.
    Stand,
    /// Every objective of the list was played.
    Done,
}

/// Where the current objective stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// It has not started: the bot looks whether the objective is active.
    Start,
    /// The bot walks to a giver.
    ToGiver,
    /// The accept went out; it waits for the objective in the own state.
    Accepting,
    /// The bot plays the active tasks.
    Tasks,
    /// The bot walks to the turn-in NPC.
    ToTurnIn,
    /// The hand-in went out; it waits for the objective to leave the own state.
    HandingIn,
}

/// What a talk does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Talk {
    /// Accept the objective of this CRC-32.
    Accept(u32),
    /// Hand in the objective of this CRC-32.
    HandIn(u32),
    /// Pick the conversation topic of this CRC-32.
    Topic(u32),
    /// Talk and close: a talk task with no topic.
    Plain,
}

/// The quests of one bot.
#[derive(Debug, Clone)]
pub struct Quester {
    guide: Arc<QuestGuide>,
    list: VecDeque<String>,
    stage: Stage,
    /// When the current stage started, ms.
    since_ms: u64,
    /// The task the bot plays, its progress, and since when that progress holds, ms.
    progress: Option<(u32, u32, u64)>,
    /// The places of the current task the bot tried (indexes), and since when it stands at the
    /// current one, ms.
    places: (Vec<usize>, Option<u64>),
    rng: Rng,
    lines: Vec<String>,
    /// The last step, and how many task states the bot had of the objective then.
    last: Option<(QuestNext, usize)>,
}

impl Quester {
    /// The objectives `list` (ids) of `guide`, played in order; interaction ids from `seed`.
    pub fn new(guide: Arc<QuestGuide>, list: Vec<String>, seed: u64) -> Self {
        Self {
            guide,
            list: list.into(),
            stage: Stage::Start,
            since_ms: 0,
            progress: None,
            places: (Vec::new(), None),
            rng: Rng::new(seed),
            lines: Vec::new(),
            last: None,
        }
    }

    /// The objectives of `guide` of the kind `kind` (`Type`), in the order their achievements
    /// unlock them: an objective that needs the achievement of another one comes after it, the
    /// rest keep the order of their required level, then the guide's order.
    pub fn list_of_kind(guide: &QuestGuide, kind: &str) -> Vec<String> {
        let mut of_kind: Vec<&GuideObjective> = guide
            .objectives
            .iter()
            .filter(|objective| objective.kind.eq_ignore_ascii_case(kind))
            .collect();
        of_kind.sort_by_key(|objective| objective.required_level.unwrap_or_default());
        let giver_of: BTreeMap<String, usize> = of_kind
            .iter()
            .enumerate()
            .filter_map(|(index, objective)| {
                Some((objective.achievement.as_ref()?.to_lowercase(), index))
            })
            .collect();
        let mut placed = vec![false; of_kind.len()];
        let mut order = Vec::with_capacity(of_kind.len());
        // Each turn places the first objective (lowest level) whose needs are placed or are no
        // objective of the list; a need loop ends the turns and keeps the rest in that order.
        while let Some(next) = (0..of_kind.len()).find(|index| {
            !placed[*index]
                && of_kind[*index]
                    .required_achievement
                    .as_deref()
                    .map(needed_achievements)
                    .into_iter()
                    .flatten()
                    .filter_map(|need| giver_of.get(&need.to_lowercase()))
                    .all(|giver| placed[*giver])
        }) {
            placed[next] = true;
            order.push(of_kind[next].id.clone());
        }
        order.extend(
            of_kind
                .iter()
                .zip(&placed)
                .filter(|(_, placed)| !**placed)
                .map(|(objective, _)| objective.id.clone()),
        );
        order
    }

    /// Moves the first objective of the list that the server already gave the bot to the
    /// front: the bot plays what it has before it asks for more.
    fn active_first(&mut self, world: &World) {
        let active = self.list.iter().position(|id| {
            let crc = lowercase_crc32(id);
            world
                .own_objectives()
                .iter()
                .any(|record| record.objective == crc)
        });
        if let Some(index) = active.filter(|index| *index > 0)
            && let Some(id) = self.list.remove(index)
        {
            self.list.push_front(id);
        }
    }

    /// One report line for each objective that ended: its id and how it ended.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// The objective in hand and its stage, while one is left.
    pub fn in_hand(&self) -> Option<String> {
        self.list.front().map(|id| match &self.last {
            Some((next, tasks)) => {
                format!(
                    "{id}: in hand ({:?}; {tasks} task states; last {next:?})",
                    self.stage
                )
            }
            None => format!("{id}: in hand ({:?})", self.stage),
        })
    }

    /// Whether every objective of the list was played.
    pub fn done(&self) -> bool {
        self.list.is_empty()
    }

    /// The next thing to do at `now_ms`, standing at `here` (east and north, m) in `world`.
    pub fn step(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> QuestNext {
        loop {
            if self.stage == Stage::Start {
                self.active_first(world);
            }
            let Some(id) = self.list.front().cloned() else {
                return QuestNext::Done;
            };
            let guide = Arc::clone(&self.guide);
            let Some(objective) = guide.objective(&id) else {
                self.finish(&id, "not in the quest guide");
                continue;
            };
            let crc = lowercase_crc32(&objective.id);
            let active = world
                .own_objectives()
                .iter()
                .find(|record| record.objective == crc);
            let next = match self.stage {
                Stage::Start => {
                    let stage = if active.is_some() {
                        Stage::Tasks
                    } else {
                        Stage::ToGiver
                    };
                    self.enter(stage, now_ms);
                    continue;
                }
                Stage::ToGiver => {
                    let giver = objective
                        .givers
                        .iter()
                        .filter_map(|npc| guide.npc(npc))
                        .min_by(|a, b| {
                            distance(here, flat(a.place)).total_cmp(&distance(here, flat(b.place)))
                        });
                    let Some(giver) = giver else {
                        self.finish(&id, "no NPC with a place offers it");
                        continue;
                    };
                    self.talk(here, giver, Talk::Accept(crc), Stage::Accepting, now_ms)
                }
                Stage::Accepting => {
                    if active.is_some() {
                        self.enter(Stage::Tasks, now_ms);
                        continue;
                    }
                    self.wait_answer(&id, "the accept got no objective", now_ms)
                }
                Stage::Tasks => {
                    let Some(record) = active else {
                        self.finish(&id, "done");
                        continue;
                    };
                    self.tasks(world, here, objective, record, now_ms)
                }
                Stage::ToTurnIn => {
                    if active.is_none() {
                        self.finish(&id, "done");
                        continue;
                    }
                    let Some(npc) = objective.turn_in.as_deref().and_then(|npc| guide.npc(npc))
                    else {
                        self.finish(&id, "the turn-in NPC has no place");
                        continue;
                    };
                    self.talk(here, npc, Talk::HandIn(crc), Stage::HandingIn, now_ms)
                }
                Stage::HandingIn => {
                    if active.is_none() {
                        self.finish(&id, "done");
                        continue;
                    }
                    self.wait_answer(&id, "the hand-in did not end it", now_ms)
                }
            };
            match next {
                Ok(next) => {
                    let tasks = active.map_or(0, |record| {
                        world
                            .own_tasks()
                            .iter()
                            .filter(|entry| entry.instance == record.instance)
                            .count()
                    });
                    self.last = Some((next.clone(), tasks));
                    return next;
                }
                Err(why) => self.finish(&id, &why),
            }
        }
    }

    /// The step of the active tasks of `record` (objective `objective`).
    fn tasks(
        &mut self,
        world: &World,
        here: [f32; 2],
        objective: &GuideObjective,
        record: &ObjectiveRecord,
        now_ms: u64,
    ) -> Result<QuestNext, String> {
        let mine: Vec<_> = world
            .own_tasks()
            .iter()
            .filter(|entry| entry.instance == record.instance)
            .collect();
        let mut running: Vec<_> = mine
            .iter()
            .copied()
            .filter(|entry| entry.state == TaskWireState::Active)
            .collect();
        running.sort_by_key(|entry| entry.index);
        let mut known: Vec<(&GuideTask, u32)> = running
            .iter()
            .filter_map(|entry| {
                objective
                    .tasks
                    .iter()
                    .find(|task| lowercase_crc32(&task.id) == entry.task)
                    .map(|task| (task, entry.progress))
            })
            .collect();
        // A task the bot plays comes before one the server runs alone, then one it cannot play.
        known.sort_by_key(|(task, _)| match task.kind {
            TaskKind::Kill { .. } | TaskKind::Talk { .. } | TaskKind::Go => 0,
            TaskKind::Other { .. } => 1,
            TaskKind::Interact { .. } | TaskKind::Have { .. } => 2,
        });
        // The server lists a task only once it has progress (`ObjectiveRun::listed`): with none
        // running, the first task of the tree that is not listed yet is the next one, at 0.
        let unlisted = || {
            objective
                .tasks
                .iter()
                .find(|task| {
                    !mine
                        .iter()
                        .any(|entry| entry.task == lowercase_crc32(&task.id))
                })
                .map(|task| (task, 0))
        };
        let Some((task, progress)) = known.first().copied().or_else(unlisted) else {
            if running.is_empty() && objective.turn_in.is_some() {
                self.enter(Stage::ToTurnIn, now_ms);
                return Ok(QuestNext::Stand);
            }
            return self.stall(None, now_ms).map(|()| QuestNext::Stand);
        };
        self.stall(Some((lowercase_crc32(&task.id), progress)), now_ms)?;
        match &task.kind {
            TaskKind::Kill { .. } if task.places.is_empty() => Err(format!(
                "cannot yet: kill task {} has no place in the data",
                task.id
            )),
            TaskKind::Kill { .. } => self
                .place(task, here, now_ms)
                .map(|at| QuestNext::Fight { at }),
            TaskKind::Talk { npc, topic } => {
                let npc = self
                    .guide
                    .npc(npc)
                    .cloned()
                    .ok_or_else(|| format!("the NPC {npc} of task {} has no place", task.id))?;
                let talk = topic
                    .as_deref()
                    .map_or(Talk::Plain, |topic| Talk::Topic(lowercase_crc32(topic)));
                self.talk(here, &npc, talk, Stage::Tasks, now_ms)
            }
            TaskKind::Go => self.go(task, here, now_ms),
            // The server runs these (achievement unlocks, timers, game events): the bot waits,
            // and the stall check ends one that never moves.
            TaskKind::Other { .. } => Ok(QuestNext::Stand),
            TaskKind::Interact { .. } | TaskKind::Have { .. } => {
                Err(format!("cannot yet: task {} ({:?})", task.id, task.kind))
            }
        }
    }

    /// The walk of a go-to task: each of its places in turn, until the task counts.
    fn go(&mut self, task: &GuideTask, here: [f32; 2], now_ms: u64) -> Result<QuestNext, String> {
        let place = self.place(task, here, now_ms)?;
        Ok(if distance(here, place) > GO_REACH_M {
            QuestNext::Walk {
                to: place,
                arrive_m: GO_REACH_M,
            }
        } else {
            QuestNext::Stand
        })
    }

    /// The place of `task` the bot tries now: a go-to task's places in their order, a kill
    /// task's nearest untried place. After a wait there with no progress (the progress resets
    /// the wait) the bot tries the next one; a kill task starts over after its last place, as
    /// its enemies spawn again.
    fn place(&mut self, task: &GuideTask, here: [f32; 2], now_ms: u64) -> Result<[f32; 2], String> {
        let kill = matches!(task.kind, TaskKind::Kill { .. });
        let (reach_m, wait_ms) = if kill {
            (KILL_AREA_M, KILL_WAIT_MS)
        } else {
            (GO_REACH_M, GO_WAIT_MS)
        };
        let (tried, arrived_ms) = &mut self.places;
        if kill && tried.len() >= task.places.len() {
            tried.clear();
        }
        let untried = (0..task.places.len()).filter(|index| !tried.contains(index));
        let next = if kill {
            untried.min_by(|a, b| {
                distance(here, task.places[*a]).total_cmp(&distance(here, task.places[*b]))
            })
        } else {
            untried.min()
        };
        let Some(index) = next else {
            return Err(format!(
                "task {} did not count at any of its {} places",
                task.id,
                task.places.len()
            ));
        };
        let place = task.places[index];
        if distance(here, place) > reach_m {
            *arrived_ms = None;
        } else if now_ms.saturating_sub(*arrived_ms.get_or_insert(now_ms)) >= wait_ms {
            tried.push(index);
            *arrived_ms = None;
        }
        Ok(place)
    }

    /// Fails when the task `task` (its CRC-32 and progress; `None`: no task the guide knows)
    /// made no progress for [`TASK_STALL_MS`].
    fn stall(&mut self, task: Option<(u32, u32)>, now_ms: u64) -> Result<(), String> {
        let (crc, progress) = task.unwrap_or_default();
        let same = self
            .progress
            .is_some_and(|(held_crc, held, _)| held_crc == crc && held == progress);
        if !same {
            let same_task = self
                .progress
                .is_some_and(|(held_crc, _, _)| held_crc == crc);
            if !same_task {
                self.places.0.clear();
            }
            self.places.1 = None;
            self.progress = Some((crc, progress, now_ms));
            return Ok(());
        }
        let since = self.progress.map_or(now_ms, |(_, _, since)| since);
        if now_ms.saturating_sub(since) >= TASK_STALL_MS {
            return Err(match task {
                Some(_) => "a task made no progress".to_owned(),
                None => "no task the guide knows runs, and it did not end".to_owned(),
            });
        }
        Ok(())
    }

    /// The walk to `npc` and the talk `talk` with it; after the talk the objective is at `then`.
    fn talk(
        &mut self,
        here: [f32; 2],
        npc: &GuideNpc,
        talk: Talk,
        then: Stage,
        now_ms: u64,
    ) -> Result<QuestNext, String> {
        let place = flat(npc.place);
        if distance(here, place) > TALK_REACH_M {
            return Ok(QuestNext::Walk {
                to: place,
                arrive_m: TALK_REACH_M,
            });
        }
        let Some(actor) = npc.actor else {
            return Err(format!(
                "the NPC {} has no actor id in the quest guide",
                npc.id
            ));
        };
        let recipe = match talk {
            Talk::Topic(_) => TOPIC_RECIPE,
            Talk::Accept(_) | Talk::HandIn(_) | Talk::Plain => TALK_RECIPE,
        };
        let choices = self.talk_choices(actor_raw_id(actor), &npc.name, talk);
        self.enter(then, now_ms);
        Ok(QuestNext::Play {
            recipe,
            choices,
            face: place,
        })
    }

    /// The choices of the talk `talk` with the object `target` named `name`: the interaction
    /// names it, its end names the same interaction, and the talk's own messages carry the
    /// objective or the topic; the messages the talk does not have stay out. The bot pins no
    /// objective (1458 stays out).
    fn talk_choices(&mut self, target: [u8; RAW_ID_LEN], name: &str, talk: Talk) -> Choices {
        let target_entity = facet_of_raw_id(&target);
        let interaction = self.rng.next();
        let request = InteractionRequest {
            target,
            target_entity,
            interaction,
            kind: TALK_KIND,
            gatherable: None,
        };
        let mut fills = vec![(
            CANCEL_INTERACTION_TYPE_INDEX,
            Fill::InteractionEnd {
                target,
                target_entity,
                interaction,
            },
        )];
        let mut left_out = vec![UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX];
        match talk {
            Talk::Accept(objective) => {
                fills.push((ACCEPT_OBJECTIVE_TYPE_INDEX, Fill::Objective(objective)));
                left_out.push(COMPLETE_OBJECTIVE_TYPE_INDEX);
            }
            Talk::HandIn(objective) => {
                fills.push((COMPLETE_OBJECTIVE_TYPE_INDEX, Fill::Objective(objective)));
                left_out.push(ACCEPT_OBJECTIVE_TYPE_INDEX);
            }
            Talk::Topic(topic) => {
                fills.push((REQUEST_TOPIC_TYPE_INDEX, Fill::Topic(topic)));
                fills.push((FINISHED_TOPICS_TYPE_INDEX, Fill::Topic(topic)));
            }
            Talk::Plain => {
                left_out.extend([ACCEPT_OBJECTIVE_TYPE_INDEX, COMPLETE_OBJECTIVE_TYPE_INDEX]);
            }
        }
        Choices {
            interaction: Bit8::of_interaction(request, name.as_bytes()).ok(),
            fills,
            left_out,
        }
    }

    /// Stands for the answer to a talk; fails with `why` after [`ANSWER_WAIT_MS`].
    fn wait_answer(&self, id: &str, why: &str, now_ms: u64) -> Result<QuestNext, String> {
        if now_ms.saturating_sub(self.since_ms) >= ANSWER_WAIT_MS {
            return Err(format!("{why} ({id})"));
        }
        Ok(QuestNext::Stand)
    }

    fn enter(&mut self, stage: Stage, now_ms: u64) {
        self.stage = stage;
        self.since_ms = now_ms;
    }

    /// Ends objective `id` with the report line `why` and goes on to the next one.
    fn finish(&mut self, id: &str, why: &str) {
        self.lines.push(format!("{id}: {why}"));
        self.list.pop_front();
        self.stage = Stage::Start;
        self.progress = None;
        self.places = (Vec::new(), None);
    }
}

/// East and north of `place`, m.
const fn flat(place: [f32; 3]) -> [f32; 2] {
    [place[0], place[1]]
}

/// The id a talk request names an NPC by: the little-endian bytes of its slice's GDE id
/// ([`GuideNpc::actor`]), then 8 zero bytes (the open-world form of a level entity's id).
fn actor_raw_id(actor: u64) -> [u8; RAW_ID_LEN] {
    let mut id = [0; RAW_ID_LEN];
    id[..ACTOR_ID_LEN].copy_from_slice(&actor.to_le_bytes());
    id
}

/// The achievements a `RequiredAchievementExpression` needs: every name in it that is not
/// negated (`A && !B || (C)` needs `A` and `C`). An `||` asks for one of its names; the list
/// order waits for all of them, which only moves the objective later.
fn needed_achievements(expression: &str) -> impl Iterator<Item = &str> {
    expression
        .split(|c: char| {
            !(c.is_ascii_alphanumeric() || c == ACHIEVEMENT_NAME_MARK || c == NEGATION)
        })
        .filter(|name| !name.is_empty() && !name.starts_with(NEGATION))
}

#[cfg(test)]
mod tests {
    use nw_messages::objectives::TaskEntry;

    use super::*;

    const QUEST: &str = "01_Intro";
    const KILL: &str = "01_Intro_Kill";
    const GIVER: &str = "01_Giver";
    const GIVER_ACTOR: u64 = 0xcd48_5509_1949_635f;
    const INSTANCE: u64 = 77;
    const GIVER_PLACE: [f32; 3] = [100.0, 0.0, 0.0];
    const KILL_PLACE: [f32; 2] = [0.0, 200.0];

    fn objective(id: &str, need: Option<&str>, gives: Option<&str>) -> GuideObjective {
        GuideObjective {
            id: id.to_owned(),
            kind: MAIN_STORY_KIND.to_owned(),
            required_level: None,
            required_achievement: need.map(str::to_owned),
            achievement: gives.map(str::to_owned),
            next: None,
            givers: vec![GIVER.to_owned()],
            turn_in: Some(GIVER.to_owned()),
            tasks: vec![GuideTask {
                id: KILL.to_owned(),
                kind: TaskKind::Kill {
                    enemy: "Grunt".to_owned(),
                },
                count: 2,
                places: vec![KILL_PLACE],
            }],
        }
    }

    fn guide() -> Arc<QuestGuide> {
        Arc::new(QuestGuide {
            level: "level".to_owned(),
            objectives: vec![objective(QUEST, None, None)],
            npcs: vec![GuideNpc {
                id: GIVER.to_owned(),
                name: "@01_Giver".to_owned(),
                place: GIVER_PLACE,
                actor: Some(GIVER_ACTOR),
            }],
        })
    }

    fn active(state: TaskWireState) -> World {
        World::with_objectives(
            vec![ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE)],
            vec![TaskEntry {
                instance: INSTANCE,
                index: 1,
                task: lowercase_crc32(KILL),
                progress: 0,
                state,
            }],
        )
    }

    #[test]
    fn the_main_story_follows_its_achievements() {
        let guide = QuestGuide {
            objectives: vec![
                GuideObjective {
                    required_level: Some(60),
                    ..objective("late", None, None)
                },
                objective("third", Some("Second_done && !Archetype_Musketeer"), None),
                objective(
                    "second",
                    Some("(first_done || other_done)"),
                    Some("second_done"),
                ),
                objective("first", None, Some("first_done")),
                GuideObjective {
                    kind: "Side".to_owned(),
                    ..objective("side", None, None)
                },
            ],
            ..QuestGuide::default()
        };
        assert_eq!(
            Quester::list_of_kind(&guide, MAIN_STORY_KIND),
            vec!["first", "second", "third", "late"]
        );
    }

    #[test]
    fn a_bot_plays_the_objective_the_server_gave_it_first() {
        let mut quester = Quester::new(guide(), vec!["other".to_owned(), QUEST.to_owned()], 3);
        let world = World::with_objectives(
            vec![ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE)],
            Vec::new(),
        );
        assert_eq!(
            quester.step(&world, [0.0, 0.0], 0),
            QuestNext::Fight { at: KILL_PLACE },
            "no task has progress yet, so the server lists none: the bot plays the first one"
        );
        assert!(quester.lines().is_empty(), "no objective ended");
        assert_eq!(
            quester.in_hand(),
            Some(format!(
                "{QUEST}: in hand (Tasks; 0 task states; last Fight {{ at: {KILL_PLACE:?} }})"
            ))
        );
    }

    #[test]
    fn a_kill_task_tries_its_next_place_when_no_enemy_dies() {
        const EMPTY_PLACE: [f32; 2] = [0.0, 100.0];
        let mut guide = Arc::unwrap_or_clone(guide());
        guide.objectives[0].tasks[0].places = vec![KILL_PLACE, EMPTY_PLACE];
        let mut quester = Quester::new(Arc::new(guide), vec![QUEST.to_owned()], 3);
        let world = World::with_objectives(
            vec![ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE)],
            Vec::new(),
        );
        assert_eq!(
            quester.step(&world, EMPTY_PLACE, 0),
            QuestNext::Fight { at: EMPTY_PLACE },
            "the nearest place first"
        );
        assert_eq!(
            quester.step(&world, EMPTY_PLACE, KILL_WAIT_MS - 1),
            QuestNext::Fight { at: EMPTY_PLACE }
        );
        quester.step(&world, EMPTY_PLACE, KILL_WAIT_MS);
        assert_eq!(
            quester.step(&world, EMPTY_PLACE, KILL_WAIT_MS + 1),
            QuestNext::Fight { at: KILL_PLACE },
            "no kill there for the wait: the next place"
        );
        quester.step(&world, KILL_PLACE, KILL_WAIT_MS + 2);
        quester.step(&world, KILL_PLACE, 2 * KILL_WAIT_MS + 2);
        assert_eq!(
            quester.step(&world, KILL_PLACE, 2 * KILL_WAIT_MS + 3),
            QuestNext::Fight { at: KILL_PLACE },
            "after the last place it starts over, nearest first"
        );
    }

    #[test]
    fn a_bot_takes_plays_and_hands_in_a_kill_quest() {
        let mut quester = Quester::new(guide(), vec![QUEST.to_owned()], 3);
        let far = [0.0, 0.0];
        let at_giver = [GIVER_PLACE[0], GIVER_PLACE[1]];
        assert_eq!(
            quester.step(&World::default(), far, 0),
            QuestNext::Walk {
                to: at_giver,
                arrive_m: TALK_REACH_M
            }
        );
        let QuestNext::Play {
            recipe, choices, ..
        } = quester.step(&World::default(), at_giver, 1)
        else {
            panic!("the bot talks with the giver");
        };
        assert_eq!(recipe, TALK_RECIPE);
        assert_eq!(
            choices.fill(ACCEPT_OBJECTIVE_TYPE_INDEX),
            Some(&Fill::Objective(lowercase_crc32(QUEST)))
        );
        assert!(!choices.sends(COMPLETE_OBJECTIVE_TYPE_INDEX));
        assert!(!choices.sends(UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX));
        let named = choices
            .interaction
            .as_ref()
            .and_then(Bit8::interaction)
            .expect("the talk names the NPC");
        assert_eq!(named.target, actor_raw_id(GIVER_ACTOR));
        assert_eq!(named.target[..ACTOR_ID_LEN], GIVER_ACTOR.to_le_bytes());
        assert_eq!(named.kind, TALK_KIND);
        assert_eq!(
            quester.step(&World::default(), at_giver, 2),
            QuestNext::Stand
        );
        assert_eq!(
            quester.step(&active(TaskWireState::Active), at_giver, 3),
            QuestNext::Fight { at: KILL_PLACE }
        );
        assert_eq!(
            quester.step(&active(TaskWireState::Complete), KILL_PLACE, 4),
            QuestNext::Stand,
            "the kills counted: the bot turns to the turn-in NPC"
        );
        let world = active(TaskWireState::Complete);
        let QuestNext::Play { choices, .. } = quester.step(&world, at_giver, 5) else {
            panic!("the bot hands the quest in");
        };
        assert_eq!(
            choices.fill(COMPLETE_OBJECTIVE_TYPE_INDEX),
            Some(&Fill::Objective(lowercase_crc32(QUEST)))
        );
        assert!(!choices.sends(ACCEPT_OBJECTIVE_TYPE_INDEX));
        assert_eq!(
            quester.step(&World::default(), at_giver, 6),
            QuestNext::Done
        );
        assert_eq!(quester.lines(), [format!("{QUEST}: done")]);
        assert!(quester.done());
    }

    #[test]
    fn an_objective_the_bot_cannot_play_says_why_and_the_next_one_starts() {
        let mut no_actor = (*guide()).clone();
        no_actor.npcs[0].actor = None;
        let mut quester = Quester::new(
            Arc::new(no_actor),
            vec!["missing".to_owned(), QUEST.to_owned()],
            3,
        );
        let at_giver = [GIVER_PLACE[0], GIVER_PLACE[1]];
        assert_eq!(
            quester.step(&World::default(), at_giver, 0),
            QuestNext::Done
        );
        assert_eq!(
            quester.lines(),
            [
                "missing: not in the quest guide".to_owned(),
                format!("{QUEST}: the NPC {GIVER} has no actor id in the quest guide"),
            ]
        );
    }

    #[test]
    fn a_bot_plays_its_kill_before_a_server_task_and_waits_on_a_server_task_alone() {
        const UNLOCK: &str = "01_Intro_Unlock";
        let mut with_unlock = objective(QUEST, None, None);
        with_unlock.tasks.insert(
            0,
            GuideTask {
                id: UNLOCK.to_owned(),
                kind: TaskKind::Other {
                    name: "TaskUnlockAchievement".to_owned(),
                },
                count: 1,
                places: Vec::new(),
            },
        );
        let guide = Arc::new(QuestGuide {
            objectives: vec![with_unlock],
            ..(*guide()).clone()
        });
        let entry = |index, task: &str| TaskEntry {
            instance: INSTANCE,
            index,
            task: lowercase_crc32(task),
            progress: 0,
            state: TaskWireState::Active,
        };
        let record = || vec![ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE)];
        let mut quester = Quester::new(Arc::clone(&guide), vec![QUEST.to_owned()], 3);
        let both = World::with_objectives(record(), vec![entry(0, UNLOCK), entry(1, KILL)]);
        assert_eq!(
            quester.step(&both, KILL_PLACE, 0),
            QuestNext::Fight { at: KILL_PLACE }
        );
        let unlock_alone = World::with_objectives(record(), vec![entry(0, UNLOCK)]);
        assert_eq!(quester.step(&unlock_alone, KILL_PLACE, 1), QuestNext::Stand);
        assert!(
            quester.lines().is_empty(),
            "the bot waits on the server's task"
        );
    }

    #[test]
    fn a_task_with_no_progress_stops_its_objective() {
        let mut quester = Quester::new(guide(), vec![QUEST.to_owned()], 3);
        let world = active(TaskWireState::Active);
        assert_eq!(
            quester.step(&world, KILL_PLACE, 0),
            QuestNext::Fight { at: KILL_PLACE }
        );
        assert_eq!(
            quester.step(&world, KILL_PLACE, TASK_STALL_MS),
            QuestNext::Done
        );
        assert_eq!(
            quester.lines(),
            [format!("{QUEST}: a task made no progress")]
        );
    }
}
