// SPDX-License-Identifier: AGPL-3.0-or-later
//! The dungeon run of a bot (plan step 5, expeditions): the client's own way in and out, as a
//! player uses the expedition screen, each step from a built recipe of a retail run:
//!
//! 1. In a group run the bot waits until its own groups state names a group (its course invited
//!    the group or accepted the invite).
//! 2. [`DUNGEON_ASK`]: the remote ask (5039) with the bot's game mode (CRC-32 of its lowercase
//!    id); the answer 5038 says whether the player may use it.
//! 3. [`DUNGEON_ACTIVATE`]: the activation (5037); the answer 6776 and the own arena state
//!    (`isQueuedForDungeon`) say the instance waits.
//! 4. [`DUNGEON_TELEPORT`]: the retail 5037 and 946; the own arena state says `isInArena` once
//!    the bot stands in the instance.
//! 5. Inside, the brain hunts the enemies in view ([`crate::brain::GoalSource::Dungeon`]) and
//!    with none walks the run's [`Route`] (a retail player's walk), until a game mode state in view sets the run's end
//!    time; after [`LEAVE_AFTER_END_MS`] (the end
//!    chest and the last loot) the bot leaves with [`DUNGEON_LEAVE`] (926).
//!
//! A run that the matchmaker made ([`WayIn::Matched`]) starts at step 5: the bot stands in it
//! already, and leaves it with [`EXPEDITION_LEAVE`] (3309).
//!
//! Every wait reads only what the server sent; the bot keeps no rule of the server's.

use std::path::Path;

use nw_capture::{SERVER_TO_CLIENT, connection_messages, connections, is_retail_capture_path};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::arena::{
    ActivateResponse, ArenaServerMsg, REQUEST_REMOTE_ENTER_DUNGEON_TYPE_INDEX,
};
use nw_messages::game_mode::LEAVE_GAME_MODE_TYPE_INDEX;
use nw_rep_client::own_state::server_envelopes;
use nw_rep_client::rep::Received;

use crate::body::{Body, BodyError};
use crate::brain::{
    DUNGEON_ACTIVATE, DUNGEON_ASK, DUNGEON_LEAVE, DUNGEON_TELEPORT, EXPEDITION_LEAVE, built_recipe,
    distance, no_recipe_for_device,
};
use crate::leave_vote::{LeaveVote, VoteNext};
use crate::quest::flat;
use crate::recipe::Recipe;
use crate::sends::{Choices, Fill, Known, ObjectRef, OwnSend, PreparedSends};
use crate::world::World;

/// The longest wait for an arena answer, ms: the server asks its group service before it
/// answers an activation.
pub const ANSWER_TIMEOUT_MS: u64 = 30_000;
/// The longest wait for the bot to stand in the instance after its teleport, ms: the loading
/// screen and the handoff to the instance's sim.
pub const ENTRY_TIMEOUT_MS: u64 = 90_000;
/// The longest wait for a group, ms.
pub const GROUP_TIMEOUT_MS: u64 = 120_000;
/// Time from the run's end to the leave, ms: the bot opens no menu, it lets the end chest and
/// the last loot come as a player does before it leaves.
pub const LEAVE_AFTER_END_MS: u64 = 30_000;

/// How near an encounter place counts as reached, m: the place is the encounter manager's, and
/// its fight stands around it.
pub const ROUTE_REACHED_M: f32 = 8.0;
/// The distance between two points of a retail walk, m: near enough that the walk keeps the
/// retail player's line through a doorway (Amrine's vestibule door leaves 0.1 m round a body).
pub const WALK_STEP_M: f32 = 2.0;
/// A jump between two own places longer than this is a teleport: it starts a new leg, m.
pub const TELEPORT_JUMP_M: f32 = 200.0;
/// How near a walk point counts as passed, m.
pub const WALK_POINT_PASSED_M: f32 = 0.6;
/// How near the bot steers to a walk point, m: nearer than [`WALK_POINT_PASSED_M`], so the walk
/// goes on before the bot stops.
pub const ROUTE_ARRIVE_M: f32 = 0.3;
/// How many walk points the bot looks at for the nearest one, from the next one on: a fight
/// pulls the bot off the walk.
pub const WALK_LOOKAHEAD: usize = 5;
/// A bot farther than this from every point of its window lost its place on the walk (a
/// respawn, a fall, a long fight) and takes up the walk again at its nearest point, m.
pub const ROUTE_LOST_M: f32 = 10.0;
/// A bot on a run fights from the walk points within this distance, m: a player keeps to the
/// path and fights what comes at it; a straight walk at a mob leaves the path for rubble and
/// ledges.
pub const DUNGEON_ENGAGE_M: f32 = 10.0;
/// An enemy within this distance of a walk point stands on the path, m.
pub const PATH_WIDTH_M: f32 = 4.0;
/// An enemy within this height of that walk point stands on the path, not on a floor over or
/// under it, m.
pub const PATH_HEIGHT_M: f32 = 2.5;
/// A bot this many walk points ([`WALK_STEP_M`] apart: 12 m) ahead of a member of its group
/// waits for it: a group walks a dungeon together, and a mob pack meets the whole group.
pub const PACK_LEAD_POINTS: usize = 6;
/// The longest wait for a member that stays behind (a member that fell or is lost), ms.
pub const PACK_WAIT_MS: u64 = 30_000;
/// Time from the end of a run (out of the instance, or refused) to the ask of the next one,
/// ms (Inferred: a group stands a moment outside before it goes in again).
pub const RUN_AGAIN_PAUSE_MS: u64 = 30_000;
/// A bot more than this under the nearest point of its walk fell off the path, m: more than a
/// floor step ([`PATH_HEIGHT_M`]) and less than a floor over another.
pub const FALL_DROP_M: f32 = 4.0;
/// A bot that stays under its walk this long asks to be unstuck, as a player does from the
/// escape menu, ms: a short drop it walks back up from first.
pub const FALL_WAIT_MS: u64 = 15_000;
/// The least time between two unstucks of a bot, ms (Inferred: the server's own unstuck
/// cooldown is Unknown; a second ask before the first one moved the bot is no use).
pub const UNSTUCK_PAUSE_MS: u64 = 120_000;
/// Whether a bot that last asked for the unstuck at `asked_ms` may ask again at `now_ms`
/// ([`UNSTUCK_PAUSE_MS`]).
pub fn unstuck_allowed(asked_ms: Option<u64>, now_ms: u64) -> bool {
    asked_ms.is_none_or(|asked| now_ms.saturating_sub(asked) >= UNSTUCK_PAUSE_MS)
}

/// A bot that runs again and again stops after this many refused runs in a row: a refusal that
/// repeats is a fault to report, not a run to try once more.
pub const MAX_REFUSALS_IN_ROW: usize = 3;
/// An encounter of the level script: its encounter manager's place (east, north and height, m)
/// and the radius of its detection sphere, m. A group stays in that sphere until the encounter
/// is won (Amrine's entrance encounter opens its exit door only then; the retail group stood
/// there until its second wave was dead).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Encounter {
    /// The place, m.
    pub place: [f32; 3],
    /// The detection radius, m.
    pub radius_m: f32,
}

impl Encounter {
    /// Whether `point` (east, north and height, m) is in the detection sphere.
    fn holds(&self, point: [f32; 3]) -> bool {
        let [east, north, height] = std::array::from_fn(|axis| point[axis] - self.place[axis]);
        east.hypot(north).hypot(height) <= self.radius_m
    }
}

/// The way a run walks while no enemy is in view: the walk of a retail player through the same
/// dungeon (its own places in a retail capture, [`WALK_STEP_M`] apart), in order, as a player
/// who knows the way. The encounters of the game mode's level script (the dungeon script file
/// that `content-tool dungeon-scripts` writes from the game paks) pick the leg of the capture
/// that is in this dungeon and count how far the bot came. The bot reads only places: no rule of
/// the server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Route {
    walk: Vec<[f32; 3]>,
    next_point: usize,
    encounters: Vec<Encounter>,
    reached: Vec<bool>,
}

impl Route {
    /// A route along `walk` (east, north and height, m) past `encounters`.
    pub fn new(walk: Vec<[f32; 3]>, encounters: Vec<Encounter>) -> Self {
        let reached = vec![false; encounters.len()];
        Self {
            walk,
            next_point: 0,
            encounters,
            reached,
        }
    }

    /// The route of the game mode `game_mode_id`: its encounters in the dungeon script file
    /// `scripts` (`game_modes.<id>.encounters[]`: `position`, `detection_radius_m`), and the leg of the retail
    /// walk of the capture ledger `walk_ledger` that comes to the most of them.
    ///
    /// # Errors
    ///
    /// Returns the reason when a file does not read, the ledger is no retail capture, the game
    /// mode has no encounter place, or no leg of the walk comes to one.
    pub fn read(scripts: &Path, game_mode_id: &str, walk_ledger: &Path) -> Result<Self, String> {
        let encounters = encounters_of(scripts, game_mode_id)?;
        if !is_retail_capture_path(walk_ledger) {
            return Err(format!("{}: not a retail capture", walk_ledger.display()));
        }
        let bytes = std::fs::read(walk_ledger)
            .map_err(|error| format!("{}: {error}", walk_ledger.display()))?;
        let comes_to = |leg: &[[f32; 3]]| {
            encounters
                .iter()
                .filter(|encounter| {
                    leg.iter().any(|point| {
                        distance(flat(*point), flat(encounter.place)) <= ROUTE_REACHED_M
                    })
                })
                .count()
        };
        let walk = retail_walk_legs(&bytes)?
            .into_iter()
            .map(|leg| (comes_to(&leg), leg))
            .filter(|(count, _)| *count > 0)
            .max_by_key(|(count, _)| *count)
            .map(|(_, leg)| leg)
            .ok_or_else(|| {
                format!(
                    "{}: no leg of the walk comes to an encounter of {game_mode_id}",
                    walk_ledger.display()
                )
            })?;
        Ok(Self::new(walk, encounters))
    }

    /// The walk point to go to from `here`: the nearest of the next [`WALK_LOOKAHEAD`] points
    /// (of the whole walk past [`ROUTE_LOST_M`]), or the one after it when `here` passed it;
    /// `None` at the walk's end. The encounters within [`ROUTE_REACHED_M`] of `here` count as
    /// reached.
    pub fn next(&mut self, here: [f32; 2]) -> Option<[f32; 2]> {
        for (encounter, reached) in self.encounters.iter().zip(self.reached.iter_mut()) {
            *reached |= distance(here, flat(encounter.place)) <= ROUTE_REACHED_M;
        }
        let away = |point: usize| distance(here, flat(self.walk[point]));
        let nearest_of =
            |points: std::ops::Range<usize>| points.min_by(|a, b| away(*a).total_cmp(&away(*b)));
        let window = self.next_point..(self.next_point + WALK_LOOKAHEAD).min(self.walk.len());
        let in_window = nearest_of(window).filter(|point| away(*point) <= ROUTE_LOST_M);
        if let Some(nearest) = in_window.or_else(|| nearest_of(0..self.walk.len())) {
            self.next_point = nearest;
        }
        if self
            .walk
            .get(self.next_point)
            .is_some_and(|point| distance(here, flat(*point)) <= WALK_POINT_PASSED_M)
        {
            self.next_point += 1;
        }
        self.walk.get(self.next_point).copied().map(flat)
    }

    /// The walk point to fight an enemy at `enemy` from, for a bot with its feet at `feet`
    /// (east, north and height, m): of the points within [`PATH_WIDTH_M`] of the enemy and
    /// within [`DUNGEON_ENGAGE_M`] of the feet (each within [`PATH_HEIGHT_M`] of the point's
    /// height), the nearest to the enemy; in the sphere of an encounter that holds both the
    /// enemy and the feet, the feet may be farther: the group stays until the encounter is won.
    /// `None` when the enemy is off the path or far.
    pub fn stand_for(&self, enemy: [f32; 3], feet: [f32; 3]) -> Option<[f32; 2]> {
        let near = |point: [f32; 3], place: [f32; 3], within_m: f32| {
            distance(flat(point), flat(place)) <= within_m
                && (point[2] - place[2]).abs() <= PATH_HEIGHT_M
        };
        let in_encounter = self
            .encounters
            .iter()
            .any(|encounter| encounter.holds(enemy) && encounter.holds(feet));
        self.walk
            .iter()
            .filter(|point| near(**point, enemy, PATH_WIDTH_M))
            .filter(|point| in_encounter || near(**point, feet, DUNGEON_ENGAGE_M))
            .map(|point| flat(*point))
            .min_by(|a, b| distance(*a, flat(enemy)).total_cmp(&distance(*b, flat(enemy))))
    }

    /// The walk point nearest `place` (east, north and height, m) within [`PATH_WIDTH_M`] and
    /// [`PATH_HEIGHT_M`]; `None` off the path.
    fn walk_index(&self, place: [f32; 3]) -> Option<usize> {
        let away = |index: usize| distance(flat(self.walk[index]), flat(place));
        (0..self.walk.len())
            .filter(|index| {
                away(*index) <= PATH_WIDTH_M
                    && (self.walk[*index][2] - place[2]).abs() <= PATH_HEIGHT_M
            })
            .min_by(|a, b| away(*a).total_cmp(&away(*b)))
    }

    /// Whether a member at one of `members` (east, north and height, m) on the path is more
    /// than [`PACK_LEAD_POINTS`] behind the bot's next point.
    fn leaves_behind(&self, members: &[[f32; 3]]) -> bool {
        members
            .iter()
            .filter_map(|member| self.walk_index(*member))
            .any(|index| index + PACK_LEAD_POINTS < self.next_point)
    }

    /// The next [`WALK_LOOKAHEAD`] points of the walk, east and north, m.
    fn ahead(&self) -> Vec<[f32; 2]> {
        self.walk
            .iter()
            .skip(self.next_point)
            .take(WALK_LOOKAHEAD)
            .map(|point| flat(*point))
            .collect()
    }

    /// How many encounters were reached.
    pub fn reached(&self) -> usize {
        self.reached.iter().filter(|reached| **reached).count()
    }

    /// Whether `feet` (east, north and height, m) stands under the walk: the walk point nearest
    /// in east and north, within [`ROUTE_LOST_M`], is more than [`FALL_DROP_M`] higher.
    pub fn under_walk(&self, feet: [f32; 3]) -> bool {
        let here = [feet[0], feet[1]];
        self.walk
            .iter()
            .map(|point| (point, distance(here, flat(*point))))
            .filter(|(_, away)| *away <= ROUTE_LOST_M)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .is_some_and(|(point, _)| point[2] - feet[2] > FALL_DROP_M)
    }

    /// The route of a new run: from the start, no encounter reached.
    fn restart(&mut self) {
        self.next_point = 0;
        self.reached.iter_mut().for_each(|reached| *reached = false);
    }

    /// How many encounters the route has.
    pub const fn len(&self) -> usize {
        self.encounters.len()
    }

    /// Whether the route has no encounter.
    pub const fn is_empty(&self) -> bool {
        self.encounters.is_empty()
    }
}

/// The encounters of the game mode `game_mode_id` in the dungeon script file `path`: each one
/// with a place and a detection radius.
fn encounters_of(path: &Path, game_mode_id: &str) -> Result<Vec<Encounter>, String> {
    let text = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let file: serde_json::Value =
        serde_json::from_slice(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let encounters = file["game_modes"][game_mode_id]["encounters"]
        .as_array()
        .ok_or_else(|| format!("{}: no encounters of {game_mode_id}", path.display()))?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "level places and radii are f32 in the game"
    )]
    let read = |value: &serde_json::Value| value.as_f64().map(|value| value as f32);
    let found: Vec<Encounter> = encounters
        .iter()
        .filter_map(|encounter| {
            let position = encounter["position"].as_array()?;
            Some(Encounter {
                place: [
                    read(position.first()?)?,
                    read(position.get(1)?)?,
                    read(position.get(2)?)?,
                ],
                radius_m: read(&encounter["detection_radius_m"])?,
            })
        })
        .collect();
    if found.is_empty() {
        return Err(format!(
            "{}: no encounter of {game_mode_id} with a place and a radius",
            path.display()
        ));
    }
    Ok(found)
}

/// The legs of the retail player's walk in the capture ledger `bytes`: its own places as the
/// bot's world reads them, connection after connection, [`WALK_STEP_M`] apart; a jump longer
/// than [`TELEPORT_JUMP_M`] starts a new leg. A message the world cannot read is left out, as
/// the bot leaves it.
fn retail_walk_legs(bytes: &[u8]) -> Result<Vec<Vec<[f32; 3]>>, String> {
    let mut world = World::default();
    let mut legs: Vec<Vec<[f32; 3]>> = Vec::new();
    for span in connections(bytes).map_err(|error| error.to_string())? {
        let messages = connection_messages(bytes, span.id)
            .map_err(|error| error.to_string())?
            .messages;
        for message in messages
            .iter()
            .filter(|message| message.direction == SERVER_TO_CLIENT)
        {
            for envelope in server_envelopes(&message.payload)? {
                let _ = world.read(&Received {
                    channel: message.channel,
                    envelope,
                });
            }
            let Some(place) = world.own_place() else {
                continue;
            };
            let here = [place.x, place.y, place.z()];
            let last = legs.last().and_then(|leg| leg.last()).copied().map(flat);
            match (last, legs.last_mut()) {
                (Some(last), Some(leg)) if distance(last, flat(here)) <= TELEPORT_JUMP_M => {
                    if distance(last, flat(here)) >= WALK_STEP_M {
                        leg.push(here);
                    }
                }
                _ => legs.push(vec![here]),
            }
        }
    }
    Ok(legs)
}

/// How a bot comes into a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WayIn {
    /// It asks for the run from afar.
    #[default]
    Afar,
    /// It used the door and stands at the entry screen.
    Door,
    /// The matchmaker put it in.
    Matched,
}

/// The leave of the run `run` that the matchmaker made: the recipe and its values.
pub fn matched_leave(run: ObjectRef) -> (&'static str, Vec<(u64, Fill)>) {
    (
        EXPEDITION_LEAVE,
        vec![(LEAVE_GAME_MODE_TYPE_INDEX, Fill::Object(run))],
    )
}

/// Where a run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// It waits for its group.
    Grouping,
    /// The ask went out; it waits for the answer.
    Asking,
    /// The activation went out; it waits for the instance.
    Activating,
    /// The teleport went out; it waits to stand in the instance.
    Teleporting,
    /// It stands in the instance and plays the run.
    Inside,
    /// The run ended; it leaves at its time.
    Ended,
    /// The leave went out; it waits to stand outside.
    Leaving,
    /// It left the instance after the run.
    Over,
}

impl Stage {
    /// The stage's name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Grouping => "grouping",
            Self::Asking => "asking",
            Self::Activating => "activating",
            Self::Teleporting => "teleporting",
            Self::Inside => "inside",
            Self::Ended => "ended",
            Self::Leaving => "leaving",
            Self::Over => "over",
        }
    }
}

/// What the brain does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunNext {
    /// The run waits: the bot stands.
    Wait,
    /// The bot plays the run: it hunts its goals.
    Hunt,
}

/// One bot's dungeon run.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    game_mode_id: String,
    game_mode: u32,
    /// The mutation difficulty the bot asks for; 0: a normal run.
    difficulty: u8,
    /// The mutation difficulty the server gave the run.
    difficulty_given: Option<u8>,
    /// Bots of the group that goes.
    group_size: usize,
    stage: Stage,
    since_ms: Option<u64>,
    refusal: Option<String>,
    entered: bool,
    way_in: WayIn,
    route: Route,
    /// Since when the bot waits for its group, ms.
    pack_wait_since: Option<u64>,
    /// How many runs the bot plays; 0: again and again.
    runs_wanted: u32,
    /// The report line of each run that ended before this one ([`Run::line`]).
    past: Vec<String>,
    /// Refused runs in a row, this one left out.
    refusals_in_row: usize,
    /// When this run ended, ms.
    ended_ms: Option<u64>,
    /// Since when the bot stands under its walk, ms.
    under_since_ms: Option<u64>,
    /// When the bot last asked to be unstuck, ms.
    unstuck_ms: Option<u64>,
    /// How many times the bot asked to be unstuck in this run.
    unstucks: u32,
    /// Whether the group leaves each run by a vote, and whether this bot starts it.
    votes: Option<bool>,
    /// The part of the bot in the vote of this run.
    vote: Option<LeaveVote>,
}

impl Run {
    /// The run of the game mode `game_mode_id` along `route`; the bot waits for its whole
    /// group of `group_size` first.
    pub fn new(game_mode_id: &str, group_size: usize, route: Route) -> Self {
        Self {
            game_mode_id: game_mode_id.to_owned(),
            game_mode: lowercase_crc32(game_mode_id),
            difficulty: 0,
            difficulty_given: None,
            group_size,
            stage: Stage::Grouping,
            since_ms: None,
            refusal: None,
            entered: false,
            way_in: WayIn::Afar,
            route,
            pack_wait_since: None,
            runs_wanted: 1,
            past: Vec::new(),
            refusals_in_row: 0,
            ended_ms: None,
            under_since_ms: None,
            unstuck_ms: None,
            unstucks: 0,
            votes: None,
            vote: None,
        }
    }

    /// This run, which the group leaves by a vote; `starts`: this bot starts it.
    #[must_use]
    pub const fn left_by_vote(mut self, starts: bool) -> Self {
        self.votes = Some(starts);
        self
    }

    /// This run with the way in `way_in`.
    #[must_use]
    pub const fn by(mut self, way_in: WayIn) -> Self {
        self.way_in = way_in;
        self
    }

    /// Whether the character of `world` stands in the run.
    fn holds(&self, world: &World) -> bool {
        match self.way_in {
            WayIn::Matched => world.matched_run().is_some(),
            WayIn::Afar | WayIn::Door => world.in_arena(),
        }
    }

    /// The recipe of the leave and its values.
    fn leave(&self, world: &World) -> (&'static str, Vec<(u64, Fill)>) {
        world
            .matched_run()
            .filter(|_| self.way_in == WayIn::Matched)
            .map_or_else(|| (DUNGEON_LEAVE, Vec::new()), matched_leave)
    }

    /// This run at the mutation `difficulty`; 0: a normal run.
    #[must_use]
    pub const fn mutated(mut self, difficulty: u8) -> Self {
        self.difficulty = difficulty;
        self
    }

    /// The bot's value in each entry message (5037).
    fn entry_choices(&self) -> Choices {
        Choices {
            fills: vec![(
                REQUEST_REMOTE_ENTER_DUNGEON_TYPE_INDEX,
                Fill::MutationDifficulty(self.difficulty),
            )],
            ..Choices::default()
        }
    }

    /// Whether the bot, with its feet at `feet` (east, north and height, m), asks to be unstuck
    /// at `now_ms`: it plays the run inside and stood under its walk for [`FALL_WAIT_MS`]
    /// ([`Route::under_walk`]), and its last ask is [`UNSTUCK_PAUSE_MS`] ago. Counts one ask.
    pub fn asks_unstuck(&mut self, feet: [f32; 3], now_ms: u64) -> bool {
        let inside = matches!(self.stage, Stage::Inside | Stage::Ended);
        if !inside || !self.route.under_walk(feet) {
            self.under_since_ms = None;
            return false;
        }
        let since = *self.under_since_ms.get_or_insert(now_ms);
        let paused = unstuck_allowed(self.unstuck_ms, now_ms);
        if now_ms.saturating_sub(since) < FALL_WAIT_MS || !paused {
            return false;
        }
        self.unstuck_ms = Some(now_ms);
        self.under_since_ms = None;
        self.unstucks += 1;
        true
    }

    /// This run, played `runs` times in all; 0: again and again while the bot runs.
    #[must_use]
    pub const fn times(mut self, runs: u32) -> Self {
        self.runs_wanted = runs;
        self
    }

    /// Whether another run follows the one that ended: more runs are wanted and the refusals
    /// did not repeat [`MAX_REFUSALS_IN_ROW`] times.
    fn another_follows(&self) -> bool {
        let refusals = self.refusals_in_row + usize::from(self.refusal.is_some());
        let played = u32::try_from(self.past.len() + 1).unwrap_or(u32::MAX);
        refusals < MAX_REFUSALS_IN_ROW && (self.runs_wanted == 0 || played < self.runs_wanted)
    }

    /// Whether this run ended: the bot left the instance after it, or a step was refused.
    const fn ended(&self) -> bool {
        matches!(self.stage, Stage::Over) || self.refusal.is_some()
    }

    /// Starts the next run at `now_ms`: this run's line is kept, the route starts over.
    fn again(&mut self, now_ms: u64) {
        self.past.push(self.line());
        if self.refusal.take().is_some() {
            self.refusals_in_row += 1;
        } else {
            self.refusals_in_row = 0;
        }
        self.entered = false;
        self.difficulty_given = None;
        self.unstucks = 0;
        self.route.restart();
        self.pack_wait_since = None;
        self.ended_ms = None;
        self.next(Stage::Grouping, now_ms);
    }

    /// The report line of every run: the ones that ended before this one, then this one.
    pub fn lines(&self) -> Vec<String> {
        self.past
            .iter()
            .cloned()
            .chain(std::iter::once(self.line()))
            .collect()
    }

    /// The place on the route's path to fight an enemy at `enemy` from ([`Route::stand_for`]).
    pub fn stand_for(&self, enemy: [f32; 3], feet: [f32; 3]) -> Option<[f32; 2]> {
        self.route.stand_for(enemy, feet)
    }

    /// Whether the bot waits at `now_ms` for the members of its group at `members` (east,
    /// north and height, m): one stays behind on the path ([`Route::leaves_behind`]), for at
    /// most [`PACK_WAIT_MS`].
    pub fn waits_for_group(&mut self, members: &[[f32; 3]], now_ms: u64) -> bool {
        if !self.route.leaves_behind(members) {
            self.pack_wait_since = None;
            return false;
        }
        let since_ms = *self.pack_wait_since.get_or_insert(now_ms);
        now_ms.saturating_sub(since_ms) < PACK_WAIT_MS
    }

    /// The route place to walk to from `here` while the bot plays the run inside.
    pub fn route_goal(&mut self, here: [f32; 2]) -> Option<[f32; 2]> {
        matches!(self.stage, Stage::Inside | Stage::Ended)
            .then(|| self.route.next(here))
            .flatten()
    }

    /// The game mode of the run while the bot is inside, and the next points of its route from
    /// where it is (none without a route).
    pub fn inside(&self) -> Option<(&str, Vec<[f32; 2]>)> {
        matches!(self.stage, Stage::Inside | Stage::Ended)
            .then(|| (self.game_mode_id.as_str(), self.route.ahead()))
    }

    /// Where the run stands.
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// Whether the runs stopped: the last one wanted ended, or the refusals repeated.
    pub fn over(&self) -> bool {
        self.ended() && !self.another_follows()
    }

    /// Why the run stopped early.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// One report line: the game mode, the stage, whether the bot stood in the instance, the
    /// route places it reached, and the refusal.
    pub fn line(&self) -> String {
        let entered = if self.entered {
            "entered"
        } else {
            "never entered"
        };
        let line = format!(
            "run {} {} {}: {entered}; route {} of {}",
            self.past.len() + 1,
            self.game_mode_id,
            self.stage.name(),
            self.route.reached(),
            self.route.len()
        );
        let line = if self.difficulty > 0 {
            let given = self
                .difficulty_given
                .map_or_else(|| "none".to_owned(), |given| given.to_string());
            format!(
                "{line}; difficulty {} asked, {given} given",
                self.difficulty
            )
        } else {
            line
        };
        let line = if self.unstucks > 0 {
            format!("{line}; unstuck {} times", self.unstucks)
        } else {
            line
        };
        match &self.refusal {
            Some(refusal) => format!("{line}; refused: {refusal}"),
            None => line,
        }
    }

    /// One step at `now_ms` (time since the bot started) while the bot is idle and alive: reads
    /// the server's answers and plays the next recipe of the way in or out.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError`] when a recipe is missing or cannot be played.
    pub fn step(
        &mut self,
        body: &mut Body,
        recipes: &[Recipe],
        sends: &PreparedSends,
        known: &Known,
        now_ms: u64,
    ) -> Result<RunNext, BodyError> {
        if self.stage == Stage::Grouping {
            body.world_mut().forget_vote();
            self.vote = self.votes.map(LeaveVote::new);
        }
        let answers = body.world_mut().take_arena_answers();
        let ended = body.world_mut().take_run_end();
        if self.ended() {
            let ended_ms = *self.ended_ms.get_or_insert(now_ms);
            if self.another_follows() && now_ms.saturating_sub(ended_ms) >= RUN_AGAIN_PAUSE_MS {
                self.again(now_ms);
            }
            return Ok(RunNext::Wait);
        }
        let since = *self.since_ms.get_or_insert(now_ms);
        let waited = now_ms.saturating_sub(since);
        let world = body.world();
        match self.stage {
            Stage::Grouping if self.way_in == WayIn::Matched => {
                self.enter(now_ms);
                return Ok(RunNext::Hunt);
            }
            Stage::Grouping => {
                if !world.social().group_is_whole(self.group_size) {
                    if waited >= GROUP_TIMEOUT_MS {
                        self.refuse(&format!(
                            "{} of {} players are in the group",
                            world.social().group_size(),
                            self.group_size
                        ));
                    }
                    return Ok(RunNext::Wait);
                }
                if self.way_in == WayIn::Door {
                    let recipe = recipe_of(recipes, DUNGEON_ACTIVATE, body)?;
                    body.play(recipe, sends, known, None, &self.entry_choices())?;
                    self.next(Stage::Activating, now_ms);
                    return Ok(RunNext::Wait);
                }
                let recipe = recipe_of(recipes, DUNGEON_ASK, body)?;
                let ask = OwnSend {
                    type_index: nw_messages::arena::REQUEST_REMOTE_INTERACT_TYPE_INDEX,
                    fill: Some(Fill::GameMode(self.game_mode)),
                };
                body.play_own(recipe, sends, &[ask])?;
                self.next(Stage::Asking, now_ms);
            }
            Stage::Asking => {
                let answer = answers.iter().find_map(|answer| match answer {
                    ArenaServerMsg::RemoteInteractResult {
                        game_mode, allowed, ..
                    } if *game_mode == self.game_mode => Some(*allowed),
                    _ => None,
                });
                match answer {
                    Some(true) => {
                        let recipe = recipe_of(recipes, DUNGEON_ACTIVATE, body)?;
                        body.play(recipe, sends, known, None, &self.entry_choices())?;
                        self.next(Stage::Activating, now_ms);
                    }
                    Some(false) => self.refuse("the server does not allow the game mode"),
                    None if waited >= ANSWER_TIMEOUT_MS => self.refuse("no answer to the ask"),
                    None => {}
                }
            }
            Stage::Activating => {
                let refused = answers.iter().find_map(|answer| match answer {
                    ArenaServerMsg::ActivateResult { response, .. }
                        if *response != ActivateResponse::Success =>
                    {
                        Some(*response)
                    }
                    _ => None,
                });
                if let Some(response) = refused {
                    self.refuse(&format!("activation answer {response:?}"));
                } else if world.in_arena() {
                    self.enter(now_ms);
                } else if world.queued() {
                    let recipe = recipe_of(recipes, DUNGEON_TELEPORT, body)?;
                    body.play(recipe, sends, known, None, &self.entry_choices())?;
                    self.next(Stage::Teleporting, now_ms);
                } else if waited >= ANSWER_TIMEOUT_MS {
                    self.refuse("the own arena state never queued the instance");
                }
            }
            Stage::Teleporting => {
                if world.in_arena() {
                    self.enter(now_ms);
                } else if waited >= ENTRY_TIMEOUT_MS {
                    self.refuse("the own arena state never said in the instance");
                }
            }
            Stage::Inside => {
                self.difficulty_given = world.mutation_difficulty();
                if ended {
                    self.next(Stage::Ended, now_ms);
                    return Ok(RunNext::Hunt);
                }
                if !self.holds(world) {
                    self.refuse("put out of the instance before the run's end");
                    return Ok(RunNext::Wait);
                }
                if let Some(vote) = &mut self.vote {
                    let clock_ns = world.synced_clock().map(|clock| clock.now_ns());
                    match vote.step(world.vote_news(), clock_ns, waited) {
                        VoteNext::Play(action) => {
                            let recipe = recipe_of(recipes, action, body)?;
                            body.play(recipe, sends, known, None, &Choices::default())?;
                        }
                        VoteNext::Wait => {}
                        VoteNext::Passed => self.next(Stage::Leaving, now_ms),
                        VoteNext::Failed(reason) => self.refuse(&reason),
                    }
                    return Ok(RunNext::Wait);
                }
                return Ok(RunNext::Hunt);
            }
            Stage::Ended => {
                if !self.holds(world) {
                    self.next(Stage::Over, now_ms);
                } else if waited >= LEAVE_AFTER_END_MS {
                    let (action, fills) = self.leave(world);
                    let choices = Choices {
                        fills,
                        ..Choices::default()
                    };
                    let recipe = recipe_of(recipes, action, body)?;
                    body.play(recipe, sends, known, None, &choices)?;
                    self.next(Stage::Leaving, now_ms);
                } else {
                    return Ok(RunNext::Hunt);
                }
            }
            Stage::Leaving => {
                if !self.holds(world) {
                    self.next(Stage::Over, now_ms);
                } else if waited >= ENTRY_TIMEOUT_MS {
                    self.refuse("the server kept the bot in the ended run");
                }
            }
            Stage::Over => {}
        }
        Ok(RunNext::Wait)
    }

    fn enter(&mut self, now_ms: u64) {
        self.entered = true;
        self.next(Stage::Inside, now_ms);
    }

    fn next(&mut self, stage: Stage, now_ms: u64) {
        self.stage = stage;
        self.since_ms = Some(now_ms);
    }

    fn refuse(&mut self, reason: &str) {
        self.refusal = Some(reason.to_owned());
    }
}

/// The built recipe of `action` for the body's device.
fn recipe_of<'a>(
    recipes: &'a [Recipe],
    action: &str,
    body: &Body,
) -> Result<&'a Recipe, BodyError> {
    built_recipe(recipes, action, body.device()).ok_or_else(|| no_recipe_for_device(action))
}

#[cfg(test)]
mod tests {
    use nw_messages::entity_ids::RAW_ID_LEN;
    use nw_messages::{InputDevice, InputHead};

    use super::*;
    use crate::leave_vote::{RESULT_TIMEOUT_MS, START_AFTER_MS};
    use crate::pairs::{ALONE, PAIR_SIZE};

    const GAME_MODE: &str = "DungeonShatteredObelisk";

    fn body() -> Body {
        Body::new(InputDevice::Keys, InputHead::default())
    }

    #[test]
    fn a_group_run_waits_for_the_group_and_stops_after_its_timeout() {
        let mut run = Run::new(GAME_MODE, PAIR_SIZE, Route::default());
        let mut body = body();
        let known = Known::default();
        let sends = PreparedSends::default();
        let next = run
            .step(&mut body, &[], &sends, &known, 0)
            .expect("no recipe is looked up before the group");
        assert_eq!(next, RunNext::Wait);
        assert_eq!(run.stage(), Stage::Grouping);
        assert!(!run.over());
        run.step(&mut body, &[], &sends, &known, GROUP_TIMEOUT_MS)
            .expect("the wait ends");
        assert!(run.over());
        assert_eq!(
            run.line(),
            format!(
                "run 1 {GAME_MODE} grouping: never entered; route 0 of 0; refused: 0 \
                 of {PAIR_SIZE} players are in the group"
            )
        );
    }

    #[test]
    fn a_bot_that_runs_again_and_again_stops_after_repeated_refusals() {
        let mut run = Run::new(GAME_MODE, PAIR_SIZE, Route::default()).times(0);
        let mut body = body();
        let known = Known::default();
        let sends = PreparedSends::default();
        let mut now_ms = 0;
        for refused in 1..=MAX_REFUSALS_IN_ROW {
            run.step(&mut body, &[], &sends, &known, now_ms)
                .expect("the run waits for its group");
            now_ms += GROUP_TIMEOUT_MS;
            run.step(&mut body, &[], &sends, &known, now_ms)
                .expect("the wait ends");
            assert!(run.refusal().is_some(), "refusal {refused}");
            now_ms += 1;
            run.step(&mut body, &[], &sends, &known, now_ms)
                .expect("the run ended");
            assert_eq!(run.stage(), Stage::Grouping, "no new run before the pause");
            assert_eq!(run.over(), refused == MAX_REFUSALS_IN_ROW);
            now_ms += RUN_AGAIN_PAUSE_MS;
            run.step(&mut body, &[], &sends, &known, now_ms)
                .expect("the pause ends");
        }
        assert!(run.over(), "the refusals repeated");
        let lines = run.lines();
        assert_eq!(lines.len(), MAX_REFUSALS_IN_ROW);
        assert!(lines[1].starts_with("run 2 "), "{lines:?}");
    }

    #[test]
    fn a_bot_under_its_path_asks_to_be_unstuck_after_a_wait_and_not_again_soon() {
        const FLOOR_Z: f32 = 100.0;
        let walk = vec![[0.0, 0.0, FLOOR_Z], [0.0, WALK_STEP_M, FLOOR_Z]];
        let mut run = Run::new(GAME_MODE, ALONE, Route::new(walk, Vec::new()));
        let fallen = [0.0, 1.0, FLOOR_Z - FALL_DROP_M * 2.0];
        assert!(!run.asks_unstuck(fallen, FALL_WAIT_MS), "not inside yet");
        run.enter(0);
        assert!(!run.asks_unstuck([0.0, 1.0, FLOOR_Z], 0), "on the path");
        assert!(!run.asks_unstuck(fallen, 1));
        assert!(run.asks_unstuck(fallen, 1 + FALL_WAIT_MS));
        let later = 1 + FALL_WAIT_MS * 3;
        assert!(!run.asks_unstuck(fallen, later), "the pause holds");
        assert!(run.asks_unstuck(fallen, 1 + FALL_WAIT_MS + UNSTUCK_PAUSE_MS + FALL_WAIT_MS));
        assert!(run.line().ends_with("unstuck 2 times"), "{}", run.line());
    }

    #[test]
    fn a_mutated_run_asks_for_its_difficulty_and_reports_the_given_one() {
        const DIFFICULTY: u8 = 3;
        let mut run = Run::new(GAME_MODE, ALONE, Route::default()).mutated(DIFFICULTY);
        assert_eq!(
            run.entry_choices()
                .fill(REQUEST_REMOTE_ENTER_DUNGEON_TYPE_INDEX),
            Some(&Fill::MutationDifficulty(DIFFICULTY))
        );
        assert!(run.line().ends_with("difficulty 3 asked, none given"));
        run.difficulty_given = Some(DIFFICULTY);
        assert!(run.line().ends_with("difficulty 3 asked, 3 given"));
    }

    #[test]
    fn a_matched_run_starts_inside_and_leaves_with_its_own_ids() {
        const RUN: ObjectRef = ObjectRef {
            id: [1; RAW_ID_LEN],
            entity: 2,
            target: 3,
        };
        let matched = World::in_matched_run(RUN);
        let mut run = Run::new(GAME_MODE, PAIR_SIZE, Route::default()).by(WayIn::Matched);
        let next = run
            .step(
                &mut body(),
                &[],
                &PreparedSends::default(),
                &Known::default(),
                0,
            )
            .expect("no recipe is needed to be inside");
        assert_eq!((next, run.stage()), (RunNext::Hunt, Stage::Inside));
        assert!(run.holds(&matched) && !run.holds(&World::default()));
        assert_eq!(
            run.leave(&matched),
            (
                EXPEDITION_LEAVE,
                vec![(LEAVE_GAME_MODE_TYPE_INDEX, Fill::Object(RUN))]
            )
        );
        let asked = Run::new(GAME_MODE, ALONE, Route::default());
        assert_eq!(asked.leave(&matched).0, DUNGEON_LEAVE);
    }

    #[test]
    fn a_vote_run_starts_the_vote_inside_and_reports_a_failed_one() {
        let mut run = Run::new(GAME_MODE, PAIR_SIZE, Route::default())
            .by(WayIn::Matched)
            .left_by_vote(false);
        let mut body = body();
        *body.world_mut() = World::in_matched_run(ObjectRef {
            id: [1; RAW_ID_LEN],
            entity: 2,
            target: 3,
        });
        let (known, sends) = (Known::default(), PreparedSends::default());
        let mut step = |run: &mut Run, now_ms| {
            run.step(&mut body, &[], &sends, &known, now_ms)
                .expect("a waiting voter plays no recipe")
        };
        step(&mut run, 0);
        assert_eq!(step(&mut run, 1), RunNext::Wait, "a vote run does not hunt");
        assert_eq!(run.stage(), Stage::Inside);
        step(&mut run, START_AFTER_MS + RESULT_TIMEOUT_MS);
        assert_eq!(run.refusal(), Some("no vote was open"));
    }

    #[test]
    fn a_solo_run_asks_at_once_and_needs_its_recipe() {
        let mut run = Run::new(GAME_MODE, ALONE, Route::default());
        let error = run
            .step(
                &mut body(),
                &[],
                &PreparedSends::default(),
                &Known::default(),
                0,
            )
            .expect_err("no ask recipe");
        assert!(error.to_string().contains(DUNGEON_ASK), "{error}");
    }

    #[test]
    fn a_bot_waits_for_a_member_behind_on_the_path_but_not_for_ever() {
        const FLOOR_Z: f32 = 150.0;
        let points = u16::try_from(PACK_LEAD_POINTS * 2).expect("small");
        let walk: Vec<[f32; 3]> = (0..points)
            .map(|point| [0.0, f32::from(point) * WALK_STEP_M, FLOOR_Z])
            .collect();
        let ahead = walk[walk.len() - 2];
        let mut run = Run::new(GAME_MODE, ALONE, Route::new(walk, Vec::new()));
        run.route.next([ahead[0], ahead[1]]);
        let start = [0.0, 0.0, FLOOR_Z];
        let near = [ahead[0], ahead[1] - WALK_STEP_M, FLOOR_Z];
        assert!(!run.waits_for_group(&[near], 0), "the group is together");
        assert!(
            run.waits_for_group(&[near, start], 0),
            "a member at the start"
        );
        assert!(run.waits_for_group(&[start], PACK_WAIT_MS - 1));
        assert!(
            !run.waits_for_group(&[start], PACK_WAIT_MS),
            "a member that stays behind is left"
        );
        assert!(
            !run.waits_for_group(&[[0.0, 0.0, FLOOR_Z - PATH_HEIGHT_M * 4.0]], 0),
            "a member under the path is lost"
        );
    }

    #[test]
    fn a_run_fights_from_the_path_point_nearest_the_enemy() {
        const FLOOR_Z: f32 = 150.0;
        const HALL_UNDER_Z: f32 = 140.0;
        const FEET: [f32; 3] = [0.0, 0.0, FLOOR_Z];
        const FAR_N: f32 = DUNGEON_ENGAGE_M * 3.0;
        let walk = vec![
            [0.0, 0.0, FLOOR_Z],
            [0.0, 2.0, FLOOR_Z],
            [0.0, FAR_N, FLOOR_Z],
        ];
        let run = Run::new(GAME_MODE, ALONE, Route::new(walk, Vec::new()));
        assert_eq!(
            run.stand_for([PATH_WIDTH_M, 2.0, FLOOR_Z + PATH_HEIGHT_M], FEET),
            Some([0.0, 2.0]),
            "the bot waits on the path beside the enemy"
        );
        assert_eq!(
            run.stand_for([PATH_WIDTH_M * 2.0, 0.0, FLOOR_Z], FEET),
            None,
            "off the path"
        );
        assert_eq!(
            run.stand_for([0.0, 0.0, HALL_UNDER_Z], FEET),
            None,
            "on a floor under the path"
        );
        assert_eq!(
            run.stand_for([0.0, FAR_N, FLOOR_Z], FEET),
            None,
            "on the path but far ahead"
        );
        let area = Encounter {
            place: [0.0, FAR_N / 2.0, FLOOR_Z],
            radius_m: FAR_N,
        };
        let held = Run::new(
            GAME_MODE,
            ALONE,
            Route::new(run.route.walk.clone(), vec![area]),
        );
        assert_eq!(
            held.stand_for([0.0, FAR_N, FLOOR_Z], FEET),
            Some([0.0, FAR_N]),
            "an enemy far ahead in the same encounter: the group fights it"
        );
        assert_eq!(
            held.stand_for([0.0, FAR_N, HALL_UNDER_Z], FEET),
            None,
            "in the encounter, but on a floor under the path"
        );
        let outside_area = [0.0, 0.0, FLOOR_Z - FAR_N * 2.0];
        assert_eq!(
            held.stand_for([0.0, FAR_N, FLOOR_Z], outside_area),
            None,
            "feet outside the encounter: the near rule only"
        );
    }

    #[test]
    fn a_route_walks_the_retail_points_in_order_and_counts_the_encounters() {
        const ENCOUNTER: Encounter = Encounter {
            place: [0.0, 20.0, 0.0],
            radius_m: ROUTE_REACHED_M,
        };
        let walk = vec![
            [0.0, 0.0, 0.0],
            [0.0, 10.0, 0.0],
            [0.0, 20.0, 0.0],
            [10.0, 20.0, 0.0],
        ];
        let mut route = Route::new(walk, vec![ENCOUNTER]);
        assert_eq!(
            route.next([0.0, 0.0]),
            Some([0.0, 10.0]),
            "the first point passed"
        );
        assert_eq!(route.next([0.0, 5.0]), Some([0.0, 10.0]));
        assert_eq!(route.reached(), 0);
        assert_eq!(
            route.next([3.0, 16.0]),
            Some([0.0, 20.0]),
            "pulled off the walk, the bot goes to the nearest point ahead"
        );
        assert_eq!(route.reached(), 1, "the encounter is near");
        assert_eq!(
            route.next([0.0, 0.0]),
            Some([0.0, 10.0]),
            "a respawned bot takes up the walk at the spawn"
        );
        assert_eq!(route.next([0.0, 20.0]), Some([10.0, 20.0]));
        assert_eq!(route.next([10.0, 20.0]), None, "the walk's end");
        route.restart();
        assert_eq!(route.reached(), 0, "a new run reached no encounter");
        assert_eq!(
            route.next([0.0, 0.0]),
            Some([0.0, 10.0]),
            "and walks from the start"
        );
        let mut outside = Run::new(
            GAME_MODE,
            ALONE,
            Route::new(vec![[1.0, 1.0, 0.0]], Vec::new()),
        );
        assert_eq!(
            outside.route_goal([0.0, 0.0]),
            None,
            "no route before the instance"
        );
    }

    #[test]
    fn the_game_mode_goes_out_as_the_crc_of_its_lowercase_id() {
        let run = Run::new(GAME_MODE, ALONE, Route::default());
        assert_eq!(run.game_mode, lowercase_crc32(&GAME_MODE.to_lowercase()));
        assert_eq!(Stage::Over.name(), "over");
    }
}
