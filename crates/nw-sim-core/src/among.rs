// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ground with the characters standing on it: each creature's body is a capsule
//! (`AICharacterCollider_*` filters, which block the player's: `default.collisionfilters`;
//! [`nw_content::creature_animations::CreatureAnimation::collider_radius_m`]), and the player's
//! capsule does not walk or attack through one. A step meets a body where the player's capsule
//! along the whole step first touches the body's capsule; a step that starts in a body leaves
//! it freely and goes no deeper in. A body above or under the player's capsule is not met.

use crate::character::PLAYER_RADIUS_M;
use crate::movement::{Ground, Position};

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
}

impl CharacterBody {
    /// Whether its capsule reaches into the heights from `low_m` to `high_m`.
    pub fn spans(&self, low_m: f32, high_m: f32) -> bool {
        self.feet_m <= high_m && self.feet_m + self.height_m >= low_m
    }
}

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
    /// The outward unit normal at the first touch of the player's capsule with a character's
    /// capsule on the line from `from` to `to`, a wall test with the capsule's
    /// [`PLAYER_RADIUS_M`] ahead of the step (`crate::character::wall_between`): the step itself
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
    fn character_wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
        let line = [to.x - from.x, to.y - from.y];
        let line_m = line[0].hypot(line[1]);
        if line_m <= f32::EPSILON {
            return None;
        }
        let way = [line[0] / line_m, line[1] / line_m];
        let step_m = (line_m - PLAYER_RADIUS_M).max(0.0);
        let (low_m, high_m) = (from.z.min(to.z), from.z.max(to.z) + self.player_height_m);
        self.characters
            .iter()
            .filter(|body| body.spans(low_m, high_m))
            .filter_map(|body| {
                let touch_m = body.radius_m + PLAYER_RADIUS_M;
                let off = [from.x - body.x, from.y - body.y];
                let from_m = off[0].hypot(off[1]);
                let point = |along_m: f32| [off[0] + way[0] * along_m, off[1] + way[1] * along_m];
                // The line's point nearest the body's centre, and the step's.
                let foot_m = -(off[0] * way[0] + off[1] * way[1]);
                let nearest = point(foot_m.clamp(0.0, step_m));
                let closest_m = nearest[0].hypot(nearest[1]);
                if from_m < touch_m {
                    // In the body: only a step deeper in meets it.
                    return (closest_m + f32::EPSILON < from_m && from_m > f32::EPSILON)
                        .then(|| (0.0, [off[0] / from_m, off[1] / from_m]));
                }
                if closest_m >= touch_m {
                    return None;
                }
                // The first touch: the line's point at `touch_m` from the centre.
                let foot = point(foot_m);
                let side_m = foot[0].hypot(foot[1]);
                let along_m = foot_m - (touch_m * touch_m - side_m * side_m).sqrt();
                let at = point(along_m);
                Some((along_m, [at[0] / touch_m, at[1] / touch_m]))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, normal)| normal)
    }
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

    fn road_share(&self, x: f32, y: f32) -> f32 {
        self.ground.road_share(x, y)
    }

    fn water_surface(&self, x: f32, y: f32, sea_level_m: f32) -> Option<f32> {
        self.ground.water_surface(x, y, sea_level_m)
    }

    fn water_flags(&self, x: f32, y: f32) -> Option<u32> {
        self.ground.water_flags(x, y)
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
    };

    /// The ground with `BODY` on it, for a standing player.
    fn among_body(characters: &[CharacterBody]) -> AmongCharacters<'_, Flat> {
        AmongCharacters {
            ground: &Flat,
            characters,
            player_height_m: CapsuleShape::Default.height_m(),
        }
    }

    /// A wall test of a step from `from` to `to`, with the capsule's radius ahead of it as
    /// `crate::character::wall_between` asks.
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
