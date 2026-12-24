// SPDX-License-Identifier: AGPL-3.0-or-later
//! The client's third-person camera that a bot sends in its input records (mask bit 7): the
//! camera on its boom behind the place the server told the bot last, along the bot's view. The
//! bot never computes its body: the camera follows the server's place, as the client's camera
//! follows the body the server moves.
//!
//! The values are retail's (movement study 2026-09-20, the retail newchar and open world
//! captures): the camera is the body moved back along the view by the boom (horizontally
//! `boom × cos(pitch)`), [`SHOULDER_RIGHT_M`] to the right of the body and [`CAMERA_RISE_M`] plus
//! `boom × sin(pitch)` above its feet. The bot knows no velocity of its body, so it sends the
//! camera of a still body (retail's camera trails a moving body by about 0.06 s of its motion).

use nw_messages::InputPosition;

/// How far the camera sits to the right of the body, m (Observed: the side offset of the
/// retail camera from the retail own place, median 0.50 m over 14,584 newchar samples).
pub const SHOULDER_RIGHT_M: f32 = 0.50;
/// How far the camera sits above the feet besides the boom's rise, m (Observed: retail resting
/// camera height above the own place less `boom × sin(pitch)`, median 1.679 m over 2,492
/// tutorial and 1.686 m over 5,071 open world samples).
pub const CAMERA_RISE_M: f32 = 1.685;
/// The bot's boom, m: 4.00 m, one of the retail resting booms (Observed: the retail resting
/// booms of the newchar capture gather at 3.00, 4.00, 5.00, 6.00 and 7.00 m; the client's
/// `libs/camera/gamecamera.xml` `DynamicCamera`: `Distance` 2.0 plus a zoom stepped by 1.0).
pub const BOOM_M: f32 = 4.0;

/// The yaw from `from` to `to` in the ground plane, radians: 0 faces north (+y), positive
/// turns west (the client's view yaw, input record bit 6).
pub fn yaw_toward(from: [f32; 2], to: [f32; 2]) -> f32 {
    (-(to[0] - from[0])).atan2(to[1] - from[1])
}

/// The yaw and the pitch that put the middle of the view of a body at `from` (its feet) on `to`:
/// the camera sits on its boom to the right of the body and above it, so the ray through the
/// middle of the view starts there.
pub fn aim_at(from: [f32; 3], to: [f32; 3]) -> [f32; 2] {
    let flat = (to[0] - from[0]).hypot(to[1] - from[1]).max(BOOM_M);
    [
        yaw_toward([from[0], from[1]], [to[0], to[1]]) + (SHOULDER_RIGHT_M / flat).asin(),
        ((from[2] + CAMERA_RISE_M - to[2]) / flat).atan(),
    ]
}

/// The forward and the right unit vectors of `yaw` in the ground plane.
pub fn yaw_axes(yaw: f32) -> ([f32; 2], [f32; 2]) {
    let (sin, cos) = yaw.sin_cos();
    ([-sin, cos], [cos, sin])
}

/// The camera of a still body at `body` (x, y, z in metres) looking with `yaw` and `pitch`
/// (positive looks down) on the boom [`BOOM_M`]; `None` when it lies outside the input's height
/// range.
pub fn camera_of(body: [f32; 3], yaw: f32, pitch: f32) -> Option<InputPosition> {
    let (forward, right) = yaw_axes(yaw);
    let level = pitch.cos();
    InputPosition::from_metres(
        body[0] - BOOM_M * forward[0] * level + SHOULDER_RIGHT_M * right[0],
        body[1] - BOOM_M * forward[1] * level + SHOULDER_RIGHT_M * right[1],
        body[2] + CAMERA_RISE_M + BOOM_M * pitch.sin(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOSE: f32 = 0.01;

    #[test]
    fn an_aimed_view_passes_through_the_target() {
        let (body, target) = ([100.0, 200.0, 50.0], [112.0, 209.0, 47.0]);
        let [yaw, pitch] = aim_at(body, target);
        let (forward, right) = yaw_axes(yaw);
        let camera: [f32; 3] = std::array::from_fn(|axis| match axis {
            2 => body[2] + CAMERA_RISE_M + BOOM_M * pitch.sin(),
            _ => body[axis] - BOOM_M * forward[axis] * pitch.cos() + SHOULDER_RIGHT_M * right[axis],
        });
        let away = [target[0] - camera[0], target[1] - camera[1]];
        assert!((away[0] * right[0] + away[1] * right[1]).abs() < CLOSE);
        let ahead = away[0] * forward[0] + away[1] * forward[1];
        assert!((camera[2] - ahead * pitch.tan() - target[2]).abs() < 0.2);
    }

    #[test]
    fn the_camera_sits_behind_right_of_and_above_the_body() {
        let body = [100.0, 200.0, 50.0];
        let camera = camera_of(body, 0.0, 0.0).expect("in range");
        assert!((camera.x - (body[0] + SHOULDER_RIGHT_M)).abs() < CLOSE);
        assert!((camera.y - (body[1] - BOOM_M)).abs() < CLOSE);
        assert!((camera.z() - (body[2] + CAMERA_RISE_M)).abs() < 0.02);
    }

    #[test]
    fn the_yaw_toward_a_point_faces_it() {
        let yaw = yaw_toward([0.0, 0.0], [-1.0, 0.0]);
        let (forward, _) = yaw_axes(yaw);
        assert!((forward[0] + 1.0).abs() < CLOSE && forward[1].abs() < CLOSE);
    }
}
