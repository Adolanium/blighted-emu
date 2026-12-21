// SPDX-License-Identifier: AGPL-3.0-or-later
//! `player-script`: reads the player Slayer script's compiled functions out of the game program
//! `Bin64/NewWorld.exe` of the install, as programs the server runs
//! (`combat/player-script.bin`, read by [`nw_content::player_script::PlayerScript`]).
//!
//! **Observed** (build 25810808; findings 2026-12-03 cage engine, sections 3 and 7):
//! - The functions the runtime calls on the script object are read from the script
//!   constructor alone ([`roots`]): of each member it builds, entries 2 to 5 of a state's
//!   function table (its body, its condition and its two answers about other states), entry 2
//!   of a sequence's or another member's table (its play function), and the function entry 1
//!   of a plain member object's table runs (a sequence step names such an object).
//! - Then every function of the compiled script area ([`SCRIPT_AREA`]) that those call or jump
//!   to, to the end. A call out of the area stays a call of that address: the server has each
//!   one as a built-in.
//! - A function ends at the next function of the program's unwind table or the next known
//!   function; a chained unwind entry is a part of the function its chain ends in.
//!
//! The run fails while a function uses a value the reader cannot give where it matters: in a
//! branch, an address or a callee, also through a direct call ([`needs`]).

mod data;
mod function;
mod listing;
mod needs;
mod program;
mod values;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use nw_content::layout::write_atomic;
use nw_content::player_script::{Function, Node, PlayerScript};

use crate::slayer_recipes::{
    GAME_PROGRAM, MemberKind, ProgramImage, SCRIPT_CONSTRUCTOR, SlayerRecipesError, member_code,
    placed_objects, script_constructor,
};
use program::Program;
use values::Texts;

/// The compiled script code: the state bodies, the step conditions and their helpers.
const SCRIPT_AREA: Range<u64> = 0x1_4180_0000..0x1_4260_0000;
/// The entries of a member's function table the runtime calls, by the member's kind: a
/// sequence's and another member's entry 2, a state's entries 2 to 5.
const SEQUENCE_ENTRIES: Range<u64> = 2..3;
const STATE_ENTRIES: Range<u64> = 2..6;
/// The entry of a plain member object's table that runs its function.
const OBJECT_CALL_ENTRY: u64 = 1;
/// Bytes of a function table entry.
const TABLE_ENTRY_BYTES: u64 = 8;
/// Functions closer than this are read in one run of the decoder.
const BLOCK_GAP: u64 = 0x10_0000;

/// Why the table cannot be read.
#[derive(Debug, thiserror::Error)]
pub enum PlayerScriptError {
    /// A file cannot be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The program is no PE file.
    #[error(transparent)]
    Image(#[from] SlayerRecipesError),
    /// A part of the program the reader needs is missing or bad.
    #[error("game program: {0}")]
    Program(&'static str),
    /// The code at an address does not read.
    #[error("code at {at:#x}: {what}")]
    Code {
        /// The instruction.
        at: u64,
        /// Why.
        what: String,
    },
    /// Functions use values the reader cannot give.
    #[error("{} functions with an unread use:\n{}", .0.len(), .0.join("\n"))]
    Unread(Vec<String>),
    /// The table cannot be written.
    #[error(transparent)]
    Table(#[from] nw_content::player_script::PlayerScriptError),
}

/// What [`build_player_script`] read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerScriptReport {
    /// The functions the runtime calls on the script object.
    pub roots: usize,
    /// The functions read.
    pub functions: usize,
    /// The functions they call that are not read (the server's built-ins).
    pub built_ins: usize,
    /// The bytes of the program's data the table holds.
    pub data_bytes: usize,
}

/// Reads the table out of the game program of the install at `game_dir`.
///
/// # Errors
///
/// Returns [`PlayerScriptError`] when the program cannot be read, or a function uses a value
/// the reader cannot give.
pub fn build_player_script(
    game_dir: &Path,
) -> Result<(PlayerScript, PlayerScriptReport), PlayerScriptError> {
    let path = game_dir.join(GAME_PROGRAM);
    let bytes = std::fs::read(&path).map_err(|source| PlayerScriptError::Io {
        path: path.clone(),
        source,
    })?;
    let image = ProgramImage::parse(bytes)?;
    let mut program = Program::new(&image)?;
    let roots = roots(&image)?;
    let mut texts = Texts::default();
    let mut unread = Vec::new();
    let mut calls = BTreeSet::new();
    let mut functions = Vec::new();
    for (address, translated) in translate_all(&mut program, &mut texts, &roots)? {
        if let Some(first) = &translated.first_unread {
            unread.push(format!("{address:#x} {first}"));
        }
        calls.extend(translated.calls.iter().copied());
        let (nodes, blocks) = translated.values.compact(translated.blocks);
        functions.push(Function {
            address,
            nodes,
            blocks,
        });
    }
    for (address, needed) in needs::needed_unread(&functions) {
        if unread
            .iter()
            .any(|line| line.starts_with(&format!("{address:#x} ")))
        {
            continue;
        }
        let needed: Vec<&str> = needed.iter().map(|text| texts.text(*text)).collect();
        unread.push(format!(
            "{address:#x} unread values reach a branch, an address or a callee: {needed:?}"
        ));
    }
    for address in folded_addresses_named(&functions, program.folded()) {
        unread.push(format!(
            "{address:#x} a static constant that a translated function names"
        ));
    }
    if !unread.is_empty() {
        return Err(PlayerScriptError::Unread(unread));
    }
    let data = data::program_data(&image, &functions);
    let report = PlayerScriptReport {
        data_bytes: data.iter().map(|run| run.bytes.len()).sum(),
        roots: roots.len(),
        functions: functions.len(),
        built_ins: calls
            .iter()
            .filter(|call| {
                functions
                    .binary_search_by_key(*call, |function| function.address)
                    .is_err()
            })
            .count(),
    };
    Ok((
        PlayerScript {
            texts: texts.into_list(),
            data,
            functions,
        },
        report,
    ))
}

/// Writes the listing of `table` ([`listing::listing`]: every value in full) at `path`.
///
/// # Errors
///
/// Returns [`PlayerScriptError::Io`] when the file cannot be written.
pub fn write_listing(table: &PlayerScript, path: &Path) -> Result<(), PlayerScriptError> {
    write_atomic(path, listing::listing(table).as_bytes()).map_err(|source| PlayerScriptError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// The static constants whose address a function names.
fn folded_addresses_named(functions: &[Function], folded: &BTreeMap<u64, u32>) -> Vec<u64> {
    let named: BTreeSet<u64> = functions
        .iter()
        .flat_map(|function| &function.nodes)
        .filter_map(|node| match node {
            Node::Address(address) => Some(*address),
            _ => None,
        })
        .collect();
    named
        .into_iter()
        .filter(|address| {
            folded
                .range(..=*address)
                .next_back()
                .is_some_and(|(start, size)| *address < start + u64::from(*size))
        })
        .collect()
}

/// The instructions from `start` to the first return or jump, with it.
fn until_return(image: &ProgramImage, start: u64) -> Vec<Instruction> {
    let mut ended = false;
    image.code(start, |instruction, _| {
        let go_on = !ended;
        ended |= matches!(instruction.mnemonic(), Mnemonic::Ret | Mnemonic::Jmp);
        go_on
    })
}

/// The function table a plain object's constructor stores into its object: the last `lea
/// reg, [rip + table]` right before `mov qword ptr [rcx], rax`.
fn object_table(code: &[Instruction]) -> Option<u64> {
    code.windows(2)
        .filter(|pair| {
            let [lea, store] = pair else { return false };
            lea.mnemonic() == Mnemonic::Lea
                && lea.is_ip_rel_memory_operand()
                && store.mnemonic() == Mnemonic::Mov
                && store.op0_kind() == OpKind::Memory
                && store.memory_base() == Register::RCX
                && store.memory_index() == Register::None
                && store.memory_displacement64() == 0
                && store.op1_kind() == OpKind::Register
                && store.op1_register() == Register::RAX
        })
        .map(|pair| pair[0].ip_rel_memory_address())
        .next_back()
}

/// The script constructor (the server builds the script object with it, as the client does), and
/// the functions the runtime calls on the script object.
fn roots(image: &ProgramImage) -> Result<BTreeSet<u64>, PlayerScriptError> {
    let mut constructors: BTreeMap<u64, u64> = BTreeMap::new();
    for placed in placed_objects(&script_constructor(image)) {
        constructors
            .entry(placed.offset)
            .or_insert(placed.constructor);
    }
    let entry = |table: u64, number: u64| {
        image
            .u64_at(table + number * TABLE_ENTRY_BYTES)
            .ok_or(PlayerScriptError::Program(
                "a member table outside the program",
            ))
    };
    let mut functions = BTreeSet::new();
    let mut plain = BTreeSet::new();
    let constructors: BTreeSet<u64> = constructors.into_values().collect();
    for constructor in constructors {
        let Some(member) = member_code(&until_return(image, constructor)) else {
            plain.insert(constructor);
            continue;
        };
        let entries = match member.kind {
            MemberKind::State => STATE_ENTRIES,
            MemberKind::Sequence | MemberKind::Other => SEQUENCE_ENTRIES,
        };
        for number in entries {
            functions.insert(entry(member.table, number)?);
        }
    }
    for constructor in plain {
        let table =
            object_table(&until_return(image, constructor)).ok_or(PlayerScriptError::Code {
                at: constructor,
                what: "an object constructor sets no table".to_owned(),
            })?;
        let wrapper = entry(table, OBJECT_CALL_ENTRY)?;
        let jump = until_return(image, wrapper)
            .iter()
            .filter(|instruction| {
                instruction.mnemonic() == Mnemonic::Jmp
                    && instruction.op0_kind() == OpKind::NearBranch64
            })
            .map(Instruction::near_branch_target)
            .next_back();
        functions.insert(jump.unwrap_or(wrapper));
    }
    functions.insert(SCRIPT_CONSTRUCTOR.start);
    Ok(functions)
}

/// {function: end}: the next begin of another function's unwind entry or of a known function
/// (a function with no stack frame has no unwind entry).
fn function_ends(
    functions: &BTreeSet<u64>,
    known: &BTreeSet<u64>,
    (begins, owners): &(Vec<u64>, HashMap<u64, u64>),
) -> Result<BTreeMap<u64, u64>, PlayerScriptError> {
    functions
        .iter()
        .map(|function| {
            let mut index = begins.partition_point(|begin| begin <= function);
            while begins
                .get(index)
                .is_some_and(|begin| owners[begin] == *function)
            {
                index += 1;
            }
            let unwind = *begins.get(index).ok_or(PlayerScriptError::Code {
                at: *function,
                what: "no unwind entry after the function".to_owned(),
            })?;
            let next = known.range(function + 1..).next().copied();
            Ok((*function, next.map_or(unwind, |next| next.min(unwind))))
        })
        .collect()
}

/// {function: its instructions to its end}, one run of the decoder per group of near
/// functions; an instruction belongs to the last function that starts at or before it.
fn decode_ranges(
    image: &ProgramImage,
    ends: &BTreeMap<u64, u64>,
) -> HashMap<u64, Vec<Instruction>> {
    let mut code: HashMap<u64, Vec<Instruction>> = ends
        .keys()
        .map(|function| (*function, Vec::new()))
        .collect();
    let mut groups: Vec<Vec<u64>> = Vec::new();
    for function in ends.keys() {
        match groups.last_mut() {
            Some(group)
                if i128::from(*function) - i128::from(ends[group.last().expect("a function")])
                    < i128::from(BLOCK_GAP) =>
            {
                group.push(*function);
            }
            _ => groups.push(vec![*function]),
        }
    }
    for group in groups {
        let stop = ends[group.last().expect("a function")];
        let mut next = 0;
        let mut current = None;
        for instruction in image.code(group[0], |instruction, _| instruction.ip() < stop) {
            while next < group.len() && instruction.ip() >= group[next] {
                current = Some(group[next]);
                next += 1;
            }
            if let Some(function) = current
                && instruction.ip() < ends[&function]
            {
                code.get_mut(&function)
                    .expect("a function")
                    .push(instruction);
            }
        }
    }
    code
}

/// {address: function as read} of `functions` and every function of [`SCRIPT_AREA`] they reach.
fn translate_all(
    program: &mut Program<'_>,
    texts: &mut Texts,
    functions: &BTreeSet<u64>,
) -> Result<BTreeMap<u64, function::Translated>, PlayerScriptError> {
    let unwind = program.unwind_owners()?;
    let mut done: BTreeMap<u64, function::Translated> = BTreeMap::new();
    let mut todo = functions.clone();
    while !todo.is_empty() {
        let known: BTreeSet<u64> = done.keys().chain(&todo).copied().collect();
        let ends = function_ends(&todo, &known, &unwind)?;
        let code = decode_ranges(program.image(), &ends);
        for address in &todo {
            let translated = function::translate(*address, &code[address], program, texts)?;
            done.insert(*address, translated);
        }
        todo = todo
            .iter()
            .flat_map(|address| done[address].calls.iter().copied())
            .filter(|callee| SCRIPT_AREA.contains(callee) && !done.contains_key(callee))
            .collect();
    }
    Ok(done)
}

#[cfg(all(test, feature = "local-data"))]
mod tests {
    use super::*;

    /// The condition of sequence 462's buffered transition to the charge (findings
    /// `2026-12-20-player-slayer-script.md` section 8).
    const LIGHT_TO_CHARGE_CONDITION: u64 = 0x1_41e5_70e0;
    /// State 9's condition body (findings section 2).
    const STATE_9_CONDITION: u64 = 0x1_423e_9530;

    #[test]
    fn the_install_s_script_reads_with_no_unread_value() {
        let (table, report) = build_player_script(&nw_formats::local_data::game_dir()).unwrap();
        assert_eq!(report.functions, table.functions.len());
        assert!(report.roots > 0 && report.roots < report.functions);
        for address in [LIGHT_TO_CHARGE_CONDITION, STATE_9_CONDITION] {
            assert!(
                !table.function(address).unwrap().blocks.is_empty(),
                "{address:#x}"
            );
        }
        assert!(
            table
                .functions
                .is_sorted_by_key(|function| function.address)
        );
        assert!(report.data_bytes > 0);
        for pair in table.data.windows(2) {
            assert!(pair[0].address + pair[0].bytes.len() as u64 <= pair[1].address);
        }
    }
}
