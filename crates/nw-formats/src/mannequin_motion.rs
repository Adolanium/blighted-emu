// SPDX-License-Identifier: MIT OR Apache-2.0
//! The typed settings of the action list activities that move, turn, size or collide the body
//! (`sharedassets/springboardentitites/playerdata/cage/*.actionlist`, build 25810808).
//!
//! One [`MotionSetting`] is one `<Default .../>` or `<Conditional Name=... .../>` entry of an
//! activity ([`motion_setting`]). The client's rules for an entry (Observed, the full decompile of
//! build 25810808):
//!
//! - Each entry is read into a fresh copy of the activity's settings with the constructor's
//!   values: a `<Conditional>` does not take the values its `<Default>` sets (the
//!   `CameraRelativeMotion` activity reader `FUN_142a9f3a0` builds the default entry at activity
//!   `+0x20` and each conditional in a new `FUN_142a9de50` object; `AnimationDrivenMotion`
//!   (`FUN_142a81eb0`) and the others build theirs inline the same way). So every field here has
//!   the client's constructor value where the entry leaves it out.
//! - The conditionals are kept in file order (`FUN_142a9f3a0` appends each one at the tail of the
//!   activity's list, `+0x198`).
//! - Attribute names are found in any case (`FUN_142aa87d0` compares them through the case table
//!   `DAT_147fec0d0`): `Turnrate` is `TurnRate`.
//! - An attribute whose value does not read (a number that is no number) fails the entry: the
//!   activity reader keeps no entry for it (`FUN_142a9f3a0`: the read result's error flag
//!   `+0x28`). [`motion_setting`] then gives `None`.
//! - An enum value the client's reflection does not name ("Could not resolve enum value", for
//!   example `ModeOnExit="None"` of `ToggleTerrainAlignment`) leaves the field as it was.
//!
//! Elements of the player lists judged not body-related (not here): conditions (`If*`,
//! `HeightToGround`, `MoveSpeed`, `CameraCharacterAngle`, `IsMounted` and the rest), cameras
//! (`ActivateCamera`, `DisableCameraControls`, `DisableCameraHits`, `DisableCameraLock`,
//! `DisableCameraLockTargetChange`, `ForceCameraLock`, `ResetCamera`,
//! `SuppressVerticalCameraMovement`), animation only (`ChangeActionFragment`, `SetReactionFragment`,
//! `SetTimelineFragment`, `SetGatherFragment`, `SetInteractionFragment`, `ToggleLimbIK`,
//! `AttachItemMesh`, `SetAttachmentVisibility`, `DisableMesh`, `Mount`: it pairs the player's and
//! the mount's fragments; the mounted body moves by `UseMountMovement`), tags, inputs, stats,
//! effects, sounds, UI and items (`SetMannequinTag*`, `ClearInput`, `SetToggleInput`,
//! `ActivateVirtualInput`, `ModifyStatusEffects`, `ChangeStatMultiplier` (block stability and mana
//! cost only), stamina, mana, ammo, cooldown, audio, FX, UI, interaction, crafting, building and
//! fishing elements), and the hit reaction tables (`ReactionTableData`: the reaction picks a
//! fragment; its `AlignToDirection` turns the body through the reaction's own activities).

use serde::{Deserialize, Serialize};

use crate::mannequin::Node;

/// A vector of the action lists: x (right), y (forward), z (up), written `x,y,z`.
pub type Vec3 = [f32; 3];

/// `CharacterRelativeMovement`: keys or a forced push move the body along its own facing.
pub const CHARACTER_RELATIVE_MOVEMENT: &str = "CharacterRelativeMovement";
/// `CameraRelativeMotion`: the movement keys move the body relative to the camera.
pub const CAMERA_RELATIVE_MOTION: &str = "CameraRelativeMotion";
/// `CameraRelativeFacing`: the body turns toward the camera's facing.
pub const CAMERA_RELATIVE_FACING: &str = "CameraRelativeFacing";
/// `InputRelativeFacing`: the body turns toward the movement input.
pub const INPUT_RELATIVE_FACING: &str = "InputRelativeFacing";
/// `SlopeRelativeMotion`: the body slides down the slope it stands on.
pub const SLOPE_RELATIVE_MOTION: &str = "SlopeRelativeMotion";
/// `AnimationDrivenMotion`: the clip's root motion moves the body.
pub const ANIMATION_DRIVEN_MOTION: &str = "AnimationDrivenMotion";
/// `ModifyGravity`: scales the pull down.
pub const MODIFY_GRAVITY: &str = "ModifyGravity";
/// `DisableGravity`: no pull down (no entries).
pub const DISABLE_GRAVITY: &str = "DisableGravity";
/// `ClearMotion`: clears the body's motion.
pub const CLEAR_MOTION: &str = "ClearMotion";
/// `ReactionMotion`: the hit reaction's push moves the body.
pub const REACTION_MOTION: &str = "ReactionMotion";
/// `ApplyMoveSpeedMultiplier`: a move speed stat scales the motion.
pub const APPLY_MOVE_SPEED_MULTIPLIER: &str = "ApplyMoveSpeedMultiplier";
/// `ApplyEquipLoadMoveSpeedMultiplier`: the equip load scales the motion (no entries).
pub const APPLY_EQUIP_LOAD_MOVE_SPEED_MULTIPLIER: &str = "ApplyEquipLoadMoveSpeedMultiplier";
/// `SetHaltMotionOnCollision`: a collision head on stops the motion.
pub const SET_HALT_MOTION_ON_COLLISION: &str = "SetHaltMotionOnCollision";
/// `ResizeCharacterController`: changes the body's capsule.
pub const RESIZE_CHARACTER_CONTROLLER: &str = "ResizeCharacterController";
/// `TraversalFixUp`: puts the body on the traversal's top or end.
pub const TRAVERSAL_FIX_UP: &str = "TraversalFixUp";
/// `DisableCollision`: turns collision kinds off.
pub const DISABLE_COLLISION: &str = "DisableCollision";
/// `ToggleTerrainAlignment`: aligns the body to the terrain.
pub const TOGGLE_TERRAIN_ALIGNMENT: &str = "ToggleTerrainAlignment";
/// `AimDirectionMode`: the aim direction mode.
pub const AIM_DIRECTION_MODE: &str = "AimDirectionMode";
/// `InteractionAlignment`: moves and turns the body to the interaction's place.
pub const INTERACTION_ALIGNMENT: &str = "InteractionAlignment";
/// `MountSetDashing`: the mount dashes.
pub const MOUNT_SET_DASHING: &str = "MountSetDashing";
/// `MountSetWalking`: the mount walks.
pub const MOUNT_SET_WALKING: &str = "MountSetWalking";

/// Every activity element [`motion_setting`] reads.
pub const MOTION_ELEMENTS: &[&str] = &[
    CHARACTER_RELATIVE_MOVEMENT,
    CAMERA_RELATIVE_MOTION,
    CAMERA_RELATIVE_FACING,
    INPUT_RELATIVE_FACING,
    SLOPE_RELATIVE_MOTION,
    ANIMATION_DRIVEN_MOTION,
    MODIFY_GRAVITY,
    DISABLE_GRAVITY,
    CLEAR_MOTION,
    REACTION_MOTION,
    APPLY_MOVE_SPEED_MULTIPLIER,
    APPLY_EQUIP_LOAD_MOVE_SPEED_MULTIPLIER,
    SET_HALT_MOTION_ON_COLLISION,
    RESIZE_CHARACTER_CONTROLLER,
    TRAVERSAL_FIX_UP,
    DISABLE_COLLISION,
    TOGGLE_TERRAIN_ALIGNMENT,
    AIM_DIRECTION_MODE,
    INTERACTION_ALIGNMENT,
    MOUNT_SET_DASHING,
    MOUNT_SET_WALKING,
];

/// The `true` of a flag (any case).
const TRUE_VALUE: &str = "true";
/// The separator of a vector's parts.
const VECTOR_SEPARATOR: char = ',';
/// The parts of a vector.
const VECTOR_PARTS: usize = 3;

/// The constructor's `MovementAccuracyBonus`: none set (`DAT_14811ba40`, -101).
pub const NO_ACCURACY_BONUS: f32 = -101.0;
/// The constructor's `InheritVelocityMaxSpeed`: no cap (-1).
pub const NO_INHERIT_CAP: f32 = -1.0;
/// The constructor's `MinAnalogInputMag`.
const MIN_ANALOG_DEFAULT: f32 = 0.1;
/// The constructor's `MaxAnalogInputMag`, `BackwardsMultiplier`, `MotionMultiplier` and the
/// other plain factors.
const ONE: f32 = 1.0;
/// The constructor's `AnimationDrivenMotion` `Decel` on each axis, m/s² (`DAT_147f9feb0`).
const DRIVEN_DECEL_DEFAULT_MPS2: f32 = 20.0;
/// `ApplyMoveSpeedMultiplier`: the constructor's `ClampMax` (`0x3fc00000`).
const CLAMP_MAX_DEFAULT: f32 = 1.5;
/// `ApplyMoveSpeedMultiplier`: `ClampMin` is at most and `ClampMax` at least this
/// (`FUN_142a95290`, `DAT_147eff940`).
const CLAMP_PIVOT: f32 = 1.0;
/// `CharacterRelativeMovement` mount constructor values (`FUN_142ab2a40`).
const MOUNT_MIN_SPEED_SCALE_DEFAULT: f32 = 0.1;
const MOUNT_REVERSE_SPEED_SCALE_DEFAULT: f32 = 0.75;
const MOUNT_REVERSE_STOPPING_ACCEL_SCALE_DEFAULT: f32 = 2.0;
const MOUNT_ANGLE_TO_START_SPEED_SCALE_DEFAULT_DEG: f32 = 45.0;
/// `InputRelativeFacing`: the constructor's `ForceLeftTurnWhenAngleGreaterThan`, degrees
/// (`FUN_142b243a0`, `0x43220000`).
const FORCE_LEFT_TURN_DEFAULT_DEG: f32 = 162.0;
/// `SlopeRelativeMotion` constructor values (`FUN_142bafc00`).
const SLOPE_MIN_ANGLE_DEFAULT_DEG: f32 = 15.0;
const SLOPE_MAX_ANGLE_DEFAULT_DEG: f32 = 70.0;
const SLOPE_MAX_SPEED_DEFAULT_MPS: f32 = 10.0;
const SLOPE_MAX_YAW_OFFSET_DEFAULT_DEG: f32 = 45.0;
const SLOPE_TURN_RATE_DEFAULT: f32 = 0.2;
/// `SetHaltMotionOnCollision`: the constructor's `MaxAngleToHaltMotion`, degrees
/// (`FUN_142b87410`, `0x43250000`).
const HALT_ANGLE_DEFAULT_DEG: f32 = 165.0;
/// `AimDirectionMode`: the `MaxDist` before the entry's own (`FUN_142a89400` sets it from
/// `DAT_14838a1a4`, 100 in the file), m.
const AIM_MAX_DIST_DEFAULT_M: f32 = 100.0;
/// `InteractionAlignment` constructor values (`FUN_142b24950`).
const ALIGN_FACING_BLEND_DEFAULT_S: f32 = 0.2;
const ALIGN_POSITION_SPEED_DEFAULT: f32 = 10.0;

/// One entry's attributes, read the client's way.
/// The `Speed` attribute of a speed ramp ([`SpeedRamp`]).
const SPEED_ATTRIBUTE: &str = "Speed";

struct Entry<'a>(&'a Node);

impl Entry<'_> {
    fn text(&self, key: &str) -> Option<&str> {
        self.0.attribute_any_case(key).map(str::trim)
    }

    /// The number `key`; `default` when the entry leaves it out; `None` when it does not read.
    fn number(&self, key: &str, default: f32) -> Option<f32> {
        self.text(key)
            .map_or(Some(default), |text| text.parse().ok())
    }

    /// The whole number `key`, as [`Self::number`].
    fn whole(&self, key: &str, default: i32) -> Option<i32> {
        self.text(key)
            .map_or(Some(default), |text| text.parse().ok())
    }

    /// The flag `key`; `default` when the entry leaves it out. The client's flag reader
    /// (`FUN_142a4d030`) never refuses: a whole number (`%u`) is true when not 0, else only
    /// `true` in any case is true.
    fn flag(&self, key: &str, default: bool) -> bool {
        self.text(key).map_or(default, |text| {
            text.parse::<u32>().map_or_else(
                |_| text.eq_ignore_ascii_case(TRUE_VALUE),
                |value| value != 0,
            )
        })
    }

    /// The vector `key`, as [`Self::number`].
    fn vector(&self, key: &str, default: Vec3) -> Option<Vec3> {
        let Some(text) = self.text(key) else {
            return Some(default);
        };
        let parts: Vec<f32> = text
            .split(VECTOR_SEPARATOR)
            .map(|part| part.trim().parse().ok())
            .collect::<Option<_>>()?;
        (parts.len() == VECTOR_PARTS).then(|| [parts[0], parts[1], parts[2]])
    }

    /// The input name `key`; empty for none.
    fn input(&self, key: &str) -> String {
        self.text(key).unwrap_or_default().to_owned()
    }

    /// The enum value `key` by `of`; `default` when it is left out or not a name the client knows.
    fn choice<T>(&self, key: &str, default: T, of: fn(&str) -> Option<T>) -> T {
        self.text(key).and_then(of).unwrap_or(default)
    }

    /// The enum value `key` by `of` when the entry gives one the client knows.
    fn given<T>(&self, key: &str, of: fn(&str) -> Option<T>) -> Option<T> {
        self.text(key).and_then(of)
    }
}

/// `AnalogInputOverride` (the client's `AnalogStickInput`: `None` 0, `LeftAnalog` 1,
/// `RightAnalog` 2; `FUN_142befe60`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AnalogStick {
    /// The keys only (the constructor's).
    #[default]
    None,
    /// The left stick.
    Left,
    /// The right stick.
    Right,
}

impl AnalogStick {
    fn of(name: &str) -> Option<Self> {
        match name {
            "None" => Some(Self::None),
            "LeftAnalog" => Some(Self::Left),
            "RightAnalog" => Some(Self::Right),
            _ => None,
        }
    }
}

/// The movement input names of an entry (`ForwardInput` ... `DownInput`); empty for none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveInputs {
    /// `ForwardInput`.
    pub forward: String,
    /// `BackwardInput`.
    pub backward: String,
    /// `LeftInput`.
    pub left: String,
    /// `RightInput`.
    pub right: String,
    /// `UpInput`.
    pub up: String,
    /// `DownInput`.
    pub down: String,
}

impl MoveInputs {
    fn of(entry: &Entry<'_>) -> Self {
        Self {
            forward: entry.input("ForwardInput"),
            backward: entry.input("BackwardInput"),
            left: entry.input("LeftInput"),
            right: entry.input("RightInput"),
            up: entry.input("UpInput"),
            down: entry.input("DownInput"),
        }
    }
}

/// The analog stick part of a movement entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalogUse {
    /// `AnalogInputOverride`.
    pub stick: AnalogStick,
    /// `UseAnalogInputToModulateSpeed`: the stick's tilt scales the speed.
    pub modulates_speed: bool,
    /// `MinAnalogInputMag` (constructor 0.1).
    pub min_magnitude: f32,
    /// `MaxAnalogInputMag` (constructor 1.0).
    pub max_magnitude: f32,
}

impl AnalogUse {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        Some(Self {
            stick: entry.choice("AnalogInputOverride", AnalogStick::None, AnalogStick::of),
            modulates_speed: entry.flag("UseAnalogInputToModulateSpeed", false),
            min_magnitude: entry.number("MinAnalogInputMag", MIN_ANALOG_DEFAULT)?,
            max_magnitude: entry.number("MaxAnalogInputMag", ONE)?,
        })
    }
}

/// The speed ramp of a movement entry, per axis (x right, y forward, z up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedRamp {
    /// `Speed`, m/s (constructor 0).
    pub speed_mps: Vec3,
    /// `Accel`, m/s² (constructor 0).
    pub accel_mps2: Vec3,
    /// `Decel`, m/s² (constructor 0).
    pub decel_mps2: Vec3,
    /// `MinSpeed`, m/s (constructor 0).
    pub min_speed_mps: Vec3,
}

impl SpeedRamp {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        Some(Self {
            speed_mps: entry.vector(SPEED_ATTRIBUTE, [0.0; VECTOR_PARTS])?,
            accel_mps2: entry.vector("Accel", [0.0; VECTOR_PARTS])?,
            decel_mps2: entry.vector("Decel", [0.0; VECTOR_PARTS])?,
            min_speed_mps: entry.vector("MinSpeed", [0.0; VECTOR_PARTS])?,
        })
    }
}

/// One `CameraRelativeMotion` entry (reader `FUN_142aa87d0`, constructor `FUN_142a9de50`).
/// Not read by the client (in the data): `Forced`, `AlignVelocity` and the activity's own
/// `Decel` attribute.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraMotion {
    /// The input names.
    pub inputs: MoveInputs,
    /// `ForcedMotion`.
    pub forced_motion: bool,
    /// `UseInitialCameraRotation`.
    pub initial_camera_rotation: bool,
    /// `AllowVerticalMotion`.
    pub vertical_motion: bool,
    /// The speed ramp.
    pub ramp: SpeedRamp,
    /// `InheritVelocity`.
    pub inherit_velocity: bool,
    /// `InheritVelocityMaxSpeed`, m/s ([`NO_INHERIT_CAP`] for none).
    pub inherit_max_mps: f32,
    /// `UseAdditionalVelocity`.
    pub additional_velocity: bool,
    /// `BackwardsMultiplier` (constructor 1).
    pub backwards_multiplier: f32,
    /// The stick.
    pub analog: AnalogUse,
    /// `MovementAccuracyBonus` ([`NO_ACCURACY_BONUS`] for none).
    pub accuracy_bonus: f32,
    /// `IgnoreSlowDown`.
    pub ignore_slow_down: bool,
}

impl CameraMotion {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        Some(Self {
            inputs: MoveInputs::of(entry),
            forced_motion: entry.flag("ForcedMotion", false),
            initial_camera_rotation: entry.flag("UseInitialCameraRotation", false),
            vertical_motion: entry.flag("AllowVerticalMotion", false),
            ramp: SpeedRamp::of(entry)?,
            inherit_velocity: entry.flag("InheritVelocity", false),
            inherit_max_mps: entry.number("InheritVelocityMaxSpeed", NO_INHERIT_CAP)?,
            additional_velocity: entry.flag("UseAdditionalVelocity", false),
            backwards_multiplier: entry.number("BackwardsMultiplier", ONE)?,
            analog: AnalogUse::of(entry)?,
            accuracy_bonus: entry.number("MovementAccuracyBonus", NO_ACCURACY_BONUS)?,
            ignore_slow_down: entry.flag("IgnoreSlowDown", false),
        })
    }
}

/// One `CharacterRelativeMovement` entry (reader `FUN_142aba0f0`, constructor inline in
/// `FUN_142ab2a40`).
#[derive(Debug, Clone, PartialEq)]
pub struct CharacterMovement {
    /// The input names.
    pub inputs: MoveInputs,
    /// `Forced`: moves without a key.
    pub forced: bool,
    /// `AlignVelocity` (constructor true).
    pub align_velocity: bool,
    /// `UseEquipLoadMultiplier` (constructor true).
    pub equip_load_multiplier: bool,
    /// The speed ramp.
    pub ramp: SpeedRamp,
    /// `InheritVelocity`.
    pub inherit_velocity: bool,
    /// `InheritXyVelocityOnly`.
    pub inherit_xy_only: bool,
    /// `InheritVelocityMaxSpeed`, m/s ([`NO_INHERIT_CAP`] for none).
    pub inherit_max_mps: f32,
    /// `InheritOutputVelocityFirstFrame`.
    pub inherit_output_first_frame: bool,
    /// The stick.
    pub analog: AnalogUse,
    /// `MovementAccuracyBonus` ([`NO_ACCURACY_BONUS`] for none).
    pub accuracy_bonus: f32,
    /// `UseMountMovement`: the mount movement mode (0 none).
    pub mount_movement: i32,
    /// `IsBackwardsMountMovement`.
    pub backwards_mount: bool,
    /// `NewMountMovementMinSpeedScale` (constructor 0.1).
    pub mount_min_speed_scale: f32,
    /// `NewMountMovementReverseSpeedScale` (constructor 0.75).
    pub mount_reverse_speed_scale: f32,
    /// `NewMountMovementReverseStoppingAccelScale` (constructor 2).
    pub mount_reverse_stopping_accel_scale: f32,
    /// `NewMountMovementAngleToStartSpeedScale`, degrees (constructor 45).
    pub mount_angle_to_start_speed_scale_deg: f32,
}

impl CharacterMovement {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        Some(Self {
            inputs: MoveInputs::of(entry),
            forced: entry.flag("Forced", false),
            align_velocity: entry.flag("AlignVelocity", true),
            equip_load_multiplier: entry.flag("UseEquipLoadMultiplier", true),
            ramp: SpeedRamp::of(entry)?,
            inherit_velocity: entry.flag("InheritVelocity", false),
            inherit_xy_only: entry.flag("InheritXyVelocityOnly", false),
            inherit_max_mps: entry.number("InheritVelocityMaxSpeed", NO_INHERIT_CAP)?,
            inherit_output_first_frame: entry.flag("InheritOutputVelocityFirstFrame", false),
            analog: AnalogUse::of(entry)?,
            accuracy_bonus: entry.number("MovementAccuracyBonus", NO_ACCURACY_BONUS)?,
            mount_movement: entry.whole("UseMountMovement", 0)?,
            backwards_mount: entry.flag("IsBackwardsMountMovement", false),
            mount_min_speed_scale: entry.number(
                "NewMountMovementMinSpeedScale",
                MOUNT_MIN_SPEED_SCALE_DEFAULT,
            )?,
            mount_reverse_speed_scale: entry.number(
                "NewMountMovementReverseSpeedScale",
                MOUNT_REVERSE_SPEED_SCALE_DEFAULT,
            )?,
            mount_reverse_stopping_accel_scale: entry.number(
                "NewMountMovementReverseStoppingAccelScale",
                MOUNT_REVERSE_STOPPING_ACCEL_SCALE_DEFAULT,
            )?,
            mount_angle_to_start_speed_scale_deg: entry.number(
                "NewMountMovementAngleToStartSpeedScale",
                MOUNT_ANGLE_TO_START_SPEED_SCALE_DEFAULT_DEG,
            )?,
        })
    }
}

/// One `CameraRelativeFacing` entry (reader `FUN_142a94e30`; the constructor in
/// `FUN_142a90010` zeroes every field). Not read by the client (in the data): the input names
/// and `AnalogInputOverride` of two conditionals.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CameraFacing {
    /// `TurnRate`: with [`Self::exponential`] the share of the angle left that 1/30 s turns
    /// (the step is `1 - (1 - TurnRate)^(dt * 30)` of the angle), else degrees a second
    /// (Observed: the turn step of `CameraRelativeFacing::OnUpdate` `FUN_142a92940` and of
    /// `InputRelativeFacing::OnUpdate` `FUN_142b277d0`, the frame rate 30.0000286 at
    /// `_DAT_14808c56c`, degrees to radians `DAT_147f41094`).
    pub turn_rate: f32,
    /// `UseExponentialTurnRate`.
    pub exponential: bool,
    /// `UseCameraDirOnEnterState`.
    pub camera_dir_on_enter: bool,
    /// `UseClosestTarget`.
    pub closest_target: bool,
    /// `FaceTheCamera`: the body turns toward the camera, not along its view; false when left
    /// out (Observed: `FUN_142a94e30` reads it into the entry at +0x0f; the `1` it writes at
    /// +0x28 is of its result, not the entry, so the movement sweep's "0x28, default true" is
    /// not this field).
    pub face_the_camera: bool,
}

impl CameraFacing {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        Some(Self {
            turn_rate: entry.number("TurnRate", 0.0)?,
            exponential: entry.flag("UseExponentialTurnRate", false),
            camera_dir_on_enter: entry.flag("UseCameraDirOnEnterState", false),
            closest_target: entry.flag("UseClosestTarget", false),
            face_the_camera: entry.flag("FaceTheCamera", false),
        })
    }
}

/// One `InputRelativeFacing` entry (reader `FUN_142b2ae50`, constructor inline in
/// `FUN_142b243a0`). The client reads no `UpInput` or `DownInput` here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputFacing {
    /// `TurnRate` (as [`CameraFacing::turn_rate`]).
    pub turn_rate: f32,
    /// `UseExponentialTurnRate`.
    pub exponential: bool,
    /// `RepeatInitialInput`.
    pub repeat_initial_input: bool,
    /// `UseClosestTarget`.
    pub closest_target: bool,
    /// The input names (forward, backward, left, right).
    pub inputs: MoveInputs,
    /// `AnalogInputOverride`.
    pub stick: AnalogStick,
    /// `InvertAnalogInput`.
    pub invert_stick: bool,
    /// `ForceLeftTurnWhenAngleGreaterThan`, degrees (constructor 162).
    pub force_left_turn_above_deg: f32,
    /// `ForceTurnAwayFromCameraAngleTolerance`, degrees (constructor 0).
    pub turn_away_from_camera_tolerance_deg: f32,
    /// `UseMountTurnRate`: the mount turn rate mode (0 none).
    pub mount_turn_rate: i32,
    /// `IsBackwardsMountMovement`.
    pub backwards_mount: bool,
}

impl InputFacing {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        let mut inputs = MoveInputs::of(entry);
        inputs.up.clear();
        inputs.down.clear();
        Some(Self {
            turn_rate: entry.number("TurnRate", 0.0)?,
            exponential: entry.flag("UseExponentialTurnRate", false),
            repeat_initial_input: entry.flag("RepeatInitialInput", false),
            closest_target: entry.flag("UseClosestTarget", false),
            inputs,
            stick: entry.choice("AnalogInputOverride", AnalogStick::None, AnalogStick::of),
            invert_stick: entry.flag("InvertAnalogInput", false),
            force_left_turn_above_deg: entry.number(
                "ForceLeftTurnWhenAngleGreaterThan",
                FORCE_LEFT_TURN_DEFAULT_DEG,
            )?,
            turn_away_from_camera_tolerance_deg: entry
                .number("ForceTurnAwayFromCameraAngleTolerance", 0.0)?,
            mount_turn_rate: entry.whole("UseMountTurnRate", 0)?,
            backwards_mount: entry.flag("IsBackwardsMountMovement", false),
        })
    }
}

/// One `SlopeRelativeMotion` entry (reader `FUN_142bb90e0`, constructor `FUN_142bafc00`).
#[derive(Debug, Clone, PartialEq)]
pub struct SlopeMotion {
    /// The input names (forward, backward, left, right).
    pub inputs: MoveInputs,
    /// `UseInitialSlopeDirection`.
    pub initial_slope_direction: bool,
    /// `UseSmoothSlope` (constructor true).
    pub smooth_slope: bool,
    /// `MinSlopeAngle`, degrees (constructor 15).
    pub min_slope_deg: f32,
    /// `MaxSlopeAngle`, degrees (constructor 70).
    pub max_slope_deg: f32,
    /// `MinSpeed`, m/s (constructor 1).
    pub min_speed_mps: f32,
    /// `MaxSpeed`, m/s (constructor 10).
    pub max_speed_mps: f32,
    /// `Accel`, m/s² (constructor 1).
    pub accel_mps2: f32,
    /// `Decel`, m/s² (constructor 1).
    pub decel_mps2: f32,
    /// `MaxSlopeYawOffsetAngle`, degrees (constructor 45).
    pub max_yaw_offset_deg: f32,
    /// `TurnRateDegreesPerSec` (constructor 0.2).
    pub turn_rate: f32,
    /// `IsTurnRateExponential` (constructor true).
    pub exponential: bool,
}

impl SlopeMotion {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        let mut inputs = MoveInputs::of(entry);
        inputs.up.clear();
        inputs.down.clear();
        Some(Self {
            inputs,
            initial_slope_direction: entry.flag("UseInitialSlopeDirection", false),
            smooth_slope: entry.flag("UseSmoothSlope", true),
            min_slope_deg: entry.number("MinSlopeAngle", SLOPE_MIN_ANGLE_DEFAULT_DEG)?,
            max_slope_deg: entry.number("MaxSlopeAngle", SLOPE_MAX_ANGLE_DEFAULT_DEG)?,
            min_speed_mps: entry.number("MinSpeed", ONE)?,
            max_speed_mps: entry.number("MaxSpeed", SLOPE_MAX_SPEED_DEFAULT_MPS)?,
            accel_mps2: entry.number("Accel", ONE)?,
            decel_mps2: entry.number("Decel", ONE)?,
            max_yaw_offset_deg: entry
                .number("MaxSlopeYawOffsetAngle", SLOPE_MAX_YAW_OFFSET_DEFAULT_DEG)?,
            turn_rate: entry.number("TurnRateDegreesPerSec", SLOPE_TURN_RATE_DEFAULT)?,
            exponential: entry.flag("IsTurnRateExponential", true),
        })
    }
}

/// The Slayer layer of the full body: the `UseLayer` of an `AnimationDrivenMotion` entry that
/// names none (constructor 0).
pub const FULL_BODY_LAYER: i32 = 0;

/// One `AnimationDrivenMotion` entry (reader `FUN_142a896a0`, constructor inline in
/// `FUN_142a81eb0`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnimationMotion {
    /// `MotionMultiplier`: the factor on the clip's root translation (constructor 1).
    pub motion_multiplier: f32,
    /// `RotationMultiplier`: the factor on the clip's root rotation (constructor 0).
    pub rotation_multiplier: f32,
    /// `DisableGravity`.
    pub disable_gravity: bool,
    /// `ClearMotionOnExit`.
    pub clear_motion_on_exit: bool,
    /// `InheritVelocity`.
    pub inherit_velocity: bool,
    /// `InheritXyVelocityOnly`.
    pub inherit_xy_only: bool,
    /// `InheritVelocityUseOutputVelocity`.
    pub inherit_output_velocity: bool,
    /// `InheritVelocityMaxSpeed`, m/s ([`NO_INHERIT_CAP`] for none).
    pub inherit_max_mps: f32,
    /// `ReduceInitialInheritedXYVelocity`, m/s (constructor 0).
    pub reduce_initial_inherited_xy_mps: f32,
    /// `UseLayer`: the Slayer layer whose clip drives (constructor 0).
    pub layer: i32,
    /// `Decel`, m/s² (constructor 20 on each axis).
    pub decel_mps2: Vec3,
}

impl AnimationMotion {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        Some(Self {
            motion_multiplier: entry.number("MotionMultiplier", ONE)?,
            rotation_multiplier: entry.number("RotationMultiplier", 0.0)?,
            disable_gravity: entry.flag("DisableGravity", false),
            clear_motion_on_exit: entry.flag("ClearMotionOnExit", false),
            inherit_velocity: entry.flag("InheritVelocity", false),
            inherit_xy_only: entry.flag("InheritXyVelocityOnly", false),
            inherit_output_velocity: entry.flag("InheritVelocityUseOutputVelocity", false),
            inherit_max_mps: entry.number("InheritVelocityMaxSpeed", NO_INHERIT_CAP)?,
            reduce_initial_inherited_xy_mps: entry
                .number("ReduceInitialInheritedXYVelocity", 0.0)?,
            layer: entry.whole("UseLayer", FULL_BODY_LAYER)?,
            decel_mps2: entry.vector("Decel", [DRIVEN_DECEL_DEFAULT_MPS2; VECTOR_PARTS])?,
        })
    }

    /// It reads the clip of another layer than the full body's (`UseLayer`).
    #[must_use]
    pub fn reads_other_layer(&self) -> bool {
        self.layer != FULL_BODY_LAYER
    }

    /// It turns the body by the root of the clip of another layer than the full body's
    /// (`UseLayer`, `RotationMultiplier` not 0): the inventory's `Inventory_UpperBody` (layer 4).
    #[must_use]
    pub fn turns_by_other_layer(&self) -> bool {
        self.reads_other_layer() && self.rotation_multiplier != 0.0
    }
}

/// One `ReactionMotion` entry (reader `FUN_142b5b5b0`, constructor in `FUN_142b542b0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReactionPush {
    /// `Scale` (constructor 1).
    pub scale: f32,
    /// `PushBackScale` (constructor 1).
    pub push_back_scale: f32,
    /// `UsePushNoDecay`.
    pub no_decay: bool,
}

/// One `ApplyMoveSpeedMultiplier` entry (reader `FUN_142a95290`, constructor in
/// `FUN_142a90590`).
#[derive(Debug, Clone, PartialEq)]
pub struct SpeedMultiplier {
    /// `MultiplierType`: the stat (`MoveSpeedMod`, `SprintSpeedMod`).
    pub stat: String,
    /// `ApplyToAnimationTranslation`: the stat scales the clip's root motion too.
    pub to_animation_translation: bool,
    /// `IsMountedDashMultiplier`.
    pub mounted_dash: bool,
    /// `ClampMin`: at most 1 (constructor 0).
    pub clamp_min: f32,
    /// `ClampMax`: at least 1 (constructor 1.5).
    pub clamp_max: f32,
}

impl SpeedMultiplier {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        let clamp_min = entry.number("ClampMin", 0.0)?;
        let clamp_max = entry.number("ClampMax", CLAMP_MAX_DEFAULT)?;
        Some(Self {
            stat: entry.input("MultiplierType"),
            to_animation_translation: entry.flag("ApplyToAnimationTranslation", false),
            mounted_dash: entry.flag("IsMountedDashMultiplier", false),
            clamp_min: clamp_min.min(CLAMP_PIVOT),
            clamp_max: clamp_max.max(CLAMP_PIVOT),
        })
    }
}

/// `TraversalType` (the client's `TraversalTypes`: `stepup` 0, `vault` 1, `mantle` 2, `invalid`
/// 3; `FUN_14416c670`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Traversal {
    /// `stepup`.
    StepUp,
    /// `vault`.
    Vault,
    /// `mantle`.
    Mantle,
    /// `invalid` (the constructor's).
    #[default]
    Invalid,
}

impl Traversal {
    /// The type of the `TraversalType` text `name`.
    #[must_use]
    pub fn of(name: &str) -> Option<Self> {
        match name {
            "stepup" => Some(Self::StepUp),
            "vault" => Some(Self::Vault),
            "mantle" => Some(Self::Mantle),
            "invalid" => Some(Self::Invalid),
            _ => None,
        }
    }

    /// The type of the number `kind` (`FUN_14416fc40`); a number that names no climb is
    /// `invalid`.
    #[must_use]
    pub const fn from_kind(kind: u8) -> Self {
        match kind {
            0 => Self::StepUp,
            1 => Self::Vault,
            2 => Self::Mantle,
            _ => Self::Invalid,
        }
    }
}

/// One `TraversalFixUp` entry (reader `FUN_142bc8cf0`, constructor in `FUN_142bc2b50`).
#[derive(Debug, Clone, PartialEq)]
pub struct TraversalFix {
    /// `TraversalType`.
    pub traversal: Traversal,
    /// `BaseAnimationLength`, s (constructor 1).
    pub base_length_s: f32,
    /// `BaseAnimationLengthZ`, s (constructor 1).
    pub base_length_z_s: f32,
    /// `FixupZ`.
    pub fix_z: bool,
    /// `FixupXY`.
    pub fix_xy: bool,
    /// `LinearDeltaFixupPosition`.
    pub linear_delta: bool,
    /// `AlignmentToObject`.
    pub align_to_object: bool,
    /// `ScaleZ`.
    pub scale_z: bool,
    /// `ClearLastVelocityOnExit` (constructor true).
    pub clear_last_velocity_on_exit: bool,
    /// `FixupPositionTime`, s (constructor 0).
    pub fix_position_time_s: f32,
    /// `AnimationMarkerName`; empty for none.
    pub marker: String,
}

impl TraversalFix {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        Some(Self {
            traversal: entry.choice("TraversalType", Traversal::Invalid, Traversal::of),
            base_length_s: entry.number("BaseAnimationLength", ONE)?,
            base_length_z_s: entry.number("BaseAnimationLengthZ", ONE)?,
            fix_z: entry.flag("FixupZ", false),
            fix_xy: entry.flag("FixupXY", false),
            linear_delta: entry.flag("LinearDeltaFixupPosition", false),
            align_to_object: entry.flag("AlignmentToObject", false),
            scale_z: entry.flag("ScaleZ", false),
            clear_last_velocity_on_exit: entry.flag("ClearLastVelocityOnExit", true),
            fix_position_time_s: entry.number("FixupPositionTime", 0.0)?,
            marker: entry.input("AnimationMarkerName"),
        })
    }
}

/// One `DisableCollision` entry (reader `FUN_142ae5a20`, constructor in `FUN_142ae05a0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollisionOff {
    /// `disableActorToActorCollision`.
    pub actor_to_actor: bool,
    /// `disableTerrainCollision` (constructor true).
    pub terrain: bool,
    /// `disablePlayerToPlayerCollision`.
    pub player_to_player: bool,
}

/// One `InteractionAlignment` entry (reader `FUN_142b2bbe0`, constructor in `FUN_142b24950`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InteractionAlign {
    /// `AlignFacingBlendTime`, s (constructor 0.2).
    pub facing_blend_s: f32,
    /// `AlignPositionBlendTime`, s (constructor 0).
    pub position_blend_s: f32,
    /// `AlignPositionSpeed` (constructor 10).
    pub position_speed: f32,
    /// `IsDynamic`.
    pub dynamic: bool,
}

/// `ClearMotion` `OnEnter` and `OnExit` (`ClearMotionOptions`: `Clear` 0, `NoEffect` 1;
/// `FUN_142abce60`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearOption {
    /// `Clear`.
    Clear,
    /// `NoEffect`.
    NoEffect,
}

impl ClearOption {
    fn of(name: &str) -> Option<Self> {
        match name {
            "Clear" => Some(Self::Clear),
            "NoEffect" => Some(Self::NoEffect),
            _ => None,
        }
    }
}

/// `ResizeType` (`CharacterControllerResizeTypes`: `Default`, `Crouch`, `Crawl`, `Mount`;
/// `FUN_144135540`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsuleSize {
    /// `Default`: standing.
    Stand,
    /// `Crouch`.
    Crouch,
    /// `Crawl`.
    Crawl,
    /// `Mount`.
    Mount,
}

impl CapsuleSize {
    fn of(name: &str) -> Option<Self> {
        match name {
            "Default" => Some(Self::Stand),
            "Crouch" => Some(Self::Crouch),
            "Crawl" => Some(Self::Crawl),
            "Mount" => Some(Self::Mount),
            _ => None,
        }
    }
}

/// `ModeOnEnter` and `ModeOnExit` of `ToggleTerrainAlignment` (`AlignmentMode`: `Disabled` 1,
/// `ForwardAxisOnly` 2, `BothAxes` 3; `FUN_142bbb3a0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignmentMode {
    /// `Disabled`.
    Disabled,
    /// `ForwardAxisOnly`.
    ForwardAxisOnly,
    /// `BothAxes`.
    BothAxes,
}

impl AlignmentMode {
    fn of(name: &str) -> Option<Self> {
        match name {
            "Disabled" => Some(Self::Disabled),
            "ForwardAxisOnly" => Some(Self::ForwardAxisOnly),
            "BothAxes" => Some(Self::BothAxes),
            _ => None,
        }
    }
}

/// `AimDirectionMode` `OnEnter` and `OnExit` (`AimDirectionModeOptions`: `Disable` 0,
/// `Enable` 1, `NoEffect` 2, the constructor's; `FUN_142a79880`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AimToggle {
    /// `Disable`.
    Disable,
    /// `Enable`.
    Enable,
    /// `NoEffect`.
    #[default]
    NoEffect,
}

impl AimToggle {
    fn of(name: &str) -> Option<Self> {
        match name {
            "Disable" => Some(Self::Disable),
            "Enable" => Some(Self::Enable),
            "NoEffect" => Some(Self::NoEffect),
            _ => None,
        }
    }
}

/// One entry of a body motion activity.
#[derive(Debug, Clone, PartialEq)]
pub enum MotionSetting {
    /// `CharacterRelativeMovement`.
    CharacterRelativeMovement(CharacterMovement),
    /// `CameraRelativeMotion`.
    CameraRelativeMotion(CameraMotion),
    /// `CameraRelativeFacing`.
    CameraRelativeFacing(CameraFacing),
    /// `InputRelativeFacing`.
    InputRelativeFacing(InputFacing),
    /// `SlopeRelativeMotion`.
    SlopeRelativeMotion(SlopeMotion),
    /// `AnimationDrivenMotion`.
    AnimationDrivenMotion(AnimationMotion),
    /// `ModifyGravity`: `scale` on the pull down (reader `FUN_142b3c510`, constructor 1).
    ModifyGravity {
        /// `scale`.
        scale: f32,
    },
    /// `DisableGravity`.
    DisableGravity,
    /// `ClearMotion`; `None` where the entry gives no value the client knows (the constructor's
    /// value is Unknown).
    ClearMotion {
        /// `OnEnter`.
        on_enter: Option<ClearOption>,
        /// `OnExit`.
        on_exit: Option<ClearOption>,
    },
    /// `ReactionMotion`.
    ReactionMotion(ReactionPush),
    /// `ApplyMoveSpeedMultiplier`.
    ApplyMoveSpeedMultiplier(SpeedMultiplier),
    /// `ApplyEquipLoadMoveSpeedMultiplier`.
    ApplyEquipLoadMoveSpeedMultiplier,
    /// `SetHaltMotionOnCollision`: a collision within `max_angle_deg` of head on stops the motion
    /// (reader `FUN_142b8fa20`, constructor 165).
    SetHaltMotionOnCollision {
        /// `MaxAngleToHaltMotion`, degrees.
        max_angle_deg: f32,
    },
    /// `ResizeCharacterController`; `None` where the entry gives no size the client knows (the
    /// constructor's value is Unknown).
    ResizeCharacterController(Option<CapsuleSize>),
    /// `TraversalFixUp`.
    TraversalFixUp(TraversalFix),
    /// `DisableCollision`.
    DisableCollision(CollisionOff),
    /// `ToggleTerrainAlignment`; `None` where the entry gives no mode the client knows (the
    /// constructor's value is Unknown).
    ToggleTerrainAlignment {
        /// `ModeOnEnter`.
        on_enter: Option<AlignmentMode>,
        /// `ModeOnExit`.
        on_exit: Option<AlignmentMode>,
    },
    /// `AimDirectionMode` (reader `FUN_142a89400`).
    AimDirectionMode {
        /// `OnEnter`.
        on_enter: AimToggle,
        /// `OnExit`.
        on_exit: AimToggle,
        /// `MaxDist`, m.
        max_dist_m: f32,
    },
    /// `InteractionAlignment`.
    InteractionAlignment(InteractionAlign),
    /// `MountSetDashing` (reader `FUN_142b4c890`).
    MountSetDashing {
        /// `IsDashing`.
        dashing: bool,
    },
    /// `MountSetWalking` (reader `FUN_142b4ca80`).
    MountSetWalking {
        /// `IsWalking`.
        walking: bool,
        /// `SlowWalk`.
        slow_walk: bool,
    },
}

/// The setting of one `<Default>` or `<Conditional>` `entry` of an activity `kind` (one of
/// [`MOTION_ELEMENTS`]); `None` for another kind or an entry the client refuses (a value that
/// does not read). `DisableGravity` and `ApplyEquipLoadMoveSpeedMultiplier` have no entries in
/// the player lists and read nothing: give them the activity element itself.
pub fn motion_setting(kind: &str, entry: &Node) -> Option<MotionSetting> {
    let entry = Entry(entry);
    Some(match kind {
        CHARACTER_RELATIVE_MOVEMENT => {
            MotionSetting::CharacterRelativeMovement(CharacterMovement::of(&entry)?)
        }
        CAMERA_RELATIVE_MOTION => MotionSetting::CameraRelativeMotion(CameraMotion::of(&entry)?),
        CAMERA_RELATIVE_FACING => MotionSetting::CameraRelativeFacing(CameraFacing::of(&entry)?),
        INPUT_RELATIVE_FACING => MotionSetting::InputRelativeFacing(InputFacing::of(&entry)?),
        SLOPE_RELATIVE_MOTION => MotionSetting::SlopeRelativeMotion(SlopeMotion::of(&entry)?),
        ANIMATION_DRIVEN_MOTION => {
            MotionSetting::AnimationDrivenMotion(AnimationMotion::of(&entry)?)
        }
        MODIFY_GRAVITY => MotionSetting::ModifyGravity {
            scale: entry.number("scale", ONE)?,
        },
        DISABLE_GRAVITY => MotionSetting::DisableGravity,
        CLEAR_MOTION => MotionSetting::ClearMotion {
            on_enter: entry.given("OnEnter", ClearOption::of),
            on_exit: entry.given("OnExit", ClearOption::of),
        },
        REACTION_MOTION => MotionSetting::ReactionMotion(ReactionPush {
            scale: entry.number("Scale", ONE)?,
            push_back_scale: entry.number("PushBackScale", ONE)?,
            no_decay: entry.flag("UsePushNoDecay", false),
        }),
        APPLY_MOVE_SPEED_MULTIPLIER => {
            MotionSetting::ApplyMoveSpeedMultiplier(SpeedMultiplier::of(&entry)?)
        }
        APPLY_EQUIP_LOAD_MOVE_SPEED_MULTIPLIER => MotionSetting::ApplyEquipLoadMoveSpeedMultiplier,
        SET_HALT_MOTION_ON_COLLISION => MotionSetting::SetHaltMotionOnCollision {
            max_angle_deg: entry.number("MaxAngleToHaltMotion", HALT_ANGLE_DEFAULT_DEG)?,
        },
        RESIZE_CHARACTER_CONTROLLER => {
            MotionSetting::ResizeCharacterController(entry.given("ResizeType", CapsuleSize::of))
        }
        TRAVERSAL_FIX_UP => MotionSetting::TraversalFixUp(TraversalFix::of(&entry)?),
        DISABLE_COLLISION => MotionSetting::DisableCollision(CollisionOff {
            actor_to_actor: entry.flag("disableActorToActorCollision", false),
            terrain: entry.flag("disableTerrainCollision", true),
            player_to_player: entry.flag("disablePlayerToPlayerCollision", false),
        }),
        TOGGLE_TERRAIN_ALIGNMENT => MotionSetting::ToggleTerrainAlignment {
            on_enter: entry.given("ModeOnEnter", AlignmentMode::of),
            on_exit: entry.given("ModeOnExit", AlignmentMode::of),
        },
        AIM_DIRECTION_MODE => MotionSetting::AimDirectionMode {
            on_enter: entry.choice("OnEnter", AimToggle::NoEffect, AimToggle::of),
            on_exit: entry.choice("OnExit", AimToggle::NoEffect, AimToggle::of),
            max_dist_m: entry.number("MaxDist", AIM_MAX_DIST_DEFAULT_M)?,
        },
        INTERACTION_ALIGNMENT => MotionSetting::InteractionAlignment(InteractionAlign {
            facing_blend_s: entry.number("AlignFacingBlendTime", ALIGN_FACING_BLEND_DEFAULT_S)?,
            position_blend_s: entry.number("AlignPositionBlendTime", 0.0)?,
            position_speed: entry.number("AlignPositionSpeed", ALIGN_POSITION_SPEED_DEFAULT)?,
            dynamic: entry.flag("IsDynamic", false),
        }),
        MOUNT_SET_DASHING => MotionSetting::MountSetDashing {
            dashing: entry.flag("IsDashing", false),
        },
        MOUNT_SET_WALKING => MotionSetting::MountSetWalking {
            walking: entry.flag("IsWalking", false),
            slow_walk: entry.flag("SlowWalk", false),
        },
        _ => return None,
    })
}

/// The activities of [`BodyMotion`]: the ones the server's body and its script runner read.
pub const BODY_MOTION_ELEMENTS: [&str; 5] = [
    CAMERA_RELATIVE_FACING,
    INPUT_RELATIVE_FACING,
    ANIMATION_DRIVEN_MOTION,
    CAMERA_RELATIVE_MOTION,
    CHARACTER_RELATIVE_MOVEMENT,
];

/// One entry of an activity that turns the body or moves it by its clip's root or its keys: the
/// settings the content table keeps for each action (`nw_formats::mannequin::MotionActivity`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BodyMotion {
    /// `CameraRelativeFacing`.
    CameraFacing(CameraFacing),
    /// `InputRelativeFacing`.
    InputFacing(InputFacing),
    /// `AnimationDrivenMotion`.
    Driven(AnimationMotion),
    /// `CameraRelativeMotion` or `CharacterRelativeMovement`: the keys move the body.
    Keys(KeyMotion),
}

/// The speeds of a `CameraRelativeMotion` or `CharacterRelativeMovement` entry
/// ([`SpeedRamp`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct KeyMotion {
    /// `Speed`, m/s; `None` where the entry writes none (the mount's `MountNav` entries take
    /// their speed from the mount's movement table: `UseMountMovement`).
    pub speed_mps: Option<Vec3>,
    /// `Decel`, m/s².
    pub decel_mps2: Vec3,
}

impl KeyMotion {
    fn of(entry: &Node, ramp: &SpeedRamp) -> Self {
        Self {
            speed_mps: entry
                .attribute_any_case(SPEED_ATTRIBUTE)
                .map(|_| ramp.speed_mps),
            decel_mps2: ramp.decel_mps2,
        }
    }

    /// The entry gives the keys no speed: it writes a `Speed` whose every part is 0 (the
    /// landings of `playeractions_fall.actionlist`: `Land_Normal`, `Land_Soft`, `Land_Hard`).
    /// An entry that writes no `Speed` holds nothing.
    #[must_use]
    pub fn holds(&self) -> bool {
        self.speed_mps
            .is_some_and(|speed| speed.iter().all(|part| *part == 0.0))
    }

    /// How fast the entry brakes the body, m/s²: the largest part of its `Decel`. Every landing
    /// entry has three equal parts; which part the client takes is Unknown.
    #[must_use]
    pub fn brake_mps2(&self) -> f32 {
        self.decel_mps2.iter().copied().fold(0.0, f32::max)
    }
}

/// The [`BodyMotion`] of one `<Default>` or `<Conditional>` `entry` of an activity `kind` (one
/// of [`BODY_MOTION_ELEMENTS`]); `None` for another kind or an entry the client refuses
/// ([`motion_setting`]).
pub fn body_motion(kind: &str, entry: &Node) -> Option<BodyMotion> {
    match motion_setting(kind, entry)? {
        MotionSetting::CameraRelativeFacing(facing) => Some(BodyMotion::CameraFacing(facing)),
        MotionSetting::InputRelativeFacing(facing) => Some(BodyMotion::InputFacing(facing)),
        MotionSetting::AnimationDrivenMotion(motion) => Some(BodyMotion::Driven(motion)),
        MotionSetting::CameraRelativeMotion(motion) => {
            Some(BodyMotion::Keys(KeyMotion::of(entry, &motion.ramp)))
        }
        MotionSetting::CharacterRelativeMovement(movement) => {
            Some(BodyMotion::Keys(KeyMotion::of(entry, &movement.ramp)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mannequin::parse_tree;

    fn setting(kind: &str, xml: &str) -> Option<MotionSetting> {
        motion_setting(kind, &parse_tree(xml).expect("entry xml"))
    }

    /// The key motion activities are body motion: an action with one moves the body by its keys,
    /// so its clip's root is not the body's only motion (`DrivenStep::root_only` of the sim).
    #[test]
    fn the_key_motion_activities_read_as_key_body_motion() {
        const NAV_SPEED_MPS: Vec3 = [4.0; 3];
        const LAND_DECEL_MPS2: Vec3 = [100.0; 3];
        let entry = parse_tree("<Default Speed=\"4.0,4.0,4.0\"/>").expect("entry xml");
        let land = parse_tree("<Default Speed=\"0.0,0.0,0.0\" Decel=\"100.0,100.0,100.0\"/>")
            .expect("entry xml");
        // `MountNav`'s entry writes no speed: the mount's movement table gives it.
        let mount = parse_tree("<Default UseMountMovement=\"3\" ForwardInput=\"ForwardNav\"/>")
            .expect("entry xml");
        for kind in [CAMERA_RELATIVE_MOTION, CHARACTER_RELATIVE_MOVEMENT] {
            assert!(BODY_MOTION_ELEMENTS.contains(&kind), "{kind}");
            let Some(BodyMotion::Keys(nav)) = body_motion(kind, &entry) else {
                panic!("{kind}: key motion");
            };
            assert_eq!(nav.speed_mps, Some(NAV_SPEED_MPS), "{kind}");
            assert!(!nav.holds(), "{kind}: a speed moves the body");
            let Some(BodyMotion::Keys(land)) = body_motion(kind, &land) else {
                panic!("{kind}: key motion");
            };
            assert!(land.holds(), "{kind}: no speed holds the body");
            assert!((land.brake_mps2() - LAND_DECEL_MPS2[0]).abs() < f32::EPSILON);
            let Some(BodyMotion::Keys(mount)) = body_motion(kind, &mount) else {
                panic!("{kind}: key motion");
            };
            assert!(
                !mount.holds(),
                "{kind}: an entry with no speed holds nothing"
            );
        }
        assert_eq!(body_motion(SLOPE_RELATIVE_MOTION, &entry), None);
    }

    #[test]
    fn every_motion_element_reads_an_empty_entry_with_the_constructor_values() {
        for kind in MOTION_ELEMENTS {
            assert!(setting(kind, "<Default/>").is_some(), "{kind}");
        }
        assert_eq!(setting("ClearInput", "<Default/>"), None);
        let Some(MotionSetting::AnimationDrivenMotion(motion)) =
            setting(ANIMATION_DRIVEN_MOTION, "<Conditional Name=\"X\"/>")
        else {
            panic!("driven motion");
        };
        assert!((motion.motion_multiplier - 1.0).abs() < f32::EPSILON);
        assert!(motion.rotation_multiplier.abs() < f32::EPSILON);
        assert_eq!(motion.decel_mps2, [DRIVEN_DECEL_DEFAULT_MPS2; VECTOR_PARTS]);
        assert!((motion.inherit_max_mps - NO_INHERIT_CAP).abs() < f32::EPSILON);
        let Some(MotionSetting::DisableCollision(off)) = setting(DISABLE_COLLISION, "<Default/>")
        else {
            panic!("collision");
        };
        assert!(off.terrain && !off.actor_to_actor && !off.player_to_player);
    }

    #[test]
    fn a_camera_motion_row_of_the_nav_list_reads_every_attribute() {
        // `playeractions_nav.actionlist`, a `Crouch` row.
        let xml = r#"<Conditional Name="Crouch" ForwardInput="ForwardNav" BackwardInput="moveback"
            LeftInput="moveleft" RightInput="moveright" UpInput="" DownInput="" ForcedMotion="false"
            UseInitialCameraRotation="false" AllowVerticalMotion="false" Speed="1.65,1.65,1.65"
            Accel="25.00,25.00,25.00" Decel="25.00,25.00,25.00" InheritVelocity="false"
            BackwardsMultiplier="0.55" AnalogInputOverride="LeftAnalog"
            UseAnalogInputToModulateSpeed="true" MinSpeed="1.40,1.40,0.00" MinAnalogInputMag="0.20"
            MaxAnalogInputMag="0.80" MovementAccuracyBonus="-5.0"/>"#;
        let Some(MotionSetting::CameraRelativeMotion(motion)) =
            setting(CAMERA_RELATIVE_MOTION, xml)
        else {
            panic!("camera motion");
        };
        assert_eq!(motion.inputs.forward, "ForwardNav");
        assert_eq!(motion.ramp.speed_mps, [1.65, 1.65, 1.65]);
        assert_eq!(motion.ramp.min_speed_mps, [1.4, 1.4, 0.0]);
        assert!((motion.backwards_multiplier - 0.55).abs() < f32::EPSILON);
        assert_eq!(motion.analog.stick, AnalogStick::Left);
        assert!(motion.analog.modulates_speed);
        assert!((motion.analog.max_magnitude - 0.8).abs() < f32::EPSILON);
        assert!((motion.inherit_max_mps - NO_INHERIT_CAP).abs() < f32::EPSILON);
        assert!((motion.accuracy_bonus + 5.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_conditional_does_not_take_its_defaults_values() {
        // The constructor's `AlignVelocity` (true) and zero speed, not a `<Default>`'s.
        let xml = r#"<Conditional Name="Wade" Forced="true" Speed="0,2.5,0"/>"#;
        let Some(MotionSetting::CharacterRelativeMovement(movement)) =
            setting(CHARACTER_RELATIVE_MOVEMENT, xml)
        else {
            panic!("character movement");
        };
        assert!(movement.forced && movement.align_velocity && movement.equip_load_multiplier);
        assert_eq!(movement.ramp.speed_mps, [0.0, 2.5, 0.0]);
        assert_eq!(movement.ramp.accel_mps2, [0.0; VECTOR_PARTS]);
        assert!((movement.mount_reverse_speed_scale - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn attribute_names_read_in_any_case_and_a_bad_value_refuses_the_entry() {
        let Some(MotionSetting::InputRelativeFacing(facing)) =
            setting(INPUT_RELATIVE_FACING, r#"<Default Turnrate="0.50"/>"#)
        else {
            panic!("input facing");
        };
        assert!((facing.turn_rate - 0.5).abs() < f32::EPSILON);
        assert!((facing.force_left_turn_above_deg - 162.0).abs() < f32::EPSILON);
        assert_eq!(
            setting(CAMERA_RELATIVE_FACING, r#"<Default TurnRate="fast"/>"#),
            None
        );
        assert_eq!(
            setting(CAMERA_RELATIVE_MOTION, r#"<Default Speed="1,2"/>"#),
            None
        );
        // `playeractions_sprint.actionlist` `From_Dismount` writes `Speed="5.5"`: the client's
        // vector reader (`FUN_142a4ce40`, `%f,%f,%f`) refuses it.
        assert_eq!(
            setting(
                CAMERA_RELATIVE_MOTION,
                r#"<Conditional Name="From_Dismount" Speed="5.5" InheritVelocity="true"/>"#
            ),
            None
        );
        assert_eq!(setting(MODIFY_GRAVITY, r#"<Default scale="nope"/>"#), None);
        // A flag never refuses: a number not 0 or `true` in any case is true, all else false.
        assert_eq!(
            setting(
                MOUNT_SET_WALKING,
                r#"<Default IsWalking="1" SlowWalk="yes"/>"#
            ),
            Some(MotionSetting::MountSetWalking {
                walking: true,
                slow_walk: false,
            })
        );
    }

    #[test]
    fn the_traversal_fix_up_of_the_vault_reads_its_type_and_lengths() {
        // `playeractions_traversal.actionlist`, the vault's `Vault_HigherThan_1.05` row.
        let xml = r#"<Conditional Name="Vault_HigherThan_1.05" TraversalType="vault"
            BaseAnimationLength="0.8" BaseAnimationLengthZ="1.1" FixupXY="true" FixupZ="true"
            ClearLastVelocityOnExit="false" AlignmentToObject="true" FixupPositionTime="0.1"
            AnimationMarkerName="HorizontalFixup"/>"#;
        let Some(MotionSetting::TraversalFixUp(fix)) = setting(TRAVERSAL_FIX_UP, xml) else {
            panic!("fix up");
        };
        assert_eq!(fix.traversal, Traversal::Vault);
        assert!((fix.base_length_z_s - 1.1).abs() < f32::EPSILON);
        assert!(fix.fix_xy && fix.fix_z && fix.align_to_object && !fix.scale_z);
        assert!(!fix.clear_last_velocity_on_exit);
        assert_eq!(fix.marker, "HorizontalFixup");
    }

    #[test]
    fn the_small_activities_read_their_values() {
        assert_eq!(
            setting(
                SLOPE_RELATIVE_MOTION,
                r#"<Default MinSlopeAngle="20.00" MaxSpeed="9.81"/>"#
            ),
            Some(MotionSetting::SlopeRelativeMotion(SlopeMotion {
                inputs: MoveInputs::default(),
                initial_slope_direction: false,
                smooth_slope: true,
                min_slope_deg: 20.0,
                max_slope_deg: SLOPE_MAX_ANGLE_DEFAULT_DEG,
                min_speed_mps: 1.0,
                max_speed_mps: 9.81,
                accel_mps2: 1.0,
                decel_mps2: 1.0,
                max_yaw_offset_deg: SLOPE_MAX_YAW_OFFSET_DEFAULT_DEG,
                turn_rate: SLOPE_TURN_RATE_DEFAULT,
                exponential: true,
            }))
        );
        assert_eq!(
            setting(
                APPLY_MOVE_SPEED_MULTIPLIER,
                r#"<Default MultiplierType="SprintSpeedMod" ApplyToAnimationTranslation="true" ClampMin="2" ClampMax="0.5"/>"#
            ),
            Some(MotionSetting::ApplyMoveSpeedMultiplier(SpeedMultiplier {
                stat: "SprintSpeedMod".to_owned(),
                to_animation_translation: true,
                mounted_dash: false,
                clamp_min: CLAMP_PIVOT,
                clamp_max: CLAMP_PIVOT,
            }))
        );
        assert_eq!(
            setting(
                REACTION_MOTION,
                r#"<Default Scale="0.0" UsePushNoDecay="true"/>"#
            ),
            Some(MotionSetting::ReactionMotion(ReactionPush {
                scale: 0.0,
                push_back_scale: 1.0,
                no_decay: true,
            }))
        );
        assert_eq!(
            setting(
                TOGGLE_TERRAIN_ALIGNMENT,
                r#"<Default ModeOnEnter="BothAxes" ModeOnExit="None"/>"#
            ),
            Some(MotionSetting::ToggleTerrainAlignment {
                on_enter: Some(AlignmentMode::BothAxes),
                on_exit: None,
            })
        );
        assert_eq!(
            setting(
                RESIZE_CHARACTER_CONTROLLER,
                r#"<Conditional Name="Prone" ResizeType="Crawl"/>"#
            ),
            Some(MotionSetting::ResizeCharacterController(Some(
                CapsuleSize::Crawl
            )))
        );
        assert_eq!(
            setting(
                AIM_DIRECTION_MODE,
                r#"<Default MaxDist="16" OnEnter="Disable"/>"#
            ),
            Some(MotionSetting::AimDirectionMode {
                on_enter: AimToggle::Disable,
                on_exit: AimToggle::NoEffect,
                max_dist_m: 16.0,
            })
        );
        assert_eq!(
            setting(SET_HALT_MOTION_ON_COLLISION, "<Default/>"),
            Some(MotionSetting::SetHaltMotionOnCollision {
                max_angle_deg: HALT_ANGLE_DEFAULT_DEG,
            })
        );
        assert_eq!(
            setting(MOUNT_SET_WALKING, r#"<Default IsWalking="True"/>"#),
            Some(MotionSetting::MountSetWalking {
                walking: true,
                slow_walk: false,
            })
        );
    }
}
