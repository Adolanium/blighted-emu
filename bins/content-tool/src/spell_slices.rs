// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool spell-slices`: the slice of each spell ([`nw_content::spell_slices`]) from the
//! spell rows and the slices of the game paks.
//!
//! A spell's slice is its row's `SpellPrefabPath`. A spell whose row names none has the
//! `SecondaryPrefabPath` of each spell that casts it (`SecondarySpellID`), so its rows are per
//! parent (Observed, build 25810808: `AI_GhastlyHatchet_StickyHatchetBoom` has a close and a far
//! slice).
//!
//! The states are the rest states of the slice's components ([`rest_state`]) of
//! [`SENT_CLASSES`]. The ALC and the vitals are live, so they go into `unfilled`. Unknown: when
//! a spell entity sends its projectile, temporary affiliation, territory interface or event
//! timeline classes 16, 3563, 1746 and 366 (retail sends them for some spells with the
//! component and not for others), so they are left out, but for the affiliation of the spells of
//! [`MEASURED_SPELL_SIDES`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::layout::{ContentLayout, SPELL_SLICES};
use nw_content::measured::prefabs::{MEASURED_SPELL_SIDES, MeasuredSide};
use nw_content::service_table;
use nw_content::spell_slices::{SpellSliceFile, SpellSliceRow};
use nw_formats::asset_catalog::{DYNAMIC_SLICE_EXTENSION, SLICES_FOLDER};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::{ALC_TYPE_INDEX, BundleMember, MemberState, MessageError, VITALS_TYPE_INDEX};
use nw_world::camps::{DAMAGE_RECEIVER, POSITION, VITALS};
use nw_world::level_script::pak_path;
use nw_world::prefab_slices::{ALC, ALIGN_TO_TERRAIN, GATHERABLE_CONTROLLER};
use nw_world::slice_components::replicated_components;
use nw_world::stations::{DELAYED_EVENT, OWNERSHIP};

use crate::collision::PakIndex;
use crate::error::ToolError;
use crate::slice_states::{
    BEAM_ATTACK, EVENT_TIMELINE, TEMPORARY_AFFILIATION, TIMELINE, member, rest_members,
    temporary_affiliations,
};
use crate::world::stream_of;

/// The spell component (member class 2912).
const SPELL: [u8; 16] = 0x2412_ac34_f256_4124_9035_6c73_124d_cfb6_u128.to_be_bytes();
/// The classes a spell entity sends at rest.
const SENT_CLASSES: [[u8; 16]; 7] = [
    DELAYED_EVENT,
    DAMAGE_RECEIVER,
    ALIGN_TO_TERRAIN,
    BEAM_ATTACK,
    GATHERABLE_CONTROLLER,
    EVENT_TIMELINE,
    TIMELINE,
];
/// The ownership's field that sends its state to the clients.
const OWNERSHIP_SENT_FIELD: &str = "m_needsTeamAlignmentInfoOnClient";

/// What `spell-slices` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpellSlicesReport {
    /// The file.
    pub path: PathBuf,
    /// The rows.
    pub rows: usize,
    /// The slices the spell rows name.
    pub slices: usize,
    /// Slice paths named but not in the paks.
    pub missing: Vec<String>,
    /// The slices without a spell component: no spell state could be sent.
    pub without_spell: usize,
}

/// A spell and, for a slice its caster's row names, that caster.
type SpellKey = (u32, Option<u32>);

/// The pak path of the slice a spell row's prefab path cell `hint` names; `None` when it is empty.
pub(crate) fn prefab_slice(hint: Option<&str>) -> Option<String> {
    let hint = hint?.trim();
    (!hint.is_empty())
        .then(|| format!("{SLICES_FOLDER}{}{DYNAMIC_SLICE_EXTENSION}", pak_path(hint)))
}

/// The slice path of each spell of `tables` (module doc).
fn slice_paths(tables: &Tables) -> BTreeMap<SpellKey, String> {
    let rows = || tables.spell_data.iter().flat_map(|table| &table.rows);
    let mut paths = BTreeMap::new();
    let mut without = BTreeSet::new();
    for row in rows() {
        let spell = lowercase_crc32(&row.spell_id);
        match prefab_slice(row.spell_prefab_path.as_deref()) {
            Some(path) => {
                paths.insert((spell, None), path);
            }
            None => {
                without.insert(spell);
            }
        }
    }
    for row in rows() {
        let Some(inner) = row.secondary_spell_id.as_deref().map(str::trim) else {
            continue;
        };
        let inner = lowercase_crc32(inner);
        if !without.contains(&inner) {
            continue;
        }
        if let Some(path) = prefab_slice(row.secondary_prefab_path.as_deref()) {
            paths.insert((inner, Some(lowercase_crc32(&row.spell_id))), path);
        }
    }
    paths
}

/// The row of the slice `root` for spell 0, without its asset; `None` when it has no spell
/// component.
fn slice_row(path: &str, root: &Element) -> Result<Option<SpellSliceRow>, MessageError> {
    let components = replicated_components(root);
    // Observed (4 slices of build 25810808 with two): the state goes to the last one.
    let of_class = |class| {
        components
            .iter()
            .rfind(|component| component.class == class)
    };
    let Some(spell) = of_class(SPELL) else {
        return Ok(None);
    };
    let live = |class, type_index: u64| {
        of_class(class).map(|component| format!("{}:{type_index}", component.index))
    };
    let mut members = rest_members(
        components
            .iter()
            .filter(|component| SENT_CLASSES.contains(&component.class)),
    )?;
    if MEASURED_SPELL_SIDES.contains(&path)
        && let Some(component) = of_class(TEMPORARY_AFFILIATION)
    {
        let side = temporary_affiliations(MeasuredSide::Boss.affiliations());
        members.push(hex::encode(member(component, side).encode()?));
    }
    Ok(Some(SpellSliceRow {
        spell: 0,
        parent: None,
        asset: String::new(),
        spell_component: u64::from(spell.index),
        ownership_component: of_class(OWNERSHIP)
            .filter(|ownership| ownership.flag(OWNERSHIP_SENT_FIELD))
            .map(|ownership| u64::from(ownership.index)),
        position_component: of_class(POSITION).map(|position| u64::from(position.index)),
        members,
        unfilled: [live(ALC, ALC_TYPE_INDEX), live(VITALS, VITALS_TYPE_INDEX)]
            .into_iter()
            .flatten()
            .collect(),
    }))
}

/// Whether the row of the slice `path` in `rows` sends a temporary affiliation.
fn has_side(rows: &HashMap<String, Option<SpellSliceRow>>, path: &str) -> bool {
    rows.get(path)
        .and_then(Option::as_ref)
        .into_iter()
        .flat_map(|row| &row.members)
        .filter_map(|member| hex::decode(member).ok())
        .filter_map(|bytes| BundleMember::read_from(&bytes).ok())
        .any(|(member, _)| matches!(member.state, MemberState::TemporaryAffiliation(_)))
}

/// Writes the spell slice file of `layout` from the paks of `index` and the spell rows of
/// `tables`.
///
/// # Errors
///
/// Returns [`ToolError`] when the catalog or a slice cannot be read, or the file cannot be
/// written.
pub fn build_spell_slices(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<SpellSlicesReport, ToolError> {
    let assets = index.slice_assets(SLICES_FOLDER)?;
    let paths = slice_paths(tables);
    let wanted: Vec<String> = paths
        .values()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .cloned()
        .collect();
    let mut rows = HashMap::new();
    let mut without_spell = 0;
    for (path, read) in index.read_each(&wanted, |path, bytes| {
        Ok::<_, ToolError>(slice_row(path, &stream_of(path, &bytes)?)?)
    }) {
        let row = read.map_err(crate::source::SourceError::from)??;
        without_spell += usize::from(row.is_none());
        rows.insert(path, row);
    }
    let unmet: Vec<String> = MEASURED_SPELL_SIDES
        .iter()
        .filter(|path| !has_side(&rows, path))
        .map(|path| (*path).to_owned())
        .collect();
    if !unmet.is_empty() {
        return Err(ToolError::MeasuredSpellSides(unmet));
    }
    let mut report = SpellSlicesReport {
        path: layout.file(SPELL_SLICES),
        slices: wanted.len(),
        missing: wanted
            .into_iter()
            .filter(|path| !(rows.contains_key(path) && assets.contains_key(path)))
            .collect(),
        without_spell,
        rows: 0,
    };
    let spells: Vec<SpellSliceRow> = paths
        .into_iter()
        .filter_map(|((spell, parent), path)| {
            let row = rows.get(&path)?.clone()?;
            Some(SpellSliceRow {
                spell,
                parent,
                asset: hex::encode(assets.get(&path)?.0),
                ..row
            })
        })
        .collect();
    report.rows = spells.len();
    service_table::write(&SpellSliceFile { spells }, &report.path)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_content::generated::SpellData;

    use crate::slice_states::tests::{component, slice};

    fn row(cells: serde_json::Value) -> SpellData {
        serde_json::from_value(cells).expect("row")
    }

    #[test]
    fn a_spell_of_a_measured_side_sends_it() {
        let root = slice(
            true,
            vec![
                component(SPELL, 1, Vec::new()),
                component(TEMPORARY_AFFILIATION, 4, Vec::new()),
            ],
        );
        let sent = |path: &str| {
            let row = slice_row(path, &root).expect("a state").expect("a spell");
            has_side(&HashMap::from([(path.to_owned(), Some(row))]), path)
        };
        for path in MEASURED_SPELL_SIDES {
            assert!(sent(path), "{path}");
        }
        assert!(!sent(
            "slices/characters/spellslices/test_spell.dynamicslice"
        ));
        assert!(!has_side(&HashMap::new(), MEASURED_SPELL_SIDES[0]));
    }

    #[test]
    fn a_spell_without_a_prefab_takes_the_one_of_each_spell_that_casts_it() {
        let rows = vec![
            row(
                serde_json::json!({"spell_id": "Throw", "spell_prefab_path": "Spells\\Throw",
                "secondary_spell_id": "Boom", "secondary_prefab_path": "spells/boom"}),
            ),
            row(serde_json::json!({"spell_id": "FarThrow",
                "secondary_spell_id": "Boom", "secondary_prefab_path": "spells/farboom"})),
            row(serde_json::json!({"spell_id": "Boom", "spell_prefab_path": " "})),
            row(serde_json::json!({"spell_id": "Cast",
                "secondary_spell_id": "Throw", "secondary_prefab_path": "spells/other"})),
        ];
        let tables = Tables {
            spell_data: vec![nw_content::table::Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }],
            ..Tables::default()
        };
        let id = lowercase_crc32;
        let slice = |name: &str| format!("slices/spells/{name}.dynamicslice");
        let expected = BTreeMap::from([
            ((id("Throw"), None), slice("throw")),
            ((id("Boom"), Some(id("Throw"))), slice("boom")),
            ((id("Boom"), Some(id("FarThrow"))), slice("farboom")),
        ]);
        assert_eq!(slice_paths(&tables), expected);
    }
}
