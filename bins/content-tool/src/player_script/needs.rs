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

/// (callee, the callee's input, own input) of an integer argument a function passes on as it is
/// to a function of the table: it reads the bytes the callee reads.
type Forward = (u64, Input, Input);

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
    /// The bytes of each integer argument the function reads itself ([`input_widths`]).
    widths: HashMap<Input, u32>,
    /// The integer arguments the function passes on as they are to a function of the table.
    forwards: Vec<Forward>,
}

fn facts_of(
    function: &Function,
    table: &BTreeSet<u64>,
    library_arguments: fn(u64) -> Option<u8>,
) -> Facts {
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
                    if let Node::Load { base, index, .. } = &function.nodes[*value as usize] {
                        references.of(*base, &mut direct);
                        if let Some(index) = index {
                            references.of(*index, &mut direct);
                        }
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
                    source: value,
                    count,
                    ..
                }
                | Operation::Fill {
                    target,
                    value,
                    count,
                    ..
                } => {
                    for value in [target, value, count] {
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
    let (widths, forwards) = input_widths(function, table, library_arguments);
    Facts {
        defined,
        direct,
        passes,
        widths,
        forwards,
    }
}

/// {integer argument: bytes read} of each integer argument the function uses itself: the
/// largest part when it reads only low bytes of it (every use is a part from byte 0), else 8;
/// and the forwards of [`Facts::forwards`], which are no use of its own. An argument register
/// a library function does not read ([`not_taken`]) is no use either.
fn input_widths(
    function: &Function,
    table: &BTreeSet<u64>,
    library_arguments: fn(u64) -> Option<u8>,
) -> (HashMap<Input, u32>, Vec<Forward>) {
    let mut widths = HashMap::new();
    let mut forwards = Vec::new();
    for number in 1..=ARGUMENT_COUNT {
        let Some(argument) = function
            .nodes
            .iter()
            .position(|node| *node == Node::Arg(number))
        else {
            continue;
        };
        let argument = NodeId::try_from(argument).expect("fewer than 2^32 nodes");
        let largest = function
            .nodes
            .iter()
            .filter_map(|node| match node {
                Node::Part {
                    value,
                    offset: 0,
                    size,
                } if *value == argument => Some(*size),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let mut own = Vec::new();
        let mut untaken = 0;
        for block in &function.blocks {
            let calls = block
                .operations
                .iter()
                .filter_map(|operation| match operation {
                    Operation::Call {
                        callee, arguments, ..
                    } => Some((*callee, arguments)),
                    _ => None,
                });
            let tail = match &block.end {
                End::Tail {
                    callee, arguments, ..
                } => Some((*callee, arguments)),
                _ => None,
            };
            for (callee, arguments) in calls.chain(tail) {
                own.extend(forwarded(
                    function, table, callee, arguments, argument, number,
                ));
                untaken += not_taken(function, library_arguments, callee, arguments, argument);
            }
        }
        let whole = whole_uses(function, argument) > own.len() + untaken;
        widths.insert(Input::Arg(number), if whole { QWORD } else { largest });
        forwards.extend(own);
    }
    (widths, forwards)
}

/// The forwards ([`Facts::forwards`]) of integer argument `number` (node `argument`) in a call
/// of `callee` with `arguments`.
fn forwarded(
    function: &Function,
    table: &BTreeSet<u64>,
    callee: NodeId,
    arguments: &[NodeId],
    argument: NodeId,
    number: u8,
) -> Vec<Forward> {
    let Node::Direct(target) = function.nodes[callee as usize] else {
        return Vec::new();
    };
    if !table.contains(&target) {
        return Vec::new();
    }
    (1..)
        .zip(arguments)
        .filter(|(_, value)| **value == argument)
        .map(|(position, _)| (target, Input::Arg(position), Input::Arg(number)))
        .collect()
}

/// How many times the node `argument` is passed in a call of `callee` with `arguments` in an
/// argument register past those a library callee reads.
fn not_taken(
    function: &Function,
    library_arguments: fn(u64) -> Option<u8>,
    callee: NodeId,
    arguments: &[NodeId],
    argument: NodeId,
) -> usize {
    let Node::Direct(target) = function.nodes[callee as usize] else {
        return 0;
    };
    library_arguments(target).map_or(0, |taken| {
        arguments
            .iter()
            .skip(usize::from(taken))
            .filter(|value| **value == argument)
            .count()
    })
}

/// How many times the node `argument` is a whole input of a node, an operation or an end.
fn whole_uses(function: &Function, argument: NodeId) -> usize {
    let mut count = 0;
    let mut counted = |value: NodeId| {
        if value == argument {
            count += 1;
        }
        value
    };
    for node in &function.nodes {
        if !matches!(node, Node::Part { offset: 0, .. }) {
            map_inputs(node, &mut counted);
        }
    }
    for block in &function.blocks {
        for operation in &block.operations {
            super::values::map_operation(operation, &mut counted);
        }
        super::values::map_end(&block.end, &mut counted);
    }
    count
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
///
/// `library_arguments` gives the integer arguments a library function the machine runs reads.
pub(super) fn needed_unread(
    functions: &[Function],
    library_arguments: fn(u64) -> Option<u8>,
) -> BTreeMap<u64, BTreeSet<TextId>> {
    let table: BTreeSet<u64> = functions.iter().map(|function| function.address).collect();
    let all: BTreeMap<u64, Facts> = functions
        .iter()
        .map(|function| {
            (
                function.address,
                facts_of(function, &table, library_arguments),
            )
        })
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
    let mut widths: HashMap<(u64, Input), u32> = all
        .iter()
        .flat_map(|(name, facts)| {
            facts
                .widths
                .iter()
                .map(move |(input, width)| ((*name, *input), *width))
        })
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for (name, facts) in &all {
            for (callee, callee_input, own) in &facts.forwards {
                if !needs[callee].contains(&Reference::Input(*callee_input)) {
                    continue;
                }
                let read = widths
                    .get(&(*callee, *callee_input))
                    .copied()
                    .unwrap_or(QWORD);
                let width = widths.entry((*name, *own)).or_insert(0);
                if read > *width {
                    *width = read;
                    changed = true;
                }
            }
        }
        for (name, facts) in &all {
            let references = References { nodes: nodes[name] };
            for (callee, input, value) in &facts.passes {
                if !needs[callee].contains(&Reference::Input(*input)) {
                    continue;
                }
                let mut value = *value;
                let width = widths.get(&(*callee, *input)).copied().unwrap_or(QWORD);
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
    const LEAF: u64 = 0x1418_2000;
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
        let needed = needed_unread(
            &[passes(Node::Unread(UNREAD)), branches_on_its_argument()],
            no_library,
        );
        assert_eq!(needed.get(&CALLER), Some(&BTreeSet::from([UNREAD])));
    }

    /// A callee that branches on the low byte of its first argument and passes the argument on
    /// whole to `leaf`, which does not read it.
    fn reads_a_byte_and_passes_it_on() -> [Function; 2] {
        let leaf = Function {
            address: LEAF,
            nodes: vec![Node::Const(0)],
            blocks: vec![Block {
                start: LEAF,
                operations: Vec::new(),
                end: End::Return { rax: 0, xmm0: 0 },
            }],
        };
        let callee = Function {
            address: CALLEE,
            nodes: vec![
                Node::Arg(1),
                Node::Part {
                    value: 0,
                    offset: 0,
                    size: 1,
                },
                Node::Const(0),
                Node::Flags {
                    kind: FlagKind::Test,
                    first: 1,
                    second: 1,
                    size: 1,
                },
                Node::Direct(LEAF),
            ],
            blocks: vec![
                Block {
                    start: CALLEE,
                    operations: vec![Operation::Call {
                        at: CALLEE,
                        callee: 4,
                        arguments: [0, 2, 2, 2],
                        floats: [2; 4],
                        stack: Vec::new(),
                    }],
                    end: End::Branch {
                        condition: Condition::E,
                        flags: 3,
                        taken: CALLEE + 1,
                        next: CALLEE + 1,
                    },
                },
                Block {
                    start: CALLEE + 1,
                    operations: Vec::new(),
                    end: End::Return { rax: 2, xmm0: 2 },
                },
            ],
        };
        [callee, leaf]
    }

    #[test]
    fn a_byte_set_over_an_unread_value_is_all_a_callee_reads() {
        let mut caller = passes(Node::Merge {
            old: 3,
            new: 4,
            size: 1,
        });
        caller.nodes.push(Node::Const(1));
        let [callee, leaf] = reads_a_byte_and_passes_it_on();
        let needed = needed_unread(&[caller, callee, leaf], no_library);
        assert!(needed.values().all(BTreeSet::is_empty));
    }

    #[test]
    fn a_register_a_library_function_does_not_read_is_no_use() {
        let mut caller = passes(Node::Merge {
            old: 3,
            new: 4,
            size: 1,
        });
        caller.nodes.push(Node::Const(1));
        let [callee, _] = reads_a_byte_and_passes_it_on();
        let reads_nothing = |address| (address == LEAF).then_some(0);
        let needed = needed_unread(&[caller.clone(), callee.clone()], reads_nothing);
        assert!(needed.values().all(BTreeSet::is_empty));
        let reads_all = |address| (address == LEAF).then_some(1);
        assert!(!needed_unread(&[caller, callee], reads_all).is_empty());
    }

    /// No library function.
    fn no_library(_: u64) -> Option<u8> {
        None
    }

    #[test]
    fn an_unread_value_no_branch_reads_is_not_needed() {
        let needed = needed_unread(
            &[passes(Node::Const(1)), branches_on_its_argument()],
            no_library,
        );
        assert!(needed.values().all(BTreeSet::is_empty));
    }
}
