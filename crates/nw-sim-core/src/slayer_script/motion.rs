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
use super::machine::{Machine, Returned};
use super::player::{PlayerHost, PlayerObjects};
use super::steps::low_dword;
use super::value::{Address, BYTE, DWORD, Value};

/// The body's rotation, a quaternion: the body state's entry `0x28` gives its address and
/// `0x48` (`FUN_142a2d9f0`) turns it.
const BODY_ROTATION: i64 = 0x470;
/// The asked velocity in the world, m/s: the entry `0x98` writes it and sets
/// [`BODY_ASKED_ON`]. The body state's per-frame start `0x142a2fbf0` clears both.
const BODY_ASKED: i64 = 0x4d0;
const BODY_ASKED_ON: i64 = 0x520;
/// The added velocity in the world, m/s: the entry `0x70` adds to it, `0x142a2fbf0` clears it.
const BODY_ADDED: i64 = 0x570;

/// The fields of the ALC, whose interface is at its `+0x98`. The clip scale of the interface's entry `0x5f8` (`0x14484b0f0`): whether it is on, the scale
/// of each axis of the clip's root (right, forward, up) and the share of its turn. The entry
/// `0x638` (`0x14484b4d0`) then sets the layer whose clip it is.
const CLIP_ON: i64 = 0xdd8;
const CLIP_SCALE: i64 = 0xdb0;
const CLIP_TURN_SHARE: i64 = 0xdc0;
const CLIP_LAYER: i64 = 0xdd4;
/// Whether gravity is off (the entry `0x5b0`, `0x14484a1c0`) and the share of gravity that
/// moves the body (the entry `0x5a0`, `0x14484a640`), which `FUN_142a29f70` reads.
const GRAVITY_OFF: i64 = 0xb24;
const GRAVITY_SHARE: i64 = 0xb1c;
/// The kept velocity in the world, m/s, and its brake for each world axis, m/s² (the entries
/// `0x640` to `0x670`).
const KEPT: i64 = 0x1590;
const KEPT_BRAKE: i64 = 0x15a0;

/// The interface's entry `0x358` (`FUN_144843190`): keeps the time of the last turn, which the
/// script does not read.
const TURN_TIME: u64 = 0x1_4484_3190;

/// The brake of the kept velocity before the script sets one, m/s² (the ALC's constructor,
/// `0x147f9feb0`).
const KEPT_BRAKE_AT_FIRST: [f32; 4] = [20.0; 4];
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
}

/// What the script asked of the body in one record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScriptMotion {
    /// The body's yaw after the script's turns, rad, counter-clockwise seen from above.
    pub yaw_rad: f32,
    /// The velocity in the world the keys ask for, m/s; `None`: no key motion runs.
    pub asked_mps: Option<[f32; 3]>,
    /// The velocity in the world that adds to every other motion, m/s: what the script added
    /// and the kept velocity after its brake.
    pub added_mps: [f32; 3],
    /// How the clip's root moves the body; `None`: it does not.
    pub clip: Option<ClipScale>,
    /// The share of gravity that moves the body.
    pub gravity: f32,
}

/// Fills the fields the ALC's constructor sets once.
///
/// # Errors
///
/// Returns [`MachineError`] when a field cannot be filled.
pub(super) fn make(host: &mut PlayerHost, objects: &PlayerObjects) -> Result<(), MachineError> {
    let alc = objects.alc;
    host.fill(alc.at(KEPT), VECTOR, floats([0.0; 4]))?;
    fill_floats(host, alc.at(KEPT_BRAKE), KEPT_BRAKE_AT_FIRST)?;
    host.fill(alc.at(GRAVITY_OFF), BYTE, Value::Bits(0))?;
    host.fill(alc.at(GRAVITY_SHARE), DWORD, Value::of_float(ALL_GRAVITY))
}

/// Clears what the last record asked and turns the body to `yaw_rad`, as the client's frame
/// starts.
///
/// # Errors
///
/// Returns [`MachineError`] when a field cannot be filled.
pub(super) fn reset(
    host: &mut PlayerHost,
    objects: &PlayerObjects,
    yaw_rad: f32,
) -> Result<(), MachineError> {
    let PlayerObjects { alc, body, .. } = objects;
    let (sin, cos) = (yaw_rad / 2.0).sin_cos();
    fill_floats(host, body.at(BODY_ROTATION), [0.0, 0.0, sin, cos])?;
    host.fill(body.at(BODY_ASKED), VECTOR, floats([0.0; 4]))?;
    host.fill(body.at(BODY_ASKED_ON), BYTE, Value::Bits(0))?;
    host.fill(body.at(BODY_ADDED), VECTOR, floats([0.0; 4]))?;
    host.fill(alc.at(CLIP_ON), BYTE, Value::Bits(0))?;
    host.fill(alc.at(CLIP_SCALE), VECTOR, floats([1.0; 4]))?;
    host.fill(alc.at(CLIP_TURN_SHARE), DWORD, Value::of_float(1.0))?;
    host.fill(alc.at(CLIP_LAYER), DWORD, Value::Bits(0))
}

/// Reads what the script asked of the body in a record of `frame_s` seconds and brakes the kept
/// velocity, as `FUN_14484d4c0` does before it adds it.
///
/// # Errors
///
/// Returns [`MachineError`] when a field cannot be read or filled.
pub(super) fn take_motion(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    frame_s: f32,
) -> Result<ScriptMotion, MachineError> {
    let PlayerObjects { alc, body, .. } = *objects;
    let [_, _, sin, cos] = read_floats(machine, body.at(BODY_ROTATION))?;
    let asked = is_on(machine, body.at(BODY_ASKED_ON))?;
    let asked_mps = read_floats(machine, body.at(BODY_ASKED))?;
    let added = read_floats(machine, body.at(BODY_ADDED))?;
    let kept = braked(
        read_floats(machine, alc.at(KEPT))?,
        read_floats(machine, alc.at(KEPT_BRAKE))?,
        frame_s,
    );
    let [x, y, z] = kept;
    fill_floats(&mut machine.host, alc.at(KEPT), [x, y, z, 0.0])?;
    let clip = if is_on(machine, alc.at(CLIP_ON))? {
        let [right, forward, up, _] = read_floats(machine, alc.at(CLIP_SCALE))?;
        Some(ClipScale {
            scale: [right, forward, up],
            turn_share: machine.read(alc.at(CLIP_TURN_SHARE), DWORD)?.float()?,
            layer: low_dword(machine.read(alc.at(CLIP_LAYER), DWORD)?)?,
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
        asked_mps: asked.then_some([asked_mps[0], asked_mps[1], asked_mps[2]]),
        added_mps: [added[0] + x, added[1] + y, added[2] + z],
        clip,
        gravity,
    })
}

/// The answer to the entry [`TURN_TIME`]; `None` for any other function.
pub(super) fn answer(function: u64) -> Option<Result<Returned, MachineError>> {
    (function == TURN_TIME).then(|| Ok(Returned::integer(Value::Bits(0))))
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

fn is_on(machine: &mut Machine<'_, PlayerHost>, at: Address) -> Result<bool, MachineError> {
    Ok(machine.read(at, BYTE)?.bits()? != 0)
}

fn fill_floats(host: &mut PlayerHost, at: Address, values: [f32; 4]) -> Result<(), MachineError> {
    for (value, number) in values.into_iter().zip(0..) {
        host.fill(at.at(number * FLOAT_BYTES), DWORD, Value::of_float(value))?;
    }
    Ok(())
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
}
