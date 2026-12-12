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

use std::collections::{BTreeSet, VecDeque};

use nw_messages::{ClientControls, ClientKey};

use crate::body::{Body, BodyError, LOOK_AHEAD_PITCH, Steady};
use crate::camera::yaw_toward;
use crate::recipe::{Recipe, RecipeStatus};
use crate::sends::{Known, PreparedSends};

/// The player actions of plan step 3, in plan order: the `action` of each recipe.
pub const ACTIONS: [&str; 30] = [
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
    "weapon_swap",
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
];

/// Stand still.
pub const STAND: &str = "stand";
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

/// The fight actions every fighting activity needs.
const FIGHT: [&str; 6] = [LIGHT_ATTACK, HEAVY_ATTACK, BLOCK, DODGE, ABILITIES, RESPAWN];
/// The move actions every activity needs.
const MOVE: [&str; 3] = [WALK_FORWARD, SPRINT, JUMP];

/// Where an activity's goals come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalSource {
    /// The places of the quest steps the server gave the bot.
    QuestPlaces,
    /// The gatherables and the crafting stations near the bot.
    Gatherables,
    /// The other player the bot fights; the server places both.
    Opponent,
    /// The server moves the bot into the match or the instance; the goals are the enemies there.
    Queue,
}

impl GoalSource {
    /// The fact the bot does not have for this source (Unknown in this repo's notes and code).
    pub const fn missing_fact(self) -> &'static str {
        match self {
            Self::QuestPlaces => {
                "the place of a quest step: the client's lookup of a task's map pin place \
                 (task POI tag to world place) is Unknown"
            }
            Self::Gatherables => {
                "which seen entity is a gatherable and its kind: the bot's world reads mob \
                 cards only; the gatherable card layout is Unknown to the bot"
            }
            Self::Opponent => {
                "which seen player is the duel opponent: the bot's world reads mob cards only; \
                 the player card fields that name the duel are Unknown to the bot"
            }
            Self::Queue => {
                "the enemies of the match or instance: the bot's world tells mobs by their \
                 cards but not the teams of players (Unknown to the bot)"
            }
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
    /// Facts the bot does not have.
    pub missing_facts: Vec<&'static str>,
}

impl Readiness {
    /// Whether the activity can be played.
    pub fn ready(&self) -> bool {
        self.missing_recipes.is_empty() && self.missing_facts.is_empty()
    }

    /// One report line: done or not done, and what is missing.
    pub fn line(&self) -> String {
        if self.ready() {
            return format!("{}: ready", self.activity.name());
        }
        let mut missing: Vec<String> = self
            .missing_recipes
            .iter()
            .map(|action| format!("recipe {action}"))
            .collect();
        missing.extend(self.missing_facts.iter().map(|fact| (*fact).to_owned()));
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
            | Self::DungeonBosses => GoalSource::Queue,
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
            missing_facts: vec![self.goals().missing_fact()],
        }
    }
}

/// The steady controls that walk from `place` toward `target` (east and north, m), or `None`
/// once the place is within `arrive_m`: the view turns toward the target and the forward key is
/// held.
pub fn steer(place: [f32; 2], target: [f32; 2], arrive_m: f32, body: &Body) -> Option<Steady> {
    let distance = (target[0] - place[0]).hypot(target[1] - place[1]);
    if distance <= arrive_m {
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
    target: Option<Target>,
    arrived: bool,
}

/// A place to walk to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    /// East and north, m.
    pub place: [f32; 2],
    /// How near counts as there, m.
    pub arrive_m: f32,
}

impl Brain {
    /// A brain that plays the recipes named `course` in order.
    pub fn with_course(course: impl IntoIterator<Item = String>) -> Self {
        Self {
            course: course.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Walks to `target` once the course is played.
    pub fn walk_to(&mut self, target: Target) {
        self.target = Some(target);
        self.arrived = false;
    }

    /// The recipes played so far, in order.
    pub fn played(&self) -> &[String] {
        &self.played
    }

    /// Whether the course is played and the walk (if any) arrived.
    pub fn done(&self) -> bool {
        self.course.is_empty() && (self.target.is_none() || self.arrived)
    }

    /// Gives the body its next recipe when it is idle, or steers it toward the target. A recipe
    /// whose message names the other player waits until the bot knows that one: its partner's
    /// character id (`partner`), or the invite in its own state.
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
    ) -> Result<(), BodyError> {
        if !body.idle() || !body.world().in_game() {
            return Ok(());
        }
        if let Some(name) = self.course.front() {
            let recipe = recipes
                .iter()
                .find(|recipe| &recipe.name == name)
                .ok_or_else(|| BodyError::Play {
                    recipe: name.clone(),
                    reason: "no recipe has this name".to_owned(),
                })?;
            let known = Known {
                partner_character: partner,
                group_invite: body.world().group_invite(),
                generic_invite: body.world().generic_invite(),
            };
            if sends.ready(recipe, &known) {
                body.play(recipe, sends, &known, None)?;
                self.played.push(recipe.name.clone());
                self.course.pop_front();
            }
            return Ok(());
        }
        let (Some(target), Some(place)) = (self.target, body.world().own_place()) else {
            return Ok(());
        };
        match steer([place.x, place.y], target.place, target.arrive_m, body) {
            Some(steady) => body.steer(steady),
            None => {
                self.arrived = true;
                let view = body.steady().view;
                body.steer(Steady {
                    controls: ClientControls::new(body.device()),
                    view,
                });
            }
        }
        Ok(())
    }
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
        assert_eq!(
            readiness.missing_facts,
            vec![GoalSource::Opponent.missing_fact()]
        );
        let line = Activity::MainStory.readiness(&[]).line();
        assert!(
            line.starts_with("main_story: not done; missing recipe walk_forward"),
            "{line}"
        );
        assert!(line.contains("quest step"), "{line}");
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
            .think(&mut body, &[], &PreparedSends::default(), None)
            .expect("no recipe is looked up before the game");
        assert!(brain.played().is_empty());
        assert!(!brain.done());
    }
}
