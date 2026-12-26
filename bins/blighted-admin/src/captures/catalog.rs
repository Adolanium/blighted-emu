// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sessions under the captures folder (admin tools spec section 4.4): every `ledger.bin`,
//! every ledger attached to a saved Discord post (`<name>ledger-<hash>.bin`) and every other file
//! that starts with the ledger bytes, with the name and start time of its `metadata.json` and, for
//! a shared session, the title of the saved Discord post that holds its archive or ledger.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use nw_capture::LEDGER_MAGIC;
use serde::{Deserialize, Serialize};

use crate::settings::inside_fence;

/// File name of a ledger.
pub const LEDGER_FILE: &str = "ledger.bin";
/// End of the original name of a ledger attached to a saved Discord post (`ledger`,
/// `opr_ledger`, `roads-windsward-20261001-0610-ledger`).
const ATTACHED_LEDGER_NAME_END: &str = "ledger";
/// Separator before the hash a saved Discord post adds to an attachment's name.
const ATTACHMENT_HASH_SEPARATOR: char = '-';
/// End of the file name of a ledger.
const LEDGER_END: &str = ".bin";
/// Name ends of the many small text files of the captures, never a ledger: not opened by a search.
const TEXT_FILE_EXTENSIONS: [&str; 3] = ["body", "json", "jsonl"];
/// File name of the capture tool's session facts.
pub const METADATA_FILE: &str = "metadata.json";
/// Folder of the unpacked open-world sessions in the captures folder (one folder per archive).
pub const OPEN_WORLD_DIR: &str = "ow captures extracted";
/// End of a saved Discord post's file folder.
const POST_FOLDER_END: &str = ".html_Files";
/// Separator of the server, channel and post title in a saved Discord post's name.
const POST_NAME_SEPARATOR: &str = " - ";
/// Parts of a saved Discord post's name: server, channel, title.
const POST_NAME_PARTS: usize = 3;
/// Folder of the sessions that are not retail (a test server, our own server): never proof.
pub const NOT_RETAIL_DIR: &str = "Not Retail Captures";
/// Name part of a session recorded on a test server, not retail.
const NOT_RETAIL_NAME: &str = "not-live-retail";
/// Deepest folder searched below the captures folder.
const MAX_DEPTH: usize = 10;

/// One recorded session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionEntry {
    /// The ledger path relative to the captures folder, with `/`.
    pub id: String,
    /// The ledger file.
    #[serde(skip)]
    pub path: PathBuf,
    /// Ledger bytes.
    pub bytes: u64,
    /// `metadata.json` `name`.
    pub name: Option<String>,
    /// `metadata.json` `started_at_utc`.
    pub started_at: Option<String>,
    /// Title of the Discord post that holds its archive.
    pub post_title: Option<String>,
    /// False for a session that is not retail: under [`NOT_RETAIL_DIR`] or named
    /// [`NOT_RETAIL_NAME`].
    pub retail: bool,
}

/// True unless the session `id` (its parts joined by `/`) is marked as not retail.
pub fn is_retail(id: &str) -> bool {
    !id.split('/').any(|part| part == NOT_RETAIL_DIR)
        && !id.to_lowercase().contains(NOT_RETAIL_NAME)
}

#[derive(Deserialize)]
struct Metadata {
    name: Option<String>,
    started_at_utc: Option<String>,
}

/// Every ledger under `captures_dir`, sorted by id; a link out of `fence` is not followed.
/// Unreadable folders and files are skipped with a warning.
pub fn scan(
    captures_dir: &Path,
    discord_dir: &Path,
    fence: Option<&[PathBuf]>,
) -> Vec<SessionEntry> {
    let titles = post_titles(discord_dir);
    let discord_folder = discord_dir.strip_prefix(captures_dir).ok();
    let (ledgers, _) = ledger_files(
        captures_dir,
        LedgerSearch {
            fence,
            budget: EVERY_ENTRY,
        },
    );
    let mut sessions: Vec<SessionEntry> = ledgers
        .into_iter()
        .filter_map(|path| {
            let relative = path.strip_prefix(captures_dir).ok()?;
            let parts: Vec<String> = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            let bytes = std::fs::metadata(&path).ok()?.len();
            let metadata = read_metadata(&path);
            let post_title = match parts.as_slice() {
                [open_world, stem, ..] if open_world == OPEN_WORLD_DIR => titles.get(stem).cloned(),
                [.., post, _]
                    if discord_folder.is_some_and(|folder| relative.starts_with(folder)) =>
                {
                    post_title(post)
                }
                _ => None,
            };
            let id = parts.join("/");
            Some(SessionEntry {
                retail: is_retail(&id),
                id,
                bytes,
                name: metadata.as_ref().and_then(|facts| facts.name.clone()),
                started_at: metadata.and_then(|facts| facts.started_at_utc),
                post_title,
                path,
            })
        })
        .collect();
    sessions.sort_by(|left, right| left.id.cmp(&right.id));
    sessions
}

/// The sessions whose id, name or post title holds `query` (any case); all for an empty one.
/// Sessions that are not retail are left out unless `with_non_retail`.
pub fn search<'a>(
    sessions: &'a [SessionEntry],
    query: &str,
    with_non_retail: bool,
) -> Vec<&'a SessionEntry> {
    let query = query.to_lowercase();
    sessions
        .iter()
        .filter(|entry| with_non_retail || entry.retail)
        .filter(|entry| {
            [
                Some(&entry.id),
                entry.name.as_ref(),
                entry.post_title.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(|text| text.to_lowercase().contains(&query))
        })
        .collect()
}

/// Where a ledger search may go, and how much it may read.
#[derive(Debug, Clone, Copy)]
pub struct LedgerSearch<'a> {
    /// The real folders a link may lead into; `None` follows every link (a folder of the admin
    /// config).
    pub fence: Option<&'a [PathBuf]>,
    /// The most folder entries read; the search stops after them.
    pub budget: usize,
}

/// A search budget with no end.
const EVERY_ENTRY: usize = usize::MAX;

/// The ledger files below `dir`, and true when the search stopped at its budget.
pub fn ledger_files(dir: &Path, search: LedgerSearch<'_>) -> (Vec<PathBuf>, bool) {
    let mut found = Vec::new();
    let mut left = search.budget;
    let stopped = find_ledgers(dir, 0, search.fence, &mut left, &mut found);
    (found, stopped)
}

/// Adds the ledgers below `dir` to `found`; true when `left` ran out first.
fn find_ledgers(
    dir: &Path,
    depth: usize,
    fence: Option<&[PathBuf]>,
    left: &mut usize,
    found: &mut Vec<PathBuf>,
) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(dir = %dir.display(), %error, "folder skipped");
            return false;
        }
    };
    for entry in entries.flatten() {
        let Some(rest) = left.checked_sub(1) else {
            return true;
        };
        *left = rest;
        let path = entry.path();
        if !inside_fence(&path, fence) {
            continue;
        }
        // `metadata` follows links, as `find -L` of `just capture-check`.
        let Ok(kind) = std::fs::metadata(&path) else {
            continue;
        };
        if kind.is_dir() {
            if find_ledgers(&path, depth + 1, fence, left, found) {
                return true;
            }
        } else if is_ledger_file(&entry.file_name().to_string_lossy()) || starts_as_a_ledger(&path)
        {
            found.push(path);
        }
    }
    false
}

/// `ledger.bin`, or an attached ledger as a saved Discord post names it: the original name,
/// which ends in `ledger`, then `-<hex hash>.bin`.
fn is_ledger_file(name: &str) -> bool {
    name == LEDGER_FILE
        || name
            .strip_suffix(LEDGER_END)
            .and_then(|stem| stem.rsplit_once(ATTACHMENT_HASH_SEPARATOR))
            .is_some_and(|(original, hash)| {
                original.ends_with(ATTACHED_LEDGER_NAME_END)
                    && !hash.is_empty()
                    && hash.chars().all(|letter| letter.is_ascii_hexdigit())
            })
}

/// True for a file of any name, except a [`TEXT_FILE_EXTENSIONS`] one, that starts with the
/// ledger bytes (`windsward-ledger.bin-cc76` came out of a `.zst` file).
fn starts_as_a_ledger(path: &Path) -> bool {
    if path
        .extension()
        .is_some_and(|end| TEXT_FILE_EXTENSIONS.iter().any(|text| end == *text))
    {
        return false;
    }
    let mut head = [0; LEDGER_MAGIC.len()];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut head))
        .is_ok_and(|()| head == LEDGER_MAGIC)
}

/// `metadata.json` beside the ledger, else in the folder above (sessions with a `dtls` folder).
fn read_metadata(ledger: &Path) -> Option<Metadata> {
    let folder = ledger.parent()?;
    [Some(folder), folder.parent()]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(METADATA_FILE))
        .find(|file| file.is_file())
        .and_then(|file| {
            let bytes = std::fs::read(&file).ok()?;
            serde_json::from_slice(&bytes)
                .inspect_err(|error| {
                    tracing::warn!(file = %file.display(), %error, "metadata skipped");
                })
                .ok()
        })
}

/// Archive stem to post title, from the saved posts' file folders.
fn post_titles(discord_dir: &Path) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    let Ok(posts) = std::fs::read_dir(discord_dir) else {
        return titles;
    };
    for post in posts.flatten() {
        let folder = post.file_name().to_string_lossy().into_owned();
        let Some(title) = post_title(&folder) else {
            continue;
        };
        let Ok(files) = std::fs::read_dir(post.path()) else {
            continue;
        };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if let Some((stem, _)) = name.rsplit_once('.') {
                titles.insert(stem.to_owned(), title.clone());
            }
        }
    }
    titles
}

/// `<server> - <channel> - <title> [<n>].html_Files` to `<title>`.
fn post_title(folder: &str) -> Option<String> {
    let name = folder.strip_suffix(POST_FOLDER_END)?;
    let name = name
        .splitn(POST_NAME_PARTS, POST_NAME_SEPARATOR)
        .nth(POST_NAME_PARTS - 1)
        .unwrap_or(name);
    let title = match name.rsplit_once(" [") {
        Some((title, number)) if number.ends_with(']') => title,
        _ => name,
    };
    Some(title.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEDGER_BYTES: &[u8] = b"NWDL";

    fn ledger(dir: &Path, folder: &str) -> PathBuf {
        let folder = dir.join(folder);
        std::fs::create_dir_all(&folder).expect("dir");
        std::fs::write(folder.join(LEDGER_FILE), LEDGER_BYTES).expect("ledger");
        folder
    }

    #[test]
    fn sessions_are_found_with_their_metadata() {
        let root = tempfile::tempdir().expect("dir");
        let captures = root.path().join("captures");
        let folder = ledger(&captures, "Craft-Orbs");
        std::fs::write(
            folder.join(METADATA_FILE),
            r#"{"name":"Craft orbs","started_at_utc":"2026-10-01T10:00:00Z","id":"x"}"#,
        )
        .expect("metadata");
        ledger(&captures, "side-quests/zone/session/dtls");
        let sessions = scan(&captures, &root.path().join("discord"), None);
        let found: Vec<(&str, Option<&str>, u64)> = sessions
            .iter()
            .map(|entry| (entry.id.as_str(), entry.name.as_deref(), entry.bytes))
            .collect();
        assert_eq!(
            found,
            vec![
                ("Craft-Orbs/ledger.bin", Some("Craft orbs"), 4),
                ("side-quests/zone/session/dtls/ledger.bin", None, 4),
            ]
        );
        assert_eq!(
            sessions[0].started_at.as_deref(),
            Some("2026-10-01T10:00:00Z")
        );
    }

    #[test]
    fn metadata_in_the_parent_of_a_dtls_folder_counts() {
        let root = tempfile::tempdir().expect("dir");
        let captures = root.path().join("captures");
        ledger(&captures, "run/dtls");
        std::fs::write(
            captures.join("run").join(METADATA_FILE),
            r#"{"name":"Run"}"#,
        )
        .expect("metadata");
        let sessions = scan(&captures, &root.path().join("discord"), None);
        assert_eq!(sessions[0].name.as_deref(), Some("Run"));
    }

    #[test]
    fn a_bad_metadata_file_keeps_the_session_without_a_name() {
        let root = tempfile::tempdir().expect("dir");
        let captures = root.path().join("captures");
        let folder = ledger(&captures, "broken");
        std::fs::write(folder.join(METADATA_FILE), b"{not json").expect("metadata");
        let sessions = scan(&captures, &root.path().join("discord"), None);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].name, None);
    }

    #[test]
    fn an_open_world_session_gets_its_post_title() {
        let root = tempfile::tempdir().expect("dir");
        let captures = root.path().join("captures");
        ledger(&captures, "ow captures extracted/run-1-abc/run_1/dtls");
        let post = root
            .path()
            .join("discord")
            .join("Example Server - captures - Gorgon raid - part 2 [123].html_Files");
        std::fs::create_dir_all(&post).expect("dir");
        std::fs::write(post.join("run-1-abc.rar"), b"archive").expect("archive");
        std::fs::write(post.join("style.css"), b"").expect("page file");
        let sessions = scan(&captures, &root.path().join("discord"), None);
        assert_eq!(
            sessions[0].post_title.as_deref(),
            Some("Gorgon raid - part 2")
        );
    }

    #[test]
    fn a_ledger_attached_to_a_saved_post_is_found_with_its_post_title() {
        let root = tempfile::tempdir().expect("dir");
        let captures = root.path().join("captures");
        let discord = captures.join("posts");
        let post = discord.join("Example Server - captures - Bow cap [456].html_Files");
        std::fs::create_dir_all(&post).expect("dir");
        let ledgers = [
            "ledger-0123abcd.bin",
            "opr_ledger-4567cdef.bin",
            "roads-zone-20261001-0610-ledger-89ab0123.bin",
        ];
        for name in ledgers {
            std::fs::write(post.join(name), LEDGER_BYTES).expect("ledger");
        }
        for name in [
            "ledgers.bin.css",
            "notes-0123abcd.bin",
            "ledger-notahash.bin",
            "ledger.bin.bak",
        ] {
            std::fs::write(post.join(name), b"").expect("page file");
        }
        let sessions = scan(&captures, &discord, None);
        let found: Vec<(String, Option<&str>)> = sessions
            .iter()
            .map(|entry| (entry.id.clone(), entry.post_title.as_deref()))
            .collect();
        let folder = "posts/Example Server - captures - Bow cap [456].html_Files";
        let expected: Vec<(String, Option<&str>)> = ledgers
            .iter()
            .map(|name| (format!("{folder}/{name}"), Some("Bow cap")))
            .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn a_ledger_with_another_name_is_found_by_its_first_bytes() {
        let root = tempfile::tempdir().expect("dir");
        let captures = root.path().join("captures");
        std::fs::create_dir_all(&captures).expect("dir");
        let found_name = "windsward-ledger.bin-cc767a80";
        for (name, bytes) in [
            (found_name, LEDGER_BYTES),
            ("states.jsonl", LEDGER_BYTES),
            ("other-ledger.bin-cc767a80", b"PK\x03\x04".as_slice()),
            ("short-ledger.bin-cc767a80", b"NW".as_slice()),
        ] {
            std::fs::write(captures.join(name), bytes).expect("file");
        }
        let sessions = scan(&captures, &root.path().join("discord"), None);
        let found: Vec<&str> = sessions.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(found, vec![found_name]);
    }

    #[test]
    fn the_search_matches_name_and_title() {
        let entry = |id: &str, name: Option<&str>, title: Option<&str>| SessionEntry {
            id: id.to_owned(),
            path: PathBuf::from(id),
            bytes: 0,
            name: name.map(str::to_owned),
            started_at: None,
            post_title: title.map(str::to_owned),
            retail: is_retail(id),
        };
        let sessions = vec![
            entry("a/ledger.bin", Some("Training Dummy"), None),
            entry("b/ledger.bin", None, Some("Gorgon raid")),
            entry("catacombs/ledger.bin", None, None),
        ];
        let ids = |query: &str| -> Vec<String> {
            search(&sessions, query, false)
                .into_iter()
                .map(|entry| entry.id.clone())
                .collect()
        };
        assert_eq!(ids("dummy"), vec!["a/ledger.bin"]);
        assert_eq!(ids("GORGON"), vec!["b/ledger.bin"]);
        assert_eq!(ids("catacombs"), vec!["catacombs/ledger.bin"]);
        assert_eq!(ids("").len(), 3);
    }

    #[test]
    fn sessions_not_from_retail_are_marked_and_hidden_unless_asked() {
        assert!(is_retail("ow captures extracted/run-01/ledger.bin"));
        assert!(!is_retail("Not Retail Captures/run-02/ledger.bin"));
        assert!(!is_retail("own/test-NOT-LIVE-RETAIL-01/ledger.bin"));
        let entry = |id: &str| SessionEntry {
            id: id.to_owned(),
            path: PathBuf::from(id),
            bytes: 0,
            name: None,
            started_at: None,
            post_title: None,
            retail: is_retail(id),
        };
        let sessions = vec![
            entry("own/run-01/ledger.bin"),
            entry("Not Retail Captures/run-02/ledger.bin"),
        ];
        assert_eq!(search(&sessions, "", false).len(), 1);
        assert_eq!(search(&sessions, "", true).len(), 2);
    }
}
