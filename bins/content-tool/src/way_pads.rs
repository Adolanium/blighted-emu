// SPDX-License-Identifier: AGPL-3.0-or-later
//! The jump pads of the way map ([`WayPad`]): where a player lands who runs over a pad, presses
//! the jump key once and keeps the forward key held.
//!
//! The pads are the `Jump_Pad_Detection` areas of the level (the effect areas file). A flight is
//! the measured path of the retail players' bodies, whatever the server does with the jump: 115
//! flights of the open world and of Outpost Rush, each with the forward key held from the run to
//! the landing. Where a wall stops the body, it goes on up or down along the wall, and it
//! gets over an edge in its reach with no other key (Observed:
//! `Nightbreak-Roost-8c3926e48a79e650` 1791307073704 ms, 13.3 m up).

use std::collections::BTreeMap;

use nw_formats::way_map::{Cell, MAX_CLIMB_M, WayMap, WayPad};
use nw_world::collision_index::FLOOR_SEARCH_ABOVE_M;
use nw_world::effect_areas::EffectArea;

use crate::way_map::{BODY_HEIGHT_M, Land, PLAYER_RADIUS_M, WALL_HEIGHTS_M};

/// The directions in which a player leaves a pad, all around it.
const DIRECTIONS: u16 = 32;
/// The flight is looked at this often, s.
const TICK_S: f32 = 0.04;
/// The deepest landing under the pad, m (Observed: 13.8, `quest_18014-A-Fool-s-Errand`
/// 1790766573910 ms, and its player walked on).
const DEEPEST_LANDING_M: f32 = 13.8;
/// The landing and a floor of the map are one when they are this near in height, m.
const LANDING_HEIGHT_M: f32 = 1.0;
/// How far behind the wall an edge is looked for, m.
const EDGE_BEHIND_M: f32 = 1.0;

/// The path of a body off a pad or off the ground.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Flight {
    /// The speed along the ground, m/s.
    speed_mps: f32,
    /// The highest point over the start, m, and the time to it, s.
    peak_m: f32,
    rise_s: f32,
    /// The pull down from there, m/s².
    fall_mps2: f32,
    /// How far ahead of its middle the body catches the lip of a floor, m. The flights off the
    /// pads are fitted to the middle alone.
    lip_m: f32,
}

/// The jump of a running player with no pad (Observed: 58 flights over the gaps of the catacombs,
/// within 0.1 m of `CATACOMBS2` 1790337804093 ms, 4.4 m along the ground).
pub(crate) const RUN_JUMP: Flight = Flight {
    speed_mps: 5.6,
    peak_m: 0.98,
    rise_s: 0.32,
    fall_mps2: 11.5,
    lip_m: PLAYER_RADIUS_M,
};

/// The flights by the `StatusID` the pad gives (Observed: fitted to the retail bodies, within
/// 0.5 m of each over the first 2 s).
const FLIGHTS: [(&str, Flight); 3] = [
    (
        "GM_JumpPad_High",
        Flight {
            speed_mps: 6.9,
            peak_m: 12.7,
            rise_s: 0.4,
            fall_mps2: 11.6,
            lip_m: 0.0,
        },
    ),
    (
        "GM_JumpPad_Long",
        Flight {
            speed_mps: 12.8,
            peak_m: 2.5,
            rise_s: 0.35,
            fall_mps2: 10.9,
            lip_m: 0.0,
        },
    ),
    (
        "GM_JumpPad_Super",
        Flight {
            speed_mps: 19.3,
            peak_m: 5.5,
            rise_s: 0.4,
            fall_mps2: 19.0,
            lip_m: 0.0,
        },
    ),
];

impl Flight {
    /// The flight off a pad that gives `effects`.
    fn of(effects: &[String]) -> Option<Self> {
        FLIGHTS
            .into_iter()
            .find(|(given, _)| effects.iter().any(|effect| effect == given))
            .map(|(_, flight)| flight)
    }

    /// How far along the ground the body is at most when it lands `height_m` over its start, m;
    /// farther only a body comes that a wall held up.
    pub(crate) fn reach_m(self, height_m: f32) -> f32 {
        let fall_s = (2.0 * (self.peak_m - height_m).max(0.0) / self.fall_mps2).sqrt();
        self.speed_mps * (self.rise_s + fall_s + TICK_S) + self.lip_m
    }

    /// The height over the pad after `after_s`, m.
    fn height_m(self, after_s: f32) -> f32 {
        let from_peak_s = after_s - self.rise_s;
        if from_peak_s < 0.0 {
            self.peak_m * (1.0 - (from_peak_s / self.rise_s).powi(2))
        } else {
            self.peak_m - self.fall_mps2 / 2.0 * from_peak_s.powi(2)
        }
    }

    /// Where a player lands who leaves the ground at `from` along `way`, a direction of length 1:
    /// `None` under a ceiling and in a deep fall.
    pub(crate) fn landing(
        self,
        land: &impl Land,
        from: [f32; 3],
        way: [f32; 2],
    ) -> Option<[f32; 3]> {
        let [mut x, mut y, mut z] = from;
        let mut after_s = 0.0;
        let mut on_wall = false;
        while z >= from[2] - DEEPEST_LANDING_M {
            after_s += TICK_S;
            let next = from[2] + self.height_m(after_s);
            if next > z && land.solid_between([x, y, z], [x, y, next + BODY_HEIGHT_M]) {
                return None;
            }
            let ahead = |far_m: f32| [x + way[0] * far_m, y + way[1] * far_m];
            let [to_x, to_y] = ahead(self.speed_mps * TICK_S);
            // The front of the body, not its middle, meets the wall.
            let front = ahead(self.speed_mps * TICK_S + PLAYER_RADIUS_M);
            let in_hill = land
                .floor_at(front[0], front[1], next)
                .is_none_or(|floor| floor > next + WALL_HEIGHTS_M[0]);
            let walled = in_hill
                || WALL_HEIGHTS_M.iter().any(|height| {
                    land.solid_between([x, y, next + height], [front[0], front[1], next + height])
                });
            if walled {
                on_wall = true;
                let [edge_x, edge_y] = ahead(PLAYER_RADIUS_M + EDGE_BEHIND_M);
                let edge = land
                    .floor_at(edge_x, edge_y, next + MAX_CLIMB_M - FLOOR_SEARCH_ABOVE_M)
                    .filter(|edge| (next..=next + MAX_CLIMB_M).contains(edge));
                if let Some(edge) = edge {
                    return Some([edge_x, edge_y, edge]);
                }
            } else {
                (x, y) = (to_x, to_y);
            }
            if next < z
                && let Some(floor) = land.floor_at(x, y, z - FLOOR_SEARCH_ABOVE_M)
                && floor >= next
            {
                // Back at the foot of the wall is no way.
                return (!on_wall).then_some([x, y, floor]);
            }
            let [lip_x, lip_y] = [x + way[0] * self.lip_m, y + way[1] * self.lip_m];
            if next < z
                && !on_wall
                && let Some(lip) = land.floor_at(lip_x, lip_y, z - FLOOR_SEARCH_ABOVE_M)
                && lip >= next
            {
                return Some([lip_x, lip_y, lip]);
            }
            z = next;
        }
        None
    }
}

/// The pads among the areas `areas` of a level, each with its landings on `map`.
pub fn pads_of(areas: &[EffectArea], land: &impl Land, map: &WayMap) -> Vec<WayPad> {
    areas
        .iter()
        .filter_map(|area| {
            let flight = Flight::of(&area.effects)?;
            let [x, y, z] = area.centre();
            let place = [x, y, land.floor_at(x, y, z)?];
            let landings: BTreeMap<Cell, [f32; 3]> = (0..DIRECTIONS)
                .filter_map(|direction| {
                    let turn = f32::from(direction) / f32::from(DIRECTIONS);
                    let (north, east) = (turn * std::f32::consts::TAU).sin_cos();
                    let at = flight.landing(land, place, [east, north])?;
                    let cell = map.cell_at([at[0], at[1]]);
                    let floor = map.floor(map.nearest_floor(cell, at[2])?)?;
                    let near = (floor.height_m() - at[2]).abs() <= LANDING_HEIGHT_M;
                    (near && floor.steps != 0).then_some((cell, at))
                })
                .collect();
            Some(WayPad {
                place,
                landings: landings.into_values().collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use nw_formats::rigid::Vec3;

    use super::*;

    const EAST: [f32; 2] = [1.0, 0.0];
    const PAD: [f32; 3] = [0.0, 0.0, 100.0];
    /// Where the hill stands and how far its top is over the pad.
    const HILL_X: f32 = 5.0;

    /// Flat land with a hill of this height from [`HILL_X`] on.
    struct Hill(f32);

    impl Land for Hill {
        fn floor_at(&self, x: f32, _: f32, _: f32) -> Option<f32> {
            Some(PAD[2] + if x >= HILL_X { self.0 } else { 0.0 })
        }

        fn walled(&self, _: Vec3, _: Vec3) -> bool {
            false
        }

        fn solid_between(&self, _: Vec3, _: Vec3) -> bool {
            false
        }

        fn inside_solid(&self, _: Vec3) -> bool {
            false
        }

        fn water_at(&self, _: f32, _: f32) -> Option<f32> {
            None
        }

        fn road_share(&self, _: f32, _: f32) -> f32 {
            0.0
        }
    }

    fn flight(effect: &str) -> Flight {
        Flight::of(&[effect.to_owned()]).expect("a pad")
    }

    #[test]
    fn a_flight_is_where_the_retail_body_was() {
        // `Nightbreak-Roost-3463c25c52a76345` 1791305301981 ms and `nightaven-2dce3d6c1a68b129`
        // 1789759062497 ms; the high pad of quest 18020, 1790770994619 ms.
        for (effect, after_s, height_m) in [
            ("GM_JumpPad_Long", 0.2, 2.0),
            ("GM_JumpPad_Long", 1.0, 0.0),
            ("GM_JumpPad_Long", 2.0, -11.9),
            ("GM_JumpPad_High", 0.2, 10.1),
            ("GM_JumpPad_High", 0.9, 10.9),
            ("GM_JumpPad_High", 1.8, 1.3),
        ] {
            let off_m = flight(effect).height_m(after_s) - height_m;
            assert!(off_m.abs() < 0.6, "{effect} after {after_s} s: {off_m}");
        }
    }

    #[test]
    fn a_run_jump_carries_over_a_gap_of_four_metres() {
        // `CATACOMBS2` 1790337804093 ms: the body 0.17, 0.32 and 0.67 s later
        for (after_s, height_m) in [(0.17, 0.71), (0.32, 0.98), (0.67, 0.29)] {
            let off_m = RUN_JUMP.height_m(after_s) - height_m;
            assert!(off_m.abs() < 0.1, "after {after_s} s: {off_m}");
        }
        let [x, _, z] = RUN_JUMP.landing(&Hill(0.0), PAD, EAST).expect("flat land");
        assert!((4.0..4.6).contains(&x) && z == PAD[2], "{x} {z}");
    }

    #[test]
    fn a_long_pad_carries_over_flat_land_and_a_high_one_over_an_edge() {
        let [x, _, z] = flight("GM_JumpPad_Long")
            .landing(&Hill(0.0), PAD, EAST)
            .expect("flat land");
        assert!((12.0..14.0).contains(&x) && z == PAD[2], "{x} {z}");
        // The edge is over the highest point of the flight and in the reach of a climb.
        let [x, _, z] = flight("GM_JumpPad_High")
            .landing(&Hill(14.0), PAD, EAST)
            .expect("the edge");
        assert!((HILL_X..HILL_X + 2.0).contains(&x) && z == PAD[2] + 14.0);
    }

    #[test]
    fn a_wall_too_high_is_no_way() {
        assert_eq!(
            flight("GM_JumpPad_High").landing(&Hill(20.0), PAD, EAST),
            None
        );
        assert_eq!(
            flight("GM_JumpPad_Long").landing(&Hill(8.0), PAD, EAST),
            None
        );
    }
}
