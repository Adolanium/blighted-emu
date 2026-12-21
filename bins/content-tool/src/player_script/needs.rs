// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which inputs and unread values of each function reach a branch, an address or a callee,
//! with a direct call's inputs needed where the callee needs them. A function is read only
//! when no unread value is needed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use nw_content::player_script::{End, Function, Node, NodeId, Operation, TempKey, TextId};

use super::values::map_inputs;

/// The bytes of a whole integer argument.
const QWORD: u32 = 8;
/// The integer argument registers.
const ARGUMENT_COUNT: u8 = 4;

/// An input of a function: integer argument n, float argument n, or stack argument n (5 on).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Input {
    Arg(u8),
    Float(u8),
    Stack(u8),
}

/// What a value names: an input, an unread value, a temporary or a path variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Reference {
    Input(Input),
    Unread(TextId),
    Temp(TempKey),
    /// A path variable, by its node.
    Var(NodeId),
}

/// The references of the values of one function.
struct References<'a> {
    nodes: &'a [Node],
}

impl References<'_> {
    /// Adds to `found` what `value` names.
    fn of(&self, value: NodeId, found: &mut HashSet<Reference>) {
        let mut todo = vec![value];
        let mut seen = HashSet::new();
        while let Some(id) = todo.pop() {
            if !seen.insert(id) {
                continue;
            }
            let node = &self.nodes[id as usize];
            match node {
                Node::Arg(number) => {
                    found.insert(Reference::Input(Input::Arg(*number)));
                }
                Node::FloatArg(number) => {
                    found.insert(Reference::Input(Input::Float(*number)));
                }
                Node::StackArg(number) => {
                    found.insert(Reference::Input(Input::Stack(*number)));
                }
                Node::Unread(text) => {
                    found.insert(Reference::Unread(*text));
                }
                Node::Temp(key) => {
                    found.insert(Reference::Temp(*key));
                }
                Node::Var { .. } => {
                    found.insert(Reference::Var(id));
                }
                _ => {
                    map_inputs(node, &mut |input| {
                        todo.push(input);
                        input
                    });
                }
            }
        }
    }

    fn of_all(&self, values: impl IntoIterator<Item = NodeId>) -> HashSet<Reference> {
        let mut found = HashSet::new();
        for value in values {
            self.of(value, &mut found);
        }
        found
    }
}

/// What one function's values depend on, and what it passes to the functions it calls.
struct Facts {
    /// What each temporary (its last binding) and path variable is computed from.
    defined: HashMap<Reference, HashSet<Reference>>,
    /// The references that reach a branch, an address or a callee in the function itself.
    direct: HashSet<Reference>,
    /// (callee, input, value) of each input a direct call passes to a function of the table.
    passes: Vec<(u64, Input, NodeId)>,
    /// The bytes of each integer argument the function reads only as its low bytes.
    widths: HashMap<Input, u32>,
}

fn facts_of(function: &Function, table: &BTreeSet<u64>) -> Facts {
    let references = References {
        nodes: &function.nodes,
    };
    let mut defined: HashMap<Reference, HashSet<Reference>> = HashMap::new();
    let mut direct = HashSet::new();
    let mut passes = Vec::new();
    let mut call_inputs =
        |callee: NodeId, arguments: &[NodeId], floats: &[NodeId], stack: &[NodeId]| {
            if let Node::Direct(target) = function.nodes[callee as usize]
                && table.contains(&target)
            {
                let numbered = |values: &[NodeId], first: u8, input: fn(u8) -> Input| {
                    (first..)
                        .zip(values)
                        .map(move |(number, value)| (target, input(number), *value))
                        .collect::<Vec<_>>()
                };
                passes.extend(numbered(arguments, 1, Input::Arg));
                passes.extend(numbered(floats, 1, Input::Float));
                passes.extend(numbered(stack, ARGUMENT_COUNT + 1, Input::Stack));
            }
        };
    for block in &function.blocks {
        for operation in &block.operations {
            match operation {
                Operation::Let { key, value } => {
                    defined.insert(Reference::Temp(*key), references.of_all([*value]));
                    match &function.nodes[*value as usize] {
                        Node::Load { base, index, .. } => {
                            references.of(*base, &mut direct);
                            if let Some(index) = index {
                                references.of(*index, &mut direct);
                            }
                        }
                        Node::StackLoad {
                            index: Some(index), ..
                        } => references.of(*index, &mut direct),
                        _ => {}
                    }
                }
                Operation::Assign(pairs) => {
                    for (variable, value) in pairs {
                        defined
                            .entry(Reference::Var(*variable))
                            .or_default()
                            .extend(references.of_all([*value]));
                    }
                }
                Operation::Store { base, index, .. } => {
                    references.of(*base, &mut direct);
                    if let Some(index) = index {
                        references.of(*index, &mut direct);
                    }
                }
                Operation::Copy {
                    target,
                    source,
                    count,
                    ..
                } => {
                    for value in [target, source, count] {
                        references.of(*value, &mut direct);
                    }
                }
                Operation::Call {
                    callee,
                    arguments,
                    floats,
                    stack,
                    ..
                } => {
                    references.of(*callee, &mut direct);
                    call_inputs(*callee, arguments, floats, stack);
                }
            }
        }
        match &block.end {
            End::Branch { flags, .. } => references.of(*flags, &mut direct),
            End::Tail {
                callee,
                arguments,
                floats,
                stack,
            } => {
                references.of(*callee, &mut direct);
                call_inputs(*callee, arguments, floats, stack);
            }
            End::Return { .. } | End::Goto(_) => {}
        }
    }
    Facts {
        defined,
        direct,
        passes,
        widths: input_widths(function),
    }
}

/// {integer argument: bytes read} of each integer argument the function uses: the largest
/// part when it reads only low bytes of it (every use is a part from byte 0), else 8.
fn input_widths(function: &Function) -> HashMap<Input, u32> {
    let mut widths = HashMap::new();
    for number in 1..=ARGUMENT_COUNT {
        let Some(argument) = function
            .nodes
            .iter()
            .position(|node| *node == Node::Arg(number))
        else {
            continue;
        };
        let argument = NodeId::try_from(argument).expect("fewer than 2^32 nodes");
        let mut whole = false;
        let mut largest = 0;
        let mut direct_use = |value: NodeId| whole |= value == argument;
        for node in &function.nodes {
            match node {
                Node::Part {
                    value,
                    offset: 0,
                    size,
                } if *value == argument => largest = largest.max(*size),
                _ => {
                    map_inputs(node, &mut |input| {
                        direct_use(input);
                        input
                    });
                }
            }
        }
        for block in &function.blocks {
            for operation in &block.operations {
                super::values::map_operation(operation, &mut |value| {
                    direct_use(value);
                    value
                });
            }
            super::values::map_end(&block.end, &mut |value| {
                direct_use(value);
                value
            });
        }
        widths.insert(Input::Arg(number), if whole { QWORD } else { largest });
    }
    widths
}

/// The inputs and unread values `found` depends on, through temporaries and path variables.
fn inputs_of(
    defined: &HashMap<Reference, HashSet<Reference>>,
    found: impl IntoIterator<Item = Reference>,
) -> HashSet<Reference> {
    let mut seen = HashSet::new();
    let mut todo: Vec<Reference> = found.into_iter().collect();
    while let Some(reference) = todo.pop() {
        if seen.insert(reference) {
            todo.extend(defined.get(&reference).into_iter().flatten().copied());
        }
    }
    seen.retain(|reference| matches!(reference, Reference::Input(_) | Reference::Unread(_)));
    seen
}

/// {function: the unread values that reach a branch, an address or a callee}, of each function
/// with one.
pub(super) fn needed_unread(functions: &[Function]) -> BTreeMap<u64, BTreeSet<TextId>> {
    let table: BTreeSet<u64> = functions.iter().map(|function| function.address).collect();
    let all: BTreeMap<u64, Facts> = functions
        .iter()
        .map(|function| (function.address, facts_of(function, &table)))
        .collect();
    let mut needs: BTreeMap<u64, HashSet<Reference>> = all
        .iter()
        .map(|(address, facts)| {
            (
                *address,
                inputs_of(&facts.defined, facts.direct.iter().copied()),
            )
        })
        .collect();
    let nodes: HashMap<u64, &[Node]> = functions
        .iter()
        .map(|function| (function.address, function.nodes.as_slice()))
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for (name, facts) in &all {
            let references = References { nodes: nodes[name] };
            for (callee, input, value) in &facts.passes {
                if !needs[callee].contains(&Reference::Input(*input)) {
                    continue;
                }
                let mut value = *value;
                let width = all[callee].widths.get(input).copied().unwrap_or(QWORD);
                if let Node::Merge { new, size, .. } = references.nodes[value as usize]
                    && width <= size
                {
                    // The callee reads only the bytes the merge's new value gives.
                    value = new;
                }
                let added: Vec<Reference> = inputs_of(&facts.defined, references.of_all([value]))
                    .into_iter()
                    .filter(|reference| !needs[name].contains(reference))
                    .collect();
                if !added.is_empty() {
                    needs.get_mut(name).expect("a function").extend(added);
                    changed = true;
                }
            }
        }
    }
    needs
        .into_iter()
        .filter_map(|(address, needed)| {
            let unread: BTreeSet<TextId> = needed
                .into_iter()
                .filter_map(|reference| match reference {
                    Reference::Unread(text) => Some(text),
                    _ => None,
                })
                .collect();
            (!unread.is_empty()).then_some((address, unread))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use nw_content::player_script::{Block, Condition, FlagKind};

    use super::*;

    const CALLER: u64 = 0x1418_0000;
    const CALLEE: u64 = 0x1418_1000;
    const UNREAD: TextId = 0;

    /// A function that branches on the flags of its first argument against 0.
    fn branches_on_its_argument() -> Function {
        Function {
            address: CALLEE,
            nodes: vec![
                Node::Arg(1),
                Node::Const(0),
                Node::Flags {
                    kind: FlagKind::Test,
                    first: 0,
                    second: 0,
                    size: QWORD,
                },
            ],
            blocks: vec![
                Block {
                    start: CALLEE,
                    operations: Vec::new(),
                    end: End::Branch {
                        condition: Condition::E,
                        flags: 2,
                        taken: CALLEE + 1,
                        next: CALLEE + 1,
                    },
                },
                Block {
                    start: CALLEE + 1,
                    operations: Vec::new(),
                    end: End::Return { rax: 1, xmm0: 1 },
                },
            ],
        }
    }

    /// A function that passes `first` as the first argument of a direct call of the callee and
    /// returns an unread value (a value the code does not depend on).
    fn passes(first: Node) -> Function {
        Function {
            address: CALLER,
            nodes: vec![
                first,
                Node::Const(0),
                Node::Direct(CALLEE),
                Node::Unread(UNREAD),
            ],
            blocks: vec![Block {
                start: CALLER,
                operations: vec![Operation::Call {
                    at: CALLER,
                    callee: 2,
                    arguments: [0, 1, 1, 1],
                    floats: [1; 4],
                    stack: Vec::new(),
                }],
                end: End::Return { rax: 3, xmm0: 1 },
            }],
        }
    }

    #[test]
    fn an_unread_value_that_reaches_a_callee_s_branch_is_needed() {
        let needed = needed_unread(&[passes(Node::Unread(UNREAD)), branches_on_its_argument()]);
        assert_eq!(needed.get(&CALLER), Some(&BTreeSet::from([UNREAD])));
    }

    #[test]
    fn an_unread_value_no_branch_reads_is_not_needed() {
        let needed = needed_unread(&[passes(Node::Const(1)), branches_on_its_argument()]);
        assert!(needed.values().all(BTreeSet::is_empty));
    }
}
