// SPDX-License-Identifier: AGPL-3.0-or-later
//! The machine: runs a function of the table with its arguments, as the client's code runs it.

use std::collections::HashMap;

use nw_content::player_script::{
    Block, End, Function, Node, NodeId, Operation, Piece, PlayerScript, TempKey, VarKey,
};

use super::MachineError;
use super::memory::{Pieces, Spans};
use super::value::{
    Address, Code, Flags, Instruction, ObjectId, QWORD, Region, Value, flags_of, mask,
};

/// The deepest call chain the machine runs (the client's script code calls no deeper than a few
/// tens; a deeper chain is a loop of calls).
const MAX_DEPTH: usize = 256;
/// Integer and float arguments in registers.
const REGISTER_ARGUMENTS: usize = 4;
/// The first argument on the stack.
const FIRST_STACK_ARGUMENT: u8 = 5;
/// The thread id the machine gives the code.
const THREAD_ID: u128 = 1;

/// A call's arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct Arguments {
    /// Integer arguments 1 to 4 (rcx, rdx, r8, r9).
    pub integers: [Value; REGISTER_ARGUMENTS],
    /// Float arguments 1 to 4 (xmm0 to xmm3).
    pub floats: [Value; REGISTER_ARGUMENTS],
    /// Arguments 5 on.
    pub stack: Vec<Value>,
}

impl Arguments {
    /// The given integer arguments, the rest 0.
    #[must_use]
    pub fn integers(given: &[Value]) -> Self {
        let mut integers = [Value::Bits(0); REGISTER_ARGUMENTS];
        for (slot, value) in integers.iter_mut().zip(given) {
            *slot = *value;
        }
        Self {
            integers,
            floats: [Value::Bits(0); REGISTER_ARGUMENTS],
            stack: Vec::new(),
        }
    }
}

/// What a function gave back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Returned {
    /// rax.
    pub integer: Value,
    /// xmm0.
    pub float: Value,
}

impl Returned {
    /// An integer result.
    #[must_use]
    pub const fn integer(value: Value) -> Self {
        Self {
            integer: value,
            float: Value::Bits(0),
        }
    }
}

/// What a call goes to that the table does not hold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    /// The function at `slot` of the table of a host object.
    Slot {
        /// The object.
        object: Address,
        /// The offset in its table.
        slot: i64,
    },
    /// Code of the program the table does not hold (a library function), or an import.
    Code(Code),
}

/// The server side of the script: the host objects and the code the table does not hold.
pub trait Host: Sized {
    /// Reads `size` bytes at `offset` of host object `object`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for a field the host does not have.
    fn read(
        machine: &mut Machine<'_, Self>,
        object: ObjectId,
        offset: i64,
        size: u32,
    ) -> Result<Value, MachineError>;

    /// Writes `value` of `size` bytes at `offset` of host object `object`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for a field the host does not have.
    fn write(
        machine: &mut Machine<'_, Self>,
        object: ObjectId,
        offset: i64,
        size: u32,
        value: Value,
    ) -> Result<(), MachineError>;

    /// Runs a call the table does not hold.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for a call the host does not have.
    fn call(
        machine: &mut Machine<'_, Self>,
        target: Target,
        arguments: &Arguments,
    ) -> Result<Returned, MachineError>;
}

/// The machine: the table, the host, and the memory it keeps.
pub struct Machine<'s, H> {
    script: &'s PlayerScript,
    instructions: Vec<Option<Instruction>>,
    /// The host.
    pub host: H,
    /// The program's data: the table's bytes, and what the code wrote.
    program: Pieces,
    /// The program bytes the machine holds.
    program_held: Spans,
    /// The thread's data.
    pub thread: Pieces,
    heap: Vec<Pieces>,
    frames: HashMap<u32, Pieces>,
    next_frame: u32,
    depth: usize,
}

/// What a running function holds.
struct Run<'f> {
    function: &'f Function,
    frame: u32,
    arguments: &'f Arguments,
    temps: HashMap<TempKey, Value>,
    variables: HashMap<(u64, VarKey), Value>,
    results: HashMap<u64, Returned>,
    /// The function's stack right after each call that got a pointer into it.
    outs: HashMap<u64, Pieces>,
}

impl<'s, H: Host> Machine<'s, H> {
    /// A machine for `script` with `host`; the program's data starts from the table's bytes.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Instruction`] when the table names an instruction the machine
    /// does not run.
    pub fn new(script: &'s PlayerScript, host: H) -> Result<Self, MachineError> {
        let instructions = script
            .texts
            .iter()
            .map(|text| Instruction::of_mnemonic(text))
            .collect();
        let mut machine = Self {
            script,
            instructions,
            host,
            program: Pieces::default(),
            program_held: Spans::default(),
            thread: Pieces::default(),
            heap: Vec::new(),
            frames: HashMap::new(),
            next_frame: 0,
            depth: 0,
        };
        for function in &script.functions {
            for node in &function.nodes {
                if let Node::Op { mnemonic, .. } = node
                    && machine
                        .instructions
                        .get(*mnemonic as usize)
                        .copied()
                        .flatten()
                        .is_none()
                {
                    return Err(MachineError::Instruction(script.text(*mnemonic).to_owned()));
                }
            }
        }
        for data in &script.data {
            let start = data.address as i64;
            machine.program.write_bytes(start, &data.bytes)?;
            let count = u32::try_from(data.bytes.len()).map_err(|_| MachineError::Offset(start))?;
            machine.program_held.add(start, count);
        }
        Ok(machine)
    }

    /// The table.
    #[must_use]
    pub const fn script(&self) -> &'s PlayerScript {
        self.script
    }

    /// New memory of the heap.
    pub fn allocate(&mut self) -> Address {
        let number = u32::try_from(self.heap.len()).unwrap_or(u32::MAX);
        self.heap.push(Pieces::default());
        Address {
            region: Region::Heap(number),
            offset: 0,
        }
    }

    /// Reads `size` bytes at `address`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for memory that does not exist or holds part of an address.
    pub fn read(&mut self, address: Address, size: u32) -> Result<Value, MachineError> {
        match address.region {
            Region::Object(object) => H::read(self, object, address.offset, size),
            Region::Text(text) => {
                let bytes = self.script.text(text).as_bytes();
                let start = usize::try_from(address.offset)
                    .map_err(|_| MachineError::Offset(address.offset))?;
                let mut wide = [0u8; 16];
                for (number, byte) in wide.iter_mut().take(size as usize).enumerate() {
                    *byte = bytes.get(start + number).copied().unwrap_or(0);
                }
                Ok(Value::Bits(u128::from_le_bytes(wide) & mask(size)))
            }
            Region::Program if !self.program_held.holds(address.offset, size) => {
                Err(MachineError::NoProgramBytes(address.offset as u64))
            }
            _ => self.pieces(address.region)?.read(address.offset, size),
        }
    }

    /// Writes `value` of `size` bytes at `address`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for memory that does not exist or cannot be written.
    pub fn write(&mut self, address: Address, size: u32, value: Value) -> Result<(), MachineError> {
        match address.region {
            Region::Object(object) => H::write(self, object, address.offset, size, value),
            Region::Text(_) => Err(MachineError::ReadOnly(address)),
            region => {
                if region == Region::Program {
                    self.program_held.add(address.offset, size);
                }
                self.pieces(region)?.write(address.offset, size, value)
            }
        }
    }

    fn pieces(&mut self, region: Region) -> Result<&mut Pieces, MachineError> {
        match region {
            Region::Frame(frame) => self
                .frames
                .get_mut(&frame)
                .ok_or(MachineError::Gone(region)),
            Region::Heap(number) => self
                .heap
                .get_mut(number as usize)
                .ok_or(MachineError::Gone(region)),
            Region::Program => Ok(&mut self.program),
            Region::Thread => Ok(&mut self.thread),
            Region::Object(_) | Region::Text(_) => Err(MachineError::Gone(region)),
        }
    }

    /// Calls `target` with `arguments`: a function of the table runs here; a table call on an
    /// object of the machine's memory goes to the function its table names; anything else goes
    /// to the host.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the call or anything it runs fails.
    pub fn call(
        &mut self,
        target: Target,
        arguments: &Arguments,
    ) -> Result<Returned, MachineError> {
        match target {
            Target::Code(Code::Function(address)) if self.script.function(address).is_some() => {
                self.run(address, arguments)
            }
            Target::Slot { object, slot } if !matches!(object.region, Region::Object(_)) => {
                let table = self.read(object, QWORD)?.address()?;
                match self.read(table.at(slot), QWORD)? {
                    Value::Code(code) => self.call(Target::Code(code), arguments),
                    Value::Bits(address) => {
                        self.call(Target::Code(Code::Function(address as u64)), arguments)
                    }
                    other => Err(MachineError::NotCode(other)),
                }
            }
            target => H::call(self, target, arguments),
        }
    }

    /// Runs the function at `address` of the table.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the table has no such function, or anything it runs fails.
    pub fn run(&mut self, address: u64, arguments: &Arguments) -> Result<Returned, MachineError> {
        let script = self.script;
        let function = script
            .function(address)
            .ok_or(MachineError::NoFunction(address))?;
        if self.depth >= MAX_DEPTH {
            return Err(MachineError::TooDeep(address));
        }
        let frame = self.next_frame;
        self.next_frame = self.next_frame.wrapping_add(1);
        self.frames.insert(frame, Pieces::default());
        self.depth += 1;
        let mut run = Run {
            function,
            frame,
            arguments,
            temps: HashMap::new(),
            variables: HashMap::new(),
            results: HashMap::new(),
            outs: HashMap::new(),
        };
        let returned = self.blocks(&mut run);
        self.depth -= 1;
        self.frames.remove(&frame);
        returned.map_err(|error| error.within(address))
    }

    fn blocks(&mut self, run: &mut Run<'_>) -> Result<Returned, MachineError> {
        let function = run.function;
        let mut block = Self::block(function, function.address)?;
        loop {
            for operation in &block.operations {
                self.operation(run, operation)?;
            }
            let next = match &block.end {
                End::Return { rax, xmm0 } => {
                    return Ok(Returned {
                        integer: self.value(run, *rax)?,
                        float: self.value(run, *xmm0)?,
                    });
                }
                End::Branch {
                    condition,
                    flags,
                    taken,
                    next,
                } => {
                    if self.flags(run, *flags)?.holds(*condition) {
                        *taken
                    } else {
                        *next
                    }
                }
                End::Goto(Some(next)) => *next,
                End::Goto(None) => return Err(MachineError::PastEnd(block.start)),
                End::Tail {
                    callee,
                    arguments,
                    floats,
                    stack,
                } => {
                    let target = self.target(run, *callee)?;
                    let arguments = self.arguments(run, arguments, floats, stack)?;
                    return self.call(target, &arguments);
                }
            };
            block = Self::block(function, next)?;
        }
    }

    /// The block of `function` that starts at `start` (a block of a conditional jump out of the
    /// function starts at its target, which may lie before the function).
    fn block(function: &Function, start: u64) -> Result<&Block, MachineError> {
        function
            .blocks
            .binary_search_by_key(&start, |block| block.start)
            .map(|index| &function.blocks[index])
            .map_err(|_| MachineError::NoBlock(start))
    }

    fn operation(&mut self, run: &mut Run<'_>, operation: &Operation) -> Result<(), MachineError> {
        match operation {
            Operation::Let { key, value } => {
                let value = self.value(run, *value)?;
                run.temps.insert(*key, value);
            }
            Operation::Call {
                at,
                callee,
                arguments,
                floats,
                stack,
            } => {
                let target = self.target(run, *callee)?;
                let arguments = self.arguments(run, arguments, floats, stack)?;
                let returned = self.call(target, &arguments)?;
                run.results.insert(*at, returned);
                let frame = self.pieces(Region::Frame(run.frame))?.clone();
                run.outs.insert(*at, frame);
            }
            Operation::Store {
                base,
                offset,
                size,
                index,
                scale,
                value,
            } => {
                let address = self.place(run, *base, *offset, *index, *scale)?.address()?;
                let value = self.value(run, *value)?;
                self.write(address, *size, value)?;
            }
            Operation::Copy {
                target,
                source,
                count,
                size,
            } => {
                let (target, source) = (
                    self.value(run, *target)?.address()?,
                    self.value(run, *source)?.address()?,
                );
                let count = i64::try_from(self.value(run, *count)?.bits()?)
                    .map_err(|_| MachineError::Size(*size))?;
                for element in 0..count {
                    let at = element * i64::from(*size);
                    let value = self.read(source.at(at), *size)?;
                    self.write(target.at(at), *size, value)?;
                }
            }
            Operation::Assign(pairs) => {
                let values = pairs
                    .iter()
                    .map(|(_, value)| self.value(run, *value))
                    .collect::<Result<Vec<_>, _>>()?;
                for ((variable, _), value) in pairs.iter().zip(values) {
                    let Node::Var { block, key } = run.function.nodes[*variable as usize] else {
                        return Err(MachineError::NotVariable(*variable));
                    };
                    run.variables.insert((block, key), value);
                }
            }
        }
        Ok(())
    }

    fn target(&mut self, run: &mut Run<'_>, callee: NodeId) -> Result<Target, MachineError> {
        match &run.function.nodes[callee as usize] {
            Node::Slot { object, offset } => Ok(Target::Slot {
                object: self.value(run, *object)?.address()?,
                slot: *offset,
            }),
            _ => match self.value(run, callee)? {
                Value::Code(code) => Ok(Target::Code(code)),
                // An address of the program's code, taken as a value (a callback).
                Value::Address(Address {
                    region: Region::Program,
                    offset,
                }) => Ok(Target::Code(Code::Function(offset as u64))),
                other => Err(MachineError::NotCode(other)),
            },
        }
    }

    fn arguments(
        &mut self,
        run: &mut Run<'_>,
        integers: &[NodeId; REGISTER_ARGUMENTS],
        floats: &[NodeId; REGISTER_ARGUMENTS],
        stack: &[NodeId],
    ) -> Result<Arguments, MachineError> {
        let mut values = |nodes: &[NodeId]| -> Result<Vec<Value>, MachineError> {
            nodes.iter().map(|node| self.value(run, *node)).collect()
        };
        let as_array = |values: Vec<Value>| -> [Value; REGISTER_ARGUMENTS] {
            std::array::from_fn(|number| values.get(number).copied().unwrap_or(Value::Bits(0)))
        };
        Ok(Arguments {
            integers: as_array(values(integers)?),
            floats: as_array(values(floats)?),
            stack: values(stack)?,
        })
    }

    fn flags(&mut self, run: &mut Run<'_>, node: NodeId) -> Result<Flags, MachineError> {
        match self.value(run, node)? {
            Value::Flags(flags) => Ok(flags),
            other => Err(MachineError::NotFlags(other)),
        }
    }

    /// base + offset + index * scale.
    fn place(
        &mut self,
        run: &mut Run<'_>,
        base: NodeId,
        offset: i64,
        index: Option<NodeId>,
        scale: Option<u8>,
    ) -> Result<Value, MachineError> {
        let by = match index {
            Some(index) => {
                let index = self.value(run, index)?.bits()? as i64;
                offset.wrapping_add(index.wrapping_mul(i64::from(scale.unwrap_or(1))))
            }
            None => offset,
        };
        Ok(match self.value(run, base)? {
            Value::Address(address) => Value::Address(address.at(by)),
            Value::Bits(bits) => Value::Bits(bits.wrapping_add(by as u128) & mask(QWORD)),
            other => return Err(MachineError::NotAddress(other)),
        })
    }

    /// Bytes of `pieces` as one value.
    fn joined(&mut self, run: &mut Run<'_>, pieces: &[Piece]) -> Result<Pieces, MachineError> {
        let mut joined = Pieces::default();
        for piece in pieces {
            let value = self.value(run, piece.value)?;
            joined.write(piece.offset, piece.size, value)?;
        }
        Ok(joined)
    }

    fn value(&mut self, run: &mut Run<'_>, node: NodeId) -> Result<Value, MachineError> {
        let function = run.function;
        Ok(match &function.nodes[node as usize] {
            Node::Arg(number) => *run
                .arguments
                .integers
                .get(usize::from(*number).wrapping_sub(1))
                .ok_or(MachineError::NoArgument(*number))?,
            Node::FloatArg(number) => *run
                .arguments
                .floats
                .get(usize::from(*number).wrapping_sub(1))
                .ok_or(MachineError::NoArgument(*number))?,
            Node::StackArg(number) => *run
                .arguments
                .stack
                .get(usize::from(number.wrapping_sub(FIRST_STACK_ARGUMENT)))
                .ok_or(MachineError::NoArgument(*number))?,
            Node::Saved(_) | Node::SavedSpill(_) => Value::Kept,
            Node::Const(value) => Value::Bits(*value),
            Node::Text(text) => Value::Address(Address {
                region: Region::Text(*text),
                offset: 0,
            }),
            Node::Import(text) => Value::Code(Code::Import(*text)),
            Node::Address(address) => Value::Address(Address {
                region: Region::Program,
                offset: *address as i64,
            }),
            Node::Temp(key) => *run.temps.get(key).ok_or(MachineError::NoTemp(key.at))?,
            Node::Result(at) => {
                run.results
                    .get(at)
                    .ok_or(MachineError::NoResult(*at))?
                    .integer
            }
            Node::FloatResult(at) => {
                run.results
                    .get(at)
                    .ok_or(MachineError::NoResult(*at))?
                    .float
            }
            Node::Out { call, slot } => run
                .outs
                .get(call)
                .ok_or(MachineError::NoResult(*call))?
                .read_from(*slot),
            Node::Pointer {
                base,
                offset,
                index,
                scale,
            } => self.place(run, *base, *offset, *index, *scale)?,
            Node::StackPointer(slot) => Value::Address(Address {
                region: Region::Frame(run.frame),
                offset: *slot,
            }),
            Node::Object { start, pieces } => {
                let object = Address {
                    region: Region::Frame(run.frame),
                    offset: *start,
                };
                for piece in pieces {
                    let value = self.value(run, piece.value)?;
                    self.write(object.at(piece.offset), piece.size, value)?;
                }
                Value::Address(object)
            }
            Node::Part {
                value,
                offset,
                size,
            } => self.value(run, *value)?.part(*offset, *size)?,
            Node::Join(pieces) => match pieces.as_slice() {
                [only] if only.offset == 0 => self.value(run, only.value)?.part(0, only.size)?,
                _ => {
                    let end = pieces
                        .iter()
                        .map(|piece| piece.offset + i64::from(piece.size))
                        .max()
                        .unwrap_or(0);
                    let size = u32::try_from(end).map_err(|_| MachineError::Offset(end))?;
                    self.joined(run, pieces)?.read(0, size)?
                }
            },
            Node::Merge { old, new, size } => {
                let new = self.value(run, *new)?.bits()?;
                let old = match self.value(run, *old)? {
                    Value::Bits(bits) => bits,
                    // A byte or word write to a register that held an address leaves no
                    // address.
                    _ => 0,
                };
                Value::Bits(old & !mask(*size) | new & mask(*size))
            }
            Node::Unset => Value::Bits(0),
            Node::Var { block, key } => *run
                .variables
                .get(&(*block, *key))
                .ok_or(MachineError::NoVariable(*block))?,
            Node::ThreadArray => Value::Address(Address {
                region: Region::Thread,
                offset: 0,
            }),
            Node::ThreadId => Value::Bits(THREAD_ID),
            Node::Unread(text) => {
                return Err(MachineError::Unread(self.script.text(*text).to_owned()));
            }
            Node::Flags {
                kind,
                first,
                second,
                size,
            } => {
                let (first, second) = (self.value(run, *first)?, self.value(run, *second)?);
                Value::Flags(flags_of(*kind, first, second, *size)?)
            }
            Node::SignFlags { result, size } => {
                Value::Flags(Flags::of_result(self.value(run, *result)?.bits()?, *size))
            }
            Node::Direct(address) => Value::Code(Code::Function(*address)),
            Node::Slot { .. } => return Err(MachineError::SlotAsValue(node)),
            Node::Load {
                base,
                offset,
                size,
                index,
                scale,
            } => {
                let address = self.place(run, *base, *offset, *index, *scale)?.address()?;
                self.read(address, *size)?
            }
            Node::StackLoad {
                object,
                size,
                index,
                scale,
            } => {
                let object = self.joined(run, object)?;
                let at = match index {
                    Some(index) => {
                        self.value(run, *index)?.bits()? as i64 * i64::from(scale.unwrap_or(1))
                    }
                    None => 0,
                };
                object.read(at, *size)?
            }
            Node::ArrayStore {
                array,
                array_size,
                size,
                index,
                scale,
                value,
            } => {
                let mut stored = Pieces::default();
                stored.write(0, *array_size, self.value(run, *array)?)?;
                let at = match index {
                    Some(index) => {
                        self.value(run, *index)?.bits()? as i64 * i64::from(scale.unwrap_or(1))
                    }
                    None => 0,
                };
                stored.write(at, *size, self.value(run, *value)?)?;
                stored.read(0, *array_size)?
            }
            Node::Op {
                mnemonic,
                size,
                inputs,
            } => {
                let instruction = self
                    .instructions
                    .get(*mnemonic as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| {
                        MachineError::Instruction(self.script.text(*mnemonic).to_owned())
                    })?;
                let mut values = [None; 3];
                for (slot, input) in values.iter_mut().zip(inputs) {
                    if let Some(input) = input {
                        *slot = Some(self.value(run, *input)?);
                    }
                }
                instruction.apply(*size, values)?
            }
            Node::Predicate { condition, flags } => {
                Value::Bits(u128::from(self.flags(run, *flags)?.holds(*condition)))
            }
            Node::Select {
                condition,
                flags,
                chosen,
                kept,
                size,
            } => {
                let picked = if self.flags(run, *flags)?.holds(*condition) {
                    chosen
                } else {
                    kept
                };
                self.value(run, *picked)?.part(0, *size)?
            }
        })
    }
}
