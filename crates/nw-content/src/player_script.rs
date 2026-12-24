// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's Slayer script as programs (`combat/player-script.bin`, written by `content-tool
//! player-script`, read here): the client's compiled script functions, read out of the game
//! program of the install, for the server to run as the client runs them, with the game data
//! those functions read that the server's objects hold for them: the program's item classes and
//! the player's paperdoll slot data.
//!
//! A function is blocks of operations over values. A value is a node of the function's node list
//! ([`NodeId`]); nodes are shared, so a value the code uses twice is stored once. A value names
//! no meaning: an argument stays its position ([`Node::Arg`]), a call through an object's table
//! stays the table and the offset ([`Node::Slot`]), and the runtime gives the meaning.
//!
//! The file is a content container ([`crate::container`]): it names its client build, and
//! [`PlayerScript::load`] refuses a file of another build.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::container::{
    ContainerError, ContainerSpec, decode_value, encode_value, read_file, write_file,
};
use crate::layout::{ContentLayout, PLAYER_SCRIPT};
use crate::player_attacks::sampled_at;

/// The container of the file.
pub const PLAYER_SCRIPT_CONTAINER: ContainerSpec = ContainerSpec {
    magic: *b"NWPS",
    format_version: 1,
    schema_hash: 10,
};

/// A node of a function's node list.
pub type NodeId = u32;
/// A text of the table's text list ([`PlayerScript::texts`]).
pub type TextId = u32;

/// A register of the program's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Register {
    /// A general register, by its number (rax 0, rcx 1, rdx 2, rbx 3, rsp 4, rbp 5, rsi 6,
    /// rdi 7, r8 8 to r15 15).
    General(u8),
    /// A vector register, by its number.
    Vector(u8),
}

/// The names of the general registers, by number.
const GENERAL_NAMES: [&str; 16] = [
    "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13",
    "r14", "r15",
];

impl Register {
    /// The register's 64-bit (or vector) name: `rax`, `r8`, `xmm3`.
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::General(number) => GENERAL_NAMES[usize::from(number)].to_owned(),
            Self::Vector(number) => format!("xmm{number}"),
        }
    }

    /// The register of a 64-bit (or vector) name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if let Some(number) = name.strip_prefix("xmm") {
            return number.parse().ok().map(Self::Vector);
        }
        GENERAL_NAMES
            .iter()
            .position(|known| *known == name)
            .and_then(|number| u8::try_from(number).ok())
            .map(Self::General)
    }
}

/// What a path variable stands for: a register, the flags or a stack slot (its offset from the
/// stack pointer at entry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VarKey {
    /// A register.
    Register(Register),
    /// The flags.
    Flags,
    /// A stack slot.
    Stack(i64),
}

/// The key of a temporary: the address of the instruction that computed it, and whether it is
/// the upper half of a one-operand multiply or divide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TempKey {
    /// The instruction.
    pub at: u64,
    /// The upper half (rdx) of a one-operand multiply or divide.
    pub high: bool,
}

/// A condition of a jump, a `set` or a `cmov`, by its name after the `j`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Condition {
    /// Equal (zero).
    E,
    /// Not equal.
    Ne,
    /// Below (carry).
    B,
    /// Below or equal.
    Be,
    /// Above.
    A,
    /// Above or equal (no carry).
    Ae,
    /// Less (signed).
    L,
    /// Less or equal (signed).
    Le,
    /// Greater (signed).
    G,
    /// Greater or equal (signed).
    Ge,
    /// Sign.
    S,
    /// No sign.
    Ns,
    /// Parity (an unordered float compare).
    P,
    /// No parity.
    Np,
}

/// Every condition, with its name.
pub const CONDITIONS: [(Condition, &str); 14] = [
    (Condition::E, "e"),
    (Condition::Ne, "ne"),
    (Condition::B, "b"),
    (Condition::Be, "be"),
    (Condition::A, "a"),
    (Condition::Ae, "ae"),
    (Condition::L, "l"),
    (Condition::Le, "le"),
    (Condition::G, "g"),
    (Condition::Ge, "ge"),
    (Condition::S, "s"),
    (Condition::Ns, "ns"),
    (Condition::P, "p"),
    (Condition::Np, "np"),
];

impl Condition {
    /// The condition's name: `e`, `ae`.
    #[must_use]
    pub fn name(self) -> &'static str {
        CONDITIONS
            .iter()
            .find(|(condition, _)| *condition == self)
            .map_or("", |(_, name)| name)
    }

    /// The condition of a name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        CONDITIONS
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(condition, _)| *condition)
    }
}

/// The instruction that set the flags, for its two inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlagKind {
    /// `test a, b` (also a logic operation: its result with itself).
    Test,
    /// `cmp a, b` (also `sub`, and `neg` as a compare of 0 with its input).
    Cmp,
    /// `comiss a, b`.
    Comiss,
    /// `ucomiss a, b`.
    Ucomiss,
    /// `comisd a, b`.
    Comisd,
    /// `ucomisd a, b`.
    Ucomisd,
    /// `bt a, b` (also `bts`, `btr`, `btc`): the carry is bit b of a.
    Bit,
}

impl FlagKind {
    /// The kind's name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Cmp => "cmp",
            Self::Comiss => "comiss",
            Self::Ucomiss => "ucomiss",
            Self::Comisd => "comisd",
            Self::Ucomisd => "ucomisd",
            Self::Bit => "bit",
        }
    }
}

/// Bytes of a value at an offset: a slot of a stack object or of a join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Piece {
    /// The offset.
    pub offset: i64,
    /// The size in bytes.
    pub size: u32,
    /// The value.
    pub value: NodeId,
}

/// A value, or what an operation computes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Node {
    /// Integer argument n (1 to 4) at entry.
    Arg(u8),
    /// Float argument n (1 to 4) at entry.
    FloatArg(u8),
    /// Argument n (5 on) on the stack.
    StackArg(u8),
    /// The caller's value of a register the function keeps for it.
    Saved(Register),
    /// The caller's spill area at entry + offset.
    SavedSpill(i64),
    /// A constant (a read-only constant, or a value of the program's data that only its static
    /// initializer sets, from a read-only constant).
    Const(u128),
    /// The address of a C string of the program.
    Text(TextId),
    /// An imported function (`dll!function`).
    Import(TextId),
    /// Another address of the program; a load or store at it is the program's data.
    Address(u64),
    /// What a `let` computed.
    Temp(TempKey),
    /// What the call at this address gave in rax.
    Result(u64),
    /// What the call at this address gave in xmm0.
    FloatResult(u64),
    /// The address base + offset + index * scale.
    Pointer {
        /// The base.
        base: NodeId,
        /// The offset.
        offset: i64,
        /// The index, if any.
        index: Option<NodeId>,
        /// The scale of the index.
        scale: Option<u8>,
    },
    /// A stack address: its offset from the stack pointer at entry. A stack object whose
    /// address the code takes (passes, stores, or reads at an index) is kept in the frame's
    /// memory: each read and write of it is a load or a store through its address.
    StackPointer(i64),
    /// Bytes of a value.
    Part {
        /// The value.
        value: NodeId,
        /// The first byte.
        offset: i64,
        /// The byte count.
        size: u32,
    },
    /// Bytes from smaller writes.
    Join(Vec<Piece>),
    /// `old` with its low `size` bytes from `new`.
    Merge {
        /// The value kept above.
        old: NodeId,
        /// The low bytes.
        new: NodeId,
        /// Their count.
        size: u32,
    },
    /// Bytes never written (the code does not depend on them).
    Unset,
    /// A path variable of a block.
    Var {
        /// The block.
        block: u64,
        /// What it stands for.
        key: VarKey,
    },
    /// The thread's array of thread-local blocks.
    ThreadArray,
    /// The thread's id.
    ThreadId,
    /// A value the reader cannot give (the code does not depend on it where it stays).
    Unread(TextId),
    /// The flags of a two-input instruction.
    Flags {
        /// The instruction.
        kind: FlagKind,
        /// Its first input.
        first: NodeId,
        /// Its second input.
        second: NodeId,
        /// Its operand size.
        size: u32,
    },
    /// The zero and sign flags of a result.
    SignFlags {
        /// The result.
        result: NodeId,
        /// Its size.
        size: u32,
    },
    /// A direct callee.
    Direct(u64),
    /// The function at `offset` of a function table (`call [table + offset]`, the table read
    /// from its object before).
    Slot {
        /// The table.
        table: NodeId,
        /// The offset in its table.
        offset: i64,
    },
    /// A memory read at base + offset + index * scale.
    Load {
        /// The base.
        base: NodeId,
        /// The offset.
        offset: i64,
        /// The bytes read.
        size: u32,
        /// The index, if any.
        index: Option<NodeId>,
        /// Its scale.
        scale: Option<u8>,
    },
    /// An instruction's result from its inputs, to `size` bytes.
    Op {
        /// The instruction (a text of [`PlayerScript::texts`]).
        mnemonic: TextId,
        /// The result's size.
        size: u32,
        /// Up to three inputs.
        inputs: [Option<NodeId>; 3],
    },
    /// 1 when `condition` holds of `flags`, else 0.
    Predicate {
        /// The condition.
        condition: Condition,
        /// The flags.
        flags: NodeId,
    },
    /// `chosen` when `condition` holds of `flags`, else `kept`.
    Select {
        /// The condition.
        condition: Condition,
        /// The flags.
        flags: NodeId,
        /// The value when it holds.
        chosen: NodeId,
        /// The value when it does not.
        kept: NodeId,
        /// The size.
        size: u32,
    },
}

impl Node {
    /// Gives each value this one is made of to `take`.
    pub fn each_input(&self, mut take: impl FnMut(NodeId)) {
        match self {
            Self::Pointer { base, index, .. } | Self::Load { base, index, .. } => {
                take(*base);
                index.iter().copied().for_each(take);
            }
            Self::Part { value, .. } => take(*value),
            Self::Join(pieces) => pieces.iter().for_each(|piece| take(piece.value)),
            Self::Merge { old, new, .. } => {
                take(*old);
                take(*new);
            }
            Self::Flags { first, second, .. } => {
                take(*first);
                take(*second);
            }
            Self::SignFlags { result, .. } => take(*result),
            Self::Slot { table, .. } => take(*table),
            Self::Op { inputs, .. } => inputs.iter().flatten().copied().for_each(take),
            Self::Predicate { flags, .. } => take(*flags),
            Self::Select {
                flags,
                chosen,
                kept,
                ..
            } => {
                take(*flags);
                take(*chosen);
                take(*kept);
            }
            Self::Arg(_)
            | Self::FloatArg(_)
            | Self::StackArg(_)
            | Self::Saved(_)
            | Self::SavedSpill(_)
            | Self::Const(_)
            | Self::Text(_)
            | Self::Import(_)
            | Self::Address(_)
            | Self::Temp(_)
            | Self::Result(_)
            | Self::FloatResult(_)
            | Self::StackPointer(_)
            | Self::Unset
            | Self::Var { .. }
            | Self::ThreadArray
            | Self::ThreadId
            | Self::Unread(_)
            | Self::Direct(_) => {}
        }
    }
}

impl Operation {
    /// Gives each value the operation reads to `take` (not the path variables it sets).
    pub fn each_input(&self, mut take: impl FnMut(NodeId)) {
        match self {
            Self::Let { value, .. } => take(*value),
            Self::Call {
                callee,
                arguments,
                floats,
                stack,
                ..
            } => {
                take(*callee);
                arguments
                    .iter()
                    .chain(floats)
                    .chain(stack)
                    .copied()
                    .for_each(take);
            }
            Self::Store {
                base, index, value, ..
            } => {
                take(*base);
                index.iter().copied().for_each(&mut take);
                take(*value);
            }
            Self::Copy {
                target,
                source: value,
                count,
                ..
            }
            | Self::Fill {
                target,
                value,
                count,
                ..
            } => {
                take(*target);
                take(*value);
                take(*count);
            }
            Self::Assign(pairs) => pairs.iter().for_each(|(_, value)| take(*value)),
        }
    }
}

impl End {
    /// Gives each value the end reads to `take`.
    pub fn each_input(&self, mut take: impl FnMut(NodeId)) {
        match self {
            Self::Return { rax, xmm0 } => {
                take(*rax);
                take(*xmm0);
            }
            Self::Branch { flags, .. } => take(*flags),
            Self::Goto(_) => {}
            Self::Tail {
                callee,
                arguments,
                floats,
                stack,
                ..
            } => {
                take(*callee);
                arguments
                    .iter()
                    .chain(floats)
                    .chain(stack)
                    .copied()
                    .for_each(take);
            }
        }
    }
}

/// One operation of a block, in program order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    /// Computes a temporary.
    Let {
        /// Its key.
        key: TempKey,
        /// What it computes.
        value: NodeId,
    },
    /// A call.
    Call {
        /// The call's address.
        at: u64,
        /// The callee.
        callee: NodeId,
        /// Integer arguments 1 to 4.
        arguments: [NodeId; 4],
        /// Float arguments 1 to 4.
        floats: [NodeId; 4],
        /// Arguments 5 on.
        stack: Vec<NodeId>,
    },
    /// A memory write at base + offset + index * scale.
    Store {
        /// The base.
        base: NodeId,
        /// The offset.
        offset: i64,
        /// The bytes written.
        size: u32,
        /// The index, if any.
        index: Option<NodeId>,
        /// Its scale.
        scale: Option<u8>,
        /// What is written.
        value: NodeId,
    },
    /// Copies `count` elements of `size` bytes from `source` to `target`, one at a time from
    /// the first (a copy onto its own source repeats it).
    Copy {
        /// Where to.
        target: NodeId,
        /// From where.
        source: NodeId,
        /// How many elements.
        count: NodeId,
        /// The element size.
        size: u32,
    },
    /// Writes `count` elements of `size` bytes from `target` on, each the low `size` bytes of
    /// `value`.
    Fill {
        /// Where to.
        target: NodeId,
        /// The value.
        value: NodeId,
        /// How many elements.
        count: NodeId,
        /// The element size.
        size: u32,
    },
    /// Sets path variables on the way out of the block (every value is read before any is
    /// set): the block's last operation, before a branch or a goto, whose test reads the
    /// values from before it.
    Assign(Vec<(NodeId, NodeId)>),
}

/// How a block ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum End {
    /// Returns rax and xmm0.
    Return {
        /// The integer result.
        rax: NodeId,
        /// The float result.
        xmm0: NodeId,
    },
    /// Goes to `taken` when `condition` holds of `flags`, else to `next`.
    Branch {
        /// The condition.
        condition: Condition,
        /// The flags.
        flags: NodeId,
        /// The block when it holds.
        taken: u64,
        /// The block when it does not.
        next: u64,
    },
    /// Goes on at a block (`None`: the code runs past the function's end).
    Goto(Option<u64>),
    /// Jumps to a callee, which returns to this function's caller: a jump out of the function;
    /// also the taken path of a conditional jump out of it (a block that starts at its target),
    /// and a call with an `int3` right after it, which does not return.
    Tail {
        /// The callee.
        callee: NodeId,
        /// Integer arguments 1 to 4.
        arguments: [NodeId; 4],
        /// Float arguments 1 to 4.
        floats: [NodeId; 4],
        /// Arguments 5 on.
        stack: Vec<NodeId>,
        /// Whether the callee's stack arguments past `stack` are this function's own: a jump
        /// leaves the stack as it is, a call that does not return does not.
        own_stack: bool,
    },
}

/// A block of a function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Its first instruction's address.
    pub start: u64,
    /// Its operations.
    pub operations: Vec<Operation>,
    /// How it ends.
    pub end: End,
}

/// A function of the script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Function {
    /// Its address in the program.
    pub address: u64,
    /// Its values.
    pub nodes: Vec<Node>,
    /// Its blocks, by address; the first is the entry.
    pub blocks: Vec<Block>,
}

/// Bytes of the program's data as the loaded program holds them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataBytes {
    /// The first byte's address.
    pub address: u64,
    /// The bytes.
    pub bytes: Vec<u8>,
}

/// The table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerScript {
    /// The texts that nodes name: C strings, imports, instruction names and unread reasons.
    pub texts: Vec<String>,
    /// The functions, by address.
    pub functions: Vec<Function>,
    /// The program's data sections, by address, with no two runs touching. The level scripts
    /// share them ([`crate::level_scripts::LevelScripts::load`]).
    pub data: Arc<Vec<DataBytes>>,
    /// The program's thread-local data as each thread starts with it: the template of its TLS
    /// directory (its raw data, then its zero fill).
    pub thread_template: Vec<u8>,
    /// The item classes the program knows in the item rows, by number: the numbers of the bits of
    /// an item definition's class set. A class with two names is there two times.
    pub item_classes: Vec<ItemClass>,
    /// The slot data of the player's paperdoll (the slot database the player slice's paperdoll
    /// component names), in file order.
    pub paperdoll_slots: Vec<PaperdollSlot>,
    /// The player's animations that the functions name, by the CRC of their names.
    pub animations: Vec<ScriptAnimation>,
    /// The classes of the timed steps, by the address of their type id's function.
    pub step_classes: Vec<StepClass>,
    /// Every call the script can make of the server, in order: the table's maker runs the
    /// script through and finds them, and the server checks at its start that it answers them.
    pub host_calls: Vec<HostCall>,
}

/// A call the script makes of the server.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HostCall {
    /// Of a function of the program, by address.
    Function(u64),
    /// Of an imported function (`dll!function`).
    Import(String),
}

impl fmt::Display for HostCall {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Function(address) => write!(formatter, "{address:#x}"),
            Self::Import(name) => formatter.write_str(name),
        }
    }
}

/// A class of the timed steps of the sequences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepClass {
    /// The function that gives the address of the class's type id.
    pub type_id: u64,
    /// The function that makes a step of the class.
    pub maker: u64,
}

/// An animation of the player's character.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptAnimation {
    /// The CRC-32 of its lower-case name.
    pub name: u32,
    /// Its length, s; a blend space's is the average of its examples.
    pub length_s: f32,
    /// What it is.
    pub kind: AnimationKind,
    /// It adds to the pose.
    pub additive: bool,
    /// It plays in a loop.
    pub cycle: bool,
    /// How its root moves the body; `None` for a root that stays.
    pub root: Option<ClipRoot>,
}

/// The root of a clip over one play of it, from where it stands at the clip's start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipRoot {
    /// The time between two places, s: one frame of the clip.
    pub step_s: f32,
    /// Its place, right, forward and up in its frame at the start, m, and the yaw it turned, rad,
    /// counter-clockwise seen from above: one per step from the start to the clip's end.
    pub places: Vec<([f32; 3], f32)>,
}

impl ClipRoot {
    /// The place and the yaw `time_s` after the clip's start: between the two steps around it.
    fn at(&self, time_s: f32) -> ([f32; 3], f32) {
        const MS_PER_SECOND: f32 = 1000.0;
        sampled_at(
            &self.places,
            self.step_s * MS_PER_SECOND,
            time_s * MS_PER_SECOND,
            |(from, from_yaw), (to, to_yaw), share| {
                (
                    std::array::from_fn(|axis| from[axis] + (to[axis] - from[axis]) * share),
                    from_yaw + (to_yaw - from_yaw) * share,
                )
            },
        )
        .unwrap_or_default()
    }

    /// The move, right, forward and up in the root's frame at `from_s`, m, and the turn, rad,
    /// from `from_s` to `to_s`. A loop whose time went back ended a play and began the next.
    #[must_use]
    pub fn step(&self, from_s: f32, to_s: f32) -> ([f32; 3], f32) {
        let (from, from_yaw) = self.at(from_s);
        let (to, to_yaw) = self.at(to_s);
        let (moved, turned) = if to_s < from_s {
            let (end, end_yaw) = self.places.last().copied().unwrap_or_default();
            let next = turned_by(to, end_yaw);
            (
                std::array::from_fn(|axis| end[axis] - from[axis] + next[axis]),
                end_yaw - from_yaw + to_yaw,
            )
        } else {
            (
                std::array::from_fn(|axis| to[axis] - from[axis]),
                to_yaw - from_yaw,
            )
        };
        (turned_by(moved, -from_yaw), turned)
    }
}

/// `[right, forward, up]` turned by `yaw` rad, counter-clockwise seen from above.
fn turned_by([right, forward, up]: [f32; 3], yaw: f32) -> [f32; 3] {
    let (sin, cos) = yaw.sin_cos();
    [right * cos - forward * sin, right * sin + forward * cos, up]
}

/// What an animation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimationKind {
    /// A clip.
    Clip,
    /// A blend space.
    BlendSpace,
    /// An aim or look pose.
    DirectionalPose,
}

/// An item class of the program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemClass {
    /// Its number.
    pub number: u32,
    /// Its name in the `ItemClass` cells, in small letters.
    pub name: String,
}

/// A paperdoll slot's data (`SlotData`, its fields as the client's reflection `FUN_1468f6390`
/// names them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperdollSlot {
    /// `Slot Type`: the slot.
    pub slot: u32,
    /// `Can Be Sheathed`.
    pub can_be_sheathed: bool,
    /// `Can Be Active`.
    pub can_be_active: bool,
    /// `Counts Toward Equip Load`.
    pub counts_toward_equip_load: bool,
    /// `Counts Toward Equip Load When Unsheathed`.
    pub counts_toward_equip_load_when_unsheathed: bool,
}

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum PlayerScriptError {
    /// The container does not read or names another build.
    #[error("player script table {path}: {source}")]
    Container {
        /// The file.
        path: std::path::PathBuf,
        /// Why.
        source: ContainerError,
    },
}

impl PlayerScript {
    /// The table of `layout`; a file of another client build is refused.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerScriptError`] when the file is missing, bad or of another build.
    pub fn load(layout: &ContentLayout) -> Result<Self, PlayerScriptError> {
        let path = layout.file(PLAYER_SCRIPT);
        let container = |source| PlayerScriptError::Container {
            path: path.clone(),
            source,
        };
        let bytes = read_file(&path).map_err(container)?;
        decode_value(&PLAYER_SCRIPT_CONTAINER, &bytes, layout.client_build()).map_err(container)
    }

    /// Writes the table for `client_build` at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`PlayerScriptError`] when the file cannot be written.
    pub fn write(&self, client_build: &str, path: &Path) -> Result<(), PlayerScriptError> {
        let container = |source| PlayerScriptError::Container {
            path: path.to_path_buf(),
            source,
        };
        let bytes =
            encode_value(&PLAYER_SCRIPT_CONTAINER, client_build, self).map_err(container)?;
        write_file(path, &bytes).map_err(container)
    }

    /// The function at `address`.
    #[must_use]
    pub fn function(&self, address: u64) -> Option<&Function> {
        self.functions
            .binary_search_by_key(&address, |function| function.address)
            .ok()
            .map(|index| &self.functions[index])
    }

    /// The text `id`.
    #[must_use]
    pub fn text(&self, id: TextId) -> &str {
        self.texts.get(id as usize).map_or("", String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILD: &str = "25810808";

    fn table() -> PlayerScript {
        PlayerScript {
            texts: vec!["add".to_owned()],
            functions: vec![Function {
                address: 0x1418_0000,
                nodes: vec![Node::Arg(1), Node::Const(1)],
                blocks: vec![Block {
                    start: 0x1418_0000,
                    operations: Vec::new(),
                    end: End::Return { rax: 0, xmm0: 1 },
                }],
            }],
            data: std::sync::Arc::new(vec![DataBytes {
                address: 0x1_4a32_7900,
                bytes: vec![1, 2, 3],
            }]),
            thread_template: vec![4, 5],
            item_classes: vec![ItemClass {
                number: 0x6e,
                name: "Bow".to_owned(),
            }],
            paperdoll_slots: vec![PaperdollSlot {
                slot: 0x18,
                can_be_sheathed: true,
                can_be_active: true,
                counts_toward_equip_load: false,
                counts_toward_equip_load_when_unsheathed: false,
            }],
            step_classes: vec![StepClass {
                type_id: 0x1_4239_51b0,
                maker: 0x1_445e_ac40,
            }],
            host_calls: vec![
                HostCall::Function(0x1_4489_13b0),
                HostCall::Import("USER32.dll!GetFocus".to_owned()),
            ],
            animations: vec![ScriptAnimation {
                name: 0x7e6e_1d18,
                length_s: 1.5,
                kind: AnimationKind::Clip,
                additive: false,
                cycle: true,
                root: None,
            }],
        }
    }

    const CLIP_STEP_S: f32 = 0.5;

    fn assert_step((moved, turned): ([f32; 3], f32), want: [f32; 3], want_yaw: f32) {
        const CLOSE: f32 = 1e-5;
        for (axis, want) in moved.into_iter().zip(want) {
            assert!((axis - want).abs() < CLOSE, "{moved:?}, not {want:?}");
        }
        assert!(
            (turned - want_yaw).abs() < CLOSE,
            "{turned}, not {want_yaw}"
        );
    }

    #[test]
    fn a_clip_step_moves_between_two_places_and_lifts() {
        let root = ClipRoot {
            step_s: CLIP_STEP_S,
            places: vec![([0.0; 3], 0.0), ([0.0, 1.0, 2.0], 0.0)],
        };
        assert_step(root.step(0.0, 0.25), [0.0, 0.5, 1.0], 0.0);
        assert_step(root.step(0.25, 0.5), [0.0, 0.5, 1.0], 0.0);
    }

    #[test]
    fn a_clip_step_is_in_the_frame_the_root_turned_to() {
        let left = std::f32::consts::FRAC_PI_2;
        let root = ClipRoot {
            step_s: CLIP_STEP_S,
            places: vec![([0.0; 3], 0.0), ([0.0; 3], left), ([-1.0, 0.0, 0.0], left)],
        };
        assert_step(root.step(0.0, 0.5), [0.0; 3], left);
        assert_step(root.step(0.5, 1.0), [0.0, 1.0, 0.0], 0.0);
    }

    #[test]
    fn a_clip_step_over_a_loop_s_end_joins_both_plays() {
        let root = ClipRoot {
            step_s: CLIP_STEP_S,
            places: vec![
                ([0.0; 3], 0.0),
                ([0.0, 1.0, 0.0], 0.0),
                ([0.0, 2.0, 0.0], 0.0),
            ],
        };
        assert_step(root.step(0.75, 0.25), [0.0, 1.0, 0.0], 0.0);
    }

    #[test]
    fn a_table_reads_back_for_its_build() {
        let folder = tempfile::tempdir().unwrap();
        let layout = ContentLayout::new(folder.path(), BUILD);
        table().write(BUILD, &layout.file(PLAYER_SCRIPT)).unwrap();
        assert_eq!(PlayerScript::load(&layout).unwrap(), table());
    }

    #[test]
    fn a_table_of_another_build_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let layout = ContentLayout::new(folder.path(), BUILD);
        table().write("1", &layout.file(PLAYER_SCRIPT)).unwrap();
        assert!(matches!(
            PlayerScript::load(&layout),
            Err(PlayerScriptError::Container {
                source: ContainerError::BuildMismatch { .. },
                ..
            })
        ));
    }

    #[test]
    fn register_and_condition_names_read_back() {
        for name in ["rax", "r8", "r15", "rsp", "xmm0", "xmm15"] {
            assert_eq!(Register::from_name(name).unwrap().name(), name);
        }
        for (condition, name) in CONDITIONS {
            assert_eq!(Condition::from_name(name), Some(condition));
            assert_eq!(condition.name(), name);
        }
    }

    #[test]
    fn a_function_is_found_by_address() {
        assert!(table().function(0x1418_0000).is_some());
        assert!(table().function(0x1418_0001).is_none());
    }
}
