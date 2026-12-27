// SPDX-License-Identifier: AGPL-3.0-or-later
//! The way a player finds to a far place: along the roads, around walls and cliffs, and through
//! water where the way round it is long, as seen in the client's own level data ([`WayMap`]).
//!
//! One thread serves every bot of the fleet ([`WayFinder`]): it reads the map of a level once,
//! when a bot first asks for a way there, and searches one way after the other. A bot stands
//! while it waits, then walks from point to point ([`Way`]); the server moves its body. A way
//! that cannot reach the goal ends at the place nearest to it, and the bot goes straight from
//! there. Where a bot comes no farther, that cell is closed to its next search. A door on the
//! way is passed by its use ([`Heading::Pass`]), an edge by a climb ([`Heading::Climb`]), and a
//! jump pad throws the bot over a gap or up a cliff ([`Heading::Leap`]). In a level made of tiles
//! the pads are the gaps that a running player jumps over.
//!
//! The map only says where to try to walk. A bot that stops on an open way, or that walks where
//! the map has a wall, is a lead and no fault of anyone yet ([`Way::leads`]).

use std::cmp::Ordering;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use nw_formats::way_map::{
    AUTO_STEP_UP_M, Cell, FloorRef, GroundKind, STEPS, WayDoor, WayGap, WayMap,
};
use nw_messages::level_info::OPEN_WORLD_LEVEL;

use crate::brain::distance;
use crate::errand::USE_REACH_M;
use crate::rng::Rng;
use crate::run_map::{Layout, RunMap};

/// The file name of the way map in a level's folder.
pub const WAY_MAP_FILE: &str = "way-map.bin";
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
/// How far round a place where the bot died its ways cost more, m, and by how many metres of road
/// for each metre and such place (our choice: a player goes round a camp that killed it. Live
/// 2026-12-26 02:51 to 03:20 UTC: 33 deaths on one road through a camp).
const DEADLY_M: f32 = 40.0;
const DEADLY_COST: f32 = 2.0;
/// A death nearer than this to an old one is the same place, m, and how many places a bot keeps
/// for each level, the last ones (our choice: the way finder reads them all for each floor).
const DEADLY_APART_M: f32 = DEADLY_M / 2.0;
const MOST_DEADLY: usize = 32;
/// The cost of each closed side of a cell on the way, in metres of road (Inferred: a player keeps
/// off walls and goes round rubble; live 2026-12-24: a bot that went over it got stuck between two
/// rocks).
const EDGE_COST: f32 = 0.5;
/// The cost of a climb, in metres of road (Inferred: a player goes round when the way round is
/// short).
const CLIMB_COST_M: f32 = 15.0;
/// The cost of a climb over the corner of a cell, in metres of road (Inferred: the bot runs along
/// the wall there and not at it).
const SLANTED_CLIMB_COST_M: f32 = 20.0;
/// The cost of a narrow opening beside its length, in metres of road (Inferred: a player takes
/// the open way when it is not much longer).
const NARROW_COST_M: f32 = 5.0;
/// How near its foot the bot starts a climb, m.
const CLIMB_REACH_M: f32 = 1.0;
/// How long the bot waits after a climb before it tries again, ms (retail stood on the ledge
/// 2.4 s after the start of the run to it).
const CLIMB_ANSWER_MS: u64 = 3_000;
/// The cost of a flight off a jump pad beside its length, in metres of road (Inferred: a player
/// takes the pads that stand beside a way).
const LEAP_COST_M: f32 = 5.0;
/// A pad has its floor within this along the ground and in height, m.
const PAD_FLOOR_M: f32 = 2.5;
/// How near the middle of a pad the bot jumps, m: inside the smallest pad (radius 1.4).
const LEAP_REACH_M: f32 = 1.0;
/// How long a flight takes at most, ms: the longest of 97 retail ones took 3.3 s
/// (`Nightbreak-Roost-8c3926e48a79e650` 1791307153936 ms, 41 m down), and 1 s for a late start
/// (Inferred).
const LEAP_ANSWER_MS: u64 = 4_300;
/// The bot has landed when its feet are this near to the landing in height, m.
const LANDED_M: f32 = 1.5;
/// A bot that came no farther for this long stands at an edge that its body does not go up bit by
/// bit, ms (Inferred: a run passes a cell of the map in 0.2 s).
const HELD_MS: u64 = 600;
/// A bot that came no farther for this long on a way the map calls open jumps, as a player does at a
/// low rock, ms (our choice; live 2026-12-25 18:25:42 UTC: a bot ran 10 s against a rock of 0.5 m
/// that the map does not have).
const HOP_AFTER_MS: u64 = 1_500;
/// How long the bot waits for the next such jump, ms (our choice).
const HOP_AGAIN_MS: u64 = 2_000;
/// A bot this far under the foot of a climb fell off its way, m: it looks for the way from there
/// (live 2026-12-26 00:58:28 UTC: a bot 3 m under a ledge of a wreck jumped at it for 150 s).
const FELL_M: f32 = 1.5;
/// How long after that the bot trusts its way, ms: longer than [`STUCK_ON_WAY_MS`], for a place
/// where the map has no floor under the bot.
const FELL_AGAIN_MS: u64 = 10_000;
/// The edges a bot steps up, m over the feet (Observed: the client's `m_stepUpMinDetectionHeight`
/// 0.25 and `m_stepUpMaxDetectionHeight` 1.3).
const STEP_UP_M: std::ops::RangeInclusive<f32> = 0.25..=1.3;
/// How long the bot waits after a step-up before it tries again, ms (Inferred).
const STEP_UP_AGAIN_MS: u64 = 1_000;
/// A bot that did not ask for its way for this long did something else and did not get stuck, ms.
const PAUSE_MS: u64 = 1_000;
/// The most floors one search looks at: an open world way of some kilometres.
const MAX_LOOKED_AT: usize = 2_000_000;
/// How far around a place with no floor the nearest floor is looked for, cells.
const SNAP_CELLS: i32 = 4;
/// A goal nearer than this needs no way, m, and a goal that near with a way left that is more than
/// [`ROUND_M`] long is behind a wall.
const DIRECT_M: f32 = 3.0;
const ROUND_M: f32 = 6.0;
/// A bot that goes straight to a near goal and is not there after this long looks for a way, ms
/// (Inferred: it runs [`DIRECT_M`] in 0.6 s).
const DIRECT_MS: u64 = 2_000;
/// A goal that moved less than this keeps its way, m.
const SAME_GOAL_M: f32 = 2.0;
/// A bot this far from its way looks for a new one, m.
const OFF_WAY_M: f32 = 10.0;
/// A floor within this of a goal's height is the floor the goal stands on, m (Observed: 98 of 100
/// objects and NPCs of the open world's quest guide stand this near a floor of the way map).
const GOAL_FLOOR_M: f32 = 2.0;
/// Feet this far over or under a goal stand on another floor, m: less than from deck to deck in a
/// shipwreck (Observed: 3.7 m in the way map).
const SAME_FLOOR_M: f32 = 3.0;
/// How many more floors a search looks at once it is over or under its goal (our choice: more than
/// a big building has).
const OTHER_FLOOR_LOOKED_AT: usize = 100_000;
/// How far ahead on its way the bot looks, m.
const LOOK_AHEAD_M: f32 = 4.0;
/// How far off its way a straight walk to a point ahead may lead, m: a cell of the map is 1 m, and
/// only the ground of the way itself was looked at (live 2026-12-24: 0.7 m off its way a bot ran
/// against a rock of the tutorial's ruins).
const CORNER_M: f32 = 0.5;
/// How far beside its way the bot may be before it goes back to the last point of it, m: a little
/// over [`CORNER_M`], so a cut corner never turns it back (live 2026-12-25: 0.8 m beside its way
/// a bot turned before the corner and ran against a rock).
const BESIDE_M: f32 = 0.6;
/// The same as [`CORNER_M`] in a narrow opening, m (Inferred: a door is some decimetres wider than the body).
const NARROW_CORNER_M: f32 = 0.2;
/// How many points of its way after the last one the bot looks for its own place among.
const POINTS_AHEAD: usize = 12;
/// How long a bot may come no farther on its way before the cell ahead is closed, ms: longer
/// than one round of the detour ([`crate::detour`]), and shorter than the wait of the stop rule
/// ([`crate::hang`]), so the bot tries a new way first.
const STUCK_ON_WAY_MS: u64 = 7_000;
/// Places where the bot came no farther that are this near to each other are at one wall that the
/// map does not know, m (live 2026-12-26 05:47:51 to 05:48:57 UTC: a bot tried the 7 m of a rock
/// cell by cell).
const ONE_WALL_M: f32 = 8.0;
/// From the third such place on, each one closes this much more of the wall to both sides, m (our
/// choice: one or two stops may be at a thing that stands alone).
const WALL_GROWS_M: f32 = 2.0;
/// The most of a wall that is closed to each side, m.
const WALL_MOST_M: f32 = 8.0;
/// The closed places of a wall are this far from each other, m: no cell between them stays open.
const WALL_STEP_M: f32 = 1.0;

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

/// The ground a bot walks on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct Ground {
    /// The folder name of the level.
    level: String,
    /// The tiles of the run, in a level that the server makes of tiles.
    tiles: Option<Arc<Layout>>,
}

/// A place a bot goes to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Goal {
    /// The place, east and north, m.
    pub place: [f32; 2],
    /// Its height, m, where the data tells it.
    pub height_m: Option<f32>,
}

impl From<[f32; 2]> for Goal {
    fn from(place: [f32; 2]) -> Self {
        Self {
            place,
            height_m: None,
        }
    }
}

impl From<[f32; 3]> for Goal {
    fn from([x, y, z]: [f32; 3]) -> Self {
        Self {
            place: [x, y],
            height_m: Some(z),
        }
    }
}

impl Goal {
    /// Whether feet at the height `feet_m` are on the floor of the goal.
    pub fn is_on_floor(self, feet_m: f32) -> bool {
        self.height_m
            .is_none_or(|height_m| (height_m - feet_m).abs() <= SAME_FLOOR_M)
    }

    /// Whether the way to `other` leads here too.
    fn is_same(self, other: Self) -> bool {
        distance(self.place, other.place) <= SAME_GOAL_M
            && other
                .height_m
                .is_none_or(|height_m| self.is_on_floor(height_m))
    }
}

/// A question to the way finder.
#[derive(Debug)]
enum Question {
    /// The way from the feet `from` to `to` around the places `closed`, and off the places
    /// `deaths` where it can be.
    Way {
        ground: Ground,
        from: [f32; 3],
        to: Goal,
        closed: Vec<[f32; 2]>,
        deaths: Vec<[f32; 2]>,
        answer: Sender<Vec<WayPoint>>,
    },
    /// Whether the map lets a player walk from the feet `from` to the feet `to`.
    Walked {
        ground: Ground,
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
    /// On foot through a narrow opening: the bot goes to the point itself and cuts no corner.
    Narrow,
    /// Over an edge.
    Climb,
    /// Through this door.
    Door(WayDoor),
    /// Off a jump pad in a flight.
    Leap {
        /// The middle of the pad, east and north, m.
        pad: [f32; 2],
        /// The height of the landing, m.
        landing_m: f32,
    },
}

impl By {
    /// Whether the bot only walks there.
    fn on_foot(self) -> bool {
        matches!(self, Self::Walk | Self::Narrow)
    }

    /// How far off its way a straight walk past a point may lead, m.
    fn corner_m(self) -> f32 {
        if self == Self::Narrow {
            NARROW_CORNER_M
        } else {
            CORNER_M
        }
    }
}

/// A point of a way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WayPoint {
    /// The place, east and north, m.
    pub place: [f32; 2],
    /// The height of its floor, m.
    pub height_m: f32,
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
                        ground,
                        from,
                        to,
                        closed,
                        deaths,
                        answer,
                    } => {
                        let way = maps
                            .at(&levels, ground, Instant::now())
                            .map_or_else(Vec::new, |map| find_way(map, from, to, &closed, &deaths));
                        let _ = answer.send(way);
                    }
                    Question::Walked {
                        ground,
                        from,
                        to,
                        answer,
                    } => {
                        let open = maps
                            .at(&levels, ground, Instant::now())
                            .is_none_or(|map| is_open(map, from, to));
                        let _ = answer.send(open);
                    }
                }
            }
        });
        Ok(Self { questions })
    }

    /// Asks for the way on `ground` from the feet `from` to `to`, around the places `closed` and
    /// off the places `deaths` where it can be.
    fn ask(
        &self,
        ground: &Ground,
        from: [f32; 3],
        to: Goal,
        closed: Vec<[f32; 2]>,
        deaths: Vec<[f32; 2]>,
    ) -> Receiver<Vec<WayPoint>> {
        let (answer, answered) = channel();
        // With the thread gone the answer's end tells the bot.
        let _ = self.questions.send(Question::Way {
            ground: ground.clone(),
            from,
            to,
            closed,
            deaths,
            answer,
        });
        answered
    }

    /// Asks whether the map of `ground` lets a player walk from the feet `from` to the feet `to`.
    fn ask_walked(&self, ground: &Ground, from: [f32; 3], to: [f32; 3]) -> Receiver<bool> {
        let (answer, answered) = channel();
        let _ = self.questions.send(Question::Walked {
            ground: ground.clone(),
            from,
            to,
            answer,
        });
        answered
    }
}

/// The way maps in memory, each with the time it was asked last: `None` for a ground that has
/// none that reads.
#[derive(Debug, Default)]
struct Maps(HashMap<Ground, (Instant, Option<WayMap>)>);

impl Maps {
    /// The way map of `ground` at `now`, read from the levels folder `levels` when it is not in
    /// memory; then the maps that no bot asked for since [`MAP_IDLE`] go out of it.
    fn at(&mut self, levels: &Path, ground: Ground, now: Instant) -> Option<&WayMap> {
        if !self.0.contains_key(&ground) {
            self.0
                .retain(|_, (asked, _)| now.duration_since(*asked) < MAP_IDLE);
        }
        let (asked, map) = self
            .0
            .entry(ground)
            .or_insert_with_key(|ground| (now, read_map(levels, ground)));
        *asked = now;
        map.as_ref()
    }
}

/// The way map of `ground` in the levels folder `levels`; `None` for a level without one that
/// reads, where the bots walk straight. The file of a level that is made of tiles holds each tile
/// once.
fn read_map(levels: &Path, ground: &Ground) -> Option<WayMap> {
    let bytes = std::fs::read(levels.join(&ground.level).join(WAY_MAP_FILE)).ok()?;
    let map = WayMap::from_bytes(&bytes).ok()?;
    Some(match &ground.tiles {
        Some(tiles) => tiles.way_map(&map),
        None => map,
    })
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

/// The floors that the doors and the jump pads of `map` join, by the floor a player leaves.
fn links(map: &WayMap) -> HashMap<FloorRef, Vec<(FloorRef, By)>> {
    let doors = map.doors().iter().filter_map(|door| {
        let height_m = door.place[2];
        let beside = |side| floor_beside(map, side, height_m, DOOR_SIDE_M, DOOR_HEIGHT_M);
        let [one, other] = door.sides.map(beside);
        Some((one?, other?, By::Door(*door)))
    });
    let doors = doors.flat_map(|(one, other, by)| [(one, other, by), (other, one, by)]);
    let leaps = map.pads().iter().flat_map(|pad| {
        let floor = |[x, y, height_m]: [f32; 3]| {
            floor_beside(map, [x, y], height_m, PAD_FLOOR_M, PAD_FLOOR_M)
        };
        let from = floor(pad.place);
        pad.landings.iter().filter_map(move |landing| {
            let by = By::Leap {
                pad: [pad.place[0], pad.place[1]],
                landing_m: landing[2],
            };
            Some((from?, floor(*landing)?, by))
        })
    });
    let mut links: HashMap<_, Vec<_>> = HashMap::new();
    for (from, to, by) in doors.chain(leaps) {
        links.entry(from).or_default().push((to, by));
    }
    links
}

/// The floor beside `at` from which a player walks on, at most `far_m` along the ground and
/// `off_m` in height from it.
fn floor_beside(
    map: &WayMap,
    at: [f32; 2],
    height_m: f32,
    far_m: f32,
    off_m: f32,
) -> Option<FloorRef> {
    let cell = nearest_cell(map, at, |cell| {
        distance(map.middle(cell), at) <= far_m && leads_on(map, cell)
    })?;
    let floor = map.nearest_floor(cell, height_m)?;
    ((map.floor(floor)?.height_m() - height_m).abs() <= off_m).then_some(floor)
}

/// Whether a player walks on from a floor of `cell`.
fn leads_on(map: &WayMap, cell: Cell) -> bool {
    (0..)
        .zip(map.floors(cell))
        .any(|(floor, _)| floor_leads_on(map, FloorRef { cell, floor }))
}

/// Whether a player walks on from the floor `at`.
fn floor_leads_on(map: &WayMap, at: FloorRef) -> bool {
    map.floor(at).is_some_and(|floor| floor.steps != 0) || !gaps_from(map, at).is_empty()
}

/// The floor that `goal` stands on; `None` when its height is not known or no floor is there.
fn floor_of(map: &WayMap, goal: Goal) -> Option<FloorRef> {
    let height_m = goal.height_m?;
    let floor_in = |cell| {
        map.nearest_floor(cell, height_m).filter(|at| {
            floor_leads_on(map, *at)
                && map
                    .floor(*at)
                    .is_some_and(|floor| (floor.height_m() - height_m).abs() <= GOAL_FLOOR_M)
        })
    };
    let cell = nearest_cell(map, goal.place, |cell| {
        distance(map.middle(cell), goal.place) <= DIRECT_M && floor_in(cell).is_some()
    })?;
    floor_in(cell)
}

/// Whether a hole that no way leads out of lies beside the slanted step `step` from `at`: a bot
/// that misses the edge slides into it (live 2026-12-25: a bot did, at (7750, 1346)).
fn hole_beside(map: &WayMap, at: FloorRef, step: usize) -> bool {
    let [column, row] = at.cell;
    let [east, north] = STEPS[step];
    let Some(foot) = map.floor(at) else {
        return false;
    };
    [[column + east, row], [column, row + north]]
        .into_iter()
        .filter_map(|cell| map.nearest_floor(cell, foot.height_m()))
        .filter(|side| gaps_from(map, *side).is_empty())
        .filter_map(|side| map.floor(side))
        .any(|side| side.height_m() < foot.height_m() && side.steps == 0 && side.climbs == 0)
}

/// The narrow openings from the floor `from` of `map`.
fn gaps_from(map: &WayMap, from: FloorRef) -> &[WayGap] {
    map.gaps().get(&from).map_or(&[], Vec::as_slice)
}

/// Whether `map` lets a player walk from the feet `from` to the feet `to`, some metres away.
fn is_open(map: &WayMap, from: [f32; 3], to: [f32; 3]) -> bool {
    let goal = [to[0], to[1]];
    let way = search(map, from, goal.into(), &[], &[], PIECE_LOOKED_AT);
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
/// Empty when no floor is near the start. Within [`DEADLY_M`] of the places `deaths` it costs more.
pub fn find_way(
    map: &WayMap,
    from: [f32; 3],
    to: impl Into<Goal>,
    closed: &[[f32; 2]],
    deaths: &[[f32; 2]],
) -> Vec<WayPoint> {
    search(map, from, to.into(), closed, deaths, MAX_LOOKED_AT)
}

/// [`find_way`] that looks at `most` floors at most.
fn search(
    map: &WayMap,
    from: [f32; 3],
    to: Goal,
    closed: &[[f32; 2]],
    deaths: &[[f32; 2]],
    mut most: usize,
) -> Vec<WayPoint> {
    let closed: HashSet<Cell> = closed.iter().map(|place| map.cell_at(*place)).collect();
    let links = links(map);
    let leads_on = |cell: Cell| leads_on(map, cell);
    let Some(start) = nearest_cell(map, [from[0], from[1]], leads_on)
        .and_then(|cell| map.nearest_floor(cell, from[2]))
    else {
        return Vec::new();
    };
    let end_floor = floor_of(map, to);
    let end = end_floor
        .map(|floor| floor.cell)
        .or_else(|| nearest_cell(map, to.place, leads_on))
        .unwrap_or_else(|| map.cell_at(to.place));
    let left = |cell: Cell| distance(map.middle(cell), map.middle(end));
    // A place beside the goal on its floor is better than one nearer to it on another floor: a
    // player stands beside a thing that no way leads onto.
    let far = |at: FloorRef| {
        let left_m = left(at.cell);
        let beside = to.height_m.is_some()
            && left_m <= DIRECT_M
            && map
                .floor(at)
                .is_some_and(|floor| to.is_on_floor(floor.height_m()));
        (!beside, left_m)
    };
    // The cost to each floor and the floor before it.
    let mut seen: HashMap<FloorRef, (f32, FloorRef)> = HashMap::from([(start, (0.0, start))]);
    let mut nearest = (far(start), start);
    let mut queue = BinaryHeap::from([Queued {
        whole: left(start.cell),
        at: start,
    }]);
    let mut looked_at = 0;
    while let Some(Queued { whole, at }) = queue.pop() {
        let (cost, _) = seen[&at];
        if whole > cost + left(at.cell) {
            continue;
        }
        if far(at) < nearest.0 || end_floor == Some(at) {
            nearest = (far(at), at);
        }
        looked_at += 1;
        if at.cell == end {
            // Over or under the goal: a player looks for the stairs, but not without end.
            most = most.min(looked_at + OTHER_FLOOR_LOOKED_AT);
        }
        if end_floor.map_or(at.cell == end, |floor| floor == at) || looked_at > most {
            break;
        }
        let linked = links.get(&at).into_iter().flatten().map(|(next, by)| {
            let extra = if matches!(by, By::Leap { .. }) {
                LEAP_COST_M
            } else {
                0.0
            };
            (*next, extra)
        });
        let steps = (0..STEPS.len()).filter_map(|step| map.next(at, step));
        let climbs = (0..STEPS.len()).filter_map(|step| {
            let slanted = STEPS[step].iter().all(|cells| *cells != 0);
            if slanted && hole_beside(map, at, step) {
                return None;
            }
            let extra = if slanted {
                SLANTED_CLIMB_COST_M
            } else {
                CLIMB_COST_M
            };
            Some((map.climb(at, step)?, extra))
        });
        let gaps = gaps_from(map, at)
            .iter()
            .filter(|gap| {
                !gap.through
                    .iter()
                    .any(|corner| closed.contains(&map.cell_at(*corner)))
            })
            .map(|gap| (gap.to, NARROW_COST_M));
        let others = steps.map(|next| (next, 0.0)).chain(climbs).chain(gaps);
        for (next, extra) in linked.chain(others) {
            if closed.contains(&next.cell) {
                continue;
            }
            let Some(floor) = map.floor(next) else {
                continue;
            };
            let rate = match floor.kind {
                GroundKind::Road => 1.0,
                GroundKind::Water => SWIM_COST,
                GroundKind::Land => OFF_ROAD_COST,
            };
            let edges: f32 = (0..STEPS.len())
                .filter(|step| floor.steps & 1 << step == 0)
                .map(|_| EDGE_COST)
                .sum();
            let middle = map.middle(next.cell);
            let deadly: f32 = deaths
                .iter()
                .filter(|death| distance(**death, middle) <= DEADLY_M)
                .map(|_| DEADLY_COST)
                .sum();
            let walk = distance(map.middle(at.cell), middle) * (rate + deadly);
            let there = cost + walk + edges + extra;
            if seen.get(&next).is_none_or(|(known, _)| there < *known) {
                seen.insert(next, (there, at));
                queue.push(Queued {
                    whole: there + left(next.cell),
                    at: next,
                });
            }
        }
    }
    let height_of = |at| map.floor(at).map_or(from[2], |floor| floor.height_m());
    let mut points = Vec::new();
    let mut at = nearest.1;
    while at != start {
        let before = seen[&at].1;
        let link = links
            .get(&before)
            .into_iter()
            .flatten()
            .find(|(next, _)| *next == at);
        let climb = (0..STEPS.len()).any(|step| map.climb(before, step) == Some(at));
        let walked = (0..STEPS.len()).any(|step| map.next(before, step) == Some(at));
        let narrow = gaps_from(map, before)
            .iter()
            .find(|gap| gap.to == at && link.is_none() && !walked);
        points.push(WayPoint {
            place: map.middle(at.cell),
            height_m: height_of(at),
            by: match link {
                Some((_, by)) => *by,
                None if narrow.is_some() => By::Narrow,
                None if climb => By::Climb,
                None => By::Walk,
            },
        });
        if let Some(gap) = narrow {
            points.extend(gap.through.iter().rev().map(|corner| WayPoint {
                place: *corner,
                height_m: height_of(at),
                by: By::Narrow,
            }));
        }
        at = before;
    }
    points.push(WayPoint {
        place: map.middle(start.cell),
        height_m: height_of(start),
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
    /// Climb over the edge to this place, east, north and up, m: the bot stands at its foot.
    Climb([f32; 3]),
    /// Jump on the run toward this place, east and north, m: something low bars the way.
    Hop([f32; 2]),
    /// Jump off the pad under the bot toward this landing, east and north, m.
    Leap([f32; 2]),
}

/// The way of one bot to its goal.
#[derive(Debug)]
pub struct Way {
    finder: WayFinder,
    /// The ids of its uses of doors.
    ids: Rng,
    ground: Ground,
    goal: Option<Goal>,
    search: Option<Receiver<Vec<WayPoint>>>,
    points: Vec<WayPoint>,
    /// The point of the way the bot is nearest to, and since when, ms.
    at: (usize, u64),
    /// The places where the bot came no farther on its ways to this goal.
    closed: Vec<[f32; 2]>,
    /// The places beside them that are closed too: the walls the bot stopped at again and again.
    walls: Vec<[f32; 2]>,
    /// The places closed from the start on the ways to the next goal.
    carried: Vec<[f32; 2]>,
    /// The places where the bot died, each with its level: [`DEADLY_APART_M`] apart and at most
    /// [`MOST_DEADLY`] in one level, the oldest first.
    deaths: Vec<(String, [f32; 2])>,
    /// When the bot used the door or tried the climb ahead last, ms.
    used_ms: Option<u64>,
    /// When the bot stepped up last, ms.
    stepped_ms: Option<u64>,
    /// When the bot jumped at something low last, ms.
    hopped_ms: Option<u64>,
    /// When the bot stood under the foot of its climb last, ms.
    fell_ms: Option<u64>,
    /// When the bot asked for its way last, ms.
    asked_ms: u64,
    /// The near goal the bot goes straight to, and since when, ms.
    direct: Option<(Goal, u64)>,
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
            ground: Ground::default(),
            goal: None,
            search: None,
            points: Vec::new(),
            at: (0, 0),
            closed: Vec::new(),
            walls: Vec::new(),
            carried: Vec::new(),
            deaths: Vec::new(),
            used_ms: None,
            stepped_ms: None,
            hopped_ms: None,
            fell_ms: None,
            asked_ms: 0,
            direct: None,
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

    /// The places where the bot came no farther on its ways to this goal, east and north, m.
    pub fn closed(&self) -> &[[f32; 2]] {
        if self.goal.is_some() {
            &self.closed
        } else {
            &self.carried
        }
    }

    /// Looks for a new way at the next step, around the places `closed` alone.
    pub fn start_over(&mut self, closed: Vec<[f32; 2]>) {
        self.goal = None;
        self.carried = closed;
    }

    /// The bot died at `place` in `level`: its ways there keep off it from now on, where they can.
    pub fn died_at(&mut self, level: &str, place: [f32; 2]) {
        self.goal = None;
        let in_level = |(of, _): &(String, [f32; 2])| of == level;
        let mut known = self.deaths.iter().filter(|death| in_level(death));
        if known.any(|(_, old)| distance(*old, place) < DEADLY_APART_M) {
            return;
        }
        if self.deaths.iter().filter(|death| in_level(death)).count() >= MOST_DEADLY
            && let Some(oldest) = self.deaths.iter().position(in_level)
        {
            self.deaths.remove(oldest);
        }
        self.deaths.push((level.to_owned(), place));
    }

    /// Checks the walk of the bot with its feet at `feet` in `level` at `now_ms` against the map,
    /// piece by piece.
    fn watch(&mut self, level: &str, feet: [f32; 3], now_ms: u64) {
        let Self {
            checks,
            leads,
            ground: Ground { level: known, .. },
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
            let ground = Ground {
                level: level.to_owned(),
                tiles: self.ground.tiles.clone(),
            };
            let open = self.finder.ask_walked(&ground, from, feet);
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

    /// Lays the tiles of `run`, the map of the level the bot is in.
    pub fn lay(&mut self, run: &RunMap) {
        let tiles = (!run.is_empty()).then(|| run.layout());
        if self.ground.tiles.as_deref() != tiles {
            self.ground.tiles = tiles.cloned().map(Arc::new);
            self.goal = None;
        }
    }

    /// Where the bot with its feet at `feet` in `level` heads for at `now_ms` to come to `goal`.
    pub fn heading(
        &mut self,
        level: &str,
        feet: [f32; 3],
        goal: impl Into<Goal>,
        now_ms: u64,
    ) -> Heading {
        let goal = goal.into();
        self.watch(level, feet, now_ms);
        // A hop, a climb or a door takes longer than the pause, and the bot does not come on.
        let acted = [self.hopped_ms, self.stepped_ms, self.used_ms].contains(&Some(self.asked_ms));
        if !acted && now_ms.saturating_sub(self.asked_ms) > PAUSE_MS {
            self.at.1 = now_ms;
        }
        self.asked_ms = now_ms;
        let here = [feet[0], feet[1]];
        let new_goal =
            self.ground.level != level || self.goal.is_none_or(|known| !known.is_same(goal));
        if distance(here, goal.place) > DIRECT_M || !goal.is_on_floor(feet[2]) {
            self.direct = None;
        } else if new_goal || self.left_m(here) <= ROUND_M {
            let direct = self.direct.filter(|(to, _)| to.is_same(goal));
            let (_, since_ms) = *self.direct.insert(direct.unwrap_or((goal, now_ms)));
            let walled = distance(here, goal.place) > USE_REACH_M
                && now_ms.saturating_sub(since_ms) > DIRECT_MS;
            if !walled {
                self.at.1 = now_ms;
                return Heading::Toward(goal.place);
            }
            self.direct = None;
            if !new_goal {
                self.ask(feet, goal);
            }
        }
        if new_goal {
            level.clone_into(&mut self.ground.level);
            self.closed = std::mem::take(&mut self.carried);
            self.walls.clear();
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

    /// The length of the way left from `here`, m; without an end while the search runs.
    fn left_m(&self, here: [f32; 2]) -> f32 {
        if self.search.is_some() {
            return f32::INFINITY;
        }
        let ahead = self
            .points
            .iter()
            .skip(self.at.0 + 1)
            .map(|point| point.place);
        ahead
            .scan(here, |from, to| {
                let length = distance(*from, to);
                *from = to;
                Some(length)
            })
            .sum()
    }

    /// The places where the bot died in the level of its way.
    fn deaths_here(&self) -> Vec<[f32; 2]> {
        self.deaths
            .iter()
            .filter(|(level, _)| *level == self.ground.level)
            .map(|(_, place)| *place)
            .collect()
    }

    fn ask(&mut self, feet: [f32; 3], goal: Goal) {
        self.goal = Some(goal);
        self.points.clear();
        self.used_ms = None;
        self.search = Some(self.finder.ask(
            &self.ground,
            feet,
            goal,
            [self.closed.as_slice(), &self.walls].concat(),
            self.deaths_here(),
        ));
    }

    /// Closes `blocked`, where the bot at `here` came no farther; a `wall` that stopped it often
    /// enough is closed to both sides too.
    fn close(&mut self, here: [f32; 2], blocked: [f32; 2], wall: bool) {
        let before = self
            .closed
            .iter()
            .filter(|place| distance(**place, blocked) <= ONE_WALL_M)
            .count();
        if wall && before > 1 {
            let half_m = (WALL_GROWS_M * (before - 1) as f32).min(WALL_MOST_M);
            self.walls.extend(wall_across(here, blocked, half_m));
        }
        self.closed.push(blocked);
    }

    /// The next place on the way; a new search when the bot left it or comes no farther.
    fn follow(&mut self, feet: [f32; 3], goal: Goal, now_ms: u64) -> Heading {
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
            By::Walk | By::Narrow => true,
            By::Climb => feet[2] >= self.points[index].height_m - AUTO_STEP_UP_M,
            By::Door(_) => off(index) < off(index.saturating_sub(1)),
            By::Leap { landing_m, .. } => {
                (feet[2] - landing_m).abs() <= LANDED_M && off(index) < off(index.saturating_sub(1))
            }
        };
        // In the air the bot is far from its way, and it holds on to the landing.
        if let Some(used_ms) = self.used_ms
            && let Some(point) = self
                .points
                .get(last + 1..)
                .and_then(|ahead| ahead.iter().find(|point| !point.by.on_foot()))
            && matches!(point.by, By::Leap { landing_m, .. } if (feet[2] - landing_m).abs() > LANDED_M
                || distance(here, point.place) > LOOK_AHEAD_M)
            && now_ms.saturating_sub(used_ms) < LEAP_ANSWER_MS
        {
            return Heading::Toward(point.place);
        }
        // A way up a building passes over itself: a point one floor away from the last one is not
        // the place of the bot.
        let rise_m = |index: usize| {
            self.points
                .get(index)
                .map_or(0.0, |point| (point.height_m - feet[2]).abs())
        };
        let Some((index, off_m)) = (last..self.points.len())
            .take(POINTS_AHEAD)
            .take_while(|index| *index == last || passed(*index))
            .filter(|index| rise_m(*index) <= rise_m(last) + SAME_FLOOR_M)
            .filter_map(|index| Some((index, off(index)?)))
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
        else {
            return Heading::Toward(goal.place);
        };
        if off_m > OFF_WAY_M {
            self.ask(feet, goal);
            return Heading::Wait;
        }
        let ahead = &self.points[index + 1..];
        if ahead.is_empty() {
            // The way ends here: straight on, never back to its end.
            return Heading::Toward(goal.place);
        }
        let to_act = ahead
            .iter()
            .position(|point| !point.by.on_foot())
            .unwrap_or(ahead.len());
        let next = self.points[index..=index + to_act]
            .iter()
            .map(|point| point.place)
            .find(|place| distance(here, *place) >= LOOK_AHEAD_M);
        // The way begins in the middle of the bot's own cell, where a thing may stand that the map
        // does not know: a place where the bot came no farther is no corner again.
        let corner = corner_before(here, &self.points[index..=index + to_act])
            .filter(|corner| !self.closed.contains(corner));
        // The door or the climb the bot is at.
        let act = ahead
            .get(to_act)
            .copied()
            .filter(|_| next.is_none() && corner.is_none());
        let foot = self.points[index + to_act.min(ahead.len() - 1)];
        let fell = act.is_some_and(|point| point.by == By::Climb)
            && foot.height_m - feet[2] > FELL_M
            && self
                .fell_ms
                .is_none_or(|fell_ms| now_ms.saturating_sub(fell_ms) > FELL_AGAIN_MS);
        if fell {
            self.fell_ms = Some(now_ms);
            self.ask(feet, goal);
            return Heading::Wait;
        }
        let foot = foot.place;
        if index > last {
            self.at = (index, now_ms);
            self.used_ms = None;
        } else if now_ms.saturating_sub(since_ms) > STUCK_ON_WAY_MS
            && let Some(blocked) = act
                .map(|point| point.place)
                .or(corner)
                .or(ahead.first().map(|point| point.place))
        {
            let at = whole_metres(feet);
            self.leads
                .insert(match act.map(|point| (point.by, point.height_m)) {
                    Some((By::Door(door), _)) => format!(
                        "a door did not let the bot pass: {} {:016x} at {at}",
                        self.ground.level, door.id
                    ),
                    Some((By::Climb, height_m)) => format!(
                        "a climb to {height_m:.1} m did not bring the bot up: {} {at}",
                        self.ground.level
                    ),
                    Some((By::Leap { landing_m, .. }, _)) => format!(
                        "a jump did not bring the bot to its landing at {landing_m:.1} m: {} {at}",
                        self.ground.level
                    ),
                    Some((By::Walk | By::Narrow, _)) | None => format!(
                        "stopped on a way that the way map calls open: {} {at}",
                        self.ground.level
                    ),
                });
            self.at = (index, now_ms);
            self.close(here, blocked, act.is_none());
            self.ask(feet, goal);
            return Heading::Wait;
        }
        if act.is_none()
            && corner.is_none()
            && now_ms.saturating_sub(self.at.1) > HELD_MS
            && self
                .stepped_ms
                .is_none_or(|stepped_ms| now_ms.saturating_sub(stepped_ms) > STEP_UP_AGAIN_MS)
            && let Some(edge) = self.points[index..]
                .iter()
                .take(2)
                .find(|point| steps_up(feet, point))
        {
            self.stepped_ms = Some(now_ms);
            return Heading::Climb(top_of(edge));
        }
        if let Some(place) = corner.or(next) {
            let hops = now_ms.saturating_sub(self.at.1) > HOP_AFTER_MS
                && self
                    .hopped_ms
                    .is_none_or(|hopped_ms| now_ms.saturating_sub(hopped_ms) > HOP_AGAIN_MS);
            if hops {
                self.hopped_ms = Some(now_ms);
                return Heading::Hop(place);
            }
            return Heading::Toward(place);
        }
        let Some(point) = act else {
            return Heading::Toward(goal.place);
        };
        let (at, reach_m, answer_ms) = match point.by {
            By::Walk | By::Narrow => return Heading::Toward(point.place),
            By::Climb if steps_up(feet, &point) => (foot, CLIMB_REACH_M, STEP_UP_AGAIN_MS),
            By::Climb => (foot, CLIMB_REACH_M, CLIMB_ANSWER_MS),
            By::Leap { pad, .. } => (pad, LEAP_REACH_M, LEAP_ANSWER_MS),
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
            // A step-up comes on the run.
            return if point.by == By::Climb && steps_up(feet, &point) {
                Heading::Toward(point.place)
            } else {
                Heading::Wait
            };
        }
        self.used_ms = Some(now_ms);
        match point.by {
            By::Door(door) => Heading::Pass(door, self.ids.next()),
            By::Leap { .. } => Heading::Leap(point.place),
            By::Walk | By::Narrow | By::Climb => Heading::Climb(top_of(&point)),
        }
    }
}

/// The places of a wall at `blocked` that lies across the way of a bot at `here`, up to `half_m` to
/// each side of `blocked`; none when the bot stands at `blocked`.
fn wall_across(here: [f32; 2], blocked: [f32; 2], half_m: f32) -> Vec<[f32; 2]> {
    let way_m = distance(here, blocked);
    if way_m <= f32::EPSILON {
        return Vec::new();
    }
    let across = [
        (here[1] - blocked[1]) / way_m,
        (blocked[0] - here[0]) / way_m,
    ];
    (1..)
        .map(|step| step as f32 * WALL_STEP_M)
        .take_while(|off_m| *off_m <= half_m)
        .flat_map(|off_m| [off_m, -off_m])
        .map(|off_m| {
            [
                blocked[0] + across[0] * off_m,
                blocked[1] + across[1] * off_m,
            ]
        })
        .collect()
}

/// Whether the floor of `point` is a step up from the feet at `feet`.
fn steps_up(feet: [f32; 3], point: &WayPoint) -> bool {
    STEP_UP_M.contains(&(point.height_m - feet[2]))
}

/// The place of `point`, east, north and up, m.
const fn top_of(point: &WayPoint) -> [f32; 3] {
    let [x, y] = point.place;
    [x, y, point.height_m]
}

/// The point of the way `ahead` that the bot at `here` goes to first, because a straight walk to
/// the points after it, up to [`LOOK_AHEAD_M`] off, leaves the way; `None` when none does.
fn corner_before(here: [f32; 2], ahead: &[WayPoint]) -> Option<[f32; 2]> {
    // The nearest point may lie beside or behind the bot, but a narrow one is passed first.
    if let [first, next, ..] = ahead
        && first.by == By::Narrow
        && distance(here, first.place) > NARROW_CORNER_M
        && is_before(here, first.place, next.place)
    {
        return Some(first.place);
    }
    // Near its end or a door the bot leaves the way on purpose.
    let far = |point: &WayPoint| distance(here, point.place) >= LOOK_AHEAD_M;
    if let [first, next, ..] = ahead
        && ahead.iter().any(far)
        && next.by == By::Walk
        && !is_before(here, first.place, next.place)
        && off_line(here, first.place, next.place) > BESIDE_M
    {
        return Some(first.place);
    }
    let ahead = ahead.get(1..)?;
    let last = ahead
        .iter()
        .position(far)
        .unwrap_or(ahead.len().checked_sub(1)?);
    let corner = (1..=last).find(|to| {
        let cut =
            |point: &WayPoint| off_line(point.place, here, ahead[*to].place) > point.by.corner_m();
        ahead[..*to].iter().any(cut)
    })?;
    Some(ahead[corner - 1].place)
}

/// Whether `here` is still before `place` for a bot that goes on from there to `next`.
fn is_before(here: [f32; 2], place: [f32; 2], next: [f32; 2]) -> bool {
    (0..2)
        .map(|axis| (here[axis] - place[axis]) * (next[axis] - place[axis]))
        .sum::<f32>()
        < 0.0
}

/// How far `place` is from the straight walk `from` to `to`, m: on stairs that turn back over
/// themselves the turn lies beyond both ends of that walk.
fn off_line(place: [f32; 2], from: [f32; 2], to: [f32; 2]) -> f32 {
    let way = [to[0] - from[0], to[1] - from[1]];
    let length = way[0].hypot(way[1]);
    if length <= f32::EPSILON {
        return distance(place, from);
    }
    let along = (place[0] - from[0]) * way[0] + (place[1] - from[1]) * way[1];
    let share = (along / (length * length)).clamp(0.0, 1.0);
    distance(place, [from[0] + way[0] * share, from[1] + way[1] * share])
}

/// `place` in whole metres, for a report line.
fn whole_metres([x, y, z]: [f32; 3]) -> String {
    format!("({x:.0}, {y:.0}, {z:.0})")
}

#[cfg(test)]
mod tests {
    use nw_formats::tile_ways::{TILE_CELL_M, TILE_M, sheet_centre};
    use nw_formats::way_map::{CHUNK_SIDE, DoorName, Floor, WayPad, cells_of};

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
            find_way(&map, FROM, TO, &[], &[]).iter().any(|point| {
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
        let way = find_way(&map, FROM, TO, &[], &[]);
        assert_eq!(through(&map, &way), Some(DOOR));
        assert_eq!(way.last().map(|point| point.place), Some(TO));
        let around = find_way(&map, FROM, TO, &[map.middle([WALL, DOOR])], &[]);
        assert_eq!(through(&map, &around), Some(DOOR + 3));
    }

    #[test]
    fn a_way_goes_round_the_places_where_the_bot_died() {
        const SIDE: u16 = 4;
        const CAMP: [f32; 2] = [64.0, 64.0];
        let mut map = WayMap::new(CELL_M);
        for key in (0..SIDE).flat_map(|x| (0..SIDE).map(move |y| [x, y])) {
            let cells: Vec<Vec<Floor>> = cells_of(key)
                .map(|_| vec![Floor::at(FLOOR_M, GroundKind::Land).with_steps(u8::MAX)])
                .collect();
            map.put_chunk(key, &cells);
        }
        let nearest_m = |to: [f32; 2], deaths: &[[f32; 2]]| {
            let way = find_way(&map, [4.0, 64.0, FLOOR_M], to, &[], deaths);
            let end = way.last().expect("a way").place;
            assert!(distance(end, to) <= CELL_M, "it comes to {to:?}");
            way.iter()
                .map(|point| distance(point.place, CAMP))
                .fold(f32::INFINITY, f32::min)
        };
        const BEHIND: [f32; 2] = [124.0, 64.0];
        assert!(nearest_m(BEHIND, &[]) <= CELL_M);
        assert!(nearest_m(BEHIND, &[CAMP]) > DEADLY_M - CELL_M);
        assert!(nearest_m(CAMP, &[CAMP; 5]) <= CELL_M, "the goal is there");
    }

    #[test]
    fn a_way_keeps_off_a_wall() {
        let beside = WALL - 1;
        let (from, to) = (
            [beside as f32 + 0.5, 10.5, FLOOR_M],
            [beside as f32 + 0.5, 40.5],
        );
        let way = find_way(&land(&[]), from, to, &[], &[]);
        let along = way.iter().filter(|point| point.place[0] == to[0]).count();
        assert!(along <= 2, "{along} points beside the wall");
    }

    #[test]
    fn a_goal_behind_a_wall_gives_the_way_to_the_nearest_place() {
        let map = land(&[]);
        let way = find_way(&map, FROM, TO, &[], &[]);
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
            let ground = Ground {
                level: level.to_owned(),
                tiles: None,
            };
            let map = maps.at(levels.path(), ground, start + at);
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

    #[test]
    fn a_way_in_a_level_of_tiles_goes_over_the_tiles_of_the_run() {
        const PICTURE: u8 = 47;
        const LEVEL: &str = "nw_catacomb_00";
        let side = CHUNK_SIDE as i32;
        let corner = sheet_centre(PICTURE).map(|middle| (middle - f32::from(TILE_M) / 2.0) as i32);
        let mut sheet = WayMap::new(TILE_CELL_M);
        for (column, row) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let key = [corner[0] / side + column, corner[1] / side + row]
                .map(|part| u16::try_from(part).expect("small"));
            let open = Floor::at(0.0, GroundKind::Land).with_steps(u8::MAX);
            let cells: Vec<Vec<Floor>> = cells_of(key).map(|_| vec![open]).collect();
            sheet.put_chunk(key, &cells);
        }
        let levels = tempfile::tempdir().expect("a folder");
        let folder = levels.path().join(LEVEL);
        std::fs::create_dir(&folder).expect("the level folder");
        std::fs::write(folder.join(WAY_MAP_FILE), sheet.to_bytes().expect("bytes"))
            .expect("the sheet");
        let run = RunMap::of([2, 1], &[PICTURE << 2 | 1, PICTURE << 2 | 1]);
        let ground = Ground {
            level: LEVEL.to_owned(),
            tiles: Some(Arc::new(run.layout().clone())),
        };
        let map = read_map(levels.path(), &ground).expect("a map");
        let (from, to) = ([60.0, 64.0, 120.0], [130.5, 64.5]);
        let way = find_way(&map, from, to, &[], &[]);
        assert_eq!(way.last().map(|point| point.place), Some(to));

        let mut way = way_on(levels.path(), &land(&[]));
        way.lay(&run);
        assert_eq!(way.ground.tiles, ground.tiles);
        way.lay(&RunMap::default());
        assert_eq!(way.ground.tiles, None, "the bot left the run");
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
                Heading::Leap(_) | Heading::Hop(_) => panic!("no pad or rock is there"),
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
    fn a_death_counts_only_in_its_own_level() {
        const PLACE: [f32; 2] = [64.0, 64.0];
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[]));
        way.died_at("a", PLACE);
        way.ground.level = "b".to_owned();
        assert!(way.deaths_here().is_empty());
        way.ground.level = "a".to_owned();
        assert_eq!(way.deaths_here(), [PLACE]);
    }

    #[test]
    fn a_bot_keeps_one_death_for_each_place_and_the_last_places() {
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[]));
        way.ground.level = "a".to_owned();
        way.died_at("b", [0.0, 0.0]);
        way.died_at("a", [0.0, 0.0]);
        way.died_at("a", [DEADLY_APART_M - 1.0, 0.0]);
        assert_eq!(way.deaths_here(), [[0.0, 0.0]], "one place");
        let places = (1_u8..).map(|step| [f32::from(step) * DEADLY_APART_M, 0.0]);
        let places: Vec<[f32; 2]> = places.take(MOST_DEADLY).collect();
        for place in &places {
            way.died_at("a", *place);
        }
        assert_eq!(way.deaths_here(), places, "the oldest went");
        way.ground.level = "b".to_owned();
        assert_eq!(
            way.deaths_here(),
            [[0.0, 0.0]],
            "another level keeps its own"
        );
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
    fn a_bot_walks_over_the_corners_of_a_narrow_door() {
        const DOOR_Y: f32 = 32.0;
        const ROW: i32 = 15;
        let floor = |column| FloorRef {
            cell: [column, ROW],
            floor: 0,
        };
        let gap = WayGap {
            to: floor(WALL + 1),
            through: vec![[20.0, DOOR_Y], [22.0, DOOR_Y]],
        };
        let map = land(&[]).with_gaps([(floor(WALL - 1), vec![gap])].into());
        let way = find_way(&map, FROM, TO, &[], &[]);
        let narrow: Vec<[f32; 2]> = way
            .iter()
            .filter(|point| point.by == By::Narrow)
            .map(|point| point.place)
            .collect();
        assert_eq!(narrow, [[20.0, DOOR_Y], [22.0, DOOR_Y], [23.0, 31.0]]);
        let before = way
            .iter()
            .position(|point| point.by == By::Narrow)
            .expect("the door");
        assert_eq!(
            corner_before([19.0, 31.0], &way[before - 1..]),
            Some([20.0, DOOR_Y]),
            "no corner is cut"
        );
        assert_eq!(
            corner_before([19.6, 31.7], &way[before..]),
            Some([20.0, DOOR_Y]),
            "the bot is not there yet"
        );
        assert_eq!(
            corner_before([20.3, DOOR_Y], &way[before..]),
            Some([22.0, DOOR_Y]),
            "it never goes back"
        );
        assert_eq!(
            find_way(&map, FROM, TO, &[[20.0, DOOR_Y]], &[])
                .last()
                .map(|point| map.cell_at(point.place)[0]),
            Some(WALL - 1),
            "a closed door"
        );
    }

    #[test]
    fn a_bot_goes_round_the_wall_before_a_near_goal() {
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[DOOR]));
        let goal = [22.7, 5.0];
        let mut feet = [19.9, 5.0, FLOOR_M];
        let arrives = (0..4_000).any(|tick| {
            match way.heading(OPEN_WORLD_LEVEL.folder, feet, goal, tick * 30) {
                Heading::Toward(at) => {
                    let off = distance([feet[0], feet[1]], at).max(f32::EPSILON);
                    let step = (0.2 / off).min(1.0);
                    let to = [0, 1].map(|axis| feet[axis] + (at[axis] - feet[axis]) * step);
                    let in_wall = (20.0..22.0).contains(&to[0]) && !(48.5..53.5).contains(&to[1]);
                    // The body slides along the wall.
                    feet[1] = to[1];
                    if !in_wall {
                        feet[0] = to[0];
                    }
                }
                Heading::Wait => std::thread::sleep(Duration::from_millis(1)),
                other => panic!("{other:?}"),
            }
            distance([feet[0], feet[1]], goal) < 0.5
        });
        assert!(arrives, "the bot stands at {feet:?}");
    }

    #[test]
    fn a_bot_goes_round_a_corner_of_its_way() {
        let way = |places: &[[f32; 2]]| -> Vec<WayPoint> {
            let point = |place: &[f32; 2]| WayPoint {
                place: *place,
                height_m: FLOOR_M,
                by: By::Walk,
            };
            places.iter().map(point).collect()
        };
        // The rubble of the tutorial's ruins, where a straight walk ended between two rocks.
        let round = way(&[
            [661.5, 407.5],
            [661.5, 408.5],
            [660.5, 409.5],
            [659.5, 409.5],
            [658.5, 409.5],
            [657.5, 410.5],
        ]);
        for here in [[660.9, 406.5], [661.7, 404.9]] {
            assert_eq!(corner_before(here, &round), Some([661.5, 408.5]));
        }
        // A rock of the open world, live: the nearest point lies beside the bot, not behind it.
        let past_rock = way(&[
            [7145.0, 3265.0],
            [7143.0, 3265.0],
            [7141.0, 3267.0],
            [7139.0, 3267.0],
        ]);
        assert_eq!(
            corner_before([7144.27, 3264.18], &past_rock),
            Some([7145.0, 3265.0])
        );
        assert_eq!(
            corner_before([7144.4, 3264.8], &past_rock),
            Some([7143.0, 3265.0]),
            "it is on its way again"
        );
        let straight = way(&[[0.5, 0.5], [1.5, 0.5], [2.5, 1.5], [3.5, 1.5], [4.5, 2.5]]);
        assert_eq!(corner_before([0.4, 0.4], &straight), None);
        assert_eq!(corner_before([0.4, 0.4], &straight[..1]), None);
    }

    #[test]
    fn a_bot_goes_straight_on_where_its_way_ends_early() {
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[]));
        // The server lets it through where the map has a wall.
        assert!(walk(&mut way, true).1.is_empty(), "no door is there");
    }

    /// The column where the ledge of [`ledge`] begins.
    const LEDGE: i32 = 12;

    /// Land with a ledge to climb, and a floor [`DECK_M`] under the land before it.
    fn ledge() -> WayMap {
        let cells: Vec<Vec<Floor>> = cells_of([0, 0])
            .map(|[column, _]| {
                let up = if column < LEDGE { 0.0 } else { LEDGE_M };
                let floor = Floor::at(FLOOR_M + up, GroundKind::Land);
                let under = Floor::at(FLOOR_M - DECK_M, GroundKind::Land).with_steps(1);
                match column + 1 {
                    LEDGE => vec![under, floor.with_climbs(1)],
                    before if before < LEDGE => vec![under, floor.with_steps(1)],
                    _ => vec![floor.with_steps(1)],
                }
            })
            .collect();
        let mut map = WayMap::new(CELL_M);
        map.put_chunk([0, 0], &cells);
        map
    }

    #[test]
    fn a_bot_climbs_the_ledge_that_no_way_goes_round() {
        let map = ledge();
        let points = find_way(&map, FROM, TO, &[], &[]);
        let climbs: Vec<By> = points
            .iter()
            .map(|point| point.by)
            .filter(|by| *by != By::Walk)
            .collect();
        assert_eq!(climbs, [By::Climb]);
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
                    assert!(
                        (top[2] - FLOOR_M - LEDGE_M).abs() < 0.05,
                        "its top: {top:?}"
                    );
                    feet = top;
                }
                Heading::Pass(..) | Heading::Leap(_) | Heading::Hop(_) => {
                    panic!("no door, pad or rock is there")
                }
            }
            if distance([feet[0], feet[1]], TO) < 0.5 {
                assert!(feet[2] > FLOOR_M, "it stands on the ledge");
                return;
            }
        }
        panic!("the bot stands at {feet:?}");
    }

    /// Land with a deck 4 m over it on the columns up to 24, and a ramp up to it on the first rows.
    fn deck() -> WayMap {
        const DECK_END: i32 = 24;
        const RAMP_ROWS: i32 = 4;
        let cells: Vec<Vec<Floor>> = cells_of([0, 0])
            .map(|[column, row]| {
                let past = i16::try_from(column - DECK_END).expect("a column of the chunk");
                let up = f32::from(4 - past).max(0.0);
                let at = |up| Floor::at(FLOOR_M + up, GroundKind::Land).with_steps(u8::MAX);
                match column {
                    ..=DECK_END => vec![at(0.0), at(DECK_M)],
                    _ if row < RAMP_ROWS => vec![at(up)],
                    _ => vec![at(0.0)],
                }
            })
            .collect();
        let mut map = WayMap::new(CELL_M);
        map.put_chunk([0, 0], &cells);
        map
    }

    /// The wheel of a shipwreck is a floor of its own that no way leads onto, 2.4 m over the deck
    /// beside it (live 2026-12-25 18:46:17 UTC: a bot ran 5 minutes under it).
    #[test]
    fn a_way_ends_on_the_deck_beside_a_thing_that_no_way_leads_onto() {
        const FROM: [f32; 3] = [61.0, 21.0, FLOOR_M];
        const WHEEL: [f32; 2] = [21.0, 21.0];
        const WHEEL_M: f32 = FLOOR_M + DECK_M + 2.4;
        let mut map = deck();
        let mut cells: Vec<Vec<Floor>> = cells_of([0, 0])
            .map(|cell| map.floors(cell).to_vec())
            .collect();
        let wheel = map.cell_at(WHEEL);
        let index = cells_of([0, 0])
            .position(|cell| cell == wheel)
            .expect("a cell of the chunk");
        cells[index].push(Floor::at(WHEEL_M, GroundKind::Land).with_steps(1));
        map.put_chunk([0, 0], &cells);
        let way = find_way(&map, FROM, [WHEEL[0], WHEEL[1], WHEEL_M], &[], &[]);
        let end = way.last().expect("a way");
        assert_eq!(end.height_m, FLOOR_M + DECK_M);
        assert!(distance(end.place, WHEEL) <= DIRECT_M);
    }

    /// How high the deck of [`deck`] is over the land, m.
    const DECK_M: f32 = 4.0;

    /// The treasure of a shipwreck lies on its top deck, and a bot that knew only its place went
    /// in at the bottom (live 2026-12-25 18:18:03 UTC).
    #[test]
    fn a_way_goes_up_to_the_deck_its_goal_stands_on() {
        const FROM: [f32; 3] = [61.0, 21.0, FLOOR_M];
        const PLACE: [f32; 2] = [41.0, 21.0];
        let map = deck();
        let end_m = |to: Goal| {
            find_way(&map, FROM, to, &[], &[])
                .last()
                .map(|end| end.height_m)
        };
        let [x, y] = PLACE;
        assert_eq!(end_m(PLACE.into()), Some(FLOOR_M));
        assert_eq!(
            end_m([x, y, FLOOR_M + DECK_M + 0.6].into()),
            Some(FLOOR_M + DECK_M)
        );
        assert_eq!(
            end_m([x, y, FLOOR_M + 5.0 * DECK_M].into()),
            Some(FLOOR_M),
            "no floor is there"
        );
    }

    #[test]
    fn a_bot_that_a_low_rock_holds_jumps_and_a_bot_that_comes_on_does_not() {
        const HELD_AT: f32 = 15.0;
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &river(0));
        let goal = [FROM[0], 60.0];
        let mut feet = FROM;
        let mut hops = Vec::new();
        for tick in 0..4_000 {
            let now_ms = tick * 30;
            match way.heading(OPEN_WORLD_LEVEL.folder, feet, goal, now_ms) {
                Heading::Wait => std::thread::sleep(Duration::from_millis(1)),
                Heading::Toward(at) => {
                    let rock = feet[1] < HELD_AT && hops.len() < 2;
                    let most = if rock { HELD_AT - 0.1 } else { goal[1] };
                    feet[1] = (feet[1] + (at[1] - feet[1]).clamp(-0.2, 0.2)).min(most);
                }
                Heading::Hop(at) => {
                    assert!(at[1] > feet[1], "it jumps ahead");
                    assert!(feet[1] < HELD_AT, "nothing holds it at {feet:?}");
                    hops.push(now_ms);
                }
                other => panic!("{other:?}"),
            }
            if distance([feet[0], feet[1]], goal) < 0.5 {
                assert!(matches!(hops[..], [first, next] if next - first > HOP_AGAIN_MS));
                return;
            }
        }
        panic!("the bot stands at {feet:?} after {hops:?}");
    }

    /// How many tries a bot that stays at `from` makes on `map` to come on to `to`, until its way
    /// closes the place ahead.
    fn tries_at(map: &WayMap, from: [f32; 3], to: [f32; 2]) -> usize {
        const TRY_TAKES_MS: u64 = 1_400;
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), map);
        let (mut now_ms, mut tries) = (0, 0);
        while way.leads().next().is_none() {
            assert!(
                now_ms < 2 * STUCK_ON_WAY_MS,
                "still there after {tries} tries"
            );
            match way.heading(OPEN_WORLD_LEVEL.folder, from, to, now_ms) {
                Heading::Wait => {
                    std::thread::sleep(Duration::from_millis(1));
                    now_ms += 1;
                }
                Heading::Hop(_) | Heading::Climb(_) => {
                    tries += 1;
                    now_ms += TRY_TAKES_MS;
                }
                _ => now_ms += 30,
            }
        }
        tries
    }

    /// Live 2026-12-25 20:19:44 UTC: a bot hopped at one wall for 9 minutes.
    #[test]
    fn a_wall_that_no_hop_passes_closes_the_way_there() {
        assert!(tries_at(&river(0), FROM, [FROM[0], 60.0]) > 1);
    }

    #[test]
    fn a_wall_that_stops_a_bot_again_and_again_closes_to_both_sides() {
        const SIDE_M: f32 = 1.0;
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &land(&[]));
        let mut stops = |wall: bool, count: usize| {
            way.closed.clear();
            way.walls.clear();
            for stop in 0..count {
                let x = 20.0 + stop as f32 * SIDE_M;
                way.close([x, 10.0], [x, 12.0], wall);
            }
            way.walls.clone()
        };
        assert!(stops(true, 2).is_empty(), "two things that stand alone");
        let third = stops(true, 3);
        assert!(third.iter().all(|place| place[1] == 12.0), "{third:?}");
        for x in [20.0, 21.0, 23.0, 24.0] {
            assert!(third.contains(&[x, 12.0]), "{x} in {third:?}");
        }
        assert!(stops(true, 4).len() > 2 * third.len());
        assert!(stops(false, 4).is_empty(), "a door is no wall");
    }

    #[test]
    fn a_wall_has_no_side_for_a_bot_that_stands_in_it() {
        assert!(wall_across([3.0, 4.0], [3.0, 4.0], WALL_MOST_M).is_empty());
    }

    #[test]
    fn a_climb_that_never_comes_up_closes_the_way_there() {
        let map = ledge();
        let [x, y] = map.middle([LEDGE - 1, 2]);
        assert!(tries_at(&map, [x, y, FLOOR_M], TO) > 1);
    }

    #[test]
    fn a_bot_that_fell_under_its_climb_looks_for_a_way_from_there() {
        let map = ledge();
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &map);
        let [x, y] = map.middle([LEDGE - 1, 2]);
        let climbs = |way: &mut Way, height_m: f32, from_ms: u64| {
            (0..200).any(|tick| {
                std::thread::sleep(Duration::from_millis(1));
                let now_ms = from_ms + tick * 30;
                let heading = way.heading(OPEN_WORLD_LEVEL.folder, [x, y, height_m], TO, now_ms);
                matches!(heading, Heading::Climb(_))
            })
        };
        assert!(climbs(&mut way, FLOOR_M, 0));
        assert!(!climbs(&mut way, FLOOR_M - DECK_M, 6_000), "it is under it");
    }

    /// Live 2026-12-26 00:50:33 UTC: the trading post of a town stood in the middle of the bot's
    /// cell, and the bot pushed at it for 10 minutes.
    #[test]
    fn a_bot_beside_a_thing_in_its_own_cell_goes_on() {
        let map = land(&[]);
        let [x, y] = map.middle(map.cell_at([FROM[0], FROM[1]]));
        let here = [x + CELL_M * 0.45, y + CELL_M * 0.15, FLOOR_M];
        let goal = [x, y + 40.0];
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &map);
        let mut pushed = false;
        for now_ms in (0..3 * STUCK_ON_WAY_MS).step_by(30) {
            match way.heading(OPEN_WORLD_LEVEL.folder, here, goal, now_ms) {
                Heading::Toward(at) if at == [x, y] => pushed = true,
                Heading::Toward(_) if pushed => return,
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        panic!("the bot pushed at the thing: {pushed}");
    }

    #[test]
    fn a_bot_under_its_goal_looks_for_the_way_up() {
        const UNDER: [f32; 3] = [47.0, 5.0, FLOOR_M];
        let levels = tempfile::tempdir().expect("a folder");
        let goal = [UNDER[0], UNDER[1], FLOOR_M + DECK_M];
        let mut way = way_on(levels.path(), &deck());
        let mut feet = UNDER;
        let map = deck();
        for tick in 0..8_000 {
            match way.heading(OPEN_WORLD_LEVEL.folder, feet, goal, tick * 30) {
                Heading::Wait => std::thread::sleep(Duration::from_millis(1)),
                Heading::Toward(at) => {
                    let off = distance([feet[0], feet[1]], at).max(f32::EPSILON);
                    let step = (0.2 / off).min(1.0);
                    feet[0] += (at[0] - feet[0]) * step;
                    feet[1] += (at[1] - feet[1]) * step;
                    let floor = map
                        .nearest_floor(map.cell_at([feet[0], feet[1]]), feet[2])
                        .and_then(|at| map.floor(at))
                        .expect("a floor");
                    feet[2] = floor.height_m();
                }
                other => panic!("{other:?}"),
            }
            if distance([feet[0], feet[1]], [goal[0], goal[1]]) < 0.5 && feet[2] > FLOOR_M + 3.0 {
                return;
            }
        }
        panic!("the bot stands at {feet:?}");
    }

    #[test]
    fn no_climb_goes_over_a_corner_beside_a_hole() {
        const FOOT: Cell = [2, 2];
        const SOUTH_EAST: usize = 7;
        const HOLE_M: f32 = -2.2;
        let climbs = |beside: Floor| {
            let cells: Vec<Vec<Floor>> = cells_of([0, 0])
                .map(|cell| match cell {
                    FOOT => vec![Floor::at(FLOOR_M, GroundKind::Land).with_climbs(1 << SOUTH_EAST)],
                    [2, 1] => vec![beside],
                    [3, 1] => vec![Floor::at(FLOOR_M + LEDGE_M, GroundKind::Land).with_steps(1)],
                    _ => Vec::new(),
                })
                .collect();
            let mut map = WayMap::new(CELL_M);
            map.put_chunk([0, 0], &cells);
            let foot = FloorRef {
                cell: FOOT,
                floor: 0,
            };
            assert!(map.climb(foot, SOUTH_EAST).is_some());
            !hole_beside(&map, foot, SOUTH_EAST)
        };
        let hole = Floor::at(FLOOR_M + HOLE_M, GroundKind::Land);
        assert!(!climbs(hole));
        assert!(climbs(hole.with_steps(1)), "a way leads out of it");
        assert!(
            climbs(Floor::at(FLOOR_M, GroundKind::Land)),
            "it is no hole"
        );
    }

    #[test]
    fn a_held_bot_steps_up_an_edge_and_a_bot_that_paused_does_not() {
        const STEP: i32 = 12;
        const STEP_M: f32 = 0.5;
        const TICK_MS: u64 = 30;
        let cells: Vec<Vec<Floor>> = cells_of([0, 0])
            .map(|[column, _]| {
                let up = if column < STEP { 0.0 } else { STEP_M };
                vec![Floor::at(FLOOR_M + up, GroundKind::Land).with_steps(1)]
            })
            .collect();
        let mut map = WayMap::new(CELL_M);
        map.put_chunk([0, 0], &cells);
        let levels = tempfile::tempdir().expect("a folder");
        let mut way = way_on(levels.path(), &map);
        let edge = map.middle([STEP, 2])[0] - CELL_M / 2.0;
        let mut feet = FROM;
        let (mut now_ms, mut held_ms, mut paused) = (0, None, false);
        while feet[0] < edge + CELL_M {
            now_ms += TICK_MS;
            match way.heading(OPEN_WORLD_LEVEL.folder, feet, TO, now_ms) {
                Heading::Wait => std::thread::sleep(std::time::Duration::from_millis(1)),
                Heading::Toward(at) => {
                    let to = feet[0] + (at[0] - feet[0]).clamp(-0.2, 0.2);
                    let held = feet[2] < FLOOR_M + STEP_M && to > edge - 0.3;
                    if held {
                        held_ms.get_or_insert(now_ms);
                        if !paused {
                            // A fight of a minute at the edge.
                            paused = true;
                            now_ms += 60_000;
                            held_ms = None;
                        }
                    } else {
                        feet[0] = to;
                    }
                }
                Heading::Climb(top) => {
                    let since_ms = held_ms.expect("only at the edge");
                    assert!(now_ms - since_ms >= HELD_MS - TICK_MS, "it was held first");
                    assert!((top[2] - FLOOR_M - STEP_M).abs() < 0.05, "its top: {top:?}");
                    feet = top;
                }
                Heading::Pass(..) | Heading::Leap(_) | Heading::Hop(_) => {
                    panic!("no door, pad or rock is there")
                }
            }
            assert!(now_ms < 120_000, "the bot stands at {feet:?}");
        }
        assert!(paused);
    }

    #[test]
    fn a_bot_leaps_off_the_pad_and_holds_on_to_the_landing() {
        const PAD: [f32; 3] = [15.6, 25.0, FLOOR_M];
        const LANDING: [f32; 3] = [29.0, 25.0, FLOOR_M];
        const FLIGHT_TICKS: u64 = 40;
        let levels = tempfile::tempdir().expect("a folder");
        let map = land(&[]).with_pads(vec![WayPad {
            place: PAD,
            landings: vec![LANDING],
        }]);
        let mut way = way_on(levels.path(), &map);
        let mut feet = FROM;
        let mut leaps = 0;
        let mut flight: Option<u64> = None;
        for tick in 0..4_000 {
            let heading = way.heading(OPEN_WORLD_LEVEL.folder, feet, TO, tick * 30);
            if let Some(since) = flight {
                let off_m = distance([feet[0], feet[1]], [LANDING[0], LANDING[1]]);
                if feet[2] - FLOOR_M > LANDED_M || off_m > LOOK_AHEAD_M {
                    assert_eq!(heading, Heading::Toward([29.0, 25.0]), "in the air");
                }
                let part = (tick - since) as f32 / FLIGHT_TICKS as f32;
                feet = [
                    PAD[0] + (LANDING[0] - PAD[0]) * part,
                    PAD[1],
                    FLOOR_M + 40.0 * part * (1.0 - part),
                ];
                if part >= 1.0 {
                    flight = None;
                }
                continue;
            }
            match heading {
                Heading::Wait => std::thread::sleep(std::time::Duration::from_millis(1)),
                Heading::Toward(at) => {
                    let off = distance([feet[0], feet[1]], at).max(f32::EPSILON);
                    let step = (0.2 / off).min(1.0);
                    feet[0] += (at[0] - feet[0]) * step;
                    feet[1] += (at[1] - feet[1]) * step;
                }
                Heading::Leap(landing) => {
                    assert!(distance([feet[0], feet[1]], [PAD[0], PAD[1]]) <= LEAP_REACH_M);
                    assert_eq!(landing, [29.0, 25.0]);
                    leaps += 1;
                    flight = Some(tick);
                }
                Heading::Climb(_) | Heading::Pass(..) | Heading::Hop(_) => {
                    panic!("no ledge, door or rock is there")
                }
            }
            if distance([feet[0], feet[1]], TO) < 0.5 {
                assert_eq!((leaps, way.leads().count()), (1, 0));
                return;
            }
        }
        panic!("the bot stands at {feet:?} after {leaps} leaps");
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
