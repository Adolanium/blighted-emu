// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool territory-names`: the name key of every territory
//! ([`nw_content::territory_names`]) from the content bundle, for the social service. It needs no
//! game install.

use std::path::PathBuf;

use nw_content::ContentBundle;
use nw_content::layout::{ContentLayout, TERRITORY_NAMES};
use nw_content::territory_names::TerritoryNames;

use crate::error::ToolError;

/// What `territory-names` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerritoryNamesReport {
    /// The file.
    pub path: PathBuf,
    /// The territories in it.
    pub territories: usize,
}

/// Writes the territory names of `layout`, from its merged bundle.
///
/// # Errors
///
/// Returns [`ToolError`] when the bundle cannot be read or the table cannot be written.
pub fn write_territory_names(layout: &ContentLayout) -> Result<TerritoryNamesReport, ToolError> {
    let bundle = ContentBundle::load(layout)?;
    let names = TerritoryNames::from_tables(&bundle.tables);
    let path = layout.file(TERRITORY_NAMES);
    names.write(&path)?;
    Ok(TerritoryNamesReport {
        path,
        territories: names.names.len(),
    })
}
