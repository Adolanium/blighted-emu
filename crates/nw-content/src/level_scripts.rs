// SPDX-License-Identifier: AGPL-3.0-or-later
//! The level scripts: the compiled Slayer script modules of the dungeon, trial and raid levels,
//! as the server runs them (`instances/level-scripts.bin`, made by `content-tool level-scripts`
//! from the game program of the install).
//!
//! The functions have the form of the player's script ([`crate::player_script`]): the same
//! machine runs them.

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::container::{
    ContainerError, ContainerSpec, decode_value, encode_value, read_file, write_file,
};
use crate::layout::{ContentLayout, LEVEL_SCRIPTS};
use crate::player_script::PlayerScript;

/// The container of the file.
pub const LEVEL_SCRIPTS_CONTAINER: ContainerSpec = ContainerSpec {
    magic: *b"NWLS",
    format_version: 1,
    schema_hash: 1,
};

/// The function table of a level script's context in the program (Observed: the only table of a
/// context whose entries take the names the level scripts give).
pub const CONTEXT_TABLE: u64 = 0x1_481A_9D78;
/// The entries of [`CONTEXT_TABLE`] the level scripts call that have code. Each asks the script's
/// instance: for the number of the state that runs (`FUN_143163c50`), for a value of the layer
/// that runs (`FUN_143163ca0`), to start a layer's state again (`FUN_143169680`) and to go to a
/// state (`FUN_143169b30`).
pub const CONTEXT_OWN_ENTRIES: [i64; 4] = [0x50, 0x60, 0x70, 0xD8];

/// The code that reads a game setting for the first time (Observed: `FUN_1407cf3b0`).
pub const READ_SETTING: u64 = 0x1_407C_F3B0;

/// What a list of a script's data holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    /// Names of objects.
    Names,
    /// Slices the script spawns itself.
    Slices,
    /// One slice the script spawns itself: the field is no list.
    Slice,
}

/// A list a level slice gives its script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptList {
    /// The script.
    pub script: &'static str,
    /// The field of the slice.
    pub field: &'static str,
    /// Its place in the script's data.
    pub place: i64,
    /// What it holds.
    pub kind: ListKind,
}

const fn list(script: &'static str, field: &'static str, place: i64, kind: ListKind) -> ScriptList {
    ScriptList {
        script,
        field,
        place,
        kind,
    }
}

const REEKWATER: &str = "DungeonReekwater00";
const MONARCH: &str = "RaidMonarchsBluffs00";
const SHATTERMTN: &str = "DungeonShatterMtn00";
const BRIMSTONE: &str = "DungeonBrimstoneSands00";
const CUTLASS: &str = "DungeonCutlassKeys00";
const CUTLASS_RAID: &str = "RaidCutlassKeys00";

/// The lists of the scripts' data (Observed: the data classes register these fields in
/// `FUN_1402a8510`, `FUN_141160da0`, `FUN_1461feca0`, `FUN_14605aff0`, `FUN_1402deed0` and
/// `FUN_140f945a0`; no other level slice of the build fills a field).
pub const SCRIPT_LISTS: [ScriptList; 20] = [
    list(REEKWATER, "glyphAssets", 0x190, ListKind::Slices),
    list(REEKWATER, "solutionSet1", 0x1B0, ListKind::Names),
    list(REEKWATER, "solutionSet2", 0x1D0, ListKind::Names),
    list(REEKWATER, "pressurePlates", 0x1F0, ListKind::Names),
    list(REEKWATER, "glyphLights", 0x210, ListKind::Names),
    list(MONARCH, "relicAssets", 0x110, ListKind::Slices),
    list(MONARCH, "statueAssets", 0x150, ListKind::Slices),
    list(MONARCH, "propstatueAssets", 0x170, ListKind::Slices),
    list(SHATTERMTN, "statueAssets", 0x118, ListKind::Slices),
    list(SHATTERMTN, "statue01Locations", 0x138, ListKind::Names),
    list(SHATTERMTN, "statue02Locations", 0x158, ListKind::Names),
    list(SHATTERMTN, "statue03Locations", 0x178, ListKind::Names),
    list(SHATTERMTN, "statue04Locations", 0x198, ListKind::Names),
    list(
        BRIMSTONE,
        "detectionVolumeTriggeredDoors",
        0x110,
        ListKind::Names,
    ),
    list(CUTLASS, "lightningTrapPattern1", 0x120, ListKind::Names),
    list(CUTLASS, "lightningTrapPattern2", 0x140, ListKind::Names),
    list(CUTLASS, "lightningTrapPattern3", 0x160, ListKind::Names),
    list(CUTLASS, "lightningTrapPattern4", 0x180, ListKind::Names),
    list(CUTLASS, "lightningStrikeAsset", 0x1A0, ListKind::Slice),
    list(CUTLASS_RAID, "MushroomInfectionList", 0xE0, ListKind::Names),
];

/// A number a slice gives its script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptNumber {
    /// The script.
    pub script: &'static str,
    /// The field of the slice.
    pub field: &'static str,
    /// Its place in the script's data.
    pub place: i64,
    /// Its bytes.
    pub bytes: u32,
}

const fn number(field: &'static str, place: i64, bytes: u32) -> ScriptNumber {
    ScriptNumber {
        script: "RaidCutlassKeys00Fountain",
        field,
        place,
        bytes,
    }
}

/// The numbers of the scripts' data (Observed: the data class of the fountain registers them in
/// `FUN_1461eeae0`; no other slice of the build gives a script a number).
pub const SCRIPT_NUMBERS: [ScriptNumber; 4] = [
    number("numUses", 0xA8, 4),
    number("timeReplenishSec", 0xAC, 4),
    number("initialState", 0xB4, 4),
    number("isLockable", 0xB8, 1),
];

/// The script module of a level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LevelModule {
    /// The CRC-32 of the lower-case script name, which the level's own slice names
    /// (`m_scriptName`).
    pub name: u32,
    /// The program's static initializer that makes the module object.
    pub initializer: u64,
    /// The module object.
    pub object: u64,
}

/// The table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LevelScripts {
    /// The modules, by name.
    pub modules: Vec<LevelModule>,
    /// Their functions, with those of the script runtime. The file has no program data: it is
    /// the player script's.
    pub program: PlayerScript,
}

/// Why the table does not load or write.
#[derive(Debug, thiserror::Error)]
#[error("level script table {path}: {source}")]
pub struct LevelScriptsError {
    /// The file.
    pub path: std::path::PathBuf,
    /// Why.
    pub source: ContainerError,
}

impl LevelScripts {
    /// The table of `layout` with the program data of the player's script `player`; a file of
    /// another client build is refused.
    ///
    /// # Errors
    ///
    /// Returns [`LevelScriptsError`] when the file is missing, bad or of another build.
    pub fn load(layout: &ContentLayout, player: &PlayerScript) -> Result<Self, LevelScriptsError> {
        let path = layout.file(LEVEL_SCRIPTS);
        let mut scripts: Self = read_file(&path)
            .and_then(|bytes| decode_value(&LEVEL_SCRIPTS_CONTAINER, &bytes, layout.client_build()))
            .map_err(|source| LevelScriptsError { path, source })?;
        scripts.program.data = Arc::clone(&player.data);
        scripts
            .program
            .thread_template
            .clone_from(&player.thread_template);
        Ok(scripts)
    }

    /// Writes the table for `client_build` at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`LevelScriptsError`] when the file cannot be written.
    pub fn write(&self, client_build: &str, path: &Path) -> Result<(), LevelScriptsError> {
        encode_value(&LEVEL_SCRIPTS_CONTAINER, client_build, self)
            .and_then(|bytes| write_file(path, &bytes))
            .map_err(|source| LevelScriptsError {
                path: path.to_path_buf(),
                source,
            })
    }

    /// The module of the script name `name` (its CRC-32).
    #[must_use]
    pub fn module(&self, name: u32) -> Option<&LevelModule> {
        self.modules.iter().find(|module| module.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_reads_back_and_names_its_modules() {
        const BUILD: &str = "25810808";
        const NAME: u32 = 0x1234_5678;
        let module = LevelModule {
            name: NAME,
            initializer: 0x1400_0000,
            object: 0x14a0_0000,
        };
        let table = LevelScripts {
            modules: vec![module.clone()],
            program: PlayerScript::default(),
        };
        let bytes = encode_value(&LEVEL_SCRIPTS_CONTAINER, BUILD, &table).expect("encode");
        let read: LevelScripts =
            decode_value(&LEVEL_SCRIPTS_CONTAINER, &bytes, BUILD).expect("decode");
        assert_eq!(read, table);
        assert_eq!(read.module(NAME), Some(&module));
        assert_eq!(read.module(0), None);
    }
}
