// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool dungeon-entrances`: the entrance slices of the instances
//! ([`nw_content::dungeon_entrances`]) from the game paks: every slice with the name of an
//! entrance ([`nw_content::dungeon_entrances::entrance_rest`]) and an entrance component.
//!
//! An entrance is an object of the level, so its card names no slice and it sends no place. It
//! sends the first state of its slayer script and of its delayed events (Observed). Its
//! detection volume sends the times players went in and out: live, and Unknown before the first
//! player, so the table has none.

use std::path::PathBuf;

use nw_content::dungeon_entrances::{DungeonEntrances, EntranceSlice, entrance_rest};
use nw_content::layout::{ContentLayout, DUNGEON_ENTRANCES};
use nw_content::service_table;
use nw_formats::asset_catalog::{DYNAMIC_SLICE_EXTENSION, SLICES_FOLDER};
use nw_formats::objectstream::Element;
use nw_world::slice_components::replicated_components;
use nw_world::stations::DELAYED_EVENT;

use crate::collision::PakIndex;
use crate::dungeon_scripts::slice_root;
use crate::error::ToolError;
use crate::slice_states::{SLAYER_SCRIPT, member, rest_state};

/// The dungeon entrance component (member class 3105; the client registers it in
/// `FUN_143008230`).
const DUNGEON_ENTRANCE: [u8; 16] = 0x9c98_e3e3_0c66_4d1d_840f_ce2a_8a18_9835_u128.to_be_bytes();

/// What `dungeon-entrances` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DungeonEntrancesReport {
    /// The file.
    pub path: PathBuf,
    /// The entrance slices.
    pub slices: usize,
}

/// Writes the entrance file of `layout` from the paks of `index`.
///
/// # Errors
///
/// Returns [`ToolError`] when a slice cannot be read or the file cannot be written.
pub fn build_dungeon_entrances(
    index: &PakIndex,
    layout: &ContentLayout,
) -> Result<DungeonEntrancesReport, ToolError> {
    let paths = index.paths(|path| entrance_name(path).is_some());
    let mut table = DungeonEntrances::default();
    for (path, root) in index.read_each(&paths, slice_root) {
        let root = root??;
        if let Some(name) = entrance_name(&path) {
            table.entrances.extend(entrance_slice(name, &root)?);
        }
    }
    table
        .entrances
        .sort_by(|left, right| left.slice.cmp(&right.slice));
    let report = DungeonEntrancesReport {
        path: layout.file(DUNGEON_ENTRANCES),
        slices: table.len(),
    };
    service_table::write(&table, &report.path)?;
    Ok(report)
}

/// The name a capital gives the entrance slice at the pak path `path`; `None` for another entry.
fn entrance_name(path: &str) -> Option<&str> {
    let name = path
        .strip_prefix(SLICES_FOLDER)?
        .strip_suffix(DYNAMIC_SLICE_EXTENSION)?;
    entrance_rest(name.rsplit('/').next()?).map(|_| name)
}

/// The row of the slice `root` named `name`; `None` for one without an entrance component.
fn entrance_slice(name: &str, root: &Element) -> Result<Option<EntranceSlice>, ToolError> {
    let components = replicated_components(root);
    let Some(entrance) = components
        .iter()
        .find(|component| component.class == DUNGEON_ENTRANCE)
    else {
        return Ok(None);
    };
    Ok(Some(EntranceSlice {
        slice: name.to_owned(),
        entrance_component: u64::from(entrance.index),
        members: components
            .iter()
            .filter(|component| [SLAYER_SCRIPT, DELAYED_EVENT].contains(&component.class))
            .filter_map(|component| Some(member(component, rest_state(component)?)))
            .map(|member| Ok(member.encode()?))
            .collect::<Result<_, ToolError>>()?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entrance_is_named_as_its_capital_names_it() {
        assert_eq!(
            entrance_name("slices/dungeon/entrance/dungeonentrance_test.dynamicslice"),
            Some("dungeon/entrance/dungeonentrance_test")
        );
        assert_eq!(
            entrance_name("slices/dungeon/entrance/other.dynamicslice"),
            None
        );
        assert_eq!(
            entrance_name("slices/dungeonentrance_test.dynamicslice.meta"),
            None
        );
    }
}
