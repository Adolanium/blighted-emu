// SPDX-License-Identifier: AGPL-3.0-or-later
//! `[solo_dungeons]` of `config/edge.toml`: whether a player may enter an expedition, a raid or a
//! season trial without a full group. The server writes the setting into the remote config it
//! gives the client (`javelin.enable-easy-dungeon-testing`, [`crate::remote_config`]), and the
//! sims read it from there, so the Enter button of the client and the group check of the server
//! match.
//!
//! The default is the retail group size (`MinGroupSize`: 3 for an expedition, 5 for a raid and a
//! season trial). Observed: no retail layer sets the key (client default false, cvar
//! registrations `FUN_1400c3ca0`, `FUN_14011c5f0` and `FUN_140135440`).

use serde::Deserialize;

/// `[solo_dungeons]`. A setting left out keeps the retail group size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoloDungeonsConfig {
    /// One player alone may enter every expedition, raid and season trial.
    #[serde(default)]
    pub allowed: bool,
}
