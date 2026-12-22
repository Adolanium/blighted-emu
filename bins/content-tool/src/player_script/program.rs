// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the reader learns from the game program besides the code: the imported functions, the
//! program data that only a static initializer sets, the C strings, and the unwind table.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nw_content::player_script::Register;
use nw_sim_core::slayer_script::Library;

use crate::slayer_recipes::ProgramImage;

use super::PlayerScriptError;
use super::function::{is_copy_of, leaf_writes};

/// The data directories read: the import table and the unwind table (the exception directory).
const IMPORT_DIRECTORY: usize = 1;
const EXCEPTION_DIRECTORY: usize = 3;
/// An import descriptor: 5 little-endian `u32` (names, time, chain, dll name, table).
const IMPORT_DESCRIPTOR_BYTES: u64 = 20;
const IMPORT_NAMES_FIELD: u64 = 0;
const IMPORT_DLL_FIELD: u64 = 3;
const IMPORT_TABLE_FIELD: u64 = 4;
/// An import by ordinal (bit 63) and its ordinal.
const ORDINAL_FLAG: u64 = 1 << 63;
const ORDINAL_MASK: u64 = 0xFFFF;
/// The hint before an imported name.
const IMPORT_HINT_BYTES: u64 = 2;
/// An import thunk: `jmp [rip + disp32]` (`ff 25`) through an import table slot, the
/// displacement after the opcode, and the thunk's length.
const THUNK_OPCODE: [u8; 2] = [0xFF, 0x25];
const THUNK_DISPLACEMENT: usize = 2;
const THUNK_BYTES: usize = 6;
/// Bytes of a table entry (an address).
pub(super) const ENTRY_BYTES: u64 = 8;
/// Bytes of a `u32` field.
const FIELD_BYTES: u64 = 4;
/// An unwind table entry (begin, end, unwind info), and an unwind info's header: its flags
/// (bits 3 on of its first byte; the chained bit), its code count (third byte), and the codes
/// (2 bytes each, an even count) before the entry a chained info continues.
const UNWIND_ENTRY_BYTES: usize = 12;
const UNWIND_HEADER_BYTES: u64 = 4;
const UNWIND_FLAGS_SHIFT: u8 = 3;
const UNWIND_CHAINED: u8 = 4;
const UNWIND_CODE_COUNT: usize = 2;
const UNWIND_CODE_BYTES: u64 = 2;
/// A run of printable bytes this long, ended by 0, is read as a C string.
const TEXT_MIN: usize = 4;
const TEXT_MAX: usize = 256;
const PRINTABLE: std::ops::Range<u8> = 0x20..0x7f;
/// The longest imported name read.
const IMPORT_NAME_MAX: usize = 128;
/// The sections the reader names.
pub(super) const READ_ONLY_SECTION: &str = ".rdata";
pub(super) const CODE_SECTION: &str = ".text";
pub(super) const DATA_SECTION: &str = ".data";
/// A static initializer that copies a read-only constant: `movdqa xmm0, [rip + source]`
/// (`66 0f 6f 05`, then the 4-byte displacement) right before the store `movaps [rip +
/// global], xmm0` (`0f 29 05`).
const COPY_LOAD: [u8; 4] = [0x66, 0x0f, 0x6f, 0x05];
const DISPLACEMENT_BYTES: usize = 4;
const COPY_LOAD_BYTES: usize = COPY_LOAD.len() + DISPLACEMENT_BYTES;
/// The bytes before a store's displacement: its opcode (one or two bytes), then the ModRM byte.
const STORE_PREFIX_BYTES: usize = 3;
/// Opcodes that write their memory operand: the movaps, movups and movdqa / movdqu stores, and
/// the mov stores of a register or an immediate.
const STORE_OPCODES_TWO: [[u8; 2]; 3] = [[0x0f, 0x29], [0x0f, 0x11], [0x0f, 0x7f]];
const STORE_OPCODES_ONE: [u8; 4] = [0x88, 0x89, 0xc6, 0xc7];
/// Bytes after a `rip`-relative displacement: none, or a 1-byte or 4-byte immediate.
const IMMEDIATE_BYTES: [u64; 3] = [0, 1, 4];

/// The unwind table: (sorted begins, {begin: the begin of its function}).
pub(super) type Unwind = (Vec<u64>, HashMap<u64, u64>);

/// The facts of the program the reader uses.
pub(super) struct Program<'a> {
    image: &'a ProgramImage,
    imports: HashMap<u64, String>,
    /// The code section's address and bytes, and the place of each 4 bytes after a store
    /// opcode and its ModRM byte (a store's displacement, if it is one).
    code: (u64, &'a [u8]),
    stores: Vec<usize>,
    /// The value of each static constant, by address and size.
    statics: HashMap<(u64, u32), Option<u128>>,
    /// {address: size} of every static constant read.
    folded: BTreeMap<u64, u32>,
    /// The registers each leaf function a call names writes ([`leaf_writes`]).
    leaves: HashMap<u64, Option<BTreeSet<Register>>>,
    /// The function a call names, or the library function it is a copy of ([`Library::COPIED`]).
    callees: HashMap<u64, u64>,
}

impl<'a> Program<'a> {
    /// Reads the facts of `image`.
    pub(super) fn new(image: &'a ProgramImage) -> Result<Self, PlayerScriptError> {
        let code = image
            .section(CODE_SECTION)
            .ok_or(PlayerScriptError::Program("no code section"))?;
        Ok(Self {
            image,
            imports: imports(image)?,
            code,
            stores: store_places(code.1),
            statics: HashMap::new(),
            folded: BTreeMap::new(),
            leaves: HashMap::new(),
            callees: HashMap::new(),
        })
    }

    /// The registers the function at `address` writes, when it is a leaf ([`leaf_writes`]).
    pub(super) fn leaf_writes(&mut self, address: u64) -> Option<BTreeSet<Register>> {
        let (start, code) = self.code;
        self.leaves
            .entry(address)
            .or_insert_with(|| leaf_writes(start, code, address))
            .clone()
    }

    /// The function a call of `address` runs: the library function the code there is a copy of
    /// ([`Library::COPIED`], [`is_copy_of`]), else `address`.
    pub(super) fn callee(&mut self, address: u64) -> u64 {
        let (start, code) = self.code;
        *self.callees.entry(address).or_insert_with(|| {
            Library::COPIED
                .into_iter()
                .find(|original| is_copy_of(start, code, *original, address))
                .unwrap_or(address)
        })
    }

    /// The program.
    pub(super) const fn image(&self) -> &'a ProgramImage {
        self.image
    }

    /// The imported function whose import table slot is `address` (`dll!function`).
    pub(super) fn import(&self, address: u64) -> Option<&str> {
        self.imports.get(&address).map(String::as_str)
    }

    /// The imported function the import thunk at `address` jumps to (`dll!function`), when the
    /// code there is one: a call of it is a call of the import.
    pub(super) fn thunk_import(&self, address: u64) -> Option<&str> {
        let bytes = self.image.bytes_at(address)?.get(..THUNK_BYTES)?;
        if bytes[..THUNK_DISPLACEMENT] != THUNK_OPCODE {
            return None;
        }
        let displacement = i32::from_le_bytes(bytes[THUNK_DISPLACEMENT..].try_into().ok()?);
        let slot = (address + THUNK_BYTES as u64).wrapping_add_signed(i64::from(displacement));
        self.import(slot)
    }

    /// The name of the section that holds `address`.
    pub(super) fn section_name(&self, address: u64) -> Option<&str> {
        self.image.section_name(address)
    }

    /// The little-endian value of `size` bytes at `address`.
    pub(super) fn value_at(&self, address: u64, size: u32) -> Option<u128> {
        let bytes = self.image.bytes_at(address)?.get(..size as usize)?;
        Some(
            bytes
                .iter()
                .rev()
                .fold(0, |value, byte| (value << 8) | u128::from(*byte)),
        )
    }

    /// The C string at `address`: at least [`TEXT_MIN`] printable bytes ended by 0.
    pub(super) fn text_at(&self, address: u64) -> Option<String> {
        let bytes = self.image.bytes_at(address)?;
        let bytes = &bytes[..bytes.len().min(TEXT_MAX)];
        let end = bytes.iter().position(|byte| *byte == 0)?;
        (end >= TEXT_MIN && bytes[..end].iter().all(|byte| PRINTABLE.contains(byte)))
            .then(|| String::from_utf8_lossy(&bytes[..end]).into_owned())
    }

    /// The value of the program data at `address` when its one static initializer copies a
    /// read-only constant there and no other code stores to it by name; `None` when the
    /// program may change it. In the server no engine code runs, so only a translated function
    /// could change it through a pointer: [`Program::folded`] lists them for that check.
    pub(super) fn static_constant(&mut self, address: u64, size: u32) -> Option<u128> {
        let value = match self.statics.get(&(address, size)) {
            Some(value) => *value,
            None => {
                let value = self.copied_constant(address, size);
                self.statics.insert((address, size), value);
                value
            }
        };
        if value.is_some() {
            self.folded.insert(address, size);
        }
        value
    }

    /// The static constants read, by address, with their sizes.
    pub(super) const fn folded(&self) -> &BTreeMap<u64, u32> {
        &self.folded
    }

    fn copied_constant(&self, address: u64, size: u32) -> Option<u128> {
        let (start, data) = self.code;
        let writes: Vec<usize> = self
            .stores
            .iter()
            .copied()
            .filter(|place| {
                let named = named_address(start, data, *place);
                IMMEDIATE_BYTES
                    .iter()
                    .any(|immediate| named + immediate == address)
            })
            .collect();
        let [write] = writes.as_slice() else {
            return None;
        };
        let load = write.checked_sub(STORE_PREFIX_BYTES + COPY_LOAD_BYTES)?;
        if data.get(load..load + COPY_LOAD.len())? != COPY_LOAD {
            return None;
        }
        let displacement = i32::from_le_bytes(
            data.get(load + COPY_LOAD.len()..load + COPY_LOAD_BYTES)?
                .try_into()
                .ok()?,
        );
        let source =
            (start + (load + COPY_LOAD_BYTES) as u64).wrapping_add_signed(i64::from(displacement));
        if self.section_name(source) != Some(READ_ONLY_SECTION) {
            return None;
        }
        self.value_at(source, size)
    }

    /// The [`Unwind`] of the unwind table: a chained entry is a part of the function its chain
    /// ends in.
    pub(super) fn unwind_owners(&self) -> Result<Unwind, PlayerScriptError> {
        let missing = || PlayerScriptError::Program("bad unwind table");
        let (directory, size) = self
            .image
            .directory(EXCEPTION_DIRECTORY)
            .ok_or(PlayerScriptError::Program("no unwind table"))?;
        let raw = self
            .image
            .bytes_at(directory)
            .and_then(|bytes| bytes.get(..size as usize))
            .ok_or_else(missing)?;
        let base = self.image.base();
        let mut owners = HashMap::new();
        for entry in raw.chunks_exact(UNWIND_ENTRY_BYTES) {
            let field = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().expect("4"));
            let begin = base + u64::from(field(0));
            let mut info = base + u64::from(field(8));
            let mut owner = begin;
            loop {
                let head = self
                    .image
                    .bytes_at(info)
                    .and_then(|bytes| bytes.get(..UNWIND_HEADER_BYTES as usize))
                    .ok_or_else(missing)?;
                if head[0] >> UNWIND_FLAGS_SHIFT & UNWIND_CHAINED == 0 {
                    break;
                }
                let codes = (u64::from(head[UNWIND_CODE_COUNT]) + 1) & !1;
                let chained = info + UNWIND_HEADER_BYTES + codes * UNWIND_CODE_BYTES;
                owner = base + u64::from(self.image.u32_at(chained).ok_or_else(missing)?);
                info = base
                    + u64::from(
                        self.image
                            .u32_at(chained + 2 * FIELD_BYTES)
                            .ok_or_else(missing)?,
                    );
            }
            owners.insert(begin, owner);
        }
        let mut begins: Vec<u64> = owners.keys().copied().collect();
        begins.sort_unstable();
        Ok((begins, owners))
    }
}

/// The function table at `address` outside the code: the run of code addresses that starts
/// there (empty when none does).
pub(super) fn function_table(image: &ProgramImage, address: u64) -> Vec<u64> {
    if image.section_name(address) == Some(CODE_SECTION) {
        return Vec::new();
    }
    (0..)
        .map_while(|number| {
            image
                .u64_at(address + number * ENTRY_BYTES)
                .filter(|entry| image.section_name(*entry) == Some(CODE_SECTION))
        })
        .collect()
}

/// {import table slot: `dll!function`} of `image`'s import directory.
fn imports(image: &ProgramImage) -> Result<HashMap<u64, String>, PlayerScriptError> {
    let bad = || PlayerScriptError::Program("bad import table");
    let base = image.base();
    let (mut directory, _) = image
        .directory(IMPORT_DIRECTORY)
        .ok_or(PlayerScriptError::Program("no import table"))?;
    let name_at = |address: u64| -> Option<String> {
        let bytes = image.bytes_at(address)?;
        let bytes = &bytes[..bytes.len().min(IMPORT_NAME_MAX)];
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(bytes.len());
        Some(bytes[..end].iter().map(|byte| char::from(*byte)).collect())
    };
    let mut slots = HashMap::new();
    loop {
        let field = |index: u64| {
            image
                .u32_at(directory + index * FIELD_BYTES)
                .ok_or_else(bad)
        };
        let table = field(IMPORT_TABLE_FIELD)?;
        if table == 0 {
            return Ok(slots);
        }
        let names = u64::from(field(IMPORT_NAMES_FIELD)?);
        let dll = name_at(base + u64::from(field(IMPORT_DLL_FIELD)?)).ok_or_else(bad)?;
        for index in 0.. {
            let entry = image
                .u64_at(base + names + index * ENTRY_BYTES)
                .ok_or_else(bad)?;
            if entry == 0 {
                break;
            }
            let name = if entry & ORDINAL_FLAG == 0 {
                name_at(base + entry + IMPORT_HINT_BYTES).ok_or_else(bad)?
            } else {
                format!("#{}", entry & ORDINAL_MASK)
            };
            slots.insert(
                base + u64::from(table) + index * ENTRY_BYTES,
                format!("{dll}!{name}"),
            );
        }
        directory += IMPORT_DESCRIPTOR_BYTES;
    }
}

/// The place of each 4 bytes of `code` right after a store opcode and its ModRM byte.
fn store_places(code: &[u8]) -> Vec<usize> {
    (STORE_PREFIX_BYTES..code.len().saturating_sub(DISPLACEMENT_BYTES))
        .filter(|place| {
            let two = [code[place - STORE_PREFIX_BYTES], code[place - 2]];
            STORE_OPCODES_TWO.contains(&two) || STORE_OPCODES_ONE.contains(&code[place - 2])
        })
        .collect()
}

/// The address the 4 bytes at `place` of the code at `start` name as a `rip`-relative
/// displacement with no immediate after it.
fn named_address(start: u64, code: &[u8], place: usize) -> u64 {
    let displacement = i32::from_le_bytes(
        code[place..place + DISPLACEMENT_BYTES]
            .try_into()
            .expect("4 bytes"),
    );
    (start + (place + DISPLACEMENT_BYTES) as u64).wrapping_add_signed(i64::from(displacement))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_displacement_names_its_address() {
        // `mov dword ptr [rip + 0x10], eax` (89 05 10 00 00 00) at 0x1000.
        let code = [0x90, 0x89, 0x05, 0x10, 0x00, 0x00, 0x00, 0x90, 0x90];
        assert_eq!(store_places(&code), vec![3]);
        assert_eq!(named_address(0x1000, &code, 3), 0x1017);
    }
}
