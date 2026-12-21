// SPDX-License-Identifier: AGPL-3.0-or-later
//! The table as JSON lists, a form people and the private tools read: `{function: {block:
//! {"operations": [...], "end": [...]}}}`, every value written out in full (`["arg", 1]`,
//! `["load", ["arg", 1], 8, 8, null, null]`). The value forms are those of
//! [`nw_content::player_script::Node`], by the names the private reader gives them.

use std::fmt::Write as _;

use nw_content::player_script::{
    Block, End, Function, Node, NodeId, Operation, Piece, PlayerScript, TempKey, VarKey,
};

use super::function::signed_hex;

/// The listing of `table`.
#[must_use]
pub(super) fn listing(table: &PlayerScript) -> String {
    let mut out = String::from("{");
    for (number, function) in table.functions.iter().enumerate() {
        if number > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "\"{:#x}\": ", function.address);
        write_function(&mut out, function, &table.texts);
    }
    out.push('}');
    out
}

/// The listing of value `id` of `nodes`.
pub(super) fn value_text(nodes: &[Node], texts: &[String], id: NodeId) -> String {
    let mut out = String::new();
    Writer { nodes, texts }.value(&mut out, id);
    out
}

fn write_function(out: &mut String, function: &Function, texts: &[String]) {
    let writer = Writer {
        nodes: &function.nodes,
        texts,
    };
    out.push('{');
    for (number, block) in function.blocks.iter().enumerate() {
        if number > 0 {
            out.push_str(", ");
        }
        writer.block(out, block);
    }
    out.push('}');
}

struct Writer<'a> {
    nodes: &'a [Node],
    texts: &'a [String],
}

impl Writer<'_> {
    fn text(&self, out: &mut String, id: u32) {
        string(out, self.texts.get(id as usize).map_or("", String::as_str));
    }

    fn block(&self, out: &mut String, block: &Block) {
        let _ = write!(out, "\"{:#x}\": {{\"operations\": [", block.start);
        for (number, operation) in block.operations.iter().enumerate() {
            if number > 0 {
                out.push_str(", ");
            }
            self.operation(out, operation);
        }
        out.push_str("], \"end\": ");
        self.end(out, &block.end);
        out.push('}');
    }

    fn operation(&self, out: &mut String, operation: &Operation) {
        match operation {
            Operation::Let { key, value } => {
                out.push_str("[\"let\", ");
                temp_key(out, *key);
                self.rest(out, &[*value]);
            }
            Operation::Call {
                at,
                callee,
                arguments,
                floats,
                stack,
            } => {
                let _ = write!(out, "[\"call\", {at}, ");
                self.value(out, *callee);
                out.push_str(", ");
                self.list(out, arguments);
                out.push_str(", ");
                self.list(out, floats);
                out.push_str(", ");
                self.list(out, stack);
                out.push(']');
            }
            Operation::Store {
                base,
                offset,
                size,
                index,
                scale,
                value,
            } => {
                out.push_str("[\"store\", ");
                self.value(out, *base);
                let _ = write!(out, ", {offset}, {size}, ");
                self.optional(out, *index);
                out.push_str(", ");
                optional_number(out, *scale);
                self.rest(out, &[*value]);
            }
            Operation::Copy {
                target,
                source,
                count,
                size,
            } => {
                out.push_str("[\"copy\", ");
                self.value(out, *target);
                self.rest_open(out, &[*source, *count]);
                let _ = write!(out, ", {size}]");
            }
            Operation::Assign(pairs) => {
                out.push_str("[\"assign\", [");
                for (number, (variable, value)) in pairs.iter().enumerate() {
                    if number > 0 {
                        out.push_str(", ");
                    }
                    out.push('[');
                    self.value(out, *variable);
                    self.rest(out, &[*value]);
                }
                out.push_str("]]");
            }
        }
    }

    fn end(&self, out: &mut String, end: &End) {
        match end {
            End::Return { rax, xmm0 } => {
                out.push_str("[\"return\", ");
                self.value(out, *rax);
                self.rest(out, &[*xmm0]);
            }
            End::Branch {
                condition,
                flags,
                taken,
                next,
            } => {
                let _ = write!(out, "[\"branch\", \"{}\", ", condition.name());
                self.value(out, *flags);
                let _ = write!(out, ", {taken}, {next}]");
            }
            End::Goto(target) => {
                out.push_str("[\"goto\", ");
                optional_number(out, *target);
                out.push(']');
            }
            End::Tail {
                callee,
                arguments,
                floats,
                stack,
            } => {
                out.push_str("[\"tail\", ");
                self.value(out, *callee);
                out.push_str(", ");
                self.list(out, arguments);
                out.push_str(", ");
                self.list(out, floats);
                out.push_str(", ");
                self.list(out, stack);
                out.push(']');
            }
        }
    }

    /// `, value, ...]`: the last values of a list.
    fn rest(&self, out: &mut String, values: &[NodeId]) {
        self.rest_open(out, values);
        out.push(']');
    }

    /// `, value, ...`: more values of a list.
    fn rest_open(&self, out: &mut String, values: &[NodeId]) {
        for value in values {
            out.push_str(", ");
            self.value(out, *value);
        }
    }

    fn list(&self, out: &mut String, values: &[NodeId]) {
        out.push('[');
        for (number, value) in values.iter().enumerate() {
            if number > 0 {
                out.push_str(", ");
            }
            self.value(out, *value);
        }
        out.push(']');
    }

    fn optional(&self, out: &mut String, value: Option<NodeId>) {
        match value {
            Some(value) => self.value(out, value),
            None => out.push_str("null"),
        }
    }

    /// `{"0x0": [size, value], ...}`: a stack object.
    fn object(&self, out: &mut String, pieces: &[Piece]) {
        out.push('{');
        for (number, piece) in pieces.iter().enumerate() {
            if number > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "\"{}\": [{}, ", signed_hex(piece.offset), piece.size);
            self.value(out, piece.value);
            out.push(']');
        }
        out.push('}');
    }

    fn value(&self, out: &mut String, id: NodeId) {
        match &self.nodes[id as usize] {
            Node::Arg(number) => {
                let _ = write!(out, "[\"arg\", {number}]");
            }
            Node::FloatArg(number) => {
                let _ = write!(out, "[\"farg\", {number}]");
            }
            Node::StackArg(number) => {
                let _ = write!(out, "[\"stack_arg\", {number}]");
            }
            Node::Saved(register) => {
                let _ = write!(out, "[\"saved\", \"{}\"]", register.name());
            }
            Node::SavedSpill(slot) => {
                let _ = write!(out, "[\"saved\", \"spill {}\"]", signed_hex(*slot));
            }
            Node::Const(value) => {
                let _ = write!(out, "[\"const\", {value}]");
            }
            Node::Text(text) => {
                out.push_str("[\"text\", ");
                self.text(out, *text);
                out.push(']');
            }
            Node::Import(text) => {
                out.push_str("[\"import\", ");
                self.text(out, *text);
                out.push(']');
            }
            Node::Address(address) => {
                let _ = write!(out, "[\"address\", {address}]");
            }
            Node::Temp(key) => {
                out.push_str("[\"temp\", ");
                temp_key(out, *key);
                out.push(']');
            }
            Node::Result(call) => {
                let _ = write!(out, "[\"result\", {call}]");
            }
            Node::FloatResult(call) => {
                let _ = write!(out, "[\"fresult\", {call}]");
            }
            Node::Out { call, slot } => {
                let _ = write!(out, "[\"out\", {call}, {slot}]");
            }
            Node::Pointer {
                base,
                offset,
                index,
                scale,
            } => {
                out.push_str("[\"pointer\", ");
                self.value(out, *base);
                let _ = write!(out, ", {offset}, ");
                self.optional(out, *index);
                out.push_str(", ");
                optional_number(out, *scale);
                out.push(']');
            }
            Node::StackPointer(slot) => {
                let _ = write!(out, "[\"stack_pointer\", {slot}]");
            }
            Node::Object { start, pieces } => {
                let _ = write!(out, "[\"object\", {start}, ");
                self.object(out, pieces);
                out.push(']');
            }
            Node::Part {
                value,
                offset,
                size,
            } => {
                out.push_str("[\"part\", ");
                self.value(out, *value);
                let _ = write!(out, ", {offset}, {size}]");
            }
            Node::Join(pieces) => {
                out.push_str("[\"join\", [");
                for (number, piece) in pieces.iter().enumerate() {
                    if number > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "[{}, {}, ", piece.offset, piece.size);
                    self.value(out, piece.value);
                    out.push(']');
                }
                out.push_str("]]");
            }
            Node::Merge { old, new, size } => {
                out.push_str("[\"merge\", ");
                self.value(out, *old);
                self.rest_open(out, &[*new]);
                let _ = write!(out, ", {size}]");
            }
            Node::Unset => out.push_str("[\"unset\"]"),
            Node::Var { block, key } => {
                let _ = write!(out, "[\"var\", \"{block:#x}\", ");
                match key {
                    VarKey::Register(register) => {
                        let _ = write!(out, "\"{}\"", register.name());
                    }
                    VarKey::Flags => out.push_str("\"flags\""),
                    VarKey::Stack(slot) => {
                        let _ = write!(out, "{slot}");
                    }
                }
                out.push(']');
            }
            Node::ThreadArray => out.push_str("[\"thread_array\"]"),
            Node::ThreadId => out.push_str("[\"thread_id\"]"),
            Node::Unread(text) => {
                out.push_str("[\"?\", ");
                self.text(out, *text);
                out.push(']');
            }
            Node::Flags {
                kind,
                first,
                second,
                size,
            } => {
                let _ = write!(out, "[\"{}\", ", kind.name());
                self.value(out, *first);
                self.rest_open(out, &[*second]);
                let _ = write!(out, ", {size}]");
            }
            Node::SignFlags { result, size } => {
                out.push_str("[\"sign\", ");
                self.value(out, *result);
                let _ = write!(out, ", {size}]");
            }
            Node::Direct(address) => {
                let _ = write!(out, "[\"direct\", {address}]");
            }
            Node::Slot { object, offset } => {
                out.push_str("[\"slot\", ");
                self.value(out, *object);
                let _ = write!(out, ", {offset}]");
            }
            Node::Load {
                base,
                offset,
                size,
                index,
                scale,
            } => {
                out.push_str("[\"load\", ");
                self.value(out, *base);
                let _ = write!(out, ", {offset}, {size}, ");
                self.optional(out, *index);
                out.push_str(", ");
                optional_number(out, *scale);
                out.push(']');
            }
            Node::StackLoad {
                object,
                size,
                index,
                scale,
            } => {
                out.push_str("[\"stack_load\", ");
                self.object(out, object);
                let _ = write!(out, ", {size}, ");
                self.optional(out, *index);
                out.push_str(", ");
                optional_number(out, *scale);
                out.push(']');
            }
            Node::ArrayStore {
                array,
                array_size,
                size,
                index,
                scale,
                value,
            } => {
                out.push_str("[\"array_store\", ");
                self.value(out, *array);
                let _ = write!(out, ", {array_size}, {size}, ");
                self.optional(out, *index);
                out.push_str(", ");
                optional_number(out, *scale);
                self.rest(out, &[*value]);
            }
            Node::Op {
                mnemonic,
                size,
                inputs,
            } => {
                out.push_str("[\"op\", ");
                self.text(out, *mnemonic);
                let _ = write!(out, ", {size}");
                for input in inputs {
                    out.push_str(", ");
                    self.optional(out, *input);
                }
                out.push(']');
            }
            Node::Predicate { condition, flags } => {
                let _ = write!(out, "[\"predicate\", \"{}\", ", condition.name());
                self.value(out, *flags);
                out.push(']');
            }
            Node::Select {
                condition,
                flags,
                chosen,
                kept,
                size,
            } => {
                let _ = write!(out, "[\"select\", \"{}\", ", condition.name());
                self.value(out, *flags);
                self.rest_open(out, &[*chosen, *kept]);
                let _ = write!(out, ", {size}]");
            }
        }
    }
}

/// A JSON string.
fn string(out: &mut String, text: &str) {
    out.push_str(&serde_json::to_string(text).expect("a string encodes"));
}

/// A temporary's key: its instruction, `.high` for the upper half of a wide result.
fn temp_key(out: &mut String, key: TempKey) {
    let _ = write!(
        out,
        "\"{:#x}{}\"",
        key.at,
        if key.high { ".high" } else { "" }
    );
}

fn optional_number(out: &mut String, value: Option<impl std::fmt::Display>) {
    match value {
        Some(value) => {
            let _ = write!(out, "{value}");
        }
        None => out.push_str("null"),
    }
}

#[cfg(test)]
mod tests {
    use nw_content::player_script::{Condition, Register};

    use super::*;

    #[test]
    fn a_function_lists_as_the_private_reader_writes_it() {
        let table = PlayerScript {
            texts: vec!["add".to_owned()],
            data: Vec::new(),
            functions: vec![Function {
                address: 0x10,
                nodes: vec![
                    Node::Arg(1),
                    Node::Const(4),
                    Node::Op {
                        mnemonic: 0,
                        size: 8,
                        inputs: [Some(0), Some(1), None],
                    },
                    Node::Var {
                        block: 0x20,
                        key: VarKey::Stack(-40),
                    },
                    Node::Saved(Register::General(3)),
                    Node::Flags {
                        kind: nw_content::player_script::FlagKind::Cmp,
                        first: 0,
                        second: 1,
                        size: 4,
                    },
                ],
                blocks: vec![Block {
                    start: 0x10,
                    operations: vec![
                        Operation::Let {
                            key: TempKey {
                                at: 0x12,
                                high: false,
                            },
                            value: 2,
                        },
                        Operation::Assign(vec![(3, 4)]),
                    ],
                    end: End::Branch {
                        condition: Condition::Ne,
                        flags: 5,
                        taken: 0x20,
                        next: 0x18,
                    },
                }],
            }],
        };
        assert_eq!(
            listing(&table),
            "{\"0x10\": {\"0x10\": {\"operations\": [[\"let\", \"0x12\", [\"op\", \"add\", 8, \
             [\"arg\", 1], [\"const\", 4], null]], [\"assign\", [[[\"var\", \"0x20\", -40], \
             [\"saved\", \"rbx\"]]]]], \"end\": [\"branch\", \"ne\", [\"cmp\", [\"arg\", 1], \
             [\"const\", 4], 4], 32, 24]}}}"
        );
    }
}
