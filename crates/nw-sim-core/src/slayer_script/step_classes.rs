// SPDX-License-Identifier: AGPL-3.0-or-later
//! The class system's answers to the script template: the first instance the template makes asks
//! the client's class system for every class of a timed step (`FUN_1460858a0`, the client's own
//! name for it is `GetSequenceEventClasses`) and keeps each by its type id. A sequence makes its
//! steps from that map (`FUN_146085050`): with no class in it, a sequence has no step.
//!
//! **Observed** (build 25810808, C text of the named functions).

use super::MachineError;
use super::components::flag;
use super::machine::{Arguments, Host, Machine, Returned, Target};
use super::value::{Code, QWORD, Value};

/// Gives the class system to its first argument, 0 with none (`FUN_140295830`: asks the
/// application by its second argument).
pub(super) const CLASS_SYSTEM: u64 = 0x1_4029_5830;
/// Calls a callback for each class of a kind (`FUN_1413f8d20`): (class system, callback, the
/// kind's type id twice). The callback is its table's address and what it keeps; the table's
/// second entry runs it on (what it keeps, class, type id).
pub(super) const EACH_CLASS: u64 = 0x1_413f_8d20;
const CALLBACK_KEEPS: i64 = 0x8;
const CALLBACK_RUN: i64 = 0x8;
/// The fields of a class: its type id and its factory.
const CLASS_TYPE_ID: i64 = 0x10;
const CLASS_FACTORY: i64 = 0x30;
/// The entries of a factory's table: the maker of an object and its destroyer, the same for
/// each step class: (factory, object), runs the object's own destructor.
const FACTORY_MAKE: i64 = 0x8;
const FACTORY_DESTROY: i64 = 0x10;
const DESTROYER: u64 = 0x1_4029_4810;
/// The bytes of one half of a type id.
const HALF_ID: i64 = 0x8;

/// The answer to a call of the class system; `None` for any other call.
pub(super) fn answer<H: Host>(
    machine: &mut Machine<'_, H>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    match target {
        Target::Code(Code::Function(CLASS_SYSTEM)) => Some(class_system(machine, arguments)),
        Target::Code(Code::Function(EACH_CLASS)) => Some(each_class(machine, arguments)),
        _ => None,
    }
}

fn class_system<H: Host>(
    machine: &mut Machine<'_, H>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let out = arguments.integers[0];
    let system = machine.allocate();
    machine.write(out.memory()?, QWORD, Value::Address(system))?;
    Ok(Returned::integer(out))
}

fn each_class<H: Host>(
    machine: &mut Machine<'_, H>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let callback = arguments.integers[1].address()?;
    let table = machine.read(callback, QWORD)?.address()?;
    let script = machine.script();
    for step in &script.step_classes {
        let type_id = machine
            .run(step.type_id, &Arguments::integers(&[]))?
            .integer
            .address()?;
        let methods = machine.allocate();
        for (slot, method) in [(FACTORY_MAKE, step.maker), (FACTORY_DESTROY, DESTROYER)] {
            let method = Value::Code(Code::Function(method));
            machine.write(methods.at(slot), QWORD, method)?;
        }
        let factory = machine.allocate();
        machine.write(factory, QWORD, Value::Address(methods))?;
        let class = machine.allocate();
        for half in [0, HALF_ID] {
            let id = machine.read(type_id.at(half), QWORD)?;
            machine.write(class.at(CLASS_TYPE_ID + half), QWORD, id)?;
        }
        machine.write(class.at(CLASS_FACTORY), QWORD, Value::Address(factory))?;
        machine.call(
            Target::Slot {
                table,
                slot: CALLBACK_RUN,
            },
            &Arguments::integers(&[
                Value::Address(callback.at(CALLBACK_KEEPS)),
                Value::Address(class),
                Value::Address(type_id),
            ]),
        )?;
    }
    Ok(flag(true))
}
