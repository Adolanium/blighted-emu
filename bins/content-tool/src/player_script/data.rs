// SPDX-License-Identifier: AGPL-3.0-or-later
//! The program's data ([`DataBytes`]): every byte of its data sections ([`DATA_SECTIONS`]) as
//! the loaded program holds them, for the server's machine to start from. The code reaches its
//! data through addresses it names and through pointers the data holds, so the table holds all
//! of it; the machine takes a piece only when the code first touches it.

use nw_content::player_script::DataBytes;

use super::PlayerScriptError;
use super::program::{DATA_SECTION, READ_ONLY_SECTION};
use crate::slayer_recipes::ProgramImage;

/// The program's sections of data: its read-only data, its data (with the zeros past its raw
/// bytes), and the read-only data the C runtime adds.
const DATA_SECTIONS: [&str; 3] = [READ_ONLY_SECTION, DATA_SECTION, RUNTIME_READ_ONLY_SECTION];
const RUNTIME_READ_ONLY_SECTION: &str = "_RDATA";

/// The bytes of each data section, by address.
pub(super) fn program_data(image: &ProgramImage) -> Result<Vec<DataBytes>, PlayerScriptError> {
    let mut data = DATA_SECTIONS
        .iter()
        .map(|name| {
            image
                .loaded_section(name)
                .map(|(address, bytes)| DataBytes { address, bytes })
                .ok_or(PlayerScriptError::Program("a data section is missing"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    data.sort_by_key(|run| run.address);
    Ok(data)
}
