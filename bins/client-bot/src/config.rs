// SPDX-License-Identifier: AGPL-3.0-or-later
//! `config/client-bot.toml` with `NW_BOT_` overrides: where the bots log in, where the recipes
//! and the retail captures of their messages lie, and `[fleet]`, the bots of one process.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nw_common::config::{ConfigError, load_config_apart};
use serde::Deserialize;

use crate::brain::{GoalSource, Hunt, Target, Then};

/// Environment prefix of overrides.
pub const BOT_ENV_PREFIX: &str = "NW_BOT_";
/// The bad connection switch of the link ([`nw_rep_client::udp::LINK_FAULTS_ENV`]), which starts
/// with [`BOT_ENV_PREFIX`] too but is no config key.
const BOT_FOREIGN_ENV: &[&str] = &[nw_rep_client::udp::LINK_FAULTS_ENV];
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
    /// Whether a bot that the server closed logs in again while its time lasts (the client's
    /// retry loop, [`crate::fleet::RECONNECT_PAUSE`]).
    #[serde(default)]
    pub reconnect: bool,
    /// Receive and send buffer of each bot socket, bytes.
    pub udp_buffer_bytes: usize,
    /// The sims' metrics pages, read before and after the run (their tick times).
    pub metrics_urls: Vec<String>,
    /// The recipes each bot plays in order once in the game (recipe names).
    pub course: Vec<String>,
    /// The recipes the members of each group (with groups of two: bots 1, 3, 5, ...) play in
    /// place of `course`: the answer to their leader's duel challenge or group invite. Left out:
    /// every bot plays `course`.
    #[serde(default)]
    pub partner_course: Vec<String>,
    /// Bots in each group: the first one leads and plays `course`, its `n`th group invite names
    /// its `n`th member. A duel pair is a group of two.
    #[serde(default = "pair_size")]
    pub group_size: usize,
    /// The game mode id (`GameModeId` of the client's game modes) of a dungeon run: after its
    /// course each bot waits for its group, asks for the game mode, enters, hunts the `dungeon`
    /// goals and leaves after the run's end. Left out: no run.
    #[serde(default)]
    pub dungeon: Option<String>,
    /// How many dungeon runs each bot plays; 0: again and again while it runs. Left out: one.
    #[serde(default = "one_run")]
    pub dungeon_runs: u32,
    /// The dungeon script file of the content folder (`instances/dungeon-scripts.json`,
    /// written by `content-tool dungeon-scripts` from the game paks): the encounter places of
    /// the run's level. Needed with `dungeon`.
    #[serde(default)]
    pub dungeon_file: Option<PathBuf>,
    /// A retail capture ledger of a run through the same dungeon, in the captures folder: the
    /// route walks the retail player's way. Needed with `dungeon`.
    #[serde(default)]
    pub dungeon_walk: Option<PathBuf>,
    /// The quest guide of the content folder (`open-world/quest-guide.json`, written by
    /// `content-tool quest-guide`): after its course each bot plays the quests of `quests`, or
    /// those of `quest_kind`, from it, and fights with the `enemies` goals. Left out: no quests.
    #[serde(default)]
    pub quest_guide: Option<PathBuf>,
    /// The objective ids each bot plays, in order (with `quest_guide`).
    #[serde(default)]
    pub quests: Vec<String>,
    /// Or the `Type` of the objectives each bot plays, in the order their achievements unlock
    /// them (`MainStoryQuest`: the main story; with `quest_guide`).
    #[serde(default)]
    pub quest_kind: Option<String>,
    /// Where each bot is set before its course, east, north and height, m: a game master
    /// teleport line before the measured part (the account needs the game master rank).
    #[serde(default)]
    pub start_at: Option<[f32; 3]>,
    /// Where each bot walks after its course, east and north, m; left out: it stands.
    #[serde(default)]
    pub walk_to: Option<[f32; 2]>,
    /// The goals each bot goes after once its course is played, again and again, in place of
    /// `walk_to`: `quest_places`, `gatherables`, `opponent`, `enemies` or `dungeon`.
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

/// The default group: a duel pair.
/// What picks the quests of a bot from the quest guide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestPick {
    /// These objective ids, in order.
    List(Vec<String>),
    /// The objectives of this `Type`, in the order their achievements unlock them.
    Kind(String),
}

/// The default count of dungeon runs.
const fn one_run() -> u32 {
    1
}

const fn pair_size() -> usize {
    crate::pairs::PAIR_SIZE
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

    /// The quest guide file and what picks its quests, when the bots play quests.
    ///
    /// # Errors
    ///
    /// Returns the reason when `quests` or `quest_kind` comes without `quest_guide`, both
    /// come, or `quest_guide` comes with neither.
    pub fn quest_pick(&self) -> Result<Option<(&Path, QuestPick)>, String> {
        let pick = match (self.quests.is_empty(), &self.quest_kind) {
            (false, Some(_)) => {
                return Err("[fleet] gives both quests and quest_kind".to_owned());
            }
            (false, None) => Some(QuestPick::List(self.quests.clone())),
            (true, Some(kind)) => Some(QuestPick::Kind(kind.clone())),
            (true, None) => None,
        };
        match (&self.quest_guide, pick) {
            (Some(guide), Some(pick)) => Ok(Some((guide, pick))),
            (None, None) => Ok(None),
            (Some(_), None) => Err("[fleet] quest_guide needs quests or quest_kind".to_owned()),
            (None, Some(_)) => Err("[fleet] quests and quest_kind need quest_guide".to_owned()),
        }
    }

    /// The game mode id, the dungeon script file and the walk ledger of the dungeon run, when
    /// there is one.
    ///
    /// # Errors
    ///
    /// Returns the reason when only some of `dungeon`, `dungeon_file` and `dungeon_walk` are
    /// given.
    pub fn dungeon_run(&self) -> Result<Option<(&str, &Path, &Path)>, String> {
        match (&self.dungeon, &self.dungeon_file, &self.dungeon_walk) {
            (Some(game_mode), Some(file), Some(walk)) => Ok(Some((game_mode, file, walk))),
            (None, None, None) => Ok(None),
            _ => Err(
                "[fleet] needs all of dungeon, dungeon_file and dungeon_walk, or none".to_owned(),
            ),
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
    load_config_apart(path, BOT_ENV_PREFIX, BOT_FOREIGN_ENV)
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

    #[test]
    fn quests_come_from_a_guide_and_a_list_or_a_kind() {
        let mut fleet = load_bot_config(Path::new(COMMITTED_CONFIG))
            .expect("the example loads")
            .fleet;
        assert_eq!(fleet.quest_pick(), Ok(None), "the example plays no quests");
        fleet.quest_kind = Some("MainStoryQuest".to_owned());
        assert!(fleet.quest_pick().is_err(), "a kind needs the guide");
        fleet.quest_guide = Some(PathBuf::from("quest-guide.json"));
        assert_eq!(
            fleet.quest_pick(),
            Ok(Some((
                Path::new("quest-guide.json"),
                QuestPick::Kind("MainStoryQuest".to_owned())
            )))
        );
        fleet.quests = vec!["01_Intro".to_owned()];
        assert!(fleet.quest_pick().is_err(), "a list and a kind");
        fleet.quest_kind = None;
        assert_eq!(
            fleet.quest_pick(),
            Ok(Some((
                Path::new("quest-guide.json"),
                QuestPick::List(vec!["01_Intro".to_owned()])
            )))
        );
        fleet.quests.clear();
        assert!(fleet.quest_pick().is_err(), "a guide with nothing to pick");
    }
}
