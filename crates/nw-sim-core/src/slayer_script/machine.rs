// SPDX-License-Identifier: AGPL-3.0-or-later
//! The machine: runs a function of the table with its arguments, as the client's code runs it.

mod cover;

use std::sync::Arc;

use nw_content::player_script::{Node, NodeId, Operation, Piece, PlayerScript};
use serde::{Deserialize, Serialize};

use super::MachineError;
use super::library::{Environment, Library};
use super::memory::{Heap, HeapChanges, Pieces, ProgramPages, Spans};
use super::plan::{Exit, Inputs, Place, Plan, PlannedBlock, Plans, REGISTER_ARGUMENTS, Step};
pub use cover::{Cover, CoverRun};

use super::value::{
    Address, Code, Flags, Instruction, ObjectId, QWORD, Region, VECTOR, Value, flags_of, mask,
};

/// The deepest call chain the machine runs (the client's script code calls no deeper than a few
/// tens; a deeper chain is a loop of calls).
const MAX_DEPTH: usize = 256;
/// The first argument on the stack.
const FIRST_STACK_ARGUMENT: u8 = 5;
/// The most bytes one copy or fill of the client's code writes: far past its largest object, the
/// script template.
const MOST_BYTES: u32 = 1 << 24;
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
    /// The thread's array of thread-local blocks.
    thread: Pieces,
    heap: Heap,
    /// The stack of each function that runs, by its number, the newest last.
    frames: Vec<(u32, Pieces)>,
    /// The cells of each function that runs ([`Plan::cells`]), the newest last; `None` until the
    /// function sets one.
    cells: Vec<Option<Value>>,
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

/// What a machine between two runs holds past the one it was cloned from, without its host.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct MachineChanges {
    program: Vec<((u32, i64), Pieces)>,
    heap: HeapChanges,
    thread: Pieces,
    next_frame: u32,
    exit_functions: Vec<Value>,
    environment: Environment,
}

/// What a running function holds.
struct Run<'f, 's> {
    plans: &'f Plans<'s>,
    plan: &'f Plan<'s>,
    /// The first of its cells.
    cells: usize,
    /// The block it runs.
    block: u64,
    frame: u32,
    arguments: &'f Arguments,
}

/// How a block ended.
enum Left {
    /// The run goes on there.
    To(Place),
    /// The function gave this back.
    Returned(Returned),
}

/// The block of `plan` at `place`.
fn block_at<'p, 's>(
    plan: &'p Plan<'s>,
    place: Place,
) -> Result<&'p PlannedBlock<'s>, MachineError> {
    match place {
        Ok(number) => Ok(&plan.blocks[number]),
        Err(start) => Err(MachineError::NoBlock(start)),
    }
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
            thread: Pieces::default(),
            heap: Heap::default(),
            frames: Vec::new(),
            cells: Vec::new(),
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
            Region::Program => {
                if !self.program_held.holds(address.offset, size) {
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
    pub fn write(&mut self, address: Address, size: u32, value: Value) -> Result<(), MachineError> {
        match address.region {
            Region::Object(object) => H::write(self, object, address.offset, size, value),
            Region::Text(_) => Err(MachineError::ReadOnly(address)),
            Region::Program => {
                self.take_program(address.offset, size)?;
                if !self.program_held.holds(address.offset, size) {
                    Arc::make_mut(&mut self.program_held).add(address.offset, size);
                }
                self.program.write(address.offset, size, value)
            }
            Region::Heap(number) => self
                .heap
                .write(number, address.offset, size, value)
                .ok_or(MachineError::Gone(address.region))?,
            region @ (Region::Frame(_) | Region::Thread) => {
                self.pieces_mut(region)?.write(address.offset, size, value)
            }
        }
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

    /// The memory of `region` to write.
    fn pieces_mut(&mut self, region: Region) -> Result<&mut Pieces, MachineError> {
        match region {
            Region::Frame(number) => self
                .frames
                .iter_mut()
                .rev()
                .find(|(frame, _)| *frame == number)
                .map(|(_, pieces)| pieces),
            Region::Thread => Some(&mut self.thread),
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
        let address = plan.function.address;
        if self.frames.len() >= MAX_DEPTH {
            return Err(MachineError::TooDeep(address));
        }
        if let Some(cover) = self.cover.clone() {
            cover.run(self, plans, plan, arguments);
        }
        let mut run = self.enter(plans, plan, arguments);
        let returned = self.blocks(&mut run);
        self.exit(&run);
        returned.map_err(|error| error.within(address, run.block))
    }

    /// Starts a run of `plan`: its stack and its cells.
    fn enter<'f>(
        &mut self,
        plans: &'f Plans<'s>,
        plan: &'f Plan<'s>,
        arguments: &'f Arguments,
    ) -> Run<'f, 's> {
        let frame = self.next_frame;
        self.next_frame = self.next_frame.wrapping_add(1);
        self.frames.push((frame, Pieces::default()));
        let cells = self.cells.len();
        self.cells.resize(cells + plan.cells, None);
        Run {
            plans,
            plan,
            cells,
            block: plan.function.address,
            frame,
            arguments,
        }
    }

    /// Ends `run`: its stack and its cells are gone.
    fn exit(&mut self, run: &Run<'_, 's>) {
        self.cells.truncate(run.cells);
        self.frames.pop();
    }

    fn blocks(&mut self, run: &mut Run<'_, 's>) -> Result<Returned, MachineError> {
        let plan = run.plan;
        let mut block = block_at(plan, plan.first)?;
        let mut moved = Vec::new();
        loop {
            run.block = block.start;
            self.blocks_left = self
                .blocks_left
                .checked_sub(1)
                .ok_or(MachineError::Endless(block.start))?;
            for step in &block.steps {
                self.step(run, step)?;
            }
            let next = match self.leave(run, block)? {
                Left::To(next) => next,
                Left::Returned(returned) => return Ok(returned),
            };
            self.set_variables(run, block, &mut moved)?;
            block = block_at(plan, next)?;
        }
    }

    /// Runs one operation of a block.
    #[inline]
    fn step(&mut self, run: &mut Run<'_, 's>, step: &Step<'s>) -> Result<(), MachineError> {
        match step {
            Step::Let { cell, value } => {
                let value = self.value(run, *value)?;
                if let Some(cell) = cell {
                    self.cells[run.cells + *cell as usize] = Some(value);
                }
            }
            Step::Call {
                integer,
                float,
                inputs,
            } => {
                let returned = self.call_with(run, inputs, None)?;
                for (cell, value) in [(integer, returned.integer), (float, returned.float)] {
                    if let Some(cell) = cell {
                        self.cells[run.cells + *cell as usize] = Some(value);
                    }
                }
            }
            Step::Memory(operation) => self.memory_operation(run, operation)?,
        }
        Ok(())
    }

    /// Where the run goes from the end of `block`.
    #[inline]
    fn leave(
        &mut self,
        run: &mut Run<'_, 's>,
        block: &PlannedBlock<'s>,
    ) -> Result<Left, MachineError> {
        Ok(match &block.exit {
            Exit::Return { rax, xmm0 } => Left::Returned(Returned {
                integer: self.passed(run, *rax)?,
                float: self.passed(run, *xmm0)?,
            }),
            Exit::Branch {
                condition,
                flags,
                taken,
                next,
            } => Left::To(if self.flags(run, *flags)?.holds(*condition)? {
                *taken
            } else {
                *next
            }),
            Exit::Goto(Some(next)) => Left::To(*next),
            Exit::Goto(None) => return Err(MachineError::PastEnd(block.start)),
            Exit::Tail { inputs, own_stack } => {
                let own = own_stack.then_some(&run.arguments.stack);
                Left::Returned(self.call_with(run, inputs, own)?)
            }
        })
    }

    /// Sets the path variables on the way out of `block`; `moved` is room for their values.
    ///
    /// A path variable that no path into this block set leaves the variable it would set as it
    /// is: the code reads a variable only on the paths that set it. A value the reader cannot
    /// give is passed on as such (see `passed`), and so is the rest of an address (see
    /// `unless_address_rest`): any use of it fails.
    #[inline]
    fn set_variables(
        &mut self,
        run: &mut Run<'_, 's>,
        block: &PlannedBlock<'s>,
        moved: &mut Vec<(usize, Value)>,
    ) -> Result<(), MachineError> {
        moved.clear();
        for (cell, value) in &block.moves {
            let value = if matches!(run.plan.function.nodes[*value as usize], Node::Var { .. }) {
                self.cell(run, *value)
            } else {
                Some(
                    self.unless_address_rest(run, *value, Self::passed)?
                        .unwrap_or(Value::Unset),
                )
            };
            if let Some(value) = value {
                moved.push((run.cells + *cell as usize, value));
            }
        }
        for (cell, value) in moved.drain(..) {
            self.cells[cell] = Some(value);
        }
        Ok(())
    }

    /// The value in the cell of `node`; `None` where nothing set it yet, or for a node with no
    /// cell.
    fn cell(&self, run: &Run<'_, 's>, node: NodeId) -> Option<Value> {
        self.cells[run.cells + run.plan.cell(node)?]
    }

    /// Calls what `inputs` names; `own_stack` is the caller's own stack arguments where the
    /// callee gets those past its own.
    fn call_with(
        &mut self,
        run: &mut Run<'_, 's>,
        inputs: &Inputs<'_>,
        own_stack: Option<&Vec<Value>>,
    ) -> Result<Returned, MachineError> {
        let target = self.target(run, inputs.callee)?;
        let plans = run.plans;
        let plan = match target {
            Target::Code(Code::Function(address)) => plans.of(address),
            _ => None,
        };
        let read = plan.map_or(
            ([true; REGISTER_ARGUMENTS], [true; REGISTER_ARGUMENTS]),
            |plan| (plan.integers, plan.floats),
        );
        let mut registers = |nodes: &[NodeId; REGISTER_ARGUMENTS],
                             read: [bool; REGISTER_ARGUMENTS]| {
            let mut values = [Value::Unset; REGISTER_ARGUMENTS];
            for ((value, node), _) in values
                .iter_mut()
                .zip(nodes)
                .zip(read)
                .filter(|(_, read)| *read)
            {
                *value = self.passed(run, *node)?;
            }
            Ok::<_, MachineError>(values)
        };
        let mut arguments = Arguments {
            integers: registers(&inputs.integers, read.0)?,
            floats: registers(&inputs.floats, read.1)?,
            stack: Vec::new(),
        };
        for node in inputs.stack {
            arguments.stack.push(self.passed(run, *node)?);
        }
        if let Some(own) = own_stack {
            arguments.stack.extend(own.iter().skip(inputs.stack.len()));
        }
        match plan {
            Some(plan) => self.run_plan(plans, plan, &arguments),
            None => self.call(target, &arguments),
        }
    }

    /// Runs a store, a copy or a fill.
    fn memory_operation(
        &mut self,
        run: &mut Run<'_, 's>,
        operation: &Operation,
    ) -> Result<(), MachineError> {
        match operation {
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
                if total > MOST_BYTES {
                    return Err(MachineError::Size(total));
                }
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
                let count = u32::try_from(self.value(run, *count)?.bits()?)
                    .ok()
                    .filter(|count| *count <= MOST_BYTES)
                    .ok_or(MachineError::Size(*size))?;
                for element in 0..i64::from(count) {
                    self.write(target.at(element * i64::from(*size)), *size, value)?;
                }
            }
            // A plan has these as steps of their own.
            Operation::Let { .. } | Operation::Call { .. } | Operation::Assign(_) => {}
        }
        Ok(())
    }

    fn target(&mut self, run: &mut Run<'_, 's>, callee: NodeId) -> Result<Target, MachineError> {
        match &run.plan.function.nodes[callee as usize] {
            Node::Slot { table, offset } => Ok(Target::Slot {
                table: self.value(run, *table)?.memory()?,
                slot: *offset,
            }),
            _ => Ok(Target::Code(code_of(self.value(run, callee)?)?)),
        }
    }

    /// A value passed to a callee or back to the caller. A register the function never set,
    /// also through a path variable no path into the block set, is passed as such: the table's
    /// reader checked that no function of the table uses it where it matters. So is a stack
    /// slot's piece no path into the block set: `FUN_1424896b0` writes the byte of a stack
    /// argument at `rsp+0x20` on one path only (`0x142489e27`) and carries the slot on to its
    /// end (`0x142489f19`), which reads it no more.
    fn passed(&mut self, run: &mut Run<'_, 's>, node: NodeId) -> Result<Value, MachineError> {
        let function = run.plan.function;
        match &function.nodes[node as usize] {
            Node::Unread(_) => Ok(Value::Unset),
            Node::Var { .. } => Ok(self.cell(run, node).unwrap_or(Value::Unset)),
            Node::Join(pieces) => self.join(run, pieces, Self::passed),
            _ => self.value(run, node),
        }
    }

    fn flags(&mut self, run: &mut Run<'_, 's>, node: NodeId) -> Result<Flags, MachineError> {
        match self.value(run, node)? {
            Value::Flags(flags) => Ok(flags),
            other => Err(MachineError::NotFlags(other)),
        }
    }

    /// base + offset + index * scale.
    fn place(
        &mut self,
        run: &mut Run<'_, 's>,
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
        run: &mut Run<'_, 's>,
        pieces: &[Piece],
        value_of: fn(&mut Self, &mut Run<'_, 's>, NodeId) -> Result<Value, MachineError>,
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
        run: &mut Run<'_, 's>,
        pieces: &[Piece],
        value_of: fn(&mut Self, &mut Run<'_, 's>, NodeId) -> Result<Value, MachineError>,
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
        run: &mut Run<'_, 's>,
        node: NodeId,
        value_of: fn(&mut Self, &mut Run<'_, 's>, NodeId) -> Result<Value, MachineError>,
    ) -> Result<Option<Value>, MachineError> {
        if let Node::Part {
            value,
            offset,
            size,
        } = run.plan.function.nodes[node as usize]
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

    #[inline]
    fn value(&mut self, run: &mut Run<'_, 's>, node: NodeId) -> Result<Value, MachineError> {
        if let Some(value) = self.cell(run, node) {
            return Ok(value);
        }
        self.worked_out(run, node)
    }

    /// The value of a node that no cell holds.
    fn worked_out(&mut self, run: &mut Run<'_, 's>, node: NodeId) -> Result<Value, MachineError> {
        let function = run.plan.function;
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
            // one the caller did not give has no value: `FUN_1461ddc10` takes no stack argument and
            // passes the place of the first on as the end of a list
            Node::StackArg(number) => run
                .arguments
                .stack
                .get(usize::from(number.wrapping_sub(FIRST_STACK_ARGUMENT)))
                .copied()
                .unwrap_or(Value::Unset),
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
            Node::Temp(key) => return Err(MachineError::NoTemp(key.at)),
            Node::Result(at) | Node::FloatResult(at) => return Err(MachineError::NoResult(*at)),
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
            Node::Var { block, .. } => return Err(MachineError::NoVariable(*block)),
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
                let instruction = run.plans.instruction(*mnemonic).ok_or_else(|| {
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
