// SPDX-License-Identifier: AGPL-3.0-or-later
//! The numbers of the client's enum names, read out of the program (research findings
//! 2026-12-20, item classes). The client registers each name of an enum with code that loads
//! the name string and then calls a function that passes the address of a getter of two
//! instructions, `mov eax, <number>; ret` (or `xor eax, eax; ret` for 0): the number is that
//! getter's constant (Observed: `eItemClass_Bow` gives 0x6e).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{Code, Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind};

use crate::slayer_recipes::ProgramImage;

use super::PlayerScriptError;
use super::program::{CODE_SECTION, READ_ONLY_SECTION};

/// The program's code is 64-bit.
const CODE_BITNESS: u32 = 64;
/// The bytes and instructions after a name's load that hold the call to its registration.
const AFTER_LOAD: Reach = Reach {
    bytes: 0x40,
    instructions: 6,
};
/// How deep the search follows calls from the registration to the getter's load.
const SEARCH_DEPTH: u32 = 3;
/// The most bytes and instructions of one function the search reads.
const SEARCH: Reach = Reach {
    bytes: 0x900,
    instructions: 600,
};
/// A getter's two instructions.
const GETTER: Reach = Reach {
    bytes: 0x10,
    instructions: 2,
};

/// How far a read of code goes.
struct Reach {
    bytes: u64,
    instructions: usize,
}
/// The end of a C string.
const NUL: u8 = 0;

/// The names that start with `prefix` and their numbers, by number, as the program registers
/// them; `loads` are the program's loads of read-only data ([`super::table_loads`]).
///
/// # Errors
///
/// Returns [`PlayerScriptError::Program`] when the program has no code or read-only data, and
/// [`PlayerScriptError::Enum`] when a name has no number.
pub(super) fn enum_values(
    image: &ProgramImage,
    loads: &HashMap<u64, Vec<u64>>,
    prefix: &str,
) -> Result<Vec<(u32, String)>, PlayerScriptError> {
    let (data_start, data) = image
        .section(READ_ONLY_SECTION)
        .ok_or(PlayerScriptError::Program("no read-only data section"))?;
    let (code_start, code) = image
        .section(CODE_SECTION)
        .ok_or(PlayerScriptError::Program("no code section"))?;
    let reader = CodeReader { code_start, code };
    let mut first_loads: BTreeMap<String, u64> = BTreeMap::new();
    for (offset, name) in names_with_prefix(data, prefix.as_bytes()) {
        if let Some(load) = loads
            .get(&(data_start + offset as u64))
            .and_then(|at| at.iter().min())
        {
            let first = first_loads.entry(name).or_insert(*load);
            *first = (*first).min(*load);
        }
    }
    let mut values = Vec::new();
    let mut missing = Vec::new();
    for (name, load) in first_loads {
        match reader.value_after(load) {
            Some(value) => values.push((value, name)),
            None => missing.push(name),
        }
    }
    if !missing.is_empty() {
        return Err(PlayerScriptError::Enum(missing));
    }
    values.sort();
    Ok(values)
}

/// The C strings of `data` that start with `prefix`, with their offsets: the prefix and one
/// or more word characters, then the end of the string.
fn names_with_prefix(data: &[u8], prefix: &[u8]) -> Vec<(usize, String)> {
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let mut names = Vec::new();
    let mut from = 0;
    while let Some(found) = data[from..]
        .windows(prefix.len())
        .position(|window| window == prefix)
    {
        let start = from + found;
        let rest = &data[start + prefix.len()..];
        let word = rest.iter().take_while(|byte| is_word(**byte)).count();
        if word > 0 && rest.get(word) == Some(&NUL) {
            let end = start + prefix.len() + word;
            names.push((
                start,
                String::from_utf8_lossy(&data[start..end]).into_owned(),
            ));
        }
        from = start + 1;
    }
    names
}

/// The program's code.
struct CodeReader<'a> {
    code_start: u64,
    code: &'a [u8],
}

impl CodeReader<'_> {
    /// The instructions from `address` within `reach`: the `int3` fill is skipped, and the
    /// read ends at the fill after a return or a jump (the end of the function).
    fn instructions(&self, address: u64, reach: &Reach) -> Vec<Instruction> {
        let Some(bytes) = address
            .checked_sub(self.code_start)
            .and_then(|offset| usize::try_from(offset).ok())
            .and_then(|offset| self.code.get(offset..))
        else {
            return Vec::new();
        };
        let mut read: Vec<Instruction> = Vec::new();
        for instruction in Decoder::with_ip(CODE_BITNESS, bytes, address, DecoderOptions::NONE)
            .iter()
            .take_while(|instruction| instruction.next_ip() <= address + reach.bytes)
        {
            if instruction.mnemonic() == Mnemonic::Int3 {
                if read.last().is_some_and(ends_function) {
                    break;
                }
                continue;
            }
            read.push(instruction);
            if read.len() == reach.instructions {
                break;
            }
        }
        read
    }

    /// Whether `address` lies in the code.
    fn in_code(&self, address: u64) -> bool {
        (self.code_start..self.code_start + self.code.len() as u64).contains(&address)
    }

    /// The number the registration after the name load at `load` passes: the search from the
    /// first direct call after the load.
    fn value_after(&self, load: u64) -> Option<u32> {
        let target = self
            .instructions(load, &AFTER_LOAD)
            .iter()
            .find_map(direct_call)?;
        self.search(target, SEARCH_DEPTH, &mut BTreeSet::new())
    }

    /// The constant of the first getter whose address the function at `address` loads; else the
    /// first such constant of a function it calls, to `depth` calls down.
    fn search(&self, address: u64, depth: u32, seen: &mut BTreeSet<u64>) -> Option<u32> {
        if !seen.insert(address) {
            return None;
        }
        let instructions = self.instructions(address, &SEARCH);
        let loaded = instructions.iter().find_map(|instruction| {
            (instruction.mnemonic() == Mnemonic::Lea
                && instruction.op0_register().is_gpr64()
                && instruction.is_ip_rel_memory_operand())
            .then(|| instruction.ip_rel_memory_address())
            .filter(|target| self.in_code(*target))
            .and_then(|target| self.getter_value(target))
        });
        if loaded.is_some() || depth == 0 {
            return loaded;
        }
        instructions
            .iter()
            .filter_map(direct_call)
            .find_map(|target| self.search(target, depth - 1, seen))
    }

    /// The constant of the getter at `address`: `mov eax, <number>` or `xor eax, eax`, then
    /// `ret`.
    fn getter_value(&self, address: u64) -> Option<u32> {
        let [first, second] =
            <[Instruction; 2]>::try_from(self.instructions(address, &GETTER)).ok()?;
        if second.mnemonic() != Mnemonic::Ret {
            return None;
        }
        match first.code() {
            Code::Mov_r32_imm32 if first.op0_register() == iced_x86::Register::EAX => {
                Some(first.immediate32())
            }
            Code::Xor_r32_rm32 | Code::Xor_rm32_r32
                if first.op0_register() == iced_x86::Register::EAX
                    && first.op1_kind() == OpKind::Register
                    && first.op1_register() == iced_x86::Register::EAX =>
            {
                Some(0)
            }
            _ => None,
        }
    }
}

/// Whether `instruction` is a return or a jump: the last of a function when the fill follows.
fn ends_function(instruction: &Instruction) -> bool {
    matches!(
        instruction.flow_control(),
        FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch
    )
}

/// The target of `instruction` when it is a direct call.
fn direct_call(instruction: &Instruction) -> Option<u64> {
    (instruction.flow_control() == FlowControl::Call
        && instruction.op0_kind() == OpKind::NearBranch64)
        .then(|| instruction.near_branch64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_the_prefix_and_word_characters_to_the_end_of_its_string() {
        const DATA: &[u8] =
            b"\0eItemClass_Bow\0eItemClass_\0xeItemClass_Sword\0eItemClass_Two Hand\0";
        assert_eq!(
            names_with_prefix(DATA, b"eItemClass_"),
            vec![
                (1, "eItemClass_Bow".to_owned()),
                (29, "eItemClass_Sword".to_owned())
            ]
        );
    }
}
