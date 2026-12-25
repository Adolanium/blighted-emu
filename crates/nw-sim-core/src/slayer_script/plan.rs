// SPDX-License-Identifier: AGPL-3.0-or-later
//! The script's functions as the machine runs them. A [`Plan`] is made the first time a function
//! runs, and all machines of a template share it. It gives each value that a block keeps for
//! later (a temporary, a call's results, a path variable) a cell, which is a register by number,
//! and each jump its block, so that a run looks nothing up by name. The values between them are
//! the operations of [`super::machine::code`].

use std::sync::OnceLock;

use nw_content::player_script::{
    Block, End, Function, Node, NodeId, Operation, PlayerScript, TempKey, TextId,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::MachineError;
use super::machine::code::{Compiler, FIRST_OWN, Listed};
use super::value::Instruction;

/// The registers of each kind that pass arguments.
pub(super) const REGISTER_ARGUMENTS: usize = 4;

/// Every function of a table, and the instructions its texts name.
#[derive(Debug)]
pub(super) struct Plans<'s> {
    script: &'s PlayerScript,
    instructions: Vec<Option<Instruction>>,
    numbers: FxHashMap<u64, usize>,
    plans: Vec<OnceLock<Plan<'s>>>,
}

impl<'s> Plans<'s> {
    pub(super) fn new(script: &'s PlayerScript) -> Self {
        Self {
            script,
            instructions: script
                .texts
                .iter()
                .map(|text| Instruction::of_mnemonic(text))
                .collect(),
            numbers: script
                .functions
                .iter()
                .enumerate()
                .map(|(number, function)| (function.address, number))
                .collect(),
            plans: script.functions.iter().map(|_| OnceLock::new()).collect(),
        }
    }

    /// The plan of the function at `address`; `None` for a function the table does not have.
    pub(super) fn of(&self, address: u64) -> Option<&Plan<'s>> {
        let number = *self.numbers.get(&address)?;
        Some(self.numbered(number))
    }

    /// The plan of function `number` of the table.
    pub(super) fn numbered(&self, number: usize) -> &Plan<'s> {
        self.plans[number].get_or_init(|| Plan::new(self, &self.script.functions[number]))
    }

    /// The number of the function at `address` in the table.
    pub(super) fn number_of(&self, address: u64) -> Option<u32> {
        self.numbers
            .get(&address)
            .and_then(|number| u32::try_from(*number).ok())
    }

    /// A text of the table.
    pub(super) fn text(&self, text: TextId) -> &'s str {
        self.script.text(text)
    }

    /// The instruction the text `mnemonic` names.
    pub(super) fn instruction(&self, mnemonic: u32) -> Option<Instruction> {
        self.instructions.get(mnemonic as usize).copied().flatten()
    }
}

/// The arguments of a call.
#[derive(Debug)]
pub(super) struct Inputs<'s> {
    pub(super) integers: [NodeId; REGISTER_ARGUMENTS],
    pub(super) floats: [NodeId; REGISTER_ARGUMENTS],
    pub(super) stack: &'s [NodeId],
}

/// An operation of a block, its results in cells.
#[derive(Debug, Clone, Copy)]
pub(super) enum Step {
    /// The cell holds the value from here on (`None`: nothing reads it).
    Let { cell: Option<u32>, value: NodeId },
    /// The cells hold what the call gives in rax and in xmm0 (`None`: nothing reads it).
    Call {
        integer: Option<u32>,
        float: Option<u32>,
        /// The operation after the ones that name the callee.
        named: u32,
    },
    /// A store, a copy or a fill.
    Memory,
}

/// A place in the function a path goes on at: the number of its block, or the address no block
/// starts at.
pub(super) type Place = Result<usize, u64>;

/// The end of a block.
#[derive(Debug, Clone, Copy)]
pub(super) enum Exit {
    /// Returns, with this value in rax.
    Return {
        rax: NodeId,
    },
    Branch {
        flags: NodeId,
        taken: Place,
        next: Place,
    },
    Goto(Place),
    /// Goes past the function's end, or returns what a callee gives.
    Leave,
}

/// A block.
#[derive(Debug)]
pub(super) struct PlannedBlock {
    pub(super) start: u64,
    /// Its first operation.
    pub(super) code: u32,
    /// Its steps, each with the operation after its last.
    pub(super) steps: Vec<(Step, u32)>,
    /// The path variables set on the way out: the cell and the value of each. The end reads the
    /// values from before.
    pub(super) moves: Vec<(u32, NodeId)>,
    /// The first operation of [`PlannedBlock::moves`], after the ones of the end.
    pub(super) moves_at: u32,
    /// The operation after the moves.
    pub(super) goes_at: u32,
    pub(super) exit: Exit,
}

/// A function.
#[derive(Debug)]
pub(super) struct Plan<'s> {
    pub(super) function: &'s Function,
    pub(super) blocks: Vec<PlannedBlock>,
    /// The number of the block it starts with.
    pub(super) first: Place,
    /// Its operations, and what they name.
    pub(super) listed: Listed,
    /// How many registers it has.
    pub(super) registers: usize,
    /// The first register for values in between.
    pub(super) between: usize,
    /// The cell of each node, which is a register (`None`: worked out where it is used).
    cell_of: Vec<Option<u32>>,
    /// Which register arguments a value of it names. A caller need not work out the others.
    pub(super) integers: [bool; REGISTER_ARGUMENTS],
    pub(super) floats: [bool; REGISTER_ARGUMENTS],
    /// The numbers of the stack arguments it names; their registers lie from
    /// [`FIRST_OWN`] on, in this order.
    pub(super) stack: Vec<u8>,
}

impl<'s> Plan<'s> {
    fn new(plans: &Plans<'s>, function: &'s Function) -> Self {
        let mut stack = Vec::new();
        for node in &function.nodes {
            if let Node::StackArg(number) = node
                && !stack.contains(number)
            {
                stack.push(*number);
            }
        }
        let first_cell = FIRST_OWN + stack.len() as u32;
        let cells = cells_of(function);
        let cell_of: Vec<Option<u32>> = cells
            .cell_of
            .iter()
            .map(|cell| cell.map(|cell| first_cell + cell))
            .collect();
        let cell = |node: NodeId| cell_of[node as usize];
        let named: FxHashMap<Name, u32> = (0..)
            .zip(&function.nodes)
            .filter_map(|(id, node)| Some((Name::of(id, node)?, cell(id)?)))
            .collect();
        let place = |start: u64| {
            function
                .blocks
                .binary_search_by_key(&start, |block| block.start)
                .map_err(|_| start)
        };
        let between = first_cell + cells.count;
        let shared = first_cell..first_cell + cells.shared;
        let mut compiler = Compiler::new(plans, function, &cell_of, shared, &stack, between);
        let blocks: Vec<PlannedBlock> = function
            .blocks
            .iter()
            .map(|block| planned(block, &mut compiler, &cell_of, &named, place))
            .collect();
        let registers = compiler.registers() as usize;
        let mut listed = compiler.listed;
        let starts: Vec<u32> = blocks.iter().map(|block| block.code).collect();
        listed.link(&starts);
        let names = |node: fn(u8) -> Node| {
            std::array::from_fn(|number| {
                u8::try_from(number + 1).is_ok_and(|number| function.nodes.contains(&node(number)))
            })
        };
        Self {
            function,
            blocks,
            first: place(function.address),
            listed,
            registers,
            between: between as usize,
            cell_of,
            integers: names(Node::Arg),
            floats: names(Node::FloatArg),
            stack,
        }
    }

    /// The cell of `node`, or `None` for a node whose value is worked out where it is used.
    #[inline]
    pub(super) fn cell(&self, node: NodeId) -> Option<u32> {
        self.cell_of[node as usize]
    }

    /// Whether a value of it names the register argument `argument` (the floats follow the
    /// integers).
    #[inline]
    pub(super) const fn reads(&self, argument: usize) -> bool {
        if argument < REGISTER_ARGUMENTS {
            self.integers[argument]
        } else {
            self.floats[argument - REGISTER_ARGUMENTS]
        }
    }

    /// The start of the block with operation `at`; the function's own for one of no block.
    #[cold]
    pub(super) fn block_at(&self, at: u32) -> u64 {
        let blocks = &self.blocks[..self.blocks.partition_point(|block| block.code <= at)];
        blocks
            .last()
            .filter(|_| (at as usize) < self.listed.code.len())
            .map_or(self.function.address, |block| block.start)
    }

    /// The error of a read of `cell` when nothing set it.
    #[cold]
    pub(super) fn absent(&self, cell: usize) -> MachineError {
        let node = self
            .cell_of
            .iter()
            .position(|held| held.is_some_and(|held| held as usize == cell))
            .map(|node| &self.function.nodes[node]);
        match node {
            Some(Node::Temp(key)) => MachineError::NoTemp(key.at),
            Some(Node::Result(at) | Node::FloatResult(at)) => MachineError::NoResult(*at),
            Some(Node::Var { block, .. }) => MachineError::NoVariable(*block),
            _ => MachineError::NoArgument(u8::try_from(cell + 1).unwrap_or(u8::MAX)),
        }
    }
}

/// The plan of `block`, its operations added to `compiler`.
fn planned<'s>(
    block: &'s Block,
    compiler: &mut Compiler<'_, 's>,
    cell_of: &[Option<u32>],
    named: &FxHashMap<Name, u32>,
    place: impl Fn(u64) -> Place,
) -> PlannedBlock {
    let mut steps = Vec::with_capacity(block.operations.len());
    let mut moves = Vec::new();
    let code = compiler.here();
    for operation in &block.operations {
        compiler.start_operation();
        let step =
            match operation {
                Operation::Let { key, value } => {
                    let cell = named.get(&Name::Temp(*key)).copied();
                    compiler.value_into(*value, cell);
                    Step::Let {
                        cell,
                        value: *value,
                    }
                }
                Operation::Call {
                    at,
                    callee,
                    arguments,
                    floats,
                    stack,
                } => {
                    let integer = named.get(&Name::Result(*at)).copied();
                    let float = named.get(&Name::FloatResult(*at)).copied();
                    compiler.callee(*callee);
                    let named = compiler.here();
                    let inputs = Inputs {
                        integers: *arguments,
                        floats: *floats,
                        stack,
                    };
                    compiler.call(&inputs, (integer, float), false, false);
                    Step::Call {
                        integer,
                        float,
                        named,
                    }
                }
                // The reader puts them last in a block.
                Operation::Assign(pairs) => {
                    moves.extend(pairs.iter().filter_map(|(variable, value)| {
                        Some((cell_of[*variable as usize]?, *value))
                    }));
                    continue;
                }
                memory => {
                    compiler.memory(memory);
                    Step::Memory
                }
            };
        steps.push((step, compiler.here()));
    }
    compiler.start_operation();
    let exit = match &block.end {
        End::Return { rax, xmm0 } => {
            compiler.give_back(*rax, *xmm0);
            Exit::Return { rax: *rax }
        }
        End::Branch {
            condition,
            flags,
            taken,
            next,
        } => {
            let (taken, next) = (place(*taken), place(*next));
            compiler.branch(
                *flags,
                *condition,
                moves.is_empty().then_some((taken, next)),
            );
            Exit::Branch {
                flags: *flags,
                taken,
                next,
            }
        }
        End::Goto(Some(target)) => Exit::Goto(place(*target)),
        End::Goto(None) => {
            compiler.past_end(block.start);
            Exit::Leave
        }
        End::Tail {
            callee,
            arguments,
            floats,
            stack,
            own_stack,
        } => {
            compiler.callee(*callee);
            let inputs = Inputs {
                integers: *arguments,
                floats: *floats,
                stack,
            };
            compiler.call(&inputs, (None, None), true, *own_stack);
            Exit::Leave
        }
    };
    let moves_at = compiler.here();
    if !moves.is_empty() && matches!(exit, Exit::Branch { .. } | Exit::Goto(_)) {
        compiler.moves(&moves);
    }
    let goes_at = compiler.here();
    match exit {
        Exit::Branch { taken, next, .. } if !moves.is_empty() => compiler.go(taken, next),
        Exit::Goto(target) => compiler.go_to(target),
        _ => {}
    }
    PlannedBlock {
        start: block.start,
        code,
        steps,
        moves,
        moves_at,
        goes_at,
        exit,
    }
}

/// What sets the value of a node that has a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Name {
    Temp(TempKey),
    Result(u64),
    FloatResult(u64),
    /// A path variable, by its node.
    Variable(NodeId),
}

impl Name {
    fn of(id: NodeId, node: &Node) -> Option<Self> {
        match node {
            Node::Temp(key) => Some(Self::Temp(*key)),
            Node::Result(at) => Some(Self::Result(*at)),
            Node::FloatResult(at) => Some(Self::FloatResult(*at)),
            Node::Var { .. } => Some(Self::Variable(id)),
            _ => None,
        }
    }
}

/// Where the values of a function's cells are read: the walk over its blocks that
/// [`cells_of`] makes.
struct Reads<'f> {
    nodes: &'f [Node],
    /// The number of the block that sets each name, once the walk met it.
    set_in: FxHashMap<Name, usize>,
    /// The nodes read, each with whether only the block that set it, and after it did.
    read: FxHashMap<NodeId, bool>,
    /// The nodes the walk met in this block.
    met: FxHashSet<NodeId>,
}

impl Reads<'_> {
    /// `node` is read in the block `block`.
    fn node(&mut self, block: usize, node: NodeId) {
        if !self.met.insert(node) {
            return;
        }
        let nodes = self.nodes;
        if let Some(name) = Name::of(node, &nodes[node as usize]) {
            let own = self.set_in.get(&name) == Some(&block);
            *self.read.entry(node).or_insert(true) &= own;
        }
        nodes[node as usize].each_input(|input| self.node(block, input));
    }
}

/// The cells of a function.
struct Cells {
    /// The cell of each node.
    cell_of: Vec<Option<u32>>,
    /// How many there are.
    count: u32,
    /// How many of these, the first ones, another block than the one that sets them reads.
    shared: u32,
}

/// The cells of `function`. The values that only the block that sets them reads take the same
/// cells in every block.
fn cells_of(function: &Function) -> Cells {
    let mut reads = Reads {
        nodes: &function.nodes,
        set_in: FxHashMap::default(),
        read: FxHashMap::default(),
        met: FxHashSet::default(),
    };
    for (number, block) in function.blocks.iter().enumerate() {
        reads.met.clear();
        for operation in &block.operations {
            operation.each_input(|input| reads.node(number, input));
            match operation {
                Operation::Let { key, .. } => {
                    reads.set_in.insert(Name::Temp(*key), number);
                }
                Operation::Call { at, .. } => {
                    reads.set_in.insert(Name::Result(*at), number);
                    reads.set_in.insert(Name::FloatResult(*at), number);
                }
                _ => {}
            }
        }
        block.end.each_input(|input| reads.node(number, input));
    }
    let shared = reads.read.values().filter(|own| !**own).count() as u32;
    let mut next_shared = 0;
    let mut next_own = vec![shared; function.blocks.len()];
    let cell_of = (0..)
        .zip(&function.nodes)
        .map(|(id, node)| {
            let next = match (Name::of(id, node), reads.read.get(&id)) {
                (Some(_), Some(false)) => &mut next_shared,
                (Some(name), Some(true)) => &mut next_own[reads.set_in[&name]],
                _ => return None,
            };
            let cell = *next;
            *next += 1;
            Some(cell)
        })
        .collect();
    Cells {
        cell_of,
        count: next_own.into_iter().max().unwrap_or(shared),
        shared,
    }
}
