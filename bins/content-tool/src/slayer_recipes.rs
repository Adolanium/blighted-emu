// SPDX-License-Identifier: AGPL-3.0-or-later
//! `slayer-recipes`: reads the recipes of the client's player Slayer sequences
//! (`combat/slayer-recipes.json`, read by [`nw_content::player_slayer::parse_recipes`]) out of
//! the game program `Bin64/NewWorld.exe` of the install, with the clip names and the fragment
//! entries of the animation databases in the paks.
//!
//! **Observed** (build 25810808; design note of 2026-12-01, sections 20 to 24; findings
//! 2026-12-03 cage engine, section 3.4):
//! - The player's Slayer script is compiled into the program. The constructor of its script
//!   object ([`SCRIPT_CONSTRUCTOR`]) builds every member in place: `add rax, <offset>`, then a
//!   call of the member's constructor. A member constructor stores the member's name CRC (the
//!   CRC-32 of its lowercase name) on the stack, calls [`SEQUENCE_REGISTER`] (a sequence),
//!   [`STATE_REGISTER`] (a state) or [`OTHER_REGISTER`] (another member), then stores its
//!   function table (`lea reg, [rip + table]`). The third entry of a sequence's table is its
//!   definition.
//! - A definition names the sequences it builds on by a pointer into the script object (the
//!   member that starts [`MEMBER_POINTER_OFFSET`] bytes after it): a memory operand
//!   (`lea rcx, [rsi + 0x120860]`), or an `add` of the offset to the object's register
//!   (`add rcx, 0x120a30` of `FUN_1423241a0`, the body of sequence 3575). It plays clips by
//!   the CRC-32 of their lowercase names, and sets one bit per tag in a 20-byte set at
//!   [`TAG_SET_START`] of its record (`or dword ptr [reg + 0x6c .. 0x7c], <bits>`). Its own
//!   code and the code of the functions it calls (outside the script runtime,
//!   [`SCRIPT_RUNTIME`]) are read.
//! - The client numbers the sequences by the order of the list of an AZStd hash table that
//!   they are inserted in, by name CRC, in the reverse order of their places in the script
//!   object ([`sequence_order`]).
//! - A sequence of one database entry is named by it: the fragment, then `_` and each tag as
//!   written; the CRC of the lowercase name is the member's. 167 more are named by the tags of
//!   two entries of one fragment in the tag definition's order.
//! - The bit of each tag is learned from the named sequences whose bit count is their tag
//!   count ([`solve_tag_bits`]).
//!
//! The decode reads instructions the way the private tools read the program's disassembly:
//! a memory operand `[reg + disp]` of a 64-bit base register and no index with a displacement
//! of 3 to 6 hex digits names a member, and so does an `add reg, imm` of such a register (not
//! the stack pointer) with an immediate of 3 to 6 hex digits; an immediate written last with
//! 6 to 8 hex digits, in an instruction without a `rip`-relative operand, is a clip or a
//! constant not yet named.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};
use nw_formats::mannequin::{AnimDatabase, TagDefinition};
use nw_formats::objectstream::lowercase_crc32;
use serde::Serialize;

use crate::player_attacks::{ADB_SUFFIX, PLAYER_ADB_PREFIX, PLAYER_TAGS};
use crate::source::{GameSource, SourceError};

/// The game program, under the install folder.
pub const GAME_PROGRAM: &str = "Bin64/NewWorld.exe";
/// Every animation database of the paks: the clip names.
const ADB_PREFIX: &str = "animations/mannequin/adb/";

/// The player script object's constructor (`FUN_1418cba00`) and the end of its code.
const SCRIPT_CONSTRUCTOR: Range<u64> = 0x1_418c_ba00..0x1_4192_4800;
/// What a member constructor calls to register a sequence (`FUN_14607e3b0`).
const SEQUENCE_REGISTER: u64 = 0x1_4607_e3b0;
/// What a member constructor calls to register a state (`FUN_14607e490`).
const STATE_REGISTER: u64 = 0x1_4607_e490;
/// What a member constructor calls to register another member (`FUN_14607e370`).
const OTHER_REGISTER: u64 = 0x1_4607_e370;
/// The script runtime: a definition's calls into it are not read.
const SCRIPT_RUNTIME: Range<u64> = 0x1_4607_0000..0x1_460b_0000;
/// The longest member constructor read, bytes.
const MEMBER_MAX_BYTES: usize = 400;
/// The entry of a sequence's function table that is its definition.
const DEFINITION_ENTRY: u64 = 2;
/// Bytes of one function table entry.
const TABLE_ENTRY_BYTES: u64 = 8;
/// A pointer in a sequence's code names the member that starts this many bytes after it.
const MEMBER_POINTER_OFFSET: u64 = 8;
/// The member displacements read: 3 to 6 hex digits.
const MEMBER_DISPLACEMENT: Range<i64> = 0x100..0x100_0000;
/// The immediates read as clips or constants: 6 to 8 hex digits.
const CONSTANT_RANGE: Range<u64> = 0x10_0000..0x1_0000_0000;
/// A constant of 6 hex digits or fewer is no name.
const NAME_MIN: u64 = 0xFF_FFFF;
/// Flag constants of the definitions (not names).
const FLAG_CONSTANTS: [u64; 7] = [
    0x8000_0000,
    0x1000_0000,
    0x800_0000,
    0x400_0000,
    0x100_0000,
    0x2000_0000,
    0x4000_0000,
];
/// A constant that reads as a float in this range is a timing value, not a name.
const FLOAT_RANGE: std::ops::RangeInclusive<f32> = 0.001..=100.0;
/// The most instructions of a called body read.
const BODY_MAX_INSTRUCTIONS: usize = 901;
/// The start of a sequence record's tag set.
const TAG_SET_START: i64 = 0x6c;
/// The words of the tag set (`0x6c` to `0x7c`).
const TAG_SET_WORDS: i64 = 5;
/// Bytes of one tag set word.
const TAG_WORD_BYTES: i64 = 4;
/// Bits of one tag set word.
const TAG_WORD_BITS: u32 = 32;
/// The AZStd hash multiplier (`FUN_1414a1220`).
const HASH_MULTIPLIER: u128 = 0xde5f_b9d2_6304_58e9;
/// Bits of a machine word.
const WORD_BITS: u32 = 64;
/// The separator of a fragment and each tag in a sequence's name.
const NAME_SEPARATOR: char = '_';
/// The prefix of a tag bit with no known tag (`#2`).
const UNKNOWN_TAG_PREFIX: char = '#';
/// The PE header fields read: the place of the PE header, its signature, the section count, the
/// optional header's size, the optional header, the image base in it, and a section header's
/// size and fields.
const PE_OFFSET_FIELD: usize = 0x3c;
const PE_SIGNATURE: &[u8; 4] = b"PE\0\0";
const SECTION_COUNT_FIELD: usize = 6;
const OPTIONAL_SIZE_FIELD: usize = 20;
const OPTIONAL_HEADER: usize = 24;
const IMAGE_BASE_FIELD: usize = 24;
const SECTION_HEADER_BYTES: usize = 40;
const SECTION_NAME_BYTES: usize = 8;
/// The data directories of a PE32+ optional header: where they start, and the bytes of one.
const DATA_DIRECTORIES: usize = 112;
const DATA_DIRECTORY_BYTES: usize = 8;
const SECTION_VIRTUAL_SIZE: usize = 8;
const SECTION_VIRTUAL_ADDRESS: usize = 12;
const SECTION_RAW_SIZE: usize = 16;
const SECTION_RAW_OFFSET: usize = 20;
/// The 64-bit base registers a member pointer is read from.
const BASE_REGISTERS: [Register; 17] = [
    Register::RAX,
    Register::RCX,
    Register::RDX,
    Register::RBX,
    Register::RSP,
    Register::RBP,
    Register::RSI,
    Register::RDI,
    Register::R8,
    Register::R9,
    Register::R10,
    Register::R11,
    Register::R12,
    Register::R13,
    Register::R14,
    Register::R15,
    Register::RIP,
];
/// The register an `add` to frees a stack frame: never the script object's pointer.
const STACK_POINTER: Register = Register::RSP;

/// Why the recipes cannot be read.
#[derive(Debug, thiserror::Error)]
pub enum SlayerRecipesError {
    /// The program cannot be read.
    #[error("game program {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The program is no 64-bit PE file.
    #[error("game program: not a PE file ({0})")]
    NotPe(&'static str),
    /// The program holds no player script (another build).
    #[error("game program: no player script sequence found (another build?)")]
    NoScript,
    /// The player tag definition is missing or bad.
    #[error("player tag definition: {0}")]
    Tags(String),
    /// The paks cannot be read.
    #[error(transparent)]
    Source(#[from] SourceError),
}

/// One section of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Section {
    name: [u8; SECTION_NAME_BYTES],
    virtual_address: u64,
    virtual_size: u64,
    raw_offset: usize,
    raw_size: usize,
}

/// The game program file, read by virtual address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramImage {
    base: u64,
    pe: usize,
    sections: Vec<Section>,
    bytes: Vec<u8>,
}

/// The little-endian `u16`, `u32` or `u64` at `at` of `bytes`.
fn read_le<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

impl ProgramImage {
    /// Reads the PE headers of `bytes`: the image base and the sections.
    ///
    /// # Errors
    ///
    /// Returns [`SlayerRecipesError::NotPe`] when a header is missing.
    pub fn parse(bytes: Vec<u8>) -> Result<Self, SlayerRecipesError> {
        let pe = read_le::<4>(&bytes, PE_OFFSET_FIELD)
            .map(u32::from_le_bytes)
            .and_then(|offset| usize::try_from(offset).ok())
            .ok_or(SlayerRecipesError::NotPe("no PE offset"))?;
        if bytes.get(pe..pe + PE_SIGNATURE.len()) != Some(PE_SIGNATURE.as_slice()) {
            return Err(SlayerRecipesError::NotPe("no PE signature"));
        }
        let count = read_le::<2>(&bytes, pe + SECTION_COUNT_FIELD)
            .map(u16::from_le_bytes)
            .ok_or(SlayerRecipesError::NotPe("no section count"))?;
        let optional = read_le::<2>(&bytes, pe + OPTIONAL_SIZE_FIELD)
            .map(u16::from_le_bytes)
            .ok_or(SlayerRecipesError::NotPe("no optional header size"))?;
        let base = read_le::<8>(&bytes, pe + OPTIONAL_HEADER + IMAGE_BASE_FIELD)
            .map(u64::from_le_bytes)
            .ok_or(SlayerRecipesError::NotPe("no image base"))?;
        let first = pe + OPTIONAL_HEADER + usize::from(optional);
        let sections = (0..usize::from(count))
            .map(|index| {
                let at = first + index * SECTION_HEADER_BYTES;
                let field = |offset: usize| {
                    read_le::<4>(&bytes, at + offset)
                        .map(u32::from_le_bytes)
                        .ok_or(SlayerRecipesError::NotPe("short section header"))
                };
                let name = read_le::<SECTION_NAME_BYTES>(&bytes, at)
                    .ok_or(SlayerRecipesError::NotPe("short section header"))?;
                Ok(Section {
                    name,
                    virtual_address: u64::from(field(SECTION_VIRTUAL_ADDRESS)?),
                    virtual_size: u64::from(field(SECTION_VIRTUAL_SIZE)?),
                    raw_offset: field(SECTION_RAW_OFFSET)? as usize,
                    raw_size: field(SECTION_RAW_SIZE)? as usize,
                })
            })
            .collect::<Result<Vec<_>, SlayerRecipesError>>()?;
        Ok(Self {
            base,
            pe,
            sections,
            bytes,
        })
    }

    /// The section that holds virtual address `va`.
    fn section_of(&self, va: u64) -> Option<&Section> {
        let relative = va.checked_sub(self.base)?;
        self.sections.iter().find(|section| {
            let span = section.virtual_size.max(section.raw_size as u64);
            (section.virtual_address..section.virtual_address + span).contains(&relative)
        })
    }

    /// The name of the section that holds virtual address `va` (`.text`, `.rdata`).
    pub fn section_name(&self, va: u64) -> Option<&str> {
        let name = &self.section_of(va)?.name;
        let end = name
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(name.len());
        std::str::from_utf8(&name[..end]).ok()
    }

    /// The virtual address and the raw bytes of the section named `name`.
    pub fn section(&self, name: &str) -> Option<(u64, &[u8])> {
        let section = self.sections.iter().find(|section| {
            section.name.starts_with(name.as_bytes())
                && section.name[name.len()..].iter().all(|byte| *byte == 0)
        })?;
        let end = section.raw_offset.checked_add(section.raw_size)?;
        let bytes = self
            .bytes
            .get(section.raw_offset..end.min(self.bytes.len()))?;
        Some((self.base + section.virtual_address, bytes))
    }

    /// The virtual address of the section named `name` and its bytes as the loaded program holds
    /// them: its raw data, then zeros to its virtual size.
    pub fn loaded_section(&self, name: &str) -> Option<(u64, Vec<u8>)> {
        let (start, raw) = self.section(name)?;
        let section = self.section_of(start)?;
        let count = usize::try_from(section.virtual_size).ok()?.max(raw.len());
        Some((start, self.loaded_bytes(start, count)?))
    }

    /// The virtual address and the size of data directory `index` of the optional header.
    pub fn directory(&self, index: usize) -> Option<(u64, u32)> {
        let at = self.pe + OPTIONAL_HEADER + DATA_DIRECTORIES + index * DATA_DIRECTORY_BYTES;
        let address = read_le::<4>(&self.bytes, at).map(u32::from_le_bytes)?;
        let size = read_le::<4>(&self.bytes, at + 4).map(u32::from_le_bytes)?;
        Some((self.base + u64::from(address), size))
    }

    /// The file's bytes from virtual address `va` to the end of its section's raw data; `None`
    /// for an address in no section or past its raw data.
    pub fn bytes_at(&self, va: u64) -> Option<&[u8]> {
        let relative = va.checked_sub(self.base)?;
        let section = self.section_of(va)?;
        let inside = usize::try_from(relative - section.virtual_address).ok()?;
        if inside >= section.raw_size {
            return None;
        }
        let start = section.raw_offset.checked_add(inside)?;
        let end = section.raw_offset.checked_add(section.raw_size)?;
        self.bytes.get(start..end.min(self.bytes.len()))
    }

    /// `count` bytes from virtual address `va` as the loaded program holds them: the file's
    /// bytes, then 0 to the end of the section; `None` past the section's end.
    pub fn loaded_bytes(&self, va: u64, count: usize) -> Option<Vec<u8>> {
        let section = self.section_of(va)?;
        let end =
            self.base + section.virtual_address + section.virtual_size.max(section.raw_size as u64);
        if va + count as u64 > end {
            return None;
        }
        let mut loaded = vec![0; count];
        if let Some(raw) = self.bytes_at(va) {
            let kept = raw.len().min(count);
            loaded[..kept].copy_from_slice(&raw[..kept]);
        }
        Some(loaded)
    }

    /// The little-endian `u64` at virtual address `va`.
    pub fn u64_at(&self, va: u64) -> Option<u64> {
        read_le::<8>(self.bytes_at(va)?, 0).map(u64::from_le_bytes)
    }

    /// The little-endian `u32` at virtual address `va`.
    pub fn u32_at(&self, va: u64) -> Option<u32> {
        read_le::<4>(self.bytes_at(va)?, 0).map(u32::from_le_bytes)
    }

    /// The image base.
    pub const fn base(&self) -> u64 {
        self.base
    }

    /// The instructions from `va` on, as long as `go_on` says (it sees each instruction before
    /// it is kept).
    pub fn code(
        &self,
        va: u64,
        mut go_on: impl FnMut(&Instruction, usize) -> bool,
    ) -> Vec<Instruction> {
        let Some(bytes) = self.bytes_at(va) else {
            return Vec::new();
        };
        let mut decoder = Decoder::with_ip(WORD_BITS, bytes, va, DecoderOptions::NONE);
        let mut code = Vec::new();
        let mut instruction = Instruction::default();
        while decoder.can_decode() {
            decoder.decode_out(&mut instruction);
            if !go_on(&instruction, code.len()) {
                break;
            }
            code.push(instruction);
        }
        code
    }
}

/// What a script member is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberKind {
    /// A sequence ([`SEQUENCE_REGISTER`]).
    Sequence,
    /// A state ([`STATE_REGISTER`]).
    State,
    /// Another member ([`OTHER_REGISTER`]).
    Other,
}

/// A member constructor's own facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberCode {
    /// The member's name CRC.
    pub name_crc: u32,
    /// What it is.
    pub kind: MemberKind,
    /// Its function table.
    pub table: u64,
}

/// A member of the script object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    /// Its place in the script object.
    pub offset: u64,
    /// Its constructor's facts.
    pub code: MemberCode,
}

/// The facts of the member constructor `code`: the first `mov dword [rsp + disp], imm32`
/// before the register call is the name CRC, the register call its kind, and the first
/// `rip`-relative `lea` after the call its function table. `None` when one is missing.
pub fn member_code(code: &[Instruction]) -> Option<MemberCode> {
    let call = code.iter().position(|instruction| {
        instruction.mnemonic() == Mnemonic::Call
            && [SEQUENCE_REGISTER, STATE_REGISTER, OTHER_REGISTER]
                .contains(&instruction.near_branch_target())
    })?;
    let kind = match code[call].near_branch_target() {
        SEQUENCE_REGISTER => MemberKind::Sequence,
        STATE_REGISTER => MemberKind::State,
        _ => MemberKind::Other,
    };
    let name_crc = code[..call].iter().find_map(|instruction| {
        let stack_word = instruction.mnemonic() == Mnemonic::Mov
            && instruction.op_count() == 2
            && instruction.op0_kind() == OpKind::Memory
            && instruction.memory_base() == Register::RSP
            && instruction.op1_kind() == OpKind::Immediate32;
        stack_word.then(|| instruction.immediate32())
    })?;
    let table = code[call..].iter().find_map(|instruction| {
        (instruction.mnemonic() == Mnemonic::Lea && instruction.is_ip_rel_memory_operand())
            .then(|| instruction.ip_rel_memory_address())
    })?;
    Some(MemberCode {
        name_crc,
        kind,
        table,
    })
}

/// An object the script constructor builds in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedObject {
    /// Its place in the script object.
    pub offset: u64,
    /// The constructor called on it.
    pub constructor: u64,
}

/// The objects the script constructor `constructor` places, in its order: each `add rax,
/// <offset>` and the next call, when the object's place is its first argument (`mov rcx, rax`
/// right before the call).
pub fn placed_objects(constructor: &[Instruction]) -> Vec<PlacedObject> {
    let mut placed = Vec::new();
    let mut offset = None;
    let mut previous: Option<&Instruction> = None;
    for instruction in constructor {
        let this_in_rcx = previous.is_some_and(|previous| {
            previous.mnemonic() == Mnemonic::Mov
                && previous.op0_kind() == OpKind::Register
                && previous.op0_register() == Register::RCX
                && previous.op1_kind() == OpKind::Register
                && previous.op1_register() == Register::RAX
        });
        previous = Some(instruction);
        if instruction.mnemonic() == Mnemonic::Add
            && instruction.op0_kind() == OpKind::Register
            && instruction.op0_register() == Register::RAX
            && is_immediate(instruction.op1_kind())
        {
            offset = Some(instruction.immediate(1));
            continue;
        }
        if instruction.mnemonic() == Mnemonic::Call
            && instruction.op0_kind() == OpKind::NearBranch64
            && let Some(at) = offset.take()
            && this_in_rcx
        {
            placed.push(PlacedObject {
                offset: at,
                constructor: instruction.near_branch_target(),
            });
        }
    }
    placed
}

/// The members the script constructor `constructor` places, in its order: the placed objects
/// ([`placed_objects`]) whose constructor is a member constructor ([`member_code`]);
/// `member_at` reads the code of a constructor.
pub fn placed_members(
    constructor: &[Instruction],
    mut member_at: impl FnMut(u64) -> Option<MemberCode>,
) -> Vec<Member> {
    placed_objects(constructor)
        .into_iter()
        .filter_map(|placed| {
            Some(Member {
                offset: placed.offset,
                code: member_at(placed.constructor)?,
            })
        })
        .collect()
}

/// The code of the player script object's constructor in `image`.
pub fn script_constructor(image: &ProgramImage) -> Vec<Instruction> {
    image.code(SCRIPT_CONSTRUCTOR.start, |instruction, _| {
        SCRIPT_CONSTRUCTOR.contains(&instruction.ip())
    })
}

/// The facts of the member constructor at `target` of `image` ([`member_code`]); `None` when
/// it is no member constructor.
pub fn member_code_at(image: &ProgramImage, target: u64) -> Option<MemberCode> {
    let mut bytes = 0;
    let code = image.code(target, |instruction, _| {
        bytes += instruction.len();
        bytes <= MEMBER_MAX_BYTES && instruction.mnemonic() != Mnemonic::Int3
    });
    member_code(&code)
}

/// Whether `kind` is an immediate operand.
fn is_immediate(kind: OpKind) -> bool {
    matches!(
        kind,
        OpKind::Immediate8
            | OpKind::Immediate8_2nd
            | OpKind::Immediate16
            | OpKind::Immediate32
            | OpKind::Immediate64
            | OpKind::Immediate8to16
            | OpKind::Immediate8to32
            | OpKind::Immediate8to64
            | OpKind::Immediate32to64
    )
}

/// The AZStd hash of `key` (`FUN_1414a1220`): the low plus the high word of its product with
/// [`HASH_MULTIPLIER`].
fn azstd_hash(key: u32) -> u64 {
    let product = u128::from(key) * HASH_MULTIPLIER;
    // The low and the high word of the product.
    #[allow(clippy::cast_possible_truncation, reason = "the low word")]
    let low = product as u64;
    #[allow(clippy::cast_possible_truncation, reason = "the high word")]
    let high = (product >> WORD_BITS) as u64;
    low.wrapping_add(high)
}

/// The order of the list of an AZStd hash table after `keys` were inserted in turn: the
/// sequence numbers, by name CRC (findings 2026-12-03 cage engine, section 3.4). An element of
/// an empty bucket goes to the list's front, one of a used bucket after the bucket's last
/// element; after an insert that makes the count above the bucket count, the buckets grow to
/// the next power of two of at least `max(count, buckets + 1)` and the old list is placed again
/// from its front. The table starts with one bucket.
pub fn sequence_order(keys: &[u32]) -> Vec<u32> {
    struct Table {
        list: Vec<u32>,
        /// Per bucket: its first element and its count.
        buckets: HashMap<u64, (u32, usize)>,
        size: u64,
    }
    impl Table {
        fn place(&mut self, key: u32) {
            let bucket = azstd_hash(key) & (self.size - 1);
            match self.buckets.get_mut(&bucket) {
                Some((first, count)) => {
                    let at = self
                        .list
                        .iter()
                        .position(|held| held == first)
                        .unwrap_or_default();
                    self.list.insert(at + *count, key);
                    *count += 1;
                }
                None => {
                    self.list.insert(0, key);
                    self.buckets.insert(bucket, (key, 1));
                }
            }
        }
    }
    let mut table = Table {
        list: Vec::with_capacity(keys.len()),
        buckets: HashMap::new(),
        size: 1,
    };
    for key in keys {
        table.place(*key);
        let count = table.list.len() as u64;
        if count > table.size {
            table.size = count.max(table.size + 1).next_power_of_two();
            table.buckets.clear();
            for held in std::mem::take(&mut table.list) {
                table.place(held);
            }
        }
    }
    table.list
}

/// What one sequence's code says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeFacts {
    /// The sequences it builds on, in code order.
    pub bases: Vec<u32>,
    /// Its clips, in code order.
    pub clips: Vec<String>,
    /// Its constants that are no clip, flag or float, written `0x...`.
    pub unknown: Vec<String>,
    /// Its tag bits ([`TAG_SET_START`]).
    pub bits: BTreeSet<u32>,
    /// Its instructions read.
    pub instructions: usize,
}

/// The member offset `instruction` names, 3 to 6 hex digits: the immediate of an
/// `add reg, imm` of a 64-bit register other than [`STACK_POINTER`] (the object's pointer moved
/// onto the member), else the displacement of its memory operand of a 64-bit base register and
/// no index (a `rip`-relative one counts its raw displacement).
fn member_displacement(instruction: &Instruction) -> Option<i64> {
    if instruction.mnemonic() == Mnemonic::Add
        && instruction.op0_kind() == OpKind::Register
        && is_immediate(instruction.op1_kind())
    {
        let register = instruction.op0_register();
        if register == STACK_POINTER || !BASE_REGISTERS.contains(&register) {
            return None;
        }
        // An immediate of 32 bits at most, sign-extended.
        #[allow(clippy::cast_possible_wrap, reason = "the signed immediate")]
        let offset = instruction.immediate(1) as i64;
        return MEMBER_DISPLACEMENT.contains(&offset).then_some(offset);
    }
    let has_memory =
        (0..instruction.op_count()).any(|operand| instruction.op_kind(operand) == OpKind::Memory);
    if !has_memory
        || instruction.memory_index() != Register::None
        || !BASE_REGISTERS.contains(&instruction.memory_base())
    {
        return None;
    }
    // A displacement of a few megabytes at most.
    #[allow(clippy::cast_possible_wrap, reason = "the signed displacement")]
    let displacement = if instruction.is_ip_rel_memory_operand() {
        instruction
            .ip_rel_memory_address()
            .wrapping_sub(instruction.next_ip()) as i64
    } else {
        instruction.memory_displacement64() as i64
    };
    MEMBER_DISPLACEMENT
        .contains(&displacement)
        .then_some(displacement)
}

/// The immediate written last of `instruction`, as wide as its operand: `None` without one, or
/// with a `rip`-relative operand (its address comment follows the immediate).
fn last_immediate(instruction: &Instruction) -> Option<u64> {
    let count = instruction.op_count();
    let last = count.checked_sub(1)?;
    (count > 1
        && is_immediate(instruction.op_kind(last))
        && !instruction.is_ip_rel_memory_operand())
    .then(|| instruction.immediate(last))
}

/// The tag bits `instruction` sets: an `or dword [reg + 0x6c .. 0x7c], imm` of a 64-bit base
/// register and no index.
fn tag_bits(instruction: &Instruction) -> Vec<u32> {
    let dword = matches!(
        instruction.memory_size(),
        MemorySize::UInt32 | MemorySize::Int32
    );
    if instruction.mnemonic() != Mnemonic::Or
        || instruction.op0_kind() != OpKind::Memory
        || !dword
        || instruction.memory_index() != Register::None
        || !BASE_REGISTERS.contains(&instruction.memory_base())
        || !is_immediate(instruction.op1_kind())
    {
        return Vec::new();
    }
    // A displacement of one byte.
    #[allow(clippy::cast_possible_wrap, reason = "the signed displacement")]
    let word = (instruction.memory_displacement64() as i64 - TAG_SET_START) / TAG_WORD_BYTES;
    let aligned =
        (instruction.memory_displacement64() as i64 - TAG_SET_START) % TAG_WORD_BYTES == 0;
    if !aligned || !(0..TAG_SET_WORDS).contains(&word) {
        return Vec::new();
    }
    let value = instruction.immediate(1);
    // A word index below five.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "0 to 4"
    )]
    let first = word as u32 * TAG_WORD_BITS;
    (0..TAG_WORD_BITS)
        .filter(|bit| value >> bit & 1 == 1)
        .map(|bit| first + bit)
        .collect()
}

/// What the code `code` of sequence `number` says: the sequences it builds on (`by_start`:
/// the sequence of each member place), its clips (`clip_of`: the name of each clip CRC), its
/// other constants and its tag bits.
pub fn code_facts(
    code: &[Instruction],
    number: u32,
    by_start: &HashMap<u64, u32>,
    clip_of: &HashMap<u32, String>,
) -> CodeFacts {
    let mut facts = CodeFacts {
        instructions: code.len(),
        ..CodeFacts::default()
    };
    for instruction in code {
        if let Some(displacement) = member_displacement(instruction)
            && let Ok(place) = u64::try_from(displacement)
            && let Some(base) = by_start.get(&(place + MEMBER_POINTER_OFFSET))
            && *base != number
            && !facts.bases.contains(base)
        {
            facts.bases.push(*base);
        }
        facts.bits.extend(tag_bits(instruction));
        let Some(value) =
            last_immediate(instruction).filter(|value| CONSTANT_RANGE.contains(value))
        else {
            continue;
        };
        // An immediate of at most eight hex digits.
        #[allow(clippy::cast_possible_truncation, reason = "at most 32 bits")]
        let word = value as u32;
        if let Some(clip) = clip_of.get(&word) {
            if !facts.clips.contains(clip) {
                facts.clips.push(clip.clone());
            }
        } else if value > NAME_MIN && !FLAG_CONSTANTS.contains(&value) {
            let as_float = f32::from_bits(word).abs();
            if !FLOAT_RANGE.contains(&as_float) {
                facts.unknown.push(format!("{value:#x}"));
            }
        }
    }
    facts
}

/// A fragment entry of the player's databases: its fragment and its tags, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The fragment.
    pub fragment: String,
    /// The tags.
    pub tags: Vec<String>,
}

/// The name of fragment `fragment` with `tags`: the fragment, then `_` and each tag.
fn entry_name(fragment: &str, tags: &[String]) -> String {
    let mut name = fragment.to_owned();
    for tag in tags {
        name.push(NAME_SEPARATOR);
        name.push_str(tag);
    }
    name
}

/// The name of each sequence of name CRC `crcs` (by number): the name of a database entry of
/// that CRC (the last entry of `entries` with it), else the name of two entries of one fragment
/// (the first pair in entry order with it): their tags together, each once, in the tag
/// definition's order `tag_order` (a tag it lacks last).
pub fn sequence_names(
    crcs: &[u32],
    entries: &[Entry],
    tag_order: &[String],
) -> Vec<Option<String>> {
    let mut single: HashMap<u32, String> = HashMap::new();
    for entry in entries {
        let name = entry_name(&entry.fragment, &entry.tags);
        single.insert(lowercase_crc32(&name), name);
    }
    let place: HashMap<String, usize> = tag_order
        .iter()
        .enumerate()
        .map(|(index, tag)| (tag.to_lowercase(), index))
        .collect();
    let mut by_fragment: Vec<(String, Vec<&Entry>)> = Vec::new();
    for entry in entries {
        let key = entry.fragment.to_lowercase();
        match by_fragment.iter_mut().find(|(held, _)| *held == key) {
            Some((_, held)) => held.push(entry),
            None => by_fragment.push((key, vec![entry])),
        }
    }
    let wanted: HashSet<u32> = crcs
        .iter()
        .copied()
        .filter(|crc| !single.contains_key(crc))
        .collect();
    let mut pairs: HashMap<u32, String> = HashMap::new();
    for (_, held) in &by_fragment {
        for (index, first) in held.iter().enumerate() {
            for second in &held[index + 1..] {
                let mut tags: Vec<(String, String)> = Vec::new();
                for tag in first.tags.iter().chain(&second.tags) {
                    let key = tag.to_lowercase();
                    match tags.iter_mut().find(|(held, _)| *held == key) {
                        Some((_, written)) => written.clone_from(tag),
                        None => tags.push((key, tag.clone())),
                    }
                }
                tags.sort_by_key(|(key, _)| place.get(key).copied().unwrap_or(usize::MAX));
                let written: Vec<String> = tags.into_iter().map(|(_, tag)| tag).collect();
                let name = entry_name(&held[0].fragment, &written);
                let crc = lowercase_crc32(&name);
                if wanted.contains(&crc) {
                    pairs.entry(crc).or_insert(name);
                }
            }
        }
    }
    crcs.iter()
        .map(|crc| single.get(crc).or_else(|| pairs.get(crc)).cloned())
        .collect()
}

/// The tag of each bit (lowercase), learned from the sequences `names` and `bits` (by
/// number) that are one database entry of `entry_tags` (by lowercase name) and set as many
/// bits as the entry has tags: a tag's bit is in the bits of every such sequence of it; a tag
/// with one bit left is solved, and a solved bit is taken from the others until none changes.
pub fn solve_tag_bits(
    names: &[Option<String>],
    bits: &[BTreeSet<u32>],
    entry_tags: &HashMap<String, Vec<String>>,
) -> BTreeMap<u32, String> {
    let mut candidates: Vec<(String, BTreeSet<u32>)> = Vec::new();
    for (name, own) in names.iter().zip(bits) {
        let Some(tags) = name
            .as_ref()
            .and_then(|name| entry_tags.get(&name.to_lowercase()))
        else {
            continue;
        };
        if tags.len() != own.len() {
            continue;
        }
        for tag in tags {
            let tag = tag.to_lowercase();
            match candidates.iter_mut().find(|(held, _)| *held == tag) {
                Some((_, found)) => found.retain(|bit| own.contains(bit)),
                None => candidates.push((tag, own.clone())),
            }
        }
    }
    let mut solved: Vec<(String, u32)> = candidates
        .iter()
        .filter(|(_, found)| found.len() == 1)
        .filter_map(|(tag, found)| Some((tag.clone(), *found.first()?)))
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        let used: BTreeSet<u32> = solved.iter().map(|(_, bit)| *bit).collect();
        for (tag, found) in &candidates {
            if solved.iter().any(|(held, _)| held == tag) {
                continue;
            }
            let left: Vec<u32> = found.difference(&used).copied().collect();
            if let [bit] = left[..] {
                solved.push((tag.clone(), bit));
                changed = true;
            }
        }
    }
    solved.into_iter().map(|(tag, bit)| (bit, tag)).collect()
}

/// One row of the recipes file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecipeRow {
    /// The sequences it builds on.
    pub bases: Vec<u32>,
    /// Its clips.
    pub clips: Vec<String>,
    /// Its constants not yet named.
    pub unknown: Vec<String>,
    /// Its instructions read.
    pub instructions: usize,
    /// Its name, when known.
    pub name: Option<String>,
    /// Its tags.
    pub tags: Vec<String>,
}

/// The tags of each sequence: a named entry's own (`entry_tags`), else the tags of its bits
/// (`tag_of`), written as the entries write them (`written`), a bit with no tag `#<bit>`.
fn sequence_tags(
    name: Option<&String>,
    bits: &BTreeSet<u32>,
    entry_tags: &HashMap<String, Vec<String>>,
    tag_of: &BTreeMap<u32, String>,
    written: &HashMap<String, String>,
) -> Vec<String> {
    if let Some(tags) = name.and_then(|name| entry_tags.get(&name.to_lowercase())) {
        return tags.clone();
    }
    bits.iter()
        .map(|bit| match tag_of.get(bit) {
            Some(tag) => written.get(tag).unwrap_or(tag).clone(),
            None => format!("{UNKNOWN_TAG_PREFIX}{bit}"),
        })
        .collect()
}

/// What `slayer-recipes` read.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SlayerRecipesReport {
    /// The members the script constructor places.
    pub members: usize,
    /// Of them, the sequences.
    pub sequences: usize,
    /// The states.
    pub states: usize,
    /// The other members.
    pub others: usize,
    /// The sequences named.
    pub named: usize,
    /// The sequences with clips.
    pub with_clips: usize,
    /// The sequences with tags.
    pub tagged: usize,
    /// The tags whose bit was learned.
    pub tags_solved: usize,
    /// The clip names of the databases.
    pub clip_names: usize,
    /// The animation databases read.
    pub databases: usize,
    /// The databases that could not be read.
    pub bad_databases: usize,
}

/// What the paks give the recipes.
#[derive(Debug, Default)]
struct PakFacts {
    /// Every clip name, by lowercase name: the spelling with capitals first.
    clips: BTreeMap<String, String>,
    entries: Vec<Entry>,
    tags: Option<TagDefinition>,
    databases: usize,
    bad_databases: usize,
}

/// Reads the clip names of every animation database, the entries of the player's databases
/// and the player's tag definition from `source`.
fn pak_facts(source: &GameSource) -> Result<PakFacts, SlayerRecipesError> {
    let mut facts = PakFacts::default();
    source.for_each_entry::<SlayerRecipesError>(
        |path| (path.starts_with(ADB_PREFIX) && path.ends_with(ADB_SUFFIX)) || path == PLAYER_TAGS,
        |path, bytes| {
            let Ok(text) = std::str::from_utf8(&bytes) else {
                facts.bad_databases += 1;
                return Ok(());
            };
            if path == PLAYER_TAGS {
                facts.tags = Some(
                    TagDefinition::parse(text)
                        .map_err(|error| SlayerRecipesError::Tags(error.to_string()))?,
                );
                return Ok(());
            }
            let Ok(database) = AnimDatabase::parse(text) else {
                facts.bad_databases += 1;
                return Ok(());
            };
            facts.databases += 1;
            for fragment in &database.fragments {
                for clip in fragment.anim_layers.iter().flatten() {
                    if clip.name.is_empty() {
                        continue;
                    }
                    facts
                        .clips
                        .entry(clip.name.to_lowercase())
                        .and_modify(|held| {
                            if clip.name < *held {
                                held.clone_from(&clip.name);
                            }
                        })
                        .or_insert_with(|| clip.name.clone());
                }
                if path.starts_with(PLAYER_ADB_PREFIX) {
                    facts.entries.push(Entry {
                        fragment: fragment.name.clone(),
                        tags: fragment.tags.clone(),
                    });
                }
            }
            Ok(())
        },
    )?;
    Ok(facts)
}

/// The recipes rows (by number) read from `image`, with the paks' facts.
fn recipes_of(
    image: &ProgramImage,
    facts: &PakFacts,
    tag_order: &[String],
) -> Result<(Vec<RecipeRow>, SlayerRecipesReport), SlayerRecipesError> {
    let constructor = script_constructor(image);
    let mut cache: HashMap<u64, Option<MemberCode>> = HashMap::new();
    let members = placed_members(&constructor, |target| {
        *cache
            .entry(target)
            .or_insert_with(|| member_code_at(image, target))
    });
    let sequences: Vec<&Member> = members
        .iter()
        .filter(|member| member.code.kind == MemberKind::Sequence)
        .collect();
    if sequences.is_empty() {
        return Err(SlayerRecipesError::NoScript);
    }
    let keys: Vec<u32> = sequences
        .iter()
        .rev()
        .map(|member| member.code.name_crc)
        .collect();
    let order = sequence_order(&keys);
    let number_of: HashMap<u32, u32> = (0_u32..)
        .zip(&order)
        .map(|(number, crc)| (*crc, number))
        .collect();
    let member_of_crc: HashMap<u32, &Member> = sequences
        .iter()
        .map(|member| (member.code.name_crc, *member))
        .collect();
    let by_start: HashMap<u64, u32> = sequences
        .iter()
        .filter_map(|member| Some((member.offset, *number_of.get(&member.code.name_crc)?)))
        .collect();
    let definitions: Vec<u64> = order
        .iter()
        .map(|crc| {
            member_of_crc
                .get(crc)
                .and_then(|member| {
                    image.u64_at(member.code.table + DEFINITION_ENTRY * TABLE_ENTRY_BYTES)
                })
                .unwrap_or_default()
        })
        .collect();
    let starts: HashSet<u64> = definitions.iter().copied().collect();
    let own: Vec<Vec<Instruction>> = definitions
        .iter()
        .map(|start| {
            image.code(*start, |instruction, _| {
                instruction.mnemonic() != Mnemonic::Int3
                    && (instruction.ip() == *start || !starts.contains(&instruction.ip()))
            })
        })
        .collect();
    let calls_of = |code: &[Instruction]| -> Vec<u64> {
        code.iter()
            .filter(|instruction| {
                instruction.mnemonic() == Mnemonic::Call
                    && instruction.op0_kind() == OpKind::NearBranch64
            })
            .map(Instruction::near_branch_target)
            .collect()
    };
    let targets: HashSet<u64> = own
        .iter()
        .flat_map(|code| calls_of(code))
        .filter(|target| !SCRIPT_RUNTIME.contains(target))
        .collect();
    let bodies: HashMap<u64, Vec<Instruction>> = targets
        .iter()
        .map(|target| {
            let body = image.code(*target, |instruction, kept| {
                instruction.mnemonic() != Mnemonic::Int3
                    && kept < BODY_MAX_INSTRUCTIONS
                    && (instruction.ip() == *target || !targets.contains(&instruction.ip()))
            });
            (*target, body)
        })
        .collect();
    let clip_of: HashMap<u32, String> = facts
        .clips
        .values()
        .map(|name| (lowercase_crc32(name), name.clone()))
        .collect();
    let all_facts: Vec<CodeFacts> = (0_u32..)
        .zip(&own)
        .map(|(number, code)| {
            let mut all = code.clone();
            for target in calls_of(code) {
                if let Some(body) = bodies.get(&target) {
                    all.extend_from_slice(body);
                }
            }
            code_facts(&all, number, &by_start, &clip_of)
        })
        .collect();
    let names = sequence_names(&order, &facts.entries, tag_order);
    let mut entry_tags: HashMap<String, Vec<String>> = HashMap::new();
    let mut written: HashMap<String, String> = HashMap::new();
    for entry in &facts.entries {
        entry_tags.insert(
            entry_name(&entry.fragment, &entry.tags).to_lowercase(),
            entry.tags.clone(),
        );
        for tag in &entry.tags {
            written.insert(tag.to_lowercase(), tag.clone());
        }
    }
    let bits: Vec<BTreeSet<u32>> = all_facts.iter().map(|code| code.bits.clone()).collect();
    let tag_of = solve_tag_bits(&names, &bits, &entry_tags);
    let rows: Vec<RecipeRow> = all_facts
        .into_iter()
        .zip(names)
        .map(|(code, name)| RecipeRow {
            tags: sequence_tags(name.as_ref(), &code.bits, &entry_tags, &tag_of, &written),
            bases: code.bases,
            clips: code.clips,
            unknown: code.unknown,
            instructions: code.instructions,
            name,
        })
        .collect();
    let count = |kind: MemberKind| {
        members
            .iter()
            .filter(|member| member.code.kind == kind)
            .count()
    };
    let report = SlayerRecipesReport {
        members: members.len(),
        sequences: sequences.len(),
        states: count(MemberKind::State),
        others: count(MemberKind::Other),
        named: rows.iter().filter(|row| row.name.is_some()).count(),
        with_clips: rows.iter().filter(|row| !row.clips.is_empty()).count(),
        tagged: rows.iter().filter(|row| !row.tags.is_empty()).count(),
        tags_solved: tag_of.len(),
        clip_names: facts.clips.len(),
        databases: facts.databases,
        bad_databases: facts.bad_databases,
    };
    Ok((rows, report))
}

/// The recipes file text of `rows` (by number): an object of number to row, one value per
/// line, as the recipes file has always been written.
///
/// # Errors
///
/// Returns the JSON error when a row cannot be written.
pub fn recipes_text(rows: &[RecipeRow]) -> Result<Vec<u8>, serde_json::Error> {
    let table: BTreeMap<u32, &RecipeRow> = (0_u32..).zip(rows).collect();
    let mut text = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"");
    let mut writer = serde_json::Serializer::with_formatter(&mut text, formatter);
    table.serialize(&mut writer)?;
    Ok(text)
}

/// Reads the recipes of the program of the install at `game_dir`, with the paks of `source`.
///
/// # Errors
///
/// Returns [`SlayerRecipesError`] when the program or the paks cannot be read, or the program
/// holds no player script.
pub fn build_recipes(
    game_dir: &std::path::Path,
    source: &GameSource,
) -> Result<(Vec<RecipeRow>, SlayerRecipesReport), SlayerRecipesError> {
    let path = game_dir.join(GAME_PROGRAM);
    let bytes = std::fs::read(&path).map_err(|source| SlayerRecipesError::Io {
        path: path.clone(),
        source,
    })?;
    let image = ProgramImage::parse(bytes)?;
    let facts = pak_facts(source)?;
    let tags = facts
        .tags
        .as_ref()
        .ok_or_else(|| SlayerRecipesError::Tags(format!("{PLAYER_TAGS} is missing")))?;
    recipes_of(&image, &facts, tags.file_order())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The code `bytes` at `ip`, decoded.
    fn decode(bytes: &[u8], ip: u64) -> Vec<Instruction> {
        let mut decoder = Decoder::with_ip(WORD_BITS, bytes, ip, DecoderOptions::NONE);
        let mut code = Vec::new();
        while decoder.can_decode() {
            code.push(decoder.decode());
        }
        code
    }

    /// A PE file of one section `.text` at virtual address 0x1000 holding `data` (at file
    /// offset 0x200), image base 0x140000000.
    fn pe_file(data: &[u8]) -> Vec<u8> {
        const PE_AT: usize = 0x80;
        const OPTIONAL_SIZE: u16 = 0xf0;
        const RAW_AT: usize = 0x200;
        let mut bytes = vec![0_u8; RAW_AT];
        bytes[PE_OFFSET_FIELD..PE_OFFSET_FIELD + 4].copy_from_slice(&(PE_AT as u32).to_le_bytes());
        bytes[PE_AT..PE_AT + 4].copy_from_slice(PE_SIGNATURE);
        bytes[PE_AT + SECTION_COUNT_FIELD..PE_AT + SECTION_COUNT_FIELD + 2]
            .copy_from_slice(&1_u16.to_le_bytes());
        bytes[PE_AT + OPTIONAL_SIZE_FIELD..PE_AT + OPTIONAL_SIZE_FIELD + 2]
            .copy_from_slice(&OPTIONAL_SIZE.to_le_bytes());
        let base_at = PE_AT + OPTIONAL_HEADER + IMAGE_BASE_FIELD;
        bytes[base_at..base_at + 8].copy_from_slice(&0x1_4000_0000_u64.to_le_bytes());
        let section = PE_AT + OPTIONAL_HEADER + usize::from(OPTIONAL_SIZE);
        let field = |bytes: &mut Vec<u8>, offset: usize, value: u32| {
            bytes[section + offset..section + offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        bytes[section..section + 5].copy_from_slice(b".text");
        field(&mut bytes, SECTION_VIRTUAL_SIZE, data.len() as u32);
        field(&mut bytes, SECTION_VIRTUAL_ADDRESS, 0x1000);
        field(&mut bytes, SECTION_RAW_SIZE, data.len() as u32);
        field(&mut bytes, SECTION_RAW_OFFSET, RAW_AT as u32);
        bytes.extend_from_slice(data);
        bytes
    }

    #[test]
    fn the_pe_reader_reads_by_virtual_address() {
        let data: Vec<u8> = (0_u8..16).collect();
        let image = ProgramImage::parse(pe_file(&data)).expect("PE");
        assert_eq!(image.bytes_at(0x1_4000_1004).expect("inside")[0], 4);
        assert_eq!(
            image.u64_at(0x1_4000_1008),
            Some(u64::from_le_bytes([8, 9, 10, 11, 12, 13, 14, 15]))
        );
        assert_eq!(image.bytes_at(0x1_4000_1010), None, "past the raw data");
        assert_eq!(image.bytes_at(0x1_3fff_ffff), None, "below the base");
        assert!(matches!(
            ProgramImage::parse(vec![0; 0x100]),
            Err(SlayerRecipesError::NotPe(_))
        ));
    }

    /// The sequence member constructor at `0x1418863e0` of build 25810808 (`Idle_1H_Melee_Flail`,
    /// name CRC `0xa4be77ed`, function table `0x148069d70`).
    const FLAIL_IDLE_CONSTRUCTOR: [u8; 81] = [
        0x40, 0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x8d, 0x05, 0xa3, 0x39, 0x67, 0x06, 0xc7, 0x44,
        0x24, 0x28, 0xed, 0x77, 0xbe, 0xa4, 0x48, 0x89, 0x44, 0x24, 0x20, 0x4c, 0x8d, 0x05, 0xf7,
        0x14, 0xaa, 0x08, 0x33, 0xc0, 0x48, 0x8d, 0x54, 0x24, 0x20, 0x48, 0x89, 0x44, 0x24, 0x2c,
        0x48, 0x8b, 0xd9, 0x66, 0x89, 0x44, 0x24, 0x34, 0x88, 0x44, 0x24, 0x36, 0xe8, 0x92, 0x7f,
        0x7f, 0x04, 0x48, 0x8d, 0x05, 0x4b, 0x39, 0x7e, 0x06, 0x48, 0x89, 0x03, 0x48, 0x8b, 0xc3,
        0x48, 0x83, 0xc4, 0x40, 0x5b, 0xc3,
    ];
    const FLAIL_IDLE_AT: u64 = 0x1_4188_63e0;

    #[test]
    fn a_member_constructor_gives_its_name_kind_and_table() {
        let code = decode(&FLAIL_IDLE_CONSTRUCTOR, FLAIL_IDLE_AT);
        assert_eq!(
            member_code(&code),
            Some(MemberCode {
                name_crc: 0xa4be_77ed,
                kind: MemberKind::Sequence,
                table: 0x1_4806_9d70,
            })
        );
        assert_eq!(member_code(&code[..3]), None, "no register call");
    }

    #[test]
    fn the_constructor_places_each_member_at_the_offset_added_before_its_call() {
        // add rax,0x4d8; mov rcx,rax; call +0; add rax,0x4f0; mov rcx,rax; call +0; call +0
        let bytes = [
            0x48, 0x05, 0xd8, 0x04, 0x00, 0x00, 0x48, 0x8b, 0xc8, 0xe8, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x05, 0xf0, 0x04, 0x00, 0x00, 0x48, 0x8b, 0xc8, 0xe8, 0x00, 0x00, 0x00, 0x00,
            0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let code = decode(&bytes, 0x1000);
        let member = MemberCode {
            name_crc: 1,
            kind: MemberKind::State,
            table: 2,
        };
        let placed = placed_members(&code, |_| Some(member));
        assert_eq!(
            placed
                .iter()
                .map(|member| member.offset)
                .collect::<Vec<_>>(),
            [0x4d8, 0x4f0],
            "a call with no offset before it places nothing"
        );
    }

    /// A small table: keys 1 to 4 give the AZStd list of the replay (findings 2026-12-03,
    /// section 3.4), worked by hand from the hash and the rehash rule.
    #[test]
    fn the_numbers_are_the_hash_tables_list_order() {
        let keys = [1_u32, 2, 3, 4];
        let order = sequence_order(&keys);
        assert_eq!(order.len(), keys.len());
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, keys, "every key once");
        // One bucket: each key goes to the front, the first rehash (count 2 > 1) to two
        // buckets places the list again by the hash's low bit.
        let bucket = |key: u32, buckets: u64| azstd_hash(key) & (buckets - 1);
        let mut expected: Vec<u32> = Vec::new();
        let mut size = 1_u64;
        for key in keys {
            let place = |list: &mut Vec<u32>, key: u32, size: u64| match list
                .iter()
                .position(|held| bucket(*held, size) == bucket(key, size))
            {
                Some(first) => {
                    let count = list
                        .iter()
                        .filter(|held| bucket(**held, size) == bucket(key, size))
                        .count();
                    list.insert(first + count, key);
                }
                None => list.insert(0, key),
            };
            place(&mut expected, key, size);
            if expected.len() as u64 > size {
                size = (expected.len() as u64).max(size + 1).next_power_of_two();
                for held in std::mem::take(&mut expected) {
                    place(&mut expected, held, size);
                }
            }
        }
        assert_eq!(order, expected);
        assert_eq!(sequence_order(&[]), Vec::<u32>::new());
    }

    #[test]
    fn a_sequences_code_gives_its_bases_clips_constants_and_tag_bits() {
        // lea rax,[rcx+0x4d0]       -> the member at 0x4d8: sequence 7
        // mov dword [rsp+0x20],0x82f9bd68 -> the clip `rflail_idle_prop`
        // mov dword [rsp+0x24],0xcf5616a1 -> a constant not named
        // mov dword [rsp+0x28],0x3f800000 -> 1.0, a float
        // or dword [rax+0x70],0x400       -> bit 32 + 10
        // mov dword [rsp+0x2c],0x80000000 -> a flag
        let bytes = [
            0x48, 0x8d, 0x81, 0xd0, 0x04, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x20, 0x68, 0xbd, 0xf9,
            0x82, 0xc7, 0x44, 0x24, 0x24, 0xa1, 0x16, 0x56, 0xcf, 0xc7, 0x44, 0x24, 0x28, 0x00,
            0x00, 0x80, 0x3f, 0x81, 0x48, 0x70, 0x00, 0x04, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x2c,
            0x00, 0x00, 0x00, 0x80,
        ];
        let code = decode(&bytes, 0x1000);
        let by_start = HashMap::from([(0x4d8, 7)]);
        let clip_of = HashMap::from([(0x82f9_bd68, "rflail_idle_prop".to_owned())]);
        let facts = code_facts(&code, 1, &by_start, &clip_of);
        assert_eq!(facts.bases, [7]);
        assert_eq!(facts.clips, ["rflail_idle_prop"]);
        assert_eq!(facts.unknown, ["0xcf5616a1"]);
        assert_eq!(facts.bits, BTreeSet::from([42]));
        assert_eq!(facts.instructions, 6);
        assert!(
            code_facts(&code, 7, &by_start, &clip_of).bases.is_empty(),
            "not itself"
        );
    }

    /// The body of sequence 3575 (`FUN_1423241a0`, build 25810808) moves the script object's
    /// pointer onto its base with `add rcx, 0x120a30`: the member at `0x120a38`, sequence 1995.
    #[test]
    fn an_add_to_the_objects_register_names_a_base_and_a_stack_frame_does_not() {
        // add rcx,0x120a30 -> the member at 0x120a38: sequence 1995
        // add rsp,0x4d0    -> a stack frame freed, not the member at 0x4d8
        // add r14,0x5d0    -> the member at 0x5d8: sequence 8
        let bytes = [
            0x48, 0x81, 0xc1, 0x30, 0x0a, 0x12, 0x00, 0x48, 0x81, 0xc4, 0xd0, 0x04, 0x00, 0x00,
            0x49, 0x81, 0xc6, 0xd0, 0x05, 0x00, 0x00,
        ];
        let code = decode(&bytes, 0x1000);
        let by_start = HashMap::from([(0x12_0a38, 1995), (0x4d8, 7), (0x5d8, 8)]);
        let facts = code_facts(&code, 3575, &by_start, &HashMap::new());
        assert_eq!(
            facts.bases,
            [1995, 8],
            "not 7: the stack pointer names no member"
        );
        assert!(facts.unknown.is_empty(), "an offset is no constant");
    }

    fn entry(fragment: &str, tags: &[&str]) -> Entry {
        Entry {
            fragment: fragment.to_owned(),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        }
    }

    #[test]
    fn a_sequence_takes_the_name_of_its_entry_else_of_two_entries_in_tag_order() {
        let entries = [
            entry("Idle", &["1H_Melee", "Flail"]),
            entry("Idle", &["Offhand", "Shield_OH"]),
        ];
        let order: Vec<String> = ["Offhand", "1H_Melee", "Flail", "Shield_OH"]
            .iter()
            .map(|tag| (*tag).to_owned())
            .collect();
        let single = lowercase_crc32("Idle_1H_Melee_Flail");
        let pair = lowercase_crc32("Idle_Offhand_1H_Melee_Flail_Shield_OH");
        let names = sequence_names(&[single, pair, 1], &entries, &order);
        assert_eq!(
            names,
            [
                Some("Idle_1H_Melee_Flail".to_owned()),
                Some("Idle_Offhand_1H_Melee_Flail_Shield_OH".to_owned()),
                None
            ]
        );
    }

    #[test]
    fn a_tags_bit_is_learned_from_the_named_sequences_with_as_many_bits() {
        let entry_tags = HashMap::from([
            ("idle_flail".to_owned(), vec!["Flail".to_owned()]),
            (
                "idle_flail_crouch".to_owned(),
                vec!["Flail".to_owned(), "Crouch".to_owned()],
            ),
        ]);
        let names = [
            Some("Idle_Flail".to_owned()),
            Some("Idle_Flail_Crouch".to_owned()),
            None,
        ];
        let bits = [
            BTreeSet::from([5]),
            BTreeSet::from([5, 9]),
            BTreeSet::from([9, 30]),
        ];
        let tag_of = solve_tag_bits(&names, &bits, &entry_tags);
        assert_eq!(
            tag_of,
            BTreeMap::from([(5, "flail".to_owned()), (9, "crouch".to_owned())]),
            "Crouch is solved once Flail's bit is taken"
        );
        let written = HashMap::from([("crouch".to_owned(), "Crouch".to_owned())]);
        assert_eq!(
            sequence_tags(None, &bits[2], &entry_tags, &tag_of, &written),
            ["Crouch", "#30"]
        );
        assert_eq!(
            sequence_tags(names[1].as_ref(), &bits[1], &entry_tags, &tag_of, &written),
            ["Flail", "Crouch"],
            "a named entry keeps its own tags"
        );
    }

    #[test]
    fn the_file_text_is_one_value_per_line_by_number() {
        let row = RecipeRow {
            bases: vec![3],
            clips: Vec::new(),
            unknown: Vec::new(),
            instructions: 1,
            name: None,
            tags: vec!["Aim".to_owned()],
        };
        let text = recipes_text(&[row]).expect("text");
        assert_eq!(
            String::from_utf8(text).expect("utf-8"),
            "{\n\"0\": {\n\"bases\": [\n3\n],\n\"clips\": [],\n\"unknown\": [],\n\"instructions\": 1,\n\"name\": null,\n\"tags\": [\n\"Aim\"\n]\n}\n}"
        );
        assert_eq!(
            nw_content::player_slayer::parse_recipes(r#"{"0": {"bases": [3], "tags": ["Aim"]}}"#)
                .expect("read")[0]
                .bases,
            [3]
        );
    }
}
