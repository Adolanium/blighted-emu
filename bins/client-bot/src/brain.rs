// SPDX-License-Identifier: AGPL-3.0-or-later
//! The brain (plan step 5): what a bot does next.
//!
//! - [`ACTIONS`]: the player actions of plan step 3, in plan order; each one is played only from
//!   its built recipe.
//! - [`steer`]: keys toward a place. The view turns toward the place and the forward key is held;
//!   each frame reads the server's place back, so the keys correct themselves. Never a server
//!   path or walk map.
//! - [`Activity`]: the activities of plan step 5, in plan order. [`Activity::readiness`] names
//!   every recipe and every fact an activity still lacks; a bot plays only a ready activity and
//!   reports the others as not done with what is missing.
//! - [`Brain`]: one bot's course (recipes in order, the step 4 gate) and its walk to a place.
//!   A dead bot plays the respawn recipe first ([`Revival`]); the course waits until it lives.
//!   At an enemy the bot faces it and fights with its [`Fight`] brain.

use std::collections::{BTreeSet, VecDeque};

use nw_messages::{ClientControls, ClientKey, InputDevice};
use serde::Deserialize;

use crate::body::{Body, BodyError, LOOK_AHEAD_PITCH, Steady};
use crate::camera::yaw_toward;
use crate::fight::{Fight, Press};
use crate::recipe::{Recipe, RecipeStatus};
use crate::sends::{Known, PreparedSends};
use crate::world::World;

/// The player actions of plan step 3, in plan order: the `action` of each recipe.
pub const ACTIONS: [&str; 33] = [
    STAND,
    "walk_forward",
    "walk_forward_left",
    "walk_left",
    "walk_back_left",
    "walk_back",
    "walk_back_right",
    "walk_right",
    "walk_forward_right",
    SPRINT,
    JUMP,
    DODGE,
    "crouch",
    "turn_and_look",
    LIGHT_ATTACK,
    HEAVY_ATTACK,
    BLOCK,
    ABILITIES,
    WEAPON_SWAP,
    "sheathe_and_draw",
    INTERACT,
    "use_consumable",
    MOUNT,
    FAST_TRAVEL,
    GROUP_INVITE_ACCEPT,
    ARENA_QUEUE,
    EXPEDITION_QUEUE,
    WAR_JOIN,
    RESPAWN,
    DUEL,
    EQUIP_ITEM,
    SPEND_WEAPON_POINTS,
    SPEND_ATTRIBUTES,
];

/// Stand still.
pub const STAND: &str = "stand";
/// Wear an item of the bag (the build step, [`crate::dress`]).
pub const EQUIP_ITEM: &str = "equip_item";
/// Buy the nodes of a weapon tree and map its abilities (the build step).
pub const SPEND_WEAPON_POINTS: &str = "spend_weapon_points";
/// Spend the attribute points (the build step).
pub const SPEND_ATTRIBUTES: &str = "spend_attributes";
/// Run forward (the walk the brain steers with).
pub const WALK_FORWARD: &str = "walk_forward";
/// Sprint.
pub const SPRINT: &str = "sprint";
/// Jump.
pub const JUMP: &str = "jump";
/// Dodge.
pub const DODGE: &str = "dodge";
/// Light attack.
pub const LIGHT_ATTACK: &str = "light_attack";
/// Heavy attack.
pub const HEAVY_ATTACK: &str = "heavy_attack";
/// Block.
pub const BLOCK: &str = "block";
/// The weapon abilities.
pub const ABILITIES: &str = "abilities";
/// Swap to the other weapon.
pub const WEAPON_SWAP: &str = "weapon_swap";
/// Interact: door, NPC, loot, gather.
pub const INTERACT: &str = "interact";
/// Mount and dismount.
pub const MOUNT: &str = "mount_and_dismount";
/// Fast travel.
pub const FAST_TRAVEL: &str = "fast_travel";
/// Group invite and accept.
pub const GROUP_INVITE_ACCEPT: &str = "group_invite_and_accept";
/// Arena queue.
pub const ARENA_QUEUE: &str = "arena_queue";
/// Expedition queue.
pub const EXPEDITION_QUEUE: &str = "expedition_queue";
/// War join.
pub const WAR_JOIN: &str = "war_join";
/// Respawn.
pub const RESPAWN: &str = "respawn";
/// Duel challenge and answer: the generic invite calls (3404 and 3406), the challenge to the
/// partner bot ([`crate::pairs`]).
pub const DUEL: &str = "duel";

/// Time from the death a bot sees, and from each respawn request, to its next request, ms. The
/// server refuses a request in its first `min_respawn_ms` (2 s) after the death.
pub const RESPAWN_PAUSE_MS: u64 = 3_000;

/// The fight actions every fighting activity needs.
const FIGHT: [&str; 7] = [
    LIGHT_ATTACK,
    HEAVY_ATTACK,
    BLOCK,
    DODGE,
    ABILITIES,
    WEAPON_SWAP,
    RESPAWN,
];
/// The move actions every activity needs.
const MOVE: [&str; 3] = [WALK_FORWARD, SPRINT, JUMP];

/// Where an activity's goals come from: each one is read from the bot's own world
/// ([`World`]), as retail sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalSource {
    /// The POIs of the own objectives that are in view ([`World::quest_places`]).
    QuestPlaces,
    /// The healthy spawned gather nodes in view ([`World::gatherables`]).
    Gatherables,
    /// The players of another team ([`World::opponents`]): the duel opponent.
    Opponent,
    /// The living mobs and the players of another team ([`World::enemies`]): the server moves
    /// the bot into the match or the instance.
    Enemies,
}

impl GoalSource {
    /// The places of the goals in `world`, east and north, m.
    pub fn places(self, world: &World) -> Vec<[f32; 2]> {
        match self {
            Self::QuestPlaces => world
                .quest_places()
                .into_iter()
                .map(|place| [place.x, place.y])
                .collect(),
            Self::Gatherables => world
                .gatherables()
                .filter_map(|(_, seen)| seen.place)
                .map(|place| [place.x, place.y])
                .collect(),
            Self::Opponent => world
                .opponents()
                .filter_map(|(_, seen)| seen.place)
                .map(|place| [place.x, place.y])
                .collect(),
            Self::Enemies => world
                .enemies()
                .filter_map(|(_, seen)| seen.place)
                .map(|place| [place.x, place.y])
                .collect(),
        }
    }

    /// The action the bot plays at a goal.
    pub const fn action(self) -> &'static str {
        match self {
            Self::QuestPlaces | Self::Gatherables => INTERACT,
            Self::Opponent | Self::Enemies => LIGHT_ATTACK,
        }
    }
}

/// The activities of plan step 5, in plan order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Activity {
    /// Main story quests.
    MainStory,
    /// Side quests.
    SideQuests,
    /// Gather and craft.
    GatherAndCraft,
    /// 1v1 duel.
    Duel,
    /// 3v3 arena.
    Arena,
    /// Outpost rush.
    OutpostRush,
    /// War.
    War,
    /// Expeditions, one group of 5.
    Expedition,
    /// Dungeon bosses.
    DungeonBosses,
}

/// Every activity, in plan order.
pub const ACTIVITIES: [Activity; 9] = [
    Activity::MainStory,
    Activity::SideQuests,
    Activity::GatherAndCraft,
    Activity::Duel,
    Activity::Arena,
    Activity::OutpostRush,
    Activity::War,
    Activity::Expedition,
    Activity::DungeonBosses,
];

/// What an activity still lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readiness {
    /// The activity.
    pub activity: Activity,
    /// Actions with no built recipe.
    pub missing_recipes: Vec<&'static str>,
}

impl Readiness {
    /// Whether the activity can be played.
    pub fn ready(&self) -> bool {
        self.missing_recipes.is_empty()
    }

    /// One report line: done or not done, and what is missing.
    pub fn line(&self) -> String {
        if self.ready() {
            return format!("{}: ready", self.activity.name());
        }
        let missing: Vec<String> = self
            .missing_recipes
            .iter()
            .map(|action| format!("recipe {action}"))
            .collect();
        format!(
            "{}: not done; missing {}",
            self.activity.name(),
            missing.join("; ")
        )
    }
}

impl Activity {
    /// The activity's name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::MainStory => "main_story",
            Self::SideQuests => "side_quests",
            Self::GatherAndCraft => "gather_and_craft",
            Self::Duel => "duel",
            Self::Arena => "arena",
            Self::OutpostRush => "outpost_rush",
            Self::War => "war",
            Self::Expedition => "expedition",
            Self::DungeonBosses => "dungeon_bosses",
        }
    }

    /// The activity named `name`.
    pub fn named(name: &str) -> Option<Self> {
        ACTIVITIES
            .into_iter()
            .find(|activity| activity.name() == name)
    }

    /// Where the activity's goals come from.
    pub const fn goals(self) -> GoalSource {
        match self {
            Self::MainStory | Self::SideQuests => GoalSource::QuestPlaces,
            Self::GatherAndCraft => GoalSource::Gatherables,
            Self::Duel => GoalSource::Opponent,
            Self::Arena
            | Self::OutpostRush
            | Self::War
            | Self::Expedition
            | Self::DungeonBosses => GoalSource::Enemies,
        }
    }

    /// The actions the activity plays.
    pub fn actions(self) -> Vec<&'static str> {
        let mut actions: Vec<&'static str> = MOVE.to_vec();
        let own: &[&'static str] = match self {
            Self::MainStory | Self::SideQuests => &[INTERACT, MOUNT, FAST_TRAVEL],
            Self::GatherAndCraft => &[INTERACT],
            Self::Duel => &[DUEL],
            Self::Arena => &[ARENA_QUEUE],
            Self::OutpostRush => &[ARENA_QUEUE],
            Self::War => &[WAR_JOIN],
            Self::Expedition | Self::DungeonBosses => &[GROUP_INVITE_ACCEPT, EXPEDITION_QUEUE],
        };
        actions.extend_from_slice(own);
        if self != Self::GatherAndCraft {
            actions.extend_from_slice(&FIGHT);
        }
        actions
    }

    /// What the activity lacks with the recipes `recipes`.
    pub fn readiness(self, recipes: &[Recipe]) -> Readiness {
        let built: BTreeSet<&str> = recipes
            .iter()
            .filter(|recipe| recipe.status == RecipeStatus::Built)
            .map(|recipe| recipe.action.as_str())
            .collect();
        Readiness {
            activity: self,
            missing_recipes: self
                .actions()
                .into_iter()
                .filter(|action| !built.contains(action))
                .collect(),
        }
    }
}

/// The steady controls that walk from `place` toward `target` (east and north, m), or `None`
/// once the place is within `arrive_m`: the view turns toward the target and the forward key is
/// held.
pub fn steer(place: [f32; 2], target: [f32; 2], arrive_m: f32, body: &Body) -> Option<Steady> {
    if distance(place, target) <= arrive_m {
        return None;
    }
    Some(Steady {
        controls: ClientControls::new(body.device()).with_keys(&[ClientKey::Forward]),
        view: [yaw_toward(place, target), LOOK_AHEAD_PITCH],
    })
}

/// One bot's plan: a course of recipes, then a walk to a place.
#[derive(Debug, Default)]
pub struct Brain {
    course: VecDeque<String>,
    played: Vec<String>,
    then: Option<Then>,
    arrived: bool,
    revival: Revival,
    fight: Fight,
}

/// A place to walk to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    /// East and north, m.
    pub place: [f32; 2],
    /// How near counts as there, m.
    pub arrive_m: f32,
}

/// Goals to go after, one after the other, as long as the bot runs: at each one the bot plays
/// a built recipe of the goal source's action ([`built_recipe`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hunt {
    /// Where the goals come from.
    pub goals: GoalSource,
    /// How near a goal counts as there, m.
    pub arrive_m: f32,
}

/// The first built recipe of `action` for the input device `device`.
pub fn built_recipe<'a>(
    recipes: &'a [Recipe],
    action: &str,
    device: InputDevice,
) -> Option<&'a Recipe> {
    recipes.iter().find(|recipe| {
        recipe.status == RecipeStatus::Built && recipe.action == action && recipe.device() == device
    })
}

/// When a dead bot asks to live again: [`RESPAWN_PAUSE_MS`] after the death it sees, then again
/// every [`RESPAWN_PAUSE_MS`] while it stays dead.
#[derive(Debug, Default)]
struct Revival {
    dead_since_ms: Option<u64>,
    asked_ms: Option<u64>,
    respawns: u32,
}

impl Revival {
    /// Reads the own life at `now_ms`; returns whether the bot asks to respawn now. A bot that
    /// asked and lives again counts one respawn.
    fn due(&mut self, dead: bool, now_ms: u64) -> bool {
        if !dead {
            if self.dead_since_ms.take().is_some() && self.asked_ms.take().is_some() {
                self.respawns += 1;
            }
            return false;
        }
        let since = *self.dead_since_ms.get_or_insert(now_ms);
        now_ms.saturating_sub(self.asked_ms.unwrap_or(since)) >= RESPAWN_PAUSE_MS
    }

    /// The bot asked at `now_ms`.
    fn asked(&mut self, now_ms: u64) {
        self.asked_ms = Some(now_ms);
    }
}

/// What a bot does once its course is played.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Then {
    /// Walk to a place and stand there.
    WalkTo(Target),
    /// Walk to the nearest goal and play the hunt's recipe there, again and again.
    Hunt(Hunt),
}

impl Brain {
    /// A brain that plays the recipes named `course` in order.
    pub fn with_course(course: impl IntoIterator<Item = String>) -> Self {
        Self {
            course: course.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Fights with the seed `seed` ([`Fight`]).
    pub fn fight_with(&mut self, seed: u64) {
        self.fight = Fight::new(seed);
    }

    /// Does `then` once the course is played.
    pub fn then(&mut self, then: Then) {
        self.then = Some(then);
        self.arrived = false;
    }

    /// The recipes played so far, in order.
    pub fn played(&self) -> &[String] {
        &self.played
    }

    /// How many times the bot asked to respawn and lived again.
    pub const fn respawns(&self) -> u32 {
        self.revival.respawns
    }

    /// Whether the course is played and the walk (if any) arrived; a hunt never ends.
    pub fn done(&self) -> bool {
        self.course.is_empty()
            && match self.then {
                None => true,
                Some(Then::WalkTo(_)) => self.arrived,
                Some(Then::Hunt(_)) => false,
            }
    }

    /// Gives the body its next recipe when it is idle, or steers it toward the target or the
    /// nearest goal. A dead body stands and plays the respawn recipe when [`Revival`] says so.
    /// A recipe whose message names the other player waits until the bot knows that one: its
    /// partner's character id (`partner`), or the invite in its own state. `now_ms`: time since
    /// the bot started.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError`] for a recipe that is missing or cannot be played.
    pub fn think(
        &mut self,
        body: &mut Body,
        recipes: &[Recipe],
        sends: &PreparedSends,
        partner: Option<String>,
        now_ms: u64,
    ) -> Result<(), BodyError> {
        if !body.world().in_game() {
            return Ok(());
        }
        let dead = body.world().own_dead() == Some(true);
        let respawn_due = self.revival.due(dead, now_ms);
        if dead {
            stop(body);
        }
        if !body.idle() {
            return Ok(());
        }
        let known = Known {
            group_invite: body.world().group_invite(),
            generic_invite: body.world().generic_invite(),
            partner_character: partner,
        };
        if dead {
            if respawn_due {
                let recipe = built_recipe(recipes, RESPAWN, body.device())
                    .ok_or_else(|| no_recipe_for_device(RESPAWN))?;
                if sends.ready(recipe, &known) {
                    body.play(recipe, sends, &known, None)?;
                    self.played.push(recipe.name.clone());
                    self.revival.asked(now_ms);
                }
            }
            return Ok(());
        }
        if let Some(name) = self.course.front() {
            let recipe = find(recipes, name)?;
            if sends.ready(recipe, &known) {
                body.play(recipe, sends, &known, None)?;
                self.played.push(recipe.name.clone());
                self.course.pop_front();
            }
            return Ok(());
        }
        let Some(place) = body.world().own_place() else {
            return Ok(());
        };
        let here = [place.x, place.y];
        match self.then {
            None => {}
            Some(Then::WalkTo(target)) => match steer(here, target.place, target.arrive_m, body) {
                Some(steady) => body.steer(steady),
                None => {
                    stop(body);
                    self.arrived = true;
                }
            },
            Some(Then::Hunt(hunt)) => {
                let nearest = hunt
                    .goals
                    .places(body.world())
                    .into_iter()
                    .min_by(|a, b| distance(here, *a).total_cmp(&distance(here, *b)));
                let Some(goal) = nearest else {
                    stop(body);
                    return Ok(());
                };
                match steer(here, goal, hunt.arrive_m, body) {
                    Some(steady) => body.steer(steady),
                    None => {
                        face(here, goal, body);
                        let recipe = match hunt.goals.action() {
                            LIGHT_ATTACK => match self.fight.next(now_ms) {
                                Press::Named(name) => find(recipes, name)?,
                                Press::Action(action) => {
                                    built_recipe(recipes, action, body.device())
                                        .ok_or_else(|| no_recipe_for_device(action))?
                                }
                            },
                            action => built_recipe(recipes, action, body.device())
                                .ok_or_else(|| no_recipe_for_device(action))?,
                        };
                        body.play(recipe, sends, &known, None)?;
                        self.played.push(recipe.name.clone());
                    }
                }
            }
        }
        Ok(())
    }
}

/// The recipe named `name`.
fn find<'a>(recipes: &'a [Recipe], name: &str) -> Result<&'a Recipe, BodyError> {
    recipes
        .iter()
        .find(|recipe| recipe.name == name)
        .ok_or_else(|| BodyError::Play {
            recipe: name.to_owned(),
            reason: "no recipe has this name".to_owned(),
        })
}

/// The refusal of an action with no built recipe for the body's device.
fn no_recipe_for_device(action: &str) -> BodyError {
    BodyError::Play {
        recipe: action.to_owned(),
        reason: "no built recipe of this action for the device".to_owned(),
    }
}

/// Lets every key go and turns the view from `place` toward `target`: the body stands and faces
/// it, as a player aims before a press.
fn face(place: [f32; 2], target: [f32; 2], body: &mut Body) {
    body.steer(Steady {
        controls: ClientControls::new(body.device()),
        view: [yaw_toward(place, target), LOOK_AHEAD_PITCH],
    });
}

/// Lets every key go and keeps the view: the body stands.
fn stop(body: &mut Body) {
    let view = body.steady().view;
    body.steer(Steady {
        controls: ClientControls::new(body.device()),
        view,
    });
}

/// The distance from `from` to `to`, m.
fn distance(from: [f32; 2], to: [f32; 2]) -> f32 {
    (to[0] - from[0]).hypot(to[1] - from[1])
}

#[cfg(test)]
mod tests {
    use nw_messages::{InputDevice, InputHead};

    use super::*;

    #[test]
    fn the_actions_are_unique() {
        let unique: BTreeSet<&str> = ACTIONS.into_iter().collect();
        assert_eq!(unique.len(), ACTIONS.len());
        for activity in ACTIVITIES {
            for action in activity.actions() {
                assert!(ACTIONS.contains(&action), "{action} of {}", activity.name());
            }
            assert_eq!(Activity::named(activity.name()), Some(activity));
        }
    }

    #[test]
    fn an_activity_with_no_recipes_names_each_one() {
        let readiness = Activity::Duel.readiness(&[]);
        assert!(!readiness.ready());
        assert_eq!(readiness.missing_recipes, Activity::Duel.actions());
        let line = Activity::MainStory.readiness(&[]).line();
        assert!(
            line.starts_with("main_story: not done; missing recipe walk_forward"),
            "{line}"
        );
    }

    #[test]
    fn steering_turns_toward_the_place_and_stops_there() {
        let body = Body::new(InputDevice::Keys, InputHead::default());
        let north = steer([0.0, 0.0], [0.0, 10.0], 1.0, &body).expect("far");
        assert!(
            north.view[0].abs() < 1e-6,
            "north is yaw 0: {:?}",
            north.view
        );
        assert_eq!(
            north.controls,
            ClientControls::new(InputDevice::Keys).with_keys(&[ClientKey::Forward])
        );
        let west = steer([0.0, 0.0], [-10.0, 0.0], 1.0, &body).expect("far");
        assert!(west.view[0] > 0.0, "west turns positive: {:?}", west.view);
        assert_eq!(steer([0.0, 0.0], [0.5, 0.5], 1.0, &body), None);
    }

    #[test]
    fn a_course_waits_for_the_game() {
        let mut body = Body::new(InputDevice::Keys, InputHead::default());
        let mut brain = Brain::with_course([STAND.to_owned()]);
        brain
            .think(&mut body, &[], &PreparedSends::default(), None, 0)
            .expect("no recipe is looked up before the game");
        assert!(brain.played().is_empty());
        assert!(!brain.done());
    }

    #[test]
    fn a_dead_bot_asks_after_the_pause_and_again_while_it_stays_dead() {
        const DIED_MS: u64 = 10_000;
        let mut revival = Revival::default();
        assert!(!revival.due(false, 0), "a living bot never asks");
        assert!(!revival.due(true, DIED_MS), "not at the death");
        assert!(!revival.due(true, DIED_MS + RESPAWN_PAUSE_MS - 1));
        assert!(revival.due(true, DIED_MS + RESPAWN_PAUSE_MS));
        revival.asked(DIED_MS + RESPAWN_PAUSE_MS);
        assert!(
            !revival.due(true, DIED_MS + RESPAWN_PAUSE_MS + 1),
            "one ask per pause"
        );
        assert!(
            revival.due(true, DIED_MS + 2 * RESPAWN_PAUSE_MS),
            "still dead: ask again"
        );
        assert_eq!(revival.respawns, 0);
        assert!(!revival.due(false, DIED_MS + 2 * RESPAWN_PAUSE_MS + 1));
        assert_eq!(revival.respawns, 1, "asked and lives again");
        assert!(
            !revival.due(true, DIED_MS * 3),
            "a second death waits again"
        );
        assert!(revival.due(true, DIED_MS * 3 + RESPAWN_PAUSE_MS));
    }

    #[test]
    fn a_bot_that_lives_again_without_asking_counts_no_respawn() {
        let mut revival = Revival::default();
        assert!(!revival.due(true, 0));
        assert!(!revival.due(false, 1));
        assert_eq!(revival.respawns, 0);
    }
}
