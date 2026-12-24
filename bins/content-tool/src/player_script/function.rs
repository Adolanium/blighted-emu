// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reads one compiled function into blocks of operations over values.
//!
//! The reader follows the machine code (Windows x64: integer arguments in rcx, rdx, r8, r9,
//! float arguments in xmm0 to xmm3, then on the stack from entry +0x28) and keeps what each
//! register and stack slot holds as a value. It gives no value a meaning: an argument stays its
//! position, a call through an object's table stays the table and the offset. Where two paths
//! into a block hold different values, the block reads a path variable that each path sets on
//! its way in ([`Operation::Assign`]). A stack object whose address the code takes (passes on,
//! stores, reads and writes at an index, or gives a path variable) is kept in the frame's
//! memory instead: each read and write of it is a load or a store, so a write through any copy
//! of its address is seen.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use iced_x86::{
    Code, Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic,
    OpAccess, OpKind, Register as Machine,
};
use nw_content::player_script::{
    Block, Condition, End, FlagKind, Node, NodeId, Operation, Piece, Register, TempKey, VarKey,
};

use super::PlayerScriptError;
use super::listing::value_text;
use super::program::{Program, READ_ONLY_SECTION};
use super::values::{Texts, Values};

/// The integer and float argument registers, in order: rcx, rdx, r8, r9 and xmm0 to xmm3.
const ARGUMENT_REGISTERS: [Register; 4] = [
    Register::General(1),
    Register::General(2),
    Register::General(8),
    Register::General(9),
];
const FLOAT_ARGUMENTS: [Register; 4] = [
    Register::Vector(0),
    Register::Vector(1),
    Register::Vector(2),
    Register::Vector(3),
];
/// The registers a call may change: rax, rcx, rdx, r8 to r11 and xmm0 to xmm5.
const VOLATILE_GENERAL: [u8; 7] = [0, 1, 2, 8, 9, 10, 11];
const VOLATILE_VECTORS: u8 = 6;
/// The registers a function keeps for its caller: rbx, rbp, rdi, rsi, r12 to r15 and xmm6 to
/// xmm15. At entry they hold the caller's values.
const NON_VOLATILE_GENERAL: [u8; 8] = [3, 5, 7, 6, 12, 13, 14, 15];
const NON_VOLATILE_VECTORS: std::ops::Range<u8> = 6..16;
/// rax and rdx: the results of a call and of a wide multiply or divide.
const RAX: Register = Register::General(0);
const RDX: Register = Register::General(2);
const RSP: Register = Register::General(4);
const RCX: Register = Register::General(1);
const RSI: Register = Register::General(6);
const RDI: Register = Register::General(7);
const XMM0: Register = Register::Vector(0);
/// The caller's stack arguments start this far above the stack pointer at entry (and at a jump
/// to another function); below it is the caller's spill area.
const STACK_ARGUMENT_START: i64 = 0x28;
/// At a call the stack arguments start this far above the stack pointer: the call has not yet
/// pushed its return address.
const CALL_STACK_ARGUMENT_START: i64 = STACK_ARGUMENT_START - RETURN_ADDRESS_BYTES;
const RETURN_ADDRESS_BYTES: i64 = 8;
/// Bytes of a stack slot, a dword and a vector register.
const QWORD: u32 = 8;
const DWORD: u32 = 4;
/// The end of the frame: the stack slot of the return address (entry rsp). A stack object in the
/// frame may reach this far, and no further.
const FRAME_END: i64 = 0;
/// The end of the home space (the four argument slots the caller keeps above the return
/// address): a stack object the function keeps there may reach this far.
const HOME_END: i64 = 0x28;
/// The end of a stack object that starts at stack slot `start`: the frame's end for one in the
/// frame, the home space's end for one in the home space, the slot's end for a stack argument (a
/// function can give the place of one on to write it: `FUN_14082d200` keeps its fifth argument's
/// place for a name number, Observed in the client's own text).
const fn object_end(start: i64) -> i64 {
    if start < FRAME_END {
        FRAME_END
    } else if start < HOME_END {
        HOME_END
    } else {
        let past = (start - HOME_END) % QWORD as i64;
        start - past + QWORD as i64
    }
}

/// The stack probe a large frame calls before it moves rsp by rax: it touches the new stack
/// pages and keeps every register.
const STACK_PROBE: u64 = 0x1_47AA_7EF0;
/// The thread block's array of thread-local blocks (`gs:0x58`), read by a function-local
/// static's first-use guard, and the thread's id (`gs:0x48`), read by a lock that the owning
/// thread may enter again.
const THREAD_ARRAY_OFFSET: u64 = 0x58;
const THREAD_ID_OFFSET: u64 = 0x48;
/// The conditions of the conditional jumps, `set` and `cmov` the reader knows.
const CONDITION_JUMPS: [Mnemonic; 14] = [
    Mnemonic::Je,
    Mnemonic::Jne,
    Mnemonic::Jb,
    Mnemonic::Jbe,
    Mnemonic::Ja,
    Mnemonic::Jae,
    Mnemonic::Jl,
    Mnemonic::Jle,
    Mnemonic::Jg,
    Mnemonic::Jge,
    Mnemonic::Js,
    Mnemonic::Jns,
    Mnemonic::Jp,
    Mnemonic::Jnp,
];
/// Instructions that set the flags from two inputs and write nothing.
/// The compare and exchange (`lock cmpxchg`: the lock changes nothing for one thread).
const COMPARE_EXCHANGE: &str = "cmpxchg";
/// The exchange of two values (`xchg`; with memory it is atomic, which changes nothing for one
/// thread).
const EXCHANGE: &str = "xchg";
const SET_FLAGS: [&str; 6] = ["test", "cmp", "comiss", "ucomiss", "comisd", "ucomisd"];
const BIT_TEST: &str = "bt";
const MOVES: [&str; 11] = [
    "mov", "movabs", "movzx", "movss", "movsd", "movaps", "movups", "movd", "movq", "movdqa",
    "movdqu",
];
const SIGN_EXTEND_MOVES: [&str; 2] = ["movsx", "movsxd"];
const SIGN_EXTEND_MOVE: &str = "movsx";
/// The moves that take only the low bytes of a vector register and clear the rest.
const LOW_MOVES: [(&str, u32); 2] = [("movd", 4), ("movq", 8)];
/// A scalar move between vector registers keeps the destination's upper bytes.
const SCALAR_MOVES: [(&str, u32); 2] = [("movss", 4), ("movsd", 8)];
const ZERO_IDIOMS: [&str; 3] = ["xor", "xorps", "pxor"];
/// `sbb r, r` is 0 less the carry, whatever `r` holds.
const SUBTRACT_BORROW: &str = "sbb";
/// One operand: rax (and rdx for a divide) by the operand, into rax and rdx.
const WIDE_ARITHMETIC: [&str; 4] = ["mul", "imul", "div", "idiv"];
const DIVIDES: [&str; 2] = ["div", "idiv"];
const HIGH_SUFFIX: &str = "_high";
const SIGN_EXTEND_TO_RDX: [(&str, u32); 3] = [("cdq", 4), ("cqo", 8), ("cwd", 2)];
const SIGN_EXTEND_RAX: [(&str, u32); 3] = [("cdqe", 8), ("cwde", 4), ("cbw", 2)];
/// Scalar float operations: the destination keeps its upper bytes.
const SCALAR_SUFFIXES: [&str; 2] = ["ss", "sd"];
/// `imul` with three operands (`imul dst, src, imm`) writes src * imm: its result comes from the
/// sources only.
const MULTIPLY: &str = "imul";
const WRITE_ONLY_MULTIPLY_OPERANDS: usize = 3;
/// The result comes from the sources only.
const WRITE_ONLY: [&str; 22] = [
    "movmskps",
    "movmskpd",
    "pmovmskb",
    "sqrtps",
    "rsqrtps",
    "rcpps",
    "pshufd",
    "cvtdq2ps",
    "cvtdq2pd",
    "cvttps2dq",
    "cvtps2dq",
    "cvtps2pd",
    "cvtpd2ps",
    "pextrd",
    "bsf",
    "bsr",
    "popcnt",
    "lzcnt",
    "tzcnt",
    "cvttss2si",
    "cvtss2si",
    "cvttsd2si",
];
/// The flags each instruction leaves: sub as a compare, neg as a compare of 0 with the input;
/// logic as a test of the result; the sign group gives only zero and sign; the bit group only
/// the carry (the tested bit).
const LOGIC: [&str; 3] = ["and", "or", "xor"];
const SIGN_ONLY_FLAGS: [&str; 8] = ["add", "inc", "dec", "shl", "shr", "sar", "sbb", "adc"];
const BIT_SETTERS: [&str; 3] = ["bts", "btr", "btc"];
/// Bit scans: they set only the zero flag, on when the source is 0.
const BIT_SCANS: [&str; 2] = ["bsf", "bsr"];
/// Integer results that leave the flags as they were.
const FLAGS_KEPT: [&str; 8] = [
    "movmskps",
    "movmskpd",
    "pmovmskb",
    "pextrd",
    "cvttss2si",
    "cvtss2si",
    "cvttsd2si",
    "not",
];
const CARRY_READERS: [&str; 2] = ["sbb", "adc"];
/// Blends whose mask is `xmm0`, an operand the decoder does not list (`blendvps xmm1, xmm2,
/// <xmm0>`): it is the third input.
const XMM0_MASKED: [&str; 1] = ["blendvps"];
/// Integer to float: the result needs the integer's size (its sign bit).
const INTEGER_TO_FLOAT: [&str; 2] = ["cvtsi2ss", "cvtsi2sd"];
const SUBTRACT: &str = "sub";
const NEGATE: &str = "neg";
const ADD: &str = "add";
/// The conditions each flags form gives.
const ZERO_SIGN: [Condition; 4] = [Condition::E, Condition::Ne, Condition::S, Condition::Ns];
const CARRY: [Condition; 2] = [Condition::B, Condition::Ae];
const FLOAT_COMPARE: [Condition; 8] = [
    Condition::E,
    Condition::Ne,
    Condition::B,
    Condition::Be,
    Condition::A,
    Condition::Ae,
    Condition::P,
    Condition::Np,
];
/// The predicates of `cmpss`, `cmpps`, `cmpsd` and `cmppd`, by their immediate, as the
/// instruction names them (`cmpless`).
const COMPARE_PREDICATES: [&str; 8] = ["eq", "lt", "le", "unord", "neq", "nlt", "nle", "ord"];
/// The size words of memory operands, by bytes.
const SIZE_WORDS: [(u32, &str); 5] = [
    (1, "BYTE"),
    (2, "WORD"),
    (4, "DWORD"),
    (8, "QWORD"),
    (16, "XMMWORD"),
];

/// Whether `condition` can be read from flags of `form` (`None`: the zero and sign flags of a
/// result).
fn gives(form: Option<FlagKind>, condition: Condition) -> bool {
    match form {
        Some(FlagKind::Test | FlagKind::Cmp) => true,
        Some(FlagKind::Comiss | FlagKind::Ucomiss | FlagKind::Comisd | FlagKind::Ucomisd) => {
            FLOAT_COMPARE.contains(&condition)
        }
        Some(FlagKind::Bit) => CARRY.contains(&condition),
        None => ZERO_SIGN.contains(&condition),
    }
}

/// A number as hex with its sign (`-0x28`).
pub(super) fn signed_hex(value: i64) -> String {
    if value < 0 {
        format!("-{:#x}", value.unsigned_abs())
    } else {
        format!("{value:#x}")
    }
}

/// The reader's register of a machine register; `None` for a high byte register (`ah`) or a
/// register that is neither general nor a vector register.
fn register_of(register: Machine) -> Option<Register> {
    if register.is_xmm() {
        return u8::try_from(register as u32 - Machine::XMM0 as u32)
            .ok()
            .map(Register::Vector);
    }
    if !register.is_gpr()
        || matches!(
            register,
            Machine::AH | Machine::CH | Machine::DH | Machine::BH
        )
    {
        return None;
    }
    u8::try_from(register.full_register() as u32 - Machine::RAX as u32)
        .ok()
        .map(Register::General)
}

/// Whether the function at `address` of `code` (from `code_start`) is a copy of the one at
/// `original`: instruction by instruction to its end (a return past every branch inside it),
/// the same code, the same callees and the same bytes but for the
/// displacements of `rip`-relative operands (the copy's own data).
pub(super) fn is_copy_of(code_start: u64, code: &[u8], original: u64, address: u64) -> bool {
    let decoder_at = |at: u64| {
        let start = usize::try_from(at.checked_sub(code_start)?).ok()?;
        Some((
            start,
            Decoder::with_ip(CODE_BITNESS, code.get(start..)?, at, DecoderOptions::NONE),
        ))
    };
    let (Some((original_start, mut originals)), Some((copy_start, mut copies))) =
        (decoder_at(original), decoder_at(address))
    else {
        return false;
    };
    let mut furthest = original;
    for _ in 0..LEAF_MOST_INSTRUCTIONS {
        let (first, second) = (originals.decode(), copies.decode());
        if first.code() != second.code() || first.len() != second.len() {
            return false;
        }
        if first.is_call_near() {
            if first.near_branch_target() != second.near_branch_target() {
                return false;
            }
        } else {
            let bytes = |start: usize, base: u64, instruction: &Instruction| {
                let at = start + usize::try_from(instruction.ip() - base).expect("an offset");
                code[at..at + instruction.len()].to_vec()
            };
            let (mut left, mut right) = (
                bytes(original_start, original, &first),
                bytes(copy_start, address, &second),
            );
            if first.is_ip_rel_memory_operand() {
                let offsets = originals.get_constant_offsets(&first);
                let displacement = offsets.displacement_offset()
                    ..offsets.displacement_offset() + offsets.displacement_size();
                left[displacement.clone()].fill(0);
                right[displacement].fill(0);
            }
            if left != right {
                return false;
            }
        }
        match first.flow_control() {
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                if let Some(target) = direct_target(&first) {
                    furthest = furthest.max(target);
                }
            }
            FlowControl::Return if first.next_ip() > furthest => return true,
            _ => {}
        }
    }
    false
}

/// The most instructions a leaf function is read for.
const LEAF_MOST_INSTRUCTIONS: usize = 512;
/// The bitness of the program's code.
const CODE_BITNESS: u32 = 64;

/// The registers the leaf function at `address` of `code` (from `code_start`) writes, when it
/// is one: it calls nothing and jumps only inside itself. The stack pointer is not one: it is
/// back at the return. Its caller's values in the other
/// registers stay over a call of it (the compiler keeps a value in a volatile register over a
/// call of a function it knows does not write it).
pub(super) fn leaf_writes(
    code_start: u64,
    code: &[u8],
    address: u64,
) -> Option<BTreeSet<Register>> {
    let start = usize::try_from(address.checked_sub(code_start)?).ok()?;
    let mut decoder = Decoder::with_ip(
        CODE_BITNESS,
        code.get(start..)?,
        address,
        DecoderOptions::NONE,
    );
    let mut info = InstructionInfoFactory::new();
    let mut writes = BTreeSet::new();
    let mut furthest = address;
    for instruction in decoder.iter().take(LEAF_MOST_INSTRUCTIONS) {
        for used in info.info(&instruction).used_registers() {
            if matches!(
                used.access(),
                OpAccess::Write
                    | OpAccess::CondWrite
                    | OpAccess::ReadWrite
                    | OpAccess::ReadCondWrite
            ) && let Some(register) = full_register_of(used.register())
                && register != RSP
            {
                writes.insert(register);
            }
        }
        match instruction.flow_control() {
            FlowControl::Next => {}
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                let target = direct_target(&instruction)?;
                if target < address {
                    return None;
                }
                furthest = furthest.max(target);
            }
            FlowControl::Return if instruction.next_ip() > furthest => return Some(writes),
            FlowControl::Return => {}
            _ => return None,
        }
    }
    None
}

/// The register that holds all of `register` (a write of `ah` or `ymm1` changes `rax` or
/// `xmm1`).
fn full_register_of(register: Machine) -> Option<Register> {
    let full = register.full_register();
    if full.is_zmm() {
        return u8::try_from(full as u32 - Machine::ZMM0 as u32)
            .ok()
            .map(Register::Vector);
    }
    full.is_gpr64()
        .then(|| u8::try_from(full as u32 - Machine::RAX as u32).ok())
        .flatten()
        .map(Register::General)
}

/// Whether a call may change `register` (the Windows x64 convention).
fn is_volatile(register: Register) -> bool {
    match register {
        Register::General(number) => VOLATILE_GENERAL.contains(&number),
        Register::Vector(number) => number < VOLATILE_VECTORS,
    }
}

/// The name of a machine register as written (`r8d`).
fn register_text(register: Machine) -> String {
    format!("{register:?}").to_lowercase()
}

/// A memory operand `[base + index * scale + offset]`.
#[derive(Debug, Clone, Copy)]
struct Memory {
    size: u32,
    base: Option<Machine>,
    index: Option<Machine>,
    scale: u8,
    offset: i64,
}

/// An instruction operand.
#[derive(Debug, Clone)]
enum Operand {
    Register(Machine),
    Immediate(u128),
    Branch(u64),
    /// A `rip`-relative or absolute memory operand: its address.
    Absolute {
        address: u64,
        size: u32,
    },
    Memory(Memory),
    ThreadArray,
    ThreadId,
    /// A form the reader does not read, as written.
    Other(String),
}

impl Operand {
    /// The operand's size in bytes: a register's, or a memory operand's (8 when it names
    /// none).
    fn size(&self) -> u32 {
        match self {
            Self::Register(register) => {
                u32::try_from(register.size()).expect("a register is small")
            }
            Self::Absolute { size, .. } => *size,
            Self::Memory(memory) => memory.size,
            _ => QWORD,
        }
    }

    /// Whether the operand is a general (not a high byte) or vector register.
    fn is_register(&self) -> bool {
        matches!(self, Self::Register(register) if register_of(*register).is_some())
    }

    fn is_vector(&self) -> bool {
        matches!(self, Self::Register(register) if register.is_xmm())
    }

    fn is_memory(&self) -> bool {
        matches!(self, Self::Absolute { .. } | Self::Memory(_))
    }

    fn is_stack_pointer(&self) -> bool {
        matches!(self, Self::Register(Machine::RSP))
    }
}

/// The size of a memory operand of `instruction`: its size word's bytes, or 8 for none.
fn memory_size(instruction: &Instruction) -> u32 {
    let size = u32::try_from(instruction.memory_size().size()).unwrap_or(0);
    if SIZE_WORDS.iter().any(|(bytes, _)| *bytes == size) {
        size
    } else {
        QWORD
    }
}

/// The size word of `size` bytes.
fn size_word(size: u32) -> &'static str {
    SIZE_WORDS
        .iter()
        .find(|(bytes, _)| *bytes == size)
        .map_or("QWORD", |(_, word)| word)
}

/// Operand `number` of `instruction`.
fn operand(instruction: &Instruction, number: u32) -> Operand {
    match instruction.op_kind(number) {
        OpKind::Register => Operand::Register(instruction.op_register(number)),
        OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => {
            Operand::Branch(instruction.near_branch_target())
        }
        OpKind::Immediate8 => Operand::Immediate(u128::from(instruction.immediate8())),
        OpKind::Immediate8to16 => {
            Operand::Immediate(u128::from(instruction.immediate8to16().cast_unsigned()))
        }
        OpKind::Immediate8to32 => {
            Operand::Immediate(u128::from(instruction.immediate8to32().cast_unsigned()))
        }
        OpKind::Immediate16
        | OpKind::Immediate32
        | OpKind::Immediate64
        | OpKind::Immediate8to64
        | OpKind::Immediate32to64 => Operand::Immediate(u128::from(instruction.immediate(number))),
        OpKind::Memory => memory_operand(instruction),
        kind => Operand::Other(format!("{kind:?}")),
    }
}

/// The memory operand of `instruction`.
fn memory_operand(instruction: &Instruction) -> Operand {
    let size = memory_size(instruction);
    if instruction.is_ip_rel_memory_operand() {
        return Operand::Absolute {
            address: instruction.ip_rel_memory_address(),
            size,
        };
    }
    let base = Some(instruction.memory_base()).filter(|base| *base != Machine::None);
    let index = Some(instruction.memory_index()).filter(|index| *index != Machine::None);
    let displacement = instruction.memory_displacement64();
    if matches!(instruction.segment_prefix(), Machine::FS | Machine::GS) {
        let segment = register_text(instruction.segment_prefix());
        if base.is_none() && index.is_none() && instruction.segment_prefix() == Machine::GS {
            if displacement == THREAD_ARRAY_OFFSET && size == QWORD {
                return Operand::ThreadArray;
            }
            if displacement == THREAD_ID_OFFSET && size == DWORD {
                return Operand::ThreadId;
            }
        }
        return Operand::Other(format!(
            "{} PTR {segment}:{displacement:#x}",
            size_word(size)
        ));
    }
    if base.is_none() && index.is_none() {
        // An absolute address (`ds:0x10`: the engine writes there to stop on a fatal error).
        return Operand::Absolute {
            address: displacement,
            size,
        };
    }
    Operand::Memory(Memory {
        size,
        base,
        index,
        scale: u8::try_from(instruction.memory_index_scale()).unwrap_or(1),
        offset: displacement.cast_signed(),
    })
}

/// The instruction's name as the reader reads it, and its operands: a compare with a predicate
/// immediate is named by it (`cmpless`) and has two operands; a string copy is `movs`.
fn decoded(instruction: &Instruction) -> (String, Vec<Operand>) {
    let predicate_suffix = match instruction.code() {
        Code::Cmpss_xmm_xmmm32_imm8 => Some("ss"),
        Code::Cmpsd_xmm_xmmm64_imm8 => Some("sd"),
        Code::Cmpps_xmm_xmmm128_imm8 => Some("ps"),
        Code::Cmppd_xmm_xmmm128_imm8 => Some("pd"),
        _ => None,
    };
    if let Some(suffix) = predicate_suffix
        && let Some(predicate) = COMPARE_PREDICATES.get(usize::from(instruction.immediate8()))
    {
        return (
            format!("cmp{predicate}{suffix}"),
            vec![operand(instruction, 0), operand(instruction, 1)],
        );
    }
    let name = if copy_element(instruction).is_some() {
        "movs".to_owned()
    } else {
        format!("{:?}", instruction.mnemonic()).to_lowercase()
    };
    let operands = (0..instruction.op_count())
        .map(|number| operand(instruction, number))
        .collect();
    (name, operands)
}

/// The element size of a string copy (`movs`).
fn copy_element(instruction: &Instruction) -> Option<u32> {
    match instruction.code() {
        Code::Movsb_m8_m8 => Some(1),
        Code::Movsw_m16_m16 => Some(2),
        Code::Movsd_m32_m32 => Some(4),
        Code::Movsq_m64_m64 => Some(8),
        _ => None,
    }
}

/// The element size of a string fill (`stos`).
fn fill_element(instruction: &Instruction) -> Option<u32> {
    match instruction.code() {
        Code::Stosb_m8_AL => Some(1),
        Code::Stosw_m16_AX => Some(2),
        Code::Stosd_m32_EAX => Some(4),
        Code::Stosq_m64_RAX => Some(8),
        _ => None,
    }
}

/// The condition of a conditional jump.
fn jump_condition(instruction: &Instruction) -> Option<Condition> {
    CONDITION_JUMPS
        .contains(&instruction.mnemonic())
        .then(|| Condition::from_name(&format!("{:?}", instruction.mnemonic()).to_lowercase()[1..]))
        .flatten()
}

/// Whether `instruction` is the compiler's full memory fence, a locked `or` of the stack top
/// (`lock or dword ptr [rsp], 0`; `FUN_1405344c0` at `0x1405344c9` and `0x1405344de`): it
/// leaves the memory as it is, and the machine runs one thread.
fn is_fence(instruction: &Instruction) -> bool {
    instruction.has_lock_prefix()
        && instruction.op0_kind() == OpKind::Memory
        && instruction.memory_base() == Machine::RSP
        && instruction.memory_index() == Machine::None
        && instruction.memory_displacement64() == 0
}

/// Whether `instruction` is a direct jump or call (its target).
fn direct_target(instruction: &Instruction) -> Option<u64> {
    matches!(
        instruction.op0_kind(),
        OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
    )
    .then(|| instruction.near_branch_target())
}

/// Where a memory operand points: a stack slot, or memory at a value.
enum Place {
    Stack {
        slot: i64,
        size: u32,
    },
    Memory {
        base: NodeId,
        offset: i64,
        size: u32,
        index: Option<NodeId>,
        scale: Option<u8>,
    },
}

/// What each register and stack slot holds, and the stack depth from entry.
#[derive(Debug, Clone)]
struct State {
    registers: HashMap<VarKey, NodeId>,
    /// Each written stack slot: its value and its size.
    stack: BTreeMap<i64, (NodeId, u32)>,
    depth: i64,
    /// Stack slots written since the last call: the next call's stack arguments.
    fresh: BTreeSet<i64>,
}

impl State {
    fn held(&self, key: VarKey) -> Option<NodeId> {
        match key {
            VarKey::Stack(slot) => self.stack.get(&slot).map(|(value, _)| *value),
            _ => self.registers.get(&key).copied(),
        }
    }

    /// Whether a write covers any of the `size` bytes at `slot`.
    fn touches(&self, slot: i64, size: u32) -> bool {
        let end = slot + i64::from(size);
        self.stack
            .range(..end)
            .any(|(start, (_, held))| start + i64::from(*held) > slot)
    }
}

/// A function as read.
pub(super) struct Translated {
    pub(super) values: Values,
    /// Its blocks, by address.
    pub(super) blocks: Vec<Block>,
    /// The functions it calls directly.
    pub(super) calls: BTreeSet<u64>,
    /// Its first use of a value the reader cannot give.
    pub(super) first_unread: Option<String>,
}

/// Reads the function at `address` from `code` (its instructions to its end). When the code
/// takes the address of a stack object, the function is read again with the object kept in
/// memory (see `Reader::memory_objects`).
pub(super) fn translate(
    address: u64,
    code: &[Instruction],
    program: &mut Program<'_>,
    texts: &mut Texts,
) -> Result<Translated, PlayerScriptError> {
    let mut memory_objects = Vec::new();
    loop {
        let mut reader = Reader {
            program,
            texts,
            code,
            index: code
                .iter()
                .enumerate()
                .map(|(place, instruction)| (instruction.ip(), place))
                .collect(),
            values: Values::default(),
            calls: BTreeSet::new(),
            first_unread: None,
            starts: HashSet::new(),
            operations: Vec::new(),
            lets: HashMap::new(),
            flag_uses: Vec::new(),
            at: address,
            entry: address,
            memory_objects: memory_objects.clone(),
            escapes: Vec::new(),
        };
        let blocks = reader.translate(address)?;
        if reader.escapes.is_empty() {
            return Ok(Translated {
                values: reader.values,
                blocks,
                calls: reader.calls,
                first_unread: reader.first_unread,
            });
        }
        memory_objects.extend(reader.escapes);
        memory_objects = joined_objects(memory_objects);
    }
}

/// The stack objects (start, end) with the ones that overlap or touch joined, in order.
fn joined_objects(mut objects: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    objects.sort_unstable();
    let mut joined: Vec<(i64, i64)> = Vec::new();
    for (start, end) in objects {
        match joined.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => joined.push((start, end)),
        }
    }
    joined
}

/// How a block ends, and the blocks it goes on to with the state on the way in.
struct BlockRun {
    operations: Vec<Operation>,
    end: End,
    following: Vec<(u64, State)>,
}

struct Reader<'r, 'p> {
    program: &'r mut Program<'p>,
    texts: &'r mut Texts,
    code: &'r [Instruction],
    index: HashMap<u64, usize>,
    values: Values,
    calls: BTreeSet<u64>,
    first_unread: Option<String>,
    starts: HashSet<u64>,
    /// The operations of the block being read.
    operations: Vec<Operation>,
    /// The last value each temporary was bound to.
    lets: HashMap<TempKey, NodeId>,
    /// (path variable of flags, condition, instruction) of each condition read from one.
    flag_uses: Vec<(NodeId, Condition, u64)>,
    /// The instruction being read.
    at: u64,
    /// The function's first instruction.
    entry: u64,
    /// The stack objects (start, end) kept in memory: each read and write of their bytes is a
    /// load or a store through the frame.
    memory_objects: Vec<(i64, i64)>,
    /// The stack objects (start, end) whose address the code takes and that are not kept in
    /// memory yet.
    escapes: Vec<(i64, i64)>,
}

impl Reader<'_, '_> {
    fn code_error(&self, what: impl Into<String>) -> PlayerScriptError {
        PlayerScriptError::Code {
            at: self.at,
            what: what.into(),
        }
    }

    // Values ---------------------------------------------------------------------------------

    fn add(&mut self, node: Node) -> NodeId {
        self.values.add(node)
    }

    fn unread(&mut self, text: &str) -> NodeId {
        let text = self.texts.id(text);
        self.add(Node::Unread(text))
    }

    fn constant(&mut self, value: u128) -> NodeId {
        self.add(Node::Const(value))
    }

    fn is_unread(&self, value: NodeId) -> bool {
        matches!(self.values.node(value), Node::Unread(_))
    }

    fn is_saved(&self, value: NodeId) -> bool {
        matches!(
            self.values.node(value),
            Node::Saved(_) | Node::SavedSpill(_)
        )
    }

    fn stack_pointer_of(&self, value: NodeId) -> Option<i64> {
        match self.values.node(value) {
            Node::StackPointer(slot) => Some(*slot),
            _ => None,
        }
    }

    /// Records the first use of a value the reader cannot give.
    fn use_value(&mut self, value: NodeId, place: &str) -> NodeId {
        if self.first_unread.is_none() && self.values.has_unread(value) {
            self.first_unread = Some(format!(
                "{:#x} {place}: {}",
                self.at,
                value_text(self.values.nodes(), self.texts.list(), value)
            ));
        }
        value
    }

    /// Emits `value` as a temporary computed here, and gives the temporary.
    fn bind(&mut self, value: Node, high: bool) -> NodeId {
        let key = TempKey { at: self.at, high };
        let value = self.add(value);
        self.operations.push(Operation::Let { key, value });
        self.lets.insert(key, value);
        self.add(Node::Temp(key))
    }

    fn operation(
        &mut self,
        mnemonic: &str,
        size: u32,
        inputs: &[Option<NodeId>],
        high: bool,
    ) -> NodeId {
        let mut all = [None; 3];
        all[..inputs.len()].copy_from_slice(inputs);
        let mnemonic = self.texts.id(mnemonic);
        self.bind(
            Node::Op {
                mnemonic,
                size,
                inputs: all,
            },
            high,
        )
    }

    /// `size` bytes of the value of a stack slot: a whole write, a part of a larger one, smaller
    /// writes joined, the caller's spill area, or unread.
    fn stack_read(&mut self, state: &State, slot: i64, size: u32) -> NodeId {
        if self.in_memory(slot, size) {
            let base = self.add(Node::StackPointer(slot));
            return self.bind(
                Node::Load {
                    base,
                    offset: 0,
                    size,
                    index: None,
                    scale: None,
                },
                false,
            );
        }
        if let Some((value, held)) = state.stack.get(&slot).copied()
            && held >= size
        {
            return if held > size {
                self.values.piece(value, 0, size)
            } else {
                value
            };
        }
        let end = slot + i64::from(size);
        if let Some((start, (value, _))) = state
            .stack
            .range(..slot)
            .rev()
            .find(|(start, (_, held))| end <= **start + i64::from(*held))
        {
            let (start, value) = (*start, *value);
            return self.values.piece(value, slot - start, size);
        }
        let inside: Vec<(i64, NodeId, u32)> = state
            .stack
            .range(slot..end)
            .map(|(start, (value, held))| (*start, *value, *held))
            .collect();
        if !inside.is_empty() {
            let unset = self.add(Node::Unset);
            let mut pieces = Vec::new();
            let mut at = slot;
            for (start, value, held) in inside {
                if start > at {
                    pieces.push(Piece {
                        offset: at - slot,
                        size: u32::try_from(start - at).expect("a gap inside a read"),
                        value: unset,
                    });
                }
                pieces.push(Piece {
                    offset: start - slot,
                    size: held,
                    value,
                });
                at = start + i64::from(held);
            }
            if at < end {
                pieces.push(Piece {
                    offset: at - slot,
                    size: u32::try_from(end - at).expect("a gap inside a read"),
                    value: unset,
                });
            }
            return self.add(Node::Join(pieces));
        }
        if 0 < slot && slot < STACK_ARGUMENT_START {
            return self.add(Node::SavedSpill(slot));
        }
        if slot < FRAME_END {
            // a local no path into the block set: only a path that does not use it reads it
            // (`FUN_1461eace0` copies the entry it did not find)
            return self.add(Node::Unset);
        }
        self.unread(&format!("stack {}", signed_hex(slot)))
    }

    /// Whether the bytes from `start` to `end` lie in a stack object kept in memory.
    fn kept_in_memory(&self, start: i64, end: i64) -> bool {
        self.memory_objects
            .iter()
            .any(|(first, stop)| *first <= start && end <= *stop)
    }

    /// Whether the `size` bytes at `slot` lie in a stack object kept in memory; bytes across
    /// the edge of one are kept in memory too from the next reading on.
    fn in_memory(&mut self, slot: i64, size: u32) -> bool {
        let end = slot + i64::from(size);
        if self.kept_in_memory(slot, end) {
            return true;
        }
        if self
            .memory_objects
            .iter()
            .any(|(first, stop)| slot < *stop && *first < end)
        {
            self.escapes.push((slot, end));
        }
        false
    }

    /// Keeps the stack object at `start`, to its end or the first saved register, in memory
    /// from the next reading on: the code reaches it through its address.
    fn keep_in_memory(&mut self, state: &State, start: i64) {
        let end = self.unsaved_end(state, start);
        if start < end && !self.kept_in_memory(start, end) {
            self.escapes.push((start, end));
        }
    }

    /// A value the code passes on or stores: it may reach any place, so the stack object it
    /// points into, if any, is kept in memory.
    fn taken(&mut self, state: &State, value: NodeId) {
        let start = match self.values.node(value) {
            Node::StackPointer(slot) => Some(*slot),
            Node::Pointer { base, offset, .. } => {
                let offset = *offset;
                self.stack_pointer_of(*base).map(|slot| slot + offset)
            }
            _ => None,
        };
        if let Some(start) = start {
            self.keep_in_memory(state, start);
        }
    }

    /// The end of the stack object at `start` that holds no saved register: the object's end
    /// ([`object_end`]) or the first saved register past `start`.
    fn unsaved_end(&self, state: &State, start: i64) -> i64 {
        state
            .stack
            .iter()
            .filter(|(slot, (held, _))| **slot >= start && self.is_saved(*held))
            .map(|(slot, _)| *slot)
            .chain([object_end(start)])
            .min()
            .expect("the object's end")
    }

    /// Writes `value`; a write it overlaps keeps only its bytes outside.
    fn stack_write(&mut self, state: &mut State, slot: i64, size: u32, value: NodeId) {
        if self.in_memory(slot, size) {
            let base = self.add(Node::StackPointer(slot));
            self.operations.push(Operation::Store {
                base,
                offset: 0,
                size,
                index: None,
                scale: None,
                value,
            });
            state.fresh.insert(slot);
            return;
        }
        let end = slot + i64::from(size);
        let overlapped: Vec<i64> = state
            .stack
            .iter()
            .filter(|(start, (_, held))| **start < end && **start + i64::from(*held) > slot)
            .map(|(start, _)| *start)
            .collect();
        for start in overlapped {
            let (held, held_size) = state.stack.remove(&start).expect("an overlapped slot");
            let held_end = start + i64::from(held_size);
            if start < slot {
                let size = u32::try_from(slot - start).expect("inside a slot");
                let piece = self.values.piece(held, 0, size);
                state.stack.insert(start, (piece, size));
            }
            if held_end > end {
                let size = u32::try_from(held_end - end).expect("inside a slot");
                let piece = self.values.piece(held, end - start, size);
                state.stack.insert(end, (piece, size));
            }
        }
        state.stack.insert(slot, (value, size));
        state.fresh.insert(slot);
    }

    /// Merges `other` into `entry` (the state on the way into `block`): what both paths agree
    /// on stays; a value they disagree on, or that only one of them holds, becomes the block's
    /// path variable. Returns whether anything changed.
    fn merge(
        &mut self,
        entry: &mut State,
        other: &State,
        block: u64,
    ) -> Result<bool, PlayerScriptError> {
        if entry.depth != other.depth {
            return Err(self.code_error(format!(
                "block {block:#x}: stack depth differs between paths"
            )));
        }
        let mut changed = false;
        let keys: HashSet<VarKey> = entry
            .registers
            .keys()
            .chain(other.registers.keys())
            .copied()
            .collect();
        for key in keys {
            let variable = self.add(Node::Var { block, key });
            let held = entry.registers.get(&key).copied();
            if held != Some(variable) && other.held(key) != held {
                entry.registers.insert(key, variable);
                changed = true;
            }
        }
        let slots: BTreeSet<i64> = entry
            .stack
            .keys()
            .chain(other.stack.keys())
            .copied()
            .collect();
        for slot in slots {
            let key = VarKey::Stack(slot);
            let variable = self.add(Node::Var { block, key });
            let held = entry.stack.get(&slot).copied();
            if held.map(|(held, _)| held) != Some(variable)
                && other.held(key) != held.map(|(held, _)| held)
            {
                let size = held.map_or_else(|| other.stack[&slot].1, |(_, size)| size);
                entry.stack.insert(slot, (variable, size));
                changed = true;
            }
        }
        if !entry.fresh.is_subset(&other.fresh) {
            entry.fresh.retain(|slot| other.fresh.contains(slot));
            changed = true;
        }
        Ok(changed)
    }

    fn memory(&mut self, state: &State, memory: &Memory) -> Place {
        let size = memory.size;
        let offset = memory.offset;
        let held = match memory.base {
            Some(base) => register_of(base)
                .and_then(|register| state.registers.get(&VarKey::Register(register)).copied()),
            None => Some(self.constant(0)),
        };
        let mut base_slot = (memory.base == Some(Machine::RSP)).then_some(state.depth);
        if base_slot.is_none() {
            base_slot = held.and_then(|held| self.stack_pointer_of(held));
        }
        if let Some(slot) = base_slot
            && memory.index.is_none()
        {
            return Place::Stack {
                slot: slot + offset,
                size,
            };
        }
        let base = match (base_slot, held) {
            (Some(slot), _) => self.add(Node::StackPointer(slot)),
            (None, Some(held)) => held,
            (None, None) => {
                let text = register_text(memory.base.expect("a base register"));
                self.unread(&text)
            }
        };
        let index = memory
            .index
            .map(|index| self.read(state, &Operand::Register(index)));
        Place::Memory {
            base,
            offset,
            size,
            index,
            scale: index.map(|_| memory.scale),
        }
    }

    /// A register operand's value, to the operand's size.
    fn register(&mut self, state: &State, register: Machine) -> NodeId {
        let held = register_of(register)
            .and_then(|key| state.registers.get(&VarKey::Register(key)).copied());
        let held = match held {
            Some(held) => held,
            None => self.unread(&register_text(register)),
        };
        let size = u32::try_from(register.size()).expect("a register is small");
        if size >= QWORD || self.is_unread(held) {
            held
        } else {
            self.values.piece(held, 0, size)
        }
    }

    /// The value of the full register `register` (`rax`).
    fn full(&mut self, state: &State, register: Register) -> NodeId {
        match state.registers.get(&VarKey::Register(register)) {
            Some(held) => *held,
            None => self.unread(&register.name()),
        }
    }

    fn read(&mut self, state: &State, operand: &Operand) -> NodeId {
        match operand {
            Operand::Register(Machine::RSP) => self.add(Node::StackPointer(state.depth)),
            Operand::Register(register) if register_of(*register).is_some() => {
                self.register(state, *register)
            }
            Operand::Register(register) => self.unread(&register_text(*register)),
            Operand::Immediate(value) => self.constant(*value),
            Operand::Branch(target) => self.constant(u128::from(*target)),
            Operand::ThreadArray => self.add(Node::ThreadArray),
            Operand::ThreadId => self.add(Node::ThreadId),
            Operand::Absolute { address, size } => self.read_absolute(*address, *size),
            Operand::Memory(memory) => match self.memory(state, memory) {
                Place::Stack { slot, size } => {
                    if slot >= STACK_ARGUMENT_START
                        && !state.stack.contains_key(&slot)
                        && !self.in_memory(slot, size)
                    {
                        self.caller_stack_argument(slot)
                    } else {
                        self.stack_read(state, slot, size)
                    }
                }
                Place::Memory {
                    base,
                    offset,
                    size,
                    index,
                    scale,
                } => {
                    if let Some(slot) = self.stack_pointer_of(base) {
                        self.keep_in_memory(state, slot + offset);
                    }
                    self.bind(
                        Node::Load {
                            base,
                            offset,
                            size,
                            index,
                            scale,
                        },
                        false,
                    )
                }
            },
            Operand::Other(text) => self.unread(text),
        }
    }

    /// A `rip`-relative read: an imported function, a read-only constant, a static constant,
    /// or a read of the program data the interpreter keeps.
    fn read_absolute(&mut self, address: u64, size: u32) -> NodeId {
        if let Some(import) = self.program.import(address) {
            let import = self.texts.id(import);
            return self.add(Node::Import(import));
        }
        if self.program.section_name(address) != Some(READ_ONLY_SECTION) {
            return match self.program.static_constant(address, size) {
                Some(value) => self.constant(value),
                None => {
                    let base = self.add(Node::Address(address));
                    self.bind(
                        Node::Load {
                            base,
                            offset: 0,
                            size,
                            index: None,
                            scale: None,
                        },
                        false,
                    )
                }
            };
        }
        match self.program.value_at(address, size) {
            Some(value) => self.constant(value),
            None => self.unread(&format!("constant {address:#x}")),
        }
    }

    fn address_of(
        &mut self,
        state: &State,
        operand: &Operand,
    ) -> Result<NodeId, PlayerScriptError> {
        match operand {
            Operand::Absolute { address, .. } => Ok(match self.program.text_at(*address) {
                Some(text) => {
                    let text = self.texts.id(&text);
                    self.add(Node::Text(text))
                }
                None => self.add(Node::Address(*address)),
            }),
            Operand::Memory(memory) => Ok(match self.memory(state, memory) {
                Place::Stack { slot, .. } => self.add(Node::StackPointer(slot)),
                Place::Memory {
                    base,
                    offset,
                    index,
                    scale,
                    ..
                } => self.add(Node::Pointer {
                    base,
                    offset,
                    index,
                    scale,
                }),
            }),
            _ => Err(self.code_error("an address of no memory operand")),
        }
    }

    fn flags(&mut self, state: &State) -> NodeId {
        match state.registers.get(&VarKey::Flags) {
            Some(flags) => *flags,
            None => self.unread("flags"),
        }
    }

    /// The form of flags `value`: `Some(Some(kind))` for a two-input instruction's,
    /// `Some(None)` for a result's zero and sign, `None` when `value` is no flags.
    fn flag_form(&self, value: NodeId) -> Option<Option<FlagKind>> {
        match self.values.node(value) {
            Node::Flags { kind, .. } => Some(Some(*kind)),
            Node::SignFlags { .. } => Some(None),
            _ => None,
        }
    }

    /// The flags, where they give `condition`.
    fn condition(&mut self, state: &State, condition: Condition) -> NodeId {
        let flags = self.flags(state);
        if matches!(self.values.node(flags), Node::Var { .. }) {
            // Flags that differ by path: checked against every path's flags after the pass.
            self.flag_uses.push((flags, condition, self.at));
        } else if let Some(form) = self.flag_form(flags)
            && !gives(form, condition)
        {
            let name = form.map_or("sign", FlagKind::name);
            return self.unread(&format!("{} of {name} flags", condition.name()));
        }
        flags
    }

    /// Each path variable of flags a condition reads: every path's flags give the condition.
    fn check_flag_paths(&mut self, blocks: &[Block]) {
        let mut assigned: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        for block in blocks {
            for operation in &block.operations {
                if let Operation::Assign(pairs) = operation {
                    for (variable, value) in pairs {
                        assigned.entry(*variable).or_default().push(*value);
                    }
                }
            }
        }
        let mut todo = std::mem::take(&mut self.flag_uses);
        let mut seen = HashSet::new();
        while let Some((variable, condition, at)) = todo.pop() {
            if !seen.insert((variable, condition)) {
                continue;
            }
            for value in assigned.get(&variable).into_iter().flatten() {
                if matches!(self.values.node(*value), Node::Var { .. }) {
                    todo.push((*value, condition, at));
                    continue;
                }
                let form = self.flag_form(*value);
                let gives_it = form.is_some_and(|form| gives(form, condition));
                if !gives_it && self.first_unread.is_none() {
                    let name = match form {
                        Some(Some(kind)) => kind.name().to_owned(),
                        Some(None) => "sign".to_owned(),
                        None => "?".to_owned(),
                    };
                    self.first_unread = Some(format!(
                        "{at:#x} condition: {} of {name} flags on a path",
                        condition.name()
                    ));
                }
            }
        }
    }

    // Code -----------------------------------------------------------------------------------

    /// The callee and the inputs of a call or a tail jump.
    fn call(
        &mut self,
        state: &State,
        instruction: &Instruction,
    ) -> (NodeId, [NodeId; 4], [NodeId; 4], Vec<NodeId>) {
        let callee = if let Some(target) = direct_target(instruction) {
            self.direct(target)
        } else {
            let callee = self.read(state, &operand(instruction, 0));
            let loaded = match self.values.node(callee) {
                Node::Temp(key) => self.lets.get(key).copied(),
                _ => None,
            };
            match loaded.map(|loaded| self.values.node(loaded).clone()) {
                Some(Node::Load {
                    base,
                    offset,
                    index: None,
                    ..
                }) => self.add(Node::Slot {
                    table: base,
                    offset,
                }),
                _ => callee,
            }
        };
        let stack_start = if instruction.mnemonic() == Mnemonic::Call {
            CALL_STACK_ARGUMENT_START
        } else {
            STACK_ARGUMENT_START
        };
        self.call_inputs(state, callee, stack_start)
    }

    /// The end of a path in a call of `inputs` ([`Function::call`]) that does not come back:
    /// a jump (`own_stack`) or a call that does not return.
    fn tail(
        &mut self,
        (callee, arguments, floats, stack): (NodeId, [NodeId; 4], [NodeId; 4], Vec<NodeId>),
        own_stack: bool,
    ) -> End {
        End::Tail {
            callee: self.use_value(callee, "tail"),
            arguments,
            floats,
            stack,
            own_stack,
        }
    }

    /// The callee `target`, a function the reader reads next when it follows the call (or the
    /// library function it is a copy of: [`Program::callee`]), or the import an import thunk
    /// there jumps to.
    fn direct(&mut self, target: u64) -> NodeId {
        let target = self.program.callee(target);
        if let Some(import) = self.program.thunk_import(target) {
            let import = self.texts.id(import);
            return self.add(Node::Import(import));
        }
        self.calls.insert(target);
        self.add(Node::Direct(target))
    }

    /// A call of `callee` from `state`, its stack arguments from `stack_start` above the stack
    /// pointer: the callee and the integer, float and stack arguments. A jump out of the function
    /// with its frame gone leaves the stack as it is: the callee's stack arguments are the
    /// function's own, with what it wrote over them, to the last byte it wrote (the machine
    /// passes the rest of its own on).
    fn call_inputs(
        &mut self,
        state: &State,
        callee: NodeId,
        stack_start: i64,
    ) -> (NodeId, [NodeId; 4], [NodeId; 4], Vec<NodeId>) {
        let arguments = ARGUMENT_REGISTERS.map(|register| {
            let value = self.full(state, register);
            self.taken(state, value);
            value
        });
        let floats = FLOAT_ARGUMENTS.map(|register| self.full(state, register));
        let mut stack = Vec::new();
        let mut slot = state.depth + stack_start;
        if stack_start == STACK_ARGUMENT_START && state.depth == 0 {
            let written_end = state
                .stack
                .range(slot..)
                .map(|(start, (_, held))| start + i64::from(*held))
                .max()
                .unwrap_or(slot);
            while slot < written_end {
                let value = self.own_stack_argument(state, slot);
                self.taken(state, value);
                stack.push(value);
                slot += i64::from(QWORD);
            }
            return (callee, arguments, floats, stack);
        }
        while state.fresh.contains(&slot) {
            let value = self.stack_read(state, slot, QWORD);
            self.taken(state, value);
            stack.push(value);
            slot += i64::from(QWORD);
        }
        (callee, arguments, floats, stack)
    }

    /// The caller's stack argument that holds `slot` (at or past [`STACK_ARGUMENT_START`]).
    fn caller_stack_argument(&mut self, slot: i64) -> NodeId {
        let number =
            (slot - STACK_ARGUMENT_START) / i64::from(QWORD) + ARGUMENT_REGISTERS.len() as i64 + 1;
        self.add(Node::StackArg(
            u8::try_from(number).expect("a stack argument number"),
        ))
    }

    /// Writes each of the caller's stack arguments that is kept in memory to its place.
    fn keep_stack_arguments(&mut self) {
        for (start, end) in self.memory_objects.clone() {
            let first = start.max(STACK_ARGUMENT_START);
            for slot in (first..end).step_by(QWORD as usize) {
                let base = self.add(Node::StackPointer(slot));
                let value = self.caller_stack_argument(slot);
                self.operations.push(Operation::Store {
                    base,
                    offset: 0,
                    size: QWORD,
                    index: None,
                    scale: None,
                    value,
                });
            }
        }
    }

    /// The function's own stack argument at `slot` as it is now: the caller's, with the bytes the
    /// function wrote over it.
    fn own_stack_argument(&mut self, state: &State, slot: i64) -> NodeId {
        if self.in_memory(slot, QWORD) {
            return self.stack_read(state, slot, QWORD);
        }
        let own = self.caller_stack_argument(slot);
        let end = slot + i64::from(QWORD);
        let inside: Vec<(i64, NodeId, u32)> = state
            .stack
            .range(slot..end)
            .map(|(start, (value, held))| (*start, *value, *held))
            .collect();
        if inside.is_empty() {
            return own;
        }
        let mut pieces = Vec::new();
        let mut at = slot;
        for (start, value, held) in inside {
            if start > at {
                let size = u32::try_from(start - at).expect("a gap inside a slot");
                pieces.push(Piece {
                    offset: at - slot,
                    size,
                    value: self.values.piece(own, at - slot, size),
                });
            }
            pieces.push(Piece {
                offset: start - slot,
                size: held,
                value,
            });
            at = start + i64::from(held);
        }
        if at < end {
            let size = u32::try_from(end - at).expect("a gap inside a slot");
            pieces.push(Piece {
                offset: at - slot,
                size,
                value: self.values.piece(own, at - slot, size),
            });
        }
        self.add(Node::Join(pieces))
    }

    /// After a call of a leaf function: only the volatile registers it writes change.
    fn after_leaf_call(&mut self, state: &mut State, at: u64, writes: &BTreeSet<Register>) {
        state.registers.retain(|key, _| match key {
            VarKey::Register(register) => !(is_volatile(*register) && writes.contains(register)),
            _ => true,
        });
        self.returned(state, at);
    }

    fn after_call(&mut self, state: &mut State, at: u64) {
        for number in VOLATILE_GENERAL {
            state
                .registers
                .remove(&VarKey::Register(Register::General(number)));
        }
        for number in 0..VOLATILE_VECTORS {
            state
                .registers
                .remove(&VarKey::Register(Register::Vector(number)));
        }
        self.returned(state, at);
    }

    /// The call's results in rax and xmm0.
    fn returned(&mut self, state: &mut State, at: u64) {
        let result = self.add(Node::Result(at));
        state.registers.insert(VarKey::Register(RAX), result);
        let float = self.add(Node::FloatResult(at));
        state.registers.insert(VarKey::Register(XMM0), float);
        state.fresh.clear();
    }

    /// Writes a register (a byte or word write keeps the rest; a wider write sets the whole
    /// register, as the value has its size) or memory.
    fn write(
        &mut self,
        state: &mut State,
        destination: &Operand,
        value: NodeId,
    ) -> Result<(), PlayerScriptError> {
        match destination {
            Operand::Absolute { address, size } => {
                let base = self.add(Node::Address(*address));
                self.operations.push(Operation::Store {
                    base,
                    offset: 0,
                    size: *size,
                    index: None,
                    scale: None,
                    value,
                });
            }
            Operand::Register(register) if register_of(*register).is_some() => {
                let key = VarKey::Register(register_of(*register).expect("a register"));
                let size = destination.size();
                let mut value = value;
                if size < DWORD {
                    let old = match state.registers.get(&key) {
                        Some(old) if !self.is_unread(*old) => *old,
                        _ => self.add(Node::Unset),
                    };
                    value = self.add(Node::Merge {
                        old,
                        new: value,
                        size,
                    });
                }
                state.registers.insert(key, value);
            }
            Operand::Memory(memory) => match self.memory(state, memory) {
                Place::Stack { slot, size } => {
                    self.taken(state, value);
                    self.stack_write(state, slot, size, value);
                }
                Place::Memory {
                    base,
                    offset,
                    size,
                    index,
                    scale,
                } => {
                    if let Some(slot) = self.stack_pointer_of(base) {
                        self.keep_in_memory(state, slot + offset);
                    }
                    self.taken(state, value);
                    let base = self.use_value(base, "store");
                    self.operations.push(Operation::Store {
                        base,
                        offset,
                        size,
                        index,
                        scale,
                        value,
                    });
                }
            },
            _ => return Err(self.code_error("a write to no register or memory")),
        }
        Ok(())
    }

    /// Reads the block at `start` from the state on the way in.
    fn run_block(&mut self, start: u64, mut state: State) -> Result<BlockRun, PlayerScriptError> {
        self.operations = Vec::new();
        if start == self.entry {
            self.keep_stack_arguments();
        }
        let Some(first) = self.index.get(&start).copied() else {
            // The taken path of a conditional jump out of the function: a tail call of its
            // target.
            self.at = start;
            let callee = self.direct(start);
            let inputs = self.call_inputs(&state, callee, STACK_ARGUMENT_START);
            let end = self.tail(inputs, true);
            return Ok(self.finish(end, Vec::new()));
        };
        for place in first..self.code.len() {
            let instruction = self.code[place];
            let address = instruction.ip();
            self.at = address;
            if address != start && self.starts.contains(&address) {
                return Ok(self.finish(End::Goto(Some(address)), vec![(address, state)]));
            }
            match instruction.mnemonic() {
                Mnemonic::Ret => {
                    let rax = self.full(&state, RAX);
                    let xmm0 = self.full(&state, XMM0);
                    return Ok(self.finish(End::Return { rax, xmm0 }, Vec::new()));
                }
                Mnemonic::Jmp => {
                    if let Some(target) = direct_target(&instruction)
                        && self.index.contains_key(&target)
                    {
                        return Ok(self.finish(End::Goto(Some(target)), vec![(target, state)]));
                    }
                    let inputs = self.call(&state, &instruction);
                    let end = self.tail(inputs, true);
                    return Ok(self.finish(end, Vec::new()));
                }
                Mnemonic::Call if direct_target(&instruction) == Some(STACK_PROBE) => continue,
                Mnemonic::Call
                    if self
                        .code
                        .get(place + 1)
                        .is_some_and(|next| next.mnemonic() == Mnemonic::Int3) =>
                {
                    // A call the compiler marks as one that does not return (an int3 after it):
                    // the path ends in it, as in a tail call.
                    let inputs = self.call(&state, &instruction);
                    let end = self.tail(inputs, false);
                    return Ok(self.finish(end, Vec::new()));
                }
                Mnemonic::Call => {
                    let (callee, arguments, floats, stack) = self.call(&state, &instruction);
                    let callee = self.use_value(callee, "call");
                    self.operations.push(Operation::Call {
                        at: address,
                        callee,
                        arguments,
                        floats,
                        stack,
                    });
                    match direct_target(&instruction)
                        .and_then(|callee| self.program.leaf_writes(callee))
                    {
                        Some(writes) => self.after_leaf_call(&mut state, address, &writes),
                        None => self.after_call(&mut state, address),
                    }
                    continue;
                }
                Mnemonic::Nop | Mnemonic::Int3 | Mnemonic::Endbr64 | Mnemonic::Pause => continue,
                Mnemonic::Or if is_fence(&instruction) => continue,
                _ => {}
            }
            if let Some(condition) = jump_condition(&instruction) {
                let taken = direct_target(&instruction).expect("a direct conditional jump");
                let next = self
                    .code
                    .get(place + 1)
                    .ok_or_else(|| self.code_error("a conditional jump at the function's end"))?
                    .ip();
                let flags = self.condition(&state, condition);
                let flags = self.use_value(flags, "branch");
                let end = End::Branch {
                    condition,
                    flags,
                    taken,
                    next,
                };
                return Ok(self.finish(end, vec![(taken, state.clone()), (next, state)]));
            }
            self.instruction(&mut state, &instruction)?;
        }
        Ok(self.finish(End::Goto(None), Vec::new()))
    }

    fn finish(&mut self, end: End, following: Vec<(u64, State)>) -> BlockRun {
        BlockRun {
            operations: std::mem::take(&mut self.operations),
            end,
            following,
        }
    }

    /// Reads one instruction that is not a jump, a call or a return.
    /// `cmpxchg destination, source` on one thread: the flags compare the accumulator with the
    /// destination; when they are equal the destination gets the source, else the accumulator
    /// gets the destination (a dword load clears the upper half of rax, which a store keeps).
    fn compare_exchange(
        &mut self,
        state: &mut State,
        destination: &Operand,
        source: &Operand,
    ) -> Result<(), PlayerScriptError> {
        let size = destination.size();
        let accumulator = Operand::Register(match size {
            1 => Machine::AL,
            2 => Machine::AX,
            DWORD => Machine::EAX,
            _ => Machine::RAX,
        });
        let old = self.read(state, destination);
        let first = self.read(state, &accumulator);
        let flags = self.add(Node::Flags {
            kind: FlagKind::Cmp,
            first,
            second: old,
            size,
        });
        state.registers.insert(VarKey::Flags, flags);
        let flags = self.condition(state, Condition::E);
        let chosen = self.read(state, source);
        let stored = self.bind(
            Node::Select {
                condition: Condition::E,
                flags,
                chosen,
                kept: old,
                size,
            },
            false,
        );
        self.write(state, destination, stored)?;
        let before = self.full(state, RAX);
        self.write(state, &accumulator, old)?;
        if size == DWORD {
            let loaded = self.full(state, RAX);
            let kept = self.bind(
                Node::Select {
                    condition: Condition::E,
                    flags,
                    chosen: before,
                    kept: loaded,
                    size: QWORD,
                },
                false,
            );
            state.registers.insert(VarKey::Register(RAX), kept);
        }
        Ok(())
    }

    fn instruction(
        &mut self,
        state: &mut State,
        instruction: &Instruction,
    ) -> Result<(), PlayerScriptError> {
        let (name, operands) = decoded(instruction);
        let name = name.as_str();
        let destination = operands
            .first()
            .cloned()
            .unwrap_or(Operand::Other(String::new()));
        let source = match operands.len() {
            2 => operands[1].clone(),
            0 | 1 => Operand::Other(String::new()),
            _ => Operand::Other("operands".to_owned()),
        };
        if let Some(element) = copy_element(instruction)
            && instruction.has_rep_prefix()
        {
            return self.repeat_copy(state, element);
        }
        if let Some(element) = fill_element(instruction)
            && instruction.has_rep_prefix()
        {
            self.repeat_fill(state, element);
            return Ok(());
        }
        if name == "xadd" {
            let size = destination.size();
            let old = self.read(state, &destination);
            let added = self.read(state, &source);
            let sum = self.operation(ADD, size, &[Some(old), Some(added)], false);
            self.write(state, &destination, sum)?;
            let result = self.read(state, &destination);
            let flags = self.add(Node::SignFlags { result, size });
            state.registers.insert(VarKey::Flags, flags);
            return self.write(state, &source, old);
        }
        if name == COMPARE_EXCHANGE {
            return self.compare_exchange(state, &destination, &source);
        }
        if name == EXCHANGE {
            let first = self.read(state, &destination);
            let second = self.read(state, &source);
            self.write(state, &destination, second)?;
            return self.write(state, &source, first);
        }
        if name == "push" {
            let value = self.read(state, &destination);
            state.depth -= i64::from(QWORD);
            self.stack_write(state, state.depth, QWORD, value);
            state.fresh.remove(&state.depth);
            return Ok(());
        }
        if name == "pop" {
            let Operand::Register(register) = destination else {
                return Err(self.code_error("a pop to no register"));
            };
            let key =
                register_of(register).ok_or_else(|| self.code_error("a pop to no register"))?;
            let value = self.stack_read(state, state.depth, QWORD);
            state.registers.insert(VarKey::Register(key), value);
            state.depth += i64::from(QWORD);
            return Ok(());
        }
        if destination.is_stack_pointer() {
            state.depth = self.stack_pointer_after(state, name, &source)?;
            return Ok(());
        }
        if SET_FLAGS.contains(&name) || name == BIT_TEST {
            let kind = match name {
                "test" => FlagKind::Test,
                "cmp" => FlagKind::Cmp,
                "comiss" => FlagKind::Comiss,
                "ucomiss" => FlagKind::Ucomiss,
                "comisd" => FlagKind::Comisd,
                "ucomisd" => FlagKind::Ucomisd,
                _ => FlagKind::Bit,
            };
            let first = self.read(state, &destination);
            let second = self.read(state, &source);
            let flags = self.add(Node::Flags {
                kind,
                first,
                second,
                size: destination.size(),
            });
            state.registers.insert(VarKey::Flags, flags);
            return Ok(());
        }
        if let Some(condition) = name.strip_prefix("set").and_then(Condition::from_name) {
            let flags = self.condition(state, condition);
            let predicate = self.bind(Node::Predicate { condition, flags }, false);
            return self.write(state, &destination, predicate);
        }
        if let Some(condition) = name.strip_prefix("cmov").and_then(Condition::from_name) {
            // The source is read on both outcomes; on the one that keeps the register it may
            // be bytes never written.
            let mut chosen = self.read(state, &source);
            if self.is_unread(chosen) {
                chosen = self.add(Node::Unset);
            }
            let flags = self.condition(state, condition);
            let Operand::Register(register) = destination else {
                return Err(self.code_error("a cmov to no register"));
            };
            let kept = self.register(state, register);
            let selected = self.bind(
                Node::Select {
                    condition,
                    flags,
                    chosen,
                    kept,
                    size: destination.size(),
                },
                false,
            );
            return self.write(state, &destination, selected);
        }
        if WIDE_ARITHMETIC.contains(&name) && operands.len() == 1 {
            let size = destination.size();
            let factor = self.read(state, &destination);
            let low = self.full(state, RAX);
            let high = DIVIDES.contains(&name).then(|| self.full(state, RDX));
            let inputs = [Some(low), Some(factor), high];
            let result = self.operation(name, size, &inputs, false);
            state.registers.insert(VarKey::Register(RAX), result);
            let upper = self.operation(&format!("{name}{HIGH_SUFFIX}"), size, &inputs, true);
            state.registers.insert(VarKey::Register(RDX), upper);
            let flags = self.unread(&format!("flags of {name}"));
            state.registers.insert(VarKey::Flags, flags);
            return Ok(());
        }
        if let Some((_, size)) = SIGN_EXTEND_TO_RDX.iter().find(|(known, _)| *known == name) {
            let low = self.full(state, RAX);
            let value = self.operation(name, *size, &[Some(low)], false);
            state.registers.insert(VarKey::Register(RDX), value);
            return Ok(());
        }
        if let Some((_, size)) = SIGN_EXTEND_RAX.iter().find(|(known, _)| *known == name) {
            let low = self.full(state, RAX);
            let value = self.operation(name, *size, &[Some(low)], false);
            state.registers.insert(VarKey::Register(RAX), value);
            return Ok(());
        }
        if ZERO_IDIOMS.contains(&name)
            && let (Operand::Register(first), Operand::Register(second)) = (&destination, &source)
            && first == second
            && let Some(key) = register_of(*first)
        {
            let zero = self.constant(0);
            state.registers.insert(VarKey::Register(key), zero);
            if !first.is_xmm() {
                let flags = self.add(Node::Flags {
                    kind: FlagKind::Test,
                    first: zero,
                    second: zero,
                    size: destination.size(),
                });
                state.registers.insert(VarKey::Flags, flags);
            }
            return Ok(());
        }
        if instruction.mnemonic() == Mnemonic::Lea {
            let Operand::Register(register) = destination else {
                return Err(self.code_error("a lea to no register"));
            };
            let key =
                register_of(register).ok_or_else(|| self.code_error("a lea to no register"))?;
            let address = self.address_of(state, &source)?;
            state.registers.insert(VarKey::Register(key), address);
            return Ok(());
        }
        if SIGN_EXTEND_MOVES.contains(&name) {
            let value = self.read(state, &source);
            let source_size = self.constant(u128::from(source.size()));
            let extended = self.operation(
                SIGN_EXTEND_MOVE,
                destination.size(),
                &[Some(value), Some(source_size)],
                false,
            );
            return self.write(state, &destination, extended);
        }
        if let Some((_, size)) = SCALAR_MOVES.iter().find(|(known, _)| *known == name)
            && destination.is_vector()
            && source.is_vector()
            && let Operand::Register(register) = destination
        {
            let old = self.register(state, register);
            let value = self.read(state, &source);
            let new = self.values.piece(value, 0, *size);
            let merged = self.add(Node::Merge {
                old,
                new,
                size: *size,
            });
            return self.write(state, &destination, merged);
        }
        if MOVES.contains(&name) {
            let mut value = self.read(state, &source);
            if let Some((_, size)) = LOW_MOVES.iter().find(|(known, _)| *known == name)
                && source.is_vector()
            {
                value = self.values.piece(value, 0, *size);
            }
            return self.write(state, &destination, value);
        }
        if destination.is_register() || destination.is_memory() {
            // Any other instruction: an operation on its operands, written to the first.
            let skip = usize::from(
                WRITE_ONLY.contains(&name)
                    || (name == MULTIPLY && operands.len() == WRITE_ONLY_MULTIPLY_OPERANDS),
            );
            let carry_only = name == SUBTRACT_BORROW
                && matches!((&destination, &source), (Operand::Register(first), Operand::Register(second)) if first == second);
            let mut inputs: Vec<Option<NodeId>> = operands[skip..]
                .iter()
                .map(|operand| {
                    Some(if carry_only {
                        self.constant(0)
                    } else {
                        self.read(state, operand)
                    })
                })
                .collect();
            if SCALAR_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
                && destination.is_vector()
                && inputs
                    .first()
                    .copied()
                    .flatten()
                    .is_some_and(|first| self.is_unread(first))
            {
                // An instruction that keeps part of its destination (a scalar float operation)
                // on a register the code never set: those bytes are not used.
                inputs[0] = Some(self.add(Node::Unset));
            }
            if CARRY_READERS.contains(&name) {
                let carry = self.condition(state, Condition::B);
                inputs.push(Some(self.use_value(carry, "carry")));
            }
            if INTEGER_TO_FLOAT.contains(&name) {
                inputs.push(Some(self.constant(u128::from(source.size()))));
            }
            if XMM0_MASKED.contains(&name) {
                inputs.push(Some(self.full(state, XMM0)));
            }
            if inputs.len() > 3 {
                self.unsupported(name);
                return Ok(());
            }
            let size = destination.size();
            let value = self.operation(name, size, &inputs, false);
            self.write(state, &destination, value)?;
            self.set_flags(state, name, &destination, &inputs, value, size);
            return Ok(());
        }
        self.unsupported(name);
        Ok(())
    }

    /// Records an instruction the reader cannot read.
    fn unsupported(&mut self, name: &str) {
        let text = format!("{name} at {:#x}", self.at);
        let value = self.unread(&text);
        self.use_value(value, "instruction");
    }

    fn repeat_copy(&mut self, state: &mut State, element: u32) -> Result<(), PlayerScriptError> {
        let target = self.full(state, RDI);
        let source = self.full(state, RSI);
        let count = self.full(state, RCX);
        for start in [target, source] {
            if let Some(slot) = self.stack_pointer_of(start) {
                self.keep_in_memory(state, slot);
            }
        }
        let target = self.use_value(target, "copy");
        let source = self.use_value(source, "copy");
        let count = self.use_value(count, "copy");
        self.operations.push(Operation::Copy {
            target,
            source,
            count,
            size: element,
        });
        let after_target = self.run_end(target, count, element);
        let after_source = self.run_end(source, count, element);
        let zero = self.constant(0);
        state.registers.insert(VarKey::Register(RDI), after_target);
        state.registers.insert(VarKey::Register(RSI), after_source);
        state.registers.insert(VarKey::Register(RCX), zero);
        Ok(())
    }

    /// `rep stos`: writes rcx elements of the low bytes of rax from [rdi] on.
    fn repeat_fill(&mut self, state: &mut State, element: u32) {
        let target = self.full(state, RDI);
        if let Some(slot) = self.stack_pointer_of(target) {
            self.keep_in_memory(state, slot);
        }
        let value = self.full(state, RAX);
        let count = self.full(state, RCX);
        let target = self.use_value(target, "fill");
        let value = self.use_value(value, "fill");
        let count = self.use_value(count, "fill");
        self.operations.push(Operation::Fill {
            target,
            value,
            count,
            size: element,
        });
        let after_target = self.run_end(target, count, element);
        let zero = self.constant(0);
        state.registers.insert(VarKey::Register(RDI), after_target);
        state.registers.insert(VarKey::Register(RCX), zero);
    }

    /// The end of a run of `count` elements of `element` bytes from `start`.
    fn run_end(&mut self, start: NodeId, count: NodeId, element: u32) -> NodeId {
        self.add(Node::Pointer {
            base: start,
            offset: 0,
            index: Some(count),
            scale: Some(u8::try_from(element).expect("an element size")),
        })
    }

    /// The stack depth after an instruction that writes rsp.
    fn stack_pointer_after(
        &mut self,
        state: &State,
        name: &str,
        source: &Operand,
    ) -> Result<i64, PlayerScriptError> {
        let amount = self.read(state, source);
        if (name == SUBTRACT || name == ADD)
            && let Node::Const(amount) = *self.values.node(amount)
        {
            let amount =
                i64::try_from(amount).map_err(|_| self.code_error("a stack move too large"))?;
            return Ok(if name == SUBTRACT {
                state.depth - amount
            } else {
                state.depth + amount
            });
        }
        let value = if name == "lea" {
            self.address_of(state, source)?
        } else {
            self.read(state, source)
        };
        match self.stack_pointer_of(value) {
            Some(slot) if name == "mov" || name == "lea" => Ok(slot),
            _ => Err(self.code_error(format!("stack pointer set by {name}"))),
        }
    }

    fn set_flags(
        &mut self,
        state: &mut State,
        name: &str,
        destination: &Operand,
        inputs: &[Option<NodeId>],
        value: NodeId,
        size: u32,
    ) {
        if destination.is_vector() || FLAGS_KEPT.contains(&name) {
            return;
        }
        let input = |number: usize| inputs[number].expect("an input");
        let flags = if name == SUBTRACT {
            Node::Flags {
                kind: FlagKind::Cmp,
                first: input(0),
                second: input(1),
                size,
            }
        } else if name == NEGATE {
            Node::Flags {
                kind: FlagKind::Cmp,
                first: self.constant(0),
                second: input(0),
                size,
            }
        } else if LOGIC.contains(&name) {
            Node::Flags {
                kind: FlagKind::Test,
                first: value,
                second: value,
                size,
            }
        } else if SIGN_ONLY_FLAGS.contains(&name) {
            Node::SignFlags {
                result: value,
                size,
            }
        } else if BIT_SETTERS.contains(&name) {
            Node::Flags {
                kind: FlagKind::Bit,
                first: input(0),
                second: input(1),
                size,
            }
        } else if BIT_SCANS.contains(&name) {
            Node::Flags {
                kind: FlagKind::Test,
                first: input(0),
                second: input(0),
                size,
            }
        } else {
            let text = self.texts.id(&format!("flags of {name}"));
            Node::Unread(text)
        };
        let flags = self.add(flags);
        state.registers.insert(VarKey::Flags, flags);
    }

    /// The path variable sets on the way into each next block, sorted by the variable's
    /// listing.
    fn assigns(
        &mut self,
        following: &[(u64, State)],
        entry: &HashMap<u64, State>,
    ) -> Vec<Operation> {
        let mut sets = Vec::new();
        for (target, state) in following {
            let at_entry = &entry[target];
            let keys = at_entry
                .registers
                .iter()
                .map(|(key, held)| (*key, *held, 0))
                .chain(
                    at_entry
                        .stack
                        .iter()
                        .map(|(slot, (held, size))| (VarKey::Stack(*slot), *held, *size)),
                )
                .collect::<Vec<_>>();
            for (key, held, size) in keys {
                // A path that never set a register or a slot of the frame leaves the variable
                // as it is: the code reads it only on the paths that set it. An unread value here
                // is checked where it is used. A stack slot is read as the path holds it: in a
                // wider write (a call's output) or from smaller writes.
                let variable = self.add(Node::Var {
                    block: *target,
                    key,
                });
                if held != variable {
                    continue;
                }
                let value = match key {
                    VarKey::Stack(slot) if state.touches(slot, size) => {
                        Some(self.stack_read(state, slot, size))
                    }
                    // A path that never wrote the function's own stack argument holds the
                    // caller's (`FUN_14608c600` clears its fifth argument on one path only).
                    VarKey::Stack(slot) if slot >= STACK_ARGUMENT_START => {
                        let argument = self.caller_stack_argument(slot);
                        let within = (slot - STACK_ARGUMENT_START) % i64::from(QWORD);
                        Some(if within == 0 && size == QWORD {
                            argument
                        } else {
                            self.values.piece(argument, within, size)
                        })
                    }
                    _ => state.held(key),
                };
                if let Some(value) = value {
                    // the block may walk the object from here (`FUN_1467eb620`)
                    self.taken(state, value);
                    sets.push((variable, value));
                }
            }
        }
        let text = |variable: NodeId| value_text(self.values.nodes(), self.texts.list(), variable);
        sets.sort_by_cached_key(|(variable, _)| text(*variable));
        if sets.is_empty() {
            Vec::new()
        } else {
            vec![Operation::Assign(sets)]
        }
    }

    fn translate(&mut self, first: u64) -> Result<Vec<Block>, PlayerScriptError> {
        self.starts.insert(first);
        for (place, instruction) in self.code.iter().enumerate() {
            let jump =
                jump_condition(instruction).is_some() || instruction.mnemonic() == Mnemonic::Jmp;
            if jump
                && let Some(target) = direct_target(instruction)
                && self.index.contains_key(&target)
            {
                self.starts.insert(target);
            }
            if (jump || instruction.mnemonic() == Mnemonic::Ret)
                && let Some(next) = self.code.get(place + 1)
            {
                self.starts.insert(next.ip());
            }
        }
        let initial = self.entry_state();
        let mut entry: HashMap<u64, State> = HashMap::from([(first, initial)]);
        let mut todo = VecDeque::from([first]);
        let mut reached = BTreeSet::new();
        while let Some(start) = todo.pop_front() {
            reached.insert(start);
            let run = self.run_block(start, entry[&start].clone())?;
            for (target, state) in run.following {
                if let Some(known) = entry.get_mut(&target) {
                    let mut known_state = known.clone();
                    let changed = self.merge(&mut known_state, &state, target)?;
                    entry.insert(target, known_state);
                    if changed && reached.contains(&target) {
                        todo.push_back(target);
                    }
                } else {
                    entry.insert(target, state);
                    todo.push_back(target);
                }
            }
        }
        // The blocks again with every path known: only now are the uses checked.
        self.first_unread = None;
        self.flag_uses.clear();
        let mut blocks = Vec::new();
        for start in reached {
            let run = self.run_block(start, entry[&start].clone())?;
            let mut operations = run.operations;
            operations.extend(self.assigns(&run.following, &entry));
            blocks.push(Block {
                start,
                operations,
                end: run.end,
            });
        }
        self.check_flag_paths(&blocks);
        Ok(blocks)
    }

    fn entry_state(&mut self) -> State {
        let mut registers = HashMap::new();
        for (number, register) in (1_u8..).zip(ARGUMENT_REGISTERS) {
            registers.insert(VarKey::Register(register), self.add(Node::Arg(number)));
        }
        for (number, register) in (1_u8..).zip(FLOAT_ARGUMENTS) {
            registers.insert(VarKey::Register(register), self.add(Node::FloatArg(number)));
        }
        let saved = NON_VOLATILE_GENERAL
            .map(Register::General)
            .into_iter()
            .chain(NON_VOLATILE_VECTORS.map(Register::Vector));
        for register in saved {
            registers.insert(VarKey::Register(register), self.add(Node::Saved(register)));
        }
        State {
            registers,
            stack: BTreeMap::new(),
            depth: 0,
            fresh: BTreeSet::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 0x1_4141_ae90;
    const PARTS_VECTOR: u8 = 2;

    #[test]
    fn a_copy_differs_only_in_its_own_data() {
        // From 0x1000, four functions of `inc dword ptr [rip + d]` (or `dec`), `call` and `ret`:
        // the original, a copy with other data, one with another instruction and one with
        // another callee.
        const BASE: u64 = 0x1000;
        let code = [
            0xff, 0x05, 0x00, 0x01, 0x00, 0x00, 0xe8, 0xf5, 0x0f, 0x00, 0x00, 0xc3, 0xcc, 0xcc,
            0xcc, 0xcc, //
            0xff, 0x05, 0x00, 0x02, 0x00, 0x00, 0xe8, 0xe5, 0x0f, 0x00, 0x00, 0xc3, 0xcc, 0xcc,
            0xcc, 0xcc, //
            0xff, 0x0d, 0x00, 0x01, 0x00, 0x00, 0xe8, 0xd5, 0x0f, 0x00, 0x00, 0xc3, 0xcc, 0xcc,
            0xcc, 0xcc, //
            0xff, 0x05, 0x00, 0x02, 0x00, 0x00, 0xe8, 0xc5, 0x1f, 0x00, 0x00, 0xc3, 0xcc, 0xcc,
            0xcc, 0xcc,
        ];
        let (copy, other_code, other_callee) = (0x1010, 0x1020, 0x1030);
        assert!(is_copy_of(BASE, &code, BASE, copy));
        assert!(!is_copy_of(BASE, &code, BASE, other_code));
        assert!(!is_copy_of(BASE, &code, BASE, other_callee));
    }

    #[test]
    fn a_stack_object_ends_with_its_part_of_the_frame() {
        const LOCAL: i64 = -0x40;
        const HOME: i64 = 0x10;
        const FIFTH_ARGUMENT: i64 = HOME_END;
        const SIXTH_ARGUMENT: i64 = HOME_END + QWORD as i64;
        assert_eq!(object_end(LOCAL), FRAME_END);
        assert_eq!(object_end(HOME), HOME_END);
        assert_eq!(object_end(FIFTH_ARGUMENT), SIXTH_ARGUMENT);
        // from inside the slot too
        assert_eq!(object_end(FIFTH_ARGUMENT + 4), SIXTH_ARGUMENT);
        assert_eq!(object_end(SIXTH_ARGUMENT), SIXTH_ARGUMENT + QWORD as i64);
    }

    #[test]
    fn a_leaf_writes_only_its_own_registers() {
        // xor eax, eax; test r9b, r9b; je to the ret; mov al, 1; ret
        let leaf = [0x31, 0xc0, 0x45, 0x84, 0xc9, 0x74, 0x02, 0xb0, 0x01, 0xc3];
        assert_eq!(
            leaf_writes(START, &leaf, START),
            Some(BTreeSet::from([RAX]))
        );
        // mov ah, 1; vxorps ymm2, ymm2, ymm2; ret: the writes change rax and xmm2
        let parts = [0xb4, 0x01, 0xc5, 0xec, 0x57, 0xd2, 0xc3];
        assert_eq!(
            leaf_writes(START, &parts, START),
            Some(BTreeSet::from([RAX, Register::Vector(PARTS_VECTOR)]))
        );
        // call (the next instruction); ret
        let caller = [0xe8, 0x00, 0x00, 0x00, 0x00, 0xc3];
        assert_eq!(leaf_writes(START, &caller, START), None);
        // jmp back to the start
        let back = [0x90, 0xeb, 0xfd];
        assert_eq!(leaf_writes(START, &back, START), None);
    }
}
