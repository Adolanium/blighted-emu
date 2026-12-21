// SPDX-License-Identifier: AGPL-3.0-or-later
//! The program's data the functions name ([`DataBytes`]): the bytes of each program address a
//! function names, as the loaded program holds them, for the server's machine to start from.
//!
//! For each address node: in the code section none (it is code); a function table (a run of
//! addresses of code) its whole run; anything else the widest value one read takes (16 bytes). Every load and store at an address node also keeps the bytes it
//! reads or writes; a load with an index of one or two bytes (a lookup in a table, such as a CRC
//! table by a byte) keeps every entry the index can name. The machine refuses a read of program
//! bytes the table does not hold, so a use past these bytes shows in its tests.

use std::collections::BTreeMap;

use nw_content::player_script::{DataBytes, Function, Node, NodeId, Operation};

use super::program::{CODE_SECTION, ENTRY_BYTES, function_table};
use crate::slayer_recipes::ProgramImage;

/// The widest value one read takes (a vector register).
const WIDEST_READ: u64 = 16;
/// The widest index whose every entry a load keeps.
const WIDEST_KEPT_INDEX: u32 = 2;
/// The values of one byte.
const BYTE_VALUES: u64 = 256;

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
                base,
                offset,
                size,
                index,
                scale,
            } = node
                && let Node::Address(address) = function.nodes[*base as usize]
            {
                want(
                    address.wrapping_add_signed(*offset),
                    load_reach(function, *size, *index, *scale),
                );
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

/// The bytes a load of `size` bytes reaches from its address: with an index of a few bytes,
/// every entry the index can name.
fn load_reach(function: &Function, size: u32, index: Option<NodeId>, scale: Option<u8>) -> u64 {
    let last_entry = index.and_then(|index| match function.nodes[index as usize] {
        Node::Part {
            size: index_bytes, ..
        } if index_bytes <= WIDEST_KEPT_INDEX => Some(BYTE_VALUES.pow(index_bytes) - 1),
        _ => None,
    });
    last_entry.unwrap_or(0) * u64::from(scale.unwrap_or(1)) + u64::from(size)
}

/// The bytes an address node names: none for code, the run of a function table, else the
/// widest read.
fn bytes_named(image: &ProgramImage, address: u64) -> Option<u64> {
    match image.section_name(address)? {
        CODE_SECTION => None,
        _ => Some(match function_table(image, address).len() as u64 {
            0 => WIDEST_READ,
            entries => entries * ENTRY_BYTES,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: u64 = 0x1_47fe_7770;
    const ENTRY: u32 = 4;
    const CRC_TABLE_BYTES: u64 = 0x400;

    fn reads_by(index: Node) -> Function {
        Function {
            address: TABLE,
            nodes: vec![
                Node::Address(TABLE),
                Node::Arg(1),
                index,
                Node::Load {
                    base: 0,
                    offset: 0,
                    size: ENTRY,
                    index: Some(2),
                    scale: Some(4),
                },
            ],
            blocks: Vec::new(),
        }
    }

    #[test]
    fn a_byte_index_reaches_every_entry_of_its_table() {
        let function = reads_by(Node::Part {
            value: 1,
            offset: 0,
            size: 1,
        });
        assert_eq!(
            load_reach(&function, ENTRY, Some(2), Some(4)),
            CRC_TABLE_BYTES
        );
        let whole = reads_by(Node::Arg(1));
        assert_eq!(
            load_reach(&whole, ENTRY, Some(2), Some(4)),
            u64::from(ENTRY)
        );
        assert_eq!(load_reach(&whole, ENTRY, None, None), u64::from(ENTRY));
    }
}
