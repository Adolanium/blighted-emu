// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool hit-volumes`: the hit volumes of each creature slice
//! ([`nw_formats::hit_volumes`]) for the light client bot, from the install. The creatures are
//! those of the mob prefab table. Each volume stands on its joint in the bind pose, as in the
//! creature animation table ([`crate::creature_animations`]).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use nw_content::creature_animations::VolumeForm;
use nw_content::layout::{ContentLayout, HIT_VOLUMES};
use nw_content::mob_prefabs::MobPrefabs;
use nw_content::service_table;
use nw_formats::hit_volumes::{HitVolume, HitVolumes};
use nw_formats::objectstream::Element;
use nw_formats::skeleton::Skeleton;

use crate::collision::SliceEntities;
use crate::creature_animations::{
    AssetId, CreatureAnimationsError, HIT_VOLUME_FILTER, SliceHitVolume, character_skeletons,
    descendants, placed_volume, read_entries, slice_hit_volumes, slice_mannequins,
};
use crate::error::ToolError;
use crate::source::GameSource;

/// The filter of the hit volume components of the player (Observed: `m_strFilter` on the ten volumes
/// of `slices/player.dynamicslice`).
pub(crate) const PLAYER_HIT_VOLUME_FILTER: &str = "HitVolumePlayer";

/// What `hit-volumes` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitVolumesReport {
    /// The file.
    pub path: PathBuf,
    /// The slices with a hit volume.
    pub slices: usize,
    /// Their hit volumes.
    pub volumes: usize,
}

/// Writes the hit volume table of `layout` from `source`.
///
/// # Errors
///
/// Returns [`ToolError`] when the mob prefab table or the paks cannot be read or the table cannot
/// be written.
pub fn write_hit_volumes(
    layout: &ContentLayout,
    source: &GameSource,
) -> Result<HitVolumesReport, ToolError> {
    let prefabs = MobPrefabs::load(layout).map_err(CreatureAnimationsError::from)?;
    let assets: HashSet<AssetId> = prefabs.iter().map(|((_, asset), _)| asset).collect();
    let (slices, mannequins) = slice_mannequins(source, &assets)?;
    let bytes = read_entries(source, &slices.values().cloned().collect())?;
    let mut entities = HashMap::new();
    for asset in mannequins.keys() {
        let path = &slices[asset];
        let Some(bytes) = bytes.get(path) else {
            continue;
        };
        entities.insert(*asset, SliceEntities::read(path, bytes)?);
    }
    let skeletons = character_skeletons(source, mannequins.values())?;
    let mut table = HitVolumes::default();
    for (asset, entities) in &entities {
        let skeleton = mannequins[asset]
            .character
            .as_ref()
            .and_then(|character| skeletons.get(character));
        let volumes = skeleton
            .map(|skeleton| volumes_of(entities, skeleton))
            .unwrap_or_default();
        if !volumes.is_empty() {
            table.slices.insert(hex::encode(asset), volumes);
        }
    }
    let path = layout.file(HIT_VOLUMES);
    service_table::write(&table, &path)?;
    Ok(HitVolumesReport {
        path,
        slices: table.slices.len(),
        volumes: table.slices.values().map(Vec::len).sum(),
    })
}

/// The hit volumes of the slice `entities` on `skeleton`.
fn volumes_of(entities: &SliceEntities, skeleton: &Skeleton) -> Vec<HitVolume> {
    let Some(top) = entities.top() else {
        return Vec::new();
    };
    entities
        .components()
        .filter_map(|(entity, component)| {
            let volume = placed_volume(&hit_volume_in(component)?, skeleton);
            // the bot's ray knows round shapes only
            (volume.form == VolumeForm::Round).then_some(())?;
            Some(HitVolume {
                child: top ^ entity,
                component: entities.id_of(component)?,
                from_mm: volume.from_mm,
                to_mm: volume.to_mm,
                radius_mm: volume.radius_mm,
            })
        })
        .collect()
}

/// The hit volume of the component `component`, when it is one.
fn hit_volume_in(component: &Element) -> Option<SliceHitVolume> {
    let mut all = vec![component];
    descendants(component, &mut all);
    [HIT_VOLUME_FILTER, PLAYER_HIT_VOLUME_FILTER]
        .into_iter()
        .find_map(|filter| slice_hit_volumes(&all, filter).into_iter().next())
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;

    use super::*;

    const ID: u64 = 0x21;
    const COMPONENT: u64 = 0x31;
    fn list(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    fn value(name: &str, value: &[u8]) -> Element {
        Element::with_value(lowercase_crc32(name), value.to_vec())
    }

    /// A slice of one entity with the components `components`.
    fn slice(components: Vec<Element>) -> SliceEntities {
        let id = list("id", vec![value("id", &ID.to_be_bytes())]);
        let entity = list("element", vec![id, list("Components", components)]);
        let holder = list("element", vec![list("Entities", vec![entity])]);
        SliceEntities::of(list("", vec![list("Components", vec![holder])]))
    }

    #[test]
    fn a_component_that_is_no_hit_volume_gives_none() {
        let component = list("element", vec![value("Id", &COMPONENT.to_be_bytes())]);
        let slice = slice(vec![component]);
        assert_eq!(slice.components().count(), 1);
        assert!(volumes_of(&slice, &Skeleton::default()).is_empty());
    }
}
