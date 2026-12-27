// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's body as the server moves it. The client never sends where its character stands;
//! retail's server moves it itself: the own place of state `n` is the place of state `n - 1` moved
//! by input record `n` (in the newchar capture the motion of a new key showed in the place of the
//! record that held it, 30 of 41 key starts).
//!
//! The compiled Slayer script of the player ([`crate::slayer_script`]) gives the step of each
//! record: the move, the facing, the lift and gravity's share ([`ScriptedStep`]). This module puts
//! that step into the level:
//! - The capsule slides along the sides of the solids it meets, as the client's controller moves
//!   its capsule against the planes of its contacts ([`slide_along_solids`]), and stops there when
//!   the script halts it ([`Character::set_halt_arc`]).
//! - Up and down follow the floor under the body (the terrain and the level's structures:
//!   [`crate::LevelGround`]). It runs off an edge and falls, and a floor too high to step onto is
//!   an obstacle.
//! - Water holds a swimmer at its depth ([`Ground::water_at_feet`]). No jump of a mount starts in
//!   water as deep as the wade (`playeractions_traversal.actionlist`: `Not IfWaterDepth
//!   GreaterThanOrEqual Shallow`).
//! - The posture the script asks for gives the size of the capsule ([`CapsuleShape`]).
//! - A mount's speeds follow the surface under it ([`MountPaces`]); the script reads them. A
//!   mount's jump takes its height from here.

use nw_world::collision_index::{FLOOR_SEARCH_ABOVE_M, MAX_WALKABLE_SLOPE_DEG};

use nw_content::mounts::{MountMovement, MountSlope, MountSurface, SurfaceSpeeds, TurnRates};

use crate::equip_load::EquipLoad;
use crate::footing::WaterDepth;
use crate::mount_ride::{climbed_height, rides_over};
use crate::movement::{CapsuleContact, FloorPlane, Ground, Position};
use crate::round_bottom::RoundBottom;
use crate::traversal::TraversalFacts;
use nw_formats::mannequin_motion::Traversal;

/// The forward speed by default, m/s (`playeractions_sprint.actionlist`
/// `ServerValidatedCanSprint` `Speed` 5.5; retail newchar forward 5.498 m/s, median of 360 steady
/// windows, and the same with a key to the side).
pub const SPRINT_SPEED_MPS: f32 = 5.5;
/// The most the floor rises under a walking body in one input record, m (Observed: the largest
/// rise of the retail own place in one record while walking, 28,600 records of the newchar open
/// world). A player goes higher only by its script's step-up ([`AUTO_STEP_UP_M`]).
pub const STEP_UP_M: f32 = 0.376;
/// The highest floor the automatic step-up takes, m (`playeractions_traversal.actionlist`
/// `StepUp_Automatic`: `IfTraversal` `stepup` `MaxHeight` 0.65 within `MaxXYRange` 0.75 m, with no
/// key). On foot the player's script plays it; a mount's body takes it in one record. The mobs keep
/// [`STEP_UP_M`].
pub const AUTO_STEP_UP_M: f32 = 0.65;
/// how high over the feet the top of a low solid may lie for a body on foot to go up onto it, m
/// (the client's `javelin.player-raised-collision-distance`, `FUN_14484ccd0`). its trace of
/// 2026-12-23 agrees: it went into edges with tops at 0.29 to 0.39 m (records 6454, 15437, 15439
/// and 15798), and tops from 0.40 m on held it (2167, 9410 to 9415)
const LOW_STEP_M: f32 = 0.4;
/// how far behind its edge a low solid must have a top, m (the default of the client's contact
/// listener, `FUN_14161a940`)
const LOW_STEP_BEHIND_M: f32 = 0.1;
/// how much less than the steepest walkable slope the gentle slope of a low solid faces up, and how
/// far down its contact may face (`FUN_141683980`)
const LOW_STEP_UP_LESS: f32 = 0.01;
/// how much of its depth in a floor a body is pushed out per second (`FUN_1410da990`)
pub(crate) const PUSH_OUT_PER_S: f32 = 2.0;
/// the rounds after which the client takes the planes of a push as at odds (`FUN_141108970`)
const PUSH_ROUNDS: u32 = 20;
/// the most a plane may miss of its push when the push is settled, m/s (`FUN_141108970`)
const PUSH_SETTLED_MPS: f32 = 0.01;
/// how much of a push that did not settle the body takes (`FUN_141108970`)
const UNSETTLED_PUSH_SHARE: f32 = 0.5;
/// the least depth that pushes a body out, m. Inferred: our choice, over the rounding of a touch
pub(crate) const LEAST_DEPTH_M: f32 = 0.01;
/// The most the floor falls under a walking body in one input record before it falls, m
/// (Observed: the 99.9th percentile of the retail drops while walking, same records).
pub const STEP_DOWN_M: f32 = 0.282;
/// how far under a scripted body's middle its floor may be and still hold it, m
/// (`FUN_142a29f70`, `DAT_147fdfb04`)
const SCRIPT_HOLD_M: f32 = 0.4;
/// how far over its rest a scripted body still rests on it, m. Inferred: our choice, a crack
const REST_GAP_M: f32 = 0.01;
/// how near a contact is a plane that a step goes along, m (`RockNRoll::CharacterDesc`,
/// `FUN_140b04b00`: the player's controller keeps it, `FUN_140b057c0`)
const CONTACT_DISTANCE_M: f32 = 0.01;
/// how near a floor's contact supports a body, m (`FUN_1416b71c0`, `0x14804e27c`)
const SUPPORT_GAP_M: f32 = 0.09;
/// The radius of the player's capsule, m (`slices/player.dynamicslice`: the character's capsule
/// shape, radius 0.41).
pub const PLAYER_RADIUS_M: f32 = 0.41;
/// The length of the middle line of the player's standing capsule, m: it starts a radius above
/// the feet, so the body is 1.62 m high (`slices/player.dynamicslice`: the character's capsule
/// shape, `m_height` 0.8 with `m_radius` 0.41 along z).
pub const PLAYER_CAPSULE_LINE_M: f32 = 0.8;
/// Half the middle line of the crouching capsule, m (`slices/player.dynamicslice`
/// `m_characterControllerResizeParams` `m_crouchCapsuleHalfHeight` 0.17).
const CROUCH_CAPSULE_HALF_LINE_M: f32 = 0.17;
/// Half the middle line of the prone capsule, m (`m_crawlCapsuleHalfHeight` 0.01).
const PRONE_CAPSULE_HALF_LINE_M: f32 = 0.01;
/// Half the middle line of the mounted capsule, m (`m_mountCapsuleHalfHeight` 1.0).
const MOUNT_CAPSULE_HALF_LINE_M: f32 = 1.0;
/// The highest top the character controller detects as a step over the feet, m
/// (`slices/player.dynamicslice` `m_stepUpMaxDetectionHeight` 1.3): the traversal's step-up and
/// vault look no higher ([`crate::traversal`]).
pub const WALL_HEIGHT_M: f32 = FLOOR_SEARCH_ABOVE_M;
/// The pull down on a body that falls without a jump, and on a moving jump from its top, m/s²
/// (Observed: a least squares fit of the retail drop into the tutorial sea after the server put
/// the player 7.6 m above it, newchar records 3073 to 3108, 36 places, root mean square 0.007 m).
/// A moving jump falls from its top as from an edge. Observed: the retail
/// server places of 170 moving jumps of the own ledgers (`seqmine-2026-11-17`) that fell 0.8 m
/// or more from their top fell at a median 9.71 m/s² (middle half 9.28 to 9.94); the retail
/// client (own trace `20261217a`, record 3652) fell at 9.8 m/s² from the top of a running jump
/// off the ledge that the live test of 2026-12-18 02:30 UTC jumped from (records 3853 and 4076),
/// where the server kept the rise's pull, landed a record before the client and took it over
/// into its landing roll in the air.
pub const FALL_GRAVITY_MPS2: f32 = 9.76;
/// the fastest a scripted body falls, m/s (`FUN_142a29f70`, `0x147f41164` and `0x147f41470`)
const MAX_FALL_MPS: f32 = 100.0;
/// How far below the sea a swimming body's feet are, m (Observed: the retail own place at 18.59 m
/// in the tutorial sea of level 20, every record of the swim to shore).
pub const SWIM_DEPTH_M: f32 = 1.41;
/// Swim entry in FUN_1421ad840 (`0x147fdfb34`). The animation can lift the root to this depth
/// each record while the feet rest one centimetre deeper. The other limits are the script's alone
/// ([`Character::set_script_swims`]).
const SWIM_ENTRY_DEPTH_M: f32 = 1.40;

/// The feet of a body on a floor at least this deep under the water's surface wade, m
/// (Observed: the own state's water depth went from very shallow to shallow at feet depths of
/// 0.894 to 0.945 m and back at 0.835 to 0.897 m in about 50 changes in six lakes of an
/// open-world capture, two of them both at 0.897 m; in the newchar swim to shore it went to very
/// shallow between 0.874 and 0.842 m, and the sprint started there. No hysteresis).
pub const WADE_DEPTH_M: f32 = 0.895;
/// The share of road under the body from which it is on a road (`playeractions_global.actionlist`
/// `Traversal_Road_Sprint_Speed_Boost`: `IfOnRoad` `GreaterThanOrEqual` 0.1). `IfOnRoad` reads
/// the share at the place as it is (`FUN_142c41000`), not the `RoadStateComponent`'s state with
/// its 3 s on and 2 s off delays; retail `r-ow` records 11215 to 11245: the boost 0.3 to 0.8 s
/// after the own place entered the road, after 28 s of sprint off it.
pub const ROAD_SHARE_MIN: f32 = 0.1;
/// How far above or below the terrain a body may be and still be on its road, m
/// (`ActionConditionIfOnRoad` `HeightThreshold` 1.0, the default the action lists keep:
/// constructor `FUN_142c40cf0`; its check `FUN_145c52f40` gives no road when the place is
/// farther from the terrain height: a bridge, a roof, a cave).
pub const ROAD_HEIGHT_THRESHOLD_M: f32 = 1.0;
/// How long a mount keeps its road speeds after it leaves a road, s
/// (`javelin.mount-remain-onroad-when-offroad-seconds`, read by `FUN_145c50570`). Inferred: no
/// client file, config or default call holds the value; retail ledgers, 22 clean mounted road
/// leaves: the road speed held a median 1.045 s (quartiles 0.75 and 1.11 s).
pub const MOUNT_ROAD_HOLD_S: f32 = 1.0;
/// How long a mount's speeds then go from the road's to the off road ones, s
/// (`javelin.mount-lerp-to-offroad-from-onroad-seconds`, `FUN_145c50570`). Inferred as
/// [`MOUNT_ROAD_HOLD_S`]: the same 22 leaves eased a median 0.95 s (quartiles 0.74 and 1.15 s);
/// the hold and the ease together a median 2.05 s (quartiles 1.90 and 2.11 s).
pub const MOUNT_ROAD_EASE_S: f32 = 1.0;
/// The share of the stick's tilt an axis needs to count as that direction's key: the sine of
/// 22.5°, half of the action lists' 45° direction sectors (Inferred).
const STICK_AXIS_SHARE: f32 = 0.383;

/// What the keys of one input record ask for.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Intent {
    /// Forward (1), back (-1) or neither (0).
    pub forward: i8,
    /// Right (1), left (-1) or neither (0).
    pub right: i8,
    /// The jump key is held.
    pub jump: bool,
    /// The block key is held.
    pub block: bool,
    /// The crouch toggle is pressed in this record.
    pub crouch_toggle: bool,
    /// The prone toggle is pressed in this record.
    pub prone_toggle: bool,
    /// A game pad's left stick: right and forward, each -1 to 1; its move replaces the keys'
    /// ([`Intent::with_stick`]).
    pub stick: Option<[f32; 2]>,
}

impl Intent {
    /// This intent with no move: no direction key, stick or jump; the toggles and the
    /// held block key stay.
    #[must_use]
    pub const fn without_moves(self) -> Self {
        Self {
            forward: 0,
            right: 0,
            jump: false,
            stick: None,
            ..self
        }
    }

    /// This intent with the toggles that take a body held in `body` to `desired`, and no other
    /// (each posture change is one toggle: [`Posture::crouch_toggled`],
    /// [`Posture::prone_toggled`]).
    #[must_use]
    pub fn toward_posture(self, body: Posture, desired: Posture) -> Self {
        let crouch_toggle = body != desired && body.crouch_toggled() == desired;
        Self {
            crouch_toggle,
            prone_toggle: body != desired && !crouch_toggle,
            ..self
        }
    }

    /// This intent with the left stick `stick` (`None` at rest): its move replaces the keys',
    /// and its axes stand in for the direction keys where the rules ask for a key: an
    /// axis with at least [`STICK_AXIS_SHARE`] of the tilt.
    pub fn with_stick(self, stick: Option<[f32; 2]>) -> Self {
        let Some([right, forward]) = stick else {
            return self;
        };
        let tilt = right.hypot(forward);
        let key = |axis: f32| {
            if axis.abs() >= STICK_AXIS_SHARE * tilt {
                if axis > 0.0 { 1 } else { -1 }
            } else {
                0
            }
        };
        Self {
            forward: key(forward),
            right: key(right),
            stick,
            ..self
        }
    }

    /// The intent of a game pad's move that runs where its stick points, and the yaw it faces
    /// there, from the camera yaw `camera_yaw`: a tilted stick with no block or aim becomes a
    /// forward run with the stick's tilt, facing the camera yaw turned by the stick (the client
    /// turns the stick by the camera). Live 2026-11-17: a controller player
    /// who pulled the stick back turned round and ran on its own screen; the server read a back
    /// key, and the others saw it walk backwards facing the camera. Any other intent keeps the
    /// camera yaw.
    pub fn toward_stick(self, camera_yaw: f32) -> (Self, f32) {
        match self.stick {
            Some([right, forward]) if !self.block => {
                let stick_turn_rad = right.atan2(forward);
                (
                    Self {
                        forward: 1,
                        right: 0,
                        stick: Some([0.0, right.hypot(forward)]),
                        ..self
                    },
                    camera_yaw - stick_turn_rad,
                )
            }
            _ => (self, camera_yaw),
        }
    }

    /// The intent of the held direction keys, without a jump.
    pub fn of_keys(forward: bool, back: bool, left: bool, right: bool) -> Self {
        Self {
            forward: i8::from(forward) - i8::from(back),
            right: i8::from(right) - i8::from(left),
            ..Self::default()
        }
    }

    /// Whether a direction key is held or the stick is tilted.
    pub const fn moves(self) -> bool {
        self.forward != 0 || self.right != 0 || self.stick.is_some()
    }

    /// The intent of a rider: the posture toggles and the block do not reach the body
    /// (`playeractions_mount.actionlist`: no posture or block action while `IsMounted`).
    const fn mounted(self) -> Self {
        Self {
            block: false,
            crouch_toggle: false,
            prone_toggle: false,
            ..self
        }
    }
}

/// One input record for the character.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharacterInput {
    /// The keys.
    pub intent: Intent,
    /// The camera yaw (radians; 0 faces north, positive turns west).
    pub yaw: f32,
    /// The record's frame time, s.
    pub dt_s: f32,
}

/// How the body holds itself (`playeractions_postureinput.actionlist`: the mannequin tags
/// `Stand`, `Crouch` and `Prone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Posture {
    /// Standing.
    #[default]
    Stand,
    /// Crouching.
    Crouch,
    /// Lying prone.
    Prone,
}

impl Posture {
    /// The posture after a press of the crouch toggle (`ToggleCrouch`: `Crouch_Desired`, or
    /// `Stand_Desired` when crouching).
    const fn crouch_toggled(self) -> Self {
        match self {
            Self::Crouch => Self::Stand,
            Self::Stand | Self::Prone => Self::Crouch,
        }
    }

    /// The posture after a press of the prone toggle (`ToggleProne`: `Prone_Desired`, or
    /// `Stand_Desired` when prone).
    const fn prone_toggled(self) -> Self {
        match self {
            Self::Prone => Self::Stand,
            Self::Stand | Self::Crouch => Self::Prone,
        }
    }
}

/// The shapes of the player's character controller (`CharacterControllerResizeTypes`: the
/// action lists' `IfCanResizeCharacterController` `ResizeType`), in the order of the client's
/// resize type numbers (`FUN_14415c800`: 0 `Default`, 1 `Crouch`, 2 `Prone`, 3 `Mount`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CapsuleShape {
    /// Standing: the capsule of the character's shape ([`PLAYER_CAPSULE_LINE_M`]).
    Default,
    /// Crouching.
    Crouch,
    /// Lying prone.
    Prone,
    /// Riding a mount.
    Mount,
}

impl CapsuleShape {
    /// Every shape, in the order of the client's resize type numbers.
    pub const ALL: [Self; 4] = [Self::Default, Self::Crouch, Self::Prone, Self::Mount];

    /// Half the shape's middle line, m: the standing shape's half of [`PLAYER_CAPSULE_LINE_M`],
    /// the others' from the resize params. Observed: the client's resize (`FUN_1448a2c60`, the
    /// script context's entry `0xaf0`) gives the controller the standing shape's `m_height`
    /// times 0.5 and a resize param's half height in the same argument, with the standing
    /// shape's `m_radius` for every shape: the resize params hold no radius.
    pub(crate) const fn half_line_m(self) -> f32 {
        match self {
            Self::Default => PLAYER_CAPSULE_LINE_M / 2.0,
            Self::Crouch => CROUCH_CAPSULE_HALF_LINE_M,
            Self::Prone => PRONE_CAPSULE_HALF_LINE_M,
            Self::Mount => MOUNT_CAPSULE_HALF_LINE_M,
        }
    }

    /// The shape's height from the feet to its top, m: its middle line and a radius at each end.
    pub const fn height_m(self) -> f32 {
        2.0 * (PLAYER_RADIUS_M + self.half_line_m())
    }
}

/// A mount's speeds on one surface (a `MountMovementData` row's `<Surface>MaxSpeed`,
/// `WalkSpeed`, `SlowWalkSpeed`, `Accel`, `Decel`, `WalkAccel` and `WalkDecel`; mounts study,
/// run 15) and its turn rates (`<Surface>TurnRate*` and `WalkTurnRate`).
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MountPace {
    /// The run, m/s.
    pub run_mps: f32,
    /// The slowest speed the keys ask for, m/s.
    pub min_mps: f32,
    /// With the walk key, m/s.
    pub walk_mps: f32,
    /// With the walk key and the slow walk setting (6271), m/s.
    pub slow_walk_mps: f32,
    /// How fast the run is reached, m/s².
    pub acceleration_mps2: f32,
    /// How fast the speed falls, m/s².
    pub deceleration_mps2: f32,
    /// How fast the walk is reached, m/s².
    pub walk_acceleration_mps2: f32,
    /// How fast the walk's speed falls, m/s².
    pub walk_deceleration_mps2: f32,
    /// The turn rates with keys and mouse.
    pub turn: MountTurn,
    /// The turn rates with a game pad.
    pub turn_gamepad: MountTurn,
    /// The turn rate of the walk.
    pub walk_turn_rate: f32,
}

/// A mount's turn rates on one surface for one input device: the share of the angle left to the
/// facing target that each 1/30 s turns, by the mount's speed (`FUN_142b27320`).
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MountTurn {
    /// `TurnRateMinSpeed`, `TurnRateMidSpeed` and `TurnRateMaxSpeed`, m/s.
    pub speeds_mps: [f32; 3],
    /// `TurnRateAtMinSpeed`, `TurnRateAtMidSpeed` and `TurnRateAtMaxSpeed`.
    pub rates: [f32; 3],
}

impl MountTurn {
    /// The turn rates of one device's `rates`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "turn speeds of a few metres per second and shares under 1"
    )]
    const fn of(rates: TurnRates) -> Self {
        let [min, mid, max] = rates.speeds;
        let [at_min, at_mid, at_max] = rates.rates;
        Self {
            speeds_mps: [min as f32, mid as f32, max as f32],
            rates: [at_min as f32, at_mid as f32, at_max as f32],
        }
    }
}

/// A mount's speeds on each surface (client enum `MountMovementSurfaces`) and its dash.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MountPaces {
    /// On a road.
    pub on_road: MountPace,
    /// Off the roads.
    pub off_road: MountPace,
    /// In very shallow water ([`WaterDepth::VeryShallow`]).
    pub very_shallow_water: MountPace,
    /// In shallow water ([`WaterDepth::Shallow`]).
    pub shallow_water: MountPace,
    /// Swimming.
    pub deep_water: MountPace,
    /// `DashSpeedScaler`: the dash's share of the run.
    pub dash_speed_scale: f32,
    /// `DashAccelScaler`: the dash's share of the acceleration.
    pub dash_acceleration_scale: f32,
    /// `GravityMod`.
    pub gravity: f32,
    /// Up a slope.
    pub uphill: MountSlope,
    /// Down a slope.
    pub downhill: MountSlope,
}

impl MountPace {
    /// The speeds of one surface's `speeds`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "mount speeds of a few metres per second"
    )]
    pub const fn of(speeds: SurfaceSpeeds) -> Self {
        Self {
            run_mps: speeds.max_speed as f32,
            min_mps: speeds.min_speed as f32,
            walk_mps: speeds.walk_speed as f32,
            slow_walk_mps: speeds.slow_walk_speed as f32,
            acceleration_mps2: speeds.acceleration as f32,
            deceleration_mps2: speeds.deceleration as f32,
            walk_acceleration_mps2: speeds.walk_acceleration as f32,
            walk_deceleration_mps2: speeds.walk_deceleration as f32,
            turn: MountTurn::of(speeds.turn),
            turn_gamepad: MountTurn::of(speeds.turn_gamepad),
            walk_turn_rate: speeds.walk_turn_rate as f32,
        }
    }

    /// These speeds and turn rates moved a `share` (0 to 1) of the way to `to`'s.
    fn toward(self, to: Self, share: f32) -> Self {
        let blend = |from: f32, to: f32| from + (to - from) * share;
        let turn = |from: MountTurn, to: MountTurn| MountTurn {
            speeds_mps: std::array::from_fn(|index| {
                blend(from.speeds_mps[index], to.speeds_mps[index])
            }),
            rates: std::array::from_fn(|index| blend(from.rates[index], to.rates[index])),
        };
        Self {
            run_mps: blend(self.run_mps, to.run_mps),
            min_mps: blend(self.min_mps, to.min_mps),
            walk_mps: blend(self.walk_mps, to.walk_mps),
            slow_walk_mps: blend(self.slow_walk_mps, to.slow_walk_mps),
            acceleration_mps2: blend(self.acceleration_mps2, to.acceleration_mps2),
            deceleration_mps2: blend(self.deceleration_mps2, to.deceleration_mps2),
            walk_acceleration_mps2: blend(self.walk_acceleration_mps2, to.walk_acceleration_mps2),
            walk_deceleration_mps2: blend(self.walk_deceleration_mps2, to.walk_deceleration_mps2),
            turn: turn(self.turn, to.turn),
            turn_gamepad: turn(self.turn_gamepad, to.turn_gamepad),
            walk_turn_rate: blend(self.walk_turn_rate, to.walk_turn_rate),
        }
    }
}

impl MountPaces {
    /// The speeds of `surface`.
    const fn on(&self, surface: MountSurface) -> MountPace {
        match surface {
            MountSurface::OnRoad => self.on_road,
            MountSurface::OffRoad => self.off_road,
            MountSurface::InVeryShallowWater => self.very_shallow_water,
            MountSurface::InShallowWater => self.shallow_water,
            MountSurface::InDeepWater => self.deep_water,
        }
    }

    /// The speeds of a mount `on_s` s on `surface` after it came from `left` (`FUN_145c50570`,
    /// Observed): off the roads right after a road, the road's speeds for [`MOUNT_ROAD_HOLD_S`],
    /// then linear to the off road speeds over [`MOUNT_ROAD_EASE_S`]; else the surface's own
    /// speeds at once.
    fn after(&self, surface: MountSurface, left: MountSurface, on_s: f32) -> MountPace {
        let own = self.on(surface);
        if surface != MountSurface::OffRoad || left != MountSurface::OnRoad {
            return own;
        }
        if on_s <= MOUNT_ROAD_HOLD_S {
            self.on_road
        } else if on_s < MOUNT_ROAD_HOLD_S + MOUNT_ROAD_EASE_S {
            self.on_road
                .toward(own, (on_s - MOUNT_ROAD_HOLD_S) / MOUNT_ROAD_EASE_S)
        } else {
            own
        }
    }

    /// The speeds of the movement row `movement`.
    #[allow(clippy::cast_possible_truncation, reason = "dash scales near 1")]
    pub fn of(movement: &MountMovement) -> Self {
        Self {
            on_road: MountPace::of(movement.on(MountSurface::OnRoad)),
            off_road: MountPace::of(movement.on(MountSurface::OffRoad)),
            very_shallow_water: MountPace::of(movement.on(MountSurface::InVeryShallowWater)),
            shallow_water: MountPace::of(movement.on(MountSurface::InShallowWater)),
            deep_water: MountPace::of(movement.on(MountSurface::InDeepWater)),
            dash_speed_scale: movement.dash_speed_scale as f32,
            dash_acceleration_scale: movement.dash_acceleration_scale as f32,
            gravity: movement.gravity as f32,
            uphill: movement.uphill,
            downhill: movement.downhill,
        }
    }
}

/// What a mount does under its rider now, for the player's script.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MountNow {
    /// The mount's speeds.
    pub paces: MountPaces,
    /// Its speeds on the surface under it, eased from the one it left.
    pub pace: MountPace,
    /// The surface under it.
    pub surface: MountSurface,
    /// It dashes.
    pub dashing: bool,
    /// The walk key gives the slow walk.
    pub slow_walk: bool,
}

/// A body on a mount: the mount's speeds, the surface under it, and the rider's dash and slow
/// walk.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct Mounted {
    paces: MountPaces,
    /// The speeds of the surface under the mount now.
    pace: MountPace,
    /// The surface under the mount now.
    surface: MountSurface,
    /// The surface it was on before.
    left: MountSurface,
    /// How long it has been on `surface`, s.
    surface_s: f32,
    dashing: bool,
    slow_walk: bool,
}

/// The carried form of a body's place (a handoff carries the body): x, y, z in metres.
mod position_form {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::movement::Position;

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "the signature `serde(with)` asks for"
    )]
    pub(super) fn serialize<S: Serializer>(at: &Position, to: S) -> Result<S::Ok, S::Error> {
        [at.x, at.y, at.z].serialize(to)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Position, D::Error> {
        let [x, y, z] = <[f32; 3]>::deserialize(from)?;
        Ok(Position { x, y, z })
    }
}

/// Where the character is between the floors.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum Vertical {
    /// On a floor.
    Grounded,
    /// In a jump, rising at `rise` m/s (falling below 0).
    Jumping(f32),
    /// Falling off a floor, rising at this speed (falling below 0).
    Falling(f32),
}

/// A player's character as the server moves it.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Character {
    #[serde(with = "position_form")]
    position: Position,
    speed_mps: f32,
    /// The direction of its motion (a unit vector in the ground plane).
    heading: [f32; 2],
    vertical: Vertical,
    /// How fast gravity pulls it down in the air while its script moves it, m/s.
    script_fall_mps: f32,
    /// its last step left it supported ([`leaves_supported`])
    supported: bool,
    /// a climb took it through the level, and it was not free of the level's solids since: they
    /// push it out ([`PushOut`])
    in_level_by_climb: bool,
    /// It swims: it ended the record before at the swim depth, or in the water with a script that
    /// swims.
    swimming: bool,
    /// Its script swims ([`Character::set_script_swims`]). A handoff does not carry it: the sim
    /// sets it before each record.
    #[serde(skip)]
    script_swims: bool,
    posture: Posture,
    /// Its equip load category. A handoff does not carry it: the sim sets it from the gear
    /// before each record.
    #[serde(skip)]
    equip_load: EquipLoad,
    /// Where its step stops ([`Character::set_halt_arc`]).
    halt_arc: Option<HaltArc>,
    /// The body's yaw (radians, positive turns left), as its script turned it; `None` before its
    /// first record.
    body_yaw: Option<f32>,
    /// The mount it rides.
    mount: Option<Mounted>,
}

/// The height of a swimming body's feet in the sea at `sea_level_m`.
pub fn swim_floor(sea_level_m: f32) -> f32 {
    sea_level_m - SWIM_DEPTH_M
}

/// The swim height if the feet at this position are deep enough to swim.
/// Keep a rising bank or the lower boundary of the water under the feet
/// when the last centimetre to the resting height would cross it.
pub fn swim_height_at(
    ground: &(impl Ground + ?Sized),
    at: Position,
    sea_level_m: f32,
) -> Option<f32> {
    let surface = ground.water_at_feet(at, sea_level_m)?;
    if at.z > surface - SWIM_ENTRY_DEPTH_M {
        return None;
    }
    let rest = swim_floor(surface);
    if at.z > rest {
        let resting = Position { z: rest, ..at };
        if ground.water_at_feet(resting, sea_level_m).is_none() {
            return Some(at.z);
        }
        if let Some(floor) = ground.floor_at(at.x, at.y, at.z) {
            return Some(rest.max(floor.min(at.z)));
        }
    }
    Some(rest)
}

/// Wraps an angle in radians into `(-PI, PI]`.
pub(crate) fn wrap_angle(mut angle: f32) -> f32 {
    while angle > std::f32::consts::PI {
        angle -= std::f32::consts::TAU;
    }
    while angle <= -std::f32::consts::PI {
        angle += std::f32::consts::TAU;
    }
    angle
}

/// The step of a body in one record as the player's script asks for it
/// ([`crate::slayer_script::motion::ScriptMotion::body_step`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScriptedStep {
    /// The move on the ground plane, m.
    pub move_m: [f32; 2],
    /// The body's yaw, rad, counter-clockwise seen from above.
    pub yaw: f32,
    /// The move up, m: the clip's root and what the script adds.
    pub lift_m: f32,
    /// The share of gravity that pulls the body off the floor; 0: it keeps its height.
    pub gravity: f32,
}

/// The unit vector in the ground plane of camera yaw `yaw`: forward and right.
pub fn yaw_axes(yaw: f32) -> ([f32; 2], [f32; 2]) {
    let (sin, cos) = yaw.sin_cos();
    ([-sin, cos], [cos, sin])
}

/// Where a body at `from` stops whose step to `to` meets a floor `floor` that rises more than
/// the plain step [`STEP_UP_M`] over its feet and that it does not climb. The faces of the
/// structures already stop a body short of a rise that has a face ([`slide_along_solids`]); a
/// rise that is left has no face the capsule meets. A rise of the terrain (or a slope too steep
/// to walk, [`climbs_walkable_slope`]) is an obstacle the body stays out of: it keeps its place
/// (VM 2026-11-30 05:46:18: a player climbing a slope at 8213.9 4979.8 stood 1.05 m under the
/// terrain, 68.03, with no floor over the feet). A structure's top is one the floor search
/// reads beside the path (the body passes a structure's corner): the body goes on to `to` when
/// its capsule fits there ([`capsule_fits`]), did not fit at `from` either (a body set down in a
/// solid: the slide takes it no deeper into the faces it is in) or leaves a solid it is in at
/// `from` and goes no deeper ([`leaves_solid`]); else it stays at `from`. Observed (rubber1 log 2026-12-03
/// 18:56:17, sim record 2038): a body that passed a box 1.06 m high facing it stood with its
/// feet at 44.97 m in the box, whose top was 46.01 m, where its client stood beside the box.
fn stay_out_of_rise(
    ground: &(impl Ground + ?Sized),
    from: Position,
    to: Position,
    floor: f32,
) -> Position {
    let terrain_rise = ground
        .height_at(to.x, to.y)
        .is_some_and(|terrain| (terrain - floor).abs() <= f32::EPSILON);
    let passes = !terrain_rise
        && (capsule_fits(ground, to, CapsuleShape::Default)
            || !capsule_fits(ground, from, CapsuleShape::Default)
            || leaves_solid(ground, from, to, CapsuleShape::Default));
    if passes {
        to
    } else {
        Position {
            x: from.x,
            y: from.y,
            ..to
        }
    }
}

/// Where a body in the air at `from` stops whose step goes to `to`: a top more than the plain
/// step [`STEP_UP_M`] over its feet there is the side of an obstacle, not a floor it reaches
/// ([`Character::lands`]), and the body stays out of it as a walking body does
/// ([`stay_out_of_rise`]); the faces of the structures stopped it at their sides already
/// ([`slide_along_solids`]). Observed (patched client trace, live 2026-12-09 20:39:37 UTC,
/// records 6937 to 6949, a jump at a box 1.05 m high): the client's body met the box's side in
/// the jump's fourth record and slid along it, while ours flew on into the box at the jump's
/// speed for 9 records (1.1 m apart), mantled from inside it and took the client over.
fn stop_at_side_in_air(
    ground: &(impl Ground + ?Sized),
    from: Position,
    to: Position,
    shape: CapsuleShape,
) -> Position {
    let stop = match ground.floor_at(to.x, to.y, from.z) {
        Some(floor) if floor - from.z > STEP_UP_M => stay_out_of_rise(ground, from, to, floor),
        _ => to,
    };
    keep_head_room(ground, from, stop, shape)
}

/// `to`, the end of a step from `from`, when the body has head room there ([`has_head_room`],
/// the feet at the higher of the two heights) or the step leaves a solid the body is in
/// ([`leaves_solid`]); else `from`'s place at `to`'s height: the body stays out from under a
/// solid lower than itself, as it stays out of a rise. Live 2026-12-10
/// 02:52:38 UTC (sim records 5834 to 5852 at 9585.4 2559.4): the floors under the feet let a
/// walking, then falling body go on under a rock's overhang 0.5 to 0.8 m over its feet, into
/// the hill, where the client stood beside the rock.
fn keep_head_room(
    ground: &(impl Ground + ?Sized),
    from: Position,
    to: Position,
    shape: CapsuleShape,
) -> Position {
    let feet = Position {
        z: from.z.max(to.z),
        ..to
    };
    if from.horizontal_distance(to) <= f32::EPSILON
        || has_head_room(ground, feet, shape)
        || leaves_solid(ground, from, to, shape)
    {
        to
    } else {
        Position {
            x: from.x,
            y: from.y,
            ..to
        }
    }
}

/// Whether a body at `from` with no head room there ([`has_head_room`]: it stands in a solid)
/// steps to `to` no deeper into it: the floor over its feet there (the floor search from the
/// feet, a solid's top) is no higher than at `from`. A body set down in a solid (an unstuck or
/// a teleport) is not held in it, as the client's body leaves it (live 2026-12-11, an unstuck
/// into rocks: the client's body moved out at 0.3 to 0.5 m/s; it pushes a body out of each contact,
/// `FUN_1410da990`, ours only out of a character's body and after a climb, [`PushOut`]), and one
/// that is in a solid goes no further in. The same rule as a character's body ([`crate::AmongCharacters`]).
fn leaves_solid(
    ground: &(impl Ground + ?Sized),
    from: Position,
    to: Position,
    shape: CapsuleShape,
) -> bool {
    let top_over_feet = |at: Position| {
        ground
            .floor_at(at.x, at.y, from.z)
            .map_or(from.z, |floor| floor.max(from.z))
    };
    !has_head_room(ground, from, shape) && top_over_feet(to) <= top_over_feet(from)
}

/// Whether a body at `from` whose step to `to` meets a floor more than the plain step
/// [`STEP_UP_M`] over its feet goes up a walkable slope there: the step is cut into parts so
/// short that the steepest walkable slope ([`MAX_WALKABLE_SLOPE_DEG`]) rises at most a plain
/// step over each, and the floor at the end of each part (`floor_at`, searched from the floor
/// of the part before) lies at most a plain step over the floor before it. A ramp or stairs of
/// a structure that a fast motion climbs in one record rise more than a step over the feet in
/// that record, but less than a step over each part. Observed (VM sim log 2026-12-10, records
/// 5651 to 5686, stairs at 6835.8 2302.2 whose collision rises 0.8 m per metre): a charged
/// heavy's lunge moved the body 0.43 to 0.55 m in a record and the floor ahead lay 0.45 m over
/// its feet; the body stayed at 40.73 m inside the stairs while the client stood on them at
/// 41.48 m, and the corrections pulled the client into the stairs.
fn climbs_walkable_slope(
    from: Position,
    to: Position,
    floor_at: impl Fn(&Position) -> Option<f32>,
) -> bool {
    let length = from.horizontal_distance(to);
    if length <= f32::EPSILON {
        return false;
    }
    let part_m = STEP_UP_M / MAX_WALKABLE_SLOPE_DEG.to_radians().tan();
    let (mut done_m, mut feet_m) = (0.0, from.z);
    while done_m < length {
        done_m = (done_m + part_m).min(length);
        let share = done_m / length;
        let at = Position {
            x: from.x + (to.x - from.x) * share,
            y: from.y + (to.y - from.y) * share,
            z: feet_m,
        };
        match floor_at(&at) {
            Some(floor) if floor - feet_m <= STEP_UP_M => feet_m = floor,
            _ => return false,
        }
    }
    true
}

/// Whether the automatic step-up takes a body at `feet` that moves along `way` (a unit vector in
/// the ground plane): the client's step-up detection ([`TraversalFacts`]) finds a top no higher
/// than [`AUTO_STEP_UP_M`]. Observed: beside the end of a loot crate 0.5 m high the client did not
/// step up (live 2026-12-03 17:33 UTC, client trace `ownaction-body-20261203b` lines 8743 to
/// 8754), nor onto a rim 0.48 m high whose top further in is 0.71 m high (client trace
/// 2026-12-23, records 9664 to 9667).
fn auto_step_up_holds(ground: &(impl Ground + ?Sized), feet: Position, way: [f32; 2]) -> bool {
    TraversalFacts::only(Traversal::StepUp, ground, feet, way)
        .step_up
        .is_some_and(|ledge| ledge.rise_m <= AUTO_STEP_UP_M)
}

/// The longest part of a step that [`slide_along_solids`] moves against the contact planes of
/// one place, m. Inferred: our choice, a quarter of the capsule's radius: the push of a post or
/// an edge turns little over it, a thin rail cannot pass between two parts, and a run's record
/// (0.18 m at 5.5 m/s) takes two parts.
const SLIDE_PART_M: f32 = PLAYER_RADIUS_M / 4.0;
/// How far to each side of a low face [`side_planes`] looks for the top of its solid, m: a
/// step's face has its top at the contact or over it, a steep slope or a wall none within the
/// step. Inferred: our choice, a crack.
pub(crate) const FACE_SIDE_M: f32 = 0.01;
/// the distance [`Character::walk`] shortens by the slope of a step that follows it already: none
const NO_MORE_SLOPE_M: f32 = 0.0;

/// the plane under the middle of a body at `feet` ([`Ground::plane_under`]): `None` where nothing
/// is under it or the surface is too steep to stand on (`FUN_141714b40`)
fn floor_plane(ground: &(impl Ground + ?Sized), feet: Position) -> Option<FloorPlane> {
    let min_up = MAX_WALKABLE_SLOPE_DEG.to_radians().cos();
    ground
        .plane_under(feet)
        .filter(|plane| plane.normal[2] >= min_up)
}

/// how much the floor under the middle of a body at `feet` rises along `way` (a unit vector in
/// the ground plane), m per m: the plane at the one point the client's ray down meets
/// (`FUN_141714b40`, `FUN_142a256a0`), along which it moves the body (`FUN_142a2ac20`)
pub fn floor_steepness(ground: &(impl Ground + ?Sized), feet: Position, way: [f32; 2]) -> f32 {
    floor_plane(ground, feet).map_or(
        0.0,
        |FloorPlane {
             normal: [x, y, up], ..
         }| { -(x * way[0] + y * way[1]) / up },
    )
}

/// How far a solid may reach into the capsule where the capsule still fits ([`capsule_fits`]),
/// m: a body the slide stopped at a solid touches it, within the rounding of its contact. From
/// the retail places on structures: the nearest stood 0.408 m from a solid, 0.002 m inside the
/// radius.
const CAPSULE_FIT_SKIN_M: f32 = 0.002;
/// How far a slide may pass a plane by rounding and still count as on it, m.
const PLANE_ROUNDING_M: f32 = 1e-5;

/// The radius and the rise of a round bottom that rests only on the floor right under its
/// centre ([`Ground::round_floor_at`]): the step test at a face reads that floor, also through
/// the round bottom of the character's ground. Offline 2026-12-14, open world stairs at 2765.5
/// 4480.8 (a retail capture's walk up them): the round bottom's floor at a riser's top edge
/// read the next step, 0.43 m over the feet, and the riser of a 0.31 m step stood the body.
pub(crate) const POINT_BOTTOM_M: f32 = 0.0;

/// The middle line of the capsule of `shape` with its feet at `feet`: its lower and its upper
/// end.
pub(crate) fn capsule_line(feet: Position, shape: CapsuleShape) -> [Position; 2] {
    [
        Position {
            z: feet.z + PLAYER_RADIUS_M,
            ..feet
        },
        Position {
            z: feet.z + shape.height_m() - PLAYER_RADIUS_M,
            ..feet
        },
    ]
}

/// whether the middle line of the capsule of `shape` ends under the automatic step-up's height
/// ([`AUTO_STEP_UP_M`]): only the prone one's does
fn lies_low(shape: CapsuleShape) -> bool {
    shape.height_m() - PLAYER_RADIUS_M < AUTO_STEP_UP_M
}

/// whether nothing stands at the automatic step-up's height between the middle of a body at `feet`
/// and just behind its contact at `point`, which pushes it along `push`
fn free_over_step(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    point: [f32; 3],
    push: [f32; 2],
) -> bool {
    let over = Position {
        z: feet.z + AUTO_STEP_UP_M,
        ..feet
    };
    let behind = Position {
        x: point[0] - push[0] * FACE_SIDE_M,
        y: point[1] - push[1] * FACE_SIDE_M,
        ..over
    };
    ground.first_solid(over, behind).is_none()
}

/// the gentle slope that a body of `shape` on foot with its feet at `feet` goes up on at its steep
/// `contact` with a low solid: `None` where it is a side. Observed (`FUN_141683980`,
/// `FUN_1416824c0`): the solid of the contact has a walkable top just behind the contact, over the
/// feet and at most the step's height over them ([`LOW_STEP_M`]), and does not stand before that
/// top. no other solid counts ([`Ground::solid_top`]): the floor behind a thin rail is no top of the
/// rail. the top may lie lower than the contact: the client went up on a rock whose top falls away
/// behind its rim (trace of 2026-12-25, records 35687 to 35695). what a mount does at one is
/// [`rides_over`]'s
fn low_step_normal(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    shape: CapsuleShape,
    contact: &CapsuleContact,
) -> Option<[f32; 3]> {
    let (steepest_side, steepest_up) = MAX_WALKABLE_SLOPE_DEG.to_radians().sin_cos();
    let [push_x, push_y, up] = contact.normal;
    let solid = contact.solid?;
    if shape == CapsuleShape::Mount || !(-LOW_STEP_UP_LESS..steepest_up).contains(&up) {
        return None;
    }
    let [ahead_x, ahead_y] = [contact.point[0] - feet.x, contact.point[1] - feet.y];
    let ahead_m = ahead_x.hypot(ahead_y);
    let across = push_x.hypot(push_y);
    if ahead_m <= f32::EPSILON || across <= f32::EPSILON {
        return None;
    }
    let over = Position {
        z: feet.z + LOW_STEP_M,
        ..feet
    };
    let behind = Position {
        x: contact.point[0] + ahead_x / ahead_m * LOW_STEP_BEHIND_M,
        y: contact.point[1] + ahead_y / ahead_m * LOW_STEP_BEHIND_M,
        ..over
    };
    let top = ground.solid_top(solid, over, behind, LOW_STEP_M)?;
    let steps = top.normal[2] >= steepest_up && top.height_m > feet.z;
    let slope_up = steepest_side - LOW_STEP_UP_LESS;
    let length = steepest_up.hypot(slope_up);
    steps.then(|| {
        [
            push_x / across * steepest_up / length,
            push_y / across * steepest_up / length,
            slope_up / length,
        ]
    })
}

/// A solid's side that a capsule meets ([`side_planes`]): the unit direction in the ground
/// plane in which it pushes the capsule, how far the capsule may go against it on the ground
/// plane before it touches it, m (negative where the solid reaches into the capsule), how far the
/// solid pushes a capsule that is in it out of it, m ([`way_out`]), whether the solid is a
/// character's body ([`CapsuleContact::of_character`]), and whether a mount rides over it
/// ([`rides_over`]).
type SidePlane = ([f32; 2], f32, f32, bool, bool);

/// The sides of the solids of `ground` within `reach_m` of the capsule of `shape` with its feet
/// at `feet`: each contact ([`Ground::capsule_contacts`]) with a face that is no floor (one that
/// faces up less than the steepest walkable slope, [`MAX_WALKABLE_SLOPE_DEG`]) and pushes the
/// capsule along the ground plane, as a plane ([`SidePlane`]). A floor is the floor search's: the
/// body steps onto it or stays out of it ([`Character::walk_floor`]). A face whose contact is
/// lower than the automatic step-up's height ([`AUTO_STEP_UP_M`]) over the feet is a step's face
/// when its solid has a top at the contact or over it on either side of the face
/// ([`FACE_SIDE_M`]): no side when the top is within the plain step of `free_steps` of the feet,
/// or within the automatic step-up's height and `steps_up` says the body
/// steps up onto it. A face that faces down is a solid's underside: its top is the floor under
/// the contact, as the solid's sides block the body where its top is too high. Retail tutorial
/// capture `newchar-retail-2026-09-18` 305.2 s, a low round load on the ship's deck at 578.2
/// 379.7 (top 0.35 m over the deck): its round side's faces below the top face down, the floor
/// under them lies 2 to 7 mm under the contact, and the body slid along it at 0.8 m/s where the
/// client walked on. A face too steep to stand on with no such top (a steep slope, a plank) is
/// a side down to the feet. A body on foot or in the air has no plain step ([`FreeSteps`]): what
/// pushes its round bottom steeper than the steepest walkable slope is a side, also the edge of a
/// flat top, but on foot not a low solid it goes up onto ([`low_step_normal`]). A capsule that lies lower than
/// the automatic step-up ([`lies_low`]) has no side higher up that a leaning wall could stop, so
/// for it such a face is a step only with nothing over it ([`free_over_step`]): live 2026-12-23, a
/// crawling player went through a cannon's closed wall. `contacts` is the list the contacts are
/// read into.
fn side_planes(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    shape: CapsuleShape,
    reach_m: f32,
    free_steps: FreeSteps,
    mut steps_up: impl FnMut() -> bool,
    contacts: &mut Vec<CapsuleContact>,
) -> Vec<SidePlane> {
    let min_up = MAX_WALKABLE_SLOPE_DEG.to_radians().cos();
    contacts.clear();
    ground.capsule_contacts(
        capsule_line(feet, shape),
        PLAYER_RADIUS_M,
        reach_m,
        contacts,
    );
    let step_top = |contact: &CapsuleContact, push: [f32; 2]| {
        let [x, y, z] = contact.point;
        [FACE_SIDE_M, -FACE_SIDE_M]
            .into_iter()
            .filter_map(|side_m| {
                ground.round_floor_at(
                    x + push[0] * side_m,
                    y + push[1] * side_m,
                    feet.z,
                    POINT_BOTTOM_M,
                    POINT_BOTTOM_M,
                )
            })
            .filter(|top| {
                (*top >= z - FACE_SIDE_M
                    || (contact.face[2] < 0.0
                        && (!lies_low(shape) || free_over_step(ground, feet, contact.point, push))))
                    && *top <= feet.z + AUTO_STEP_UP_M
            })
            .reduce(f32::min)
    };
    let plain_step_m = match free_steps {
        FreeSteps::Plain(height_m) => Some(height_m),
        FreeSteps::Low | FreeSteps::Nothing => None,
    };
    contacts
        .iter()
        .filter(|contact| {
            let side = match plain_step_m {
                Some(_) => contact.face,
                None => contact.normal,
            };
            side[2] < min_up
                && (free_steps != FreeSteps::Low
                    || low_step_normal(ground, feet, shape, contact).is_none())
        })
        .filter_map(|contact| {
            let across = contact.normal[0].hypot(contact.normal[1]);
            if across <= f32::EPSILON {
                return None;
            }
            let push = [contact.normal[0] / across, contact.normal[1] / across];
            let step = plain_step_m.is_some_and(|plain_step_m| {
                contact.point[2] < feet.z + AUTO_STEP_UP_M
                    && step_top(contact, push)
                        .is_some_and(|top| top <= feet.z + plain_step_m || steps_up())
            });
            let ridden = shape == CapsuleShape::Mount
                && plain_step_m.is_some()
                && rides_over(ground, feet, contact, contacts);
            let room_m = contact.gap_m / across;
            let out_m = way_out(contact, across);
            (!step).then_some((push, room_m, out_m, contact.of_character(), ridden))
        })
        .collect()
}

/// The part of `want` (a step on the ground plane) that goes into none of `planes` further
/// than it may: the nearest such step to `want`, its part into each plane at most the room
/// before the plane (none where a solid touches or reaches into the capsule: a capsule in a
/// solid may leave it but not go deeper). The planes cut the ground plane to a convex region
/// that holds the stand-still, so the nearest step is `want` itself, `want` slid onto one
/// plane, or a corner of two.
fn clip_to_planes(want: [f32; 2], planes: &[SidePlane]) -> [f32; 2] {
    let along = |a: [f32; 2], b: [f32; 2]| a[0] * b[0] + a[1] * b[1];
    let free = |way: [f32; 2]| {
        planes
            .iter()
            .all(|(push, room_m, ..)| -along(way, *push) <= room_m.max(0.0) + PLANE_ROUNDING_M)
    };
    if free(want) {
        return want;
    }
    let on_plane = planes.iter().map(|(push, room_m, ..)| {
        let off = -room_m.max(0.0) - along(want, *push);
        [want[0] + push[0] * off, want[1] + push[1] * off]
    });
    let corners = planes.iter().enumerate().flat_map(|(first, a)| {
        planes[first + 1..].iter().filter_map(move |b| {
            let determinant = a.0[0] * b.0[1] - a.0[1] * b.0[0];
            (determinant.abs() > f32::EPSILON).then(|| {
                let (room_a, room_b) = (-a.1.max(0.0), -b.1.max(0.0));
                [
                    (room_a * b.0[1] - room_b * a.0[1]) / determinant,
                    (a.0[0] * room_b - b.0[0] * room_a) / determinant,
                ]
            })
        })
    });
    let off = |way: &[f32; 2]| (way[0] - want[0]).hypot(way[1] - want[1]);
    on_plane
        .chain(corners)
        .filter(|way| free(*way))
        .min_by(|a, b| off(a).total_cmp(&off(b)))
        .unwrap_or([0.0, 0.0])
}

/// how the solids that a body is in push it out in a step ([`push_out`]). the client's solids all
/// push. ours only hold the body, but for characters' bodies and right after a climb
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PushOut {
    /// how long the step is, s
    pub time_s: f32,
    /// whether the level's solids push too ([`Character::step_through_level`])
    pub of_level: bool,
}

/// `held` (the part of a step that `planes` leave) with the `out` push of the solids that the
/// capsule is in, each [`PUSH_OUT_PER_S`] of its depth ([`way_out`]).
/// Observed (client trace of 2026-12-24, no keys held, records 15765 to 15775): out of a mob 0.0919 m
/// in a record at 1.378 m deep, then each step 0.933 of the one before. as in the client
/// (`FUN_141108970`), each plane in turn adds what it misses, until none misses more than
/// [`PUSH_SETTLED_MPS`]. planes that do not agree in [`PUSH_ROUNDS`] rounds leave half of it, so two
/// bodies nearly face to face throw no body far along them
fn push_out(held: [f32; 2], planes: &[SidePlane], out: PushOut) -> [f32; 2] {
    let pushes =
        |&(_, _, out_m, of_character, _): &SidePlane| out_m > 0.0 && (of_character || out.of_level);
    if !planes.iter().any(pushes) {
        return held;
    }
    let mut way = held;
    for round in 0..=PUSH_ROUNDS {
        let mut most_missed_m = 0.0_f32;
        for plane in planes {
            let &(push, room_m, out_m, ..) = plane;
            let least_m = if pushes(plane) {
                PUSH_OUT_PER_S * out.time_s * out_m
            } else {
                -room_m.max(0.0)
            };
            let missed_m = (least_m - (way[0] * push[0] + way[1] * push[1])).max(0.0);
            way = [way[0] + push[0] * missed_m, way[1] + push[1] * missed_m];
            most_missed_m = most_missed_m.max(missed_m);
        }
        if round < PUSH_ROUNDS && most_missed_m <= PUSH_SETTLED_MPS * out.time_s {
            return way;
        }
    }
    way.map(|part_m| part_m * UNSETTLED_PUSH_SHARE)
}

/// how far `contact`, whose normal goes `across` along the ground plane, pushes a body on a floor
/// that is in it, m. every contact plane of the client does so along its normal
/// (`FUN_1410da990`): one that leans back lifts the body too, one that leans over it presses it on
/// the floor. a level's face past the middle line has no known side and pushes nothing. a
/// character's body has a middle line, so it pushes from any depth. Observed (client trace, bodies
/// with no keys held): 0.0190 m in a record at 0.294 m deep in a rock, 0.0164 m at 0.257 m in a face
/// that leans back 20 degrees
fn way_out(contact: &CapsuleContact, across: f32) -> f32 {
    let depth_m = (-contact.gap_m).max(0.0);
    if !contact.of_character() && depth_m >= PLAYER_RADIUS_M {
        0.0
    } else if contact.of_character() || contact.normal[2] < 0.0 {
        depth_m / across
    } else {
        depth_m * across
    }
}

/// how near a floor's contact stops the capsule, m. Observed (client traces of 2026-12-23): it goes
/// along a face or an edge 0.001 to 0.012 m off it
const TOUCH_GAP_M: f32 = 0.005;
/// how much nearer than its stop a contact counts as touched, m: the rounding of a place in the
/// world
const TOUCH_ROUNDING_M: f32 = 5e-4;
/// the longest part of a step that [`slide_over_floors`] looks for a new contact in, m. Inferred:
/// our choice, longer parts meet an edge late (0.021 m off the client with 0.055 m)
const TOUCH_PART_M: f32 = 0.02;
/// the least a part of a step goes on, m: its planes hold a body that goes less, and so they do in
/// the parts after it
const LEAST_PART_M: f32 = 1e-6;
/// how many contacts one part of a step may meet
const TOUCHES_PER_PART: usize = 6;
/// the least cosine between the normals of two contacts that are the same plane
const SAME_PLANE_COS: f32 = 0.999;

/// a contact plane: its unit normal and the least a step goes along it, m
type ContactPush = ([f32; 3], f32);

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `to` plus `share` of `way`
fn add_share(to: [f32; 3], way: [f32; 3], share: f32) -> [f32; 3] {
    [0, 1, 2].map(|axis| way[axis].mul_add(share, to[axis]))
}

/// the step nearest `want` that goes along each of `pushes` as far as it asks: `want` itself,
/// `want` on one plane, on the line of two or at the corner of three
fn clip_to_pushes(want: [f32; 3], pushes: &[ContactPush]) -> [f32; 3] {
    let free = |step: [f32; 3]| {
        pushes
            .iter()
            .all(|(normal, least_m)| dot(step, *normal) >= least_m - PLANE_ROUNDING_M)
    };
    if free(want) {
        return want;
    }
    let mut steps = Vec::new();
    for (first, (a, least_a)) in pushes.iter().enumerate() {
        let short_a = least_a - dot(want, *a);
        steps.push(add_share(want, *a, short_a));
        for (second, (b, least_b)) in pushes.iter().enumerate().skip(first + 1) {
            let short_b = least_b - dot(want, *b);
            let both = dot(*a, *b);
            let apart = both.mul_add(-both, 1.0);
            if apart <= f32::EPSILON {
                continue;
            }
            let on_a = add_share(want, *a, both.mul_add(-short_b, short_a) / apart);
            steps.push(add_share(on_a, *b, both.mul_add(-short_a, short_b) / apart));
            let line = cross(*a, *b);
            for (c, least_c) in &pushes[second + 1..] {
                let volume = dot(line, *c);
                if volume.abs() <= f32::EPSILON {
                    continue;
                }
                let corner = add_share([0.0; 3], cross(*b, *c), least_a / volume);
                let corner = add_share(corner, cross(*c, *a), least_b / volume);
                steps.push(add_share(corner, line, least_c / volume));
            }
        }
    }
    let off = |step: &[f32; 3]| {
        let gap = add_share(*step, want, -1.0);
        dot(gap, gap)
    };
    steps
        .into_iter()
        .filter(|step| free(*step))
        .min_by(|a, b| off(a).total_cmp(&off(b)))
        .unwrap_or_default()
}

/// how many parts of at most [`TOUCH_PART_M`] a step of `step_m` has
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a few parts of one record's step"
)]
fn touch_parts(step_m: f32) -> u16 {
    (step_m / TOUCH_PART_M).ceil().max(1.0) as u16
}

/// the contacts of the capsule of `shape` with its feet at `at` with the level's solids within
/// `reach_m`
fn level_contacts(
    ground: &(impl Ground + ?Sized),
    at: Position,
    shape: CapsuleShape,
    reach_m: f32,
) -> Vec<CapsuleContact> {
    let mut contacts = Vec::new();
    ground.capsule_contacts(
        capsule_line(at, shape),
        PLAYER_RADIUS_M,
        reach_m,
        &mut contacts,
    );
    contacts.retain(|contact| !contact.of_character());
    contacts
}

/// whether the step of a body of `shape` from `from` to `to` leaves it supported. Observed
/// (`FUN_1416b71c0`, `FUN_1410d3d10`, `FUN_1410e64d0`): right after the move the client pushes the
/// body straight down against its contacts at most [`SUPPORT_GAP_M`] away, and one that faces up at
/// least the steepest walkable slope supports it. a low solid's gentle slope does so too where the
/// body `takes_low_steps` ([`low_step_normal`]): the client keeps the answer in a bit
/// (`FUN_142a256a0`), and only with that bit the next step takes low steps (`FUN_14484ccd0`,
/// `FUN_141741b30`). it gathers no contacts after the move (`FUN_141108970`): they are those of the
/// place where the last part of the step began, and a part begins where the step meets a new
/// contact ([`CONTACT_DISTANCE_M`]). the client's traces agree: a floor 0.045 m under the end of
/// record 7675 did not support it, the same floor at the start of 7676 did
fn leaves_supported(
    ground: &(impl Ground + ?Sized),
    (from, to): (Position, Position),
    shape: CapsuleShape,
    takes_low_steps: bool,
) -> bool {
    let min_up = MAX_WALKABLE_SLOPE_DEG.to_radians().cos();
    let is_floor = |contact: &CapsuleContact| contact.normal[2] >= min_up;
    // the terrain has no contacts. one far over the feet is over a cave
    let at_terrain = |at: Position, reach_m: f32| {
        ground
            .height_at(at.x, at.y)
            .is_some_and(|terrain_m| (-STEP_UP_M..=reach_m).contains(&(at.z - terrain_m)))
    };
    let step = [to.x - from.x, to.y - from.y, to.z - from.z];
    let step_m = dot(step, step).sqrt();
    if level_contacts(ground, from, shape, step_m + SUPPORT_GAP_M).is_empty() {
        return at_terrain(from, SUPPORT_GAP_M) || at_terrain(to, CONTACT_DISTANCE_M);
    }
    let side_of = |contact: &CapsuleContact| (contact.solid, is_floor(contact));
    let mut met: Vec<_> = level_contacts(ground, from, shape, CONTACT_DISTANCE_M)
        .iter()
        .map(side_of)
        .collect();
    let mut met_terrain = at_terrain(from, CONTACT_DISTANCE_M);
    let mut part_from = from;
    let parts = touch_parts(step_m);
    for part in 1..=parts {
        let [x, y, z] = add_share(
            [from.x, from.y, from.z],
            step,
            f32::from(part) / f32::from(parts),
        );
        let at = Position { x, y, z };
        let meets_terrain = !met_terrain && at_terrain(at, CONTACT_DISTANCE_M);
        met_terrain |= meets_terrain;
        let known = met.len();
        for contact in level_contacts(ground, at, shape, CONTACT_DISTANCE_M) {
            let goes_into = -dot(contact.normal, step) > PLANE_ROUNDING_M;
            if goes_into && !met.contains(&side_of(&contact)) {
                met.push(side_of(&contact));
            }
        }
        if meets_terrain || met.len() > known {
            part_from = at;
        }
    }
    at_terrain(part_from, SUPPORT_GAP_M)
        || level_contacts(ground, part_from, shape, SUPPORT_GAP_M)
            .iter()
            .any(|contact| {
                is_floor(contact)
                    || (takes_low_steps
                        && low_step_normal(ground, part_from, shape, contact).is_some())
            })
}

/// where a step ends that touched what the body can stand on ([`slide_over_floors`])
#[derive(Debug, Clone, Copy, PartialEq)]
struct FloorSlide {
    at: Position,
    /// whether the body is in a low solid that it goes up onto, or deep in a floor: it goes up bit
    /// by bit, and the rest of its round bottom there is higher
    goes_up: bool,
}

/// where the step of `dt_s` seconds of the capsule of `shape` from `from` to `to`, heights too,
/// ends when it touches a contact it can stand on; `None` where it touches none. a contact it
/// touches stays a plane for the rest of the step: the step goes on along it and not into it. the
/// steep contact of a low solid is such a plane too, a gentle slope that the body goes up on
/// where it `takes_low_steps` ([`low_step_normal`]), and what the body is deep in pushes it out
/// ([`PUSH_OUT_PER_S`]). it stays out of the sides. The client's controller keeps its contacts as such planes (`FUN_1410fc930`:
/// `ManifoldPlane` `Normal` `PlaneDistance`); that they last for one record is Inferred. Observed
/// (client trace of 2026-12-23, 22 records at a curb, a ramp's side, a rock and a box's top edge:
/// 4010 to 4020, 18091 to 18093, 18467 to 18471, 18837 to 18839): it ends 0.004 m off the client in
/// the mean and 0.011 m at most
fn slide_over_floors(
    ground: &(impl Ground + ?Sized),
    (from, to): (Position, Position),
    shape: CapsuleShape,
    takes_low_steps: bool,
    dt_s: f32,
) -> Option<FloorSlide> {
    let min_up = MAX_WALKABLE_SLOPE_DEG.to_radians().cos();
    let step = [to.x - from.x, to.y - from.y, to.z - from.z];
    let step_m = dot(step, step).sqrt();
    let after = |gone: [f32; 3]| Position {
        x: from.x + gone[0],
        y: from.y + gone[1],
        z: from.z + gone[2],
    };
    let into = |contact: &CapsuleContact, step: [f32; 3]| -dot(contact.normal, step);
    let is_floor = |contact: &CapsuleContact| contact.normal[2] >= min_up;
    let stop_m = |contact: &CapsuleContact| if is_floor(contact) { TOUCH_GAP_M } else { 0.0 };
    // the contacts there, those of a low solid with its gentle slope: their points and depths
    let near = |at: Position, reach_m: f32, low_steps: &mut Vec<[f32; 3]>| {
        let mut contacts = level_contacts(ground, at, shape, reach_m);
        low_steps.clear();
        for contact in contacts.iter_mut().filter(|_| takes_low_steps) {
            if let Some(normal) = low_step_normal(ground, from, shape, contact) {
                contact.normal = normal;
                low_steps.push(contact.point);
            }
        }
        contacts
    };
    let mut low_steps = Vec::new();
    let around = near(from, step_m + TOUCH_GAP_M, &mut low_steps);
    // each plane it touched and how far along its normal the step was there
    let mut touched: Vec<ContactPush> = around
        .iter()
        .filter(|contact| shape != CapsuleShape::Mount && is_floor(contact))
        .filter(|contact| (-PLAYER_RADIUS_M..=-LEAST_DEPTH_M).contains(&contact.gap_m))
        .map(|contact| (contact.normal, -contact.gap_m * PUSH_OUT_PER_S * dt_s))
        .collect();
    let mut goes_up = !touched.is_empty();
    // a face is convex: a step leaves at least the gap less the way into its plane
    let may_touch = around.iter().any(|contact| {
        let into_m = into(contact, step);
        // the gentle slope of a low solid is not its face, so its gap tells nothing of the way
        let reaches = low_steps.contains(&contact.point) || contact.gap_m - into_m < TOUCH_GAP_M;
        is_floor(contact) && into_m > PLANE_ROUNDING_M && reaches
    });
    if !may_touch && !goes_up {
        return None;
    }
    let parts = touch_parts(step_m);
    let part = add_share([0.0; 3], step, f32::from(parts).recip());
    let mut gone = [0.0; 3];
    let mut on_floor = goes_up;
    for _ in 0..parts {
        let mut pushes: Vec<ContactPush> = touched
            .iter()
            .map(|(normal, at_m)| (*normal, at_m - dot(gone, *normal)))
            .collect();
        let known = pushes.len();
        let mut moved = clip_to_pushes(part, &pushes);
        for _ in 0..TOUCHES_PER_PART {
            let contacts = near(
                after(add_share(gone, moved, 1.0)),
                TOUCH_GAP_M,
                &mut low_steps,
            );
            let met = contacts
                .iter()
                .map(|contact| (contact, stop_m(contact) - contact.gap_m))
                .filter(|(contact, deep_m)| {
                    *deep_m > TOUCH_ROUNDING_M && into(contact, moved) > PLANE_ROUNDING_M
                })
                .max_by(|(_, a), (_, b)| a.total_cmp(b));
            let Some((contact, deep_m)) = met else {
                break;
            };
            on_floor |= is_floor(contact);
            goes_up |= low_steps.contains(&contact.point);
            let into_m = into(contact, moved);
            pushes.push((contact.normal, deep_m.min(into_m) - into_m));
            moved = clip_to_pushes(part, &pushes);
        }
        gone = add_share(gone, moved, 1.0);
        let is_held = dot(moved, moved) <= LEAST_PART_M * LEAST_PART_M;
        if is_held && pushes.len() == known {
            break;
        }
        for (normal, _) in &pushes[known..] {
            if touched
                .iter()
                .all(|(other, _)| dot(*other, *normal) <= SAME_PLANE_COS)
            {
                touched.push((*normal, dot(gone, *normal)));
            }
        }
    }
    on_floor.then(|| FloorSlide {
        at: after(gone),
        goes_up,
    })
}

/// `at`, or the terrain there where that is higher by at most a plain step ([`STEP_UP_M`]): a
/// terrain higher than that is over a cave
fn over_terrain(ground: &(impl Ground + ?Sized), at: Position) -> Position {
    let terrain_m = ground
        .height_at(at.x, at.y)
        .filter(|terrain_m| (0.0..=STEP_UP_M).contains(&(terrain_m - at.z)));
    Position {
        z: terrain_m.unwrap_or(at.z),
        ..at
    }
}

/// The arc of [`Character::set_halt_arc`].
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct HaltArc {
    cosine: f32,
    /// It stopped the body, which stays until the script sets the arc again.
    halted: bool,
}

/// The faces of the level's steps that are no side for a body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FreeSteps {
    /// a mount's: with a top at most this high over the feet, m
    Plain(f32),
    /// a supported body's on foot: a low solid it goes up onto ([`leaves_supported`])
    Low,
    /// those of a body that is not supported
    Nothing,
}

/// A step of [`slide_along_solids`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slide {
    /// Where the step ends: its height is the step's end's.
    pub end: Position,
    /// Whether it passed a step's face that the automatic step-up takes.
    pub stepped: bool,
    /// Whether a character's body took part of the step.
    pub met_character: bool,
    /// The lowest cosine between the step's way and the outward side of what took part of it.
    pub against: Option<f32>,
}

/// Where the capsule of `shape` at `from` goes on its step to `to` on the ground plane, sliding
/// along the sides of the solids it meets ([`side_planes`]): in parts of at most
/// [`SLIDE_PART_M`], each the part of its share of the step that goes into no side further than
/// the side's room ([`clip_to_planes`]), as the client's character controller moves its capsule
/// against the planes of its contacts. A part that a side stops whole ends the slide. The height
/// stays `to`'s; `to` itself where no side takes a part. A step's face with its top at most
/// the plain step of `free_steps` over the feet is no side. A character's body that the capsule is in pushes it `out` over the time of the step,
/// also where the step is none, and after a climb a solid does so too ([`push_out`]). With `step_up` (the way of a body that
/// the automatic step-up may take: a move toward where it faces), a step's face up to the
/// automatic step-up's height is no side where the step-up takes the body
/// ([`auto_step_up_holds`], from the face's contact); the answer then also says whether it
/// passed such a face ([`Slide`]). Live 2026-12-03 17:33 UTC (client trace `ownaction-body-20261203b` lines
/// 8743 to 8754): facing a loot crate 0.5 m high whose top did not hold the body, the client
/// stood against its face and did not step up.
///
/// The client: its character controller (`CharacterControllerComponent`, `FUN_140953900`) keeps
/// a manifold of contact planes, each with its point, normal, velocity, the hit fraction of its
/// cast and its plane distance, and marks a plane steeper than its maximum slope as a blocker
/// (`CharacterDriller` `ManifoldUpdate` `ManifoldPlane` `HitFraction` `PlaneDistance`
/// `IsMaxSlopeBlocker`, `FUN_1410fc930`): Observed (strings of the function). Inferred: it
/// solves the motion against those planes, so a capsule that meets a face keeps the part of its
/// step along it, and one that meets an edge, a post or a rail goes round it.
///
/// Before, a step's walls were rays: one at 1.3 m over the feet along the step, upright lines at
/// the capsule's radius and, for the rest of a stopped step, tries turned 15° at a time. A rail,
/// a post or a fence the rays missed or met at a face turned away from the step stopped the body
/// where the client slid on. Observed: live 2026-12-14 (sim log, Prydwen and the town at
/// 7359-7380 3732-3747): a run along a railing with the forward key stood 10 to 26 records at a
/// time with its keys held, a metre apart, where the client ran on; Amrine, offline on the
/// level's collision 2026-12-13: a body walking 20° into the 1.2 m stone ridge at 671.5 693.0
/// stood there for good, and one at the door frame post at 885.3 601.2 too. Kept from the rules
/// before: a loot crate 0.5 m high stops a strafe at its face and the body slides along it (live
/// 2026-12-03 17:33:04 UTC, sim record 8785); an iron supply cart's table 0.77 m over the feet
/// stops the body at its edge (live 2026-12-09 17:12 UTC, client trace records 6748 to 6772); a
/// strafe into a plank sloped 71° stops at the plank where the round bottom meets it (live
/// 2026-12-12, sim records 21024 to 21035); a body that meets two faces at once walks on along
/// the corner as far as it is free (move physics study 2026-11-21, `mb-pirateplan` 164.9 s).
pub fn slide_along_solids(
    ground: &(impl Ground + ?Sized),
    from: Position,
    to: Position,
    shape: CapsuleShape,
    free_steps: FreeSteps,
    step_up: Option<[f32; 2]>,
    out: Option<PushOut>,
) -> Slide {
    let step = [to.x - from.x, to.y - from.y];
    let step_m = step[0].hypot(step[1]);
    let mut slide = Slide {
        end: to,
        stepped: false,
        met_character: false,
        against: None,
    };
    if step_m <= f32::EPSILON && out.is_none() {
        return slide;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a few parts of one record's step"
    )]
    let parts = (step_m / SLIDE_PART_M).ceil().max(1.0) as u32;
    #[allow(clippy::cast_precision_loss, reason = "a few parts")]
    let share = (parts as f32).recip();
    let part = [step[0] * share, step[1] * share];
    let part_out = out.map(|out| PushOut {
        time_s: out.time_s * share,
        ..out
    });
    let mut contacts = Vec::new();
    // the faces of one step share its verdict
    let mut verdict = None;
    let mut at = from;
    let mut slid = false;
    for _ in 0..parts {
        let feet = at;
        let steps_up = || {
            let holds = step_up.is_some_and(|way| {
                *verdict.get_or_insert_with(|| auto_step_up_holds(ground, feet, way))
            });
            slide.stepped |= holds;
            holds
        };
        let mut planes = side_planes(
            ground,
            feet,
            shape,
            step_m * share,
            free_steps,
            steps_up,
            &mut contacts,
        );
        // the client's halt arc stops the body also at a side that it rides over
        if clip_to_planes(part, &planes) != part {
            let cosines = planes
                .iter()
                .map(|(push, ..)| (push[0] * step[0] + push[1] * step[1]) / step_m);
            slide.against = cosines.chain(slide.against).reduce(f32::min);
        }
        planes.retain(|(.., ridden)| !ridden);
        let held = clip_to_planes(part, &planes);
        let moved = part_out.map_or(held, |out| push_out(held, &planes, out));
        let clipped = moved != part;
        slid |= clipped;
        slide.met_character |= clipped && planes.iter().any(|(.., of_character, _)| *of_character);
        at.x += moved[0];
        at.y += moved[1];
        if moved == [0.0, 0.0] {
            break;
        }
    }
    if slid {
        slide.end = Position { z: to.z, ..at };
    }
    slide
}

/// Whether the character controller's capsule of `shape` fits on `ground` with its feet at
/// `feet` (`IfCanResizeCharacterController`; the client reads the controller's bit of the
/// shape, `FUN_14415c800`): no solid reaches into it further than [`CAPSULE_FIT_SKIN_M`], but a
/// floor (a face that faces up at least the steepest walkable slope) and a step's face low in
/// its bottom, up to [`LOW_STEP_M`] ([`side_planes`]); a roof or a beam over the feet (a face that
/// faces down) does count. Inferred: the overlap test of the client's character controller is
/// Unknown; the contacts find a roof, a beam or a ledge in the capsule, and a wall the body touches
/// is not in it. Its middle line, from the plain step [`STEP_UP_M`] over the feet to its top, also
/// meets no solid: a capsule wholly inside a rock touches none of its faces.
pub fn capsule_fits(ground: &(impl Ground + ?Sized), feet: Position, shape: CapsuleShape) -> bool {
    let min_up = MAX_WALKABLE_SLOPE_DEG.to_radians().cos();
    let mut contacts = Vec::new();
    let sides = side_planes(
        ground,
        feet,
        shape,
        0.0,
        FreeSteps::Plain(LOW_STEP_M),
        || false,
        &mut contacts,
    );
    let roofs = contacts
        .iter()
        .filter(|contact| contact.face[2] <= -min_up)
        .map(|contact| contact.gap_m);
    let middle_line_free = || {
        let bottom = Position {
            z: feet.z + STEP_UP_M,
            ..feet
        };
        let top = Position {
            z: feet.z + shape.height_m(),
            ..feet
        };
        ground.first_solid(bottom, top).is_none()
    };
    sides
        .iter()
        .map(|(_, room_m, ..)| *room_m)
        .chain(roofs)
        .all(|room_m| room_m >= -CAPSULE_FIT_SKIN_M)
        && middle_line_free()
}

/// How far from an asked place [`landing_place`] looks for a free floor, m.
const LANDING_SEARCH_M: f32 = 40.0;
/// The step between the rings of [`landing_place`] and between the places on a ring, m.
const LANDING_STEP_M: f32 = 1.0;
/// How far over the asked place a floor may lie and still be the one a body set down there
/// lands on, m.
const LANDING_ABOVE_M: f32 = 3.0;

/// Where a body set down at `asked` (a game master's teleport) stands: the nearest place, on
/// rings [`LANDING_STEP_M`] apart out to [`LANDING_SEARCH_M`], with a floor of `ground` at most
/// [`LANDING_ABOVE_M`] over the asked height, no water over that floor (the sea at
/// `sea_level_m` where the ground knows no water map), no solid round the knee or the middle
/// of the body ([`Ground::inside_solid`]: the capsule's lines start inside such a solid and do
/// not meet it) and room for a standing capsule ([`capsule_fits`]); `None` when no place within
/// the search has one.
///
/// Live 2026-12-12: three admin teleports to landmark points dropped the body 25 m into the
/// sea, held it inside a tree, and set it in a creek bed.
pub fn landing_place(
    ground: &(impl Ground + ?Sized),
    asked: Position,
    sea_level_m: f32,
) -> Option<Position> {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a few dozen rings of a few hundred places"
    )]
    let mut places = (0..=(LANDING_SEARCH_M / LANDING_STEP_M) as u32).flat_map(move |ring| {
        let radius_m = ring as f32 * LANDING_STEP_M;
        let count = ((std::f32::consts::TAU * radius_m / LANDING_STEP_M).ceil() as u32).max(1);
        (0..count).map(move |at| {
            let angle = std::f32::consts::TAU * at as f32 / count as f32;
            (
                asked.x + radius_m * angle.cos(),
                asked.y + radius_m * angle.sin(),
            )
        })
    });
    places.find_map(|(x, y)| {
        let floor = ground.floor_at(x, y, asked.z + LANDING_ABOVE_M)?;
        let feet = Position { x, y, z: floor };
        let dry = ground
            .water_at_feet(feet, sea_level_m)
            .is_none_or(|surface| floor >= surface);
        (dry && stands_free(ground, feet)).then_some(feet)
    })
}

/// Whether a standing body with its feet at `feet` is free of the solids of `ground`
/// ([`is_free`]).
fn stands_free(ground: &(impl Ground + ?Sized), feet: Position) -> bool {
    is_free(ground, feet, CapsuleShape::Default)
}

/// Whether a body of `shape` with its feet at `feet` is free of the solids of `ground`: it is in
/// none ([`is_deep_in_solid`]) and has room for its capsule ([`capsule_fits`]).
fn is_free(ground: &(impl Ground + ?Sized), feet: Position, shape: CapsuleShape) -> bool {
    !is_deep_in_solid(ground, feet, shape) && capsule_fits(ground, feet, shape)
}

/// Whether a solid of `ground` is round the knee or the middle of a body of `shape` with its
/// feet at `feet` ([`Ground::inside_solid`]): a capsule wholly inside a closed solid meets none
/// of its faces.
pub fn is_deep_in_solid(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    shape: CapsuleShape,
) -> bool {
    [STEP_UP_M, shape.height_m() / 2.0]
        .into_iter()
        .any(|over_m| {
            ground.inside_solid(Position {
                z: feet.z + over_m,
                ..feet
            })
        })
}

/// Where a body of `shape` whose feet are at `feet` goes when it is inside a solid of `ground`
/// there (not free of the solids, [`is_free`]): the nearest place where it lands standing
/// ([`landing_place`], with the sea at `sea_level_m`); `None` when it is free at `feet` or no
/// place within the search has room. A body set down in a solid, or one that a solid comes back on,
/// is not held in it. Where a timeline moves the players out of a gap to its own point first
/// ([`nw_world::collision::StateTimeline`], the Fire Cannon's `Teleporter_Volume`), that point is
/// retail's; this place is ours for a solid that comes back with no such volume: a gatherable's
/// regrowth (its master slices hold no teleport volume, Observed), a gate that closes and a body
/// set down in a rock. What retail does with a body in such a solid is Unknown. Observed (VM
/// 2026-12-21): a player held in the cannon's wall stood 50 s with no capsule size fitting.
pub fn out_of_solid(
    ground: &(impl Ground + ?Sized),
    feet: Position,
    shape: CapsuleShape,
    sea_level_m: f32,
) -> Option<Position> {
    if is_free(ground, feet, shape) {
        return None;
    }
    landing_place(ground, feet, sea_level_m).filter(|place| *place != feet)
}

/// Whether the middle line of the capsule of `shape` with its feet at `feet` is free of the
/// solids of `ground`, from the plain step [`STEP_UP_M`] over the feet (a lower solid is one the
/// body steps onto) to the capsule's top: no roof, beam or rock over the feet lower than the
/// body ([`capsule_fits`]).
fn has_head_room(ground: &(impl Ground + ?Sized), feet: Position, shape: CapsuleShape) -> bool {
    let top = feet.z + shape.height_m();
    let from = Position {
        z: feet.z + STEP_UP_M,
        ..feet
    };
    from.z >= top
        || ground
            .first_solid(from, Position { z: top, ..feet })
            .is_none()
}

impl Character {
    /// A character standing at `position`.
    pub const fn new(position: Position) -> Self {
        Self {
            position,
            speed_mps: 0.0,
            heading: [0.0, 1.0],
            vertical: Vertical::Grounded,
            script_fall_mps: 0.0,
            supported: true,
            in_level_by_climb: false,
            swimming: false,
            script_swims: false,
            posture: Posture::Stand,
            equip_load: EquipLoad::Normal,
            halt_arc: None,
            body_yaw: None,
            mount: None,
        }
    }

    /// It gets on a mount with `paces`.
    pub const fn mount(&mut self, paces: MountPaces) {
        self.mount = Some(Mounted {
            paces,
            pace: paces.off_road,
            surface: MountSurface::OffRoad,
            left: MountSurface::OffRoad,
            surface_s: 0.0,
            dashing: false,
            slow_walk: false,
        });
        self.posture = Posture::Stand;
    }

    /// It gets off its mount.
    pub const fn dismount(&mut self) {
        self.mount = None;
    }

    /// The mount under it.
    pub fn mount_now(&self) -> Option<MountNow> {
        self.mount.map(|mounted| MountNow {
            paces: mounted.paces,
            pace: mounted.pace,
            surface: mounted.surface,
            dashing: mounted.dashing,
            slow_walk: mounted.slow_walk,
        })
    }

    /// Whether it rides a mount.
    pub const fn is_mounted(&self) -> bool {
        self.mount.is_some()
    }

    /// Its mount dashes, or stops dashing.
    pub const fn set_mount_dash(&mut self, dashing: bool) {
        if let Some(mounted) = self.mount.as_mut() {
            mounted.dashing = dashing;
        }
    }

    /// The walk key gives its mount's slow walk, or its walk.
    pub const fn set_mount_slow_walk(&mut self, slow_walk: bool) {
        if let Some(mounted) = self.mount.as_mut() {
            mounted.slow_walk = slow_walk;
        }
    }

    /// Whether it swims: it ended the last record at the swim depth, or in the water with a script
    /// that swims.
    pub const fn is_swimming(&self) -> bool {
        self.swimming
    }

    /// Where it is.
    pub const fn position(&self) -> Position {
        self.position
    }

    /// The yaw its body faces (radians, the camera yaw convention), as the facing entries of the
    /// player's script runner turned it; `None` before its first record.
    pub const fn body_yaw(&self) -> Option<f32> {
        self.body_yaw
    }

    /// Its velocity in the ground plane, m/s.
    pub fn velocity(&self) -> [f32; 2] {
        [
            self.heading[0] * self.speed_mps,
            self.heading[1] * self.speed_mps,
        ]
    }

    /// How it holds itself.
    pub const fn posture(&self) -> Posture {
        self.posture
    }

    /// Whether it stands on a floor: not in a jump and not falling.
    pub const fn is_grounded(&self) -> bool {
        matches!(self.vertical, Vertical::Grounded)
    }

    /// whether gravity turns its scripted step along the floor under it: it stands, or its middle
    /// is near enough to that floor in the air (`FUN_142a2ac20`). A mount follows it from any
    /// height. Observed (client trace 2026-12-23, records 3729 to 3745): a horse that jumped down a
    /// ramp kept the ramp's slope in the whole jump and in the fall after it. Why is Unknown
    pub fn follows_floor(&self, ground: &(impl Ground + ?Sized)) -> bool {
        self.is_grounded() || self.is_mounted() || self.script_floor_holds(ground)
    }

    /// Whether it is off its floor: lifted in a jump or falling.
    pub const fn is_lifted(&self) -> bool {
        matches!(self.vertical, Vertical::Jumping(_) | Vertical::Falling(_))
    }

    /// Its equip load category changes to `load` (the server weighed its equipped items).
    pub const fn set_equip_load(&mut self, load: EquipLoad) {
        self.equip_load = load;
    }

    /// A scripted step stops at what it meets at `degrees` or more between its way and the
    /// outward side, and stays there while it touches anything, the floor too, but for the push out
    /// of what it is in; `None`: it slides (Observed: `FUN_141741b30`).
    pub fn set_halt_arc(&mut self, degrees: Option<f32>) {
        self.halt_arc = degrees.map(|degrees| HaltArc {
            cosine: degrees.to_radians().cos(),
            halted: false,
        });
    }

    /// Whether its arc stops the scripted step that `slide` took.
    fn halts(&mut self, slide: &Slide) -> bool {
        let grounded = self.is_grounded();
        self.halt_arc.as_mut().is_some_and(|arc| {
            arc.halted |= slide.against.is_some_and(|cosine| cosine <= arc.cosine);
            arc.halted && (grounded || slide.against.is_some())
        })
    }

    /// Its equip load category.
    pub const fn equip_load(&self) -> EquipLoad {
        self.equip_load
    }

    /// How fast gravity pulls it down while its script moves it, m/s.
    pub const fn fall_mps(&self) -> f32 {
        self.script_fall_mps
    }

    /// Sets how fast gravity pulls it down: the script's stop ends a fall's speed
    /// (`FUN_142a24260`).
    pub const fn set_fall(&mut self, fall_mps: f32) {
        self.script_fall_mps = fall_mps;
    }

    /// Whether its script plays the swim in this record. The script runs the client's own limits:
    /// in at 1.40 m under the water, at 1.20 m (`0x14807fca0`) while the fall plays over a bed 1.40 m
    /// down (`FUN_1421ad840`), out over 1.30 m (`0x147f410f0`, `FUN_1421ad980`)
    pub const fn set_script_swims(&mut self, swims: bool) {
        self.script_swims = swims;
    }

    /// Puts it at `at` with all its motion kept: the place a handoff's giver gave for the body
    /// it carried ([`crate::TrackedBody::go_on_as`]).
    pub const fn go_on_at(&mut self, at: Position) {
        self.position = at;
    }

    /// Puts it at `at` standing on its floor (a server move: a spawn, a teleport, a push).
    pub const fn stand_at(&mut self, at: Position) {
        self.position = at;
        self.speed_mps = 0.0;
        self.vertical = Vertical::Grounded;
        self.script_fall_mps = 0.0;
        self.supported = true;
        self.in_level_by_climb = false;
    }

    /// Turns its body to face `yaw` (radians, the camera yaw convention): a server move that
    /// names a facing turns the client's body there.
    pub const fn face(&mut self, yaw: f32) {
        self.body_yaw = Some(yaw);
    }

    /// Puts it at `at` in the air: from there it falls to the floor it finds (a server move that
    /// drops the player: retail's move into the tutorial sea placed it 7.6 m above the water, and
    /// it fell).
    pub const fn drop_at(&mut self, at: Position) {
        self.position = at;
        self.speed_mps = 0.0;
        self.vertical = Vertical::Falling(0.0);
        self.supported = false;
        self.in_level_by_climb = false;
    }

    /// Moves it by one input record of its script, by `step`, over the walls and floors of
    /// `ground` with the sea at `sea_level_m` (the water of `ground` where it knows its water:
    /// [`Ground::water_at_feet`]). `input`'s jump says that the script plays a jump. Gives its
    /// motion on the ground plane.
    ///
    /// The body stands where its capsule's round bottom rests on the floors of `ground`
    /// ([`RoundBottom`]): on a rim at most a plain step ([`STEP_UP_M`]) over the floor under its
    /// centre and no higher than its bottom sphere's centre; a higher rim is an obstacle's side.
    pub fn step_scripted(
        &mut self,
        input: CharacterInput,
        step: ScriptedStep,
        ground: &(impl Ground + ?Sized),
        sea_level_m: f32,
    ) -> [f32; 2] {
        let ground = &RoundBottom::new(ground, PLAYER_RADIUS_M, STEP_UP_M);
        let CharacterInput { intent, dt_s, .. } = input;
        let intent = if self.mount.is_some() {
            intent.mounted()
        } else {
            intent
        };
        self.body_yaw = Some(step.yaw);
        let surface = ground.water_at_feet(self.position, sea_level_m);
        let wading = self.is_wading(surface);
        self.update_mount_pace(ground, surface, dt_s);
        self.change_posture(intent, wading);
        let distance = self.driven_step(step.move_m, dt_s);
        // in the air the script moves a mount as it moves any body
        let height_step = (self.mount.is_none() || intent.jump || self.is_lifted()).then_some(step);
        let (start, flew) = (self.position, self.is_lifted());
        let free = Position {
            x: start.x + self.heading[0] * distance,
            y: start.y + self.heading[1] * distance,
            z: start.z,
        };
        // only a mount's body steps up by itself. on foot the script plays the step-up
        let rides = height_step.is_none();
        let climbs = rides && intent.moves();
        let step_up = climbs.then_some(self.heading);
        let free_steps = if rides {
            FreeSteps::Plain(STEP_UP_M)
        } else if self.supported {
            FreeSteps::Low
        } else {
            FreeSteps::Nothing
        };
        let shape = self.capsule_shape();
        self.in_level_by_climb &= !capsule_fits(ground, start, shape);
        let out = self.mount.is_none().then_some(PushOut {
            time_s: dt_s,
            of_level: self.in_level_by_climb,
        });
        let slide = slide_along_solids(ground, start, free, shape, free_steps, step_up, out);
        let mut next = slide.end;
        let halts = self.halts(&slide);
        if halts {
            // the halt takes the body's own step only, what it is in still pushes (`FUN_141741b30`)
            next = slide_along_solids(ground, start, start, shape, free_steps, None, out).end;
            self.speed_mps = 0.0;
        } else if next != free && distance > f32::EPSILON {
            // A slide along the level's solids keeps the step's speed, as a controller that clips
            // each frame's move to its contact planes does. A full stop ends the speed. A
            // character's body takes the motion into it: the body goes on at the share of its
            // speed it kept, as the client stops at a mob's capsule (the players' report of the
            // warp through a mob's side).
            let kept = start.horizontal_distance(next);
            if kept > f32::EPSILON {
                self.heading = [(next.x - start.x) / kept, (next.y - start.y) / kept];
            }
            if kept <= f32::EPSILON || slide.met_character {
                // a push out of a body can take it further than its step
                self.speed_mps *= (kept / start.horizontal_distance(free)).min(1.0);
            }
        }
        let distance = start.horizontal_distance(next);
        if rides {
            self.script_fall_mps = 0.0;
        }
        // A swimmer follows the water across the bed. Never extend the old plane
        // onto a dry bank or treat a new, higher water surface as a step up.
        let swim = if self.swimming {
            swim_height_at(ground, next, sea_level_m)
                .map_or(f32::NEG_INFINITY, |height| height.min(next.z))
        } else {
            f32::NEG_INFINITY
        };
        let floating = height_step.filter(|_| {
            self.swims_by_script(ground, next, sea_level_m)
                && swim_height_at(ground, next, sea_level_m).is_none()
        });
        let mut leaves_floor = None;
        if let Some(step) = floating {
            self.float(&mut next, step, dt_s, ground);
        } else if let Some(step) = height_step {
            leaves_floor = self.script_height(&mut next, (step, intent.jump), dt_s, ground, swim);
        } else if let Some(height_m) = (!halts && !self.swimming)
            .then(|| climbed_height(ground, start, next, dt_s))
            .flatten()
        {
            next.z = height_m;
        } else {
            self.walk(&mut next, distance, ground, (swim, (climbs, slide.stepped)));
        }
        // Slides, slope projection and root motion can all change the final water cell.
        let rest = swim_height_at(ground, next, sea_level_m);
        self.swimming = rest.is_some() || self.swims_by_script(ground, next, sea_level_m);
        if self.swimming {
            self.vertical = Vertical::Grounded;
        }
        if let Some(height) = rest {
            next.z = height;
            self.script_fall_mps = 0.0;
        }
        self.supported =
            self.swimming || leaves_supported(ground, (start, next), shape, self.supported);
        if let Some(falls) = leaves_floor.filter(|_| !self.supported) {
            self.vertical = falls;
        }
        // a fall ends there. the client's landing came right after such a step (records 7677, 15437)
        if flew && self.supported && step.gravity > 0.0 && next.z < start.z {
            self.vertical = Vertical::Grounded;
        }
        self.position = next;
        [next.x - start.x, next.y - start.y]
    }

    /// Whether it wades: on a floor out of the swim, its feet at least [`WADE_DEPTH_M`] under
    /// the water `surface` there.
    fn is_wading(&self, surface: Option<f32>) -> bool {
        !self.swimming
            && self.is_grounded()
            && surface.is_some_and(|surface| surface - self.position.z >= WADE_DEPTH_M)
    }

    /// The posture after the record's toggles (`ToggleCrouch`, `ToggleProne`: no change while
    /// blocking; no prone in wading water) and the water (`ToggleCrouch` fires by itself for a
    /// prone body in water deeper than very shallow and for a crouching one deeper than
    /// shallow: the prone body crouches, the crouching swimmer stands).
    fn change_posture(&mut self, intent: Intent, wading: bool) {
        if !intent.block {
            if intent.crouch_toggle {
                self.posture = self.posture.crouch_toggled();
            }
            if intent.prone_toggle && !wading && !self.swimming {
                self.posture = self.posture.prone_toggled();
            }
        }
        if self.swimming {
            self.posture = Posture::Stand;
        } else if wading && self.posture == Posture::Prone {
            self.posture = Posture::Crouch;
        }
    }

    /// One record of an animation's motion `motion` (m on the ground plane): its heading and
    /// speed; gives the distance.
    fn driven_step(&mut self, motion: [f32; 2], dt_s: f32) -> f32 {
        let distance = motion[0].hypot(motion[1]);
        if distance > f32::EPSILON {
            self.heading = [motion[0] / distance, motion[1] / distance];
        }
        self.speed_mps = if dt_s > 0.0 { distance / dt_s } else { 0.0 };
        distance
    }

    /// Moves it by `step`, `dt_s` seconds long, of a script whose body goes through the level: in a
    /// climb no solid and no floor holds it and gravity does not pull it, and it counts as on a
    /// floor. The client gives such a body the collision preset `Empty` (`FUN_14171af30`), leaves
    /// gravity out (`FUN_142a29f70`) and has it at no height over the ground (`FUN_142a256a0`).
    /// After the climb the client's solids push it out as any body (`FUN_1410da990`): ours do so
    /// until it is free of them once ([`capsule_fits`]).
    pub fn step_through_level(&mut self, step: ScriptedStep, dt_s: f32) {
        self.driven_step(step.move_m, dt_s);
        let Position { x, y, z } = self.position;
        let [x_m, y_m] = step.move_m;
        self.stand_at(Position {
            x: x + x_m,
            y: y + y_m,
            z: z + step.lift_m,
        });
        self.in_level_by_climb = true;
        self.body_yaw = Some(step.yaw);
        self.swimming = false;
    }

    /// Whether it is on a road of `ground`: near the terrain where the road share is at least
    /// [`ROAD_SHARE_MIN`].
    fn on_road(&self, ground: &(impl Ground + ?Sized)) -> bool {
        let Position { x, y, z } = self.position;
        let near_terrain = ground
            .height_at(x, y)
            .is_some_and(|terrain| (z - terrain).abs() <= ROAD_HEIGHT_THRESHOLD_M);
        near_terrain && ground.road_share(x, y) >= ROAD_SHARE_MIN
    }

    /// The surface under its mount after `dt_s`, with the water `surface` there: deep water
    /// while it swims, else the depth over its feet ([`WaterDepth`]), else a road
    /// ([`Self::on_road`], Inferred: the client's road surface, as for the sprint's road boost)
    /// or off the roads; and its speeds there ([`MountPaces::after`]).
    fn update_mount_pace(
        &mut self,
        ground: &(impl Ground + ?Sized),
        surface: Option<f32>,
        dt_s: f32,
    ) {
        let Some(mut mounted) = self.mount else {
            return;
        };
        let depth = surface.map_or(WaterDepth::None, |surface| {
            WaterDepth::of(surface - self.position.z)
        });
        let now = match depth {
            _ if self.swimming => MountSurface::InDeepWater,
            WaterDepth::Shallow | WaterDepth::Deep => MountSurface::InShallowWater,
            WaterDepth::VeryShallow => MountSurface::InVeryShallowWater,
            WaterDepth::None if self.on_road(ground) => MountSurface::OnRoad,
            WaterDepth::None => MountSurface::OffRoad,
        };
        if now == mounted.surface {
            mounted.surface_s += dt_s;
        } else {
            mounted.left = mounted.surface;
            mounted.surface = now;
            mounted.surface_s = 0.0;
        }
        mounted.pace = mounted
            .paces
            .after(mounted.surface, mounted.left, mounted.surface_s);
        self.mount = Some(mounted);
    }

    /// A walk to `next` on the floor (the floor of `ground`, or the water at `swim` where that is
    /// higher): along a floor within a step, the distance is along its slope; a floor further
    /// down starts a fall; with no floor known (no height data) it keeps its height. A floor more
    /// than [`STEP_UP_M`] up at the end of a walkable slope is the slope's
    /// ([`climbs_walkable_slope`]: a fast motion up a ramp or stairs). Any other floor more
    /// than [`STEP_UP_M`] up is the automatic step-up's, up to [`AUTO_STEP_UP_M`], only when the
    /// body `climbs` (a mount that its keys or stick move) and the step-up takes it (the capsule's
    /// slide passed the step's face, `stepped`, or [`auto_step_up_holds`]). On foot the script
    /// plays the step-up. Any other such floor is an obstacle the body stays out of
    /// ([`stay_out_of_rise`]): a structure's face stopped the capsule at it already
    /// ([`slide_along_solids`]).
    ///
    /// On the terrain the slope is the floor's rise in the record (module comment). A structure's
    /// physics mesh is no smooth slope (a rock pile's triangles rise and fall by up to a step from
    /// one record to the next), so its slope is the rise across the body's capsule
    /// ([`PLAYER_RADIUS_M`] ahead and behind), and a climb and a descent both shorten the step.
    /// Own rule, measured with the body led by the server (fresh 1 s windows from retail's own
    /// place, 2026-12-01, `server-led-2026-12-01/walk`): with only the climb shortened the body
    /// went a median 0.55 m farther than retail in the open world walks down a 24° grade and
    /// 0.39 m at 18°; with the descent too 0.08 and 0.01 m, and the tutorial walks past 0.5 m
    /// from retail fell from 29 % to 21 %. The terrain keeps the rise in the record: its square
    /// of the slope's cosine left the uphill walks 0.09 to 0.21 m short (a median), where the
    /// cosine leaves them 0.02 to 0.04 m long. (With the camera leading the body, before
    /// 2026-12-01: the climb across the capsule 0.226 m from retail's own place in the
    /// tutorial, a climb or descent 0.026 m worse; level-collision note 2026-09-20.)
    /// One record on the ground ([`Self::walk_floor`]); a step that ends under a solid lower
    /// than the body stops short of it ([`keep_head_room`]). The capsule slid along the solids
    /// it met before ([`slide_along_solids`]).
    fn walk(
        &mut self,
        next: &mut Position,
        distance: f32,
        ground: &(impl Ground + ?Sized),
        swim_climbs: (f32, (bool, bool)),
    ) {
        let (start, vertical) = (self.position, self.vertical);
        self.walk_floor(next, distance, ground, swim_climbs);
        let kept = keep_head_room(ground, start, *next, self.capsule_shape());
        if kept != *next {
            *next = kept;
            self.vertical = vertical;
        }
    }

    /// The capsule shape of the body now: the mount's, else its posture's.
    pub const fn capsule_shape(&self) -> CapsuleShape {
        match (self.mount, self.posture) {
            (Some(_), _) => CapsuleShape::Mount,
            (None, Posture::Stand) => CapsuleShape::Default,
            (None, Posture::Crouch) => CapsuleShape::Crouch,
            (None, Posture::Prone) => CapsuleShape::Prone,
        }
    }

    fn walk_floor(
        &mut self,
        next: &mut Position,
        distance: f32,
        ground: &(impl Ground + ?Sized),
        (swim, (climbs, stepped)): (f32, (bool, bool)),
    ) {
        let start = self.position;
        let floor_at = |at: &Position| {
            ground
                .floor_at(at.x, at.y, at.z)
                .map(|floor| floor.max(swim))
        };
        let Some(floor) = floor_at(next) else {
            return;
        };
        let rise = floor - next.z;
        let steps_up = rise <= STEP_UP_M
            || climbs_walkable_slope(start, *next, floor_at)
            || (climbs
                && rise <= AUTO_STEP_UP_M
                && (stepped || auto_step_up_holds(ground, start, self.heading)));
        if !steps_up {
            *next = stay_out_of_rise(ground, start, *next, floor);
            return;
        }
        if -rise > STEP_DOWN_M {
            self.vertical = Vertical::Falling(0.0);
            return;
        }
        let on_terrain = ground
            .height_at(next.x, next.y)
            .is_some_and(|terrain| (terrain - floor).abs() <= f32::EPSILON);
        let floor_along = |offset: f32| {
            ground
                .floor_at(
                    next.x + self.heading[0] * offset,
                    next.y + self.heading[1] * offset,
                    floor,
                )
                .map(|floor| floor.max(swim))
        };
        // An edge ahead (a floor further down than the steepest walkable slope gives across
        // the capsule's radius) is no descent: the body walks to it and falls.
        let edge_drop_m = PLAYER_RADIUS_M * MAX_WALKABLE_SLOPE_DEG.to_radians().tan();
        let across = floor_along(PLAYER_RADIUS_M)
            .filter(|ahead| floor - ahead <= edge_drop_m)
            .zip(floor_along(-PLAYER_RADIUS_M))
            .map(|(ahead, behind)| (ahead - behind) / (2.0 * PLAYER_RADIUS_M) * distance);
        let slope_rise = if on_terrain { Some(rise) } else { across };
        if let Some(rise) = slope_rise.filter(|_| distance > 0.0) {
            let along = distance / distance.hypot(rise);
            next.x = start.x + (next.x - start.x) * along;
            next.y = start.y + (next.y - start.y) * along;
        }
        next.z = floor_at(next).unwrap_or(floor);
    }

    /// The height of a record to `next` that the script's `step` moves, `jumps` in one of its
    /// jumps. Observed (`FUN_142a29f70`): the body goes up by the clip's root and what the script
    /// adds, and down by a speed that grows by gravity's share while it is off the floor and
    /// gravity is on, and is 0 else. So a jump holds its height over a drop until its clip lifts
    /// it. A body on a rim sinks as soon as no floor holds its middle
    /// ([`Self::script_floor_holds`]). A body that runs off its floor onto a lower one keeps its
    /// height while it is supported ([`leaves_supported`]) and then falls: no client code puts it
    /// down on the lower floor. Gives how a body that left its floor falls once this step leaves it
    /// unsupported: until then the script takes it as on the floor (`FUN_1448956f0`, slot `0xe0`,
    /// the bit of `FUN_142a256a0`).
    fn script_height(
        &mut self,
        next: &mut Position,
        (step, jumps): (ScriptedStep, bool),
        dt_s: f32,
        ground: &(impl Ground + ?Sized),
        swim: f32,
    ) -> Option<Vertical> {
        let start = self.position;
        let on_floor = self.vertical == Vertical::Grounded;
        // Inferred: a clip that shakes the root on the floor does not lift the body off it.
        let lifts = step.lift_m > 0.0 && (jumps || step.gravity <= 0.0);
        let leaves_rim =
            on_floor && !lifts && step.gravity > 0.0 && !self.script_floor_holds(ground);
        // with gravity off the body goes level and not down a slope (`FUN_142a2ac20`, which
        // `FUN_142a29f70` calls)
        let keeps_height = on_floor
            && !lifts
            && step.gravity <= 0.0
            && !self.swimming
            && ground
                .floor_at(next.x, next.y, next.z)
                .is_some_and(|floor| floor < next.z);
        let (shape, takes_low_steps) = (self.capsule_shape(), self.supported);
        let holds_height = on_floor && !leaves_rim && (lifts || self.supported);
        self.script_fall_mps = if holds_height {
            0.0
        } else {
            self.fall_after(step.gravity, dt_s)
        };
        if on_floor && !lifts && !leaves_rim && !keeps_height {
            let rise_m = if step.gravity > 0.0 {
                self.follow_floor(next, ground)
            } else {
                0.0
            };
            let height_m = start.z + rise_m - self.script_fall_mps * dt_s;
            let over_m = ground
                .floor_at(next.x, next.y, start.z)
                .map(|floor| height_m - floor.max(swim))
                .filter(|over_m| *over_m > 0.0 && step.gravity > 0.0 && !self.swimming);
            let to = Position {
                z: height_m,
                ..*next
            };
            let slid = (!self.swimming)
                .then(|| slide_over_floors(ground, (start, to), shape, takes_low_steps, dt_s))
                .flatten()
                .map(|slid| (over_terrain(ground, slid.at), slid.goes_up))
                // a rest over it is the terrain's
                .filter(|(at, goes_up)| {
                    *goes_up
                        || ground
                            .floor_at(at.x, at.y, start.z)
                            .is_none_or(|rest| at.z >= rest - REST_GAP_M)
                });
            if let Some((at, _)) = slid {
                *next = keep_head_room(ground, start, at, self.capsule_shape());
                return None;
            }
            if over_m.is_none() {
                self.script_fall_mps = 0.0;
                if step.gravity <= 0.0 {
                    self.press_on_floor(next, ground);
                }
                self.walk(next, NO_MORE_SLOPE_M, ground, (swim, (false, false)));
                return None;
            }
            next.z = height_m;
            *next = keep_head_room(ground, start, *next, self.capsule_shape());
            return (self.script_fall_mps > 0.0)
                .then_some(Vertical::Falling(-self.script_fall_mps));
        }
        let rise_m = if step.gravity > 0.0 && self.follows_floor(ground) {
            self.follow_floor(next, ground)
        } else {
            0.0
        };
        *next = stop_at_side_in_air(ground, start, *next, self.capsule_shape());
        let lift_m = if leaves_rim { 0.0 } else { step.lift_m };
        next.z += rise_m + lift_m - self.script_fall_mps * dt_s;
        let slid = slide_over_floors(ground, (start, *next), shape, takes_low_steps, dt_s);
        // on an edge with no floor near its middle the fall goes on (`FUN_142a29f70`), else the
        // next record ends it
        let landed = if let Some(FloorSlide { at, goes_up }) = slid {
            // the terrain has no contacts
            *next = over_terrain(ground, at);
            (!goes_up && self.lands(next, ground)) || step.gravity > 0.0
        } else {
            (!on_floor && self.lands_on_rim(next, ground)) || self.lands(next, ground)
        };
        let rise_mps = if dt_s > 0.0 {
            (next.z - start.z) / dt_s
        } else {
            0.0
        };
        let in_air = if jumps {
            Vertical::Jumping(rise_mps)
        } else {
            Vertical::Falling(rise_mps)
        };
        let leaves_floor = !landed && (leaves_rim || keeps_height);
        self.vertical = if landed || leaves_floor {
            Vertical::Grounded
        } else {
            in_air
        };
        leaves_floor.then_some(in_air)
    }

    /// how fast it falls after `dt_s` with the share `gravity` of gravity, m/s
    fn fall_after(&self, gravity: f32, dt_s: f32) -> f32 {
        if gravity <= 0.0 {
            0.0
        } else {
            (self.script_fall_mps + gravity * FALL_GRAVITY_MPS2 * dt_s).min(MAX_FALL_MPS)
        }
    }

    /// whether its script swims and the feet are in the water at `at`
    fn swims_by_script(
        &self,
        ground: &(impl Ground + ?Sized),
        at: Position,
        sea_level_m: f32,
    ) -> bool {
        self.script_swims
            && self.mount.is_none()
            && ground
                .water_at_feet(at, sea_level_m)
                .is_some_and(|surface| surface > at.z)
    }

    /// moves a swimmer over the swim depth up or down by its script alone: the swim asks for 0.08
    /// of the way to 1.40 m under the water in each record (`FUN_142405410`). the bed holds it.
    /// Observed (retail own states): a fall got the swim at 1.25 m and went down 0.016 m in 50 ms
    fn float(
        &mut self,
        next: &mut Position,
        step: ScriptedStep,
        dt_s: f32,
        ground: &(impl Ground + ?Sized),
    ) {
        let start = self.position;
        self.script_fall_mps = self.fall_after(step.gravity, dt_s);
        next.z += step.lift_m - self.script_fall_mps * dt_s;
        if let Some(bed) = ground.floor_at(next.x, next.y, start.z) {
            next.z = next.z.max(bed);
        }
        *next = keep_head_room(ground, start, *next, self.capsule_shape());
    }

    /// turns a scripted step to `next` along the slope under the middle, as long as before
    /// ([`floor_steepness`]), and gives how far it goes up. a swimmer has no floor under it
    fn follow_floor(&self, next: &mut Position, ground: &(impl Ground + ?Sized)) -> f32 {
        let start = self.position;
        let distance = start.horizontal_distance(*next);
        if self.swimming || distance <= f32::EPSILON {
            return 0.0;
        }
        let way = [(next.x - start.x) / distance, (next.y - start.y) / distance];
        let steepness = floor_steepness(ground, start, way);
        let along = steepness.hypot(1.0).recip();
        next.x = start.x + (next.x - start.x) * along;
        next.y = start.y + (next.y - start.y) * along;
        steepness * distance * along
    }

    /// takes off a level step to `next` what goes into the slope under the middle, along its normal:
    /// gravity does not turn such a step (`FUN_142a2ac20`), so the client's contact solver stops it
    /// there. [`slide_over_floors`] does so at the solids, and this at the terrain, which has no
    /// contacts
    fn press_on_floor(&self, next: &mut Position, ground: &(impl Ground + ?Sized)) {
        let start = self.position;
        let Some(FloorPlane {
            normal: [x, y, _], ..
        }) = floor_plane(ground, start).filter(|_| !self.swimming)
        else {
            return;
        };
        let into_m = ((next.x - start.x) * x + (next.y - start.y) * y).min(0.0);
        next.x -= into_m * x;
        next.y -= into_m * y;
    }

    /// whether a scripted body that falls to `next` comes down on a rim its round bottom does not
    /// pass, and puts `next` on it. [`Self::lands`] knows no rim more than a plain step over the
    /// floor under the middle. Observed (client traces 2026-12-22 and 2026-12-23, all 4 falls of
    /// 2,211 falling records that reach such a rim, 1.2 to 3.9 m over the floor): the client's own
    /// place stayed 0.02 m or less under the rest and up to 0.04 m over it, where a free fall
    /// ends up to 0.1 m under it
    fn lands_on_rim(&self, next: &mut Position, ground: &(impl Ground + ?Sized)) -> bool {
        let start_m = self.position.z;
        let rest = ground
            .floor_at(next.x, next.y, start_m)
            .filter(|rest| next.z < *rest && *rest <= start_m);
        if let Some(rest) = rest {
            next.z = rest;
        }
        rest.is_some()
    }

    /// whether the floor under a scripted body's middle is near enough to hold it: the client's
    /// ray down is at most [`SCRIPT_HOLD_M`]. in `FUN_142a29f70` a supported player (slot `0x1c8`,
    /// `FUN_144841c40`) whose feet are higher over the ground (`+0x5f8`, `FUN_141714b40`) keeps its
    /// fall speed. Water holds a swimmer
    fn script_floor_holds(&self, ground: &(impl Ground + ?Sized)) -> bool {
        let Position { x, y, z } = self.position;
        self.swimming
            || ground
                .round_floor_at(x, y, z, POINT_BOTTOM_M, POINT_BOTTOM_M)
                .is_none_or(|floor| z - floor <= SCRIPT_HOLD_M)
    }

    /// Whether a record in the air to `next` ends on a floor of `ground`, and puts `next` on it.
    /// Where no floor is known at all (no height data), it stays at its height: nothing says it may
    /// fall. A floor counts only up to [`STEP_UP_M`] over the feet (the higher of the feet
    /// before and after the record): a top higher than that is the side of an obstacle, not a
    /// floor the body reaches. Observed (patched client trace, live 2026-12-09 02:13 UTC, a
    /// ledge jump in a town): the server body rose 1.0 m and 1.2 m onto a stone top in two
    /// records while the client stayed 0.6 m lower, and the corrections put the client's body
    /// into the stone; the structures' floor search looks [`FLOOR_SEARCH_ABOVE_M`] over the
    /// feet it is given.
    fn lands(&self, next: &mut Position, ground: &(impl Ground + ?Sized)) -> bool {
        let feet_m = self.position.z.max(next.z);
        match ground.floor_at(next.x, next.y, feet_m + STEP_UP_M - FLOOR_SEARCH_ABOVE_M) {
            Some(floor) if next.z <= floor => {
                next.z = floor;
                true
            }
            Some(_) => false,
            None => {
                next.z = self.position.z;
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::sprint;
    use crate::{AmongCharacters, CharacterBody};

    /// One input record at 30 Hz.
    const DT: f32 = 1.0 / 30.0;
    const SEA: f32 = -100.0;
    const CLOSE: f32 = 1e-4;
    /// `ConfigMountRiding_0` (`javelindata_mount_movement`), each surface: `TurnRateMinSpeed`,
    /// `TurnRateMidSpeed` and `TurnRateMaxSpeed` (the same with a game pad), and the rates at
    /// them with keys and with a game pad, and `WalkTurnRate`.
    const RIDING_TURN_SPEEDS_MPS: [f32; 3] = [0.0, 5.0, 15.0];
    const RIDING_TURN_RATES: [f32; 3] = [0.11, 0.1, 0.09];
    const RIDING_TURN_RATES_GAMEPAD: [f32; 3] = [0.09, 0.08, 0.065];
    const RIDING_WALK_TURN_RATE: f32 = 0.1;

    /// Flat ground at height 0.
    struct Flat;

    impl Ground for Flat {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }
    }

    fn origin() -> Position {
        Position {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        }
    }

    fn input(forward: i8, right: i8) -> CharacterInput {
        CharacterInput {
            intent: Intent {
                forward,
                right,
                ..Intent::default()
            },
            yaw: 0.0,
            dt_s: DT,
        }
    }

    /// The script's step moves and turns the body, whatever the keys and the look ask.
    #[test]
    fn a_script_s_step_moves_and_turns_the_body() {
        const STEP: ScriptedStep = ScriptedStep {
            move_m: [0.1, 0.0],
            yaw: 1.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        let mut character = Character::new(origin());
        let went = character.step_scripted(input(1, -1), STEP, &Flat, SEA);
        assert!(
            (went[0] - 0.1).abs() < 1e-5 && went[1].abs() < 1e-5,
            "{went:?}"
        );
        assert_eq!(character.body_yaw(), Some(STEP.yaw));
        assert!((character.velocity()[0] - 0.1 / DT).abs() < 1e-3);
    }

    /// An attack's arc stops the body at a wall it meets square and holds it there; at a slant,
    /// or with no arc, the body slides (`FUN_141741b30`, with the attacks' own 170 degrees).
    #[test]
    fn a_halt_arc_stops_a_lunge_at_a_wall() {
        const HALT_DEG: f32 = 170.0;
        const RECORDS: usize = 12;
        const STEP_M: f32 = 0.1;
        let wall = blocks(&[Block {
            face: [1.0, 0.0],
            turn: -std::f32::consts::FRAC_PI_2,
            half_width_m: 20.0,
            half_depth_m: 1.0,
            bottom_m: 0.0,
            top_m: 5.0,
        }]);
        let lunge = |arc: Option<f32>, slant_deg: f32| {
            let mut character = Character::new(origin());
            character.set_halt_arc(arc);
            let (sin, cos) = slant_deg.to_radians().sin_cos();
            let step = ScriptedStep {
                move_m: [STEP_M * cos, STEP_M * sin],
                yaw: 0.0,
                lift_m: 0.0,
                gravity: 1.0,
            };
            for _ in 0..RECORDS {
                character.step_scripted(input(0, 0), step, &wall, SEA);
            }
            let away = ScriptedStep {
                move_m: [-STEP_M, 0.0],
                ..step
            };
            let at = character.position();
            character.step_scripted(input(0, 0), away, &wall, SEA);
            (at.y - origin().y, character.position() == at)
        };
        let (along, held) = lunge(Some(HALT_DEG), 5.0);
        assert!(along < 0.1 && held, "{along}");
        let (along, held) = lunge(None, 5.0);
        assert!(along > 0.1 && !held, "{along}");
        let (along, held) = lunge(Some(HALT_DEG), 30.0);
        assert!(along > 0.5 && !held, "{along}");
    }

    /// A scripted jump keeps its height over an edge while its clip gives no lift and gravity is
    /// off, goes up by the clip alone, and falls by gravity's share from 0 on
    /// (`FUN_142a29f70`).
    #[test]
    fn a_scripted_jump_goes_up_and_down_by_its_script() {
        const LIFT_M: f32 = 0.168;
        let step = |lift_m: f32, gravity: f32| ScriptedStep {
            move_m: [0.1, 0.0],
            yaw: 0.0,
            lift_m,
            gravity,
        };
        let mut character = Character::new(origin());
        let mut jump = input(0, 0);
        jump.intent.jump = true;
        let mut height_after = |step| {
            character.step_scripted(jump, step, &Cliff, SEA);
            character.position().z
        };
        assert_eq!(height_after(step(0.0, 0.0)), 0.0);
        assert!((height_after(step(LIFT_M, 0.0)) - LIFT_M).abs() < CLOSE);
        let fall_m = FALL_GRAVITY_MPS2 * DT * DT;
        assert!((height_after(step(0.0, 1.0)) - (LIFT_M - fall_m)).abs() < CLOSE);
        assert!((height_after(step(0.0, 1.0)) - (LIFT_M - 3.0 * fall_m)).abs() < CLOSE);
    }

    /// the client's own trace of 2026-12-23, records 2241 to 2244: a jump pressed down a hill
    /// goes level at full speed until it lifts. ours went down the hill, 0.107 m a record
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_jump_down_a_hill_goes_level_until_it_lifts() {
        /// the client's place in record 2240
        const START: Position = Position {
            x: 7306.845,
            y: 3744.036,
            z: 123.678,
        };
        const CLIENT_STEP: [f32; 2] = [-0.1396, -0.0141];
        const WIND_UP_RECORDS: usize = 4;
        /// the trace's places are rounded to 1 mm
        const TRACE_CLOSE_M: f32 = 0.002;
        let (ground, sea) = open_world();
        let mut character = Character::new(START);
        let mut jump = input(0, 0);
        jump.intent.jump = true;
        let step = ScriptedStep {
            move_m: CLIENT_STEP,
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 0.0,
        };
        for record in 0..WIND_UP_RECORDS {
            let before = character.position();
            character.step_scripted(jump, step, &ground, sea);
            let after = character.position();
            let went_m = before.horizontal_distance(after);
            let client_m = CLIENT_STEP[0].hypot(CLIENT_STEP[1]);
            assert!(
                (went_m - client_m).abs() < TRACE_CLOSE_M,
                "record {record}: went {went_m}, the client {client_m}"
            );
            assert!(
                (after.z - before.z).abs() < TRACE_CLOSE_M,
                "record {record}: {before:?} to {after:?}"
            );
        }
    }

    /// the client's own trace of 2026-12-23, records 9760 to 9762: it runs off a ledge 1.96 m
    /// high and drops 0.010, 0.022 and 0.033 m from the first record on. ours went down onto
    /// the rim first and fell two records late
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_body_falls_when_its_middle_leaves_a_ledge() {
        const START: Position = Position {
            x: 7369.941,
            y: 3745.314,
            z: 113.695,
        };
        const CLIENT_STEPS: [[f32; 3]; 3] = [
            [0.184, -0.013, -0.010],
            [0.182, -0.022, -0.022],
            [0.181, -0.026, -0.033],
        ];
        /// the trace's places are rounded to 1 mm
        const TRACE_CLOSE_M: f32 = 0.004;
        let (ground, sea) = open_world();
        let mut character = Character::new(START);
        let mut stood = Vec::new();
        for [x, y, down_m] in CLIENT_STEPS {
            let before = character.position();
            let step = ScriptedStep {
                move_m: [x, y],
                yaw: 0.0,
                lift_m: 0.0,
                gravity: 1.0,
            };
            character.step_scripted(input(0, 0), step, &ground, sea);
            let fell_m = character.position().z - before.z;
            assert!(
                (fell_m - down_m).abs() < TRACE_CLOSE_M,
                "fell {fell_m}, the client {down_m}"
            );
            stood.push(character.is_grounded());
        }
        assert_eq!(
            (stood.first(), stood.last()),
            (Some(&true), Some(&false)),
            "it stands at the rim, then it is off it"
        );
    }

    /// the client's own traces, 2026-12-22 record 6922 (at a ledge) and 2026-12-23 record 1257 (up
    /// a ramp): a sprint goes as far as the slope under its middle lets it. ours took the slope
    /// across the capsule, 0.146 and 0.164 m
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_step_follows_the_slope_under_the_middle() {
        /// place, way asked and how far the client went on the ground plane, m
        const CASES: [([f32; 3], [f32; 2], f32); 2] = [
            ([7079.255, 3091.428, 40.979], [0.1132, 0.1442], 0.1830),
            ([7399.782, 3729.912, 111.277], [-0.1115, 0.1456], 0.1398),
        ];
        const CLOSE_M: f32 = 0.004;
        let (ground, sea) = open_world();
        for ([x, y, z], move_m, client_m) in CASES {
            let mut character = Character::new(Position { x, y, z });
            let step = ScriptedStep {
                move_m,
                yaw: 0.0,
                lift_m: 0.0,
                gravity: 1.0,
            };
            let [went_x, went_y] = character.step_scripted(input(1, 0), step, &ground, sea);
            let went_m = went_x.hypot(went_y);
            assert!(
                (went_m - client_m).abs() < CLOSE_M,
                "went {went_m}, the client {client_m}"
            );
        }
    }

    /// the client's own trace of 2026-12-23, records 1257 to 1260, the pull of the old corrections
    /// taken out: a sprint over the top of a ramp goes on up, then level, then falls. ours went
    /// down onto the lower floor at once, 0.073 m in the first record
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_run_over_a_ramp_top_falls_free() {
        const START: Position = Position {
            x: 7399.782,
            y: 3729.912,
            z: 111.277,
        };
        /// the way asked, and how far the client went up
        const RECORDS: [([f32; 2], f32); 4] = [
            ([-0.1115, 0.1456], 0.117),
            ([-0.115, 0.142], 0.0),
            ([-0.116, 0.142], -0.011),
            ([-0.117, 0.141], -0.022),
        ];
        /// the trace's places are rounded to 1 mm
        const TRACE_CLOSE_M: f32 = 0.004;
        let (ground, sea) = open_world();
        let mut character = Character::new(START);
        for (move_m, client_up_m) in RECORDS {
            let before = character.position();
            let step = ScriptedStep {
                move_m,
                yaw: 0.0,
                lift_m: 0.0,
                gravity: 1.0,
            };
            character.step_scripted(input(1, 0), step, &ground, sea);
            let up_m = character.position().z - before.z;
            assert!(
                (up_m - client_up_m).abs() < TRACE_CLOSE_M,
                "went up {up_m}, the client {client_up_m}"
            );
        }
    }

    /// the client's own trace of 2026-12-22, record 528: it falls onto a top edge with its middle
    /// past it, 1.33 m over the floor, and lands on the edge. ours fell on beside it, into the solid
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_fall_lands_on_a_rim() {
        const START: Position = Position {
            x: 6452.331,
            y: 7922.376,
            z: 115.264,
        };
        /// how fast the client fell in the record before
        const FALL_MPS: f32 = 0.153 / DT;
        const CLIENT_STEP: [f32; 2] = [-0.134, -0.135];
        const CLIENT_DOWN_M: f32 = -0.043;
        /// a free fall goes 0.164 m down
        const CLOSE_M: f32 = 0.03;
        let (ground, sea) = open_world();
        let mut character = Character::new(START);
        character.vertical = Vertical::Falling(-FALL_MPS);
        character.script_fall_mps = FALL_MPS;
        let step = ScriptedStep {
            move_m: CLIENT_STEP,
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        character.step_scripted(input(0, 0), step, &ground, sea);
        let down_m = character.position().z - START.z;
        assert!((down_m - CLIENT_DOWN_M).abs() < CLOSE_M, "went {down_m}");
        assert!(character.is_grounded());
    }

    /// two runners hung at a wall's edge in the tutorial (live 2026-12-24 08:05 to 08:06 UTC): their
    /// fall speed grew for as long as they ran, and the work of a record with it
    #[cfg(feature = "local-data")]
    #[test]
    fn a_runner_held_at_an_edge_falls_no_faster_than_the_client() {
        const START: Position = Position {
            x: 695.1074,
            y: 367.16492,
            z: 21.336151,
        };
        /// the way its keys push it each record
        const PUSH_M: [f32; 2] = [-0.152, 0.102];
        /// a minute of records
        const RECORDS: u16 = 1800;
        let (ground, sea) = crate::test_support::installed_player_ground("ftue_v2");
        let mut character = Character::new(START);
        let step = ScriptedStep {
            move_m: PUSH_M,
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        let mut fastest_mps = 0.0_f32;
        for _ in 0..RECORDS {
            character.step_scripted(input(1, 0), step, &ground, sea);
            fastest_mps = fastest_mps.max(character.script_fall_mps);
        }
        assert!(
            character.position().horizontal_distance(START) < PLAYER_RADIUS_M,
            "it hangs there: {:?}",
            character.position()
        );
        assert!(
            (fastest_mps - MAX_FALL_MPS).abs() < CLOSE,
            "fell at {fastest_mps} m/s"
        );
    }

    /// the client's own trace of 2026-12-23, records 1753 to 1757: it jumps at a rock, stops at
    /// its side and slides along it. ours went up onto the rock from the air
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_jump_slides_along_the_side_of_a_low_rock() {
        const START: Position = Position {
            x: 7340.525,
            y: 3777.468,
            z: 123.475,
        };
        /// the way its keys push it each record
        const PUSH_M: [f32; 2] = [-0.064, -0.172];
        /// how far the client went up in each record
        const CLIENT_LIFTS_M: [f32; 5] = [0.109, 0.091, 0.076, 0.059, 0.042];
        /// where the client was after them
        const CLIENT_END: Position = Position {
            x: 7340.146,
            y: 3777.18,
            z: 123.852,
        };
        /// one record's push: a body that goes up onto the rock ends 0.28 m away
        const PLACE_CLOSE_M: f32 = 0.18;
        /// the trace's places are rounded to 1 mm
        const HEIGHT_CLOSE_M: f32 = 0.005;
        let (ground, sea) = open_world();
        let mut character = Character::new(START);
        let mut jump = input(0, 0);
        jump.intent.jump = true;
        for lift_m in CLIENT_LIFTS_M {
            let step = ScriptedStep {
                move_m: PUSH_M,
                yaw: 0.0,
                lift_m,
                gravity: 0.0,
            };
            character.step_scripted(jump, step, &ground, sea);
        }
        let at = character.position();
        assert!(
            at.horizontal_distance(CLIENT_END) < PLACE_CLOSE_M,
            "{at:?}, the client {CLIENT_END:?}"
        );
        assert!(
            (at.z - CLIENT_END.z).abs() < HEIGHT_CLOSE_M,
            "{at:?}, the client {CLIENT_END:?}"
        );
    }

    /// one record of the client's own trace of 2026-12-23
    #[cfg(feature = "local-data")]
    struct ClientStep {
        record: u32,
        /// its place before the record, m
        from: [f32; 3],
        /// the move on the ground plane its script asked for, m
        ask_m: [f32; 2],
        /// how far the script's lift and the fall take it up, m
        up_m: f32,
        /// how far it went, m
        went_m: [f32; 3],
    }

    /// runs each of `steps` on a scripted body, in the air when `flies`, and gives the bodies after
    /// them. each step must end within `close_m` of the client's
    #[cfg(feature = "local-data")]
    fn step_like_the_client(steps: &[ClientStep], flies: bool, close_m: f32) -> Vec<Character> {
        /// how far gravity takes a body down in its first record of a fall
        const FIRST_FALL_M: f32 = FALL_GRAVITY_MPS2 * DT * DT;
        let (ground, sea) = open_world();
        steps
            .iter()
            .map(|client| {
                let [x, y, z] = client.from;
                let mut character = Character::new(Position { x, y, z });
                let mut lift_m = client.up_m;
                if flies {
                    character.vertical = Vertical::Falling(0.0);
                    character.supported = false;
                    lift_m += FIRST_FALL_M;
                }
                let step = ScriptedStep {
                    move_m: client.ask_m,
                    yaw: 0.0,
                    lift_m,
                    gravity: 1.0,
                };
                character.step_scripted(input(1, 0), step, &ground, sea);
                let at = character.position();
                let went_m = [at.x - x, at.y - y, at.z - z];
                let off_m = went_m
                    .iter()
                    .zip(client.went_m)
                    .map(|(ours, theirs)| (ours - theirs).powi(2))
                    .sum::<f32>()
                    .sqrt();
                assert!(
                    off_m < close_m,
                    "record {}: went {went_m:?}, the client {:?}",
                    client.record,
                    client.went_m
                );
                character
            })
            .collect()
    }

    /// runs a scripted body that falls at `fall_mps` over `places` of the client's own trace of
    /// 2026-12-26, from each place with its asked move on the ground plane to the next. its fall goes
    /// on from record to record. each step must end within `close_m` of the client's
    #[cfg(feature = "local-data")]
    fn follow_the_client(
        places: &[[f32; 3]],
        asks_m: &[[f32; 2]],
        (held, gravity, fall_mps): (CharacterInput, f32, f32),
        close_m: f32,
    ) {
        let (ground, sea) = open_world();
        let place = |[x, y, z]: [f32; 3]| Position { x, y, z };
        let mut character = Character::new(place(places[0]));
        character.set_fall(fall_mps);
        for (record, (pair, move_m)) in places.windows(2).zip(asks_m).enumerate() {
            character.go_on_at(place(pair[0]));
            let step = ScriptedStep {
                move_m: *move_m,
                yaw: 0.0,
                lift_m: 0.0,
                gravity,
            };
            character.step_scripted(held, step, &ground, sea);
            let (at, client) = (character.position(), place(pair[1]));
            let off_m = at.horizontal_distance(client).hypot(at.z - client.z);
            assert!(
                off_m < close_m,
                "step {record}: {at:?}, the client {client:?}"
            );
        }
    }

    /// the client's fall goes on while it slides off a rim over 0.4 m high (records 60072 to 60077).
    /// ours stood still on the rim in each record and began the fall anew
    #[cfg(feature = "local-data")]
    #[test]
    fn a_fall_goes_on_over_a_high_rim() {
        const FALL_MPS: f32 = 2.277;
        const CLOSE_M: f32 = 0.02;
        const PLACES: [[f32; 3]; 7] = [
            [12988.999, 6811.771, 131.505],
            [12989.026, 6811.778, 131.491],
            [12989.054, 6811.785, 131.461],
            [12989.095, 6811.796, 131.429],
            [12989.149, 6811.81, 131.375],
            [12989.198, 6811.819, 131.283],
            [12989.244, 6811.826, 131.17],
        ];
        const ASKS_M: [[f32; 2]; 6] = [
            [0.0048, -0.0748],
            [0.0048, -0.0748],
            [0.003, -0.0471],
            [0.0012, -0.0194],
            [0.0, 0.0],
            [0.0, 0.0],
        ];
        follow_the_client(&PLACES, &ASKS_M, (input(0, 0), 1.0, FALL_MPS), CLOSE_M);
    }

    /// with gravity off the client presses a level step into a steep slope and slides up along it
    /// (records 60226 to 60229). ours went the whole step and up to 0.22 m up
    #[cfg(feature = "local-data")]
    #[test]
    fn a_step_with_no_gravity_is_pressed_on_a_slope() {
        const CLOSE_M: f32 = 0.06;
        const ASK_M: [f32; 2] = [0.1014, -0.1523];
        const PLACES: [[f32; 3]; 5] = [
            [12987.518, 6811.99, 130.981],
            [12987.508, 6811.917, 131.038],
            [12987.493, 6811.811, 131.1],
            [12987.524, 6811.635, 131.143],
            [12987.534, 6811.46, 131.192],
        ];
        let mut jumps = input(1, 0);
        jumps.intent.jump = true;
        follow_the_client(&PLACES, &[ASK_M; 4], (jumps, 0.0, 0.0), CLOSE_M);
    }

    /// a climb goes through a wall and up with no floor under it, by its step alone
    #[test]
    fn a_climb_goes_through_the_level() {
        const RISE_M: f32 = 0.35;
        const AHEAD_M: f32 = 0.2;
        const YAW: f32 = 0.5;
        let mut character = Character::new(origin());
        let step = ScriptedStep {
            move_m: [AHEAD_M, 0.0],
            yaw: YAW,
            lift_m: RISE_M,
            gravity: 1.0,
        };
        character.step_through_level(step, DT);
        let up = Position {
            x: origin().x + AHEAD_M,
            z: origin().z + RISE_M,
            ..origin()
        };
        assert_eq!(character.position(), up);
        assert!(character.is_grounded());
        assert_eq!(character.body_yaw(), Some(YAW));
    }

    /// a body that a climb leaves in a wall comes out of it at twice the depth per second, until it
    /// is free once. one that is in the wall for another reason stays: put there by the server, also
    /// in the climb, or back in it after it was free
    #[test]
    fn a_wall_pushes_a_body_out_after_a_climb_only() {
        const DEEP_M: f32 = 0.2;
        const RECORDS: usize = 90;
        let wall = blocks(&[Block {
            face: [0.0, 0.0],
            turn: std::f32::consts::FRAC_PI_2,
            half_width_m: WALL_HALF_WIDTH_M,
            half_depth_m: WALL_HALF_DEPTH_M,
            bottom_m: 0.0,
            top_m: 5.0,
        }]);
        let step = |ahead_m: f32| ScriptedStep {
            move_m: [ahead_m, 0.0],
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        let in_wall = Position {
            x: PLAYER_RADIUS_M - DEEP_M,
            ..origin()
        };
        let stand = |character: &mut Character| {
            let after = (0..RECORDS).map(|_| {
                character.step_scripted(input(0, 0), step(0.0), &wall, SEA);
                character.position().x - in_wall.x
            });
            after.collect::<Vec<_>>()
        };
        let climb = || {
            let mut character = Character::new(Position {
                x: PLAYER_RADIUS_M,
                ..origin()
            });
            character.step_through_level(step(-DEEP_M), DT);
            character
        };
        let mut climber = climb();
        let went = stand(&mut climber);
        let mut left_m = DEEP_M;
        for went_m in went {
            if left_m > CAPSULE_FIT_SKIN_M {
                left_m -= left_m * PUSH_OUT_PER_S * DT;
            }
            assert!((DEEP_M - left_m - went_m).abs() < 1e-3, "{went_m} {left_m}");
        }
        assert!(left_m <= CAPSULE_FIT_SKIN_M, "{left_m}");
        climber.go_on_at(in_wall);
        assert_eq!(stand(&mut climber), [0.0; RECORDS]);
        let mut teleported = climb();
        teleported.stand_at(in_wall);
        assert_eq!(stand(&mut teleported), [0.0; RECORDS]);
        assert_eq!(stand(&mut Character::new(in_wall)), [0.0; RECORDS]);
    }

    const MOB_RADIUS_M: f32 = 0.98;

    /// a mob's round body, its middle `x_m` and `y_m` from the origin
    fn mob([x_m, y_m]: [f32; 2]) -> CharacterBody {
        CharacterBody {
            x: origin().x + x_m,
            y: origin().y + y_m,
            feet_m: origin().z,
            radius_m: MOB_RADIUS_M,
            height_m: 2.0,
            half_line_m: [0.0; 2],
        }
    }

    /// a record in which the script asks for `move_m` on a flat floor among `characters`
    fn step_among(
        character: &mut Character,
        characters: &[CharacterBody],
        move_m: [f32; 2],
    ) -> [f32; 2] {
        let step = ScriptedStep {
            move_m,
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        let ground = AmongCharacters {
            ground: &Flat,
            characters,
            player_height_m: CapsuleShape::Default.height_m(),
        };
        character.step_scripted(input(0, 0), step, &ground, SEA)
    }

    /// a mob's body pushes a body with no move straight out of it at twice the depth per second,
    /// also from deeper than the capsule's radius, a mount not. ours stayed in it. two mobs nearly
    /// face to face throw it no further than one of them would push it
    #[test]
    fn a_mob_pushes_a_body_out() {
        const RECORDS: usize = 60;
        const LEFT_M: f32 = 0.03;
        const NEARLY_FACING_M: f32 = 0.02;
        let stand = |character: &mut Character, characters: &[CharacterBody]| {
            step_among(character, characters, [0.0; 2])
        };
        let first_push_m =
            |apart_m: f32| (MOB_RADIUS_M + PLAYER_RADIUS_M - apart_m) * PUSH_OUT_PER_S * DT;
        for apart_m in [1.0, 0.012] {
            let mobs = [mob([-apart_m, 0.0])];
            let mut character = Character::new(origin());
            let [first_m, side_m] = stand(&mut character, &mobs);
            assert!((first_m - first_push_m(apart_m)).abs() < 1e-4, "{first_m}");
            assert!(side_m.abs() < 1e-4, "{side_m}");
            for _ in 1..RECORDS {
                stand(&mut character, &mobs);
            }
            let out_m = character.position().x - origin().x;
            let left_m = MOB_RADIUS_M + PLAYER_RADIUS_M - apart_m - out_m;
            assert!((0.0..LEFT_M).contains(&left_m), "{left_m}");
        }
        let mut rider = Character::new(origin());
        rider.mount(riding_paces());
        assert_eq!(stand(&mut rider, &[mob([-1.0, 0.0])]), [0.0; 2]);
        for off_m in [0.0, NEARLY_FACING_M, -NEARLY_FACING_M] {
            let mobs = [mob([-1.0, 0.0]), mob([1.0, off_m])];
            let [x, y] = stand(&mut Character::new(origin()), &mobs);
            assert!(x.hypot(y) <= first_push_m(1.0), "{off_m}: {x} {y}");
        }
    }

    /// a bear comes down at the end of its slam and its long body is on the player that stood at its
    /// upright one. it pushes the player out bit by bit, never in one step
    #[test]
    fn a_body_that_a_clip_puts_on_a_player_pushes_it_out_slowly() {
        const RECORDS: usize = 60;
        const LEFT_M: f32 = 0.03;
        const RADIUS_M: f32 = 1.0;
        const TOUCH_M: f32 = RADIUS_M + PLAYER_RADIUS_M;
        const AHEAD_M: f32 = 0.55;
        const HALF_LINE_M: f32 = 1.35;
        for side_m in [0.0, 0.05] {
            // it looks at the player, along x
            let upright = CharacterBody {
                radius_m: RADIUS_M,
                ..mob([-TOUCH_M, -side_m])
            };
            let long = CharacterBody {
                radius_m: RADIUS_M,
                half_line_m: [HALF_LINE_M, 0.0],
                ..mob([AHEAD_M - TOUCH_M, -side_m])
            };
            let mut character = Character::new(origin());
            let [x, y] = step_among(&mut character, &[upright], [0.0; 2]);
            assert!(x.hypot(y) < 1e-4, "{x} {y}");
            let mut left_m = TOUCH_M - side_m;
            for record in 0..RECORDS {
                let [x, y] = step_among(&mut character, &[long], [0.0; 2]);
                let most_m = left_m * PUSH_OUT_PER_S * DT;
                assert!(x.hypot(y) <= most_m + 1e-4, "{record}: {x} {y}");
                left_m -= y;
            }
            // right on its middle line no side is the nearest
            assert!(side_m <= 0.0 || left_m < LEFT_M, "{left_m}");
        }
    }

    /// a swing that its arc stopped at a mob's body is pushed out of it as far as a standing body,
    /// and stands still where it only touches it. ours stayed in it until the next swing (client
    /// trace of 2026-12-26, records 14599 to 14618: 0.23 m in our goat, no step for 0.6 s)
    #[test]
    fn a_mob_pushes_a_halted_body_out() {
        const HALT_DEG: f32 = 170.0;
        const LUNGE_M: [f32; 2] = [0.1, 0.0];
        const RECORDS: usize = 10;
        for (deep_m, first_m) in [(0.23, -0.0153), (0.0, 0.0)] {
            let mobs = [mob([MOB_RADIUS_M + PLAYER_RADIUS_M - deep_m, 0.0])];
            let (mut halted, mut standing) = (Character::new(origin()), Character::new(origin()));
            halted.set_halt_arc(Some(HALT_DEG));
            for record in 0..RECORDS {
                let [x, y] = step_among(&mut halted, &mobs, LUNGE_M);
                let [stood_x, stood_y] = step_among(&mut standing, &mobs, [0.0; 2]);
                assert!((x - stood_x).abs() < 1e-5, "{record}: {x} {stood_x}");
                assert!((y - stood_y).abs() < 1e-5, "{record}: {y} {stood_y}");
                assert!(record > 0 || (x - first_m).abs() < 1e-4, "{x}");
            }
        }
    }

    /// in a jump over a fountain's rim the client goes along the floor under its middle as soon as
    /// that is 0.4 m or less under it. ours went level, 0.17 and 0.19 m off
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_body_in_the_air_follows_a_near_floor() {
        const CLOSE_M: f32 = 0.005;
        let bodies = step_like_the_client(
            &[
                ClientStep {
                    record: 7675,
                    from: [7371.125, 3744.415, 112.378],
                    ask_m: [-0.176, -0.051],
                    up_m: -0.033,
                    went_m: [-0.102, -0.029, -0.182],
                },
                ClientStep {
                    record: 9030,
                    from: [7371.7, 3744.994, 112.386],
                    ask_m: [-0.182, -0.021],
                    up_m: 0.014,
                    went_m: [-0.082, -0.009, 0.177],
                },
            ],
            true,
            CLOSE_M,
        );
        assert!(bodies.iter().all(Character::is_lifted), "it still flies");
    }

    /// a horse that jumps down a ramp keeps the ramp's slope at any height over it (client trace
    /// 2026-12-23, records 3729 to 3745: 0.27 to 0.35 m down per metre up to the jump's end). ours
    /// went level
    #[test]
    fn a_mount_in_the_air_keeps_the_slope_under_it() {
        const GRADE: f32 = -0.3;
        const OVER_M: f32 = 1.5;
        const WAY_M: f32 = 0.2;
        const LIFT_M: f32 = 0.1;
        struct Ramp;
        impl Ground for Ramp {
            fn height_at(&self, x: f32, _: f32) -> Option<f32> {
                Some(x * GRADE)
            }
        }
        let mut horse = Character::new(Position {
            z: OVER_M,
            ..origin()
        });
        horse.mount(riding_paces());
        horse.vertical = Vertical::Jumping(0.0);
        let step = ScriptedStep {
            move_m: [WAY_M, 0.0],
            yaw: 0.0,
            lift_m: LIFT_M,
            gravity: 1.0,
        };
        let mut jumps = input(1, 0);
        jumps.intent.jump = true;
        horse.step_scripted(jumps, step, &Ramp, SEA);
        let at = horse.position();
        let fell_m = FALL_GRAVITY_MPS2 * DT * DT;
        let slope = (at.z - OVER_M - LIFT_M + fell_m) / at.x;
        assert!((slope - GRADE).abs() < 0.01, "{slope} at {at:?}");
    }

    /// the client slides up and along a curb and a ramp's side on its round bottom and stays on its
    /// feet. ours went the whole way and then up onto them, up to 0.09 m off in a record
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_run_slides_over_low_edges() {
        const CLOSE_M: f32 = 0.012;
        let bodies = step_like_the_client(
            &[
                ClientStep {
                    record: 18091,
                    from: [7367.19, 3756.146, 111.506],
                    ask_m: [-0.139, 0.139],
                    up_m: 0.0,
                    went_m: [-0.118, 0.080, 0.070],
                },
                ClientStep {
                    record: 18092,
                    from: [7367.072, 3756.226, 111.576],
                    ask_m: [-0.139, 0.139],
                    up_m: 0.0,
                    went_m: [-0.116, 0.072, 0.080],
                },
                ClientStep {
                    record: 18837,
                    from: [7403.082, 3725.898, 106.934],
                    ask_m: [-0.1532, 0.1001],
                    up_m: 0.0,
                    went_m: [-0.124, 0.054, 0.094],
                },
                ClientStep {
                    record: 18838,
                    from: [7402.958, 3725.952, 107.028],
                    ask_m: [-0.1537, 0.0994],
                    up_m: 0.0,
                    went_m: [-0.124, 0.057, 0.097],
                },
            ],
            false,
            CLOSE_M,
        );
        assert!(bodies.iter().all(Character::is_grounded));
    }

    /// the client's jump comes down on the top edge of a rock, 0.76 m over the floor: it slides
    /// along the edge and lands in the next record (action 11 at 18468). ours fell past it
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_jump_lands_on_an_edge_and_slides_along_it() {
        const CLOSE_M: f32 = 0.012;
        let bodies = step_like_the_client(
            &[ClientStep {
                record: 18467,
                from: [7381.719, 3739.362, 112.214],
                ask_m: [0.115, -0.1426],
                up_m: -0.0784,
                went_m: [0.071, -0.042, 0.003],
            }],
            true,
            CLOSE_M,
        );
        assert!(bodies.iter().all(Character::is_grounded), "it landed");
    }

    /// a scripted run goes up onto a low solid bit by bit, and one with its top over 0.4 m holds it
    /// (client traces of 2026-12-23 and 2026-12-24, records 15437 and 2167)
    #[test]
    fn a_scripted_run_goes_up_over_a_low_edge_bit_by_bit() {
        const FACE_Y: f32 = 1.0;
        const RUN_M: f32 = SPRINT_SPEED_MPS * DT;
        const RECORDS: usize = 12;
        let step = ScriptedStep {
            move_m: [0.0, RUN_M],
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        for (top_m, onto) in [(0.35, true), (0.43, false)] {
            let ground = walled(top_m, FACE_Y, 0.0);
            let mut character = Character::new(origin());
            for _ in 0..RECORDS {
                let from = character.position();
                character.step_scripted(input(1, 0), step, &ground, SEA);
                let up_m = character.position().z - from.z;
                assert!(up_m < top_m / 2.0, "{top_m} m: up {up_m} m in one record");
                assert!(character.is_grounded(), "{top_m} m");
            }
            let at = character.position();
            assert_eq!(at.y > FACE_Y, onto, "the {top_m} m solid: {at:?}");
            let height_m = if onto { top_m } else { 0.0 };
            assert!(
                (at.z - height_m).abs() < 0.01,
                "the {top_m} m solid: {at:?}"
            );
        }
    }

    /// the floor behind a thin rail is no top of the rail: the rail holds the body
    #[test]
    fn a_thin_rail_before_a_floor_is_no_low_step() {
        const FACE_Y: f32 = 1.0;
        const RAIL_HALF_DEPTH_M: f32 = 0.02;
        const RAIL_TOP_M: f32 = 0.3;
        const FLOOR_TOP_M: f32 = 0.2;
        const RECORDS: usize = 12;
        let block = |face_y: f32, half_depth_m: f32, top_m: f32| Block {
            face: [0.0, face_y],
            turn: 0.0,
            half_width_m: WALL_HALF_WIDTH_M,
            half_depth_m,
            bottom_m: 0.0,
            top_m,
        };
        let ground = blocks(&[
            block(FACE_Y, RAIL_HALF_DEPTH_M, RAIL_TOP_M),
            block(
                FACE_Y + 2.0 * RAIL_HALF_DEPTH_M,
                WALL_HALF_DEPTH_M,
                FLOOR_TOP_M,
            ),
        ]);
        let step = ScriptedStep {
            move_m: [0.0, SPRINT_SPEED_MPS * DT],
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        let mut character = Character::new(origin());
        for _ in 0..RECORDS {
            character.step_scripted(input(1, 0), step, &ground, SEA);
        }
        let at = character.position();
        assert!(at.y < FACE_Y && at.z < 0.01, "{at:?}");
    }

    /// a rock with its rim 0.27 to 0.34 m over the feet, whose top falls away behind the rim: with
    /// these speeds the client rose 0.33 m (trace of 2026-12-25, records 35686 to 35695). ours went
    /// from the place here into the corner with a tall solid and stood there, 0.07 m up
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_run_goes_up_a_low_rock_whose_top_falls_away() {
        /// our place after record 35685
        const START: Position = Position {
            x: 7299.624,
            y: 3095.678,
            z: 44.949,
        };
        /// the speeds of the client's own steps, m/s
        const SPEEDS: [[f32; 2]; 10] = [
            [-3.910, 6.012],
            [-3.921, 5.177],
            [-3.933, 4.342],
            [-3.945, 3.508],
            [-3.956, 2.673],
            [-3.968, 1.839],
            [-3.980, 1.004],
            [-3.992, 0.170],
            [-3.993, 0.086],
            [-3.993, 0.087],
        ];
        const LEAST_RISE_M: f32 = 0.3;
        let (ground, sea) = open_world();
        let mut runner = Character::new(START);
        for speed in SPEEDS {
            let step = ScriptedStep {
                move_m: speed.map(|part| part * DT),
                yaw: 0.0,
                lift_m: 0.0,
                gravity: 1.0,
            };
            runner.step_scripted(input(1, 0), step, &ground, sea);
        }
        let rise = runner.position().z - START.z;
        assert!(rise > LEAST_RISE_M, "it rose {rise} m");
    }

    /// the client slides along a rim whose top is 0.43 m over its feet. ours went up 0.30 m onto it
    /// in one record
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_run_slides_along_a_rim_over_a_low_step() {
        const CLOSE_M: f32 = 0.03;
        step_like_the_client(
            &[ClientStep {
                record: 2167,
                from: [7817.229, 3586.773, 188.153],
                ask_m: [-0.183, -0.104],
                up_m: 0.0,
                went_m: [-0.037, -0.133, -0.006],
            }],
            false,
            CLOSE_M,
        );
    }

    /// the client's jump goes up on a rock's low edge, 0.30 m over its feet, and lands on it. ours
    /// slid back down the rock
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_jump_goes_up_on_a_low_edge() {
        const CLOSE_M: f32 = 0.04;
        const LANDS: ClientStep = ClientStep {
            record: 15436,
            from: [7803.784, 3670.75, 185.64],
            ask_m: [0.091, -0.159],
            up_m: -0.018,
            went_m: [0.073, -0.128, -0.014],
        };
        const GOES_UP: ClientStep = ClientStep {
            record: 15437,
            from: [7803.857, 3670.622, 185.626],
            ask_m: [0.091, -0.159],
            up_m: 0.0,
            went_m: [0.050, -0.087, 0.120],
        };
        for (step, flies) in [(LANDS, true), (GOES_UP, false)] {
            let bodies = step_like_the_client(&[step], flies, CLOSE_M);
            assert!(bodies.iter().all(Character::is_grounded), "it landed");
        }
    }

    /// a low solid's side holds the client in the air, and the client goes on past it when its feet
    /// are higher: record 2299 of a jump. ours went up on the solid there and was 0.09 m ahead
    #[cfg(feature = "local-data")]
    #[test]
    fn a_scripted_jump_is_held_by_the_side_of_a_low_solid() {
        const CLOSE_M: f32 = 0.03;
        const HELD: ClientStep = ClientStep {
            record: 2299,
            from: [7303.946, 3742.856, 121.552],
            ask_m: [-0.129, -0.075],
            up_m: 0.137,
            went_m: [-0.028, 0.019, 0.137],
        };
        let bodies = step_like_the_client(&[HELD], true, CLOSE_M);
        assert!(!bodies[0].is_grounded(), "it is still in the jump");
    }

    /// the client's own places in four records, and whether its next record was one of a supported
    /// body. the floor is as near at the end of 7675 and 2298 as at the end of 15436 (0.045, 0.057
    /// and 0.054 m), so the end of a step does not tell
    #[cfg(feature = "local-data")]
    #[test]
    fn a_step_leaves_a_body_supported_as_the_client() {
        struct Step {
            record: u32,
            from: [f32; 3],
            to: [f32; 3],
            takes_low_steps: bool,
            /// whether the client was supported after it
            supported: bool,
        }
        const STEPS: [Step; 4] = [
            Step {
                record: 7675,
                from: [7371.125, 3744.415, 112.378],
                to: [7371.023, 3744.386, 112.196],
                takes_low_steps: false,
                supported: false,
            },
            Step {
                record: 7676,
                from: [7371.023, 3744.386, 112.196],
                to: [7370.87, 3744.372, 112.101],
                takes_low_steps: false,
                supported: true,
            },
            Step {
                record: 15436,
                from: [7803.784, 3670.75, 185.64],
                to: [7803.857, 3670.622, 185.626],
                takes_low_steps: false,
                supported: true,
            },
            Step {
                record: 2298,
                from: [7303.958, 3742.837, 121.396],
                to: [7303.946, 3742.856, 121.552],
                takes_low_steps: true,
                supported: false,
            },
        ];
        let (ground, _) = open_world();
        let ground = RoundBottom::new(&ground, PLAYER_RADIUS_M, STEP_UP_M);
        let place = |[x, y, z]: [f32; 3]| Position { x, y, z };
        for step in STEPS {
            let ends = (place(step.from), place(step.to));
            assert_eq!(
                leaves_supported(&ground, ends, CapsuleShape::Default, step.takes_low_steps),
                step.supported,
                "record {}",
                step.record
            );
        }
    }

    /// a runner off an edge stands for its script until a step leaves it unsupported: the client's
    /// falls began in the records 29208, 49485 and 49732 (trace of 2026-12-26), one after the last
    /// step here. ours began two of them one and two records sooner
    #[cfg(feature = "local-data")]
    #[test]
    fn a_fall_begins_when_the_support_ends() {
        const FALLS: [[[f32; 3]; 5]; 3] = [
            [
                [10966.095, 7634.345, 156.35],
                [10966.07, 7634.165, 156.355],
                [10966.062, 7633.996, 156.353],
                [10966.066, 7633.838, 156.337],
                [10966.087, 7633.689, 156.306],
            ],
            [
                [11127.499, 7324.994, 169.189],
                [11127.645, 7325.019, 169.274],
                [11127.818, 7325.025, 169.252],
                [11127.998, 7325.011, 169.22],
                [11128.18, 7324.989, 169.183],
            ],
            [
                [11131.911, 7301.677, 169.24],
                [11131.814, 7301.62, 169.213],
                [11131.697, 7301.557, 169.171],
                [11131.588, 7301.474, 169.122],
                [11131.489, 7301.373, 169.063],
            ],
        ];
        let (ground, sea) = open_world();
        let place = |[x, y, z]: [f32; 3]| Position { x, y, z };
        for places in FALLS {
            let mut runner = Character::new(place(places[0]));
            let mut stood = Vec::new();
            for pair in places.windows(2) {
                runner.go_on_at(place(pair[0]));
                let step = ScriptedStep {
                    move_m: [pair[1][0] - pair[0][0], pair[1][1] - pair[0][1]],
                    yaw: 0.0,
                    lift_m: 0.0,
                    gravity: 1.0,
                };
                runner.step_scripted(input(1, 0), step, &ground, sea);
                stood.push(runner.is_grounded());
            }
            assert_eq!(stood, [true, true, true, false], "from {:?}", places[0]);
        }
    }

    /// a supported body does not sink (`FUN_142a29f70`): over the edge of a low rock and off it the
    /// client kept its height (trace of 2026-12-25, records 15915 to 15925). ours counted two records
    /// and then fell, up to 0.031 m under the client in one record
    #[cfg(feature = "local-data")]
    #[test]
    fn a_supported_body_keeps_its_height_over_a_low_rock() {
        const CLOSE_M: f32 = 0.02;
        const PLACES: [[f32; 3]; 11] = [
            [7805.305, 3670.734, 186.211],
            [7805.327, 3670.7, 186.218],
            [7805.364, 3670.645, 186.225],
            [7805.423, 3670.594, 186.234],
            [7805.502, 3670.549, 186.237],
            [7805.605, 3670.505, 186.229],
            [7805.73, 3670.465, 186.221],
            [7805.879, 3670.43, 186.225],
            [7806.048, 3670.396, 186.229],
            [7806.227, 3670.364, 186.234],
            [7806.406, 3670.332, 186.236],
        ];
        let (ground, sea) = open_world();
        let place = |[x, y, z]: [f32; 3]| Position { x, y, z };
        let mut runner = Character::new(place(PLACES[0]));
        for (from, to) in PLACES.iter().zip(&PLACES[1..]) {
            runner.go_on_at(place(*from));
            let step = ScriptedStep {
                move_m: [to[0] - from[0], to[1] - from[1]],
                yaw: 0.0,
                lift_m: 0.0,
                gravity: 1.0,
            };
            runner.step_scripted(input(1, 0), step, &ground, sea);
            let off_m = runner.position().z - to[2];
            assert!(off_m.abs() < CLOSE_M, "{off_m} m off at {to:?}");
        }
    }

    /// A floor at 0 m that ends 5 cm east, over a floor 5 m lower.
    struct Cliff;

    impl Ground for Cliff {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(if x < 0.05 { 0.0 } else { -5.0 })
        }
    }

    /// a scripted body takes each posture its script asks for, one after the other
    #[test]
    fn a_scripted_body_crouches_and_stands_up_again() {
        let still = ScriptedStep {
            move_m: [0.0; 2],
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        let mut character = Character::new(origin());
        for (asked, shape) in [
            (Posture::Crouch, CapsuleShape::Crouch),
            (Posture::Stand, CapsuleShape::Default),
            (Posture::Prone, CapsuleShape::Prone),
            (Posture::Crouch, CapsuleShape::Crouch),
            (Posture::Stand, CapsuleShape::Default),
        ] {
            let mut asks = input(0, 0);
            asks.intent = asks.intent.toward_posture(character.posture(), asked);
            character.step_scripted(asks, still, &Flat, SEA);
            assert_eq!(character.capsule_shape(), shape, "{asked:?}");
        }
    }

    /// Flat ground at 0 m whose round bottom's rest, for the player's capsule and a plain
    /// step's rise, stands [`RoundRest::LIFT_M`] higher.
    struct RoundRest;

    impl RoundRest {
        const LIFT_M: f32 = 0.05;

        fn rest(radius_m: f32, rise_m: f32) -> f32 {
            if (radius_m - PLAYER_RADIUS_M).abs() <= f32::EPSILON
                && (rise_m - STEP_UP_M).abs() <= f32::EPSILON
            {
                Self::LIFT_M
            } else {
                0.0
            }
        }
    }

    impl Ground for RoundRest {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }

        fn round_floor_at(
            &self,
            _: f32,
            _: f32,
            _: f32,
            radius_m: f32,
            rise_m: f32,
        ) -> Option<f32> {
            Some(Self::rest(radius_m, rise_m))
        }

        fn round_height_at(&self, _: f32, _: f32, radius_m: f32) -> Option<f32> {
            Some(Self::rest(radius_m, STEP_UP_M))
        }
    }

    /// The body stands where its capsule's round bottom rests, not on the floor under its
    /// centre (recheck 2026-12-11, `crate::round_bottom`).
    #[test]
    fn a_walking_body_stands_where_its_round_bottom_rests() {
        const RECORDS: usize = 10;
        let mut character = Character::new(origin());
        for _ in 0..RECORDS {
            sprint(&mut character, input(1, 0), &RoundRest, SEA);
        }
        let at = character.position();
        assert!(at.y > 0.0, "it walked: {at:?}");
        assert!((at.z - RoundRest::LIFT_M).abs() < CLOSE, "{at:?}");
    }

    /// Flat ground at 0 m, and north of [`Overhang::EDGE_Y`] a slab of rock whose underside
    /// stands [`Overhang::UNDERSIDE_M`] over the ground: too low for the body, with no face at
    /// the feet that the walls see. Live 2026-12-10 02:52:38 UTC (sim records 5834 to 5852 at
    /// 9585.4 2559.4): a body walked off a low rock into a gap, fell, and went on under the
    /// overhang of a higher rock 0.5 to 0.8 m over its feet; it stood there in the hill.
    struct Overhang;

    impl Overhang {
        const EDGE_Y: f32 = 1.0;
        const UNDERSIDE_M: f32 = 0.8;
        const TOP_M: f32 = 2.0;
    }

    impl Ground for Overhang {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            let (low, high) = (from.z.min(to.z), from.z.max(to.z));
            (from.y.max(to.y) > Self::EDGE_Y && low < Self::TOP_M && high > Self::UNDERSIDE_M)
                .then_some((
                    Position {
                        z: low.max(Self::UNDERSIDE_M),
                        ..to
                    },
                    None,
                ))
        }
    }

    #[test]
    fn a_body_does_not_walk_or_fall_under_a_rock_too_low_for_it() {
        for start_z in [0.0, Overhang::UNDERSIDE_M / 2.0] {
            // From the ground, and falling from a rock top beside the slab.
            let mut character = Character::new(Position {
                z: start_z,
                ..origin()
            });
            for _ in 0..30 {
                sprint(&mut character, input(1, 0), &Overhang, SEA);
            }
            let at = character.position();
            assert!(at.y <= Overhang::EDGE_Y, "start {start_z}: {at:?}");
        }
    }

    /// Flat ground at 0 m, and north of [`Boulder::EDGE_Y`] a rock from the ground to
    /// [`Boulder::LOW_TOP_M`], and north of [`Boulder::HIGH_Y`] to [`Boulder::HIGH_TOP_M`]: too
    /// high to step onto, with no face that the walls see (a rounded rock's gentle top).
    struct Boulder;

    impl Boulder {
        const EDGE_Y: f32 = 1.0;
        const HIGH_Y: f32 = 3.0;
        const LOW_TOP_M: f32 = 1.0;
        const HIGH_TOP_M: f32 = 1.2;

        fn top(y: f32) -> Option<f32> {
            if y > Self::HIGH_Y {
                Some(Self::HIGH_TOP_M)
            } else if y > Self::EDGE_Y {
                Some(Self::LOW_TOP_M)
            } else {
                None
            }
        }
    }

    impl Ground for Boulder {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }

        fn floor_at(&self, _: f32, y: f32, _: f32) -> Option<f32> {
            Some(Self::top(y).unwrap_or(0.0))
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            let low = from.z.min(to.z);
            Self::top(from.y.min(to.y))
                .filter(|top| low < *top)
                .map(|_| (Position { z: low, ..to }, None))
        }
    }

    /// Live 2026-12-11 (an unstuck into rocks): the client's body set down in a rock left it, so
    /// the server's is not held there; live 2026-12-12 (a mountain climb): ours walked from the
    /// edge of a rock 1.3 m deep into it, under its rising top. A body in a rock goes no deeper,
    /// and a body outside does not walk in.
    #[test]
    fn a_body_in_a_rock_walks_out_but_not_deeper_and_one_outside_stays_out() {
        const IN_ROCK_Y: f32 = 2.0;
        let walk = |start_y: f32, forward: i8| {
            let mut character = Character::new(Position {
                y: start_y,
                ..origin()
            });
            for _ in 0..30 {
                sprint(&mut character, input(forward, 0), &Boulder, SEA);
            }
            character.position()
        };
        let out = walk(IN_ROCK_Y, -1);
        assert!(out.y < Boulder::EDGE_Y && out.z.abs() < CLOSE, "{out:?}");
        let deeper = walk(IN_ROCK_Y, 1);
        assert!(
            deeper.y > IN_ROCK_Y && deeper.y <= Boulder::HIGH_Y,
            "{deeper:?}"
        );
        let outside = walk(0.0, 1);
        assert!(outside.y <= Boulder::EDGE_Y, "{outside:?}");
    }

    /// Flat ground at 0 m, and north of [`Table::EDGE_Y`] a table: a solid from
    /// [`Table::UNDER_M`] to [`Table::TOP_M`] over the ground, open under it and too high to
    /// step onto.
    struct Table;

    impl Table {
        const EDGE_Y: f32 = 1.0;
        const UNDER_M: f32 = 0.67;
        const TOP_M: f32 = 1.14;

        fn ground() -> crate::LevelGround<crate::test_support::FlatGround> {
            blocks(&[Block {
                face: [0.0, Self::EDGE_Y],
                turn: 0.0,
                half_width_m: WALL_HALF_WIDTH_M,
                half_depth_m: WALL_HALF_DEPTH_M,
                bottom_m: Self::UNDER_M,
                top_m: Self::TOP_M,
            }])
        }
    }

    /// Live 2026-12-12 (sim records 21024 to 21035): strafing at a table's edge, the client
    /// stopped short of it and slid along it, while ours walked on under its edge until the
    /// standing shape no longer fitted. A body slides along a solid its capsule meets.
    #[test]
    fn a_body_slides_along_a_table_edge_its_capsule_meets_and_keeps_its_fit() {
        const NORTH_EAST: f32 = -std::f32::consts::FRAC_PI_4;
        let table = Table::ground();
        let mut character = Character::new(origin());
        for _ in 0..30 {
            sprint(
                &mut character,
                CharacterInput {
                    yaw: NORTH_EAST,
                    ..input(1, 0)
                },
                &table,
                SEA,
            );
            assert!(
                capsule_fits(&table, character.position(), CapsuleShape::Default),
                "{:?}",
                character.position()
            );
        }
        let at = character.position();
        assert!(at.x > 1.0 && at.y <= Table::EDGE_Y, "slid along: {at:?}");
    }

    #[test]
    fn a_tilted_stick_stands_in_for_the_direction_keys() {
        let back = Intent::default().with_stick(Some([0.1, -0.9]));
        assert_eq!((back.forward, back.right), (-1, 0));
        let diagonal = Intent::default().with_stick(Some([0.7, 0.7]));
        assert_eq!((diagonal.forward, diagonal.right), (1, 1));
        assert!(Intent::default().with_stick(None).stick.is_none());
    }

    #[test]
    fn a_pad_move_runs_where_its_stick_points_and_a_block_strafes() {
        const CAMERA_YAW: f32 = 0.5;
        const CLOSE: f32 = 1e-5;
        let pad = |stick| Intent::default().with_stick(Some(stick));
        let (right, yaw) = pad([1.0, 0.0]).toward_stick(CAMERA_YAW);
        assert_eq!((right.forward, right.right), (1, 0));
        assert!(
            (yaw - (CAMERA_YAW - std::f32::consts::FRAC_PI_2)).abs() < CLOSE,
            "{yaw}"
        );
        let (back, yaw) = pad([0.0, -0.5]).toward_stick(CAMERA_YAW);
        assert_eq!(back.stick, Some([0.0, 0.5]), "the tilt stays");
        assert!(
            (yaw - (CAMERA_YAW - std::f32::consts::PI)).abs() < CLOSE,
            "{yaw}"
        );
        let blocking = Intent {
            block: true,
            ..pad([0.0, -1.0])
        };
        assert_eq!(blocking.toward_stick(CAMERA_YAW), (blocking, CAMERA_YAW));
        let keys = Intent::of_keys(false, true, false, false);
        assert_eq!(keys.toward_stick(CAMERA_YAW), (keys, CAMERA_YAW));
    }

    /// A fast motion up a walkable ramp of a structure climbs it in one record, and the same
    /// motion at a box as high stays out of it. The stairs at 6835.8 2302.2 rise 0.8 m per metre;
    /// a charged heavy's lunge moved the body 0.55 m in a record (VM sim log 2026-12-10, records
    /// 5651 to 5653): 0.44 m up the ramp, more than a plain step over the feet.
    #[test]
    fn a_lunge_climbs_a_walkable_ramp_and_not_a_box_as_high() {
        /// Rise per metre of the stairs' collision.
        const GRADE: f32 = 0.8;
        /// The lunge's step in one record, m.
        const LUNGE_M: f32 = 0.55;
        /// The ramp and the box start at the body's feet and rise to the east of it.
        const FOOT_X: f32 = 0.0;
        /// A structure's ramp up to the east from [`FOOT_X`], over flat terrain at 0.
        struct StairRamp;
        impl Ground for StairRamp {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(0.0)
            }
            fn floor_at(&self, x: f32, _: f32, z: f32) -> Option<f32> {
                let top = (x - FOOT_X).max(0.0) * GRADE;
                Some(if top <= z + FLOOR_SEARCH_ABOVE_M {
                    top
                } else {
                    0.0
                })
            }
        }
        /// A box east of [`FOOT_X`] whose top is as high as the ramp at the lunge's end.
        struct HighBox;
        impl Ground for HighBox {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(0.0)
            }
            fn floor_at(&self, x: f32, _: f32, z: f32) -> Option<f32> {
                let top = (LUNGE_M - FOOT_X) * GRADE;
                Some(if x > FOOT_X && top <= z + FLOOR_SEARCH_ABOVE_M {
                    top
                } else {
                    0.0
                })
            }
        }
        let lunge = |ground: &dyn Ground| {
            let mut character = Character::new(origin());
            let mut next = Position {
                x: LUNGE_M,
                ..origin()
            };
            character.walk(&mut next, LUNGE_M, ground, (SEA, (false, false)));
            next
        };
        let on_ramp = lunge(&StairRamp);
        assert!(on_ramp.x > FOOT_X, "the body moves up: {on_ramp:?}");
        assert!(
            (on_ramp.z - (on_ramp.x - FOOT_X) * GRADE).abs() < CLOSE,
            "on the ramp: {on_ramp:?}"
        );
        let at_box = lunge(&HighBox);
        assert!(at_box.z.abs() < CLOSE, "not on the box: {at_box:?}");
    }

    /// A body in the air over a stone top lands on it only when its feet come near the top:
    /// a top more than a step over the feet is the stone's side (live 2026-12-09, a ledge jump
    /// put the server body 1.2 m up onto a top in one record, and the client into the stone).
    #[test]
    fn a_body_in_the_air_lands_only_on_a_top_near_its_feet() {
        /// The stone's top, 1.2 m over the ground: within the structures' floor search of a
        /// body on the ground.
        const TOP_M: f32 = 1.2;
        /// The stone stands east of this line.
        const EDGE_X: f32 = 1.0;
        /// The rise of a jump in one record.
        const RISE_M: f32 = 0.17;
        struct Stone;
        impl Ground for Stone {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(0.0)
            }
            fn floor_at(&self, x: f32, _: f32, z: f32) -> Option<f32> {
                Some(if x >= EDGE_X && TOP_M <= z + FLOOR_SEARCH_ABOVE_M {
                    TOP_M
                } else {
                    0.0
                })
            }
        }
        let over_the_stone = |feet_m: f32| {
            let character = Character::new(Position {
                z: feet_m,
                ..origin()
            });
            let mut next = Position {
                x: EDGE_X,
                z: feet_m + RISE_M,
                ..origin()
            };
            (character.lands(&mut next, &Stone), next.z)
        };
        let (landed, z) = over_the_stone(0.0);
        assert!(!landed, "a body just off the ground flies on");
        assert!(z < TOP_M - STEP_UP_M, "not on the top: {z}");
        assert_eq!(
            over_the_stone(1.0),
            (true, TOP_M),
            "feet near the top land on it"
        );
    }

    #[test]
    fn swimming_follows_the_endpoint_across_the_shore_and_root_lifts() {
        const LEVEL: f32 = 1.51;
        struct Shore;
        impl Ground for Shore {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(0.0)
            }

            fn water_surface(&self, x: f32, _: f32, _: f32) -> Option<f32> {
                (x >= 0.0).then_some(LEVEL)
            }
        }
        let mut body = Character::new(Position {
            x: -0.1,
            ..origin()
        });
        let mut tick = |dx, lift_m| {
            let step = ScriptedStep {
                move_m: [dx, 0.0],
                yaw: 0.0,
                lift_m,
                gravity: 0.0,
            };
            body.step_scripted(input(0, 0), step, &Shore, SEA);
            (body.is_swimming(), body.position())
        };
        let (swimming, entered) = tick(0.2, 0.0);
        assert!(swimming && entered.x > 0.0);
        for _ in 0..60 {
            let (swimming, at) = tick(0.0, 0.009_99);
            assert!(swimming);
            assert!((at.z - swim_floor(LEVEL)).abs() < CLOSE);
        }
        let (swimming, left) = tick(-0.2, 0.0);
        assert!(!swimming && left.x < 0.0);
        assert!(
            left.z.abs() < CLOSE,
            "the previous lake must not hold the body"
        );
    }

    #[test]
    fn swim_entry_is_inclusive_and_keeps_a_shallow_bank() {
        let entry = 2.0 - 1.40;
        let at = Position {
            z: entry,
            ..origin()
        };
        assert_eq!(swim_height_at(&Flat, at, 2.0), Some(swim_floor(2.0)));
        let higher = Position {
            z: entry.next_up(),
            ..at
        };
        assert_eq!(swim_height_at(&Flat, higher, 2.0), None);
        assert_eq!(swim_height_at(&Flat, origin(), 1.405), Some(0.0));
    }

    /// The water of the pool over its flat bed, m.
    const POOL_LEVEL: f32 = 5.0;

    /// one record of a body `depth` m under the pool's water, its script in the swim or not, with
    /// `lift_m` and `gravity`: the depth after it, and whether it swims
    fn pool_record(
        body: &mut Character,
        script_swims: bool,
        (lift_m, gravity): (f32, f32),
    ) -> (f32, bool) {
        let step = ScriptedStep {
            move_m: [0.0; 2],
            yaw: 0.0,
            lift_m,
            gravity,
        };
        body.set_script_swims(script_swims);
        body.step_scripted(input(0, 0), step, &Flat, POOL_LEVEL);
        (POOL_LEVEL - body.position().z, body.is_swimming())
    }

    fn body_at_depth(depth: f32) -> Character {
        Character::new(Position {
            z: POOL_LEVEL - depth,
            ..origin()
        })
    }

    /// a fall that gets the script's swim 1.25 m down stops there and sinks by the script alone, as
    /// retail's did. the water does not pull it to the swim depth in one record
    #[test]
    fn a_fall_floats_where_its_script_starts_the_swim() {
        const ENTRY_DEPTH: f32 = 1.25;
        const FALL_MPS: f32 = 4.0;
        const SINKS_M: f32 = -0.012;
        let falling = || {
            let mut body = body_at_depth(ENTRY_DEPTH);
            body.vertical = Vertical::Falling(-FALL_MPS);
            body.set_fall(FALL_MPS);
            body
        };
        let mut body = falling();
        let (sunk, swims) = pool_record(&mut body, true, (SINKS_M, 0.0));
        assert!(swims);
        assert!((sunk - (ENTRY_DEPTH - SINKS_M)).abs() < CLOSE, "{sunk}");
        for _ in 0..2 {
            assert!(!pool_record(&mut body, false, (0.0, 1.0)).1);
        }
        assert!(body.is_lifted(), "the script ended the swim: it falls on");
        assert!(POOL_LEVEL - body.position().z > sunk);
        let mut body = falling();
        body.set_fall(0.0);
        let (depth, swims) = pool_record(&mut body, false, (0.0, 1.0));
        assert!(!swims, "the script still falls");
        assert!(depth > ENTRY_DEPTH && body.is_lifted(), "{depth}");
    }

    /// a swimmer at rest that its clip lifts over 1.40 m goes on swimming in every record, and comes
    /// back to its rest
    #[test]
    fn a_lift_at_rest_does_not_end_the_swim() {
        const LIFT_M: f32 = 0.09;
        const SPRING: f32 = 0.08;
        const RECORDS: usize = 200;
        let mut body = body_at_depth(SWIM_DEPTH_M);
        let (rest, swims) = pool_record(&mut body, true, (0.0, 0.0));
        assert!(swims && (rest - SWIM_DEPTH_M).abs() < CLOSE);
        let (mut depth, swims) = pool_record(&mut body, true, (LIFT_M, 0.0));
        assert!(swims && (depth - (SWIM_DEPTH_M - LIFT_M)).abs() < CLOSE);
        for record in 0..RECORDS {
            let lift_m = (depth - SWIM_ENTRY_DEPTH_M) * SPRING;
            let (after, swims) = pool_record(&mut body, true, (lift_m, 0.0));
            assert!(swims, "record {record}: {after}");
            depth = after;
        }
        assert!((depth - SWIM_DEPTH_M).abs() <= SWIM_DEPTH_M - SWIM_ENTRY_DEPTH_M + CLOSE);
    }

    /// on a bed that goes down and up again the body swims from 1.40 m, and goes on over it until
    /// its script ends the swim. dry ground ends it too
    #[test]
    fn a_wader_swims_from_the_entry_until_its_script_ends_it() {
        let on_bed = |body: &mut Character, depth: f32, script_swims: bool| {
            let step = ScriptedStep {
                move_m: [0.0; 2],
                yaw: 0.0,
                lift_m: 0.0,
                gravity: if script_swims { 0.0 } else { 1.0 },
            };
            body.set_script_swims(script_swims);
            body.step_scripted(input(0, 0), step, &Flat, depth);
            body.is_swimming()
        };
        let mut body = Character::new(origin());
        for (depth, script_swims, swims) in [
            (1.20, false, false),
            (1.30, false, false),
            (1.41, false, true),
            (1.41, true, true),
            (1.35, true, true),
            (1.31, true, true),
            (1.29, false, false),
            (1.20, false, false),
            (-1.0, true, false),
        ] {
            assert_eq!(on_bed(&mut body, depth, script_swims), swims, "{depth} m");
            assert!(body.position().z.abs() < CLOSE, "it stays on the bed");
        }
    }

    #[test]
    fn in_deep_water_it_swims_below_the_sea() {
        const TUTORIAL_SEA: f32 = 20.0;
        struct SeaBed;
        impl Ground for SeaBed {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(5.0)
            }
        }
        let mut character = Character::new(Position {
            x: 0.0,
            y: 0.0,
            z: TUTORIAL_SEA - SWIM_DEPTH_M,
        });
        for _ in 0..30 {
            sprint(&mut character, input(1, 0), &SeaBed, TUTORIAL_SEA);
        }
        assert!((character.position().z - (TUTORIAL_SEA - SWIM_DEPTH_M)).abs() < CLOSE);
    }

    /// The sea of the tutorial.
    const TUTORIAL_SEA: f32 = 20.0;

    fn keyed(forward: i8, right: i8, change: impl Fn(&mut Intent)) -> CharacterInput {
        let mut keys = input(forward, right);
        change(&mut keys.intent);
        keys
    }

    /// The keys of a keyboard and of a game pad for the same move: `forward` and `right` as keys,
    /// and as a full stick turned as the sim turns it ([`Intent::toward_stick`]).
    fn devices(forward: i8, right: i8, change: impl Fn(&mut Intent)) -> [CharacterInput; 2] {
        let keys = keyed(forward, right, &change);
        let tilt = f32::from(forward).hypot(f32::from(right));
        let stick = [f32::from(right) / tilt, f32::from(forward) / tilt];
        let mut pad = Intent::default();
        change(&mut pad);
        let (intent, yaw) = pad.with_stick(Some(stick)).toward_stick(0.0);
        [
            keys,
            CharacterInput {
                intent,
                yaw,
                ..input(0, 0)
            },
        ]
    }

    /// the client goes up onto a low solid bit by bit and not in one record, and one with its top
    /// over 0.4 m holds it until its script plays a step-up (client trace of 2026-12-24, record
    /// 2167, a rim 0.43 m high). ours stepped up to 0.65 m in one record
    #[test]
    fn a_walk_goes_up_by_itself_only_over_a_low_step_with_keyboard_and_controller() {
        const FACE_Y: f32 = 1.0;
        const LOW_M: f32 = 0.35;
        const HIGH_M: f32 = 0.43;
        const RECORDS: usize = 12;
        for keys in devices(1, 0, |_| ()) {
            for (step_m, onto) in [(LOW_M, true), (HIGH_M, false)] {
                let ground = walled(step_m, FACE_Y, 0.0);
                let mut character = Character::new(origin());
                for _ in 0..RECORDS {
                    let from = character.position();
                    sprint(&mut character, keys, &ground, SEA);
                    let up_m = character.position().z - from.z;
                    assert!(up_m < LOW_M / 2.0, "{step_m} m: up {up_m} m in one record");
                }
                let at = character.position();
                assert_eq!(at.y > FACE_Y, onto, "the {step_m} m step: {at:?}");
                assert!(onto || at.z < CLOSE, "the {step_m} m step: {at:?}");
            }
        }
    }

    #[test]
    fn the_toggles_toward_a_posture_take_the_body_there() {
        const ALL: [Posture; 3] = [Posture::Stand, Posture::Crouch, Posture::Prone];
        for body in ALL {
            for desired in ALL {
                let intent = Intent::default().toward_posture(body, desired);
                let after = match (intent.crouch_toggle, intent.prone_toggle) {
                    (false, false) => body,
                    (true, false) => body.crouch_toggled(),
                    (false, true) => body.prone_toggled(),
                    (true, true) => panic!("two toggles from {body:?} to {desired:?}"),
                };
                assert_eq!(after, desired, "from {body:?}");
            }
        }
    }

    #[test]
    fn a_block_keeps_the_posture() {
        let mut character = Character::new(origin());
        sprint(
            &mut character,
            keyed(0, 0, |keys| keys.prone_toggle = true),
            &Flat,
            SEA,
        );
        assert_eq!(character.posture(), Posture::Prone);
        let blocked = keyed(0, 0, |keys| {
            keys.block = true;
            keys.crouch_toggle = true;
        });
        sprint(&mut character, blocked, &Flat, SEA);
        assert_eq!(
            character.posture(),
            Posture::Prone,
            "no toggle while blocking"
        );
    }

    /// A wall that leans over a crawling body stops it: live 2026-12-23, a player crawled through a
    /// cannon's closed wall.
    #[test]
    fn a_leaning_wall_stops_a_crawling_body() {
        use nw_world::collision::{Body, Geometry, LevelCollision};
        use nw_world::collision_index::CollisionIndex;
        const HALF_EXTENTS: [f32; 3] = [5.0, 0.5, 2.0];
        const LEAN_DEG: f32 = 20.0;
        const CENTRE: [f32; 3] = [0.0, 3.0, 1.5];
        /// The wall's near side at the ground, and where a body on its way there has to come.
        const FOOT_M: f32 = 3.0;
        const NEAR_M: f32 = 1.5;
        const RECORDS: usize = 300;
        let (sin, cos) = LEAN_DEG.to_radians().sin_cos();
        let wall = CollisionIndex::new(LevelCollision {
            geometries: vec![Geometry::Box {
                half_extents: HALF_EXTENTS,
            }],
            bodies: vec![Body {
                geometry: 0,
                place: [
                    [1.0, 0.0, 0.0, CENTRE[0]],
                    [0.0, cos, -sin, CENTRE[1]],
                    [0.0, sin, cos, CENTRE[2]],
                ],
            }],
            ..LevelCollision::default()
        });
        let ground = crate::LevelGround::new(
            crate::test_support::FlatGround(0.0),
            std::sync::Arc::new(wall),
        );
        for posture in [Posture::Stand, Posture::Crouch, Posture::Prone] {
            let mut character = Character::new(origin());
            let toggle = keyed(0, 0, |keys| {
                keys.crouch_toggle = posture == Posture::Crouch;
                keys.prone_toggle = posture == Posture::Prone;
            });
            sprint(&mut character, toggle, &ground, SEA);
            assert_eq!(character.posture(), posture);
            for _ in 0..RECORDS {
                sprint(&mut character, input(1, 0), &ground, SEA);
            }
            let y = character.position().y;
            assert!((NEAR_M..FOOT_M).contains(&y), "{posture:?}: at {y} m");
        }
    }

    /// The tutorial sea's floor 1 m under the sea east of x 0 and 0.5 m under it west of it.
    struct Shallows;

    /// The feet's depth of [`Shallows`] east and west, m.
    const SHALLOW_FLOOR_M: f32 = TUTORIAL_SEA - 1.0;
    const BEACH_FLOOR_M: f32 = TUTORIAL_SEA - 0.5;

    impl Ground for Shallows {
        fn height_at(&self, x: f32, _: f32) -> Option<f32> {
            Some(if x >= 0.0 {
                SHALLOW_FLOOR_M
            } else {
                BEACH_FLOOR_M
            })
        }
    }

    #[test]
    fn a_body_in_wading_water_rises_from_prone() {
        // North along x 10: 1 m deep the whole way.
        let mut character = Character::new(Position {
            x: 10.0,
            y: 0.0,
            z: SHALLOW_FLOOR_M,
        });
        sprint(
            &mut character,
            keyed(0, 0, |keys| keys.prone_toggle = true),
            &Shallows,
            TUTORIAL_SEA,
        );
        assert_eq!(
            character.posture(),
            Posture::Stand,
            "no prone in wading water"
        );
        // West of x 0 the feet are 0.5 m deep: no wading, and a prone body walks into the deeper
        // water and crouches.
        let mut beach = Character::new(Position {
            x: -10.0,
            y: 0.0,
            z: BEACH_FLOOR_M,
        });
        sprint(
            &mut beach,
            keyed(0, 0, |keys| keys.prone_toggle = true),
            &Shallows,
            TUTORIAL_SEA,
        );
        assert_eq!(beach.posture(), Posture::Prone);
        // over the edge it falls the 0.5 m first, it wades from the deeper floor on
        while beach.position().z > SHALLOW_FLOOR_M {
            sprint(&mut beach, input(0, 1), &Shallows, TUTORIAL_SEA);
        }
        assert_eq!(beach.posture(), Posture::Prone, "no wading in the fall");
        sprint(&mut beach, input(0, 1), &Shallows, TUTORIAL_SEA);
        assert_eq!(beach.posture(), Posture::Crouch);
    }

    /// A lake 1 m deep over flat ground at 99 m, its surface at 100 m, far above the sea.
    struct Lake;
    const LAKE_BED_M: f32 = 99.0;
    const LAKE_SURFACE_M: f32 = 100.0;

    impl Ground for Lake {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(LAKE_BED_M)
        }

        fn water_surface(&self, _: f32, _: f32, _: f32) -> Option<f32> {
            Some(LAKE_SURFACE_M)
        }
    }

    #[test]
    fn a_lake_s_surface_makes_the_body_wade_and_a_dry_map_place_does_not() {
        let prone = keyed(0, 0, |keys| keys.prone_toggle = true);
        let mut wader = Character::new(Position {
            z: LAKE_BED_M,
            ..origin()
        });
        sprint(&mut wader, prone, &Lake, SEA);
        assert_eq!(wader.posture(), Posture::Stand, "no prone while it wades");
        /// A water map that knows no water here, over ground under the sea's level.
        struct Dry;
        impl Ground for Dry {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                Some(0.0)
            }

            fn water_surface(&self, _: f32, _: f32, _: f32) -> Option<f32> {
                None
            }
        }
        const HIGH_SEA_M: f32 = 10.0;
        let mut walker = Character::new(origin());
        sprint(&mut walker, prone, &Dry, HIGH_SEA_M);
        assert_eq!(walker.posture(), Posture::Prone, "no water to wade in");
        assert!(
            walker.position().z.abs() < CLOSE,
            "on the ground, not swimming"
        );
    }

    /// The `ftue_v2` terrain under the tutorial's move into the water, m.
    const TUTORIAL_SEABED_M: f32 = 10.82;

    /// The tutorial sea where the server moved the player into it.
    struct TutorialSea;

    impl Ground for TutorialSea {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(TUTORIAL_SEABED_M)
        }
    }

    /// Retail's place before its drop into the tutorial sea, held to newchar record 3072, m.
    const RETAIL_DROP_FROM_M: f32 = 26.155;
    /// Retail's own places in that drop: records after 3072 and the place's height (newchar
    /// records 3073 to 3108; 3079 carried no place).
    const RETAIL_DROP: [(u32, f32); 35] = [
        (1, 26.140),
        (2, 26.124),
        (3, 26.093),
        (4, 26.046),
        (5, 25.999),
        (6, 25.920),
        (8, 25.763),
        (9, 25.669),
        (10, 25.559),
        (11, 25.434),
        (12, 25.308),
        (13, 25.167),
        (14, 25.010),
        (15, 24.854),
        (16, 24.681),
        (17, 24.493),
        (18, 24.289),
        (19, 24.074),
        (20, 23.855),
        (21, 23.635),
        (22, 23.384),
        (23, 23.133),
        (24, 22.882),
        (25, 22.600),
        (26, 22.317),
        (27, 22.026),
        (28, 21.728),
        (29, 21.399),
        (30, 21.085),
        (31, 20.740),
        (32, 20.395),
        (33, 20.034),
        (34, 19.677),
        (35, 19.300),
        (36, 18.908),
    ];
    /// The record after 3072 in which retail's place was in the water (3109: 18.50 m).
    const RETAIL_DROP_IN_WATER_RECORD: u32 = 37;
    /// How far the server's drop may be from retail's place, m.
    const RETAIL_DROP_TOLERANCE_M: f32 = 0.05;

    #[test]
    fn a_dropped_body_falls_into_the_sea_as_retail_s_did() {
        let mut character = Character::new(origin());
        character.drop_at(Position {
            z: RETAIL_DROP_FROM_M,
            ..origin()
        });
        let mut in_water = None;
        for record in 1..=RETAIL_DROP_IN_WATER_RECORD + 2 {
            sprint(&mut character, input(0, 0), &TutorialSea, TUTORIAL_SEA);
            let z = character.position().z;
            if let Some((_, retail)) = RETAIL_DROP.iter().find(|(at, _)| *at == record) {
                assert!(
                    (z - retail).abs() < RETAIL_DROP_TOLERANCE_M,
                    "record {record}: {z} against retail {retail}"
                );
            }
            if in_water.is_none() && z <= swim_floor(TUTORIAL_SEA) {
                in_water = Some(record);
            }
        }
        assert!(
            in_water.is_some_and(|record| record.abs_diff(RETAIL_DROP_IN_WATER_RECORD) <= 1),
            "{in_water:?}"
        );
        assert!(character.is_grounded(), "it swims");
        assert!((character.position().z - swim_floor(TUTORIAL_SEA)).abs() < CLOSE);
    }

    #[test]
    fn a_drop_where_no_floor_is_known_stays_where_it_was_put() {
        struct NoHeights;
        impl Ground for NoHeights {
            fn height_at(&self, _: f32, _: f32) -> Option<f32> {
                None
            }
        }
        let mut character = Character::new(origin());
        character.drop_at(origin());
        sprint(&mut character, input(0, 0), &NoHeights, SEA);
        assert!(character.is_grounded());
        assert!(character.position().z.abs() < CLOSE);
    }

    /// The `ftue_v2` terrain under the tutorial ship, m.
    const SHIP_TERRAIN_M: f32 = 50.0;
    /// The ship's deck (the galleon's physics asset at the tutorial start; retail own place
    /// 89.38 m), m.
    const DECK_M: f32 = 89.38;
    /// The deck spans y from -10 to 10 m.
    const DECK_HALF_M: f32 = 10.0;

    /// The tutorial ship as the level's ground knows it: its deck over the terrain.
    struct Ship;

    impl Ground for Ship {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(SHIP_TERRAIN_M)
        }

        fn floor_at(&self, _: f32, y: f32, z: f32) -> Option<f32> {
            let on_deck = y.abs() <= DECK_HALF_M && z + 1.3 >= DECK_M;
            Some(if on_deck { DECK_M } else { SHIP_TERRAIN_M })
        }
    }

    fn on_deck() -> Position {
        Position {
            z: DECK_M,
            ..origin()
        }
    }

    #[test]
    fn it_walks_off_the_deck_s_edge_and_falls_to_the_floor_below() {
        let mut character = Character::new(on_deck());
        for _ in 0..200 {
            sprint(&mut character, input(1, 0), &Ship, TUTORIAL_SEA);
        }
        assert!(character.position().y > DECK_HALF_M);
        assert!(character.is_grounded());
        assert!((character.position().z - SHIP_TERRAIN_M).abs() < CLOSE);
    }

    /// The half width of a [`walled`] box along its face.
    const WALL_HALF_WIDTH_M: f32 = 5.0;

    /// Half the depth of a [`walled`] box.
    const WALL_HALF_DEPTH_M: f32 = 1.0;

    /// A box of a test level: the middle of its south face, its turn about the up axis there
    /// (radians), half its width along the face, half its depth, and its bottom and top heights.
    struct Block {
        face: [f32; 2],
        turn: f32,
        half_width_m: f32,
        half_depth_m: f32,
        bottom_m: f32,
        top_m: f32,
    }

    /// Flat ground at 0 with the boxes `boxes`.
    fn blocks(boxes: &[Block]) -> crate::LevelGround<crate::test_support::FlatGround> {
        use nw_world::collision::{Body, Geometry, LevelCollision};
        use nw_world::collision_index::CollisionIndex;
        let geometries = boxes
            .iter()
            .map(|block| Geometry::Box {
                half_extents: [
                    block.half_width_m,
                    block.half_depth_m,
                    (block.top_m - block.bottom_m) / 2.0,
                ],
            })
            .collect();
        let bodies = boxes
            .iter()
            .zip(0..)
            .map(|(block, geometry)| {
                let (sin, cos) = block.turn.sin_cos();
                // The box's centre is half its depth north of the face's middle, turned with it.
                let centre = [
                    block.face[0] - sin * block.half_depth_m,
                    block.face[1] + cos * block.half_depth_m,
                ];
                let place = [
                    [cos, -sin, 0.0, centre[0]],
                    [sin, cos, 0.0, centre[1]],
                    [0.0, 0.0, 1.0, f32::midpoint(block.bottom_m, block.top_m)],
                ];
                Body { geometry, place }
            })
            .collect();
        let collision = CollisionIndex::new(LevelCollision {
            level: "ftue_v2".to_owned(),
            geometries,
            bodies,
            ..LevelCollision::default()
        });
        crate::LevelGround::new(
            crate::test_support::FlatGround(0.0),
            std::sync::Arc::new(collision),
        )
    }

    /// Flat ground at 0 with a box `height` m high whose south face runs along y = `face_y`
    /// over x from -5 to 5, turned by `turn` radians about the up axis at (0, `face_y`).
    fn walled(
        height: f32,
        face_y: f32,
        turn: f32,
    ) -> crate::LevelGround<crate::test_support::FlatGround> {
        blocks(&[Block {
            face: [0.0, face_y],
            turn,
            half_width_m: WALL_HALF_WIDTH_M,
            half_depth_m: WALL_HALF_DEPTH_M,
            bottom_m: 0.0,
            top_m: height,
        }])
    }

    #[test]
    fn a_solid_taller_than_a_step_up_stops_the_body_a_capsule_short_of_it() {
        // The block under the tutorial beach's stair landing stands 4 m over the sand (run 15).
        const BLOCK_M: f32 = 4.0;
        const FACE_Y: f32 = 3.0;
        let ground = walled(BLOCK_M, FACE_Y, 0.0);
        let mut character = Character::new(origin());
        for _ in 0..90 {
            sprint(&mut character, input(1, 0), &ground, SEA);
            assert!(
                character.position().y <= FACE_Y - PLAYER_RADIUS_M + CLOSE,
                "{:?}",
                character.position()
            );
        }
        /// One record of sprint, m.
        const RECORD_M: f32 = SPRINT_SPEED_MPS * DT;
        assert!(
            character.position().y > FACE_Y - PLAYER_RADIUS_M - RECORD_M,
            "it got to the wall"
        );
        assert!(
            character.velocity()[1].abs() < CLOSE,
            "no speed into the wall"
        );
    }

    #[test]
    fn a_body_slides_along_a_slanted_wall() {
        const BLOCK_M: f32 = 4.0;
        const FACE_Y: f32 = 3.0;
        /// The face turned 30 degrees.
        const TURN: f32 = std::f32::consts::FRAC_PI_6;
        /// 1.5 s: the slide keeps the keys' speed, and the body stays on the face's length.
        const RECORDS: usize = 45;
        let ground = blocks(&[Block {
            face: [0.0, FACE_Y],
            turn: TURN,
            half_width_m: WALL_HALF_WIDTH_M * 2.0,
            half_depth_m: WALL_HALF_DEPTH_M,
            bottom_m: 0.0,
            top_m: BLOCK_M,
        }]);
        let mut character = Character::new(origin());
        for _ in 0..RECORDS {
            sprint(&mut character, input(1, 0), &ground, SEA);
        }
        let at = character.position();
        // The face's outward normal is (sin, -cos) of the turn. The probe reaches a capsule
        // ahead along the motion, so the body stops a capsule short of the face along the
        // keys' north: radius × cos(turn) off it.
        let (sin, cos) = TURN.sin_cos();
        let off_face = at.x * sin - (at.y - FACE_Y) * cos;
        assert!(off_face >= PLAYER_RADIUS_M * cos - CLOSE, "{at:?}");
        // A record moves at the speed of the record before, so the slide builds one record
        // later than the push into the face.
        assert!(at.x > 0.5, "it slid east along the face: {at:?}");
    }

    #[test]
    fn a_slide_into_a_corner_goes_as_far_as_is_free() {
        // Move physics study 2026-11-21, `mb-pirateplan` 164.9 s: a body that met two faces at
        // once walked on along them as far as it was free. A face north at y 1 and one east at
        // x 1: the capsule's radius keeps its middle 0.41 m off each.
        const FACE_M: f32 = 1.0;
        const TALL_M: f32 = 3.0;
        let ground = blocks(&[
            Block {
                face: [0.0, FACE_M],
                turn: 0.0,
                half_width_m: WALL_HALF_WIDTH_M,
                half_depth_m: WALL_HALF_DEPTH_M,
                bottom_m: 0.0,
                top_m: TALL_M,
            },
            Block {
                face: [FACE_M, 0.0],
                turn: -std::f32::consts::FRAC_PI_2,
                half_width_m: WALL_HALF_WIDTH_M,
                half_depth_m: WALL_HALF_DEPTH_M,
                bottom_m: 0.0,
                top_m: TALL_M,
            },
        ]);
        let from = Position {
            x: 0.3,
            y: 0.3,
            z: 0.0,
        };
        let to = Position {
            x: 0.9,
            y: 0.7,
            z: 0.0,
        };
        let at = slide_along_solids(
            &ground,
            from,
            to,
            CapsuleShape::Default,
            FreeSteps::Plain(STEP_UP_M),
            None,
            None,
        )
        .end;
        let corner = FACE_M - PLAYER_RADIUS_M;
        assert!(
            (at.x - corner).abs() < CLOSE && (at.y - corner).abs() < CLOSE,
            "{at:?}"
        );
    }

    /// The records of a sprint against an obstacle, past any speed-up.
    const SETTLE: usize = 120;

    /// The records of 1.5 s, the time the glide tests walk.
    const GLIDE_RECORDS: u32 = 45;

    /// Walks a body from `start` on the forward key with camera yaw `yaw` for
    /// [`GLIDE_RECORDS`], checking that its capsule fits after each record, and gives its
    /// place.
    fn glide(ground: &impl Ground, start: Position, yaw: f32) -> Position {
        let mut character = Character::new(start);
        for _ in 0..GLIDE_RECORDS {
            sprint(
                &mut character,
                CharacterInput { yaw, ..input(1, 0) },
                ground,
                SEA,
            );
            assert!(
                capsule_fits(ground, character.position(), CapsuleShape::Default),
                "in the solid at {:?}",
                character.position()
            );
        }
        character.position()
    }

    /// The owner's report 2026-12-14: our bodies stood at railings, fences, crates and posts
    /// that the client glides along. A post 0.2 m wide, met 0.15 m off its middle, turns the
    /// body round its side and lets it run on.
    #[test]
    fn a_body_walking_into_a_post_off_its_middle_glides_round_it() {
        const POST_HALF_M: f32 = 0.1;
        const POST_Y: f32 = 2.0;
        const TALL_M: f32 = 2.0;
        const OFF_MIDDLE_M: f32 = 0.15;
        /// Past the post by more than a body.
        const PAST_Y: f32 = 4.0;
        let post = blocks(&[Block {
            face: [0.0, POST_Y],
            turn: 0.0,
            half_width_m: POST_HALF_M,
            half_depth_m: POST_HALF_M,
            bottom_m: 0.0,
            top_m: TALL_M,
        }]);
        let start = Position {
            x: OFF_MIDDLE_M,
            ..origin()
        };
        let at = glide(&post, start, 0.0);
        assert!(at.y > PAST_Y && at.x > OFF_MIDDLE_M, "{at:?}");
    }

    /// Live 2026-12-13 and 2026-12-14, the Prydwen stair railing and a town railing: ours stood
    /// for up to 26 records with the keys held at a slant into a railing. A body run 30° into a
    /// rail 0.06 m thick slides along it at the share of its speed along the rail.
    #[test]
    fn a_body_running_at_a_slant_into_a_thin_rail_glides_along_it() {
        const RAIL_Y: f32 = 1.0;
        const RAIL_HALF_DEPTH_M: f32 = 0.03;
        const RAIL_TOP_M: f32 = 1.1;
        /// 30° east of north.
        const SLANT_YAW: f32 = -std::f32::consts::FRAC_PI_6;
        /// Along the rail: half of a free 1.5 s run's 8.25 m, less the speed-up.
        const ALONG_M: f32 = 3.5;
        /// the rounding of the contacts' normals over the whole way: a tenth of the least gap that
        /// the client corrects (0.01 m)
        const ROUNDING_M: f32 = 1e-3;
        let rail = blocks(&[Block {
            face: [0.0, RAIL_Y],
            turn: 0.0,
            half_width_m: WALL_HALF_WIDTH_M * 2.0,
            half_depth_m: RAIL_HALF_DEPTH_M,
            bottom_m: 0.0,
            top_m: RAIL_TOP_M,
        }]);
        let at = glide(&rail, origin(), SLANT_YAW);
        assert!(
            at.x > ALONG_M && at.y <= RAIL_Y - PLAYER_RADIUS_M + ROUNDING_M,
            "{at:?}"
        );
    }

    #[test]
    fn a_strafe_slides_along_a_crate_it_does_not_climb_with_keyboard_and_controller() {
        // Live 2026-12-03 17:33:04 UTC, a loot crate 0.50 m high (sim player record 8785):
        // strafing into it with a side key and the weapon drawn, the client stayed on the ground
        // and moved along the crate. A pad's stick runs where it points: its way meets the turned
        // face at a slant, where a side sample of the step-up's standing space lies off the crate,
        // so it slides along the face too.
        const CRATE_M: f32 = 0.5;
        const FACE_Y: f32 = 1.0;
        /// The face turned 30 degrees clockwise: it comes south as it goes east.
        const TURN: f32 = -std::f32::consts::FRAC_PI_6;
        // The east end of the face, turned.
        let face_end_x = WALL_HALF_WIDTH_M * TURN.cos();
        let ground = walled(CRATE_M, FACE_Y, TURN);
        for strafe in devices(0, 1, |_| ()) {
            let mut character = Character::new(origin());
            for _ in 0..SETTLE {
                sprint(&mut character, strafe, &ground, SEA);
                let at = character.position();
                assert!(at.z.abs() < CLOSE, "{strafe:?} stays on the ground: {at:?}");
            }
            let at = character.position();
            assert!(
                at.x > face_end_x,
                "{strafe:?} went on past the crate: {at:?}"
            );
            // Along the face from where it met it, 1/tan(30°) m east, to its end.
            let along_face_m = face_end_x - FACE_Y / TURN.tan().abs();
            assert!(
                at.y < -along_face_m * TURN.tan().abs() + CLOSE.sqrt(),
                "{strafe:?} slid south along the face, not through the crate: {at:?}"
            );
        }
    }

    #[test]
    fn a_box_too_high_to_step_up_stops_the_body_short_of_it_with_keyboard_and_controller() {
        // Rubber1 log 2026-12-03 18:56:17 (sim record 2038): a box 1.06 m high that a body
        // walked into facing it held the body's feet 1.04 m under its top, where the client
        // stood beside it.
        const BOX_M: f32 = 1.06;
        const FACE_Y: f32 = 3.0;
        let ground = walled(BOX_M, FACE_Y, 0.0);
        for forward in devices(1, 0, |_| ()) {
            let mut character = Character::new(origin());
            for _ in 0..SETTLE {
                sprint(&mut character, forward, &ground, SEA);
                let at = character.position();
                assert!(
                    at.z.abs() < CLOSE,
                    "{forward:?} stays on the ground: {at:?}"
                );
                assert!(at.y < FACE_Y, "{forward:?} stays out of the box: {at:?}");
            }
        }
    }

    #[test]
    fn a_table_top_too_high_to_step_up_stops_the_body_with_keyboard_and_controller() {
        // Live 2026-12-09 17:12 UTC (an iron supply cart): a table top 0.77 m over the feet,
        // with open space under it, stopped the client; ours walked on under it. A top from
        // 0.70 to 0.77 m whose south edge runs along y = 3.
        const UNDERSIDE_M: f32 = 0.70;
        const TOP_M: f32 = 0.77;
        const FACE_Y: f32 = 3.0;
        let ground = blocks(&[Block {
            face: [0.0, FACE_Y],
            turn: 0.0,
            half_width_m: WALL_HALF_WIDTH_M,
            half_depth_m: WALL_HALF_DEPTH_M,
            bottom_m: UNDERSIDE_M,
            top_m: TOP_M,
        }]);
        for forward in devices(1, 0, |_| ()) {
            let mut character = Character::new(origin());
            for _ in 0..SETTLE {
                sprint(&mut character, forward, &ground, SEA);
                let at = character.position();
                assert!(
                    at.z.abs() < CLOSE,
                    "{forward:?} stays on the ground: {at:?}"
                );
                assert!(
                    at.y < FACE_Y,
                    "{forward:?} stays out from under the table: {at:?}"
                );
            }
        }
    }

    #[test]
    fn a_step_up_takes_a_crate_only_where_its_top_holds_the_body() {
        // Live 2026-12-03 17:33 UTC (client trace `ownaction-body-20261203b` lines 8743 to
        // 8754): facing a loot crate 0.5 m high a capsule off its face, with the crate's end
        // about 0.2 m to its side, the client did not step up. A crate 1.6 m wide and 0.9 m deep
        // whose end lies 0.15 m east of the path (past the floor search's crack reach from the
        // standing space's side sample), and the same crate met at its middle.
        const CRATE_M: f32 = 0.5;
        const FACE_Y: f32 = 1.0;
        const HALF_WIDTH_M: f32 = 0.8;
        const HALF_DEPTH_M: f32 = 0.45;
        const END_X: f32 = 0.15;
        let middle_x = END_X - HALF_WIDTH_M;
        let ground = blocks(&[Block {
            face: [middle_x, FACE_Y],
            turn: 0.0,
            half_width_m: HALF_WIDTH_M,
            half_depth_m: HALF_DEPTH_M,
            bottom_m: 0.0,
            top_m: CRATE_M,
        }]);
        let step_up = |x: f32| {
            let feet = Position {
                x,
                y: FACE_Y - PLAYER_RADIUS_M,
                z: 0.0,
            };
            TraversalFacts::only(Traversal::StepUp, &ground, feet, [0.0, 1.0]).step_up
        };
        assert_eq!(step_up(0.0), None, "near its end");
        let rise_m = step_up(middle_x).expect("at its middle").rise_m;
        assert!((rise_m - CRATE_M).abs() < CLOSE.sqrt(), "{rise_m}");
    }

    #[test]
    fn a_capsule_fits_where_no_roof_beam_or_lintel_crosses_it() {
        // The capsules stand 1.62 m (standing), 1.16 m (crouching), 0.84 m (prone) and 2.82 m
        // (mounted) high; their middle lines end 1.21, 0.75, 0.43 and 2.41 m up.
        let feet = origin();
        /// A slab over the feet, from `bottom_m` to `top_m`, from `south_m` to `north_m` of them.
        fn slab(bottom_m: f32, top_m: f32, south_m: f32, north_m: f32) -> Block {
            Block {
                face: [0.0, south_m],
                turn: 0.0,
                half_width_m: WALL_HALF_WIDTH_M,
                half_depth_m: (north_m - south_m) / 2.0,
                bottom_m,
                top_m,
            }
        }
        /// Whether each shape fits at `at` ([`CapsuleShape::ALL`]).
        fn fits(ground: &dyn Ground, at: Position) -> [bool; 4] {
            CapsuleShape::ALL.map(|shape| capsule_fits(ground, at, shape))
        }
        let open = walled(WALL_HEIGHT_M, WALL_HALF_WIDTH_M, 0.0);
        assert_eq!(fits(&open, feet), [true; 4], "in the open");
        let roof = blocks(&[slab(1.2, 1.5, -1.0, 1.0)]);
        assert_eq!(
            fits(&roof, feet),
            [false, true, true, false],
            "a roof 1.2 m up"
        );
        // A beam beside the middle line: it crosses the standing capsule and misses the
        // crouching one's top sphere (0.43 m off its middle at the beam's lower edge).
        let beam = blocks(&[slab(1.1, 1.4, 0.25, 0.5)]);
        assert_eq!(
            fits(&beam, feet),
            [false, true, true, false],
            "a beam 1.1 m up"
        );
        let lintel = blocks(&[slab(2.0, 2.3, -0.5, 0.5)]);
        assert_eq!(
            fits(&lintel, feet),
            [true, true, true, false],
            "a lintel 2.0 m up"
        );
        // Against a wall the slide stopped it at, the wall is not in the capsule. A wall inside
        // the radius crosses its round bottom.
        let wall_against = walled(4.0, PLAYER_RADIUS_M, 0.0);
        assert_eq!(fits(&wall_against, feet), [true; 4], "against a wall");
        let wall_in = walled(4.0, 0.3, 0.0);
        assert_eq!(
            fits(&wall_in, feet),
            [false; 4],
            "a wall in the round bottom"
        );
    }

    #[test]
    fn a_landing_stands_on_the_nearest_dry_floor_with_room_for_the_body() {
        /// A sea far under the ground, and one over it.
        const SEA_UNDER_M: f32 = -100.0;
        const SEA_OVER_M: f32 = 1.0;
        /// A trunk 1 m across and 6 m high round the asked place.
        const TRUNK_HALF_M: f32 = 0.5;
        const TRUNK_TOP_M: f32 = 6.0;
        let asked = origin();
        let open = crate::test_support::FlatGround(0.0);
        assert_eq!(
            landing_place(&open, asked, SEA_UNDER_M),
            Some(asked),
            "open ground"
        );
        assert_eq!(
            landing_place(&open, asked, SEA_OVER_M),
            None,
            "all under the sea"
        );
        let trunk = blocks(&[Block {
            face: [0.0, -TRUNK_HALF_M],
            turn: 0.0,
            half_width_m: TRUNK_HALF_M,
            half_depth_m: TRUNK_HALF_M,
            bottom_m: 0.0,
            top_m: TRUNK_TOP_M,
        }]);
        let landed = landing_place(&trunk, asked, SEA_UNDER_M).expect("a free floor");
        assert!(capsule_fits(&trunk, landed, CapsuleShape::Default));
        assert!(
            landed.x.abs().max(landed.y.abs()) > TRUNK_HALF_M,
            "out of the trunk: {landed:?}"
        );
        assert!(
            landed.horizontal_distance(asked) <= 2.0 * LANDING_STEP_M,
            "the nearest ring: {landed:?}"
        );
    }

    /// `ConfigMountRiding_0` (`javelindata_mount_movement`): the run and walk of each surface,
    /// the slow walk, the rates, the turn rates of the road and the dash scalers.
    fn riding_paces() -> MountPaces {
        let pace = |run_mps, walk_mps| MountPace {
            run_mps,
            min_mps: 0.0,
            walk_mps,
            slow_walk_mps: 2.0,
            acceleration_mps2: 13.5,
            deceleration_mps2: 9.0,
            walk_acceleration_mps2: 13.5,
            walk_deceleration_mps2: 12.0,
            turn: MountTurn {
                speeds_mps: RIDING_TURN_SPEEDS_MPS,
                rates: RIDING_TURN_RATES,
            },
            turn_gamepad: MountTurn {
                speeds_mps: RIDING_TURN_SPEEDS_MPS,
                rates: RIDING_TURN_RATES_GAMEPAD,
            },
            walk_turn_rate: RIDING_WALK_TURN_RATE,
        };
        MountPaces {
            on_road: pace(9.25, 6.3),
            off_road: pace(7.0, 5.5),
            very_shallow_water: pace(6.65, 5.5),
            shallow_water: pace(5.55, 5.0),
            deep_water: pace(4.8, 2.5),
            dash_speed_scale: 1.12,
            dash_acceleration_scale: 1.15,
            ..MountPaces::default()
        }
    }

    /// Flat ground at height 0 that is road everywhere.
    struct WholeRoad;

    impl Ground for WholeRoad {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }

        fn road_share(&self, _: f32, _: f32) -> f32 {
            1.0
        }
    }

    /// Flat ground at height 0 that is road up to `edge_y` and off the roads after it.
    struct RoadEnd {
        edge_y: f32,
    }

    impl Ground for RoadEnd {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(0.0)
        }

        fn road_share(&self, _: f32, y: f32) -> f32 {
            if y < self.edge_y { 1.0 } else { 0.0 }
        }
    }

    /// One input record of a rider on `ground` with the forward key.
    fn ride_forward(rider: &mut Character, ground: &impl Ground) {
        sprint(rider, input(1, 0), ground, SEA);
    }

    /// The run the mount's speeds ask for now.
    fn mount_run(rider: &Character) -> f32 {
        rider.mount.expect("on a mount").pace.run_mps
    }

    #[test]
    fn a_mount_holds_its_road_speed_past_a_road_edge_then_eases_off() {
        const EDGE_Y: f32 = 30.0;
        const HOLD_STEPS: usize = 30;
        const HALF_EASE_STEPS: usize = 45;
        const EASE_END_STEPS: usize = 60;
        const AFTER_STEPS: usize = 90;
        let paces = riding_paces();
        let on_road = paces.on_road.run_mps;
        let off_road = paces.off_road.run_mps;
        let ground = RoadEnd { edge_y: EDGE_Y };
        let mut rider = Character::new(origin());
        rider.mount(paces);
        while rider.position().y < EDGE_Y {
            ride_forward(&mut rider, &ground);
        }
        assert!((mount_run(&rider) - on_road).abs() < CLOSE, "on the road");
        // A record reads the surface where it starts: the one after the crossing is 0 s off road.
        let mut curve = Vec::new();
        while curve.len() <= AFTER_STEPS {
            ride_forward(&mut rider, &ground);
            curve.push(mount_run(&rider));
        }
        for (step, run) in curve.iter().enumerate().take(HOLD_STEPS + 1) {
            assert!((run - on_road).abs() < CLOSE, "held at {step}: {run}");
        }
        let half = f32::midpoint(on_road, off_road);
        assert!((curve[HALF_EASE_STEPS] - half).abs() < CLOSE, "half eased");
        for pair in curve[HOLD_STEPS..=EASE_END_STEPS].windows(2) {
            assert!(pair[1] < pair[0], "eases down: {pair:?}");
        }
        for (step, run) in curve.iter().enumerate().skip(EASE_END_STEPS) {
            assert!((run - off_road).abs() < CLOSE, "off road at {step}: {run}");
        }
    }

    #[test]
    fn a_mount_takes_the_road_speed_at_once_and_water_ends_the_hold() {
        // The water 0.5 m over the feet is very shallow.
        const VERY_SHALLOW_SEA_M: f32 = 0.5;
        let paces = riding_paces();
        let mut rider = Character::new(origin());
        rider.mount(paces);
        ride_forward(&mut rider, &Flat);
        assert!((mount_run(&rider) - paces.off_road.run_mps).abs() < CLOSE);
        ride_forward(&mut rider, &WholeRoad);
        assert!(
            (mount_run(&rider) - paces.on_road.run_mps).abs() < CLOSE,
            "road at once"
        );
        ride_forward(&mut rider, &Flat);
        assert!(
            (mount_run(&rider) - paces.on_road.run_mps).abs() < CLOSE,
            "held"
        );
        sprint(&mut rider, input(0, 0), &Flat, VERY_SHALLOW_SEA_M);
        assert!(
            (mount_run(&rider) - paces.very_shallow_water.run_mps).abs() < CLOSE,
            "water at once"
        );
    }

    #[test]
    fn a_road_hold_goes_on_across_a_sim_handoff() {
        const HELD_STEPS: usize = 15;
        const AFTER_STEPS: usize = 75;
        let paces = riding_paces();
        let mut giver = Character::new(origin());
        giver.mount(paces);
        ride_forward(&mut giver, &WholeRoad);
        for _ in 0..HELD_STEPS {
            ride_forward(&mut giver, &Flat);
        }
        let bytes = postcard::to_allocvec(&giver).expect("the body encodes");
        let mut taker: Character = postcard::from_bytes(&bytes).expect("the body decodes");
        assert!(
            (mount_run(&taker) - paces.on_road.run_mps).abs() < CLOSE,
            "still held"
        );
        for step in 0..AFTER_STEPS {
            ride_forward(&mut giver, &Flat);
            ride_forward(&mut taker, &Flat);
            assert_eq!(taker.mount_now(), giver.mount_now(), "record {step}");
            assert_eq!(taker.position(), giver.position(), "record {step}");
        }
        assert!((mount_run(&taker) - paces.off_road.run_mps).abs() < CLOSE);
    }

    #[test]
    fn a_rider_keeps_its_posture() {
        let mut rider = Character::new(origin());
        rider.mount(riding_paces());
        let toggles = keyed(1, 0, |keys| {
            keys.crouch_toggle = true;
            keys.prone_toggle = true;
        });
        sprint(&mut rider, toggles, &Flat, SEA);
        assert_eq!(rider.posture(), Posture::Stand);
    }

    #[test]
    fn a_rider_in_water_takes_the_water_s_speeds() {
        // The water 0.5 m over the feet is very shallow, 1 m shallow (the wade depth 0.895 m).
        const VERY_SHALLOW_SEA_M: f32 = 0.5;
        const SHALLOW_SEA_M: f32 = 1.0;
        let paces = riding_paces();
        let mut rider = Character::new(origin());
        rider.mount(paces);
        sprint(&mut rider, input(1, 0), &Flat, VERY_SHALLOW_SEA_M);
        assert!((mount_run(&rider) - paces.very_shallow_water.run_mps).abs() < CLOSE);
        sprint(&mut rider, input(1, 0), &Flat, SHALLOW_SEA_M);
        assert!((mount_run(&rider) - paces.shallow_water.run_mps).abs() < CLOSE);
        assert!(!rider.is_swimming());
    }

    /// The ground of the Amrine expedition, `nw_dungeon_windsward_00`, as its players walk it.
    #[cfg(feature = "local-data")]
    fn amrine() -> (crate::LevelGround<std::sync::Arc<nw_world::WorldFile>>, f32) {
        crate::test_support::installed_player_ground("nw_dungeon_windsward_00")
    }

    /// The ground of the open world, `newworld_vitaeeterna`, as its players walk it.
    #[cfg(feature = "local-data")]
    fn open_world() -> (crate::LevelGround<std::sync::Arc<nw_world::WorldFile>>, f32) {
        crate::test_support::installed_player_ground("newworld_vitaeeterna")
    }

    /// How far a body set down on the floor of `ground` at `x` `y` (searched from `z`) walks in
    /// 1.5 s on the forward key with camera yaw `yaw`, m.
    #[cfg(feature = "local-data")]
    fn forward_walk_m((ground, sea): &(impl Ground, f32), [x, y, z]: [f32; 3], yaw: f32) -> f32 {
        const RECORDS: u32 = 45;
        let start = Position {
            x,
            y,
            z: ground.floor_at(x, y, z).expect("a floor"),
        };
        let mut character = Character::new(start);
        for _ in 0..RECORDS {
            sprint(
                &mut character,
                CharacterInput { yaw, ..input(1, 0) },
                ground,
                *sea,
            );
        }
        start.horizontal_distance(character.position)
    }

    /// The camera yaw whose forward key walks from `from` toward `to`.
    #[cfg(feature = "local-data")]
    fn yaw_toward(from: [f32; 2], to: [f32; 2]) -> f32 {
        (from[0] - to[0]).atan2(to[1] - from[1])
    }

    /// The least a body walks in [`forward_walk_m`]'s 1.5 s along a solid it slides on, m: a
    /// third of a run's 8.25 m.
    #[cfg(feature = "local-data")]
    const SLIDE_WALK_M: f32 = 2.75;

    /// Open world, client trace 2026-12-23 records 9664 to 9667: a runner met a wall whose rim is
    /// 0.48 m over its feet at 45° and slid along it: the top further in is too high to step onto.
    /// Ours stepped onto the rim.
    #[cfg(feature = "local-data")]
    #[test]
    fn a_runner_slides_along_a_rim_that_the_client_does_not_step_onto() {
        const START: Position = Position {
            x: 7809.515,
            y: 3612.309,
            z: 187.375,
        };
        const WAY: [f32; 2] = [0.961, -0.275];
        const RECORDS: usize = 3;
        const CLIENT_RISE_M: f32 = 0.05;
        let (ground, sea) = open_world();
        let mut runner = Character::new(START);
        let step = ScriptedStep {
            move_m: WAY.map(|part| part * SPRINT_SPEED_MPS * DT),
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 1.0,
        };
        for _ in 0..RECORDS {
            runner.step_scripted(input(1, 0), step, &ground, sea);
        }
        let rise = runner.position().z - START.z;
        assert!(rise < CLIENT_RISE_M, "it rose {rise} m");
    }

    /// Amrine, offline on the level (2026-12-13): walking 20° into the 1.2 m stone ridge at
    /// 671.5 693.0, the body stood dead after 12 records and never moved again.
    #[cfg(feature = "local-data")]
    #[test]
    fn a_body_walking_into_the_amrine_ridge_slides_along_it() {
        const START: [f32; 3] = [671.0, 693.2, 151.0];
        const YAW: f32 = -1.9276;
        let walked = forward_walk_m(&amrine(), START, YAW);
        assert!(walked >= SLIDE_WALK_M, "walked {walked} m");
    }

    /// Live 2026-12-14 01:19 UTC, a town railing: the forward key held at camera yaw -0.97 along
    /// a railing from 7359.0 3732.3 stood 4 to 26 records at a time at nine places in 15 m,
    /// while the client went on along it.
    #[cfg(feature = "local-data")]
    #[test]
    fn a_body_walking_along_a_town_railing_glides_on() {
        const START: [f32; 3] = [7359.03, 3732.26, 112.0];
        const YAW: f32 = -0.9707;
        let walked = forward_walk_m(&open_world(), START, YAW);
        assert!(walked >= SLIDE_WALK_M, "walked {walked} m");
    }

    /// Retail capture (open world, 2026-12-14 replay of the windows): walking up stairs from
    /// 2766.74 4480.25 at camera yaw 1.167, retail rose from 45.69 to 48.42 m in 1 s, where
    /// the capsule slide first stood the body on the third step ([`POINT_BOTTOM_M`]).
    #[cfg(feature = "local-data")]
    #[test]
    fn a_body_walking_up_open_world_stairs_climbs_them_with_retail() {
        const START: Position = Position {
            x: 2766.74,
            y: 4480.25,
            z: 45.69,
        };
        const YAW: f32 = 1.167;
        const RECORDS: u32 = 30;
        const RETAIL_END_Z: f32 = 48.42;
        const MATCH_M: f32 = 0.5;
        let (ground, sea) = open_world();
        let mut character = Character::new(START);
        for _ in 0..RECORDS {
            sprint(
                &mut character,
                CharacterInput {
                    yaw: YAW,
                    ..input(1, 0)
                },
                &ground,
                sea,
            );
        }
        let at = character.position();
        assert!(at.z >= RETAIL_END_Z - MATCH_M, "{at:?}");
    }

    /// Amrine, offline on the level (2026-12-13): walking south past the door frame post of
    /// `dungeon_door_ancient_a` at 887.9 604.3, the body stood at the post at 885.3 601.2.
    #[cfg(feature = "local-data")]
    #[test]
    fn a_body_walking_into_an_amrine_door_post_slides_round_it() {
        const START: [f32; 3] = [885.2, 601.7, 142.0];
        const YAW: f32 = 3.403;
        let walked = forward_walk_m(&amrine(), START, YAW);
        assert!(walked >= SLIDE_WALK_M, "walked {walked} m");
    }

    /// Amrine, live and offline (2026-12-13): three bots stood for minutes in a nook of the
    /// rubble at 755.5 694.0, and a walk from there back toward 740.0 690.0 stood within 40
    /// records. (The nook's other sides are closed: a wall over the step-up's highest detection
    /// height to the south-west, where a retail player's walk in a capture passes 5 m off, and
    /// stones 0.46 to 1.1 m over the feet to the east.) Offline 2026-12-14 with the capsule
    /// slide: the capsule there is 0.13 m inside a rock face 1.27 m over the feet that leans over
    /// the nook from the south-west, and the way toward 740.0 690.0 goes deeper into it; the
    /// body walks out west, north and north-east (9 of 16 ways).
    #[cfg(feature = "local-data")]
    #[test]
    fn a_body_in_the_amrine_rubble_walks_back_out_of_it() {
        const START: [f32; 3] = [755.51, 693.96, 142.0];
        const BACK: [f32; 2] = [740.0, 694.0];
        let walked = forward_walk_m(&amrine(), START, yaw_toward([START[0], START[1]], BACK));
        assert!(walked >= SLIDE_WALK_M, "walked {walked} m");
    }

    /// Where a body walking on the forward key from the first point of `way` toward each next
    /// point in turn ends, on `ground` with the sea at `sea_level_m`, the walk starting on the
    /// floor under `z`: it leaves a point for the next one once within [`WAY_REACHED_M`] of it,
    /// or after [`WAY_LEG_RECORDS`] records.
    #[cfg(feature = "local-data")]
    fn walk_way(ground: &impl Ground, sea_level_m: f32, way: &[[f32; 2]], z: f32) -> Position {
        let [x, y] = way[0];
        let mut character = Character::new(Position {
            x,
            y,
            z: ground.floor_at(x, y, z).expect("a floor"),
        });
        for target in &way[1..] {
            for _ in 0..WAY_LEG_RECORDS {
                let at = character.position;
                if (target[0] - at.x).hypot(target[1] - at.y) <= WAY_REACHED_M {
                    break;
                }
                let yaw = yaw_toward([at.x, at.y], *target);
                sprint(
                    &mut character,
                    CharacterInput { yaw, ..input(1, 0) },
                    ground,
                    sea_level_m,
                );
            }
        }
        character.position
    }

    /// How near a point of a way a walk comes before it goes on to the next one, m.
    #[cfg(feature = "local-data")]
    const WAY_REACHED_M: f32 = 0.5;
    /// The most records a walk takes toward one point of a way: 5 s.
    #[cfg(feature = "local-data")]
    const WAY_LEG_RECORDS: u32 = 150;

    /// The Fire Cannon walls of `12A_MSQ_08_DestroyRune` on the open world: each is the
    /// timeline-bound collision of its cannon's debris, which stands while the cannon is healthy
    /// and goes while it is depleted ([`nw_world::collision::StatedBody`]). The ways are the
    /// ones a player walked on the VM (2026-12-21, sim log): in through the north wall and out
    /// through the south wall. Each cannon's timeline turns its wall off at 2.45 s and on at
    /// 29.8 s, and its teleport volume, on from 29.65 to 29.85 s, holds the gap (`GAP`) and
    /// sends a body there to a free place beside the wall
    /// ([`nw_world::collision::StateTimeline`]). A wall that comes back on a body in its gap
    /// with no volume on moves it to the nearest place where it stands ([`out_of_solid`]), and
    /// the mobs' walk map judges the wall's face (`FACE`) again ([`Ground::solids_changed`]); no
    /// mob stands deep in the wall. The VM body stood 50 s with no capsule size fitting at
    /// `HELD`, in the rock beside the south wall (a solid of no entity, there with the wall gone
    /// too): it goes out of that rock the same way.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_fire_cannon_walls_stand_only_while_their_cannons_are_healthy() {
        use nw_world::collision::SliceState;

        use crate::walk_map::{MOB_BODY, WalkMapGround};

        const NORTH_WAY: [[f32; 2]; 4] = [
            [7807.94, 3611.91],
            [7812.455, 3607.355],
            [7817.319, 3597.69],
            [7818.746, 3592.066],
        ];
        const SOUTH_WAY: [[f32; 2]; 4] = [
            [7814.715, 3571.073],
            [7809.847, 3571.415],
            [7800.409, 3565.863],
            [7788.313, 3562.259],
        ];
        /// The height the ways start from, m.
        const WAY_Z: f32 = 188.5;
        const HELD: Position = Position {
            x: 7803.275,
            y: 3565.4575,
            z: 187.46,
        };
        /// A place of the south way 1.5 m into the south wall.
        const GAP: [f32; 2] = [7801.756, 3566.655];
        /// A place of the south way 0.1 m before the south wall's face: a mob body there reaches
        /// into the wall.
        const FACE: [f32; 2] = [7803.135, 3567.467];
        /// The height over the floor where a way meets the wall, m.
        const CHEST_M: f32 = 1.0;
        /// How far from where it stood the body may be moved out of the wall, m.
        const MOVED_OUT_M: f32 = 6.0;
        let (ground, sea) = open_world();
        let states = std::sync::Arc::clone(ground.collision().entity_states());
        let on_floor = |[x, y]: [f32; 2]| Position {
            x,
            y,
            z: ground.floor_at(x, y, WAY_Z).expect("a floor"),
        };
        let cannon_of = |way: &[[f32; 2]]| {
            way.windows(2)
                .find_map(|leg| {
                    let chest = |point| {
                        let feet = on_floor(point);
                        Position {
                            z: feet.z + CHEST_M,
                            ..feet
                        }
                    };
                    let (_, entity) = ground.first_solid(chest(leg[0]), chest(leg[1]))?;
                    entity.filter(|entity| states.state_of(*entity).is_some())
                })
                .expect("a stated wall on the way")
        };
        let (north, south) = (cannon_of(&NORTH_WAY), cannon_of(&SOUTH_WAY));
        assert_ne!(north, south, "each wall is its own cannon's");
        let (gap, face) = (on_floor(GAP), on_floor(FACE));
        for cannon in [north, south] {
            let timeline = states.timeline_of(cannon).expect("the cannon's timeline");
            let turns: Vec<(f32, bool)> = timeline
                .solids
                .iter()
                .flat_map(|solids| solids.turns.iter().map(|turn| (turn.at_s, turn.stands)))
                .collect();
            assert_eq!(turns, [(2.45, false), (29.8, true)], "{timeline:?}");
            let [teleport] = timeline.teleports.as_slice() else {
                panic!("one teleport volume: {timeline:?}");
            };
            /// How far a time read from the asset may be from its written value, s (the asset
            /// holds 29.650002).
            const ASSET_TIME_S: f32 = 0.001;
            let on_s = [29.65, 29.85];
            assert!(
                teleport
                    .on_s
                    .iter()
                    .zip(on_s)
                    .all(|(read, written)| (read - written).abs() < ASSET_TIME_S),
                "{:?}",
                teleport.on_s
            );
            let [x, y, z] = teleport.to;
            let point = Position { x, y, z };
            let landed = Position {
                z: ground
                    .floor_at(x, y, z + CHEST_M)
                    .expect("a floor at the point"),
                ..point
            };
            assert!(
                stands_free(&ground, landed),
                "the point is free: {landed:?}"
            );
            if cannon == south {
                let chest = Position {
                    z: gap.z + CHEST_M,
                    ..gap
                };
                assert!(teleport.volume.contains([chest.x, chest.y, chest.z]));
            }
        }
        let end = |way: &[[f32; 2]]| {
            let [x, y] = way[way.len() - 1];
            let at = walk_way(&ground, sea, way, WAY_Z);
            (x - at.x).hypot(y - at.y)
        };
        let mob_map = WalkMapGround::new(&ground, MOB_BODY, true);
        let stale_map = WalkMapGround::new(&ground, MOB_BODY, true);
        let set = |cannon: u64, state: SliceState| {
            let area = states.set(cannon, state).expect("the wall changes");
            mob_map.solids_changed(
                [area.min()[0], area.min()[1]],
                [area.max()[0], area.max()[1]],
            );
        };
        let moved_out = |from: Position| {
            let out = out_of_solid(&ground, from, CapsuleShape::Default, sea)
                .expect("a place out of the solid");
            assert!(stands_free(&ground, out));
            let moved_m = from.horizontal_distance(out);
            assert!(moved_m <= MOVED_OUT_M, "moved {moved_m} m");
        };
        assert!(
            end(&NORTH_WAY) > WAY_REACHED_M,
            "the healthy north wall stops the body"
        );
        assert!(
            end(&SOUTH_WAY) > WAY_REACHED_M,
            "the healthy south wall stops the body"
        );
        assert!(
            mob_map.no_stand(face),
            "no mob stands at the healthy wall's face"
        );
        assert!(mob_map.no_stand(gap), "no mob stands deep in the wall");
        assert!(stale_map.no_stand(face));

        set(north, SliceState::Depleted);
        set(south, SliceState::Depleted);
        assert!(end(&NORTH_WAY) <= WAY_REACHED_M, "in through the north gap");
        assert!(
            end(&SOUTH_WAY) <= WAY_REACHED_M,
            "out through the south gap"
        );
        assert_eq!(
            out_of_solid(&ground, gap, CapsuleShape::Default, sea),
            None,
            "the open gap holds no one"
        );
        assert!(!mob_map.no_stand(face), "a mob stands where the wall was");
        assert!(
            stale_map.no_stand(face),
            "a map not told keeps its old answer"
        );
        moved_out(HELD);

        set(south, SliceState::Healthy);
        assert!(
            !stands_free(&ground, gap),
            "the wall back holds the body in its gap"
        );
        moved_out(gap);
        assert!(
            mob_map.no_stand(face),
            "the wall back closes its face to the mobs"
        );
        set(north, SliceState::Healthy);
    }

    /// A ground that counts each question asked of it and passes it on to `ground`.
    #[cfg(feature = "local-data")]
    struct Counted<'a, G> {
        ground: &'a G,
        questions: std::cell::Cell<u32>,
    }

    #[cfg(feature = "local-data")]
    impl<G: Ground> Counted<'_, G> {
        fn ask<R>(&self, question: impl FnOnce(&G) -> R) -> R {
            self.questions.set(self.questions.get() + 1);
            question(self.ground)
        }
    }

    #[cfg(feature = "local-data")]
    impl<G: Ground> Ground for Counted<'_, G> {
        fn height_at(&self, x: f32, y: f32) -> Option<f32> {
            self.ask(|g| g.height_at(x, y))
        }

        fn floor_at(&self, x: f32, y: f32, z: f32) -> Option<f32> {
            self.ask(|g| g.floor_at(x, y, z))
        }

        fn round_floor_at(
            &self,
            x: f32,
            y: f32,
            z: f32,
            radius_m: f32,
            rise_m: f32,
        ) -> Option<f32> {
            self.ask(|g| g.round_floor_at(x, y, z, radius_m, rise_m))
        }

        fn round_height_at(&self, x: f32, y: f32, radius_m: f32) -> Option<f32> {
            self.ask(|g| g.round_height_at(x, y, radius_m))
        }

        fn blocked(&self, from: Position, to: Position) -> bool {
            self.ask(|g| g.blocked(from, to))
        }

        fn wall(&self, from: Position, to: Position) -> Option<[f32; 2]> {
            self.ask(|g| g.wall(from, to))
        }

        fn first_solid(&self, from: Position, to: Position) -> Option<(Position, Option<u64>)> {
            self.ask(|g| g.first_solid(from, to))
        }

        fn capsule_contacts(
            &self,
            line: [Position; 2],
            radius_m: f32,
            reach_m: f32,
            contacts: &mut Vec<CapsuleContact>,
        ) {
            self.ask(|g| g.capsule_contacts(line, radius_m, reach_m, contacts));
        }

        fn solid_top(
            &self,
            solid: crate::movement::ContactSolid,
            over: Position,
            behind: Position,
            depth_m: f32,
        ) -> Option<FloorPlane> {
            self.ask(|g| g.solid_top(solid, over, behind, depth_m))
        }

        fn road_share(&self, x: f32, y: f32) -> f32 {
            self.ask(|g| g.road_share(x, y))
        }

        fn water_surface(&self, x: f32, y: f32, sea_level_m: f32) -> Option<f32> {
            self.ask(|g| g.water_surface(x, y, sea_level_m))
        }

        fn water_at_feet(&self, at: Position, sea_level_m: f32) -> Option<f32> {
            self.ask(|g| g.water_at_feet(at, sea_level_m))
        }

        fn water_flags(&self, x: f32, y: f32) -> Option<u32> {
            self.ask(|g| g.water_flags(x, y))
        }

        fn inside_solid(&self, at: Position) -> bool {
            self.ask(|g| g.inside_solid(at))
        }

        fn no_stand(&self, feet: Position) -> bool {
            self.ask(|g| g.no_stand(feet))
        }

        fn closed_by_walk_map(&self, feet: Position) -> bool {
            self.ask(|g| g.closed_by_walk_map(feet))
        }

        fn no_stand_sized(&self, feet: Position, radius_m: f32) -> bool {
            self.ask(|g| g.no_stand_sized(feet, radius_m))
        }

        fn closed_by_walk_map_sized(&self, feet: Position, radius_m: f32) -> bool {
            self.ask(|g| g.closed_by_walk_map_sized(feet, radius_m))
        }
    }

    /// Live 2026-12-14 01:22 UTC, Prydwen: a player who ran with the forward and left keys into
    /// a stair railing at 7394.6 3717.0 stood there, and each move asked the level collision
    /// some 25,000 questions (57 ms offline, a 33 ms tick), so the sim fell 6.35 s behind, the
    /// director took it for silent and the player was moved to another sim. The capsule slide
    /// asks for the contacts once a part of the move and stops at a full stop.
    #[cfg(feature = "local-data")]
    #[test]
    fn a_run_into_the_prydwen_stair_railing_asks_the_ground_few_questions() {
        const START: Position = Position {
            x: 7394.6465,
            y: 3717.0154,
            z: 115.136_696,
        };
        const YAW: f32 = -2.661_79;
        const MOVES: u32 = 30;
        const QUESTIONS_PER_MOVE_MAX: u32 = 6_000;
        let (level, sea) = open_world();
        let ground = Counted {
            ground: &level,
            questions: std::cell::Cell::new(0),
        };
        let mut character = Character::new(START);
        for _ in 0..MOVES {
            sprint(
                &mut character,
                CharacterInput {
                    yaw: YAW,
                    ..input(1, -1)
                },
                &ground,
                sea,
            );
        }
        let per_move = ground.questions.get() / MOVES;
        assert!(
            per_move <= QUESTIONS_PER_MOVE_MAX,
            "{per_move} questions a move"
        );
    }
}
