// SPDX-License-Identifier: AGPL-3.0-or-later
//! The commit the sim is built from, for `!stats` (`SIM_GIT_HASH`; `unknown` without git).

use std::path::Path;
use std::process::Command;

/// The name of the build variable.
const HASH_VARIABLE: &str = "SIM_GIT_HASH";
/// The value when git gives no commit.
const NO_COMMIT: &str = "unknown";

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !text.is_empty()).then_some(text)
}

fn main() {
    let hash = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| NO_COMMIT.to_owned());
    println!("cargo:rustc-env={HASH_VARIABLE}={hash}");
    // A commit moves the log of HEAD; a checkout moves HEAD.
    for file in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", file])
            && Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}
