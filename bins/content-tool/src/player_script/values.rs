// SPDX-License-Identifier: AGPL-3.0-or-later
//! The values of a function being read: each value is stored once ([`Values::add`] gives the
//! same node for an equal value), so two values are equal when their nodes are.

use std::collections::{HashMap, HashSet};

use nw_content::player_script::{Block, End, Node, NodeId, Operation, Piece, TextId};

/// Bits of a byte.
const BYTE_BITS: u32 = 8;

/// The texts of the table, each stored once.
#[derive(Debug, Default)]
pub(super) struct Texts {
    list: Vec<String>,
    ids: HashMap<String, TextId>,
}

impl Texts {
    /// The id of `text`.
    pub(super) fn id(&mut self, text: &str) -> TextId {
        if let Some(id) = self.ids.get(text) {
            return *id;
        }
        let id = TextId::try_from(self.list.len()).expect("fewer than 2^32 texts");
        self.list.push(text.to_owned());
        self.ids.insert(text.to_owned(), id);
        id
    }

    /// The text `id`.
    pub(super) fn text(&self, id: TextId) -> &str {
        &self.list[id as usize]
    }

    /// Every text, by id.
    pub(super) fn list(&self) -> &[String] {
        &self.list
    }

    /// Every text, by id.
    pub(super) fn into_list(self) -> Vec<String> {
        self.list
    }
}

/// The values of one function.
#[derive(Debug, Default)]
pub(super) struct Values {
    nodes: Vec<Node>,
    ids: HashMap<Node, NodeId>,
    /// Whether each node holds an unread value.
    unread: Vec<bool>,
}

impl Values {
    /// The node of `node`.
    pub(super) fn add(&mut self, node: Node) -> NodeId {
        if let Some(id) = self.ids.get(&node) {
            return *id;
        }
        let id = NodeId::try_from(self.nodes.len()).expect("fewer than 2^32 nodes");
        let mut unread = matches!(node, Node::Unread(_));
        map_inputs(&node, &mut |input| {
            unread |= self.unread[input as usize];
            input
        });
        self.unread.push(unread);
        self.nodes.push(node.clone());
        self.ids.insert(node, id);
        id
    }

    /// The node `id`.
    pub(super) fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    /// Every node, by id.
    pub(super) fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Whether `id` holds an unread value.
    pub(super) fn has_unread(&self, id: NodeId) -> bool {
        self.unread[id as usize]
    }

    /// `size` bytes at `offset` of `value`.
    pub(super) fn piece(&mut self, value: NodeId, offset: i64, size: u32) -> NodeId {
        match self.node(value).clone() {
            Node::Const(number) => {
                let shift = u32::try_from(offset)
                    .unwrap_or(u32::MAX)
                    .saturating_mul(BYTE_BITS);
                let mask = 1_u128
                    .checked_shl(size * BYTE_BITS)
                    .map_or(u128::MAX, |bit| bit - 1);
                self.add(Node::Const(number.checked_shr(shift).unwrap_or(0) & mask))
            }
            Node::Unset => value,
            Node::Part {
                value: inner,
                offset: at,
                size: held,
            } if offset == 0 && held >= size => self.add(Node::Part {
                value: inner,
                offset: at,
                size,
            }),
            Node::Merge {
                new, size: held, ..
            } if offset == 0 && held >= size => self.piece(new, 0, size),
            _ => self.add(Node::Part {
                value,
                offset,
                size,
            }),
        }
    }

    /// Takes out of `blocks` each set of a path variable that nothing reads: no operation, no
    /// end and no variable that is read itself.
    pub(super) fn without_unread_sets(&self, mut blocks: Vec<Block>) -> Vec<Block> {
        let mut set_to: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        let mut todo = Vec::new();
        let mut uses = |id: NodeId| {
            todo.push(id);
            id
        };
        for block in &blocks {
            for operation in &block.operations {
                if let Operation::Assign(pairs) = operation {
                    for (variable, value) in pairs {
                        set_to.entry(*variable).or_default().push(*value);
                    }
                } else {
                    map_operation(operation, &mut uses);
                }
            }
            map_end(&block.end, &mut uses);
        }
        let mut read = HashSet::new();
        while let Some(id) = todo.pop() {
            if read.insert(id) {
                map_inputs(self.node(id), &mut |input| {
                    todo.push(input);
                    input
                });
                todo.extend(set_to.get(&id).into_iter().flatten());
            }
        }
        for block in &mut blocks {
            block.operations.retain_mut(|operation| {
                let Operation::Assign(pairs) = operation else {
                    return true;
                };
                pairs.retain(|(variable, _)| read.contains(variable));
                !pairs.is_empty()
            });
        }
        blocks
    }

    /// The nodes the blocks use, renumbered from 0 in the order first met, and the blocks with
    /// the new numbers.
    pub(super) fn compact(&self, blocks: Vec<Block>) -> (Vec<Node>, Vec<Block>) {
        let mut kept = Values::default();
        let mut renumbered: HashMap<NodeId, NodeId> = HashMap::new();
        let mut keep = |id: NodeId| self.keep(id, &mut kept, &mut renumbered);
        let blocks = blocks
            .into_iter()
            .map(|block| Block {
                start: block.start,
                operations: block
                    .operations
                    .iter()
                    .map(|operation| map_operation(operation, &mut keep))
                    .collect(),
                end: map_end(&block.end, &mut keep),
            })
            .collect();
        (kept.nodes, blocks)
    }

    /// The node of `id` in `kept`, with its inputs first.
    fn keep(
        &self,
        id: NodeId,
        kept: &mut Values,
        renumbered: &mut HashMap<NodeId, NodeId>,
    ) -> NodeId {
        if let Some(new) = renumbered.get(&id) {
            return *new;
        }
        let node = map_inputs(self.node(id), &mut |input| {
            self.keep(input, kept, renumbered)
        });
        let new = kept.add(node);
        renumbered.insert(id, new);
        new
    }
}

/// `pieces` with each value mapped.
fn map_pieces(pieces: &[Piece], map: &mut impl FnMut(NodeId) -> NodeId) -> Vec<Piece> {
    pieces
        .iter()
        .map(|piece| Piece {
            value: map(piece.value),
            ..*piece
        })
        .collect()
}

/// `node` with each input mapped.
pub(super) fn map_inputs(node: &Node, map: &mut impl FnMut(NodeId) -> NodeId) -> Node {
    match node {
        Node::Pointer {
            base,
            offset,
            index,
            scale,
        } => Node::Pointer {
            base: map(*base),
            offset: *offset,
            index: index.map(&mut *map),
            scale: *scale,
        },
        Node::Join(pieces) => Node::Join(map_pieces(pieces, map)),
        Node::Part {
            value,
            offset,
            size,
        } => Node::Part {
            value: map(*value),
            offset: *offset,
            size: *size,
        },
        Node::Merge { old, new, size } => Node::Merge {
            old: map(*old),
            new: map(*new),
            size: *size,
        },
        Node::Flags {
            kind,
            first,
            second,
            size,
        } => Node::Flags {
            kind: *kind,
            first: map(*first),
            second: map(*second),
            size: *size,
        },
        Node::SignFlags { result, size } => Node::SignFlags {
            result: map(*result),
            size: *size,
        },
        Node::Slot { table, offset } => Node::Slot {
            table: map(*table),
            offset: *offset,
        },
        Node::Load {
            base,
            offset,
            size,
            index,
            scale,
        } => Node::Load {
            base: map(*base),
            offset: *offset,
            size: *size,
            index: index.map(&mut *map),
            scale: *scale,
        },
        Node::Op {
            mnemonic,
            size,
            inputs,
        } => Node::Op {
            mnemonic: *mnemonic,
            size: *size,
            inputs: inputs.map(|input| input.map(&mut *map)),
        },
        Node::Predicate { condition, flags } => Node::Predicate {
            condition: *condition,
            flags: map(*flags),
        },
        Node::Select {
            condition,
            flags,
            chosen,
            kept,
            size,
        } => Node::Select {
            condition: *condition,
            flags: map(*flags),
            chosen: map(*chosen),
            kept: map(*kept),
            size: *size,
        },
        Node::Arg(_)
        | Node::FloatArg(_)
        | Node::StackArg(_)
        | Node::Saved(_)
        | Node::SavedSpill(_)
        | Node::Const(_)
        | Node::Text(_)
        | Node::Import(_)
        | Node::Address(_)
        | Node::Temp(_)
        | Node::Result(_)
        | Node::FloatResult(_)
        | Node::StackPointer(_)
        | Node::Unset
        | Node::Var { .. }
        | Node::ThreadArray
        | Node::ThreadId
        | Node::Unread(_)
        | Node::Direct(_) => node.clone(),
    }
}

/// `operation` with each value mapped.
pub(super) fn map_operation(
    operation: &Operation,
    map: &mut impl FnMut(NodeId) -> NodeId,
) -> Operation {
    match operation {
        Operation::Let { key, value } => Operation::Let {
            key: *key,
            value: map(*value),
        },
        Operation::Call {
            at,
            callee,
            arguments,
            floats,
            stack,
        } => Operation::Call {
            at: *at,
            callee: map(*callee),
            arguments: arguments.map(&mut *map),
            floats: floats.map(&mut *map),
            stack: stack.iter().map(|value| map(*value)).collect(),
        },
        Operation::Store {
            base,
            offset,
            size,
            index,
            scale,
            value,
        } => Operation::Store {
            base: map(*base),
            offset: *offset,
            size: *size,
            index: index.map(&mut *map),
            scale: *scale,
            value: map(*value),
        },
        Operation::Copy {
            target,
            source,
            count,
            size,
        } => Operation::Copy {
            target: map(*target),
            source: map(*source),
            count: map(*count),
            size: *size,
        },
        Operation::Fill {
            target,
            value,
            count,
            size,
        } => Operation::Fill {
            target: map(*target),
            value: map(*value),
            count: map(*count),
            size: *size,
        },
        Operation::Assign(pairs) => Operation::Assign(
            pairs
                .iter()
                .map(|(variable, value)| (map(*variable), map(*value)))
                .collect(),
        ),
    }
}

/// `end` with each value mapped.
pub(super) fn map_end(end: &End, map: &mut impl FnMut(NodeId) -> NodeId) -> End {
    match end {
        End::Return { rax, xmm0 } => End::Return {
            rax: map(*rax),
            xmm0: map(*xmm0),
        },
        End::Branch {
            condition,
            flags,
            taken,
            next,
        } => End::Branch {
            condition: *condition,
            flags: map(*flags),
            taken: *taken,
            next: *next,
        },
        End::Goto(target) => End::Goto(*target),
        End::Tail {
            callee,
            arguments,
            floats,
            stack,
            own_stack,
        } => End::Tail {
            callee: map(*callee),
            arguments: arguments.map(&mut *map),
            floats: floats.map(&mut *map),
            stack: stack.iter().map(|value| map(*value)).collect(),
            own_stack: *own_stack,
        },
    }
}

#[cfg(test)]
mod tests {
    use nw_content::player_script::VarKey;

    use super::*;

    #[test]
    fn an_equal_value_is_one_node() {
        let mut values = Values::default();
        let first = values.add(Node::Arg(1));
        let part = values.add(Node::Part {
            value: first,
            offset: 0,
            size: 4,
        });
        assert_eq!(values.add(Node::Arg(1)), first);
        assert_eq!(
            values.add(Node::Part {
                value: first,
                offset: 0,
                size: 4
            }),
            part
        );
    }

    #[test]
    fn an_unread_input_marks_the_value() {
        let mut values = Values::default();
        let unread = values.add(Node::Unread(0));
        let read = values.add(Node::Arg(2));
        let part = values.add(Node::Part {
            value: unread,
            offset: 0,
            size: 4,
        });
        assert!(values.has_unread(part));
        assert!(!values.has_unread(read));
    }

    #[test]
    fn a_piece_of_a_constant_is_its_bytes() {
        let mut values = Values::default();
        let constant = values.add(Node::Const(0x1122_3344));
        let piece = values.piece(constant, 1, 2);
        assert_eq!(values.node(piece), &Node::Const(0x2233));
        let whole = values.add(Node::Const(u128::MAX));
        let all = values.piece(whole, 0, 16);
        assert_eq!(values.node(all), &Node::Const(u128::MAX));
    }

    #[test]
    fn a_piece_of_a_merge_reads_its_new_bytes() {
        let mut values = Values::default();
        let old = values.add(Node::Arg(1));
        let new = values.add(Node::Arg(2));
        let merged = values.add(Node::Merge { old, new, size: 4 });
        let low = values.piece(merged, 0, 2);
        assert_eq!(
            values.node(low),
            &Node::Part {
                value: new,
                offset: 0,
                size: 2
            }
        );
    }

    /// A variable read through another one stays; one that only feeds itself goes.
    #[test]
    fn a_set_nothing_reads_is_taken_out() {
        let mut values = Values::default();
        let mut variable = |slot| {
            values.add(Node::Var {
                block: 0x20,
                key: VarKey::Stack(slot),
            })
        };
        let (read, through, unread) = (variable(0), variable(8), variable(16));
        let argument = values.add(Node::Arg(1));
        let block = |operations, end| Block {
            start: 0x10,
            operations,
            end,
        };
        let end = End::Return {
            rax: read,
            xmm0: argument,
        };
        let sets = vec![(read, through), (through, argument), (unread, unread)];
        let kept = vec![(read, through), (through, argument)];
        assert_eq!(
            values.without_unread_sets(vec![
                block(vec![Operation::Assign(sets)], end.clone()),
                block(
                    vec![Operation::Assign(vec![(unread, argument)])],
                    end.clone()
                ),
            ]),
            vec![
                block(vec![Operation::Assign(kept)], end.clone()),
                block(Vec::new(), end),
            ]
        );
    }

    #[test]
    fn compact_keeps_only_used_nodes() {
        let mut values = Values::default();
        values.add(Node::Arg(4));
        let rax = values.add(Node::Arg(1));
        let xmm0 = values.add(Node::FloatArg(1));
        let (nodes, blocks) = values.compact(vec![Block {
            start: 0x10,
            operations: Vec::new(),
            end: End::Return { rax, xmm0 },
        }]);
        assert_eq!(nodes, vec![Node::Arg(1), Node::FloatArg(1)]);
        assert_eq!(blocks[0].end, End::Return { rax: 0, xmm0: 1 });
    }
}
