// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ground with the characters standing on it: each creature's body is a capsule
//! (`AICharacterCollider_*` filters, which block the player's: `default.collisionfilters`;
//! [`nw_content::creature_animations::CreatureAnimation::collider_radius_m`]; a four-legged
//! creature's lies along its body, `collider_half_line_m`), and the player's capsule does not
//! walk or attack through one. A step meets a body where the player's capsule along the whole
//! step first touches the body's capsule; a step that starts in a body leaves it freely and
//! goes no deeper in. A body above or under the player's capsule is not met.

use nw_formats::rigid::{Vec3, add, dot, length, scale, sub};
use nw_world::collision_index::{capsule_entry_m, segments_nearest};

use crate::character::PLAYER_RADIUS_M;
use crate::movement::{CapsuleContact, ContactSolid, FloorPlane, Ground, Position};

/// How much of the way to the nearest point of a lying body a homing's ray takes, for a body that
/// lies along the way (`javelin.quadruped-homing-bias-scale`, `0x149f6ddd4`).
const LYING_BODY_BIAS: f32 = 0.5;
/// How far that ray goes, m (`DAT_147f9fe70`).
const HOMING_RAY_M: f32 = 10.0;
/// How much of a ray that misses the body counts at most, m (`DAT_147eff940`).
const MISSED_RAY_M: f32 = 1.0;

/// `vector` at unit length; one of no length as it is.
fn unit(vector: Vec3) -> Vec3 {
    let length_m = length(vector);
    if length_m <= f32::EPSILON {
        vector
    } else {
        scale(vector, length_m.recip())
    }
}

/// One character's body: its upright capsule, from its feet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharacterBody {
    /// East, m.
    pub x: f32,
    /// North, m.
    pub y: f32,
    /// The height of its feet, m.
    pub feet_m: f32,
    /// The capsule's radius, m.
    pub radius_m: f32,
    /// The capsule's height from its feet, m.
    pub height_m: f32,
    /// Half the capsule's middle line on the ground plane, m (east, north): zero for an upright
    /// capsule; a lying one reaches this far on each side of its centre, and its radius beyond.
    pub half_line_m: [f32; 2],
}

/// The point of the line of centre `centre` and half line `half_line_m` (on the ground plane)
/// nearest the point `point`.
pub fn nearest_on_line(centre: [f32; 2], half_line_m: [f32; 2], point: [f32; 2]) -> [f32; 2] {
    let length_sq = half_line_m[0] * half_line_m[0] + half_line_m[1] * half_line_m[1];
    if length_sq <= f32::EPSILON {
        return centre;
    }
    let share = (((point[0] - centre[0]) * half_line_m[0]
        + (point[1] - centre[1]) * half_line_m[1])
        / length_sq)
        .clamp(-1.0, 1.0);
    [
        centre[0] + half_line_m[0] * share,
        centre[1] + half_line_m[1] * share,
    ]
}

/// The ground-plane distance between the segments from `a` to `b` and from `c` to `d`.
pub fn segments_apart_m(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> f32 {
    let cross = |o: [f32; 2], p: [f32; 2], q: [f32; 2]| {
        (p[0] - o[0]) * (q[1] - o[1]) - (p[1] - o[1]) * (q[0] - o[0])
    };
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    if d1 * d2 < 0.0 && d3 * d4 < 0.0 {
        return 0.0;
    }
    // Measured from the segment's start, so a point nearest its start gives the exact
    // distance to it: a step that goes away from a body is never found nearer by rounding.
    let to_segment = |point: [f32; 2], from: [f32; 2], to: [f32; 2]| {
        let along = [to[0] - from[0], to[1] - from[1]];
        let length_sq = along[0] * along[0] + along[1] * along[1];
        let off = [point[0] - from[0], point[1] - from[1]];
        let share = if length_sq <= f32::EPSILON {
            0.0
        } else {
            ((off[0] * along[0] + off[1] * along[1]) / length_sq).clamp(0.0, 1.0)
        };
        (off[0] - along[0] * share).hypot(off[1] - along[1] * share)
    };
    to_segment(a, c, d)
        .min(to_segment(b, c, d))
        .min(to_segment(c, a, b))
        .min(to_segment(d, a, b))
}

impl CharacterBody {
    /// The point of its middle line nearest `(x, y)` on the ground plane: its centre for an
    /// upright capsule.
    pub fn nearest_middle(&self, x: f32, y: f32) -> [f32; 2] {
        nearest_on_line([self.x, self.y], self.half_line_m, [x, y])
    }

    /// The point of the ground plane that a homing from `start` along the unit way `way` goes to:
    /// the middle of an upright body, and the surface of a lying one. Observed (`FUN_14682a0a0`,
    /// `FUN_14682b180`): a ray from the start, raised, along the way, turned toward the nearest
    /// point of the body's line the more the line lies along the way; where it meets the body's
    /// shape, else the point of the line nearest the ray. In a lunge at a boar (client trace of
    /// 2026-12-25, records 7809 to 7816) the client was 2 to 7 mm from a lunge to this point, and up
    /// to 0.5 m from one to the middle line. Inferred: the ray is raised by the radius, and the
    /// line lies a radius over the feet.
    pub fn homing_point(&self, start: Vec3, way: [f32; 2]) -> [f32; 2] {
        let [half_x, half_y] = self.half_line_m;
        let half_m = half_x.hypot(half_y);
        if half_m <= f32::EPSILON {
            return [self.x, self.y];
        }
        let line_z = self.feet_m + self.radius_m;
        let ends = [
            [self.x + half_x, self.y + half_y, line_z],
            [self.x - half_x, self.y - half_y, line_z],
        ];
        let origin = add(start, [0.0, 0.0, self.radius_m]);
        let ahead = [way[0], way[1], 0.0];
        let [near_x, near_y] = self.nearest_middle(start[0], start[1]);
        let to_near = unit(sub([near_x, near_y, line_z], origin));
        let along = dot([half_x, half_y, 0.0], ahead).abs() / half_m;
        let turned = scale(sub(to_near, ahead), along * LYING_BODY_BIAS);
        let direction = unit(add(ahead, turned));
        let on_ray = |along_m: f32| add(origin, scale(direction, along_m));
        let entry = capsule_entry_m(ends, self.radius_m, origin, direction, HOMING_RAY_M);
        let [x, y, _] = entry.map_or_else(
            || {
                let missed_m = length(sub(origin, ends[0]))
                    .min(length(sub(on_ray(HOMING_RAY_M), ends[1])))
                    .min(MISSED_RAY_M);
                segments_nearest([origin, on_ray(missed_m)], ends).1
            },
            on_ray,
        );
        [x, y]
    }

    /// The ground-plane distance from `(x, y)` to its middle line: within its radius is inside
    /// its capsule.
    pub fn middle_distance_m(&self, x: f32, y: f32) -> f32 {
        let near = self.nearest_middle(x, y);
        (x - near[0]).hypot(y - near[1])
    }

    /// Whether its capsule reaches into the heights from `low_m` to `high_m`.
    pub fn spans(&self, low_m: f32, high_m: f32) -> bool {
        self.feet_m <= high_m && self.feet_m + self.height_m >= low_m
    }
}

/// How far apart two capsules still touch, m (Inferred: the skin a physics engine keeps between
/// two bodies at rest against each other).
const TOUCH_SLACK_M: f32 = 0.02;

/// A ground with `characters` standing on it.
#[derive(Debug, Clone, Copy)]
pub struct AmongCharacters<'a, G: ?Sized> {
    /// The level's ground.
    pub ground: &'a G,
    /// The characters on it.
    pub characters: &'a [CharacterBody],
    /// The height of the player's capsule from its feet, m
    /// ([`crate::character::CapsuleShape::height_m`]).
    pub player_height_m: f32,
}

impl<G: Ground + ?Sized> AmongCharacters<'_, G> {
    /// Whether the player's capsule with its feet at `at` touches a character's capsule: a step
    /// into one ends where the two meet, so [`TOUCH_SLACK_M`] past that still touches.
    pub fn touches(&self, at: Position) -> bool {
        self.characters.iter().any(|body| {
            body.spans(at.z, at.z + self.player_height_m)
                && body.middle_distance_m(at.x, at.y)
                    <= body.radius_m + PLAYER_RADIUS_M + TOUCH_SLACK_M
        })
    }

    /// The outward unit normal at the first touch of the player's capsule with a character's
    /// capsule on the line from `from` to `to`, a wall test with the capsule's
    /// [`PLAYER_RADIUS_M`] ahead of the step: the step itself
    /// ends a radius short of `to`, and the capsules touch where the step's line comes within
    /// both radii of the body's centre. The first character met on the step counts. A step
    /// that starts in a body meets it only where it goes deeper in.
    ///
    /// Before, only the end of the line counted, inside the body's own radius: a step that
    /// passed a body's side within both radii, or went past it whole, went through. Observed
    /// (retail, 22 own ledgers of the main story, 2026-12-10): the own place of a player stood a
    /// median 0.47 m off the capsule of the nearest standing mob, with most of the near ones
    /// from 0.40 to 0.45 m: the player's capsule stops at the mob's.
    ///
    /// A body counts only where its capsule reaches into the heights of the player's capsule
    /// on the step. Before, every body counted at any height. Observed (live 2026-12-11
    /// 21:09:57.6 to 21:10:00.2, patched client trace and sim log, a house roof at 10072.3,
    /// 9144.5, z 560.1): seven mobs inside the house, 4.9 m under the roof, held the server's
    /// body on the roof with both keys held while the client walked on; the client was pulled
    /// back 0.4 to 0.95 m along the roof four times a second.
    ///
    /// A lying body is met along its whole middle line ([`CharacterBody::half_line_m`]), not at
    /// its centre's circle: live 2026-12-12 03:09:33.6, the client stopped a player's mount
    /// 1.91 m from the place of a standing earth wolf that faced it, where its line ends, and the
    /// server's body went on to 1.47 m and was pulled back up to 1.5 m.
    fn character_wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        let line = [to.x - from.x, to.y - from.y];
        let line_m = line[0].hypot(line[1]);
        if line_m <= f32::EPSILON {
            return None;
        }
        let way = [line[0] / line_m, line[1] / line_m];
        let step_m = (line_m - PLAYER_RADIUS_M).max(0.0);
        let (low_m, high_m) = (from.z.min(to.z), from.z.max(to.z) + self.player_height_m);
        let start = [from.x, from.y];
        let end = [from.x + way[0] * step_m, from.y + way[1] * step_m];
        self.characters
            .iter()
            .filter(|body| body.spans(low_m, high_m))
            .filter_map(|body| {
                let touch_m = body.radius_m + PLAYER_RADIUS_M;
                let ends = [
                    [body.x - body.half_line_m[0], body.y - body.half_line_m[1]],
                    [body.x + body.half_line_m[0], body.y + body.half_line_m[1]],
                ];
                let from_m = body.middle_distance_m(from.x, from.y);
                let closest_m = segments_apart_m(start, end, ends[0], ends[1]);
                let normal_at = |point: [f32; 2], apart_m: f32| {
                    let near = body.nearest_middle(point[0], point[1]);
                    [
                        (point[0] - near[0]) / apart_m,
                        (point[1] - near[1]) / apart_m,
                    ]
                };
                if from_m < touch_m {
                    // In the body: only a step deeper in meets it.
                    return (closest_m + f32::EPSILON < from_m && from_m > f32::EPSILON)
                        .then(|| (0.0, normal_at(start, from_m)));
                }
                if closest_m >= touch_m {
                    return None;
                }
                let along_m = first_touch_m(start, way, step_m, ends, touch_m)?;
                let at = [start[0] + way[0] * along_m, start[1] + way[1] * along_m];
                Some((along_m, normal_at(at, touch_m)))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, normal)| normal)
    }
}

impl<G: ?Sized> AmongCharacters<'_, G> {
    /// The characters' capsules within `reach_m` of the player's capsule of radius `radius_m`
    /// around the upright middle line `line`, as contacts ([`CapsuleContact`]): each body
    /// that reaches into the heights of the player's capsule ([`CharacterBody::spans`]) pushes
    /// it straight away from the body's middle line on the ground plane, at the height of the
    /// player's middle. The rule of [`Self::character_wall`]: a capsule meets a body at both
    /// radii, and a body that it stands in (a negative gap) pushes it out (`push_out` of the
    /// slide).
    fn character_contacts(
        &self,
        [bottom, top]: [Position; 2],
        radius_m: f32,
        reach_m: f32,
    ) -> impl Iterator<Item = CapsuleContact> + '_ {
        let (low_m, high_m) = (bottom.z - radius_m, top.z + radius_m);
        let middle_m = f32::midpoint(bottom.z, top.z);
        self.characters
            .iter()
            .filter(move |body| body.spans(low_m, high_m))
            .filter_map(move |body| {
                let near = body.nearest_middle(bottom.x, bottom.y);
                let apart = [bottom.x - near[0], bottom.y - near[1]];
                let apart_m = apart[0].hypot(apart[1]);
                let gap_m = apart_m - body.radius_m - radius_m;
                if apart_m <= f32::EPSILON || gap_m > reach_m {
                    return None;
                }
                let normal = [apart[0] / apart_m, apart[1] / apart_m, 0.0];
                Some(CapsuleContact {
                    point: [
                        near[0] + normal[0] * body.radius_m,
                        near[1] + normal[1] * body.radius_m,
                        middle_m,
                    ],
                    normal,
                    gap_m,
                    face: normal,
                    solid: None,
                })
            })
    }
}

/// How far along `way` from `start` (up to `step_m`) a point first comes within `touch_m` of the
/// segment between `ends`: the nearest of the circles around its ends and the two sides along
/// it; `None` when it does not.
pub fn first_touch_m(
    start: [f32; 2],
    way: [f32; 2],
    step_m: f32,
    ends: [[f32; 2]; 2],
    touch_m: f32,
) -> Option<f32> {
    let in_step = |along_m: f32| (0.0..=step_m).contains(&along_m).then_some(along_m);
    let circle = |centre: [f32; 2]| {
        let off = [start[0] - centre[0], start[1] - centre[1]];
        let half_b = off[0] * way[0] + off[1] * way[1];
        let c = off[0] * off[0] + off[1] * off[1] - touch_m * touch_m;
        let room = half_b * half_b - c;
        (room >= 0.0)
            .then(|| -half_b - room.sqrt())
            .and_then(in_step)
    };
    let axis = [ends[1][0] - ends[0][0], ends[1][1] - ends[0][1]];
    let axis_m = axis[0].hypot(axis[1]);
    let sides = (axis_m > f32::EPSILON).then(|| {
        let along_axis = [axis[0] / axis_m, axis[1] / axis_m];
        let normal = [-along_axis[1], along_axis[0]];
        let off = [start[0] - ends[0][0], start[1] - ends[0][1]];
        let across_m = off[0] * normal[0] + off[1] * normal[1];
        let closing = way[0] * normal[0] + way[1] * normal[1];
        [touch_m, -touch_m].into_iter().filter_map(move |side_m| {
            if closing.abs() <= f32::EPSILON {
                return None;
            }
            let along_m = in_step((side_m - across_m) / closing)?;
            let point = [off[0] + way[0] * along_m, off[1] + way[1] * along_m];
            let on_axis_m = point[0] * along_axis[0] + point[1] * along_axis[1];
            (0.0..=axis_m).contains(&on_axis_m).then_some(along_m)
        })
    });
    ends.into_iter()
        .filter_map(circle)
        .chain(sides.into_iter().flatten())
        .min_by(f32::total_cmp)
}

impl<G: Ground + ?Sized> Ground for AmongCharacters<'_, G> {
    fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        self.ground.height_at(x, y)
    }

    fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
        self.ground.floor_at(x, y, z)
    }

    fn round_floor_at(&self, x: f32, y: f32, z: f32, radius_m: f32, rise_m: f32) -> Option<f32> {
        self.ground.round_floor_at(x, y, z, radius_m, rise_m)
    }

    fn round_height_at(&self, x: f32, y: f32, radius_m: f32) -> Option<f32> {
        self.ground.round_height_at(x, y, radius_m)
    }

    fn plane_under(&self, feet: Position) -> Option<FloorPlane> {
        self.ground.plane_under(feet)
    }

    fn blocked(&self, from: Position, to: Position) -> bool {
        self.ground.blocked(from, to)
    }

    fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        self.ground
            .wall(from, to)
            .or_else(|| self.character_wall(from, to))
    }

    /// The level's solids only: a character's capsule is met as a wall ([`Self::wall`]).
    fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
        self.ground.first_solid(from, to)
    }

    /// The level's faces near the capsule, and the capsules of the characters it reaches
    /// ([`Self::character_contacts`]).
    fn capsule_contacts(
        &self,
        line: [Position; 2],
        radius_m: f32,
        reach_m: f32,
        contacts: &mut Vec<CapsuleContact>,
    ) {
        self.ground
            .capsule_contacts(line, radius_m, reach_m, contacts);
        contacts.extend(self.character_contacts(line, radius_m, reach_m));
    }

    fn solid_top(
        &self,
        solid: ContactSolid,
        over: Position,
        behind: Position,
        depth_m: f32,
    ) -> Option<FloorPlane> {
        self.ground.solid_top(solid, over, behind, depth_m)
    }

    fn road_share(&self, x: f32, y: f32) -> f32 {
        self.ground.road_share(x, y)
    }

    fn water_surface(&self, x: f32, y: f32, sea_level_m: f32) -> Option<f32> {
        self.ground.water_surface(x, y, sea_level_m)
    }

    fn water_flags(&self, x: f32, y: f32) -> Option<u32> {
        self.ground.water_flags(x, y)
    }

    fn inside_solid(&self, at: Position) -> bool {
        self.ground.inside_solid(at)
    }

    fn no_stand(&self, feet: Position) -> bool {
        self.ground.no_stand(feet)
    }

    fn closed_by_walk_map(&self, feet: Position) -> bool {
        self.ground.closed_by_walk_map(feet)
    }

    fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.ground.no_stand_sized(feet, radius_m)
    }

    fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
        self.ground.closed_by_walk_map_sized(feet, radius_m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::CapsuleShape;

    /// A homing goes to a lying body's surface: head on at its end, across its line at its side,
    /// and to the nearest point of its line when the way misses it.
    #[test]
    fn a_homing_goes_to_the_surface_of_a_lying_body() {
        use std::f32::consts::FRAC_1_SQRT_2;
        const CLOSE_M: f32 = 1e-3;
        const RADIUS_M: f32 = 0.5;
        const HALF_LINE_M: f32 = 0.75;
        const NORTH_M: f32 = 4.0;
        const NORTH: [f32; 2] = [0.0, 1.0];
        let body = |half_line_m: [f32; 2]| CharacterBody {
            x: 0.0,
            y: NORTH_M,
            feet_m: 0.0,
            radius_m: RADIUS_M,
            height_m: 1.8,
            half_line_m,
        };
        let (along, across) = (body([0.0, HALF_LINE_M]), body([HALF_LINE_M, 0.0]));
        for (body, way, want) in [
            (along, NORTH, [0.0, NORTH_M - HALF_LINE_M - RADIUS_M]),
            (across, NORTH, [0.0, NORTH_M - RADIUS_M]),
            (across, [-1.0, 0.0], [-FRAC_1_SQRT_2, NORTH_M]),
            (body([0.0; 2]), NORTH, [0.0, NORTH_M]),
        ] {
            let at = body.homing_point([0.0; 3], way);
            let off_m = (at[0] - want[0]).hypot(at[1] - want[1]);
            assert!(off_m < CLOSE_M, "{body:?} along {way:?}: {at:?}");
        }
    }

    struct Flat;

    impl Ground for Flat {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }
    }

    const AT: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    fn to(x: f32, y: f32) -> Position {
        Position { x, y, z: 0.0 }
    }

    const BODY: CharacterBody = CharacterBody {
        x: 2.0,
        y: 0.0,
        feet_m: 0.0,
        radius_m: 0.5,
        height_m: 1.8,
        half_line_m: [0.0, 0.0],
    };

    /// The ground with `BODY` on it, for a standing player.
    fn among_body(characters: &[CharacterBody]) -> AmongCharacters<'_, Flat> {
        AmongCharacters {
            ground: &Flat,
            characters,
            player_height_m: CapsuleShape::Default.height_m(),
        }
    }

    /// The capsules touch where a step into the character ends, and no more 5 cm off, or over it.
    #[test]
    fn a_player_at_the_end_of_a_step_into_a_character_touches_it() {
        const OFF_M: f32 = 0.05;
        const OVER_M: f32 = 2.0;
        let bodies = [BODY];
        let among = among_body(&bodies);
        let touch_x = BODY.x - BODY.radius_m - PLAYER_RADIUS_M;
        assert!(among.touches(to(touch_x, 0.0)));
        assert!(!among.touches(to(touch_x - OFF_M, 0.0)));
        let over = Position {
            z: OVER_M,
            ..to(touch_x, 0.0)
        };
        assert!(!among.touches(over));
    }

    /// A wall test of a step from `from` to `to`, with the capsule's radius ahead of it.
    fn step_wall(from: Position, to: Position) -> Option<[f32; 2]> {
        let characters = [BODY];
        let ground = among_body(&characters);
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let length = dx.hypot(dy);
        let reach = (length + PLAYER_RADIUS_M) / length;
        ground.wall(
            from,
            Position {
                x: from.x + dx * reach,
                y: from.y + dy * reach,
                z: to.z,
            },
        )
    }

    /// The normal points out of the body: `expected` within a rounding.
    fn assert_normal(normal: Option<[f32; 2]>, expected: [f32; 2]) {
        let normal = normal.expect("a wall");
        assert!(
            (normal[0] - expected[0]).abs() < 1e-4 && (normal[1] - expected[1]).abs() < 1e-4,
            "{normal:?}"
        );
    }

    #[test]
    fn a_step_into_a_character_meets_its_capsule_at_both_radii() {
        // The capsules touch 0.91 m from the body's centre: at x 1.09.
        assert_normal(step_wall(AT, to(1.2, 0.0)), [-1.0, 0.0]);
        assert_eq!(step_wall(AT, to(1.0, 0.0)), None, "short of it");
        assert_eq!(step_wall(AT, to(0.0, 1.0)), None, "beside it");
        let characters = [BODY];
        assert_eq!(
            among_body(&characters).height_at(5.0, 5.0),
            Some(0.0),
            "the level's ground"
        );
    }

    /// A step that goes away from a point is as far from it as its start, to the last bit: a
    /// mob's step away from the player inside the stop distance is kept (a dodge's root, 2.5 m,
    /// was cut to 2.2 m when rounding found the step 1e-7 m nearer).
    #[test]
    fn a_step_away_is_exactly_as_far_as_its_start() {
        let player: [f32; 2] = [100.0, 1_002.0];
        let from: [f32; 2] = [100.748_68, 1_001.482_7];
        let away = [102.568_99, 1_000.225];
        let start_m = (from[0] - player[0]).hypot(from[1] - player[1]);
        assert_eq!(segments_apart_m(from, away, player, player), start_m);
    }

    /// A lying body (the earth wolf's at scale 1.25: radius 0.875 m, half line 0.5625 m along
    /// +x) is met at the end of its line head on and at its radius from the side.
    #[test]
    fn a_lying_character_is_met_along_its_whole_line() {
        const HALF_LINE_M: f32 = 0.5625;
        const RADIUS_M: f32 = 0.875;
        let wolf = CharacterBody {
            x: 3.0,
            y: 0.0,
            radius_m: RADIUS_M,
            half_line_m: [HALF_LINE_M, 0.0],
            ..BODY
        };
        let characters = [wolf];
        let ground = among_body(&characters);
        let head_on_m = HALF_LINE_M + RADIUS_M + PLAYER_RADIUS_M;
        let stop_x = wolf.x - head_on_m;
        let reach = |from: Position, to: Position| {
            let (dx, dy) = (to.x - from.x, to.y - from.y);
            let length = dx.hypot(dy);
            let scale = (length + PLAYER_RADIUS_M) / length;
            ground.wall(
                from,
                Position {
                    x: from.x + dx * scale,
                    y: from.y + dy * scale,
                    z: to.z,
                },
            )
        };
        assert_normal(reach(AT, to(stop_x + 0.05, 0.0)), [-1.0, 0.0]);
        assert_eq!(
            reach(AT, to(stop_x - 0.05, 0.0)),
            None,
            "short of its line's end"
        );
        // From the side, at the line's middle: its radius only.
        let side_m = RADIUS_M + PLAYER_RADIUS_M;
        let beside = Position {
            x: wolf.x,
            y: -3.0,
            z: 0.0,
        };
        assert_normal(reach(beside, to(wolf.x, -side_m + 0.05)), [0.0, -1.0]);
        assert_eq!(reach(beside, to(wolf.x, -side_m - 0.05)), None);
        // Along its side, outside its radius: not met.
        let along = Position {
            x: 0.0,
            y: side_m + 0.05,
            z: 0.0,
        };
        assert_eq!(reach(along, to(6.0, side_m + 0.05)), None);
        assert!((wolf.middle_distance_m(wolf.x + 2.0, 0.0) - (2.0 - HALF_LINE_M)).abs() < 1e-5);
    }

    /// The house roof of the live run of 2026-12-11: mobs inside the house, 4.9 m under the
    /// roof, held the player on it.
    #[test]
    fn a_character_above_or_under_the_player_s_capsule_is_not_met() {
        const UNDER_ROOF_M: f32 = 4.9;
        let step = |feet_m: f32| {
            let characters = [CharacterBody { feet_m, ..BODY }];
            let ground = among_body(&characters);
            ground.wall(
                Position {
                    z: UNDER_ROOF_M,
                    ..AT
                },
                Position {
                    x: 4.0,
                    y: 0.0,
                    z: UNDER_ROOF_M,
                },
            )
        };
        assert_eq!(step(0.0), None, "under the roof");
        let over_head_m = UNDER_ROOF_M + CapsuleShape::Default.height_m() + 0.1;
        assert_eq!(step(over_head_m), None, "over the head");
        assert_normal(step(UNDER_ROOF_M - 1.0), [-1.0, 0.0]);
        assert_normal(step(UNDER_ROOF_M + 1.0), [-1.0, 0.0]);
    }

    /// Before, only the step's end counted, inside the body's own radius: these steps went
    /// through.
    #[test]
    fn a_step_past_a_character_s_side_or_through_it_whole_meets_its_capsule() {
        const SIDE_M: f32 = 0.7;
        let side = step_wall(to(0.0, SIDE_M), to(4.0, SIDE_M)).expect("a wall");
        assert!(
            side[0] < 0.0 && side[1] > 0.0,
            "out of the body toward the step: {side:?}"
        );
        assert_eq!(
            step_wall(to(0.0, 1.0), to(4.0, 1.0)),
            None,
            "past it, the capsules apart"
        );
        assert_normal(step_wall(AT, to(4.0, 0.0)), [-1.0, 0.0]);
    }

    /// Flat ground under a low rock: every upright line over the feet meets it.
    struct UnderRock;

    impl Ground for UnderRock {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }

        fn first_solid(&self, from: Position, _: Position) -> Option<(Position, Option<u64>)> {
            Some((from, None))
        }
    }

    /// Before, the level's solids were lost here: the live player's capsule fitted in a rock and
    /// walked in under its top.
    #[test]
    fn the_level_s_solids_still_stop_the_capsule_among_the_characters() {
        let ground = AmongCharacters {
            ground: &UnderRock,
            characters: &[],
            player_height_m: CapsuleShape::Default.height_m(),
        };
        assert_eq!(ground.first_solid(AT, to(0.0, 0.0)), Some((AT, None)));
        assert!(!crate::character::capsule_fits(
            &ground,
            AT,
            CapsuleShape::Default
        ));
    }

    #[test]
    fn a_step_in_a_character_leaves_it_freely_and_goes_no_deeper() {
        assert_eq!(step_wall(to(1.9, 0.0), to(1.0, 0.0)), None, "out of it");
        assert_normal(step_wall(to(1.3, 0.0), to(1.6, 0.0)), [-1.0, 0.0]);
    }
}
