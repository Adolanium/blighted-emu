// SPDX-License-Identifier: AGPL-3.0-or-later
//! The name key of each territory (`NameLocalizationKey` of `TerritoryDefinition`), for the
//! territory lines of the system chat that the social service sends: a war declared, an influence
//! race started and ended. `content-tool territory-names` writes it from the content bundle; the
//! social service loads no bundle.
//!
//! Observed (retail captures, 1886 `ReceiveLocalizedSystemChatMessage`): the `territoryName`
//! parameter of those lines is this key, for example `@WeaversFen`.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Tables;
use crate::layout::{ContentLayout, TERRITORY_NAMES};
use crate::service_table::{self, ServiceTableError};

/// One territory and its name key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerritoryName {
    /// `TerritoryID`.
    pub territory: u16,
    /// `NameLocalizationKey`, with its `@`.
    pub key: String,
}

/// Every territory with a name key, in territory id order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerritoryNames {
    /// The territories.
    pub names: Vec<TerritoryName>,
}

impl TerritoryNames {
    /// The territories of `tables` that have a name key.
    #[must_use]
    pub fn from_tables(tables: &Tables) -> Self {
        Self::build(
            tables
                .territory_definition
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (row.territory_id, row.name_localization_key.as_deref())),
        )
    }

    /// The names of the rows `rows` (`TerritoryID`, `NameLocalizationKey`); a row without a key
    /// or with an id out of range is left out.
    fn build<'a>(rows: impl Iterator<Item = (i64, Option<&'a str>)>) -> Self {
        let mut names: Vec<TerritoryName> = rows
            .filter_map(|(territory, key)| {
                Some(TerritoryName {
                    territory: u16::try_from(territory).ok()?,
                    key: key.filter(|key| !key.is_empty())?.to_owned(),
                })
            })
            .collect();
        names.sort_by_key(|name| name.territory);
        names.dedup_by_key(|name| name.territory);
        Self { names }
    }

    /// The name key of `territory`.
    #[must_use]
    pub fn key(&self, territory: u16) -> Option<&str> {
        self.names
            .binary_search_by_key(&territory, |name| name.territory)
            .ok()
            .map(|at| self.names[at].key.as_str())
    }

    /// Reads the table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`ServiceTableError`] when the file cannot be read or is no name table.
    pub fn load(layout: &ContentLayout) -> Result<Self, ServiceTableError> {
        service_table::load(layout, TERRITORY_NAMES)
    }

    /// Writes the table to `path`, creating parent folders.
    ///
    /// # Errors
    ///
    /// Returns [`ServiceTableError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), ServiceTableError> {
        service_table::write(self, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_are_by_territory_and_skip_rows_without_a_key() {
        let names = TerritoryNames::build(
            [
                (13, Some("@WeaversFen")),
                (2, Some("@Brightwood")),
                (99, None),
                (7, Some("")),
                (-1, Some("@Nowhere")),
            ]
            .into_iter(),
        );
        assert_eq!(names.key(2), Some("@Brightwood"));
        assert_eq!(names.key(13), Some("@WeaversFen"));
        assert_eq!(names.key(99), None);
        assert_eq!(names.key(7), None);
        assert_eq!(names.names.len(), 2);
    }

    #[test]
    fn the_table_reads_back_what_was_written() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "25810808");
        let names = TerritoryNames {
            names: vec![TerritoryName {
                territory: 10,
                key: "@CutlassKeys".to_owned(),
            }],
        };
        names.write(&layout.file(TERRITORY_NAMES)).expect("write");
        assert_eq!(TerritoryNames::load(&layout).expect("load"), names);
    }
}
