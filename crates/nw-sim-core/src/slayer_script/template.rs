// SPDX-License-Identifier: AGPL-3.0-or-later
//! The script template: the player script object, built by the client's own code. The script
//! module's static initializer makes the module object in the program's data; the module's
//! builder allocates the template, runs its constructor (every member, with its id and table)
//! and its entry 1 (the layers and the script's variables).
//!
//! **Observed** (build 25810808; research repository `notes/design/2026-12-01-server-led-
//! movement-rules.md` section 20, and the code at each address).

use super::MachineError;
use super::machine::{Arguments, Host, Machine};
use super::value::{Address, QWORD, Region, Value};

/// The script module's static initializer (`FUN_1400b0b20`): makes the module object
/// [`MODULE`] (`FUN_14607e4d0`, name CRC `0x98197a65`, "player") and sets its table
/// `0x148050cd0`.
const MODULE_INITIALIZER: u64 = 0x1_400b_0b20;
/// The module object (`DAT_14a3279e0`).
const MODULE: i64 = 0x1_4a32_79e0;
/// Entry 1 of the module's table (`FUN_14180ebb0`): allocates the template, runs its
/// constructor, stores it at [`MODULE_TEMPLATE`] of the module, and runs its entry 1.
const BUILDER: u64 = 0x1_4180_ebb0;
/// Where the builder stores the template in the module object.
const MODULE_TEMPLATE: i64 = 0x20;

/// Builds the template with the client's code on `machine`; gives its address.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code or a built-in it calls fails.
pub fn build_template<H: Host>(machine: &mut Machine<'_, H>) -> Result<Address, MachineError> {
    let module = Address {
        region: Region::Program,
        offset: MODULE,
    };
    machine.run(MODULE_INITIALIZER, &Arguments::integers(&[]))?;
    machine.run(BUILDER, &Arguments::integers(&[Value::Address(module)]))?;
    machine.read(module.at(MODULE_TEMPLATE), QWORD)?.address()
}

#[cfg(all(test, feature = "local-data"))]
mod tests {
    use nw_content::layout::repo_layout;
    use nw_content::player_script::PlayerScript;

    use super::*;
    use crate::slayer_script::{ObjectId, Returned, Target};

    /// The template's function table (`0x148052118`), which its constructor sets at its start.
    const TEMPLATE_TABLE: u64 = 0x1_4805_2118;

    struct Refuses;

    impl Host for Refuses {
        fn read(
            _: &mut Machine<'_, Self>,
            object: ObjectId,
            offset: i64,
            _: u32,
        ) -> Result<Value, MachineError> {
            Err(MachineError::NoField { object, offset })
        }
        fn write(
            _: &mut Machine<'_, Self>,
            object: ObjectId,
            offset: i64,
            _: u32,
            _: Value,
        ) -> Result<(), MachineError> {
            Err(MachineError::NoField { object, offset })
        }
        fn call(
            _: &mut Machine<'_, Self>,
            target: Target,
            _: &Arguments,
        ) -> Result<Returned, MachineError> {
            Err(MachineError::NoCall(target))
        }
    }

    /// The client's code builds the template with no host: every member's constructor and
    /// set-up runs, and the template holds its own table.
    #[test]
    fn the_client_code_builds_the_template() {
        let script = PlayerScript::load(&repo_layout()).unwrap();
        let mut machine = Machine::new(&script, Refuses).unwrap();
        let template = build_template(&mut machine).unwrap();
        assert!(matches!(template.region, Region::Heap(_)));
        assert_eq!(template.offset, 0);
        assert_eq!(
            machine.read(template, QWORD).unwrap(),
            Value::Address(Address {
                region: Region::Program,
                offset: TEMPLATE_TABLE as i64,
            })
        );
    }
}
