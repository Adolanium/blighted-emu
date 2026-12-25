// SPDX-License-Identifier: AGPL-3.0-or-later
//! A function's values as a list of operations on numbered registers. The table holds a value as a
//! tree of nodes; the machine runs the same tree flat, in the order the tree is worked out in:
//! an input before the operation that takes it, the first input before the second, and a value
//! only one path needs on that path only. A value the function names again is worked out again,
//! because memory may have changed; within one operation of a block a value that reads no memory
//! is worked out once.

use nw_content::player_script::{Condition, FlagKind, Function, Node, NodeId, Operation, Piece};
use rustc_hash::FxHashMap;

use super::registers::Cell;
use super::{Target, code_of};
use crate::slayer_script::MachineError;
use crate::slayer_script::plan::{Inputs, Place, Plan, Plans, REGISTER_ARGUMENTS};
use crate::slayer_script::value::{Address, Code, Instruction, Region, VECTOR, Value};

/// The thread id the machine gives the code.
pub(in crate::slayer_script) const THREAD_ID: u128 = 1;

/// The register of the first float argument; the integer arguments lie before it.
const FLOATS: u32 = REGISTER_ARGUMENTS as u32;
/// The register of the function's stack address at its entry.
pub(in crate::slayer_script) const FRAME: u32 = 2 * REGISTER_ARGUMENTS as u32;
/// The first register past the ones every function has.
pub(in crate::slayer_script) const FIRST_OWN: u32 = FRAME + 1;

/// An input of an operation: a register of the function or a constant of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::slayer_script) struct Operand(u32);

impl Operand {
    /// No input.
    pub(in crate::slayer_script) const NONE: Self = Self(u32::MAX);
    const CONSTANT: u32 = 1 << 31;
    /// A register nothing set counts as unset.
    const OR_UNSET: u32 = 1 << 30;

    const fn register(number: u32) -> Self {
        Self(number)
    }

    /// The register or the constant it names.
    #[inline]
    pub(in crate::slayer_script) const fn place(self) -> Result<usize, usize> {
        let number = (self.0 & !(Self::CONSTANT | Self::OR_UNSET)) as usize;
        if self.0 & Self::CONSTANT == 0 {
            Ok(number)
        } else {
            Err(number)
        }
    }

    pub(in crate::slayer_script) const fn may_be_unset(self) -> bool {
        self.0 & Self::OR_UNSET != 0
    }
}

/// The place base + offset + index * scale.
#[derive(Debug, Clone, Copy)]
pub(in crate::slayer_script) struct At {
    pub(in crate::slayer_script) base: Operand,
    pub(in crate::slayer_script) index: Operand,
    pub(in crate::slayer_script) offset: i32,
    pub(in crate::slayer_script) scale: u8,
}

/// A piece of a value made of pieces.
#[derive(Debug, Clone, Copy)]
pub(in crate::slayer_script) struct JoinPiece {
    pub(in crate::slayer_script) value: Operand,
    pub(in crate::slayer_script) offset: i64,
    pub(in crate::slayer_script) size: u32,
}

/// A path variable set on the way out of a block.
#[derive(Debug, Clone, Copy)]
pub(in crate::slayer_script) struct Move {
    pub(in crate::slayer_script) into: u32,
    pub(in crate::slayer_script) value: Operand,
    /// The value is a path variable too: one nothing set leaves this one as it is.
    pub(in crate::slayer_script) variable: bool,
}

/// A call.
#[derive(Debug)]
pub(in crate::slayer_script) struct Call {
    /// The register arguments: the integers, then the floats.
    pub(in crate::slayer_script) registers: [Operand; 2 * REGISTER_ARGUMENTS],
    pub(in crate::slayer_script) stack: Vec<Operand>,
    /// The callee gets the function's own stack arguments past these.
    pub(in crate::slayer_script) own_stack: bool,
    /// The function gives back what the call gives.
    pub(in crate::slayer_script) leaves: bool,
    /// The registers of its results (`None`: nothing reads it).
    pub(in crate::slayer_script) integer: Option<u32>,
    pub(in crate::slayer_script) float: Option<u32>,
}

/// An operation; `into` is the register of its result. The machine runs tens of thousands of them
/// for each record of each player, so they are small: the slow part of a run is to bring them from
/// the main memory. A place is [`At`], field by field.
#[derive(Debug, Clone, Copy)]
pub(in crate::slayer_script) enum Op {
    /// The place itself.
    Point {
        into: u32,
        base: Operand,
        index: Operand,
        offset: i32,
        scale: u8,
    },
    /// The memory a place names, before the value that is written there is worked out.
    Locate {
        into: u32,
        base: Operand,
        index: Operand,
        offset: i32,
        scale: u8,
    },
    Load {
        into: u32,
        base: Operand,
        index: Operand,
        offset: i32,
        scale: u8,
        size: u8,
    },
    Store {
        value: Operand,
        base: Operand,
        index: Operand,
        offset: i32,
        scale: u8,
        size: u8,
    },
    Part {
        into: u32,
        value: Operand,
        size: u32,
        offset: i32,
    },
    /// A part that may be the rest of an address: then nothing is in the register
    /// (see [`Compiler::unless_address_rest`]).
    Rest {
        into: u32,
        value: Operand,
        size: u32,
        offset: i32,
    },
    /// `count` pieces from number `first` on; `narrow`: they fit in a vector.
    Join {
        into: u32,
        first: u32,
        count: u32,
        size: u32,
        narrow: bool,
    },
    Merge {
        into: u32,
        old: Operand,
        new: Operand,
        size: u32,
    },
    Flags {
        into: u32,
        kind: FlagKind,
        first: Operand,
        second: Operand,
        size: u32,
    },
    SignFlags {
        into: u32,
        result: Operand,
        size: u32,
    },
    Apply {
        into: u32,
        instruction: Instruction,
        size: u8,
        inputs: [Operand; 3],
    },
    /// Decides whether the condition holds of flags.
    Decide {
        flags: Operand,
        condition: Condition,
    },
    /// Decides whether the condition holds of the flags of an instruction.
    Compare {
        kind: FlagKind,
        condition: Condition,
        first: Operand,
        second: Operand,
        size: u32,
    },
    /// What was decided, as a number.
    Answer {
        into: u32,
    },
    /// The low bytes of the one or the other, as was decided.
    Pick {
        into: u32,
        chosen: Operand,
        kept: Operand,
        size: u32,
    },
    /// Goes on at `to` when the condition did not hold.
    Unless {
        to: u32,
    },
    Jump {
        to: u32,
    },
    /// Fails for a value nothing set.
    Check {
        value: Operand,
    },
    /// Fails for a value that is no address.
    CheckAddress {
        value: Operand,
    },
    Move {
        into: u32,
        value: Operand,
    },
    /// Takes a register as it is, set or not.
    Take {
        into: u32,
        from: u32,
    },
    /// Sets `count` path variables, from number `first` of the moves on.
    Moves {
        first: u32,
        count: u32,
    },
    Copy {
        target: Operand,
        source: Operand,
        count: Operand,
        size: u32,
    },
    Fill {
        target: Operand,
        value: Operand,
        count: Operand,
        size: u32,
    },
    /// The next call goes to the function of this plan.
    Function {
        number: u32,
    },
    /// The next call goes to this code.
    Callee {
        code: Operand,
    },
    /// The next call goes to a slot of a function table.
    Slot {
        table: Operand,
        slot: i32,
    },
    /// Goes on at `to` when the callee does not read this register argument.
    Unread {
        argument: u32,
        to: u32,
    },
    Call {
        number: u32,
    },
    Return {
        rax: Operand,
        xmm0: Operand,
    },
    /// Holds what was decided for the end of the block.
    Hold,
    /// [`Op::Compare`] and [`Op::Hold`] in one.
    CompareHold {
        kind: FlagKind,
        condition: Condition,
        first: Operand,
        second: Operand,
        size: u32,
    },
    /// Goes on at the first operation of the one or the other block, as was held. While the
    /// operations of a function are made, these ways are the numbers of blocks ([`Listed::link`]).
    Branch {
        taken: u32,
        next: u32,
    },
    /// [`Op::Moves`] and [`Op::Branch`] in one.
    MovesBranch {
        first: u32,
        count: u32,
        taken: u32,
        next: u32,
    },
    /// [`Op::Compare`], [`Op::Hold`] and [`Op::Branch`] in one; the condition's size is a byte.
    CompareBranch {
        kind: FlagKind,
        condition: Condition,
        size: u8,
        first: Operand,
        second: Operand,
        taken: u32,
        next: u32,
    },
    /// Goes on at a block.
    Goto {
        block: u32,
    },
    /// Fails.
    Fail {
        error: u32,
    },
}

const _: () = assert!(size_of::<Op>() == 20, "an operation got larger");

/// What reads a value: one that uses it, or one that only passes it on
/// (see [`Compiler::plain`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::slayer_script) enum Reader {
    Uses,
    Passes,
}

/// What the operations of a function name by number.
#[derive(Debug, Default)]
pub(in crate::slayer_script) struct Listed {
    pub(in crate::slayer_script) code: Vec<Op>,
    pub(in crate::slayer_script) constants: Vec<Cell>,
    /// The constants that do not fit in a cell.
    pub(in crate::slayer_script) wide: Vec<Value>,
    pub(in crate::slayer_script) pieces: Vec<JoinPiece>,
    pub(in crate::slayer_script) moves: Vec<Move>,
    pub(in crate::slayer_script) calls: Vec<Call>,
    pub(in crate::slayer_script) errors: Vec<MachineError>,
    /// The places no block starts at that a block goes on to, numbered past the last block.
    pub(in crate::slayer_script) no_blocks: Vec<u64>,
}

impl Listed {
    /// Turns the ways between blocks from the number of a block to its first operation, which
    /// `starts` has; past the last operation for a place that has no block.
    pub(in crate::slayer_script) fn link(&mut self, starts: &[u32]) {
        let end = self.code.len() as u32;
        let link = |way: &mut u32| {
            *way = match starts.get(*way as usize) {
                Some(start) => *start,
                None => end + (*way - starts.len() as u32),
            };
        };
        for op in &mut self.code {
            match op {
                Op::Branch { taken, next }
                | Op::MovesBranch { taken, next, .. }
                | Op::CompareBranch { taken, next, .. } => {
                    link(taken);
                    link(next);
                }
                Op::Goto { block } => link(block),
                _ => {}
            }
        }
    }
}

/// Makes the operations of a function.
pub(in crate::slayer_script) struct Compiler<'a, 's> {
    plans: &'a Plans<'s>,
    function: &'s Function,
    /// The register of each node that has one.
    register_of: &'a [Option<u32>],
    /// The registers of values another block than the one that sets them reads: a path may not
    /// have set them.
    shared: std::ops::Range<u32>,
    /// The number of each stack argument the function names, in the order of their registers.
    stack: &'a [u8],
    blocks: usize,
    /// The first register for values in between, and the next one that is free.
    first_between: u32,
    next: u32,
    most: u32,
    pub(in crate::slayer_script) listed: Listed,
    /// The constants, by number, and the number of each.
    constants: Vec<Value>,
    constant_numbers: FxHashMap<Value, u32>,
    /// The values in between that this operation of the block already worked out.
    made: Vec<(NodeId, Operand)>,
    /// Whether each node reads memory, once asked.
    reads_memory: FxHashMap<NodeId, bool>,
}

impl<'a, 's> Compiler<'a, 's> {
    pub(in crate::slayer_script) fn new(
        plans: &'a Plans<'s>,
        function: &'s Function,
        register_of: &'a [Option<u32>],
        shared: std::ops::Range<u32>,
        stack: &'a [u8],
        first_between: u32,
    ) -> Self {
        Self {
            plans,
            function,
            register_of,
            shared,
            stack,
            blocks: function.blocks.len(),
            first_between,
            next: first_between,
            most: first_between,
            listed: Listed::default(),
            constants: Vec::new(),
            constant_numbers: FxHashMap::default(),
            made: Vec::new(),
            reads_memory: FxHashMap::default(),
        }
    }

    /// The place of the next operation.
    pub(in crate::slayer_script) fn here(&self) -> u32 {
        self.listed.code.len() as u32
    }

    /// How many registers the function takes.
    pub(in crate::slayer_script) const fn registers(&self) -> u32 {
        self.most
    }

    /// The registers in between are free again.
    pub(in crate::slayer_script) fn start_operation(&mut self) {
        self.next = self.first_between;
        self.made.clear();
    }

    fn push(&mut self, op: Op) {
        self.listed.code.push(op);
    }

    fn between(&mut self) -> u32 {
        let register = self.next;
        self.next += 1;
        self.most = self.most.max(self.next);
        register
    }

    fn constant(&mut self, value: Value) -> Operand {
        let (constants, listed) = (&mut self.constants, &mut self.listed);
        let number = *self.constant_numbers.entry(value).or_insert_with(|| {
            constants.push(value);
            let cell = Cell::constant(value, &mut listed.wide);
            listed.constants.push(cell);
            constants.len() as u32 - 1
        });
        Operand(number | Operand::CONSTANT)
    }

    fn constant_of(&self, operand: Operand) -> Option<Value> {
        let number = operand.place().err()?;
        self.constants.get(number).copied()
    }

    fn fail(&mut self, error: MachineError) {
        self.listed.errors.push(error);
        let error = self.listed.errors.len() as u32 - 1;
        self.push(Op::Fail { error });
    }

    /// Whether nothing may have set the register `operand` where it is read.
    fn may_be_absent(&self, operand: Operand) -> bool {
        operand.place().is_ok_and(|register| {
            !operand.may_be_unset() && self.shared.contains(&(register as u32))
        })
    }

    /// Whether working out `node` reads memory.
    fn reads_memory(&mut self, node: NodeId) -> bool {
        if self.register_of[node as usize].is_some() {
            return false;
        }
        if let Some(known) = self.reads_memory.get(&node) {
            return *known;
        }
        let node_of = &self.function.nodes[node as usize];
        let mut inputs = Vec::new();
        node_of.each_input(|input| inputs.push(input));
        let reads = matches!(node_of, Node::Load { .. })
            || inputs.into_iter().any(|input| self.reads_memory(input));
        self.reads_memory.insert(node, reads);
        reads
    }

    /// The input `node` is when no operation makes it.
    ///
    /// A register the function never set, also through a path variable no path into the block
    /// set, is passed to a callee or back to the caller as such: the table's reader checked that
    /// no function of the table uses it where it matters. So is a stack slot's piece no path
    /// into the block set: `FUN_1424896b0` writes the byte of a stack argument at `rsp+0x20` on
    /// one path only (`0x142489e27`) and carries the slot on to its end (`0x142489f19`), which
    /// reads it no more.
    fn plain(&mut self, node: NodeId, reader: Reader) -> Option<Operand> {
        let node_of = &self.function.nodes[node as usize];
        if let Some(register) = self.register_of[node as usize] {
            let passed = reader == Reader::Passes && matches!(node_of, Node::Var { .. });
            let or_unset = if passed { Operand::OR_UNSET } else { 0 };
            return Some(Operand(register | or_unset));
        }
        let argument = |number: u8, first: u32| {
            let number = u32::from(number).checked_sub(1)?;
            (number < REGISTER_ARGUMENTS as u32).then(|| Operand::register(first + number))
        };
        let program = |offset: i64, region| Value::Address(Address { region, offset });
        let value = match node_of {
            Node::Arg(number) => return argument(*number, 0),
            Node::FloatArg(number) => return argument(*number, FLOATS),
            Node::StackArg(number) => {
                let place = self.stack.iter().position(|named| named == number)?;
                return Some(Operand::register(FIRST_OWN + place as u32));
            }
            Node::StackPointer(0) => return Some(Operand::register(FRAME)),
            Node::Var { .. } | Node::Unread(_) if reader == Reader::Passes => Value::Unset,
            Node::Saved(_) | Node::SavedSpill(_) => Value::Kept,
            Node::Const(value) => Value::Bits(*value),
            Node::Text(text) => program(0, Region::Text(*text)),
            Node::Import(text) => Value::Code(Code::Import(*text)),
            Node::Address(address) => program(*address as i64, Region::Program),
            Node::Unset => Value::Bits(0),
            Node::ThreadArray => program(0, Region::Thread),
            Node::ThreadId => Value::Bits(THREAD_ID),
            Node::Direct(address) => Value::Code(Code::Function(*address)),
            Node::Pointer {
                base,
                offset,
                index: None,
                ..
            } => {
                let base = self.plain(*base, Reader::Uses)?;
                self.constant_of(base)?.moved(*offset).ok()?
            }
            Node::Part {
                value,
                offset,
                size,
            } => {
                let value = self.plain(*value, Reader::Uses)?;
                self.constant_of(value)?.part(*offset, *size).ok()?
            }
            _ => return None,
        };
        Some(self.constant(value))
    }

    /// The input `node` is, once the operations it needs ran.
    fn operand(&mut self, node: NodeId, reader: Reader) -> Operand {
        if let Some(plain) = self.plain(node, reader) {
            return plain;
        }
        // A join is all that is passed in another way than it is used.
        let same =
            reader == Reader::Uses || !matches!(self.function.nodes[node as usize], Node::Join(_));
        let known = self.made.iter().find(|(made, _)| *made == node);
        if let Some((_, operand)) = known
            && same
        {
            return *operand;
        }
        let into = self.between();
        self.make(node, reader, into);
        let operand = Operand::register(into);
        if same && !self.reads_memory(node) {
            self.made.push((node, operand));
        }
        operand
    }

    /// The inputs `nodes` are, in their order: one nothing set fails before a later one is
    /// worked out.
    fn operands<const COUNT: usize>(
        &mut self,
        nodes: [(NodeId, Reader); COUNT],
    ) -> [Operand; COUNT] {
        let mut operands = [Operand::NONE; COUNT];
        for (number, (node, reader)) in nodes.into_iter().enumerate() {
            operands[number] = self.operand(node, reader);
            self.check_before(operands[number], &nodes[number + 1..]);
        }
        operands
    }

    /// Checks `operand` here when one of the values `later` takes operations.
    fn check_before(&mut self, operand: Operand, later: &[(NodeId, Reader)]) {
        if self.may_be_absent(operand)
            && later
                .iter()
                .any(|(node, reader)| self.plain(*node, *reader).is_none())
        {
            self.push(Op::Check { value: operand });
        }
    }

    /// Works `node` out into the register `into`.
    pub(in crate::slayer_script) fn value_into(&mut self, node: NodeId, into: Option<u32>) {
        let into = into.unwrap_or_else(|| self.between());
        match self.plain(node, Reader::Uses) {
            Some(value) => self.push(Op::Move { into, value }),
            None => self.make(node, Reader::Uses, into),
        }
    }

    /// The operations of `node`, which is not plain.
    fn make(&mut self, node: NodeId, reader: Reader, into: u32) {
        use Reader::{Passes, Uses};
        match &self.function.nodes[node as usize] {
            Node::Arg(number) | Node::FloatArg(number) => {
                self.fail(MachineError::NoArgument(*number));
            }
            Node::Temp(key) => self.fail(MachineError::NoTemp(key.at)),
            Node::Result(at) | Node::FloatResult(at) => self.fail(MachineError::NoResult(*at)),
            Node::Var { block, .. } => self.fail(MachineError::NoVariable(*block)),
            Node::Unread(text) => {
                self.fail(MachineError::Unread(self.plans.text(*text).to_owned()));
            }
            Node::Slot { .. } => self.fail(MachineError::SlotAsValue(node)),
            Node::StackPointer(slot) => {
                let at = self.fitted(Operand::register(FRAME), Operand::NONE, *slot, 1);
                self.point(into, at);
            }
            Node::Pointer {
                base,
                offset,
                index,
                scale,
            } => {
                let at = self.at(*base, *offset, *index, *scale);
                self.point(into, at);
            }
            Node::Load {
                base,
                offset,
                size,
                index,
                scale,
            } => {
                let at = self.at(*base, *offset, *index, *scale);
                let Ok(size) = u8::try_from(*size) else {
                    return self.fail(MachineError::Size(*size));
                };
                let At {
                    base,
                    index,
                    offset,
                    scale,
                } = at;
                self.push(Op::Load {
                    into,
                    base,
                    index,
                    offset,
                    scale,
                    size,
                });
            }
            Node::Part {
                value,
                offset,
                size,
            } => {
                let value = self.operand(*value, Uses);
                let Ok(offset) = i32::try_from(*offset) else {
                    return self.fail(MachineError::Offset(*offset));
                };
                self.push(Op::Part {
                    into,
                    value,
                    size: *size,
                    offset,
                });
            }
            Node::Join(pieces) => self.join(pieces, reader, into),
            // A small write to a register no path into the block set (`mov al, 1` at
            // `0x1423fefa5`, after the path from `0x1423ff0f4`): the bytes it keeps are bytes
            // never written ([`Node::Unset`]).
            Node::Merge { old, new, size } => {
                let [old, new] = self.operands([(*old, Passes), (*new, Uses)]);
                self.push(Op::Merge {
                    into,
                    old,
                    new,
                    size: *size,
                });
            }
            Node::Flags {
                kind,
                first,
                second,
                size,
            } => {
                let [first, second] = self.operands([(*first, Uses), (*second, Uses)]);
                self.push(Op::Flags {
                    into,
                    kind: *kind,
                    first,
                    second,
                    size: *size,
                });
            }
            Node::SignFlags { result, size } => {
                let result = self.operand(*result, Uses);
                self.push(Op::SignFlags {
                    into,
                    result,
                    size: *size,
                });
            }
            Node::Op {
                mnemonic,
                size,
                inputs,
            } => {
                let Some(instruction) = self.plans.instruction(*mnemonic) else {
                    let text = self.plans.text(*mnemonic).to_owned();
                    return self.fail(MachineError::Instruction(text));
                };
                let Ok(size) = u8::try_from(*size) else {
                    return self.fail(MachineError::Size(*size));
                };
                let given: Vec<_> = inputs.iter().flatten().map(|node| (*node, Uses)).collect();
                let mut operands = [Operand::NONE; 3];
                let mut number = 0;
                for (slot, input) in operands.iter_mut().zip(inputs) {
                    if let Some(input) = input {
                        *slot = self.operand(*input, Uses);
                        number += 1;
                        self.check_before(*slot, &given[number..]);
                    }
                }
                self.push(Op::Apply {
                    into,
                    instruction,
                    size,
                    inputs: operands,
                });
            }
            Node::Predicate { condition, flags } => {
                self.decide(*flags, *condition);
                self.push(Op::Answer { into });
            }
            Node::Select {
                condition,
                flags,
                chosen,
                kept,
                size,
            } => {
                self.decide(*flags, *condition);
                self.select(*chosen, *kept, *size, into);
            }
            Node::StackArg(_)
            | Node::Saved(_)
            | Node::SavedSpill(_)
            | Node::Const(_)
            | Node::Text(_)
            | Node::Import(_)
            | Node::Address(_)
            | Node::Unset
            | Node::ThreadArray
            | Node::ThreadId
            | Node::Direct(_) => unreachable!("a plain value"),
        }
    }

    /// The low `size` bytes of `chosen` or `kept`, as was decided.
    fn select(&mut self, chosen: NodeId, kept: NodeId, size: u32, into: u32) {
        let plain = [chosen, kept].map(|node| self.plain(node, Reader::Uses));
        if let [Some(chosen), Some(kept)] = plain {
            return self.push(Op::Pick {
                into,
                chosen,
                kept,
                size,
            });
        }
        let made = self.made.len();
        let unless = self.here();
        self.push(Op::Unless { to: 0 });
        let part = |compiler: &mut Self, node| {
            let value = compiler.operand(node, Reader::Uses);
            compiler.push(Op::Part {
                into,
                value,
                size,
                offset: 0,
            });
            compiler.made.truncate(made);
        };
        part(self, chosen);
        let jump = self.here();
        self.push(Op::Jump { to: 0 });
        self.listed.code[unless as usize] = Op::Unless { to: self.here() };
        part(self, kept);
        self.listed.code[jump as usize] = Op::Jump { to: self.here() };
    }

    /// Decides whether `condition` holds of the flags `node`.
    fn decide(&mut self, node: NodeId, condition: Condition) {
        if let Node::Flags {
            kind,
            first,
            second,
            size,
        } = &self.function.nodes[node as usize]
        {
            let [first, second] = self.operands([(*first, Reader::Uses), (*second, Reader::Uses)]);
            self.push(Op::Compare {
                kind: *kind,
                condition,
                first,
                second,
                size: *size,
            });
        } else {
            let flags = self.operand(node, Reader::Uses);
            self.push(Op::Decide { flags, condition });
        }
    }

    /// The place base + offset + index * scale. A base that is itself a base and an offset is
    /// one place with it.
    fn at(&mut self, base: NodeId, offset: i64, index: Option<NodeId>, scale: Option<u8>) -> At {
        let scale = scale.unwrap_or(1);
        let Some(index) = index else {
            let (mut base, mut offset) = (base, offset);
            while self.register_of[base as usize].is_none()
                && let Node::Pointer {
                    base: inner,
                    offset: more,
                    index: None,
                    ..
                } = &self.function.nodes[base as usize]
            {
                (base, offset) = (*inner, offset.wrapping_add(*more));
            }
            let base = if let Node::StackPointer(slot) = &self.function.nodes[base as usize] {
                offset = offset.wrapping_add(*slot);
                Operand::register(FRAME)
            } else {
                self.operand(base, Reader::Uses)
            };
            return self.fitted(base, Operand::NONE, offset, scale);
        };
        let [base, index] = self.operands([(base, Reader::Uses), (index, Reader::Uses)]);
        self.fitted(base, index, offset, scale)
    }

    /// The place base + offset + index * scale; an offset too large for an operation is an index.
    fn fitted(&mut self, base: Operand, index: Operand, offset: i64, scale: u8) -> At {
        if let Ok(offset) = i32::try_from(offset) {
            return At {
                base,
                index,
                offset,
                scale,
            };
        }
        let base = if index == Operand::NONE {
            base
        } else {
            let into = self.between();
            self.push(Op::Point {
                into,
                base,
                index,
                offset: 0,
                scale,
            });
            Operand::register(into)
        };
        At {
            base,
            index: self.constant(Value::Bits((offset as u64).into())),
            offset: 0,
            scale: 1,
        }
    }

    fn point(&mut self, into: u32, at: At) {
        let At {
            base,
            index,
            offset,
            scale,
        } = at;
        self.push(Op::Point {
            into,
            base,
            index,
            offset,
            scale,
        });
    }

    /// The value `pieces` make. The rest of an address (see
    /// [`Compiler::unless_address_rest`]) is gone from it, as the rest of an address a write
    /// covers in part is gone from the machine's memory ([`crate::slayer_script::memory::Pieces::write`]), and
    /// so is a piece of fewer than eight bytes that holds an unset value: `FUN_1423f22d0` passes
    /// the eight bytes at `rsp+0x20` as a stack argument after a byte store there, where one path
    /// left a float at `rsp+0x24` and another nothing, and its callee reads the byte.
    fn join(&mut self, pieces: &[Piece], reader: Reader, into: u32) {
        if let [only] = pieces
            && only.offset == 0
        {
            let value = self.operand(only.value, reader);
            return self.push(Op::Part {
                into,
                value,
                size: only.size,
                offset: 0,
            });
        }
        let ends = pieces
            .iter()
            .map(|piece| piece.offset + i64::from(piece.size));
        let end = ends.max().unwrap_or(0);
        let Ok(size) = u32::try_from(end) else {
            return self.fail(MachineError::Offset(end));
        };
        let nodes: Vec<_> = pieces.iter().map(|piece| (piece.value, reader)).collect();
        let mut joined = Vec::with_capacity(pieces.len());
        for (number, piece) in pieces.iter().enumerate() {
            let value = self.unless_address_rest(piece.value, reader);
            self.check_before(value, &nodes[number + 1..]);
            joined.push(JoinPiece {
                value,
                offset: piece.offset,
                size: piece.size,
            });
        }
        let first = self.listed.pieces.len() as u32;
        self.listed.pieces.extend(joined);
        self.push(Op::Join {
            into,
            first,
            count: pieces.len() as u32,
            size,
            narrow: (1..=VECTOR).contains(&size)
                && pieces
                    .iter()
                    .all(|piece| piece.offset >= 0 && piece.size > 0),
        });
    }

    /// The value of `node` for `reader` (a part of a value passed as such is one too:
    /// `FUN_1423f22d0` carries bytes 1 to 3 of a stack slot it set on one path only, at
    /// `0x1423f249d`), or nothing in its register when it is the rest of an address: some bytes
    /// of an address that a smaller store left in a stack slot on one path into a block
    /// (`FUN_1423f22d0` stores a pointer at `rsp+0x20`, then on one path a float there, and
    /// passes the slot's eight bytes as a stack argument whose callee reads four).
    fn unless_address_rest(&mut self, node: NodeId, reader: Reader) -> Operand {
        let Node::Part {
            value,
            offset,
            size,
        } = &self.function.nodes[node as usize]
        else {
            return self.operand(node, reader);
        };
        // A part of a part: the rest of a rest is one too (`FUN_1423ed7d0` stores a byte over a
        // pointer at `rsp+0x20` and reads the four bytes at `rsp+0x24` on a later path).
        let value = self.unless_address_rest(*value, reader);
        let into = self.between();
        if let Ok(offset) = i32::try_from(*offset) {
            self.push(Op::Rest {
                into,
                value,
                size: *size,
                offset,
            });
        } else {
            self.fail(MachineError::Offset(*offset));
        }
        Operand::register(into)
    }

    /// A store, a copy or a fill.
    pub(in crate::slayer_script) fn memory(&mut self, operation: &Operation) {
        use Reader::Uses;
        match operation {
            Operation::Store {
                base,
                offset,
                size,
                index,
                scale,
                value,
            } => {
                let mut at = self.at(*base, *offset, *index, *scale);
                let value = if let Some(value) = self.plain(*value, Uses) {
                    value
                } else {
                    let into = self.between();
                    let At {
                        base,
                        index,
                        offset,
                        scale,
                    } = at;
                    self.push(Op::Locate {
                        into,
                        base,
                        index,
                        offset,
                        scale,
                    });
                    at = At {
                        base: Operand::register(into),
                        index: Operand::NONE,
                        offset: 0,
                        scale: 1,
                    };
                    self.operand(*value, Uses)
                };
                let Ok(size) = u8::try_from(*size) else {
                    return self.fail(MachineError::Size(*size));
                };
                let At {
                    base,
                    index,
                    offset,
                    scale,
                } = at;
                self.push(Op::Store {
                    value,
                    base,
                    index,
                    offset,
                    scale,
                    size,
                });
            }
            Operation::Copy {
                target,
                source,
                count,
                size,
            } => {
                let [target, source] = [*target, *source].map(|node| {
                    let value = self.operand(node, Uses);
                    self.push(Op::CheckAddress { value });
                    value
                });
                let count = self.operand(*count, Uses);
                self.push(Op::Copy {
                    target,
                    source,
                    count,
                    size: *size,
                });
            }
            Operation::Fill {
                target,
                value,
                count,
                size,
            } => {
                let target = self.operand(*target, Uses);
                self.push(Op::CheckAddress { value: target });
                let whole = self.operand(*value, Uses);
                let into = self.between();
                self.push(Op::Part {
                    into,
                    value: whole,
                    size: *size,
                    offset: 0,
                });
                let count = self.operand(*count, Uses);
                self.push(Op::Fill {
                    target,
                    value: Operand::register(into),
                    count,
                    size: *size,
                });
            }
            Operation::Let { .. } | Operation::Call { .. } | Operation::Assign(_) => {}
        }
    }

    /// Names the callee of the next call.
    pub(in crate::slayer_script) fn callee(&mut self, callee: NodeId) {
        if let Node::Slot { table, offset } = &self.function.nodes[callee as usize] {
            let table = self.operand(*table, Reader::Uses);
            let Ok(slot) = i32::try_from(*offset) else {
                return self.fail(MachineError::Offset(*offset));
            };
            return self.push(Op::Slot { table, slot });
        }
        let code = self.operand(callee, Reader::Uses);
        let known = self.constant_of(code).and_then(|code| code_of(code).ok());
        if let Some(Code::Function(address)) = known
            && let Some(number) = self.plans.number_of(address)
        {
            return self.push(Op::Function { number });
        }
        self.push(Op::Callee { code });
    }

    /// The call of `inputs`, once its callee is named. A register argument the callee does not
    /// read is not worked out.
    pub(in crate::slayer_script) fn call(
        &mut self,
        inputs: &Inputs<'_>,
        (integer, float): (Option<u32>, Option<u32>),
        leaves: bool,
        own_stack: bool,
    ) {
        let registers: Vec<_> = inputs
            .integers
            .iter()
            .chain(&inputs.floats)
            .map(|node| (*node, Reader::Passes))
            .collect();
        let stack: Vec<_> = inputs
            .stack
            .iter()
            .map(|node| (*node, Reader::Passes))
            .collect();
        let mut call = Call {
            registers: [Operand::NONE; 2 * REGISTER_ARGUMENTS],
            stack: Vec::with_capacity(stack.len()),
            own_stack,
            leaves,
            integer,
            float,
        };
        for (number, (node, reader)) in registers.iter().enumerate() {
            let made = self.made.len();
            let unread = self.here();
            self.push(Op::Unread { argument: 0, to: 0 });
            let operand = self.operand(*node, *reader);
            self.check_before(operand, &registers[number + 1..]);
            self.check_before(operand, &stack);
            call.registers[number] = operand;
            let to = self.here();
            if to == unread + 1 {
                self.listed.code.pop();
            } else {
                self.listed.code[unread as usize] = Op::Unread {
                    argument: number as u32,
                    to,
                };
            }
            self.made.truncate(made);
        }
        for (number, (node, reader)) in stack.iter().enumerate() {
            let operand = self.operand(*node, *reader);
            self.check_before(operand, &stack[number + 1..]);
            call.stack.push(operand);
        }
        self.listed.calls.push(call);
        let number = self.listed.calls.len() as u32 - 1;
        self.push(Op::Call { number });
    }

    pub(in crate::slayer_script) fn give_back(&mut self, rax: NodeId, xmm0: NodeId) {
        let [rax, xmm0] = self.operands([(rax, Reader::Passes), (xmm0, Reader::Passes)]);
        self.push(Op::Return { rax, xmm0 });
    }

    pub(in crate::slayer_script) fn past_end(&mut self, start: u64) {
        self.fail(MachineError::PastEnd(start));
    }

    /// The path variables `moves` set on the way out of a block, each with its register. Every
    /// value is worked out before any is set.
    ///
    /// A path variable that no path into this block set leaves the variable it would set as it
    /// is: the code reads a variable only on the paths that set it. A value the reader cannot
    /// give is passed on as such (see [`Compiler::plain`]), and so is the rest of an address (see
    /// [`Compiler::unless_address_rest`]): any use of it fails.
    pub(in crate::slayer_script) fn moves(&mut self, moves: &[(u32, NodeId)]) {
        let nodes: Vec<_> = moves
            .iter()
            .map(|(_, node)| (*node, Reader::Passes))
            .collect();
        let mut values = Vec::with_capacity(moves.len());
        for (number, (_, node)) in moves.iter().enumerate() {
            let value = self.unless_address_rest(*node, Reader::Passes);
            self.check_before(value, &nodes[number + 1..]);
            values.push(value);
        }
        // A register an earlier move sets is taken before the first one.
        for number in 1..moves.len() {
            if let Ok(from) = values[number].place()
                && moves[..number].iter().any(|(set, _)| *set as usize == from)
            {
                if self.may_be_absent(values[number]) {
                    self.push(Op::Check {
                        value: values[number],
                    });
                }
                let into = self.between();
                self.push(Op::Take {
                    into,
                    from: from as u32,
                });
                values[number] = Operand::register(into);
            }
        }
        let first = self.listed.moves.len() as u32;
        for ((into, node), value) in moves.iter().zip(values) {
            let variable = matches!(self.function.nodes[*node as usize], Node::Var { .. })
                && value.place().is_ok();
            if !(variable && value.place() == Ok(*into as usize)) {
                self.listed.moves.push(Move {
                    into: *into,
                    value,
                    variable,
                });
            }
        }
        let count = self.listed.moves.len() as u32 - first;
        self.push(Op::Moves { first, count });
    }

    /// Decides the way out of a block and, when it sets no path variables (`ways`), takes it.
    pub(in crate::slayer_script) fn branch(
        &mut self,
        flags: NodeId,
        condition: Condition,
        ways: Option<(Place, Place)>,
    ) {
        self.decide(flags, condition);
        let Some((taken, next)) = ways else {
            let compare = self.listed.code.last_mut();
            if let Some(op) = compare
                && let Op::Compare {
                    kind,
                    condition,
                    first,
                    second,
                    size,
                } = *op
            {
                *op = Op::CompareHold {
                    kind,
                    condition,
                    first,
                    second,
                    size,
                };
                return;
            }
            return self.push(Op::Hold);
        };
        let (taken, next) = (self.block(taken), self.block(next));
        if let Some(Op::Compare {
            kind,
            condition,
            first,
            second,
            size,
        }) = self.listed.code.last().copied()
            && let Ok(size) = u8::try_from(size)
        {
            self.listed.code.pop();
            return self.push(Op::CompareBranch {
                kind,
                condition,
                size,
                first,
                second,
                taken,
                next,
            });
        }
        self.push(Op::Hold);
        self.push(Op::Branch { taken, next });
    }

    /// Goes on at the one or the other place after [`Compiler::moves`].
    pub(in crate::slayer_script) fn go(&mut self, taken: Place, next: Place) {
        let (taken, next) = (self.block(taken), self.block(next));
        if let Some(op) = self.listed.code.last_mut()
            && let Op::Moves { first, count } = *op
        {
            *op = Op::MovesBranch {
                first,
                count,
                taken,
                next,
            };
            return;
        }
        self.push(Op::Branch { taken, next });
    }

    pub(in crate::slayer_script) fn go_to(&mut self, place: Place) {
        let block = self.block(place);
        self.push(Op::Goto { block });
    }

    /// The number of the block at `place`; past the last block for a place that has none.
    fn block(&mut self, place: Place) -> u32 {
        let number = place.unwrap_or_else(|start| {
            self.listed.no_blocks.push(start);
            self.blocks + self.listed.no_blocks.len() - 1
        });
        number as u32
    }
}

/// Where the next call of a run goes.
#[derive(Debug, Clone, Copy)]
pub(in crate::slayer_script) enum Callee<'f, 's> {
    /// A function of the table.
    Plan(&'f Plan<'s>),
    /// What the table does not hold, or an entry of a function table.
    Other(Target),
}
