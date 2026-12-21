// SPDX-License-Identifier: AGPL-3.0-or-later
//! The program's data the functions name ([`DataBytes`]): the bytes of each program address a
//! function names, as the loaded program holds them, for the server's machine to start from.
//!
//! For each address node: in the code section none (it is code); a function table of the
//! read-only data (a run of addresses of code) its whole run; anything else the widest value
//! one read takes (16 bytes). Every load and store at an address node also keeps the bytes it
//! reads or writes. The machine refuses a read of program bytes the table does not hold, so a
//! use past these bytes shows in its tests.

use std::collections::BTreeMap;

use nw_content::player_script::{DataBytes, Function, Node, Operation};

use super::program::{CODE_SECTION, READ_ONLY_SECTION};
use crate::slayer_recipes::ProgramImage;

/// The widest value one read takes (a vector register).
const WIDEST_READ: u64 = 16;
/// The bytes of one address in a function table.
const ENTRY_BYTES: u64 = 8;

/// The data the functions name, merged into runs that do not touch.
pub(super) fn program_data(image: &ProgramImage, functions: &[Function]) -> Vec<DataBytes> {
    let mut wanted: BTreeMap<u64, u64> = BTreeMap::new();
    let mut want = |start: u64, count: u64| {
        let end = start + count;
        let entry = wanted.entry(start).or_insert(end);
        *entry = (*entry).max(end);
    };
    for function in functions {
        for node in &function.nodes {
            if let Node::Address(address) = node
                && let Some(count) = bytes_named(image, *address)
            {
                want(*address, count);
            }
            if let Node::Load {
                base, offset, size, ..
            } = node
                && let Node::Address(address) = function.nodes[*base as usize]
            {
                want(address.wrapping_add_signed(*offset), u64::from(*size));
            }
        }
        for block in &function.blocks {
            for operation in &block.operations {
                if let Operation::Store {
                    base, offset, size, ..
                } = operation
                    && let Node::Address(address) = function.nodes[*base as usize]
                {
                    want(address.wrapping_add_signed(*offset), u64::from(*size));
                }
            }
        }
    }
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for (start, end) in wanted {
        match runs.last_mut() {
            Some((_, last_end)) if start <= *last_end => *last_end = (*last_end).max(end),
            _ => runs.push((start, end)),
        }
    }
    runs.into_iter()
        .filter_map(|(start, end)| {
            let bytes = image.loaded_bytes(start, usize::try_from(end - start).ok()?)?;
            Some(DataBytes {
                address: start,
                bytes,
            })
        })
        .collect()
}

/// The bytes an address node names: none for code, the run of a function table, else the
/// widest read.
fn bytes_named(image: &ProgramImage, address: u64) -> Option<u64> {
    match image.section_name(address)? {
        CODE_SECTION => None,
        READ_ONLY_SECTION => {
            let entries = (0..)
                .take_while(|number| {
                    image
                        .u64_at(address + number * ENTRY_BYTES)
                        .is_some_and(|entry| image.section_name(entry) == Some(CODE_SECTION))
                })
                .count() as u64;
            Some(if entries > 0 {
                entries * ENTRY_BYTES
            } else {
                WIDEST_READ
            })
        }
        _ => Some(WIDEST_READ),
    }
}
