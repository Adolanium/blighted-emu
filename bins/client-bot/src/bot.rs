// SPDX-License-Identifier: AGPL-3.0-or-later
//! One light bot of a fleet: its [`Body`] reads the server and sends the client's messages, its
//! [`Brain`] picks the next recipe or the keys toward a place, and its partner's character id
//! comes from the fleet's [`Pairs`]. A bot with a build plays its [`Setup`] first. A bot of a
//! dungeon fleet plays its [`Run`] after its course.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nw_formats::player_builds::PlayerBuilds;
use nw_formats::quest_guide::QuestGuide;
use nw_messages::{InputDevice, InputHead};
use nw_rep_client::rep::RepClient;
use nw_rep_client::udp::RepOutcome;

use crate::body::{Body, BodyError};
use crate::brain::{
    BLOCK, Brain, DODGE, DUNGEON_ACTIVATE, DUNGEON_ASK, DUNGEON_LEAVE, DUNGEON_TELEPORT,
    EQUIP_ITEM, GoalSource, HEAVY_ATTACK, LIGHT_ATTACK, RESPAWN, SPEND_ATTRIBUTES,
    SPEND_WEAPON_POINTS, Then, WEAPON_SWAP, built_recipe,
};
use crate::build::Build;
use crate::config::QuestPick;
use crate::dress::Dress;
use crate::dungeon::{Route, Run};
use crate::fight::ABILITY_RECIPES;
use crate::fleet::FleetBot;
use crate::pairs::Pairs;
use crate::quest::{Quester, TALK_RECIPE, TOPIC_RECIPE};
use crate::recipe::{Recipe, RecipeStatus, read_recipes, retail_head};
use crate::sends::PreparedSends;
use crate::setup::{Setup, teleport_line};

/// Registration status of an accepted client.
const REGISTERED: u32 = 0;

/// What every bot of a fleet shares: the recipes, their retail messages and the input head.
#[derive(Debug)]
pub struct Kit {
    /// Every recipe.
    pub recipes: Vec<Recipe>,
    /// The retail messages of the built recipes.
    pub sends: PreparedSends,
    /// The recipes each bot plays in order.
    pub course: Vec<String>,
    /// The recipes the members of each group play in order, in place of `course`; empty:
    /// `course`.
    pub partner_course: Vec<String>,
    /// The character ids of the fleet's bots and the size of its groups.
    pub pairs: Pairs,
    /// The game mode id and the route of each bot's dungeon run, when the fleet runs one.
    pub dungeon: Option<(String, Route)>,
    /// How many dungeon runs each bot plays; 0: again and again.
    pub dungeon_runs: u32,
    /// The quest guide and the objective ids each bot plays, when the fleet plays quests.
    pub quests: Option<(Arc<QuestGuide>, Vec<String>)>,
    /// The device of the course's recipes.
    pub device: InputDevice,
    /// The head of the inputs: the head of the first retail input of the course's first recipe.
    pub head: InputHead,
    /// What each bot does after its course.
    pub then: Option<Then>,
    /// Where each bot is set before its course ([`crate::setup::teleport_line`]).
    pub start_at: Option<[f32; 3]>,
    /// Each seat's build, when the fleet has a build table.
    pub builds: Vec<Build>,
    /// The seed of the bots' builds and fights: seat `n` uses `seed + n`.
    pub seed: u64,
}

impl Kit {
    /// Reads the recipes of `recipes_dir` and their retail messages and head from `captures`.
    ///
    /// # Errors
    ///
    /// Returns the reason when a recipe does not read, a course recipe is missing, not built
    /// or of another device than the first one, a hunt has no built recipe of its goals' action
    /// for that device, no respawn recipe is built for that device, or a retail message does not
    /// read.
    pub fn load(
        recipes_dir: &Path,
        captures: &Path,
        course: Vec<String>,
        partner_course: Vec<String>,
        then: Option<Then>,
    ) -> Result<Self, String> {
        let recipes = read_recipes(recipes_dir).map_err(|error| error.to_string())?;
        let mut device = None;
        for name in course.iter().chain(&partner_course) {
            let recipe = recipes
                .iter()
                .find(|recipe| &recipe.name == name)
                .ok_or_else(|| format!("course recipe {name}: no recipe has this name"))?;
            if recipe.status != RecipeStatus::Built {
                return Err(format!("course recipe {name}: not built"));
            }
            if *device.get_or_insert(recipe.device()) != recipe.device() {
                return Err(format!("course recipe {name}: of another device"));
            }
        }
        let (Some(device), Some(first)) = (
            device,
            course
                .first()
                .and_then(|name| recipes.iter().find(|recipe| &recipe.name == name)),
        ) else {
            return Err("the course is empty".to_owned());
        };
        if let Some(Then::Hunt(hunt)) = then
            && built_recipe(&recipes, hunt.goals.action(), device).is_none()
        {
            return Err(format!(
                "hunt: no built recipe of action {} for the course's device",
                hunt.goals.action()
            ));
        }
        if let Some(Then::Hunt(hunt)) = then
            && hunt.goals.action() == LIGHT_ATTACK
        {
            for name in ABILITY_RECIPES {
                let built = recipes.iter().any(|recipe| {
                    recipe.name == name
                        && recipe.status == RecipeStatus::Built
                        && recipe.device() == device
                });
                if !built {
                    return Err(format!(
                        "fight: no built recipe {name} for the course's device"
                    ));
                }
            }
            for action in [HEAVY_ATTACK, BLOCK, DODGE, WEAPON_SWAP] {
                if built_recipe(&recipes, action, device).is_none() {
                    return Err(format!(
                        "fight: no built recipe of action {action} for the course's device"
                    ));
                }
            }
        }
        if built_recipe(&recipes, RESPAWN, device).is_none() {
            return Err(format!(
                "no built recipe of action {RESPAWN} for the course's device"
            ));
        }
        let head = retail_head(first, captures)?;
        let sends = PreparedSends::prepare(&recipes, captures)?;
        Ok(Self {
            recipes,
            sends,
            course,
            partner_course,
            pairs: Pairs::default(),
            device,
            head,
            then,
            start_at: None,
            builds: Vec::new(),
            seed: 0,
            dungeon: None,
            dungeon_runs: 1,
            quests: None,
        })
    }

    /// This kit with groups of `size` bots: the first bot of each group plays `course`, the
    /// others `partner_course`.
    #[must_use]
    pub fn with_group_size(mut self, size: usize) -> Self {
        self.pairs = Pairs::new(size);
        self
    }

    /// This kit with `runs` dungeon runs (0: again and again) of the game mode `game_mode_id`
    /// for each bot, along its route from the dungeon script file `scripts` and the retail walk
    /// of the capture ledger `walk_ledger` ([`Route::read`]).
    ///
    /// # Errors
    ///
    /// Returns the reason when the bots hunt no dungeon goals after their course, a recipe of
    /// the way in or out is not built for the course's device, or the route does not read.
    pub fn with_dungeon(
        mut self,
        game_mode_id: &str,
        scripts: &Path,
        walk_ledger: &Path,
        runs: u32,
    ) -> Result<Self, String> {
        if !matches!(self.then, Some(Then::Hunt(hunt)) if hunt.goals == GoalSource::Dungeon) {
            return Err("a dungeon run needs goals = \"dungeon\"".to_owned());
        }
        for action in [
            DUNGEON_ASK,
            DUNGEON_ACTIVATE,
            DUNGEON_TELEPORT,
            DUNGEON_LEAVE,
        ] {
            if built_recipe(&self.recipes, action, self.device).is_none() {
                return Err(format!(
                    "a dungeon run needs a built {action} recipe for the course's device"
                ));
            }
        }
        let route = Route::read(scripts, game_mode_id, walk_ledger)?;
        self.dungeon = Some((game_mode_id.to_owned(), route));
        self.dungeon_runs = runs;
        Ok(self)
    }

    /// This kit with quests for each bot: those `pick` takes from the quest guide file `path`
    /// ([`QuestGuide`]).
    ///
    /// # Errors
    ///
    /// Returns the reason when the bots hunt no enemies after their course (a quest's fight is
    /// that hunt), a talk recipe is not built for the course's device, the guide does not read,
    /// or the pick names no objective.
    pub fn with_quests(mut self, path: &Path, pick: &QuestPick) -> Result<Self, String> {
        if !matches!(self.then, Some(Then::Hunt(hunt)) if hunt.goals == GoalSource::Enemies) {
            return Err("quests need goals = \"enemies\"".to_owned());
        }
        for name in [TALK_RECIPE, TOPIC_RECIPE] {
            let built = self.recipes.iter().any(|recipe| {
                recipe.name == name
                    && recipe.status == RecipeStatus::Built
                    && recipe.device() == self.device
            });
            if !built {
                return Err(format!(
                    "quests need the built recipe {name} for the course's device"
                ));
            }
        }
        let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let guide: QuestGuide = serde_json::from_slice(&bytes)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let list = match pick {
            QuestPick::List(ids) => ids.clone(),
            QuestPick::Kind(kind) => Quester::list_of_kind(&guide, kind),
        };
        if list.is_empty() {
            return Err(format!(
                "{}: the quest pick names no objective",
                path.display()
            ));
        }
        self.quests = Some((Arc::new(guide), list));
        Ok(self)
    }

    /// This kit with each bot set at `at` before its course.
    #[must_use]
    pub const fn with_start(mut self, at: Option<[f32; 3]>) -> Self {
        self.start_at = at;
        self
    }

    /// The setup of a bot with `build`: the start teleport, then the build's lines; `None`
    /// with neither.
    fn setup(&self, build: Option<&Build>) -> Option<Setup> {
        let lines: Vec<_> = self
            .start_at
            .map(teleport_line)
            .into_iter()
            .chain(build.map(Build::setup_lines).into_iter().flatten())
            .collect();
        (!lines.is_empty()).then(|| Setup::new(lines))
    }

    /// This kit with a build for each of `bots` seats, picked from the player build table of
    /// the file `path`; seat `n` picks with the seed `seed + n`.
    ///
    /// # Errors
    ///
    /// Returns the reason when the file does not read as a build table or a seat's build cannot
    /// be picked from it.
    pub fn with_builds(mut self, path: &Path, seed: u64, bots: usize) -> Result<Self, String> {
        for action in [EQUIP_ITEM, SPEND_WEAPON_POINTS, SPEND_ATTRIBUTES] {
            if built_recipe(&self.recipes, action, self.device).is_none() {
                return Err(format!("a bot with a build needs a built {action} recipe"));
            }
        }
        let text = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let table: PlayerBuilds = serde_json::from_slice(&text)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        self.seed = seed;
        self.builds = (0..bots)
            .map(|seat| {
                let seat = u64::try_from(seat).unwrap_or(u64::MAX);
                Build::pick(&table, seed.wrapping_add(seat))
                    .map_err(|error| format!("{}: {error}", path.display()))
            })
            .collect::<Result<_, _>>()?;
        Ok(self)
    }

    /// Bot `seat` of this kit: a group member plays the partner course, when one is given.
    pub fn bot(self: &Arc<Self>, seat: usize) -> LightBot {
        let course = if self.pairs.leads(seat) || self.partner_course.is_empty() {
            &self.course
        } else {
            &self.partner_course
        };
        let mut brain = Brain::with_course(course.iter().cloned());
        if let Some(then) = self.then {
            brain.then(then);
        }
        let seat_seed = self
            .seed
            .wrapping_add(u64::try_from(seat).unwrap_or(u64::MAX));
        brain.fight_with(seat_seed);
        if let Some((guide, list)) = &self.quests {
            brain.quest(Quester::new(Arc::clone(guide), list.clone(), seat_seed));
        }
        if let Some((game_mode, route)) = &self.dungeon {
            brain.run(
                Run::new(game_mode, self.pairs.size() > 1, route.clone()).times(self.dungeon_runs),
            );
        }
        let build = self.builds.get(seat).cloned();
        LightBot {
            kit: Arc::clone(self),
            setup: self.setup(build.as_ref()),
            dress: build.as_ref().map(Dress::new),
            build,
            seat,
            body: Body::new(self.device, self.head.clone()),
            brain,
        }
    }
}

/// One light bot.
#[derive(Debug)]
pub struct LightBot {
    kit: Arc<Kit>,
    build: Option<Build>,
    setup: Option<Setup>,
    dress: Option<Dress>,
    seat: usize,
    body: Body,
    brain: Brain,
}

/// What one bot did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotReport {
    /// Why the bot stopped early.
    pub error: Option<String>,
    /// Whether the server accepted the registration.
    pub registered: bool,
    /// Whether the server closed the connection.
    pub closed_by_server: bool,
    /// Whether the bot entered the game.
    pub in_game: bool,
    /// Inputs sent.
    pub frames_sent: u64,
    /// Recipes played, in order.
    pub played: Vec<String>,
    /// Whether the course was played and the walk arrived.
    pub done: bool,
    /// Whether the bot was dead at the end.
    pub dead: bool,
    /// How many times the bot asked to respawn and lived again.
    pub respawns: u32,
    /// The bot's build, as one line ([`Build::summary`]).
    pub build: Option<String>,
    /// The setup line the sim did not carry out, with its answer.
    pub setup_refused: Option<String>,
    /// The build step task the bot could not carry out, and why.
    pub dress_refused: Option<String>,
    /// Where each of its dungeon runs stands ([`Run::lines`]).
    pub dungeon: Vec<String>,
    /// Why each of its connections ended before it logged in again, in order.
    pub reconnects: Vec<String>,
    /// How each of its quests ended ([`Quester::lines`]).
    pub quests: Vec<String>,
}

impl FleetBot for LightBot {
    type Report = BotReport;
    type Error = BodyError;

    fn admitted(&mut self, character: Option<&str>) {
        if let Some(character) = character {
            self.kit.pairs.admit(self.seat, character.to_owned());
        }
    }

    fn tick(
        &mut self,
        client: &mut RepClient,
        outcome: &mut RepOutcome,
        since: Duration,
    ) -> Result<(), BodyError> {
        for received in outcome.messages.drain(..) {
            self.body.receive(client, &received)?;
        }
        let now_ms = u64::try_from(since.as_millis()).unwrap_or(u64::MAX);
        // The course starts once the setup is done: no game master line in a measured part.
        if let Some(setup) = self.setup.as_mut().filter(|setup| !setup.done()) {
            setup.step(&mut self.body, client, now_ms)?;
            return self.body.tick(client, now_ms);
        }
        // Then the bot wears its gear and spends its points, as a player does on its screens.
        if let Some(dress) = self.dress.as_mut().filter(|dress| !dress.done()) {
            dress.step(&mut self.body, &self.kit.recipes, &self.kit.sends, now_ms)?;
            return self.body.tick(client, now_ms);
        }
        self.brain.think(
            &mut self.body,
            &self.kit.recipes,
            &self.kit.sends,
            self.kit
                .pairs
                .partner(self.seat, self.brain.partner_calls()),
            now_ms,
        )?;
        self.body.tick(client, now_ms)
    }

    fn reconnecting(&mut self, why: &str) {
        self.body = Body::new(self.kit.device, self.kit.head.clone());
        self.brain.reconnecting(why);
    }

    fn report(self, outcome: &RepOutcome) -> BotReport {
        BotReport {
            error: None,
            registered: outcome.status == Some(REGISTERED),
            closed_by_server: outcome.closed_by_server,
            in_game: self.body.world().in_game(),
            frames_sent: self.body.frames_sent(),
            played: self.brain.played().to_vec(),
            done: self.brain.done(),
            dead: self.body.world().own_dead() == Some(true),
            respawns: self.brain.respawns(),
            build: self.build.as_ref().map(Build::summary),
            setup_refused: self
                .setup
                .as_ref()
                .and_then(Setup::refusal)
                .map(|refusal| format!("{}: {}", refusal.line, refusal.answer)),
            dress_refused: self
                .dress
                .as_ref()
                .and_then(Dress::refusal)
                .map(|refusal| format!("{}: {}", refusal.line, refusal.answer)),
            dungeon: self.brain.dungeon().map(Run::lines).unwrap_or_default(),
            reconnects: self.brain.reconnects().to_vec(),
            quests: self
                .brain
                .quests()
                .map(|quester| {
                    let mut lines = quester.lines().to_vec();
                    lines.extend(quester.in_hand());
                    lines
                })
                .unwrap_or_default(),
        }
    }

    fn failed(error: String) -> BotReport {
        BotReport {
            error: Some(error),
            ..BotReport::default()
        }
    }
}
