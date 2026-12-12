// SPDX-License-Identifier: AGPL-3.0-or-later
//! The dependency walk that keeps server code out of the client side: a package passes when no
//! package it reaches through any dependency kind (normal, dev or build, directly or through
//! another package) is on its forbidden list. Reads `cargo metadata` only; nothing is built.
//! The client core and the retail bot reach none of [`FORBIDDEN`]
//! ([`assert_reaches_no_server_package`]); the client bot reads the game's data and level
//! geometry, and reaches none of [`SERVER_PROGRAMS`] ([`assert_reaches_no_server_program`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Command;

use serde_json::Value;

/// Packages the client side must never reach: the sim and its core, and the server crates (the
/// bus depends on the sim core; login, database, world and content are the server's).
pub const FORBIDDEN: [&str; 7] = [
    "sim",
    "nw-sim-core",
    "nw-bus",
    "nw-login",
    "nw-db",
    "nw-world",
    "nw-content",
];
/// Packages the client bot must never reach: the sim program and the server services (the bus,
/// the login and the database). The game data crates and the sim core's level geometry are
/// allowed to it; the bot's own test holds which parts of the sim core it uses.
pub const SERVER_PROGRAMS: [&str; 4] = ["sim", "nw-bus", "nw-login", "nw-db"];
/// The workspace manifest, from this crate's directory.
const WORKSPACE_MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml");

/// The metadata of the workspace, resolved over every dependency kind.
///
/// # Panics
///
/// Panics when `cargo metadata` fails or prints no JSON.
pub fn metadata() -> Value {
    let output = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
            "--manifest-path",
            WORKSPACE_MANIFEST,
        ])
        .output()
        .expect("cargo metadata runs");
    assert!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("metadata is JSON")
}

/// The path from `start` to the first package of `forbidden` it reaches, as package names.
///
/// # Panics
///
/// Panics when the metadata has no packages or resolve nodes, or `start` is not in it.
pub fn forbidden_path(metadata: &Value, start: &str, forbidden: &[&str]) -> Option<Vec<String>> {
    let packages = metadata["packages"].as_array().expect("packages");
    let names: HashMap<&str, &str> = packages
        .iter()
        .filter_map(|package| Some((package["id"].as_str()?, package["name"].as_str()?)))
        .collect();
    let start_id = packages
        .iter()
        .find(|package| package["name"] == start)
        .and_then(|package| package["id"].as_str())
        .expect("the start package is in the workspace");
    let nodes: HashMap<&str, Vec<&str>> = metadata["resolve"]["nodes"]
        .as_array()
        .expect("resolve nodes")
        .iter()
        .filter_map(|node| {
            let deps = node["deps"]
                .as_array()?
                .iter()
                .filter_map(|dep| dep["pkg"].as_str())
                .collect();
            Some((node["id"].as_str()?, deps))
        })
        .collect();
    let mut parent: HashMap<&str, &str> = HashMap::new();
    let mut seen = HashSet::from([start_id]);
    let mut queue = VecDeque::from([start_id]);
    while let Some(id) = queue.pop_front() {
        if forbidden.contains(&names[id]) {
            let mut path = vec![names[id].to_owned()];
            let mut at = id;
            while let Some(up) = parent.get(at) {
                path.push(names[up].to_owned());
                at = up;
            }
            path.reverse();
            return Some(path);
        }
        for &dep in nodes.get(id).into_iter().flatten() {
            if seen.insert(dep) {
                parent.insert(dep, id);
                queue.push_back(dep);
            }
        }
    }
    None
}

/// Fails with the path to the first forbidden package `start` reaches.
///
/// # Panics
///
/// Panics when `start` reaches a [`FORBIDDEN`] package.
pub fn assert_reaches_no_server_package(start: &str) {
    assert_reaches_none_of(start, &FORBIDDEN);
}

/// Fails with the path to the first server program `start` reaches.
///
/// # Panics
///
/// Panics when `start` reaches a [`SERVER_PROGRAMS`] package.
pub fn assert_reaches_no_server_program(start: &str) {
    assert_reaches_none_of(start, &SERVER_PROGRAMS);
}

/// Fails with the path to the first package of `forbidden` that `start` reaches.
fn assert_reaches_none_of(start: &str, forbidden: &[&str]) {
    if let Some(path) = forbidden_path(&metadata(), start, forbidden) {
        panic!("server code reached: {}", path.join(" -> "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_core_reaches_no_server_package() {
        assert_reaches_no_server_package(env!("CARGO_PKG_NAME"));
    }

    #[test]
    fn the_walk_finds_a_forbidden_package_when_there_is_one() {
        let path = forbidden_path(&metadata(), "old-client-bot", &FORBIDDEN)
            .expect("the client bot reads the game data");
        assert_eq!(path.first().map(String::as_str), Some("old-client-bot"));
        assert!(FORBIDDEN.contains(&path.last().expect("a path").as_str()));
    }
}
