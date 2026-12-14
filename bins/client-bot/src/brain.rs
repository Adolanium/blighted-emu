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
//!   At an enemy the bot faces it and fights with its [`Fight`] brain. A bot with a dungeon
//!   [`Run`] plays the way in after its course, hunts inside and plays the way out.

use std::collections::{BTreeSet, VecDeque};

use nw_messages::{ClientControls, ClientKey, InputDevice};
use serde::Deserialize;

use crate::body::{Body, BodyError, LOOK_AHEAD_PITCH, Steady};
use crate::camera::yaw_toward;
use crate::detour::Detour;
use crate::dungeon::{ROUTE_ARRIVE_M, Run, RunNext};
use crate::fight::{Fight, Press};
use crate::loot::{self, LOOT_ASK_RECIPE, LOOT_REACH_M, LOOT_RECIPE, Looter};
use crate::quest::{KILL_AREA_M, QuestNext, Quester};
use crate::recipe::{Recipe, RecipeStatus};
use crate::sends::{Choices, Known, Need, PreparedSends};
use crate::world::{Seen, World};

/// The player actions of plan step 3, in plan order: the `action` of each recipe.
pub const ACTIONS: [&str; 40] = [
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
    DUNGEON_ASK,
    DUNGEON_ACTIVATE,
    DUNGEON_TELEPORT,
    DUNGEON_LEAVE,
    LOOT,
    TALK,
    UNSTUCK,
];

/// Stand still.
pub const STAND: &str = "stand";
/// Take the loot of the own kills ([`crate::loot`]).
pub const LOOT: &str = "loot";
/// Talk with an NPC: take, hand in or read a quest ([`crate::quest`]).
pub const TALK: &str = "talk";
/// Ask to be unstuck from the escape menu: a bot that fell off its dungeon path
/// ([`Run::asks_unstuck`]).
pub const UNSTUCK: &str = "unstuck";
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

/// Ask from afar whether the player may use a game mode (5039, [`crate::dungeon`]).
pub const DUNGEON_ASK: &str = "dungeon_ask";
/// Activate the instance of the game mode (5037).
pub const DUNGEON_ACTIVATE: &str = "dungeon_activate";
/// Teleport into the activated instance (5037 and 946).
pub const DUNGEON_TELEPORT: &str = "dungeon_teleport";
/// Leave the instance (926).
pub const DUNGEON_LEAVE: &str = "dungeon_leave";

/// A bot that walks at goals for this long and comes no farther than [`CHASE_PROGRESS_M`] gives
/// up on the goal it walks at, as a player gives up on a goal behind a wall or a ledge, ms.
pub const CHASE_GIVE_UP_MS: u64 = 10_000;
/// How far a bot that walks at goals must come to count as progress, m.
pub const CHASE_PROGRESS_M: f32 = 1.0;
/// A goal the bot gave up on is a goal again within this distance, m: a mob that comes round the
/// wall to the bot gets fought.
pub const CHASE_AGAIN_M: f32 = 6.0;
/// A bot fights only the enemies within this height of its feet, m: a player fights what stands
/// on its own floor, not a mob on the floor of a hall far under a ledge.
pub const FIGHT_HEIGHT_M: f32 = 5.0;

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
    /// A dungeon run: the enemies in view; with none the bot walks its run's route
    /// ([`crate::dungeon::Route`]): retail sends no objective POI inside a dungeon.
    Dungeon,
}

impl GoalSource {
    /// The goals in `world`: each one's entity and place, east, north and height, m.
    pub fn goals(self, world: &World) -> Vec<(u64, [f32; 3])> {
        let seen_places = |(entity, seen): (u64, &Seen)| {
            seen.place
                .map(|place| (entity, [place.x, place.y, place.z()]))
        };
        match self {
            Self::QuestPlaces => world
                .quest_places()
                .into_iter()
                .map(|(entity, place)| (entity, [place.x, place.y, place.z()]))
                .collect(),
            Self::Gatherables => world.gatherables().filter_map(seen_places).collect(),
            Self::Opponent => world.opponents().filter_map(seen_places).collect(),
            Self::Enemies | Self::Dungeon => world.enemies().filter_map(seen_places).collect(),
        }
    }

    /// Whether the bot with its feet at height `feet_z` goes after a goal at height `goal_z`:
    /// an enemy only within [`FIGHT_HEIGHT_M`]; any other goal at any height.
    pub fn goes_after_at(self, goal_z: f32, feet_z: f32) -> bool {
        self.action() != LIGHT_ATTACK || (goal_z - feet_z).abs() <= FIGHT_HEIGHT_M
    }

    /// The action the bot plays at a goal.
    pub const fn action(self) -> &'static str {
        match self {
            Self::QuestPlaces | Self::Gatherables => INTERACT,
            Self::Opponent | Self::Enemies | Self::Dungeon => LIGHT_ATTACK,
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
            Self::Arena | Self::OutpostRush | Self::War => GoalSource::Enemies,
            Self::Expedition | Self::DungeonBosses => GoalSource::Dungeon,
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
            Self::Expedition | Self::DungeonBosses => &[
                GROUP_INVITE_ACCEPT,
                DUNGEON_ASK,
                DUNGEON_ACTIVATE,
                DUNGEON_TELEPORT,
                DUNGEON_LEAVE,
            ],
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

/// Steers `body` from `here` toward `target` with forward held, and a side key while
/// `sidestep` steps round an obstacle; an open-world walk also turns off its goal while its
/// `detour` goes round a wall. `false` once `here` is within `arrive_m`.
fn walk(
    sidestep: &mut Sidestep,
    detour: Option<&mut Detour>,
    here: [f32; 2],
    target: [f32; 2],
    arrive_m: f32,
    now_ms: u64,
    body: &mut Body,
) -> bool {
    let Some(mut steady) = steer(here, target, arrive_m, body) else {
        return false;
    };
    if let Some(detour) = detour {
        steady.view[0] += detour.turn(here, now_ms);
    }
    let controls = match sidestep.key(here, now_ms) {
        Some(side) => steady.controls.with_keys(&[ClientKey::Forward, side]),
        None => steady.controls,
    };
    body.steer(Steady { controls, ..steady });
    true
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
    run: Option<Run>,
    partner_calls: usize,
    chase: Chase,
    sidestep: Sidestep,
    detour: Detour,
    looter: Looter,
    reconnects: Vec<String>,
    quester: Option<Quester>,
}

/// An enemy this near a bot on a quest walk is at it: the bot fights it before it walks on,
/// m (Observed 2026-12-14: a crawler stood 2 to 3 m in front of a walking bot and swung, and
/// the bot did not move on; whether its body or its hits held the bot is Unknown).
pub const DEFEND_M: f32 = 6.0;
/// A bot that walks and came no farther than this in [`STUCK_AFTER_MS`] stands at an
/// obstacle, m.
pub const STUCK_MOVE_M: f32 = 0.2;
/// How long a walking bot may come no farther than [`STUCK_MOVE_M`] before it steps aside,
/// ms.
pub const STUCK_AFTER_MS: u64 = 1_000;
/// How long a bot holds its side key to step round an obstacle, ms.
pub const SIDESTEP_MS: u64 = 500;
/// A walk with no step for longer than this had a break (a fight, a recipe): the watch for an
/// obstacle starts again, ms.
pub const WALK_BREAK_MS: u64 = 250;

/// A player's way round a door post, a rock or a ledge on its way: with forward held, it holds a side
/// key for a moment when it stops coming on, the other side each time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sidestep {
    /// Where the bot stood when it last came on, and when, ms.
    anchor: Option<([f32; 2], u64)>,
    /// The side key held, and until when, ms.
    side: Option<(ClientKey, u64)>,
    /// Whether the next step goes right.
    right_next: bool,
    /// When the walk last took a step, ms.
    stepped_ms: Option<u64>,
}

impl Sidestep {
    /// The side key to hold with forward at `here` at `now_ms`, if any.
    pub fn key(&mut self, here: [f32; 2], now_ms: u64) -> Option<ClientKey> {
        if self
            .stepped_ms
            .is_some_and(|stepped_ms| now_ms.saturating_sub(stepped_ms) > WALK_BREAK_MS)
        {
            self.anchor = None;
            self.side = None;
        }
        self.stepped_ms = Some(now_ms);
        if let Some((key, until_ms)) = self.side {
            if now_ms < until_ms {
                return Some(key);
            }
            self.side = None;
            self.anchor = Some((here, now_ms));
        }
        match self.anchor {
            Some((from, since_ms)) if distance(from, here) < STUCK_MOVE_M => {
                if now_ms.saturating_sub(since_ms) < STUCK_AFTER_MS {
                    return None;
                }
                let key = if self.right_next {
                    ClientKey::Right
                } else {
                    ClientKey::Left
                };
                self.right_next = !self.right_next;
                self.side = Some((key, now_ms + SIDESTEP_MS));
                Some(key)
            }
            _ => {
                self.anchor = Some((here, now_ms));
                None
            }
        }
    }
}

/// Where the bot last came on while it walked at goals, and the goals it gave up on.
#[derive(Debug, Clone, Default, PartialEq)]
struct Chase {
    /// Where the bot stood when it last came on, and when, ms.
    anchor: Option<([f32; 2], u64)>,
    given_up: BTreeSet<u64>,
}

impl Chase {
    /// Whether the bot passes over `entity`, `distance_m` away: it gave up on it and it is
    /// farther than [`CHASE_AGAIN_M`].
    fn skips(&self, entity: u64, distance_m: f32) -> bool {
        distance_m > CHASE_AGAIN_M && self.given_up.contains(&entity)
    }

    /// The bot walks at `entity` from `here` at `now_ms`; it gives up on it once it came no
    /// farther than [`CHASE_PROGRESS_M`] in [`CHASE_GIVE_UP_MS`], whichever goals it walked at
    /// in that time.
    fn walk_at(&mut self, entity: u64, here: [f32; 2], now_ms: u64) {
        match self.anchor {
            Some((from, since_ms)) if distance(from, here) < CHASE_PROGRESS_M => {
                if now_ms.saturating_sub(since_ms) >= CHASE_GIVE_UP_MS {
                    self.given_up.insert(entity);
                    self.anchor = Some((here, now_ms));
                }
            }
            _ => self.anchor = Some((here, now_ms)),
        }
    }

    /// The bot stands at its goal.
    const fn arrived(&mut self) {
        self.anchor = None;
    }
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

    /// Fights and loots with the seed `seed` ([`Fight`], [`Looter`]).
    pub fn fight_with(&mut self, seed: u64) {
        self.fight = Fight::new(seed);
        self.looter = Looter::new(seed);
    }

    /// Plays the quests of `quester` after the course; their fights are `then`'s hunt.
    pub fn quest(&mut self, quester: Quester) {
        self.quester = Some(quester);
    }

    /// The quests, when the bot plays some.
    pub const fn quests(&self) -> Option<&Quester> {
        self.quester.as_ref()
    }

    /// Plays the dungeon run `run` after the course; its hunt is `then`'s.
    pub fn run(&mut self, run: Run) {
        self.run = Some(run);
    }

    /// The dungeon run, when the bot has one.
    pub const fn dungeon(&self) -> Option<&Run> {
        self.run.as_ref()
    }

    /// How many played recipes named the partner: the group leader's `n`th invite names its
    /// `n`th member ([`crate::pairs::Pairs::partner`]).
    pub const fn partner_calls(&self) -> usize {
        self.partner_calls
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

    /// The connection ended (`why`) and the bot logs in again: the walk and the chase start
    /// over; the course played, the run and the loot asked for stay.
    pub fn reconnecting(&mut self, why: &str) {
        self.reconnects.push(why.to_owned());
        self.arrived = false;
        self.chase = Chase::default();
        self.sidestep = Sidestep::default();
        self.detour = Detour::default();
        self.revival = Revival::default();
    }

    /// Why each connection ended before the bot logged in again, in order.
    pub fn reconnects(&self) -> &[String] {
        &self.reconnects
    }

    /// How many times the bot asked to respawn and lived again.
    pub const fn respawns(&self) -> u32 {
        self.revival.respawns
    }

    /// Whether the course is played and the run (if any) is over, or else the quests (if any)
    /// are played, or else the walk (if any) arrived; a hunt with neither never ends.
    pub fn done(&self) -> bool {
        self.course.is_empty()
            && match (&self.run, self.then) {
                (Some(run), _) => run.over() && run.refusal().is_none(),
                (None, Some(Then::Hunt(_))) if self.quester.is_some() => {
                    self.quester.as_ref().is_some_and(Quester::done)
                }
                (None, None) => true,
                (None, Some(Then::WalkTo(_))) => self.arrived,
                (None, Some(Then::Hunt(_))) => false,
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
                    body.play(recipe, sends, &known, None, &Choices::default())?;
                    self.played.push(recipe.name.clone());
                    self.revival.asked(now_ms);
                }
            }
            return Ok(());
        }
        if let Some(name) = self.course.front() {
            let recipe = find(recipes, name)?;
            // A player in a group gets no invite: the accept of a bot that is in one is done.
            if body.world().own_group().is_some() && sends.needs(recipe, Need::GroupInvite) {
                self.course.pop_front();
                return Ok(());
            }
            if sends.ready(recipe, &known) {
                body.play(recipe, sends, &known, None, &Choices::default())?;
                self.played.push(recipe.name.clone());
                self.partner_calls += usize::from(sends.needs(recipe, Need::PartnerCharacter));
                self.course.pop_front();
            }
            return Ok(());
        }
        if let Some(run) = self.run.as_mut()
            && run.step(body, recipes, sends, &known, now_ms)? == RunNext::Wait
        {
            stop(body);
            return Ok(());
        }
        if let Some(choices) = self.looter.ask(body.world()) {
            let recipe = find(recipes, LOOT_ASK_RECIPE)?;
            body.play(recipe, sends, &known, None, &choices)?;
            self.played.push(recipe.name.clone());
            return Ok(());
        }
        let Some(place) = body.world().own_place() else {
            return Ok(());
        };
        let here = [place.x, place.y];
        let feet = [place.x, place.y, place.z()];
        let fell = self
            .run
            .as_mut()
            .is_some_and(|run| run.asks_unstuck(feet, now_ms));
        if fell || self.detour.asks_unstuck(now_ms) {
            stop(body);
            let recipe = built_recipe(recipes, UNSTUCK, body.device())
                .ok_or_else(|| no_recipe_for_device(UNSTUCK))?;
            body.play(recipe, sends, &known, None, &Choices::default())?;
            self.played.push(recipe.name.clone());
            return Ok(());
        }
        match self.then {
            None => {}
            Some(Then::WalkTo(target)) => {
                let walks = walk(
                    &mut self.sidestep,
                    Some(&mut self.detour),
                    here,
                    target.place,
                    target.arrive_m,
                    now_ms,
                    body,
                );
                if !walks {
                    stop(body);
                    self.arrived = true;
                }
            }
            Some(Then::Hunt(hunt)) => {
                let moment = Moment {
                    recipes,
                    sends,
                    known: &known,
                    here,
                    feet,
                    now_ms,
                };
                if let Some(quester) = self.quester.as_mut() {
                    let next = quester.step(body.world(), here, now_ms);
                    return self.quest_move(next, hunt, body, &moment);
                }
                if !self.hunt(hunt, None, body, &moment)? {
                    // No enemy in view: a run walks its route, else the bot stands.
                    // A run walks with its group: it waits for a member behind on the path.
                    let members: Vec<[f32; 3]> = body
                        .world()
                        .fellow_players()
                        .filter_map(|(_, seen)| seen.place)
                        .map(|place| [place.x, place.y, place.z()])
                        .collect();
                    let route = self.run.as_mut().and_then(|run| {
                        if run.waits_for_group(&members, now_ms) {
                            None
                        } else {
                            run.route_goal(here)
                        }
                    });
                    let walks = route.is_some_and(|place| {
                        walk(
                            &mut self.sidestep,
                            None,
                            here,
                            place,
                            ROUTE_ARRIVE_M,
                            now_ms,
                            body,
                        )
                    });
                    if !walks {
                        stop(body);
                    }
                }
            }
        }
        Ok(())
    }
}

/// What one step of the brain knows: the recipes, their messages, the other player, the own
/// place (east and north, and with its height) and the time since the bot started.
struct Moment<'a> {
    recipes: &'a [Recipe],
    sends: &'a PreparedSends,
    known: &'a Known,
    here: [f32; 2],
    feet: [f32; 3],
    now_ms: u64,
}

impl Brain {
    /// One step of `hunt`: the bot takes a bag of its own kills nearer than the next goal, walks
    /// toward the nearest goal or plays the hunt's recipe at it. `near`: only the goals within
    /// this distance of this place (east and north, m). Returns `false` when no goal and no bag
    /// is there: the body is not steered.
    fn hunt(
        &mut self,
        hunt: Hunt,
        near: Option<([f32; 2], f32)>,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<bool, BodyError> {
        let Moment {
            recipes,
            sends,
            known,
            here,
            feet,
            now_ms,
        } = *moment;
        let chase = &self.chase;
        let run = self.run.as_ref();
        let nearest = hunt
            .goals
            .goals(body.world())
            .into_iter()
            .filter(|(_, goal)| hunt.goals.goes_after_at(goal[2], feet[2]))
            .filter(|(_, goal)| {
                near.is_none_or(|(at, within_m)| distance(at, [goal[0], goal[1]]) <= within_m)
            })
            .filter_map(|(entity, goal)| {
                // A run fights from its path; any other hunt walks up to the goal.
                let flat_goal = [goal[0], goal[1]];
                let stand = if hunt.goals == GoalSource::Dungeon {
                    (run?.stand_for(goal, feet)?, ROUTE_ARRIVE_M)
                } else {
                    (flat_goal, hunt.arrive_m)
                };
                Some((entity, flat_goal, stand))
            })
            .filter(|(entity, goal, _)| !chase.skips(*entity, distance(here, *goal)))
            .min_by(|(_, a, _), (_, b, _)| distance(here, *a).total_cmp(&distance(here, *b)));
        // A bag of the own kills nearer than the next enemy is taken first.
        if let Some(bag) = self.looter.nearest(body.world(), here)
            && nearest
                .is_none_or(|(_, goal, _)| distance(here, loot::flat(&bag)) < distance(here, goal))
        {
            let at = loot::flat(&bag);
            if !walk(
                &mut self.sidestep,
                None,
                here,
                at,
                LOOT_REACH_M,
                now_ms,
                body,
            ) {
                face(here, at, body);
                let choices = self.looter.take(&bag);
                let recipe = find(recipes, LOOT_RECIPE)?;
                body.play(recipe, sends, known, None, &choices)?;
                self.played.push(recipe.name.clone());
            }
            return Ok(true);
        }
        let Some((entity, goal, (stand, stand_arrive_m))) = nearest else {
            return Ok(false);
        };
        if distance(here, goal) > hunt.arrive_m {
            // Out of reach: walk to the place to fight from, or wait there for the goal to
            // come; no progress gives up on it.
            if !walk(
                &mut self.sidestep,
                None,
                here,
                stand,
                stand_arrive_m,
                now_ms,
                body,
            ) {
                face(here, goal, body);
            }
            self.chase.walk_at(entity, here, now_ms);
        } else {
            self.chase.arrived();
            face(here, goal, body);
            let recipe = match hunt.goals.action() {
                LIGHT_ATTACK => match self.fight.next(now_ms) {
                    Press::Named(name) => find(recipes, name)?,
                    Press::Action(action) => built_recipe(recipes, action, body.device())
                        .ok_or_else(|| no_recipe_for_device(action))?,
                },
                action => built_recipe(recipes, action, body.device())
                    .ok_or_else(|| no_recipe_for_device(action))?,
            };
            body.play(recipe, sends, known, None, &Choices::default())?;
            self.played.push(recipe.name.clone());
        }
        Ok(true)
    }

    /// Carries out what the quests ask (`next`); a quest's fight is a step of `hunt` near the
    /// task's place.
    fn quest_move(
        &mut self,
        next: QuestNext,
        hunt: Hunt,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<(), BodyError> {
        let (here, now_ms) = (moment.here, moment.now_ms);
        match next {
            QuestNext::Walk { to, arrive_m } => {
                if self.hunt(hunt, Some((here, DEFEND_M)), body, moment)? {
                    return Ok(());
                }
                if !walk(
                    &mut self.sidestep,
                    Some(&mut self.detour),
                    here,
                    to,
                    arrive_m,
                    now_ms,
                    body,
                ) {
                    stop(body);
                }
            }
            QuestNext::Fight { at } => {
                if !self.hunt(hunt, Some((at, KILL_AREA_M)), body, moment)?
                    && !walk(
                        &mut self.sidestep,
                        Some(&mut self.detour),
                        here,
                        at,
                        hunt.arrive_m,
                        now_ms,
                        body,
                    )
                {
                    stop(body);
                }
            }
            QuestNext::Play {
                recipe,
                choices,
                face: at,
            } => {
                face(here, at, body);
                let recipe = find(moment.recipes, recipe)?;
                body.play(recipe, moment.sends, moment.known, None, &choices)?;
                self.played.push(recipe.name.clone());
            }
            QuestNext::Stand | QuestNext::Done => stop(body),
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
pub fn no_recipe_for_device(action: &str) -> BodyError {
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
pub fn distance(from: [f32; 2], to: [f32; 2]) -> f32 {
    (to[0] - from[0]).hypot(to[1] - from[1])
}

#[cfg(test)]
mod tests {
    use nw_messages::{InputDevice, InputHead};

    use super::*;

    #[test]
    fn a_bot_fights_only_the_enemies_on_its_own_floor() {
        const FEET_Z: f32 = 150.0;
        const HALL_UNDER_Z: f32 = 80.0;
        assert!(GoalSource::Dungeon.goes_after_at(FEET_Z + FIGHT_HEIGHT_M, FEET_Z));
        assert!(!GoalSource::Dungeon.goes_after_at(HALL_UNDER_Z, FEET_Z));
        assert!(GoalSource::QuestPlaces.goes_after_at(HALL_UNDER_Z, FEET_Z));
    }

    #[test]
    fn a_bot_gives_up_on_a_goal_when_it_comes_no_farther() {
        const MOB: u64 = 7;
        const OTHER: u64 = 8;
        const FAR_M: f32 = 30.0;
        const HERE: [f32; 2] = [0.0, 0.0];
        const ON: [f32; 2] = [0.0, CHASE_PROGRESS_M * 2.0];
        let mut chase = Chase::default();
        chase.walk_at(MOB, HERE, 0);
        chase.walk_at(MOB, ON, CHASE_GIVE_UP_MS - 1);
        chase.walk_at(OTHER, ON, CHASE_GIVE_UP_MS * 2 - 2);
        assert!(!chase.skips(MOB, FAR_M), "coming on starts the wait again");
        chase.walk_at(MOB, ON, CHASE_GIVE_UP_MS * 2);
        assert!(
            chase.skips(MOB, FAR_M) && !chase.skips(OTHER, FAR_M),
            "no way on for the whole wait, though the goal changed"
        );
        assert!(
            !chase.skips(MOB, CHASE_AGAIN_M),
            "a mob that comes near is fought"
        );
    }

    #[test]
    fn a_bot_that_stops_coming_on_steps_aside_one_side_then_the_other() {
        const FRAME_MS: u64 = 33;
        const ON: [f32; 2] = [5.0, 6.0];
        let mut sidestep = Sidestep::default();
        // The keys of a walk that stands at `ON` every frame from `from_ms` to `to_ms`.
        let mut stand = |from_ms: u64, to_ms: u64| {
            (from_ms..=to_ms)
                .step_by(usize::try_from(FRAME_MS).expect("small"))
                .map(|now_ms| sidestep.key(ON, now_ms))
                .collect::<Vec<_>>()
        };
        let first_watch = stand(0, STUCK_AFTER_MS - FRAME_MS);
        assert!(
            first_watch.iter().all(Option::is_none),
            "it may still come on"
        );
        let step = stand(STUCK_AFTER_MS, STUCK_AFTER_MS + SIDESTEP_MS - FRAME_MS);
        assert!(
            step.iter().all(|key| *key == Some(ClientKey::Left)),
            "held for the step: {step:?}"
        );
        let after_ms = STUCK_AFTER_MS + SIDESTEP_MS + FRAME_MS;
        let second_watch = stand(after_ms, after_ms + STUCK_AFTER_MS + FRAME_MS);
        assert_eq!(
            second_watch.last(),
            Some(&Some(ClientKey::Right)),
            "still stuck: the other side"
        );
        let after_fight_ms = after_ms + STUCK_AFTER_MS * 10;
        assert_eq!(
            stand(after_fight_ms, after_fight_ms).first(),
            Some(&None),
            "a break in the walk starts the watch again"
        );
    }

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
