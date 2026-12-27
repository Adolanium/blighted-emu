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

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::player_builds::PlayerBuilds;
use nw_formats::quest_guide::{
    FactionNeed, GuideMission, GuideNpc, GuideObject, GuideObjective, GuideSource, GuideTask,
    QuestGuide, ServiceKind, TaskKind,
};
use nw_messages::RAW_ID_LEN;
use nw_messages::client_input::{Bit8, InteractionRequest, TALK_KIND};
use nw_messages::conversation_client::{
    COMPLETE_OBJECTIVE_TYPE_INDEX as HAND_IN_MISSION_TYPE_INDEX, FINISHED_TOPICS_TYPE_INDEX,
    REQUEST_TOPIC_TYPE_INDEX, SELECT_OBJECTIVE_TYPE_INDEX,
};
use nw_messages::facet::{
    ACCEPT_OBJECTIVE_TYPE_INDEX, CANCEL_INTERACTION_TYPE_INDEX, CINEMATIC_ENDED_TYPE_INDEX,
    CINEMATIC_STARTED_TYPE_INDEX, COMPLETE_OBJECTIVE_TYPE_INDEX, CUTSCENE_STARTED_TYPE_INDEX,
    QTE_COMPLETED_TYPE_INDEX, REQUEST_CUTSCENE_TYPE_INDEX, RETURN_TO_MAIN_WORLD_TYPE_INDEX,
    SET_FACTION_TYPE_INDEX, UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX,
};
use nw_messages::facet_of_raw_id;
use nw_messages::level_info::{OPEN_WORLD_LEVEL, TUTORIAL_LEVEL};
use nw_messages::objectives::{ObjectiveRecord, TaskEntry, TaskWireState};

use crate::brain::distance;
use crate::diary::Diary;
use crate::dungeon::WayIn;
use crate::errand::{
    Approach, Counter, Errands, KILL_ROUNDS, ObjectUse, RoundRule, Rounds, Scene, object_raw_id,
};
use crate::events::{place_of_reward, work_at};
use crate::fish::Fisher;
use crate::gates::GateKeeper;
use crate::gunner::Gunner;
use crate::matches::{EXPEDITION_PREFIX, TeamWork, battle, own_raid};
use crate::musician::Musician;
use crate::outpost;
use crate::pick::{ARTIFACT_KIND, Pick, hunting_place};
use crate::sends::{Choices, Fill};
use crate::tour::Tour;
use crate::wall_cannon::WallCannon;
use crate::war;
use crate::ways::{Goal, Way};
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
/// How near the mark of a go-to task the bot walks, m: the area around it may be thin (that of
/// the tutorial's chest is 3 m deep).
const GO_MARK_M: f32 = 1.0;
/// How far from the place of a tutorial fight its enemy may lie dead, m (the captain's arena).
const FIGHT_PLACE_M: f32 = 30.0;
/// How far off the next mark of a quest may be for the bot to walk on to it, m (the marks of the
/// tutorial's ruins are up to 27 m apart).
const WALK_ON_M: f32 = 60.0;
/// The wait at a go-to place for the task to count before the bot tries the next place, ms.
pub const GO_WAIT_MS: u64 = 10_000;
/// How long a go-to task that did not count at its mark goes on before the bot plays the other
/// branch open beside it, ms (live 2026-12-25 22:19:17 UTC: 10 minutes at a wall that the cannon
/// of the other branch opens).
pub const GO_ON_MS: u64 = 30_000;
/// The `KillEnemyType` of a player.
const PLAYER_ENEMY: &str = "Player";
/// The game events of a fight with players that a task counts.
const PLAYER_EVENTS: [&str; 2] = ["PlayerKill", "PvP_FortTakeover"];
/// The trade skill a bot trains with its pole.
const FISHING_SKILL: &str = "Fishing";
/// How near its start a quick course runs, m (Observed: retail `EF_Tour_0` ran 60 m from it).
const COURSE_START_M: f32 = 40.0;
/// How long the bot waits near the start of a quick course for it to run, ms (Observed: retail
/// `EF_Tour_0` ran 1 s after the player sat on its mount).
const COURSE_START_WAIT_MS: u64 = 30_000;
/// A task with no progress for this long stops the objective, ms.
pub const TASK_STALL_MS: u64 = 600_000;
/// A bot that picks its own quests puts one aside when it died this often on it with no progress
/// (our choice; live 2026-12-26 02:51 to 03:20 UTC: 33 deaths on the way to one quest, each after
/// the walk back to the same camp).
const MOST_DEATHS: u32 = 3;
/// A kill task's bot fights the enemies within this distance of the task's place, m.
pub const KILL_AREA_M: f32 = 40.0;
/// The wait at a kill place with no kill before the bot tries the next place, ms (Inferred: a
/// fight with one enemy ends within it; live 2026-12-14: a kill place of the guide had no enemy).
pub const KILL_WAIT_MS: u64 = 60_000;
/// How far out of a place the bot walks to leave it, m (Inferred: past the radius of the quest
/// volumes of the leave tasks).
pub const LEAVE_M: f32 = 80.0;
/// The depth of an errand a task starts.
pub(crate) const FIRST_DEPTH: usize = 0;
/// How long the bot waits for a task to count after its one act, ms.
const ACT_AGAIN_MS: u64 = 10_000;
/// The recipe of a video the client plays, from its start to its end.
const CINEMATIC_RECIPE: &str = "watch_cinematic";
/// The start (6606) and the end (6542) of a video.
pub const CINEMATIC_MESSAGES: [u64; 2] = [CINEMATIC_STARTED_TYPE_INDEX, CINEMATIC_ENDED_TYPE_INDEX];
/// The recipe and the sequence of the block lesson of the tutorial (retail: the same
/// sequence in 18 of 18 lessons of 10 ledgers; its name is Unknown), and its last video with the
/// recipe that plays it and leaves for the open world (502).
const LESSON_RECIPE: &str = "tutorial_lesson";
const BLOCK_LESSON: u32 = 0xf9d8_0a82;
const LAST_VIDEO: &str = "FTUE_Rez";
const LEAVE_TUTORIAL_RECIPE: &str = "leave_tutorial";
/// The recipe of the way out of the tutorial before its end.
pub(crate) const SKIP_TUTORIAL_RECIPE: &str = "skip_tutorial";
/// How long the bot waits for the open world after it asked for it, ms (our choice: the server
/// takes no request before its first time answer).
const SKIP_AGAIN_MS: u64 = 10_000;
/// The recipe of a cutscene, from the request to its end, and the messages that name it.
const CUTSCENE_RECIPE: &str = "watch_cutscene";
const CUTSCENE_MESSAGES: [u64; 2] = [REQUEST_CUTSCENE_TYPE_INDEX, CUTSCENE_STARTED_TYPE_INDEX];
/// The recipes of an open mission board: the take of an offered mission and the hand-in of a
/// finished one.
pub const MISSION_TAKE_RECIPE: &str = "mission_take";
/// The recipe that hands in a mission.
pub const MISSION_HAND_IN_RECIPE: &str = "mission_hand_in";
/// The interact tags of the hand-in of a mission at its board.
const HAND_IN_TAGS: [&str; 2] = ["ReturnToGiver", "ReturnToAnyGiver"];
/// How long after a round at the board the bot looks for new missions, ms (Inferred: retail
/// offered new ones in a later hour, and the missions of one round take most of it).
const BOARD_AGAIN_MS: u64 = 3_600_000;
/// The recipe of an emote.
pub const EMOTE_RECIPE: &str = "emote";
/// The emote of a task that asks for any: the wave, which every character has for free
/// (`Emote_Wave` of the emote table).
const ANY_EMOTE: &str = "Emote_Wave";
/// The recipe of the talk with a recruiter that joins its faction.
const FACTION_RECIPE: &str = "faction_pick";
/// The mission of an objective that is none.
const NO_MISSION: u32 = 0;
/// Milliseconds in a second.
const MS_PER_S: u64 = 1_000;
/// The report line of an objective that ended as it should.
const DONE: &str = "done";
/// The `Type` of the main story objectives.
pub const MAIN_STORY_KIND: &str = "MainStoryQuest";
/// The negation of an achievement expression (`!Archetype_Warmonger`).
const NEGATION: char = '!';
/// The one sign in an achievement name besides letters and digits.
const ACHIEVEMENT_NAME_MARK: char = '_';

/// What the quests ask of the body next.
#[derive(Debug, Clone, PartialEq)]
pub enum QuestNext {
    /// Walk to `to` until within `arrive_m`, on its floor.
    Walk {
        /// The place.
        to: Goal,
        /// How near counts as there, m.
        arrive_m: f32,
    },
    /// Go through the next node of a quick course, with no stop for an enemy.
    Race {
        /// The node, east and north, m.
        to: [f32; 2],
        /// Whether on the mount.
        mounted: bool,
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
        /// How long the recipe's stretched run holds, ms; `None`: as retail played it.
        hold_ms: Option<u64>,
    },
    /// Hit the object at `at` with the weapon.
    Strike {
        /// The object's place.
        at: [f32; 2],
    },
    /// Do `act` with the item of client item index `index` in the bag.
    Item {
        /// What to do.
        act: ItemAct,
        /// The client item index.
        index: u32,
    },
    /// Enter the game mode `mode` and play it.
    Enter {
        /// `GameModeID`.
        mode: String,
        /// How the bot comes into it.
        way_in: WayIn,
        /// Bots of the group that goes; [`crate::pairs::ALONE`] for the bot by itself.
        group_size: usize,
    },
    /// Stand and wait for the server.
    Stand,
    /// Every objective of the list was played.
    Done,
}

impl QuestNext {
    /// The step in few words, for the diary.
    fn brief(&self) -> String {
        match self {
            Self::Walk {
                to: Goal { place: [x, y], .. },
                ..
            } => format!("walk to ({x:.1}, {y:.1})"),
            Self::Fight { at: [x, y] } => format!("fight at ({x:.1}, {y:.1})"),
            Self::Play { recipe, .. } => format!("play {recipe}"),
            step => format!("{step:?}"),
        }
    }
}

/// What a player does with an item of the bag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAct {
    /// Wear it.
    Wear,
    /// Use it.
    Use,
    /// Salvage it.
    Salvage,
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

/// The quest guide of each level, by its folder name (`ftue_v2`).
pub type LevelGuides = BTreeMap<String, Arc<QuestGuide>>;

/// The quests of one bot.
#[derive(Debug, Clone)]
pub struct Quester {
    /// The guide of the level the bot is in.
    guide: Arc<QuestGuide>,
    /// The guide of each level, by its folder name.
    guides: Arc<LevelGuides>,
    list: VecDeque<String>,
    /// The bot picks its next quest itself once the list is played.
    pick: Option<Pick>,
    stage: Stage,
    /// When the current stage started, ms.
    since_ms: u64,
    /// The task the bot plays, its progress, and since when that progress holds, ms.
    progress: Option<(u32, u32, u64)>,
    /// Its approach to the place of that task: the wait for progress starts over as it comes
    /// nearer.
    approach: Option<Approach>,
    /// The rounds of the current task's places.
    rounds: Rounds,
    /// The tasks of the objective in hand (CRC-32) that made no progress for [`TASK_STALL_MS`].
    stalled: Vec<u32>,
    /// How often the bot died on the objective in hand since its last progress.
    deaths: u32,
    /// The task (CRC-32) whose one act the bot did last, and until when it waits for the task to
    /// count before it does it again, ms.
    acted: Option<(u32, u64)>,
    /// The missions (CRC-32) the bot asked its board for in this round; `None` with no round.
    asked: Option<Vec<u32>>,
    /// When the next round at the board starts, ms.
    board_from_ms: u64,
    /// The mission instance the bot handed in last, and until when it waits for its end, ms.
    handed_in: Option<(u64, u64)>,
    errands: Errands,
    gates: GateKeeper,
    wall_cannon: WallCannon,
    fisher: Fisher,
    musician: Musician,
    /// The tour of the systems no quest needs, when the bot does one.
    tour: Option<Tour>,
    /// Whether the bot played the key lesson of the tutorial.
    lesson_done: bool,
    /// Whether the bot leaves the tutorial at once.
    skips_tutorial: bool,
    /// When it last asked for that.
    skipped_ms: Option<u64>,
    lines: Vec<String>,
    /// The last step, and how many task states the bot had of the objective then.
    last: Option<(QuestNext, usize)>,
    /// The event task with no place (CRC-32) the bot fights for, and where it stood when it began.
    stand: Option<(u32, [f32; 2])>,
    /// The task of the last step of an objective's tasks.
    task: Option<String>,
    /// Why the tasks before it did not go on in the last step.
    refused: Vec<String>,
    diary: Diary,
}

impl Quester {
    /// The objectives `list` (ids) of `guide`, played in order; interaction ids from `seed`.
    pub fn new(guide: Arc<QuestGuide>, list: Vec<String>, seed: u64) -> Self {
        Self {
            list: list.into(),
            pick: None,
            stage: Stage::Start,
            since_ms: 0,
            progress: None,
            approach: None,
            rounds: Rounds::default(),
            stalled: Vec::new(),
            deaths: 0,
            acted: None,
            asked: None,
            board_from_ms: 0,
            handed_in: None,
            errands: Errands::new(Arc::clone(&guide), seed),
            gates: GateKeeper::default(),
            wall_cannon: WallCannon::default(),
            fisher: Fisher::default(),
            musician: Musician::default(),
            tour: None,
            lesson_done: false,
            skips_tutorial: false,
            skipped_ms: None,
            lines: Vec::new(),
            last: None,
            stand: None,
            task: None,
            refused: Vec::new(),
            diary: Diary::default(),
            guide,
            guides: Arc::default(),
        }
    }

    /// This quester that leaves the tutorial at once.
    #[must_use]
    pub const fn out_of_the_tutorial(mut self) -> Self {
        self.skips_tutorial = true;
        self
    }

    /// This quester with the guide of each level it may enter.
    #[must_use]
    pub fn in_levels(mut self, guides: Arc<LevelGuides>) -> Self {
        self.guides = guides;
        self
    }

    /// The guide of the level the bot is in.
    pub fn guide(&self) -> &QuestGuide {
        &self.guide
    }

    /// Whether the quest guide of the level of `world` has the places of its mobs: the level of a
    /// game mode or the tutorial.
    pub fn knows_instance(&self, world: &World) -> bool {
        world
            .level_folder()
            .and_then(|level| self.guides.get(level))
            .is_some_and(|guide| !guide.enemies.is_empty())
    }

    /// The expedition (`GameModeID`) of the level of `world`, when its quest guide has the places
    /// of its mobs.
    pub fn expedition(&self, world: &World) -> Option<&str> {
        self.guides
            .get(world.level_folder()?)
            .filter(|guide| !guide.enemies.is_empty())?
            .gates
            .iter()
            .flat_map(|script| &script.modes)
            .find(|mode| mode.starts_with(EXPEDITION_PREFIX))
            .map(String::as_str)
    }

    /// The client item indexes of the artifacts whose own quest is not over: each quest starts
    /// when the bot wears its artifact (`equipping_gear-items` 20.03 s).
    pub fn open_artifacts(&self, world: &World) -> BTreeSet<u32> {
        let guide = self.guides.get(OPEN_WORLD_LEVEL.folder);
        let guide = guide.unwrap_or(&self.guide);
        guide
            .objectives
            .iter()
            .filter(|objective| objective.kind.eq_ignore_ascii_case(ARTIFACT_KIND))
            .filter(|objective| {
                !objective
                    .achievement
                    .as_deref()
                    .and_then(|id| guide.achievement(id))
                    .is_some_and(|bit| world.has_achievement(bit))
            })
            .filter_map(|objective| match &objective.tasks.first()?.kind {
                TaskKind::Equip { item } => guide.item_index(item),
                _ => None,
            })
            .collect()
    }

    /// The next step of the work `work` of the bot's team in a match; `None` when there is none
    /// or the bot has no guide of the level.
    pub fn team_work(
        &mut self,
        work: TeamWork<'_>,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
    ) -> Option<QuestNext> {
        if !self.follow_level(world) {
            return None;
        }
        let guide = Arc::clone(&self.guide);
        let scene = Scene {
            world,
            here,
            now_ms,
            near: &[],
        };
        match work {
            TeamWork::Outpost(once) => {
                outpost::work(&guide, &mut self.errands, &scene, own_raid(world), once)
            }
            TeamWork::Flags(flags) => flags.step(&mut self.errands, &scene),
        }
    }

    /// The next step of the work of a war's side ([`war::work`]); `None` when there is none.
    pub fn war_work(
        &mut self,
        gunner: &mut Gunner,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
    ) -> Option<QuestNext> {
        let scene = Scene {
            world,
            here,
            now_ms,
            near: &[],
        };
        war::work(gunner, &mut self.errands, &scene)
    }

    /// The next step of an outing of the bot, by its `step`; the bot stands in a level it has no
    /// guide of.
    pub fn outing_step(
        &mut self,
        step: impl FnOnce(&QuestGuide, &mut Errands, &Scene<'_>) -> QuestNext,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
    ) -> QuestNext {
        if !self.follow_level(world) {
            return QuestNext::Stand;
        }
        let guide = Arc::clone(&self.guide);
        let scene = Scene {
            world,
            here,
            now_ms,
            near: &[],
        };
        step(&guide, &mut self.errands, &scene)
    }

    /// The step that opens the closed gate on the bot's way `ahead` (east and north, m) in the
    /// game mode `mode` ([`GateKeeper`]); `None` when no gate bars it.
    pub fn open_gate(
        &mut self,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
        mode: &str,
        ahead: &[[f32; 2]],
    ) -> Option<QuestNext> {
        if !self.follow_level(world) {
            return None;
        }
        let guide = Arc::clone(&self.guide);
        let scene = Scene {
            world,
            here,
            now_ms,
            near: &[],
        };
        self.gates
            .step(guide.gates_of(mode)?, &mut self.errands, &scene, ahead)
    }

    /// The step that opens the wall the bot's `way` stopped at ([`WallCannon`]); `None` when it
    /// stopped at none.
    pub fn open_wall(
        &mut self,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
        way: &mut Way,
    ) -> Option<QuestNext> {
        if !self.follow_level(world) {
            return None;
        }
        let guide = Arc::clone(&self.guide);
        let scene = Scene {
            world,
            here,
            now_ms,
            near: &[],
        };
        self.wall_cannon
            .step(&guide, &mut self.errands, &scene, way)
    }

    /// What the bot tries for the gates of the game mode it plays.
    pub const fn gates(&self) -> &GateKeeper {
        &self.gates
    }

    /// The bot is in no game mode: the next one's gates start over.
    pub fn leave_gates(&mut self) {
        self.gates.leave();
    }

    /// Takes the guide of the level the character of `world` is in; whether there is one.
    fn follow_level(&mut self, world: &World) -> bool {
        let Some(level) = world.level_folder() else {
            return true;
        };
        if self.guide.level == level {
            return true;
        }
        let Some(guide) = self.guides.get(level) else {
            return false;
        };
        self.guide = Arc::clone(guide);
        self.errands.enter_level(Arc::clone(guide));
        self.wall_cannon = WallCannon::default();
        self.stage = Stage::Start;
        self.start_over();
        if self.pick.is_some() {
            self.pick = Some(Pick::default());
        }
        true
    }

    /// Forgets what the bot tried for the objective in hand.
    fn start_over(&mut self) {
        self.progress = None;
        self.rounds = Rounds::default();
        self.stalled.clear();
        self.deaths = 0;
        self.stand = None;
    }

    /// The bot died at `now_ms`. The quest in hand is too hard for now when that happens too often:
    /// a bot that picks its own quests goes on with another one.
    pub fn died(&mut self, now_ms: u64) {
        if self.stage == Stage::Start || self.pick.is_none() {
            return;
        }
        self.deaths += 1;
        if self.deaths >= MOST_DEATHS
            && let Some(id) = self.list.front().cloned()
        {
            let why = format!("the bot died {MOST_DEATHS} times and made no progress");
            self.finish(&id, &why, now_ms);
        }
    }

    /// This quester that goes on with quests it picks itself ([`Pick`]) once its list is played.
    #[must_use]
    pub fn on_its_own(mut self) -> Self {
        self.pick = Some(Pick::default());
        self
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
        let active = self
            .list
            .iter()
            .position(|id| !self.waits_outside(id) && record_of(&self.guide, world, id).is_some());
        if let Some(index) = active.filter(|index| *index > 0)
            && let Some(id) = self.list.remove(index)
        {
            self.list.push_front(id);
        }
    }

    /// Whether the objective `id` waits until the bot is back in the open world: the instance it is
    /// in does not know it.
    fn waits_outside(&self, id: &str) -> bool {
        let knows =
            |guide: &QuestGuide| guide.objective(id).is_some() || guide.mission(id).is_some();
        self.guide.level != OPEN_WORLD_LEVEL.folder
            && !knows(&self.guide)
            && self
                .guides
                .get(OPEN_WORLD_LEVEL.folder)
                .is_some_and(|guide| knows(guide))
    }

    /// Moves the first objective of the list that the bot can play where it is to the front.
    fn playable_first(&mut self) {
        let playable = self.list.iter().position(|id| !self.waits_outside(id));
        if let Some(id) = playable.and_then(|index| self.list.remove(index)) {
            self.list.push_front(id);
        }
    }

    /// The next step of the fishing at the nearest of `spots`; `None` with no spot.
    fn fish(
        &mut self,
        world: &World,
        spots: impl Iterator<Item = [f32; 2]>,
        here: [f32; 2],
        now_ms: u64,
    ) -> Option<QuestNext> {
        let spot = spots.min_by(|a, b| distance(here, *a).total_cmp(&distance(here, *b)))?;
        Some(self.fisher.next(world.fishing(), spot, here, now_ms))
    }

    /// The step the bot was asked for cannot be done, because of `why`: the task in hand counts
    /// as stalled, and the objective goes on with its other tasks.
    pub fn failed(&mut self, why: &str) {
        if let (Some(id), Some((task, _, _))) = (self.list.front(), self.progress) {
            self.lines.push(format!("{id}: a step failed: {why}"));
            self.stalled.push(task);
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
        self.list.is_empty() && self.pick.is_none()
    }

    /// This quester that also does the tour, one stop at a time between its quests, with the item
    /// table `items`.
    #[must_use]
    pub fn on_tour(mut self, items: Option<Arc<PlayerBuilds>>) -> Self {
        self.tour = Some(Tour::new(items));
        self
    }

    /// The report lines of the nodes and recipes the bot turned down.
    pub fn errand_lines(&self) -> impl Iterator<Item = String> + '_ {
        self.errands.lines()
    }

    /// What the bot decided and when ([`Diary`]).
    pub const fn diary(&self) -> &Diary {
        &self.diary
    }

    /// Whether the tour is between two acts of a stop.
    pub fn tour_acts(&self, now_ms: u64) -> bool {
        self.tour.as_ref().is_some_and(|tour| tour.acts(now_ms))
    }

    /// The report lines of the tour.
    pub fn tour_lines(&self) -> Vec<String> {
        self.tour.as_ref().map(Tour::lines).unwrap_or_default()
    }

    /// The next thing to do at `now_ms`, standing at `here` (east and north, m) in `world`. A bot
    /// that fished puts its pole away before it walks on or waits.
    pub fn step(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> QuestNext {
        self.task = None;
        self.refused.clear();
        let next = self.choose(world, here, now_ms);
        let next = match next {
            QuestNext::Walk { .. } | QuestNext::Stand => self
                .fisher
                .put_away(world.fishing(), here, now_ms)
                .unwrap_or(next),
            _ => next,
        };
        let whose = self.task.as_ref().or(self.list.front());
        let whose = whose.map_or("no quest", String::as_str);
        let refused: String = self
            .refused
            .iter()
            .flat_map(|refused| ["; not ", refused])
            .collect();
        let what = format!("{whose}: {}{refused}", next.brief());
        if let QuestNext::Walk { to, .. } = &next {
            let whose = format!("{whose}{refused}");
            self.diary.note_walk(here, what, whose, to.place);
        } else {
            self.diary.note(here, what);
        }
        next
    }

    /// The way out of the tutorial, again while the bot is still in it.
    fn skip_tutorial(&mut self, here: [f32; 2], now_ms: u64) -> QuestNext {
        let waits = self
            .skipped_ms
            .is_some_and(|skipped_ms| now_ms.saturating_sub(skipped_ms) < SKIP_AGAIN_MS);
        if waits {
            return QuestNext::Stand;
        }
        self.skipped_ms = Some(now_ms);
        QuestNext::Play {
            recipe: SKIP_TUTORIAL_RECIPE,
            choices: Choices {
                fills: vec![(RETURN_TO_MAIN_WORLD_TYPE_INDEX, Fill::SkipTutorial)],
                left_out: vec![CINEMATIC_ENDED_TYPE_INDEX],
                ..Choices::default()
            },
            face: here,
            hold_ms: None,
        }
    }

    /// The next thing the quests and the tour ask for.
    fn choose(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> QuestNext {
        if self.skips_tutorial && world.level_folder() == Some(TUTORIAL_LEVEL.folder) {
            return self.skip_tutorial(here, now_ms);
        }
        if !self.follow_level(world) {
            return QuestNext::Fight { at: here };
        }
        if let Some(close) = self.errands.leave_board(here) {
            return close;
        }
        if self.stage == Stage::Start
            && self.guide.level == OPEN_WORLD_LEVEL.folder
            && let Some(tour) = self.tour.as_mut()
        {
            let scene = Scene {
                world,
                here,
                now_ms,
                near: &[],
            };
            if let Some(next) = tour.step(&mut self.errands, &scene) {
                return next;
            }
        }
        loop {
            if self.stage == Stage::Start {
                self.playable_first();
                self.active_first(world);
            }
            let guide = Arc::clone(&self.guide);
            let playable = |quester: &Self| {
                let first = quester.list.front();
                first.filter(|id| !quester.waits_outside(id)).cloned()
            };
            if playable(self).is_none()
                && let Some(pick) = self.pick.as_mut()
            {
                let picked = pick.next(&guide, world, here, now_ms);
                let before_the_board = self.asked.is_none()
                    && picked
                        .as_deref()
                        .is_some_and(|id| comes_first(&guide, world, id));
                if !before_the_board && let Some(next) = self.board_round(world, here, now_ms) {
                    return next;
                }
                if let Some(picked) = picked {
                    self.list.push_front(picked);
                }
            }
            let Some(id) = playable(self) else {
                // An instance with no quest in it: the bot clears it.
                let foes = self.rounds.next(&guide.enemies, KILL_ROUNDS, here, now_ms);
                if let Some(at) = foes {
                    return QuestNext::Fight { at };
                }
                return match (&self.pick, hunting_place(&guide, world, here)) {
                    (None, _) => QuestNext::Done,
                    (Some(_), Some(at)) => QuestNext::Fight { at },
                    (Some(_), None) => QuestNext::Stand,
                };
            };
            let Some(objective) = guide
                .objective(&id)
                .or_else(|| guide.mission(&id).map(|mission| &mission.objective))
            else {
                self.finish(&id, "not in the quest guide", now_ms);
                continue;
            };
            let crc = lowercase_crc32(&objective.id);
            let active = record_of(&guide, world, &id);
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
                        self.finish(&id, "no NPC with a place offers it", now_ms);
                        continue;
                    };
                    self.talk(
                        world,
                        here,
                        giver,
                        Talk::Accept(crc),
                        Stage::Accepting,
                        now_ms,
                    )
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
                        self.finish(&id, DONE, now_ms);
                        continue;
                    };
                    self.tasks(world, here, objective, record, now_ms)
                }
                Stage::ToTurnIn => {
                    if active.is_none() {
                        self.finish(&id, DONE, now_ms);
                        continue;
                    }
                    let Some(npc) = objective.turn_in.as_deref().and_then(|npc| guide.npc(npc))
                    else {
                        self.finish(&id, "the turn-in NPC has no place", now_ms);
                        continue;
                    };
                    self.talk(
                        world,
                        here,
                        npc,
                        Talk::HandIn(crc),
                        Stage::HandingIn,
                        now_ms,
                    )
                }
                Stage::HandingIn => {
                    if active.is_none() {
                        self.finish(&id, DONE, now_ms);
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
                Err(why) => self.finish(&id, &why, now_ms),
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
        // The server lists a task only once it has progress: with none running, the first task of
        // the tree that is not listed yet is the next one, at 0.
        if known.is_empty() {
            let done: Vec<u32> = mine.iter().map(|entry| entry.task).collect();
            known.extend(
                next_tasks(&objective.tasks, &done)
                    .into_iter()
                    .map(|task| (task, 0)),
            );
        }
        if self.guide.level == TUTORIAL_LEVEL.folder
            && let Some(over) = known
                .iter()
                .map(|(task, _)| *task)
                .find(|task| ended_unkilled(&self.guide, world, task))
        {
            let listed: Vec<u32> = mine
                .iter()
                .map(|entry| entry.task)
                .filter(|listed| *listed != lowercase_crc32(&over.id))
                .collect();
            known = next_tasks(&objective.tasks, &listed)
                .into_iter()
                .filter(|task| task.id != over.id)
                .map(|task| (task, 0))
                .collect();
        }
        if known.is_empty() {
            if running.is_empty() && objective.turn_in.is_some() {
                self.enter(Stage::ToTurnIn, now_ms);
                return Ok(QuestNext::Stand);
            }
            return if self.stalls(0, 0, now_ms) {
                Err("no task the guide knows runs, and it did not end".to_owned())
            } else {
                Ok(QuestNext::Stand)
            };
        }
        let artifact = objective.kind.eq_ignore_ascii_case(ARTIFACT_KIND);
        if artifact {
            known = artifact_tasks(&objective.tasks, &mine);
        }
        // A task the bot plays comes before one the server ends by itself.
        known.sort_by_key(|(task, _)| waits_on_server(task));
        let mut why = None;
        let open: Vec<u32> = known
            .iter()
            .map(|(task, _)| lowercase_crc32(&task.id))
            .collect();
        for (task, progress) in known {
            let crc = lowercase_crc32(&task.id);
            if self.stalled.contains(&crc) {
                continue;
            }
            let stalls = self.stalls(crc, progress, now_ms);
            let gives_way = matches!(task.kind, TaskKind::Go)
                && self
                    .rounds
                    .missed_for(now_ms)
                    .is_some_and(|missed_ms| missed_ms >= GO_ON_MS)
                && open
                    .iter()
                    .any(|other| *other != crc && !self.stalled.contains(other));
            if stalls || gives_way {
                self.stalled.push(crc);
                why.get_or_insert_with(|| format!("task {} made no progress", task.id));
                continue;
            }
            if self
                .acted
                .is_some_and(|(acted, until)| acted == crc && now_ms < until)
            {
                return Ok(QuestNext::Stand);
            }
            match self.play(world, here, task, (record, progress), now_ms) {
                Ok(next) => {
                    if Approach::nears(&mut self.approach, &next, here)
                        && let Some((_, _, since_ms)) = &mut self.progress
                    {
                        *since_ms = now_ms;
                    }
                    if acts_once(&task.kind)
                        && matches!(next, QuestNext::Play { .. } | QuestNext::Item { .. })
                    {
                        self.acted = Some((crc, now_ms + ACT_AGAIN_MS));
                    }
                    self.task = Some(task.id.clone());
                    return Ok(next);
                }
                Err(reason) => {
                    self.refused.push(format!("{}: {reason}", task.id));
                    if artifact {
                        // the other perks are open too, and this one would start their rounds over
                        self.stalled.push(crc);
                    }
                    why.get_or_insert(reason);
                }
            }
        }
        Err(why.unwrap_or_else(|| "no task made progress".to_owned()))
    }

    /// One step of a round at the board of the bot's faction: the way there, then the take of
    /// each offered mission the bot can do; `None` when it is over or not due.
    fn board_round(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> Option<QuestNext> {
        let has_board = self.guide.services.iter().any(|service| {
            service.kind == ServiceKind::FactionBoard && service.faction == Some(world.faction())
        });
        if now_ms < self.board_from_ms || !has_board {
            return None;
        }
        let scene = Scene {
            world,
            here,
            now_ms,
            near: &[],
        };
        let asked = self.asked.get_or_insert_default();
        match self
            .errands
            .open(&scene, Counter::Service(ServiceKind::FactionBoard))
        {
            Ok(Some(next)) => return Some(next),
            Ok(None) => {}
            Err(why) => {
                self.lines.push(format!("the mission board: {why}"));
                self.asked = None;
                self.board_from_ms = now_ms + BOARD_AGAIN_MS;
                return None;
            }
        }
        let offer = world.board_offers().iter().zip(0_u8..).find(|(offer, _)| {
            offer.available
                && !asked.contains(&offer.mission)
                && self
                    .guide
                    .mission_of_crc(offer.mission)
                    .is_some_and(|mission| open_mission(mission, world))
        });
        let Some((offer, index)) = offer else {
            self.asked = None;
            self.board_from_ms = now_ms + BOARD_AGAIN_MS;
            return None;
        };
        asked.push(offer.mission);
        Some(QuestNext::Play {
            recipe: MISSION_TAKE_RECIPE,
            choices: Choices {
                fills: vec![(SELECT_OBJECTIVE_TYPE_INDEX, Fill::Mission(index))],
                ..Choices::default()
            },
            face: here,
            hold_ms: None,
        })
    }

    /// The hand-in of the mission of `record` at its board.
    fn hand_in_mission(
        &mut self,
        scene: &Scene<'_>,
        record: &ObjectiveRecord,
    ) -> Result<QuestNext, String> {
        let board = if record.community_goal {
            ServiceKind::TownBoard
        } else {
            ServiceKind::FactionBoard
        };
        if let Some(next) = self.errands.open(scene, Counter::Service(board))? {
            return Ok(next);
        }
        if self
            .handed_in
            .is_some_and(|(instance, until)| instance == record.instance && scene.now_ms < until)
        {
            return Ok(QuestNext::Stand);
        }
        self.handed_in = Some((record.instance, scene.now_ms + ACT_AGAIN_MS));
        Ok(QuestNext::Play {
            recipe: MISSION_HAND_IN_RECIPE,
            choices: Choices {
                fills: vec![(
                    HAND_IN_MISSION_TYPE_INDEX,
                    Fill::MissionInstance(record.instance),
                )],
                ..Choices::default()
            },
            face: scene.here,
            hold_ms: None,
        })
    }

    /// The next step of `task` of the objective `record`, of which `progress` counted.
    fn play(
        &mut self,
        world: &World,
        here: [f32; 2],
        task: &GuideTask,
        (record, progress): (&ObjectiveRecord, u32),
        now_ms: u64,
    ) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let scene = Scene {
            world,
            here,
            now_ms,
            near: &task.places,
        };
        let missing = task.count.saturating_sub(progress).max(1);
        let in_tutorial = guide.level == TUTORIAL_LEVEL.folder;
        // the places are those of the open world, and only what is done in the game mode counts
        if let Some(mode) = task.mode.as_deref()
            && guide.enemies.is_empty()
            && only_in_mode(&guide, task)
        {
            match self.errands.enter(&scene, mode) {
                Err(why) if matches!(task.kind, TaskKind::Kill { .. }) => return Err(why),
                Err(_) => {}
                next => return next,
            }
        }
        match &task.kind {
            // The first sailor fights only once the client told that the block lesson is over.
            TaskKind::Kill { .. } if in_tutorial && !self.lesson_done => {
                self.lesson_done = true;
                Ok(QuestNext::Play {
                    recipe: LESSON_RECIPE,
                    choices: Choices {
                        fills: vec![(QTE_COMPLETED_TYPE_INDEX, Fill::Prompt(BLOCK_LESSON))],
                        ..Choices::default()
                    },
                    face: here,
                    hold_ms: None,
                })
            }
            TaskKind::CinematicEnd { name }
                if in_tutorial && name.eq_ignore_ascii_case(LAST_VIDEO) =>
            {
                Ok(watch(
                    &scene,
                    LEAVE_TUTORIAL_RECIPE,
                    &CINEMATIC_MESSAGES,
                    name,
                ))
            }
            TaskKind::Interact { tag: Some(tag) }
                if record.mission != NO_MISSION && HAND_IN_TAGS.contains(&tag.as_str()) =>
            {
                self.hand_in_mission(&scene, record)
            }
            TaskKind::Kill { enemy, .. } if enemy == PLAYER_ENEMY => Err(match &task.mode {
                Some(mode) => format!("task {} needs kills of players in {mode}", task.id),
                None => format!("task {} needs kills of players", task.id),
            }),
            TaskKind::Kill { .. } | TaskKind::ControlPoint
                if guide.places_of(task).next().is_some() =>
            {
                let places: Vec<[f32; 2]> = guide.places_of(task).collect();
                self.rounds
                    .next(&places, KILL_ROUNDS, here, now_ms)
                    .map(|at| QuestNext::Fight { at })
                    .ok_or_else(|| format!("task {} has no place", task.id))
            }
            TaskKind::Kill { .. } | TaskKind::Interact { .. } | TaskKind::Cyclic { .. } => self
                .errands
                .work_any(&scene, &task.id, progress, &task.sources, missing),
            TaskKind::Event { event } if PLAYER_EVENTS.contains(&event.as_str()) => {
                Err(format!("task {} needs a fight with players", task.id))
            }
            TaskKind::Event { event } if task.sources.is_empty() => {
                self.fight_for(&scene, task, event, record.mission != NO_MISSION)
            }
            TaskKind::Event { .. } => {
                self.errands
                    .work_any(&scene, &task.id, progress, &task.sources, missing)
            }
            TaskKind::Talk { npc, topic } => {
                let npc = guide
                    .npc(npc)
                    .ok_or_else(|| format!("the NPC {npc} of task {} has no place", task.id))?;
                let talk = topic
                    .as_deref()
                    .map_or(Talk::Plain, |topic| Talk::Topic(lowercase_crc32(topic)));
                self.talk(world, here, npc, talk, Stage::Tasks, now_ms)
            }
            TaskKind::Go => {
                let on = record_objective(&guide, record)
                    .and_then(|objective| walk_on(&objective.tasks, task));
                let places: Vec<_> = task.places.iter().copied().chain(on).collect();
                self.go(task, &places, GO_WAIT_MS, here, now_ms)
            }
            TaskKind::Patrol { seconds } => self.go(
                task,
                &task.places,
                u64::from(*seconds) * MS_PER_S + GO_WAIT_MS,
                here,
                now_ms,
            ),
            TaskKind::Leave => Ok(leave(task, here)),
            TaskKind::Have { item: None } if in_tutorial => self.errands.take_satchel(&scene),
            TaskKind::Have { item } => {
                let item = item
                    .as_deref()
                    .ok_or_else(|| format!("task {} names no item", task.id))?;
                self.errands.collect(
                    &scene,
                    (&task.id, progress),
                    (item, task.count),
                    &task.sources,
                )
            }
            TaskKind::Equip { item } => self.item(&scene, item, ItemAct::Wear),
            TaskKind::UseItem { item } => self.item(&scene, item, ItemAct::Use),
            TaskKind::Salvage { item } => self.item(&scene, item, ItemAct::Salvage),
            TaskKind::Craft { recipes } => {
                let mut why = format!("no recipe of task {} is in the guide", task.id);
                for recipe in recipes.iter().filter_map(|id| guide.recipe(id)) {
                    match self.errands.craft(&scene, recipe, missing, FIRST_DEPTH) {
                        Ok(next) => return Ok(next),
                        Err(reason) => why = reason,
                    }
                }
                Err(why)
            }
            TaskKind::Play if !guide.enemies.is_empty() => self
                .rounds
                .next(&guide.enemies, KILL_ROUNDS, here, now_ms)
                .map(|at| QuestNext::Fight { at })
                .ok_or_else(|| format!("the level of task {} has no enemy", task.id)),
            TaskKind::Play => match &task.mode {
                Some(mode) => self.errands.enter(&scene, mode),
                None => Err(format!("task {} names no game mode", task.id)),
            },
            TaskKind::Objective { objective } => {
                if !self
                    .list
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(objective))
                {
                    self.list.push_back(objective.clone());
                }
                Err(format!("it needs the objective {objective} first"))
            }
            TaskKind::Level {
                progression: Some(progression),
                ..
            } if progression.eq_ignore_ascii_case(FISHING_SKILL) => {
                let spots = guide
                    .objectives
                    .iter()
                    .flat_map(|objective| &objective.tasks)
                    .filter(|task| matches!(task.kind, TaskKind::Fish { .. }))
                    .flat_map(|task| task.places.iter().copied());
                self.fish(world, spots, here, now_ms)
                    .ok_or_else(|| "the data has no place to fish".to_owned())
            }
            TaskKind::Level {
                progression,
                target,
            } => Err(match progression {
                Some(progression) => format!("it needs level {target} of {progression}"),
                None => format!("it needs character level {target}"),
            }),
            TaskKind::Course {
                course,
                nodes,
                mounted,
                ..
            } => {
                let race_to = |to| QuestNext::Race {
                    to,
                    mounted: *mounted,
                };
                if let Some(section) = world.course_section(lowercase_crc32(course)) {
                    return nodes
                        .get(usize::from(section))
                        .map(|node| race_to(*node))
                        .ok_or_else(|| format!("the data has no node {section} of {course}"));
                }
                let start = nodes
                    .first()
                    .ok_or_else(|| format!("the data has no path of {course}"))?;
                let rule = RoundRule {
                    reach_m: COURSE_START_M,
                    wait_ms: COURSE_START_WAIT_MS,
                    roam: false,
                };
                self.rounds
                    .next(std::slice::from_ref(start), rule, here, now_ms)
                    .map(|to| {
                        if distance(here, to) > COURSE_START_M {
                            QuestNext::Walk {
                                to: to.into(),
                                arrive_m: COURSE_START_M,
                            }
                        } else {
                            race_to(to)
                        }
                    })
                    .ok_or_else(|| format!("{course} did not run at its start"))
            }
            TaskKind::CinematicStart { name } | TaskKind::CinematicEnd { name } => {
                Ok(watch(&scene, CINEMATIC_RECIPE, &CINEMATIC_MESSAGES, name))
            }
            TaskKind::Cutscene { name } => {
                Ok(watch(&scene, CUTSCENE_RECIPE, &CUTSCENE_MESSAGES, name))
            }
            TaskKind::Achievement { .. } if !task.sources.is_empty() => {
                self.errands
                    .work_any(&scene, &task.id, progress, &task.sources, missing)
            }
            // its mark is where the server sets it
            TaskKind::Achievement { .. } if !task.places.is_empty() => {
                self.go(task, &task.places, GO_WAIT_MS, here, now_ms)
            }
            TaskKind::Achievement { .. } | TaskKind::Server { .. } | TaskKind::Other { .. } => {
                Ok(QuestNext::Stand)
            }
            TaskKind::Screen { screen } => self.errands.screen(&scene, screen),
            TaskKind::Emote { emote } => {
                let mut next = at_place(&scene, EMOTE_RECIPE, Vec::new());
                if let QuestNext::Play { choices, .. } = &mut next {
                    let emote = emote.as_deref().unwrap_or(ANY_EMOTE);
                    choices.emote = Some(lowercase_crc32(emote));
                }
                Ok(next)
            }
            TaskKind::Fish { .. } => self
                .fish(world, task.places.iter().copied(), here, now_ms)
                .ok_or_else(|| format!("fishing task {} has no place", task.id)),
            TaskKind::Faction { npc } => self.join_faction(&scene, npc),
            TaskKind::Song { song } => {
                let song = guide
                    .song(song)
                    .ok_or_else(|| format!("song {song} is not in the guide"))?;
                match task.places.first() {
                    Some(place) if distance(here, *place) > GO_REACH_M => Ok(QuestNext::Walk {
                        to: (*place).into(),
                        arrive_m: GO_REACH_M,
                    }),
                    _ => self.musician.next(&mut self.errands, &scene, song),
                }
            }
            TaskKind::ControlPoint => match (battle(world, here), task.places.first()) {
                (Some(next), _) => Ok(next),
                (None, Some(place)) if distance(here, *place) > GO_REACH_M => Ok(QuestNext::Walk {
                    to: (*place).into(),
                    arrive_m: GO_REACH_M,
                }),
                (None, Some(_)) => Ok(QuestNext::Stand),
                (None, None) => Err(format!("control point task {} has no place", task.id)),
            },
            TaskKind::HouseScore => self.errands.buy_house(&scene),
        }
    }

    /// The fight that ends with the game event `event` of `task`: at an event of the map that gives
    /// it, else at the places of the task or of the level's mobs, else where the bot stood when the
    /// task began. A mission (`of_mission`) names an event of the map and nothing else.
    fn fight_for(
        &mut self,
        scene: &Scene<'_>,
        task: &GuideTask,
        event: &str,
        of_mission: bool,
    ) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        if let Some(at) = place_of_reward(&guide, scene.world, scene.here, event) {
            return Ok(work_at(&guide, &mut self.errands, scene, at));
        }
        let places = if task.places.is_empty() {
            &guide.enemies
        } else {
            &task.places
        };
        let at = self
            .rounds
            .next(places, KILL_ROUNDS, scene.here, scene.now_ms);
        if let Some(at) = at {
            return Ok(QuestNext::Fight { at });
        }
        if of_mission {
            return Err(format!(
                "no event on the map that the bot can beat gives {event}"
            ));
        }
        let crc = lowercase_crc32(&task.id);
        let at = match self.stand {
            Some((of, at)) if of == crc => at,
            _ => scene.here,
        };
        self.stand = Some((crc, at));
        Ok(QuestNext::Fight { at })
    }

    /// The talk with the recruiter `npc` that joins its faction: the one the objective in hand is
    /// closed to.
    fn join_faction(&mut self, scene: &Scene<'_>, npc: &str) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let faction = self
            .list
            .front()
            .and_then(|id| guide.objective(id))
            .and_then(|objective| match objective.required_faction {
                Some(FactionNeed::NotOf(faction)) => Some(faction),
                Some(FactionNeed::Of(_)) | None => None,
            })
            .ok_or("the objective names no faction to join")?;
        let recruiter = guide
            .npc(npc)
            .ok_or_else(|| format!("the recruiter {npc} has no place"))?;
        let object = GuideObject {
            place: recruiter.place,
            id: recruiter.actor,
            tags: Vec::new(),
        };
        let mut next = self.errands.use_object(
            scene,
            &object,
            ObjectUse {
                recipe: FACTION_RECIPE,
                kind: TALK_KIND,
                name: &recruiter.name,
                gatherable: None,
                hold_ms: 0,
            },
            vec![(SET_FACTION_TYPE_INDEX, Fill::Faction(faction))],
        )?;
        if let QuestNext::Play { choices, .. } = &mut next {
            choices.left_out.push(UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX);
        }
        Ok(next)
    }

    /// Does `act` with one of item `item`, once it is in the bag.
    fn item(&mut self, scene: &Scene<'_>, item: &str, act: ItemAct) -> Result<QuestNext, String> {
        let index = self
            .guide
            .item_index(item)
            .ok_or_else(|| format!("item {item} has no client item index"))?;
        if act == ItemAct::Wear && scene.world.wears(index) {
            return Ok(QuestNext::Stand);
        }
        let next = self.errands.obtain(scene, item, 1, &[], FIRST_DEPTH)?;
        Ok(next.unwrap_or(QuestNext::Item { act, index }))
    }

    /// The walk of a go-to task: each of its places in turn, `wait_ms` at each, until the task
    /// counts.
    fn go(
        &mut self,
        task: &GuideTask,
        places: &[[f32; 2]],
        wait_ms: u64,
        here: [f32; 2],
        now_ms: u64,
    ) -> Result<QuestNext, String> {
        let rule = RoundRule {
            reach_m: GO_REACH_M,
            wait_ms,
            roam: false,
        };
        let place = self
            .rounds
            .next(places, rule, here, now_ms)
            .ok_or_else(|| {
                format!(
                    "task {} did not count at any of its {} places",
                    task.id,
                    places.len()
                )
            })?;
        Ok(if distance(here, place) > GO_MARK_M {
            QuestNext::Walk {
                to: place.into(),
                arrive_m: GO_MARK_M,
            }
        } else {
            QuestNext::Stand
        })
    }

    /// Whether the task `crc` (0: none the guide knows) made no progress past `progress` for
    /// [`TASK_STALL_MS`]. Progress and a new task start the wait and the rounds over.
    fn stalls(&mut self, crc: u32, progress: u32, now_ms: u64) -> bool {
        match self.progress {
            Some((held_crc, held, since)) if held_crc == crc && held == progress => {
                now_ms.saturating_sub(since) >= TASK_STALL_MS
            }
            held => {
                if held.is_some_and(|(held_crc, _, _)| held_crc == crc) {
                    self.rounds.progress();
                    self.errands.counted(now_ms);
                    self.deaths = 0;
                } else {
                    self.rounds = Rounds::default();
                }
                self.progress = Some((crc, progress, now_ms));
                false
            }
        }
    }

    /// The walk to `npc` and the talk `talk` with it; after the talk the objective is at `then`.
    fn talk(
        &mut self,
        world: &World,
        here: [f32; 2],
        npc: &GuideNpc,
        talk: Talk,
        then: Stage,
        now_ms: u64,
    ) -> Result<QuestNext, String> {
        let place = flat(npc.place);
        if !self
            .errands
            .reached(world, here, now_ms, npc.place, TALK_REACH_M)
        {
            return Ok(QuestNext::Walk {
                to: npc.place.into(),
                arrive_m: TALK_REACH_M,
            });
        }
        let target = object_raw_id(world, npc.actor, npc.place).ok_or_else(|| {
            format!(
                "the NPC {} is not in view and has no actor id in the quest guide",
                npc.id
            )
        })?;
        let recipe = match talk {
            Talk::Topic(_) => TOPIC_RECIPE,
            Talk::Accept(_) | Talk::HandIn(_) | Talk::Plain => TALK_RECIPE,
        };
        let choices = self.talk_choices(target, &npc.name, talk);
        self.enter(then, now_ms);
        Ok(QuestNext::Play {
            recipe,
            choices,
            face: place,
            hold_ms: None,
        })
    }

    /// The choices of the talk `talk` with the object `target` named `name`: the interaction
    /// names it, its end names the same interaction, and the talk's own messages carry the
    /// objective or the topic; the messages the talk does not have stay out. The bot pins no
    /// objective (1458 stays out).
    fn talk_choices(&mut self, target: [u8; RAW_ID_LEN], name: &str, talk: Talk) -> Choices {
        let target_entity = facet_of_raw_id(&target);
        let interaction = self.errands.interaction_id();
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
            ..Choices::default()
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
    fn finish(&mut self, id: &str, why: &str, now_ms: u64) {
        if why != DONE
            && let Some(pick) = self.pick.as_mut()
        {
            pick.put_aside(id, now_ms);
        }
        self.lines.push(format!("{id}: {why}"));
        self.list.pop_front();
        self.stage = Stage::Start;
        self.start_over();
    }
}

/// The own record of the objective or the mission `id`, while it is active.
pub fn record_of<'w>(
    guide: &QuestGuide,
    world: &'w World,
    id: &str,
) -> Option<&'w ObjectiveRecord> {
    let crc = lowercase_crc32(id);
    let mission = guide.objective(id).is_none() && guide.mission(id).is_some();
    world.own_objectives().iter().find(|record| {
        if mission {
            record.mission == crc
        } else {
            record.objective == crc
        }
    })
}

/// Whether the bot plays `id` before it looks for missions: what it has already, and the main
/// story.
fn comes_first(guide: &QuestGuide, world: &World, id: &str) -> bool {
    record_of(guide, world, id).is_some()
        || guide
            .objective(id)
            .is_some_and(|objective| objective.kind.eq_ignore_ascii_case(MAIN_STORY_KIND))
}

/// Whether the bot of `world` takes the mission `mission` when a board offers it.
fn open_mission(mission: &GuideMission, world: &World) -> bool {
    let (least, most) = mission.levels;
    !mission.pvp
        && least.is_none_or(|least| least <= world.level())
        && most.is_none_or(|most| world.level() <= most)
        && mission
            .faction
            .is_none_or(|needed| needed.met_by(world.faction()))
}

/// Whether nothing in the level of `guide` serves `task`, which has a game mode: some of its steps
/// are done at the door (`09A_M12_FightMedusa` talks with Taurus 4 m from it).
fn only_in_mode(guide: &QuestGuide, task: &GuideTask) -> bool {
    let is_here = |source: &GuideSource| match source {
        GuideSource::Kill { enemy } => !guide.spawns_of(enemy).is_empty(),
        GuideSource::Gather { gatherable, .. } => guide
            .gatherable(gatherable)
            .is_some_and(|gatherable| !gatherable.objects.is_empty()),
        GuideSource::Chest | GuideSource::Play { .. } => false,
        _ => true,
    };
    match &task.kind {
        TaskKind::Kill { enemy, .. } => enemy != PLAYER_ENEMY,
        TaskKind::Event { event } if PLAYER_EVENTS.contains(&event.as_str()) => false,
        TaskKind::Go => task.places.is_empty(),
        TaskKind::Talk { npc, .. } => guide.npc(npc).is_none(),
        TaskKind::Event { .. }
        | TaskKind::Interact { .. }
        | TaskKind::Cyclic { .. }
        | TaskKind::Achievement { .. } => !task.sources.iter().any(is_here),
        TaskKind::Have { item: Some(item) } => {
            let mut sources = task.sources.iter().chain(guide.item_sources(item));
            !sources.any(is_here)
        }
        _ => false,
    }
}

/// Whether the bot does the one act of a task of kind `kind` and then waits for it to count.
const fn acts_once(kind: &TaskKind) -> bool {
    matches!(
        kind,
        TaskKind::Screen { .. }
            | TaskKind::Emote { .. }
            | TaskKind::Faction { .. }
            | TaskKind::CinematicStart { .. }
            | TaskKind::CinematicEnd { .. }
            | TaskKind::Cutscene { .. }
            | TaskKind::Equip { .. }
            | TaskKind::UseItem { .. }
            | TaskKind::Salvage { .. }
    )
}

/// The recipe `recipe` with `fills` at the first place of the task, or the walk there.
fn at_place(scene: &Scene<'_>, recipe: &'static str, fills: Vec<(u64, Fill)>) -> QuestNext {
    match scene.near.first() {
        Some(place) if distance(scene.here, *place) > GO_REACH_M => QuestNext::Walk {
            to: (*place).into(),
            arrive_m: GO_REACH_M,
        },
        _ => QuestNext::Play {
            recipe,
            choices: Choices {
                fills,
                ..Choices::default()
            },
            face: scene.here,
            hold_ms: None,
        },
    }
}

/// The recipe `recipe` that watches the video or cutscene `name`, which its `messages` name.
fn watch(scene: &Scene<'_>, recipe: &'static str, messages: &[u64], name: &str) -> QuestNext {
    let scene_id = lowercase_crc32(name);
    let fills = messages
        .iter()
        .map(|message| (*message, Fill::Scene(scene_id)))
        .collect();
    at_place(scene, recipe, fills)
}

/// The objective of `guide` that `record` is of.
fn record_objective<'g>(
    guide: &'g QuestGuide,
    record: &ObjectiveRecord,
) -> Option<&'g GuideObjective> {
    guide
        .objectives
        .iter()
        .find(|objective| lowercase_crc32(&objective.id) == record.objective)
}

/// Where a player walks on to when nothing counts at the mark of the go-to task `task`: the mark
/// of the next go-to task of `tasks`, within [`WALK_ON_M`]. The area that counts may lie behind
/// the mark (the ruins door of the tutorial: its mark is 9 m from the middle of its area).
fn walk_on(tasks: &[GuideTask], task: &GuideTask) -> Option<[f32; 2]> {
    let mark = *task.places.last()?;
    tasks
        .iter()
        .skip_while(|other| other.id != task.id)
        .skip(1)
        .filter(|other| matches!(other.kind, TaskKind::Go))
        .find_map(|other| other.places.first().copied())
        .filter(|on| distance(mark, *on) <= WALK_ON_M)
}

/// The tasks of `tasks` (a tree's leaves in order) that come next when those of `listed` (CRC-32
/// of the lowercase ids) are over: the first one that is still open, and the tasks of the other
/// branches beside it where one branch is enough ([`GuideTask::choices`]). A branch with every
/// task over closes the branches beside it.
fn next_tasks<'t>(tasks: &'t [GuideTask], listed: &[u32]) -> Vec<&'t GuideTask> {
    let over = |task: &GuideTask| listed.contains(&lowercase_crc32(&task.id));
    let closed = |task: &GuideTask| {
        task.choices.iter().any(|(container, branch)| {
            let mut finished: BTreeMap<usize, bool> = BTreeMap::new();
            for beside in tasks {
                for (other, at) in &beside.choices {
                    if other == container && at != branch {
                        *finished.entry(*at).or_insert(true) &= over(beside);
                    }
                }
            }
            finished.into_values().any(|finished| finished)
        })
    };
    let open: Vec<&GuideTask> = tasks
        .iter()
        .filter(|task| !over(task) && !closed(task))
        .collect();
    let Some((first, later)) = open.split_first() else {
        return Vec::new();
    };
    let beside = later.iter().filter(|task| {
        task.choices.iter().any(|(container, branch)| {
            first
                .choices
                .iter()
                .any(|(other, at)| other == container && at != branch)
        })
    });
    std::iter::once(first).chain(beside).copied().collect()
}

/// Whether the enemy of the kill task `task`, one branch of a choice, lies dead and did not count:
/// the tutorial's captain ends by himself, and the client goes on with the cutscene of the other
/// branch (`newchar-retail-2026-09-18`).
fn ended_unkilled(guide: &QuestGuide, world: &World, task: &GuideTask) -> bool {
    matches!(task.kind, TaskKind::Kill { .. })
        && !task.choices.is_empty()
        && guide
            .places_of(task)
            .any(|place| world.has_dead_mob(place, FIGHT_PLACE_M))
}

/// The open tasks of an artifact's tree `tasks` (wear it, three perks, its upgrade) and what
/// counted of each, by the own `entries`: all perks run at once while the artifact is worn, though
/// the server lists one only once it counted (`artifact_perk_unlock` 16.13 to 494.88 s).
fn artifact_tasks<'t>(tasks: &'t [GuideTask], entries: &[&TaskEntry]) -> Vec<(&'t GuideTask, u32)> {
    let entry = |task: &GuideTask| {
        let crc = lowercase_crc32(&task.id);
        entries.iter().find(|entry| entry.task == crc)
    };
    let open = |task: &&GuideTask| {
        entry(task).is_none_or(|entry| {
            !matches!(
                entry.state,
                TaskWireState::Complete | TaskWireState::CompleteActive
            )
        })
    };
    let [wear, perks @ .., upgrade] = tasks else {
        return Vec::new();
    };
    let mut next: Vec<&GuideTask> = perks.iter().filter(open).collect();
    if next.is_empty() {
        next.push(upgrade);
    } else if open(&wear) {
        next = vec![wear];
    }
    next.into_iter()
        .map(|task| (task, entry(task).map_or(0, |entry| entry.progress)))
        .collect()
}

/// Whether the server ends `task` by itself, with nothing the bot can do for it.
const fn waits_on_server(task: &GuideTask) -> bool {
    match &task.kind {
        TaskKind::Achievement { .. } | TaskKind::Event { .. } => task.sources.is_empty(),
        TaskKind::Server { .. } | TaskKind::Other { .. } => true,
        _ => false,
    }
}

/// The walk out of the places of `task`: straight away from the nearest one, until [`LEAVE_M`]
/// off.
fn leave(task: &GuideTask, here: [f32; 2]) -> QuestNext {
    let nearest = task
        .places
        .iter()
        .map(|place| (distance(here, *place), *place))
        .min_by(|(a, _), (b, _)| a.total_cmp(b));
    let Some((away, place)) = nearest else {
        return QuestNext::Stand;
    };
    if away >= LEAVE_M {
        return QuestNext::Stand;
    }
    // On the very place each way leads out.
    let [east, north] = if away > 0.0 {
        [(here[0] - place[0]) / away, (here[1] - place[1]) / away]
    } else {
        [1.0, 0.0]
    };
    QuestNext::Walk {
        to: [
            place[0] + east * (LEAVE_M + GO_REACH_M),
            place[1] + north * (LEAVE_M + GO_REACH_M),
        ]
        .into(),
        arrive_m: GO_REACH_M,
    }
}

/// East and north of `place`, m.
pub(crate) const fn flat(place: [f32; 3]) -> [f32; 2] {
    [place[0], place[1]]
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
    use nw_formats::quest_guide::{GuideGates, GuideItem, GuideMode, GuideService};
    use nw_messages::objective_interactor::MissionParams;

    use super::*;
    use crate::errand::{BOARD_CLOSE_RECIPE, FACTION_BOARD_RECIPE};

    const QUEST: &str = "01_Intro";
    const KILL: &str = "01_Intro_Kill";
    const GIVER: &str = "01_Giver";
    const GIVER_ACTOR: u64 = 0xcd48_5509_1949_635f;
    const INSTANCE: u64 = 77;
    const GIVER_PLACE: [f32; 3] = [100.0, 0.0, 0.0];
    const KILL_PLACE: [f32; 2] = [0.0, 200.0];

    #[test]
    fn an_expedition_is_known_by_its_level_when_the_guide_has_its_mobs() {
        const LEVEL: &str = "nw_dungeon_windsward_00";
        const EXPEDITION: &str = "DungeonAmrine";
        let expedition_in = |enemies| {
            let level = QuestGuide {
                enemies,
                gates: vec![GuideGates {
                    modes: vec!["Arena3v3".to_owned(), EXPEDITION.to_owned()],
                    ..GuideGates::default()
                }],
                ..QuestGuide::default()
            };
            let guides = LevelGuides::from([(LEVEL.to_owned(), Arc::new(level))]);
            let quester = Quester::new(Arc::default(), Vec::new(), 1).in_levels(Arc::new(guides));
            let world = World::default().in_instance(LEVEL, INSTANCE, GIVER_PLACE);
            quester.expedition(&world).map(str::to_owned)
        };
        assert_eq!(expedition_in(vec![KILL_PLACE]).as_deref(), Some(EXPEDITION));
        assert_eq!(expedition_in(Vec::new()), None);
    }

    fn objective(id: &str, need: Option<&str>, gives: Option<&str>) -> GuideObjective {
        GuideObjective {
            id: id.to_owned(),
            kind: MAIN_STORY_KIND.to_owned(),
            required_achievement: need.map(str::to_owned),
            achievement: gives.map(str::to_owned),
            givers: vec![GIVER.to_owned()],
            turn_in: Some(GIVER.to_owned()),
            tasks: vec![GuideTask {
                id: KILL.to_owned(),
                kind: TaskKind::Kill {
                    enemy: "Grunt".to_owned(),
                    bound: false,
                },
                count: 2,
                places: vec![KILL_PLACE],
                ..GuideTask::default()
            }],
            ..GuideObjective::default()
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
            ..QuestGuide::default()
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
    fn a_race_goes_to_the_node_the_server_names_next() {
        const COURSE: &str = "EF_Tour_0";
        const START: [f32; 2] = [100.0, 0.0];
        const CHECKPOINT: [f32; 2] = [200.0, 0.0];
        let mut guide = Arc::unwrap_or_clone(guide());
        guide.objectives[0].tasks[0].kind = TaskKind::Course {
            course: COURSE.to_owned(),
            section: None,
            nodes: vec![START, CHECKPOINT],
            mounted: true,
        };
        let mut quester = Quester::new(Arc::new(guide), vec![QUEST.to_owned()], 3);
        let mut world = World::with_objectives(
            vec![ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE)],
            Vec::new(),
        );
        assert_eq!(
            quester.step(&world, [0.0, 0.0], 0),
            QuestNext::Walk {
                to: START.into(),
                arrive_m: COURSE_START_M
            }
        );
        world.run_course(lowercase_crc32(COURSE), 1);
        assert_eq!(
            quester.step(&world, START, 1),
            QuestNext::Race {
                to: CHECKPOINT,
                mounted: true
            }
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
                to: GIVER_PLACE.into(),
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
        let mut giver = [0; RAW_ID_LEN];
        giver[..size_of::<u64>()].copy_from_slice(&GIVER_ACTOR.to_le_bytes());
        assert_eq!(named.target, giver, "no card in view: the data's id");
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
                format!(
                    "{QUEST}: the NPC {GIVER} is not in view and has no actor id in the quest guide"
                ),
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
                ..GuideTask::default()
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

    /// The first step at [`STOOD`] of a bot whose objective, or the mission `mission`, has the one
    /// task `task`, with what it said.
    fn step_of(task: GuideTask, mission: bool) -> (QuestNext, Quester) {
        let mut only = objective(QUEST, None, None);
        only.tasks = vec![GuideTask {
            id: KILL.to_owned(),
            ..task
        }];
        let guide = QuestGuide {
            objectives: vec![only],
            modes: vec![GuideMode {
                id: TRIAL.to_owned(),
                capacity: 1,
                door: Some(GuideObject {
                    place: DOOR,
                    ..GuideObject::default()
                }),
                ..GuideMode::default()
            }],
            ..(*guide()).clone()
        };
        let mut record = ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE);
        if mission {
            record.mission = 1;
        }
        let entry = TaskEntry {
            instance: INSTANCE,
            index: 1,
            task: lowercase_crc32(KILL),
            progress: 0,
            state: TaskWireState::Active,
        };
        let world = World::with_objectives(vec![record], vec![entry]);
        let mut quester = Quester::new(Arc::new(guide), vec![QUEST.to_owned()], 3);
        (quester.step(&world, STOOD, 0), quester)
    }

    const TRIAL: &str = "QuestAdiana";
    const DOOR: [f32; 3] = [40.0, 0.0, 0.0];
    const STOOD: [f32; 2] = [7.0, 8.0];

    #[test]
    fn a_step_in_a_trial_goes_to_its_door_and_one_outside_does_not() {
        let to_the_door = |kind: TaskKind, places: &[[f32; 2]]| {
            let task = GuideTask {
                kind,
                mode: Some(TRIAL.to_owned()),
                count: 1,
                places: places.to_vec(),
                ..GuideTask::default()
            };
            let door = [DOOR[0], DOOR[1]];
            matches!(step_of(task, false).0, QuestNext::Walk { to, .. } if to.place == door)
        };
        let talk = |npc: &str| TaskKind::Talk {
            npc: npc.to_owned(),
            topic: None,
        };
        assert!(to_the_door(TaskKind::Go, &[]));
        assert!(!to_the_door(TaskKind::Go, &[KILL_PLACE]));
        assert!(!to_the_door(TaskKind::Leave, &[STOOD]));
        assert!(to_the_door(talk("09a_Morgaine_EP"), &[]));
        assert!(!to_the_door(talk(GIVER), &[]), "it stands in this level");
        let ends = TaskKind::Event {
            event: "Wave_Complete".to_owned(),
        };
        assert!(to_the_door(ends, &[]));
    }

    #[test]
    fn a_fight_with_no_place_is_fought_where_it_began_and_a_breach_at_the_map() {
        let event = |event: &str| GuideTask {
            kind: TaskKind::Event {
                event: event.to_owned(),
            },
            count: 1,
            ..GuideTask::default()
        };
        let (next, _) = step_of(event("Wave_Complete"), false);
        assert_eq!(next, QuestNext::Fight { at: STOOD });
        let (next, quester) = step_of(event("Darkness_Any_GlobalSuccess"), true);
        assert_eq!(next, QuestNext::Done);
        assert!(
            quester.lines()[0].contains("no event on the map"),
            "{:?}",
            quester.lines()
        );
        let (next, _) = step_of(event(PLAYER_EVENTS[0]), false);
        assert_eq!(next, QuestNext::Done);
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
            [format!("{QUEST}: task {KILL} made no progress")]
        );
    }

    #[test]
    fn a_go_to_task_that_does_not_count_gives_way_to_the_other_branch() {
        const PEAK: &str = "01_Intro_GoToPeak";
        const PICK: u32 = 1;
        let mut fork = objective(QUEST, None, None);
        fork.tasks[0].choices = vec![(PICK, 1)];
        fork.tasks.insert(
            0,
            GuideTask {
                id: PEAK.to_owned(),
                kind: TaskKind::Go,
                count: 1,
                places: vec![KILL_PLACE, [KILL_PLACE[0] + WALK_ON_M, KILL_PLACE[1]]],
                choices: vec![(PICK, 0)],
                ..GuideTask::default()
            },
        );
        let guide = Arc::new(QuestGuide {
            objectives: vec![fork],
            ..(*guide()).clone()
        });
        let entry = |index, task: &str| TaskEntry {
            instance: INSTANCE,
            index,
            task: lowercase_crc32(task),
            progress: 0,
            state: TaskWireState::Active,
        };
        let world = World::with_objectives(
            vec![ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE)],
            vec![entry(1, PEAK), entry(2, KILL)],
        );
        let mut quester = Quester::new(guide, vec![QUEST.to_owned()], 3);
        let mut step = |now_ms| quester.step(&world, KILL_PLACE, now_ms);
        assert_eq!(step(0), QuestNext::Stand);
        step(GO_WAIT_MS);
        assert!(matches!(
            step(GO_WAIT_MS + GO_ON_MS - 1),
            QuestNext::Walk { .. }
        ));
        assert_eq!(
            step(GO_WAIT_MS + GO_ON_MS),
            QuestNext::Fight { at: KILL_PLACE }
        );
    }

    #[test]
    fn a_captain_that_lies_dead_ends_his_branch() {
        const PLACE: [f32; 2] = [484.5, 218.9];
        const BODY: [f32; 3] = [488.2, 215.7, 22.2];
        let kill = GuideTask {
            kind: TaskKind::Kill {
                enemy: "Damned_Commander_FTUE".to_owned(),
                bound: false,
            },
            places: vec![PLACE],
            choices: vec![(1, 0)],
            ..GuideTask::default()
        };
        let mut world = World::with_creature([1; RAW_ID_LEN], [2; RAW_ID_LEN], BODY);
        assert!(
            !ended_unkilled(&QuestGuide::default(), &world, &kill),
            "he fights"
        );
        world.kill_all();
        assert!(ended_unkilled(&QuestGuide::default(), &world, &kill));
        let sailor = GuideTask {
            choices: Vec::new(),
            ..kill
        };
        assert!(
            !ended_unkilled(&QuestGuide::default(), &world, &sailor),
            "his kill counts"
        );
    }

    #[test]
    fn a_place_is_left_from_the_one_of_its_marks_that_is_nearest() {
        const FAR: [f32; 2] = [1000.0, 0.0];
        let task = GuideTask {
            places: vec![FAR, [0.0, 0.0]],
            ..GuideTask::default()
        };
        assert_eq!(
            leave(&task, [10.0, 0.0]),
            QuestNext::Walk {
                to: [LEAVE_M + GO_REACH_M, 0.0].into(),
                arrive_m: GO_REACH_M,
            }
        );
        assert_eq!(leave(&task, [LEAVE_M, 0.0]), QuestNext::Stand);
    }

    #[test]
    fn one_finished_branch_of_a_choice_closes_the_others() {
        const PICK: u32 = 1;
        let task = |id: &str, branch: Option<usize>| GuideTask {
            id: id.to_owned(),
            choices: branch.map(|branch| (PICK, branch)).into_iter().collect(),
            ..GuideTask::default()
        };
        let tasks = [
            task("rapier", Some(0)),
            task("musket", Some(0)),
            task("bow", Some(1)),
            task("spear", Some(1)),
            task("door", None),
        ];
        let next = |listed: &[&str]| -> Vec<String> {
            let listed: Vec<u32> = listed.iter().map(|id| lowercase_crc32(id)).collect();
            next_tasks(&tasks, &listed)
                .into_iter()
                .map(|task| task.id.clone())
                .collect()
        };
        assert_eq!(next(&[]), ["rapier", "bow", "spear"]);
        assert_eq!(next(&["bow"]), ["rapier", "spear"]);
        assert_eq!(next(&["bow", "spear"]), ["door"]);
        assert!(next(&["bow", "spear", "door"]).is_empty());
    }

    #[test]
    fn a_bot_walks_on_to_the_next_mark_when_nothing_counts_at_the_first() {
        const DOOR: [f32; 2] = [717.6, 371.0];
        const FIGHT: [f32; 2] = [692.5, 381.3];
        let task = |id: &str, kind: TaskKind, places: &[[f32; 2]]| GuideTask {
            id: id.to_owned(),
            kind,
            places: places.to_vec(),
            ..GuideTask::default()
        };
        let far = [FIGHT[0] - WALK_ON_M - 1.0, FIGHT[1]];
        let kill = TaskKind::Kill {
            enemy: "Corrupted".to_owned(),
            bound: false,
        };
        let tasks = [
            task("door", TaskKind::Go, &[DOOR]),
            task("guard", kill, &[far]),
            task("fight", TaskKind::Go, &[FIGHT]),
            task("far", TaskKind::Go, &[far]),
        ];
        assert_eq!(walk_on(&tasks, &tasks[0]), Some(FIGHT));
        assert_eq!(walk_on(&tasks, &tasks[2]), None);
        assert_eq!(walk_on(&tasks, &tasks[3]), None);
    }

    #[test]
    fn a_bot_takes_the_missions_of_its_faction_board_and_hands_one_in() {
        const FACTION: u8 = 2;
        const MISSION: &str = "FM_C_01_quest";
        const LATER: &str = "FM_C_02_quest";
        const RETURN: &str = "M_ReturnToGiver";
        let board = GuideService {
            kind: ServiceKind::FactionBoard,
            name: "@01_Giver".to_owned(),
            object: GuideObject {
                place: GIVER_PLACE,
                id: Some(GIVER_ACTOR),
                tags: Vec::new(),
            },
            faction: Some(FACTION),
        };
        let mission = |id: &str, least| GuideMission {
            id: id.to_owned(),
            levels: (least, None),
            objective: GuideObjective {
                id: "FM_template".to_owned(),
                tasks: vec![GuideTask {
                    id: RETURN.to_owned(),
                    kind: TaskKind::Interact {
                        tag: Some(HAND_IN_TAGS[0].to_owned()),
                    },
                    count: 1,
                    ..GuideTask::default()
                }],
                ..GuideObjective::default()
            },
            ..GuideMission::default()
        };
        let guide = Arc::new(QuestGuide {
            services: vec![board],
            missions: vec![mission(MISSION, None), mission(LATER, Some(60))],
            ..QuestGuide::default()
        });
        let offer = |id: &str| MissionParams {
            mission: lowercase_crc32(id),
            available: true,
            ..MissionParams::default()
        };
        let here = [GIVER_PLACE[0], GIVER_PLACE[1]];
        let world = World::at_board(FACTION, vec![offer(LATER), offer(MISSION)], Vec::new());
        let mut quester = Quester::new(Arc::clone(&guide), Vec::new(), 1).on_its_own();
        let mut played = Vec::new();
        let mut choices = Vec::new();
        for step in 0..8_u64 {
            if let QuestNext::Play {
                recipe, choices: c, ..
            } = quester.step(&world, here, step * 3_000)
            {
                played.push(recipe);
                choices.push(c);
            }
        }
        assert_eq!(
            played,
            [
                TALK_RECIPE,
                FACTION_BOARD_RECIPE,
                MISSION_TAKE_RECIPE,
                BOARD_CLOSE_RECIPE
            ]
        );
        assert_eq!(
            choices[2].fill(SELECT_OBJECTIVE_TYPE_INDEX),
            Some(&Fill::Mission(1)),
            "the first offer needs a higher level"
        );
        let taken = ObjectiveRecord {
            mission: lowercase_crc32(MISSION),
            ..ObjectiveRecord::available(lowercase_crc32("FM_template"), INSTANCE)
        };
        let world = World::at_board(FACTION, Vec::new(), vec![taken]);
        let handed_in =
            (8..16_u64).find_map(|step| match quester.step(&world, here, step * 3_000) {
                QuestNext::Play {
                    recipe: MISSION_HAND_IN_RECIPE,
                    choices,
                    ..
                } => choices.fill(HAND_IN_MISSION_TYPE_INDEX).cloned(),
                _ => None,
            });
        assert_eq!(handed_in, Some(Fill::MissionInstance(INSTANCE)));
    }

    #[test]
    fn a_list_of_the_open_world_waits_while_the_bot_is_in_an_instance() {
        const LEVEL: &str = "nw_dungeon_windsward_00";
        let open_world = QuestGuide {
            level: OPEN_WORLD_LEVEL.folder.to_owned(),
            ..QuestGuide::clone(&guide())
        };
        let instance = QuestGuide {
            level: LEVEL.to_owned(),
            enemies: vec![KILL_PLACE],
            ..QuestGuide::default()
        };
        let guides = LevelGuides::from([
            (open_world.level.clone(), Arc::new(open_world.clone())),
            (LEVEL.to_owned(), Arc::new(instance)),
        ]);
        let mut quester = Quester::new(Arc::new(open_world), vec![QUEST.to_owned()], 1)
            .in_levels(Arc::new(guides));
        let inside = World::default().in_instance(LEVEL, INSTANCE, GIVER_PLACE);
        let here = flat(GIVER_PLACE);
        assert_eq!(
            quester.step(&inside, here, 0),
            QuestNext::Fight { at: KILL_PLACE }
        );
        assert!(!quester.done() && quester.lines().is_empty());

        let outside = World::default().in_instance(OPEN_WORLD_LEVEL.folder, INSTANCE, GIVER_PLACE);
        quester.step(&outside, here, 1);
        assert!(quester.lines().is_empty(), "the quest is played now");
        assert_eq!(quester.stage, Stage::Accepting);
    }

    #[test]
    fn a_tutorial_skip_goes_out_again_only_while_the_bot_is_still_in_the_tutorial() {
        let here = flat(GIVER_PLACE);
        let tutorial = World::default().in_instance(TUTORIAL_LEVEL.folder, INSTANCE, GIVER_PLACE);
        let outside = World::default().in_instance(OPEN_WORLD_LEVEL.folder, INSTANCE, GIVER_PLACE);
        let mut quester = Quester::new(guide(), vec![QUEST.to_owned()], 1).out_of_the_tutorial();
        let QuestNext::Play {
            recipe, choices, ..
        } = quester.step(&tutorial, here, 0)
        else {
            panic!("no way out of the tutorial");
        };
        assert_eq!(recipe, SKIP_TUTORIAL_RECIPE);
        assert_eq!(
            choices.fill(RETURN_TO_MAIN_WORLD_TYPE_INDEX),
            Some(&Fill::SkipTutorial)
        );
        assert!(!choices.sends(CINEMATIC_ENDED_TYPE_INDEX));
        assert_eq!(
            quester.step(&tutorial, here, SKIP_AGAIN_MS - 1),
            QuestNext::Stand
        );
        assert!(matches!(
            quester.step(&tutorial, here, SKIP_AGAIN_MS),
            QuestNext::Play { .. }
        ));
        assert!(!matches!(
            quester.step(&outside, here, 2 * SKIP_AGAIN_MS),
            QuestNext::Play {
                recipe: SKIP_TUTORIAL_RECIPE,
                ..
            }
        ));
    }

    #[test]
    fn a_quest_of_the_instance_comes_before_an_accepted_one_of_the_open_world() {
        const LEVEL: &str = "nw_dungeon_windsward_00";
        const INSIDE_QUEST: &str = "inside";
        let open_world = QuestGuide {
            level: OPEN_WORLD_LEVEL.folder.to_owned(),
            ..QuestGuide::clone(&guide())
        };
        let instance = QuestGuide {
            level: LEVEL.to_owned(),
            objectives: vec![objective(INSIDE_QUEST, None, None)],
            ..QuestGuide::clone(&guide())
        };
        let guides = LevelGuides::from([
            (open_world.level.clone(), Arc::new(open_world.clone())),
            (LEVEL.to_owned(), Arc::new(instance)),
        ]);
        let list = vec![QUEST.to_owned(), INSIDE_QUEST.to_owned()];
        let mut quester = Quester::new(Arc::new(open_world), list, 1).in_levels(Arc::new(guides));
        let inside = active(TaskWireState::Active).in_instance(LEVEL, INSTANCE, GIVER_PLACE);
        quester.step(&inside, flat(GIVER_PLACE), 0);
        assert_eq!(quester.list, [INSIDE_QUEST, QUEST]);
        assert_eq!(quester.stage, Stage::Accepting);
    }

    #[test]
    fn an_artifact_is_worn_then_each_perk_is_tried_and_the_upgrade_comes_last() {
        const ARTIFACT: &str = "Objective_Artifact_Blade";
        const BLADE: &str = "Artifact_Blade";
        const BLADE_INDEX: u32 = 7;
        const DONE_BIT: u32 = 3;
        let task = |id: &str, kind| GuideTask {
            id: id.to_owned(),
            kind,
            count: 1,
            ..GuideTask::default()
        };
        let kill = |enemy: &str| TaskKind::Kill {
            enemy: enemy.to_owned(),
            bound: false,
        };
        let guide = Arc::new(QuestGuide {
            objectives: vec![GuideObjective {
                id: ARTIFACT.to_owned(),
                kind: ARTIFACT_KIND.to_owned(),
                achievement: Some("Blade_Done".to_owned()),
                tasks: vec![
                    task(
                        "Wear",
                        TaskKind::Equip {
                            item: BLADE.to_owned(),
                        },
                    ),
                    task("Perk1", kill(PLAYER_ENEMY)),
                    GuideTask {
                        places: vec![KILL_PLACE],
                        ..task("Perk2", kill("Grunt"))
                    },
                    task(
                        "Upgrade",
                        TaskKind::Achievement {
                            expression: "Blade_Made".to_owned(),
                        },
                    ),
                ],
                ..GuideObjective::default()
            }],
            items: vec![GuideItem {
                id: BLADE.to_owned(),
                index: Some(BLADE_INDEX),
                sources: Vec::new(),
            }],
            achievements: [("blade_done".to_owned(), DONE_BIT)].into(),
            ..QuestGuide::default()
        });
        let entry = |index, id: &str, state| TaskEntry {
            instance: INSTANCE,
            index,
            task: lowercase_crc32(id),
            progress: 1,
            state,
        };
        let names = |entries: &[TaskEntry]| {
            let entries: Vec<&TaskEntry> = entries.iter().collect();
            artifact_tasks(&guide.objectives[0].tasks, &entries)
                .into_iter()
                .map(|(task, _)| task.id.as_str())
                .collect::<Vec<_>>()
        };
        let worn = entry(1, "Wear", TaskWireState::CompleteActive);
        let perks = [
            entry(2, "Perk1", TaskWireState::Complete),
            entry(3, "Perk2", TaskWireState::Complete),
        ];
        assert_eq!(names(&[]), ["Wear"]);
        assert_eq!(names(&[worn]), ["Perk1", "Perk2"]);
        assert_eq!(
            names(&perks),
            ["Upgrade"],
            "the upgrade takes the item off, and it stays off"
        );
        let world = World::with_objectives(
            vec![ObjectiveRecord::available(
                lowercase_crc32(ARTIFACT),
                INSTANCE,
            )],
            vec![worn],
        );
        let mut quester = Quester::new(Arc::clone(&guide), Vec::new(), 3).on_its_own();
        for now_ms in [0, 1] {
            assert_eq!(
                quester.step(&world, KILL_PLACE, now_ms),
                QuestNext::Fight { at: KILL_PLACE },
                "kills of players are not the bot's to get"
            );
        }
        assert_eq!(
            quester.open_artifacts(&world),
            BTreeSet::from([BLADE_INDEX])
        );
    }

    #[test]
    fn a_bot_on_its_own_leaves_a_quest_that_kills_it_again_and_again() {
        let world = active(TaskWireState::Active);
        let mut quester = Quester::new(guide(), Vec::new(), 3).on_its_own();
        quester.died(0);
        assert!(quester.lines().is_empty(), "no quest is in hand yet");
        quester.step(&world, KILL_PLACE, 0);
        for _ in 1..MOST_DEATHS {
            quester.died(1);
        }
        assert!(quester.lines().is_empty());
        quester.died(2);
        assert_eq!(quester.lines().len(), 1);
        assert!(quester.lines()[0].starts_with(QUEST));

        let mut listed = Quester::new(guide(), vec![QUEST.to_owned()], 3);
        listed.step(&world, KILL_PLACE, 0);
        for _ in 0..=MOST_DEATHS {
            listed.died(1);
        }
        assert!(listed.in_hand().is_some(), "its list names this quest");
    }

    #[test]
    fn a_bot_on_its_own_puts_a_quest_aside_that_does_not_go_on() {
        let mut quester = Quester::new(guide(), Vec::new(), 3).on_its_own();
        let world = active(TaskWireState::Active);
        assert_eq!(
            quester.step(&world, KILL_PLACE, 0),
            QuestNext::Fight { at: KILL_PLACE }
        );
        quester.step(&world, KILL_PLACE, TASK_STALL_MS);
        assert_eq!(
            quester.lines(),
            [format!("{QUEST}: task {KILL} made no progress")]
        );
        assert!(!quester.done(), "it goes on by itself");
    }
}
