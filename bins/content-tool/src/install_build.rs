// SPDX-License-Identifier: AGPL-3.0-or-later
//! The game install the commands read, checked against the pinned build before the first read.
//!
//! The pin is the SHA-256 of the official `Bin64/NewWorld.exe` (`config/client-build.toml`):
//! the readers of the game program hold addresses of that one file, and the program carries no
//! Steam build id of its own. The build id in the message comes from Steam's app manifest beside
//! the install, when there is one.

use std::cell::OnceCell;
use std::io::Read;
use std::path::{Path, PathBuf};

use nw_content::client_build::ClientBuild;
use sha2::{Digest, Sha256};

use crate::error::ToolError;
use crate::slayer_recipes::GAME_PROGRAM;

/// Steam's manifest of the game, from the install folder (`steamapps/common/<game>`).
const STEAM_MANIFEST: &str = "../../appmanifest_1063730.acf";
/// The manifest key of the installed build.
const STEAM_BUILD_KEY: &str = "\"buildid\"";
/// What the message shows for an install without a Steam manifest.
const UNKNOWN_BUILD: &str = "unknown";
/// Bytes read at a time.
const READ_CHUNK: usize = 1 << 20;

/// Why the install is not the one the content tool reads.
#[derive(Debug, thiserror::Error)]
pub enum InstallBuildError {
    /// The game program cannot be read.
    #[error("game program {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The client build file pins no game program.
    #[error("the client build file has no new_world_exe_sha256 for build {build}")]
    NoPin {
        /// The pinned build.
        build: String,
    },
    /// The install is another build.
    #[error(
        "this install is build {found}; this server needs build {needed} ({GAME_PROGRAM} has SHA-256 {found_sha256}, not {needed_sha256})"
    )]
    OtherBuild {
        /// The build Steam's manifest names.
        found: String,
        /// The pinned build.
        needed: String,
        /// The hash of the install's program.
        found_sha256: String,
        /// The pinned hash.
        needed_sha256: String,
    },
}

/// The build id Steam's app manifest `text` names.
fn steam_build(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(STEAM_BUILD_KEY))?;
    let value = line[STEAM_BUILD_KEY.len()..].trim().trim_matches('"');
    (!value.is_empty()).then(|| value.to_owned())
}

/// The SHA-256 of the file at `path`, lower-case hex.
fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut chunk = vec![0; READ_CHUNK];
    loop {
        match file.read(&mut chunk)? {
            0 => return Ok(hex::encode(hash.finalize())),
            read => hash.update(&chunk[..read]),
        }
    }
}

/// Checks that the install at `game_dir` is the build `expected`.
///
/// # Errors
///
/// Returns [`InstallBuildError`] when the game program cannot be read, is not pinned or is
/// another build's.
pub fn check(game_dir: &Path, expected: &ClientBuild) -> Result<(), InstallBuildError> {
    let Some(needed_sha256) = &expected.new_world_exe_sha256 else {
        return Err(InstallBuildError::NoPin {
            build: expected.steam_build_id.clone(),
        });
    };
    let path = game_dir.join(GAME_PROGRAM);
    let found_sha256 = sha256_of(&path).map_err(|source| InstallBuildError::Io { path, source })?;
    if found_sha256.eq_ignore_ascii_case(needed_sha256) {
        return Ok(());
    }
    Err(InstallBuildError::OtherBuild {
        found: std::fs::read_to_string(game_dir.join(STEAM_MANIFEST))
            .ok()
            .and_then(|text| steam_build(&text))
            .unwrap_or_else(|| UNKNOWN_BUILD.to_owned()),
        needed: expected.steam_build_id.clone(),
        found_sha256,
        needed_sha256: needed_sha256.clone(),
    })
}

/// The install folder a command was given, checked on its first use.
pub struct GameInstall {
    dir: Option<PathBuf>,
    expected: ClientBuild,
    checked: OnceCell<()>,
}

impl GameInstall {
    /// The install at `dir`, which must be the build `expected`.
    pub fn new(dir: Option<PathBuf>, expected: ClientBuild) -> Self {
        Self {
            dir,
            expected,
            checked: OnceCell::new(),
        }
    }

    /// True when a folder was given.
    pub const fn is_given(&self) -> bool {
        self.dir.is_some()
    }

    /// The install folder.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError::MissingGameDir`] when none was given, or [`InstallBuildError`] when
    /// it is not the pinned build.
    pub fn dir(&self) -> Result<&Path, ToolError> {
        let dir = self.dir.as_deref().ok_or(ToolError::MissingGameDir)?;
        if self.checked.get().is_none() {
            check(dir, &self.expected)?;
            self.checked.get_or_init(|| ());
        }
        Ok(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up install under `root`, with Steam's manifest of build `build`.
    fn install(root: &Path, build: &str, program: &[u8]) -> PathBuf {
        let game = root.join("steamapps/common/Game");
        std::fs::create_dir_all(game.join("Bin64")).unwrap();
        std::fs::write(game.join(GAME_PROGRAM), program).unwrap();
        std::fs::write(
            root.join("steamapps/appmanifest_1063730.acf"),
            format!("\"AppState\"\n{{\n\t\"buildid\"\t\t\"{build}\"\n}}\n"),
        )
        .unwrap();
        game
    }

    fn pinned(program: &[u8]) -> ClientBuild {
        ClientBuild {
            steam_build_id: "200".to_owned(),
            new_world_exe_sha256: Some(hex::encode(Sha256::digest(program))),
        }
    }

    #[test]
    fn the_pinned_program_passes() {
        let dir = tempfile::tempdir().unwrap();
        let game = install(dir.path(), "200", b"program");
        check(&game, &pinned(b"program")).unwrap();
    }

    #[test]
    fn another_build_names_both_builds() {
        let dir = tempfile::tempdir().unwrap();
        let game = install(dir.path(), "100", b"old program");
        let text = check(&game, &pinned(b"program")).unwrap_err().to_string();
        assert!(
            text.starts_with("this install is build 100; this server needs build 200"),
            "{text}"
        );
    }

    #[test]
    fn a_changed_program_without_a_manifest_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let game = install(dir.path(), "200", b"changed");
        std::fs::remove_file(dir.path().join("steamapps/appmanifest_1063730.acf")).unwrap();
        let text = check(&game, &pinned(b"program")).unwrap_err().to_string();
        assert!(text.contains("build unknown;"), "{text}");
    }

    #[test]
    fn an_install_is_given_or_missing() {
        let none = GameInstall::new(None, pinned(b"program"));
        assert!(matches!(none.dir(), Err(ToolError::MissingGameDir)));
    }
}
