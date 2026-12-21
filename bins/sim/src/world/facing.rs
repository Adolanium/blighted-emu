// SPDX-License-Identifier: AGPL-3.0-or-later
//! The facing the player script runner reads for a keyboard record with the strafe camera on
//! ([`super::cage::runner_facing_yaw`]), and the body's facing before its first record
//! (`Player::body_facing`): the camera's yaw, or the way an attack lunges while it moves the
//! body.
//!
//! The client's own rules (`playeractions_nav.actionlist`, `playeractions_attack.actionlist`):
//! with the strafe camera on, the keys and a block face the camera; an attack turns the body
//! before it lunges (`Character Facing Logic`: `CameraRelativeFacing` or
//! `InputRelativeFacing`), and the body faces that way after it. Every other facing, the one
//! retail sends in `rotation` to the player's own client and to the others, is the server
//! body's ([`nw_sim_core::TrackedBody::body_yaw`]).

/// The camera's yaw, or the way an attack lunges.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Facing {
    /// The yaw it faces (the camera yaw convention); `None` before its first view.
    pub(super) yaw: Option<f32>,
}

impl Facing {
    /// The facing after a record with the camera at `view_yaw` and the body lunging along
    /// `attack_yaw` ([`nw_sim_core::TrackedBody::attack_yaw`]): the lunge's way while an attack
    /// moves the body, else the camera's.
    pub(super) fn after(view_yaw: Option<f32>, attack_yaw: Option<f32>) -> Self {
        Self {
            yaw: attack_yaw.or(view_yaw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAMERA_YAW: f32 = 1.0;
    const LUNGE_YAW: f32 = 2.5;

    #[test]
    fn the_keys_face_the_camera_and_an_attack_where_it_lunges() {
        assert_eq!(Facing::after(Some(CAMERA_YAW), None).yaw, Some(CAMERA_YAW));
        assert_eq!(
            Facing::after(Some(CAMERA_YAW), Some(LUNGE_YAW)).yaw,
            Some(LUNGE_YAW)
        );
        assert_eq!(Facing::after(None, None).yaw, None, "before its first view");
    }
}
