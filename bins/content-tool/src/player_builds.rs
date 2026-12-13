// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool player-builds`: the player build table ([`nw_content::player_builds`]) from the
//! content bundle, for the light client bot. It needs no game install.

use std::path::PathBuf;

use nw_content::ContentBundle;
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

/// Writes the player build table of `layout`, from its merged bundle.
///
/// # Errors
///
/// Returns [`ToolError`] when the bundle cannot be read or the table cannot be written.
pub fn write_player_builds(layout: &ContentLayout) -> Result<PlayerBuildsReport, ToolError> {
    let bundle = ContentBundle::load(layout)?;
    let builds = player_builds::from_tables(&bundle.tables);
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
