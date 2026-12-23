// SPDX-License-Identifier: AGPL-3.0-or-later
//! `player-slayer`: builds the player's Slayer sequence table (`combat/player-slayer.json`, read
//! by `nw_content::player_slayer`) from the game paks and the sequence recipes
//! (`combat/slayer-recipes.json`: the client's compiled player script, read out of the game
//! program).
//!
//! The table holds the fragments with the tags of their entries in the player's databases (an
//! entry's name is its sequence's) and the recipes.

use nw_content::player_slayer::{SlayerFragment, SlayerTable, parse_recipes};

use crate::player_attacks::AnimationSources;

/// What `player-slayer` built.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PlayerSlayerReport {
    /// The fragments with an entry.
    pub fragments: usize,
    /// The entries of the player's databases.
    pub entries: usize,
    /// The sequences.
    pub sequences: usize,
    /// The sequences with a name.
    pub named: usize,
    /// The sequences with tags of their own.
    pub tagged: usize,
}

/// The table of `sources` and the recipes file text `recipes`, with what it holds.
///
/// # Errors
///
/// Returns the JSON error when `recipes` is not the recipes file.
pub fn build_slayer(
    sources: &AnimationSources,
    recipes: &str,
) -> Result<(SlayerTable, PlayerSlayerReport), serde_json::Error> {
    let sequences = parse_recipes(recipes)?;
    let fragments: Vec<SlayerFragment> = sources
        .controller
        .fragment_scopes
        .iter()
        .map(|fragment| SlayerFragment {
            name: fragment.name.clone(),
            entries: sources
                .player
                .iter()
                .flat_map(|database| &database.fragments)
                .filter(|entry| entry.name.eq_ignore_ascii_case(&fragment.name))
                .map(|entry| entry.tags.clone())
                .collect(),
        })
        .filter(|fragment| !fragment.entries.is_empty())
        .collect();
    let report = PlayerSlayerReport {
        fragments: fragments.len(),
        entries: fragments
            .iter()
            .map(|fragment| fragment.entries.len())
            .sum(),
        sequences: sequences.len(),
        named: sequences
            .iter()
            .filter(|recipe| recipe.name.is_some())
            .count(),
        tagged: sequences
            .iter()
            .filter(|recipe| !recipe.tags.is_empty())
            .count(),
    };
    Ok((
        SlayerTable {
            fragments,
            sequences,
        },
        report,
    ))
}
