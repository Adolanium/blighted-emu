// SPDX-License-Identifier: AGPL-3.0-or-later
//! The slices that a level's capitals place inside their own slices ([`ChildSlice`]): the slices
//! their spawners and encounter stages place, through every level of nesting, and the source
//! slice of a flat copy.
//!
//! The level lists the vitals entity of such a slice as a vitals spawn on the slice's place, but
//! no capital stands there. Observed (data, build 25810808): in the catacombs, a
//! `Catacombs_Hazard_Axe` spawn stands on `dg_enc_catacombs_hazard_falling_axe_impact`, which a
//! spawner of a slice that a capital's slice spawns places there (two levels down); retail
//! showed that slice as the card of each of 5 axes it sent. The Everfall dungeon lists 79
//! `Structure_LaserBeam` spawns, each on one of the `dungeon_structure_laser_beam` slices that a
//! spawner of a capital's slice places; retail showed the slice placed there at 31 of them.
//!
//! A flat copy (a `coatgen/` slice) holds the entities of its source slice inline and takes the
//! source's file name with `_` and a number or a GUID's hex digits. Observed (data): no copy
//! name of a capital names two slices outside `coatgen/`; retail showed the source slice
//! `dg_enc_catacombs_hazard_fire_oilseep_sm` as the card of `Catacombs_Hazard_Fire_Pit`.

use std::collections::{HashMap, HashSet};

use crate::alias_spawners::{NEXT_CELLS, cell_of, on_place};
use crate::level_script::{AssetRef, DYNAMIC_SLICE_SUFFIX, SliceScript, Transform};
use crate::records::{Capital, ChildSlice, Position, VitalsSpawn};
use crate::slice_data::MAX_SPAWN_DEPTH;

/// The folder of the flat copies.
const FLAT_COPY_FOLDER: &str = "coatgen/";
/// The separator before a flat copy's suffix.
const COPY_SUFFIX_SEPARATOR: char = '_';
/// The hex digits of a flat copy's GUID suffix: a GUID's 32, less the leading zeros left out
/// (Observed: 29 to 32).
const HEX_SUFFIX_DIGITS: std::ops::RangeInclusive<usize> = 29..=32;
/// The scale of a capital without one.
const UNIT_SCALE: f32 = 1.0;

/// One slice that a spawner or an encounter stage of a slice places, relative to the slice.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedChild {
    /// Its place in the parent slice.
    pub at: Transform,
    /// The slice placed (`m_sliceAsset`).
    pub slice: Option<AssetRef>,
    /// The alias placed (`m_aliasAsset`): one of its entries stands there.
    pub alias: Option<AssetRef>,
}

/// The slices the spawners and the encounter stages of `script` place: each spawner's slice or
/// alias and each slice or alias of a stage's spawn timeline (`m_spawnTimeline`), at each of its
/// locations or else at its entity. Observed (data, build 25810808): the holdout world event
/// `enc_worldevent_holdout_setup` places `holdoutlasercenter`, `holdoutlaserleft` and
/// `holdoutlaserright` from its stages' timelines alone, and their spawners place
/// `sm_laser_vis`, the slice of each `Structure_LaserBeam` card retail sent there.
pub fn placed_children(script: &SliceScript) -> Vec<PlacedChild> {
    let spawners = script.entities.iter().filter_map(|entity| {
        let spawner = entity.spawner.as_ref()?;
        Some((
            entity.id,
            &spawner.slice,
            &spawner.alias,
            &spawner.locations,
        ))
    });
    let timelines = script.entities.iter().flat_map(|entity| {
        entity.stage.iter().flat_map(move |stage| {
            stage
                .spawns
                .iter()
                .map(move |spawn| (entity.id, &spawn.slice, &spawn.alias, &spawn.locations))
        })
    });
    spawners
        .chain(timelines)
        .filter(|(_, slice, alias, _)| slice.is_some() || alias.is_some())
        .flat_map(|(entity, slice, alias, locations)| {
            let places: Vec<u64> = if locations.is_empty() {
                vec![entity]
            } else {
                locations.clone()
            };
            places.into_iter().map(|place| PlacedChild {
                at: script.placement_of(place),
                slice: slice.clone(),
                alias: alias.clone(),
            })
        })
        .collect()
}

/// The file name (with its suffix) of the source of flat copy `path`: a [`FLAT_COPY_FOLDER`]
/// slice whose name ends in `_` and a number or a GUID's hex digits; `None` for another slice.
pub fn flat_copy_source_file(path: &str) -> Option<String> {
    if !path.starts_with(FLAT_COPY_FOLDER) {
        return None;
    }
    let stem = path
        .rsplit('/')
        .next()?
        .strip_suffix(DYNAMIC_SLICE_SUFFIX)?;
    let (source, suffix) = stem.rsplit_once(COPY_SUFFIX_SEPARATOR)?;
    let number = !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit());
    let guid =
        HEX_SUFFIX_DIGITS.contains(&suffix.len()) && suffix.chars().all(|c| c.is_ascii_hexdigit());
    (!source.is_empty() && (number || guid)).then(|| format!("{source}{DYNAMIC_SLICE_SUFFIX}"))
}

/// The slices that slices place, and the entries of the aliases they place.
#[derive(Debug, Clone, Default)]
pub struct SliceChildren {
    /// The children of each slice that has any, by pak path.
    pub children: HashMap<String, Vec<PlacedChild>>,
    /// The entry slices of each alias, by pak path.
    pub aliases: HashMap<String, Vec<AssetRef>>,
}

impl SliceChildren {
    /// The pak paths of the slices and aliases that `children` name and that are not in
    /// `known`: the next ones to read.
    pub fn named_by<'a>(
        children: impl IntoIterator<Item = &'a PlacedChild>,
        aliases: impl IntoIterator<Item = &'a AssetRef>,
        known: &HashSet<String>,
    ) -> HashSet<String> {
        children
            .into_iter()
            .flat_map(|child| child.slice.iter().chain(child.alias.iter()))
            .chain(aliases)
            .map(|asset| asset.path.clone())
            .filter(|path| !known.contains(path))
            .collect()
    }

    /// Every slice placed under slice `slice` placed at `placed`, through [`MAX_SPAWN_DEPTH`]
    /// levels of nesting: its asset and world position, depth first.
    pub fn under(&self, slice: &str, placed: &Transform) -> Vec<(AssetRef, Position)> {
        let mut found = Vec::new();
        self.walk(slice, placed, MAX_SPAWN_DEPTH, &mut found);
        found
    }

    fn walk(
        &self,
        slice: &str,
        placed: &Transform,
        depth: usize,
        found: &mut Vec<(AssetRef, Position)>,
    ) {
        let Some(depth) = depth.checked_sub(1) else {
            return;
        };
        for child in self.children.get(slice).into_iter().flatten() {
            let at = placed.then(&child.at);
            #[allow(clippy::cast_possible_truncation, reason = "world metres")]
            let position = at.translation.map(|value| value as f32);
            let entries = child
                .alias
                .iter()
                .flat_map(|alias| self.aliases.get(&alias.path).into_iter().flatten());
            for asset in child.slice.iter().chain(entries) {
                found.push((asset.clone(), position));
                self.walk(&asset.path, &at, depth, found);
            }
        }
    }
}

/// The placement of `capital`'s slice.
pub fn capital_placement(capital: &Capital) -> Transform {
    Transform::placed(
        capital.position,
        capital.rotation,
        capital.scale.unwrap_or(UNIT_SCALE),
    )
}

/// The slices of `found` that stand on a vitals spawn of `vitals` (within
/// [`crate::alias_spawners::SPAWN_ON_CAPITAL_M`]), each slice once per place, in their order.
pub fn on_spawns(
    found: impl IntoIterator<Item = ChildSlice>,
    vitals: &[VitalsSpawn],
) -> Vec<ChildSlice> {
    let mut spawn_cells: HashMap<[i32; 2], Vec<Position>> = HashMap::new();
    for spawn in vitals {
        spawn_cells
            .entry(cell_of(&spawn.position))
            .or_default()
            .push(spawn.position);
    }
    let mut seen = HashSet::new();
    found
        .into_iter()
        .filter(|child| {
            let [x, y] = cell_of(&child.position);
            NEXT_CELLS
                .iter()
                .flat_map(|dx| NEXT_CELLS.iter().map(move |dy| [x + dx, y + dy]))
                .filter_map(|cell| spawn_cells.get(&cell))
                .flatten()
                .any(|spawn| on_place(spawn, &child.position))
        })
        .filter(|child| seen.insert((child.slice.clone(), child.position.map(f32::to_bits))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level_script::{EncounterStage, ScriptEntity, SpawnDefinition, Spawner};
    use crate::slice_data::GUID_LEN;

    const RIG: &str = "slices/catacombs/axe_rig.dynamicslice";
    const AXE: &str = "slices/catacombs/axe_impact.dynamicslice";
    const ALIAS: &str = "slices/alias/axes.aliasasset";
    const RIG_OFFSET: [f64; 3] = [2.0, 0.0, 0.0];
    const LOCATION_OFFSET: [f64; 3] = [0.0, 3.0, 0.0];
    const SPAWNER: u64 = 0x10;
    const LOCATION: u64 = 0x11;

    fn asset(path: &str, byte: u8) -> AssetRef {
        AssetRef {
            guid: [byte; GUID_LEN],
            path: path.to_owned(),
        }
    }

    fn moved(translation: [f64; 3]) -> Transform {
        Transform {
            translation,
            ..Transform::default()
        }
    }

    fn script(spawner: Spawner) -> SliceScript {
        SliceScript {
            entities: vec![
                ScriptEntity {
                    id: SPAWNER,
                    local: moved(RIG_OFFSET),
                    spawner: Some(spawner),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: LOCATION,
                    local: moved(LOCATION_OFFSET),
                    ..ScriptEntity::default()
                },
            ],
        }
    }

    #[test]
    fn a_spawner_places_its_slice_at_itself_or_at_each_location() {
        let point = placed_children(&script(Spawner {
            slice: Some(asset(AXE, 1)),
            ..Spawner::default()
        }));
        assert_eq!(point.len(), 1);
        assert_eq!(point[0].at.translation, RIG_OFFSET);
        let area = placed_children(&script(Spawner {
            alias: Some(asset(ALIAS, 2)),
            locations: vec![LOCATION],
            ..Spawner::default()
        }));
        assert_eq!(area.len(), 1);
        assert_eq!(area[0].at.translation, LOCATION_OFFSET);
        assert_eq!(area[0].alias, Some(asset(ALIAS, 2)));
        assert!(placed_children(&script(Spawner::default())).is_empty());
    }

    #[test]
    fn a_stage_places_each_timeline_slice_at_its_locations() {
        let mut waves = script(Spawner::default());
        waves.entities[0].spawner = None;
        waves.entities[0].stage = Some(EncounterStage {
            spawns: vec![
                SpawnDefinition {
                    slice: Some(asset(AXE, 1)),
                    locations: vec![LOCATION],
                    ..SpawnDefinition::default()
                },
                SpawnDefinition {
                    alias: Some(asset(ALIAS, 2)),
                    ..SpawnDefinition::default()
                },
                SpawnDefinition::default(),
            ],
            ..EncounterStage::default()
        });
        let placed = placed_children(&waves);
        assert_eq!(placed.len(), 2);
        assert_eq!(placed[0].at.translation, LOCATION_OFFSET);
        assert_eq!(placed[0].slice, Some(asset(AXE, 1)));
        assert_eq!(placed[1].at.translation, RIG_OFFSET);
        assert_eq!(placed[1].alias, Some(asset(ALIAS, 2)));
    }

    #[test]
    fn a_walk_follows_slices_and_alias_entries_down() {
        let rig = asset(RIG, 1);
        let axe = asset(AXE, 2);
        let children = SliceChildren {
            children: HashMap::from([
                (
                    "capital".to_owned(),
                    vec![PlacedChild {
                        at: moved(RIG_OFFSET),
                        slice: Some(rig.clone()),
                        alias: None,
                    }],
                ),
                (
                    RIG.to_owned(),
                    vec![PlacedChild {
                        at: moved(LOCATION_OFFSET),
                        slice: None,
                        alias: Some(asset(ALIAS, 3)),
                    }],
                ),
            ]),
            aliases: HashMap::from([(ALIAS.to_owned(), vec![axe.clone()])]),
        };
        let found = children.under("capital", &moved([100.0, 200.0, 10.0]));
        assert_eq!(
            found,
            vec![(rig, [102.0, 200.0, 10.0]), (axe, [102.0, 203.0, 10.0])]
        );
    }

    #[test]
    fn a_walk_stops_at_the_deepest_spawner_chain() {
        let looped = SliceChildren {
            children: HashMap::from([(
                RIG.to_owned(),
                vec![PlacedChild {
                    at: Transform::default(),
                    slice: Some(asset(RIG, 1)),
                    alias: None,
                }],
            )]),
            aliases: HashMap::new(),
        };
        assert_eq!(
            looped.under(RIG, &Transform::default()).len(),
            MAX_SPAWN_DEPTH
        );
    }

    #[test]
    fn a_flat_copy_names_its_source_by_file_name() {
        assert_eq!(
            flat_copy_source_file(
                "coatgen/3f2a/dg_enc_catacombs_hazard_fire_oilseep_sm_1234567890.dynamicslice"
            )
            .as_deref(),
            Some("dg_enc_catacombs_hazard_fire_oilseep_sm.dynamicslice")
        );
        assert_eq!(
            flat_copy_source_file(
                "coatgen/3f2a/piston_setup_01_9e1f0c2bd5a14e6f8a7b3c2d1e0f9a8b.dynamicslice"
            )
            .as_deref(),
            Some("piston_setup_01.dynamicslice")
        );
        assert_eq!(
            flat_copy_source_file("slices/pois/piston_setup_01.dynamicslice"),
            None
        );
        assert_eq!(
            flat_copy_source_file("coatgen/3f2a/laser_beam_dead.dynamicslice"),
            None
        );
    }

    #[test]
    fn only_slices_on_a_spawn_stay_once_each() {
        let child = |slice: &str, position: Position| ChildSlice {
            slice: slice.to_owned(),
            asset: [1; GUID_LEN],
            position,
        };
        let spawn = VitalsSpawn {
            position: [10.0, 20.0, 3.0],
            ..VitalsSpawn::default()
        };
        let kept = on_spawns(
            [
                child(AXE, [10.0, 20.0, 3.0]),
                child(AXE, [10.0, 20.0, 3.0]),
                child(RIG, [12.0, 20.0, 3.0]),
            ],
            &[spawn],
        );
        assert_eq!(kept, vec![child(AXE, [10.0, 20.0, 3.0])]);
    }
}
