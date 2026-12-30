// SPDX-License-Identifier: AGPL-3.0-or-later
//! How a mount on the ground goes over a low solid (a fence, a curb, a crate, a rock).
//!
//! The client's controller ignores a contact with the level that is higher over the feet than a
//! limit (`FUN_141741b30`), and pushes a body out of what it is in at twice the depth per second
//! (`FUN_1410da990`). So a horse goes into a low solid and rises to its top bit by bit, where a
//! body on foot does so only at one of at most 0.4 m (`character::low_step_normal`).
//!
//! **Observed** in the client trace of 2026-12-23: records 5868 to 5873 and 6041 to 6050 (no way,
//! the rise is the push alone) and the 81 rising records of 2941 to 6101.

use nw_world::collision_index::MAX_WALKABLE_SLOPE_DEG;

use crate::character::{
    CapsuleShape, FACE_SIDE_M, LEAST_DEPTH_M, PLAYER_RADIUS_M, POINT_BOTTOM_M, PUSH_OUT_PER_S,
    SAME_PLANE_COS, capsule_line, dot,
};
use crate::movement::{CapsuleContact, Ground, Position};

/// How high over the feet a contact no longer stops the body, m (the player's controller config
/// `m_ignoreEnvironmentCollisionCeilingHeight`).
const RIDE_OVER_M: f32 = 0.56;
/// How high over the feet the top of a solid that the body goes into may be, m. Observed: the
/// highest that the client's horse went into. What it does at a higher one is Unknown, so that one
/// stops the body.
const RIDE_TOP_M: f32 = 0.9;
/// The upward part of the normal of a contact on an upright face, at most.
const UPRIGHT_UP: f32 = 0.01;
/// How far the body rises on a solid per metre of its way. Observed: the best fit of the
/// 81 rising records, 0.02 m off the client per record. The client's rule for it is Unknown.
const RISE_PER_M: f32 = 0.29;

/// The top of the solid of `contact`, where the floor search from `feet` finds one.
fn top_of(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    contact: &CapsuleContact,
) -> Option<f32> {
    let across = contact.normal[0].hypot(contact.normal[1]);
    if across <= f32::EPSILON {
        return None;
    }
    let [x, y, z] = contact.point;
    [FACE_SIDE_M, -FACE_SIDE_M]
        .into_iter()
        .filter_map(|side_m| {
            ground.round_floor_at(
                x + contact.normal[0] / across * side_m,
                y + contact.normal[1] / across * side_m,
                feet.z,
                POINT_BOTTOM_M,
                POINT_BOTTOM_M,
            )
        })
        .filter(|top| *top >= z - FACE_SIDE_M)
        .reduce(f32::min)
}

/// Whether a mount with its feet at `feet` goes on through the side of `contact`, one of its
/// `contacts`: its solid's top is high enough, and the contact reaches that high (an upright face
/// does), or the mount is in the solid already. Observed (client trace 2026-12-23): it went into
/// solids so at records 2980, 5796, 5844 and 5857, and a slanted wall that it touched 0.37 m over
/// the feet held it (4704 to 4714). Never a character's body.
pub(crate) fn rides_over(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    contact: &CapsuleContact,
    contacts: &[CapsuleContact],
) -> bool {
    let ridden_top = |contact: &CapsuleContact| {
        top_of(ground, feet, contact)
            .filter(|top| (RIDE_OVER_M..=RIDE_TOP_M).contains(&(top - feet.z)))
    };
    let Some(top) = ridden_top(contact).filter(|_| !contact.of_character()) else {
        return false;
    };
    let reaches = contact.point[2] > feet.z + RIDE_OVER_M || contact.normal[2].abs() < UPRIGHT_UP;
    reaches
        || contacts.iter().any(|other| {
            other.gap_m <= -LEAST_DEPTH_M
                && !other.of_character()
                && ridden_top(other).is_some_and(|other| (other - top).abs() <= FACE_SIDE_M)
        })
}

/// Whether `contact` lies in the plane of a walkable face that the body is in, as another of
/// `contacts` meets that face: the edge between two triangles of one flat floor, such as a ramp,
/// and no rim of a solid. That floor lifts the body by itself. Observed (patched client trace
/// 2026-12-29, records 25427 to 25457, a town stair ramp of 38.7 degrees at 6487, 8426): the
/// client's horse went on up the ramp, 0.18 m a record; ours took such an edge for a low solid,
/// rose 0.09 m a record, sank 0.3 m into the ramp and stood there for 28 records.
fn on_face_in_body(contact: &CapsuleContact, contacts: &[CapsuleContact]) -> bool {
    let walkable_up = MAX_WALKABLE_SLOPE_DEG.to_radians().cos();
    contacts.iter().any(|face| {
        !face.of_character()
            && face.gap_m <= -LEAST_DEPTH_M
            && face.face[2] >= walkable_up
            && dot(face.normal, face.face) >= SAME_PLANE_COS
            && dot(face.face, contact.face) >= SAME_PLANE_COS
            && dot(
                [0, 1, 2].map(|axis| contact.point[axis] - face.point[axis]),
                face.face,
            )
            .abs()
                <= FACE_SIDE_M
    })
}

/// The height of a mount's feet after a record of `dt_s` seconds from `from` to `to` in or over a
/// solid that lifts it; `None` where none does, or where the floor rises no steeper than a slope
/// it walks up.
pub(crate) fn climbed_height(
    ground: &(impl Ground + ?Sized),
    from: Position,
    to: Position,
    dt_s: f32,
) -> Option<f32> {
    let feet = Position { z: from.z, ..to };
    let way = [to.x - from.x, to.y - from.y];
    let way_m = way[0].hypot(way[1]);
    let slope = MAX_WALKABLE_SLOPE_DEG.to_radians();
    // the depth, the way it climbs on and the top
    let under = ground
        .round_floor_at(feet.x, feet.y, feet.z, POINT_BOTTOM_M, POINT_BOTTOM_M)
        .filter(|top| top - feet.z > (way_m * slope.tan()).max(LEAST_DEPTH_M))
        .map(|top| (top - feet.z, way_m, top));
    let mut contacts = Vec::new();
    ground.capsule_contacts(
        capsule_line(feet, CapsuleShape::Mount),
        PLAYER_RADIUS_M,
        -LEAST_DEPTH_M,
        &mut contacts,
    );
    let edges = contacts
        .iter()
        .filter(|contact| !contact.of_character())
        .filter(|contact| contact.gap_m <= -LEAST_DEPTH_M && contact.normal[2] < slope.cos())
        .filter(|contact| !on_face_in_body(contact, &contacts))
        .filter_map(|contact| {
            let top = top_of(ground, feet, contact)?;
            let [x, y, up] = contact.normal;
            // its round bottom rolls up on its whole way, its side only on the way into the solid
            let climbs_m = if up > 0.0 {
                way_m
            } else {
                -(way[0] * x + way[1] * y).min(0.0)
            };
            (up > 0.0 || top - contact.point[2] <= FACE_SIDE_M).then_some((
                -contact.gap_m,
                climbs_m,
                top,
            ))
        });
    let (depth_m, climbs_m, top) = edges
        .chain(under)
        .reduce(|a, b| (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)))?;
    let rise_m = PUSH_OUT_PER_S * depth_m.min(PLAYER_RADIUS_M) * dt_s + RISE_PER_M * climbs_m;
    let height_m = top.min(from.z + rise_m);
    let over_terrain = ground
        .height_at(to.x, to.y)
        .is_none_or(|terrain| height_m > terrain);
    over_terrain.then_some(height_m)
}
