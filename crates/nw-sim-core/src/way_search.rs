// SPDX-License-Identifier: AGPL-3.0-or-later
//! A mob's way over the level's floors: the floor line of a step ([`floor_line`]) and the way
//! search around solids when its straight way is closed. The sim's mobs walk by it, and a client
//! bot that walks as they do searches its ways with the same code.
//!
//! The server has no navigation mesh (no file of the client holds the retail server's), so the
//! search walks a grid of [`CELL_M`] cells around the mob on the floors the mob may stand on: each
//! step between two cells is a [`floor_line`] (the slope, the step height, the walls at knee
//! height, the edges, and [`Ground::no_stand`]: the solids, the level designers'
//! navigation marks such as a town gate, deep water). A cell has one place per floor: a bridge
//! and the ground under it are two places. The search is A* with the straight distance as its
//! estimate, held to [`SEARCH_RADIUS_M`] around the mob and [`MAX_EXPANDED`] cells (our
//! engineering limits: a sim runs hundreds of mobs). A caller with more time for one search
//! gives it wider bounds ([`SearchOptions`], [`find_path_with`]).
//!
//! A goal it cannot reach gives the way to the place nearest the goal that it can reach (a
//! partial way): the mob goes there and stands, and its tree decides when to give up (the
//! trees' `Time_Since_Target_Reachable` against their `TargetUnreachableResetTime`). A move to a
//! point of the mob's route arrives there ([`PathPlan::walked_to_nearest`]).
//!
//! The live sim runs the searches off the tick ([`PathPool`]): a mob asks, stands, and walks the
//! way from the tick its answer comes in.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{self, AtomicU64};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use nw_world::collision_index::FLOOR_SEARCH_ABOVE_M;

use crate::character::STEP_UP_M;
use crate::movement::{Ground, Position};
use crate::walk_map::{KindBody, MOB_BODY, OffMap, RING_STEP_M, SizedGround};

/// A moving mob keeps its own height when the level's ground lies more than this far below it
/// (our engineering limit): it stands on a floor the height map does not hold, such as the
/// tutorial ship's deck high above the sea bed (live 2026-09-12: the sailor dropped under the
/// ship and vanished).
pub const MAX_STEP_DOWN_M: f32 = 3.0;
/// The step of a floor check along a line (our engineering limit: half a body).
pub const FLOOR_STEP_M: f32 = 0.5;
/// How far over closed cells of the walk map a line goes to an open place (our engineering
/// limit: one step of a floor check, two of the map's cells).
const RING_REACH_M: f32 = FLOOR_STEP_M;
/// A body this near the floor under it stands on that floor (our engineering limit: a floor
/// check's step).
pub const ON_FLOOR_M: f32 = 0.5;
/// The most a mob's feet rise in one floor check step (Observed: the highest rise of a retail
/// mob between two of its places was 0.58 m over the beach captures; ours climbed 1.36 m in
/// 0.21 m onto a solid, live 2026-10-29 18:29:39.797, mob ground height note).
const MAX_STEP_RISE_M: f32 = 0.6;
/// How uneven the floor past an edge may be, m (our engineering limit).
const EDGE_TOP_M: f32 = 0.05;
/// A slope limit from here on (degrees) is no limit: it is a wall or an overhang. Four sirens have
/// 110 and a flower that hangs from the ceiling 180, whose tangents are below 0 and at 0: with
/// those the sirens took no step on flat floor, and retail's walk.
const UPRIGHT_DEG: f32 = 90.0;
/// A way serves a goal this near the goal it was searched for, m (our engineering limit: about a
/// navigation config's pick around its target).
pub const PATH_GOAL_SLACK_M: f32 = 3.0;
/// A place of a way is reached this near, m (our engineering limit: half a floor step; the way
/// was checked from that place, so a place left farther away can put a corner of a solid on the
/// line to the next one).
pub const WAYPOINT_REACHED_M: f32 = FLOOR_STEP_M * HALF;
/// Half of a length.
const HALF: f32 = 0.5;

/// The height of a mob that moved to `to` on `ground`: the floor's under it, unless that lies
/// more than [`MAX_STEP_DOWN_M`] below the mob.
pub fn height_after_move(ground: &dyn Ground, to: Position) -> f32 {
    height_over(ground.floor_at(to.x, to.y, to.z), to.z)
}

/// Where a mob stands after a move that ended at `on_floor`, the end of a [`floor_line`]: on the
/// floor there ([`height_after_move`]), unless that floor is more than [`MAX_STEP_RISE_M`] over
/// the line's own end. The floor search reaches [`FLOOR_SEARCH_ABOVE_M`]
/// over the feet, and the line and this second look ask with heights a few millimetres apart: at
/// that limit the second look found the top of a rock that the line did not, and the mob stood on
/// it with no check of the rise (sim test with the walk map on, 2026-11-24: the beach officer
/// strafed from (7058.77, 3134.56, 41.99) to (7058.79, 3134.52, 43.29), 1.30 m up in one tick, and
/// did not walk home from the rock).
pub fn stand_after_move(ground: &dyn Ground, on_floor: Position) -> Position {
    let floor = height_after_move(ground, on_floor);
    Position {
        z: if floor - on_floor.z > MAX_STEP_RISE_M {
            on_floor.z
        } else {
            floor
        },
        ..on_floor
    }
}

/// [`height_after_move`] of a mob at height `z` over `floor`.
fn height_over(floor: Option<f32>, z: f32) -> f32 {
    match floor {
        Some(height) if z - height <= MAX_STEP_DOWN_M => height,
        _ => z,
    }
}

/// The end of the straight line from `from` to `to` on floor: at each step of [`FLOOR_STEP_M`]
/// the body stands as [`height_after_move`] puts it (on the floor near its height; where the
/// level has no height or its ground lies far below, it keeps its height), and the rise between
/// two steps must stay within
/// `max_slope_deg` (the slice's `m_maxSlope`; no limit without one or from [`UPRIGHT_DEG`] on) and
/// below
/// [`MAX_STEP_RISE_M`], no wall may stand at knee height between two steps, and no step may go
/// from a place where a mob may stand to one where it may not ([`Ground::no_stand`]: a solid, a
/// navigation mark, deep water; a mob already in such a place walks out; the walk map is asked
/// at the middle of a step too; a line crosses a ring of the map, [`ring_end`]). `None` when the
/// line is too steep, climbs too high, meets a wall or a closed place, or when a body standing
/// on a floor would step off an edge more than
/// [`MAX_STEP_DOWN_M`] high: kept at its height it walked on in the air (live
/// login-world-entry-01: boars off the wreck's deck 3.7 to 12.1 m above the floor for up to 84
/// s; retail newchar: no body more than 3 m over the floor for longer than a jump). The server has no navigation mesh (the level `.bai` files are not read, their format
/// is Unknown): the level's floors (the terrain and the level collision's structures) stand in
/// for it (Inferred).
pub fn floor_line(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
) -> Option<Position> {
    LineStart::new(ground, from).line(ground, to, max_slope_deg)
}

/// The start of a [`floor_line`]: the lines of a search that begin at one place share it.
#[derive(Debug, Clone, Copy)]
struct LineStart {
    from: Position,
    /// Where the body stands there.
    stand: Position,
    /// Whether a mob may stand there.
    free: bool,
}

impl LineStart {
    fn new(ground: &dyn Ground, from: Position) -> Self {
        // The line starts where the body stands; a floor more than a step over its feet is not
        // its floor ([`stand_after_move`]).
        let stand = stand_after_move(ground, from);
        Self {
            from,
            stand,
            free: !ground.no_stand(stand),
        }
    }

    /// The [`floor_line`] from here to `to`.
    fn line(
        self,
        ground: &dyn Ground,
        to: Position,
        max_slope_deg: Option<f32>,
    ) -> Option<Position> {
        let Self {
            from,
            stand: mut last,
            mut free,
        } = self;
        let length = from.horizontal_distance(to);
        // A line of tens of metres.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a line of tens of metres"
        )]
        let steps = (length / FLOOR_STEP_M).ceil().max(1.0) as u32;
        let max_rise = max_slope_deg
            .filter(|slope| *slope < UPRIGHT_DEG)
            .map(|slope| slope.to_radians().tan());
        // The last place of the line where a mob may stand, and the open place beyond the ring
        // of the walk map that the line is in ([`ring_end`]).
        let mut open_at = last;
        let mut beyond_ring = None;
        for step in 1..=steps {
            // A few hundred steps.
            #[allow(clippy::cast_precision_loss, reason = "a few hundred steps")]
            let share = step as f32 / steps as f32;
            let x = from.x + (to.x - from.x) * share;
            let y = from.y + (to.y - from.y) * share;
            let stand = floor_step(ground, last, [x, y], max_rise)?;
            // The walk map's cells are half a step wide: the map is asked at the middle of a step
            // too, so that no line goes over a closed cell unseen (a way search's line went over
            // the closed edge of a ledge that the steps of a tick could not cross).
            // A middle that the level itself closes does not open the line: a mob that stood in
            // a rock or in deep water failed each step longer than a cell, for its next place
            // was closed too (play of 2026-12-26: a mob in a rock, 64 failed moves).
            let middle = (last.horizontal_distance(stand) > RING_STEP_M)
                .then(|| {
                    let (x, y) = ((last.x + x) * HALF, (last.y + y) * HALF);
                    let middle = Position {
                        x,
                        y,
                        z: height_over(step_floor(ground, last, [x, y]), last.z),
                    };
                    (middle, ground.closed_by_walk_map(middle))
                })
                .filter(|(middle, closed)| free || *closed || !ground.no_stand(*middle));
            for (place, closed) in middle.into_iter().chain([(stand, ground.no_stand(stand))]) {
                if closed {
                    if free {
                        beyond_ring = Some(ring_end(ground, open_at, place, max_rise)?);
                    }
                } else {
                    open_at = place;
                    beyond_ring = None;
                }
                free = !closed;
            }
            last = stand;
        }
        // A line that ends in a ring of the map ends at the open place beyond it.
        Some(beyond_ring.unwrap_or(last))
    }
}

/// The open place beyond a ring of the walk map that a line from the open place `open_at`
/// enters at `closed`, a place that only the map closes: the place [`RING_REACH_M`] from
/// `open_at` the same way, when a mob may stand there, it is one [`floor_step`] away, and it is
/// on the same level by the map's own rule (no higher or lower than the map body's step, or
/// its slope over that distance: the edge of a ledge is no ring toward the drop). `None` when
/// the line goes into a closed part of the map. A line crosses such a ring and never ends in
/// it. Without this a mob in an open cell with closed cells around it failed every step of a
/// tick's length, and the move of its attack toward a player did not start, so its swings did
/// not reach (live 2026-11-26 17:20:04, four beach mobs on a ledge beside a tree, 341 failed
/// steps, seen walking in place; 17:19:08 to 17:19:34, a torch mob at the edge of a wreck's
/// deck, the map's closed cells along the edge between it and a player 1.7 m away on the
/// deck, 12 swings out of reach).
fn ring_end(
    ground: &dyn Ground,
    open_at: Position,
    closed: Position,
    max_rise: Option<f32>,
) -> Option<Position> {
    let length = open_at.horizontal_distance(closed);
    if length <= 0.0 || length >= RING_REACH_M || !ground.closed_by_walk_map(closed) {
        return None;
    }
    let scale = RING_REACH_M / length;
    let beyond = [
        open_at.x + (closed.x - open_at.x) * scale,
        open_at.y + (closed.y - open_at.y) * scale,
    ];
    let level_m = MOB_BODY
        .step_m
        .max(MOB_BODY.max_slope_deg.to_radians().tan() * RING_REACH_M);
    floor_step(ground, open_at, beyond, max_rise)
        .filter(|open| !ground.no_stand(*open) && (open.z - open_at.z).abs() <= level_m)
}

/// Whether the step from `last` to `stand` is steeper than `max_rise` (rise over run). A step of
/// one tick is a few centimetres, so it counts over the length of a search's step: a search goes
/// over an edge of 0.76 m, and the mob that walked its way stood at the edge and started its run
/// anew each tick (the beach sailor on the planks at (7314.93, 2859.23), 328 starts in 15 s).
fn too_steep(ground: &dyn Ground, last: Position, stand: Position, max_rise: f32) -> bool {
    let run = last.horizontal_distance(stand);
    let steep = |rise: f32, run: f32| run > 0.0 && rise.abs() / run > max_rise;
    let rise = stand.z - last.z;
    if !steep(rise, run) {
        return false;
    }
    if run >= FLOOR_STEP_M {
        return true;
    }
    let scale = FLOOR_STEP_M / run;
    let past = [
        last.x + (stand.x - last.x) * scale,
        last.y + (stand.y - last.y) * scale,
    ];
    let whole = height_over(step_floor(ground, last, past), last.z) - last.z;
    // past the edge the floor has to be as high or as low as the step itself
    let goes_on = if rise > 0.0 {
        whole + EDGE_TOP_M >= rise && whole <= MAX_STEP_RISE_M
    } else {
        whole <= rise + EDGE_TOP_M
    };
    !goes_on || steep(whole, FLOOR_STEP_M)
}

/// Where a body at `last` stands after one step of a [`floor_line`] to the ground point `to`
/// (east, north): on the floor there, `None` when the step goes off an edge more than
/// [`MAX_STEP_DOWN_M`] high, is steeper than `max_rise` (rise over run), climbs more than
/// [`MAX_STEP_RISE_M`] or meets a wall at knee height.
fn floor_step(
    ground: &dyn Ground,
    last: Position,
    [x, y]: [f32; 2],
    max_rise: Option<f32>,
) -> Option<Position> {
    let on_floor = || {
        step_floor(ground, last, [last.x, last.y])
            .is_some_and(|floor| (last.z - floor).abs() <= ON_FLOOR_M)
    };
    let below = step_floor(ground, last, [x, y]);
    if below.is_some_and(|floor| last.z - floor > MAX_STEP_DOWN_M) && on_floor() {
        return None;
    }
    let z = height_over(below, last.z);
    let stand = Position { x, y, z };
    if max_rise.is_some_and(|rise| too_steep(ground, last, stand, rise)) {
        return None;
    }
    if z - last.z > MAX_STEP_RISE_M {
        return None;
    }
    (!walled(ground, last, stand)).then_some(stand)
}

/// Whether a wall stands at knee height between the feet places `from` and `to`. It stops a mob's
/// line, as it stops a pushed body (mob ground height note: 13 of 14,548 live mob moves went into
/// a solid, one 4 times next to a crate).
pub fn walled(ground: &dyn Ground, from: Position, to: Position) -> bool {
    let knee = |at: Position| Position {
        z: at.z + STEP_UP_M,
        ..at
    };
    let (from, to) = (knee(from), knee(to));
    // A body inside a closed solid meets that solid's faces from behind on its way out: only a
    // face it enters from outside is a wall for it.
    ground.blocked(from, to) && !(ground.inside_solid(from) && ground.wall(from, to).is_none())
}

/// The floor at the ground point `(x, y)` for a step of a body at `last`: the highest that the
/// floor search finds. A body that stands under a roof lower than the search's reach takes the
/// floor under that roof. Play of 2026-12-26: four mobs stood under rock edges 1.06 to 1.17 m
/// over their feet, and each step out from there counted as a climb onto the rock.
fn step_floor(ground: &dyn Ground, last: Position, [x, y]: [f32; 2]) -> Option<f32> {
    let is_roof = |floor: f32| floor - last.z > MAX_STEP_RISE_M;
    let highest = ground.floor_at(x, y, last.z)?;
    if !is_roof(highest) || !ground.floor_at(last.x, last.y, last.z).is_some_and(is_roof) {
        return Some(highest);
    }
    ground
        .floor_at(x, y, last.z + MAX_STEP_RISE_M - FLOOR_SEARCH_ABOVE_M)
        .filter(|under| last.z - under <= MAX_STEP_DOWN_M)
        .or(Some(highest))
}

/// The side of a search cell, m (Inferred: a mob's body is about 1 m wide, the default capsule's
/// radius 0.5 m; a gap narrower than that holds no mob).
pub const CELL_M: f32 = 1.0;
/// How far from the mob the search goes, m (our engineering limit).
pub const SEARCH_RADIUS_M: f32 = 48.0;
/// The most cells one search takes from its queue (our engineering limit: a search of a few
/// milliseconds).
pub const MAX_EXPANDED: usize = 2_000;

/// How one search goes: the distance from its start, the cells it takes from its queue, and how
/// its way is pulled straight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchOptions {
    /// How far from the start the search goes, m.
    pub radius_m: f32,
    /// The most cells it takes from its queue.
    pub max_expanded: usize,
    /// The way is pulled straight to a place only by a floor line that ends on that place's
    /// floor (within one floor band of it). Without it a line that ends on another floor over or under
    /// the place pulls too: run 12 (2026-11-30), Windsward, a way from 7340.0 5413.5 z 83.2 to
    /// 7338.0 5410.5 z 78.1, a place under a gallery that the line reached on the gallery at
    /// z 83.3, and a player walking it stood on the gallery at its rail.
    pub same_floor_pulls: bool,
}

/// why a way search ended
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchEnd {
    /// it found a whole way to its goal
    Whole,
    /// it looked at every place that the mob can reach: no way leads to its goal
    NoWay,
    /// it stopped at its radius or at its last cell ([`SearchOptions`]) with places not looked at
    Limit,
    /// the mob stands in a pocket of the walk map: it has a way out of it, and looks on from there
    Pocket,
}

/// The options of a mob's search ([`SEARCH_RADIUS_M`], [`MAX_EXPANDED`]; its way pulled as its
/// ways were proven, with [`SearchOptions::same_floor_pulls`] off).
pub const MOB_SEARCH: SearchOptions = SearchOptions {
    radius_m: SEARCH_RADIUS_M,
    max_expanded: MAX_EXPANDED,
    same_floor_pulls: false,
};
/// The height of one floor band of a cell, m (our engineering limit: two floors of one cell are
/// at least a body's height apart).
const FLOOR_BAND_M: f32 = 1.5;
/// A search over the walk map that reaches at most this many places and not its goal started
/// in a pocket of the map (our engineering limit: the place itself and three more 1 m cells;
/// the two live pockets of 2026-11-26 were 1 and about 3 cells). A dozen was too many: a
/// javelin thrower on a ruin platform then left the map from a part of the platform of that
/// size and stood on a brick pile again (real-level test of the platform, 2026-11-26).
const POCKET_PLACES: usize = 4;
/// A goal this near (ground plane) ends the search, with a straight floor line to it.
pub const GOAL_REACH_M: f32 = CELL_M * 1.5;
/// A goal this far above or below a place is on another floor, m.
pub const GOAL_HEIGHT_M: f32 = FLOOR_BAND_M;
/// The furthest a way is pulled straight in one look, in points (our engineering limit).
const PULL_LOOKAHEAD: usize = 12;
/// The eight neighbours of a cell.
const NEIGHBOURS: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

/// A way a search found.
#[derive(Debug, Clone, PartialEq)]
pub struct PathPlan {
    /// The goal it was searched for.
    pub goal: Position,
    /// The place it was searched from.
    pub from: Position,
    /// Its places after the start, the last at the goal (or nearest to it).
    pub points: Vec<Position>,
    /// The next place to walk to.
    pub next: usize,
    /// It ends at the goal (`false`: at the place nearest to it).
    pub complete: bool,
    /// A partial way that the search's radius ([`SearchOptions::radius_m`]) may hold short: a
    /// place past the radius could be nearer the goal than its end. The end of a partial way
    /// that the radius does not hold is the search's reachable place nearest the goal.
    pub held_by_radius: bool,
    /// It was found without the walk map ([`find_path`]): the mob walks it without the map.
    pub off_map: bool,
    /// It was found on the walk map of the plain body ([`MOB_BODY`]), as the mob's own wider
    /// body found no whole way ([`find_path`]): the mob walks it on that map.
    pub narrow: bool,
    /// The look over the leg that the mob walks ([`Self::keep_look`]).
    pub leg_look: Option<LegLook>,
}

/// A part of a way: from the place before the next one to the next one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Leg {
    /// Its start and its end.
    pub ends: [Position; 2],
    /// Whether a [`floor_line`] over the whole of it was free; `None` before the first look.
    pub free: Option<bool>,
}

/// What a mob found on the leg that it walks, for its next steps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegLook {
    /// Whether the leg was free ([`Leg::free`]).
    pub free: bool,
    /// Where the mob stood after its last step.
    pub stood: Position,
}

impl PathPlan {
    /// The way of no step of a mob at `from` whose search to `goal` ([`find_path`]) found no
    /// step nearer the goal: it stands at the reachable place nearest the goal, a partial way
    /// that is walked. The search's nearest place is no further from the goal than `from`, so
    /// the radius of a mob's search ([`MOB_SEARCH`]) holds it only when twice the distance from
    /// `from` to the goal passes the radius ([`Self::held_by_radius`]).
    pub fn standing(from: Position, goal: Position) -> Self {
        let from_goal_m = from.horizontal_distance(goal);
        Self {
            goal,
            from,
            points: Vec::new(),
            next: 0,
            complete: false,
            held_by_radius: from_goal_m + from_goal_m > MOB_SEARCH.radius_m,
            off_map: false,
            narrow: false,
            leg_look: None,
        }
    }

    /// The next place to walk to; `None` once the way is walked.
    pub fn next_point(&self) -> Option<Position> {
        self.points.get(self.next).copied()
    }

    /// The leg that the mob at `at` walks; `None` once the way is walked. It holds the last look
    /// over it, unless something else moved the mob since (a push, a pull, a teleport).
    pub fn leg(&self, at: Position) -> Option<Leg> {
        let stays = |look: &LegLook| {
            Position {
                z: at.z,
                ..look.stood
            } == at
        };
        Some(Leg {
            ends: self.leg_ends()?,
            free: self.leg_look.filter(stays).map(|look| look.free),
        })
    }

    /// Keeps the look over `leg` for the next step of the mob that stands at `stood` now, when it
    /// is still on that leg: a look over a leg of 15 m costs 0.09 ms.
    pub fn keep_look(&mut self, leg: Leg, stood: Position) {
        self.leg_look = leg
            .free
            .filter(|_| self.leg_ends() == Some(leg.ends))
            .map(|free| LegLook { free, stood });
    }

    /// The start and the end of the leg to the next place.
    fn leg_ends(&self) -> Option<[Position; 2]> {
        let start = self
            .next
            .checked_sub(1)
            .and_then(|before| self.points.get(before))
            .copied()
            .unwrap_or(self.from);
        self.next_point().map(|point| [start, point])
    }

    /// The next place is reached.
    pub const fn advance(&mut self) {
        self.next += 1;
        self.look_again();
    }

    /// The next step looks at the whole leg again: a solid of the level turned.
    pub const fn look_again(&mut self) {
        self.leg_look = None;
    }

    /// The way is walked.
    pub fn walked(&self) -> bool {
        self.next >= self.points.len()
    }

    /// The way is walked to the reachable place nearest its goal: a partial way over the walk
    /// map that the search's radius does not hold ([`Self::held_by_radius`]). A way off the map
    /// ends where the mob is back on the map, not there.
    pub fn walked_to_nearest(&self) -> bool {
        self.walked() && !self.complete && !self.held_by_radius && !self.off_map
    }
}

/// A cell of the search: its column, row and floor band.
type CellKey = (i32, i32, i32);

/// A place the search reached.
#[derive(Debug, Clone, Copy)]
struct Node {
    at: Position,
    cost: f32,
    parent: Option<usize>,
}

/// A node in the queue by its estimated total.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Queued {
    estimate: f32,
    node: usize,
}

impl Eq for Queued {}

impl Ord for Queued {
    fn cmp(&self, other: &Self) -> Ordering {
        other.estimate.total_cmp(&self.estimate)
    }
}

impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The way over the floors of `ground` from `from` to `to` for a mob of the slope limit
/// `max_slope_deg` on the ground of the body `body` of its kind ([`SizedGround`]); a partial
/// way to the reachable place nearest `to` when `to` cannot be reached. `None` when no step from
/// `from` gets nearer to `to`. With `off_map` the walk map closes no place ([`OffMap`]: the way
/// home of a mob that the map gives none).
///
/// A mob in a pocket of the walk map (the search over the map reaches at most
/// [`POCKET_PLACES`] places and not the goal) gets the way without the map: the map let it in
/// (a drop from a closed place into an open one), and no step leads out over the map. Live
/// 2026-11-26 01:57:16 to 01:58:09: a sailor of a cave stood on a thin mesh inside a crate's
/// box, 1.2 m from its spawn, with a player 6.5 m away, and its run failed 1,002 times, 19 a
/// second, with no step.
///
/// A mob wider than [`MOB_BODY`] whose search found no whole way where the walk map closed a
/// step gets the whole way of the plain body when there is one ([`PathPlan::narrow`]): a kind's
/// radius is a fit of 99 % of its moving retail places, not a wall (findings
/// `2026-11-24-walk-map-phase0.md`, sections 14 and 15: about 40 of the 7,086 moving retail
/// places of the `Ghost_Plagued` kind are on the map of 0.25 m and off the map of its 0.75 m).
/// Patrol test 2026-12-07: a plagued ghost of the open world stood still for good, 114 s, where
/// one leg of its patrol path is closed for its 0.75 m body.
pub fn find_path(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
    body: impl Into<KindBody>,
    off_map: bool,
) -> Option<PathPlan> {
    find_path_with(ground, from, to, max_slope_deg, body, off_map, MOB_SEARCH)
}

/// [`find_path`] with `options` in place of a mob's [`MOB_SEARCH`].
pub fn find_path_with(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
    body: impl Into<KindBody>,
    off_map: bool,
    options: SearchOptions,
) -> Option<PathPlan> {
    way_and_end(ground, from, to, max_slope_deg, body, off_map, options).0
}

/// [`find_path_with`], and why its search ended
pub fn way_and_end(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
    body: impl Into<KindBody>,
    off_map: bool,
    options: SearchOptions,
) -> (Option<PathPlan>, SearchEnd) {
    let body = body.into();
    let own_body = SizedGround::new(ground, body);
    let own = map_way(&own_body, from, to, max_slope_deg, off_map, options);
    if own.end == SearchEnd::Whole
        || off_map
        || !own.map_closed_a_step
        || body.radius_m <= MOB_BODY.radius_m
    {
        return (own.way, own.end);
    }
    let plain_body = SizedGround::new(
        ground,
        KindBody {
            radius_m: MOB_BODY.radius_m,
            ..body
        },
    );
    let narrow = map_way(&plain_body, from, to, max_slope_deg, false, options);
    match narrow.end {
        SearchEnd::Whole => {
            let way = narrow.way.map(|way| PathPlan {
                narrow: true,
                ..way
            });
            (way, SearchEnd::Whole)
        }
        // no way for its own body is no proof while the plain body may have one
        end if own.end == SearchEnd::NoWay => (own.way, end),
        _ => (own.way, own.end),
    }
}

/// The search of [`find_path_with`] over the walk map of `ground` as it is (the pocket rule).
fn map_way(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
    off_map: bool,
    options: SearchOptions,
) -> Searched {
    let plain = OffMap(ground);
    let without_map = || {
        let found = search(&plain, from, to, max_slope_deg, options);
        Searched {
            way: found.way.map(|plan| PathPlan {
                off_map: true,
                ..plan
            }),
            map_closed_a_step: false,
            ..found
        }
    };
    if off_map {
        return without_map();
    }
    let found = search(ground, from, to, max_slope_deg, options);
    if found.places > POCKET_PLACES || found.end == SearchEnd::Whole {
        return found;
    }
    let out = without_map();
    let way = out.way.map(|way| out_of_the_pocket(ground, way));
    let is_cut = out.end == SearchEnd::Whole && way.as_ref().is_some_and(|way| !way.complete);
    Searched {
        way: way.or(found.way),
        end: if is_cut { SearchEnd::Pocket } else { out.end },
        ..found
    }
}

/// The way `way` found without the walk map, cut at its first place on the map past a place the
/// map closes: the mob leaves its pocket by the shortest way over closed places and searches on
/// over the map from there (`steer_along` drops a walked way that is off the map). A way that
/// never comes back onto the map stays whole.
fn out_of_the_pocket(ground: &dyn Ground, way: PathPlan) -> PathPlan {
    let mut crossed = false;
    let out = way.points.iter().position(|point| {
        let closed = ground.closed_by_walk_map(*point);
        let out = crossed && !closed;
        crossed |= closed;
        out
    });
    match out {
        Some(last) if last + 1 < way.points.len() => PathPlan {
            points: way.points[..=last].to_vec(),
            complete: false,
            ..way
        },
        _ => way,
    }
}

/// What one [`search`] found.
struct Searched {
    /// Its way: whole, partial or none.
    way: Option<PathPlan>,
    /// why it ended
    end: SearchEnd,
    /// The number of places it reached.
    places: usize,
    /// A step it tried ended in a place that only the walk map closes: a smaller body's map may
    /// hold a way where this one holds none.
    map_closed_a_step: bool,
}

/// The way of [`find_path_with`] over `ground` as it is, with `options`.
fn search(
    ground: &dyn Ground,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
    options: SearchOptions,
) -> Searched {
    // Cells of a search of tens of metres.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "cells of a search of tens of metres"
    )]
    let key_of = |at: Position| -> CellKey {
        (
            ((at.x - from.x) / CELL_M).round() as i32,
            ((at.y - from.y) / CELL_M).round() as i32,
            ((at.z - from.z) / FLOOR_BAND_M).round() as i32,
        )
    };
    // Cells of a search of tens of metres.
    #[allow(
        clippy::cast_precision_loss,
        reason = "cells of a search of tens of metres"
    )]
    let centre_of = |column: i32, row: i32, z: f32| Position {
        x: from.x + column as f32 * CELL_M,
        y: from.y + row as f32 * CELL_M,
        z,
    };
    let estimate = |at: Position| at.horizontal_distance(to);
    let goal_closed_by_map = ground.closed_by_walk_map(to);
    let mut nodes = vec![Node {
        at: from,
        cost: 0.0,
        parent: None,
    }];
    let mut best_at: HashMap<CellKey, usize> = HashMap::from([(key_of(from), 0)]);
    let mut queue = BinaryHeap::from([Queued {
        estimate: estimate(from),
        node: 0,
    }]);
    let mut nearest = 0;
    let mut expanded = 0;
    let mut map_closed_a_step = false;
    let mut end = SearchEnd::NoWay;
    // The ends of the steps from each place: about one place in five is opened again, by a
    // shorter way to it.
    let mut steps_from: HashMap<[u32; 3], [Option<Position>; NEIGHBOURS.len()]> = HashMap::new();
    while let Some(Queued { node, .. }) = queue.pop() {
        if expanded >= options.max_expanded {
            end = SearchEnd::Limit;
            break;
        }
        expanded += 1;
        let here = nodes[node];
        if estimate(here.at) < estimate(nodes[nearest].at) {
            nearest = node;
        }
        // A goal that only the walk map closes (a player beside a wall: a mob's body does not
        // fit there) is reached at the place of the map nearest to it: the mob's attacks reach
        // from there (live sim test 2026-11-24: the beach officer dropped a player who stood
        // 10 m away on such a place, the way ended 1 m short of it).
        let near_goal = here.at.horizontal_distance(to) <= GOAL_REACH_M
            && (here.at.z - to.z).abs() <= GOAL_HEIGHT_M;
        if near_goal && goal_closed_by_map {
            let way = plan(ground, &nodes, node, to, true, max_slope_deg, options);
            return Searched {
                way: Some(way),
                end: SearchEnd::Whole,
                places: nodes.len(),
                map_closed_a_step,
            };
        }
        if near_goal && let Some(end) = floor_line(ground, here.at, to, max_slope_deg) {
            nodes.push(Node {
                at: end,
                cost: here.cost + here.at.horizontal_distance(end),
                parent: Some(node),
            });
            let way = plan(
                ground,
                &nodes,
                nodes.len() - 1,
                to,
                true,
                max_slope_deg,
                options,
            );
            return Searched {
                way: Some(way),
                end: SearchEnd::Whole,
                places: nodes.len(),
                map_closed_a_step,
            };
        }
        let (column, row, _) = key_of(here.at);
        let place = [here.at.x, here.at.y, here.at.z].map(f32::to_bits);
        let ends = *steps_from.entry(place).or_insert_with(|| {
            let start = LineStart::new(ground, here.at);
            NEIGHBOURS.map(|(step_column, step_row)| {
                let cell = centre_of(column + step_column, row + step_row, here.at.z);
                let line = start.line(ground, cell, max_slope_deg);
                if cell.horizontal_distance(from) > options.radius_m {
                    if line.is_some() {
                        end = SearchEnd::Limit;
                    }
                    return None;
                }
                map_closed_a_step =
                    map_closed_a_step || (line.is_none() && ground.closed_by_walk_map(cell));
                line
            })
        });
        for end in ends.into_iter().flatten() {
            let cost = here.cost + here.at.horizontal_distance(end) + (end.z - here.at.z).abs();
            let key = key_of(end);
            if best_at
                .get(&key)
                .is_some_and(|&known| nodes[known].cost <= cost)
            {
                continue;
            }
            nodes.push(Node {
                at: end,
                cost,
                parent: Some(node),
            });
            let index = nodes.len() - 1;
            best_at.insert(key, index);
            queue.push(Queued {
                estimate: cost + estimate(end),
                node: index,
            });
        }
    }
    // A place past the radius is more than `radius - (from to goal)` from the goal: the radius
    // holds the way only when its end is further from the goal than that.
    let nearest_m = estimate(nodes[nearest].at);
    let way = (nearest_m + CELL_M < estimate(from)).then(|| PathPlan {
        held_by_radius: nearest_m + estimate(from) > options.radius_m,
        ..plan(ground, &nodes, nearest, to, false, max_slope_deg, options)
    });
    Searched {
        way,
        end,
        places: nodes.len(),
        map_closed_a_step,
    }
}

/// The way to node `last`, pulled straight where a floor line allows it (one that ends on the
/// floor of the place it skips to, with [`SearchOptions::same_floor_pulls`]).
fn plan(
    ground: &dyn Ground,
    nodes: &[Node],
    last: usize,
    goal: Position,
    complete: bool,
    max_slope_deg: Option<f32>,
    options: SearchOptions,
) -> PathPlan {
    let mut chain = Vec::new();
    let mut next = Some(last);
    while let Some(index) = next {
        chain.push(nodes[index].at);
        next = nodes[index].parent;
    }
    chain.reverse();
    let mut points = Vec::new();
    let mut at = 0;
    while at + 1 < chain.len() {
        let start = LineStart::new(ground, chain[at]);
        let furthest = (at + 2..chain.len().min(at + 1 + PULL_LOOKAHEAD))
            .rev()
            .find(|&ahead| {
                start
                    .line(ground, chain[ahead], max_slope_deg)
                    .is_some_and(|end| {
                        !options.same_floor_pulls || (end.z - chain[ahead].z).abs() <= GOAL_HEIGHT_M
                    })
            })
            .unwrap_or(at + 1);
        points.push(chain[furthest]);
        at = furthest;
    }
    PathPlan {
        goal,
        from: nodes[0].at,
        points,
        next: 0,
        complete,
        held_by_radius: false,
        off_map: false,
        narrow: false,
        leg_look: None,
    }
}

/// The name of a thread of a [`PathPool`].
const PATH_THREAD_NAME: &str = "path-search";
/// The cores a [`PathPool`] leaves to the tick and to the network tasks, and the most threads it
/// takes (our engineering limits). Measured on the game VM 2026-11-28: a pool of 8 threads on 8
/// cores took 91 % of the sim's CPU time, and the tick, which needs less than one core, ran late
/// 807 times in 28 minutes.
const SPARE_CORES: usize = 2;
const MAX_POOL_THREADS: usize = 4;
/// Metric: way searches off the tick, by result.
pub const METRIC_PATH_SEARCHES: &str = "sim_path_searches_total";
/// Metric: the time the way searches off the tick took, in microseconds.
pub const METRIC_PATH_SEARCH_MICROS: &str = "sim_path_search_microseconds_total";
const RESULT_LABEL: &str = "result";
/// The search found a whole way; a part of a way; none; its ask was too old to search.
const RESULT_FOUND: &str = "found";
const RESULT_PART: &str = "part";
const RESULT_NONE: &str = "none";
const RESULT_STALE: &str = "stale";

/// The threads of the [`PathPool`] of each of `worlds` sim worlds on a machine whose ticks may use
/// `cores` threads: all but [`SPARE_CORES`] and at most [`MAX_POOL_THREADS`], shared between the
/// worlds, and at least one for each.
pub fn pool_threads(cores: usize, worlds: usize) -> usize {
    (cores.saturating_sub(SPARE_CORES).min(MAX_POOL_THREADS) / worlds.max(1)).max(1)
}

/// A way search a mob asked off the tick.
#[derive(Debug, Clone, Copy)]
struct PathJob {
    mob: u64,
    id: u64,
    from: Position,
    to: Position,
    max_slope_deg: Option<f32>,
    /// The body of the mob's kind ([`SizedGround`]).
    body: KindBody,
    off_map: bool,
    asked: Instant,
}

/// The answer to ask `id` of mob `mob`: the way [`find_path_with`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct PathAnswer {
    /// The mob's entity.
    pub mob: u64,
    /// The ask ([`PathPool::ask`]).
    pub id: u64,
    /// The way.
    pub plan: Option<PathPlan>,
    /// why the search ended
    pub end: SearchEnd,
}

/// What the threads of a [`PathPool`] did since it began. The caller that takes the answers puts
/// it on its own metrics page.
#[derive(Debug, Default)]
struct PathCounts {
    found: AtomicU64,
    part: AtomicU64,
    none: AtomicU64,
    stale: AtomicU64,
    micros: AtomicU64,
}

impl PathCounts {
    fn publish(&self) {
        for (result, count) in [
            (RESULT_FOUND, &self.found),
            (RESULT_PART, &self.part),
            (RESULT_NONE, &self.none),
            (RESULT_STALE, &self.stale),
        ] {
            metrics::counter!(METRIC_PATH_SEARCHES, RESULT_LABEL => result)
                .absolute(count.load(atomic::Ordering::Relaxed));
        }
        metrics::counter!(METRIC_PATH_SEARCH_MICROS)
            .absolute(self.micros.load(atomic::Ordering::Relaxed));
    }
}

/// Way searches off the tick, on threads of their own over the mobs' ground. A search that finds
/// no way walks all its [`MAX_EXPANDED`] cells; on the tick, one such search held every mob of
/// the sim up to 325 ms (open world, load run of 110 players, 2026-11-15). An ask older than the
/// pool's life is dropped unsearched: its mob gave it up and asks again. A pool searches with
/// its [`SearchOptions`] ([`MOB_SEARCH`] for the mobs, [`Self::new`]).
pub struct PathPool {
    jobs: mpsc::Sender<PathJob>,
    answers: Mutex<mpsc::Receiver<PathAnswer>>,
    next_id: AtomicU64,
    counts: Arc<PathCounts>,
}

impl PathPool {
    /// A pool of `threads` threads (at least one) over `ground`, its asks living `life`, that
    /// searches as [`find_path`] does ([`MOB_SEARCH`]).
    ///
    /// # Errors
    ///
    /// The system refused a thread.
    pub fn new(
        ground: Arc<dyn Ground + Send + Sync>,
        threads: usize,
        life: Duration,
    ) -> std::io::Result<Self> {
        Self::with_options(ground, threads, life, MOB_SEARCH)
    }

    /// [`Self::new`] with searches of `options` ([`find_path_with`]).
    ///
    /// # Errors
    ///
    /// The system refused a thread.
    pub fn with_options(
        ground: Arc<dyn Ground + Send + Sync>,
        threads: usize,
        life: Duration,
        options: SearchOptions,
    ) -> std::io::Result<Self> {
        let (jobs, queue) = mpsc::channel();
        let (done, answers) = mpsc::channel();
        let queue = Arc::new(Mutex::new(queue));
        let counts = Arc::new(PathCounts::default());
        for _ in 0..threads.max(1) {
            let (queue, done, ground) = (Arc::clone(&queue), done.clone(), Arc::clone(&ground));
            let counts = Arc::clone(&counts);
            std::thread::Builder::new()
                .name(PATH_THREAD_NAME.to_owned())
                .spawn(move || search_jobs(&queue, (&done, &counts), &*ground, life, options))?;
        }
        Ok(Self {
            jobs,
            answers: Mutex::new(answers),
            next_id: AtomicU64::new(0),
            counts,
        })
    }

    /// Asks the way of mob `mob` from `from` to `to` for its slope limit `max_slope_deg` on the
    /// ground of the body `body` of its kind, without the walk map when `off_map`
    /// ([`find_path_with`]);
    /// the ask's id, which its answer carries ([`Self::answers`]).
    pub fn ask(
        &self,
        mob: u64,
        from: Position,
        to: Position,
        max_slope_deg: Option<f32>,
        body: impl Into<KindBody>,
        off_map: bool,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, atomic::Ordering::Relaxed);
        let job = PathJob {
            mob,
            id,
            from,
            to,
            max_slope_deg,
            body: body.into(),
            off_map,
            asked: Instant::now(),
        };
        if self.jobs.send(job).is_err() {
            // Every thread ended (a search panicked): the mob gets no answer and asks again.
            tracing::warn!(mob, "no path search thread is left");
        }
        id
    }

    /// The answers that came in since the last call.
    pub fn answers(&self) -> Vec<PathAnswer> {
        self.answers_within(Duration::ZERO)
    }

    /// The answers that came in since the last call, waiting up to `wait` for the first when
    /// none came yet.
    pub fn answers_within(&self, wait: Duration) -> Vec<PathAnswer> {
        self.counts.publish();
        self.answers
            .lock()
            .map(|answers| {
                answers
                    .recv_timeout(wait)
                    .into_iter()
                    .chain(answers.try_iter())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A thread of a [`PathPool`]: it searches the asks of `queue` over `ground` with `options`,
/// counts them and sends their answers to `done`, until the pool is gone.
fn search_jobs(
    queue: &Mutex<mpsc::Receiver<PathJob>>,
    (done, counts): (&mpsc::Sender<PathAnswer>, &PathCounts),
    ground: &dyn Ground,
    life: Duration,
    options: SearchOptions,
) {
    loop {
        let job = match queue.lock() {
            Ok(queue) => queue.recv(),
            Err(_) => return,
        };
        let Ok(job) = job else {
            return;
        };
        if job.asked.elapsed() > life {
            counts.stale.fetch_add(1, atomic::Ordering::Relaxed);
            continue;
        }
        let started = Instant::now();
        let (plan, end) = way_and_end(
            ground,
            job.from,
            job.to,
            job.max_slope_deg,
            job.body,
            job.off_map,
            options,
        );
        let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let (result, count) = match &plan {
            Some(plan) if plan.complete => (RESULT_FOUND, &counts.found),
            Some(_) => (RESULT_PART, &counts.part),
            None => (RESULT_NONE, &counts.none),
        };
        count.fetch_add(1, atomic::Ordering::Relaxed);
        counts.micros.fetch_add(micros, atomic::Ordering::Relaxed);
        if result != RESULT_FOUND {
            // Why it found no whole way, for the log of a play.
            let own_body = SizedGround::new(ground, job.body);
            let closed = |at| (own_body.no_stand(at), own_body.closed_by_walk_map(at));
            tracing::debug!(
                mob = job.mob,
                result,
                micros,
                from = ?job.from,
                to = ?job.to,
                off_map = job.off_map,
                from_closed_and_by_map = ?closed(job.from),
                to_closed_and_by_map = ?closed(job.to),
                to_floor = ground.floor_at(job.to.x, job.to.y, job.to.z),
                "way search found no whole way"
            );
        }
        let answer = PathAnswer {
            mob: job.mob,
            id: job.id,
            plan,
            end,
        };
        if done.send(answer).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUND_Z: f32 = 10.0;

    fn at(x: f32, y: f32) -> Position {
        Position { x, y, z: GROUND_Z }
    }

    /// The slope limits of the slices: most mobs 70, the sirens 110, a flower on the ceiling 180.
    #[test]
    fn a_slope_limit_past_upright_is_no_limit() {
        for slope in [70.0, 110.0, 180.0] {
            let end = floor_line(&Walls(Vec::new()), at(0.0, 0.0), at(5.0, 0.0), Some(slope));
            assert_eq!(end, Some(at(5.0, 0.0)), "{slope}");
        }
    }

    /// Flat ground with walls: a mob may not stand inside any of `walls` (x and y ranges).
    struct Walls(Vec<([f32; 2], [f32; 2])>);

    impl Ground for Walls {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn no_stand(&self, feet: Position) -> bool {
            self.0
                .iter()
                .any(|(x, y)| (x[0]..=x[1]).contains(&feet.x) && (y[0]..=y[1]).contains(&feet.y))
        }
    }

    #[test]
    fn a_pool_leaves_cores_to_the_tick_and_takes_few_threads() {
        assert_eq!(pool_threads(1, 1), 1, "at least one thread");
        assert_eq!(pool_threads(SPARE_CORES, 1), 1);
        assert_eq!(pool_threads(SPARE_CORES + 3, 1), 3);
        assert_eq!(
            pool_threads(8, 1),
            MAX_POOL_THREADS,
            "the game VM's 8 cores"
        );
        assert_eq!(pool_threads(64, 1), MAX_POOL_THREADS);
        assert_eq!(
            pool_threads(64, 2),
            MAX_POOL_THREADS / 2,
            "two layers share"
        );
        assert_eq!(pool_threads(64, 9), 1, "a layer always has one");
    }

    /// Flat ground with a round pond of deep water around the origin, which the level closes.
    struct Pond;

    impl Pond {
        const RADIUS_M: f32 = 3.0;
    }

    impl Ground for Pond {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn no_stand(&self, feet: Position) -> bool {
            feet.horizontal_distance(at(0.0, 0.0)) < Self::RADIUS_M
        }
    }

    /// Play of 2026-12-26: a mob in water 1.51 m deep, or in a rock, failed each move.
    #[test]
    fn a_mob_in_a_place_that_the_level_closes_walks_out_and_not_in_again() {
        let out = floor_line(&Pond, at(0.0, 0.0), at(5.0, 0.0), None);
        assert_eq!(out, Some(at(5.0, 0.0)));
        let way = find_path(
            &Pond,
            at(0.0, 0.0),
            at(10.0, 4.0),
            None,
            MOB_BODY.radius_m,
            false,
        )
        .expect("a way out");
        assert!(way.complete, "{way:?}");
        assert_eq!(floor_line(&Pond, at(5.0, 0.0), at(0.0, 0.0), None), None);
        assert_eq!(
            floor_line(&Pond, at(-2.0, 0.0), at(-8.0, 0.0), None),
            Some(at(-8.0, 0.0))
        );
    }

    /// Flat ground with a closed rock from x 0 to [`Rock::EAST_M`], and a thin wall at
    /// [`Rock::WALL_M`]; its faces are walls from both sides.
    struct Rock;

    impl Rock {
        const EAST_M: f32 = 2.2;
        const WALL_M: f32 = -4.2;

        fn meets(from: Position, to: Position, face: f32) -> bool {
            (from.x < face) != (to.x < face)
        }
    }

    impl Ground for Rock {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn blocked(&self, from: Position, to: Position) -> bool {
            [0.0, Self::EAST_M, Self::WALL_M]
                .iter()
                .any(|face| Self::meets(from, to, *face))
        }

        fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
            let west = if to.x > from.x { -1.0 } else { 1.0 };
            let enters = |face: f32| Self::meets(from, to, face) && !self.inside_solid(from);
            [0.0, Self::EAST_M, Self::WALL_M]
                .iter()
                .any(|face| enters(*face))
                .then_some([west, 0.0])
        }

        fn inside_solid(&self, at: Position) -> bool {
            (0.0..Self::EAST_M).contains(&at.x)
        }

        fn no_stand(&self, feet: Position) -> bool {
            self.inside_solid(feet)
        }
    }

    #[test]
    fn a_mob_inside_a_rock_walks_out_through_its_face_and_through_no_other_wall() {
        assert_eq!(
            floor_line(&Rock, at(1.0, 0.0), at(5.0, 0.0), None),
            Some(at(5.0, 0.0))
        );
        assert_eq!(floor_line(&Rock, at(5.0, 0.0), at(1.0, 0.0), None), None);
        assert_eq!(
            floor_line(&Rock, at(1.0, 0.0), at(-3.0, 0.0), None),
            Some(at(-3.0, 0.0))
        );
        assert_eq!(
            floor_line(&Rock, at(1.0, 0.0), at(-6.0, 0.0), None),
            None,
            "the thin wall"
        );
    }

    /// Flat ground with a rock plate over it from x 0 to [`Overhang::EAST_M`], too low for a body.
    struct Overhang;

    impl Overhang {
        const EAST_M: f32 = 3.0;
        const OVER_M: f32 = 1.1;
    }

    impl Ground for Overhang {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn floor_at(&self, x: f32, _: f32, z: f32) -> Option<f32> {
            let plate = GROUND_Z + Self::OVER_M;
            let under_plate =
                (0.0..=Self::EAST_M).contains(&x) && plate <= z + FLOOR_SEARCH_ABOVE_M;
            Some(if under_plate { plate } else { GROUND_Z })
        }
    }

    /// Play of 2026-12-26: 559 failed moves of one mob under the edge of a rock.
    #[test]
    fn a_mob_under_a_low_overhang_walks_out_on_the_floor_under_it() {
        assert_eq!(
            floor_line(&Overhang, at(1.0, 0.0), at(6.0, 0.0), None),
            Some(at(6.0, 0.0))
        );
        assert_eq!(
            floor_line(&Overhang, at(6.0, 0.0), at(1.0, 0.0), None),
            None,
            "and not in under it"
        );
        let on_top = Position {
            z: GROUND_Z + Overhang::OVER_M,
            ..at(1.0, 0.0)
        };
        let along = floor_line(&Overhang, on_top, at(2.5, 0.0), None).expect("the plate");
        assert!((along.z - on_top.z).abs() < 1e-4, "on the plate: {along:?}");
    }

    /// Ground that goes up by `per_m` for each metre east, from an edge of `edge_m` at x 0 on.
    struct Edge {
        edge_m: f32,
        per_m: f32,
    }

    impl Ground for Edge {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(if x < 0.0 {
                GROUND_Z
            } else {
                GROUND_Z + self.edge_m + self.per_m * x
            })
        }
    }

    #[test]
    fn a_step_of_a_tick_goes_over_the_edges_that_a_search_goes_over() {
        /// The `m_maxSlope` of 1,279 of 1,296 mob kinds, degrees.
        const MAX_SLOPE_DEG: f32 = 70.0;
        /// The step of a walk in one tick, m.
        const TICK_STEP_M: f32 = 0.07;
        const CLIFF_PER_M: f32 = 4.0;
        let goes = |edge_m: f32, per_m: f32, x: f32| {
            let ground = Edge { edge_m, per_m };
            [TICK_STEP_M, FLOOR_STEP_M].map(|length| {
                let place = |x: f32| Position {
                    z: ground.height_at(x, 0.0).unwrap_or(GROUND_Z),
                    ..at(x, 0.0)
                };
                let (from, to) = (place(x - length * HALF), place(x + length * HALF));
                floor_line(&ground, from, to, Some(MAX_SLOPE_DEG)).is_some()
            })
        };
        // the planks of the beach sailor
        assert_eq!(goes(-0.76, 0.0, 0.0), [true; 2]);
        assert_eq!(goes(0.5, 0.0, 0.0), [true; 2]);
        assert_eq!(goes(0.7, 0.0, 0.0), [false; 2], "too high to step up");
        assert_eq!(goes(-1.5, 0.0, 0.0), [false; 2], "too low to step down");
        assert_eq!(goes(0.0, CLIFF_PER_M, 1.0), [false; 2], "up a cliff");
        assert_eq!(goes(0.0, -CLIFF_PER_M, 1.0), [false; 2], "down a cliff");
    }

    /// A cave with a flat floor whose earth roof comes down to the east.
    struct Cave;

    impl Cave {
        /// The roof over the floor at x 0, m; it is 1 m lower for each metre east.
        const ROOF_M: f32 = 3.0;
    }

    impl Ground for Cave {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z + Self::ROOF_M - x)
        }

        fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
            self.height_at(x, y).map(|earth| {
                if earth <= z + FLOOR_SEARCH_ABOVE_M {
                    earth.max(GROUND_Z)
                } else {
                    GROUND_Z
                }
            })
        }
    }

    #[test]
    fn a_body_stops_before_the_wall_of_a_cave_and_comes_back_from_it() {
        // the roof is 1.1 m over the floor at the wall, as at the cave of the night run
        let (middle, wall) = (at(1.0, 0.0), at(1.9, 0.0));
        assert_eq!(floor_line(&Cave, middle, wall, None), None);
        assert_eq!(floor_line(&Cave, wall, middle, None), Some(middle));
        assert!(floor_line(&Cave, middle, at(1.6, 0.0), None).is_some());
    }

    #[test]
    fn a_look_over_a_leg_dies_with_the_leg_and_with_a_push() {
        let way = PathPlan {
            points: vec![at(3.0, 0.0), at(3.0, 3.0)],
            complete: true,
            ..PathPlan::standing(at(0.0, 0.0), at(3.0, 3.0))
        };
        for free in [true, false] {
            let mut walked = way.clone();
            let stood = at(1.0, 0.0);
            let mut leg = walked.leg(at(0.0, 0.0)).expect("a leg");
            assert_eq!(leg.free, None, "no look yet");
            leg.free = Some(free);
            walked.keep_look(leg, stood);
            let kept = |way: &PathPlan, at| way.leg(at).expect("a leg").free;
            assert_eq!(kept(&walked, stood), Some(free), "the next step");
            assert_eq!(kept(&walked, at(1.0, 0.2)), None, "a push");
            assert_eq!(kept(&way, stood), None, "a new way");
            walked.advance();
            assert_eq!(kept(&walked, stood), None, "the next leg");
            walked.keep_look(leg, stood);
            assert_eq!(kept(&walked, stood), None, "a look over the leg before");
        }
    }

    /// Two walls across the straight way, with gaps at opposite ends: no one turn passes.
    fn two_walls() -> Walls {
        Walls(vec![
            ([4.0, 5.0], [-20.0, 6.0]),
            ([9.0, 10.0], [-6.0, 20.0]),
        ])
    }

    /// Flat ground whose walk map closes a ring around the origin, the middle open.
    struct MapRing {
        to_m: f32,
    }

    impl MapRing {
        const FROM_M: f32 = 1.0;
        const NARROW: Self = Self { to_m: 3.0 };

        fn closed(&self, feet: Position) -> bool {
            (Self::FROM_M..=self.to_m).contains(&feet.horizontal_distance(at(0.0, 0.0)))
        }
    }

    impl Ground for MapRing {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn no_stand(&self, feet: Position) -> bool {
            self.closed(feet)
        }

        fn closed_by_walk_map(&self, feet: Position) -> bool {
            self.closed(feet)
        }
    }

    #[test]
    fn a_search_from_a_pocket_of_the_walk_map_gives_the_way_without_the_map() {
        let plan = find_path(
            &MapRing::NARROW,
            at(0.0, 0.0),
            at(10.0, 0.0),
            None,
            MOB_BODY.radius_m,
            false,
        )
        .expect("a way");
        assert!(plan.complete && plan.off_map, "{plan:?}");
        // A wall of solids is no pocket of the map: the search stays on the map.
        let around = find_path(
            &two_walls(),
            at(0.0, 0.0),
            at(14.0, 0.0),
            None,
            MOB_BODY.radius_m,
            false,
        )
        .expect("a way around");
        assert!(!around.off_map);
    }

    /// A body of the plain radius passes the gap of [`Gap`]; a body of this radius does not.
    const WIDE_RADIUS_M: f32 = 0.75;

    /// Flat ground with a wall of solids across the way (x within [`Gap::WALL_X_M`]) that has a
    /// gap of y within [`Gap::HALF_GAP_M`] of 0; the walk map of a body closes the places within
    /// its radius of the wall.
    struct Gap;

    impl Gap {
        const WALL_X_M: [f32; 2] = [4.0, 5.0];
        const HALF_GAP_M: f32 = 0.4;

        /// How far `feet` is from the wall, m (0 inside it).
        fn from_wall_m(feet: Position) -> f32 {
            let off_x = (Self::WALL_X_M[0] - feet.x)
                .max(feet.x - Self::WALL_X_M[1])
                .max(0.0);
            let off_y = (Self::HALF_GAP_M - feet.y.abs()).max(0.0);
            off_x.hypot(off_y)
        }
    }

    impl Ground for Gap {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn no_stand(&self, feet: Position) -> bool {
            self.no_stand_sized(feet, MOB_BODY.radius_m)
        }

        fn closed_by_walk_map(&self, feet: Position) -> bool {
            self.closed_by_walk_map_sized(feet, MOB_BODY.radius_m)
        }

        fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
            Self::from_wall_m(feet) <= radius_m
        }

        fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
            let from_wall_m = Self::from_wall_m(feet);
            from_wall_m > 0.0 && from_wall_m <= radius_m
        }
    }

    #[test]
    fn a_wide_body_with_no_whole_way_walks_the_plain_body_s_way() {
        let (from, to) = (at(0.0, 0.0), at(10.0, 0.0));
        let narrow = find_path(&Gap, from, to, None, WIDE_RADIUS_M, false).expect("a way");
        assert!(
            narrow.complete && narrow.narrow && !narrow.off_map,
            "{narrow:?}"
        );
        assert!(walk_is_free(
            &SizedGround::new(&Gap, MOB_BODY.radius_m),
            from,
            &narrow
        ));
        assert!(
            !walk_is_free(&SizedGround::new(&Gap, WIDE_RADIUS_M), from, &narrow),
            "the wide body's own map closes the gap"
        );
        let plain = find_path(&Gap, from, to, None, MOB_BODY.radius_m, false).expect("a way");
        assert!(plain.complete && !plain.narrow, "{plain:?}");
    }

    #[test]
    fn a_way_goes_through_deep_water_for_a_kind_that_swims() {
        const SHORE_M: f32 = 4.0;
        const DEEP_M: f32 = 5.0;
        /// flat ground under a lake east of [`SHORE_M`]
        struct Lake;
        impl Ground for Lake {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(GROUND_Z)
            }

            fn water_surface(&self, x: f32, _: f32, _: f32) -> Option<f32> {
                (x > SHORE_M).then_some(GROUND_Z + DEEP_M)
            }
        }
        let (dry, wet) = (at(0.0, 0.0), at(10.0, 0.0));
        let pool = PathPool::new(Arc::new(Lake), 1, ANSWER_WAIT).expect("a pool");
        let way = |from, to, swims| {
            let body = KindBody {
                swims,
                ..MOB_BODY.radius_m.into()
            };
            let way = find_path(&Lake, from, to, None, body, false);
            pool.ask(1, from, to, None, body, false);
            assert_eq!(answers_of(&pool, 1)[0].plan, way, "the same off the tick");
            way.expect("a way")
        };
        assert!(way(dry, wet, true).complete, "into the lake");
        assert!(way(wet, dry, true).complete, "and back");
        let stops = way(dry, wet, false);
        let end = stops.points.last().expect("points");
        assert!(!stops.complete && end.x <= SHORE_M, "at the shore: {end:?}");
        assert!(
            way(wet, dry, false).complete,
            "a walker in deep water leaves it"
        );
    }

    fn walk_is_free(ground: &dyn Ground, from: Position, plan: &PathPlan) -> bool {
        let mut last = from;
        plan.points.iter().all(|point| {
            let free = floor_line(ground, last, *point, None).is_some();
            last = *point;
            free
        })
    }

    #[test]
    fn a_way_goes_around_two_walls_that_no_one_turn_passes() {
        let ground = two_walls();
        let (from, to) = (at(0.0, 0.0), at(14.0, 0.0));
        assert!(
            floor_line(&ground, from, to, None).is_none(),
            "the straight way is closed"
        );
        let plan = find_path(&ground, from, to, None, MOB_BODY.radius_m, false).expect("a way");
        assert!(plan.complete);
        let end = *plan.points.last().expect("points");
        assert!(end.horizontal_distance(to) < 0.1, "{end:?}");
        assert!(walk_is_free(&ground, from, &plan));
        assert!(
            plan.points.len() < 12,
            "pulled straight: {}",
            plan.points.len()
        );
    }

    #[test]
    fn a_closed_goal_gives_the_way_to_the_place_nearest_it() {
        // A box of walls around the goal; its west wall is the nearest to the goal.
        let ground = Walls(vec![
            ([18.0, 19.0], [-6.0, 6.0]),
            ([25.0, 26.0], [-6.0, 6.0]),
            ([18.0, 26.0], [5.0, 6.0]),
            ([18.0, 26.0], [-6.0, -5.0]),
        ]);
        let (from, to) = (at(0.0, 0.0), at(22.0, 0.0));
        let plan =
            find_path(&ground, from, to, None, MOB_BODY.radius_m, false).expect("a partial way");
        assert!(!plan.complete);
        let end = *plan.points.last().expect("points");
        assert!(end.x < 18.0 && end.x > 15.5, "stands at the wall: {end:?}");
        assert!(walk_is_free(&ground, from, &plan));
    }

    #[test]
    fn a_search_says_why_it_ended() {
        const FAR_M: f32 = 400.0;
        let end = |ground: &dyn Ground, goal_m: f32| {
            let (way, end) = way_and_end(
                ground,
                at(0.0, 0.0),
                at(goal_m, 0.0),
                None,
                MOB_BODY.radius_m,
                false,
                MOB_SEARCH,
            );
            let is_whole = way.is_some_and(|way| way.complete);
            assert_eq!(is_whole, end == SearchEnd::Whole);
            end
        };
        assert_eq!(end(&two_walls(), 14.0), SearchEnd::Whole);
        // three walls and `last` around the origin
        let room = |last: ([f32; 2], [f32; 2])| {
            Walls(vec![
                ([-FAR_M, FAR_M], [2.5, FAR_M]),
                ([-FAR_M, FAR_M], [-FAR_M, -2.5]),
                ([-FAR_M, -2.5], [-FAR_M, FAR_M]),
                last,
            ])
        };
        let closed = room(([5.0, 6.0], [-FAR_M, FAR_M]));
        assert_eq!(end(&closed, 14.0), SearchEnd::NoWay);
        let past_the_radius_m = SEARCH_RADIUS_M + 12.0;
        let hall = room(([FAR_M, FAR_M], [-FAR_M, FAR_M]));
        assert_eq!(end(&hall, past_the_radius_m), SearchEnd::Limit, "radius");
        let wall = Walls(vec![([5.0, 6.0], [-FAR_M, FAR_M])]);
        assert_eq!(end(&wall, 14.0), SearchEnd::Limit, "cells");
        let pocket = MapRing { to_m: 14.0 };
        assert_eq!(end(&pocket, 30.0), SearchEnd::Pocket);
    }

    #[test]
    fn a_partial_way_ends_at_the_nearest_place_unless_the_search_radius_holds_it() {
        /// A goal this far past the search's radius, m.
        const PAST_RADIUS_M: f32 = 12.0;
        let walked = |mut plan: PathPlan| {
            while plan.next_point().is_some() {
                plan.advance();
            }
            plan
        };
        // A box of walls around the goal: the way ends at the place nearest it.
        let boxed = Walls(vec![
            ([18.0, 19.0], [-6.0, 6.0]),
            ([25.0, 26.0], [-6.0, 6.0]),
            ([18.0, 26.0], [5.0, 6.0]),
            ([18.0, 26.0], [-6.0, -5.0]),
        ]);
        let plan = find_path(
            &boxed,
            at(0.0, 0.0),
            at(22.0, 0.0),
            None,
            MOB_BODY.radius_m,
            false,
        )
        .expect("a partial way");
        assert!(!plan.complete && !plan.held_by_radius);
        assert!(!plan.walked_to_nearest(), "not walked yet");
        assert!(walked(plan).walked_to_nearest());
        // A goal past the radius on open ground: the radius holds the way short of it.
        let far = find_path(
            &Walls(Vec::new()),
            at(0.0, 0.0),
            at(SEARCH_RADIUS_M + PAST_RADIUS_M, 0.0),
            None,
            MOB_BODY.radius_m,
            false,
        )
        .expect("a partial way");
        assert!(!far.complete && far.held_by_radius);
        assert!(!walked(far).walked_to_nearest());
        // A whole way ends at its goal, not short of it.
        let whole = find_path(
            &two_walls(),
            at(0.0, 0.0),
            at(14.0, 0.0),
            None,
            MOB_BODY.radius_m,
            false,
        )
        .expect("a way");
        assert!(whole.complete && !whole.held_by_radius);
        assert!(!walked(whole).walked_to_nearest());
    }

    #[test]
    fn no_step_nearer_gives_no_way_and_a_walked_way_ends() {
        let ground = Walls(vec![([-2.0, 2.0], [-2.0, 2.0])]);
        // The mob stands in a closed place it may walk out of: the goal is behind it.
        let shut = Walls(vec![([0.5, 100.0], [-100.0, 100.0])]);
        assert!(
            find_path(
                &shut,
                at(0.0, 0.0),
                at(10.0, 0.0),
                None,
                MOB_BODY.radius_m,
                false
            )
            .is_none()
        );
        let mut plan = find_path(
            &ground,
            at(-6.0, 0.0),
            at(6.0, 0.0),
            None,
            MOB_BODY.radius_m,
            false,
        )
        .expect("a way");
        while plan.next_point().is_some() {
            plan.advance();
        }
        assert!(plan.walked());
    }

    /// How long a test waits for the answers of a pool, at most.
    const ANSWER_WAIT: Duration = Duration::from_secs(10);
    /// How often a test looks for the answers of a pool.
    const ANSWER_POLL: Duration = Duration::from_millis(5);

    /// The first `count` answers of `pool`, waited for up to [`ANSWER_WAIT`].
    fn answers_of(pool: &PathPool, count: usize) -> Vec<PathAnswer> {
        let until = Instant::now() + ANSWER_WAIT;
        let mut answers = Vec::new();
        while answers.len() < count && Instant::now() < until {
            answers.extend(pool.answers());
            std::thread::sleep(ANSWER_POLL);
        }
        answers
    }

    #[test]
    fn a_pool_gives_each_ask_the_way_of_a_search_on_the_tick() {
        const MOB: u64 = 9;
        const THREADS: usize = 2;
        let pool = PathPool::new(Arc::new(two_walls()), THREADS, ANSWER_WAIT).expect("a pool");
        let asks = [(at(0.0, 0.0), at(14.0, 0.0)), (at(-6.0, 0.0), at(6.0, 0.0))];
        let ids: Vec<u64> = asks
            .iter()
            .map(|&(from, to)| pool.ask(MOB, from, to, None, MOB_BODY.radius_m, false))
            .collect();
        let mut answers = answers_of(&pool, asks.len());
        answers.sort_by_key(|answer| answer.id);
        assert_eq!(answers.len(), asks.len(), "every ask is answered");
        for ((answer, id), (from, to)) in answers.iter().zip(ids).zip(asks) {
            assert_eq!((answer.mob, answer.id), (MOB, id));
            assert_eq!(
                answer.plan,
                find_path(&two_walls(), from, to, None, MOB_BODY.radius_m, false)
            );
        }
    }

    /// Ground with a deck [`Deck::RISE_M`] over it (x and y within [`Deck::SIDE_M`] of the
    /// origin): a body on the deck stands on it, one under it on the ground.
    struct Deck;

    impl Deck {
        const RISE_M: f32 = 2.5;
        const SIDE_M: f32 = 6.0;
        /// How far over its feet a body finds a floor (the level ground's search, Inferred for
        /// the test).
        const SEARCH_ABOVE_M: f32 = 1.3;
    }

    impl Ground for Deck {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_Z)
        }

        fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
            let deck = GROUND_Z + Deck::RISE_M;
            let over = x.abs() <= Deck::SIDE_M && y.abs() <= Deck::SIDE_M;
            Some(if over && deck <= z + Deck::SEARCH_ABOVE_M {
                deck
            } else {
                GROUND_Z
            })
        }
    }

    /// The options of a search whose way is pulled straight on its own floors.
    const SAME_FLOOR: SearchOptions = SearchOptions {
        same_floor_pulls: true,
        ..MOB_SEARCH
    };

    #[test]
    fn a_same_floor_way_reaches_each_place_on_its_floor() {
        let from = Position {
            z: GROUND_Z + Deck::RISE_M,
            ..at(1.0, 1.0)
        };
        let to = at(3.0, 3.0);
        let plan = find_path_with(&Deck, from, to, None, MOB_BODY.radius_m, false, SAME_FLOOR)
            .expect("a way");
        assert!(plan.complete, "{plan:?}");
        let mut last = from;
        for point in &plan.points {
            let end = floor_line(&Deck, last, *point, None).expect("a free leg");
            assert!(
                (end.z - point.z).abs() <= GOAL_HEIGHT_M,
                "the leg from {last:?} ends at {end:?}, on another floor than {point:?}"
            );
            last = *point;
        }
    }

    #[test]
    fn a_pool_with_options_answers_as_its_search() {
        let pool =
            PathPool::with_options(Arc::new(Deck), 1, ANSWER_WAIT, SAME_FLOOR).expect("a pool");
        let from = Position {
            z: GROUND_Z + Deck::RISE_M,
            ..at(1.0, 1.0)
        };
        let to = at(3.0, 3.0);
        let id = pool.ask(1, from, to, None, MOB_BODY.radius_m, false);
        let answers = answers_of(&pool, 1);
        assert_eq!(answers.len(), 1, "the ask is answered");
        assert_eq!(answers[0].id, id);
        assert_eq!(
            answers[0].plan,
            find_path_with(&Deck, from, to, None, MOB_BODY.radius_m, false, SAME_FLOOR)
        );
    }

    #[test]
    fn a_pool_drops_an_ask_older_than_its_life() {
        let pool = PathPool::new(Arc::new(two_walls()), 1, Duration::ZERO).expect("a pool");
        pool.ask(
            1,
            at(0.0, 0.0),
            at(14.0, 0.0),
            None,
            MOB_BODY.radius_m,
            false,
        );
        std::thread::sleep(ANSWER_POLL * 20);
        assert_eq!(pool.answers(), Vec::new(), "no answer to an old ask");
    }
}
