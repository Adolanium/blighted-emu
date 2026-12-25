// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a script can ask of the host, found by running it: with a [`Cover`], a machine that
//! comes to a function runs it on a copy of itself through each of its blocks, whatever the
//! branches say, so each call is made with the objects it is really made on. A branch on a
//! constant answer (is this the server) goes one way only.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use nw_content::player_script::{HostCall, Node, NodeId};
use rustc_hash::{FxHashMap, FxHashSet};

use super::code::Callee;
use super::registers::Cell;
use super::{Arguments, Host, Machine, Run, Target};
use crate::slayer_script::MachineError;
use crate::slayer_script::memory::Pieces;
use crate::slayer_script::plan::{Exit, Place, Plan, Plans, Step};
use crate::slayer_script::value::{Code, ObjectId};

/// How many times a function is run through while blocks of it are still not reached: each time
/// it comes with other arguments.
const MOST_TRIES: u32 = 16;
/// How many of these may start on a forced path, whose objects are not what a real run leaves.
const MOST_FORCED_TRIES: u32 = 8;
/// The blocks one call may run on a forced path, where a loop may never end.
const MOST_BLOCKS: u64 = 20_000;
/// The addresses of the program. A forced path can call a number that is none of them.
const PROGRAM: Range<u64> = 0x1_4000_0000..0x1_5000_0000;

/// What a script was seen to do on every path, for all machines that share it.
#[derive(Debug)]
pub struct Cover {
    /// When it stops, and whether it did.
    ends: Instant,
    ended: AtomicBool,
    functions: Mutex<FxHashMap<u64, Reached>>,
    calls: Mutex<BTreeMap<HostCall, BTreeSet<u64>>>,
    settings: Mutex<BTreeSet<i64>>,
    fields: Mutex<BTreeSet<NoField>>,
}

/// A field a function asked for that the host's object does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NoField {
    /// The function.
    pub function: u64,
    /// The field.
    pub offset: i64,
    /// The object.
    pub object: ObjectId,
}

/// The runs of one start of the script under a [`Cover`], and what they really came to: a
/// forced path does not count.
#[derive(Debug)]
pub struct CoverRun {
    cover: Arc<Cover>,
    functions: Mutex<FxHashSet<u64>>,
    calls: Mutex<BTreeSet<HostCall>>,
    /// Functions, and the first float each call gave one of them, as bits.
    watch: &'static [u64],
    watched: Mutex<BTreeSet<u32>>,
}

impl CoverRun {
    /// Runs of a start that `cover` watches, with the calls of the functions `watch`.
    #[must_use]
    pub fn new(cover: Arc<Cover>, watch: &'static [u64]) -> Self {
        Self {
            cover,
            functions: Mutex::default(),
            calls: Mutex::default(),
            watch,
            watched: Mutex::default(),
        }
    }

    /// The functions of the script the runs came to, and the calls of the host they made.
    #[must_use]
    pub fn came_to(&self) -> BTreeSet<HostCall> {
        let functions = locked(&self.functions);
        let functions = functions.iter().copied().map(HostCall::Function);
        functions.chain(locked(&self.calls).clone()).collect()
    }

    /// The first float (xmm1) each call gave a watched function.
    #[must_use]
    pub fn watched(&self) -> Vec<f32> {
        let watched = locked(&self.watched);
        watched.iter().map(|bits| f32::from_bits(*bits)).collect()
    }

    /// The machine asks the host for `code`.
    pub(super) fn asked<H: Host>(&self, machine: &Machine<'_, H>, code: Code) {
        if let Some(call) = call_of(machine, code) {
            locked(&self.cover.calls).entry(call.clone()).or_default();
            if !machine.forced {
                locked(&self.calls).insert(call);
            }
        }
    }

    /// The machine comes to the function of `plan`.
    pub(super) fn run<'s, H: Host>(
        &self,
        machine: &mut Machine<'s, H>,
        plans: &Plans<'s>,
        plan: &Plan<'s>,
        arguments: &Arguments,
    ) {
        if !machine.forced {
            locked(&self.functions).insert(plan.function.address);
            if self.watch.contains(&plan.function.address)
                && let Ok(float) = arguments.floats[1].float()
            {
                locked(&self.watched).insert(float.to_bits());
            }
        }
        self.cover.run(machine, plans, plan, arguments);
    }
}

#[derive(Debug, Default)]
struct Reached {
    blocks: FxHashSet<u64>,
    tries: u32,
}

/// A way of a branch that a path did not take: its first block, and the registers and the stack of
/// the function there. What the script's objects hold is what the paths before it left: they
/// stay (nothing is freed), and only which calls are made counts.
struct Fork {
    next: Place,
    registers: Vec<Cell>,
    stack: Pieces,
    constant: FxHashSet<u32>,
}

/// The path that runs: the machine, its next block, and the cells that hold a constant answer.
struct Path<'m, 's, H> {
    machine: &'m mut Machine<'s, H>,
    next: Place,
    constant: FxHashSet<u32>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The call of `code` as the table lists it; `None` for a number that is no code.
fn call_of<H: Host>(machine: &Machine<'_, H>, code: Code) -> Option<HostCall> {
    match code {
        Code::Function(address) => PROGRAM
            .contains(&address)
            .then_some(HostCall::Function(address)),
        Code::Import(text) => Some(HostCall::Import(machine.script.text(text).to_owned())),
        Code::Library(_) => None,
    }
}

impl Cover {
    /// A cover that runs no function through after `ends`.
    #[must_use]
    pub fn new(ends: Instant) -> Self {
        Self {
            ends,
            ended: AtomicBool::new(false),
            functions: Mutex::default(),
            calls: Mutex::default(),
            settings: Mutex::default(),
            fields: Mutex::default(),
        }
    }

    /// Whether its time is over.
    #[must_use]
    pub fn is_over(&self) -> bool {
        let over = Instant::now() >= self.ends;
        self.ended.fetch_or(over, Ordering::Relaxed) || over
    }

    /// Whether it left something out because its time was over.
    #[must_use]
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    /// The calls of the host, and the functions that made each of them without an answer.
    #[must_use]
    pub fn calls(&self) -> BTreeMap<HostCall, BTreeSet<u64>> {
        locked(&self.calls).clone()
    }

    /// The settings of the client the host does not name.
    #[must_use]
    pub fn unnamed_settings(&self) -> BTreeSet<i64> {
        locked(&self.settings).clone()
    }

    /// The fields the host's objects do not have.
    #[must_use]
    pub fn no_fields(&self) -> BTreeSet<NoField> {
        locked(&self.fields).clone()
    }

    /// A path of the function at `address` stopped at `error`, or a function it called did.
    fn stopped<H: Host>(&self, machine: &Machine<'_, H>, address: u64, error: &MachineError) {
        let (mut address, mut error) = (address, error);
        while let MachineError::In {
            function, source, ..
        } = error
        {
            (address, error) = (*function, source);
        }
        match error {
            MachineError::NoField { object, offset } => {
                locked(&self.fields).insert(NoField {
                    function: address,
                    offset: *offset,
                    object: *object,
                });
            }
            MachineError::NoSetting(at) => {
                locked(&self.settings).insert(*at);
            }
            MachineError::NoCall(Target::Code(code)) => {
                if let Some(call) = call_of(machine, *code) {
                    locked(&self.calls).entry(call).or_default().insert(address);
                }
            }
            _ => {}
        }
    }

    /// Whether to run the function of `plan` through once more.
    fn takes(&self, plan: &Plan<'_>, forced: bool) -> bool {
        if self.is_over() {
            return false;
        }
        let most = if forced {
            MOST_FORCED_TRIES
        } else {
            MOST_TRIES
        };
        let mut functions = locked(&self.functions);
        let reached = functions.entry(plan.function.address).or_default();
        let takes = reached.tries < most && reached.blocks.len() < plan.blocks.len();
        reached.tries += u32::from(takes);
        takes
    }

    /// Runs the function of `plan` with `arguments` through each of its blocks. `machine` goes on
    /// after it, so it runs on a copy; on a forced path it runs on `machine` itself, so no path
    /// holds more than one copy.
    fn run<'s, H: Host>(
        &self,
        machine: &mut Machine<'s, H>,
        plans: &Plans<'s>,
        plan: &Plan<'s>,
        arguments: &Arguments,
    ) {
        if !self.takes(plan, machine.forced) {
            return;
        }
        if machine.forced {
            self.run_blocks(machine, plans, plan, arguments);
        } else {
            let mut copy = machine.clone();
            copy.forced = true;
            self.run_blocks(&mut copy, plans, plan, arguments);
        }
    }

    fn run_blocks<'s, H: Host>(
        &self,
        machine: &mut Machine<'s, H>,
        plans: &Plans<'s>,
        plan: &Plan<'s>,
        arguments: &Arguments,
    ) {
        let address = plan.function.address;
        let mut run = machine.enter(plans, plan, arguments);
        let mut path = Path {
            machine,
            next: plan.first,
            constant: FxHashSet::default(),
        };
        let mut forks = Vec::new();
        let mut met = FxHashSet::default();
        loop {
            while let Ok(block) = path.next.map(|number| &plan.blocks[number]) {
                if !met.insert(block.start) {
                    break;
                }
                if let Some(reached) = locked(&self.functions).get_mut(&address) {
                    reached.blocks.insert(block.start);
                }
                run.entered = block.code;
                let mut goes_on = true;
                let mut at = block.code;
                for (step, end) in &block.steps {
                    path.machine.blocks_left = MOST_BLOCKS;
                    let constant = path.is_constant(plans, plan, &mut run, step, at);
                    let ran = path.machine.run_between(&mut run, at, *end);
                    at = *end;
                    if let Err(error) = ran {
                        self.stopped(path.machine, address, &error);
                        // The path goes on after a call that failed as if it gave 0.
                        let Step::Call { integer, float, .. } = step else {
                            goes_on = false;
                            break;
                        };
                        for cell in [integer, float].into_iter().flatten() {
                            let register = run.registers.first + *cell as usize;
                            path.machine.registers.set(register, Cell::small(0));
                        }
                    }
                    path.keep(step, constant);
                }
                if !goes_on {
                    break;
                }
                let one_way = match &block.exit {
                    Exit::Branch { flags, .. } => path.holds(plan, *flags),
                    _ => true,
                };
                path.machine.blocks_left = MOST_BLOCKS;
                let left = path.machine.run_between(&mut run, at, block.moves_at);
                let natural = match (left, &block.exit) {
                    (Ok(_), Exit::Branch { taken, next, .. }) => {
                        if run.held {
                            *taken
                        } else {
                            *next
                        }
                    }
                    (Ok(_), Exit::Goto(next)) => *next,
                    (Ok(_), Exit::Return { .. } | Exit::Leave) => break,
                    (Err(error), Exit::Branch { taken, .. }) => {
                        self.stopped(path.machine, address, &error);
                        *taken
                    }
                    (Err(error), _) => {
                        self.stopped(path.machine, address, &error);
                        break;
                    }
                };
                let moved: Vec<(u32, bool)> = block
                    .moves
                    .iter()
                    .map(|(cell, value)| (*cell, path.holds(plan, *value)))
                    .collect();
                let set = path
                    .machine
                    .run_between(&mut run, block.moves_at, block.goes_at);
                if let Err(error) = set {
                    self.stopped(path.machine, address, &error);
                    break;
                }
                for (cell, constant) in moved {
                    path.mark(cell, constant);
                }
                if let Exit::Branch { taken, next, .. } = &block.exit
                    && !one_way
                {
                    for other in [taken, next] {
                        let new = other.is_ok_and(|to| !met.contains(&plan.blocks[to].start));
                        if *other != natural && new {
                            forks.push(path.fork(&run, *other));
                        }
                    }
                }
                path.next = natural;
            }
            let Some(fork) = forks.pop() else { break };
            path.take(&run, fork);
        }
        path.machine.exit(&run, []);
    }
}

impl<'s, H: Host> Path<'_, 's, H> {
    /// The path from here to `next`.
    fn fork(&self, run: &Run<'_, 's>, next: Place) -> Fork {
        let stack = self.machine.frames.last();
        Fork {
            next,
            registers: self.machine.registers.from(run.registers.first),
            stack: stack.map(|(_, stack)| stack.clone()).unwrap_or_default(),
            constant: self.constant.clone(),
        }
    }

    /// Goes on from `fork`.
    fn take(&mut self, run: &Run<'_, 's>, fork: Fork) {
        let first = run.registers.first;
        self.machine.registers.put(first, &fork.registers);
        if let Some((_, stack)) = self.machine.frames.last_mut() {
            *stack = fork.stack;
        }
        self.next = fork.next;
        self.constant = fork.constant;
    }

    /// Whether what `step` sets is a constant answer: the value of constant answers, or the
    /// result of a function that gives a constant and does nothing else. The operations of `step`
    /// start at `at`.
    fn is_constant(
        &mut self,
        plans: &Plans<'s>,
        plan: &Plan<'s>,
        run: &mut Run<'_, 's>,
        step: &Step,
        at: u32,
    ) -> bool {
        match step {
            Step::Let { value, .. } => self.holds(plan, *value),
            Step::Call { named, .. } => {
                self.callee(run, at, *named)
                    .is_some_and(|address| match plans.of(address) {
                        Some(plan) => gives_a_constant(plan),
                        None => H::is_constant(address),
                    })
            }
            Step::Memory => false,
        }
    }

    /// The function of the program that a call goes to, as the operations from `at` to `named` name
    /// it.
    fn callee(&mut self, run: &mut Run<'_, 's>, at: u32, named: u32) -> Option<u64> {
        self.machine.run_between(run, at, named).ok()?;
        let code = match run.callee {
            Callee::Plan(plan) => return Some(plan.function.address),
            Callee::Other(Target::Slot { table, slot }) => {
                self.machine.code_at(table.at(slot)).ok()?
            }
            Callee::Other(Target::Code(code)) => code,
        };
        match code {
            Code::Function(address) => Some(address),
            Code::Import(_) | Code::Library(_) => None,
        }
    }

    fn keep(&mut self, step: &Step, constant: bool) {
        match step {
            Step::Let { cell, .. } => cell.iter().for_each(|cell| self.mark(*cell, constant)),
            Step::Call { integer, float, .. } => {
                for cell in [integer, float].into_iter().flatten() {
                    self.mark(*cell, constant);
                }
            }
            Step::Memory => {}
        }
    }

    fn mark(&mut self, cell: u32, constant: bool) {
        if constant {
            self.constant.insert(cell);
        } else {
            self.constant.remove(&cell);
        }
    }

    /// Whether `node` is made of constants and constant answers alone.
    fn holds(&self, plan: &Plan<'_>, node: NodeId) -> bool {
        if let Some(cell) = plan.cell(node) {
            return self.constant.contains(&cell);
        }
        let mut inputs = Vec::new();
        let node = &plan.function.nodes[node as usize];
        node.each_input(|input| inputs.push(input));
        if inputs.is_empty() {
            return matches!(node, Node::Const(_) | Node::Unset);
        }
        !matches!(node, Node::Load { .. }) && inputs.iter().all(|input| self.holds(plan, *input))
    }
}

/// Whether the function of `plan` only gives a constant.
fn gives_a_constant(plan: &Plan<'_>) -> bool {
    matches!(
        plan.blocks.as_slice(),
        [block] if block.steps.is_empty() && matches!(block.exit, Exit::Return { rax, .. }
            if made_of_constants(plan, rax))
    )
}

fn made_of_constants(plan: &Plan<'_>, node: NodeId) -> bool {
    match &plan.function.nodes[node as usize] {
        Node::Const(_) => true,
        Node::Merge { new, .. } => made_of_constants(plan, *new),
        Node::Part { value, .. } => made_of_constants(plan, *value),
        _ => false,
    }
}
