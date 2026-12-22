// SPDX-License-Identifier: AGPL-3.0-or-later
//! The script's functions as the machine runs them. A [`Plan`] is made the first time a function
//! runs, and all machines of a template share it. It gives each value that a block keeps for
//! later (a temporary, a call's results, a path variable) a cell, by number, and each jump its
//! block, so that a run looks nothing up by name. What the function computes stays as the table
//! has it.

use std::sync::OnceLock;

use nw_content::player_script::{
    Block, Condition, End, Function, Node, NodeId, Operation, PlayerScript, TempKey,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::value::Instruction;

/// The registers of each kind that pass arguments.
pub(super) const REGISTER_ARGUMENTS: usize = 4;
/// The cell of a node that has none.
const NO_CELL: u32 = u32::MAX;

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
        Some(self.plans[number].get_or_init(|| Plan::new(&self.script.functions[number])))
    }

    /// The instruction the text `mnemonic` names.
    pub(super) fn instruction(&self, mnemonic: u32) -> Option<Instruction> {
        self.instructions.get(mnemonic as usize).copied().flatten()
    }
}

/// The inputs of a call.
#[derive(Debug)]
pub(super) struct Inputs<'s> {
    pub(super) callee: NodeId,
    pub(super) integers: [NodeId; REGISTER_ARGUMENTS],
    pub(super) floats: [NodeId; REGISTER_ARGUMENTS],
    pub(super) stack: &'s [NodeId],
}

/// An operation of a block, its results in cells.
#[derive(Debug)]
pub(super) enum Step<'s> {
    /// The cell holds the value from here on (`None`: nothing reads it).
    Let { cell: Option<u32>, value: NodeId },
    /// The cells hold what the call gives in rax and in xmm0 (`None`: nothing reads it).
    Call {
        integer: Option<u32>,
        float: Option<u32>,
        inputs: Inputs<'s>,
    },
    /// A store, a copy or a fill.
    Memory(&'s Operation),
}

/// A place in the function a path goes on at: the number of its block, or the address no block
/// starts at.
pub(super) type Place = Result<usize, u64>;

/// The end of a block.
#[derive(Debug)]
pub(super) enum Exit<'s> {
    Return {
        rax: NodeId,
        xmm0: NodeId,
    },
    Branch {
        condition: Condition,
        flags: NodeId,
        taken: Place,
        next: Place,
    },
    Goto(Option<Place>),
    Tail {
        inputs: Inputs<'s>,
        own_stack: bool,
    },
}

/// A block.
#[derive(Debug)]
pub(super) struct PlannedBlock<'s> {
    pub(super) start: u64,
    pub(super) steps: Vec<Step<'s>>,
    /// The path variables set on the way out: the cell and the value of each. The end reads the
    /// values from before.
    pub(super) moves: Vec<(u32, NodeId)>,
    pub(super) exit: Exit<'s>,
}

/// A function.
#[derive(Debug)]
pub(super) struct Plan<'s> {
    pub(super) function: &'s Function,
    pub(super) blocks: Vec<PlannedBlock<'s>>,
    /// The number of the block it starts with.
    pub(super) first: Place,
    /// How many cells it has.
    pub(super) cells: usize,
    /// The cell of each node ([`NO_CELL`]: none).
    cell_of: Vec<u32>,
    /// Which register arguments a value of it names. A caller need not work out the others.
    pub(super) integers: [bool; REGISTER_ARGUMENTS],
    pub(super) floats: [bool; REGISTER_ARGUMENTS],
}

impl<'s> Plan<'s> {
    fn new(function: &'s Function) -> Self {
        let (cell_of, cells) = cells_of(function);
        let cell = |node: NodeId| {
            let cell = cell_of[node as usize];
            (cell != NO_CELL).then_some(cell)
        };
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
        let block = |block: &'s Block| {
            let mut planned = PlannedBlock {
                start: block.start,
                steps: Vec::with_capacity(block.operations.len()),
                moves: Vec::new(),
                exit: exit(&block.end, place),
            };
            for operation in &block.operations {
                let step = match operation {
                    Operation::Let { key, value } => Step::Let {
                        cell: named.get(&Name::Temp(*key)).copied(),
                        value: *value,
                    },
                    Operation::Call {
                        at,
                        callee,
                        arguments,
                        floats,
                        stack,
                    } => Step::Call {
                        integer: named.get(&Name::Result(*at)).copied(),
                        float: named.get(&Name::FloatResult(*at)).copied(),
                        inputs: Inputs {
                            callee: *callee,
                            integers: *arguments,
                            floats: *floats,
                            stack,
                        },
                    },
                    // The reader puts them last in a block.
                    Operation::Assign(pairs) => {
                        planned.moves.extend(
                            pairs
                                .iter()
                                .filter_map(|(variable, value)| Some((cell(*variable)?, *value))),
                        );
                        continue;
                    }
                    memory => Step::Memory(memory),
                };
                planned.steps.push(step);
            }
            planned
        };
        let names = |node: fn(u8) -> Node| {
            std::array::from_fn(|number| {
                u8::try_from(number + 1).is_ok_and(|number| function.nodes.contains(&node(number)))
            })
        };
        Self {
            function,
            blocks: function.blocks.iter().map(block).collect(),
            first: place(function.address),
            cells,
            cell_of,
            integers: names(Node::Arg),
            floats: names(Node::FloatArg),
        }
    }

    /// The cell of `node`, or `None` for a node whose value is worked out where it is used.
    #[inline]
    pub(super) fn cell(&self, node: NodeId) -> Option<usize> {
        let cell = self.cell_of[node as usize];
        (cell != NO_CELL).then_some(cell as usize)
    }
}

fn exit(end: &End, place: impl Fn(u64) -> Place) -> Exit<'_> {
    match end {
        End::Return { rax, xmm0 } => Exit::Return {
            rax: *rax,
            xmm0: *xmm0,
        },
        End::Branch {
            condition,
            flags,
            taken,
            next,
        } => Exit::Branch {
            condition: *condition,
            flags: *flags,
            taken: place(*taken),
            next: place(*next),
        },
        End::Goto(target) => Exit::Goto(target.map(place)),
        End::Tail {
            callee,
            arguments,
            floats,
            stack,
            own_stack,
        } => Exit::Tail {
            inputs: Inputs {
                callee: *callee,
                integers: *arguments,
                floats: *floats,
                stack,
            },
            own_stack: *own_stack,
        },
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

/// The cell of each node of `function` ([`NO_CELL`]: none), and how many cells it has. The
/// values that only the block that sets them reads take the same cells in every block.
fn cells_of(function: &Function) -> (Vec<u32>, usize) {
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
    let shared = reads.read.values().filter(|own| !**own).count();
    let mut next_shared = 0;
    let mut next_own = vec![shared; function.blocks.len()];
    let cell_of = (0..)
        .zip(&function.nodes)
        .map(|(id, node)| {
            let next = match (Name::of(id, node), reads.read.get(&id)) {
                (Some(_), Some(false)) => &mut next_shared,
                (Some(name), Some(true)) => &mut next_own[reads.set_in[&name]],
                _ => return NO_CELL,
            };
            let cell = *next;
            *next += 1;
            u32::try_from(cell).unwrap_or(NO_CELL)
        })
        .collect();
    (cell_of, next_own.into_iter().max().unwrap_or(shared))
}
