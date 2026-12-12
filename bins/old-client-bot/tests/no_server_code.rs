// SPDX-License-Identifier: AGPL-3.0-or-later
//! The client bot acts as the game client acts and uses no server code: it reaches no server
//! program (`nw_rep_client::no_server_code`), and from the sim core it takes only the level
//! geometry a client also has (the ground, the way search over it, the camera boom and the
//! body's size). The server moves the bot's body from its keys; the bot never runs the
//! server's movement, combat or game rules itself.

use std::fs;
use std::path::Path;

use nw_rep_client::no_server_code::assert_reaches_no_server_program;

/// The path that names the sim core in the bot's code.
const SIM_CORE_PATH: &str = "nw_sim_core::";
/// The sim core parts the bot may use, each as the start of the path after [`SIM_CORE_PATH`].
const ALLOWED_SIM_CORE_PARTS: [&str; 14] = [
    "Position",
    "CameraView",
    "Ground",
    "NoGround",
    "LevelGround",
    "player_level_ground",
    "walk_map",
    "way_search",
    "yaw_toward",
    "camera_check::",
    "character::PLAYER_RADIUS_M",
    "character::AUTO_STEP_UP_M",
    "character::PLAYER_CAPSULE_LINE_M",
    "TICKS_PER_SECOND",
];
/// The sim core's test grounds: only the bot's test build has them (the `test-util` feature of
/// its dev-dependency).
const TEST_ONLY_SIM_CORE_PART: &str = "test_support";
/// The bot's source folder.
const SOURCE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

#[test]
fn the_bot_reaches_no_server_program() {
    assert_reaches_no_server_program(env!("CARGO_PKG_NAME"));
}

#[test]
fn the_bot_takes_only_level_geometry_from_the_sim_core() {
    let mut refused = Vec::new();
    for entry in fs::read_dir(Path::new(SOURCE_DIR)).expect("the source folder") {
        let path = entry.expect("a source entry").path();
        let text = fs::read_to_string(&path).expect("a source file");
        for (line_number, line) in text.lines().enumerate() {
            refused.extend(
                sim_core_uses(line)
                    .filter(|part| !allowed(part))
                    .map(|part| format!("{}:{}: {part}", path.display(), line_number + 1)),
            );
        }
    }
    assert!(
        refused.is_empty(),
        "sim core parts the bot may not use:\n{}",
        refused.join("\n")
    );
}

/// The parts of the sim core that `line` names, each as its path after [`SIM_CORE_PATH`]; a
/// `use nw_sim_core::module::{a, b}` names each of `module::a` and `module::b`.
fn sim_core_uses(line: &str) -> impl Iterator<Item = String> {
    line.match_indices(SIM_CORE_PATH).flat_map(move |(at, _)| {
        let rest = &line[at + SIM_CORE_PATH.len()..];
        let path_end = rest
            .find(|c: char| c.is_whitespace() || c == ';')
            .unwrap_or(rest.len());
        let parts: Vec<String> = match rest[..path_end].find('{') {
            Some(brace) => {
                let (module, group) = rest.split_at(brace);
                group[1..]
                    .split('}')
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(|item| format!("{module}{item}"))
                    .collect()
            }
            None => vec![rest.to_owned()],
        };
        parts
    })
}

/// Whether the bot may use the sim core part `part`.
fn allowed(part: &str) -> bool {
    part.starts_with(TEST_ONLY_SIM_CORE_PART)
        || ALLOWED_SIM_CORE_PARTS
            .iter()
            .any(|allowed| part.starts_with(allowed))
}

#[test]
fn the_check_refuses_server_rules_and_reads_use_groups() {
    let uses: Vec<String> =
        sim_core_uses("use nw_sim_core::character::{PLAYER_RADIUS_M, MOVING_JUMP_WIND_UP};")
            .collect();
    assert_eq!(
        uses,
        [
            "character::PLAYER_RADIUS_M",
            "character::MOVING_JUMP_WIND_UP"
        ]
    );
    assert!(allowed(&uses[0]));
    assert!(!allowed(&uses[1]));
    assert!(
        !sim_core_uses("let body = nw_sim_core::TrackedBody::new(at);").all(|part| allowed(&part))
    );
}
