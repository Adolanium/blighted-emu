// SPDX-License-Identifier: AGPL-3.0-or-later
//! The retail-bot runs: each folder below the runs folder with a `report.tsv` (written by
//! `retail-bot run --out`) is one run. A run passed when its start did not differ and its judge
//! found no divergence; the types it covers are those of its own `bot-ledger.bin`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use nw_capture::{CLIENT_TO_SERVER, SERVER_TO_CLIENT, SessionIndex};
use retail_bot::run::{BOT_LEDGER_FILE, REPORT_FILE};

use super::{JudgeTypes, Side};
use crate::settings::inside_fence;

/// The report line of a run whose start matched retail.
const SAME_START: &str = "START DIFFERS\tnone";
/// The report line of a judged window with no divergence.
const NO_DIVERGENCE: &str = "FIRST DIVERGENCE\tnone";

/// The run folders and their report's change time: when this is unchanged, so are the runs.
pub type RunList = Vec<(PathBuf, SystemTime)>;

/// True when the run report `text` says the run passed.
pub fn passed(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    lines.contains(&SAME_START) && lines.contains(&NO_DIVERGENCE)
}

/// Every run folder below `dir` (one level) with its report's change time; a folder that does
/// not read, or a link out of `fence`, is skipped.
pub fn run_folders(dir: &Path, fence: Option<&[PathBuf]>) -> RunList {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut runs: RunList = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|folder| inside_fence(folder, fence))
        .filter_map(|folder| {
            let changed = std::fs::metadata(folder.join(REPORT_FILE))
                .and_then(|meta| meta.modified())
                .ok()?;
            Some((folder, changed))
        })
        .collect();
    runs.sort();
    runs
}

/// The types of the runs `runs`. A run whose report or ledger does not read is not counted.
pub fn judge_types(runs: &[(PathBuf, SystemTime)]) -> JudgeTypes {
    let mut types = JudgeTypes::default();
    for (folder, _) in runs {
        let (Ok(report), Ok(ledger)) = (
            std::fs::read_to_string(folder.join(REPORT_FILE)),
            std::fs::read(folder.join(BOT_LEDGER_FILE)),
        ) else {
            tracing::warn!(run = %folder.display(), "retail-bot run does not read");
            continue;
        };
        types.runs += 1;
        let target = if passed(&report) {
            &mut types.passed
        } else {
            &mut types.failed
        };
        for stats in SessionIndex::build(&ledger).types {
            let side = match stats.direction {
                CLIENT_TO_SERVER => Side::Client,
                SERVER_TO_CLIENT => Side::Server,
                _ => continue,
            };
            target.insert((side, stats.type_index));
        }
    }
    types
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_passes_only_with_the_same_start_and_no_divergence() {
        let pass = "# retail-bot run\nSTART DIFFERS\tnone\nsent\t5\tbot zero\t1\n\
                    # retail-bot judge\nFIRST DIVERGENCE\tnone\n";
        assert!(passed(pass));
        assert!(!passed(&pass.replace(
            "FIRST DIVERGENCE\tnone",
            "FIRST DIVERGENCE\tn=0001\tx\tretail 1\tours 2"
        )));
        assert!(!passed(
            &pass.replace("START DIFFERS\tnone", "START DIFFERS\tlevel")
        ));
        assert!(!passed(
            "# retail-bot run\nSTART DIFFERS\tnone\nnot judged\tthe window was not played\n"
        ));
    }

    #[test]
    fn only_folders_with_a_report_are_runs() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir(dir.path().join("run-1")).expect("run");
        std::fs::write(dir.path().join("run-1").join(REPORT_FILE), "x").expect("report");
        std::fs::create_dir(dir.path().join("empty")).expect("empty");
        let runs = run_folders(dir.path(), None);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].0.ends_with("run-1"));
        assert!(run_folders(&dir.path().join("missing"), None).is_empty());
        let types = judge_types(&runs);
        assert_eq!(types.runs, 0, "a run with no ledger is not counted");
    }
}
