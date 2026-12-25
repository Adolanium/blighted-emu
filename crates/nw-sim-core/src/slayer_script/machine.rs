// SPDX-License-Identifier: AGPL-3.0-or-later
//! The machine: runs a function of the table with its arguments, as the client's code runs it.

pub(super) mod code;
mod cover;
mod registers;

use std::sync::Arc;

use nw_content::player_script::{Condition, FlagKind, Node, PlayerScript};
use serde::{Deserialize, Serialize};

use super::MachineError;
use super::library::{Environment, Library};
use super::memory::{
    ChangedPage, Found, Heap, HeapChanges, Pieces, ProgramPages, Spans, SparePages,
};
use super::plan::{Plan, Plans, REGISTER_ARGUMENTS};
use super::value::{
    Address, Code, Flags, Instruction, ObjectId, QWORD, Region, VECTOR, Value, flags_of,
    holds_of_words, mask,
};
use code::{At, Call, Callee, FIRST_OWN, FRAME, JoinPiece, Move, Op, Operand, THREAD_ID};
pub use cover::{Cover, CoverRun};
use registers::{Cell, Registers, Start};

/// The deepest call chain the machine runs (the client's script code calls no deeper than a few
/// tens; a deeper chain is a loop of calls).
const MAX_DEPTH: usize = 256;
/// The first argument on the stack.
const FIRST_STACK_ARGUMENT: u8 = 5;
/// The most bytes one copy or fill of the client's code writes: far past its largest object, the
/// script template.
const MOST_BYTES: u32 = 1 << 24;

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
pub trait Host: Clone {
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

    /// Whether the host answers `function` the same every time and does nothing else.
    fn is_constant(_function: u64) -> bool {
        false
    }
}

/// The machine: the table, the host, and the memory it keeps. A clone is a new machine with
/// the same memory, so one machine made once (a template) can start many players.
#[derive(Clone)]
pub struct Machine<'s, H> {
    pub(super) script: &'s PlayerScript,
    plans: Arc<Plans<'s>>,
    /// The host.
    pub host: H,
    /// The program's data: the table's bytes of each page the code touched, and what the code
    /// wrote.
    program: ProgramPages,
    /// The program bytes the machine holds.
    program_held: Arc<Spans>,
    /// The spans of [`Machine::program_held`] the code used lately, each at the slot of a page.
    /// A span only grows, so what one held stays held.
    held_lately: [(i64, i64); HELD_LATELY],
    /// The thread's array of thread-local blocks.
    thread: Pieces,
    heap: Heap,
    /// The stack of each function that runs, by its number, the newest last.
    frames: Vec<(u32, Pieces)>,
    spare: SparePages,
    /// The registers of each function that runs ([`Plan::registers`]), the newest last.
    registers: Registers,
    /// The stack arguments of each function that runs, the newest last.
    stack_arguments: Vec<Cell>,
    next_frame: u32,
    /// The functions the code registered to run when the program ends (`atexit`).
    pub exit_functions: Vec<Value>,
    /// The engine's environment of named variables.
    pub environment: Environment,
    /// Runs each function the machine comes to through every block, when set.
    pub cover: Option<Arc<CoverRun>>,
    /// It runs a path that [`Cover`] forced.
    forced: bool,
    /// The blocks it may still run.
    blocks_left: u64,
}

/// How many spans of the program's bytes a machine finds without a search.
const HELD_LATELY: usize = 64;
/// The bits of an address that all bytes of one slot of [`Machine::held_lately`] share the rest of.
const HELD_SLOT_BITS: u32 = 8;

/// What a machine between two runs holds past the one it was cloned from, without its host.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct MachineChanges {
    program: Vec<ChangedPage>,
    heap: HeapChanges,
    thread: Pieces,
    next_frame: u32,
    exit_functions: Vec<Value>,
    environment: Environment,
}

/// The cell of the quick way, or, where that gives [`Cell::EMPTY`], the one of the whole way,
/// which may fail. A macro and not a function: a `Result` of a cell goes through memory, and to
/// read it back takes longer than most operations.
macro_rules! near_or {
    ($near:expr, $whole:expr) => {{
        let near = $near;
        if near.is_empty() { $whole? } else { near }
    }};
}

/// What a running function holds.
struct Run<'f, 's> {
    plans: &'f Plans<'s>,
    plan: &'f Plan<'s>,
    /// Its registers.
    registers: Start,
    /// The first of its stack arguments, and how many it has.
    stack: usize,
    stack_count: usize,
    /// The first operation of the block it runs, or past the last operation before it runs one.
    entered: u32,
    /// What the last test decided.
    decided: bool,
    /// What the test at the end of the block decided.
    held: bool,
    /// Where the next call goes.
    callee: Callee<'f, 's>,
}

/// What a function of the table gives back: rax and xmm0.
type Results = [Cell; 2];

/// Stack argument `number` of `arguments`. One the caller did not give has no value:
/// `FUN_1461ddc10` takes no stack argument and passes the place of the first on as the end of a
/// list.
fn stack_argument(arguments: &[Cell], number: u8) -> Cell {
    arguments
        .get(usize::from(number.wrapping_sub(FIRST_STACK_ARGUMENT)))
        .copied()
        .unwrap_or(Cell::UNSET)
}

impl<'s, H: Host> Machine<'s, H> {
    /// A machine for `script` with `host`; the program's data starts from the table's bytes.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Instruction`] when the table names an instruction the machine
    /// does not run.
    pub fn new(script: &'s PlayerScript, host: H) -> Result<Self, MachineError> {
        let plans = Plans::new(script);
        for function in &script.functions {
            for node in &function.nodes {
                if let Node::Op { mnemonic, .. } = node
                    && plans.instruction(*mnemonic).is_none()
                {
                    return Err(MachineError::Instruction(script.text(*mnemonic).to_owned()));
                }
            }
        }
        let mut machine = Self {
            script,
            plans: Arc::new(plans),
            host,
            program: ProgramPages::default(),
            program_held: Arc::default(),
            held_lately: [(0, 0); HELD_LATELY],
            thread: Pieces::default(),
            heap: Heap::default(),
            frames: Vec::new(),
            spare: SparePages::default(),
            registers: Registers::default(),
            stack_arguments: Vec::new(),
            next_frame: 0,
            exit_functions: Vec::new(),
            environment: Environment::default(),
            cover: None,
            forced: false,
            blocks_left: u64::MAX,
        };
        let mut held = Spans::default();
        for data in script.data.iter() {
            let start = data.address as i64;
            let count = u32::try_from(data.bytes.len()).map_err(|_| MachineError::Offset(start))?;
            held.add(start, count);
        }
        machine.program_held = Arc::new(held);
        // The loader gives the program, the first module with thread-local data, index 0 of
        // the array (its `_tls_index` stays 0), and the thread a block made from the template.
        let block = machine.allocate();
        for (at, bytes) in (0..)
            .step_by(VECTOR as usize)
            .zip(script.thread_template.chunks(VECTOR as usize))
        {
            let mut wide = [0u8; VECTOR as usize];
            wide[..bytes.len()].copy_from_slice(bytes);
            let value = Value::Bits(u128::from_le_bytes(wide));
            machine.write(block.at(at), bytes.len() as u32, value)?;
        }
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
        Address {
            region: Region::Heap(self.heap.allocate()),
            offset: 0,
        }
    }

    /// Shares the memory of this machine with the clones made from here on: a clone holds only
    /// what it changes.
    pub fn share(&mut self) {
        self.heap.share();
        self.program.share();
    }

    /// What this machine holds past `template`, which it was cloned from.
    pub(super) fn changes(&self, template: &Self) -> MachineChanges {
        MachineChanges {
            program: self.program.changes(),
            heap: self.heap.changes(&template.heap),
            thread: self.thread.clone(),
            next_frame: self.next_frame,
            exit_functions: self.exit_functions.clone(),
            environment: self.environment.clone(),
        }
    }

    /// Puts `changes` on this fresh clone of a template; `false`, and nothing changed, when they
    /// come from another template.
    pub(super) fn apply(&mut self, changes: MachineChanges) -> bool {
        if !self.heap.apply(changes.heap) {
            return false;
        }
        self.program.apply(changes.program);
        self.thread = changes.thread;
        self.next_frame = changes.next_frame;
        self.exit_functions = changes.exit_functions;
        self.environment = changes.environment;
        true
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
        // on a forced path another path may still use it
        if address.offset == 0 && (self.forced || self.heap.free(number)) {
            Ok(())
        } else {
            Err(MachineError::Gone(address.region))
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
        if count > MOST_BYTES {
            return Err(MachineError::Size(count));
        }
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
            Region::Heap(number) => self
                .heap
                .range(number, source.offset, count)
                .ok_or(MachineError::Gone(source.region))??,
            Region::Frame(_) | Region::Thread => {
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

    /// What the machine's own memory holds at `address`; `None` where only [`Machine::read`]
    /// tells.
    #[inline]
    fn find(&mut self, address: Address, size: u32) -> Option<Found<'_>> {
        match address.region {
            Region::Heap(number) => self.heap.find(number, address.offset, size),
            Region::Program if self.holds_program(address.offset, size) => {
                self.program.find(address.offset, size)
            }
            Region::Frame(number) => {
                let mut frames = self.frames.iter().rev();
                let (_, stack) = frames.find(|(frame, _)| *frame == number)?;
                stack.find(address.offset, size)
            }
            Region::Thread => self.thread.find(address.offset, size),
            _ => None,
        }
    }

    /// What the machine's own memory holds at `place`; [`Cell::EMPTY`] where only
    /// [`Machine::load`] tells.
    #[inline(always)]
    fn near_load(&mut self, place: Cell, size: u32) -> Cell {
        // A number is an address of the program ([`Value::memory`]).
        let of_number = || {
            Some(Address {
                region: Region::Program,
                offset: i64::try_from(place.word()?).ok()?,
            })
        };
        let Some(address) = place.address().or_else(of_number) else {
            return Cell::EMPTY;
        };
        let value = match self.find(address, size) {
            Some(Found::Bits(bits)) => return Cell::small(bits),
            Some(Found::Whole(value)) => *value,
            None => return Cell::EMPTY,
        };
        self.registers.cell_of(value)
    }

    /// Reads as [`Machine::read`] does, into a register.
    #[inline(never)]
    fn load(&mut self, run: &Run<'_, 's>, place: Cell, size: u32) -> Result<Cell, MachineError> {
        let address = self.memory_at(run, place)?;
        let value = self.read(address, size)?;
        Ok(self.registers.cell_of(value))
    }

    /// Reads `size` bytes at `address`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for memory that does not exist or holds part of an address.
    #[inline]
    pub fn read(&mut self, address: Address, size: u32) -> Result<Value, MachineError> {
        match self.find(address, size) {
            Some(Found::Bits(bits)) => return Ok(Value::Bits(bits.into())),
            Some(Found::Whole(value)) => return Ok(*value),
            None => {}
        }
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
            Region::Program => {
                if !self.holds_program(address.offset, size) {
                    return Err(MachineError::NoProgramBytes(address.offset as u64));
                }
                self.take_program(address.offset, size)?;
                self.program.read(address.offset, size)
            }
            Region::Heap(number) => self
                .heap
                .read(number, address.offset, size)
                .ok_or(MachineError::Gone(address.region))?,
            Region::Frame(_) | Region::Thread => {
                self.pieces(address.region)?.read(address.offset, size)
            }
        }
    }

    /// Writes `value` of `size` bytes at `address`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] for memory that does not exist or cannot be written.
    #[inline]
    pub fn write(&mut self, address: Address, size: u32, value: Value) -> Result<(), MachineError> {
        match address.region {
            Region::Object(object) => H::write(self, object, address.offset, size, value),
            Region::Text(_) => Err(MachineError::ReadOnly(address)),
            Region::Program => {
                self.take_program(address.offset, size)?;
                if !self.holds_program(address.offset, size) {
                    Arc::make_mut(&mut self.program_held).add(address.offset, size);
                }
                self.program.write(address.offset, size, value)
            }
            Region::Heap(number) => self
                .heap
                .write(number, address.offset, size, value)
                .ok_or(MachineError::Gone(address.region))?,
            Region::Frame(number) => {
                let mut frames = self.frames.iter_mut().rev();
                let (_, stack) = frames
                    .find(|(frame, _)| *frame == number)
                    .ok_or(MachineError::Gone(address.region))?;
                self.spare.write(stack, address.offset, size, value)
            }
            Region::Thread => self.thread.write(address.offset, size, value),
        }
    }

    /// Whether the machine holds every one of `size` bytes of the program from `offset`.
    #[inline]
    fn holds_program(&mut self, offset: i64, size: u32) -> bool {
        let lately = &mut self.held_lately[(offset >> HELD_SLOT_BITS) as usize % HELD_LATELY];
        let end = offset + i64::from(size);
        if lately.0 <= offset && end <= lately.1 {
            return true;
        }
        let span = self
            .program_held
            .span_of(offset)
            .filter(|span| end <= span.1);
        if let Some(span) = span {
            *lately = span;
        }
        span.is_some()
    }

    /// Takes the table's bytes of each page of the program's data that `size` bytes from
    /// `offset` touch, before the code first reads or writes there.
    fn take_program(&mut self, offset: i64, size: u32) -> Result<(), MachineError> {
        for (start, end) in self.program.missing(offset, size) {
            self.program.load(start, &[])?;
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
                self.program.load(from, bytes)?;
            }
        }
        Ok(())
    }

    /// The memory of `region` to read.
    fn pieces(&self, region: Region) -> Result<&Pieces, MachineError> {
        match region {
            Region::Frame(number) => self
                .frames
                .iter()
                .rev()
                .find(|(frame, _)| *frame == number)
                .map(|(_, pieces)| pieces),
            Region::Thread => Some(&self.thread),
            Region::Heap(_) | Region::Program | Region::Object(_) | Region::Text(_) => None,
        }
        .ok_or(MachineError::Gone(region))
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
            Target::Code(Code::Function(address)) if self.plans.of(address).is_some() => {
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
                let code = self.code_at(table.at(slot))?;
                self.call(Target::Code(code), arguments)
            }
            target => {
                if let (Some(cover), Target::Code(code)) = (self.cover.clone(), target) {
                    cover.asked(self, code);
                }
                H::call(self, target, arguments)
            }
        }
    }

    /// The code the entry of a function table at `entry` names.
    pub(super) fn code_at(&mut self, entry: Address) -> Result<Code, MachineError> {
        code_of(self.read(entry, QWORD)?)
    }

    /// Runs the function at `address` of the table.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the table has no such function, or anything it runs fails.
    pub fn run(&mut self, address: u64, arguments: &Arguments) -> Result<Returned, MachineError> {
        let plans = Arc::clone(&self.plans);
        let plan = plans.of(address).ok_or(MachineError::NoFunction(address))?;
        self.run_plan(&plans, plan, arguments)
    }

    fn run_plan(
        &mut self,
        plans: &Plans<'s>,
        plan: &Plan<'s>,
        arguments: &Arguments,
    ) -> Result<Returned, MachineError> {
        if self.frames.len() >= MAX_DEPTH {
            return Err(MachineError::TooDeep(plan.function.address));
        }
        if let Some(cover) = self.cover.clone() {
            cover.run(self, plans, plan, arguments);
        }
        let start = self.registers.end();
        let run = self.enter(plans, plan, arguments);
        let [integer, float] = self
            .finish(run)?
            .map(|cell| cell.value(&self.registers, &[]));
        self.registers.drop_from(start);
        Ok(Returned { integer, float })
    }

    /// Starts a run of `plan` with `arguments`.
    fn enter<'f>(
        &mut self,
        plans: &'f Plans<'s>,
        plan: &'f Plan<'s>,
        arguments: &Arguments,
    ) -> Run<'f, 's> {
        let (registers, stack) = (self.registers.end(), self.stack_arguments.len());
        self.registers.add(plan.registers);
        let given = arguments.integers.iter().chain(&arguments.floats);
        for (register, value) in (registers.first..).zip(given) {
            let cell = self.registers.cell_of(*value);
            self.registers.set(register, cell);
        }
        for value in &arguments.stack {
            let cell = self.registers.cell_of(*value);
            self.stack_arguments.push(cell);
        }
        self.start(plans, plan, registers, stack)
    }

    /// Starts a run of `plan`, whose register arguments and stack arguments are in their places,
    /// with a new stack.
    #[inline]
    fn start<'f>(
        &mut self,
        plans: &'f Plans<'s>,
        plan: &'f Plan<'s>,
        registers: Start,
        stack: usize,
    ) -> Run<'f, 's> {
        let frame = self.next_frame;
        self.next_frame = self.next_frame.wrapping_add(1);
        self.frames.push((frame, Pieces::default()));
        let entry = Address {
            region: Region::Frame(frame),
            offset: 0,
        };
        self.registers
            .set(registers.first + FRAME as usize, Cell::of_address(entry));
        for (register, number) in (registers.first + FIRST_OWN as usize..).zip(&plan.stack) {
            let cell = stack_argument(&self.stack_arguments[stack..], *number);
            self.registers.set(register, cell);
        }
        Run {
            plans,
            plan,
            registers,
            stack,
            stack_count: self.stack_arguments.len() - stack,
            entered: u32::MAX,
            decided: false,
            held: false,
            callee: Callee::Plan(plan),
        }
    }

    /// Runs `run` to its end. Its results last as long as the registers of its caller.
    fn finish(&mut self, mut run: Run<'_, 's>) -> Result<Results, MachineError> {
        match self.blocks(&mut run) {
            Ok(results) => Ok(self.exit(&run, results)),
            Err(error) => {
                self.exit(&run, []);
                let block = run.plan.block_at(run.entered);
                Err(error.within(run.plan.function.address, block))
            }
        }
    }

    /// Ends `run`: its stack and its registers are gone, but not what `results` hold.
    #[inline]
    fn exit<const COUNT: usize>(
        &mut self,
        run: &Run<'_, 's>,
        results: [Cell; COUNT],
    ) -> [Cell; COUNT] {
        self.stack_arguments.truncate(run.stack);
        if let Some((_, stack)) = self.frames.pop() {
            self.spare.take(stack);
        }
        self.registers.drop_but(run.registers, results)
    }

    fn blocks(&mut self, run: &mut Run<'_, 's>) -> Result<Results, MachineError> {
        let first = run.plan.first.map_err(MachineError::NoBlock)?;
        let at = self.enter_block(run, run.plan.blocks[first].code)?;
        self.operations::<false>(run, at, 0)?
            .ok_or_else(|| MachineError::PastEnd(run.plan.block_at(run.entered)))
    }

    /// Goes on at the block whose first operation is `at`: the number of that operation.
    #[inline]
    fn enter_block(&mut self, run: &mut Run<'_, 's>, at: u32) -> Result<usize, MachineError> {
        let (listed, next) = (&run.plan.listed, at as usize);
        if next >= listed.code.len() {
            return Err(MachineError::NoBlock(
                listed.no_blocks[next - listed.code.len()],
            ));
        }
        run.entered = at;
        self.blocks_left = self
            .blocks_left
            .checked_sub(1)
            .ok_or_else(|| MachineError::Endless(run.plan.block_at(at)))?;
        Ok(next)
    }

    /// Runs the operations of a part of a block, from `at` to `end`; the way out of the block is
    /// not taken, only held.
    fn run_between(
        &mut self,
        run: &mut Run<'_, 's>,
        at: u32,
        end: u32,
    ) -> Result<Option<Results>, MachineError> {
        self.operations::<true>(run, at as usize, end as usize)
    }

    /// What `operand` holds, set or not.
    #[inline(always)]
    fn cell(&self, run: &Run<'_, 's>, operand: Operand) -> Cell {
        match operand.place() {
            Ok(register) => self.registers.get(run.registers.first + register),
            Err(constant) => run.plan.listed.constants[constant],
        }
    }

    /// What `operand` holds. One nothing set, and the rest of an address, is unset for a reader
    /// that only passes it on; any other read of it fails.
    #[inline]
    fn given(&self, run: &Run<'_, 's>, operand: Operand) -> Result<Cell, MachineError> {
        let cell = self.cell(run, operand);
        if cell.is_empty() {
            return Self::absent(run, operand);
        }
        Ok(cell)
    }

    #[cold]
    fn absent(run: &Run<'_, 's>, operand: Operand) -> Result<Cell, MachineError> {
        match operand.place() {
            Ok(register) if !operand.may_be_unset() && register < run.plan.between => {
                Err(run.plan.absent(register))
            }
            _ => Ok(Cell::UNSET),
        }
    }

    /// The value of a cell of `run`.
    #[inline]
    fn value_of(&self, run: &Run<'_, 's>, cell: Cell) -> Value {
        cell.value(&self.registers, &run.plan.listed.wide)
    }

    /// The value of `operand`, as [`Machine::given`] reads it.
    #[inline]
    fn value(&self, run: &Run<'_, 's>, operand: Operand) -> Result<Value, MachineError> {
        let cell = self.given(run, operand)?;
        Ok(self.value_of(run, cell))
    }

    /// `size` bytes of `operand` from byte `offset`, where [`Cell::part`] does not tell.
    #[inline(never)]
    fn part(
        &mut self,
        run: &Run<'_, 's>,
        operand: Operand,
        offset: i64,
        size: u32,
    ) -> Result<Cell, MachineError> {
        let part = self.value(run, operand)?.part(offset, size)?;
        Ok(self.registers.cell_of(part))
    }

    /// Whether `condition` holds of the flags of an instruction on `first` and `second`.
    #[inline(always)]
    fn compare(
        &self,
        run: &Run<'_, 's>,
        (kind, condition): (FlagKind, Condition),
        first: Operand,
        second: Operand,
        size: u32,
    ) -> Result<bool, MachineError> {
        let words = (self.cell(run, first).word(), self.cell(run, second).word());
        if let (Some(first), Some(second)) = words
            && let Some(holds) = holds_of_words(kind, condition, first, second, size)
        {
            return Ok(holds);
        }
        self.compare_values(run, (kind, condition), first, second, size)
    }

    /// [`Machine::compare`] of any two values.
    #[inline(never)]
    fn compare_values(
        &self,
        run: &Run<'_, 's>,
        (kind, condition): (FlagKind, Condition),
        first: Operand,
        second: Operand,
        size: u32,
    ) -> Result<bool, MachineError> {
        let (first, second) = (self.given(run, first)?, self.given(run, second)?);
        // Two addresses of one region compare as their offsets.
        let words = if first.tag == second.tag {
            kind == FlagKind::Cmp && first.tag.is_address()
        } else {
            matches!(kind, FlagKind::Comiss | FlagKind::Ucomiss)
                && first.is_bits()
                && second.is_bits()
        };
        if words && let Some(holds) = holds_of_words(kind, condition, first.low, second.low, size) {
            return Ok(holds);
        }
        // A test whether an address is 0.
        if kind == FlagKind::Test && first.tag.is_address() && first == second {
            return Flags::default().holds(condition);
        }
        let (first, second) = (self.value_of(run, first), self.value_of(run, second));
        flags_of(kind, first, second, size)?.holds(condition)
    }

    /// The value of `operand`; `None` for the rest of an address.
    #[inline]
    fn unless_rest(
        &self,
        run: &Run<'_, 's>,
        operand: Operand,
    ) -> Result<Option<Value>, MachineError> {
        if let Ok(register) = operand.place()
            && register >= run.plan.between
            && self.cell(run, operand).is_empty()
        {
            return Ok(None);
        }
        self.value(run, operand).map(Some)
    }

    /// Sets a register to `cell`, which is no constant.
    #[inline(always)]
    fn set(&mut self, run: &Run<'_, 's>, register: u32, cell: Cell) {
        self.registers
            .set(run.registers.first + register as usize, cell);
    }

    #[inline]
    fn set_value(&mut self, run: &Run<'_, 's>, register: u32, value: Value) {
        let cell = self.registers.cell_of(value);
        self.set(run, register, cell);
    }

    /// What `operand` holds, to put in a register; [`Cell::EMPTY`] where only [`Machine::taken`]
    /// tells.
    #[inline(always)]
    fn near_taken(&self, run: &Run<'_, 's>, operand: Operand) -> Cell {
        let cell = self.cell(run, operand);
        if cell.is_wide_constant() {
            return Cell::EMPTY;
        }
        cell
    }

    /// What `operand` holds, as [`Machine::given`] reads it, to put in a register.
    #[inline(never)]
    fn taken(&mut self, run: &Run<'_, 's>, operand: Operand) -> Result<Cell, MachineError> {
        let cell = self.given(run, operand)?;
        Ok(self.registers.own(cell, &run.plan.listed.wide))
    }

    /// Sets the path variables `moves`.
    #[inline]
    fn move_all(&mut self, run: &Run<'_, 's>, moves: &[Move]) -> Result<(), MachineError> {
        for set in moves {
            if set.variable && self.cell(run, set.value).is_empty() {
                continue;
            }
            let cell = near_or!(self.near_taken(run, set.value), self.taken(run, set.value));
            self.set(run, set.into, cell);
        }
        Ok(())
    }

    /// Runs operations from number `next` on, until the function returns, or, when it is run in
    /// `PARTS`, up to number `end`.
    fn operations<const PARTS: bool>(
        &mut self,
        run: &mut Run<'_, 's>,
        mut next: usize,
        end: usize,
    ) -> Result<Option<Results>, MachineError> {
        let plan = run.plan;
        let moves_of = |first: u32, count: u32| {
            let first = first as usize;
            &plan.listed.moves[first..first + count as usize]
        };
        loop {
            if PARTS && next == end {
                return Ok(None);
            }
            let op = &plan.listed.code[next];
            next += 1;
            match *op {
                Op::Point {
                    into,
                    base,
                    index,
                    offset,
                    scale,
                } => {
                    let at = &At {
                        base,
                        index,
                        offset,
                        scale,
                    };
                    let place = near_or!(self.near_place(run, at), self.place(run, at));
                    self.set(run, into, place);
                }
                Op::Locate {
                    into,
                    base,
                    index,
                    offset,
                    scale,
                } => {
                    let at = &At {
                        base,
                        index,
                        offset,
                        scale,
                    };
                    let address = self.address(run, at)?;
                    self.set(run, into, Cell::of_address(address));
                }
                Op::Load {
                    into,
                    base,
                    index,
                    offset,
                    scale,
                    size,
                } => {
                    let at = &At {
                        base,
                        index,
                        offset,
                        scale,
                    };
                    let size = size.into();
                    let place = near_or!(self.near_place(run, at), self.place(run, at));
                    let cell = near_or!(self.near_load(place, size), self.load(run, place, size));
                    self.set(run, into, cell);
                }
                Op::Store {
                    value,
                    base,
                    index,
                    offset,
                    scale,
                    size,
                } => {
                    let at = &At {
                        base,
                        index,
                        offset,
                        scale,
                    };
                    let address = self.address(run, at)?;
                    let value = self.value(run, value)?;
                    self.write(address, size.into(), value)?;
                }
                Op::Part {
                    into,
                    value,
                    size,
                    offset,
                } => {
                    let part = near_or!(
                        self.cell(run, value).part(offset.into(), size),
                        self.part(run, value, offset.into(), size)
                    );
                    self.set(run, into, part);
                }
                Op::Rest {
                    into,
                    value,
                    size,
                    offset,
                } => {
                    let part = match self.unless_rest(run, value)? {
                        None => None,
                        Some(Value::Unset) => Some(Value::Unset),
                        Some(whole) => match whole.part(offset.into(), size) {
                            Err(MachineError::PartOfAddress(_)) | Ok(Value::LowAddress(_)) => None,
                            part => Some(part?),
                        },
                    };
                    match part {
                        Some(part) => self.set_value(run, into, part),
                        None => self.registers.clear(run.registers.first + into as usize),
                    }
                }
                Op::Join {
                    into,
                    first,
                    count,
                    size,
                    narrow,
                } => {
                    let pieces = &plan.listed.pieces[first as usize..(first + count) as usize];
                    let bits = if narrow {
                        self.joined_bits(run, pieces)
                    } else {
                        None
                    };
                    match bits {
                        Some(bits) => self.set(run, into, Cell::of_bits(bits)),
                        None => {
                            let value = self.joined(run, pieces, size)?;
                            self.set_value(run, into, value);
                        }
                    }
                }
                Op::Merge {
                    into,
                    old,
                    new,
                    size,
                } => {
                    let old = match self.value(run, old)? {
                        Value::Unset => Value::Bits(0),
                        old => old,
                    };
                    let merged = Value::merged(old, self.value(run, new)?, size)?;
                    self.set_value(run, into, merged);
                }
                Op::Flags {
                    into,
                    kind,
                    first,
                    second,
                    size,
                } => {
                    let (first, second) = (self.value(run, first)?, self.value(run, second)?);
                    let flags = flags_of(kind, first, second, size)?;
                    self.set_value(run, into, Value::Flags(flags));
                }
                Op::SignFlags { into, result, size } => {
                    let flags = Flags::of_value(self.value(run, result)?, size)?;
                    self.set_value(run, into, Value::Flags(flags));
                }
                Op::Apply {
                    into,
                    instruction,
                    size,
                    inputs,
                } => {
                    let size = size.into();
                    let result = near_or!(
                        self.near_applied(run, instruction, size, inputs),
                        self.applied(run, instruction, size, inputs)
                    );
                    self.set(run, into, result);
                }
                Op::Decide { flags, condition } => {
                    run.decided = match self.value(run, flags)? {
                        Value::Flags(flags) => flags.holds(condition)?,
                        other => return Err(MachineError::NotFlags(other)),
                    };
                }
                Op::Compare {
                    kind,
                    condition,
                    first,
                    second,
                    size,
                } => {
                    run.decided = self.compare(run, (kind, condition), first, second, size)?;
                }
                Op::Answer { into } => {
                    self.set(run, into, Cell::small(run.decided.into()));
                }
                Op::Pick {
                    into,
                    chosen,
                    kept,
                    size,
                } => {
                    let picked = if run.decided { chosen } else { kept };
                    let part = near_or!(
                        self.cell(run, picked).part(0, size),
                        self.part(run, picked, 0, size)
                    );
                    self.set(run, into, part);
                }
                Op::Unless { to } => {
                    if !run.decided {
                        next = to as usize;
                    }
                }
                Op::Jump { to } => next = to as usize,
                Op::Check { value } => {
                    self.given(run, value)?;
                }
                Op::CheckAddress { value } => {
                    self.value(run, value)?.address()?;
                }
                Op::Move { into, value } => {
                    let cell = near_or!(self.near_taken(run, value), self.taken(run, value));
                    self.set(run, into, cell);
                }
                Op::Take { into, from } => {
                    let cell = self.registers.get(run.registers.first + from as usize);
                    self.set(run, into, cell);
                }
                Op::Moves { first, count } => self.move_all(run, moves_of(first, count))?,
                Op::Copy {
                    target,
                    source,
                    count,
                    size,
                } => {
                    let target = self.value(run, target)?.address()?;
                    let source = self.value(run, source)?.address()?;
                    let count = self.value(run, count)?.bits()?;
                    self.copy_elements(target, source, count, size)?;
                }
                Op::Fill {
                    target,
                    value,
                    count,
                    size,
                } => {
                    let target = self.value(run, target)?.address()?;
                    let value = self.value(run, value)?;
                    let count = u32::try_from(self.value(run, count)?.bits()?)
                        .ok()
                        .filter(|count| *count <= MOST_BYTES)
                        .ok_or(MachineError::Size(size))?;
                    for element in 0..i64::from(count) {
                        self.write(target.at(element * i64::from(size)), size, value)?;
                    }
                }
                Op::Function { number } => {
                    run.callee = Callee::Plan(run.plans.numbered(number as usize));
                }
                Op::Callee { code } => {
                    let code = code_of(self.value(run, code)?)?;
                    let plan = match code {
                        Code::Function(address) => run.plans.of(address),
                        _ => None,
                    };
                    run.callee = plan.map_or(Callee::Other(Target::Code(code)), Callee::Plan);
                }
                Op::Slot { table, slot } => {
                    let table = self.given(run, table)?;
                    let table = match table.address() {
                        Some(table) => table,
                        None => self.value_of(run, table).memory()?,
                    };
                    let slot = slot.into();
                    run.callee = Callee::Other(Target::Slot { table, slot });
                }
                Op::Unread { argument, to } => {
                    if let Callee::Plan(callee) = run.callee
                        && !callee.reads(argument as usize)
                    {
                        next = to as usize;
                    }
                }
                Op::Call { number } => {
                    let call = &plan.listed.calls[number as usize];
                    let results = self.call_with(run, call)?;
                    if call.leaves {
                        return Ok(Some(results));
                    }
                    for (register, cell) in [call.integer, call.float].into_iter().zip(results) {
                        if let Some(register) = register {
                            self.set(run, register, cell);
                        }
                    }
                }
                Op::Return { rax, xmm0 } => {
                    let results = [rax, xmm0];
                    let mut cells = results.map(|result| self.near_taken(run, result));
                    for (cell, result) in cells.iter_mut().zip(results) {
                        if cell.is_empty() {
                            *cell = self.taken(run, result)?;
                        }
                    }
                    return Ok(Some(cells));
                }
                Op::Hold => run.held = run.decided,
                Op::CompareHold {
                    kind,
                    condition,
                    first,
                    second,
                    size,
                } => {
                    run.held = self.compare(run, (kind, condition), first, second, size)?;
                }
                Op::Branch { taken, next: other } => {
                    next = self.enter_block(run, if run.held { taken } else { other })?;
                }
                Op::MovesBranch {
                    first,
                    count,
                    taken,
                    next: other,
                } => {
                    self.move_all(run, moves_of(first, count))?;
                    if PARTS {
                        return Ok(None);
                    }
                    next = self.enter_block(run, if run.held { taken } else { other })?;
                }
                Op::CompareBranch {
                    kind,
                    condition,
                    size,
                    first,
                    second,
                    taken,
                    next: other,
                } => {
                    let tested = (kind, condition);
                    run.held = self.compare(run, tested, first, second, size.into())?;
                    if PARTS {
                        return Ok(None);
                    }
                    next = self.enter_block(run, if run.held { taken } else { other })?;
                }
                Op::Goto { block } => next = self.enter_block(run, block)?,
                Op::Fail { error } => return Err(plan.listed.errors[error as usize].clone()),
            }
        }
    }

    /// The result of an instruction the scripts run often, on words or on an address and a word;
    /// [`Cell::EMPTY`] where only [`Machine::applied`] tells.
    #[inline(always)]
    fn near_applied(
        &self,
        run: &Run<'_, 's>,
        instruction: Instruction,
        size: u32,
        [first, second, third]: [Operand; 3],
    ) -> Cell {
        if first == Operand::NONE || third != Operand::NONE {
            return Cell::EMPTY;
        }
        let first = self.cell(run, first);
        let second = if second == Operand::NONE {
            None
        } else {
            let second = self.cell(run, second);
            if second.word().is_none() {
                let of_one_region = first.tag.is_address() && first.tag == second.tag;
                if of_one_region && instruction == Instruction::Sub && size == QWORD {
                    return Cell::small(first.low.wrapping_sub(second.low));
                }
                return Cell::EMPTY;
            }
            Some(second.low)
        };
        if let Some(first) = first.word() {
            return instruction
                .apply_words(size, first, second)
                .map_or(Cell::EMPTY, Cell::of_bits);
        }
        match (instruction, second) {
            _ if !first.tag.is_address() || size != QWORD => Cell::EMPTY,
            (Instruction::Add, Some(by)) => first.stepped(by as i64),
            (Instruction::Sub, Some(by)) => first.stepped((by as i64).wrapping_neg()),
            _ => Cell::EMPTY,
        }
    }

    /// The result of an instruction.
    #[inline(never)]
    fn applied(
        &mut self,
        run: &Run<'_, 's>,
        instruction: Instruction,
        size: u32,
        inputs: [Operand; 3],
    ) -> Result<Cell, MachineError> {
        let mut bits = [None; 3];
        let mut all_bits = inputs[0] != Operand::NONE;
        for (slot, input) in bits.iter_mut().zip(inputs) {
            if input != Operand::NONE {
                *slot = self.cell(run, input).bits();
                all_bits &= slot.is_some();
            }
        }
        if all_bits {
            return instruction.apply_bits(size, bits).map(Cell::of_bits);
        }
        let mut values = [None; 3];
        for (slot, input) in values.iter_mut().zip(inputs) {
            if input != Operand::NONE {
                *slot = Some(self.value(run, input)?);
            }
        }
        let result = instruction.apply(size, values)?;
        Ok(self.registers.cell_of(result))
    }

    /// The value `pieces` make when all of them are bits or gone.
    #[inline]
    fn joined_bits(&self, run: &Run<'_, 's>, pieces: &[JoinPiece]) -> Option<u128> {
        pieces.iter().try_fold(0, |joined, piece| {
            let bits = self.cell(run, piece.value).bits()?;
            let shift = piece.offset as u32 * u8::BITS;
            let covered = mask(piece.size);
            Some(joined & !(covered << shift) | (bits & covered) << shift)
        })
    }

    /// The value of `size` bytes `pieces` make, as memory holds it.
    fn joined(
        &self,
        run: &Run<'_, 's>,
        pieces: &[JoinPiece],
        size: u32,
    ) -> Result<Value, MachineError> {
        let mut joined = Pieces::default();
        for piece in pieces {
            match self.unless_rest(run, piece.value)? {
                Some(Value::Unset) if piece.size < QWORD => {}
                Some(value) => joined.write(piece.offset, piece.size, value)?,
                None => {}
            }
        }
        joined.read(0, size)
    }

    /// base + offset + index * scale, when they are an address or bits, and bits;
    /// [`Cell::EMPTY`] where only [`Machine::place`] tells.
    #[inline(always)]
    fn near_place(&self, run: &Run<'_, 's>, at: &At) -> Cell {
        let mut offset = i64::from(at.offset);
        if at.index != Operand::NONE {
            let Some(index) = self.cell(run, at.index).word() else {
                return Cell::EMPTY;
            };
            let by = (index as i64).wrapping_mul(i64::from(at.scale));
            offset = offset.wrapping_add(by);
        }
        self.cell(run, at.base).moved(offset)
    }

    /// base + offset + index * scale.
    #[inline(never)]
    fn place(&mut self, run: &Run<'_, 's>, at: &At) -> Result<Cell, MachineError> {
        let base = self.given(run, at.base)?;
        let mut offset = i64::from(at.offset);
        if at.index != Operand::NONE {
            let index = self.given(run, at.index)?;
            if !index.is_bits() {
                return self.indexed(run, base, index, at);
            }
            let by = (index.low as i64).wrapping_mul(i64::from(at.scale));
            offset = offset.wrapping_add(by);
        }
        let place = base.moved(offset);
        if place.is_empty() {
            return Err(MachineError::NotAddress(self.value_of(run, base)));
        }
        Ok(place)
    }

    /// The memory at base + offset + index * scale.
    #[inline]
    fn address(&mut self, run: &Run<'_, 's>, at: &At) -> Result<Address, MachineError> {
        let place = near_or!(self.near_place(run, at), self.place(run, at));
        self.memory_at(run, place)
    }

    /// The memory `place` names.
    #[inline]
    fn memory_at(&self, run: &Run<'_, 's>, place: Cell) -> Result<Address, MachineError> {
        match place.address() {
            Some(address) => Ok(address),
            None => self.value_of(run, place).memory(),
        }
    }

    /// The place of an index that is no bits.
    #[cold]
    fn indexed(
        &mut self,
        run: &Run<'_, 's>,
        base: Cell,
        index: Cell,
        at: &At,
    ) -> Result<Cell, MachineError> {
        let (base, index) = (self.value_of(run, base), self.value_of(run, index));
        if at.scale != 1 {
            return Err(MachineError::NotBits(index));
        }
        // With no scale the base and the index add as an add does: the address may be either, or
        // come of both.
        let sum = Instruction::Add.apply(QWORD, [Some(base), Some(index), None])?;
        let place = sum.moved(at.offset.into())?;
        Ok(self.registers.cell_of(place))
    }

    /// Copies `count` elements of `size` bytes from `source` to `target`.
    fn copy_elements(
        &mut self,
        target: Address,
        source: Address,
        count: u128,
        size: u32,
    ) -> Result<(), MachineError> {
        let total = u32::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(size))
            .ok_or(MachineError::Size(size))?;
        // `rep movs` copies element by element from the start: a target that starts inside the
        // source reads elements it wrote (the repeated-element fill).
        if total > MOST_BYTES {
            return Err(MachineError::Size(total));
        }
        let overlaps_forward = target.region == source.region
            && source.offset < target.offset
            && target.offset < source.offset + i64::from(total);
        if !overlaps_forward {
            return self.copy_bytes(target, source, total);
        }
        for at in (0..i64::from(total)).step_by(size as usize) {
            let value = self.read(source.at(at), size)?;
            self.write(target.at(at), size, value)?;
        }
        Ok(())
    }

    /// Makes `call`, whose callee is named.
    fn call_with(&mut self, run: &Run<'_, 's>, call: &Call) -> Result<Results, MachineError> {
        let plans = run.plans;
        let plan = match run.callee {
            Callee::Plan(plan) => Some(plan),
            Callee::Other(Target::Slot { table, slot })
                if !matches!(table.region, Region::Object(_)) =>
            {
                // An entry that cannot be read fails below, after the arguments.
                match self.code_at(table.at(slot)) {
                    Ok(Code::Function(address)) => plans.of(address),
                    _ => None,
                }
            }
            Callee::Other(_) => None,
        };
        if let Some(plan) = plan
            && self.cover.is_none()
        {
            let (registers, stack) = (self.registers.end(), self.stack_arguments.len());
            let mut passed = self.pass(run, call, plan, registers.first);
            if passed.is_ok() && self.frames.len() >= MAX_DEPTH {
                passed = Err(MachineError::TooDeep(plan.function.address));
            }
            if let Err(error) = passed {
                self.registers.drop_from(registers);
                self.stack_arguments.truncate(stack);
                return Err(error);
            }
            let run = self.start(plans, plan, registers, stack);
            return self.finish(run);
        }
        let mut arguments = Arguments {
            integers: [Value::Unset; REGISTER_ARGUMENTS],
            floats: [Value::Unset; REGISTER_ARGUMENTS],
            stack: Vec::with_capacity(call.stack.len()),
        };
        let registers = arguments.integers.iter_mut().chain(&mut arguments.floats);
        for (number, (value, operand)) in registers.zip(call.registers).enumerate() {
            if !matches!(run.callee, Callee::Plan(callee) if !callee.reads(number)) {
                *value = self.value(run, operand)?;
            }
        }
        for operand in &call.stack {
            arguments.stack.push(self.value(run, *operand)?);
        }
        if call.own_stack {
            let own = &self.stack_arguments[run.stack..run.stack + run.stack_count];
            let past = own.iter().skip(call.stack.len());
            arguments
                .stack
                .extend(past.map(|cell| self.value_of(run, *cell)));
        }
        let returned = match run.callee {
            Callee::Plan(plan) => self.run_plan(plans, plan, &arguments),
            Callee::Other(target) => self.call(target, &arguments),
        }?;
        Ok([returned.integer, returned.float].map(|value| self.registers.cell_of(value)))
    }

    /// Puts the arguments of `call` in the registers from `first` on, which are those of `plan`,
    /// and in the stack arguments.
    #[inline]
    fn pass(
        &mut self,
        run: &Run<'_, 's>,
        call: &Call,
        plan: &Plan<'s>,
        first: usize,
    ) -> Result<(), MachineError> {
        self.registers.add(plan.registers);
        let known = matches!(run.callee, Callee::Plan(_));
        for (number, operand) in call.registers.iter().enumerate() {
            if plan.reads(number) {
                let cell = near_or!(self.near_taken(run, *operand), self.taken(run, *operand));
                self.registers.set(first + number, cell);
            } else if !known {
                // Only the entry of the function table told what it reads.
                self.given(run, *operand)?;
            }
        }
        for operand in &call.stack {
            let cell = near_or!(self.near_taken(run, *operand), self.taken(run, *operand));
            self.stack_arguments.push(cell);
        }
        if call.own_stack {
            let end = run.stack + run.stack_count;
            let from = (run.stack + call.stack.len()).min(end);
            self.stack_arguments.extend_from_within(from..end);
        }
        Ok(())
    }
}

/// The code `value` names: code, or an address of the program's code, taken as a value (a
/// callback) or held as a number in the program's data.
pub(super) fn code_of(value: Value) -> Result<Code, MachineError> {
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
    use nw_content::player_script::{Block, End, Function, Operation, Register, VarKey};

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

    /// A host with no objects whose every call gives 1.
    #[derive(Clone)]
    struct OneHost;

    impl Host for OneHost {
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
            _: Target,
            _: &Arguments,
        ) -> Result<Returned, MachineError> {
            Ok(Returned::integer(Value::Bits(1)))
        }
    }

    fn script_of(functions: Vec<Function>) -> PlayerScript {
        PlayerScript {
            functions,
            ..PlayerScript::default()
        }
    }

    fn one_block(address: u64, nodes: Vec<Node>, operations: Vec<Operation>, end: End) -> Function {
        Function {
            address,
            nodes,
            blocks: vec![Block {
                start: address,
                operations,
                end,
            }],
        }
    }

    fn load(base: u32) -> Node {
        Node::Load {
            base,
            offset: 0,
            size: QWORD,
            index: None,
            scale: None,
        }
    }

    fn on_object() -> Value {
        Value::Address(Address {
            region: Region::Object(9),
            offset: 0,
        })
    }

    /// The value of the way a select does not take is not worked out: its read would fail.
    #[test]
    fn a_select_works_out_the_way_it_takes_only() {
        const KEPT: u128 = 0x1_0000_0007;
        let nodes = vec![
            /* 0 */ Node::Arg(1),
            /* 1 */ load(0),
            /* 2 */ Node::Const(KEPT),
            /* 3 */ Node::Arg(2),
            /* 4 */
            Node::Flags {
                kind: FlagKind::Test,
                first: 3,
                second: 3,
                size: 4,
            },
            /* 5 */
            Node::Select {
                condition: Condition::Ne,
                flags: 4,
                chosen: 1,
                kept: 2,
                size: 4,
            },
        ];
        let end = End::Return { rax: 5, xmm0: 2 };
        let script = script_of(vec![one_block(FUNCTION, nodes, Vec::new(), end)]);
        let mut machine = Machine::new(&script, OneHost).unwrap();
        let mut run = |taken| {
            let arguments = Arguments::integers(&[on_object(), Value::Bits(taken)]);
            machine.run(FUNCTION, &arguments)
        };
        assert_eq!(run(0).unwrap().integer, Value::Bits(7), "its low bytes");
        assert!(run(1).is_err());
    }

    /// An argument the callee does not read is not worked out; one it reads is, and a call the
    /// host answers reads all.
    #[test]
    fn an_argument_the_callee_does_not_read_is_not_worked_out() {
        const CALLEE: u64 = FUNCTION + 0x100;
        const OUTSIDE: u64 = FUNCTION + 0x200;
        let caller = |callee, read: [u32; 4]| {
            let nodes = vec![
                /* 0 */ Node::Arg(1),
                /* 1 */ load(0),
                /* 2 */ Node::Const(5),
                /* 3 */ Node::Direct(callee),
                /* 4 */ Node::Result(FUNCTION),
                /* 5 */ Node::Unset,
            ];
            let call = Operation::Call {
                at: FUNCTION,
                callee: 3,
                arguments: read,
                floats: [5; 4],
                stack: Vec::new(),
            };
            one_block(FUNCTION, nodes, vec![call], End::Return { rax: 4, xmm0: 5 })
        };
        let callee = || {
            let end = End::Return { rax: 0, xmm0: 0 };
            one_block(CALLEE, vec![Node::Arg(2)], Vec::new(), end)
        };
        let returned = |caller| {
            let script = script_of(vec![caller, callee()]);
            let mut machine = Machine::new(&script, OneHost).unwrap();
            machine.run(FUNCTION, &Arguments::integers(&[on_object()]))
        };
        let unread = returned(caller(CALLEE, [1, 2, 1, 2])).unwrap();
        assert_eq!(unread.integer, Value::Bits(5));
        assert!(returned(caller(CALLEE, [2, 1, 2, 2])).is_err());
        assert!(returned(caller(OUTSIDE, [2, 2, 2, 1])).is_err());
        let outside = returned(caller(OUTSIDE, [2; 4])).unwrap();
        assert_eq!(outside.integer, Value::Bits(1));
    }

    /// Path variables set at once take the values from before, also when two change places, and
    /// one nothing set leaves the other as it is.
    #[test]
    fn path_variables_are_set_at_once() {
        const NEXT: u64 = FUNCTION + 0x10;
        const LAST: u64 = FUNCTION + 0x20;
        let variable = |block, number| Node::Var {
            block,
            key: VarKey::Register(Register::General(number)),
        };
        let nodes = vec![
            /* 0 */ variable(NEXT, 0),
            /* 1 */ variable(NEXT, 1),
            /* 2 */ Node::Const(3),
            /* 3 */ Node::Const(4),
            /* 4 */ variable(NEXT, 2),
        ];
        let block = |start, pairs, next| Block {
            start,
            operations: vec![Operation::Assign(pairs)],
            end: End::Goto(Some(next)),
        };
        let blocks = vec![
            block(FUNCTION, vec![(0, 2), (1, 3)], NEXT),
            block(NEXT, vec![(0, 1), (1, 0), (0, 4)], LAST),
            Block {
                start: LAST,
                operations: Vec::new(),
                end: End::Return { rax: 0, xmm0: 1 },
            },
        ];
        let script = script_of(vec![Function {
            address: FUNCTION,
            nodes,
            blocks,
        }]);
        let mut machine = Machine::new(&script, OneHost).unwrap();
        let returned = machine.run(FUNCTION, &Arguments::integers(&[])).unwrap();
        assert_eq!(returned.integer, Value::Bits(4));
        assert_eq!(returned.float, Value::Bits(3));
    }

    /// A value nothing set fails with its own error, before a later input is worked out.
    #[test]
    fn a_value_nothing_set_names_itself() {
        const NEXT: u64 = FUNCTION + 0x10;
        let nodes = vec![
            /* 0 */ Node::Result(NEXT),
            /* 1 */ Node::Arg(1),
            /* 2 */ load(1),
            /* 3 */
            Node::Flags {
                kind: FlagKind::Cmp,
                first: 0,
                second: 2,
                size: 4,
            },
            /* 4 */
            Node::Predicate {
                condition: Condition::E,
                flags: 3,
            },
        ];
        let script = script_of(vec![one_block(
            FUNCTION,
            nodes,
            Vec::new(),
            End::Return { rax: 4, xmm0: 4 },
        )]);
        let mut machine = Machine::new(&script, OneHost).unwrap();
        let error = machine
            .run(FUNCTION, &Arguments::integers(&[on_object()]))
            .unwrap_err();
        assert_eq!(
            error,
            MachineError::NoResult(NEXT).within(FUNCTION, FUNCTION)
        );
        assert!(machine.registers.is_empty() && machine.stack_arguments.is_empty());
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

    /// The machine keeps the spans it used lately: a write that makes one longer counts at once,
    /// and a byte past it is still one the program does not hold.
    #[test]
    fn a_read_of_the_program_knows_what_it_holds() {
        const START: i64 = 0x1_4a00_0000;
        let script = script_of(Vec::new());
        let mut machine = Machine::new(&script, OneHost).unwrap();
        let at = |offset| Address {
            region: Region::Program,
            offset: START + offset,
        };
        let past = |offset| Err(MachineError::NoProgramBytes((START + offset) as u64));
        machine.write(at(0), QWORD, Value::Bits(5)).unwrap();
        assert_eq!(machine.read(at(0), QWORD), Ok(Value::Bits(5)));
        assert_eq!(machine.read(at(4), QWORD), past(4));
        machine.write(at(8), QWORD, Value::Bits(6)).unwrap();
        assert_eq!(machine.read(at(4), QWORD), Ok(Value::Bits(6 << 32)));
        assert_eq!(machine.read(at(9), QWORD), past(9));
    }
}
