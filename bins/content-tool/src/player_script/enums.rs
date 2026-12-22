// SPDX-License-Identifier: AGPL-3.0-or-later
//! The item classes of the game's item rows, read out of the program: the client's reflection
//! gives its item class enum one small-letter name for each cell name (`2hhammer`, 108) in one
//! function, a chain of calls that each pass a name and its number.

use iced_x86::{Code, Decoder, DecoderOptions, FlowControl, Mnemonic, Register};
use nw_content::player_script::ItemClass;

use crate::slayer_recipes::ProgramImage;

use super::PlayerScriptError;
use super::program::{CODE_SECTION, READ_ONLY_SECTION};

/// The function that names the values of the item class enum.
const ITEM_CLASS_NAMES: u64 = 0x1_45CB_58A0;
/// The function that gives an enum value (the number) one name: (enum, name, number, 0).
const NAME_VALUE: u64 = 0x1_45B5_C0D0;
/// The program's code is 64-bit.
const CODE_BITNESS: u32 = 64;
/// The end of a C string.
const NUL: u8 = 0;

/// The item classes by number, with the names of the item rows' cells in small letters. A
/// class with two names is there two times.
///
/// # Errors
///
/// Returns [`PlayerScriptError`] when the program has no such function or a call in it has no
/// name or number.
pub(super) fn item_classes(image: &ProgramImage) -> Result<Vec<ItemClass>, PlayerScriptError> {
    let (data_start, data) = image
        .section(READ_ONLY_SECTION)
        .ok_or(PlayerScriptError::Program("no read-only data section"))?;
    let (code_start, code) = image
        .section(CODE_SECTION)
        .ok_or(PlayerScriptError::Program("no code section"))?;
    let bytes = usize::try_from(ITEM_CLASS_NAMES - code_start)
        .ok()
        .and_then(|offset| code.get(offset..))
        .ok_or(PlayerScriptError::Program("no item class names"))?;
    let name_at = |address: u64| {
        let start = usize::try_from(address.checked_sub(data_start)?).ok()?;
        let name = data.get(start..)?.split(|byte| *byte == NUL).next()?;
        std::str::from_utf8(name).ok().map(str::to_owned)
    };
    let mut classes = Vec::new();
    let (mut name, mut number) = (None, None);
    for instruction in Decoder::with_ip(CODE_BITNESS, bytes, ITEM_CLASS_NAMES, DecoderOptions::NONE)
        .iter()
        .take_while(|instruction| instruction.flow_control() != FlowControl::Return)
    {
        if instruction.mnemonic() == Mnemonic::Lea && instruction.op0_register() == Register::RDX {
            name = name_at(instruction.ip_rel_memory_address());
        } else if instruction.code() == Code::Mov_r32_imm32
            && instruction.op0_register() == Register::R8D
        {
            number = Some(instruction.immediate32());
        } else if instruction.mnemonic() == Mnemonic::Xor
            && instruction.op0_register() == Register::R8D
        {
            number = Some(0);
        } else if instruction.flow_control() == FlowControl::Call
            && instruction.near_branch64() == NAME_VALUE
        {
            let (Some(name), Some(number)) = (name.take(), number.take()) else {
                return Err(PlayerScriptError::Code {
                    at: instruction.ip(),
                    what: "an item class has no name or number".to_owned(),
                });
            };
            classes.push(ItemClass { number, name });
        }
    }
    classes.sort_by(|one, other| (one.number, &one.name).cmp(&(other.number, &other.name)));
    Ok(classes)
}
