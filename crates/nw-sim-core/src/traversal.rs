// SPDX-License-Identifier: AGPL-3.0-or-later
//! The obstacles a player's body may climb ahead of it: the character controller's traversal
//! detection (step-up, vault, mantle), which the player's script and its body read.
//!
//! The detection limits are the client's `slices/player.dynamicslice` `m_traversalRaycastParams`
//! (Observed). The mantle runs the client's casts (`FUN_14415f540`). For the step-up
//! (`FUN_1441601e0`) and the vault (`FUN_144160ad0`) the floors and walls of the [`Ground`] stand
//! in for them (Inferred): a face is a wall at half the obstacle's rise, a top is the floor there.

use crate::character::{PLAYER_CAPSULE_LINE_M, PLAYER_RADIUS_M, WALL_HEIGHT_M};
use crate::movement::{Ground, Position};
use nw_formats::mannequin_motion::Traversal;
use nw_world::collision_index::FLOOR_SEARCH_ABOVE_M;

/// The radius of the spheres the detection casts, m (`m_sphereRadius` 0.14).
pub(crate) const TRAVERSAL_SPHERE_RADIUS_M: f32 = 0.14;
/// How far over the highest detection height the high cast runs, m (`m_sphereCastBuffer` 0.14).
pub(crate) const TRAVERSAL_SPHERE_BUFFER_M: f32 = 0.14;
/// How far along its way the controller looks for a step-up or a vault, m
/// (`m_stepUpDetectionRange` 0.75, `m_vaultDetectionRange` 0.75; the client casts its sphere
/// that far, `FUN_1441601e0`).
pub(crate) const STEP_UP_DETECTION_RANGE_M: f32 = 0.75;
/// The lowest top a step-up or a vault detects over the feet, m (`m_stepUpMinDetectionHeight`
/// 0.25, `m_vaultMinDetectionHeight` 0.25).
const STEP_UP_MIN_HEIGHT_M: f32 = 0.25;
/// The highest top a step-up or a vault detects over the feet, m ([`WALL_HEIGHT_M`],
/// `m_stepUpMaxDetectionHeight` 1.3, `m_vaultMaxDetectionHeight` 1.3).
const STEP_UP_MAX_HEIGHT_M: f32 = WALL_HEIGHT_M;
/// The height over the feet of the high cast, m: the highest detection height and the buffer.
/// Observed in the client (`FUN_1441601e0`): a solid that the cast meets within the range ends
/// the step-up.
pub(crate) const STEP_UP_HIGH_CAST_M: f32 = WALL_HEIGHT_M + TRAVERSAL_SPHERE_BUFFER_M;
/// The thinnest and thickest obstacle a vault crosses, m (`m_vaultMinDistance` 0.2,
/// `m_vaultMaxDistance` 1.75).
const VAULT_MIN_LENGTH_M: f32 = 0.2;
/// See [`VAULT_MIN_LENGTH_M`].
const VAULT_MAX_LENGTH_M: f32 = 1.75;
/// How far the vault's landing may lie from the feet's height, m
/// (`m_vaultMaxLandingHeightDiff` 0.2). Inferred: the landing is the floor a capsule radius past
/// the obstacle's far side, measured against the feet before the vault.
const VAULT_MAX_LANDING_DIFF_M: f32 = 0.2;
/// How far along its way the controller looks for a mantle, m (`m_mantleDetectionRange` 1.0).
const MANTLE_DETECTION_RANGE_M: f32 = 1.0;
/// The radius of the mantle's cast up over the feet, m (`m_mantleAscentCastRadius` 0.2).
const MANTLE_ASCENT_CAST_RADIUS_M: f32 = 0.2;
/// The radius of the mantle's ledge cast, m (`m_mantleLedgeCastRadius` 0.5).
const MANTLE_LEDGE_CAST_RADIUS_M: f32 = 0.5;
/// The lowest and highest top a mantle detects over the feet, m (`m_mantlingMinDetectionHeight`
/// 1.2, `m_mantlingMaxDetectionHeight` 3.0).
const MANTLE_MIN_HEIGHT_M: f32 = 1.2;
/// See [`MANTLE_MIN_HEIGHT_M`].
const MANTLE_MAX_HEIGHT_M: f32 = 3.0;
/// How high over the feet or the top the mantle's casts of a free way run, m: the buffer and the
/// body's radius (`FUN_14415f540`, params +0x0c and +0x64; `FUN_144166fd0` sets the latter from
/// the controller's shape).
const MANTLE_FREE_WAY_M: f32 = TRAVERSAL_SPHERE_BUFFER_M + PLAYER_RADIUS_M;
/// The least up part of a mantle top's normal (`m_minSlopeAngleDot`, param +0x6c, set by
/// `FUN_14415c980`).
const MANTLE_TOP_MIN_UP: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// How near a cast body comes to a solid that it meets, m. Inferred: an own choice.
const CAST_SKIN_M: f32 = 0.001;
/// The least approach to a solid, m per m of the cast, that can meet it. Inferred: an own choice.
const CAST_MIN_APPROACH: f32 = 0.001;
/// How often a cast steps up to the nearest solid. Inferred: an own choice.
const CAST_STEPS: u8 = 32;
/// How far past the step's edge the middle of the standing space lies, m
/// (`m_platformCenterDistance` 0.25; client `FUN_144168a60`).
const PLATFORM_CENTER_M: f32 = 0.25;
/// How far from the middle the standing space's samples lie, m (`m_platformSphereRadius` 0.3).
const PLATFORM_RADIUS_M: f32 = 0.3;
/// How far the floor at a sample may lie from the step's top, m (`m_platformHeightThreshold`
/// 0.35).
pub(crate) const PLATFORM_HEIGHT_M: f32 = 0.35;
/// How high over the step's top the standing space's casts start down, m: twice the buffer and
/// the samples' radius (client `FUN_144168a60`).
const PLATFORM_CAST_ABOVE_M: f32 = 2.0 * (TRAVERSAL_SPHERE_BUFFER_M + PLATFORM_RADIUS_M);
/// The standing space's samples: shares of [`PLATFORM_RADIUS_M`] along the body's way and to its
/// side from the middle (client `FUN_144168a60`: the middle, a whole and a half radius ahead, a
/// radius to each side and the two forward diagonals; its constants 0.5 at `0x147efb368` and
/// ±0.7071068 at `0x1483164d0` and `0x148316500`).
const PLATFORM_SAMPLES: [[f32; 2]; 7] = [
    [0.0, 0.0],
    [1.0, 0.0],
    [0.0, 1.0],
    [0.0, -1.0],
    [0.5, 0.0],
    [
        std::f32::consts::FRAC_1_SQRT_2,
        std::f32::consts::FRAC_1_SQRT_2,
    ],
    [
        std::f32::consts::FRAC_1_SQRT_2,
        -std::f32::consts::FRAC_1_SQRT_2,
    ],
];
/// The spacing of the samples along the way that look for a face and for the far side of a
/// top, m. Inferred: an own choice, finer than the sphere's radius.
const PROBE_STEP_M: f32 = 0.05;
/// How often the way to a face or a far side is halved to find it ([`edge_between`]).
/// Inferred: an own choice; 4 halvings leave a sixteenth of [`PROBE_STEP_M`].
const EDGE_HALVINGS: u8 = 4;

/// An obstacle the body may climb.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Ledge {
    /// How far the obstacle's face lies from the middle of the body along its way, m.
    pub face_m: f32,
    /// How high its top stands over the feet, m.
    pub rise_m: f32,
    /// How far its top runs along the way before it drops (a vault's obstacle), m; `None` for a
    /// step-up's or a mantle's.
    pub length_m: Option<f32>,
    /// The way into the face, a unit vector in the ground plane.
    pub into_face: [f32; 2],
    /// How high the landing past a vault's obstacle lies over the feet, m; 0 for one under them
    /// and for a step-up or a mantle (Observed: `FUN_144160ad0`).
    pub landing_m: f32,
}

impl Ledge {
    /// How far the detection's sphere travels to the face, m.
    /// Inferred: the sphere starts at the middle of the body and stops a radius short of the face.
    #[must_use]
    pub fn reach_m(self) -> f32 {
        (self.face_m - TRAVERSAL_SPHERE_RADIUS_M).max(0.0)
    }
}

/// The obstacles of each traversal type ahead of a body ([`TraversalFacts::ahead`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TraversalFacts {
    /// The step-up's obstacle.
    pub step_up: Option<Ledge>,
    /// The vault's obstacle.
    pub vault: Option<Ledge>,
    /// The mantle's obstacle.
    pub mantle: Option<Ledge>,
}

impl TraversalFacts {
    /// The obstacles of `ground` ahead of a body whose feet stand at `feet` and whose way is
    /// `way` (a unit vector in the ground plane; a zero way finds none). The face of the first
    /// two is the first
    /// place along the way, within the mantle's range, where the floor stands at least the
    /// step-up's lowest height over the feet and a wall stands at half that rise. Its rise is
    /// then measured against each type's own limits (Observed params, Inferred tests):
    /// - a step-up: [`STEP_UP_MIN_HEIGHT_M`] to [`STEP_UP_MAX_HEIGHT_M`] within
    ///   [`STEP_UP_DETECTION_RANGE_M`], the high cast free, the top holds the body;
    /// - a vault: the same heights and range, the high cast free, a top [`VAULT_MIN_LENGTH_M`] to
    ///   [`VAULT_MAX_LENGTH_M`] long, and a landing past it within [`VAULT_MAX_LANDING_DIFF_M`]
    ///   of the feet's height;
    /// - a mantle: the client's casts ([`mantle_ahead`]).
    #[must_use]
    pub fn ahead(ground: &(impl Ground + ?Sized), feet: Position, way: [f32; 2]) -> Self {
        let mantle = mantle_ahead(ground, feet, way);
        let Some(Face {
            edge,
            rise_m,
            into_face,
        }) = face_ahead(ground, feet, way)
        else {
            return Self {
                mantle,
                ..Self::default()
            };
        };
        let face_m = (edge.x - feet.x).hypot(edge.y - feet.y);
        let ledge = Ledge {
            face_m,
            rise_m,
            length_m: None,
            into_face,
            landing_m: 0.0,
        };
        let top_m = feet.z + rise_m;
        let within = |range_m: f32| ledge.reach_m() <= range_m;
        let low = (STEP_UP_MIN_HEIGHT_M..=STEP_UP_MAX_HEIGHT_M).contains(&rise_m)
            && within(STEP_UP_DETECTION_RANGE_M)
            && high_cast_free(ground, feet, way);
        let step_up = (low && top_holds_body(ground, edge, way, top_m)).then_some(ledge);
        let vault = low
            .then(|| vault_top(ground, feet, edge, way, top_m))
            .flatten()
            .map(|top| Ledge {
                length_m: Some(top.length_m),
                landing_m: top.landing_m.max(0.0),
                ..ledge
            });
        Self {
            step_up,
            vault,
            mantle,
        }
    }

    /// The obstacle of the type `traversal`.
    #[must_use]
    pub const fn of(self, traversal: Traversal) -> Option<Ledge> {
        match traversal {
            Traversal::StepUp => self.step_up,
            Traversal::Vault => self.vault,
            Traversal::Mantle => self.mantle,
            Traversal::Invalid => None,
        }
    }
}

/// The point `distance_m` along `way` from `from`, at `from`'s height.
fn along(from: Position, way: [f32; 2], distance_m: f32) -> Position {
    Position {
        x: from.x + way[0] * distance_m,
        y: from.y + way[1] * distance_m,
        z: from.z,
    }
}

/// The first place on the way from `from` to `to`
/// where `holds` does, found by halving the way [`EDGE_HALVINGS`] times; `to` when `holds` holds
/// at none of the halves before it.
pub(crate) fn edge_between(
    from: Position,
    to: Position,
    holds: impl Fn(&Position) -> bool,
) -> Position {
    let at = |share: f32| Position {
        x: from.x + (to.x - from.x) * share,
        y: from.y + (to.y - from.y) * share,
        z: from.z + (to.z - from.z) * share,
    };
    let (mut below, mut above) = (0.0, 1.0);
    for _ in 0..EDGE_HALVINGS {
        let middle = f32::midpoint(below, above);
        if holds(&at(middle)) {
            above = middle;
        } else {
            below = middle;
        }
    }
    at(above)
}

/// The face of an obstacle.
struct Face {
    /// Its edge, at the feet's height.
    edge: Position,
    /// How high its top stands over the feet, m.
    rise_m: f32,
    /// The way into it, a unit vector in the ground plane.
    into_face: [f32; 2],
}

/// The face of the first obstacle along `way` from `feet` within the mantle's detection range
/// and the sphere's radius.
fn face_ahead(ground: &(impl Ground + ?Sized), feet: Position, way: [f32; 2]) -> Option<Face> {
    if way == [0.0, 0.0] {
        return None;
    }
    let search_feet_m = feet.z + MANTLE_MAX_HEIGHT_M - FLOOR_SEARCH_ABOVE_M;
    let rise_at = |at: &Position| {
        ground
            .floor_at(at.x, at.y, search_feet_m)
            .map(|floor| floor - feet.z)
    };
    let rises = |at: &Position| rise_at(at).is_some_and(|rise| rise >= STEP_UP_MIN_HEIGHT_M);
    let reach_m = MANTLE_DETECTION_RANGE_M + TRAVERSAL_SPHERE_RADIUS_M;
    let samples = (reach_m / PROBE_STEP_M).ceil() as u16;
    let mut before = feet;
    for sample in 1..=samples {
        let at = along(feet, way, (f32::from(sample) * PROBE_STEP_M).min(reach_m));
        if let Some(rise_m) = rise_at(&at).filter(|rise| *rise >= STEP_UP_MIN_HEIGHT_M) {
            let face = |position: Position| Position {
                z: feet.z + rise_m / 2.0,
                ..position
            };
            if let Some([normal_x, normal_y]) = ground.wall(face(feet), face(at)) {
                return Some(Face {
                    edge: edge_between(before, at, rises),
                    rise_m,
                    into_face: [-normal_x, -normal_y],
                });
            }
        }
        before = at;
    }
    None
}

/// The mantle ahead of a body whose feet stand at `feet` and whose way is `way`: the ledge, not
/// the top a metre ahead. Observed (`FUN_14415f540`), in the client's order:
/// - a sphere down at the full range, from [`MANTLE_MAX_HEIGHT_M`] and the sphere's buffer and
///   radius over the feet until its underside is [`MANTLE_MIN_HEIGHT_M`] over them, finds a top
///   that is no steeper than [`MANTLE_TOP_MIN_UP`];
/// - a sphere up over the feet, the buffer behind them, to a body's height over the top is free;
/// - a sphere at the top's height from there towards the top meets the ledge ahead of the body;
/// - the ledge holds a body that moves against its normal (`m_checkMantleStandingSpace`);
/// - the body itself is free from over the feet to past the ledge.
fn mantle_ahead(ground: &(impl Ground + ?Sized), feet: Position, way: [f32; 2]) -> Option<Ledge> {
    if way == [0.0, 0.0] {
        return None;
    }
    let over = |at: Position, height_m: f32| Position {
        z: at.z + height_m,
        ..at
    };
    let sphere = |from: Position, to: Position, radius_m: f32| Cast {
        from,
        to,
        line_m: 0.0,
        radius_m,
        way,
    };
    let ahead = along(feet, way, MANTLE_DETECTION_RANGE_M);
    let cast_from_m = MANTLE_MAX_HEIGHT_M + TRAVERSAL_SPHERE_BUFFER_M + TRAVERSAL_SPHERE_RADIUS_M;
    let down = sphere(
        over(ahead, cast_from_m),
        over(ahead, MANTLE_MIN_HEIGHT_M + TRAVERSAL_SPHERE_RADIUS_M),
        TRAVERSAL_SPHERE_RADIUS_M,
    );
    let top = down.meets(ground)?;
    if top.normal[2] < MANTLE_TOP_MIN_UP {
        return None;
    }
    let behind = along(feet, way, -TRAVERSAL_SPHERE_BUFFER_M);
    let at_top = |at: Position| Position {
        z: top.point.z,
        ..at
    };
    let up = sphere(
        over(behind, MANTLE_FREE_WAY_M),
        over(at_top(behind), MANTLE_FREE_WAY_M + PLAYER_CAPSULE_LINE_M),
        MANTLE_ASCENT_CAST_RADIUS_M,
    );
    if up.meets(ground).is_some() {
        return None;
    }
    let ledge = sphere(at_top(behind), top.point, MANTLE_LEDGE_CAST_RADIUS_M).meets(ground)?;
    let [ahead_x, ahead_y] = [ledge.point.x - feet.x, ledge.point.y - feet.y];
    let into_face = [-ledge.normal[0], -ledge.normal[1]];
    let level = into_face[0].hypot(into_face[1]);
    if ahead_x * way[0] + ahead_y * way[1] < 0.0
        || level == 0.0
        || !top_holds_body(ground, ledge.point, into_face, ledge.point.z)
    {
        return None;
    }
    let body = Cast {
        from: over(at_top(feet), MANTLE_FREE_WAY_M + PLAYER_RADIUS_M),
        to: over(
            along(ledge.point, way, 2.0 * PLATFORM_RADIUS_M),
            MANTLE_FREE_WAY_M + PLAYER_RADIUS_M,
        ),
        line_m: PLAYER_CAPSULE_LINE_M,
        radius_m: PLAYER_RADIUS_M,
        way,
    };
    body.meets(ground).is_none().then(|| Ledge {
        face_m: ahead_x.hypot(ahead_y),
        rise_m: ledge.point.z - feet.z,
        length_m: None,
        into_face: into_face.map(|axis| axis / level),
        landing_m: 0.0,
    })
}

/// An upright capsule, or a sphere, that moves in a straight line: the client's shape casts.
#[derive(Debug, Clone, Copy)]
struct Cast {
    /// Where the lower end of its middle line starts.
    from: Position,
    /// Where that end stops.
    to: Position,
    /// The length of its middle line, m; none for a sphere.
    line_m: f32,
    /// Its radius, m.
    radius_m: f32,
    /// The way of the body that casts it, along which it feels the ground's height.
    way: [f32; 2],
}

/// What a [`Cast`] meets.
#[derive(Debug, Clone, Copy)]
struct Meeting {
    /// Where it touches.
    point: Position,
    /// The unit vector from there to the cast shape's middle line.
    normal: [f32; 3],
}

impl Cast {
    /// The first thing of `ground` it meets: a solid of the level or the ground itself.
    /// Characters are none (Inferred: the mantle ends on level geometry).
    fn meets(&self, ground: &(impl Ground + ?Sized)) -> Option<Meeting> {
        let solid = self.solid_met(ground);
        let level = self.ground_met(ground);
        let first = match (solid, level) {
            (Some(solid), Some(level)) if level.0 < solid.0 => level,
            (solid, level) => solid.or(level)?,
        };
        Some(first.1)
    }

    /// Its whole way, m.
    fn length_m(&self) -> f32 {
        (self.to.x - self.from.x)
            .hypot(self.to.y - self.from.y)
            .hypot(self.to.z - self.from.z)
    }

    /// The lower end of its middle line `gone_m` along its way of `length_m`.
    fn at(&self, gone_m: f32, length_m: f32) -> Position {
        let share = gone_m / length_m;
        Position {
            x: self.from.x + (self.to.x - self.from.x) * share,
            y: self.from.y + (self.to.y - self.from.y) * share,
            z: self.from.z + (self.to.z - self.from.z) * share,
        }
    }

    /// The first solid of the level it meets, and how far along its way, m. It steps as far as
    /// the nearest solid ahead allows until it touches one.
    fn solid_met(&self, ground: &(impl Ground + ?Sized)) -> Option<(f32, Meeting)> {
        let length_m = self.length_m();
        if length_m <= CAST_SKIN_M {
            return None;
        }
        let direction = [
            (self.to.x - self.from.x) / length_m,
            (self.to.y - self.from.y) / length_m,
            (self.to.z - self.from.z) / length_m,
        ];
        let mut contacts = Vec::new();
        let mut gone_m = 0.0;
        for step in 0..CAST_STEPS {
            let low = self.at(gone_m, length_m);
            let high = Position {
                z: low.z + self.line_m,
                ..low
            };
            contacts.clear();
            ground.capsule_contacts([low, high], self.radius_m, length_m - gone_m, &mut contacts);
            let (free_m, nearest) = contacts
                .iter()
                .filter(|contact| !contact.of_character)
                .filter_map(|contact| {
                    if step == 0 && contact.gap_m < -CAST_SKIN_M {
                        return Some((0.0, contact));
                    }
                    let approach: f32 = -direction
                        .iter()
                        .zip(contact.normal)
                        .map(|(way, normal)| way * normal)
                        .sum::<f32>();
                    (approach > CAST_MIN_APPROACH)
                        .then(|| (contact.gap_m.max(0.0) / approach, contact))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))?;
            if free_m <= CAST_SKIN_M {
                let [x, y, z] = nearest.point;
                return Some((
                    gone_m,
                    Meeting {
                        point: Position { x, y, z },
                        normal: nearest.normal,
                    },
                ));
            }
            gone_m += free_m;
            if gone_m > length_m {
                return None;
            }
        }
        None
    }

    /// Where it meets the ground itself ([`Ground::height_at`]), and how far along its way, m.
    /// Inferred: the ground's profile along [`Self::way`], sampled each [`PROBE_STEP_M`], stands
    /// in for its faces.
    fn ground_met(&self, ground: &(impl Ground + ?Sized)) -> Option<(f32, Meeting)> {
        let length_m = self.length_m();
        if self.from.x == self.to.x && self.from.y == self.to.y {
            // the ground has no roof over a cast that goes up
            if self.to.z >= self.from.z {
                return None;
            }
            let (over_m, touch) = self.ground_over(ground, self.from)?;
            let gone_m = (-over_m).max(0.0);
            let low = Position {
                z: self.from.z - gone_m,
                ..self.from
            };
            return (gone_m <= length_m).then(|| (gone_m, self.touching(low, touch)));
        }
        let touches = |at: &Position| {
            self.ground_over(ground, *at)
                .is_some_and(|(over_m, _)| over_m >= 0.0)
        };
        let samples = (length_m / PROBE_STEP_M).ceil() as u16;
        let mut before = self.from;
        for sample in 0..=samples {
            let at = self.at((f32::from(sample) * PROBE_STEP_M).min(length_m), length_m);
            if touches(&at) {
                let low = edge_between(before, at, touches);
                let (_, touch) = self.ground_over(ground, low)?;
                let gone_m = (low.x - self.from.x).hypot(low.y - self.from.y);
                return Some((gone_m, self.touching(low, touch)));
            }
            before = at;
        }
        None
    }

    /// How far the ground stands over the underside of its lower sphere around `low`, m, at the
    /// place where it stands highest over it, and that place.
    fn ground_over(
        &self,
        ground: &(impl Ground + ?Sized),
        low: Position,
    ) -> Option<(f32, Position)> {
        let samples = (self.radius_m / PROBE_STEP_M).ceil() as i16;
        (-samples..=samples)
            .filter_map(|sample| {
                let across_m = self.radius_m * f32::from(sample) / f32::from(samples);
                let at = along(low, self.way, across_m);
                let height_m = ground.height_at(at.x, at.y)?;
                let under_m = (self.radius_m * self.radius_m - across_m * across_m)
                    .max(0.0)
                    .sqrt();
                Some((height_m - (low.z - under_m), Position { z: height_m, ..at }))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// The meeting of its lower sphere around `low` with the ground at `point`.
    fn touching(&self, low: Position, point: Position) -> Meeting {
        Meeting {
            point,
            normal: [
                (low.x - point.x) / self.radius_m,
                (low.y - point.y) / self.radius_m,
                (low.z - point.z) / self.radius_m,
            ],
        }
    }
}

/// Whether the high cast of a body at `feet` along `way` is free: no solid of `ground` on it
/// ([`STEP_UP_HIGH_CAST_M`] over the feet, [`STEP_UP_DETECTION_RANGE_M`] and the sphere's radius
/// along the way).
pub(crate) fn high_cast_free(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    way: [f32; 2],
) -> bool {
    let high = |reach_m: f32| Position {
        z: feet.z + STEP_UP_HIGH_CAST_M,
        ..along(feet, way, reach_m)
    };
    let high_cast_m = STEP_UP_DETECTION_RANGE_M + TRAVERSAL_SPHERE_RADIUS_M;
    ground.first_solid(high(0.0), high(high_cast_m)).is_none()
}

/// Whether the top at `top_m` past the edge `edge` holds a body that moves along `way` (its
/// standing space, `m_stepUpCheckStandingSpace`, `FUN_144168a60`): at each of
/// [`PLATFORM_SAMPLES`] around the middle [`PLATFORM_CENTER_M`] past the edge, the first floor
/// down from [`PLATFORM_CAST_ABOVE_M`] over the top lies within [`PLATFORM_HEIGHT_M`] of the top.
pub(crate) fn top_holds_body(
    ground: &(impl Ground + ?Sized),
    edge: Position,
    way: [f32; 2],
    top_m: f32,
) -> bool {
    let middle = along(edge, way, PLATFORM_CENTER_M);
    let across_m = way[0].hypot(way[1]);
    let side = [way[1] / across_m, -way[0] / across_m];
    let search_feet_m = top_m + PLATFORM_CAST_ABOVE_M - FLOOR_SEARCH_ABOVE_M;
    PLATFORM_SAMPLES.iter().all(|[along_share, across]| {
        let x = middle.x + (way[0] * along_share + side[0] * across) * PLATFORM_RADIUS_M;
        let y = middle.y + (way[1] * along_share + side[1] * across) * PLATFORM_RADIUS_M;
        ground
            .floor_at(x, y, search_feet_m)
            .is_some_and(|floor| (floor - top_m).abs() <= PLATFORM_HEIGHT_M)
    })
}

/// The top of a vault's obstacle.
struct VaultTop {
    /// How far it runs along the way, m.
    length_m: f32,
    /// How high the landing past it lies over the feet, m.
    landing_m: f32,
}

/// The vault's top from the edge `edge` along `way`: it ends at the first place within
/// [`VAULT_MAX_LENGTH_M`] where the floor drops more than [`PLATFORM_HEIGHT_M`] below the top at
/// `top_m`, when it is at least [`VAULT_MIN_LENGTH_M`] and the landing a capsule radius past it
/// lies within [`VAULT_MAX_LANDING_DIFF_M`] of the feet at `feet`; `None` otherwise.
fn vault_top(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    edge: Position,
    way: [f32; 2],
    top_m: f32,
) -> Option<VaultTop> {
    let search_feet_m = top_m + PLATFORM_HEIGHT_M - FLOOR_SEARCH_ABOVE_M;
    let floor = |at: &Position| ground.floor_at(at.x, at.y, search_feet_m);
    let drops = |at: &Position| floor(at).is_none_or(|floor| floor < top_m - PLATFORM_HEIGHT_M);
    let samples = (VAULT_MAX_LENGTH_M / PROBE_STEP_M).ceil() as u16;
    let mut before = edge;
    for sample in 1..=samples {
        let at = along(
            edge,
            way,
            (f32::from(sample) * PROBE_STEP_M).min(VAULT_MAX_LENGTH_M),
        );
        if drops(&at) {
            let far = edge_between(before, at, drops);
            let length_m = (far.x - edge.x).hypot(far.y - edge.y);
            let landing = along(far, way, PLAYER_RADIUS_M);
            let landing_m = floor(&landing)? - feet.z;
            return (length_m >= VAULT_MIN_LENGTH_M && landing_m.abs() <= VAULT_MAX_LANDING_DIFF_M)
                .then_some(VaultTop {
                    length_m,
                    landing_m,
                });
        }
        before = at;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::BlockAhead;

    const EAST: [f32; 2] = [1.0, 0.0];

    fn feet_at(x: f32) -> Position {
        Position { x, y: 0.0, z: 0.0 }
    }

    const CLOSE: f32 = 0.05;

    #[test]
    fn a_long_waist_high_top_is_a_step_up_and_no_vault_or_mantle() {
        let ground = BlockAhead {
            height: 1.14,
            length: None,
        };
        let facts = TraversalFacts::ahead(&ground, feet_at(0.5), EAST);
        let step_up = facts.step_up.expect("a step-up");
        assert!((step_up.face_m - 0.5).abs() < CLOSE, "{step_up:?}");
        assert!((step_up.rise_m - 1.14).abs() < CLOSE);
        assert_eq!(facts.vault, None, "no drop past the top");
        assert_eq!(facts.mantle, None, "under the mantle's lowest height");
    }

    #[test]
    fn a_thin_fence_with_a_landing_is_a_vault_with_its_length() {
        let ground = BlockAhead {
            height: 0.9,
            length: Some(0.3),
        };
        let facts = TraversalFacts::ahead(&ground, feet_at(0.5), EAST);
        let vault = facts.vault.expect("a vault");
        let length = vault.length_m.expect("its length");
        assert!((length - 0.3).abs() < CLOSE, "{length}");
        assert_eq!(facts.step_up, None, "the thin top holds no body");
    }

    /// A ledge whose face at [`BlockAhead::FACE_X`] stands `face_m` high and whose top then
    /// rises evenly to `top_m` over `slope_m` east.
    struct SlopedLedge {
        face_m: f32,
        top_m: f32,
        slope_m: f32,
    }

    impl Ground for SlopedLedge {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            let into_m = x - BlockAhead::FACE_X;
            Some(if into_m < 0.0 {
                0.0
            } else {
                self.face_m + (self.top_m - self.face_m) * (into_m / self.slope_m).min(1.0)
            })
        }

        fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
            let face_top_m = self.height_at(to.x, to.y).unwrap_or_default();
            (from.x < BlockAhead::FACE_X && to.x >= BlockAhead::FACE_X && from.z < face_top_m)
                .then_some([-1.0, 0.0])
        }
    }

    #[test]
    fn a_mantle_ends_where_the_ledge_cast_meets_a_slope() {
        // Live 2026-12-09: records 5419 (a face 1.33 m high whose top rises 0.45 m over the
        // first 0.3 m) and 7756 (in a jump, a step 0.9 m over the feet, then a slope to 1.8 m).
        // The client mantled both; measured from the face's foot, the standing space lay too
        // far under the top.
        const TOP_M: f32 = 1.8;
        let cases = [
            (
                SlopedLedge {
                    face_m: 1.33,
                    top_m: TOP_M,
                    slope_m: 0.3,
                },
                0.5,
            ),
            (
                SlopedLedge {
                    face_m: 0.9,
                    top_m: TOP_M,
                    slope_m: 0.6,
                },
                0.4,
            ),
        ];
        for (ledge, face_ahead_m) in cases {
            let mantle =
                TraversalFacts::ahead(&ledge, feet_at(BlockAhead::FACE_X - face_ahead_m), EAST)
                    .mantle
                    .expect("a mantle");
            assert!(
                mantle.rise_m > ledge.face_m && mantle.rise_m < TOP_M,
                "the ledge cast touches the slope under the top: {mantle:?}"
            );
            assert!(
                mantle.face_m >= face_ahead_m - CLOSE,
                "the edge on the face or up its slope: {mantle:?}"
            );
        }
    }

    #[test]
    fn a_top_from_the_lowest_mantle_height_is_a_mantle() {
        // live 2026-12-21, record 4561: the client mantled a top 1.32 m over the feet
        let mantle = |height| {
            let ground = BlockAhead::endless(height);
            TraversalFacts::ahead(&ground, feet_at(0.2), EAST).mantle
        };
        assert!(mantle(1.32).is_some());
        assert!(mantle(MANTLE_MIN_HEIGHT_M - CLOSE).is_none());
    }

    #[test]
    fn a_wall_two_metres_high_is_a_mantle_within_a_metre() {
        let ground = BlockAhead {
            height: 2.0,
            length: None,
        };
        assert!(
            TraversalFacts::ahead(&ground, feet_at(0.2), EAST)
                .mantle
                .is_some()
        );
        assert_eq!(
            TraversalFacts::ahead(&ground, feet_at(-0.5), EAST),
            TraversalFacts::default(),
            "out of the mantle's range"
        );
        assert_eq!(
            TraversalFacts::ahead(
                &BlockAhead {
                    height: 3.5,
                    length: None
                },
                feet_at(0.5),
                EAST
            ),
            TraversalFacts::default(),
            "over the mantle's highest top"
        );
    }

    #[test]
    fn a_body_with_no_way_finds_no_obstacle() {
        let ground = BlockAhead {
            height: 1.0,
            length: None,
        };
        assert_eq!(
            TraversalFacts::ahead(&ground, feet_at(0.5), [0.0, 0.0]),
            TraversalFacts::default()
        );
    }
}
