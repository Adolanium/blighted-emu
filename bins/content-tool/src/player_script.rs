// SPDX-License-Identifier: AGPL-3.0-or-later
//! `player-script`: reads the player Slayer script's compiled functions out of the game program
//! `Bin64/NewWorld.exe` of the install, as programs the server runs
//! (`combat/player-script.bin`, read by [`nw_content::player_script::PlayerScript`]).
//!
//! **Observed** (build 25810808; findings 2026-12-03 cage engine, sections 3 and 7):
//! - The functions the runtime calls on the script object are read from the script
//!   constructor alone ([`roots`]): of each member it builds, every entry of its function
//!   table after its set-up ([`MEMBER_SET_UP_ENTRY`]), so that none can be missed: a state's 2
//!   (its body: `FUN_14608c230`, `FUN_14608d970`), 3 to 5 (its condition and its two answers
//!   about other states), 6 (`FUN_14608d970`, when a sequence takes over within a frame) and 7
//!   (no call of it in the runtime's code; one empty function for every state), and a
//!   sequence's or another member's 2 (its play function, `FUN_14608c600` and others). Entry 0
//!   is the destructor, which the server never runs. The function entry 1
//!   of a plain member object's table runs (a sequence step names such an object). Entry 1 of
//!   a state's, a sequence's or another member's table is its set-up: the member's register
//!   call puts it on a list, and the template's set-up runs entry 1 of each member of the lists.
//!   Another member's constructor puts a registrar of its own on a list itself
//!   ([`SET_UP_LISTS`]); entry 1 of the registrar's table is a set-up too.
//! - The classes that build the script object ([`TEMPLATE_CLASS_TABLES`]: the script module
//!   with its builder, the script object, its base class) and the Slayer runtime
//!   ([`runtime_roots`]: the script instance's class and each step class the sequences make):
//!   of each class, its table's entries and its constructors.
//! - Then every function of the read areas ([`READ_AREAS`]: the script's, the runtime's and the
//!   step classes' code) that those call or jump to, to the end. A call out of the areas stays a
//!   call of that address: the server has each one as a built-in.
//! - The server builds the script object with the client's own code: every function the build
//!   reaches ([`build_roots`]) is read wherever it lies, except the library the machine runs
//!   itself ([`Library`]) and the engine's functions the server's host answers
//!   ([`host_answers`]).
//! - A function ends at the next function of the program's unwind table or the next known
//!   function; a chained unwind entry is a part of the function its chain ends in.
//! - The item classes the script's weapon tests name by bit number ([`enums`]): the server
//!   gives an item the class set of its definition with these numbers.
//! - The slot data of the player's paperdoll, from the game paks ([`paperdoll_slots`]): the
//!   server's paperdoll holds it where the client's paperdoll holds its slot database.
//!
//! The run fails while a function the script's own roots reach uses a value the reader cannot
//! give where it matters: in a branch, an address or a callee, also through a direct call
//! ([`needs`]). A function only the build reaches that does so is left out of the table
//! ([`PlayerScriptReport::left_out`]): the machine refuses a call to it.
//!
//! Then the server's machine runs the script through ([`host_calls`]): a table with a call the
//! server does not answer is not written.

mod animations;
mod data;
mod enums;
mod function;
pub mod levels;
mod listing;
mod needs;
mod paperdoll_slots;
mod program;
mod values;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use nw_content::gameplay_config::KeyStack;
use nw_content::layout::write_atomic;
use nw_content::player_script::{Function, Node, NodeId, Operation, PlayerScript, StepClass};
use nw_sim_core::slayer_script::components::ComponentTables;
use nw_sim_core::slayer_script::runner::RunnerTemplate;
use nw_sim_core::slayer_script::runner::calls::{CallsError, ScriptRun, run_through};
use nw_sim_core::slayer_script::steps::is_host_step;
use nw_sim_core::slayer_script::{HOST_FUNCTIONS, HOST_RUNS, Library, MachineError};

use crate::slayer_recipes::{
    GAME_PROGRAM, ProgramImage, SlayerRecipesError, member_code, placed_objects, script_constructor,
};
use crate::source::GameSource;
use program::{Program, Unwind};
use values::Texts;

/// The compiled script code: the state bodies, the step conditions and their helpers.
const SCRIPT_AREA: Range<u64> = 0x1_4180_0000..0x1_4260_0000;
/// The Slayer runtime: the script instance's function table (ctx slot 0x580 gives the instance;
/// findings 2026-12-20 section 3.1). The code of its methods, constructors and helpers lies in
/// [`RUNTIME_AREA`]; the code of the step classes' methods in [`STEP_AREA`].
const RUNTIME_TABLE: u64 = 0x1_484B_B6D8;
/// The tables of the classes that build the script template, so that the machine builds it with
/// the client's own code: the script module's (its static initializer `FUN_1400b0b20` stores
/// it; entry 1 is the builder, which allocates the template and runs its constructor and its
/// entry 1), the template's own (the constructor stores it first) and its base class's
/// (`SlayerScriptTemplate`; the base constructor `FUN_14029ad80` stores it).
const MODULE_TABLE: u64 = 0x1_4805_0CD0;
const TEMPLATE_TABLE: u64 = 0x1_4805_2118;
const TEMPLATE_BASE_TABLE: u64 = 0x1_47EF_9768;
const TEMPLATE_CLASS_TABLES: [u64; 3] = [MODULE_TABLE, TEMPLATE_TABLE, TEMPLATE_BASE_TABLE];
/// The entry of the module's table that builds the template (`FUN_14180ebb0`), and the entries
/// of the template's table its set-up runs: entry 1 (`FUN_146088b20`, the builder's last call)
/// and the entries 2 to 6 it calls.
const BUILDER_ENTRY: u64 = 1;
const TEMPLATE_SET_UP_ENTRIES: Range<u64> = 1..7;
/// The entry of the template's table that makes the script's data object (`FUN_141819290`),
/// which the instance's set-up calls (`FUN_146089100`, at `0x1460892e0`).
const DATA_MAKER_ENTRY: u64 = 7;
/// The entry of the module's table that makes a script instance of the template
/// (`FUN_14180ecd0`; its last call `FUN_1460858a0` allocates the instance and runs its
/// constructor and set-up).
const INSTANCE_ENTRY: u64 = 6;
/// The constructor of an instance's owner (`FUN_146126dd0`), which the Slayer system's script
/// request (`FUN_146129de0`) runs before it asks the module for the instance.
const OWNER_CONSTRUCTOR: u64 = 0x1_4612_6DD0;
/// The class table of the script ctx, the third argument of every script function: the ctx
/// constructor (`FUN_144889e30`) stores it at the ctx's offset 0 (findings 2026-12-20 section
/// 3), and the script's functions call its entries through it. Its entries and its loaders are
/// build roots, so that the machine runs the ctx's functions as client code.
const CTX_TABLE: u64 = 0x1_4839_0380;
/// The function table of the ALC's interface at its offset 0x98 (the ALC constructor
/// `FUN_14482b130` stores it), which the ctx's functions reach through the ctx's ALC (its offset
/// 0x58), and the entries of it they call that read the ALC: the script instance's owner
/// (0x190), the input record (0x70), the object at the ALC's offset 0xcd0 (0x50), the component
/// cache (0x8f0), the input history (0x410), the number of an input's name (0x828), the
/// character resize (0x5c0), the kept velocity at the interface's `+0x14f8` (0x640,
/// `FUN_144843d30`: the body's velocity, with a limit, and a direction at `+0x1508`), its clear
/// (0x670, `FUN_144836fa0`), the stop (0x348, `FUN_144836ff0`: the clear, then the body's
/// moves, `FUN_142a24260`), whether a server state with a new reset count came (0x798,
/// `FUN_14483fd30`), the added move (0x328, `0x144834870`), the collision
/// ignore counts (0x320, `FUN_14484a120`; the server answers the count of one kind it calls,
/// 0x310), whether the transition steps are barred and its setter (0x538, 0x540), and 0x1d8,
/// 0x210, 0x3f8 and 0x400. The entries of the body motion: the asked velocity (0x330 to 0x340), the
/// turn (0x350), the record's view rotation, move speed and flag (0x370, 0x3c8, 0x3d0), the
/// body's world transform and place (0x448, 0x450), the gravity (0x5a0 to 0x5b0, 0x5d0), the clip root's scale, share and
/// layer (0x5f8 to 0x638), the kept velocity and its brake (0x650 to 0x668) and the end of the
/// aim of a grapple (0x680, `FUN_144839ae0`: it clears it and turns the body upright). They are build
/// roots, so that the machine runs them as client code on the ALC the server builds.
const ALC_INTERFACE_TABLE: u64 = 0x1_4838_7B70;
const ALC_INTERFACE_ENTRIES: [u64; 49] = [
    0x538, 0x540, 0x50, 0x70, 0x90, 0x190, 0x1D8, 0x210, 0x320, 0x328, 0x330, 0x338, 0x340, 0x348,
    0x350, 0x370, 0x3C8, 0x3D0, 0x3F8, 0x400, 0x410, 0x448, 0x450, 0x5A0, 0x5A8, 0x5B0, 0x5C0,
    0x5D0, 0x5F8, 0x600, 0x608, 0x610, 0x618, 0x620, 0x628, 0x630, 0x638, 0x640, 0x650, 0x658,
    0x660, 0x668, 0x670, 0x680, 0x6F0, 0x798, 0x828, 0x8A0, 0x8F0,
];
/// The function table of the ALC's input history (the object the ALC's entry 0x410 gives; its
/// constructor `FUN_1464d19a0` stores the table), and the entries of it the ctx's functions
/// call: the number of an input's name CRC (0x20, through the ALC's entry 0x828), whether an
/// input was pressed in the last records (0x30), the records an input has been held for (0x60),
/// the records since an input was pressed (0x70), whether an input is pressed in the record
/// (0xb0, `FUN_146502980`), the test of an input that is let go or was in one of the records
/// back (0x38, `FUN_146502b30`), the clear of an input's rings (0x98,
/// `FUN_1464f2020`), the setter that holds an input back until it is
/// let go (0xa8), and the record index those take (0x108). They
/// are build roots, so that the machine runs them as client code on the history the server
/// keeps.
const INPUT_HISTORY_TABLE: u64 = 0x1_4850_D240;
const INPUT_HISTORY_ENTRIES: [u64; 9] = [0x20, 0x30, 0x38, 0x60, 0x70, 0x98, 0xA8, 0xB0, 0x108];
/// The tables of the parts of the script's data (`PlayerState`, which the template's entry
/// [`DATA_MAKER_ENTRY`] makes; findings 2026-12-20 section 7) that the script's functions call:
/// the bit sets of the tags at its `+0xa8` and of the sequence markers at its `+0xc8`, the list
/// of the inputs that wait for a release at its `+0xf8` (the ctx's entry `0x790` walks it), and the
/// part at its `+0x100` (its entry 0x48, `FUN_142399cb0`, keeps 16 bytes at the part's
/// `+0xd0`), the part the move to an interaction uses (the ctx's entry `0x1280`,
/// `FUN_14489bc00`), and the members that give one field each (`0x14214f870`, `0x1421742b0`).
/// Their entries are build roots.
const DATA_PART_TABLES: [u64; 6] = [
    0x1_4805_9B08,
    0x1_4805_9B88,
    0x1_4805_9BE0,
    0x1_4805_9C18,
    0x1_4805_9C88,
    0x1_4805_9DD0,
];
/// The function table of the ALC's body state (the actor state the ALC's entry 0x50 gives; its
/// constructor `FUN_142a1e9c0` stores the table), and the entries of it the ctx's functions
/// call: the state's number (0x8), the place (0x20), the move velocity at the state's `+0x480`
/// (0x30, which the ALC's kept velocity takes), the moved velocity (0x38), the velocity (0xa8), the water depth
/// (0xb8), the ground distance (0xc0), the ground normal (0xc8), whether the ground is a
/// character (0xd8), on the ground (0xe0), three bits of the extra network data (0x1c8, 0x1d8, 0x1e8),
/// the state's time (0x240), the rotation and its turn
/// (0x28, 0x48) and its setter (0x40), the added move (0x68), the added and the asked velocity
/// (0x70, 0x98, 0xa0), the clear of the last velocity (0xb0, `0x142a24240`), and the setters of three bits of the extra network data the ALC's
/// character resize calls (0x1d0, 0x1e0, 0x1f0). They are build roots, so that the machine runs
/// them as client code on the body state the server fills.
const BODY_STATE_TABLE: u64 = 0x1_480F_F208;
const BODY_STATE_ENTRIES: [u64; 26] = [
    0x18, 0x8, 0x20, 0x28, 0x30, 0x38, 0x40, 0x48, 0x68, 0x70, 0x98, 0xA0, 0xA8, 0xB0, 0xB8, 0xC0,
    0xC8, 0xD8, 0xE0, 0x1C8, 0x1D0, 0x1D8, 0x1E0, 0x1E8, 0x1F0, 0x240,
];
/// The function table of the paperdoll component (its constructor `FUN_14670b4f0` stores it),
/// and the entries of it the ctx's weapon tests call: the slot of a slot alias (0x118,
/// `FUN_14682f420`), whether a slot is active (0x140, `FUN_14684ed80`), the scale of the body's
/// moves (0x1b8, `0x1467f7f30`; 0x1c0, `0x146765f80`, sets it by the equip load and 0x1c8,
/// `0x1467d5da0`, sets it back to 1), the setter that bars loadout swaps (0x1e0, `0x146927eb0`)
/// and whether a slot is sheathed (0x220, `FUN_14684eb40`, which asks the interface). Its entries 0x130,
/// the item in a slot, and 0x200 to 0x218, the use tests of that item, the server answers.
const PAPERDOLL_TABLE: u64 = 0x1_4853_A220;
const PAPERDOLL_ENTRIES: [u64; 7] = [0x118, 0x140, 0x1B8, 0x1C0, 0x1C8, 0x1E0, 0x220];
/// The function table of the paperdoll's interface at its offset 0x98 (the constructor stores
/// it), and the entries of it the ctx calls: the item of an alias's slot (0x48,
/// `FUN_146800250`), the slot an alias holds now (0x78, `FUN_1467eb620`, from the active map),
/// the equip load category (0xf8, `FUN_1467f7d90`, the ctx's entry 0x1090) and the loaded
/// ammo of a slot's weapon (0x338, `0x146801950`). Its entries 0xa0, whether a slot is
/// sheathed, and 0x328, the slot of a gathering tool, the server answers.
const PAPERDOLL_INTERFACE_TABLE: u64 = 0x1_4853_A6D8;
const PAPERDOLL_INTERFACE_ENTRIES: [u64; 4] = [0x48, 0x78, 0xF8, 0x338];
/// The function table of the game transform component's transform interface at its offset 0x98
/// (the constructor `FUN_14161c520` stores it), and the entry of it the ALC's local velocity
/// `FUN_14483d440` calls: the address of the world transform (0x48, `FUN_140ca34a0`).
const TRANSFORM_INTERFACE_TABLE: u64 = 0x1_4803_53A8;
const TRANSFORM_INTERFACE_ENTRIES: [u64; 1] = [0x48];
/// The function table of the builder's client facet's structure interface at its offset 0x58
/// (the facet's constructor `FUN_1447c5d20` stores it), and the entry of it the ctx's entry
/// 0x13c8 (`FUN_14489a040`) calls: whether the placed structure is in a valid place (0x70,
/// `FUN_1447cc2e0`).
const BUILDER_STRUCTURE_TABLE: u64 = 0x1_4837_D0A8;
const BUILDER_STRUCTURE_ENTRIES: [u64; 1] = [0x70];
/// The client's objects the server builds, each as (its function table, the entries of it the
/// script's code calls): build roots, so that the machine runs them as client code on the
/// objects the server fills.
const OBJECT_ENTRIES: [(u64, &[u64]); 7] = [
    (ALC_INTERFACE_TABLE, &ALC_INTERFACE_ENTRIES),
    (INPUT_HISTORY_TABLE, &INPUT_HISTORY_ENTRIES),
    (BODY_STATE_TABLE, &BODY_STATE_ENTRIES),
    (PAPERDOLL_TABLE, &PAPERDOLL_ENTRIES),
    (PAPERDOLL_INTERFACE_TABLE, &PAPERDOLL_INTERFACE_ENTRIES),
    (TRANSFORM_INTERFACE_TABLE, &TRANSFORM_INTERFACE_ENTRIES),
    (BUILDER_STRUCTURE_TABLE, &BUILDER_STRUCTURE_ENTRIES),
];
/// The client's container code that the runtime's functions call, outside the [`READ_AREAS`]:
/// the insert into a hash set (`FUN_140ad45f0`), the clear of a hash table (`FUN_140d7e310`: it frees the nodes of its list and empties its
/// buckets), the swap of two ordered trees (`FUN_1417fb2a0`), the clear of an ordered tree
/// (`FUN_1431b65e0`: it frees its nodes), the end of a list of vectors (`FUN_144885870`), the
/// room of a vector (`FUN_145a747c0`) and the insert into the ordered tree that keeps the timed
/// steps of a sequence (`FUN_14087da20`), the fill of a vector (`FUN_140f21a30`), the insert
/// into a list (`FUN_1412d07f0`), the growth of a hash table (`FUN_1437fcf40`), the ALC's interface of a ctx (`0x144892d80`) and
/// the next node of an ordered tree (`FUN_1408843b0`). They are build roots, so that the machine runs them
/// as client code.
const RUNTIME_CONTAINER_CODE: [u64; 12] = [
    0x1_4088_43B0,
    0x1_437F_CF40,
    0x1_40AD_45F0,
    0x1_40D7_E310,
    0x1_417F_B2A0,
    0x1_431B_65E0,
    0x1_4488_5870,
    0x1_45A7_47C0,
    0x1_4087_DA20,
    0x1_40F2_1A30,
    0x1_412D_07F0,
    0x1_4489_2D80,
];
/// The reader of the script's records that only the records' own tables name: the address of the
/// field at `+0x14c` (`0x142150f30`). It is a build root.
const RECORD_READER: u64 = 0x1_4215_0F30;
const RUNTIME_AREA: Range<u64> = 0x1_4607_0000..0x1_460A_0000;
const STEP_AREA: Range<u64> = 0x1_445D_0000..0x1_4463_0000;
/// The areas whose functions the reader follows a call into; a call out of them is a built-in.
const READ_AREAS: [Range<u64>; 3] = [SCRIPT_AREA, RUNTIME_AREA, STEP_AREA];
/// A sequence body makes each timed step with it: (the template, the type id of the step's
/// class, from the class's type id getter).
const STEP_MAKER: u64 = 0x1_4608_5050;
/// A factory's entry that destroys a step: (factory, step); it runs the step's own deleting
/// destructor.
const STEP_DESTROYER: u64 = 0x1_4029_4810;
/// Keeps a step class in the template's map of them, by its type id (`FUN_1460919a0`): the
/// template gives it to the class system, which calls it for each class (the host does), and
/// the manager of that callback. With the destroyer they are build roots.
const STEP_CLASS_CODE: [u64; 3] = [0x1_4609_19A0, 0x1_4609_1C10, STEP_DESTROYER];
/// The entry of a class table that asks whether the object is of a type: a step class's asks
/// its own type id first (its first direct call, before its first return or jump and starting in
/// its first [`TYPE_CHECK_BYTES`] bytes, calls its type id getter).
const TYPE_CHECK_ENTRY: usize = 4;
const TYPE_CHECK_BYTES: u64 = 0x40;
/// `lea r64, [rip + disp32]`: a REX.W prefix (with or without REX.R), `8d`, and a ModRM byte of
/// mod 0 and r/m 5, then the displacement.
const LEA_PREFIXES: [u8; 2] = [0x48, 0x4C];
const LEA_OPCODE: u8 = 0x8D;
const LEA_MODRM_MASK: u8 = 0xC7;
const LEA_RIP_MODRM: u8 = 0x05;
const LEA_DISPLACEMENT: usize = 3;
const LEA_BYTES: usize = 7;
/// The entry of a member's function table that sets the member up when the template is built.
const MEMBER_SET_UP_ENTRY: u64 = 1;
/// The heads of the lists of registrars the template's set-up walks (`DAT_14a3278f8`,
/// `DAT_14a327908`, `DAT_14a327910`, `DAT_14a327918`; entries 3 to 6 of its table walk them and
/// run entry 1 of each registrar's table). A member's register call puts it on one; another
/// member's constructor puts a registrar of its own on one itself.
const SET_UP_LISTS: [u64; 4] = [0x1_4A32_78F8, 0x1_4A32_7908, 0x1_4A32_7910, 0x1_4A32_7918];
/// The entry of a plain member object's table that runs its function.
const OBJECT_CALL_ENTRY: u64 = 1;
/// The TLS directory of the optional header, and its fields: the start of the template's raw
/// data (at 0), its end, and the size of its zero fill.
const TLS_DIRECTORY: usize = 9;
const TLS_END: u64 = 8;
const TLS_ZERO_FILL: u64 = 0x20;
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
    /// The template of the script cannot be built.
    #[error("player script template: {0}")]
    Template(MachineError),
    /// The script makes a call of the server it does not answer.
    #[error(transparent)]
    Calls(#[from] CallsError),
    /// The table cannot be written.
    #[error(transparent)]
    Table(#[from] nw_content::player_script::PlayerScriptError),
    /// The game paks cannot be read.
    #[error(transparent)]
    Source(#[from] crate::source::SourceError),
    /// The player's paperdoll slot data is missing or bad.
    #[error("paperdoll slot data: {0}")]
    PaperdollSlots(&'static str),
    /// A file of the player's animations is missing or bad.
    #[error("animation {0}: no good file")]
    Animation(String),
}

/// What [`build_player_script`] read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerScriptReport {
    /// The functions of the build that use a value the reader cannot give where it matters,
    /// which the table leaves out: the machine refuses a call to one. No function the script's
    /// own roots reach is one.
    pub left_out: Vec<u64>,
    /// The functions the runtime calls on the script object.
    pub roots: usize,
    /// The functions read.
    pub functions: usize,
    /// The functions they call that are not read (the server's built-ins).
    pub built_ins: usize,
    /// The bytes of the program's data the table holds.
    pub data_bytes: usize,
    /// The player's animations the functions name.
    pub animations: usize,
}

/// Runs the script of `table` through, for a client with the input actions `inputs` and the rows
/// `tables`: what it asks of the server ([`PlayerScript::host_calls`]). It prints how far it is.
///
/// # Errors
///
/// Returns [`PlayerScriptError`] when the script cannot run through.
pub fn run_script(
    table: &PlayerScript,
    inputs: Vec<String>,
    tables: ComponentTables,
) -> Result<ScriptRun, PlayerScriptError> {
    /// A line for each state, and for one sequence of so many.
    const SEQUENCES_PER_LINE: usize = 100;
    // The runner keeps its script for the life of the process.
    let script = Box::leak(Box::new(table.clone()));
    let template = RunnerTemplate::new(script, inputs, KeyStack::default(), Arc::new(tables))
        .map_err(PlayerScriptError::Template)?;
    Ok(run_through(&template, &|start, number, all| {
        if start.starts_with("State") || number % SEQUENCES_PER_LINE == 0 {
            println!("player-script: run through {number} of {all}: {start}");
        }
    })?)
}

/// Reads the table out of the game program and the paks of the install at `game_dir`.
///
/// # Errors
///
/// Returns [`PlayerScriptError`] when the program or the paks cannot be read, or a function
/// uses a value the reader cannot give.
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
    let unwind = program.unwind_owners()?;
    let code = code_range(&image)?;
    let loads = table_loads(&image)?;
    let (mut roots, set_ups) = roots(&image, &code, &loads)?;
    roots.extend(&set_ups);
    roots.retain(|root| !host_answers(*root));
    let mut texts = Texts::default();
    let mut done = BTreeMap::new();
    translate_all(
        &mut program,
        &mut texts,
        &roots,
        &unwind,
        &mut done,
        in_read_area,
    )?;
    let (mut runtime, step_classes) = runtime_roots(&image, &unwind, &done, &code, &loads)?;
    runtime.retain(|root| !host_answers(*root));
    translate_all(
        &mut program,
        &mut texts,
        &runtime,
        &unwind,
        &mut done,
        in_read_area,
    )?;
    roots.extend(runtime);
    let mut build = build_roots(&image, &unwind, &code, &loads)?;
    build.extend(set_ups);
    build.extend(step_classes.iter().map(|class| class.maker));
    loop {
        let mut unread = unread_callees(&image, &done, &build, outside_library);
        unread.extend(unread_callees(&image, &done, &roots, in_read_area));
        if unread.is_empty() {
            break;
        }
        translate_all(
            &mut program,
            &mut texts,
            &unread,
            &unwind,
            &mut done,
            outside_library,
        )?;
    }
    let Finished {
        functions,
        unread: unread_of,
        calls,
        callees,
    } = finished_functions(done, &texts);
    let script_reach = reach(&roots, &callees);
    let mut unread = Vec::new();
    let mut left_out = BTreeSet::new();
    for (address, unread_use) in unread_of {
        match unread_use {
            UnreadUse::Instruction(text) => unread.push(text),
            UnreadUse::Value(_) if !script_reach.contains(&address) => {
                left_out.insert(address);
            }
            UnreadUse::Value(text) => unread.push(text),
        }
    }
    for address in folded_addresses_named(&functions, program.folded()) {
        unread.push(format!(
            "{address:#x} a static constant that a translated function names"
        ));
    }
    let read: BTreeSet<u64> = functions.iter().map(|function| function.address).collect();
    for address in roots.difference(&read) {
        unread.push(format!(
            "{address:#x} the runtime calls it and the table lacks it"
        ));
    }
    if !unread.is_empty() {
        return Err(PlayerScriptError::Unread(unread));
    }
    let data = std::sync::Arc::new(data::program_data(&image)?);
    let thread_template = thread_template(&image)?;
    let item_classes = enums::item_classes(&image)?;
    let source = GameSource::open(game_dir)?;
    let animations = animations::script_animations(&source, &functions)?;
    let report = PlayerScriptReport {
        animations: animations.len(),
        left_out: left_out.into_iter().collect(),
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
            thread_template,
            item_classes,
            paperdoll_slots: paperdoll_slots::paperdoll_slots(&source)?,
            animations,
            step_classes,
            host_calls: Vec::new(),
            functions,
        },
        report,
    ))
}

/// A function's use of a value the reader cannot give, in words.
enum UnreadUse {
    /// An instruction the reader does not know.
    Instruction(String),
    /// A value that reaches a branch, an address or a callee ([`needs`]).
    Value(String),
}

impl UnreadUse {
    fn text(self) -> String {
        match self {
            Self::Instruction(text) | Self::Value(text) => text,
        }
    }
}

/// The functions of a table, with what the reader could not give.
struct Finished {
    /// The functions with no [`UnreadUse`].
    functions: Vec<Function>,
    unread: BTreeMap<u64, UnreadUse>,
    /// What the functions call directly.
    calls: BTreeSet<u64>,
    /// The same, by function.
    callees: BTreeMap<u64, BTreeSet<u64>>,
}

/// The functions `done` as the table holds them.
fn finished_functions(done: BTreeMap<u64, function::Translated>, texts: &Texts) -> Finished {
    let mut unread = BTreeMap::new();
    let mut calls = BTreeSet::new();
    let mut callees = BTreeMap::new();
    let mut functions = Vec::new();
    for (address, translated) in done {
        if let Some(first) = &translated.first_unread {
            unread.insert(
                address,
                UnreadUse::Instruction(format!("{address:#x} {first}")),
            );
        }
        calls.extend(translated.calls.iter().copied());
        callees.insert(address, translated.calls);
        let values = &translated.values;
        let (nodes, blocks) = values.compact(values.without_unread_sets(translated.blocks));
        functions.push(Function {
            address,
            nodes,
            blocks,
        });
    }
    let library_arguments = |callee: &Node| match callee {
        Node::Direct(address) => Library::at(*address).map(Library::integer_arguments),
        Node::Import(name) => Library::import(texts.text(*name)).map(Library::integer_arguments),
        _ => None,
    };
    for (address, needed) in needs::needed_unread(&functions, &library_arguments) {
        unread.entry(address).or_insert_with(|| {
            let needed: Vec<&str> = needed.iter().map(|text| texts.text(*text)).collect();
            UnreadUse::Value(format!(
                "{address:#x} unread values reach a branch, an address or a callee: {needed:?}"
            ))
        });
    }
    functions.retain(|function| !unread.contains_key(&function.address));
    Finished {
        functions,
        unread,
        calls,
        callees,
    }
}

/// The program's thread-local template ([`PlayerScript::thread_template`]): from its TLS
/// directory, the bytes from the start to the end of its raw data, then its zero fill.
fn thread_template(image: &ProgramImage) -> Result<Vec<u8>, PlayerScriptError> {
    let no_template = || PlayerScriptError::Program("a thread-local template outside the program");
    let (directory, _) = image.directory(TLS_DIRECTORY).ok_or_else(no_template)?;
    let start = image.u64_at(directory).ok_or_else(no_template)?;
    let end = image.u64_at(directory + TLS_END).ok_or_else(no_template)?;
    let zero_fill = image
        .u32_at(directory + TLS_ZERO_FILL)
        .ok_or_else(no_template)?;
    let count = usize::try_from(end - start).map_err(|_| no_template())?;
    let mut template = image.loaded_bytes(start, count).ok_or_else(no_template)?;
    template.resize(count + zero_fill as usize, 0);
    Ok(template)
}

/// Writes what `run` came to ([`ScriptRun::listing`]) at `path`.
///
/// # Errors
///
/// Returns [`PlayerScriptError::Io`] when the file cannot be written.
pub fn write_run(run: &ScriptRun, path: &Path) -> Result<(), PlayerScriptError> {
    write_text(path, &run.listing())
}

/// Writes the listing of `table` ([`listing::listing`]: every value in full) at `path`.
///
/// # Errors
///
/// Returns [`PlayerScriptError::Io`] when the file cannot be written.
pub fn write_listing(table: &PlayerScript, path: &Path) -> Result<(), PlayerScriptError> {
    write_text(path, &listing::listing(table))
}

fn write_text(path: &Path, text: &str) -> Result<(), PlayerScriptError> {
    write_atomic(path, text.as_bytes()).map_err(|source| PlayerScriptError::Io {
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

/// The tables of the registrars a constructor puts on a set-up list itself ([`SET_UP_LISTS`]):
/// for each store of a register into a list head, the last `lea reg, [rip + table]` stored at
/// that register.
fn registrar_tables(code: &[Instruction]) -> Vec<u64> {
    code.iter()
        .filter(|store| {
            store.mnemonic() == Mnemonic::Mov
                && store.op0_kind() == OpKind::Memory
                && store.is_ip_rel_memory_operand()
                && SET_UP_LISTS.contains(&store.ip_rel_memory_address())
                && store.op1_kind() == OpKind::Register
        })
        .filter_map(|store| {
            let registrar = store.op1_register();
            code.windows(2)
                .filter(|pair| {
                    let [lea, table_store] = pair else {
                        return false;
                    };
                    lea.mnemonic() == Mnemonic::Lea
                        && lea.is_ip_rel_memory_operand()
                        && table_store.mnemonic() == Mnemonic::Mov
                        && table_store.op0_kind() == OpKind::Memory
                        && table_store.memory_base() == registrar
                        && table_store.memory_index() == Register::None
                        && table_store.memory_displacement64() == 0
                        && table_store.op1_kind() == OpKind::Register
                        && table_store.op1_register() == lea.op0_register()
                })
                .map(|pair| pair[0].ip_rel_memory_address())
                .next_back()
        })
        .collect()
}

/// The functions the runtime calls on the script object, and the members' set-ups, read from
/// the script constructor.
fn roots(
    image: &ProgramImage,
    code: &Range<u64>,
    loads: &HashMap<u64, Vec<u64>>,
) -> Result<(BTreeSet<u64>, BTreeSet<u64>), PlayerScriptError> {
    let mut constructors: BTreeMap<u64, u64> = BTreeMap::new();
    for placed in placed_objects(&script_constructor(image)) {
        constructors
            .entry(placed.offset)
            .or_insert(placed.constructor);
    }
    let entry = |table: u64, number: u64| {
        image
            .u64_at(table + number * program::ENTRY_BYTES)
            .ok_or(PlayerScriptError::Program(
                "a member table outside the program",
            ))
    };
    let mut functions = BTreeSet::new();
    let mut set_ups = BTreeSet::new();
    let mut plain = BTreeSet::new();
    let constructors: BTreeSet<u64> = constructors.into_values().collect();
    for constructor in constructors {
        let constructor_code = until_return(image, constructor);
        for table in registrar_tables(&constructor_code) {
            set_ups.insert(entry(table, MEMBER_SET_UP_ENTRY)?);
        }
        let Some(member) = member_code(&constructor_code) else {
            plain.insert(constructor);
            continue;
        };
        functions.extend(
            table_entries(image, code, loads, member.table)
                .into_iter()
                .skip(MEMBER_SET_UP_ENTRY as usize + 1),
        );
        set_ups.insert(entry(member.table, MEMBER_SET_UP_ENTRY)?);
    }
    for constructor in plain {
        let table =
            object_table(&until_return(image, constructor)).ok_or(PlayerScriptError::Code {
                at: constructor,
                what: "an object constructor sets no table".to_owned(),
            })?;
        functions.insert(entry(table, OBJECT_CALL_ENTRY)?);
    }
    Ok((functions, set_ups))
}

/// {function: end}: the next begin of another function's unwind entry or of a known function
/// (a function with no stack frame has no unwind entry).
fn function_ends(
    functions: &BTreeSet<u64>,
    known: &BTreeSet<u64>,
    (begins, owners): &Unwind,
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

/// Whether the reader follows a call to `callee` of a script or runtime function: when it lies in
/// the [`READ_AREAS`] and neither the machine nor the server's host runs it itself.
fn in_read_area(callee: u64) -> bool {
    READ_AREAS.iter().any(|area| area.contains(&callee)) && outside_library(callee)
}

/// Whether the reader follows a call to `callee` of the template's build: when neither the
/// machine nor the server's host runs it itself.
fn outside_library(callee: u64) -> bool {
    Library::at(callee).is_none() && !host_answers(callee)
}

/// Whether the server's host answers `function`: one of the [`HOST_FUNCTIONS`] or an entry of a
/// step the server does ([`is_host_step`]).
fn host_answers(function: u64) -> bool {
    HOST_FUNCTIONS.contains(&function) || is_host_step(function)
}

/// The functions the template's build runs: the loaders of its classes' tables, the builder,
/// the template's set-up (with the members' set-ups, from [`roots`]) and the making of an
/// instance and of its owner; the ctx's class ([`CTX_TABLE`]): its table's entries and its
/// loaders; the entries of the server's objects the script's code calls ([`OBJECT_ENTRIES`]);
/// the entries of the script data's parts ([`DATA_PART_TABLES`]); and the runtime's container
/// code ([`RUNTIME_CONTAINER_CODE`]); the reader of the script's records ([`RECORD_READER`]);
/// and the client functions the host runs
/// ([`HOST_RUNS`]). What the server's host answers ([`host_answers`]) is none of them.
fn build_roots(
    image: &ProgramImage,
    unwind: &Unwind,
    code: &Range<u64>,
    loads: &HashMap<u64, Vec<u64>>,
) -> Result<BTreeSet<u64>, PlayerScriptError> {
    let entry = |table: u64, number: u64| {
        image
            .u64_at(table + number * program::ENTRY_BYTES)
            .ok_or(PlayerScriptError::Program(
                "a template class table outside the program",
            ))
    };
    let mut roots = BTreeSet::from([
        entry(MODULE_TABLE, BUILDER_ENTRY)?,
        entry(MODULE_TABLE, INSTANCE_ENTRY)?,
        entry(TEMPLATE_TABLE, DATA_MAKER_ENTRY)?,
        OWNER_CONSTRUCTOR,
    ]);
    for number in TEMPLATE_SET_UP_ENTRIES {
        roots.insert(entry(TEMPLATE_TABLE, number)?);
    }
    for table in TEMPLATE_CLASS_TABLES {
        roots.extend(loaders(loads, unwind, table)?);
    }
    roots.extend(table_entries(image, code, loads, CTX_TABLE));
    for (table, offsets) in OBJECT_ENTRIES {
        for offset in offsets {
            roots.insert(entry(table, offset / program::ENTRY_BYTES)?);
        }
    }
    for table in DATA_PART_TABLES {
        roots.extend(table_entries(image, code, loads, table));
    }
    roots.extend(loaders(loads, unwind, CTX_TABLE)?);
    roots.extend(RUNTIME_CONTAINER_CODE);
    roots.extend(STEP_CLASS_CODE);
    roots.insert(RECORD_READER);
    roots.extend(HOST_RUNS);
    roots.retain(|root| !host_answers(*root));
    Ok(roots)
}

/// The functions `roots` reach through the direct calls of `callees` ({function: the functions
/// it calls directly}), the roots with them.
fn reach(roots: &BTreeSet<u64>, callees: &BTreeMap<u64, BTreeSet<u64>>) -> BTreeSet<u64> {
    let mut reached = BTreeSet::new();
    let mut todo: Vec<u64> = roots.iter().copied().collect();
    while let Some(address) = todo.pop() {
        if reached.insert(address) {
            todo.extend(callees.get(&address).into_iter().flatten().copied());
        }
    }
    reached
}

/// The functions not in `done` that the functions reached from `roots` call, except the
/// machine's library: their callees that `follow` takes, the functions whose address they take
/// (a callback the code keeps and calls later), and the entries of a function table of the
/// program's data they name (a table the code calls through, such as the manager of a stored
/// function; it ends where the next address a function names starts). A class table of the
/// read-only data is not followed: its methods run only through an object.
fn unread_callees(
    image: &ProgramImage,
    done: &BTreeMap<u64, function::Translated>,
    roots: &BTreeSet<u64>,
    follow: fn(u64) -> bool,
) -> BTreeSet<u64> {
    let named: BTreeSet<u64> = done
        .values()
        .flat_map(|translated| translated.values.nodes())
        .filter_map(|node| match node {
            Node::Address(address) => Some(*address),
            _ => None,
        })
        .collect();
    let mut reached = BTreeSet::new();
    let mut unread = BTreeSet::new();
    let mut todo: Vec<u64> = roots.iter().copied().collect();
    while let Some(address) = todo.pop() {
        if !outside_library(address) || !reached.insert(address) {
            continue;
        }
        match done.get(&address) {
            Some(translated) => {
                todo.extend(
                    translated
                        .calls
                        .iter()
                        .copied()
                        .filter(|callee| follow(*callee)),
                );
                todo.extend(
                    translated
                        .values
                        .nodes()
                        .iter()
                        .flat_map(|node| match node {
                            Node::Address(address) => match image.section_name(*address) {
                                Some(program::CODE_SECTION) => vec![*address],
                                Some(program::DATA_SECTION) => data_table(image, &named, *address),
                                _ => Vec::new(),
                            },
                            _ => Vec::new(),
                        }),
                );
            }
            None => {
                unread.insert(address);
            }
        }
    }
    unread
}

/// The entries of the function table of the program's data at `address`, up to the next
/// address in `named` (another object).
fn data_table(image: &ProgramImage, named: &BTreeSet<u64>, address: u64) -> Vec<u64> {
    let end = named
        .range(address + 1..)
        .next()
        .copied()
        .unwrap_or(u64::MAX);
    let room = usize::try_from((end - address) / program::ENTRY_BYTES).unwrap_or(usize::MAX);
    program::function_table(image, address)
        .into_iter()
        .take(room)
        .collect()
}

/// Adds to `done` (address: function as read) `functions` and every function they reach that
/// `follow` takes.
fn translate_all(
    program: &mut Program<'_>,
    texts: &mut Texts,
    functions: &BTreeSet<u64>,
    unwind: &Unwind,
    done: &mut BTreeMap<u64, function::Translated>,
    follow: fn(u64) -> bool,
) -> Result<(), PlayerScriptError> {
    let mut todo: BTreeSet<u64> = functions
        .iter()
        .filter(|function| !done.contains_key(function))
        .copied()
        .collect();
    while !todo.is_empty() {
        let known: BTreeSet<u64> = done.keys().chain(&todo).copied().collect();
        let ends = function_ends(&todo, &known, unwind)?;
        let code = decode_ranges(program.image(), &ends);
        for address in &todo {
            let translated = function::translate(*address, &code[address], program, texts)?;
            done.insert(*address, translated);
        }
        todo = todo
            .iter()
            .flat_map(|address| done[address].calls.iter().copied())
            .filter(|callee| follow(*callee) && !done.contains_key(callee))
            .collect();
    }
    Ok(())
}

/// The function tables of the program: {address of the read-only data that a `lea r64, [rip +
/// x]` of the code loads: the code addresses of those loads}.
fn table_loads(image: &ProgramImage) -> Result<HashMap<u64, Vec<u64>>, PlayerScriptError> {
    let (code_start, code) = image
        .section(program::CODE_SECTION)
        .ok_or(PlayerScriptError::Program("no code section"))?;
    let (data_start, data) = image
        .section(program::READ_ONLY_SECTION)
        .ok_or(PlayerScriptError::Program("no read-only data section"))?;
    let data_range = data_start..data_start + data.len() as u64;
    let mut loads: HashMap<u64, Vec<u64>> = HashMap::new();
    for (offset, bytes) in code.windows(LEA_BYTES).enumerate() {
        if LEA_PREFIXES.contains(&bytes[0])
            && bytes[1] == LEA_OPCODE
            && bytes[2] & LEA_MODRM_MASK == LEA_RIP_MODRM
        {
            let displacement = i32::from_le_bytes(
                bytes[LEA_DISPLACEMENT..LEA_BYTES]
                    .try_into()
                    .expect("four bytes"),
            );
            let at = code_start + offset as u64;
            let target = at
                .wrapping_add(LEA_BYTES as u64)
                .wrapping_add_signed(i64::from(displacement));
            if data_range.contains(&target) {
                loads.entry(target).or_default().push(at);
            }
        }
    }
    Ok(loads)
}

/// The addresses of the program's code section.
fn code_range(image: &ProgramImage) -> Result<Range<u64>, PlayerScriptError> {
    let (start, code) = image
        .section(program::CODE_SECTION)
        .ok_or(PlayerScriptError::Program("no code section"))?;
    Ok(start..start + code.len() as u64)
}

/// The code addresses of the function table at `table`: to the first entry that is no code
/// address or the start of another table.
fn table_entries(
    image: &ProgramImage,
    code: &Range<u64>,
    loads: &HashMap<u64, Vec<u64>>,
    table: u64,
) -> Vec<u64> {
    let mut entries = Vec::new();
    loop {
        let at = table + program::ENTRY_BYTES * entries.len() as u64;
        match image.u64_at(at) {
            Some(entry)
                if code.contains(&entry) && (entries.is_empty() || !loads.contains_key(&at)) =>
            {
                entries.push(entry);
            }
            _ => return entries,
        }
    }
}

/// The functions that load the address of `table`: its constructors and destructors.
fn loaders(
    loads: &HashMap<u64, Vec<u64>>,
    (begins, owners): &Unwind,
    table: u64,
) -> Result<BTreeSet<u64>, PlayerScriptError> {
    loads
        .get(&table)
        .ok_or(PlayerScriptError::Program("a table no code loads"))?
        .iter()
        .map(|at| {
            let index = begins.partition_point(|begin| begin <= at);
            index
                .checked_sub(1)
                .map(|index| owners[&begins[index]])
                .ok_or(PlayerScriptError::Code {
                    at: *at,
                    what: "no unwind entry before a table load".to_owned(),
                })
        })
        .collect()
}

/// The type id getters whose result the read functions pass to the [`STEP_MAKER`].
fn step_types(
    done: &BTreeMap<u64, function::Translated>,
) -> Result<BTreeSet<u64>, PlayerScriptError> {
    let mut getters = BTreeSet::new();
    for translated in done.values() {
        let calls: HashMap<u64, (NodeId, [NodeId; 4])> = translated
            .blocks
            .iter()
            .flat_map(|block| &block.operations)
            .filter_map(|operation| match operation {
                Operation::Call {
                    at,
                    callee,
                    arguments,
                    ..
                } => Some((*at, (*callee, *arguments))),
                _ => None,
            })
            .collect();
        for (at, (callee, arguments)) in &calls {
            if *translated.values.node(*callee) != Node::Direct(STEP_MAKER) {
                continue;
            }
            let getter = match translated.values.node(arguments[1]) {
                Node::Result(call) => {
                    calls
                        .get(call)
                        .and_then(|(callee, _)| match translated.values.node(*callee) {
                            Node::Direct(getter) => Some(*getter),
                            _ => None,
                        })
                }
                _ => None,
            };
            getters.insert(getter.ok_or(PlayerScriptError::Code {
                at: *at,
                what: "a step maker call with no type id getter".to_owned(),
            })?);
        }
    }
    Ok(getters)
}

/// {type id getter: the class table of its step class}: the table whose type check calls the
/// getter first.
fn step_tables(
    image: &ProgramImage,
    code: &Range<u64>,
    loads: &HashMap<u64, Vec<u64>>,
    getters: &BTreeSet<u64>,
) -> Result<BTreeMap<u64, u64>, PlayerScriptError> {
    let mut found: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for table in loads.keys() {
        let entries = table_entries(image, code, loads, *table);
        let Some(check) = entries.get(TYPE_CHECK_ENTRY).copied() else {
            continue;
        };
        let first = until_return(image, check)
            .into_iter()
            .take_while(|instruction| instruction.ip() < check + TYPE_CHECK_BYTES)
            .find(|instruction| {
                instruction.mnemonic() == Mnemonic::Call
                    && instruction.op0_kind() == OpKind::NearBranch64
            })
            .map(|instruction| instruction.near_branch_target());
        if let Some(getter) = first.filter(|getter| getters.contains(getter)) {
            found.entry(getter).or_default().push(*table);
        }
    }
    getters
        .iter()
        .map(|getter| match found.get(getter).map(Vec::as_slice) {
            Some([table]) => Ok((*getter, *table)),
            tables => Err(PlayerScriptError::Code {
                at: *getter,
                what: format!("a step type with class tables {tables:x?}, not one"),
            }),
        })
        .collect()
}

/// The step classes `tables` ({type id getter: class table}) with the function that makes a step
/// of each: the client registers a factory of each class, whose table holds the maker. The maker
/// allocates the step and runs its constructor, which the compiler put into it or not. So it is
/// the one function of the [`READ_AREAS`] that a table other than the class's own holds and that
/// loads the class table itself or calls (or ends in a jump to) a function that does.
fn step_classes(
    image: &ProgramImage,
    code: &Range<u64>,
    (loads, unwind): (&HashMap<u64, Vec<u64>>, &Unwind),
    tables: &BTreeMap<u64, u64>,
) -> Result<Vec<StepClass>, PlayerScriptError> {
    let (_, data) = image
        .section(program::READ_ONLY_SECTION)
        .ok_or(PlayerScriptError::Program("no read-only data section"))?;
    let held: BTreeSet<u64> = data
        .chunks_exact(program::ENTRY_BYTES as usize)
        .map(|entry| u64::from_le_bytes(entry.try_into().expect("eight bytes")))
        .filter(|entry| READ_AREAS.iter().any(|area| area.contains(entry)))
        .collect();
    let mut users_of: HashMap<u64, Vec<u64>> = HashMap::new();
    let ends = function_ends(&held, &held, unwind)?;
    for (function, instructions) in decode_ranges(image, &ends) {
        let called = instructions
            .iter()
            .filter(|instruction| {
                matches!(instruction.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
                    && instruction.op0_kind() == OpKind::NearBranch64
            })
            .map(|instruction| instruction.near_branch_target());
        for used in std::iter::once(function).chain(called) {
            users_of.entry(used).or_default().push(function);
        }
    }
    // A constructor with no stack frame has no unwind entry, so [`loaders`] gives the function
    // before it: the functions that load a table before their first return or jump come first.
    let mut straight: HashMap<u64, Vec<u64>> = HashMap::new();
    for used in users_of.keys() {
        for instruction in until_return(image, *used) {
            if instruction.mnemonic() == Mnemonic::Lea && instruction.is_ip_rel_memory_operand() {
                let loaded = instruction.ip_rel_memory_address();
                straight.entry(loaded).or_default().push(*used);
            }
        }
    }
    let mut classes = Vec::new();
    let mut unclear = Vec::new();
    for (type_id, table) in tables {
        let own = table_entries(image, code, loads, *table);
        let makers_with = |functions: &mut dyn Iterator<Item = &u64>| -> BTreeSet<u64> {
            functions
                .filter_map(|function| users_of.get(function))
                .flatten()
                .filter(|maker| !own.contains(maker))
                .copied()
                .collect()
        };
        let mut makers = makers_with(&mut straight.get(table).into_iter().flatten());
        if makers.is_empty() {
            makers = makers_with(&mut loaders(loads, unwind, *table)?.iter());
        }
        match Vec::from_iter(makers)[..] {
            [maker] => classes.push(StepClass {
                type_id: *type_id,
                maker,
            }),
            ref makers => unclear.push(format!("{type_id:#x} (table {table:#x}): {makers:x?}")),
        }
    }
    if let Some(first) = tables.keys().next().filter(|_| !unclear.is_empty()) {
        return Err(PlayerScriptError::Code {
            at: *first,
            what: format!("step classes with no one maker: {}", unclear.join(", ")),
        });
    }
    Ok(classes)
}

/// The functions of the template's classes ([`TEMPLATE_CLASS_TABLES`]) and of the Slayer
/// runtime: of each class, its table's entries and its constructors; the classes are the
/// template's, the script instance's and each step class the read functions make
/// ([`step_types`]). Also the step classes with their makers.
fn runtime_roots(
    image: &ProgramImage,
    unwind: &Unwind,
    done: &BTreeMap<u64, function::Translated>,
    code: &Range<u64>,
    loads: &HashMap<u64, Vec<u64>>,
) -> Result<(BTreeSet<u64>, Vec<StepClass>), PlayerScriptError> {
    let mut tables = TEMPLATE_CLASS_TABLES.to_vec();
    tables.push(RUNTIME_TABLE);
    let step_tables = step_tables(image, code, loads, &step_types(done)?)?;
    let step_classes = step_classes(image, code, (loads, unwind), &step_tables)?;
    tables.extend(step_tables.into_values());
    let mut roots = BTreeSet::new();
    for table in tables {
        roots.extend(table_entries(image, code, loads, table));
        roots.extend(loaders(loads, unwind, table)?);
    }
    Ok((roots, step_classes))
}

#[cfg(all(test, feature = "local-data"))]
mod tests {
    use super::*;
    use nw_content::player_script::PaperdollSlot;

    /// The condition of sequence 462's buffered transition to the charge (findings
    /// `2026-12-20-player-slayer-script.md` section 8).
    const LIGHT_TO_CHARGE_CONDITION: u64 = 0x1_41e5_70e0;
    /// State 9's condition body (findings section 2).
    const STATE_9_CONDITION: u64 = 0x1_423e_9530;
    /// The Transition step's update and window end (findings section 8), and the
    /// `SequenceMarker` step's start.
    const TRANSITION_UPDATE: u64 = 0x1_4461_4c80;
    const TRANSITION_WINDOW_END: u64 = 0x1_4461_26d0;
    const MARKER_START: u64 = 0x1_4461_0340;
    /// A ctx entry that ends in a conditional jump to another function: `jne 0x14304e590`.
    const CONDITIONAL_TAIL: (u64, u64) = (0x1_4488_c600, 0x1_4304_e590);
    /// A function with a call that does not return (`std::_Xlength_error`, through its import
    /// thunk `0x147aa77f5`; an int3 after it).
    const NO_RETURN_CALL: (u64, &str) =
        (0x1_4258_55e0, "MSVCP140.dll!?_Xlength_error@std@@YAXPEBD@Z");
    /// A ctx entry that jumps to another function with its own stack arguments, the seventh
    /// (`rsp+0x80`) rewritten as a byte: `FUN_14316a770`.
    const STACK_JUMP: u64 = 0x1_4316_a770;
    const STACK_JUMP_ARGUMENTS: usize = 3;
    /// A function that writes its fifth argument's slot on one path only (`FUN_14608c600`).
    const ONE_PATH_ARGUMENT_WRITE: u64 = 0x1_4608_c600;
    const FIRST_STACK_ARGUMENT_SLOT: i64 = 0x28;
    /// The slot of a slot alias (`FUN_1467eb620`): it walks one of two lists it puts on its stack.
    const STACK_LIST_WALK: u64 = 0x1_467e_b620;
    const STACK_LISTS: usize = 2;
    /// The invoker and the manager of the function `FUN_14608c600` stores (its table in the
    /// program's data, `0x149f3e6d0`): callbacks of a script root.
    const STORED_LAMBDA: [u64; 2] = [0x1_4609_1ab0, 0x1_4609_1c90];
    /// An angle function that calls the import thunk of `fmodf` (`0x147aae78b`, a jump through its
    /// import table slot): `FUN_1413e5480`.
    const THUNK_CALLER: (u64, u64) = (0x1_413e_5480, 0x1_47aa_e78b);
    const THUNK_IMPORT: &str = "api-ms-win-crt-math-l1-1-0.dll!fmodf";
    const SUBTRACT_BORROW: &str = "sbb";
    /// The start of the ranged attack step, which the server does itself ([`is_host_step`]).
    const RANGED_ATTACK_START: u64 = 0x1_4460_d5e0;
    /// Functions the making of an instance reaches: one with a `lock cmpxchg`, one with a
    /// `comisd`, the environment's variable lookup the code wraps, and a callback whose address
    /// the code keeps (the bus context's thread-local getter).
    const COMPARE_EXCHANGE: u64 = 0x1_4144_a930;
    const DOUBLE_COMPARE: u64 = 0x1_4129_5480;
    const FIND_VARIABLE_WRAPPER: u64 = 0x1_4141_4ca0;
    const KEPT_CALLBACK: u64 = 0x1_4141_31a0;
    /// Functions the making of an instance's data object reaches: the data class's base
    /// constructor, and the manager of a stored function in the program's data (its table
    /// `0x149e96370`).
    const DATA_BASE_CONSTRUCTOR: u64 = 0x1_4029_aa10;
    const STORED_FUNCTION_MANAGER: u64 = 0x1_424b_8690;
    /// The ctx's constructor.
    const CTX_CONSTRUCTOR: u64 = 0x1_4488_9e30;
    /// The bytes of the program's thread-local template (its TLS directory: raw data
    /// `0x14977af00..0x14977e718`, no zero fill).
    const THREAD_TEMPLATE_BYTES: usize = 0x3818;

    /// Whether every edge into a block of `function` sets each variable of the function's own
    /// stack arguments that any edge into it sets.
    fn own_stack_variables_set_on_every_edge(table: &PlayerScript, function: u64) -> bool {
        use nw_content::player_script::{End, VarKey};
        let function = table.function(function).unwrap();
        let mut set: BTreeMap<u64, Vec<BTreeSet<i64>>> = BTreeMap::new();
        for block in &function.blocks {
            let targets = match block.end {
                End::Branch { taken, next, .. } => vec![taken, next],
                End::Goto(Some(next)) => vec![next],
                _ => Vec::new(),
            };
            for target in targets {
                let keys = block
                    .operations
                    .iter()
                    .filter_map(|operation| match operation {
                        Operation::Assign(pairs) => Some(pairs),
                        _ => None,
                    })
                    .flatten()
                    .filter_map(|(variable, _)| match function.nodes[*variable as usize] {
                        Node::Var {
                            block,
                            key: VarKey::Stack(slot),
                        } if block == target && slot >= FIRST_STACK_ARGUMENT_SLOT => Some(slot),
                        _ => None,
                    })
                    .collect();
                set.entry(target).or_default().push(keys);
            }
        }
        set.values()
            .all(|edges| edges.iter().all(|keys| *keys == edges[0]))
    }

    /// The stack arguments of the tail ends of `function`, with whether each passes the
    /// function's own stack arguments on.
    fn tail_stacks(table: &PlayerScript, function: u64) -> Vec<(Vec<Node>, bool)> {
        let function = table.function(function).unwrap();
        function
            .blocks
            .iter()
            .filter_map(|block| match &block.end {
                nw_content::player_script::End::Tail {
                    stack, own_stack, ..
                } => Some((
                    stack
                        .iter()
                        .map(|node| function.nodes[*node as usize].clone())
                        .collect(),
                    *own_stack,
                )),
                _ => None,
            })
            .collect()
    }

    /// Whether `function` has a block that starts at `start` (any, for `None`) and ends in a tail
    /// call of `callee`.
    fn tail_calls(table: &PlayerScript, function: u64, start: Option<u64>, callee: &Node) -> bool {
        let function = table.function(function).unwrap();
        function.blocks.iter().any(|block| {
            start.is_none_or(|start| block.start == start)
                && matches!(block.end, nw_content::player_script::End::Tail { callee: node, .. }
                    if function.nodes[node as usize] == *callee)
        })
    }

    /// The node of a call of the import `name` (`dll!function`).
    fn import_node(table: &PlayerScript, name: &str) -> Node {
        let text = table.texts.iter().position(|text| text == name).unwrap();
        Node::Import(u32::try_from(text).unwrap())
    }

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
        for address in [
            TRANSITION_UPDATE,
            TRANSITION_WINDOW_END,
            MARKER_START,
            COMPARE_EXCHANGE,
            DOUBLE_COMPARE,
            FIND_VARIABLE_WRAPPER,
            KEPT_CALLBACK,
            OWNER_CONSTRUCTOR,
            DATA_BASE_CONSTRUCTOR,
            STORED_FUNCTION_MANAGER,
        ]
        .into_iter()
        .chain(STORED_LAMBDA)
        {
            assert!(table.function(address).is_some(), "{address:#x}");
        }
        assert!(is_host_step(RANGED_ATTACK_START));
        for function in &table.functions {
            assert!(!host_answers(function.address), "{:#x}", function.address);
        }
        // `sbb r, r` reads only the carry, so no borrow has an input the reader cannot give.
        for function in &table.functions {
            for node in &function.nodes {
                if let Node::Op {
                    mnemonic, inputs, ..
                } = node
                    && table.text(*mnemonic) == SUBTRACT_BORROW
                {
                    let unread =
                        |input: &NodeId| matches!(function.nodes[*input as usize], Node::Unread(_));
                    assert!(
                        !inputs.iter().flatten().any(unread),
                        "{:#x}",
                        function.address
                    );
                }
            }
        }
        let (caller, thunk) = THUNK_CALLER;
        let caller = table.function(caller).unwrap();
        assert!(!caller.nodes.contains(&Node::Direct(thunk)));
        assert!(caller.nodes.contains(&import_node(&table, THUNK_IMPORT)));
        assert_eq!(table.thread_template.len(), THREAD_TEMPLATE_BYTES);
        assert!(table.function(STEP_MAKER).is_some());
        let (function, target) = CONDITIONAL_TAIL;
        assert!(tail_calls(
            &table,
            function,
            Some(target),
            &Node::Direct(target)
        ));
        let (function, import) = NO_RETURN_CALL;
        assert!(tail_calls(
            &table,
            function,
            None,
            &import_node(&table, import)
        ));
        assert!(tail_stacks(&table, function).iter().all(|(_, own)| !own));
        let jumps = tail_stacks(&table, STACK_JUMP);
        let [(stack, true)] = jumps.as_slice() else {
            panic!("{STACK_JUMP:#x}: not one jump with its own stack");
        };
        assert_eq!(stack.len(), STACK_JUMP_ARGUMENTS);
        assert_eq!(stack[..2], [Node::StackArg(5), Node::StackArg(6)]);
        assert!(matches!(stack[2], Node::Join(_)));
        let lists = table.function(STACK_LIST_WALK).unwrap();
        let stores = lists.blocks.iter().flat_map(|block| &block.operations);
        let stores = stores.filter(|operation| matches!(operation, Operation::Store { .. }));
        assert_eq!(stores.count(), STACK_LISTS);
        assert!(own_stack_variables_set_on_every_edge(
            &table,
            ONE_PATH_ARGUMENT_WRITE
        ));
        assert!(report.data_bytes > 0);
        assert!(report.left_out.is_empty());
        /// The item class names of the program (`FUN_145cb58a0`), and some with their numbers:
        /// the sword test (ctx 0xbc8, `FUN_14489ddc0`) tests bit 0x73.
        const ITEM_CLASSES: usize = 181;
        const NAMED: [(&str, u32); 11] = [
            ("invalid", 0),
            ("equippabletwohand", 8),
            ("equippablemainhand", 9),
            ("2hhammer", 0x6c),
            ("2haxe", 0x6d),
            ("bow", 0x6e),
            ("sword", 0x73),
            ("rapier", 0x91),
            ("greatsword", 0x95),
            ("flail", 0x97),
            ("ui_charms", 0xb4),
        ];
        assert_eq!(table.item_classes.len(), ITEM_CLASSES);
        assert!(table.item_classes.is_sorted_by_key(|class| class.number));
        for (name, number) in NAMED {
            assert!(
                table
                    .item_classes
                    .iter()
                    .any(|class| class.name == name && class.number == number),
                "{name}"
            );
        }
        /// The player's paperdoll slot data (`sharedassets/genericassets/paperdoll.paperdolldb`):
        /// 47 slots, slot 0x15 not among them, and some by (slot, can be sheathed, can be active,
        /// counts toward the equip load).
        const PAPERDOLL_SLOTS: usize = 47;
        const NO_SLOT: u32 = 0x15;
        const SLOTS: [(u32, bool, bool, bool); 4] = [
            (0x9, true, false, false),
            (0x18, true, true, false),
            (0x1b, true, true, true),
            (0x2d, false, true, false),
        ];
        assert_eq!(table.paperdoll_slots.len(), PAPERDOLL_SLOTS);
        assert!(
            table
                .paperdoll_slots
                .iter()
                .all(|slot| slot.slot != NO_SLOT)
        );
        for (slot, can_be_sheathed, can_be_active, counts_toward_equip_load) in SLOTS {
            assert!(
                table.paperdoll_slots.contains(&PaperdollSlot {
                    slot,
                    can_be_sheathed,
                    can_be_active,
                    counts_toward_equip_load,
                    counts_toward_equip_load_when_unsheathed: false,
                }),
                "{slot:#x}"
            );
        }
        /// The entries of the ALC's interface the ctx calls that ask the engine, not the ALC:
        /// the entity id (0x38), whether the entity is the local player (0x1c0) and the ground
        /// height under the body (0x938). The server answers them
        /// (`nw_sim_core::slayer_script::PlayerHost`), so the table holds none of them.
        const ALC_HOST_ENTRIES: [u64; 3] = [0x38, 0x1C0, 0x938];
        assert!(table.function(CTX_CONSTRUCTOR).is_some());
        let image = ProgramImage::parse(
            std::fs::read(nw_formats::local_data::game_dir().join(GAME_PROGRAM)).unwrap(),
        )
        .unwrap();
        let code = code_range(&image).unwrap();
        let ctx_entries = table_entries(&image, &code, &table_loads(&image).unwrap(), CTX_TABLE);
        assert!(!ctx_entries.is_empty());
        for (object_table, offsets) in OBJECT_ENTRIES {
            for offset in offsets {
                let entry = image.u64_at(object_table + offset).unwrap();
                assert!(
                    table.function(entry).is_some(),
                    "{object_table:#x} {offset:#x}"
                );
            }
        }
        let loads = table_loads(&image).unwrap();
        for part in DATA_PART_TABLES {
            let entries = table_entries(&image, &code, &loads, part);
            assert!(!entries.is_empty());
            for entry in entries {
                assert!(table.function(entry).is_some(), "{entry:#x}");
            }
        }
        for offset in ALC_HOST_ENTRIES {
            let entry = image.u64_at(ALC_INTERFACE_TABLE + offset).unwrap();
            assert!(table.function(entry).is_none(), "{offset:#x}");
        }
        for function in HOST_FUNCTIONS {
            assert!(table.function(function).is_none(), "{function:#x}");
        }
        for function in RUNTIME_CONTAINER_CODE
            .into_iter()
            .chain([RECORD_READER])
            .chain(HOST_RUNS)
        {
            assert!(table.function(function).is_some(), "{function:#x}");
        }
        for entry in ctx_entries {
            assert_eq!(
                table.function(entry).is_some(),
                !host_answers(entry),
                "{entry:#x}"
            );
        }
        for pair in table.data.windows(2) {
            assert!(pair[0].address + pair[0].bytes.len() as u64 <= pair[1].address);
        }
    }
}
