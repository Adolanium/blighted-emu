// SPDX-License-Identifier: AGPL-3.0-or-later
//! The way a player finds to a far place: along the roads, around walls and cliffs, and through
//! water where the way round it is long, as seen in the client's own level data ([`WayMap`]).
//!
//! One thread serves every bot of the fleet ([`WayFinder`]): it reads the map of a level once,
//! when a bot first asks for a way there, and searches one way after the other. A bot stands
//! while it waits, then walks from point to point ([`Way`]); the server moves its body. A way
//! that cannot reach the goal ends at the place nearest to it, and the bot goes straight from
//! there. Where a bot comes no farther, that cell is closed to its next search. A door on the
//! way is passed by its use ([`Heading::Pass`]), an edge by a climb ([`Heading::Climb`]).
//!
//! The map only says where to try to walk. A bot that stops on an open way, or that walks where
//! the map has a wall, is a lead and no fault of anyone yet ([`Way::leads`]).

use std::cmp::Ordering;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use nw_formats::way_map::{AUTO_STEP_UP_M, Cell, FloorRef, GroundKind, STEPS, WayDoor, WayMap};
use nw_messages::level_info::OPEN_WORLD_LEVEL;

use crate::brain::distance;
use crate::errand::USE_REACH_M;
use crate::rng::Rng;

/// The file name of the way map in a level's folder.
const WAY_MAP_FILE: &str = "way-map.bin";
/// The cost of a metre off the roads, in metres of road (Inferred: a player on foot follows a
/// road that is not much longer).
const OFF_ROAD_COST: f32 = 1.6;
/// How fast a player runs and swims, m/s (Observed: retail players run at 5.5, and
/// `newchar-retail-2026-09-18` 1792695842170 ms swims at 3.0 with the forward key alone).
const RUN_MPS: f32 = 5.5;
const SWIM_MPS: f32 = 3.0;
/// The cost of a metre of swimming, in metres of road: the time it takes beside a metre off the
/// roads.
const SWIM_COST: f32 = OFF_ROAD_COST * RUN_MPS / SWIM_MPS;
/// The cost of a climb, in metres of road (Inferred: a player goes round when the way round is
/// short).
const CLIMB_COST_M: f32 = 15.0;
/// How near its foot the bot starts a climb, m.
const CLIMB_REACH_M: f32 = 1.0;
/// How long the bot waits after a climb before it tries again, ms (retail stood on the ledge
/// 2.4 s after the start of the run to it).
const CLIMB_ANSWER_MS: u64 = 3_000;
/// The most floors one search looks at: an open world way of some kilometres.
const MAX_LOOKED_AT: usize = 2_000_000;
/// How far around a place with no floor the nearest floor is looked for, cells.
const SNAP_CELLS: i32 = 4;
/// A goal nearer than this needs no way, m.
const DIRECT_M: f32 = 3.0;
/// A goal that moved less than this keeps its way, m.
const SAME_GOAL_M: f32 = 2.0;
/// A bot this far from its way looks for a new one, m.
const OFF_WAY_M: f32 = 10.0;
/// How far ahead on its way the bot looks, m.
const LOOK_AHEAD_M: f32 = 4.0;
/// How many points of its way after the last one the bot looks for its own place among.
const POINTS_AHEAD: usize = 12;
/// How long a bot may come no farther on its way before the cell ahead is closed, ms: longer
/// than one round of the detour ([`crate::detour`]), and shorter than the wait of the stop rule
/// ([`crate::hang`]), so the bot tries a new way first.
const STUCK_ON_WAY_MS: u64 = 7_000;

/// A side of a door has its floor within this, m: nearer than the door itself (retail puts the
/// player 3 m from it).
const DOOR_SIDE_M: f32 = 2.5;
/// The floors on the two sides of a door are at most this far over or under it, m.
const DOOR_HEIGHT_M: f32 = 2.0;
/// How long the bot waits for a door it used, ms (retail moved the player 44 to 113 ms after the
/// use; the rest is the time a player looks).
const DOOR_ANSWER_MS: u64 = 2_000;
/// The walk of a bot is checked against the map in pieces of this length, m; a longer one is no
/// walk but a door or a teleport.
const PIECE_M: std::ops::Range<f32> = 4.0..5.5;
/// A piece that took longer, ms, or went farther up or down, m, is not checked: the bot fought,
/// climbed or fell.
const PIECE_MS: u64 = 3_000;
const PIECE_RISE_M: f32 = 1.0;
/// The most floors the check of a piece looks at.
const PIECE_LOOKED_AT: usize = 800;
/// A way on the map this many times longer than the piece walked went round a wall.
const PIECE_ROUND: f32 = 4.0;
/// A way comes to a place when it ends within this many cells of it.
const PIECE_END_CELLS: f32 = 2.0;

/// A map that no bot asked for in this time leaves the memory when another one comes.
const MAP_IDLE: Duration = Duration::from_mins(5);

/// A question to the way finder.
#[derive(Debug)]
enum Question {
    /// The way from the feet `from` to `to` around the places `closed`.
    Way {
        level: String,
        from: [f32; 3],
        to: [f32; 2],
        closed: Vec<[f32; 2]>,
        answer: Sender<Vec<WayPoint>>,
    },
    /// Whether the map lets a player walk from the feet `from` to the feet `to`.
    Walked {
        level: String,
        from: [f32; 3],
        to: [f32; 3],
        answer: Sender<bool>,
    },
}

/// How a player comes from one point of a way to the next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum By {
    /// On foot, or as a swimmer.
    Walk,
    /// Over an edge whose top is at this height, m.
    Climb(f32),
    /// Through this door.
    Door(WayDoor),
}

/// A point of a way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WayPoint {
    /// The place, east and north, m.
    pub place: [f32; 2],
    /// What leads here from the point before.
    pub by: By,
}

/// The one way finder of a fleet.
#[derive(Debug, Clone)]
pub struct WayFinder {
    questions: Sender<Question>,
}

impl WayFinder {
    /// The way finder over the way maps of the levels folder `levels`, on a thread of its own
    /// that ends with the last clone.
    ///
    /// # Errors
    ///
    /// Returns the reason when the open world has no way map there.
    pub fn of_levels(levels: PathBuf) -> Result<Self, String> {
        let open_world = levels.join(OPEN_WORLD_LEVEL.folder).join(WAY_MAP_FILE);
        if !open_world.is_file() {
            return Err(format!("{}: no way map", open_world.display()));
        }
        let (questions, asked) = channel::<Question>();
        std::thread::spawn(move || {
            let mut maps = Maps::default();
            // A bot that ended or asked for another way takes no answer.
            while let Ok(question) = asked.recv() {
                match question {
                    Question::Way {
                        level,
                        from,
                        to,
                        closed,
                        answer,
                    } => {
                        let way = maps
                            .at(&levels, level, Instant::now())
                            .map_or_else(Vec::new, |map| find_way(map, from, to, &closed));
                        let _ = answer.send(way);
                    }
                    Question::Walked {
                        level,
                        from,
                        to,
                        answer,
                    } => {
                        let open = maps
                            .at(&levels, level, Instant::now())
                            .is_none_or(|map| is_open(map, from, to));
                        let _ = answer.send(open);
                    }
                }
            }
        });
        Ok(Self { questions })
    }

    /// Asks for the way in `level` from the feet `from` to `to`, around the places `closed`.
    fn ask(
        &self,
        level: &str,
        from: [f32; 3],
        to: [f32; 2],
        closed: Vec<[f32; 2]>,
    ) -> Receiver<Vec<WayPoint>> {
        let (answer, answered) = channel();
        // With the thread gone the answer's end tells the bot.
        let _ = self.questions.send(Question::Way {
            level: level.to_owned(),
            from,
            to,
            closed,
            answer,
        });
        answered
    }

    /// Asks whether the map of `level` lets a player walk from the feet `from` to the feet `to`.
    fn ask_walked(&self, level: &str, from: [f32; 3], to: [f32; 3]) -> Receiver<bool> {
        let (answer, answered) = channel();
        let _ = self.questions.send(Question::Walked {
            level: level.to_owned(),
            from,
            to,
            answer,
        });
        answered
    }
}

/// The way maps in memory, each with the time it was asked last: `None` for a level that has
/// none that reads.
#[derive(Debug, Default)]
struct Maps(HashMap<String, (Instant, Option<WayMap>)>);

impl Maps {
    /// The way map of `level` at `now`, read from the levels folder `levels` when it is not in
    /// memory; then the maps that no bot asked for since [`MAP_IDLE`] go out of it.
    fn at(&mut self, levels: &Path, level: String, now: Instant) -> Option<&WayMap> {
        if !self.0.contains_key(&level) {
            self.0
                .retain(|_, (asked, _)| now.duration_since(*asked) < MAP_IDLE);
        }
        let (asked, map) = self
            .0
            .entry(level)
            .or_insert_with_key(|level| (now, read_map(levels, level)));
        *asked = now;
        map.as_ref()
    }
}

/// The way map of `level` in the levels folder `levels`; `None` for a level without one that
/// reads, where the bots walk straight.
fn read_map(levels: &Path, level: &str) -> Option<WayMap> {
    let bytes = std::fs::read(levels.join(level).join(WAY_MAP_FILE)).ok()?;
    WayMap::from_bytes(&bytes).ok()
}

/// A floor in the queue of the search: the cheapest whole way first.
#[derive(Debug, Clone, Copy)]
struct Queued {
    whole: f32,
    at: FloorRef,
}

impl PartialEq for Queued {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Queued {}

impl Ord for Queued {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .whole
            .total_cmp(&self.whole)
            .then_with(|| other.at.cmp(&self.at))
    }
}

impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The cell nearest to `at` that `takes` accepts, at most [`SNAP_CELLS`] away.
fn nearest_cell(map: &WayMap, at: [f32; 2], takes: impl Fn(Cell) -> bool) -> Option<Cell> {
    let [column, row] = map.cell_at(at);
    let around = -SNAP_CELLS..=SNAP_CELLS;
    around
        .clone()
        .flat_map(|dx| around.clone().map(move |dy| [column + dx, row + dy]))
        .filter(|cell| takes(*cell))
        .min_by(|a, b| distance(map.middle(*a), at).total_cmp(&distance(map.middle(*b), at)))
}

/// The floors that the doors of `map` join, both ways.
fn door_steps(map: &WayMap) -> Vec<(FloorRef, FloorRef, WayDoor)> {
    map.doors()
        .iter()
        .filter_map(|door| {
            let beside = |side: [f32; 2]| {
                let cell = nearest_cell(map, side, |cell| {
                    distance(map.middle(cell), side) <= DOOR_SIDE_M && leads_on(map, cell)
                })?;
                let at = map.nearest_floor(cell, door.place[2])?;
                let off_m = (map.floor(at)?.height_m() - door.place[2]).abs();
                (off_m <= DOOR_HEIGHT_M).then_some(at)
            };
            let [one, other] = door.sides.map(beside);
            Some((one?, other?, *door))
        })
        .flat_map(|(one, other, door)| [(one, other, door), (other, one, door)])
        .collect()
}

/// Whether a player walks on from a floor of `cell`.
fn leads_on(map: &WayMap, cell: Cell) -> bool {
    map.floors(cell).iter().any(|floor| floor.steps != 0)
}

/// Whether `map` lets a player walk from the feet `from` to the feet `to`, some metres away.
fn is_open(map: &WayMap, from: [f32; 3], to: [f32; 3]) -> bool {
    let goal = [to[0], to[1]];
    let way = search(map, from, goal, &[], PIECE_LOOKED_AT);
    let long: f32 = way
        .windows(2)
        .map(|pair| distance(pair[0].place, pair[1].place))
        .sum();
    way.last()
        .is_some_and(|end| distance(end.place, goal) <= PIECE_END_CELLS * map.cell_m())
        && long <= PIECE_ROUND * distance([from[0], from[1]], goal)
}

/// The points of the cheapest way on `map` from the feet `from` to `to` around the cells
/// of the places `closed`, east and north, m; where no way leads there, the way to the place nearest to it.
/// Empty when no floor is near the start.
pub fn find_way(map: &WayMap, from: [f32; 3], to: [f32; 2], closed: &[[f32; 2]]) -> Vec<WayPoint> {
    search(map, from, to, closed, MAX_LOOKED_AT)
}

/// [`find_way`] that looks at `most` floors at most.
fn search(
    map: &WayMap,
    from: [f32; 3],
    to: [f32; 2],
    closed: &[[f32; 2]],
    most: usize,
) -> Vec<WayPoint> {
    let closed: HashSet<Cell> = closed.iter().map(|place| map.cell_at(*place)).collect();
    let doors = door_steps(map);
    let leads_on = |cell: Cell| leads_on(map, cell);
    let Some(start) = nearest_cell(map, [from[0], from[1]], leads_on)
        .and_then(|cell| map.nearest_floor(cell, from[2]))
    else {
        return Vec::new();
    };
    let end = nearest_cell(map, to, leads_on).unwrap_or_else(|| map.cell_at(to));
    let left = |cell: Cell| distance(map.middle(cell), map.middle(end));
    // The cost to each floor and the floor before it.
    let mut seen: HashMap<FloorRef, (f32, FloorRef)> = HashMap::from([(start, (0.0, start))]);
    let mut nearest = (left(start.cell), start);
    let mut queue = BinaryHeap::from([Queued {
        whole: nearest.0,
        at: start,
    }]);
    let mut looked_at = 0;
    while let Some(Queued { whole, at }) = queue.pop() {
        let (cost, _) = seen[&at];
        if whole > cost + left(at.cell) {
            continue;
        }
        if left(at.cell) < nearest.0 {
            nearest = (left(at.cell), at);
        }
        looked_at += 1;
        if at.cell == end || looked_at > most {
            break;
        }
        let through = doors
            .iter()
            .filter(|(side, _, _)| *side == at)
            .map(|(_, other, _)| *other);
        let steps = (0..STEPS.len()).filter_map(|step| map.next(at, step));
        let climbs = (0..STEPS.len()).filter_map(|step| map.climb(at, step));
        let level = steps.chain(through).map(|next| (next, 0.0));
        for (next, extra) in level.chain(climbs.map(|next| (next, CLIMB_COST_M))) {
            if closed.contains(&next.cell) {
                continue;
            }
            let rate = match map.floor(next).map(|floor| floor.kind) {
                Some(GroundKind::Road) => 1.0,
                Some(GroundKind::Water) => SWIM_COST,
                Some(GroundKind::Land) | None => OFF_ROAD_COST,
            };
            let there = cost + distance(map.middle(at.cell), map.middle(next.cell)) * rate + extra;
            if seen.get(&next).is_none_or(|(known, _)| there < *known) {
                seen.insert(next, (there, at));
                queue.push(Queued {
                    whole: there + left(next.cell),
                    at: next,
                });
            }
        }
    }
    let mut points = Vec::new();
    let mut at = nearest.1;
    while at != start {
        let before = seen[&at].1;
        let door = doors
            .iter()
            .find(|(side, other, _)| (*side, *other) == (before, at));
        let climb = (0..STEPS.len()).any(|step| map.climb(before, step) == Some(at));
        points.push(WayPoint {
            place: map.middle(at.cell),
            by: match (door, map.floor(at)) {
                (Some((_, _, door)), _) => By::Door(*door),
                (None, Some(top)) if climb => By::Climb(top.height_m()),
                _ => By::Walk,
            },
        });
        at = before;
    }
    points.push(WayPoint {
        place: map.middle(start.cell),
        by: By::Walk,
    });
    points.reverse();
    points
}

/// What a bot does now for its goal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Heading {
    /// Stand: the search runs.
    Wait,
    /// Walk toward this place, east and north, m.
    Toward([f32; 2]),
    /// Use this door, under the interaction id: the bot stands at it.
    Pass(WayDoor, u64),
    /// Climb over the edge toward this place, east and north, m: the bot stands at its foot.
    Climb([f32; 2]),
}

/// The way of one bot to its goal.
#[derive(Debug)]
pub struct Way {
    finder: WayFinder,
    /// The ids of its uses of doors.
    ids: Rng,
    level: String,
    goal: Option<[f32; 2]>,
    search: Option<Receiver<Vec<WayPoint>>>,
    points: Vec<WayPoint>,
    /// The point of the way the bot is nearest to, and since when, ms.
    at: (usize, u64),
    /// The places where the bot came no farther on its ways to this goal.
    closed: Vec<[f32; 2]>,
    /// When the bot used the door or tried the climb ahead last, ms.
    used_ms: Option<u64>,
    /// Where the piece of the walk under way began, and when, ms.
    piece: Option<([f32; 3], u64)>,
    /// The pieces the way finder still checks.
    checks: Vec<([f32; 3], [f32; 3], Receiver<bool>)>,
    leads: BTreeSet<String>,
}

impl Way {
    /// A bot's ways, found by `finder`; the ids of its uses of doors come from `seed`.
    #[must_use]
    pub fn new(finder: WayFinder, seed: u64) -> Self {
        Self {
            finder,
            ids: Rng::new(seed),
            level: String::new(),
            goal: None,
            search: None,
            points: Vec::new(),
            at: (0, 0),
            closed: Vec::new(),
            used_ms: None,
            piece: None,
            checks: Vec::new(),
            leads: BTreeSet::new(),
        }
    }

    /// Where the walk and the map did not agree, one line per place: to be checked against
    /// retail captures or the client's level data, for the map, the bot or the server may be
    /// wrong.
    pub fn leads(&self) -> impl Iterator<Item = &str> {
        self.leads.iter().map(String::as_str)
    }

    /// Checks the walk of the bot with its feet at `feet` in `level` at `now_ms` against the map,
    /// piece by piece.
    fn watch(&mut self, level: &str, feet: [f32; 3], now_ms: u64) {
        let Self {
            checks,
            leads,
            level: known,
            ..
        } = self;
        checks.retain(|(from, to, open)| match open.try_recv() {
            Ok(true) | Err(TryRecvError::Disconnected) => false,
            Ok(false) => {
                leads.insert(format!(
                    "walked where the way map has a wall or no floor: {known} {} to {}",
                    whole_metres(*from),
                    whole_metres(*to)
                ));
                false
            }
            Err(TryRecvError::Empty) => true,
        });
        if *known != level {
            // The checks under way are of the level the bot left.
            checks.clear();
            self.piece = None;
        }
        let Some((from, since_ms)) = self.piece else {
            self.piece = Some((feet, now_ms));
            return;
        };
        let long = distance([from[0], from[1]], [feet[0], feet[1]]);
        if long < PIECE_M.start {
            return;
        }
        self.piece = Some((feet, now_ms));
        if PIECE_M.contains(&long)
            && now_ms.saturating_sub(since_ms) <= PIECE_MS
            && (feet[2] - from[2]).abs() <= PIECE_RISE_M
        {
            let open = self.finder.ask_walked(level, from, feet);
            self.checks.push((from, feet, open));
        }
    }

    /// The next points of the way the bot follows, east and north, m.
    pub fn ahead(&self) -> impl Iterator<Item = [f32; 2]> {
        self.points
            .iter()
            .skip(self.at.0)
            .take(POINTS_AHEAD)
            .map(|point| point.place)
    }

    /// Where the bot with its feet at `feet` in `level` heads for at `now_ms` to come to `goal`.
    pub fn heading(&mut self, level: &str, feet: [f32; 3], goal: [f32; 2], now_ms: u64) -> Heading {
        self.watch(level, feet, now_ms);
        let here = [feet[0], feet[1]];
        if distance(here, goal) <= DIRECT_M {
            return Heading::Toward(goal);
        }
        let new_goal = self.level != level
            || self
                .goal
                .is_none_or(|known| distance(known, goal) > SAME_GOAL_M);
        if new_goal {
            level.clone_into(&mut self.level);
            self.closed.clear();
            self.ask(feet, goal);
        }
        if let Some(search) = &self.search {
            match search.try_recv() {
                Ok(points) => {
                    self.points = points;
                    self.at = (0, now_ms);
                }
                Err(TryRecvError::Empty) => return Heading::Wait,
                Err(TryRecvError::Disconnected) => self.points.clear(),
            }
            self.search = None;
        }
        self.follow(feet, goal, now_ms)
    }

    fn ask(&mut self, feet: [f32; 3], goal: [f32; 2]) {
        self.goal = Some(goal);
        self.points.clear();
        self.used_ms = None;
        self.search = Some(
            self.finder
                .ask(&self.level, feet, goal, self.closed.clone()),
        );
    }

    /// The next place on the way; a new search when the bot left it or comes no farther.
    fn follow(&mut self, feet: [f32; 3], goal: [f32; 2], now_ms: u64) -> Heading {
        let here = [feet[0], feet[1]];
        let (last, since_ms) = self.at;
        let off = |index: usize| {
            self.points
                .get(index)
                .map(|point| distance(here, point.place))
        };
        // The far side of a door counts once the bot is nearer to it than to the near side, and
        // the top of a climb once the feet are up there.
        let passed = |index: usize| match self.points[index].by {
            By::Walk => true,
            By::Climb(top_m) => feet[2] >= top_m - AUTO_STEP_UP_M,
            By::Door(_) => off(index) < off(index.saturating_sub(1)),
        };
        let Some((index, off_m)) = (last..self.points.len())
            .take(POINTS_AHEAD)
            .take_while(|index| *index == last || passed(*index))
            .filter_map(|index| Some((index, off(index)?)))
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
        else {
            return Heading::Toward(goal);
        };
        if off_m > OFF_WAY_M {
            self.ask(feet, goal);
            return Heading::Wait;
        }
        let ahead = &self.points[index + 1..];
        if ahead.is_empty() {
            // The way ends here: straight on, never back to its end.
            return Heading::Toward(goal);
        }
        let to_act = ahead
            .iter()
            .position(|point| point.by != By::Walk)
            .unwrap_or(ahead.len());
        let next = self.points[index..=index + to_act]
            .iter()
            .map(|point| point.place)
            .find(|place| distance(here, *place) >= LOOK_AHEAD_M);
        // The door or the climb the bot is at.
        let act = ahead.get(to_act).copied().filter(|_| next.is_none());
        let foot = self.points[index + to_act.min(ahead.len() - 1)].place;
        if index > last {
            self.at = (index, now_ms);
            self.used_ms = None;
        } else if now_ms.saturating_sub(since_ms) > STUCK_ON_WAY_MS
            && let Some(point) = act.or(ahead.first().copied())
        {
            let at = whole_metres(feet);
            self.leads.insert(match act.map(|point| point.by) {
                Some(By::Door(door)) => format!(
                    "a door did not let the bot pass: {} {:016x} at {at}",
                    self.level, door.id
                ),
                Some(By::Climb(top_m)) => format!(
                    "a climb to {top_m:.1} m did not bring the bot up: {} {at}",
                    self.level
                ),
                Some(By::Walk) | None => format!(
                    "stopped on a way that the way map calls open: {} {at}",
                    self.level
                ),
            });
            self.at = (index, now_ms);
            self.closed.push(point.place);
            self.ask(feet, goal);
            return Heading::Wait;
        }
        if let Some(place) = next {
            return Heading::Toward(place);
        }
        let Some(point) = act else {
            return Heading::Toward(goal);
        };
        let (at, reach_m, answer_ms) = match point.by {
            By::Walk => return Heading::Toward(point.place),
            By::Climb(_) => (foot, CLIMB_REACH_M, CLIMB_ANSWER_MS),
            By::Door(door) => {
                let [x, y, _] = door.place;
                ([x, y], USE_REACH_M, DOOR_ANSWER_MS)
            }
        };
        if distance(here, at) > reach_m {
            return Heading::Toward(at);
        }
        if self
            .used_ms
            .is_some_and(|used_ms| now_ms.saturating_sub(used_ms) < answer_ms)
        {
            return Heading::Wait;
        }
        self.used_ms = Some(now_ms);
        match point.by {
            By::Door(door) => Heading::Pass(door, self.ids.next()),
            By::Walk | By::Climb(_) => Heading::Climb(point.place),
        }
    }
}

/// `place` in whole metres, for a report line.
fn whole_metres([x, y, z]: [f32; 3]) -> String {
    format!("({x:.0}, {y:.0}, {z:.0})")
}

#[cfg(test)]
mod tests {
    use nw_formats::way_map::{DoorName, Floor, cells_of};

    use super::*;

    const CELL_M: f32 = 2.0;
    const FLOOR_M: f32 = 10.0;
    const LEDGE_M: f32 = 2.5;
    /// The column of a wall, and the row of the door in it.
    const WALL: i32 = 10;
    const DOOR: i32 = 25;
    const FROM: [f32; 3] = [5.0, 5.0, FLOOR_M];
    const TO: [f32; 2] = [41.0, 5.0];

    /// A door that a player passes by its use, in the wall.
    const PASS: WayDoor = WayDoor {
        id: 7,
        name: DoorName::Enter,
        place: [21.0, 31.0, FLOOR_M],
        sides: [[18.0, 31.0], [24.0, 31.0]],
    };

    /// A square of land with a wall that has the doors `doors`.
    fn land(doors: &[i32]) -> WayMap {
        let open = |cell: Cell| cell[0] != WALL || doors.contains(&cell[1]);
        let cells: Vec<Vec<Floor>> = cells_of([0, 0])
            .map(|cell| {
                let steps = STEPS
                    .iter()
                    .enumerate()
                    .filter(|(_, way)| open([cell[0] + way[0], cell[1] + way[1]]))
                    .fold(0, |bits, (step, _)| bits | 1 << step);
                let floor = Floor::at(FLOOR_M, GroundKind::Land).with_steps(steps);
                if open(cell) { vec![floor] } else { Vec::new() }
            })
            .collect();
        let mut map = WayMap::new(CELL_M);
        map.put_chunk([0, 0], &cells);
        map
    }

    /// Land with 20 m of water between [`FROM`] and [`TO`], and a bridge over it on the row
    /// `bridge`.
    fn river(bridge: i32) -> WayMap {
        let cells: Vec<Vec<Floor>> = cells_of([0, 0])
            .map(|[column, row]| {
                let kind = if (6..16).contains(&column) && row != bridge {
                    GroundKind::Water
                } else {
                    GroundKind::Land
                };
                vec![Floor::at(FLOOR_M, kind).with_steps(u8::MAX)]
            })
            .collect();
        let mut map = WayMap::new(CELL_M);
        map.put_chunk([0, 0], &cells);
        map
    }

    #[test]
    fn a_bot_swims_where_the_way_over_land_takes_longer() {
        const NEAR_BRIDGE: i32 = 5;
        const FAR_BRIDGE: i32 = 10;
        let swims = |bridge| {
            let map = river(bridge);
            find_way(&map, FROM, TO, &[]).iter().any(|point| {
                let floors = map.floors(map.cell_at(point.place));
                floors[0].kind == GroundKind::Water
            })
        };
        assert!(!swims(NEAR_BRIDGE));
        assert!(swims(FAR_BRIDGE));
    }

    #[test]
    fn a_way_goes_through_the_door_and_not_through_a_closed_one() {
        let through = |map: &WayMap, way: &[WayPoint]| {
            way.iter()
                .map(|point| map.cell_at(point.place))
                .find(|cell| cell[0] == WALL)
                .map(|cell| cell[1])
        };
        let map = land(&[DOOR, DOOR + 3]);
        let way = find_way(&map, FROM, TO, &[]);
        assert_eq!(through(&map, &way), Some(DOOR));
        assert_eq!(way.last().map(|point| point.place), Some(TO));
        let around = find_way(&map, FROM, TO, &[map.middle([WALL, DOOR])]);
        assert_eq!(through(&map, &around), Some(DOOR + 3));
    }

    #[test]
    fn a_goal_behind_a_wall_gives_the_way_to_the_nearest_place() {
        let map = land(&[]);
        let way = find_way(&map, FROM, TO, &[]);
        let last = way.last().expect("a way").place;
        assert_eq!(map.cell_at(last), [WALL - 1, 2], "at the wall");
    }

    #[test]
    fn a_map_that_no_bot_asks_for_leaves_the_memory() {
        let levels = tempfile::tempdir().expect("a folder");
        for level in ["a", "b", "c"] {
            let folder = levels.path().join(level);
            std::fs::create_dir(&folder).expect("the level folder");
            let bytes = land(&[]).to_bytes().expect("bytes");
            std::fs::write(folder.join(WAY_MAP_FILE), bytes).expect("the map");
        }
        let mut maps = Maps::default();
        let start = Instant::now();
        let mut ask = |level: &str, at: Duration| {
            let map = maps.at(levels.path(), level.to_owned(), start + at);
            assert!(map.is_some(), "{level}");
            maps.0.len()
        };
        assert_eq!(ask("a", Duration::ZERO), 1);
        assert_eq!(ask("b", MAP_IDLE / 2), 2, "both levels have bots");
        assert_eq!(ask("c", MAP_IDLE), 2, "no bot is in the first level");
    }

    /// The way of a bot on `map`.
    fn way_on(levels: &Path, map: &WayMap) -> Way {
        let level = levels.join(OPEN_WORLD_LEVEL.folder);
        std::fs::create_dir(&level).expect("the level folder");
        std::fs::write(level.join(WAY_MAP_FILE), map.to_bytes().expect("bytes")).expect("the map");
        Way::new(
            WayFinder::of_levels(levels.to_path_buf()).expect("a map is there"),
            1,
        )
    }

    /// Walks a bot with `way` to [`TO`], as the server moves it when `door_opens`; returns
    /// whether it waited for its way and the doors it used.
    fn walk(way: &mut Way, door_opens: bool) -> (bool, Vec<u64>) {
        let mut feet = FROM;
        let mut waited = false;
        let mut used = Vec::new();
        for tick in 0..4_000 {
            match way.heading(OPEN_WORLD_LEVEL.folder, feet, TO, tick * 30) {
                Heading::Wait => {
                    waited = true;
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Heading::Toward(at) => {
                    let off = distance([feet[0], feet[1]], at).max(f32::EPSILON);
                    let step = (0.2 / off).min(1.0);
                    feet[0] += (at[0] - feet[0]) * step;
                    feet[1] += (at[1] - feet[1]) * step;
                }
                Heading::Climb(_) => panic!("no ledge is there"),
                Heading::Pass(door, _) => {
                    used.push(door.id);
                    if door_opens {
                        feet[0] = door.sides[1][0];
                    }
                }
            }
            if distance([feet[0], feet[1]], TO) < 0.5 {
                return (waited, used);
            }
        }
        panic!("the bot stands at {feet:?}");
    }

    #[test]
    fn a_bot_waits_for_its_way_and_then_walks_it_to_the_goal() {
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[DOOR]));
        assert_eq!(
            walk(&mut way, true),
            (true, Vec::new()),
            "the search ran first"
        );
        assert_eq!(way.leads().count(), 0, "the map and the walk agree");
    }

    #[test]
    fn a_bot_goes_straight_on_where_its_way_ends_early() {
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[]));
        // The server lets it through where the map has a wall.
        assert!(walk(&mut way, true).1.is_empty(), "no door is there");
    }

    #[test]
    fn a_bot_climbs_the_ledge_that_no_way_goes_round() {
        const LEDGE: i32 = 12;
        let cells: Vec<Vec<Floor>> = cells_of([0, 0])
            .map(|[column, _]| {
                let up = if column < LEDGE { 0.0 } else { LEDGE_M };
                let floor = Floor::at(FLOOR_M + up, GroundKind::Land);
                vec![match column + 1 {
                    LEDGE => floor.with_climbs(1),
                    _ => floor.with_steps(1),
                }]
            })
            .collect();
        let mut map = WayMap::new(CELL_M);
        map.put_chunk([0, 0], &cells);
        let points = find_way(&map, FROM, TO, &[]);
        let climbs: Vec<By> = points
            .iter()
            .map(|point| point.by)
            .filter(|by| *by != By::Walk)
            .collect();
        assert_eq!(climbs, [By::Climb(FLOOR_M + LEDGE_M)]);
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &map);
        let mut feet = FROM;
        for tick in 0..4_000 {
            match way.heading(OPEN_WORLD_LEVEL.folder, feet, TO, tick * 30) {
                Heading::Wait => std::thread::sleep(std::time::Duration::from_millis(1)),
                Heading::Toward(at) => feet[0] += (at[0] - feet[0]).clamp(-0.2, 0.2),
                Heading::Climb(top) => {
                    let foot = map.middle([LEDGE - 1, 2])[0];
                    assert!((feet[0] - foot).abs() <= CLIMB_REACH_M, "at its foot");
                    feet = [top[0], top[1], FLOOR_M + LEDGE_M];
                }
                Heading::Pass(..) => panic!("no door is there"),
            }
            if distance([feet[0], feet[1]], TO) < 0.5 {
                assert!(feet[2] > FLOOR_M, "it stands on the ledge");
                return;
            }
        }
        panic!("the bot stands at {feet:?}");
    }

    #[test]
    fn a_bot_uses_the_door_on_its_way() {
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[]).with_doors(vec![PASS]));
        assert_eq!(walk(&mut way, true).1, [PASS.id]);
        assert_eq!(way.leads().count(), 0, "a door is no wall");
    }

    #[test]
    fn a_door_that_stays_shut_is_a_lead_and_the_bot_goes_round() {
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[DOOR]).with_doors(vec![PASS]));
        assert!(walk(&mut way, false).1.len() > 1, "it tried more than once");
        let leads: Vec<&str> = way.leads().collect();
        assert!(
            leads.len() == 1 && leads[0].starts_with("a door"),
            "{leads:?}"
        );
    }

    #[test]
    fn a_walk_through_a_wall_of_the_map_is_a_lead() {
        let map = land(&[DOOR]);
        let feet = |x: f32| [x, 5.0, FLOOR_M];
        assert!(is_open(&map, feet(5.0), feet(9.5)));
        assert!(!is_open(&map, feet(18.5), feet(23.0)), "the wall");
    }
}
