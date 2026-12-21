// SPDX-License-Identifier: AGPL-3.0-or-later
//! The server's side of the player script: the host objects the script reaches through its
//! context, filled with the server's values. A host object answers only the fields the server
//! filled or the client's code wrote; any other read is [`MachineError::NoField`], so a value
//! the server does not have stops the run and is never taken as zero.
//!
//! The objects and their fields, as the client lays them out (build 25810808; research
//! repository `notes/findings/2026-12-20-player-slayer-script.md`):
//! - the action list component (ALC): its interface at [`ALC_INTERFACE`], whose table's entries
//!   the client's code runs; the script owner at [`ALC_SCRIPT_OWNER`]; the current input
//!   record at [`ALC_INPUT_RECORD`];
//! - the script context (ctx), with the fields its constructor `FUN_144889e30` sets;
//! - the input record ([`set_input`]), filled from the record the client sent.

use nw_messages::client_input::{Bit8, InputRecord};

use super::MachineError;
use super::machine::{Arguments, Host, Machine, Returned, Target};
use super::memory::{Pieces, Spans};
use super::template::make_instance;
use super::value::{Address, Code, DWORD, ObjectId, QWORD, Region, Value};

/// Where the ALC holds its interface: the table the ALC maker `FUN_14482b130` sets at
/// `+0x98` (`param_1[0x13]`), [`ALC_INTERFACE_TABLE`]. The ctx calls the ALC through it.
const ALC_INTERFACE: i64 = 0x98;
/// The table of the ALC's interface.
const ALC_INTERFACE_TABLE: i64 = 0x1_4838_7b70;
/// Where the ALC holds the script owner: the Slayer set-up `FUN_144840e50` passes this field to
/// the script request (`FUN_143155650`), which stores the owner there; the interface's entry
/// `0x190` (`FUN_14483fb40`: interface `+0x1068`, then the owner's `+0x18`) gives the owner's
/// instance.
const ALC_SCRIPT_OWNER: i64 = 0x1100;
/// Where the ALC holds its current input record: the interface's entry `0x70`
/// (`FUN_14483c4a0`: interface `+0xc40`) gives it; the client's facet sets it to its own record
/// (`FUN_14485cc10` through `FUN_144849db0`).
const ALC_INPUT_RECORD: i64 = 0xcd8;

/// The entries of the ALC's interface that ask the engine, which the server answers (the table
/// holds none of them):
/// - `0x38` (`FUN_14483c990`): writes the ALC's entity id at its second argument and gives that
///   address;
const ALC_ENTITY_ID: u64 = 0x1_4483_c990;
/// - `0x1c0` (`FUN_144841b90`): whether the ALC's entity is the local player (`FUN_14485c4d0`:
///   the player component of the entity is the local client's). The server runs each player's
///   script as that player's own client runs it, so it answers true.
const ALC_LOCAL_PLAYER: u64 = 0x1_4484_1b90;
const TRUE: u128 = 1;

/// The ctx's tables and its ALC, as its constructor `FUN_144889e30` sets them: its table at
/// `+0`, the tables of its parts at `+0x8` and `+0x30`, and the ALC at `+0x58`.
const CTX_TABLE: i64 = 0x1_4839_0380;
const CTX_SECOND_TABLE_AT: i64 = 0x8;
const CTX_SECOND_TABLE: i64 = 0x1_4839_1c30;
const CTX_THIRD_TABLE_AT: i64 = 0x30;
const CTX_THIRD_TABLE: i64 = 0x1_4839_1c40;
const CTX_ALC: i64 = 0x58;
/// The ctx's fields the constructor sets to 0 before any other: `param_1[2..=5]` and
/// `param_1[7..=10]`.
const CTX_CLEARED: [i64; 8] = [0x10, 0x18, 0x20, 0x28, 0x38, 0x40, 0x48, 0x50];
/// The ctx's fields the constructor sets to `0xffffffff` (`param_1[0x34]`, `param_1[0x38]`).
const CTX_NONE: [i64; 2] = [0x1a0, 0x1c0];
const NONE_INDEX: u128 = 0xffff_ffff;
/// The ctx's byte the constructor clears (`*(char *)(param_1 + 0x39)`), and its two qwords
/// after it (`+0x1cc`, `+0x1d4`).
const CTX_CLEARED_BYTE: i64 = 0x1c8;
const CTX_CLEARED_AFTER_BYTE: [i64; 2] = [0x1cc, 0x1d4];
const BYTE: u32 = 1;

/// The input record's fields the ctx reads, where the client's record writer
/// `FUN_142a26320` takes them from:
/// - the flags (mask bit 0, a qword);
const RECORD_FLAGS: i64 = 0x0;
/// - the control byte (mask bit 1);
const RECORD_CONTROL: i64 = 0x8;
/// - the input words: a vector of 32-bit words (start `+0x30`, end `+0x38`), which the slots
///   writer `FUN_142a29250` writes two to a wide integer (the first in the low half) and
///   `FUN_142a23f30` tests (bit `n % 32` of word `n / 32`);
const RECORD_WORDS_START: i64 = 0x30;
const RECORD_WORDS_END: i64 = 0x38;
const WORD_BYTES: i64 = 4;
const WORD_BITS: u32 = u32::BITS;
/// - the interaction kinds (mask bit 8: bytes `+0x30` and `+0x31` of the interaction object at
///   `+0x140`, [`nw_messages::client_input::Bit8::kinds`]); the record's constructor
///   `FUN_142a1e3a0` builds that object with `FUN_142a1f1b0`, which sets both to 0, the value
///   of an empty body;
const RECORD_KINDS: i64 = 0x170;
const NO_KINDS: [u8; 2] = [0, 0];
/// - the emote id (row 15, a `u32`).
const RECORD_EMOTE: i64 = 0x474;

/// A host object: the bytes the server filled or the client's code wrote, and where they are.
#[derive(Debug, Default)]
struct Object {
    bytes: Pieces,
    filled: Spans,
}

/// The server's objects of one player script.
#[derive(Debug, Default)]
pub struct PlayerHost {
    objects: Vec<Object>,
    entity: u64,
}

impl PlayerHost {
    /// The host of the script of the player whose entity id is `entity`.
    #[must_use]
    pub fn new(entity: u64) -> Self {
        Self {
            objects: Vec::new(),
            entity,
        }
    }

    /// A new object with no field.
    pub fn object(&mut self) -> Address {
        let id = ObjectId::try_from(self.objects.len()).unwrap_or(ObjectId::MAX);
        self.objects.push(Object::default());
        Address {
            region: Region::Object(id),
            offset: 0,
        }
    }

    /// Fills `size` bytes at `at`, an address of a host object, with `value`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when `at` is no host object's.
    pub fn fill(&mut self, at: Address, size: u32, value: Value) -> Result<(), MachineError> {
        let Region::Object(id) = at.region else {
            return Err(MachineError::NotAddress(Value::Address(at)));
        };
        let object = self.object_mut(id, at.offset)?;
        object.bytes.write(at.offset, size, value)?;
        object.filled.add(at.offset, size);
        Ok(())
    }

    fn object_mut(&mut self, id: ObjectId, offset: i64) -> Result<&mut Object, MachineError> {
        self.objects
            .get_mut(id as usize)
            .ok_or(MachineError::NoField { object: id, offset })
    }
}

impl Host for PlayerHost {
    fn read(
        machine: &mut Machine<'_, Self>,
        object: ObjectId,
        offset: i64,
        size: u32,
    ) -> Result<Value, MachineError> {
        let held = machine.host.object_mut(object, offset)?;
        if !held.filled.holds(offset, size) {
            return Err(MachineError::NoField { object, offset });
        }
        held.bytes.read(offset, size)
    }

    fn write(
        machine: &mut Machine<'_, Self>,
        object: ObjectId,
        offset: i64,
        size: u32,
        value: Value,
    ) -> Result<(), MachineError> {
        machine.host.fill(
            Address {
                region: Region::Object(object),
                offset,
            },
            size,
            value,
        )
    }

    fn call(
        machine: &mut Machine<'_, Self>,
        target: Target,
        arguments: &Arguments,
    ) -> Result<Returned, MachineError> {
        match target {
            Target::Code(Code::Function(ALC_ENTITY_ID)) => {
                let [_, out, ..] = arguments.integers;
                let entity = Value::Bits(u128::from(machine.host.entity));
                machine.write(out.memory()?, QWORD, entity)?;
                Ok(Returned::integer(out))
            }
            Target::Code(Code::Function(ALC_LOCAL_PLAYER)) => {
                Ok(Returned::integer(Value::Bits(TRUE)))
            }
            target => Err(MachineError::NoCall(target)),
        }
    }
}

/// The objects of a player's script: its ALC, its ctx, its input record and its script
/// instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerObjects {
    /// The ALC.
    pub alc: Address,
    /// The ctx.
    pub ctx: Address,
    /// The current input record.
    pub record: Address,
    /// The script instance.
    pub instance: Address,
}

/// Makes a player's objects on `machine`, whose template the client's code built
/// ([`super::build_template`]): the ALC, the ctx its constructor sets up, the input record of
/// no input ([`set_input`] fills it) and the script instance the Slayer
/// system makes for the ctx ([`make_instance`]), which the ALC holds as its script owner's.
///
/// # Errors
///
/// Returns [`MachineError`] when the client's code fails.
pub fn make_player(machine: &mut Machine<'_, PlayerHost>) -> Result<PlayerObjects, MachineError> {
    let alc = machine.host.object();
    let record = machine.host.object();
    let ctx = machine.host.object();
    let host = &mut machine.host;
    host.fill(alc.at(ALC_INTERFACE), QWORD, program(ALC_INTERFACE_TABLE))?;
    host.fill(alc.at(ALC_INPUT_RECORD), QWORD, Value::Address(record))?;
    host.fill(ctx, QWORD, program(CTX_TABLE))?;
    host.fill(
        ctx.at(CTX_SECOND_TABLE_AT),
        QWORD,
        program(CTX_SECOND_TABLE),
    )?;
    host.fill(ctx.at(CTX_THIRD_TABLE_AT), QWORD, program(CTX_THIRD_TABLE))?;
    host.fill(ctx.at(CTX_ALC), QWORD, Value::Address(alc))?;
    for offset in CTX_CLEARED.into_iter().chain(CTX_CLEARED_AFTER_BYTE) {
        host.fill(ctx.at(offset), QWORD, Value::Bits(0))?;
    }
    for offset in CTX_NONE {
        host.fill(ctx.at(offset), QWORD, Value::Bits(NONE_INDEX))?;
    }
    host.fill(ctx.at(CTX_CLEARED_BYTE), BYTE, Value::Bits(0))?;
    let instance = make_instance(machine, ctx)?;
    let owner = machine.read(instance.at(super::template::INSTANCE_OWNER), QWORD)?;
    machine.host.fill(alc.at(ALC_SCRIPT_OWNER), QWORD, owner)?;
    let objects = PlayerObjects {
        alc,
        ctx,
        record,
        instance,
    };
    set_input(machine, &objects, &InputRecord::default())?;
    Ok(objects)
}

/// Fills the input record of `objects` with `record`, a record of the client's input whose
/// left-out fields are filled ([`nw_messages::client_input::ClientInputMsg::filled_records`]).
/// A field that is still `None` holds the value of the cleared record the client compares its
/// first record with (the copy rule): 0 for the flags, the control byte and the emote id, and
/// an empty interaction (Observed: 118 first records that left bit 8 out held it empty in a
/// later input).
///
/// # Errors
///
/// Returns [`MachineError`] when an address is no host object's, or
/// [`MachineError::NoField`] for an interaction body too short to hold its kinds.
pub fn set_input(
    machine: &mut Machine<'_, PlayerHost>,
    objects: &PlayerObjects,
    record: &InputRecord,
) -> Result<(), MachineError> {
    let words: Vec<u32> = record
        .slots
        .values
        .iter()
        .flat_map(|value| [*value as u32, (*value >> WORD_BITS) as u32])
        .take(usize::from(record.slots.count))
        .collect();
    let host = &mut machine.host;
    let start = host.object();
    for (number, word) in (0..).zip(&words) {
        host.fill(
            start.at(number * WORD_BYTES),
            DWORD,
            Value::Bits(u128::from(*word)),
        )?;
    }
    let end = start.at(i64::from(record.slots.count) * WORD_BYTES);
    let at = objects.record;
    let kinds = match &record.bit_8 {
        None | Some(Bit8::Empty) => NO_KINDS,
        Some(body) => body.kinds().ok_or(MachineError::NoField {
            object: object_id(at),
            offset: RECORD_KINDS,
        })?,
    };
    host.fill(
        at.at(RECORD_FLAGS),
        QWORD,
        Value::Bits(u128::from(record.bit_0.unwrap_or_default())),
    )?;
    host.fill(
        at.at(RECORD_CONTROL),
        BYTE,
        Value::Bits(u128::from(record.bit_1.unwrap_or_default())),
    )?;
    host.fill(at.at(RECORD_WORDS_START), QWORD, Value::Address(start))?;
    host.fill(at.at(RECORD_WORDS_END), QWORD, Value::Address(end))?;
    for (offset, kind) in (RECORD_KINDS..).zip(kinds) {
        host.fill(at.at(offset), BYTE, Value::Bits(u128::from(kind)))?;
    }
    host.fill(
        at.at(RECORD_EMOTE),
        DWORD,
        Value::Bits(u128::from(record.row_15.unwrap_or_default())),
    )
}

fn object_id(address: Address) -> ObjectId {
    match address.region {
        Region::Object(id) => id,
        _ => ObjectId::MAX,
    }
}

fn program(address: i64) -> Value {
    Value::Address(Address {
        region: Region::Program,
        offset: address,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A player's entity id.
    const PLAYER_ENTITY: u64 = 7;

    #[test]
    fn an_object_answers_only_what_was_filled_or_written() {
        const FIELD: i64 = 0x40;
        let script = nw_content::player_script::PlayerScript::default();
        let mut machine = Machine::new(&script, PlayerHost::new(PLAYER_ENTITY)).unwrap();
        let object = machine.host.object();
        let id = object_id(object);
        assert_eq!(
            machine.read(object.at(FIELD), QWORD),
            Err(MachineError::NoField {
                object: id,
                offset: FIELD
            })
        );
        machine
            .host
            .fill(object.at(FIELD), DWORD, Value::Bits(7))
            .unwrap();
        assert_eq!(machine.read(object.at(FIELD), DWORD), Ok(Value::Bits(7)));
        assert!(
            machine.read(object.at(FIELD), QWORD).is_err(),
            "half of it was never filled"
        );
        machine
            .write(object.at(FIELD + i64::from(DWORD)), DWORD, Value::Bits(1))
            .unwrap();
        assert_eq!(
            machine.read(object.at(FIELD), QWORD),
            Ok(Value::Bits(1 << WORD_BITS | 7))
        );
    }
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use nw_content::layout::repo_layout;
    use nw_content::player_script::PlayerScript;
    use nw_messages::client_keys::ATTACK_PRESS_INPUT;

    use super::*;
    use crate::slayer_script::build_template;

    /// The ctx's slot that tests an input of the current input record (`FUN_144898c50`).
    const INPUT_ON: i64 = 0x770;
    /// The ctx's slots that read the control byte and the interaction kinds of the current input
    /// record (findings section 6); the second takes the kind by address (`FUN_14489f2d0`).
    const CAN_SPRINT: i64 = 0x1188;
    const INTERACTION_KIND_IS: i64 = 0x1468;
    /// The ctx's slot that gives the emote id to the emote controller (`FUN_14489c7d0`), and the
    /// ctx field of the emote controller it reads first.
    const EMOTE_ENABLED: i64 = 0x12e8;
    const CTX_EMOTE_CONTROLLER: i64 = 0xf0;
    /// Bit 0 of the control byte: can sprint.
    const SPRINT_CONTROL: u8 = 1;
    const EMOTE: u32 = 0x1234_5678;
    const ON: u128 = 1;
    const OFF: u128 = 0;
    /// A player's entity id.
    const PLAYER_ENTITY: u64 = 0x5489_ec38_c63e_125b;
    /// The slots of a client record.
    const SLOTS: u8 = 19;

    fn ctx_slot(
        machine: &mut Machine<'_, PlayerHost>,
        objects: &PlayerObjects,
        slot: i64,
        arguments: &[Value],
    ) -> Value {
        let mut given = vec![Value::Address(objects.ctx)];
        given.extend(arguments);
        let table = machine.read(objects.ctx, QWORD).unwrap().address().unwrap();
        machine
            .call(Target::Slot { table, slot }, &Arguments::integers(&given))
            .unwrap()
            .integer
    }

    fn low_byte(value: Value) -> u128 {
        match value {
            Value::Bits(bits) => bits & 0xff,
            other => panic!("{other:?} is not bits"),
        }
    }

    /// The client's code reads the server's input record as it reads its own: the input words,
    /// the control byte, the emote id and the interaction kinds.
    #[test]
    fn the_ctx_reads_the_input_record_the_server_fills() {
        let script = PlayerScript::load(&repo_layout()).unwrap();
        let mut machine = Machine::new(&script, PlayerHost::new(PLAYER_ENTITY)).unwrap();
        build_template(&mut machine).unwrap();
        let objects = make_player(&mut machine).unwrap();
        let input = u128::from(ATTACK_PRESS_INPUT);
        let next = input + 1;
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                INPUT_ON,
                &[Value::Bits(input)]
            )),
            OFF,
            "no input"
        );

        let mut record = InputRecord::default();
        record.slots.count = SLOTS;
        record.slots.values = vec![0; usize::from(SLOTS).div_ceil(2)];
        record.slots.set_input(ATTACK_PRESS_INPUT);
        record.bit_1 = Some(SPRINT_CONTROL);
        record.row_15 = Some(EMOTE);
        record.bit_8 =
            Some(Bit8::gather([0; nw_messages::RAW_ID_LEN], 1, 2, 3).expect("a gather body"));
        set_input(&mut machine, &objects, &record).unwrap();
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                INPUT_ON,
                &[Value::Bits(input)]
            )),
            ON
        );
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                INPUT_ON,
                &[Value::Bits(next)]
            )),
            OFF
        );
        assert_eq!(
            low_byte(ctx_slot(&mut machine, &objects, CAN_SPRINT, &[])),
            ON
        );
        assert_eq!(
            machine.read(objects.record.at(RECORD_EMOTE), DWORD),
            Ok(Value::Bits(u128::from(EMOTE)))
        );
        let table = machine.read(objects.ctx, QWORD).unwrap().address().unwrap();
        let emote = machine.call(
            Target::Slot {
                table,
                slot: EMOTE_ENABLED,
            },
            &Arguments::integers(&[Value::Address(objects.ctx)]),
        );
        assert!(
            matches!(
                emote,
                Err(MachineError::In { ref source, .. }) if **source == MachineError::NoField {
                    object: object_id(objects.ctx),
                    offset: CTX_EMOTE_CONTROLLER,
                }
            ),
            "the emote test needs the emote controller, which the server does not give yet: \
             {emote:?}"
        );
        let kind = machine.host.object();
        machine
            .host
            .fill(
                kind,
                BYTE,
                Value::Bits(u128::from(nw_messages::client_input::GATHER_KIND)),
            )
            .unwrap();
        assert_eq!(
            low_byte(ctx_slot(
                &mut machine,
                &objects,
                INTERACTION_KIND_IS,
                &[Value::Address(kind)]
            )),
            ON
        );
    }
}
