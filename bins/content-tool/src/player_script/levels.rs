// SPDX-License-Identifier: AGPL-3.0-or-later
//! `level-scripts`: reads the compiled Slayer script modules of the levels out of the game
//! program, in the form of the player's script, so that the server's machine runs them.
//!
//! **Observed** (build 25810808): each script module has a static initializer that makes its
//! module object with [`MODULE_CONSTRUCTOR`] (the name's CRC-32, then the class table of the
//! module). Entry 1 of that table builds the template, which builds each member, and the
//! member's class table holds the functions of the state, the sequence or the event handler.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::Path;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use nw_content::Tables;
use nw_content::level_scripts::{CONTEXT_OWN_ENTRIES, CONTEXT_TABLE, LevelModule, LevelScripts};
use nw_content::player_script::{Node, PlayerScript};

use nw_formats::objectstream::lowercase_crc32;

use super::function::Translated;
use super::program::{self, Program, Unwind};
use super::values::Texts;
use super::{
    GAME_PROGRAM, OWNER_CONSTRUCTOR, PlayerScriptError, ProgramImage, RUNTIME_TABLE,
    STEP_CLASS_CODE, UnreadUse, code_range, finished_functions, loaders, outside_library,
    step_classes, step_tables, step_types, table_entries, table_loads, translate_all,
    unread_callees,
};

use crate::collision::PakIndex;
use crate::dungeon_scripts::{DungeonScriptsBuildError, PakSlices, placed_scripts, read_script};
use crate::object_scripts::object_script_names;

/// Makes a module object: (object, name literal) (`FUN_14607e4d0`).
const MODULE_CONSTRUCTOR: u64 = 0x1_4607_E4D0;
/// `call rel32` and its bytes.
const CALL_OPCODE: u8 = 0xE8;
const CALL_BYTES: usize = 5;

/// What [`build_level_scripts`] read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelScriptsReport {
    /// The functions that use a value the reader cannot give where it matters, which the table
    /// leaves out: the machine refuses a call to one.
    pub left_out: Vec<String>,
    /// The functions read.
    pub functions: usize,
    /// The names asked for that no module has.
    pub no_module: Vec<u32>,
}

/// The script names (CRC-32) of the level slices of every instance game mode of `tables`, and of
/// the objects they spawn.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a pak entry cannot be read.
pub fn level_script_names(
    index: &PakIndex,
    tables: &Tables,
) -> Result<BTreeSet<u32>, DungeonScriptsBuildError> {
    let mut names = BTreeSet::new();
    let mut slices = PakSlices::new(index);
    for placed in placed_scripts(index, tables, &mut Vec::new())? {
        let Some(level) = read_script(&mut slices, &placed.script, &mut Vec::new())? else {
            continue;
        };
        let scripts = level
            .entities
            .iter()
            .filter_map(|entity| entity.script.as_ref());
        names.extend(scripts.map(|script| lowercase_crc32(&script.name)));
        let objects = object_script_names(&mut slices, &level, &mut Vec::new())?;
        names.extend(objects.iter().map(|script| lowercase_crc32(script)));
    }
    Ok(names)
}

/// A module as its initializer makes it.
struct Module {
    made: LevelModule,
    /// Its class table.
    table: u64,
}

/// Reads the modules with the script names `names` (CRC-32) out of the game program of the
/// install at `game_dir`.
///
/// # Errors
///
/// Returns [`PlayerScriptError`] when the program cannot be read.
pub fn build_level_scripts(
    game_dir: &Path,
    names: &BTreeSet<u32>,
) -> Result<(LevelScripts, LevelScriptsReport), PlayerScriptError> {
    let path = game_dir.join(GAME_PROGRAM);
    let bytes = std::fs::read(&path).map_err(|source| PlayerScriptError::Io {
        path: path.clone(),
        source,
    })?;
    let image = ProgramImage::parse(bytes)?;
    let mut program = Program::new(&image)?;
    let unwind = program.unwind_owners()?;
    let code = code_range(&image)?;
    let loads = table_loads(&image)?;
    let modules: Vec<Module> = modules(&image, &unwind)?
        .into_iter()
        .filter(|module| names.contains(&module.made.name))
        .collect();
    let mut texts = Texts::default();
    let mut done = BTreeMap::new();
    let mut roots = BTreeSet::from([OWNER_CONSTRUCTOR]);
    roots.extend(STEP_CLASS_CODE);
    roots.extend(table_entries(&image, &code, &loads, RUNTIME_TABLE));
    roots.extend(
        CONTEXT_OWN_ENTRIES
            .iter()
            .filter_map(|entry| image.u64_at(CONTEXT_TABLE.wrapping_add_signed(*entry))),
    );
    roots.extend(loaders(&loads, &unwind, RUNTIME_TABLE)?);
    for module in &modules {
        roots.insert(module.made.initializer);
        roots.extend(table_entries(&image, &code, &loads, module.table));
    }
    let mut tables = BTreeSet::new();
    let mut classes = Vec::new();
    loop {
        let unread = unread_callees(&image, &done, &roots, outside_library);
        translate_all(
            &mut program,
            &mut texts,
            &unread,
            &unwind,
            &mut done,
            outside_library,
        )?;
        let named = named_tables(&image, &code, &loads, &done, &tables);
        if named.is_empty() {
            let steps = step_tables(&image, &code, &loads, &step_types(&done)?)?;
            let fresh: Vec<u64> = steps
                .values()
                .copied()
                .filter(|table| tables.insert(*table))
                .collect();
            if fresh.is_empty() {
                classes.extend(step_classes(&image, &code, (&loads, &unwind), &steps)?);
                roots.extend(classes.iter().map(|class| class.maker));
                let makers = unread_callees(&image, &done, &roots, outside_library);
                translate_all(
                    &mut program,
                    &mut texts,
                    &makers,
                    &unwind,
                    &mut done,
                    outside_library,
                )?;
                break;
            }
            for table in fresh {
                roots.extend(table_entries(&image, &code, &loads, table));
                roots.extend(loaders(&loads, &unwind, table)?);
            }
        }
        for table in named {
            tables.insert(table);
            roots.extend(table_entries(&image, &code, &loads, table));
        }
        roots.retain(|root| outside_library(*root));
    }
    let finished = finished_functions(done, &texts);
    let report = LevelScriptsReport {
        left_out: finished.unread.into_values().map(UnreadUse::text).collect(),
        functions: finished.functions.len(),
        no_module: names
            .iter()
            .copied()
            .filter(|name| modules.iter().all(|module| module.made.name != *name))
            .collect(),
    };
    let program = PlayerScript {
        texts: texts.into_list(),
        functions: finished.functions,
        step_classes: classes,
        ..PlayerScript::default()
    };
    let modules = modules.into_iter().map(|module| module.made).collect();
    Ok((LevelScripts { modules, program }, report))
}

/// The class tables of the read-only data that the functions `done` name and `known` lacks.
fn named_tables(
    image: &ProgramImage,
    code: &Range<u64>,
    loads: &HashMap<u64, Vec<u64>>,
    done: &BTreeMap<u64, Translated>,
    known: &BTreeSet<u64>,
) -> BTreeSet<u64> {
    done.values()
        .flat_map(|translated| translated.values.nodes())
        .filter_map(|node| match node {
            Node::Address(address) => Some(*address),
            _ => None,
        })
        .filter(|address| {
            !known.contains(address)
                && image.section_name(*address) == Some(program::READ_ONLY_SECTION)
                && !table_entries(image, code, loads, *address).is_empty()
        })
        .collect()
}

/// The script modules of the program: every function that calls the [`MODULE_CONSTRUCTOR`].
fn modules(image: &ProgramImage, unwind: &Unwind) -> Result<Vec<Module>, PlayerScriptError> {
    let (start, code) = image
        .section(program::CODE_SECTION)
        .ok_or(PlayerScriptError::Program("no code section"))?;
    let (begins, owners) = unwind;
    code.windows(CALL_BYTES)
        .enumerate()
        .filter(|(offset, bytes)| {
            bytes[0] == CALL_OPCODE && {
                let displacement =
                    i32::from_le_bytes(bytes[1..CALL_BYTES].try_into().expect("four bytes"));
                (start + (offset + CALL_BYTES) as u64).wrapping_add_signed(i64::from(displacement))
                    == MODULE_CONSTRUCTOR
            }
        })
        .map(|(offset, _)| {
            let call = start + offset as u64;
            let index = begins.partition_point(|begin| *begin <= call);
            let initializer = index
                .checked_sub(1)
                .map(|index| owners[&begins[index]])
                .ok_or(PlayerScriptError::Code {
                    at: call,
                    what: "no unwind entry before a module's initializer".to_owned(),
                })?;
            module_of(&super::until_return(image, initializer), initializer).ok_or(
                PlayerScriptError::Code {
                    at: initializer,
                    what: "a module's initializer does not read".to_owned(),
                },
            )
        })
        .collect()
}

/// The module that the code `code` of the initializer at `initializer` makes: the name is the
/// one constant it stores on its stack that is no zero, the object is the first argument of the
/// constructor call, and the class table is what it stores into the object after the call.
fn module_of(code: &[Instruction], initializer: u64) -> Option<Module> {
    let call = code.iter().position(|instruction| {
        instruction.mnemonic() == Mnemonic::Call
            && instruction.op0_kind() == OpKind::NearBranch64
            && instruction.near_branch_target() == MODULE_CONSTRUCTOR
    })?;
    let (before, after) = code.split_at(call);
    let lea = |instruction: &&Instruction| {
        instruction.mnemonic() == Mnemonic::Lea && instruction.is_ip_rel_memory_operand()
    };
    let name = before
        .iter()
        .filter(|instruction| {
            instruction.mnemonic() == Mnemonic::Mov
                && instruction.op0_kind() == OpKind::Memory
                && instruction.op1_kind() == OpKind::Immediate32
        })
        .map(Instruction::immediate32)
        .find(|value| *value != 0)?;
    let object = before
        .iter()
        .rev()
        .filter(lea)
        .find(|instruction| instruction.op0_register() == Register::RCX)?
        .ip_rel_memory_address();
    let table = after.iter().find(lea)?.ip_rel_memory_address();
    Some(Module {
        made: LevelModule {
            name,
            initializer,
            object,
        },
        table,
    })
}
