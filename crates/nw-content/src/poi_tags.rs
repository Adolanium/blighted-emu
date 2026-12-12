// SPDX-License-Identifier: AGPL-3.0-or-later
//! The point-of-interest tags of the territories (`TerritoryDefinitions`): a quest task names a
//! point of interest by its `POITag` (`drowned_shipwreck_2_30125`, `watchtower`), and the client
//! names the territory areas the player enters and leaves by their `TerritoryID` (2297 and 6416;
//! retail 2026-09-18: 40148, a watchtower of the start beach).

use std::collections::HashMap;

use crate::Tables;

/// Separates the tags of one `POITag` cell (`spiritshrine_20312,fasttravel`).
const TAG_SEPARATOR: char = ',';

/// The tags of every territory by its id, and the game mode of each territory that names one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PoiTags {
    by_territory: HashMap<u32, Vec<String>>,
    game_modes: HashMap<u32, String>,
}

impl PoiTags {
    /// The tags and game modes of `TerritoryDefinitions` in `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        let rows = || {
            tables
                .territory_definition
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((u32::try_from(row.territory_id).ok()?, row)))
        };
        Self::build(rows().filter_map(|(territory, row)| Some((territory, row.poi_tag.clone()?))))
            .with_game_modes(
                rows().filter_map(|(territory, row)| Some((territory, row.game_mode.clone()?))),
            )
    }

    /// These tags with the `GameMode` cells of `territories` (territory id, game mode id); the
    /// first row of an id wins.
    #[must_use]
    pub fn with_game_modes(mut self, territories: impl IntoIterator<Item = (u32, String)>) -> Self {
        for (territory, mode) in territories {
            let mode = mode.trim();
            if !mode.is_empty() {
                self.game_modes
                    .entry(territory)
                    .or_insert_with(|| mode.to_owned());
            }
        }
        self
    }

    /// The game mode of the point of interest tagged `tag` (any case): the instance a player
    /// plays it in (`dungeon_forge_40351`, the entrance of the Empyrean Forge expedition, names
    /// `DungeonGreatCleave01`); `None` for an open world one. Of several territories with the
    /// tag, the lowest id's.
    pub fn game_mode_of(&self, tag: &str) -> Option<&str> {
        self.territories_with(tag)
            .into_iter()
            .find_map(|territory| self.game_modes.get(&territory))
            .map(String::as_str)
    }

    /// The tags of `territories` (territory id, `POITag` cell); the first row of an id wins.
    pub fn build(territories: impl IntoIterator<Item = (u32, String)>) -> Self {
        let mut by_territory = HashMap::new();
        for (territory, cell) in territories {
            let tags: Vec<String> = cell
                .split(TAG_SEPARATOR)
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_owned)
                .collect();
            if !tags.is_empty() {
                by_territory.entry(territory).or_insert(tags);
            }
        }
        Self {
            by_territory,
            game_modes: HashMap::new(),
        }
    }

    /// The tags of territory `territory`; none for a territory without one.
    pub fn of(&self, territory: u32) -> &[String] {
        self.by_territory.get(&territory).map_or(&[], Vec::as_slice)
    }

    /// The territories that carry tag `tag` (any case), in id order.
    pub fn territories_with(&self, tag: &str) -> Vec<u32> {
        let mut territories: Vec<u32> = self
            .by_territory
            .iter()
            .filter(|(_, tags)| tags.iter().any(|known| known.eq_ignore_ascii_case(tag)))
            .map(|(territory, _)| *territory)
            .collect();
        territories.sort_unstable();
        territories
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_territory_has_the_tags_of_its_cell() {
        // Build 25810808 rows: the start beach's watchtower and a shrine with two tags.
        const WATCHTOWER: u32 = 30_117;
        const SHRINE: u32 = 20_312;
        let tags = PoiTags::build([
            (WATCHTOWER, "watchtower".to_owned()),
            (SHRINE, "spiritshrine_20312, fasttravel".to_owned()),
            (WATCHTOWER, "other".to_owned()),
            (1, String::new()),
        ]);
        assert_eq!(tags.of(WATCHTOWER), ["watchtower"]);
        assert_eq!(tags.of(SHRINE), ["spiritshrine_20312", "fasttravel"]);
        assert!(tags.of(1).is_empty());
        assert!(tags.of(2).is_empty());
        assert_eq!(tags.territories_with("FastTravel"), [SHRINE]);
        assert!(
            tags.territories_with("other").is_empty(),
            "the first row of an id wins"
        );
    }

    #[test]
    fn a_point_of_interest_of_an_instance_names_its_game_mode() {
        // Build 25810808 rows: the Empyrean Forge entrance and an open world area.
        const FORGE: u32 = 40_351;
        const SHORES: u32 = 9_115;
        let tags = PoiTags::build([
            (FORGE, "dungeon_forge_40351".to_owned()),
            (SHORES, "windswardshores5".to_owned()),
        ])
        .with_game_modes([
            (FORGE, "DungeonGreatCleave01".to_owned()),
            (SHORES, " ".to_owned()),
        ]);
        assert_eq!(
            tags.game_mode_of("Dungeon_Forge_40351"),
            Some("DungeonGreatCleave01")
        );
        assert_eq!(tags.game_mode_of("windswardshores5"), None, "a blank cell");
        assert_eq!(tags.game_mode_of("unknown"), None);
    }
}
