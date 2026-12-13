// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool player-builds`: the player build table ([`nw_content::player_builds`]) from the
//! content bundle, for the light client bot. It needs no game install. The disabled item classes
//! come from the gameplay remote config the server sends every client (`--remote-gameplay`).

use std::path::{Path, PathBuf};

use nw_content::ContentBundle;
use nw_content::gameplay_config::{GameplayConfig, KeyStack};
use nw_content::layout::{ContentLayout, PLAYER_BUILDS};
use nw_content::player_builds;

use crate::error::ToolError;

/// What `player-builds` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerBuildsReport {
    /// The file.
    pub path: PathBuf,
    /// The weapon masteries in it.
    pub weapons: usize,
    /// Their tree nodes.
    pub nodes: usize,
    /// The shields.
    pub shields: usize,
    /// The armor items.
    pub armor: usize,
}

/// The gameplay remote config file the server sends every client: it names the disabled item
/// classes.
pub const DEFAULT_REMOTE_GAMEPLAY: &str = "config/remote-config/publicGameplay-CognitoId.json";

/// Writes the player build table of `layout`, from its merged bundle, with no item of a class
/// the gameplay remote config `remote_gameplay` disables.
///
/// # Errors
///
/// Returns [`ToolError`] when the bundle or the remote config cannot be read or the table
/// cannot be written.
pub fn write_player_builds(
    layout: &ContentLayout,
    remote_gameplay: &Path,
) -> Result<PlayerBuildsReport, ToolError> {
    let bundle = ContentBundle::load(layout)?;
    let builds = player_builds::from_tables(&bundle.tables, &gameplay_of(remote_gameplay)?);
    let path = layout.file(PLAYER_BUILDS);
    player_builds::write(&builds, &path)?;
    Ok(PlayerBuildsReport {
        path,
        weapons: builds.weapons.len(),
        nodes: builds.weapons.iter().map(|weapon| weapon.nodes.len()).sum(),
        shields: builds.shields.len(),
        armor: builds.armor.len(),
    })
}

/// The gameplay values of the remote config file `path` (one JSON object).
fn gameplay_of(path: &Path) -> Result<GameplayConfig, ToolError> {
    let unreadable = |reason: String| ToolError::RemoteGameplay {
        path: path.to_path_buf(),
        reason,
    };
    let text = std::fs::read(path).map_err(|error| unreadable(error.to_string()))?;
    let object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&text).map_err(|error| unreadable(error.to_string()))?;
    GameplayConfig::from_stack(&KeyStack::merge([&object]))
        .map_err(|error| unreadable(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tracked_remote_config_disables_the_dagger_as_retail() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(DEFAULT_REMOTE_GAMEPLAY);
        let gameplay = gameplay_of(&path).expect("the tracked remote config reads");
        assert!(gameplay.is_class_disabled("Dagger"));
        assert!(!gameplay.is_class_disabled("Sword"));
        assert!(matches!(
            gameplay_of(Path::new("no-such-file.json")),
            Err(ToolError::RemoteGameplay { .. })
        ));
    }
}
