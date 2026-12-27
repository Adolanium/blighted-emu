// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a player's script asked of its body in one record: the turn, the asked velocity, the
//! velocity kept from a sequence's start and how much of the clip's root moves and turns it.
//!
//! The script's ctx entries (`0x9f0`, `0xa18` turn; `0xa00`, `0xa08` move by the keys; `0xa20`,
//! `0x930` scale the clip's root; `0x9c0` keep the velocity) end in setters of the ALC's
//! interface and of its body state, which the client's frame step `FUN_144838490` then joins
//! (`FUN_14483af10`, `FUN_14484d4c0`, `FUN_142a29f70`). The machine runs the setters. The server
//! clears their fields before a record ([`reset`]) and reads them after it ([`take_motion`]).
//!
//! **Observed** (build 25810808, C text and machine code of the named functions).

use super::MachineError;
use super::components;
use super::machine::{Arguments, Machine, Returned};
use super::player::{BODY_FALL_VELOCITY, BODY_VELOCITY, PlayerHost, PlayerObjects};
use super::steps::low_dword;
use super::value::{Address, BYTE, DWORD, Value, rough_reciprocal_square_root};
use crate::character::{ScriptedStep, wrap_angle, yaw_axes};

/// The body's rotation, a quaternion: the body state's entry `0x28` gives its address and
/// `0x48` (`FUN_142a2d9f0`) turns it.
const BODY_ROTATION: i64 = 0x470;
/// The asked velocity in the world, m/s: the entry `0x98` writes it and sets
/// [`BODY_ASKED_ON`]. The body state's per-frame start `0x142a2fbf0` clears both.
const BODY_ASKED: i64 = 0x4d0;
const BODY_ASKED_ON: i64 = 0x520;
/// The added velocity in the world, m/s: the entry `0x70` adds to it, `0x142a2fbf0` clears it.
const BODY_ADDED: i64 = 0x570;
/// The added move in the world, m: the entry `0x68` (`0x142a22f50`) adds to it and sets
/// [`BODY_ASKED_ON`]. The push of a hit adds its part of each record here
/// (`ReactionMotion::OnUpdate`, `FUN_1448a1e70`, by the ALC's interface entry `0x328`).
const BODY_ADDED_MOVE: i64 = 0x540;

/// The fields of the ALC, whose interface is at its `+0x98`. The clip scale of the interface's entry `0x5f8` (`0x14484b0f0`): whether it is on, the scale
/// of each axis of the clip's root (right, forward, up) and the share of its turn. The entry
/// `0x638` (`0x14484b4d0`) then sets the layer whose clip it is.
const CLIP_ON: i64 = 0xdd8;
const CLIP_SCALE: i64 = 0xdb0;
const CLIP_TURN_SHARE: i64 = 0xdc0;
const CLIP_LAYER: i64 = 0xdd4;
/// The fit of a climb's clip to its ledge (`TraversalFixUp`, ctx `0xa38` `FUN_1448ac9b0`):
/// - the interface's entry `0x608` (`0x14484b180`): whether the height fits, and the ledge's
///   height over the clip's own;
/// - `0x610` (`0x14484b150`): whether the length fits, one over the clip's own length and the
///   ledge's;
/// - `0x630` (`FUN_14484b3e0`): whether a move fits, the frames left and the move of each.
const FIT_HEIGHT_ON: i64 = 0xdd9;
const FIT_HEIGHT: i64 = 0xda0;
const FIT_LENGTH_ON: i64 = 0xdda;
const FIT_LENGTH_PER_M: i64 = 0xdc4;
const FIT_LENGTH: i64 = 0xdc8;
const FIT_MOVE_ON: i64 = 0xddc;
const FIT_MOVE_FRAMES: i64 = 0xdd0;
const FIT_MOVE: i64 = 0xe10;
/// Whether gravity is off (the entry `0x5b0`, `0x14484a1c0`) and the share of gravity that
/// moves the body (the entry `0x5a0`, `0x14484a640`), which `FUN_142a29f70` reads.
const GRAVITY_OFF: i64 = 0xb24;
const GRAVITY_SHARE: i64 = 0xb1c;
/// The kept velocity in the world, m/s, and its brake for each world axis, m/s² (the entries
/// `0x640` to `0x670`).
pub(super) const KEPT: i64 = 0x1590;
const KEPT_BRAKE: i64 = 0x15a0;

/// The interface's entry `0x358` (`FUN_144843190`): keeps the time of the last turn, which the
/// script does not read.
const TURN_TIME: u64 = 0x1_4484_3190;
/// The interface's entry `0x6a0` (`FUN_144839ef0`): the end of a push (`FUN_1448a1da0`) takes the
/// ctx out of the ALC's list at `+0x16e0`; the start of one (`FUN_1448a17d0`) calls it too, and
/// it does nothing then. The script does not read the list.
const PUSH_LIST: u64 = 0x1_4483_9ef0;
/// The body state's entry `0x88`: (body, out); gives the velocity the script added so far in the
/// record ([`BODY_ADDED`]). The air control of a jump reads it (the ctx's entry `FUN_144892f30`).
const ADDED_NOW: u64 = 0x1_42a2_7aa0;
/// The body state's entry `0x10` gives the size of the character (the body's `+0x5f4`, which
/// `FUN_144838490` copies from the ALC's `+0xb20`; the character resize `FUN_144864ac0` takes the
/// radius and the height times it). `FUN_142a29f70` moves the body by its velocity times the
/// size, so a push (`FUN_1448a17d0`) is divided by it. A player keeps the ALC maker's 1.
const CHARACTER_SIZE: u64 = 0x1_42a2_7b10;
const PLAYER_SIZE: f32 = 1.0;

/// The brake of a body for which nothing asks a velocity, m/s² (`0x147f9feb0`, which
/// `FUN_142a29f70` keeps at `0x14a33e590`).
const REST_BRAKE_MPS2: [f32; 4] = [20.0; 4];
/// The brake of the kept velocity before the script sets one: the same constant.
const KEPT_BRAKE_AT_FIRST: [f32; 4] = REST_BRAKE_MPS2;
/// Gravity as it is.
const ALL_GRAVITY: f32 = 1.0;
/// The bytes from one float to the next.
const FLOAT_BYTES: i64 = 4;

/// How much of the clip's root moves the body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipScale {
    /// The share of the root's move on each axis of the body: right, forward and up.
    pub scale: [f32; 3],
    /// The share of the root's turn.
    pub turn_share: f32,
    /// The layer that plays the clip.
    pub layer: u32,
    /// Its fit to a ledge.
    pub fit: ClipFit,
}

/// How a climb's clip fits its ledge (`FUN_14483af10`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipFit {
    /// The ledge's length over the clip's own.
    pub length: f32,
    /// The ledge's height over the clip's own.
    pub height: f32,
    /// The move of this record in the body's frame, right, forward and up, m.
    pub move_m: [f32; 3],
}

impl ClipFit {
    /// The clip as it is.
    pub const NONE: Self = Self {
        length: 1.0,
        height: 1.0,
        move_m: [0.0; 3],
    };

    /// What the fit adds to a clip whose root moves by `root_m`. A move that goes up or down
    /// takes the root's way along the ground out.
    fn added_m(&self, [right, forward, up]: [f32; 3]) -> [f32; 3] {
        let [step_right, step_forward, step_up] = self.move_m;
        let taken = if step_up.abs() > f32::EPSILON {
            1.0
        } else {
            0.0
        };
        let along = self.length - 1.0 - taken;
        [
            along * right + step_right,
            along * forward + step_forward,
            (self.height - 1.0) * up + step_up,
        ]
    }
}

/// What the script asked of the body in one record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScriptMotion {
    /// The body's yaw after the script's turns, rad, counter-clockwise seen from above.
    pub yaw_rad: f32,
    /// Its rotation after them ([`Rotation`]).
    pub rotation: Rotation,
    /// The velocity in the world the keys ask for, m/s; `None`: no key motion runs.
    pub asked_mps: Option<[f32; 3]>,
    /// The velocity along the ground the body brakes from when nothing moves it, m/s: its own one
    /// of the last record, or none after the script's stop (ctx `0x928`, `FUN_144836ff0`).
    pub velocity_mps: [f32; 2],
    /// How fast gravity pulls the body down, m/s: as after the last record, or none after the
    /// script's stop.
    pub fall_mps: f32,
    /// Whether it stands at once and has no brake when nothing moves it: a body that slows with its
    /// layer (`FUN_142a29f70` asks the bit of `FUN_142a242b0`).
    pub stands: bool,
    /// The velocity in the world that adds to every other motion, m/s: what the script added
    /// and the kept velocity after its brake.
    pub added_mps: [f32; 3],
    /// The move in the world that adds to every other motion, m: the push of a hit.
    pub added_m: [f32; 3],
    /// How the clip's root moves the body; `None`: it does not.
    pub clip: Option<ClipScale>,
    /// The share of gravity that moves the body.
    pub gravity: f32,
}

/// What the clip a layer plays does with the body in one record.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClipStep {
    /// The move of its root in the body's frame, right, forward and up, m.
    pub local_m: [f32; 3],
    /// The turn of its root, rad, counter-clockwise seen from above.
    pub turn_rad: f32,
}

/// The z and w of the quaternion of a body that stands upright. The client's next record starts
/// from the same bits (`FUN_142a2fbf0` copies `+0x470`), and an angle test of the script at its
/// very limit goes by them.
pub type Rotation = [f32; 2];

/// The rotation of a body that faces `yaw_rad`.
#[must_use]
pub fn rotation_of(yaw_rad: f32) -> Rotation {
    let (sin, cos) = (yaw_rad / 2.0).sin_cos();
    [sin, cos]
}

/// `rotation` after a clip turned it by `turn_rad`, as `FUN_142a2d9f0` does: the length is made 1
/// with the rough root, so it goes a little over and under 1 from turn to turn, and the speed of
/// the keys with it. a turn the client takes for none (`FUN_142a29f70`) keeps the bits
fn turned_by(rotation: Rotation, turn_rad: f32) -> Rotation {
    let [turn_sin, turn_cos] = rotation_of(turn_rad);
    if !moves([turn_sin, turn_cos - 1.0, 0.0]) {
        return rotation;
    }
    let [sin, cos] = rotation;
    let turned = [
        sin * turn_cos + cos * turn_sin,
        cos * turn_cos - sin * turn_sin,
    ];
    let share = rough_reciprocal_square_root(turned[1] * turned[1] + turned[0] * turned[0]);
    turned.map(|part| part * share)
}

/// How the body goes in one record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyStep {
    /// Its rotation after the step ([`Rotation`]).
    pub rotation: Rotation,
    /// Its whole move and its yaw.
    pub step: ScriptedStep,
    /// The velocity in the world of its own motion, m/s: the clip's root, the keys or the brake,
    /// with nothing that adds to it, gravity too. It is the one the next record starts from: the frame's
    /// start `FUN_142a2fbf0` takes the body's last velocity (`+0x500`) from the last frame's
    /// asked one ([`BODY_ASKED`]).
    pub own_mps: [f32; 3],
    /// How fast the body falls before the step ([`ScriptMotion::fall_mps`]).
    pub fall_mps: f32,
}

impl ScriptMotion {
    /// The body's step of a record of `frame_s` seconds with the step `clip` of the clip of
    /// [`Self::clip`]'s layer. The client's frame joins it
    /// (`FUN_14483ed60`, `FUN_142a29f70`): the clip's root, scaled per axis and turned by the
    /// body's yaw, moves the body in place of the keys while it moves at all. With neither, a
    /// clip that plays at any scale but none holds the body, one that slows stands ([`Self::stands`]),
    /// and any other brakes from its own velocity at [`REST_BRAKE_MPS2`]. The added velocity comes on
    /// top. Observed (client trace of 2026-12-23): under such a clip that stands the client stood at
    /// once in 38 of 39 records that started at 1 to 9 m/s with no keys.
    #[must_use]
    pub fn body_step(&self, clip: ClipStep, frame_s: f32) -> BodyStep {
        let [added_x, added_y, added_z] = self.added_mps;
        let [pushed_x, pushed_y, pushed_z] = self.added_m;
        let (forward, right) = yaw_axes(self.yaw_rad);
        let turned = |[right_m, forward_m]: [f32; 2]| {
            [
                right[0] * right_m + forward[0] * forward_m,
                right[1] * right_m + forward[1] * forward_m,
            ]
        };
        // the client adds the fit like the added velocity, the next record does not start from it
        let (fit_m, fit_lift_m) = self.clip.map_or(([0.0; 2], 0.0), |scale| {
            let [x, y, z] = scale.fit.added_m(clip.local_m);
            (
                turned([x * scale.scale[0], y * scale.scale[1]]),
                z * scale.scale[2],
            )
        });
        // a clip that stands leaves the body to the keys (`FUN_142a29f70`)
        let clip_m = self.clip.and_then(|scale| {
            let [x, y, z] = scale.scale;
            let [right_m, forward_m, up_m] = clip.local_m;
            let root_m = [right_m * x, forward_m * y, up_m * z];
            moves(root_m).then_some(root_m)
        });
        let fitted = moves([fit_m[0], fit_m[1], fit_lift_m]);
        let held = self.clip.is_some_and(|scale| moves(scale.scale));
        let (move_m, own_lift_m) = match (clip_m, self.asked_mps) {
            (Some([right_m, forward_m, up_m]), _) => (turned([right_m, forward_m]), up_m),
            (None, Some([x, y, z])) => ([x * frame_s, y * frame_s], z * frame_s),
            (None, None) if fitted || held || self.stands => ([0.0; 2], 0.0),
            (None, None) => {
                let [x, y] = self.velocity_mps;
                let [x, y, _] = braked([x, y, 0.0, 0.0], REST_BRAKE_MPS2, frame_s);
                ([x * frame_s, y * frame_s], 0.0)
            }
        };
        let turn_rad = self
            .clip
            .map_or(0.0, |scale| clip.turn_rad * scale.turn_share);
        let per_s = if frame_s > 0.0 { 1.0 / frame_s } else { 0.0 };
        BodyStep {
            rotation: turned_by(self.rotation, turn_rad),
            step: ScriptedStep {
                move_m: [
                    move_m[0] + fit_m[0] + added_x * frame_s + pushed_x,
                    move_m[1] + fit_m[1] + added_y * frame_s + pushed_y,
                ],
                yaw: wrap_angle(self.yaw_rad + turn_rad),
                lift_m: own_lift_m + fit_lift_m + added_z * frame_s + pushed_z,
                gravity: self.gravity,
            },
            own_mps: [move_m[0], move_m[1], own_lift_m].map(|part| part * per_s),
            fall_mps: self.fall_mps,
        }
    }
}

/// Fills the fields the ALC's constructor sets once.
///
/// # Errors
///
/// Returns [`MachineError`] when a field cannot be filled.
pub(super) fn make(host: &mut PlayerHost, objects: &PlayerObjects) -> Result<(), MachineError> {
    let alc = objects.alc;
    fill_floats(host, alc.at(KEPT), [0.0; 4])?;
    fill_floats(host, alc.at(KEPT_BRAKE), KEPT_BRAKE_AT_FIRST)?;
    for on in [FIT_HEIGHT_ON, FIT_LENGTH_ON, FIT_MOVE_ON] {
        host.fill(alc.at(on), BYTE, Value::Bits(0))?;
    }
    host.fill(alc.at(GRAVITY_OFF), BYTE, Value::Bits(0))?;
    host.fill(alc.at(GRAVITY_SHARE), DWORD, Value::of_float(ALL_GRAVITY))
}

/// Clears what the last record asked and turns the body to `rotation`, as the client's frame
/// starts.
///
/// # Errors
///
/// Returns [`MachineError`] when a field cannot be filled.
pub(super) fn reset(
    host: &mut PlayerHost,
    objects: &PlayerObjects,
    [sin, cos]: Rotation,
) -> Result<(), MachineError> {
    let PlayerObjects { alc, body, .. } = objects;
    fill_floats(host, body.at(BODY_ROTATION), [0.0, 0.0, sin, cos])?;
    fill_floats(host, body.at(BODY_ASKED), [0.0; 4])?;
    host.fill(body.at(BODY_ASKED_ON), BYTE, Value::Bits(0))?;
    fill_floats(host, body.at(BODY_ADDED), [0.0; 4])?;
    fill_floats(host, body.at(BODY_ADDED_MOVE), [0.0; 4])?;
    host.fill(alc.at(CLIP_ON), BYTE, Value::Bits(0))?;
    fill_floats(host, alc.at(CLIP_SCALE), [1.0; 4])?;
    host.fill(alc.at(CLIP_TURN_SHARE), DWORD, Value::of_float(1.0))?;
    host.fill(alc.at(CLIP_LAYER), DWORD, Value::Bits(0))
}

/// Reads what the script asked of the body in a record of `frame_s` seconds and brakes the kept
/// velocity, as `FUN_14484d4c0` does before it adds it. `slows`: the body slows with its layer.
///
/// # Errors
///
/// Returns [`MachineError`] when a field cannot be read or filled.
pub(super) fn take_motion(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    slows: bool,
    frame_s: f32,
) -> Result<ScriptMotion, MachineError> {
    let PlayerObjects { alc, body, .. } = *objects;
    let [_, _, sin, cos] = read_floats(machine, body.at(BODY_ROTATION))?;
    let [velocity_x, velocity_y, ..] = read_floats(machine, body.at(BODY_VELOCITY))?;
    let [_, _, fall_z, _] = read_floats(machine, body.at(BODY_FALL_VELOCITY))?;
    let asked_mps = read_floats(machine, body.at(BODY_ASKED))?;
    let added = read_floats(machine, body.at(BODY_ADDED))?;
    let [push_x, push_y, push_z, _] = read_floats(machine, body.at(BODY_ADDED_MOVE))?;
    let kept = read_floats(machine, alc.at(KEPT))?;
    // the client adds a kept velocity by the body's `FUN_142a22e90`, which sets the same mark
    let asked =
        is_on(machine, body.at(BODY_ASKED_ON))? || length([kept[0], kept[1], kept[2]]) > 0.0;
    let [x, y, z] = braked(kept, read_floats(machine, alc.at(KEPT_BRAKE))?, frame_s);
    fill_floats(&mut machine.host, alc.at(KEPT), [x, y, z, 0.0])?;
    let clip = if is_on(machine, alc.at(CLIP_ON))? {
        let [right, forward, up, _] = read_floats(machine, alc.at(CLIP_SCALE))?;
        Some(ClipScale {
            scale: [right, forward, up],
            turn_share: machine.read(alc.at(CLIP_TURN_SHARE), DWORD)?.float()?,
            layer: low_dword(machine.read(alc.at(CLIP_LAYER), DWORD)?)?,
            fit: take_fit(machine, alc)?,
        })
    } else {
        None
    };
    let gravity = if is_on(machine, alc.at(GRAVITY_OFF))? {
        0.0
    } else {
        machine.read(alc.at(GRAVITY_SHARE), DWORD)?.float()?
    };
    Ok(ScriptMotion {
        yaw_rad: 2.0 * sin.atan2(cos),
        rotation: [sin, cos],
        asked_mps: asked.then_some([asked_mps[0], asked_mps[1], asked_mps[2]]),
        velocity_mps: [velocity_x, velocity_y],
        fall_mps: -fall_z,
        stands: slows,
        added_mps: [added[0] + x, added[1] + y, added[2] + z],
        added_m: [push_x, push_y, push_z],
        clip,
        gravity,
    })
}

/// The fit of the clip that moves the body in this record; it counts down the frames of its move,
/// as `FUN_14483af10` does.
fn take_fit(machine: &mut Machine<'_, PlayerHost>, alc: Address) -> Result<ClipFit, MachineError> {
    let mut fit = ClipFit::NONE;
    if is_on(machine, alc.at(FIT_HEIGHT_ON))? {
        fit.height = machine.read(alc.at(FIT_HEIGHT), DWORD)?.float()?;
    }
    if is_on(machine, alc.at(FIT_LENGTH_ON))? {
        fit.length = machine.read(alc.at(FIT_LENGTH), DWORD)?.float()?
            * machine.read(alc.at(FIT_LENGTH_PER_M), DWORD)?.float()?;
    }
    if is_on(machine, alc.at(FIT_MOVE_ON))? {
        let frames = low_dword(machine.read(alc.at(FIT_MOVE_FRAMES), DWORD)?)?;
        if let Some(left) = frames.checked_sub(1) {
            let left = Value::Bits(u128::from(left));
            machine.write(alc.at(FIT_MOVE_FRAMES), DWORD, left)?;
            let [right, forward, up, _] = read_floats(machine, alc.at(FIT_MOVE))?;
            fit.move_m = [right, forward, up];
        }
    }
    Ok(fit)
}

/// The answer to a function the table leaves out: nothing for [`TURN_TIME`] and [`PUSH_LIST`],
/// the player's size for [`CHARACTER_SIZE`], the added velocity for [`ADDED_NOW`]; `None` for any other function.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    function: u64,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    match function {
        ADDED_NOW => Some(added_now(machine, arguments)),
        TURN_TIME | PUSH_LIST => Some(Ok(Returned::integer(Value::Bits(0)))),
        CHARACTER_SIZE => Some(Ok(components::float(PLAYER_SIZE))),
        _ => None,
    }
}

/// The velocity `kept` after `frame_s` of its brake: it falls along its own way by the length of
/// that way times `brake` on each axis, and stops when the fall is more than it
/// (`FUN_14484d4c0`).
fn braked(kept: [f32; 4], brake: [f32; 4], frame_s: f32) -> [f32; 3] {
    let [x, y, z, _] = kept;
    let speed = length([x, y, z]);
    if speed <= f32::EPSILON {
        return [0.0; 3];
    }
    let way = [x / speed, y / speed, z / speed];
    let fall = length([way[0] * brake[0], way[1] * brake[1], way[2] * brake[2]]) * frame_s;
    let left = (speed - fall).max(0.0);
    way.map(|part| part * left)
}

fn length([x, y, z]: [f32; 3]) -> f32 {
    (x * x + y * y + z * z).sqrt()
}

/// Whether a step goes any way: the client's test of each axis against [`f32::EPSILON`]
/// (`DAT_14a310fd0`, set from `0x147fd7930`).
fn moves(step_m: [f32; 3]) -> bool {
    step_m.iter().any(|part| part.abs() > f32::EPSILON)
}

fn is_on(machine: &mut Machine<'_, PlayerHost>, at: Address) -> Result<bool, MachineError> {
    Ok(machine.read(at, BYTE)?.bits()? != 0)
}

fn fill_floats(host: &mut PlayerHost, at: Address, values: [f32; 4]) -> Result<(), MachineError> {
    for (value, number) in values.into_iter().zip(0..) {
        host.fill(at.at(number * FLOAT_BYTES), DWORD, Value::of_float(value))?;
    }
    Ok(())
}

/// Writes the added velocity where the call asks for it ([`ADDED_NOW`]).
fn added_now(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let body = arguments.integers[0].address()?;
    let out = arguments.integers[1].address()?;
    let added = read_floats(machine, body.at(BODY_ADDED))?;
    for (value, number) in added.into_iter().zip(0..) {
        machine.write(out.at(number * FLOAT_BYTES), DWORD, Value::of_float(value))?;
    }
    Ok(Returned::integer(Value::Address(out)))
}

fn read_floats(
    machine: &mut Machine<'_, PlayerHost>,
    at: Address,
) -> Result<[f32; 4], MachineError> {
    let mut values = [0.0; 4];
    for (value, number) in values.iter_mut().zip(0..) {
        *value = machine.read(at.at(number * FLOAT_BYTES), DWORD)?.float()?;
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRAKE: [f32; 4] = [20.0, 20.0, 20.0, 20.0];

    /// A kept velocity of 5 m/s that brakes at 20 m/s² is 3 m/s after 0.1 s, the same way.
    #[test]
    fn a_kept_velocity_falls_along_its_way() {
        let left = braked([3.0, 4.0, 0.0, 0.0], BRAKE, 0.1);
        assert!((left[0] - 1.8).abs() < 1e-5, "{left:?}");
        assert!((left[1] - 2.4).abs() < 1e-5, "{left:?}");
    }

    /// The brake stops the body and does not turn it round.
    #[test]
    fn a_kept_velocity_stops_at_zero() {
        assert_eq!(braked([0.5, 0.0, 0.0, 0.0], BRAKE, 0.1), [0.0; 3]);
        assert_eq!(braked([0.0; 4], BRAKE, 0.1), [0.0; 3]);
    }

    const FRAME_S: f32 = 0.1;
    const REST: ScriptMotion = ScriptMotion {
        yaw_rad: std::f32::consts::FRAC_PI_2,
        rotation: [std::f32::consts::FRAC_1_SQRT_2; 2],
        asked_mps: None,
        velocity_mps: [0.0; 2],
        fall_mps: 0.0,
        stands: false,
        added_mps: [0.0; 3],
        added_m: [0.0; 3],
        clip: None,
        gravity: ALL_GRAVITY,
    };

    fn near(step: ScriptedStep, move_m: [f32; 2], yaw: f32) {
        let far = |got: f32, want: f32| (got - want).abs() > 1e-5;
        assert!(
            !far(step.move_m[0], move_m[0])
                && !far(step.move_m[1], move_m[1])
                && !far(step.yaw, yaw),
            "{step:?}"
        );
    }

    /// The clip's root moves the body along its facing at the asked scale and turns it by its
    /// share, in place of the keys.
    #[test]
    fn a_clip_moves_the_body_in_place_of_the_keys() {
        let clip = ClipStep {
            local_m: [0.0, 0.5, 0.0],
            turn_rad: 0.2,
        };
        let motion = ScriptMotion {
            asked_mps: Some([9.0, 9.0, 0.0]),
            clip: Some(ClipScale {
                scale: [1.0, 2.0, 1.0],
                turn_share: 0.5,
                layer: 0,
                fit: ClipFit::NONE,
            }),
            ..REST
        };
        // Yaw a quarter turn counter-clockwise faces down x.
        near(
            motion.body_step(clip, FRAME_S).step,
            [-1.0, 0.0],
            REST.yaw_rad + 0.1,
        );
    }

    /// a clip that stands, or whose root is scaled to nothing, leaves the body to the keys and
    /// still turns it. with no keys the body brakes under the scaled one, and stands under the other
    /// or when it slows (`FUN_142a29f70`)
    #[test]
    fn a_clip_that_stands_leaves_the_body_to_the_keys() {
        let clip = |local_m, scale| {
            let clip = ClipScale {
                scale: [scale; 3],
                turn_share: 1.0,
                layer: 0,
                fit: ClipFit::NONE,
            };
            let turned = ClipStep {
                local_m,
                turn_rad: 0.1,
            };
            (turned, clip)
        };
        let stands_still = clip([0.0; 3], 1.0);
        let scaled_to_nothing = clip([0.0, 0.5, 0.0], 0.0);
        for ((step, scale), no_keys_m) in [(stands_still, 0.0), (scaled_to_nothing, 0.2)] {
            const KEYS: Option<[f32; 3]> = Some([3.0, 0.0, 0.0]);
            for (asked_mps, stands, went_m) in [
                (KEYS, false, 0.3),
                (KEYS, true, 0.3),
                (None, false, no_keys_m),
                (None, true, 0.0),
            ] {
                let motion = ScriptMotion {
                    asked_mps,
                    stands,
                    velocity_mps: [4.0, 0.0],
                    clip: Some(scale),
                    ..REST
                };
                let went = motion.body_step(step, FRAME_S);
                near(went.step, [went_m, 0.0], REST.yaw_rad + 0.1);
                assert!(
                    (went.own_mps[0] - went_m / FRAME_S).abs() < 1e-4,
                    "{went:?}"
                );
            }
        }
    }

    /// The first record of a climb, live 2026-12-22 18:37:10.704 UTC, record 4147: `Mantle_Low`
    /// put the client's body from 7368.783, 3747.620, 111.734 to 7368.812, 3747.724, 112.106.
    /// The clip's root alone rises 0.068 m there.
    #[test]
    fn a_climb_s_first_record_goes_as_the_client_s() {
        const CLIENT_M: [f32; 3] = [0.029, 0.104, 0.372];
        const CLOSE_M: f32 = 0.006;
        let clip = ClipStep {
            local_m: [0.0, 0.001_58, 0.068_43],
            turn_rad: 0.0,
        };
        let motion = ScriptMotion {
            yaw_rad: 2.914,
            rotation: rotation_of(2.914),
            clip: Some(ClipScale {
                scale: [1.0; 3],
                turn_share: 1.0,
                layer: 0,
                fit: ClipFit {
                    move_m: [-0.005_08, -0.109_38, 0.301_59],
                    ..ClipFit::NONE
                },
            }),
            ..REST
        };
        let step = motion.body_step(clip, 1.0 / 30.0).step;
        let [x, y] = step.move_m;
        for (ours, client) in [x, y, step.lift_m].into_iter().zip(CLIENT_M) {
            assert!((ours - client).abs() < CLOSE_M, "{step:?}");
        }
    }

    /// The fit scales the root's length and height, adds its own move and stays out of the
    /// velocity the next record starts from (`FUN_14483af10`, `FUN_142a29f70`). A move that goes
    /// up takes the root's way along the ground out.
    #[test]
    fn a_climb_fits_its_clip_to_the_ledge() {
        let clip = ClipStep {
            local_m: [0.0, 0.5, 0.4],
            turn_rad: 0.0,
        };
        let step = |fit| {
            let motion = ScriptMotion {
                clip: Some(ClipScale {
                    scale: [1.0; 3],
                    turn_share: 1.0,
                    layer: 0,
                    fit,
                }),
                ..REST
            };
            motion.body_step(clip, FRAME_S)
        };
        let plain = step(ClipFit::NONE);
        for (fit, forward_m, lift_m) in [
            (ClipFit::NONE, 0.5, 0.4),
            (
                ClipFit {
                    length: 2.0,
                    height: 0.5,
                    ..ClipFit::NONE
                },
                1.0,
                0.2,
            ),
            (
                ClipFit {
                    move_m: [0.0, 0.1, 0.0],
                    ..ClipFit::NONE
                },
                0.6,
                0.4,
            ),
            (
                ClipFit {
                    move_m: [0.0, 0.1, 0.3],
                    ..ClipFit::NONE
                },
                0.1,
                0.7,
            ),
        ] {
            let fitted = step(fit);
            near(fitted.step, [-forward_m, 0.0], REST.yaw_rad);
            assert!((fitted.step.lift_m - lift_m).abs() < 1e-5, "{fitted:?}");
            assert_eq!(fitted.own_mps, plain.own_mps);
        }
    }

    /// The keys' velocity and the added velocity move the body together.
    #[test]
    fn the_added_velocity_comes_on_top_of_the_keys() {
        let motion = ScriptMotion {
            asked_mps: Some([3.0, 0.0, 0.0]),
            added_mps: [0.0, 2.0, 0.0],
            ..REST
        };
        let step = motion.body_step(ClipStep::default(), FRAME_S).step;
        near(step, [0.3, 0.2], REST.yaw_rad);
    }

    /// The push of a hit moves the body by its metres, whatever the record's time.
    #[test]
    fn a_push_moves_the_body_by_its_metres() {
        let motion = ScriptMotion {
            added_m: [0.5, 0.0, 0.0],
            ..REST
        };
        let went = motion.body_step(ClipStep::default(), FRAME_S);
        near(went.step, [0.5, 0.0], REST.yaw_rad);
        assert_eq!(went.own_mps, [0.0; 3], "the next record does not keep it");
    }

    /// a body that nothing turns keeps the very bits of its rotation, also when its length is not
    /// quite 1 (`FUN_142a2fbf0`): the angle test of the sprint turn goes by them at its limit
    #[test]
    fn a_body_that_does_not_turn_keeps_the_bits_of_its_rotation() {
        const KEPT: Rotation = [0.6, 0.800_000_4];
        let motion = ScriptMotion {
            yaw_rad: 2.0 * KEPT[0].atan2(KEPT[1]),
            rotation: KEPT,
            ..REST
        };
        let went = motion.body_step(ClipStep::default(), FRAME_S);
        assert_eq!(went.rotation.map(f32::to_bits), KEPT.map(f32::to_bits));
    }

    /// a clip that turns the body starts from the kept rotation and leaves a length near 1 by the
    /// rough root. Observed: client trace of 2026-12-26, records 2896 and 2897 of a turn in place
    #[test]
    fn a_clip_turns_the_kept_rotation() {
        const BEFORE: Rotation = [0.306_680_47, 0.951_570_45];
        const AFTER: Rotation = [0.398_447_48, 0.917_206_17];
        /// the most `rsqrtps` is off
        const ROOT_ERROR: f32 = 1.5 / 4096.0;
        let yaw_of = |[sin, cos]: Rotation| 2.0 * sin.atan2(cos);
        let turned = turned_by(BEFORE, yaw_of(AFTER) - yaw_of(BEFORE));
        for (part, client) in turned.into_iter().zip(AFTER) {
            assert!((part - client).abs() < 2.0 * ROOT_ERROR, "{turned:?}");
        }
        assert_ne!(turned, rotation_of(yaw_of(AFTER)), "not made new");
    }

    /// a clip's turn under the client's limit is none
    #[test]
    fn a_turn_under_the_limit_keeps_the_bits_of_the_rotation() {
        const KEPT: Rotation = [0.6, 0.800_000_4];
        let turned = turned_by(KEPT, f32::EPSILON);
        assert_eq!(turned.map(f32::to_bits), KEPT.map(f32::to_bits));
    }

    /// A body for which nothing asks a velocity brakes at 20 m/s².
    #[test]
    fn a_body_with_no_motion_brakes() {
        for (speed_mps, went_m) in [(5.0, 0.3), (1.0, 0.0)] {
            let motion = ScriptMotion {
                velocity_mps: [speed_mps, 0.0],
                ..REST
            };
            let step = motion.body_step(ClipStep::default(), FRAME_S).step;
            near(step, [went_m, 0.0], REST.yaw_rad);
        }
    }
}
