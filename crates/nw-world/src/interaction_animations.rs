// SPDX-License-Identifier: AGPL-3.0-or-later
//! The interaction animations of the level objects (`open-world/interaction-animations.json`,
//! written by `content-tool interaction-animations`, read by the open world sims): per slice name
//! that the world file gives a spawned slice or a capital, the `InteractionAnimationID` of its
//! slice's interaction (`HousingItemLieOnBed`, `HousingItemSitOnChair`, ...). A request of kind
//! `PlayInteractionAnimation` (64) names the object; the start fragment of its row of
//! `javelindata_interactionanimations` (`PlayerMannequinFragmentStartInteraction`) is the one the
//! player's `InteractionAnimation` plays ([`nw_content::player_cage::INTERACTION_SOURCE`]).
//!
//! Observed (pak slices of build 25810808): the field's name CRC `5d8732b6` is the lowercase
//! CRC-32 of `InteractionAnimationID` (the datasheet's column name); the inn bed slice
//! `poi_interactfurniture_bed_nomesh` holds `HousingItemLieOnBed`, its mirror
//! `HousingItemLieOnBedMirror`, the chairs `HousingItemSitOnChair`. Observed (live 2026-12-09,
//! three kind 64 requests in an inn): each target is the GDE id of a spawned slice of the world
//! file (`poi_interactfurniture_bed_nomesh` once, `poi_interactfurniture_bed_mirrored` twice).
//! The spawners name 31 open world beds `poi_interactfurniture_bed_mirrored`, a path the paks do
//! not hold: the name is looked up by the spawner's slice asset, not by its path.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use nw_content::Tables;
use nw_content::layout::{ContentLayout, INTERACTION_ANIMATIONS, write_atomic};
use nw_formats::objectstream::{Element, lowercase_crc32};
use serde::{Deserialize, Serialize};

use crate::capitals::capital_id;
use crate::records::WorldFile;
use crate::slice_data::DYNAMIC_SLICE_SUFFIX;

/// The slice field that names the interaction animation (a column name of
/// `javelindata_interactionanimations`).
const INTERACTION_ANIMATION_FIELD: &str = "InteractionAnimationID";
/// The low bits in which a request's facet entity and its object's id may differ: the tag of a
/// GDE id (3 for a capital, 7 for a spawned slice) and the bits a facet sets in them (the same
/// key as the level's interact tags, `nw_content::interact_tags`).
const FACET_LOW_BITS: u64 = 0b111;

/// The interaction animation ids of the slice `root`, each once, in slice order, without the
/// white space and NUL bytes around them; empty ones are left out.
pub fn interaction_animations_of(root: &Element) -> Vec<String> {
    let field = lowercase_crc32(INTERACTION_ANIMATION_FIELD);
    let mut ids = Vec::new();
    collect(root, field, &mut ids);
    ids
}

fn collect(element: &Element, field: u32, ids: &mut Vec<String>) {
    if element.name_crc == Some(field) {
        let text = String::from_utf8_lossy(&element.value);
        let id = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
        if !id.is_empty() && !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    for child in &element.children {
        collect(child, field, ids);
    }
}

/// The key of slice name `slice`: lowercase, without the `.dynamicslice` suffix (a spawner names
/// its slice without it, the data with it).
pub fn slice_key(slice: &str) -> String {
    let lower = slice.to_lowercase();
    lower
        .strip_suffix(DYNAMIC_SLICE_SUFFIX)
        .map_or_else(|| lower.clone(), str::to_owned)
}

/// The interaction animation of each slice name ([`slice_key`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceAnimations {
    /// The `InteractionAnimationID` by slice key.
    pub by_slice: BTreeMap<String, String>,
}

/// Why the file cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum InteractionAnimationsError {
    /// The file cannot be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not interaction animations.
    #[error("{path}: {source}")]
    Json {
        /// The file.
        path: PathBuf,
        /// Why.
        source: serde_json::Error,
    },
}

impl SliceAnimations {
    /// The animation of the slice named `slice` (any case, with or without its suffix).
    pub fn of(&self, slice: &str) -> Option<&str> {
        self.by_slice.get(&slice_key(slice)).map(String::as_str)
    }

    /// Reads the file of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`InteractionAnimationsError`] when the file cannot be read or is not
    /// interaction animations.
    pub fn load(layout: &ContentLayout) -> Result<Self, InteractionAnimationsError> {
        let path = layout.file(INTERACTION_ANIMATIONS);
        let bytes = std::fs::read(&path).map_err(|source| InteractionAnimationsError::Io {
            path: path.clone(),
            source,
        })?;
        serde_json::from_slice(&bytes)
            .map_err(|source| InteractionAnimationsError::Json { path, source })
    }

    /// Writes the file to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`InteractionAnimationsError`] when a value cannot be written or the file cannot
    /// be.
    pub fn write(&self, path: &Path) -> Result<(), InteractionAnimationsError> {
        let text = serde_json::to_string_pretty(self).map_err(|source| {
            InteractionAnimationsError::Json {
                path: path.to_path_buf(),
                source,
            }
        })?;
        write_atomic(path, text.as_bytes()).map_err(|source| InteractionAnimationsError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// The start fragment of each row of `javelindata_interactionanimations` in `tables`
/// (`PlayerMannequinFragmentStartInteraction`), by lowercase `InteractionAnimationID`; rows with
/// no fragment are left out.
pub fn start_fragments(tables: &Tables) -> HashMap<String, String> {
    tables
        .interaction_animation_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|row| !row.player_mannequin_fragment_start_interaction.is_empty())
        .map(|row| {
            (
                row.interaction_animation_id.to_lowercase(),
                row.player_mannequin_fragment_start_interaction.clone(),
            )
        })
        .collect()
}

/// The start fragment of the interaction animation of each object of a level, by its entity id
/// (a spawned slice's GDE id, a capital's id: [`capital_id`]) without its [`FACET_LOW_BITS`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObjectAnimations {
    by_object: HashMap<u64, String>,
}

impl ObjectAnimations {
    /// The objects of `world` whose slice name has an animation in `slices` whose row in
    /// `fragments` ([`start_fragments`]) gives a start fragment.
    pub fn build(
        world: &WorldFile,
        slices: &SliceAnimations,
        fragments: &HashMap<String, String>,
    ) -> Self {
        let fragment_of = |slice: &str| {
            let animation = slices.of(slice)?;
            fragments.get(&animation.to_lowercase()).cloned()
        };
        let spawned = world
            .spawned
            .iter()
            .filter_map(|slice| Some((slice.id & !FACET_LOW_BITS, fragment_of(&slice.slice)?)));
        let capitals = world.capitals.iter().filter_map(|capital| {
            Some((
                capital_id(&capital.id)? & !FACET_LOW_BITS,
                fragment_of(&capital.slice_name)?,
            ))
        });
        Self {
            by_object: spawned.chain(capitals).collect(),
        }
    }

    /// The start fragment of the object that facet entity `facet` names; `None` for an object
    /// with no interaction animation.
    pub fn fragment_of(&self, facet: u64) -> Option<&str> {
        self.by_object
            .get(&(facet & !FACET_LOW_BITS))
            .map(String::as_str)
    }

    /// Objects with an interaction animation.
    pub fn len(&self) -> usize {
        self.by_object.len()
    }

    /// Whether no object has one.
    pub fn is_empty(&self) -> bool {
        self.by_object.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::Capital;
    use crate::slice_data::SpawnedSlice;

    /// The live inn bed target of 2026-12-09 17:11:14 UTC (`7f33278d0ef16044` on the wire).
    const BED_ID: u64 = 0x4460_f10e_8d27_337f;
    const BED_SLICE: &str = "slices/pois/interactfurniture/poi_interactfurniture_bed_mirrored";
    const BED_ANIMATION: &str = "HousingItemLieOnBedMirror";
    const BED_FRAGMENT: &str = "Interact_Bed_Mirror";
    const CHAIR_GUID: &str = "f7763200-249e-87c4-1784-526151dd3c56";
    const CHAIR_SLICE: &str = "slices/pois/interactfurniture/poi_interactfurniture_chair_nomesh";
    const CHAIR_ANIMATION: &str = "HousingItemSitOnChair";
    const CHAIR_FRAGMENT: &str = "Interact_Chair";

    fn element(name: &str, value: &str) -> Element {
        Element::with_value(lowercase_crc32(name), value.as_bytes().to_vec())
    }

    #[test]
    fn a_slice_gives_each_interaction_animation_id_once() {
        let root = Element {
            children: vec![
                element(INTERACTION_ANIMATION_FIELD, "HousingItemLieOnBed\0"),
                element(INTERACTION_ANIMATION_FIELD, " HousingItemLieOnBed"),
                element(INTERACTION_ANIMATION_FIELD, ""),
                element("m_interactTagString", "Bed"),
            ],
            ..Element::default()
        };
        assert_eq!(interaction_animations_of(&root), ["HousingItemLieOnBed"]);
        assert_eq!(lowercase_crc32(INTERACTION_ANIMATION_FIELD), 0x5d87_32b6);
    }

    #[test]
    fn a_slice_name_matches_in_any_case_with_or_without_its_suffix() {
        let slices = SliceAnimations {
            by_slice: BTreeMap::from([(slice_key(BED_SLICE), BED_ANIMATION.to_owned())]),
        };
        assert_eq!(
            slices.of(&format!("{}.dynamicslice", BED_SLICE.to_uppercase())),
            Some(BED_ANIMATION)
        );
        assert_eq!(slices.of(CHAIR_SLICE), None);
    }

    #[test]
    fn a_spawned_slice_and_a_capital_give_the_start_fragment_of_their_animation() {
        let world = WorldFile {
            spawned: vec![SpawnedSlice {
                id: BED_ID,
                slice: BED_SLICE.to_owned(),
                ..SpawnedSlice::default()
            }],
            capitals: vec![Capital {
                id: CHAIR_GUID.to_owned(),
                slice_name: format!("{CHAIR_SLICE}.dynamicslice"),
                ..Capital::default()
            }],
            ..WorldFile::default()
        };
        let slices = SliceAnimations {
            by_slice: BTreeMap::from([
                (slice_key(BED_SLICE), BED_ANIMATION.to_owned()),
                (slice_key(CHAIR_SLICE), CHAIR_ANIMATION.to_owned()),
            ]),
        };
        let fragments = HashMap::from([
            (BED_ANIMATION.to_lowercase(), BED_FRAGMENT.to_owned()),
            (CHAIR_ANIMATION.to_lowercase(), CHAIR_FRAGMENT.to_owned()),
        ]);
        let objects = ObjectAnimations::build(&world, &slices, &fragments);
        assert_eq!(objects.fragment_of(BED_ID), Some(BED_FRAGMENT));
        let chair = capital_id(CHAIR_GUID).expect("capital id");
        assert_eq!(
            objects.fragment_of(chair & !FACET_LOW_BITS),
            Some(CHAIR_FRAGMENT),
            "a facet of the capital differs from its id in the low bits"
        );
        assert_eq!(objects.fragment_of(BED_ID ^ OTHER_PLACE), None);
    }

    /// A bit of the packed place of a GDE id: another object.
    const OTHER_PLACE: u64 = 1 << 8;
}
