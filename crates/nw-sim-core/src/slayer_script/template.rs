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
use super::player::CTX_TABLE;
use super::value::{Address, DWORD, QWORD, Region, Value};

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

/// Makes a script instance of the template (`FUN_1460858a0`, the last call of the module's
/// entry 6): (template, owner); allocates the instance from `SlayerScriptAllocator`, runs its
/// constructor (`FUN_14607f860`: table `0x1484bb6d8`, the template at `+0x8`, the owner at
/// `+0x10`, the owner's ctx at `+0x18`) and its set-up (`FUN_146089100`). Entry 6 first
/// compares the version of the ctx's functions (its table's slot `0x30`) with its own
/// (`FUN_14214f740`); the ctx table `0x148390380` has that same function at slot `0x30`.
const INSTANCE_MAKER: u64 = 0x1_4608_58a0;
/// The module's script name CRC.
const MODULE_NAME: i64 = 0x10;

/// The Slayer system makes an instance for a script request (`FUN_146129de0`, the handler
/// of the request the action list component's Slayer set-up `FUN_144840e50` sends with its
/// new ctx through `FUN_143155650`): it allocates a list node, runs the owner's constructor
/// (`FUN_146126dd0`) at [`OWNER_IN_NODE`] of it, sets the owner's script name and ctx, and
/// keeps the instance the module makes at [`OWNER_INSTANCE`]. The component keeps the owner;
/// its slot `0x190` answers the owner's instance.
const OWNER_CONSTRUCTOR: u64 = 0x1_4612_6dd0;
const OWNER_IN_NODE: i64 = 0x10;
const OWNER_NAME: i64 = 0x8;
const OWNER_INSTANCE: i64 = 0x18;
const OWNER_CTX: i64 = 0x20;
/// The owner's animations ([`super::animations`]): the instance's set-up takes the times of its
/// sequences from them (`FUN_1460895e0`), and none for 0.
const OWNER_ANIMATIONS: i64 = 0x28;
/// Makes the times of the template's sequences and of their clips, or finds them made
/// (`FUN_146082de0`): (template, animations, 0). It keeps them in the template by the id of the
/// animation set.
const SEQUENCE_TIMES: u64 = 0x1_4608_2de0;
/// Where the instance holds its owner.
pub(super) const INSTANCE_OWNER: i64 = 0x10;

/// The slots of the ctx's table that ask where the script runs and for whom, and what they answer
/// on the server for a player. The client's table has the client's answers: `0x318` is a plain
/// "no" (`0x140294ab0`) and `0x320` a plain "yes" (`0x14029fa20`). Reactions start only behind
/// `0x318` (`FUN_1421adc10`, `FUN_142400bf0`, `FUN_14240b350`, `FUN_1423ff400`), and nearly
/// every user of `0x320` asks "not `0x320`, or the local player" (Inferred: is this the server,
/// is this a client). `0x820` (`FUN_144841c40`: the component has the object at its `+0xe68`)
/// and `0x838` (`FUN_144841ca0`: a byte of that object is 2) have one user, `FUN_14248e590`,
/// which writes the script's own inputs (`PlayerActionMapDisabled`, the virtual ones) into the
/// input record from what the client's screen shows. The server has no screen, and a player's
/// records come with these inputs, so it must leave: the first holds and the second does not
/// (Inferred). `0xa58` asks for the road under the player, which the server's own map answers
/// ([`super::components::ON_ROAD`]), and `0x858` for its combat status, which the sim keeps
/// ([`super::components::COMBAT_STATUS`]), and `0x1538` for its war ([`super::buses::IN_WAR`]).
/// `0xb40` sends a named message to the spells the player placed; the client's own
/// (`0x140294a00`) is empty, as the server sends it. `0xac0` and `0xac8` are as empty there: the
/// state of a downed player (`FUN_1423ec4b0`) calls the first for a player who gives up and the
/// second for one in water ([`super::extras::GIVE_UP`], [`super::extras::DIE`]).
const SERVER_ANSWERS: [(i64, u64); 10] = [
    (0x318, YES),
    (0x320, NO),
    (0x820, YES),
    (0x838, NO),
    (0xa58, super::components::ON_ROAD),
    (0x858, super::components::COMBAT_STATUS),
    (0x1538, super::buses::IN_WAR),
    (0xb40, super::extras::TELL_SPELLS),
    (0xac0, super::extras::GIVE_UP),
    (0xac8, super::extras::DIE),
];
/// The client's functions that only answer yes and no.
const YES: u64 = 0x1_4029_fa20;
const NO: u64 = 0x1_4029_4ab0;

/// Where the client finds its `CameraShakeDataManager` (`DAT_14a32ab18`, a pointer to the
/// manager's own pointer), and the mark that it was looked up (`DAT_14a32ab20`: below 0 once it
/// was, the lowest number for the first look). A push (ctx `0xec0`, `FUN_1448a17d0`) starts the
/// hit's camera shake with its table's slot `0x18`; the server's manager only answers there.
const CAMERA_SHAKES: i64 = 0x1_4a32_ab18;
const CAMERA_SHAKES_FOUND: i64 = 0x1_4a32_ab20;
const FOUND: u128 = 0x8000_0000;
const SHAKE_STARTS: i64 = 0x18;

/// Builds the template with the client's code on `machine`, gives the ctx's table the server's
/// answers ([`SERVER_ANSWERS`]) and the client's camera shakes no effect ([`CAMERA_SHAKES`]);
/// gives the template's address.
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
    let ctx_table = Address {
        region: Region::Program,
        offset: CTX_TABLE,
    };
    for (slot, answer) in SERVER_ANSWERS {
        machine.write(ctx_table.at(slot), QWORD, Value::Bits(u128::from(answer)))?;
    }
    make_camera_shakes(machine)?;
    machine.read(module.at(MODULE_TEMPLATE), QWORD)?.address()
}

/// Puts a camera shake manager that does nothing at [`CAMERA_SHAKES`].
fn make_camera_shakes<H: Host>(machine: &mut Machine<'_, H>) -> Result<(), MachineError> {
    let program = |offset| Address {
        region: Region::Program,
        offset,
    };
    let [held, manager, table] = std::array::from_fn(|_| machine.allocate());
    machine.write(table.at(SHAKE_STARTS), QWORD, Value::Bits(u128::from(YES)))?;
    machine.write(manager, QWORD, Value::Address(table))?;
    machine.write(held, QWORD, Value::Address(manager))?;
    machine.write(program(CAMERA_SHAKES), QWORD, Value::Address(held))?;
    machine.write(program(CAMERA_SHAKES_FOUND), DWORD, Value::Bits(FOUND))
}

/// Makes the times of the template's sequences of `animations` ([`super::animations`]), so that
/// every instance finds them made.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code, a built-in it calls or the host fails.
pub(super) fn make_sequence_times<H: Host>(
    machine: &mut Machine<'_, H>,
    template: Address,
    animations: Address,
) -> Result<(), MachineError> {
    let arguments = [
        Value::Address(template),
        Value::Address(animations),
        Value::Bits(0),
    ];
    machine.run(SEQUENCE_TIMES, &Arguments::integers(&arguments))?;
    Ok(())
}

/// Makes the script instance for `ctx` the way the Slayer system makes it for the action list
/// component, with the client's code on `machine` and the template the module holds
/// ([`build_template`]); `animations` are the owner's (0 for none). Gives the instance's
/// address.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code, a built-in it calls or the host fails.
pub fn make_instance<H: Host>(
    machine: &mut Machine<'_, H>,
    ctx: Address,
    animations: Value,
) -> Result<Address, MachineError> {
    let module = Address {
        region: Region::Program,
        offset: MODULE,
    };
    let template = machine.read(module.at(MODULE_TEMPLATE), QWORD)?;
    let name = machine.read(module.at(MODULE_NAME), DWORD)?;
    instance_of(machine, template, name, ctx, animations)
}

/// Makes the instance of `template` for `ctx`, with an owner of the script name `name` and
/// `animations` ([`make_instance`]).
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code, a built-in it calls or the host fails.
pub(super) fn instance_of<H: Host>(
    machine: &mut Machine<'_, H>,
    template: Value,
    name: Value,
    ctx: Address,
    animations: Value,
) -> Result<Address, MachineError> {
    let owner = machine.allocate().at(OWNER_IN_NODE);
    machine.run(
        OWNER_CONSTRUCTOR,
        &Arguments::integers(&[Value::Address(owner)]),
    )?;
    machine.write(owner.at(OWNER_NAME), DWORD, name)?;
    machine.write(owner.at(OWNER_CTX), QWORD, Value::Address(ctx))?;
    machine.write(owner.at(OWNER_ANIMATIONS), QWORD, animations)?;
    let instance = machine
        .run(
            INSTANCE_MAKER,
            &Arguments::integers(&[template, Value::Address(owner)]),
        )?
        .integer;
    machine.write(owner.at(OWNER_INSTANCE), QWORD, instance)?;
    instance.address()
}

#[cfg(all(test, feature = "local-data"))]
mod tests {
    use crate::slayer_script::layers::local_data_tests::script;

    use super::*;
    use crate::slayer_script::{ObjectId, Returned, Target, step_classes};

    /// The template's function table (`0x148052118`), which its constructor sets at its start.
    const TEMPLATE_TABLE: u64 = 0x1_4805_2118;
    /// The instance's table, and its fields: the template, the owner, the ctx, the layers
    /// (`0x2a8` bytes each) and the script's data object (findings section 3.1).
    const RUNTIME_TABLE: u64 = 0x1_484b_b6d8;
    const INSTANCE_TEMPLATE: i64 = 0x8;
    const INSTANCE_CTX: i64 = 0x18;
    const INSTANCE_LAYERS: i64 = 0x190;
    const INSTANCE_LAYER_BYTES: i64 = 0x2a8;
    const INSTANCE_DATA: i64 = 0x1c0;
    /// The data object's table (its constructor `FUN_1419250a0` sets it) and its pointer back
    /// to the instance.
    const DATA_TABLE: u64 = 0x1_4805_9ac0;
    const DATA_INSTANCE: i64 = 0x10;
    /// The template's layers (`0x28` bytes each); the player script has four.
    const TEMPLATE_LAYERS: i64 = 0x20;
    const TEMPLATE_LAYER_BYTES: i64 = 0x28;
    const PLAYER_LAYERS: i64 = 4;
    /// The end pointer after a vector's start pointer.
    const QWORD_OFFSET: i64 = 8;
    /// The host object the test gives as the ctx.
    const CTX: ObjectId = 1;

    #[derive(Clone)]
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
            machine: &mut Machine<'_, Self>,
            target: Target,
            arguments: &Arguments,
        ) -> Result<Returned, MachineError> {
            step_classes::answer(machine, target, arguments)
                .unwrap_or(Err(MachineError::NoCall(target)))
        }
    }

    /// The client's code builds the template with no host: every member's constructor and
    /// set-up runs, and the template holds its own table.
    #[test]
    fn the_client_code_builds_the_template() {
        let mut machine = Machine::new(script(), Refuses).unwrap();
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

    /// The client's code makes the instance for a ctx with no host but the class system's
    /// answers: no read or call of the ctx, and the instance holds what findings section 3.1 names.
    #[test]
    fn the_client_code_makes_the_instance() {
        let mut machine = Machine::new(script(), Refuses).unwrap();
        let template = build_template(&mut machine).unwrap();
        let ctx = Address {
            region: Region::Object(CTX),
            offset: 0,
        };
        let instance = make_instance(&mut machine, ctx, Value::Bits(0)).unwrap();
        let mut field = |object: Address, offset: i64| machine.read(object.at(offset), QWORD);
        assert_eq!(field(instance, 0), Ok(program(RUNTIME_TABLE)));
        assert_eq!(
            field(instance, INSTANCE_TEMPLATE),
            Ok(Value::Address(template))
        );
        assert_eq!(field(instance, INSTANCE_CTX), Ok(Value::Address(ctx)));
        let owner = field(instance, INSTANCE_OWNER).unwrap().address().unwrap();
        assert_eq!(field(owner, OWNER_INSTANCE), Ok(Value::Address(instance)));
        let data = field(instance, INSTANCE_DATA).unwrap().address().unwrap();
        assert_eq!(field(data, 0), Ok(program(DATA_TABLE)));
        assert_eq!(field(data, DATA_INSTANCE), Ok(Value::Address(instance)));
        let count = |machine: &mut Machine<'_, Refuses>, object: Address, at: i64, bytes: i64| {
            let start = machine
                .read(object.at(at), QWORD)
                .unwrap()
                .address()
                .unwrap();
            let end = machine
                .read(object.at(at + QWORD_OFFSET), QWORD)
                .unwrap()
                .address()
                .unwrap();
            (end.offset - start.offset) / bytes
        };
        assert_eq!(
            count(
                &mut machine,
                instance,
                INSTANCE_LAYERS,
                INSTANCE_LAYER_BYTES
            ),
            count(
                &mut machine,
                template,
                TEMPLATE_LAYERS,
                TEMPLATE_LAYER_BYTES
            )
        );
        assert_eq!(
            count(
                &mut machine,
                template,
                TEMPLATE_LAYERS,
                TEMPLATE_LAYER_BYTES
            ),
            PLAYER_LAYERS
        );
    }

    fn program(address: u64) -> Value {
        Value::Address(Address {
            region: Region::Program,
            offset: address as i64,
        })
    }
}
