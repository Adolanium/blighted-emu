// SPDX-License-Identifier: AGPL-3.0-or-later
//! The level collision file (level-collision note 2026-09-20): the solid shapes of a level that
//! a player's character collides with, as the client builds them from the level data.
//!
//! Each placed entity with a `GameRigidBodyComponent`, or with the engine's static physics and a
//! mesh or primitive collider, whose collision filter blocks the `Player` filter is a [`Body`]:
//! one shape of its physics asset (`.rnr`) or of its own collision shape, placed in the world.
//! The solids of the mobs' `AI` filter differ a little: [`LevelCollision::ai_bodies`] block only
//! the mobs, [`LevelCollision::player_only`] only the players. The level designers' navigation
//! marks are [`NavMark`]s. Shapes are kept once in [`LevelCollision::geometries`]
//! and shared by the bodies that place them. The solids of slices that a spawner places later
//! (an encounter's fog wall, an event's walls: not on initialize) are kept apart as
//! [`DeferredSlice`]s, which the server adds while it shows them. The level entity that places
//! each body of the level as it loads is a [`BodyEntity`]: what a shot that meets the body names.
//! A body of the level as it loads that stands in one state of its entity only (a gatherable's
//! `Healthy` or `Depleted` entity, a solid that a timeline moves) is a [`StatedBody`]: the server
//! leaves it out while its entity is in the other state.
//! The file is the shared header of
//! `nw_content::container` with magic `NWCO`, then a postcard body of one [`LevelCollision`].
//! [`crate::collision_index::CollisionIndex`] answers the floor and ray queries.

use std::path::Path;

use nw_content::container::{
    ContainerError, ContainerSpec, decode_value, encode_value, read_file, write_file,
};
use nw_content::layout::{COLLISION, ContentLayout};
use nw_formats::rigid::{Vec3, cross, dot, sub};
use serde::{Deserialize, Serialize};

pub use nw_formats::rnr::{Affine, IDENTITY_AFFINE};

/// First 4 bytes of every collision file.
pub const COLLISION_MAGIC: [u8; 4] = *b"NWCO";
/// Current collision file format version.
pub const COLLISION_FORMAT_VERSION: u16 = 1;
/// Version of the record types. Raise it when a type in this module changes; the golden test
/// fails until it is raised.
pub const COLLISION_SCHEMA_VERSION: u32 = 9;
/// Header fields of the collision file.
pub const COLLISION_CONTAINER: ContainerSpec = ContainerSpec {
    magic: COLLISION_MAGIC,
    format_version: COLLISION_FORMAT_VERSION,
    schema_hash: COLLISION_SCHEMA_VERSION,
};
/// A point is on a hull face when it is this near the face's plane, m (our choice: well under
/// the millimetre of the asset data).
const HULL_PLANE_TOLERANCE_M: f32 = 1e-4;
/// Rows of an [`Affine`].
const ROWS: usize = 3;

/// The solid shapes of one level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LevelCollision {
    /// The level folder name.
    pub level: String,
    /// Each shape once, in its own space.
    pub geometries: Vec<Geometry>,
    /// The placed shapes of the level as it loads.
    pub bodies: Vec<Body>,
    /// The solids of the slices that spawners place later, each where its spawner places it.
    pub deferred: Vec<DeferredSlice>,
    /// The placed shapes that block the mobs' `AI` filter and not the `Player` filter.
    pub ai_bodies: Vec<Body>,
    /// The bodies (by index into [`Self::bodies`]) that block the `Player` filter and not the
    /// `AI` filter.
    pub player_only: Vec<u32>,
    /// The level designers' navigation marks of the level as it loads.
    pub nav_marks: Vec<NavMark>,
    /// The level entity of each body of [`Self::bodies`] that one places, by body index in
    /// increasing order ([`Self::entity_of`]).
    pub entities: Vec<BodyEntity>,
    /// The bodies of [`Self::bodies`] and [`Self::ai_bodies`] that stand in one state of their
    /// level entity only, sorted by body ([`Self::stands_of`]).
    pub stated: Vec<StatedBody>,
    /// The level entities whose harvest plays a timeline that turns some of their stated solids
    /// off and on or moves the players out of a gap, sorted by entity ([`Self::timeline_of`]).
    pub timelines: Vec<StateTimeline>,
}

/// What the timelines that a level entity's harvest plays do to the solids: when they turn
/// some of its stated solids ([`StatedBody`], standing while it is healthy) off and on, and
/// where they move the players in a volume.
///
/// A timeline clip `DeactivateEntity` or `ActivateEntity` turns the entity its layer binds off
/// or on from the clip's start, and the entity stays so until another clip turns it.
/// Observed (timeline `gimmick_breakingwallscannon_01` of the Fire Cannon, which plays from the
/// gather's end): layer `Debris_Collision` holds a `DeactivateEntity` clip of the wall
/// (`Scratchrock_Mine_Debris` and its static collider) from 2.45 s and an `ActivateEntity`
/// clip from 29.8 s; layer `Debris_Reset_Player_Teleport` holds an `ActivateEntity` clip of the
/// slice's `Teleporter_Volume` (inactive as the level loads) from 29.65 s and a
/// `DeactivateEntity` clip from 29.85 s. The volume is a detection cylinder of the players
/// (`OnlyPlayerTarget`) whose teleport component names the slice's `Player_Teleporter_Point`.
/// Inferred: a clip turns its entity for good, not only until its end, since each layer turns
/// its entity back with a clip of the other kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateTimeline {
    /// The entity's GDE id ([`Stands::entity`]).
    pub entity: u64,
    /// The stated solids that a timeline turns, by their turns; the entity's other stated
    /// solids go at the harvest.
    pub solids: Vec<TimedSolids>,
    /// The volumes whose players a timeline moves.
    pub teleports: Vec<GapTeleport>,
}

/// Stated solids of a [`StateTimeline`] that a timeline turns at the same times.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedSolids {
    /// The bodies, each a [`StatedBody`] that stands while the entity is healthy.
    pub bodies: Vec<BodySource>,
    /// When they turn, by time.
    pub turns: Vec<SolidsTurn>,
}

/// A turn of [`TimedSolids`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SolidsTurn {
    /// Seconds from the harvest.
    pub at_s: f32,
    /// Whether they stand from then on.
    pub stands: bool,
}

/// A volume of a [`StateTimeline`] whose players go to a point while it is on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GapTeleport {
    /// Seconds from the harvest from which and until which the volume is on.
    pub on_s: [f32; 2],
    /// The volume in the world.
    pub volume: crate::dungeon_scripts::Detector,
    /// Where a player in it goes (world metres): the place of the entity its teleport component
    /// names.
    pub to: [f32; 3],
}

/// A body of the level as it loads that stands only while its level entity is in one gatherable
/// state ([`Stands`]).
///
/// A slice with a gatherable controller holds a `Healthy` and a `Depleted` entity, and a solid in
/// each stands only in that state, as in a [`DeferredSlice`] (level-collision note section 5.2).
/// A solid that a timeline of its slice moves (an entity a `LayerEntityAssignments` of its
/// timeline binds) stands while its entity is healthy and is gone while the entity is depleted.
/// Observed (retail `12a_msq_08_destroyrune`, own places 93.8 to 98 s): the Fire Cannon's
/// timeline binds the wall's `Scratchrock_Mine_Debris` and its static collider (layer
/// `Debris_Collision`, clips 2.45 to 29.8 s and 29.8 to 30 s), and the player walked through
/// the wall 2 to 4 s after the cannon fired, while the cannon was depleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatedBody {
    /// The body.
    pub body: BodySource,
    /// When it stands.
    pub stands: Stands,
}

/// The level entity whose state a [`StatedBody`] follows, and the state it stands in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stands {
    /// The entity's GDE id: a capital's ([`crate::capitals::capital_id`]), a spawned slice's
    /// ([`crate::slice_data::spawned_gde_id`]) or a distribution row's
    /// ([`crate::slice_data::distribution_gde_id`]).
    pub entity: u64,
    /// The state it stands in.
    pub state: SliceState,
}

/// The level entity that places a body of [`LevelCollision::bodies`]: a capital, or a slice that
/// a capital's slice spawns as the level loads.
///
/// Observed (findings `2026-11-13-outpost-rush-turrets.md`, helpers B15 and B19): a retail turret
/// shot that meets the level names its GDE id as the 2720 target with hit volume `ff`
/// (`opr_que_and_lost` 54 shots on `d2667a566f022663`, the capital id of the OPR Vertical outer
/// perimeter wall `opr_vertical_outer_perimeter_5112…`; `0975e411d7be28b3`, the capital
/// `opr_vertical_capturepoint_fort_1`), and the projectile state names it as its
/// `collidedWithGDEId`. A capital's id is [`crate::capitals::capital_id`] (tag 3); a spawned
/// slice's is its packed place [`crate::slice_data::spawned_gde_id`] (tag 7, GDE id note
/// section 4: the Reekwater targets `58…`, `02…` and `86d05b09352aba87` differ in the asset bits
/// only, three slices on one place). The solids of the region chunks and of the trees and stones
/// of `region.distribution` belong to no entity of either kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BodyEntity {
    /// The body, by index into [`LevelCollision::bodies`].
    pub body: u32,
    /// The entity's GDE id (the facet entity the client knows it by).
    pub id: u64,
}

/// A level designer's navigation mark (the navigation obstacle mesh component, `m_navArea` 0
/// `UNWALKABLE` or 3 `UNWALKABLE_SOLID`): where a mob has no floor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NavMark {
    /// What the mark takes away.
    pub kind: NavMarkKind,
    /// Its shape, by index into [`LevelCollision::geometries`].
    pub geometry: u32,
    /// World from the shape's space.
    pub place: Affine,
}

/// What a navigation mark takes away from the mobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NavMarkKind {
    /// No floor inside the shape (`m_meshSource` 6, its own inline shapes: a town gate).
    NoFloorVolume,
    /// No floor on top of the solid (`m_meshSource` 3, the rigid body of its entity).
    NoFloorTop,
}

/// Which characters a solid blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SolidFor {
    /// It blocks the `Player` filter.
    pub player: bool,
    /// It blocks the mobs' `AI` filter.
    pub ai: bool,
}

impl SolidFor {
    /// It blocks anyone.
    pub const fn any(self) -> bool {
        self.player || self.ai
    }
}

/// The filter a collision query takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryFilter {
    /// A player's character.
    Player,
    /// A mob.
    Ai,
}

/// Where a body of [`LevelCollision::stated_bodies_for`] is in its level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BodySource {
    /// A body of [`LevelCollision::bodies`], by index.
    Level(u32),
    /// A body of [`LevelCollision::ai_bodies`], by index.
    AiOnly(u32),
}

/// A quest trigger volume (finding "trigger volumes"): an entity with an
/// `ObjectiveDetectionVolumeComponent` (`m_targetTag`, the `TargetTag` a `TaskTriggerArea` names)
/// and a `DetectionVolumeComponent` (its query shape, `m_shape`), as the level's quest volume
/// file holds it ([`crate::quest_volumes`]).
///
/// The shape's sizes are world metres and `place` has no scale: the level data stores the query
/// shape with the entity's scale already in it (Observed, build 25810808: each sphere's
/// `m_radius` is its engine sphere's `Radius` times the entity's scale, each `m_aabb` is the half
/// size of the world bounding box of the engine box at the entity's scale and turn).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestVolume {
    /// Its `m_targetTag`.
    pub tag: String,
    /// Its shape in its own space: a box or a sphere.
    pub shape: Geometry,
    /// World from the shape's space: a turn and a move, no scale.
    pub place: Affine,
}

/// Steps of the search for the point of a body's middle line nearest to a volume: the distance
/// to a convex shape has one low along a line, and each step keeps two thirds of the line, so
/// 40 steps of a 0.8 m line end within a nanometre.
const BODY_SEARCH_STEPS: usize = 40;
/// The thirds of a search step.
const SEARCH_THIRDS: f32 = 3.0;

impl QuestVolume {
    /// Whether the world point `point` is inside the volume.
    pub fn contains(&self, point: Vec3) -> bool {
        shape_contains(&self.shape, &self.place, point)
    }

    /// The centre of the volume in the world.
    pub fn centre(&self) -> Vec3 {
        transform_point(&self.place, [0.0; ROWS])
    }

    /// Whether a standing body with its feet at the world point `feet` reaches into the volume:
    /// a capsule of radius `radius` around a line `line` long that starts a radius above the
    /// feet (a character's physics capsule).
    ///
    /// Observed (1,109 ends of `TaskTriggerArea` steps in 1,220 retail ledgers, the player's own
    /// place at the step's end against the volume of the step's tag): many steps ended with the
    /// place of the feet outside the volume, up to 0.5 m beside a box and up to 1.5 m under its
    /// bottom (79 ends), so the body counts and not the place of the feet. With this capsule
    /// (the player slice's: radius 0.41 m, line 0.8 m) the body is in the volume at 1,024 ends,
    /// within 0.5 m of it at 50, and 0.5 to 1.9 m from it at 33 (2 more have a stale place).
    /// Which body shape retail tests is Unknown; the capsule is Inferred.
    pub fn holds_body(&self, feet: Vec3, radius: f32, line: f32) -> bool {
        let centre = self.centre();
        let reach = shape_reach(&self.shape) + line + radius + radius;
        let apart = sub(feet, centre);
        if dot(apart, apart) > reach * reach {
            return false;
        }
        let Some(inverse) = invert(&self.place) else {
            return false;
        };
        let mut low = transform_point(&inverse, [feet[0], feet[1], feet[2] + radius]);
        let mut high = transform_point(&inverse, [feet[0], feet[1], feet[2] + radius + line]);
        let along = |from: Vec3, to: Vec3, share: f32| -> Vec3 {
            std::array::from_fn(|axis| from[axis] + (to[axis] - from[axis]) * share)
        };
        for _ in 0..BODY_SEARCH_STEPS {
            let lower = along(low, high, 1.0 / SEARCH_THIRDS);
            let upper = along(low, high, 2.0 / SEARCH_THIRDS);
            if shape_distance(&self.shape, lower) <= shape_distance(&self.shape, upper) {
                high = upper;
            } else {
                low = lower;
            }
        }
        shape_distance(&self.shape, low) <= radius
    }
}

/// How far the farthest point of `shape` is from its origin; 0 for a mesh or a convex solid.
fn shape_reach(shape: &Geometry) -> f32 {
    let length = |vector: Vec3| dot(vector, vector).sqrt();
    match shape {
        Geometry::Box { half_extents } => length(*half_extents),
        Geometry::Sphere { radius } => *radius,
        Geometry::Cylinder { from, to, radius } | Geometry::Capsule { from, to, radius } => {
            length(*from).max(length(*to)) + radius
        }
        Geometry::Mesh { .. } | Geometry::Convex { .. } => 0.0,
    }
}

/// How far the point `local` of the shape's space is from `shape`: 0 inside a box, a sphere, a
/// cylinder or a capsule; infinite for a mesh or a convex solid (no point is inside one,
/// [`shape_contains`]).
pub fn shape_distance(shape: &Geometry, local: Vec3) -> f32 {
    match shape {
        Geometry::Box { half_extents } => {
            let outside: Vec3 =
                std::array::from_fn(|axis| (local[axis].abs() - half_extents[axis]).max(0.0));
            dot(outside, outside).sqrt()
        }
        Geometry::Sphere { radius } => (dot(local, local).sqrt() - radius).max(0.0),
        Geometry::Cylinder { from, to, radius } => {
            let (axis, offset) = (sub(*to, *from), sub(local, *from));
            let length = dot(axis, axis).sqrt();
            if length <= 0.0 {
                return f32::INFINITY;
            }
            let along = dot(offset, axis) / length;
            let beside = (dot(offset, offset) - along * along).max(0.0).sqrt();
            let past_end = (-along).max(along - length).max(0.0);
            let past_side = (beside - radius).max(0.0);
            past_end.hypot(past_side)
        }
        Geometry::Capsule { from, to, radius } => {
            let (axis, offset) = (sub(*to, *from), sub(local, *from));
            let length_squared = dot(axis, axis);
            let share = if length_squared > 0.0 {
                (dot(offset, axis) / length_squared).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let nearest = sub(offset, axis.map(|value| value * share));
            (dot(nearest, nearest).sqrt() - radius).max(0.0)
        }
        Geometry::Mesh { .. } | Geometry::Convex { .. } => f32::INFINITY,
    }
}

/// Whether the world point `point` is inside `shape` placed by `place` (world from the shape's
/// space): a box, a sphere, a cylinder or a capsule; never inside a mesh or a convex solid.
pub fn shape_contains(shape: &Geometry, place: &Affine, point: Vec3) -> bool {
    let Some(inverse) = invert(place) else {
        return false;
    };
    let local = transform_point(&inverse, point);
    match shape {
        Geometry::Box { half_extents } => local
            .iter()
            .zip(half_extents)
            .all(|(value, half)| value.abs() <= *half),
        Geometry::Sphere { radius } => dot(local, local) <= radius * radius,
        Geometry::Cylinder { from, to, radius } => {
            let (axis, offset) = (sub(*to, *from), sub(local, *from));
            let length_squared = dot(axis, axis);
            let along = dot(offset, axis);
            if length_squared <= 0.0 || !(0.0..=length_squared).contains(&along) {
                return false;
            }
            dot(offset, offset) - along * along / length_squared <= radius * radius
        }
        Geometry::Capsule { from, to, radius } => {
            let (axis, offset) = (sub(*to, *from), sub(local, *from));
            let length_squared = dot(axis, axis);
            let share = if length_squared > 0.0 {
                (dot(offset, axis) / length_squared).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let nearest = sub(offset, axis.map(|value| value * share));
            dot(nearest, nearest) <= radius * radius
        }
        Geometry::Mesh { .. } | Geometry::Convex { .. } => false,
    }
}

/// The solids of one slice that a spawner places after the level loads.
///
/// A slice with a gatherable controller (a gate, a bridge, a blocker of a level script) holds a
/// `Healthy` and a `Depleted` entity: the entities in each stand only while the slice's entity is
/// in that gatherable state (level-collision note section 5.2; Observed: the Shattered Mountain
/// corruption bridges' floors are in `Healthy`, and the retail players stood on them only while
/// the bridge entity's gatherable state was 4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeferredSlice {
    /// The slice's asset id: its GUID.
    pub slice: [u8; 16],
    /// The slice's asset sub id.
    pub sub_id: u32,
    /// Where the spawner places the slice's origin.
    pub origin: Vec3,
    /// Its placed shapes that stand in every state (with those of the slices it spawns on
    /// initialize).
    pub bodies: Vec<Body>,
    /// Its placed shapes that stand only while it is healthy (its `Healthy` entity).
    pub healthy: Vec<Body>,
    /// Its placed shapes that stand only while it is depleted (its `Depleted` entity).
    pub depleted: Vec<Body>,
    /// Those of its shapes above that no mob stops at (a torso boss's shield, whose filter
    /// blocks the players only).
    pub passed_by_mobs: Vec<Body>,
}

/// The gatherable state of a slice's entity: which of its shapes stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SliceState {
    /// Healthy: as it spawns (gatherable state 4, a closed gate).
    Healthy,
    /// Depleted (gatherable state 8, an open gate).
    Depleted,
}

impl DeferredSlice {
    /// The placed shapes that stand while its entity is in `state`.
    pub fn bodies_in(&self, state: SliceState) -> impl Iterator<Item = &Body> {
        let of_state = match state {
            SliceState::Healthy => &self.healthy,
            SliceState::Depleted => &self.depleted,
        };
        self.bodies.iter().chain(of_state)
    }
}

/// One shape in its own space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Geometry {
    /// Triangles; a face's outside is where its corners turn counter-clockwise.
    Mesh {
        /// The points.
        points: Vec<Vec3>,
        /// The corners of each triangle.
        triangles: Vec<[u16; 3]>,
    },
    /// A box centred on the origin.
    Box {
        /// Half its size along each axis.
        half_extents: Vec3,
    },
    /// A sphere on the origin.
    Sphere {
        /// Its radius.
        radius: f32,
    },
    /// A capsule around the segment from `from` to `to`.
    Capsule {
        /// One end of the segment.
        from: Vec3,
        /// The other end.
        to: Vec3,
        /// Its radius.
        radius: f32,
    },
    /// A capped cylinder from `from` to `to`.
    Cylinder {
        /// One cap's centre.
        from: Vec3,
        /// The other cap's centre.
        to: Vec3,
        /// Its radius.
        radius: f32,
    },
    /// A convex solid: its corners and the planes of its faces (`normal · x <= distance`
    /// inside; the normal points out).
    Convex {
        /// The corners.
        points: Vec<Vec3>,
        /// The face planes: outward unit normal and distance.
        planes: Vec<[f32; 4]>,
    },
}

/// One shape placed in the world.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Body {
    /// The shape, by index into [`LevelCollision::geometries`].
    pub geometry: u32,
    /// World from the shape's space (may scale).
    pub place: Affine,
}

impl LevelCollision {
    /// The deferred slice of asset id `slice` / `sub_id` whose origin is nearest `at` and at most
    /// `within` metres from it.
    pub fn deferred_at(
        &self,
        slice: [u8; 16],
        sub_id: u32,
        at: Vec3,
        within: f32,
    ) -> Option<&DeferredSlice> {
        self.deferred
            .iter()
            .filter(|deferred| deferred.slice == slice && deferred.sub_id == sub_id)
            .map(|deferred| {
                let offset = sub(deferred.origin, at);
                (dot(offset, offset).sqrt(), deferred)
            })
            .filter(|(distance, _)| *distance <= within)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, deferred)| deferred)
    }

    /// The GDE id of the level entity that places body `body` of [`Self::bodies`]; `None` for a
    /// body of no entity.
    pub fn entity_of(&self, body: u32) -> Option<u64> {
        self.entities
            .binary_search_by_key(&body, |entity| entity.body)
            .ok()
            .map(|index| self.entities[index].id)
    }

    /// The bodies that block `filter` as the level loads, each with the state it stands in
    /// ([`Self::stated`]); `None` for a body that stands in every state.
    pub fn stated_bodies_for(&self, filter: QueryFilter) -> Vec<(Body, Option<StatedBody>)> {
        self.body_sources_for(filter)
            .map(|source| {
                let stated = self.stands_of(source).map(|stands| StatedBody {
                    body: source,
                    stands,
                });
                (self.body(source), stated)
            })
            .collect()
    }

    /// The body at `source`.
    fn body(&self, source: BodySource) -> Body {
        match source {
            BodySource::Level(index) => self.bodies[index as usize],
            BodySource::AiOnly(index) => self.ai_bodies[index as usize],
        }
    }

    /// The state the body at `source` stands in; `None` for a body that stands in every state.
    pub fn stands_of(&self, source: BodySource) -> Option<Stands> {
        self.stated
            .binary_search_by_key(&source, |stated| stated.body)
            .ok()
            .map(|index| self.stated[index].stands)
    }

    /// The timeline that the harvest of the level entity `entity` plays, when it changes the
    /// solids.
    pub fn timeline_of(&self, entity: u64) -> Option<&StateTimeline> {
        self.timelines
            .binary_search_by_key(&entity, |timeline| timeline.entity)
            .ok()
            .map(|index| &self.timelines[index])
    }

    /// Where each body of [`Self::stated_bodies_for`] is in this level, in the same order.
    pub fn body_sources_for(&self, filter: QueryFilter) -> impl Iterator<Item = BodySource> + '_ {
        let (passed, own): (std::collections::HashSet<u32>, &[Body]) = match filter {
            QueryFilter::Player => (std::collections::HashSet::new(), &[]),
            QueryFilter::Ai => (self.player_only.iter().copied().collect(), &self.ai_bodies),
        };
        (0u32..)
            .zip(&self.bodies)
            .map(|(index, _)| index)
            .filter(move |index| !passed.contains(index))
            .map(BodySource::Level)
            .chain(
                (0u32..)
                    .zip(own)
                    .map(|(index, _)| BodySource::AiOnly(index)),
            )
    }

    /// Encodes the collision with its header.
    pub fn to_bytes(&self, client_build: &str) -> Result<Vec<u8>, ContainerError> {
        encode_value(&COLLISION_CONTAINER, client_build, self)
    }

    /// Checks the header, then decodes the collision.
    pub fn from_bytes(bytes: &[u8], expected_build: &str) -> Result<Self, ContainerError> {
        decode_value(&COLLISION_CONTAINER, bytes, expected_build)
    }

    /// Writes the collision file to `path`, creating parent folders.
    pub fn save(&self, path: &Path, client_build: &str) -> Result<(), ContainerError> {
        write_file(path, &self.to_bytes(client_build)?)
    }

    /// Reads and checks the collision file of `level` of `layout`.
    pub fn load(layout: &ContentLayout, level: &str) -> Result<Self, ContainerError> {
        Self::from_bytes(
            &read_file(&layout.level_file(COLLISION, level))?,
            layout.client_build(),
        )
    }
}

/// `a` after `b`: the place of `b`'s space in the space `a` maps from.
pub fn compose(a: &Affine, b: &Affine) -> Affine {
    let mut out = [[0.0; 4]; ROWS];
    for (row, out_row) in out.iter_mut().enumerate() {
        for (column, value) in out_row.iter_mut().enumerate() {
            let mut sum: f32 = (0..ROWS).map(|k| a[row][k] * b[k][column]).sum();
            if column == ROWS {
                sum += a[row][ROWS];
            }
            *value = sum;
        }
    }
    out
}

/// The point `point` of the space `place` maps from, in the space it maps to.
pub fn transform_point(place: &Affine, point: Vec3) -> Vec3 {
    let row = |r: &[f32; 4]| r[0] * point[0] + r[1] * point[1] + r[2] * point[2] + r[3];
    [row(&place[0]), row(&place[1]), row(&place[2])]
}

/// The direction `vector` mapped by `place` (no translation).
pub fn transform_vector(place: &Affine, vector: Vec3) -> Vec3 {
    let row = |r: &[f32; 4]| r[0] * vector[0] + r[1] * vector[1] + r[2] * vector[2];
    [row(&place[0]), row(&place[1]), row(&place[2])]
}

/// The inverse of `place`, or `None` when it flattens space.
pub fn invert(place: &Affine) -> Option<Affine> {
    let m = |r: usize, c: usize| place[r][c];
    let cofactor =
        |r0: usize, r1: usize, c0: usize, c1: usize| m(r0, c0) * m(r1, c1) - m(r0, c1) * m(r1, c0);
    let determinant = m(0, 0) * cofactor(1, 2, 1, 2) - m(0, 1) * cofactor(1, 2, 0, 2)
        + m(0, 2) * cofactor(1, 2, 0, 1);
    if determinant.abs() <= f32::EPSILON * f32::EPSILON {
        return None;
    }
    let inverse_det = determinant.recip();
    let linear = [
        [
            cofactor(1, 2, 1, 2) * inverse_det,
            -cofactor(0, 2, 1, 2) * inverse_det,
            cofactor(0, 1, 1, 2) * inverse_det,
        ],
        [
            -cofactor(1, 2, 0, 2) * inverse_det,
            cofactor(0, 2, 0, 2) * inverse_det,
            -cofactor(0, 1, 0, 2) * inverse_det,
        ],
        [
            cofactor(1, 2, 0, 1) * inverse_det,
            -cofactor(0, 2, 0, 1) * inverse_det,
            cofactor(0, 1, 0, 1) * inverse_det,
        ],
    ];
    let translation = [m(0, 3), m(1, 3), m(2, 3)];
    let mut out = [[0.0; 4]; ROWS];
    for (row, out_row) in out.iter_mut().enumerate() {
        out_row[..ROWS].copy_from_slice(&linear[row]);
        out_row[ROWS] = -dot(linear[row], translation);
    }
    Some(out)
}

/// The place of a rotation quaternion `[x, y, z, w]`, a uniform `scale` and a `translation`.
pub fn place_of(rotation: [f32; 4], scale: f32, translation: Vec3) -> Affine {
    let [x, y, z, w] = rotation;
    let rows = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let mut out = [[0.0; 4]; ROWS];
    for (row, out_row) in out.iter_mut().enumerate() {
        for column in 0..ROWS {
            out_row[column] = rows[row][column] * scale;
        }
        out_row[ROWS] = translation[row];
    }
    out
}

/// The face planes of the convex hull of `points` (`normal · x <= distance` inside): every
/// plane through three of the points that has all points on its inner side, once.
pub fn hull_planes(points: &[Vec3]) -> Vec<[f32; 4]> {
    let mut planes: Vec<[f32; 4]> = Vec::new();
    for (i, &a) in points.iter().enumerate() {
        for (j, &b) in points.iter().enumerate().skip(i + 1) {
            for &c in points.iter().skip(j + 1) {
                let normal = cross(sub(b, a), sub(c, a));
                let length = dot(normal, normal).sqrt();
                if length <= f32::EPSILON {
                    continue;
                }
                let normal = [normal[0] / length, normal[1] / length, normal[2] / length];
                let distance = dot(normal, a);
                let side = |sign: f32| {
                    points
                        .iter()
                        .all(|&p| sign * (dot(normal, p) - distance) <= HULL_PLANE_TOLERANCE_M)
                };
                for sign in [1.0_f32, -1.0] {
                    if !side(sign) {
                        continue;
                    }
                    let plane = [
                        sign * normal[0],
                        sign * normal[1],
                        sign * normal[2],
                        sign * distance,
                    ];
                    let known = planes.iter().any(|known| {
                        known
                            .iter()
                            .zip(&plane)
                            .all(|(k, p)| (k - p).abs() <= HULL_PLANE_TOLERANCE_M)
                    });
                    if !known {
                        planes.push(plane);
                    }
                }
            }
        }
    }
    planes
}

#[cfg(test)]
mod tests {
    use nw_content::container::encode_container;

    use super::*;

    const BUILD: &str = "25810808";
    const TOLERANCE: f32 = 1e-5;
    /// postcard body of [`sample`]. If this test fails, the record types changed: raise
    /// `COLLISION_SCHEMA_VERSION` and replace these bytes with the new body.
    const GOLDEN_BODY: &[u8] = &[
        2, 108, 118, 6, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 1, 0, 0, 128, 63, 0,
        0, 0, 64, 0, 0, 64, 64, 2, 0, 0, 128, 64, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 63, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 64, 0, 0, 128, 63, 5, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 128, 63, 1, 1, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 32, 65, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 128, 63, 0, 0, 0, 0, 1, 129, 129, 129, 129, 129, 129, 129, 129, 129, 129, 129,
        129, 129, 129, 129, 129, 200, 1, 0, 0, 128, 63, 0, 0, 0, 64, 0, 0, 64, 64, 1, 2, 0, 0, 128,
        63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 1, 1, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 128, 63, 0, 0, 0, 0, 1, 0, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0,
        0, 0, 0, 1, 1, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128,
        63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 1, 2, 0, 0,
        128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 1, 0, 1, 1, 1, 0, 0, 128, 63, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 1, 0, 195, 164, 161, 130, 196, 179, 152, 138,
        140, 1, 1, 1, 0, 195, 164, 161, 130, 196, 179, 152, 138, 140, 1, 1, 1, 195, 164, 161, 130,
        196, 179, 152, 138, 140, 1, 1, 1, 1, 0, 2, 0, 0, 32, 64, 0, 0, 0, 238, 65, 1, 1, 0, 0, 236,
        65, 0, 0, 238, 65, 2, 0, 0, 0, 64, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 63, 0, 0,
        0, 0, 0, 0, 128, 63, 0, 0, 0, 64, 0, 0, 64, 64,
    ];
    /// The capital id of the start beach watchtower ([`crate::capitals::capital_id`]).
    const WATCHTOWER: u64 = 0x8c14_619c_4048_5243;

    /// One geometry of every kind and one body.
    fn sample() -> LevelCollision {
        LevelCollision {
            level: "lv".to_owned(),
            geometries: vec![
                Geometry::Mesh {
                    points: vec![[0.0; 3]],
                    triangles: vec![[0, 1, 0]],
                },
                Geometry::Box {
                    half_extents: [1.0, 2.0, 3.0],
                },
                Geometry::Sphere { radius: 4.0 },
                Geometry::Capsule {
                    from: [0.0; 3],
                    to: [0.0, 0.0, 1.0],
                    radius: 0.5,
                },
                Geometry::Cylinder {
                    from: [0.0; 3],
                    to: [0.0, 0.0, 2.0],
                    radius: 1.0,
                },
                Geometry::Convex {
                    points: vec![[0.0; 3]],
                    planes: vec![[0.0, 0.0, 1.0, 1.0]],
                },
            ],
            bodies: vec![Body {
                geometry: 1,
                place: [
                    [1.0, 0.0, 0.0, 10.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ],
            }],
            deferred: vec![DeferredSlice {
                slice: [0x81; 16],
                sub_id: 200,
                origin: [1.0, 2.0, 3.0],
                bodies: vec![Body {
                    geometry: 2,
                    place: IDENTITY_AFFINE,
                }],
                healthy: vec![Body {
                    geometry: 1,
                    place: IDENTITY_AFFINE,
                }],
                depleted: vec![Body {
                    geometry: 0,
                    place: IDENTITY_AFFINE,
                }],
                passed_by_mobs: vec![Body {
                    geometry: 1,
                    place: IDENTITY_AFFINE,
                }],
            }],
            ai_bodies: vec![Body {
                geometry: 2,
                place: IDENTITY_AFFINE,
            }],
            player_only: vec![0],
            nav_marks: vec![NavMark {
                kind: NavMarkKind::NoFloorTop,
                geometry: 1,
                place: IDENTITY_AFFINE,
            }],
            entities: vec![BodyEntity {
                body: 0,
                id: WATCHTOWER,
            }],
            stated: vec![StatedBody {
                body: BodySource::AiOnly(0),
                stands: Stands {
                    entity: WATCHTOWER,
                    state: SliceState::Depleted,
                },
            }],
            timelines: vec![StateTimeline {
                entity: WATCHTOWER,
                solids: vec![TimedSolids {
                    bodies: vec![BodySource::AiOnly(0)],
                    turns: vec![
                        SolidsTurn {
                            at_s: 2.5,
                            stands: false,
                        },
                        SolidsTurn {
                            at_s: 29.75,
                            stands: true,
                        },
                    ],
                }],
                teleports: vec![GapTeleport {
                    on_s: [29.5, 29.75],
                    volume: crate::dungeon_scripts::Detector {
                        shape: Geometry::Sphere { radius: 2.0 },
                        place: IDENTITY_AFFINE,
                    },
                    to: [1.0, 2.0, 3.0],
                }],
            }],
        }
    }

    /// The quest volume of the `16` search vault: a box turned a quarter turn.
    fn turned_volume() -> QuestVolume {
        QuestVolume {
            tag: "TriggerVol_16_SearchVault".to_owned(),
            shape: Geometry::Box {
                half_extents: [3.0, 4.0, 0.5],
            },
            place: [
                [0.0, -1.0, 0.0, 100.0],
                [1.0, 0.0, 0.0, 200.0],
                [0.0, 0.0, 1.0, 30.0],
            ],
        }
    }

    #[test]
    fn a_stated_body_is_found_by_where_it_is_in_the_level() {
        let level = sample();
        assert_eq!(level.stands_of(BodySource::Level(0)), None);
        assert_eq!(
            level.stands_of(BodySource::AiOnly(0)),
            Some(Stands {
                entity: WATCHTOWER,
                state: SliceState::Depleted
            })
        );
        assert_eq!(
            level.stated_bodies_for(QueryFilter::Ai),
            [(level.ai_bodies[0], Some(level.stated[0]))]
        );
    }

    #[test]
    fn a_body_names_the_level_entity_that_places_it() {
        let mut level = sample();
        assert_eq!(level.entity_of(0), Some(WATCHTOWER));
        assert_eq!(level.entity_of(1), None, "no such body");
        level.bodies.push(level.bodies[0]);
        assert_eq!(level.entity_of(1), None, "a body of no entity");
    }

    /// The bodies of `filter` in `level`, without their states.
    fn bodies_for(level: &LevelCollision, filter: QueryFilter) -> Vec<Body> {
        level
            .stated_bodies_for(filter)
            .into_iter()
            .map(|(body, _)| body)
            .collect()
    }

    #[test]
    fn the_mobs_bodies_leave_out_the_player_only_ones_and_add_their_own() {
        let level = sample();
        assert_eq!(bodies_for(&level, QueryFilter::Player), level.bodies);
        assert_eq!(bodies_for(&level, QueryFilter::Ai), level.ai_bodies);
    }

    #[test]
    fn each_body_of_a_filter_names_where_it_is_in_the_level() {
        let mut level = sample();
        let moved_body = |x: f32| Body {
            geometry: 1,
            place: [
                [1.0, 0.0, 0.0, x],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
        };
        level.bodies.extend([moved_body(20.0), moved_body(30.0)]);
        let sources = |filter| level.body_sources_for(filter).collect::<Vec<_>>();
        assert_eq!(
            sources(QueryFilter::Player),
            [0, 1, 2].map(BodySource::Level)
        );
        assert_eq!(
            sources(QueryFilter::Ai),
            [
                BodySource::Level(1),
                BodySource::Level(2),
                BodySource::AiOnly(0)
            ],
            "body 0 blocks only the players"
        );
        assert_eq!(
            bodies_for(&level, QueryFilter::Ai),
            [level.bodies[1], level.bodies[2], level.ai_bodies[0]]
        );
    }

    #[test]
    fn a_cylinder_and_a_capsule_hold_the_points_within_their_radius_along_their_axis() {
        let place = place_of([0.0, 0.0, 0.0, 1.0], 1.0, [10.0, 20.0, 30.0]);
        let cylinder = Geometry::Cylinder {
            from: [0.0; 3],
            to: [0.0, 0.0, 4.0],
            radius: 2.0,
        };
        assert!(shape_contains(&cylinder, &place, [11.5, 20.0, 33.0]));
        assert!(
            !shape_contains(&cylinder, &place, [12.5, 20.0, 33.0]),
            "out of its radius"
        );
        assert!(
            !shape_contains(&cylinder, &place, [10.0, 20.0, 35.0]),
            "above its top cap"
        );
        let capsule = Geometry::Capsule {
            from: [0.0; 3],
            to: [0.0, 0.0, 4.0],
            radius: 2.0,
        };
        assert!(
            shape_contains(&capsule, &place, [10.0, 20.0, 35.5]),
            "in its round end"
        );
        assert!(!shape_contains(&capsule, &place, [10.0, 20.0, 36.5]));
        let mesh = Geometry::Mesh {
            points: Vec::new(),
            triangles: Vec::new(),
        };
        assert!(!shape_contains(&mesh, &place, [10.0, 20.0, 30.0]));
    }

    #[test]
    fn a_quest_volume_holds_the_points_of_its_turned_box() {
        let volume = turned_volume();
        assert!(volume.contains([100.0, 200.0, 30.0]), "its centre");
        assert!(
            volume.contains([103.9, 202.9, 30.4]),
            "4 m along its turned x, 3 m along y"
        );
        assert!(
            !volume.contains([102.9, 203.9, 30.0]),
            "past its turned x half size"
        );
        assert!(!volume.contains([100.0, 200.0, 31.0]), "above it");
    }

    /// A quest volume of `shape` at (100, 200, 30), not turned.
    fn volume_of(shape: Geometry) -> QuestVolume {
        QuestVolume {
            tag: "Tag".to_owned(),
            shape,
            place: [
                [1.0, 0.0, 0.0, 100.0],
                [0.0, 1.0, 0.0, 200.0],
                [0.0, 0.0, 1.0, 30.0],
            ],
        }
    }

    /// The player's capsule: its radius and the length of its middle line, m.
    const BODY: (f32, f32) = (0.41, 0.8);

    #[test]
    fn a_box_volume_holds_a_body_that_reaches_into_it() {
        let hall = volume_of(Geometry::Box {
            half_extents: [4.0, 5.0, 0.5],
        });
        let holds = |x: f32, y: f32, z: f32| hall.holds_body([x, y, z], BODY.0, BODY.1);
        assert_eq!(hall.centre(), [100.0, 200.0, 30.0]);
        assert!(holds(100.0, 200.0, 30.0), "its centre");
        assert!(holds(104.4, 200.0, 30.0), "0.4 m outside its side");
        assert!(!holds(104.5, 200.0, 30.0), "0.5 m outside its side");
        assert!(
            !hall.contains([100.0, 200.0, 28.5]),
            "the feet are under it"
        );
        assert!(holds(100.0, 200.0, 28.5), "the body reaches up into it");
        assert!(holds(100.0, 200.0, 27.9), "the top of the head, 1.62 m up");
        assert!(!holds(100.0, 200.0, 27.8), "under its reach");
        assert!(holds(100.0, 200.0, 30.4), "the feet in its top");
        assert!(!holds(100.0, 200.0, 30.6), "the feet above it");
        assert!(!holds(104.3, 205.3, 30.0), "outside its corner");
    }

    #[test]
    fn a_turned_box_volume_holds_a_body_along_its_turn() {
        let turned = turned_volume();
        let holds = |x: f32, y: f32| turned.holds_body([x, y, 30.0], BODY.0, BODY.1);
        assert!(holds(104.3, 200.0), "4 m along world x is its y side");
        assert!(!holds(104.5, 200.0));
        assert!(holds(100.0, 203.3), "3 m along world y is its x side");
        assert!(!holds(100.0, 203.5));
    }

    #[test]
    fn a_sphere_volume_holds_a_body_within_its_radius() {
        let scene = volume_of(Geometry::Sphere { radius: 7.0 });
        let holds = |x: f32, z: f32| scene.holds_body([x, 200.0, z], BODY.0, BODY.1);
        assert!(
            holds(107.4, 29.0),
            "0.4 m outside, the centre at body height"
        );
        assert!(!holds(107.5, 29.0));
        assert!(holds(100.0, 21.4), "under it: the head reaches it");
        assert!(!holds(100.0, 21.3));
        assert!(!holds(1000.0, 30.0), "far away");
    }

    #[test]
    fn the_distance_to_a_shape_is_zero_inside_it() {
        let cylinder = Geometry::Cylinder {
            from: [0.0, 0.0, 0.0],
            to: [0.0, 0.0, 10.0],
            radius: 2.0,
        };
        assert_eq!(shape_distance(&cylinder, [1.0, 0.0, 5.0]), 0.0);
        assert!((shape_distance(&cylinder, [5.0, 0.0, 5.0]) - 3.0).abs() < 1e-5);
        assert!((shape_distance(&cylinder, [0.0, 0.0, 12.0]) - 2.0).abs() < 1e-5);
        assert!((shape_distance(&cylinder, [5.0, 0.0, 14.0]) - 5.0).abs() < 1e-5);
        let capsule = Geometry::Capsule {
            from: [0.0, 0.0, 0.0],
            to: [0.0, 0.0, 10.0],
            radius: 2.0,
        };
        assert_eq!(shape_distance(&capsule, [0.0, 0.0, 11.5]), 0.0);
        assert!((shape_distance(&capsule, [0.0, 0.0, 13.0]) - 1.0).abs() < 1e-5);
        let mesh = Geometry::Mesh {
            points: Vec::new(),
            triangles: Vec::new(),
        };
        assert!(shape_distance(&mesh, [0.0; 3]).is_infinite());
        assert!(!volume_of(mesh).holds_body([100.0, 200.0, 30.0], BODY.0, BODY.1));
    }

    #[test]
    fn a_deferred_slice_is_found_by_its_id_near_its_origin() {
        let level = sample();
        assert!(
            level
                .deferred_at([0x81; 16], 200, [1.5, 2.0, 3.0], 1.0)
                .is_some()
        );
        assert!(
            level
                .deferred_at([0x81; 16], 200, [5.0, 2.0, 3.0], 1.0)
                .is_none()
        );
        assert!(
            level
                .deferred_at([0x81; 16], 2, [1.0, 2.0, 3.0], 1.0)
                .is_none()
        );
    }

    #[test]
    fn a_deferred_slice_stands_its_state_s_shapes_with_those_of_every_state() {
        let slice = &sample().deferred[0];
        let geometries = |state| {
            slice
                .bodies_in(state)
                .map(|body| body.geometry)
                .collect::<Vec<_>>()
        };
        assert_eq!(geometries(SliceState::Healthy), [2, 1]);
        assert_eq!(geometries(SliceState::Depleted), [2, 0]);
    }

    #[test]
    fn golden_body_bytes() {
        let sample = sample();
        let body = postcard::to_allocvec(&sample).expect("encode");
        assert_eq!(body, GOLDEN_BODY, "raise COLLISION_SCHEMA_VERSION");
        let bytes = encode_container(&COLLISION_CONTAINER, BUILD, GOLDEN_BODY).expect("header");
        assert_eq!(
            LevelCollision::from_bytes(&bytes, BUILD).expect("decode"),
            sample
        );
    }

    #[test]
    fn a_saved_file_loads_the_same_and_another_build_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), BUILD);
        let path = layout.level_file(COLLISION, "lv");
        sample().save(&path, BUILD).expect("save");
        assert_eq!(LevelCollision::load(&layout, "lv").expect("load"), sample());
        let other = ContentLayout::new(dir.path(), "1");
        std::fs::create_dir_all(other.build_dir().parent().expect("content")).expect("dir");
        sample()
            .save(&other.level_file(COLLISION, "lv"), BUILD)
            .expect("save");
        assert!(LevelCollision::load(&other, "lv").is_err());
        assert!(path.ends_with("25810808/levels/lv/collision.bin"));
    }

    fn near(a: Vec3, b: Vec3) -> bool {
        a.iter().zip(&b).all(|(x, y)| (x - y).abs() < TOLERANCE)
    }

    #[test]
    fn places_compose_and_invert() {
        let quarter_turn = place_of(
            [
                0.0,
                0.0,
                std::f32::consts::FRAC_1_SQRT_2,
                std::f32::consts::FRAC_1_SQRT_2,
            ],
            2.0,
            [10.0, 0.0, 5.0],
        );
        // x turns to y and doubles, then moves.
        assert!(near(
            transform_point(&quarter_turn, [1.0, 0.0, 0.0]),
            [10.0, 2.0, 5.0]
        ));
        let up = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 1.0],
        ];
        let both = compose(&quarter_turn, &up);
        assert!(near(transform_point(&both, [0.0; 3]), [10.0, 0.0, 7.0]));
        let back = invert(&both).expect("invertible");
        assert!(near(
            transform_point(&back, transform_point(&both, [0.3, -2.0, 4.0])),
            [0.3, -2.0, 4.0]
        ));
        assert!(near(
            transform_vector(&both, [0.0, 0.0, 1.0]),
            [0.0, 0.0, 2.0]
        ));
        let flat = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0; 4]];
        assert_eq!(invert(&flat), None);
    }

    #[test]
    fn the_hull_of_a_cube_has_six_faces() {
        let corners: Vec<Vec3> = (0..8)
            .map(|bits| {
                let axis = |bit: u32| if bits & (1 << bit) == 0 { -1.0 } else { 1.0 };
                [axis(0), axis(1), axis(2)]
            })
            .collect();
        let planes = hull_planes(&corners);
        assert_eq!(planes.len(), 6, "{planes:?}");
        assert!(planes.contains(&[0.0, 0.0, 1.0, 1.0]));
        assert!(
            planes
                .iter()
                .all(|plane| (plane[3] - 1.0).abs() < TOLERANCE)
        );
    }
}
