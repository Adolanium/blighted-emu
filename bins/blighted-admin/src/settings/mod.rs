// SPDX-License-Identifier: AGPL-3.0-or-later
//! The folder settings: the allowed roots of `[folders]`, the checks every folder path passes
//! before the site lists or uses it, and what a folder holds. A path is used only when it is
//! absolute, names no `.` or `..` part, reads as UTF-8, and its real place (every link
//! followed) is a folder inside an allowed root with no hidden folder below the root. Only
//! folder names and counts leave the server, never what a file holds.

pub mod api;

use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use nw_db::FolderKind;
use serde::Serialize;

use crate::captures::catalog::{LedgerSearch, ledger_files};
use crate::coverage::judge::run_folders;

/// The capture index file name; it sits in the captures folder or one folder up.
pub const CAPTURE_INDEX_FILE: &str = "capture-index.tsv";
/// The most folder entries the count of the open folder looks at; a larger folder shows
/// "at least".
pub const COUNT_LIMIT: usize = 400_000;
/// The most folder entries the count of each listed sub-folder looks at.
pub const LISTED_COUNT_LIMIT: usize = 5_000;
/// The most sub-folders one listing shows.
const LIST_LIMIT: usize = 500;
/// The path parts that name this folder and the one above.
const CURRENT_PART: &str = ".";
const PARENT_PART: &str = "..";
/// The first character of a hidden folder name.
const HIDDEN_PREFIX: char = '.';

/// Why a folder path is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FolderError {
    /// Not a full path, or a `.` or `..` part.
    #[error("use a full folder path with no . or .. parts")]
    NotPlain,
    /// A hidden folder (its name starts with a dot) below the root.
    #[error("hidden folders cannot be picked")]
    Hidden,
    /// The folder does not exist or cannot be read.
    #[error("this folder does not exist or cannot be read")]
    Missing,
    /// Not a folder.
    #[error("this is not a folder")]
    NotFolder,
    /// Its real place is outside every allowed root.
    #[error("this folder is outside the allowed folders")]
    Outside,
    /// Its real place does not read as UTF-8.
    #[error("this folder name has characters the site cannot show")]
    NotUtf8,
}

/// The allowed roots, each at its real place.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Roots(Vec<PathBuf>);

impl Roots {
    /// The roots of `paths` at their real places; a root that is missing or not a folder is
    /// left out with a warning.
    pub fn new(paths: &[PathBuf]) -> Self {
        Self(
            paths
                .iter()
                .filter_map(|path| match std::fs::canonicalize(path) {
                    Ok(real) if real.is_dir() => Some(real),
                    _ => {
                        tracing::warn!(root = %path.display(), "folder root is not a folder: left out");
                        None
                    }
                })
                .collect(),
        )
    }

    /// The roots.
    pub fn paths(&self) -> &[PathBuf] {
        &self.0
    }

    /// The roots as a fence for the folder readers.
    pub fn fence(&self) -> Option<&[PathBuf]> {
        Some(&self.0)
    }

    /// The real place of `wanted` when every check passes.
    ///
    /// # Errors
    ///
    /// The [`FolderError`] of the first check that fails.
    pub fn check(&self, wanted: &str) -> Result<PathBuf, FolderError> {
        let path = Path::new(wanted);
        // `Path::components` drops `.` parts, so the text is split here.
        if !path.is_absolute()
            || wanted
                .split(MAIN_SEPARATOR)
                .any(|part| part == CURRENT_PART || part == PARENT_PART)
        {
            return Err(FolderError::NotPlain);
        }
        let real = std::fs::canonicalize(path).map_err(|_| FolderError::Missing)?;
        let below = self
            .0
            .iter()
            .find_map(|root| real.strip_prefix(root).ok())
            .ok_or(FolderError::Outside)?;
        if below.components().any(|part| {
            part.as_os_str()
                .to_str()
                .is_some_and(|name| name.starts_with(HIDDEN_PREFIX))
        }) {
            return Err(FolderError::Hidden);
        }
        if !real.is_dir() {
            return Err(FolderError::NotFolder);
        }
        if real.to_str().is_none() {
            return Err(FolderError::NotUtf8);
        }
        Ok(real)
    }

    /// The folder above `folder` when it is inside a root too.
    pub fn parent(&self, folder: &Path) -> Option<PathBuf> {
        let parent = folder.parent()?;
        self.0
            .iter()
            .any(|root| parent.starts_with(root))
            .then(|| parent.to_path_buf())
    }

    /// The folders right below `folder` that pass every check, by name; hidden ones and names
    /// that are not UTF-8 are left out.
    pub fn children(&self, folder: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return Vec::new();
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| !name.starts_with(HIDDEN_PREFIX))
            })
            .filter_map(|entry| entry.path().to_str().and_then(|path| self.check(path).ok()))
            .take(LIST_LIMIT)
            .collect();
        children.sort();
        children.dedup();
        children
    }
}

/// True when `path` is no link, or a link whose real place is inside a folder of `fence`;
/// always true without a fence (a folder of the admin config). The folder readers call it on
/// each entry, so a link inside a picked folder never leads out of the roots.
pub fn inside_fence(path: &Path, fence: Option<&[PathBuf]>) -> bool {
    let Some(roots) = fence else {
        return true;
    };
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return true;
    }
    std::fs::canonicalize(path).is_ok_and(|real| roots.iter().any(|root| real.starts_with(root)))
}

/// What a folder holds for one use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Holds {
    /// True when the folder can be picked for the use.
    pub usable: bool,
    /// What it holds, in plain words.
    pub text: String,
    /// The capture index found with a captures folder.
    #[serde(skip)]
    pub capture_index: Option<PathBuf>,
}

/// Digits in one group of a long number.
const DIGIT_GROUP: usize = 3;

/// `count` with a comma between groups of three digits.
fn grouped(count: usize) -> String {
    let digits = count.to_string();
    let mut text = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(DIGIT_GROUP) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// `count` and `noun`, with an s when it is not one, and "at least" when the count stopped.
fn counted(count: usize, stopped: bool, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    let least = if stopped { "at least " } else { "" };
    format!("{least}{} {noun}{plural}", grouped(count))
}

/// The capture index of a captures folder: in it, or one folder up.
pub fn capture_index_of(folder: &Path) -> Option<PathBuf> {
    [Some(folder), folder.parent()]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(CAPTURE_INDEX_FILE))
        .find(|path| path.is_file())
}

/// What `folder` holds for `kind`; the recordings count looks at `budget` folder entries at most
/// and follows no link out of `fence` (it reads the disk: call it off the request threads).
pub fn holds(kind: FolderKind, folder: &Path, fence: Option<&[PathBuf]>, budget: usize) -> Holds {
    match kind {
        FolderKind::Captures => {
            let (found, stopped) = ledger_files(folder, LedgerSearch { fence, budget });
            let count = found.len();
            let capture_index = capture_index_of(folder);
            let recordings = counted(count, stopped, "recording");
            let text = match (count, stopped, capture_index.is_some()) {
                (0, true, _) => "A large folder: open it to count its recordings.".to_owned(),
                (0, false, _) => "No recordings here.".to_owned(),
                (_, _, true) => format!("{recordings}, capture index found."),
                (_, _, false) => format!(
                    "{recordings}, no capture index here or one folder up (Coverage stays off)."
                ),
            };
            Holds {
                usable: count > 0,
                text,
                capture_index,
            }
        }
        FolderKind::JudgeRuns => {
            let runs = run_folders(folder, fence).len();
            Holds {
                usable: runs > 0,
                text: format!("{} found.", counted(runs, false, "retail-bot run")),
                capture_index: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::captures::catalog::LEDGER_FILE;

    struct Tree {
        _dir: tempfile::TempDir,
        root: PathBuf,
        outside: PathBuf,
    }

    /// root/a/b/ledger.bin, root/runs/r1/report.tsv, and outside/ next to root.
    fn tree() -> Tree {
        let dir = tempfile::tempdir().expect("dir");
        let base = std::fs::canonicalize(dir.path()).expect("real");
        let root = base.join("root");
        std::fs::create_dir_all(root.join("a").join("b")).expect("a/b");
        std::fs::write(root.join("a").join("b").join(LEDGER_FILE), b"x").expect("ledger");
        std::fs::create_dir_all(root.join("runs").join("r1")).expect("runs");
        std::fs::write(root.join("runs").join("r1").join("report.tsv"), b"x").expect("report");
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).expect("outside");
        Tree {
            _dir: dir,
            root,
            outside,
        }
    }

    fn text(path: &Path) -> String {
        path.to_str().expect("utf-8").to_owned()
    }

    #[test]
    fn a_folder_inside_a_root_passes() {
        let tree = tree();
        let roots = Roots::new(std::slice::from_ref(&tree.root));
        assert_eq!(roots.check(&text(&tree.root)), Ok(tree.root.clone()));
        let inside = tree.root.join("a");
        assert_eq!(roots.check(&text(&inside)), Ok(inside));
    }

    #[test]
    fn a_folder_outside_the_roots_is_refused() {
        let tree = tree();
        let roots = Roots::new(std::slice::from_ref(&tree.root));
        assert_eq!(roots.check(&text(&tree.outside)), Err(FolderError::Outside));
        assert_eq!(roots.check("/"), Err(FolderError::Outside));
        assert_eq!(
            Roots::default().check(&text(&tree.root)),
            Err(FolderError::Outside)
        );
    }

    #[test]
    fn dots_and_relative_paths_are_refused() {
        let tree = tree();
        let roots = Roots::new(std::slice::from_ref(&tree.root));
        let dotted = format!("{}/a/../../outside", text(&tree.root));
        assert_eq!(roots.check(&dotted), Err(FolderError::NotPlain));
        assert_eq!(
            roots.check(&format!("{}/./a", text(&tree.root))),
            Err(FolderError::NotPlain)
        );
        assert_eq!(roots.check("root/a"), Err(FolderError::NotPlain));
        assert_eq!(
            roots.check(&text(&tree.root.join("none"))),
            Err(FolderError::Missing)
        );
        let file = tree.root.join("a").join("b").join(LEDGER_FILE);
        assert_eq!(roots.check(&text(&file)), Err(FolderError::NotFolder));
        let hidden = tree.root.join(".secret");
        std::fs::create_dir(&hidden).expect("hidden");
        assert_eq!(roots.check(&text(&hidden)), Err(FolderError::Hidden));
        assert!(!roots.children(&tree.root).contains(&hidden));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_out_of_the_roots_is_refused_and_not_listed() {
        let tree = tree();
        let link = tree.root.join("way-out");
        std::os::unix::fs::symlink(&tree.outside, &link).expect("link");
        let roots = Roots::new(std::slice::from_ref(&tree.root));
        assert_eq!(roots.check(&text(&link)), Err(FolderError::Outside));
        let listed = roots.children(&tree.root);
        assert_eq!(listed, vec![tree.root.join("a"), tree.root.join("runs")]);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_is_not_listed() {
        use std::os::unix::ffi::OsStrExt;
        let tree = tree();
        let odd = tree.root.join(std::ffi::OsStr::from_bytes(b"odd\xff"));
        if std::fs::create_dir(&odd).is_err() {
            return;
        }
        let roots = Roots::new(std::slice::from_ref(&tree.root));
        assert!(!roots.children(&tree.root).contains(&odd));
    }

    #[cfg(unix)]
    #[test]
    fn a_ledger_behind_a_link_out_of_the_fence_is_not_counted() {
        let tree = tree();
        std::fs::write(tree.outside.join(LEDGER_FILE), b"x").expect("ledger");
        std::os::unix::fs::symlink(&tree.outside, tree.root.join("a").join("way-out"))
            .expect("link");
        let roots = Roots::new(std::slice::from_ref(&tree.root));
        let fenced = holds(FolderKind::Captures, &tree.root, roots.fence(), COUNT_LIMIT);
        assert!(fenced.text.starts_with("1 recording,"), "{}", fenced.text);
        let open = holds(FolderKind::Captures, &tree.root, None, COUNT_LIMIT);
        assert!(open.text.starts_with("2 recordings,"), "{}", open.text);
        assert!(!inside_fence(
            &tree.root.join("a").join("way-out"),
            roots.fence()
        ));
        assert!(inside_fence(&tree.root.join("a"), roots.fence()));
    }

    #[test]
    fn long_counts_are_grouped() {
        assert_eq!(grouped(7), "7");
        assert_eq!(grouped(1_273), "1,273");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(
            counted(1_273, true, "recording"),
            "at least 1,273 recordings"
        );
    }

    #[test]
    fn the_parent_stops_at_the_root() {
        let tree = tree();
        let roots = Roots::new(std::slice::from_ref(&tree.root));
        assert_eq!(roots.parent(&tree.root.join("a")), Some(tree.root.clone()));
        assert_eq!(roots.parent(&tree.root), None);
    }

    #[test]
    fn a_folder_shows_what_it_holds_for_each_use() {
        let tree = tree();
        let captures = holds(FolderKind::Captures, &tree.root, None, COUNT_LIMIT);
        assert!(captures.usable);
        assert_eq!(
            captures.text,
            "1 recording, no capture index here or one folder up (Coverage stays off)."
        );
        std::fs::write(tree.root.join(CAPTURE_INDEX_FILE), b"x").expect("index");
        let with_index = holds(
            FolderKind::Captures,
            &tree.root.join("a"),
            None,
            COUNT_LIMIT,
        );
        assert_eq!(
            with_index.capture_index,
            Some(tree.root.join(CAPTURE_INDEX_FILE))
        );
        assert!(!holds(FolderKind::Captures, &tree.outside, None, COUNT_LIMIT).usable);
        let stopped = holds(FolderKind::Captures, &tree.root, None, 1);
        assert_eq!(
            stopped.text,
            "A large folder: open it to count its recordings."
        );
        assert!(!stopped.usable);
        let empty = holds(FolderKind::Captures, &tree.outside, None, COUNT_LIMIT);
        assert_eq!(empty.text, "No recordings here.");
        let runs = holds(
            FolderKind::JudgeRuns,
            &tree.root.join("runs"),
            None,
            COUNT_LIMIT,
        );
        assert_eq!(
            (runs.usable, runs.text.as_str()),
            (true, "1 retail-bot run found.")
        );
        assert!(!holds(FolderKind::JudgeRuns, &tree.root, None, COUNT_LIMIT).usable);
    }
}
