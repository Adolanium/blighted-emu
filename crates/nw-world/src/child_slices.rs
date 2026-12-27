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
//!
//! A creature slice may keep such a group around its creature ([`Companions`]): its area spawner
//! places a point spawner slice at each location. Observed (data): one creature slice of the open
//! world spawners does, `ancientguardian_mage_named_09fl06`, with 3 panthers; the level lists one
//! panther at each of its 5 places. Observed (retail captures): 3 panthers lay around each of the 4
//! mages that were passed, at the turned offsets times the mage's `CharacterScale` (12 places). The
//! spawners say whether the group goes with its creature ([`Companions::go_with_creature`]).

use std::collections::{HashMap, HashSet};

use nw_formats::objectstream::{Element, lowercase_crc32};
use serde::{Deserialize, Serialize};

use crate::alias_spawners::{NEXT_CELLS, cell_of, on_place};
use crate::level_script::{
    AssetRef, DYNAMIC_SLICE_SUFFIX, ScriptEntity, SliceScript, SpawnerKind, Transform,
};
use crate::records::{
    Capital, ChildSlice, PatrolPath, Position, SpawnAi, SpawnerRespawn, VitalsSpawn, WorldFile,
};
use crate::refresh_zones::set_refresh_zones;
use crate::slice_data::MAX_SPAWN_DEPTH;
use crate::spawner_mobs::{SpawnerMob, WorldPlace, spawner_mobs};
use crate::spawner_slices::SpawnerSlice;

/// The folder of the flat copies.
const FLAT_COPY_FOLDER: &str = "coatgen/";
/// The separator before a flat copy's suffix.
const COPY_SUFFIX_SEPARATOR: char = '_';
/// The hex digits of a flat copy's GUID suffix: a GUID's 32, less the leading zeros left out
/// (Observed: 29 to 32).
const HEX_SUFFIX_DIGITS: std::ops::RangeInclusive<usize> = 29..=32;
/// The id of the path of a group's mob: this prefix, then the numbers of the group and the mob.
const GROUP_PATH_PREFIX: &str = "group:";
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
    /// The point spawner that places the mob at each of `places`, its path in the slice; empty
    /// when the group's own spawner places its mobs.
    pub members: Vec<MemberSpawner>,
}

/// The point spawner of one mob of a group: the mob takes these in place of what the level lists at
/// the group's spawner.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemberSpawner {
    /// Its respawn times.
    pub respawn: Option<SpawnerRespawn>,
    /// The path of its waypoints.
    pub path: Option<PatrolPath>,
}

impl MemberSpawner {
    /// This spawner with its path, which is in the frame of `placed`, one frame out.
    fn placed_at(&self, placed: &Transform) -> Self {
        let out = |point: &Position| {
            position_of(&placed.then(&Transform {
                translation: point.map(f64::from),
                ..Transform::default()
            }))
        };
        Self {
            respawn: self.respawn.clone(),
            path: self.path.as_ref().map(|path| PatrolPath {
                points: path.points.iter().map(out).collect(),
                ..path.clone()
            }),
        }
    }
}

/// A [`MobGroup`] of a slice placed in the level.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlacedGroup {
    /// Its vitals row.
    pub row: u32,
    /// The world place of its spawner: the level lists one spawn there.
    pub at: Position,
    /// The world places of its mobs.
    pub places: Vec<Position>,
    /// The way each of its mobs faces ([`Transform::facing_rad`]); empty in a file written before
    /// this was read.
    #[serde(default)]
    pub yaws_rad: Vec<f32>,
    /// The point spawner of each of its mobs ([`MobGroup::members`]), its path in the world.
    pub members: Vec<MemberSpawner>,
    /// The slice that holds its spawner.
    pub slice: AssetRef,
    /// The vitals row of the creature at `at` that it goes and comes back with
    /// ([`Companions::go_with_creature`]); `None` for a group on its own (a rat nest) and in a file
    /// written before this was read.
    #[serde(default)]
    pub goes_with: Option<u32>,
}

/// A group that goes with its creature, by the indexes of a list of spawns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureGroup {
    /// The creature's spawn; `None` when the list does not hold it.
    pub creature: Option<u32>,
    /// The spawns of the group's mobs.
    pub members: Vec<u32>,
}

/// The indexes of the spawns of `spawns` of vitals row `row` on `place`.
fn spawns_on(spawns: &[VitalsSpawn], row: u32, place: Position) -> impl Iterator<Item = u32> + '_ {
    (0_u32..)
        .zip(spawns)
        .filter(move |(_, spawn)| spawn.vitals_id == row && on_place(&spawn.position, &place))
        .map(|(index, _)| index)
}

impl PlacedGroup {
    /// This group and its creature in `spawns`; `None` for a group that does not go with one.
    pub fn with_creature(&self, spawns: &[VitalsSpawn]) -> Option<CreatureGroup> {
        let creature_row = self.goes_with?;
        Some(CreatureGroup {
            creature: spawns_on(spawns, creature_row, self.at).next(),
            members: self
                .places
                .iter()
                .flat_map(|place| spawns_on(spawns, self.row, *place))
                .collect(),
        })
    }
}

impl MobGroup {
    /// This group of slice `slice` placed at `placed`, on its own.
    pub fn placed_at(&self, placed: &Transform, slice: AssetRef) -> PlacedGroup {
        PlacedGroup {
            row: self.row,
            at: position_of(&placed.then(&self.at)),
            places: self
                .places
                .iter()
                .map(|place| position_of(&placed.then(place)))
                .collect(),
            yaws_rad: self
                .places
                .iter()
                .map(|place| placed.then(place).facing_rad())
                .collect(),
            members: self
                .members
                .iter()
                .map(|member| member.placed_at(placed))
                .collect(),
            slice,
            goes_with: None,
        }
    }
}

/// The locations of the spawner of `entity`, when it is an area spawner with two or more and a
/// live count that fills them.
fn filled_locations(entity: &ScriptEntity) -> Option<&[u64]> {
    let locations = &entity.spawner.as_ref()?.locations;
    let rules = entity
        .rules
        .filter(|rules| rules.kind == SpawnerKind::Area)?;
    let live = usize::try_from(rules.live_count).ok()?;
    (locations.len() > 1 && live >= locations.len()).then_some(locations.as_slice())
}

/// The mob groups of `script`: its area spawners with a vitals row, two locations or more and a
/// live count that fills them.
pub fn mob_groups(script: &SliceScript) -> Vec<MobGroup> {
    script
        .entities
        .iter()
        .filter_map(|entity| {
            let locations = filled_locations(entity)?;
            Some(MobGroup {
                row: lowercase_crc32(&entity.variant.as_ref()?.vitals_id),
                at: script.placement_of(entity.id),
                places: locations
                    .iter()
                    .map(|id| script.placement_of(*id))
                    .collect(),
                members: Vec::new(),
            })
        })
        .collect()
}

/// An area spawner of a creature slice that keeps a point spawner slice at each of its locations
/// from the moment the creature stands.
#[derive(Debug, Clone, PartialEq)]
pub struct Companions {
    /// The spawner's place in the creature slice.
    at: Transform,
    /// Its locations in the creature slice.
    places: Vec<Transform>,
    /// The slice it places (`m_sliceAsset`).
    pub slice: AssetRef,
    /// What it placed goes when its own entity, the creature, goes.
    ends_its_spawns: bool,
}

impl Companions {
    /// The companion spawners of creature slice `script`: its area spawners without a vitals row
    /// that fill two locations or more with a slice, active at load (`IsRuntimeActive`) and
    /// spawning at once (`m_spawnOnEnable`). The other creature slices of the open world spawners
    /// with such a spawner (`bear_elemental`, `wolf_alpha`) name no slice (build 25810808).
    pub fn of(script: &SliceScript) -> Vec<Self> {
        script
            .entities
            .iter()
            .filter(|entity| entity.variant.is_none() && !entity.inactive_at_load)
            .filter(|entity| entity.rules.is_some_and(|rules| rules.spawn_on_enable))
            .filter_map(|entity| {
                let spawner = entity.spawner.as_ref()?;
                Some(Self {
                    at: script.placement_of(entity.id),
                    places: filled_locations(entity)?
                        .iter()
                        .map(|id| script.placement_of(*id))
                        .collect(),
                    slice: spawner.slice.clone()?,
                    ends_its_spawns: spawner.destroys_spawns_on_destroyed,
                })
            })
            .collect()
    }

    /// Whether these companions, each the mob of `spawner`, go when the creature's body goes: both
    /// spawners in the chain have [`crate::level_script::Spawner::destroys_spawns_on_destroyed`].
    /// Observed (a retail capture): the body of a mage and the three point spawners around her
    /// went in one tick, 10.06 s after her death. Inferred from the point spawner's own field: a
    /// panther that lives then goes too.
    pub const fn go_with_creature(&self, spawner: &NestedSpawner) -> bool {
        self.ends_its_spawns && spawner.ends_its_spawns
    }

    /// The group of these companions, each the mob of `spawner`, which the slice they name holds.
    pub fn group(&self, spawner: &NestedSpawner) -> MobGroup {
        MobGroup {
            row: spawner.row,
            at: self.at,
            places: self
                .places
                .iter()
                .map(|place| place.then(&spawner.at))
                .collect(),
            members: self
                .places
                .iter()
                .map(|place| spawner.member.placed_at(place))
                .collect(),
        }
    }
}

/// The one point spawner of a slice, with the mob it names.
#[derive(Debug, Clone, PartialEq)]
pub struct NestedSpawner {
    /// The vitals row of its mob.
    row: u32,
    /// Its place in the slice.
    at: Transform,
    /// Its respawn times and its path, in the slice.
    member: MemberSpawner,
    /// Its mob goes when the spawner goes.
    ends_its_spawns: bool,
}

impl NestedSpawner {
    /// The point spawner of `script`, the slice whose root is `root`; `None` for a slice that
    /// names another number of mobs than one, or whose spawner is no point spawner.
    pub fn of(script: &SliceScript, root: &Element) -> Option<Self> {
        let [mob]: [SpawnerMob<Transform>; 1] = spawner_mobs(script, root).try_into().ok()?;
        let entity = script.entities.iter().find(|entity| {
            entity.variant.is_some()
                && entity
                    .rules
                    .is_some_and(|rules| rules.kind == SpawnerKind::Point)
        })?;
        Some(Self {
            row: mob.row,
            at: mob.at,
            member: MemberSpawner {
                respawn: mob.respawn,
                path: SpawnerSlice::of(root)
                    .and_then(|slice| slice.path_of(|_| true, Position::default())),
            },
            ends_its_spawns: entity
                .spawner
                .as_ref()
                .is_some_and(|spawner| spawner.destroys_spawns_on_destroyed),
        })
    }
}

/// Stands a mob of each of `groups` at each of its places: the one spawn that `world` lists at the
/// spawner's place goes to the first, and a copy of it to each other. A mob with a point spawner of
/// its own ([`PlacedGroup::members`]) takes that one's respawn times and path.
pub fn stand_groups(world: &mut WorldFile, groups: &[PlacedGroup]) {
    for (number, group) in groups.iter().enumerate() {
        let Some(index) = world
            .vitals
            .iter()
            .position(|spawn| spawn.vitals_id == group.row && on_place(&spawn.position, &group.at))
        else {
            continue;
        };
        world
            .vitals_ai
            .resize(world.vitals.len(), SpawnAi::default());
        let (listed, listed_ai) = (world.vitals[index].clone(), world.vitals_ai[index].clone());
        for (member, place) in group.places.iter().enumerate() {
            let mut spawn = VitalsSpawn {
                position: *place,
                yaw_rad: group
                    .yaws_rad
                    .get(member)
                    .copied()
                    .unwrap_or(listed.yaw_rad),
                ..listed.clone()
            };
            let mut ai = listed_ai.clone();
            if let Some(spawner) = group.members.get(member) {
                spawn.respawn.clone_from(&spawner.respawn);
                set_refresh_zones(std::slice::from_mut(&mut spawn), &world.refresh_zones);
                ai.path = spawner.path.as_ref().map(|path| {
                    let id = format!("{GROUP_PATH_PREFIX}{number}:{member}");
                    world.paths.insert(id.clone(), path.clone());
                    id
                });
            }
            if member == 0 {
                world.vitals[index] = spawn;
                world.vitals_ai[index] = ai;
            } else {
                world.vitals.push(spawn);
                world.vitals_ai.push(ai);
            }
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
pub(crate) fn position_of(placed: &Transform) -> Position {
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
    pub fn spawner_mobs_under(
        &self,
        slice: &str,
        placed: &Transform,
    ) -> Vec<SpawnerMob<WorldPlace>> {
        let mobs_of = |slice: &str, placed: &Transform| -> Vec<SpawnerMob<WorldPlace>> {
            self.spawner_mobs
                .get(slice)
                .into_iter()
                .flatten()
                .map(|mob| mob.placed_at(placed))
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
            found.extend(groups.map(|group| group.placed_at(at, asset.clone())));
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
    use crate::records::WaypointTask;
    use crate::refresh_zones::ZoneUse;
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
            [mob(WorldPlace {
                position: [104.0, 203.0, 10.0],
                yaw_rad: 0.0,
            })]
        );
    }

    /// A nest: an area spawner of `RAT` that keeps `live_count` alive at two locations.
    fn nest(live_count: u32) -> SliceScript {
        let mut nest = script(Spawner {
            locations: vec![LOCATION, OTHER_LOCATION],
            destroys_spawns_on_destroyed: true,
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

    const PANTHER: &str = "FL_AnubianGuardian_Panther_Small";
    const PANTHER_SLICE: &str = "slices/pointspawner_anubian_panther.dynamicslice";
    const LIE_DOWN: &str = "POI_LayDown_Loop";
    /// `CharacterScale` of the mages' row.
    const MAGE_SCALE: f32 = 1.3;
    /// `Front`, `Front_Left` and `Front_Right` of `ancientguardian_mage_named_09fl06`.
    const PANTHER_OFFSETS: [[f64; 3]; 3] = [
        [0.049_8, -0.810_3, 0.0],
        [0.903_3, -0.809_8, 0.0],
        [-0.865_2, -0.852_3, 0.0],
    ];

    /// The mage's slice: an area spawner without a row that keeps a panther spawner at each of
    /// its three locations.
    fn mage() -> SliceScript {
        let location = |number: usize| LOCATION + number as u64;
        let mut entities = vec![ScriptEntity {
            id: SPAWNER,
            spawner: Some(Spawner {
                slice: Some(asset(PANTHER_SLICE, 4)),
                locations: (0..PANTHER_OFFSETS.len()).map(location).collect(),
                destroys_spawns_on_destroyed: true,
                ..Spawner::default()
            }),
            rules: Some(SpawnerRules {
                kind: SpawnerKind::Area,
                live_count: 3,
                respawn_s: [5.0, 5.0],
                spawn_on_enable: true,
                respawn_after_death: true,
                maintain_population: true,
            }),
            ..ScriptEntity::default()
        }];
        entities.extend(
            PANTHER_OFFSETS
                .iter()
                .enumerate()
                .map(|(number, offset)| ScriptEntity {
                    id: location(number),
                    local: moved(*offset),
                    ..ScriptEntity::default()
                }),
        );
        SliceScript { entities }
    }

    fn panther_respawn() -> SpawnerRespawn {
        SpawnerRespawn {
            kind: SpawnerKind::Point,
            range_s: [360.0, 360.0],
            zone_use: ZoneUse::None,
            zones: Vec::new(),
        }
    }

    /// The panthers' point spawner: it lies its mob down at its own place.
    fn panther_spawner() -> NestedSpawner {
        NestedSpawner {
            row: lowercase_crc32(PANTHER),
            at: Transform::default(),
            member: MemberSpawner {
                respawn: Some(panther_respawn()),
                path: Some(PatrolPath {
                    points: vec![Position::default()],
                    tasks: vec![Some(WaypointTask {
                        task: LIE_DOWN.to_owned(),
                        ..WaypointTask::default()
                    })],
                    ..PatrolPath::default()
                }),
            },
            ends_its_spawns: true,
        }
    }

    /// The panthers of a mage placed at `position` with the turn `z`, `w`.
    fn panthers(position: Position, z: f32, w: f32) -> PlacedGroup {
        let companions = Companions::of(&mage());
        assert_eq!(companions.len(), 1);
        companions[0].group(&panther_spawner()).placed_at(
            &Transform::placed(position, [0.0, 0.0, z, w], MAGE_SCALE),
            companions[0].slice.clone(),
        )
    }

    /// Retail captures: the 12 panthers that lay around the 4 mages players passed on the elite
    /// island; the capitals of build 25810808.
    #[test]
    fn three_panthers_lie_where_retail_showed_them_around_each_mage() {
        /// The widest gap: on the 10 degree slope of the third mage two bodies lay 0.16 to 0.35 m
        /// straight downhill of their point spawners, which stood on the locations.
        const NEAR_M: f64 = 0.36;
        /// The gap of the panthers that lay on their location.
        const ON_LOCATION_M: f64 = 0.05;
        const ON_LOCATION: usize = 10;
        type Mage = (Position, f32, f32, [[f64; 2]; 3]);
        const MAGES: [Mage; 4] = [
            (
                [9649.774, 952.203, 103.458],
                0.965_925_8,
                0.258_819_07,
                [[9649.25, 953.72], [9650.25, 953.15], [9651.30, 952.60]],
            ),
            (
                [9609.864, 954.144_5, 91.766_6],
                0.675_59,
                0.737_277_5,
                [[9610.87, 952.93], [9610.92, 954.15], [9611.02, 955.25]],
            ),
            (
                [9670.194, 918.175_4, 92.161_6],
                0.422_618_36,
                0.906_307_76,
                [[9671.57, 918.37], [9670.70, 917.49], [9670.32, 916.60]],
            ),
            (
                [9606.879, 878.748, 88.497_6],
                -0.258_819_13,
                0.965_925_8,
                [[9606.41, 877.80], [9607.37, 877.25], [9605.35, 878.35]],
            ),
        ];
        let mut on_location = 0;
        for (position, z, w, seen) in MAGES {
            let group = panthers(position, z, w);
            assert_eq!(group.at, position);
            assert_eq!(group.places.len(), seen.len());
            for [x, y] in seen {
                let gap =
                    |place: &Position| (f64::from(place[0]) - x).hypot(f64::from(place[1]) - y);
                let nearest = group.places.iter().map(gap).fold(f64::MAX, f64::min);
                assert!(nearest <= NEAR_M, "({x}, {y}): {nearest} m");
                on_location += usize::from(nearest <= ON_LOCATION_M);
            }
        }
        assert!(
            on_location >= ON_LOCATION,
            "{on_location} on their location"
        );
    }

    #[test]
    fn companions_take_their_own_spawner_s_times_and_path_and_the_creature_stays() {
        const MAGE_PATH: &str = "spawner:mage";
        let place = [100.0, 200.0, 10.0];
        let group = panthers(place, 0.0, 1.0);
        let spawn = |vitals_id, position| VitalsSpawn {
            vitals_id,
            level: 65,
            position,
            ..VitalsSpawn::default()
        };
        // The level puts the path of the mage's spawner on the panther it lists first there.
        let mut world = WorldFile {
            vitals: vec![spawn(group.row, place), spawn(ROW, place)],
            vitals_ai: vec![
                SpawnAi {
                    path: Some(MAGE_PATH.to_owned()),
                    ..SpawnAi::default()
                },
                SpawnAi::default(),
            ],
            ..WorldFile::default()
        };

        stand_groups(&mut world, std::slice::from_ref(&group));

        assert_eq!(world.vitals[1], spawn(ROW, place), "the mage");
        let panthers = [0, 2, 3];
        assert_eq!(world.vitals.len(), panthers.len() + 1);
        for (index, member) in panthers.into_iter().zip(&group.places) {
            assert_eq!(
                world.vitals[index],
                VitalsSpawn {
                    respawn: Some(panther_respawn()),
                    ..spawn(group.row, *member)
                }
            );
            let id = world.vitals_ai[index].path.as_ref().expect("a path");
            let path = &world.paths[id];
            assert_eq!(path.points.len(), 1);
            assert!(
                on_place(&path.points[0], member),
                "it lies down on its own place"
            );
            assert_eq!(
                path.tasks[0].as_ref().map(|task| task.task.as_str()),
                Some(LIE_DOWN)
            );
        }
        assert_eq!(world.paths.len(), panthers.len());
    }

    /// `m_destroySpawnsOnDestroyed` is 1 on the mage's area spawner and on the panthers' point
    /// spawner.
    #[test]
    fn companions_go_with_their_creature_when_both_spawners_say_so() {
        let mut script = mage();
        let on = Companions::of(&script).remove(0);
        script.entities[0]
            .spawner
            .as_mut()
            .expect("spawner")
            .destroys_spawns_on_destroyed = false;
        let off = Companions::of(&script).remove(0);
        let keeps_its_mob = NestedSpawner {
            ends_its_spawns: false,
            ..panther_spawner()
        };
        assert!(on.go_with_creature(&panther_spawner()));
        assert!(!off.go_with_creature(&panther_spawner()));
        assert!(!on.go_with_creature(&keeps_its_mob));
    }

    #[test]
    fn a_group_that_goes_with_its_creature_finds_both_in_the_spawns() {
        const MAGE: u32 = 8;
        let place = [100.0, 200.0, 10.0];
        let alone = panthers(place, 0.0, 1.0);
        let group = PlacedGroup {
            goes_with: Some(MAGE),
            ..alone.clone()
        };
        let spawn = |vitals_id, position| VitalsSpawn {
            vitals_id,
            position,
            ..VitalsSpawn::default()
        };
        let mut spawns = vec![
            spawn(MAGE, [0.0; 3]),
            spawn(group.row, group.places[0]),
            spawn(MAGE, place),
            spawn(group.row, group.places[1]),
            spawn(ROW, group.places[2]),
            spawn(group.row, group.places[2]),
        ];
        let members = vec![1, 3, 5];
        assert_eq!(
            group.with_creature(&spawns),
            Some(CreatureGroup {
                creature: Some(2),
                members: members.clone(),
            })
        );
        spawns[2] = spawn(ROW, place);
        assert_eq!(
            group.with_creature(&spawns),
            Some(CreatureGroup {
                creature: None,
                members,
            }),
            "a creature that is left out"
        );
        assert_eq!(alone.with_creature(&spawns), None);
    }

    #[test]
    fn a_creature_without_a_filled_spawner_of_a_slice_has_no_companions() {
        let changed = |change: fn(&mut ScriptEntity)| {
            let mut script = mage();
            change(&mut script.entities[0]);
            Companions::of(&script).len()
        };
        assert_eq!(changed(|_| ()), 1);
        assert_eq!(
            changed(|entity| entity.spawner.as_mut().expect("spawner").slice = None),
            0,
            "no slice: an ability names it"
        );
        assert_eq!(changed(|entity| entity.inactive_at_load = true), 0);
        assert_eq!(
            changed(|entity| entity.rules.as_mut().expect("rules").spawn_on_enable = false),
            0
        );
        assert_eq!(
            changed(|entity| entity.rules.as_mut().expect("rules").live_count = 1),
            0
        );
        assert!(Companions::of(&nest(2)).is_empty(), "a nest names its row");
    }

    #[test]
    fn a_slice_of_one_point_spawner_names_a_companion() {
        let spawner = |kind| ScriptEntity {
            id: SPAWNER,
            variant: Some(VitalsVariant {
                vitals_id: PANTHER.to_owned(),
                ..VitalsVariant::default()
            }),
            spawner: Some(Spawner {
                destroys_spawns_on_destroyed: true,
                ..Spawner::default()
            }),
            rules: Some(SpawnerRules {
                kind,
                live_count: 0,
                respawn_s: [360.0, 360.0],
                spawn_on_enable: true,
                respawn_after_death: true,
                maintain_population: false,
            }),
            ..ScriptEntity::default()
        };
        let of = |entities| NestedSpawner::of(&SliceScript { entities }, &Element::default());
        assert_eq!(
            of(vec![spawner(SpawnerKind::Point)]),
            Some(NestedSpawner {
                member: MemberSpawner {
                    respawn: Some(panther_respawn()),
                    path: None,
                },
                ..panther_spawner()
            })
        );
        assert_eq!(of(vec![spawner(SpawnerKind::Area)]), None);
        assert_eq!(of(vec![spawner(SpawnerKind::Point); 2]), None);
        assert_eq!(of(Vec::new()), None, "a plain creature slice");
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
            groups[0].with_creature(&world.vitals),
            None,
            "a nest keeps no creature, also when its spawner ends its spawns"
        );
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
