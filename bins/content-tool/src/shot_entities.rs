// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool shot-entities`: the projectile entity of each shot of a player ([`nw_content::shot_entities`]), from the game paks and the content bundle.
//!
//! A shot comes from one of two places (Observed, build 25810808):
//!
//! - a `CAGE-RangedAttack` clip of a weapon's animation database, or of an entry of the player's
//!   whose weapon tags are the weapon's: its damage row and its attack of the weapon's ranged
//!   profile; its slice is the clip's `SliceOverride`, else the weapon's ammunition;
//! - a spell row with a ranged attack: its damage row, its attack and its `SpellPrefabPath`.
//!
//! The projectile state goes to the slice's projectile component, with the attack's flat index
//! in the ranged attack database and the row's place in the player damage table. Inferred: the
//! card names the weapon's damage effect when the slice has the tag 4 (`m_sliceTags`) and its
//! damage row is of the type `Thrust` or `Slash`. The start speed is `m_baseSpeed` (Observed; a
//! fully drawn bow adds `m_extraSpeed`, Observed: 125 m/s of 100 and 25).

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::combat::DEFAULT_PLAYER_DAMAGE_TABLE;
use nw_content::layout::{ContentLayout, SHOT_ENTITIES};
use nw_content::service_table;
use nw_content::shot_entities::{ShotEntityFile, ShotEntityRow};
use nw_formats::asset_catalog::SLICES_FOLDER;
use nw_formats::mannequin::Fragment;
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_world::camps::POSITION;
use nw_world::slice_components::replicated_components;

use crate::ai_data::{PROJECTILE_COMPONENT_TYPE, SLICE_OVERRIDE_PARAM, STUCK_LIFETIME};
use crate::collision::PakIndex;
use crate::error::ToolError;
use crate::player_attacks::{
    BundleRows, DAMAGE_ROW, RANGED_ATTACK_NAME, RANGED_CLIP, find_field, read_sources,
    slice_flight, slice_path,
};
use crate::source::GameSource;
use crate::world::stream_of;

/// The tag of a slice whose card names the weapon's effect.
const WEAPON_EFFECT_TAG: u32 = 4;
const SLICE_TAGS_FIELD: &str = "m_sliceTags";
/// Between the tags of a `MannequinTag` cell.
const CELL_SEPARATOR: char = ',';
/// The fragment of a fully drawn bow's shot.
const FULL_DRAW_FRAGMENT: &str = "Bow_Shoot_Charged";
/// The damage types of the rows whose card names the weapon's effect.
const WEAPON_EFFECT_DAMAGE: [&str; 2] = ["Thrust", "Slash"];

/// What `shot-entities` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShotEntitiesReport {
    /// The file.
    pub path: PathBuf,
    /// The rows.
    pub shots: usize,
    /// The damage rows and attacks that clips with different slices share: the first one counts.
    pub shared: Vec<String>,
    /// Slices that are not in the paks or hold no projectile component.
    pub skipped: BTreeSet<String>,
}

/// One shot of the player's data.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shot {
    /// The spell that fires it; `None` for a weapon's clip.
    spell: Option<String>,
    damage_row: String,
    /// The pak path of its projectile slice.
    slice: String,
    /// Its flat index in the ranged attack database.
    ranged_attack: u64,
    /// A fully drawn bow fires it.
    full_draw: bool,
}

/// The tags of the `MannequinTag` cell `cell`.
fn tags(cell: &str) -> impl Iterator<Item = &str> {
    cell.split(CELL_SEPARATOR).map(str::trim)
}

/// What a projectile slice gives its shots.
#[derive(Debug, Clone, PartialEq)]
struct ProjectileSlice {
    component: u64,
    position_component: Option<u64>,
    has_effect_tag: bool,
    base_speed_mps: f32,
    extra_speed_mps: f32,
    flying_lifetime_s: f32,
    stuck_lifetime_s: f32,
}

impl ProjectileSlice {
    fn of(root: &Element) -> Option<Self> {
        let components = replicated_components(root);
        let index_of = |class| {
            components
                .iter()
                .find(|component| component.class == class)
                .map(|component| u64::from(component.index))
        };
        let flight = slice_flight(root)?;
        Some(Self {
            component: index_of(PROJECTILE_COMPONENT_TYPE)?,
            position_component: index_of(POSITION),
            has_effect_tag: find_field(root, lowercase_crc32(SLICE_TAGS_FIELD)).is_some_and(
                |tags| {
                    std::iter::once(tags)
                        .chain(&tags.children)
                        .any(|tag| tag.as_u32() == Ok(WEAPON_EFFECT_TAG))
                },
            ),
            base_speed_mps: flight.base_speed_mps,
            extra_speed_mps: flight.extra_speed_mps,
            flying_lifetime_s: flight.lifetime_s,
            stuck_lifetime_s: find_field(root, lowercase_crc32(STUCK_LIFETIME))?
                .as_f32()
                .ok()?,
        })
    }
}

/// Writes the shot entity file of `layout` from the paks and the rows of `tables`.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read or the file cannot be written.
pub fn build_shot_entities(
    source: &GameSource,
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<ShotEntitiesReport, ToolError> {
    let rows = BundleRows::of(tables);
    let sources = read_sources(source, &rows)?;
    let damage_rows: HashMap<String, (u16, bool)> = tables
        .damage_data
        .iter()
        .filter(|table| table.unique_id == DEFAULT_PLAYER_DAMAGE_TABLE)
        .flat_map(|table| &table.rows)
        .zip(0_u16..)
        .map(|(row, index)| {
            let effect = row
                .damage_type
                .as_deref()
                .is_some_and(|kind| WEAPON_EFFECT_DAMAGE.contains(&kind));
            (row.damage_id.to_lowercase(), (index, effect))
        })
        .collect();
    let mut shots: Vec<Shot> = Vec::new();
    let weapon_tags: HashSet<&str> = rows
        .shooters()
        .flat_map(|shooter| tags(shooter.cell))
        .collect();
    for (shooter, clip, full_draw) in rows.shooters().flat_map(|shooter| {
        let of_player = |fragment: &&Fragment| {
            let mut own = fragment
                .tags
                .iter()
                .filter(|tag| weapon_tags.contains(tag.as_str()))
                .peekable();
            own.peek().is_some() && own.all(|tag| tags(shooter.cell).any(|cell| cell == tag))
        };
        let of_weapon = sources
            .attach
            .get(shooter.attach)
            .into_iter()
            .flat_map(|adb| &adb.fragments);
        of_weapon
            .chain(
                sources
                    .player
                    .iter()
                    .flat_map(|adb| &adb.fragments)
                    .filter(of_player),
            )
            .flat_map(|fragment| {
                fragment
                    .clips_of(RANGED_CLIP)
                    .map(move |clip| (shooter, clip, fragment.name == FULL_DRAW_FRAGMENT))
            })
            .collect::<Vec<_>>()
    }) {
        let slice = clip
            .param(SLICE_OVERRIDE_PARAM)
            .filter(|slice| !slice.is_empty())
            .map(str::to_lowercase)
            .or_else(|| shooter.ammo_prefab.map(slice_path));
        let attack = (
            shooter.profile.to_owned(),
            clip.param(RANGED_ATTACK_NAME)
                .unwrap_or_default()
                .to_owned(),
        );
        if let (Some(damage_row), Some(slice), Some(shot)) = (
            clip.param(DAMAGE_ROW),
            slice,
            sources.ranged.get(&attack).filter(|shot| !shot.hit_scan),
        ) {
            shots.push(Shot {
                spell: None,
                damage_row: damage_row.to_owned(),
                slice,
                ranged_attack: shot.index,
                full_draw,
            });
        }
    }
    shots.extend(
        tables
            .spell_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let attack = (
                    row.ranged_attack_profile.clone()?,
                    row.ranged_attack_name.clone()?,
                );
                Some(Shot {
                    spell: Some(row.spell_id.clone()),
                    damage_row: row.damage_table_row.clone()?,
                    slice: slice_path(row.spell_prefab_path.as_deref()?),
                    ranged_attack: sources
                        .ranged
                        .get(&attack)
                        .filter(|shot| !shot.hit_scan)?
                        .index,
                    full_draw: false,
                })
            }),
    );
    let assets = index.slice_assets(SLICES_FOLDER)?;
    let paths: Vec<String> = shots
        .iter()
        .map(|shot| shot.slice.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut slices = HashMap::new();
    for (path, read) in index.read_each(&paths, |path, bytes| {
        stream_of(path, &bytes).map(|root| ProjectileSlice::of(&root))
    }) {
        if let Some(slice) = read.map_err(crate::source::SourceError::from)?? {
            slices.insert(path, slice);
        }
    }
    let mut report = ShotEntitiesReport {
        path: layout.file(SHOT_ENTITIES),
        ..ShotEntitiesReport::default()
    };
    let mut by_source: BTreeMap<_, (Shot, ShotEntityRow)> = BTreeMap::new();
    for shot in shots {
        let Some(&(row_index, effect)) = damage_rows.get(&shot.damage_row.to_lowercase()) else {
            continue;
        };
        let (Some(slice), Some((asset, _))) = (slices.get(&shot.slice), assets.get(&shot.slice))
        else {
            report.skipped.insert(shot.slice);
            continue;
        };
        let row = ShotEntityRow {
            spell: shot.spell.clone(),
            damage_row: shot.damage_row.clone(),
            row_index,
            asset: hex::encode(asset),
            component: slice.component,
            position_component: slice.position_component,
            ranged_attack: shot.ranged_attack,
            weapon_effect: slice.has_effect_tag && effect,
            base_speed_mps: if shot.full_draw {
                slice.base_speed_mps + slice.extra_speed_mps
            } else {
                slice.base_speed_mps
            },
            flying_lifetime_s: slice.flying_lifetime_s,
            stuck_lifetime_s: slice.stuck_lifetime_s,
        };
        // a spell fires one shot; a weapon clip's is its damage row's and attack's
        let source = match &shot.spell {
            Some(spell) => (Some(spell.clone()), String::new(), 0),
            None => (None, shot.damage_row.clone(), shot.ranged_attack),
        };
        match by_source.entry(source) {
            Entry::Vacant(free) => {
                free.insert((shot, row));
            }
            Entry::Occupied(known) if known.get().0 == shot => {}
            Entry::Occupied(known) => report.shared.push(format!(
                "{} {}: {} | {}",
                shot.damage_row,
                shot.ranged_attack,
                known.get().0.slice,
                shot.slice
            )),
        }
    }
    report.shared.sort();
    report.shared.dedup();
    report.shots = by_source.len();
    let shots = by_source.into_values().map(|(_, row)| row).collect();
    service_table::write(&ShotEntityFile { shots }, &report.path)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tags_of_a_cell_are_split_at_its_commas() {
        let of_cell: Vec<&str> = tags("MagicGauntlet, Ice").collect();
        assert_eq!(of_cell, ["MagicGauntlet", "Ice"]);
    }
}
