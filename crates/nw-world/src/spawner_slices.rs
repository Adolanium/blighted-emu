// SPDX-License-Identifier: AGPL-3.0-or-later
//! The waypoints of a spawner capital's slice (`PointSpawner_Boar_Graze_*`,
//! `PointSpawner_Boar_4wp_Patrol_*`): entities `wp1`, `wp2`, ... with an `AIWaypointComponent`
//! whose server facet names the task its mob plays there. The slices write the names in four
//! ways (Observed, build 25810808): `wp01` (`PointSpawner_3wp_Path`), `WP1`
//! (`PointSpawner_Lynx_Patrol_Triangle`), `WP` (`PointSpawner_Blightfiend_Eat`) and `wp-nopath`
//! (`PointSpawner_1wp_Stand`, the one waypoint of 6,631 open world spawns). A waypoint that a
//! mob only walks through holds no task name (`PointSpawner_Wolf_Black_4wp_Patrol`). The level's vitals spawn of the
//! spawner stands on the capital's position (Observed: 0.00 m on the beach graze and patrol
//! spawners of `newworld_vitaeeterna`), and retail boars played the tasks (fragment
//! `POI_Graze_LOOP` with action `POI_Waypoint_Loop`, newchar 2026-09-18).
//!
//! The slice's `AIPathComponentServerFacet` gives the path's order and mode: its
//! `m_waypointEntities` lists the waypoint entities in path order, and its
//! `m_pathTravesalPolicy` (the client's spelling) holds an `AIPathTraversalPolicy`. Observed in
//! the 20,335 point spawner slices of build 25810808: 10,660 hold `LOOP` (0), 4,741 `BOUNCE` (1),
//! 990 `RANDOM` (2), one holds 3 (a list of one point) and 3,943 have no path component. Three
//! slices list their waypoints in the reverse of their names' numbers (two
//! `pointspawner_primallion_patrol_rect_*` and `dungeon_brimstonesands00_pointspawner_sunturret_*`).
//! A list names its waypoints by entity id, and 373 slices list waypoints whose names hold no
//! number (`wp02_standing`, `wp01-chop-side`, `wp-cast`): a listed entity is a waypoint whatever
//! its name. A spawner whose lists name a waypoint walks only the listed ones
//! ([`SpawnerSlice::walked`]).

use std::collections::HashMap;

use nw_content::buff_buckets::SpawnerBuckets;
use nw_formats::objectstream::{Element, lowercase_crc32};

use crate::level_script::{
    AREA_SPAWNER_TYPE, AssetRef, BUFF_BUCKETS_TYPE, POINT_SPAWNER_TYPE, PREFAB_SPAWNER_TYPE,
    SliceScript, VitalsVariant, asset, spawner_buckets,
};
use crate::records::{Capital, PathMode, PatrolPath, WaypointTask};
use crate::travel_slices::{AXES, SliceEntities, TRANSLATION_AT, capital_point, descendants};

/// The name of a waypoint entity (lower case): this prefix, then its number on the path.
const WAYPOINT_PREFIX: &str = "wp";
/// What follows [`WAYPOINT_PREFIX`] in the name of the one waypoint of a slice without a path.
const NO_PATH_SUFFIX: &str = "-nopath";
/// The number of a waypoint whose name holds none: its slice has one waypoint.
const ONLY_WAYPOINT: u32 = 0;

/// The number of the waypoint entity `name`; `None` for another entity.
fn waypoint_number(name: &str) -> Option<u32> {
    let name = name.to_ascii_lowercase();
    let number = name.strip_prefix(WAYPOINT_PREFIX)?;
    if number.is_empty() || number == NO_PATH_SUFFIX {
        return Some(ONLY_WAYPOINT);
    }
    number.parse().ok()
}
/// The duration of a waypoint task whose slice names none: the slices' own "none" (`-1`).
const NO_DURATION_S: f32 = -1.0;

/// The field of an `AIPathComponentServerFacet` that lists its waypoint entities in path order.
const WAYPOINT_LIST_FIELD: &str = "m_waypointEntities";
/// The field of that facet that holds its `AIPathTraversalPolicy`.
const TRAVERSAL_POLICY_FIELD: &str = "m_pathTravesalPolicy";
/// The entity id of an element of [`WAYPOINT_LIST_FIELD`].
const LISTED_ENTITY_FIELD: &str = "entityId";
/// The value of an entity id.
const ID_FIELD: &str = "Id";
/// The entity id of an empty place of a list: the invalid entity id, which names no entity. The
/// lists of 44 slices of build 25810808 hold it 51 times (35 `pointspawner_dryad*_4wp_patrol_*`
/// slices after their four waypoints); a list skips it.
const NO_ENTITY: u64 = 0x0000_0000_ffff_ffff;
/// `AIPathTraversalPolicy` `BOUNCE`. Retail proof: the `FL_Rat_HercyneRat_09FL03` rats of the
/// four point spawner at (8838.90, 1034.53) walked p1 p2 p3 p2 p1 p0.
const BOUNCE_POLICY: u8 = 1;
/// `AIPathTraversalPolicy` `RANDOM`. Retail proof: the `Lynx_16` lynx of the five point spawner
/// at (8347.27, 3777.97) walked p1 p3 p2 p0 p1 p2 p1 p2 p3 p2 p4 p3: never the point it was at,
/// back to the point before at times.
const RANDOM_POLICY: u8 = 2;

/// The mode of a path whose `AIPathTraversalPolicy` is `policy`. `LOOP` (0) is a loop; retail
/// proof: the 13 wolves of the four point spawner at (9734.19, 6634.30) walked p0 p1 p2 p3 p0 in
/// 7 ledgers (4,166 samples). What 3 means is Unknown (one slice of build 25810808,
/// whose list holds one point, so its mode moves no mob); it is a loop here, as a slice without a
/// path component.
fn path_mode(policy: u8) -> PathMode {
    match policy {
        BOUNCE_POLICY => PathMode::BackAndForth,
        RANDOM_POLICY => PathMode::Random,
        _ => PathMode::Loop,
    }
}

/// Where a slice's path component lists a waypoint.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Listed {
    /// Its place over the slice's lists, in slice order.
    place: usize,
    /// The mode of the list's path.
    mode: PathMode,
}

/// Each entity that the path components among `all` (a slice's elements) list, with where they
/// list it, in slice order (an entity listed twice keeps its first place), without the empty
/// places ([`NO_ENTITY`]).
fn path_lists(all: &[&Element]) -> Vec<(u64, Listed)> {
    let list_field = lowercase_crc32(WAYPOINT_LIST_FIELD);
    let policy_field = lowercase_crc32(TRAVERSAL_POLICY_FIELD);
    let entity_field = lowercase_crc32(LISTED_ENTITY_FIELD);
    let id_field = lowercase_crc32(ID_FIELD);
    all.iter()
        .filter_map(|facet| {
            let list = facet.child(list_field)?;
            let mode = facet
                .child(policy_field)
                .and_then(|policy| policy.as_u8().ok())
                .map_or(PathMode::Loop, path_mode);
            Some(list.children.iter().filter_map(move |element| {
                let entity = element
                    .child(entity_field)?
                    .child(id_field)?
                    .as_u64()
                    .ok()
                    .filter(|&entity| entity != NO_ENTITY)?;
                Some((entity, mode))
            }))
        })
        .flatten()
        .enumerate()
        .map(|(place, (entity, mode))| (entity, Listed { place, mode }))
        .collect()
}

/// One waypoint of a spawner slice, in the slice's frame.
#[derive(Debug, Clone, PartialEq)]
struct SliceWaypoint {
    /// Its entity id in the slice.
    entity: u64,
    /// The number in its name ([`waypoint_number`]); `None` for a listed entity whose name
    /// holds none (925 listed entities of 373 slices of build 25810808, such as `wp02_standing`,
    /// `wp01-chop-side` and `wp-cast`).
    number: Option<u32>,
    at: [f32; AXES],
    /// Its task; `None` for a waypoint with an empty task name (a point to walk through).
    task: Option<WaypointTask>,
    /// Where the slice's path component lists it; `None` when no list names it.
    listed: Option<Listed>,
}

impl SliceWaypoint {
    /// Its place on the path: the listed waypoints in list order, then the ones that no list
    /// names in number order (the waypoints of a spawner whose lists name none,
    /// [`SpawnerSlice::walked`]).
    fn path_order(&self) -> (usize, Option<u32>) {
        (
            self.listed.map_or(usize::MAX, |listed| listed.place),
            self.number,
        )
    }
}

/// The mode of a path whose first point is `first`: the mode of the list that names it; a loop
/// when no list names it.
fn mode_of(first: Option<&SliceWaypoint>) -> PathMode {
    first
        .and_then(|waypoint| waypoint.listed)
        .map_or(PathMode::Loop, |listed| listed.mode)
}

/// The waypoints of a spawner's dynamic slice, in path order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnerSlice {
    waypoints: Vec<SliceWaypoint>,
}

impl SpawnerSlice {
    /// The waypoints of the dynamic slice whose root element is `root`: the entities that its
    /// path components list, whatever their names, and the entities with a waypoint name;
    /// `None` for a slice without one.
    pub fn of(root: &Element) -> Option<Self> {
        let all = descendants(root);
        let entities = SliceEntities::of(&all);
        let lists = path_lists(&all);
        let name = lowercase_crc32("Name");
        let task_name = lowercase_crc32("m_taskName");
        let min = lowercase_crc32("m_minDuration");
        let max = lowercase_crc32("m_maxDuration");
        let align = lowercase_crc32("m_matchAlignment");
        let mut waypoints: Vec<SliceWaypoint> = entities
            .all()
            .filter_map(|(id, entity)| {
                let listed = lists
                    .iter()
                    .find(|&&(listed_id, _)| listed_id == id)
                    .map(|(_, listed)| *listed);
                let number = entity
                    .child(name)
                    .and_then(|name| name.as_string().ok())
                    .and_then(waypoint_number);
                if listed.is_none() && number.is_none() {
                    return None;
                }
                let placed = entities.placed(id);
                let task = descendants(entity).into_iter().find_map(|facet| {
                    let task = facet.child(task_name)?.as_string().ok()?;
                    let float = |crc| facet.child(crc).and_then(|value| value.as_f32().ok());
                    (!task.is_empty()).then(|| WaypointTask {
                        task: task.to_owned(),
                        duration_s: [
                            float(min).unwrap_or(NO_DURATION_S),
                            float(max).unwrap_or(NO_DURATION_S),
                        ],
                        align: facet
                            .child(align)
                            .and_then(|value| value.as_bool().ok())
                            .unwrap_or(false),
                    })
                });
                Some(SliceWaypoint {
                    entity: id,
                    number,
                    at: std::array::from_fn(|axis| placed[TRANSLATION_AT + axis]),
                    task,
                    listed,
                })
            })
            .collect();
        waypoints.sort_by_key(SliceWaypoint::path_order);
        (!waypoints.is_empty()).then_some(Self { waypoints })
    }

    /// The path this slice's waypoints make at `capital`: through the ones its mob walks
    /// ([`Self::walked`]) in path order (the slice's list order), on in the mode of the list
    /// that names the first one.
    pub fn at(&self, capital: &Capital) -> PatrolPath {
        path(&self.walked(|_| true), |at| capital_point(capital, at))
    }

    /// The path of the waypoints whose entity `owns` keeps, as [`Self::at`] makes it, with each
    /// point from `from` (a place in the slice's frame); `None` when it keeps none. A slice of
    /// several point spawners holds one waypoint entity under each spawner entity.
    pub fn path_of(&self, owns: impl Fn(u64) -> bool, from: [f32; AXES]) -> Option<PatrolPath> {
        let walked = self.walked(owns);
        (!walked.is_empty()).then(|| {
            path(&walked, |at| {
                std::array::from_fn(|axis| at[axis] - from[axis])
            })
        })
    }

    /// The waypoints whose entity `owns` keeps that their mob walks, in path order: the listed
    /// ones when a list names one of them, else all of them (the `wp-nopath` of a
    /// `PointSpawner_1wp_Stand` with an empty list, whose task retail plays at the spawn).
    /// Retail proof that a mob does not walk an unlisted waypoint of a spawner with a list
    /// (Observed, retail captures; "at" = within 1.5 m):
    /// - `pointspawner_3wp_triangle_201131295` at (10908.00, 2687.00) lists wp03: its mob stood
    ///   2.0 m from wp03 for up to 97 s, never at wp01 or wp02 (5 ledgers, 1,071 samples).
    /// - `pointspawner_3wp_path_1121745293` at (8329.21, 6547.02) lists wp01
    ///   (`POI_Crouch_Campfire_Loop`): its mobs went from the spawn to wp01 and stayed, never
    ///   nearer than 5.98 m to wp03 (9 tracks, 1,781 samples).
    /// - `pointspawner_feralarcher_patrol_malice1_394949129` at (11278.52, 7498.56) lists wp1,
    ///   wp2 and two empty places: its mobs walked wp1 and wp2, never nearer than 20.04 m to wp3
    ///   or 38.95 m to wp4 (10 tracks, 3,541 samples).
    /// - `pointspawner_3wp_path_3256649549` at (7863.21, 946.09) lists wp01: its mob stood at
    ///   wp01 and wp02 (0.2 m apart), 9.66 m from wp03 (1 track, 19 samples, 7.9 s).
    ///
    /// Unknown (no retail samples): the six `PointSpawner_1wp_Stand` places of build 25810808
    /// whose list names `Pathing_1point_NoPath` (`POI_LookAround`) and not their `wp-nopath`
    /// (`POI_Stand`), near (8076.86, 3028.88).
    fn walked(&self, owns: impl Fn(u64) -> bool) -> Vec<&SliceWaypoint> {
        let kept: Vec<&SliceWaypoint> = self
            .waypoints
            .iter()
            .filter(|waypoint| owns(waypoint.entity))
            .collect();
        let listed = kept.iter().any(|waypoint| waypoint.listed.is_some());
        kept.into_iter()
            .filter(|waypoint| !listed || waypoint.listed.is_some())
            .collect()
    }
}

/// The path through `walked` (waypoints in path order) with each point at `place` of the
/// waypoint's place in the slice's frame, on in the mode of the list that names the first one.
fn path(walked: &[&SliceWaypoint], place: impl Fn([f32; AXES]) -> [f32; AXES]) -> PatrolPath {
    PatrolPath {
        points: walked.iter().map(|waypoint| place(waypoint.at)).collect(),
        waits_ms: Vec::new(),
        mode: mode_of(walked.first().copied()),
        tasks: walked
            .iter()
            .map(|waypoint| waypoint.task.clone())
            .collect(),
    }
}

/// The field of a spawner's vitals table reference that names its table (name Unknown; CRC
/// Observed in `pointspawner_0wp_wander_4255020265.dynamicslice` next to `javelindata_vitals`).
const VITALS_TABLE_FIELD: u32 = 0xa6b1_2c6a;
/// The field of that reference that names its row (name Unknown; CRC Observed there next to
/// `Barbary_Lion_61`).
const VITALS_ROW_FIELD: u32 = 0x5039_551e;
/// The vitals table, which a spawner's vitals reference names.
const VITALS_TABLE: &str = "javelindata_vitals";
/// The start of the names of the vitals tables of one area or mode (`VitalsBaseData`), which a
/// spawner's vitals reference names too. Observed (every spawner slice of the paks, build
/// 25810808): 1,410 spawners name `javelindata_vitals_firstlight`, 757
/// `javelindata_vitals_cutlasskeys`, 21 `javelindata_vitals_raid_cutlasskeys` and 13
/// `javelindata_vitals_isleofnight`; `coatgen/bfe3fdb9/pointspawner_1wp_stand_1840994968` names
/// `javelindata_vitals_firstlight` and `FL_AnubianGuardian_Archer_09FL03`, and the open world
/// lists the vitals spawns of its capitals with that row.
const AREA_VITALS_TABLE_PREFIX: &str = "javelindata_vitals_";
/// The start of the names of the level variant vitals tables (`VitalsLevelVariantData`), which a
/// spawner's vitals reference names too. Observed: `pointspawner_10wp_path_3661043671.dynamicslice`
/// names `javelindata_levelvariantvitals_common` and `Damned_Rifleman`, and
/// `pointspawner_1wp_stand_1089477731.dynamicslice` names `javelindata_levelvariantvitals_dunwood`
/// and `Upyr_Thrall_Meatbag_70`; the level lists the vitals spawns of their capitals with those
/// rows.
const LEVEL_VARIANT_VITALS_TABLE_PREFIX: &str = "javelindata_levelvariantvitals_";

/// Whether `table` is a table of vitals rows: the vitals table, an area one or a level variant
/// one.
fn is_vitals_table(table: &str) -> bool {
    table == VITALS_TABLE
        || table.starts_with(AREA_VITALS_TABLE_PREFIX)
        || table.starts_with(LEVEL_VARIANT_VITALS_TABLE_PREFIX)
}

/// What a point or area spawner slice spawns: the vitals row it gives its mob and the slice it
/// spawns, by its `m_sliceAsset` or by the entries of its `m_aliasAsset`. Observed (area):
/// `worldevent_ai_varlaam_sustain_02.dynamicslice` holds the vitals row and the area spawner on
/// its entity `AreaSpawner`. Observed (point):
/// `PointSpawner_0wp_Wander_Lion_Barbary_61` (`pointspawner_0wp_wander_4255020265.dynamicslice`,
/// the spawner capital of the open world's `Barbary_Lion_61` at 7250.7 8173.0) names the row
/// `Barbary_Lion_61` and the alias `alias_base_barbary_lion.aliasasset`, whose one entry is
/// `slices/characters/barbary_lion.dynamicslice` (asset `0b7ea009...`), the asset of the
/// retail cards of `Barbary_Lion_60`, `_62`, `_63` and `_66`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnerCreature {
    /// The vitals row its mob takes.
    pub vitals_id: String,
    /// Its `m_sliceAsset`.
    pub slice: Option<AssetRef>,
    /// Its `m_aliasAsset`.
    pub alias: Option<AssetRef>,
    /// The buff buckets it gives its mob.
    pub buckets: Option<SpawnerBuckets>,
}

impl SpawnerCreature {
    /// What the spawner slice whose root element is `root` spawns; `None` for a slice without a
    /// point or area spawner component, without a vitals row, or without a slice or alias.
    pub fn of(root: &Element) -> Option<Self> {
        Self::of_spawner(root, is_mob_spawner)
    }

    /// What the first spawner below `root` that `is_spawner` holds for spawns.
    fn of_spawner(root: &Element, is_spawner: fn(&Element) -> bool) -> Option<Self> {
        let all = descendants(root);
        let spawner = all.iter().find(|element| is_spawner(element))?;
        let vitals_id = all.iter().find_map(|element| {
            let table = element.child(VITALS_TABLE_FIELD)?.as_string().ok()?;
            let row = element.child(VITALS_ROW_FIELD)?.as_string().ok()?;
            (is_vitals_table(table) && !row.is_empty()).then(|| row.to_owned())
        })?;
        let (slice, alias) = spawned_assets(spawner)?;
        // The last component counts, as in `level_script`: 89 slices of build 25810808 hold two.
        let buckets = all
            .iter()
            .rfind(|element| element.type_id == BUFF_BUCKETS_TYPE)
            .and_then(|component| spawner_buckets(component).ok().flatten());
        Some(Self {
            vitals_id,
            slice,
            alias,
            buckets,
        })
    }

    /// What the encounter stages of `script` spawn at the entities that name a vitals row: a
    /// spawn of a stage's `m_spawnTimeline` takes the row of each of its `m_spawnLocations`.
    /// Observed: the stage `Wave_02 -  Projectiles` of `enc_worldevent_magicbook.dynamicslice`
    /// spawns its books at entities with the row `Upyr_Guardian_ELITE`.
    pub fn of_stages(script: &SliceScript) -> Vec<Self> {
        let variants: HashMap<u64, &VitalsVariant> = script
            .entities
            .iter()
            .filter_map(|entity| Some((entity.id, entity.variant.as_ref()?)))
            .filter(|(_, variant)| !variant.vitals_id.is_empty())
            .collect();
        script
            .entities
            .iter()
            .filter_map(|entity| entity.stage.as_ref())
            .flat_map(|stage| &stage.spawns)
            .filter(|spawn| spawn.slice.is_some() || spawn.alias.is_some())
            .flat_map(|spawn| spawn.locations.iter().map(move |at| (spawn, at)))
            .filter_map(|(spawn, at)| {
                let variant = variants.get(at)?;
                Some(Self {
                    vitals_id: variant.vitals_id.clone(),
                    slice: spawn.slice.clone(),
                    alias: spawn.alias.clone(),
                    buckets: variant.buckets.clone(),
                })
            })
            .collect()
    }

    /// Every spawner of the slice whose root element is `root`, each with the vitals row
    /// of its own entity ([`Self::of`] of each entity); when no entity holds both, the one of
    /// the whole slice. Observed: the world event slice
    /// `worldevent_ai_edengrove_area01_yeticave_00_spawn01.dynamicslice` holds three point
    /// spawner entities, each with its own row (`Wolf_Elemental_Ice_60`,
    /// `Wolf_Elemental_Ice_65_ELITE`) beside its spawner.
    ///
    /// A plain prefab spawner is one too when its own entity names the row. Observed: the entity
    /// `Spawn` of `rw_siren_cannonball_complete_gatherable_cage_namedlarge` holds the row
    /// `Undead_Pirate_Brute_70_ELITE_RW` and a prefab spawner of `undead_pirate_brute`, and
    /// retail showed that slice with that row 19 times.
    pub fn all_of(root: &Element) -> Vec<Self> {
        let all = descendants(root);
        let entities = SliceEntities::of(&all);
        let mut spawners: Vec<Self> = entities
            .all()
            .filter_map(|(_, entity)| Self::of(entity))
            .collect();
        if spawners.is_empty() {
            spawners.extend(Self::of(root));
        }
        // A point or area spawner holds a prefab spawner as its base class.
        spawners.extend(
            entities
                .all()
                .filter(|(_, entity)| !descendants(entity).into_iter().any(is_mob_spawner))
                .filter_map(|(_, entity)| Self::of_spawner(entity, is_prefab_spawner)),
        );
        spawners
    }
}

/// Whether `element` is a point or an area spawner component.
fn is_mob_spawner(element: &Element) -> bool {
    [POINT_SPAWNER_TYPE, AREA_SPAWNER_TYPE].contains(&element.type_id)
}

/// Whether `element` is a plain prefab spawner component.
fn is_prefab_spawner(element: &Element) -> bool {
    element.type_id == PREFAB_SPAWNER_TYPE
}

/// The slice and the alias that spawner component `spawner` names; `None` when it names neither.
/// The references sit in the component's base class (`PrefabSpawnerComponent`); the first element
/// below it that names a slice or an alias is the spawner's.
fn spawned_assets(spawner: &Element) -> Option<SpawnedAssets> {
    let (slice_crc, alias_crc) = (
        lowercase_crc32(SLICE_ASSET_FIELD),
        lowercase_crc32(ALIAS_ASSET_FIELD),
    );
    let reference = |element: &Element, crc| asset(element.child(crc)).ok().flatten();
    descendants(spawner).into_iter().find_map(|element| {
        let slice = reference(element, slice_crc);
        let alias = reference(element, alias_crc);
        (slice.is_some() || alias.is_some()).then_some((slice, alias))
    })
}

/// The slice and the alias of each point or area spawner of the slice whose root element is
/// `root`, when that slice names no vitals row for them.
pub fn spawners_without_a_row(root: &Element) -> Vec<SpawnedAssets> {
    if SpawnerCreature::of(root).is_some() {
        return Vec::new();
    }
    descendants(root)
        .into_iter()
        .filter(|element| is_mob_spawner(element))
        .filter_map(spawned_assets)
        .collect()
}

/// The slice and the alias a spawner names.
pub type SpawnedAssets = (Option<AssetRef>, Option<AssetRef>);

/// A spawner's slice field.
const SLICE_ASSET_FIELD: &str = "m_sliceAsset";
/// A spawner's alias field.
const ALIAS_ASSET_FIELD: &str = "m_aliasAsset";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::travel_slices::{ENTITY, IDENTITY, Transform, UUID_LEN};

    fn named(name: &str, value: Vec<u8>) -> Element {
        Element::with_value(lowercase_crc32(name), value)
    }

    fn typed(type_id: [u8; UUID_LEN], children: Vec<Element>) -> Element {
        Element {
            type_id,
            ..Element::with_children(0, children)
        }
    }

    /// A waypoint entity `name` at `at` with task `task` of `min` to `max` seconds.
    fn waypoint(id: u64, name: &str, at: [f32; AXES], task: &str, min: f32, max: f32) -> Element {
        let mut local: Transform = IDENTITY;
        local[TRANSLATION_AT..].copy_from_slice(&at);
        let bytes = local.iter().flat_map(|value| value.to_be_bytes()).collect();
        typed(
            ENTITY,
            vec![
                Element::with_children(
                    lowercase_crc32("Id"),
                    vec![named("Id", id.to_be_bytes().to_vec())],
                ),
                named("Name", name.as_bytes().to_vec()),
                Element::with_children(0, vec![named("m_localTM", bytes)]),
                Element::with_children(
                    0,
                    vec![
                        named("m_taskName", task.as_bytes().to_vec()),
                        named("m_minDuration", min.to_be_bytes().to_vec()),
                        named("m_maxDuration", max.to_be_bytes().to_vec()),
                        named("m_matchAlignment", vec![0]),
                    ],
                ),
            ],
        )
    }

    /// The 48-byte head of an asset reference before its hint length ([`crate::level_script`]).
    const REFERENCE_HEAD_LEN: usize = 48;

    fn reference(name: &str, guid: [u8; 16], hint: &str) -> Element {
        let mut bytes = guid.to_vec();
        bytes.resize(REFERENCE_HEAD_LEN, 0);
        bytes.extend(u64::try_from(hint.len()).expect("hint").to_be_bytes());
        bytes.extend(hint.as_bytes());
        named(name, bytes)
    }

    #[test]
    fn a_point_spawner_names_its_vitals_row_and_what_it_spawns() {
        // `pointspawner_0wp_wander_4255020265.dynamicslice` (`Barbary_Lion_61`).
        const ALIAS: &str = "sharedassets/genericassets/aliasassets/base_aliases/alias_base_barbary_lion.aliasasset";
        const ALIAS_GUID: [u8; 16] = [3; 16];
        let vitals = Element::with_children(
            0,
            vec![
                Element::with_value(VITALS_TABLE_FIELD, VITALS_TABLE.as_bytes().to_vec()),
                Element::with_value(VITALS_ROW_FIELD, b"Barbary_Lion_61".to_vec()),
            ],
        );
        let null_slice = reference(SLICE_ASSET_FIELD, [0; 16], "");
        let spawner = typed(
            POINT_SPAWNER_TYPE,
            vec![Element::with_children(
                0,
                vec![null_slice, reference(ALIAS_ASSET_FIELD, ALIAS_GUID, ALIAS)],
            )],
        );
        let root = Element::with_children(0, vec![vitals.clone(), spawner]);
        let found = SpawnerCreature::of(&root).expect("a spawner");
        assert_eq!(found.vitals_id, "Barbary_Lion_61");
        assert_eq!(found.slice, None, "a null slice reference");
        assert_eq!(
            found.alias.map(|alias| (alias.guid, alias.path)),
            Some((ALIAS_GUID, ALIAS.to_owned()))
        );
        assert_eq!(
            SpawnerCreature::of(&Element::with_children(0, vec![vitals])),
            None,
            "no point spawner component"
        );
    }

    /// A spawner with one bucket component for each of `components`: its bucket ids and whether
    /// they replace the row's own.
    fn spawner_with_buckets(components: &[(&[&str], bool)]) -> Element {
        let vitals = Element::with_children(
            0,
            vec![
                Element::with_value(VITALS_TABLE_FIELD, VITALS_TABLE.as_bytes().to_vec()),
                Element::with_value(VITALS_ROW_FIELD, b"Peacock_55".to_vec()),
            ],
        );
        let spawner = typed(
            POINT_SPAWNER_TYPE,
            vec![reference(
                SLICE_ASSET_FIELD,
                [3; 16],
                "slices/peacock.dynamicslice",
            )],
        );
        let buckets = components.iter().map(|(ids, replaces_own)| {
            let entries = ids
                .iter()
                .map(|id| {
                    Element::with_children(0, vec![named("m_buffBucketId", id.as_bytes().to_vec())])
                })
                .collect();
            typed(
                BUFF_BUCKETS_TYPE,
                vec![Element::with_children(
                    0,
                    vec![
                        Element::with_children(lowercase_crc32("m_buffBucketEditorData"), entries),
                        named("m_overrideDefaultBuckets", vec![u8::from(*replaces_own)]),
                    ],
                )],
            )
        });
        Element::with_children(0, [vitals, spawner].into_iter().chain(buckets).collect())
    }

    /// 89 spawner slices of build 25810808 hold two bucket components.
    #[test]
    fn the_last_bucket_component_of_a_spawner_counts() {
        let buckets = |components: &[(&[&str], bool)]| {
            SpawnerCreature::of(&spawner_with_buckets(components))
                .expect("a spawner")
                .buckets
        };
        let given = |ids: &[&str], replaces_own| {
            Some(SpawnerBuckets {
                ids: ids.iter().map(|id| (*id).to_owned()).collect(),
                replaces_own,
            })
        };
        let first: (&[&str], bool) = (&["AIDamageBuff"], true);
        assert_eq!(buckets(&[]), None);
        assert_eq!(buckets(&[first]), given(&["AIDamageBuff"], true));
        assert_eq!(
            buckets(&[first, (&["AIArmorBuff", "AIHealthBuff"], false)]),
            given(&["AIArmorBuff", "AIHealthBuff"], false)
        );
        assert_eq!(
            buckets(&[first, (&[], false)]),
            None,
            "an empty last one that adds changes nothing"
        );
        assert_eq!(
            buckets(&[first, (&[], true)]),
            given(&[], true),
            "an empty last one that replaces takes the row's own away"
        );
    }

    #[test]
    fn an_area_spawner_names_its_row_and_a_spawner_may_name_none() {
        const RAT: &str = "slices/characters/rat.dynamicslice";
        let spawner = |kind| {
            typed(
                kind,
                vec![Element::with_children(
                    0,
                    vec![reference(SLICE_ASSET_FIELD, [3; 16], RAT)],
                )],
            )
        };
        let row = || {
            Element::with_children(
                0,
                vec![
                    Element::with_value(VITALS_TABLE_FIELD, VITALS_TABLE.as_bytes().to_vec()),
                    Element::with_value(VITALS_ROW_FIELD, b"Rat_Baby".to_vec()),
                ],
            )
        };
        let area = Element::with_children(0, vec![row(), spawner(AREA_SPAWNER_TYPE)]);
        let creature = SpawnerCreature::of(&area).expect("an area spawner");
        assert_eq!(creature.vitals_id, "Rat_Baby");
        assert_eq!(creature.slice.map(|slice| slice.path).as_deref(), Some(RAT));
        assert!(spawners_without_a_row(&area).is_empty());
        let bare = Element::with_children(
            0,
            vec![spawner(POINT_SPAWNER_TYPE), spawner(POINT_SPAWNER_TYPE)],
        );
        assert_eq!(SpawnerCreature::of(&bare), None);
        let paths: Vec<_> = spawners_without_a_row(&bare)
            .into_iter()
            .filter_map(|(slice, _)| Some(slice?.path))
            .collect();
        assert_eq!(paths, [RAT, RAT]);
    }

    #[test]
    fn a_prefab_spawner_is_a_creature_s_when_its_entity_names_the_row() {
        const BRUTE: &str = "slices/characters/undead_pirate_brute.dynamicslice";
        const BRUTE_ROW: &str = "Undead_Pirate_Brute_70_ELITE_RW";
        let spawner = |kind| typed(kind, vec![reference(SLICE_ASSET_FIELD, [3; 16], BRUTE)]);
        let vitals = Element::with_children(
            0,
            vec![
                Element::with_value(VITALS_TABLE_FIELD, VITALS_TABLE.as_bytes().to_vec()),
                Element::with_value(VITALS_ROW_FIELD, BRUTE_ROW.as_bytes().to_vec()),
            ],
        );
        let entity = |id: u64, components: Vec<Element>| {
            let mut children = vec![Element::with_children(
                lowercase_crc32("Id"),
                vec![named("Id", id.to_be_bytes().to_vec())],
            )];
            children.extend(components);
            typed(ENTITY, children)
        };
        let rows = |entities: Vec<Element>| -> Vec<(String, Option<String>)> {
            SpawnerCreature::all_of(&Element::with_children(0, entities))
                .into_iter()
                .map(|creature| (creature.vitals_id, creature.slice.map(|slice| slice.path)))
                .collect()
        };
        let brute = [(BRUTE_ROW.to_owned(), Some(BRUTE.to_owned()))];
        assert_eq!(
            rows(vec![
                entity(1, vec![spawner(PREFAB_SPAWNER_TYPE)]),
                entity(2, vec![vitals.clone(), spawner(PREFAB_SPAWNER_TYPE)]),
            ]),
            brute,
            "an effect's spawner names no row"
        );
        let point = typed(POINT_SPAWNER_TYPE, vec![spawner(PREFAB_SPAWNER_TYPE)]);
        assert_eq!(
            rows(vec![entity(1, vec![vitals, point])]).len(),
            1,
            "a point spawner is counted once"
        );
    }

    #[test]
    fn a_stage_spawn_takes_the_row_of_each_of_its_places() {
        use crate::level_script::{EncounterStage, ScriptEntity, SpawnDefinition};

        const WITH_A_ROW: u64 = 1;
        const WITHOUT: u64 = 2;
        let book = AssetRef {
            path: "slices/book.dynamicslice".to_owned(),
            ..AssetRef::default()
        };
        let place = |id, row: &str| ScriptEntity {
            id,
            variant: Some(VitalsVariant {
                vitals_id: row.to_owned(),
                ..VitalsVariant::default()
            }),
            ..ScriptEntity::default()
        };
        let stage = ScriptEntity {
            stage: Some(EncounterStage {
                spawns: vec![SpawnDefinition {
                    slice: Some(book.clone()),
                    locations: vec![WITH_A_ROW, WITHOUT],
                    ..SpawnDefinition::default()
                }],
                ..EncounterStage::default()
            }),
            ..ScriptEntity::default()
        };
        let script = SliceScript {
            entities: vec![place(WITH_A_ROW, "Guardian"), place(WITHOUT, ""), stage],
        };
        assert_eq!(
            SpawnerCreature::of_stages(&script),
            [SpawnerCreature {
                vitals_id: "Guardian".to_owned(),
                slice: Some(book),
                alias: None,
                buckets: None,
            }]
        );
    }

    #[test]
    fn each_point_spawner_of_a_slice_takes_the_row_of_its_own_entity() {
        // `worldevent_ai_edengrove_area01_yeticave_00_spawn01.dynamicslice`: three spawner
        // entities, each with its own row.
        const ALIAS: &str = "sharedassets/genericassets/aliasassets/base_aliases/alias_base_wolf_elemental_ice.aliasasset";
        const ROWS: [&str; 2] = ["Wolf_Elemental_Ice_60", "Wolf_Elemental_Ice_65_ELITE"];
        let spawner_entity = |id: u64, row: &str| {
            typed(
                ENTITY,
                vec![
                    Element::with_children(
                        lowercase_crc32("Id"),
                        vec![named("Id", id.to_be_bytes().to_vec())],
                    ),
                    Element::with_children(
                        0,
                        vec![
                            Element::with_value(
                                VITALS_TABLE_FIELD,
                                VITALS_TABLE.as_bytes().to_vec(),
                            ),
                            Element::with_value(VITALS_ROW_FIELD, row.as_bytes().to_vec()),
                        ],
                    ),
                    typed(
                        POINT_SPAWNER_TYPE,
                        vec![reference(ALIAS_ASSET_FIELD, [6; 16], ALIAS)],
                    ),
                ],
            )
        };
        let root = Element::with_children(
            0,
            vec![spawner_entity(1, ROWS[0]), spawner_entity(2, ROWS[1])],
        );
        let rows: Vec<String> = SpawnerCreature::all_of(&root)
            .into_iter()
            .map(|found| found.vitals_id)
            .collect();
        assert_eq!(rows, ROWS.map(str::to_owned));
        assert_eq!(
            SpawnerCreature::of(&root).map(|found| found.vitals_id),
            Some(ROWS[0].to_owned()),
            "the whole slice gives only its first row"
        );
    }

    #[test]
    fn a_slice_whose_row_sits_beside_its_spawner_entity_gives_the_slice_row() {
        let vitals = Element::with_children(
            0,
            vec![
                Element::with_value(VITALS_TABLE_FIELD, VITALS_TABLE.as_bytes().to_vec()),
                Element::with_value(VITALS_ROW_FIELD, b"Barbary_Lion_61".to_vec()),
            ],
        );
        let spawner = typed(
            POINT_SPAWNER_TYPE,
            vec![reference(ALIAS_ASSET_FIELD, [7; 16], "alias")],
        );
        let root = Element::with_children(0, vec![vitals, spawner]);
        assert_eq!(
            SpawnerCreature::all_of(&root),
            SpawnerCreature::of(&root).into_iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_point_spawner_may_name_a_row_of_a_level_variant_vitals_table() {
        // `pointspawner_10wp_path_3661043671.dynamicslice` (`Damned_Rifleman`).
        const ALIAS: &str = "sharedassets/genericassets/aliasassets/base_aliases/alias_base_damned_rifleman_m-f.aliasasset";
        let spawner_with = |table: &str| {
            let vitals = Element::with_children(
                0,
                vec![
                    Element::with_value(VITALS_TABLE_FIELD, table.as_bytes().to_vec()),
                    Element::with_value(VITALS_ROW_FIELD, b"Damned_Rifleman".to_vec()),
                ],
            );
            let spawner = typed(
                POINT_SPAWNER_TYPE,
                vec![reference(ALIAS_ASSET_FIELD, [4; 16], ALIAS)],
            );
            SpawnerCreature::of(&Element::with_children(0, vec![vitals, spawner]))
        };
        assert_eq!(
            spawner_with("javelindata_levelvariantvitals_common").map(|found| found.vitals_id),
            Some("Damned_Rifleman".to_owned())
        );
        assert_eq!(
            spawner_with("javelindata_lootbuckets"),
            None,
            "not a vitals table"
        );
        assert_eq!(
            spawner_with("javelindata_vitalscategories"),
            None,
            "the vitals categories are no vitals rows"
        );
    }

    #[test]
    fn a_point_spawner_may_name_a_row_of_an_area_vitals_table() {
        // `coatgen/bfe3fdb9/pointspawner_1wp_stand_1840994968.dynamicslice`.
        const ALIAS: &str = "sharedassets/genericassets/aliasassets/base_aliases/alias_base_anubianguardian_archer.aliasasset";
        const ROW: &str = "FL_AnubianGuardian_Archer_09FL03";
        let vitals = Element::with_children(
            0,
            vec![
                Element::with_value(
                    VITALS_TABLE_FIELD,
                    b"javelindata_vitals_firstlight".to_vec(),
                ),
                Element::with_value(VITALS_ROW_FIELD, ROW.as_bytes().to_vec()),
            ],
        );
        let spawner = typed(
            POINT_SPAWNER_TYPE,
            vec![reference(ALIAS_ASSET_FIELD, [5; 16], ALIAS)],
        );
        let found = SpawnerCreature::of(&Element::with_children(0, vec![vitals, spawner]));
        assert_eq!(found.map(|found| found.vitals_id), Some(ROW.to_owned()));
    }

    #[test]
    fn a_point_spawner_keeps_only_its_own_waypoint_from_its_place() {
        // The Shipyard cave spawner slice: one `wp-nopath` under each point spawner.
        const SUMMONER_WAYPOINT: u64 = 7;
        let root = Element::with_children(
            0,
            vec![
                waypoint(5, "wp-nopath", [-4.0, 14.6, -0.8], "", -1.0, -1.0),
                waypoint(
                    SUMMONER_WAYPOINT,
                    "wp-nopath",
                    [-1.0, 9.0, 0.0],
                    "POI_Priest_Focus_Energy_LOOP",
                    -1.0,
                    -1.0,
                ),
            ],
        );
        let slice = SpawnerSlice::of(&root).expect("waypoints");
        let path = slice
            .path_of(|entity| entity == SUMMONER_WAYPOINT, [-1.0, 8.0, 0.0])
            .expect("its waypoint");
        assert_eq!(path.points, [[0.0, 1.0, 0.0]]);
        assert_eq!(
            path.tasks[0].as_ref().map(|task| task.task.as_str()),
            Some("POI_Priest_Focus_Energy_LOOP")
        );
        assert_eq!(slice.path_of(|_| false, [0.0; AXES]), None);
    }

    #[test]
    fn a_spawners_waypoints_make_its_path_in_number_order() {
        // The retail beach patrol spawner's wp2 and wp1 (`PointSpawner_Boar_4wp_Patrol`).
        let root = Element::with_children(
            0,
            vec![
                waypoint(2, "wp2", [-3.6, -1.4, 1.3], "POI_Graze_LOOP", 15.0, 45.0),
                waypoint(1, "wp1", [-2.7, 4.5, -0.3], "POI_Wallow_LOOP", 3.0, 5.0),
            ],
        );
        let slice = SpawnerSlice::of(&root).expect("waypoints");
        let capital = Capital {
            position: [10.0, 20.0, 30.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            ..Capital::default()
        };
        let path = slice.at(&capital);
        assert_eq!(path.points, [[7.3, 24.5, 29.7], [6.4, 18.6, 31.3]]);
        assert_eq!(path.mode, PathMode::Loop, "no path component: a loop");
        let tasks: Vec<&str> = path
            .tasks
            .iter()
            .flatten()
            .map(|task| task.task.as_str())
            .collect();
        assert_eq!(tasks, ["POI_Wallow_LOOP", "POI_Graze_LOOP"]);
        assert_eq!(
            path.tasks[1].as_ref().map(|task| task.duration_s),
            Some([15.0, 45.0])
        );
        assert_eq!(
            SpawnerSlice::of(&Element::with_children(0, Vec::new())),
            None
        );
        let walk_through =
            Element::with_children(0, vec![waypoint(1, "wp1", [0.0; AXES], "", -1.0, -1.0)]);
        let path = SpawnerSlice::of(&walk_through)
            .expect("waypoint")
            .at(&capital);
        assert_eq!(path.tasks, [None], "an empty task name is no task");
    }

    /// `AIPathTraversalPolicy` `LOOP`.
    const LOOP_POLICY: u8 = 0;
    /// The policy value of one slice of build 25810808 whose meaning is Unknown.
    const UNKNOWN_POLICY: u8 = 3;

    /// A path component's server facet: `m_waypointEntities` naming `listed`, then
    /// `m_pathTravesalPolicy` `policy`.
    fn path_component(listed: &[u64], policy: u8) -> Element {
        let list = listed
            .iter()
            .map(|id| {
                Element::with_children(
                    lowercase_crc32("element"),
                    vec![Element::with_children(
                        lowercase_crc32(LISTED_ENTITY_FIELD),
                        vec![named(ID_FIELD, id.to_be_bytes().to_vec())],
                    )],
                )
            })
            .collect();
        Element::with_children(
            0,
            vec![
                Element::with_children(lowercase_crc32(WAYPOINT_LIST_FIELD), list),
                named(TRAVERSAL_POLICY_FIELD, vec![policy]),
            ],
        )
    }

    /// A waypoint `wp<id>` with no task, `id` m east of its slice's middle.
    fn waypoint_east(id: u8) -> Element {
        waypoint(
            u64::from(id),
            &format!("wp{id}"),
            [f32::from(id), 0.0, 0.0],
            "",
            -1.0,
            -1.0,
        )
    }

    /// The east coordinate of each point of `path`.
    fn easts(path: &PatrolPath) -> Vec<f32> {
        path.points.iter().map(|point| point[0]).collect()
    }

    #[test]
    fn a_spawners_path_component_gives_its_point_order_and_mode() {
        // The four corners of `pointspawner_primallion_patrol_rect_*`, listed WP4 WP3 WP2 WP1
        // with `LOOP` (build 25810808).
        let slice = |policy| {
            let root = Element::with_children(
                0,
                vec![
                    waypoint_east(1),
                    waypoint_east(2),
                    waypoint_east(3),
                    waypoint_east(4),
                    path_component(&[4, 3, NO_ENTITY, 2, 1], policy),
                ],
            );
            SpawnerSlice::of(&root).expect("waypoints").at(&Capital {
                rotation: [0.0, 0.0, 0.0, 1.0],
                ..Capital::default()
            })
        };
        let path = slice(LOOP_POLICY);
        assert_eq!(easts(&path), [4.0, 3.0, 2.0, 1.0], "the list's order");
        assert_eq!(path.mode, PathMode::Loop);
        assert_eq!(slice(BOUNCE_POLICY).mode, PathMode::BackAndForth);
        assert_eq!(slice(RANDOM_POLICY).mode, PathMode::Random);
        assert_eq!(slice(UNKNOWN_POLICY).mode, PathMode::Loop);
    }

    #[test]
    fn a_spawner_whose_lists_name_a_waypoint_walks_only_the_listed_ones() {
        let at_origin = |root: &Element| {
            SpawnerSlice::of(root).expect("waypoints").at(&Capital {
                rotation: [0.0, 0.0, 0.0, 1.0],
                ..Capital::default()
            })
        };
        // `pointspawner_3wp_triangle_201131295` lists only wp03 (build 25810808); its retail mob
        // stood at wp03 (`SpawnerSlice::walked`).
        let triangle = Element::with_children(
            0,
            vec![
                waypoint_east(1),
                waypoint_east(2),
                waypoint_east(3),
                path_component(&[3], LOOP_POLICY),
            ],
        );
        assert_eq!(easts(&at_origin(&triangle)), [3.0]);
        // `pointspawner_feralarcher_patrol_malice1_394949129` lists wp1, wp2 and two empty
        // places, and holds an unlisted wp3 and wp4; its retail mobs walked wp1 and wp2.
        let feral = Element::with_children(
            0,
            vec![
                waypoint_east(1),
                waypoint_east(2),
                waypoint_east(4),
                waypoint_east(3),
                path_component(&[1, 2, NO_ENTITY, NO_ENTITY], LOOP_POLICY),
            ],
        );
        assert_eq!(easts(&at_origin(&feral)), [1.0, 2.0]);
        // Six `pointspawner_3wp_path` slices hold a `BOUNCE` list and a second, empty `LOOP`
        // list: the listed ones in list order, in the mode of their own list.
        let root = Element::with_children(
            0,
            vec![
                waypoint_east(3),
                waypoint_east(1),
                waypoint_east(2),
                path_component(&[2, 1], BOUNCE_POLICY),
                path_component(&[], LOOP_POLICY),
            ],
        );
        let path = at_origin(&root);
        assert_eq!(easts(&path), [2.0, 1.0], "the listed ones, in list order");
        assert_eq!(path.mode, PathMode::BackAndForth);
        let slice = SpawnerSlice::of(&root).expect("waypoints");
        let listed = slice
            .path_of(|entity| entity == 1, [0.0; AXES])
            .expect("its waypoint");
        assert_eq!(listed.mode, PathMode::BackAndForth, "its own list's mode");
        // A point spawner of a slice of several keeps its own waypoints that no list names.
        let unlisted = slice
            .path_of(|entity| entity == 3, [0.0; AXES])
            .expect("its waypoint");
        assert_eq!(easts(&unlisted), [3.0]);
        assert_eq!(unlisted.mode, PathMode::Loop, "no list names it");
    }

    #[test]
    fn a_spawner_whose_lists_name_no_waypoint_keeps_its_named_ones() {
        // A `PointSpawner_1wp_Stand` with an empty list and with a list of only the invalid
        // entity id (build 25810808): its `wp-nopath`, with its task.
        for list in [&[][..], &[NO_ENTITY]] {
            let stand = Element::with_children(
                0,
                vec![
                    waypoint(1, "wp-nopath", [0.0; AXES], "POI_Stand", -1.0, -1.0),
                    path_component(list, LOOP_POLICY),
                ],
            );
            let path = SpawnerSlice::of(&stand).expect("waypoint").at(&Capital {
                rotation: [0.0, 0.0, 0.0, 1.0],
                ..Capital::default()
            });
            assert_eq!(path.points, [[0.0; AXES]]);
            assert_eq!(
                path.tasks[0].as_ref().map(|task| task.task.as_str()),
                Some("POI_Stand")
            );
        }
    }

    #[test]
    fn a_listed_entity_is_a_waypoint_whatever_its_name() {
        // Names of listed waypoints of build 25810808 that hold no number; an unlisted entity
        // with such a name is no waypoint.
        const CHOP: &str = "POI_Chop_Side";
        let root = Element::with_children(
            0,
            vec![
                waypoint(1, "wp01-chop-side", [1.0, 0.0, 0.0], CHOP, -1.0, -1.0),
                waypoint(2, "wp02_standing", [2.0, 0.0, 0.0], "", -1.0, -1.0),
                waypoint(3, "wp-cast", [3.0, 0.0, 0.0], "", -1.0, -1.0),
                waypoint(4, "Spawner", [4.0, 0.0, 0.0], "", -1.0, -1.0),
                path_component(&[2, 1, 3], LOOP_POLICY),
            ],
        );
        let path = SpawnerSlice::of(&root).expect("waypoints").at(&Capital {
            rotation: [0.0, 0.0, 0.0, 1.0],
            ..Capital::default()
        });
        assert_eq!(
            easts(&path),
            [2.0, 1.0, 3.0],
            "the listed ones, in list order"
        );
        assert_eq!(
            path.tasks[1].as_ref().map(|task| task.task.as_str()),
            Some(CHOP)
        );
        let unlisted = Element::with_children(
            0,
            vec![waypoint(2, "wp02_standing", [0.0; AXES], "", -1.0, -1.0)],
        );
        assert_eq!(SpawnerSlice::of(&unlisted), None, "no list names it");
    }

    #[test]
    fn a_list_skips_its_empty_places() {
        // `pointspawner_dryad*_4wp_patrol_*` slices list the invalid entity id after their four
        // waypoints; a `pointspawner_3wp_path` slice lists only it, three times, in a second
        // list (build 25810808).
        let first = path_component(&[NO_ENTITY, 2, NO_ENTITY, 1], BOUNCE_POLICY);
        let second = path_component(&[NO_ENTITY, NO_ENTITY], LOOP_POLICY);
        let lists = path_lists(&[&first, &second]);
        let listed: Vec<(u64, usize)> = lists
            .iter()
            .map(|(entity, listed)| (*entity, listed.place))
            .collect();
        assert_eq!(listed, [(2, 0), (1, 1)]);
    }

    #[test]
    fn a_waypoint_is_known_by_each_way_the_slices_write_its_name() {
        // `PointSpawner_3wp_Path`, `PointSpawner_Lynx_Patrol_Triangle`,
        // `PointSpawner_Blightfiend_Eat` and `PointSpawner_1wp_Stand` (build 25810808).
        assert_eq!(waypoint_number("wp03"), Some(3));
        assert_eq!(waypoint_number("WP2"), Some(2));
        assert_eq!(waypoint_number("WP"), Some(ONLY_WAYPOINT));
        assert_eq!(waypoint_number("wp-nopath"), Some(ONLY_WAYPOINT));
        assert_eq!(waypoint_number("Spawner"), None);
        assert_eq!(waypoint_number("wpn"), None);
        // The one waypoint of Boatswain Bridget's spawner
        // (`PointSpawner_1wp_Stand_1128423533`): retail `12-4_crewmates` shows her play
        // `POI_LookAround` at her spawn.
        let stand = Element::with_children(
            0,
            vec![waypoint(
                1,
                "wp-nopath",
                [0.0; AXES],
                "POI_LookAround",
                -1.0,
                -1.0,
            )],
        );
        let capital = Capital {
            position: [10.0, 20.0, 30.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            ..Capital::default()
        };
        let path = SpawnerSlice::of(&stand).expect("waypoint").at(&capital);
        assert_eq!(path.points, [[10.0, 20.0, 30.0]]);
        assert_eq!(
            path.tasks[0].as_ref().map(|task| task.task.as_str()),
            Some("POI_LookAround")
        );
    }
}
