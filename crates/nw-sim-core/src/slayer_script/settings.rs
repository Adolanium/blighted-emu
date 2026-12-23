// SPDX-License-Identifier: AGPL-3.0-or-later
//! The client's settings the script reads. Each is an object in the program's data: its table,
//! whether it was read, its value and its name. The code asks for one that was not read yet by
//! its table's entry `0x8`, which takes the value of its name from the server's remote config,
//! or else the client's own default.
//!
//! **Observed** (build 25810808): the static initializers name each object (`FUN_1400b0d60` for
//! the first), and `FUN_14616d7b0` gives the defaults ([`nw_content::gameplay_config`]).

use super::MachineError;
use super::machine::{Arguments, Machine, Returned, Target};
use super::player::PlayerHost;
use super::value::{BYTE, Code, DWORD, Region, Value};

/// Reads a switch (`0x1407cf3b0`) and a number (`0x140fa4570`): (setting).
pub(super) const READ_SWITCH: u64 = 0x1_407c_f3b0;
pub(super) const READ_NUMBER: u64 = 0x1_40fa_4570;
/// Whether the setting was read, and its value.
const IS_READ: i64 = 0x8;
const VALUE: i64 = 0xc;

/// The switches: the angle at which a locked camera lets its target go (`FUN_1424889f0`),
/// weapons without ammo and a text rule (`FUN_145c6fb60`).
const SWITCHES: [(i64, &str); 6] = [
    (
        0x1_49e9_54b0,
        "javelin.enable-camera-lock-break-angle-enabled-pvp",
    ),
    (
        0x1_49e9_5568,
        "javelin.enable-camera-lock-break-angle-enabled-pve",
    ),
    (
        0x1_49e9_5620,
        "javelin.enable-camera-lock-break-angle-enabled-all-states",
    ),
    (
        0x1_49e9_56d8,
        "javelin.enable-camera-lock-break-angle-camera-facing",
    ),
    (0x1_49f6_fcd0, "javelin.enable-ammoless-weapons"),
    (0x1_49f3_3358, "javelin.debug-plural-gender-localization"),
];
/// A ride follows the road (`FUN_14489fb70`). The client's default is on, but the server has no
/// road part of the mount (`FUN_1438e8490`), so it is off here.
const ROAD_FOLLOWING: i64 = 0x1_49f2_5f68;
/// The numbers: the same angle, the turn to a locked target (`FUN_14488d240`), the speed of a
/// ride (`FUN_144890640`, `FUN_14488f510`), its change of pace beside a road (`FUN_145c50570`)
/// and the push of a jump pad (`0x1448a71c0`).
const NUMBERS: [(i64, &str); 12] = [
    (
        0x1_49e9_5790,
        "javelin.enable-camera-lock-break-angle-offset",
    ),
    (
        0x1_49e9_5848,
        "javelin.enable-camera-lock-break-angle-deg-pvp",
    ),
    (
        0x1_49e9_5900,
        "javelin.enable-camera-lock-break-angle-deg-pve",
    ),
    (
        0x1_49e9_59b8,
        "javelin.enable-camera-lock-break-angle-grace-time-in-seconds",
    ),
    (
        0x1_49f2_59a8,
        "javelin.camera-lock-target-facing-speed-scale-pvp",
    ),
    (
        0x1_49f2_5a60,
        "javelin.camera-lock-target-facing-speed-scale-pve",
    ),
    (0x1_49f2_5b18, "javelin.mount-override-max-speed"),
    (0x1_49f2_5bd0, "javelin.mount-speed-max-speed-scale"),
    (0x1_49f2_5c88, "javelin.mount-force-walk-area-speed-bonus"),
    (
        0x1_49f3_3f60,
        "javelin.mount-remain-onroad-when-offroad-seconds",
    ),
    (
        0x1_49f3_4018,
        "javelin.mount-lerp-to-offroad-from-onroad-seconds",
    ),
    (0x1_49f2_60d8, JUMP_PAD_SCALAR),
];
/// The number that takes the place of a jump pad effect's own scalar when it is not 0.
pub(super) const JUMP_PAD_SCALAR: &str = "javelin.jumppad-scalar-override";

/// The answer to a read of a setting; `None` for any other call.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(function @ (READ_SWITCH | READ_NUMBER))) = target else {
        return None;
    };
    Some(read(machine, function, arguments.integers[0]))
}

fn read(
    machine: &mut Machine<'_, PlayerHost>,
    function: u64,
    setting: Value,
) -> Result<Returned, MachineError> {
    let setting = setting.address()?;
    let unknown = || MachineError::NoSetting(setting.offset);
    if setting.region != Region::Program {
        return Err(unknown());
    }
    let name_in = |settings: &[(i64, &'static str)]| {
        let named = settings.iter().find(|(at, _)| *at == setting.offset);
        named.map(|(_, name)| *name).ok_or_else(unknown)
    };
    let (size, value) = if function == READ_NUMBER {
        let number = machine.host.number_setting(name_in(&NUMBERS)?)?;
        (DWORD, Value::of_float(number))
    } else {
        let on = setting.offset != ROAD_FOLLOWING && machine.host.switch(name_in(&SWITCHES)?)?;
        (BYTE, Value::Bits(u128::from(on)))
    };
    machine.write(setting.at(VALUE), size, value)?;
    machine.write(setting.at(IS_READ), BYTE, Value::Bits(1))?;
    Ok(Returned::integer(Value::Bits(0)))
}
