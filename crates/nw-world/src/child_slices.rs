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
//!
//! An area spawner that keeps a mob at each of its locations is one vitals spawn in the level, at
//! the spawner's own place ([`MobGroup`]). Observed (data): the 12 rat nests of the open world
//! (`totem_rat_nest*`) keep 3 rats at 3 locations. Observed (retail captures): 3 rats at once,
//! each time at the same points.

use std::collections::{HashMap, HashSet};

use nw_formats::objectstream::lowercase_crc32;

use crate::alias_spawners::{NEXT_CELLS, cell_of, on_place};
use crate::level_script::{AssetRef, DYNAMIC_SLICE_SUFFIX, SliceScript, SpawnerKind, Transform};
use crate::records::{Capital, ChildSlice, Position, SpawnAi, VitalsSpawn, WorldFile};
use crate::slice_data::MAX_SPAWN_DEPTH;
use crate::spawner_mobs::SpawnerMob;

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

/// The mobs of an area spawner that keeps one alive at each of its locations.
#[derive(Debug, Clone, PartialEq)]
pub struct MobGroup {
    /// Their vitals row.
    pub row: u32,
    /// The spawner's place in its slice.
    pub at: Transform,
    /// Its locations in the slice.
    pub places: Vec<Transform>,
}

/// A [`MobGroup`] of a slice placed in the level.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedGroup {
    /// Its vitals row.
    pub row: u32,
    /// The world place of its spawner: the level lists one spawn there.
    pub at: Position,
    /// The world places of its mobs.
    pub places: Vec<Position>,
    /// The slice that holds its spawner.
    pub slice: AssetRef,
}

/// The mob groups of `script`: its area spawners with a vitals row, two locations or more and a
/// live count that fills them.
pub fn mob_groups(script: &SliceScript) -> Vec<MobGroup> {
    script
        .entities
        .iter()
        .filter_map(|entity| {
            let locations = &entity.spawner.as_ref()?.locations;
            let rules = entity
                .rules
                .filter(|rules| rules.kind == SpawnerKind::Area)?;
            let live = usize::try_from(rules.live_count).ok()?;
            (locations.len() > 1 && live >= locations.len()).then_some(())?;
            Some(MobGroup {
                row: lowercase_crc32(&entity.variant.as_ref()?.vitals_id),
                at: script.placement_of(entity.id),
                places: locations
                    .iter()
                    .map(|id| script.placement_of(*id))
                    .collect(),
            })
        })
        .collect()
}

/// Stands a mob of each of `groups` at each of its places: the one spawn that `world` lists at the
/// spawner's place goes to the first, and a copy of it to each other.
pub fn stand_groups(world: &mut WorldFile, groups: &[PlacedGroup]) {
    for group in groups {
        let Some(index) = world
            .vitals
            .iter()
            .position(|spawn| spawn.vitals_id == group.row && on_place(&spawn.position, &group.at))
        else {
            continue;
        };
        let Some((first, others)) = group.places.split_first() else {
            continue;
        };
        world
            .vitals_ai
            .resize(world.vitals.len(), SpawnAi::default());
        world.vitals[index].position = *first;
        for place in others {
            world.vitals.push(VitalsSpawn {
                position: *place,
                ..world.vitals[index].clone()
            });
            world.vitals_ai.push(world.vitals_ai[index].clone());
        }
    }
}

/// The slices that slices place, and the entries of the aliases they place.
#[derive(Debug, Clone, Default)]
pub struct SliceChildren {
    /// The children of each slice that has any, by pak path.
    pub children: HashMap<String, Vec<PlacedChild>>,
    /// The entry slices of each alias, by pak path.
    pub aliases: HashMap<String, Vec<AssetRef>>,
    /// The mobs that the spawners of each slice name, by pak path.
    pub spawner_mobs: HashMap<String, Vec<SpawnerMob<Transform>>>,
    /// The mob groups of each slice, by pak path.
    pub mob_groups: HashMap<String, Vec<MobGroup>>,
}

/// The world place of `placed`.
#[allow(clippy::cast_possible_truncation, reason = "world metres")]
fn position_of(placed: &Transform) -> Position {
    placed.translation.map(|value| value as f32)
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
        self.walk(slice, placed, MAX_SPAWN_DEPTH, &mut |asset, at| {
            found.push((asset.clone(), position_of(at)));
        });
        found
    }

    /// The mobs that the spawners of slice `slice` placed at `placed` and of every slice under it
    /// name, at their world places.
    pub fn spawner_mobs_under(&self, slice: &str, placed: &Transform) -> Vec<SpawnerMob<Position>> {
        let mobs_of = |slice: &str, placed: &Transform| -> Vec<SpawnerMob<Position>> {
            self.spawner_mobs
                .get(slice)
                .into_iter()
                .flatten()
                .map(|mob| mob.placed_at(position_of(&placed.then(&mob.at))))
                .collect()
        };
        let mut found = mobs_of(slice, placed);
        self.walk(slice, placed, MAX_SPAWN_DEPTH, &mut |asset, at| {
            found.extend(mobs_of(&asset.path, at));
        });
        found
    }

    /// The mob groups of every slice under slice `slice` placed at `placed`. Those of `slice`
    /// itself stay out: in the open world these are the object groups that the sim runs
    /// ([`crate::seasonal_spawns`]).
    pub fn groups_under(&self, slice: &str, placed: &Transform) -> Vec<PlacedGroup> {
        let mut found = Vec::new();
        self.walk(slice, placed, MAX_SPAWN_DEPTH, &mut |asset, at| {
            let groups = self.mob_groups.get(&asset.path).into_iter().flatten();
            found.extend(groups.map(|group| {
                PlacedGroup {
                    row: group.row,
                    at: position_of(&at.then(&group.at)),
                    places: group
                        .places
                        .iter()
                        .map(|place| position_of(&at.then(place)))
                        .collect(),
                    slice: asset.clone(),
                }
            }));
        });
        found
    }

    fn walk(
        &self,
        slice: &str,
        placed: &Transform,
        depth: usize,
        visit: &mut impl FnMut(&AssetRef, &Transform),
    ) {
        let Some(depth) = depth.checked_sub(1) else {
            return;
        };
        for child in self.children.get(slice).into_iter().flatten() {
            let at = placed.then(&child.at);
            let entries = child
                .alias
                .iter()
                .flat_map(|alias| self.aliases.get(&alias.path).into_iter().flatten());
            for asset in child.slice.iter().chain(entries) {
                visit(asset, &at);
                self.walk(&asset.path, &at, depth, visit);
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
    use crate::level_script::{
        EncounterStage, ScriptEntity, SpawnDefinition, Spawner, SpawnerRules, VitalsVariant,
    };
    use crate::slice_data::GUID_LEN;

    const RIG: &str = "slices/catacombs/axe_rig.dynamicslice";
    const AXE: &str = "slices/catacombs/axe_impact.dynamicslice";
    const ALIAS: &str = "slices/alias/axes.aliasasset";
    const RIG_OFFSET: [f64; 3] = [2.0, 0.0, 0.0];
    const LOCATION_OFFSET: [f64; 3] = [0.0, 3.0, 0.0];
    const SPAWNER: u64 = 0x10;
    const ROW: u32 = 7;
    const RAT: &str = "Test_Rat";
    const OTHER_LOCATION: u64 = 0x12;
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

    fn mob<P>(at: P) -> SpawnerMob<P> {
        SpawnerMob {
            row: ROW,
            at,
            takes_area_level: true,
            respawn: None,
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
            spawner_mobs: HashMap::from([(AXE.to_owned(), vec![mob(moved(RIG_OFFSET))])]),
            ..SliceChildren::default()
        };
        let found = children.under("capital", &moved([100.0, 200.0, 10.0]));
        assert_eq!(
            found,
            vec![(rig, [102.0, 200.0, 10.0]), (axe, [102.0, 203.0, 10.0])]
        );
        assert_eq!(
            children.spawner_mobs_under("capital", &moved([100.0, 200.0, 10.0])),
            [mob([104.0, 203.0, 10.0])]
        );
    }

    /// A nest: an area spawner of `RAT` that keeps `live_count` alive at two locations.
    fn nest(live_count: u32) -> SliceScript {
        let mut nest = script(Spawner {
            locations: vec![LOCATION, OTHER_LOCATION],
            ..Spawner::default()
        });
        nest.entities[0].variant = Some(VitalsVariant {
            vitals_id: RAT.to_owned(),
            ..VitalsVariant::default()
        });
        nest.entities[0].rules = Some(SpawnerRules {
            kind: SpawnerKind::Area,
            live_count,
            respawn_s: [9.0, 9.0],
            spawn_on_enable: true,
            respawn_after_death: true,
            maintain_population: true,
        });
        nest.entities.push(ScriptEntity {
            id: OTHER_LOCATION,
            ..ScriptEntity::default()
        });
        nest
    }

    #[test]
    fn a_nest_stands_a_mob_at_each_location() {
        const NEST: &str = "slices/totem_rat_nest.dynamicslice";
        let children = SliceChildren {
            children: HashMap::from([(
                "capital".to_owned(),
                vec![PlacedChild {
                    at: Transform::default(),
                    slice: Some(asset(NEST, 1)),
                    alias: None,
                }],
            )]),
            mob_groups: HashMap::from([(NEST.to_owned(), mob_groups(&nest(2)))]),
            ..SliceChildren::default()
        };
        let row = lowercase_crc32(RAT);
        let rat = |vitals_id, position| VitalsSpawn {
            vitals_id,
            level: 66,
            position,
            ..VitalsSpawn::default()
        };
        let middle = [102.0, 200.0, 10.0];
        let mut world = WorldFile {
            vitals: vec![rat(ROW, middle), rat(row, middle)],
            ..WorldFile::default()
        };

        let groups = children.groups_under("capital", &moved([100.0, 200.0, 10.0]));
        stand_groups(&mut world, &groups);

        assert_eq!(groups[0].slice, asset(NEST, 1));
        assert_eq!(
            world.vitals,
            [
                rat(ROW, middle),
                rat(row, [100.0, 203.0, 10.0]),
                rat(row, [100.0, 200.0, 10.0]),
            ]
        );
        assert_eq!(world.vitals_ai.len(), world.vitals.len());
        assert!(
            children
                .groups_under(NEST, &Transform::default())
                .is_empty()
        );
    }

    #[test]
    fn a_spawner_with_fewer_mobs_than_locations_is_no_group() {
        assert_eq!(mob_groups(&nest(2)).len(), 1);
        assert!(mob_groups(&nest(1)).is_empty());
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
            ..SliceChildren::default()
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
