// SPDX-License-Identifier: AGPL-3.0-or-later
//! The machine: runs a function of the table with its arguments, as the client's code runs it.

use std::collections::{HashMap, HashSet};

use nw_content::player_script::{
    Block, End, Function, Node, NodeId, Operation, Piece, PlayerScript, TempKey, VarKey,
};

use super::MachineError;
use super::library::{Environment, Library};
use super::memory::{Pieces, Spans};
use super::value::{
    Address, Code, Flags, Instruction, ObjectId, QWORD, Region, VECTOR, Value, flags_of, mask,
};

/// The deepest call chain the machine runs (the client's script code calls no deeper than a few
/// tens; a deeper chain is a loop of calls).
const MAX_DEPTH: usize = 256;
/// Integer and float arguments in registers.
const REGISTER_ARGUMENTS: usize = 4;
/// The first argument on the stack.
const FIRST_STACK_ARGUMENT: u8 = 5;
/// The bytes of a piece of the program's data the machine takes from the table at once.
const PROGRAM_PIECE: u32 = VECTOR;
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
    /// The function at `slot` of a function table the host has.
    Slot {
        /// The table.
        table: Address,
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

/// The machine: the table, the host, and the memory it keeps. A clone is a new machine with
/// the same memory, so one machine made once (a template) can start many players.
#[derive(Clone)]
pub struct Machine<'s, H> {
    script: &'s PlayerScript,
    instructions: Vec<Option<Instruction>>,
    /// The host.
    pub host: H,
    /// The program's data: the table's bytes of each piece the code touched
    /// ([`PROGRAM_PIECE`] bytes from a multiple of it), and what the code wrote.
    program: Pieces,
    /// The start of each piece of the program's data the machine took from the table.
    program_taken: HashSet<i64>,
    /// The program bytes the machine holds.
    program_held: Spans,
    /// The thread's array of thread-local blocks.
    thread: Pieces,
    /// The heap: each allocation, `None` once freed.
    heap: Vec<Option<Pieces>>,
    frames: HashMap<u32, Pieces>,
    next_frame: u32,
    depth: usize,
    /// The functions the code registered to run when the program ends (`atexit`).
    pub exit_functions: Vec<Value>,
    /// The engine's environment of named variables.
    pub environment: Environment,
}

/// What a running function holds.
struct Run<'f> {
    function: &'f Function,
    /// The block it runs.
    block: u64,
    frame: u32,
    arguments: &'f Arguments,
    temps: HashMap<TempKey, Value>,
    variables: HashMap<(u64, VarKey), Value>,
    results: HashMap<u64, Returned>,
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
            program_taken: HashSet::new(),
            thread: Pieces::default(),
            heap: Vec::new(),
            frames: HashMap::new(),
            next_frame: 0,
            depth: 0,
            exit_functions: Vec::new(),
            environment: Environment::default(),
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
            let count = u32::try_from(data.bytes.len()).map_err(|_| MachineError::Offset(start))?;
            machine.program_held.add(start, count);
        }
        // The loader gives the program, the first module with thread-local data, index 0 of
        // the array (its `_tls_index` stays 0), and the thread a block made from the template.
        let block = machine.allocate();
        machine
            .pieces(block.region)?
            .write_bytes(0, &script.thread_template)?;
        machine.thread.write(0, QWORD, Value::Address(block))?;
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
        self.heap.push(Some(Pieces::default()));
        Address {
            region: Region::Heap(number),
            offset: 0,
        }
    }

    /// Frees the heap memory at `address` (its start).
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Gone`] for memory that is no heap allocation or is freed.
    pub fn free(&mut self, address: Address) -> Result<(), MachineError> {
        let Region::Heap(number) = address.region else {
            return Err(MachineError::Gone(address.region));
        };
        match self.heap.get_mut(number as usize) {
            Some(memory @ Some(_)) if address.offset == 0 => {
                *memory = None;
                Ok(())
            }
            _ => Err(MachineError::Gone(address.region)),
        }
    }

    /// The bytes of the C string at `address`, without its 0.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for memory that does not exist or holds no bytes.
    pub fn c_string(&mut self, address: Address) -> Result<Vec<u8>, MachineError> {
        let mut bytes = Vec::new();
        loop {
            let at =
                i64::try_from(bytes.len()).map_err(|_| MachineError::Offset(address.offset))?;
            match self.read(address.at(at), 1)?.bits()? {
                0 => return Ok(bytes),
                byte => bytes.push(byte as u8),
            }
        }
    }

    /// Writes `count` bytes of `byte` from `target`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for memory that does not exist or cannot be written.
    pub fn fill_bytes(
        &mut self,
        target: Address,
        byte: u8,
        count: u32,
    ) -> Result<(), MachineError> {
        let pattern = u128::from_le_bytes([byte; VECTOR as usize]);
        let mut at = 0;
        while at < count {
            let size = (count - at).min(VECTOR);
            self.write(
                target.at(i64::from(at)),
                size,
                Value::Bits(pattern & mask(size)),
            )?;
            at += size;
        }
        Ok(())
    }

    /// Copies `count` bytes from `source` to `target` as memory holds them (whole values, and
    /// the inside bytes of bits across an end); bytes no write covers are 0. The source is read
    /// whole before the first write, so the two may overlap.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for memory that does not exist, or an end that cuts an address.
    pub fn copy_bytes(
        &mut self,
        target: Address,
        source: Address,
        count: u32,
    ) -> Result<(), MachineError> {
        let values = match source.region {
            Region::Heap(_) | Region::Frame(_) | Region::Thread => {
                self.pieces(source.region)?.range(source.offset, count)?
            }
            // Memory the machine reads through its owner (a text, the host, the program's held
            // bytes): read a qword at a time.
            Region::Text(_) | Region::Object(_) | Region::Program => {
                let mut values = Vec::new();
                let mut at = 0;
                while at < count {
                    let size = (count - at).min(QWORD);
                    let value = self.read(source.at(i64::from(at)), size)?;
                    values.push((i64::from(at), size, value));
                    at += size;
                }
                values
            }
        };
        self.fill_bytes(target, 0, count)?;
        for (at, size, value) in values {
            self.write(target.at(at), size, value)?;
        }
        Ok(())
    }

    /// The id of the thread the code runs on.
    #[must_use]
    pub const fn thread_id(&self) -> u128 {
        THREAD_ID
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
            Region::Program => {
                self.take_program(address.offset, size)?;
                self.program.read(address.offset, size)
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
                    self.take_program(address.offset, size)?;
                    self.program_held.add(address.offset, size);
                }
                self.pieces(region)?.write(address.offset, size, value)
            }
        }
    }

    /// Takes the table's bytes of each piece of the program's data that `size` bytes from
    /// `offset` touch, before the code first reads or writes there.
    fn take_program(&mut self, offset: i64, size: u32) -> Result<(), MachineError> {
        let piece = i64::from(PROGRAM_PIECE);
        let first = offset.div_euclid(piece) * piece;
        for start in (first..offset + i64::from(size)).step_by(PROGRAM_PIECE as usize) {
            if !self.program_taken.insert(start) {
                continue;
            }
            let end = start + piece;
            let data = &self.script.data;
            let after = data.partition_point(|run| (run.address as i64) < end);
            for run in &data[..after] {
                let run_start = run.address as i64;
                let run_end = run_start + run.bytes.len() as i64;
                if run_end <= start {
                    continue;
                }
                let (from, to) = (start.max(run_start), end.min(run_end));
                let bytes = &run.bytes[(from - run_start) as usize..(to - run_start) as usize];
                self.program.write_bytes(from, bytes)?;
            }
        }
        Ok(())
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
                .and_then(Option::as_mut)
                .ok_or(MachineError::Gone(region)),
            Region::Program => Ok(&mut self.program),
            Region::Thread => Ok(&mut self.thread),
            Region::Object(_) | Region::Text(_) => Err(MachineError::Gone(region)),
        }
    }

    /// Calls `target` with `arguments`: a function of the table or of the library
    /// ([`Library`]) runs here; a call through a function table of the machine's memory goes to
    /// the function the table names; anything else goes to the host.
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
            Target::Code(Code::Function(address)) if let Some(library) = Library::at(address) => {
                library.run(self, arguments)
            }
            Target::Code(Code::Library(library)) => library.run(self, arguments),
            Target::Code(Code::Import(text))
                if let Some(library) = Library::import(self.script.text(text)) =>
            {
                library.run(self, arguments)
            }
            Target::Slot { table, slot } if !matches!(table.region, Region::Object(_)) => {
                let code = code_of(self.read(table.at(slot), QWORD)?)?;
                self.call(Target::Code(code), arguments)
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
            block: address,
            frame,
            arguments,
            temps: HashMap::new(),
            variables: HashMap::new(),
            results: HashMap::new(),
        };
        let returned = self.blocks(&mut run);
        self.depth -= 1;
        self.frames.remove(&frame);
        returned.map_err(|error| error.within(address, run.block))
    }

    fn blocks(&mut self, run: &mut Run<'_>) -> Result<Returned, MachineError> {
        let function = run.function;
        let mut block = Self::block(function, function.address)?;
        loop {
            // The path variables are set on the way out: the end reads the values from before.
            let (moves, body) = match block.operations.split_last() {
                Some((moves @ Operation::Assign(_), body)) => (Some(moves), body),
                _ => (None, block.operations.as_slice()),
            };
            for operation in body {
                self.operation(run, operation)?;
            }
            let next = match &block.end {
                End::Return { rax, xmm0 } => {
                    return Ok(Returned {
                        integer: self.passed(run, *rax)?,
                        float: self.passed(run, *xmm0)?,
                    });
                }
                End::Branch {
                    condition,
                    flags,
                    taken,
                    next,
                } => {
                    if self.flags(run, *flags)?.holds(*condition)? {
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
                    own_stack,
                } => {
                    let target = self.target(run, *callee)?;
                    let mut arguments = self.arguments(run, arguments, floats, stack)?;
                    if *own_stack {
                        arguments
                            .stack
                            .extend(run.arguments.stack.iter().skip(stack.len()));
                    }
                    return self.call(target, &arguments);
                }
            };
            if let Some(moves) = moves {
                self.operation(run, moves)?;
            }
            block = Self::block(function, next)?;
            run.block = block.start;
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
            }
            Operation::Store {
                base,
                offset,
                size,
                index,
                scale,
                value,
            } => {
                let address = self.place(run, *base, *offset, *index, *scale)?.memory()?;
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
                let total = u32::try_from(self.value(run, *count)?.bits()?)
                    .ok()
                    .and_then(|count| count.checked_mul(*size))
                    .ok_or(MachineError::Size(*size))?;
                // `rep movs` copies element by element from the start: a target that starts
                // inside the source reads elements it wrote (the repeated-element fill).
                let overlaps_forward = target.region == source.region
                    && source.offset < target.offset
                    && target.offset < source.offset + i64::from(total);
                if overlaps_forward {
                    for at in (0..i64::from(total)).step_by(*size as usize) {
                        let value = self.read(source.at(at), *size)?;
                        self.write(target.at(at), *size, value)?;
                    }
                } else {
                    self.copy_bytes(target, source, total)?;
                }
            }
            Operation::Fill {
                target,
                value,
                count,
                size,
            } => {
                let target = self.value(run, *target)?.address()?;
                let value = self.value(run, *value)?.part(0, *size)?;
                let count = i64::try_from(self.value(run, *count)?.bits()?)
                    .map_err(|_| MachineError::Size(*size))?;
                for element in 0..count {
                    self.write(target.at(element * i64::from(*size)), *size, value)?;
                }
            }
            Operation::Assign(pairs) => {
                // A path variable that no path into this block set leaves the variable it would
                // set as it is: the code reads a variable only on the paths that set it. A value
                // the reader cannot give is passed on as such (see `passed`), and so is the rest
                // of an address (see `address_rest`): any use of it fails.
                let values = pairs
                    .iter()
                    .map(|(_, value)| match run.function.nodes[*value as usize] {
                        Node::Var { block, key } if !run.variables.contains_key(&(block, key)) => {
                            Ok(None)
                        }
                        _ => Ok(Some(
                            self.unless_address_rest(run, *value, Self::passed)?
                                .unwrap_or(Value::Unset),
                        )),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                for ((variable, _), value) in pairs.iter().zip(values) {
                    let Node::Var { block, key } = run.function.nodes[*variable as usize] else {
                        return Err(MachineError::NotVariable(*variable));
                    };
                    if let Some(value) = value {
                        run.variables.insert((block, key), value);
                    }
                }
            }
        }
        Ok(())
    }

    fn target(&mut self, run: &mut Run<'_>, callee: NodeId) -> Result<Target, MachineError> {
        match &run.function.nodes[callee as usize] {
            Node::Slot { table, offset } => Ok(Target::Slot {
                table: self.value(run, *table)?.memory()?,
                slot: *offset,
            }),
            _ => Ok(Target::Code(code_of(self.value(run, callee)?)?)),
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
            nodes.iter().map(|node| self.passed(run, *node)).collect()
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

    /// A value passed to a callee or back to the caller. A register the function never set,
    /// also through a path variable no path into the block set, is passed as such: the table's
    /// reader checked that no function of the table uses it where it matters. So is a stack
    /// slot's piece no path into the block set: `FUN_1424896b0` writes the byte of a stack
    /// argument at `rsp+0x20` on one path only (`0x142489e27`) and carries the slot on to its
    /// end (`0x142489f19`), which reads it no more.
    fn passed(&mut self, run: &mut Run<'_>, node: NodeId) -> Result<Value, MachineError> {
        let function = run.function;
        match &function.nodes[node as usize] {
            Node::Unread(_) => Ok(Value::Unset),
            Node::Var { block, key } if !run.variables.contains_key(&(*block, *key)) => {
                Ok(Value::Unset)
            }
            Node::Join(pieces) => self.join(run, pieces, Self::passed),
            _ => self.value(run, node),
        }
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
        let mut base = self.value(run, base)?;
        let by = match index {
            Some(index) => {
                let index = self.value(run, index)?;
                if scale.unwrap_or(1) == 1 && !matches!(index, Value::Bits(_)) {
                    // With no scale the base and the index add as an add does: the address may
                    // be either, or come of both.
                    base = Instruction::Add.apply(QWORD, [Some(base), Some(index), None])?;
                    offset
                } else {
                    let index = index.bits()? as i64;
                    offset.wrapping_add(index.wrapping_mul(i64::from(scale.unwrap_or(1))))
                }
            }
            None => offset,
        };
        Ok(match base {
            Value::Address(address) => Value::Address(address.at(by)),
            Value::Bits(bits) => Value::Bits(bits.wrapping_add(by as u128) & mask(QWORD)),
            other => return Err(MachineError::NotAddress(other)),
        })
    }

    /// The bytes of `pieces`. The rest of an address (see `unless_address_rest`) is gone from
    /// them, as the rest of an address a write covers in part is gone from the machine's memory
    /// ([`Pieces::write`]), and so is a piece of fewer than eight bytes that holds an unset
    /// value: `FUN_1423f22d0` passes the eight bytes at `rsp+0x20` as a stack argument after a
    /// byte store there, where one path left a float at `rsp+0x24` and another nothing, and its
    /// callee reads the byte.
    /// The value `pieces` make, each piece's value as `value_of` gives it.
    fn join(
        &mut self,
        run: &mut Run<'_>,
        pieces: &[Piece],
        value_of: fn(&mut Self, &mut Run<'_>, NodeId) -> Result<Value, MachineError>,
    ) -> Result<Value, MachineError> {
        if let [only] = pieces
            && only.offset == 0
        {
            return value_of(self, run, only.value)?.part(0, only.size);
        }
        let end = pieces
            .iter()
            .map(|piece| piece.offset + i64::from(piece.size))
            .max()
            .unwrap_or(0);
        let size = u32::try_from(end).map_err(|_| MachineError::Offset(end))?;
        self.joined(run, pieces, value_of)?.read(0, size)
    }

    fn joined(
        &mut self,
        run: &mut Run<'_>,
        pieces: &[Piece],
        value_of: fn(&mut Self, &mut Run<'_>, NodeId) -> Result<Value, MachineError>,
    ) -> Result<Pieces, MachineError> {
        let mut joined = Pieces::default();
        for piece in pieces {
            match self.unless_address_rest(run, piece.value, value_of)? {
                Some(Value::Unset) if piece.size < QWORD => {}
                Some(value) => joined.write(piece.offset, piece.size, value)?,
                None => {}
            }
        }
        Ok(joined)
    }

    /// The value of `node` as `value_of` gives it (a part of a value passed as such is one
    /// too: `FUN_1423f22d0` carries bytes 1 to 3 of a stack slot it set on one path only, at
    /// `0x1423f249d`), or `None` when it is the rest of an address:
    /// some bytes of an address that a smaller store left in a stack slot on one path into a
    /// block (`FUN_1423f22d0` stores a pointer at `rsp+0x20`, then on one path a float there,
    /// and passes the slot's eight bytes as a stack argument whose callee reads four).
    fn unless_address_rest(
        &mut self,
        run: &mut Run<'_>,
        node: NodeId,
        value_of: fn(&mut Self, &mut Run<'_>, NodeId) -> Result<Value, MachineError>,
    ) -> Result<Option<Value>, MachineError> {
        if let Node::Part {
            value,
            offset,
            size,
        } = run.function.nodes[node as usize]
        {
            // A part of a part: the rest of a rest is one too (`FUN_1423ed7d0` stores a byte over
            // a pointer at `rsp+0x20` and reads the four bytes at `rsp+0x24` on a later path).
            return match self.unless_address_rest(run, value, value_of)? {
                None => Ok(None),
                Some(Value::Unset) => Ok(Some(Value::Unset)),
                Some(whole) => match whole.part(offset, size) {
                    Err(MachineError::PartOfAddress(_)) | Ok(Value::LowAddress(_)) => Ok(None),
                    part => part.map(Some),
                },
            };
        }
        value_of(self, run, node).map(Some)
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
            Node::Part {
                value,
                offset,
                size,
            } => self.value(run, *value)?.part(*offset, *size)?,
            Node::Join(pieces) => self.join(run, pieces, Self::value)?,
            // A small write to a register no path into the block set (`mov al, 1` at
            // `0x1423fefa5`, after the path from `0x1423ff0f4`): the bytes it keeps are bytes
            // never written ([`Node::Unset`]).
            Node::Merge { old, new, size } => {
                let old = match self.passed(run, *old)? {
                    Value::Unset => Value::Bits(0),
                    old => old,
                };
                Value::merged(old, self.value(run, *new)?, *size)?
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
                Value::Flags(Flags::of_value(self.value(run, *result)?, *size)?)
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
                let address = self.place(run, *base, *offset, *index, *scale)?.memory()?;
                self.read(address, *size)?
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
                Value::Bits(u128::from(self.flags(run, *flags)?.holds(*condition)?))
            }
            Node::Select {
                condition,
                flags,
                chosen,
                kept,
                size,
            } => {
                let picked = if self.flags(run, *flags)?.holds(*condition)? {
                    chosen
                } else {
                    kept
                };
                self.value(run, *picked)?.part(0, *size)?
            }
        })
    }
}

/// The code `value` names: code, or an address of the program's code, taken as a value (a
/// callback) or held as a number in the program's data.
fn code_of(value: Value) -> Result<Code, MachineError> {
    match value {
        Value::Code(code) => Ok(code),
        Value::Address(Address {
            region: Region::Program,
            offset,
        }) => Ok(Code::Function(offset as u64)),
        Value::Bits(address) => Ok(Code::Function(address as u64)),
        other => Err(MachineError::NotCode(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FUNCTION: u64 = 0x1_4141_31a0;

    #[test]
    fn a_callee_is_code_a_program_address_or_a_number() {
        let program = Value::Address(Address {
            region: Region::Program,
            offset: FUNCTION as i64,
        });
        for value in [
            Value::Code(Code::Function(FUNCTION)),
            program,
            Value::Bits(u128::from(FUNCTION)),
        ] {
            assert_eq!(code_of(value), Ok(Code::Function(FUNCTION)));
        }
        let heap = Value::Address(Address {
            region: Region::Heap(0),
            offset: 0,
        });
        assert_eq!(code_of(heap), Err(MachineError::NotCode(heap)));
    }

    #[test]
    fn a_number_used_as_an_address_is_the_program_s() {
        assert_eq!(
            Value::Bits(u128::from(FUNCTION)).memory(),
            Ok(Address {
                region: Region::Program,
                offset: FUNCTION as i64,
            })
        );
    }
}
