// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ids of the game data close to one a game master typed that the data does not have, for
//! the answer of a GM command (`!quest`, `!questreset`, `!unlock`). Live 2026-12-30 01:38:03:
//! `!quest 16_Side_01` said only "no such quest"; the quest is `16_Side_01_Glyphs`
//! (`16_Side_01` is its achievement and the start of its task names).

/// How many close ids an answer names.
const MAX_CLOSE_IDS: usize = 5;
/// The most letters added, taken out or changed that make a close id of the typed one, when
/// the id does not hold the typed text (our choice: a slip of a few keys).
const MAX_EDITS: usize = 3;
/// The order of the ids that start with the typed text, before those that hold it elsewhere,
/// before those a few edits away.
const STARTS_WITH: usize = 0;
const HOLDS: usize = 1;
const EDITED: usize = 2;

/// Up to [`MAX_CLOSE_IDS`] of `ids` close to `typed` (any letter case): those that start with
/// it, then those that hold it, then those at most [`MAX_EDITS`] edits from it (fewest
/// first); the shorter id first within each, then by id.
pub(super) fn close_ids<'a>(typed: &str, ids: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let typed = typed.to_ascii_lowercase();
    let mut close: Vec<(usize, usize, &str)> = ids
        .into_iter()
        .filter_map(|id| {
            let lower = id.to_ascii_lowercase();
            let order = if lower.starts_with(&typed) {
                STARTS_WITH
            } else if lower.contains(&typed) {
                HOLDS
            } else {
                EDITED + edits_within(&typed, &lower, MAX_EDITS)?
            };
            Some((order, id.len(), id))
        })
        .collect();
    close.sort_unstable();
    close.dedup_by(|later, earlier| later.2.eq_ignore_ascii_case(earlier.2));
    close
        .into_iter()
        .take(MAX_CLOSE_IDS)
        .map(|(_, _, id)| id)
        .collect()
}

/// The answer to `typed`, an id the data does not have: `refusal`, then the close ids of
/// `ids` when there are some.
pub(super) fn with_close_ids<'a>(
    refusal: &str,
    typed: &str,
    ids: impl IntoIterator<Item = &'a str>,
) -> String {
    let close = close_ids(typed, ids);
    if close.is_empty() {
        refusal.to_owned()
    } else {
        format!("{refusal}; close ids: {}", close.join(", "))
    }
}

/// The letters to add, take out or change that make `to` of `from`, when they are at most
/// `most`; `None` for more.
fn edits_within(from: &str, to: &str, most: usize) -> Option<usize> {
    let (from, to) = (from.as_bytes(), to.as_bytes());
    if from.len().abs_diff(to.len()) > most {
        return None;
    }
    let mut above: Vec<usize> = (0..=to.len()).collect();
    for (row, from_byte) in from.iter().enumerate() {
        let mut here = vec![row + 1; to.len() + 1];
        for (column, to_byte) in to.iter().enumerate() {
            let change = above[column] + usize::from(from_byte != to_byte);
            here[column + 1] = change.min(above[column + 1] + 1).min(here[column] + 1);
        }
        if here.iter().all(|edits| *edits > most) {
            return None;
        }
        above = here;
    }
    above.last().copied().filter(|edits| *edits <= most)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Objective ids of `quests/console/c16_brimstonesands/javelindata_c16_objectives`.
    const BRIMSTONE: [&str; 4] = [
        "16_Side_01_Glyphs",
        "16_Side_02_MineScarabs",
        "16_Side_03_HuntJackal",
        "1625_0202_pastprologue",
    ];

    #[test]
    fn a_short_id_names_the_ids_that_start_with_it() {
        assert_eq!(close_ids("16_side_01", BRIMSTONE), ["16_Side_01_Glyphs"]);
        assert_eq!(
            with_close_ids("no such quest", "16_Side_01", BRIMSTONE),
            "no such quest; close ids: 16_Side_01_Glyphs"
        );
    }

    #[test]
    fn a_slip_of_a_few_keys_names_the_id_and_a_far_id_names_none() {
        assert_eq!(
            close_ids("16_Side_01_Glyps", BRIMSTONE),
            ["16_Side_01_Glyphs"]
        );
        assert_eq!(close_ids("Glyphs", BRIMSTONE), ["16_Side_01_Glyphs"]);
        assert!(close_ids("99G_MSQ_SM_PrepareWarfare", BRIMSTONE).is_empty());
        assert_eq!(
            with_close_ids("no such quest", "nothing_like_it", BRIMSTONE),
            "no such quest"
        );
    }

    #[test]
    fn edits_count_added_taken_and_changed_letters() {
        assert_eq!(edits_within("glyph", "glyph", MAX_EDITS), Some(0));
        assert_eq!(edits_within("glyps", "glyph", MAX_EDITS), Some(1));
        assert_eq!(edits_within("gyph", "glyph", MAX_EDITS), Some(1));
        assert_eq!(edits_within("glyph", "scarab", MAX_EDITS), None);
    }
}
