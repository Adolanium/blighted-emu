// SPDX-License-Identifier: AGPL-3.0-or-later
//! The narrow openings of a way map ([`WayGap`]): a door that lies between the middles of the
//! cells, so that no straight step passes it (Observed: a retail player walks into the inn of
//! Monarch's Bluffs over (7378.8, 3736.5), between two cells of 2 m,
//! `Playthrough_Part_01-a6df1502f0c723ae` at 1792338995050 ms).
//!
//! A step that is no straight walk, to a floor that no short walk joins, is looked at again on a
//! grid of a quarter cell.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

use nw_formats::way_map::{AUTO_STEP_UP_M, Cell, FloorRef, STEPS, WayGap, WayMap, cells_of};
use nw_world::collision_index::FLOOR_SEARCH_ABOVE_M;

use crate::way_map::{Land, MAX_DROP_M, on_threads, stands, swim_floor, walks};

/// The parts of a cell's side in the fine grid.
const PARTS: i32 = 4;
/// The fine grid goes this many parts over the two cells.
const MARGIN: i32 = PARTS / 2;
/// Two floors that a walk joins within this many cells need no gap.
const JOINED_CELLS: i32 = 3;
/// A way through a gap is at most this many times longer than the straight one.
const MAX_ROUND: f32 = 2.5;
/// The highest edge in a gap, m: the body goes up a higher one with a step-up alone, and that
/// needs a run (the client's player script starts it for an edge of 0.4 m and more).
const MAX_EDGE_M: f32 = 0.4;
/// The most a gap rises and falls per metre in all (Inferred: a door has a sill or some stairs, as
/// the inn's 1.3 m on 3 m; live 2026-12-24: a bot got stuck on rubble that rises 1.9 m on 2.8 m).
const MAX_ROUGH_PER_M: f32 = 0.5;
/// The parts of a millimetre in the order of the search: whole numbers have a total order.
const MM_PER_M: f32 = 1_000.0;

/// A node of the fine grid: parts of a cell east and north of the middle of the first cell.
type Node = [i32; 2];

/// The gaps of `map` over `land`, by the floor they start at.
pub(crate) fn gaps_of(land: &(impl Land + Sync), map: &WayMap) -> BTreeMap<FloorRef, Vec<WayGap>> {
    let keys: Vec<[u16; 2]> = map.chunks().collect();
    on_threads(&keys, |key| {
        cells_of(key)
            .flat_map(|cell| (0..map.floors(cell).len()).map(move |floor| (cell, floor)))
            .filter_map(|(cell, floor)| {
                let from = FloorRef {
                    cell,
                    floor: u8::try_from(floor).ok()?,
                };
                let gaps = gaps_from(land, map, from);
                (!gaps.is_empty()).then_some((from, gaps))
            })
            .collect::<Vec<_>>()
    })
    .into_iter()
    .flat_map(|(_, gaps)| gaps)
    .collect()
}

/// The gaps from the floor `from`.
fn gaps_from(land: &impl Land, map: &WayMap, from: FloorRef) -> Vec<WayGap> {
    let targets: Vec<FloorRef> = (0..STEPS.len())
        .filter(|step| map.next(from, *step).is_none())
        .filter_map(|step| target(map, from, STEPS[step]))
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let joined = joined_to(map, from);
    targets
        .into_iter()
        .filter(|to| !joined.contains(to))
        .filter_map(|to| {
            Some(WayGap {
                to,
                through: through(land, map, from, to)?,
            })
        })
        .collect()
}

/// The floor in the way `way` from `from` that is near to it in height: of the next cell, or of
/// the one behind it when a wall fills the next.
fn target(map: &WayMap, from: FloorRef, way: Cell) -> Option<FloorRef> {
    let height_m = map.floor(from)?.height_m();
    (1..=2).find_map(|cells| {
        let cell = [from.cell[0] + way[0] * cells, from.cell[1] + way[1] * cells];
        let to = map.nearest_floor(cell, height_m)?;
        ((map.floor(to)?.height_m() - height_m).abs() <= MAX_DROP_M).then_some(to)
    })
}

/// The floors that a walk of at most [`JOINED_CELLS`] away joins to `from`.
fn joined_to(map: &WayMap, from: FloorRef) -> HashSet<FloorRef> {
    let near = |cell: Cell| (0..2).all(|axis| (cell[axis] - from.cell[axis]).abs() <= JOINED_CELLS);
    let mut seen = HashSet::from([from]);
    let mut open = vec![from];
    while let Some(at) = open.pop() {
        for next in (0..STEPS.len()).filter_map(|step| map.next(at, step)) {
            if near(next.cell) && seen.insert(next) {
                open.push(next);
            }
        }
    }
    seen
}

/// The corners of the shortest walk on the fine grid from the floor `from` to the floor `to`,
/// without its two ends; `None` when no walk joins them.
fn through(land: &impl Land, map: &WayMap, from: FloorRef, to: FloorRef) -> Option<Vec<[f32; 2]>> {
    let part_m = map.cell_m() / PARTS as f32;
    let middle = map.middle(from.cell);
    let place = |node: Node| {
        [
            middle[0] + node[0] as f32 * part_m,
            middle[1] + node[1] as f32 * part_m,
        ]
    };
    let end = [0, 1].map(|axis| (to.cell[axis] - from.cell[axis]) * PARTS);
    let inside = |node: Node| {
        (0..2).all(|axis| {
            (end[axis].min(0) - MARGIN..=end[axis].max(0) + MARGIN).contains(&node[axis])
        })
    };
    let end_m = map.floor(to)?.height_m();
    let start: Node = [0, 0];
    let longest = MAX_ROUND * f32::hypot(end[0] as f32, end[1] as f32) * part_m;
    // The feet's height at each node, the length of the walk to it and the node before it.
    let mut seen: HashMap<Node, (f32, f32, Node)> =
        HashMap::from([(start, (map.floor(from)?.height_m(), 0.0, start))]);
    let mut open = BinaryHeap::from([(Reverse(0_u32), start)]);
    let mut done: HashSet<Node> = HashSet::new();
    while let Some((_, node)) = open.pop() {
        if !done.insert(node) {
            continue;
        }
        let (feet, length, _) = seen[&node];
        if node == end {
            break;
        }
        for way in STEPS {
            let next = [node[0] + way[0], node[1] + way[1]];
            if !inside(next) || done.contains(&next) {
                continue;
            }
            let there = length + f32::hypot(way[0] as f32, way[1] as f32) * part_m;
            if there > longest || seen.get(&next).is_some_and(|(_, known, _)| *known <= there) {
                continue;
            }
            let at = place(next);
            let search = feet + AUTO_STEP_UP_M - FLOOR_SEARCH_ABOVE_M;
            let Some(floor) = land.floor_at(at[0], at[1], search) else {
                continue;
            };
            let floor =
                swim_floor(land, [at[0], at[1], feet]).map_or(floor, |swim| swim.max(floor));
            if (floor - feet).abs() <= MAX_EDGE_M
                && stands(land, [at[0], at[1], floor])
                && walks(land, (place(node), feet), (at, floor))
            {
                seen.insert(next, (floor, there, node));
                open.push((Reverse((there * MM_PER_M) as u32), next));
            }
        }
    }
    let near_end = |(feet, _, _): &(f32, f32, Node)| (feet - end_m).abs() <= AUTO_STEP_UP_M;
    if !done.contains(&end) || !seen.get(&end).is_some_and(near_end) {
        return None;
    }
    let mut nodes = vec![end];
    while let Some(node) = nodes.last().filter(|node| **node != start) {
        nodes.push(seen[node].2);
    }
    nodes.reverse();
    let rough: f32 = nodes
        .windows(2)
        .map(|pair| (seen[&pair[1]].0 - seen[&pair[0]].0).abs())
        .sum();
    if rough > MAX_ROUGH_PER_M * seen[&end].1 {
        return None;
    }
    let foot = |node: Node| (place(node), seen[&node].0);
    Some(corners(&nodes, |one, other| walks(land, foot(one), foot(other))).collect())
        .map(|nodes: Vec<Node>| nodes.into_iter().map(place).collect())
}

/// The nodes of the walk `nodes` between its ends at which it has to turn, as `straight` tells
/// which two a straight walk joins.
fn corners(nodes: &[Node], straight: impl Fn(Node, Node) -> bool) -> impl Iterator<Item = Node> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let last = nodes.len() - 1;
        at = (at + 1..=last)
            .rev()
            .find(|to| *to == at + 1 || straight(nodes[at], nodes[*to]))?;
        (at < last).then(|| nodes[at])
    })
}

#[cfg(test)]
mod tests {
    use nw_formats::rigid::Vec3;

    use super::*;
    use crate::way_map::way_map;

    const CELL_M: f32 = 2.0;
    const REGION_M: f32 = 64.0;
    const FLOOR_M: f32 = 10.0;
    const WALL_X: f32 = 20.0;
    /// Between the middles of two cells, 31 m and 33 m, wider than the body and too narrow for a
    /// slanted step.
    const NARROW: std::ops::Range<f32> = 31.5..32.5;
    /// Narrower than the body.
    const CRACK: std::ops::Range<f32> = 31.8..32.2;

    /// Flat land with a wall at [`WALL_X`] that has an opening.
    struct Walled {
        opening: std::ops::Range<f32>,
        /// How much the land rises per metre from the wall on.
        rise: f32,
    }

    impl Land for Walled {
        fn floor_at(&self, x: f32, _: f32, _: f32) -> Option<f32> {
            Some(FLOOR_M + (x - WALL_X).max(0.0) * self.rise)
        }

        fn walled(&self, from: Vec3, to: Vec3) -> bool {
            if (from[0] < WALL_X) == (to[0] < WALL_X) {
                return false;
            }
            let part = (WALL_X - from[0]) / (to[0] - from[0]);
            !self.opening.contains(&(from[1] + (to[1] - from[1]) * part))
        }

        fn solid_between(&self, _: Vec3, _: Vec3) -> bool {
            false
        }

        fn inside_solid(&self, _: Vec3) -> bool {
            false
        }

        fn water_at(&self, _: Vec3) -> Option<f32> {
            None
        }

        fn road_share(&self, _: f32, _: f32) -> f32 {
            0.0
        }
    }

    fn gaps(opening: std::ops::Range<f32>, rise: f32) -> (WayMap, BTreeMap<FloorRef, Vec<WayGap>>) {
        let land = Walled { opening, rise };
        let map = way_map(&land, &[[0.0, 0.0]], REGION_M, CELL_M);
        let gaps = gaps_of(&land, &map);
        (map, gaps)
    }

    #[test]
    fn a_narrow_door_between_two_cells_is_a_gap_from_both_sides() {
        let (map, gaps) = gaps(NARROW, 0.0);
        for (from, to) in [([19.0, 31.0], [21.0, 31.0]), ([21.0, 33.0], [19.0, 33.0])] {
            let [from, to] = [from, to].map(|at| {
                map.nearest_floor(map.cell_at(at), FLOOR_M)
                    .expect("a floor beside the wall")
            });
            let gap = gaps[&from]
                .iter()
                .find(|gap| gap.to == to)
                .expect("a gap to the other side");
            assert!(!gap.through.is_empty(), "no straight step");
            assert!(
                gap.through.iter().any(|corner| NARROW.contains(&corner[1])),
                "{gap:?}"
            );
        }
        assert!(
            gaps.keys()
                .all(|from| (map.middle(from.cell)[1] - 32.0).abs() < 2.0 * CELL_M),
            "none far from the door"
        );
    }

    #[test]
    fn a_wall_with_a_crack_or_with_a_wide_door_has_no_gap() {
        assert!(gaps(CRACK, 0.0).1.is_empty(), "too narrow for the body");
        let (map, wide) = gaps(28.0..36.0, 0.0);
        let through_door = map
            .nearest_floor(map.cell_at([19.0, 31.0]), FLOOR_M)
            .expect("a floor before the door");
        assert!(!wide.contains_key(&through_door), "a step passes it");
    }

    #[test]
    fn a_steep_opening_is_no_gap() {
        assert!(!gaps(NARROW, 0.4).1.is_empty(), "stairs");
        assert!(gaps(NARROW, 1.2).1.is_empty(), "rubble");
    }
}
