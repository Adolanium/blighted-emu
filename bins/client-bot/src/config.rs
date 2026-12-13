// SPDX-License-Identifier: AGPL-3.0-or-later
//! `config/client-bot.toml` with `NW_BOT_` overrides: where the bots log in, where the recipes
//! and the retail captures of their messages lie, and `[fleet]`, the bots of one process.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nw_common::config::{ConfigError, load_config};
use serde::Deserialize;

use crate::brain::{GoalSource, Hunt, Target, Then};

/// Environment prefix of overrides.
pub const BOT_ENV_PREFIX: &str = "NW_BOT_";
/// Environment variable with the password of every bot account (the old bot's swarm used the
/// same one).
pub const PASSWORD_ENV: &str = "NW_SECRET_BOT_SWARM_PASSWORD";
/// The committed example configuration.
pub const DEFAULT_CONFIG: &str = "config/client-bot.toml";

/// The whole configuration.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotConfig {
    /// `https://login.<domain>`.
    pub login_url: String,
    /// `https://game.<domain>`.
    pub game_url: String,
    /// The address the hosts of `login_url` and `game_url` are sent to instead of their DNS
    /// address (a local stack under its public names). Left out: the DNS address.
    #[serde(default)]
    pub connect_address: Option<IpAddr>,
    /// The gateway's certificate; the bot trusts only this file.
    pub certificate_file: PathBuf,
    /// DTLS MTU.
    pub mtu: u32,
    /// Seconds to wait for the registration response.
    pub registration_timeout_seconds: u64,
    /// The recipes folder.
    pub recipes_dir: PathBuf,
    /// The retail captures folder the recipes' proofs name.
    pub captures_dir: PathBuf,
    /// `[fleet]`: the bots of one process.
    pub fleet: FleetConfig,
}

/// `[fleet]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetConfig {
    /// Bots to run.
    pub bots: usize,
    /// Account names are this and a number.
    pub account_prefix: String,
    /// Character names are this and three letters.
    pub character_prefix: String,
    /// New bots per second.
    pub bots_per_second: u32,
    /// The archetype pick of a new bot character (a backstory id of the client's data).
    pub backstory: String,
    /// Seconds each bot stays in the world; 0: until the standard input closes.
    pub duration_seconds: u64,
    /// Receive and send buffer of each bot socket, bytes.
    pub udp_buffer_bytes: usize,
    /// The sims' metrics pages, read before and after the run (their tick times).
    pub metrics_urls: Vec<String>,
    /// The recipes each bot plays in order once in the game (recipe names).
    pub course: Vec<String>,
    /// The recipes the second bot of each pair (bots 1, 3, 5, ...) plays in place of `course`:
    /// the answer to its partner's duel challenge or group invite. Left out: every bot plays
    /// `course`.
    #[serde(default)]
    pub partner_course: Vec<String>,
    /// Where each bot walks after its course, east and north, m; left out: it stands.
    #[serde(default)]
    pub walk_to: Option<[f32; 2]>,
    /// The goals each bot goes after once its course is played, again and again, in place of
    /// `walk_to`: `quest_places`, `gatherables`, `opponent` or `enemies`.
    #[serde(default)]
    pub goals: Option<GoalSource>,
    /// How near the place of `walk_to` or a goal counts as there, m.
    pub arrive_m: f32,
    /// The player build table (`combat/player-builds.json` of the content folder, written by
    /// `content-tool player-builds`); each bot picks its build from it. Left out: no builds.
    #[serde(default)]
    pub builds_file: Option<PathBuf>,
    /// The seed of the builds: bot `n` picks with this seed plus `n`, so a run with the same
    /// seed gives each seat the same build.
    #[serde(default)]
    pub build_seed: u64,
}

impl FleetConfig {
    /// What each bot does after its course.
    ///
    /// # Errors
    ///
    /// Returns the reason when both `walk_to` and `goals` are given.
    pub fn then(&self) -> Result<Option<Then>, String> {
        match (self.walk_to, self.goals) {
            (Some(_), Some(_)) => Err("[fleet] gives both walk_to and goals".to_owned()),
            (Some(place), None) => Ok(Some(Then::WalkTo(Target {
                place,
                arrive_m: self.arrive_m,
            }))),
            (None, Some(goals)) => Ok(Some(Then::Hunt(Hunt {
                goals,
                arrive_m: self.arrive_m,
            }))),
            (None, None) => Ok(None),
        }
    }

    /// The time each bot stays in the world; `None`: until the run is told to stop.
    pub const fn duration(&self) -> Option<Duration> {
        match self.duration_seconds {
            0 => None,
            seconds => Some(Duration::from_secs(seconds)),
        }
    }
}

/// Reads the configuration.
///
/// # Errors
///
/// Returns [`ConfigError`] when the file is missing or has a wrong key or type.
pub fn load_bot_config(path: &Path) -> Result<BotConfig, ConfigError> {
    load_config(path, BOT_ENV_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMITTED_CONFIG: &str =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/client-bot.toml");

    #[test]
    fn committed_example_config_loads() {
        let config = load_bot_config(Path::new(COMMITTED_CONFIG)).expect("the example loads");
        assert!(config.fleet.bots > 0);
        assert_eq!(
            config.fleet.duration(),
            Some(Duration::from_secs(config.fleet.duration_seconds))
        );
        assert!(config.login_url.starts_with("https://"));
        assert_eq!(config.fleet.then(), Ok(None));
    }

    #[test]
    fn the_fleet_walks_to_a_place_or_hunts_goals_but_not_both() {
        let mut fleet = load_bot_config(Path::new(COMMITTED_CONFIG))
            .expect("the example loads")
            .fleet;
        fleet.goals = Some(GoalSource::Gatherables);
        assert_eq!(
            fleet.then(),
            Ok(Some(Then::Hunt(Hunt {
                goals: GoalSource::Gatherables,
                arrive_m: fleet.arrive_m,
            })))
        );
        fleet.walk_to = Some([1.0, 2.0]);
        assert!(fleet.then().is_err());
        fleet.goals = None;
        assert_eq!(
            fleet.then(),
            Ok(Some(Then::WalkTo(Target {
                place: [1.0, 2.0],
                arrive_m: fleet.arrive_m,
            })))
        );
    }
}
