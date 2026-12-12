// SPDX-License-Identifier: AGPL-3.0-or-later
//! The generic invite activities (`GenericInvites`, `javelindata_genericinvites`): how long an
//! invite waits for its answer (`DurationSec`; retail invite states expire ten seconds after
//! the invite, as the `Trade` row says) and how far apart the two players may stand
//! (`MaxDistance`, metres), by the CRC-32 of the lowercase `ActivityCrc` the client sends; and
//! who may take part: the lowest level (`MinLevel`), whether a player in a sanctuary may
//! (`AllowInSanctuary`), the game modes whose players may not (`DisallowInGameModes`) and the
//! water depths whose players may not (`DisallowedWaterDepths`, names of the client's
//! `WaterDepth` enum).
//! Observed (build 25810808 `Duel` row): 10 s, 20 m, level 10, no sanctuary, not in a dungeon,
//! an Outpost Rush, a duel, an arena, a capture the flag, a battle royale or a catacombs run,
//! and not in `Deep` water (the only row with a water depth; the client's refusal text
//! `ui_duel_failmessage_waterdepth`: "You cannot Duel while in deep water.").

use std::collections::HashMap;

use nw_content::Tables;
use nw_formats::objectstream::lowercase_crc32;

/// Milliseconds per second.
const MS_PER_SECOND: u64 = 1_000;
/// The separator of the `DisallowInGameModes` and `DisallowedWaterDepths` lists (Observed:
/// `Dungeon,OutpostRush,...,` and `Deep,`).
const LIST_SEPARATOR: char = ',';

/// One invite activity.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InviteActivity {
    /// `ActivityCrc` (`Trade`, `Duel`, `MusicalPerformance`, `Shard`).
    pub name: String,
    /// `DurationSec`, in milliseconds.
    pub duration_ms: u64,
    /// `MaxDistance`, metres.
    pub max_distance_m: f32,
    /// `MinLevel`, as the client shows a level; 0 when the row has none.
    pub min_level: u32,
    /// `AllowInSanctuary`.
    pub allow_in_sanctuary: bool,
    /// `DisallowInGameModes`: the `GameModeId`s whose players may not take part.
    pub disallowed_game_modes: Vec<String>,
    /// `DisallowedWaterDepths`: the water depths (`WaterDepth` names) whose players may not
    /// take part.
    pub disallowed_water_depths: Vec<String>,
}

impl InviteActivity {
    /// Whether a player in the game mode `game_mode` (its `GameModeId`) may not take part.
    pub fn disallows_game_mode(&self, game_mode: &str) -> bool {
        lists(&self.disallowed_game_modes, game_mode)
    }

    /// Whether a player in water of the depth `depth` (its `WaterDepth` name) may not take part.
    pub fn disallows_water_depth(&self, depth: &str) -> bool {
        lists(&self.disallowed_water_depths, depth)
    }
}

/// Whether the list `names` holds `name` in any case.
fn lists(names: &[String], name: &str) -> bool {
    names.iter().any(|listed| listed.eq_ignore_ascii_case(name))
}

/// The names of the datasheet list `text`.
fn list_of(text: &str) -> Vec<String> {
    text.split(LIST_SEPARATOR)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The invite activities by the CRC-32 of their lowercase name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InviteRules {
    activities: HashMap<u32, InviteActivity>,
}

impl InviteRules {
    /// The activities of `tables`; a row with a negative duration or distance is left out.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::of(
            tables
                .generic_invite_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let seconds = u64::try_from(row.duration_sec).ok()?;
                    let distance = u16::try_from(row.max_distance).ok()?;
                    Some(InviteActivity {
                        name: row.activity_crc.clone(),
                        duration_ms: seconds.saturating_mul(MS_PER_SECOND),
                        max_distance_m: f32::from(distance),
                        min_level: row
                            .min_level
                            .and_then(|level| u32::try_from(level).ok())
                            .unwrap_or_default(),
                        allow_in_sanctuary: row.allow_in_sanctuary,
                        disallowed_game_modes: list_of(&row.disallow_in_game_modes),
                        disallowed_water_depths: row
                            .disallowed_water_depths
                            .as_deref()
                            .map(list_of)
                            .unwrap_or_default(),
                    })
                }),
        )
    }

    /// The rules of `activities`.
    pub fn of(activities: impl IntoIterator<Item = InviteActivity>) -> Self {
        Self {
            activities: activities
                .into_iter()
                .map(|activity| (lowercase_crc32(&activity.name), activity))
                .collect(),
        }
    }

    /// The activity whose lowercase name has the CRC-32 `crc`.
    pub fn activity(&self, crc: u32) -> Option<&InviteActivity> {
        self.activities.get(&crc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client's `Trade` row: 10 seconds, 10 metres.
    #[test]
    fn an_activity_is_found_by_the_crc_the_client_sends() {
        let rules = InviteRules::of([InviteActivity {
            name: "Trade".to_owned(),
            duration_ms: 10_000,
            max_distance_m: 10.0,
            ..InviteActivity::default()
        }]);
        let trade = rules.activity(0x7e1a_4366).expect("trade");
        assert_eq!(trade.name, "Trade");
        assert!(rules.activity(0).is_none());
    }

    #[test]
    fn a_listed_game_mode_is_disallowed_in_any_case() {
        let duel = InviteActivity {
            disallowed_game_modes: vec!["OutpostRush".to_owned(), "Duel".to_owned()],
            ..InviteActivity::default()
        };
        assert!(duel.disallows_game_mode("outpostrush"));
        assert!(duel.disallows_game_mode("Duel"));
        assert!(!duel.disallows_game_mode("OpenWorld"));
    }

    /// A datasheet list: its names without the empty end (`Deep,`), in any case.
    #[test]
    fn a_listed_water_depth_is_disallowed_in_any_case() {
        let duel = InviteActivity {
            disallowed_water_depths: list_of("Deep,"),
            ..InviteActivity::default()
        };
        assert_eq!(duel.disallowed_water_depths, ["Deep"]);
        assert!(duel.disallows_water_depth("deep"));
        assert!(!duel.disallows_water_depth("Shallow"));
    }

    /// The client's `Duel` row (build 25810808): its invite waits 10 s, and its players stand
    /// within 20 m, are level 10 or more, out of a sanctuary, out of the listed game modes and
    /// out of deep water.
    #[test]
    #[ignore = "needs the build 25810808 content bundle in NW_CONTENT_DIR"]
    fn the_real_duel_row_holds_its_entry_rules() {
        /// The duel row's values.
        const DURATION_MS: u64 = 10_000;
        const MAX_DISTANCE_M: f32 = 20.0;
        const MIN_LEVEL: u32 = 10;
        let bundle =
            nw_content::ContentBundle::load(&nw_content::layout::repo_layout()).expect("bundle");
        let rules = InviteRules::from_tables(&bundle.tables);
        let duel = rules.activity(lowercase_crc32("Duel")).expect("duel");
        assert_eq!(duel.duration_ms, DURATION_MS);
        assert!((duel.max_distance_m - MAX_DISTANCE_M).abs() < f32::EPSILON);
        assert_eq!(duel.min_level, MIN_LEVEL);
        assert!(!duel.allow_in_sanctuary);
        for mode in ["Dungeon", "OutpostRush", "Duel", "Arena3v3", "Catacombs"] {
            assert!(duel.disallows_game_mode(mode), "{mode}");
        }
        assert!(!duel.disallows_game_mode("OpenWorld"));
        assert!(duel.disallows_water_depth("Deep"));
        assert!(!duel.disallows_water_depth("Shallow"));
        let trade = rules.activity(lowercase_crc32("Trade")).expect("trade");
        assert_eq!(trade.min_level, 0, "no lowest level");
        assert!(trade.allow_in_sanctuary);
        assert!(trade.disallowed_water_depths.is_empty());
    }
}
