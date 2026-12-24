// SPDX-License-Identifier: AGPL-3.0-or-later
//! Builds all content into an empty folder from the install (`NW_GAME_DIR`) and `Server.pak`
//! (`NW_SERVER_PAK`) alone, and lists every content file that is absent or empty. It needs about
//! 2 GB on disk and about a quarter of an hour, and is skipped when one of the two is not there.

#![cfg(feature = "local-data")]

use std::path::{Path, PathBuf};
use std::process::Command;

use nw_content::client_build::load_client_build;
use nw_content::layout::{CONTENT_DIR_ENV, ContentLayout, FILES, FileRef, LevelFile, STEPS, Scope};
use serde_json::Value;

const GAME_DIR_ENV: &str = "NW_GAME_DIR";
const SERVER_PAK_ENV: &str = "NW_SERVER_PAK";
const CLIENT_BUILD_CONFIG: &str = "config/client-build.toml";
const TABLE_EXTENSION: &str = ".json";
/// Files that may hold nothing: the repository has no design file, and most instance levels
/// have no entity with a quest trigger.
const MAY_BE_EMPTY: [&str; 2] = ["design", "quest-volumes"];

/// The file or folder that the variable `name` names, when it is there.
fn given(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.exists())
}

/// Every content file the steps make in `layout`.
fn made_files(layout: &ContentLayout) -> Vec<FileRef> {
    let mut files = Vec::new();
    for &file in FILES {
        if file.scope != Scope::Level {
            files.push(FileRef { file, level: None });
            continue;
        }
        let mut levels = layout.levels_with(LevelFile(file)).expect("levels");
        for step in STEPS.iter().filter(|step| step.makes(file)) {
            levels.extend(step.level_names(layout).expect("levels"));
        }
        levels.sort();
        levels.dedup();
        files.extend(levels.into_iter().map(|level| FileRef {
            file,
            level: Some(level),
        }));
    }
    files
}

/// Whether `table` holds no row: only empty lists and maps, beside its own numbers and texts.
fn holds_no_row(table: &Value) -> bool {
    match table {
        Value::Array(rows) => rows.is_empty(),
        Value::Object(fields) => fields.values().all(|field| match field {
            Value::Array(rows) => rows.is_empty(),
            Value::Object(rows) => rows.values().all(|row| {
                row.as_array().is_some_and(Vec::is_empty)
                    || row.as_object().is_some_and(serde_json::Map::is_empty)
            }),
            _ => true,
        }),
        _ => true,
    }
}

/// What is wrong with the content file at `path`; `None` for nothing.
fn fault(file: &FileRef, path: &Path) -> Option<&'static str> {
    let Ok(bytes) = std::fs::read(path) else {
        return Some("absent");
    };
    let empty = if path.to_string_lossy().ends_with(TABLE_EXTENSION) {
        holds_no_row(&serde_json::from_slice(&bytes).expect("a JSON table"))
    } else {
        bytes.is_empty()
    };
    (empty && !MAY_BE_EMPTY.contains(&file.file.name)).then_some("empty")
}

#[test]
fn an_empty_folder_gets_every_table_from_the_install() {
    let (Some(game_dir), Some(server_pak)) = (given(GAME_DIR_ENV), given(SERVER_PAK_ENV)) else {
        eprintln!("skipped: {GAME_DIR_ENV} and {SERVER_PAK_ENV} must name the install and the pak");
        return;
    };
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the repository");
    let build = load_client_build(&repository.join(CLIENT_BUILD_CONFIG)).expect("pinned build");
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("folder");
    let status = Command::new(env!("CARGO_BIN_EXE_content-tool"))
        .args(["content", "build"])
        .current_dir(repository)
        .env(CONTENT_DIR_ENV, folder.path())
        .env(GAME_DIR_ENV, game_dir)
        .env(SERVER_PAK_ENV, server_pak)
        .status()
        .expect("content-tool");
    assert!(status.success(), "{status}");
    let layout = ContentLayout::new(folder.path(), &build);
    let faults: Vec<String> = made_files(&layout)
        .iter()
        .filter_map(|file| {
            Some(format!(
                "{}: {}",
                file.key(),
                fault(file, &layout.path(file))?
            ))
        })
        .collect();
    assert!(faults.is_empty(), "{faults:#?}");
}
