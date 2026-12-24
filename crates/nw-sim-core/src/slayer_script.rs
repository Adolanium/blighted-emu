// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's Slayer script, run as the client runs it: the machine runs the client's compiled
//! functions of `combat/player-script.bin` ([`nw_content::player_script`]) on values. With them
//! it builds the script template and makes the script instance and its data object
//! ([`build_template`], [`make_instance`]); it runs a few library functions itself
//! ([`Library`]) and asks the [`Host`] for the context and the other objects of the server.
//!
//! Facts: research repository `notes/findings/2026-12-20-player-slayer-script.md` (the script,
//! its context and data). The table's one reader is `content-tool player-script`.

mod abilities;
mod animations;
pub mod buses;
pub mod components;
mod extras;
pub mod facets;
mod hands;
pub mod homing;
pub mod items;
pub mod layers;
pub mod levels;
mod library;
mod machine;
mod memory;
pub mod motion;
pub mod mounts;
mod plan;
mod player;
pub mod runner;
mod settings;
pub mod spells;
mod step_classes;
pub mod steps;
mod template;
mod value;

pub use library::{Environment, Library};
pub use machine::{Arguments, Cover, Host, Machine, Returned, Target};
pub use memory::Pieces;
pub use player::{
    CONTROL_FREE, CollisionIgnores, HOST_FUNCTIONS, HOST_RUNS, HandMaps, HeldStatusEffect,
    PlayerBody, PlayerGear, PlayerHost, PlayerObjects, StatusEffectEnd, WornItem,
    collision_ignores, hand_maps, make_player, marker, set_body, set_gear, set_input, tag,
};
pub use template::{build_template, make_instance};
pub use value::{Address, Code, Flags, Instruction, ObjectId, Region, Value};

/// A run of the script that cannot go on.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum MachineError {
    /// The table names an instruction the machine does not run.
    #[error("the table names instruction {0}, which the machine does not run")]
    Instruction(String),
    /// A value that should be bits is not.
    #[error("{0:?} is not bits")]
    NotBits(Value),
    /// A value that should be an address is not.
    #[error("{0:?} is not an address")]
    NotAddress(Value),
    /// A value that should be code is not.
    #[error("{0:?} is not code")]
    NotCode(Value),
    /// A value that should be flags is not.
    #[error("{0:?} is not flags")]
    NotFlags(Value),
    /// Part of an address (or other value that is not bits) was read.
    #[error("part of {0:?} was read")]
    PartOfAddress(Value),
    /// Two values that cannot be compared (boxed: a pair of values is the error's largest).
    #[error("{:?} and {:?} cannot be compared", .0.0, .0.1)]
    Compare(Box<(Value, Value)>),
    /// An instruction with inputs the processor faults on or gives no defined result for (a
    /// divide by 0, `bsf` of 0).
    #[error("{0:?} has no defined result for its inputs")]
    Undefined(Instruction),
    /// An instruction lacks an input.
    #[error("{0:?} lacks input {1}")]
    MissingInput(Instruction, usize),
    /// A size the machine does not keep.
    #[error("size {0}")]
    Size(u32),
    /// An offset out of range.
    #[error("offset {0}")]
    Offset(i64),
    /// A read of program bytes the table does not hold.
    #[error("the table holds no program bytes at {0:#x}")]
    NoProgramBytes(u64),
    /// A write to read-only memory.
    #[error("{0:?} is read-only")]
    ReadOnly(Address),
    /// Memory that is gone (a function's stack after it returned) or never was.
    #[error("{0:?} does not exist")]
    Gone(Region),
    /// The table has no function at the address.
    #[error("the table has no function {0:#x}")]
    NoFunction(u64),
    /// A function has no block at the address.
    #[error("no block {0:#x}")]
    NoBlock(u64),
    /// A block runs past its function's end.
    #[error("block {0:#x} runs past the function's end")]
    PastEnd(u64),
    /// A run that did not end within the blocks it may run.
    #[error("block {0:#x} is past the last block the run may take")]
    Endless(u64),
    /// Calls deeper than the machine runs.
    #[error("calls too deep at {0:#x}")]
    TooDeep(u64),
    /// An argument the call did not pass.
    #[error("no argument {0}")]
    NoArgument(u8),
    /// A temporary used before its `let`.
    #[error("temporary {0:#x} is not set")]
    NoTemp(u64),
    /// A call's result used before the call.
    #[error("the call at {0:#x} did not run")]
    NoResult(u64),
    /// A path variable no path set.
    #[error("a path variable of block {0:#x} is not set")]
    NoVariable(u64),
    /// A table slot used as a value.
    #[error("table slot node {0} used as a value")]
    SlotAsValue(u32),
    /// A value the table's reader could not give.
    #[error("unread value: {0}")]
    Unread(String),
    /// A field of a host object the host does not have.
    #[error("host object {object} has no field {offset:#x}")]
    NoField {
        /// The object.
        object: ObjectId,
        /// The field.
        offset: i64,
    },
    /// A character shape the client's code asks for that the server's character has not.
    #[error("the client asks for character shape {0}, which the server's character has not")]
    NoShape(u128),
    /// The script asks for an animation past the last.
    #[error("the script asks for animation {0}, which the player has not")]
    NoAnimation(u32),
    /// An item class of the server's item that the client's program has not.
    #[error("the server's item class {0} is none of the client's")]
    NoItemClass(String),
    /// A paperdoll slot of the server's item that the client's paperdoll has not.
    #[error("the server's item is in paperdoll slot {0}, which the client's paperdoll has not")]
    NoSlot(u32),
    /// A lock another thread holds.
    #[error("{0:?} is held by another thread")]
    Locked(Address),
    /// A drop of the last hold of a variable the environment keeps.
    #[error("the last hold of variable holder {0:?} is dropped")]
    Undropped(Address),
    /// The code tests an order of two values that have no order.
    #[error("the code orders two values that have no order ({0:?})")]
    Unordered(nw_content::player_script::Condition),
    /// A character past ASCII given to a case function of the C runtime: its case is the
    /// locale's.
    #[error("the case of character {0:#x} is the locale's")]
    LocaleCharacter(u32),
    /// The code called a function that ends the program.
    #[error("the code called {0:?}, which ends the program")]
    Ended(Library),
    /// A call the host does not have.
    #[error("the host has no call {0:?}")]
    NoCall(Target),
    /// A call of a function the host answers, with a true argument that asks for what the
    /// server does not have.
    #[error("the host does not answer {function:#x} with a true argument {argument}")]
    Unanswered {
        /// The function.
        function: u64,
        /// The argument, counted from 1.
        argument: u8,
    },
    /// A stack config variable the script asks for, whose value in the server's layers is not
    /// true or false.
    #[error("the stack config variable {0} is not true or false")]
    StackVariableNotFlag(String),
    /// A stack config variable the script asks for, whose value in the server's layers is not
    /// a number.
    #[error("the stack config variable {0} is not a number")]
    StackVariableNotNumber(String),
    /// A setting of the client the host does not name.
    #[error("the client's setting at {0:#x} has no name")]
    NoSetting(i64),
    /// A paperdoll slot map the script left names a slot past the paperdoll's slot ids.
    #[error("the paperdoll slot map {0:#x} names a slot past the last")]
    SlotPastLast(u64),
    /// An input record the server asks for past the input's last.
    #[error("the input has no record {0}")]
    NoRecord(usize),
    /// An input whose records cannot be written as the client sends them.
    #[error("the input's records cannot be written: {0}")]
    Input(String),
    /// A runner that cannot be carried to another sim or read from one.
    #[error("the runner cannot be carried: {0}")]
    Carry(String),
    /// A record the client's record reader stops in.
    #[error("the client's record reader stops in record {0}")]
    RecordUnread(usize),
    /// An error inside a function of the table.
    #[error("in {function:#x} (block {block:#x}): {source}")]
    In {
        /// The function.
        function: u64,
        /// The block it ran.
        block: u64,
        /// The error.
        source: Box<MachineError>,
    },
}

impl MachineError {
    /// The error as one inside `block` of `function`.
    #[must_use]
    pub fn within(self, function: u64, block: u64) -> Self {
        Self::In {
            function,
            block,
            source: Box::new(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use nw_content::player_script::{
        Block, Condition, DataBytes, End, FlagKind, Function, Node, Operation, Piece, PlayerScript,
        Register, TempKey, VarKey,
    };

    use super::*;

    const ENTRY: u64 = 0x1418_0000;
    const HELPER: u64 = 0x1418_1000;
    const LOOP: u64 = 0x1418_0010;
    const DONE: u64 = 0x1418_0020;
    const CTX: ObjectId = 3;
    const INPUT_ON_SLOT: i64 = 0x770;
    const FIELD: i64 = 0x58;
    const PROGRAM_DATA: u64 = 0x1_4a32_7900;

    /// A host with one object: field reads give the field's offset, a table call gives its
    /// second argument's bits plus the slot plus `bias`.
    #[derive(Clone, Default)]
    struct TestHost {
        written: BTreeMap<i64, Value>,
        calls: Vec<i64>,
        bias: u128,
    }

    impl Host for TestHost {
        fn read(
            machine: &mut Machine<'_, Self>,
            object: ObjectId,
            offset: i64,
            _: u32,
        ) -> Result<Value, MachineError> {
            if object != CTX {
                return Err(MachineError::NoField { object, offset });
            }
            Ok(machine
                .host
                .written
                .get(&offset)
                .copied()
                .unwrap_or(Value::Bits(offset as u128)))
        }

        fn write(
            machine: &mut Machine<'_, Self>,
            object: ObjectId,
            offset: i64,
            _: u32,
            value: Value,
        ) -> Result<(), MachineError> {
            if object != CTX {
                return Err(MachineError::NoField { object, offset });
            }
            machine.host.written.insert(offset, value);
            Ok(())
        }

        fn call(
            machine: &mut Machine<'_, Self>,
            target: Target,
            arguments: &Arguments,
        ) -> Result<Returned, MachineError> {
            let Target::Slot { slot, .. } = target else {
                return Err(MachineError::NoCall(target));
            };
            machine.host.calls.push(slot);
            let input = arguments.integers[1].bits()?;
            Ok(Returned::integer(Value::Bits(
                input + slot as u128 + machine.host.bias,
            )))
        }
    }

    fn ctx() -> Value {
        Value::Address(Address {
            region: Region::Object(CTX),
            offset: 0,
        })
    }

    fn temp(at: u64) -> TempKey {
        TempKey { at, high: false }
    }

    fn function(address: u64, nodes: Vec<Node>, blocks: Vec<Block>) -> Function {
        Function {
            address,
            nodes,
            blocks,
        }
    }

    /// The entry: `if ctx.slot_0x770(ctx, 5) != 0x775 { return 0 }`; else it loops a counter
    /// from the ctx field 0x58 down to 0 and returns the helper's result on the count of
    /// loops. The loop's test is the client's `sub reg, 1; jne`: it compares the counter from
    /// before the loop's path variables are set.
    fn script() -> PlayerScript {
        let entry = function(
            ENTRY,
            vec![
                /* 0 */ Node::Arg(1),
                /* 1 */ Node::Const(5),
                /* 2 */
                Node::Slot {
                    table: 0,
                    offset: INPUT_ON_SLOT,
                },
                /* 3 */ Node::Result(ENTRY),
                /* 4 */ Node::Const(0x775),
                /* 5 */
                Node::Flags {
                    kind: FlagKind::Cmp,
                    first: 3,
                    second: 4,
                    size: 4,
                },
                /* 6 */ Node::Const(0),
                /* 7 */
                Node::Load {
                    base: 0,
                    offset: FIELD,
                    size: 4,
                    index: None,
                    scale: None,
                },
                /* 8 */ Node::Temp(temp(ENTRY + 1)),
                /* 9 */
                Node::Var {
                    block: LOOP,
                    key: VarKey::Register(Register::General(0)),
                },
                /* 10 */
                Node::Var {
                    block: LOOP,
                    key: VarKey::Register(Register::General(1)),
                },
                /* 11 */
                Node::Op {
                    mnemonic: 0,
                    size: 4,
                    inputs: [Some(9), None, None],
                },
                /* 12 */ Node::Temp(temp(LOOP)),
                /* 13 */ Node::Const(1),
                /* 14 */
                Node::Op {
                    mnemonic: 1,
                    size: 4,
                    inputs: [Some(10), Some(13), None],
                },
                /* 15 */ Node::Temp(temp(LOOP + 1)),
                /* 16 */
                Node::Flags {
                    kind: FlagKind::Cmp,
                    first: 9,
                    second: 13,
                    size: 4,
                },
                /* 17 */ Node::Direct(HELPER),
                /* 18 */ Node::Result(DONE),
                /* 19 */ Node::Unset,
                /* 20 */
                Node::Load {
                    base: 22,
                    offset: 0,
                    size: 4,
                    index: None,
                    scale: None,
                },
                /* 21 */ Node::Temp(temp(DONE)),
                /* 22 */ Node::StackPointer(-0x20),
            ],
            vec![
                Block {
                    start: ENTRY,
                    operations: vec![
                        Operation::Call {
                            at: ENTRY,
                            callee: 2,
                            arguments: [0, 1, 6, 6],
                            floats: [19; 4],
                            stack: Vec::new(),
                        },
                        Operation::Let {
                            key: temp(ENTRY + 1),
                            value: 7,
                        },
                    ],
                    end: End::Branch {
                        condition: Condition::Ne,
                        flags: 5,
                        taken: 0x1418_0030,
                        next: 0x1418_0008,
                    },
                },
                Block {
                    start: 0x1418_0008,
                    operations: vec![Operation::Assign(vec![(9, 8), (10, 6)])],
                    end: End::Goto(Some(LOOP)),
                },
                Block {
                    start: LOOP,
                    operations: vec![
                        Operation::Let {
                            key: temp(LOOP),
                            value: 11,
                        },
                        Operation::Let {
                            key: temp(LOOP + 1),
                            value: 14,
                        },
                        Operation::Assign(vec![(9, 12), (10, 15)]),
                    ],
                    end: End::Branch {
                        condition: Condition::Ne,
                        flags: 16,
                        taken: LOOP,
                        next: DONE,
                    },
                },
                Block {
                    start: DONE,
                    operations: vec![
                        Operation::Store {
                            base: 22,
                            offset: 0,
                            size: 4,
                            index: None,
                            scale: None,
                            value: 15,
                        },
                        Operation::Call {
                            at: DONE,
                            callee: 17,
                            arguments: [22, 6, 6, 6],
                            floats: [19; 4],
                            stack: Vec::new(),
                        },
                        Operation::Let {
                            key: temp(DONE),
                            value: 20,
                        },
                        Operation::Store {
                            base: 0,
                            offset: FIELD,
                            size: 8,
                            index: None,
                            scale: None,
                            value: 22,
                        },
                    ],
                    end: End::Return { rax: 21, xmm0: 19 },
                },
                Block {
                    start: 0x1418_0030,
                    operations: Vec::new(),
                    end: End::Return { rax: 6, xmm0: 19 },
                },
            ],
        );
        // The helper doubles the 4 bytes its argument points at, in place, and returns 0.
        let helper = function(
            HELPER,
            vec![
                /* 0 */ Node::Arg(1),
                /* 1 */
                Node::Load {
                    base: 0,
                    offset: 0,
                    size: 4,
                    index: None,
                    scale: None,
                },
                /* 2 */ Node::Temp(temp(HELPER)),
                /* 3 */
                Node::Op {
                    mnemonic: 2,
                    size: 4,
                    inputs: [Some(2), Some(2), None],
                },
                /* 4 */ Node::Const(0),
            ],
            vec![Block {
                start: HELPER,
                operations: vec![
                    Operation::Let {
                        key: temp(HELPER),
                        value: 1,
                    },
                    Operation::Store {
                        base: 0,
                        offset: 0,
                        size: 4,
                        index: None,
                        scale: None,
                        value: 3,
                    },
                ],
                end: End::Return { rax: 4, xmm0: 4 },
            }],
        );
        PlayerScript {
            texts: vec!["dec".to_owned(), "add".to_owned(), "add".to_owned()],
            data: std::sync::Arc::new(vec![DataBytes {
                address: PROGRAM_DATA,
                bytes: vec![0x11, 0x22, 0x33, 0x44],
            }]),
            thread_template: Vec::new(),
            item_classes: Vec::new(),
            paperdoll_slots: Vec::new(),
            animations: Vec::new(),
            step_classes: Vec::new(),
            host_calls: Vec::new(),
            functions: vec![entry, helper],
        }
    }

    #[test]
    fn a_function_runs_its_blocks_calls_and_loops() {
        let script = script();
        let mut machine = Machine::new(&script, TestHost::default()).unwrap();
        let returned = machine.run(ENTRY, &Arguments::integers(&[ctx()])).unwrap();
        // The loop counts the ctx field (0x58) down to 0, so it runs 0x58 times; the helper
        // doubles the count in the stack object it got.
        assert_eq!(returned.integer, Value::Bits(0x58 * 2));
        assert_eq!(machine.host.calls, vec![INPUT_ON_SLOT]);
        // The store wrote the function's own stack address into the ctx.
        assert!(matches!(
            machine.host.written[&FIELD],
            Value::Address(Address {
                region: Region::Frame(_),
                offset: -0x20
            })
        ));
    }

    #[test]
    fn a_false_branch_returns_early() {
        let script = script();
        let mut machine = Machine::new(
            &script,
            TestHost {
                bias: 1,
                ..TestHost::default()
            },
        )
        .unwrap();
        let returned = machine.run(ENTRY, &Arguments::integers(&[ctx()])).unwrap();
        assert_eq!(returned.integer, Value::Bits(0));
        assert!(!machine.host.written.contains_key(&FIELD));
    }

    #[test]
    fn program_bytes_are_the_table_s_and_what_the_code_wrote() {
        let script = script();
        let mut machine = Machine::new(&script, TestHost::default()).unwrap();
        let data = Address {
            region: Region::Program,
            offset: PROGRAM_DATA as i64,
        };
        assert_eq!(machine.read(data.at(1), 2).unwrap(), Value::Bits(0x3322));
        assert_eq!(
            machine.read(data.at(2), 4),
            Err(MachineError::NoProgramBytes(PROGRAM_DATA + 2))
        );
        machine.write(data.at(4), 2, Value::Bits(0x5566)).unwrap();
        assert_eq!(
            machine.read(data.at(2), 4).unwrap(),
            Value::Bits(0x5566_4433)
        );
    }

    #[test]
    fn the_thread_starts_with_the_program_s_thread_local_template() {
        let mut script = script();
        script.thread_template = vec![0x11, 0x22];
        let mut machine = Machine::new(&script, TestHost::default()).unwrap();
        let array = Address {
            region: Region::Thread,
            offset: 0,
        };
        let block = machine.read(array, 8).unwrap().address().unwrap();
        assert_eq!(machine.read(block, 2), Ok(Value::Bits(0x2211)));
    }

    #[test]
    fn an_unknown_instruction_refuses_the_table() {
        let mut script = script();
        script.texts[0] = "vfmadd231ps".to_owned();
        assert!(matches!(
            Machine::new(&script, TestHost::default()),
            Err(MachineError::Instruction(_))
        ));
    }

    #[test]
    fn a_host_error_names_the_function() {
        let script = script();
        let mut machine = Machine::new(&script, TestHost::default()).unwrap();
        let other_object = Value::Address(Address {
            region: Region::Object(CTX + 1),
            offset: 0,
        });
        let error = machine
            .run(ENTRY, &Arguments::integers(&[other_object]))
            .unwrap_err();
        assert!(matches!(
            error,
            MachineError::In {
                function: ENTRY,
                ..
            }
        ));
    }

    /// A function that jumps to another with its own stack arguments as they are
    /// (`own_stack`), or as a call that does not return passes them (only those it lists).
    fn jump_script(own_stack: bool) -> PlayerScript {
        const JUMPER: u64 = 0x1418_2000;
        const READER: u64 = 0x1418_3000;
        let jumper = function(
            JUMPER,
            vec![
                /* 0 */ Node::Arg(1),
                /* 1 */ Node::Direct(READER),
                /* 2 */ Node::Unset,
            ],
            vec![Block {
                start: JUMPER,
                operations: Vec::new(),
                end: End::Tail {
                    callee: 1,
                    arguments: [0, 2, 2, 2],
                    floats: [2; 4],
                    stack: Vec::new(),
                    own_stack,
                },
            }],
        );
        let reader = function(
            READER,
            vec![/* 0 */ Node::StackArg(6), /* 1 */ Node::Unset],
            vec![Block {
                start: READER,
                operations: Vec::new(),
                end: End::Return { rax: 0, xmm0: 1 },
            }],
        );
        PlayerScript {
            functions: vec![jumper, reader],
            ..PlayerScript::default()
        }
    }

    #[test]
    fn a_jump_passes_the_function_s_own_stack_arguments_on() {
        const SIXTH: u128 = 6;
        let mut arguments = Arguments::integers(&[ctx()]);
        arguments.stack = vec![Value::Bits(5), Value::Bits(SIXTH)];
        let script = jump_script(true);
        let mut machine = Machine::new(&script, TestHost::default()).unwrap();
        let returned = machine.run(0x1418_2000, &arguments).unwrap();
        assert_eq!(returned.integer, Value::Bits(SIXTH));
        let script = jump_script(false);
        let mut machine = Machine::new(&script, TestHost::default()).unwrap();
        let returned = machine.run(0x1418_2000, &arguments).unwrap();
        assert_eq!(returned.integer, Value::Unset, "never the caller's own");
    }

    /// The rest of an address that a smaller store left in a stack slot: gone from the bytes it
    /// joins, and unset in a path variable, so that any use of it fails.
    #[test]
    fn the_rest_of_an_address_is_gone() {
        const REST: u64 = 0x1418_4000;
        const NEXT: u64 = 0x1418_4010;
        const LOW: u128 = 7;
        let rest = function(
            REST,
            vec![
                /* 0 */ Node::Arg(1),
                /* 1 */
                Node::Part {
                    value: 0,
                    offset: 4,
                    size: 4,
                },
                /* 2 */ Node::Const(LOW),
                /* 3 */
                Node::Join(vec![
                    Piece {
                        offset: 0,
                        size: 4,
                        value: 2,
                    },
                    Piece {
                        offset: 4,
                        size: 4,
                        value: 1,
                    },
                ]),
                /* 4 */
                Node::Var {
                    block: NEXT,
                    key: VarKey::Register(Register::General(0)),
                },
            ],
            vec![
                Block {
                    start: REST,
                    operations: vec![Operation::Assign(vec![(4, 1)])],
                    end: End::Goto(Some(NEXT)),
                },
                Block {
                    start: NEXT,
                    operations: Vec::new(),
                    end: End::Return { rax: 3, xmm0: 4 },
                },
            ],
        );
        let script = PlayerScript {
            functions: vec![rest],
            ..PlayerScript::default()
        };
        let mut machine = Machine::new(&script, TestHost::default()).unwrap();
        let returned = machine.run(REST, &Arguments::integers(&[ctx()])).unwrap();
        assert_eq!(returned.integer, Value::Bits(LOW));
        assert_eq!(returned.float, Value::Unset);
    }

    /// A piece of fewer than eight bytes that holds an unset value (the rest of an address a
    /// path left in a stack slot) is gone from the bytes it joins, as `FUN_1423f22d0` passes a
    /// byte with such a piece beside it.
    #[test]
    fn an_unset_piece_is_gone_from_the_bytes_it_joins() {
        const BYTE_JOIN: u64 = 0x1418_5000;
        const NEXT: u64 = 0x1418_5010;
        const LOW: u128 = 0x41;
        let byte_join = function(
            BYTE_JOIN,
            vec![
                /* 0 */ Node::Arg(1),
                /* 1 */
                Node::Part {
                    value: 0,
                    offset: 4,
                    size: 4,
                },
                /* 2 */ Node::Const(LOW),
                /* 3 */
                Node::Var {
                    block: NEXT,
                    key: VarKey::Register(Register::General(0)),
                },
                /* 4 */
                Node::Join(vec![
                    Piece {
                        offset: 0,
                        size: 1,
                        value: 2,
                    },
                    Piece {
                        offset: 4,
                        size: 4,
                        value: 3,
                    },
                ]),
            ],
            vec![
                Block {
                    start: BYTE_JOIN,
                    operations: vec![Operation::Assign(vec![(3, 1)])],
                    end: End::Goto(Some(NEXT)),
                },
                Block {
                    start: NEXT,
                    operations: Vec::new(),
                    end: End::Return { rax: 4, xmm0: 2 },
                },
            ],
        );
        let script = PlayerScript {
            functions: vec![byte_join],
            ..PlayerScript::default()
        };
        let mut machine = Machine::new(&script, TestHost::default()).unwrap();
        let returned = machine
            .run(BYTE_JOIN, &Arguments::integers(&[ctx()]))
            .unwrap();
        assert_eq!(returned.integer, Value::Bits(LOW));
    }
}
