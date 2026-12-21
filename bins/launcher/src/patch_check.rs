// SPDX-License-Identifier: GPL-3.0-or-later
//! Checks that the patched game copy (`BlightedNewWorld.exe`) is there and current. The launcher
//! never makes the copy and never writes into the game folder: the player runs
//! `scripts/patch-client.py`, which writes the copy and a record next to it. This module reads
//! the record and compares it with the files.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The official client. The launcher never starts it.
pub const OFFICIAL_EXE_NAME: &str = "NewWorld.exe";
/// The patched copy the launcher starts.
pub const PATCHED_EXE_NAME: &str = "BlightedNewWorld.exe";
/// The record the patch script writes next to the copy (`RECORD_NAME` in the script).
pub const PATCH_RECORD_NAME: &str = "BlightedNewWorld.patch.json";
/// The edit set this launcher needs: `PATCH_REVISION` of `scripts/patch-client.py`.
pub const PATCH_REVISION: u32 = 3;
/// How the player starts the patch script, from the folder with the source code.
pub const PATCH_COMMAND: &str = if cfg!(windows) {
    "py scripts\\patch-client.py"
} else {
    "python3 scripts/patch-client.py"
};
/// Whether the copy needs the script's AWS proxy edits on this system.
const NEEDS_AWS_PROXY: bool = cfg!(windows);
/// Bytes hashed at a time.
const HASH_CHUNK: usize = 1 << 20;

/// The size, time and hash of a file when the script made the copy.
#[derive(Debug, Deserialize)]
struct FileRecord {
    size: u64,
    mtime_ns: i128,
    sha256: String,
}

/// The part of the record that every revision has.
#[derive(Debug, Deserialize)]
struct RecordRevision {
    patch_revision: u32,
}

/// The record of [`PATCH_REVISION`].
#[derive(Debug, Deserialize)]
struct PatchRecord {
    aws_proxy: bool,
    official: FileRecord,
    patched: FileRecord,
}

/// What the check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchState {
    /// The copy is current.
    Current,
    /// A file time changed since the script ran; only its contents tell ([`full_state`]).
    Unread,
    /// The official exe is not next to the copy's place.
    NoGame,
    /// There is no copy.
    NoCopy,
    /// The copy has no readable record: an older launcher or script made it.
    NoRecord,
    /// The copy has the edits of an older script.
    OldPatch,
    /// The copy has the edits of a newer script than this launcher knows.
    OldLauncher,
    /// The copy was made for the other system: only Windows needs the AWS proxy edits.
    OtherSystem,
    /// The official exe changed after the copy was made.
    GameUpdated,
    /// The copy changed after the script made it.
    CopyChanged,
}

impl PatchState {
    /// The state word on the Options page.
    pub fn word(self) -> &'static str {
        match self {
            Self::Current => "patched",
            Self::Unread => "checked at play",
            Self::NoGame => "game missing",
            Self::NoCopy => "not patched",
            Self::NoRecord => "patch unknown",
            Self::OldPatch => "patch too old",
            Self::OldLauncher => "launcher too old",
            Self::OtherSystem => "patched for another system",
            Self::GameUpdated => "game updated",
            Self::CopyChanged => "copy changed",
        }
    }

    /// Why the game does not start, in one sentence.
    fn reason(self) -> &'static str {
        match self {
            Self::Current => "The patched copy of the game is current.",
            Self::Unread => "The files of the game were not read yet.",
            Self::NoGame => "NewWorld.exe is not in the folder of the Game path.",
            Self::NoCopy => "The game is not patched yet.",
            Self::NoRecord => {
                "The patched copy of the game is from an older launcher or patch script."
            }
            Self::OldPatch => "The patched copy of the game is too old for this launcher.",
            Self::OldLauncher => "This launcher is older than the patched copy of the game.",
            Self::OtherSystem => "The patched copy of the game was made for another system.",
            Self::GameUpdated => "The game was updated after it was patched.",
            Self::CopyChanged => "The patched copy of the game was changed after it was made.",
        }
    }

    /// What the player does about it, for the copy at `patched`.
    fn remedy(self, patched: &Path) -> String {
        match self {
            Self::NoGame => {
                "Install New World in Steam, then press Find Paths in Options.".to_owned()
            }
            Self::OldLauncher => {
                "Get the newest source code and build the launcher again.".to_owned()
            }
            _ => {
                let folder = patched.parent().unwrap_or(patched).display();
                format!(
                    "Open a terminal in the folder with the source code and run: \
                     {PATCH_COMMAND} \"{folder}\""
                )
            }
        }
    }
}

/// Why the launcher does not start the game copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchError {
    /// What the check found.
    pub state: PatchState,
    /// The path of the copy.
    pub patched: PathBuf,
}

impl fmt::Display for PatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (reason, remedy) = (self.state.reason(), self.state.remedy(&self.patched));
        write!(formatter, "{reason} {remedy}")
    }
}

impl std::error::Error for PatchError {}

/// The official exe next to the patched copy at `patched`.
pub fn official_exe_for(patched: &Path) -> PathBuf {
    patched.with_file_name(OFFICIAL_EXE_NAME)
}

/// Whether `path` names the patched copy, so the launcher never starts the retail exe.
pub fn is_patched_copy(path: &Path) -> bool {
    path.file_name() == Some(std::ffi::OsStr::new(PATCHED_EXE_NAME))
}

/// How a file compares with its record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileMatch {
    Same,
    Different,
    /// The size fits, the time does not, and the contents were not read.
    Unread,
}

/// The SHA-256 of the file at `path`, as hex.
fn file_sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0; HASH_CHUNK];
    loop {
        let length = file.read(&mut chunk)?;
        if length == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&chunk[..length]);
    }
}

/// The modified time of a file in nanoseconds since 1970; none before that.
fn mtime_ns(facts: &std::fs::Metadata) -> Option<i128> {
    let since = facts.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    i128::try_from(since.as_nanos()).ok()
}

/// Compares the file at `path` with `record`. The contents are read only when the size fits and
/// the time does not, and only with `read_contents`.
fn compare(path: &Path, record: &FileRecord, read_contents: bool) -> FileMatch {
    let Ok(facts) = std::fs::metadata(path) else {
        return FileMatch::Different;
    };
    if facts.len() != record.size {
        FileMatch::Different
    } else if mtime_ns(&facts) == Some(record.mtime_ns) {
        FileMatch::Same
    } else if !read_contents {
        FileMatch::Unread
    } else if file_sha256(path).is_ok_and(|hash| hash == record.sha256) {
        FileMatch::Same
    } else {
        FileMatch::Different
    }
}

fn state(patched: &Path, aws_proxy: bool, read_contents: bool) -> PatchState {
    let official = official_exe_for(patched);
    if !official.is_file() {
        return PatchState::NoGame;
    }
    if !patched.is_file() {
        return PatchState::NoCopy;
    }
    let Ok(text) = std::fs::read_to_string(patched.with_file_name(PATCH_RECORD_NAME)) else {
        return PatchState::NoRecord;
    };
    match serde_json::from_str::<RecordRevision>(&text) {
        Err(_) => return PatchState::NoRecord,
        Ok(record) if record.patch_revision < PATCH_REVISION => return PatchState::OldPatch,
        Ok(record) if record.patch_revision > PATCH_REVISION => return PatchState::OldLauncher,
        Ok(_) => {}
    }
    let Ok(record) = serde_json::from_str::<PatchRecord>(&text) else {
        return PatchState::NoRecord;
    };
    if record.aws_proxy != aws_proxy {
        return PatchState::OtherSystem;
    }
    let game = compare(&official, &record.official, read_contents);
    if game == FileMatch::Different {
        return PatchState::GameUpdated;
    }
    match compare(patched, &record.patched, read_contents) {
        FileMatch::Different => PatchState::CopyChanged,
        FileMatch::Same if game == FileMatch::Same => PatchState::Current,
        _ => PatchState::Unread,
    }
}

/// The state of the copy at `patched` from the record and the file sizes and times, fast enough
/// for each draw of the page.
pub fn quick_state(patched: &Path) -> PatchState {
    state(patched, NEEDS_AWS_PROXY, false)
}

/// The state of the copy at `patched`; it reads a file whose time changed, so it is never
/// [`PatchState::Unread`].
pub fn full_state(patched: &Path) -> PatchState {
    state(patched, NEEDS_AWS_PROXY, true)
}

/// Refuses a copy at `patched` that is not current.
///
/// # Errors
/// What is wrong and what the player does about it.
pub fn require_current(patched: &Path) -> Result<(), PatchError> {
    match full_state(patched) {
        PatchState::Current => Ok(()),
        state => Err(PatchError {
            state,
            patched: patched.to_path_buf(),
        }),
    }
}

/// Stand-in game files for the tests of this crate.
#[cfg(test)]
pub(crate) mod test_game {
    use super::*;

    pub(crate) const OFFICIAL: &[u8] = b"official game";
    pub(crate) const PATCHED: &[u8] = b"patched game!";

    fn file_json(path: &Path) -> serde_json::Value {
        let facts = std::fs::metadata(path).expect("facts");
        serde_json::json!({
            "size": facts.len(),
            "mtime_ns": u64::try_from(mtime_ns(&facts).expect("time")).expect("time"),
            "sha256": file_sha256(path).expect("hash"),
        })
    }

    /// Writes the record of the files now there, as the script does.
    pub(crate) fn write_record(patched: &Path, revision: u32, aws_proxy: bool) {
        let record = serde_json::json!({
            "patch_revision": revision,
            "aws_proxy": aws_proxy,
            "official": file_json(&official_exe_for(patched)),
            "patched": file_json(patched),
        });
        std::fs::write(
            patched.with_file_name(PATCH_RECORD_NAME),
            record.to_string(),
        )
        .expect("record");
    }

    /// A patched game in `dir`: both exes and a current record. Returns the copy's path.
    pub(crate) fn patched_game(dir: &Path) -> PathBuf {
        let patched = dir.join(PATCHED_EXE_NAME);
        std::fs::write(official_exe_for(&patched), OFFICIAL).expect("official");
        std::fs::write(&patched, PATCHED).expect("copy");
        write_record(&patched, PATCH_REVISION, NEEDS_AWS_PROXY);
        patched
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::test_game::{OFFICIAL, PATCHED, patched_game, write_record};
    use super::*;

    /// The patch script, for the values both sides hold.
    const PATCH_SCRIPT: &str = include_str!("../../../scripts/patch-client.py");

    fn game() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("dir");
        let patched = patched_game(dir.path());
        (dir, patched)
    }

    /// Writes `contents` to `path` with a time that no record has.
    fn rewrite(path: &Path, contents: &[u8]) {
        std::fs::write(path, contents).expect("write");
        File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(SystemTime::now() + Duration::from_secs(60)))
            .expect("time");
    }

    fn assert_state(patched: &Path, expected: PatchState) {
        assert_eq!(quick_state(patched), expected, "quick");
        assert_eq!(full_state(patched), expected, "full");
    }

    #[test]
    fn the_script_and_the_launcher_hold_the_same_values() {
        for line in [
            format!("PATCH_REVISION = {PATCH_REVISION}"),
            format!("RECORD_NAME = \"{PATCH_RECORD_NAME}\""),
            format!("PATCHED_NAME = \"{PATCHED_EXE_NAME}\""),
            format!("AWS_PROXY_PORT = {}", crate::aws_proxy::AWS_PROXY_PORT),
        ] {
            assert!(PATCH_SCRIPT.lines().any(|found| found == line), "{line}");
        }
    }

    #[test]
    fn a_fresh_copy_is_current() {
        let (_dir, patched) = game();
        assert_state(&patched, PatchState::Current);
        assert_eq!(require_current(&patched), Ok(()));
    }

    #[test]
    fn missing_files_are_named() {
        let (_dir, patched) = game();
        let record = patched.with_file_name(PATCH_RECORD_NAME);
        std::fs::remove_file(&record).expect("remove");
        assert_state(&patched, PatchState::NoRecord);
        std::fs::remove_file(&patched).expect("remove");
        assert_state(&patched, PatchState::NoCopy);
        std::fs::remove_file(official_exe_for(&patched)).expect("remove");
        assert_state(&patched, PatchState::NoGame);
    }

    #[test]
    fn a_broken_record_counts_as_none() {
        let (_dir, patched) = game();
        let record = patched.with_file_name(PATCH_RECORD_NAME);
        for text in ["", "{", "[]", "{\"patch_revision\": 3}"] {
            std::fs::write(&record, text).expect("record");
            assert_state(&patched, PatchState::NoRecord);
        }
    }

    #[test]
    fn another_revision_is_refused_both_ways() {
        let (_dir, patched) = game();
        write_record(&patched, PATCH_REVISION - 1, NEEDS_AWS_PROXY);
        assert_state(&patched, PatchState::OldPatch);
        write_record(&patched, PATCH_REVISION + 1, NEEDS_AWS_PROXY);
        assert_state(&patched, PatchState::OldLauncher);
        let record = patched.with_file_name(PATCH_RECORD_NAME);
        std::fs::write(record, "{\"patch_revision\": 99, \"other\": 1}").expect("record");
        assert_state(&patched, PatchState::OldLauncher);
    }

    #[test]
    fn windows_needs_the_proxy_edits_and_linux_must_not_have_them() {
        let (_dir, patched) = game();
        for windows in [true, false] {
            write_record(&patched, PATCH_REVISION, windows);
            assert_eq!(state(&patched, windows, true), PatchState::Current);
            assert_eq!(state(&patched, !windows, true), PatchState::OtherSystem);
        }
    }

    #[test]
    fn a_game_update_makes_the_copy_old() {
        let (_dir, patched) = game();
        rewrite(&official_exe_for(&patched), b"a longer official game");
        assert_state(&patched, PatchState::GameUpdated);
    }

    #[test]
    fn a_changed_copy_is_refused() {
        let (_dir, patched) = game();
        rewrite(&patched, b"short");
        assert_state(&patched, PatchState::CopyChanged);
    }

    #[test]
    fn a_new_time_is_settled_by_the_contents() {
        let (_dir, patched) = game();
        let official = official_exe_for(&patched);
        rewrite(&official, OFFICIAL);
        rewrite(&patched, PATCHED);
        assert_eq!(quick_state(&patched), PatchState::Unread);
        assert_eq!(full_state(&patched), PatchState::Current);
        rewrite(&patched, b"patched game?");
        assert_eq!(quick_state(&patched), PatchState::Unread);
        assert_eq!(full_state(&patched), PatchState::CopyChanged);
        rewrite(&official, b"official Game");
        assert_eq!(full_state(&patched), PatchState::GameUpdated);
    }

    #[test]
    fn the_refusal_names_the_command_and_the_folder() {
        let (dir, patched) = game();
        std::fs::remove_file(&patched).expect("remove");
        let text = require_current(&patched).expect_err("no copy").to_string();
        assert!(text.starts_with("The game is not patched yet."), "{text}");
        let command = format!("{PATCH_COMMAND} \"{}\"", dir.path().display());
        assert!(text.ends_with(&command), "{text}");
    }

    #[test]
    fn a_missing_game_or_an_old_launcher_does_not_ask_for_the_script() {
        for state in [PatchState::NoGame, PatchState::OldLauncher] {
            let error = PatchError {
                state,
                patched: PathBuf::from("Bin64").join(PATCHED_EXE_NAME),
            };
            assert!(!error.to_string().contains(PATCH_COMMAND), "{error}");
        }
    }

    #[test]
    fn only_the_patched_name_is_the_copy() {
        assert!(is_patched_copy(Path::new("/x/Bin64/BlightedNewWorld.exe")));
        assert!(!is_patched_copy(Path::new("/x/Bin64/NewWorld.exe")));
        assert!(!is_patched_copy(Path::new("")));
    }
}
