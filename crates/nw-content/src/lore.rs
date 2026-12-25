// SPDX-License-Identifier: AGPL-3.0-or-later
//! The lore notes (`LoreData`): the title an interaction names and the achievement a note sets
//! once it is in the journal.

use nw_formats::objectstream::lowercase_crc32;

use crate::Tables;

/// Starts a localized name, such as the title of a note.
const LOCALIZED_MARK: char = '@';
/// Starts the achievement of a note whose row names none; the rest is its title without the
/// [`LOCALIZED_MARK`] (Inferred: the ship's manifest `@00_Aeternum_Title_31_01` and the task that
/// waits for `Lore_unlock_00_Aeternum_Title_31_01`).
const LORE_ACHIEVEMENT_PREFIX: &str = "Lore_unlock_";

/// One lore note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoreNote {
    /// The CRC-32 of the lowercase `LoreID`, as the lore points of a level name it.
    pub id: u32,
    /// `Title`: the name the interaction with the note carries.
    pub title: String,
    /// The achievement it sets: `AchievementId`, or one made of the title.
    pub achievement: String,
}

impl LoreNote {
    /// The note `lore_id` of title `title`, whose row names the achievement `achievement`.
    pub fn new(lore_id: &str, title: &str, achievement: Option<&str>) -> Self {
        let achievement = achievement.map(str::trim).filter(|id| !id.is_empty());
        Self {
            id: lowercase_crc32(lore_id),
            title: title.to_owned(),
            achievement: achievement.map_or_else(
                || {
                    let title = title.trim_start_matches(LOCALIZED_MARK);
                    format!("{LORE_ACHIEVEMENT_PREFIX}{title}")
                },
                str::to_owned,
            ),
        }
    }
}

/// The notes of `tables`.
pub fn notes(tables: &Tables) -> impl Iterator<Item = LoreNote> {
    tables
        .lore_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| LoreNote::new(&row.lore_id, &row.title, row.achievement_id.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_sets_the_achievement_of_its_row_or_of_its_title() {
        let named = LoreNote::new("Note", "@99A_Title_01_01", Some("Lore_unlock_99A_01_01"));
        assert_eq!(named.achievement, "Lore_unlock_99A_01_01");
        assert_eq!(named.title, "@99A_Title_01_01");
        assert_eq!(named.id, lowercase_crc32("note"));
        let unnamed = LoreNote::new("Note", "@00_Aeternum_Title_31_01", Some(" "));
        assert_eq!(unnamed.achievement, "Lore_unlock_00_Aeternum_Title_31_01");
    }
}
