// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool random-encounters`: the random encounter file ([`nw_world::random_encounters`])
//! from the game paks: each open world capital of a master slice ([`is_master_slice`]), with each scene its
//! area spawner may spawn (through its alias of category slices, whose spawners name scene
//! slices) at each of its locations, and the world place and vitals row of each mob of the
//! scene there. Then the spawners that hold their mobs back, those in an object that players
//! break among them.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use nw_content::ContentBundle;
use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, RANDOM_ENCOUNTERS};
use nw_formats::objectstream::Element;
use nw_world::area_levels::{AreaLevels, AreaPostfixes, areas_near};
use nw_world::cocoons::SCORPION_NEST;
use nw_world::dungeon_scripts::Detector;
use nw_world::level_script::{ScriptEntity, SliceScript, Spawner, Transform, slice_script};
use nw_world::random_encounters::{
    EncounterChoice, HeldSpawner, HoldingObject, RandomEncounter, RandomEncounters, SceneMob,
    is_master_slice,
};
use nw_world::records::{Position, VitalsSpawn, WorldFile};
use nw_world::refresh_zones::{ZoneUse, zone_uses};
use nw_world::slice_components::slice_parts;
use nw_world::spawner_mobs::respawn_of;

use crate::collision::PakIndex;
use crate::dungeon_scripts::{
    DungeonScriptsBuildError, PakSlices, SliceSource, affine_of, area_volume, position_of,
    read_alias, read_script, script_placements, slice_root, vitals_levels,
};
use crate::error::ToolError;
use crate::seasonal_spawns::area_spawner;
use crate::slice_events::{ACTIVATE, event, field};
use crate::tutorial_entities::{ENTER_EVENTS, VOLUME_EVENTS};
use crate::world::{area_levels, area_postfixes};

/// The most slices from a master's spawner to a scene's: the master names a category, whose
/// spawner names a scene (Observed: `randomencounter_category_16bs_sandelemental`), with one
/// more for a scene nested once more.
const SCENE_DEPTH: usize = 3;

/// The level of the mob of a creature slice spawned with its own row, or of a spawner that names
/// no level: the level of its row ([`SceneMob::level`]).
const ROW_LEVEL: u32 = 0;

/// The most slices below a held spawner whose mobs it stands for: a world
/// boss's master names its encounter slice, whose spawners name the arena's prop slices
/// (Observed: `worldboss_spawngroup_master` -> `worldevent_enc_worldboss_lotusscarab` ->
/// `lotusscarab_terrainsnap_palma`, a creature slice of row `WB_TreeSoftwoodMedium`), with one
/// more for a slice nested once more.
const REACH_DEPTH: usize = 3;

/// The folders (lower case, with their separators) of the random encounter scenes:
/// `slices/worldevents/<zone>/randomencounter/scenes/...`. Observed (data, build 25810808): the
/// lucky rabbit spawner of each fast travel shrine
/// (`WorldEvent_RandomEncounter_LuckyRabbit_Spawner`: area spawner, live count 1, respawn 3600 s)
/// spawns a `randomencounter_luckyrabbit_<zone>_generic` scene, of row `Jackrabbit_Named_00`. Observed
/// (retail captures, 1,221 ledgers): no card of that row at any of the 22 shrines a retail
/// player stood within 20 m of.
const RANDOM_ENCOUNTER_DIR: &str = "/randomencounter/scenes/";

/// The start of the slices (lower case) of the spider cocoons that a player can destroy: their
/// mob comes out then ([`HoldingObject`]). Observed (retail captures, 23 cards on their places): a
/// rat or a wolf came up to 60 s after the player was within 40 m, not with the place.
const COCOON_PREFIX: &str = "slices/dunwood/gimmicks/spider_cocoon/spidergimmick_cocoon_damageable";

/// The vitals row of a scorpion nest ([`SCORPION_NEST`]): the level lists the nest itself as a spawn
/// of it.
const NEST_ROW: &str = "Totem_Scorpion_Nest_ELITE";

/// A quaternion that turns nothing.
const NO_TURN: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// The whole of a chance.
const CERTAIN_PERCENT: f32 = 100.0;

/// The capital slices read at once: their scripts stay in memory until the walk below them is
/// done.
const CAPITAL_SLICES_PER_READ: usize = 2_000;

/// The weight of a slice a spawner names directly.
const WHOLE_WEIGHT: u32 = 1;

/// What `random-encounters` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RandomEncountersReport {
    /// The file.
    pub path: PathBuf,
    /// The master capitals found.
    pub capitals: usize,
    /// The masters written.
    pub encounters: usize,
    /// Their choices.
    pub choices: usize,
    /// The mobs of all choices.
    pub mobs: usize,
    /// Masters left out: no area spawner, no alias or no scene with a mob.
    pub skipped: usize,
    /// The other capitals of a slice entry, read for spawners that hold their spawns back.
    pub scanned_capitals: usize,
    /// Those whose slice is no level script this reader reads.
    pub unread_capitals: usize,
    /// The spawners written that hold their spawns back as the level loads.
    pub held: usize,
    /// Their mobs.
    pub held_mobs: usize,
    /// Slice or alias paths named but not in the paks.
    pub missing_slices: Vec<String>,
}

/// What the components of a scene slice say about its spawners, by spawner entity.
#[derive(Debug, Clone, Default, PartialEq)]
struct SpawnerFacts {
    /// What the refresh zones do to each ([`zone_uses`]).
    zone_uses: HashMap<u64, ZoneUse>,
    /// The volume entity whose first player starts each ([`entered_volumes`]).
    volumes: HashMap<u64, u64>,
}

impl SpawnerFacts {
    /// The facts of the slice whose root is `root`.
    fn of(root: &Element) -> Self {
        Self {
            zone_uses: zone_uses(root),
            volumes: entered_volumes(root),
        }
    }
}

/// The entities that a player starts as it comes into a volume of the slice whose root is `root`,
/// each with the volume's entity. Observed (data, build 25810808): `TriggerEvent` of
/// `randomencounter_sulfurpool01_16bs_generic`, `02` and `05` activates each of their spawners as
/// `encounter_trigger_volume` gets its first player; no other scene slice holds the component.
fn entered_volumes(root: &Element) -> HashMap<u64, u64> {
    let mut volumes = HashMap::new();
    for part in slice_parts(root) {
        if part.class != VOLUME_EVENTS {
            continue;
        }
        let Some(volume) = part.entity_ref("m_detectionVolumeEntity") else {
            continue;
        };
        let started = ENTER_EVENTS
            .iter()
            .filter_map(|name| part.field(name))
            .flat_map(|list| &list.children)
            .filter_map(|entry| event(field(entry, "m_event")?))
            .filter(|event| event.kind == ACTIVATE)
            .map(|event| (event.entity, volume));
        volumes.extend(started);
    }
    volumes
}

/// The mobs of `script` (a scene slice) placed in `frame`: each spawner entity with a vitals row,
/// with its respawn times and, when it is off as the scene comes, the volume that starts it
/// (`facts`).
fn scene_mobs(script: &SliceScript, facts: &SpawnerFacts, frame: &Transform) -> Vec<SceneMob> {
    script
        .entities
        .iter()
        .filter_map(|entity| {
            Some(SceneMob {
                respawn: respawn_of(entity, &facts.zone_uses),
                waits_for: volume_of(script, entity, facts, frame),
                ..scene_mob(script, entity, frame)?
            })
        })
        .collect()
}

/// The volume that starts the spawner `entity` of `script` placed in `frame`; `None` for one that
/// is on, or that no volume starts.
fn volume_of(
    script: &SliceScript,
    entity: &ScriptEntity,
    facts: &SpawnerFacts,
    frame: &Transform,
) -> Option<Detector> {
    let volume = facts
        .volumes
        .get(&entity.id)
        .filter(|_| entity.inactive_at_load)?;
    let place = frame.then(&script.placement_of(*volume));
    area_volume(script.entity(*volume)?, affine_of(&place))
}

/// The mob of `entity` of `script` placed in `frame`: its vitals row at its place, when it is a
/// spawner with one.
fn scene_mob(script: &SliceScript, entity: &ScriptEntity, frame: &Transform) -> Option<SceneMob> {
    entity.spawner.as_ref()?;
    let variant = entity.variant.as_ref()?;
    let place = frame.then(&script.placement_of(entity.id));
    Some(SceneMob {
        vitals_id: variant.vitals_id.clone(),
        category_id: variant.category_id.clone(),
        level: variant.level,
        takes_area_level: variant.takes_area_level,
        takes_area_postfix: variant.takes_area_postfix,
        position: position_of(&place),
        yaw_rad: place.facing_rad(),
        luck_percent: entity.luck_percent,
        time_of_day: entity.time_of_day,
        respawn: None,
        waits_for: None,
    })
}

/// The slices `spawner` names, with their weights: its slice (weight [`WHOLE_WEIGHT`]) or each
/// entry of its alias (its `Percent`).
fn named_slices(
    slices: &mut PakSlices,
    spawner: &Spawner,
    missing: &mut Vec<String>,
) -> Result<Vec<(String, u32)>, ToolError> {
    let mut named = Vec::new();
    if let Some(slice) = &spawner.slice {
        named.push((slices.asset_path(slice)?, WHOLE_WEIGHT));
    } else if let Some(alias) = &spawner.alias {
        let alias_path = slices.asset_path(alias)?;
        for entry in read_alias(slices, &alias_path, missing)? {
            named.push((slices.asset_path(&entry.slice)?, entry.percent));
        }
    }
    Ok(named)
}

/// A scene found under a master's spawner.
#[derive(Debug, Default)]
struct Scene {
    path: String,
    weight: u32,
    mobs: Vec<SceneMob>,
    /// The spawners in the objects it places ([`EncounterChoice::objects`]).
    objects: Vec<HeldSpawner>,
}

/// The scenes the slice at `path` stands for, placed in `frame`, with weight `percent`: the slice
/// itself when it holds mobs, else the scenes of the slices its spawners name (an alias's entries
/// weigh their `Percent` times `percent`).
fn scenes_of(
    source: &mut impl ScriptSource,
    path: &str,
    frame: &Transform,
    percent: u32,
    depth: usize,
) -> Result<Vec<Scene>, ToolError> {
    let Some(script) = source.script(path)? else {
        return Ok(Vec::new());
    };
    let mobs = scene_mobs(&script, &source.spawner_facts(path)?, frame);
    if !mobs.is_empty() {
        let mut objects = Vec::new();
        for entity in &script.entities {
            objects.extend(held_by_objects(source, &script, entity, frame)?);
        }
        return Ok(vec![Scene {
            path: path.to_owned(),
            weight: percent,
            mobs,
            objects,
        }]);
    }
    let mut scenes = Vec::new();
    if depth == 0 {
        return Ok(scenes);
    }
    for entity in &script.entities {
        let Some(spawner) = &entity.spawner else {
            continue;
        };
        let at = frame.then(&script.placement_of(entity.id));
        for (slice, weight) in source.named(spawner)? {
            let weight = percent.saturating_mul(weight);
            scenes.extend(scenes_of(source, &slice, &at, weight, depth - 1)?);
        }
    }
    Ok(scenes)
}

/// The master of `script` (a master slice) placed at `capital`: each scene of its area spawner's
/// slices at each of its locations, and the mobs of every scene at the spawner's own place;
/// `None` when it has no area spawner or the spawner names no slice.
///
/// Observed (data, build 25810808, live 2026-12-12, the two masters at x 6582.9, y 8248.0 of
/// Brimstone Sands): the level lists the mobs of every scene of a master at the spawner's own
/// place, not at its locations. The 44 mobs that stood piled there were the scenes' mobs
/// shifted by one fixed step per location (location 1 of both masters: 15.7 m, -73.2 m, 1.2 m)
/// from the places the scenes take at the locations.
fn master_of(
    source: &mut impl ScriptSource,
    script: &SliceScript,
    capital: &Transform,
) -> Result<Option<RandomEncounter>, ToolError> {
    let Some((entity, rules)) = area_spawner(script) else {
        return Ok(None);
    };
    let Some(spawner) = &entity.spawner else {
        return Ok(None);
    };
    let entries = source.named(spawner)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let own_place = std::iter::once((None, entity.id));
    let locations = spawner
        .locations
        .iter()
        .enumerate()
        .map(|(location, id)| (Some(location), *id));
    let mut choices = Vec::new();
    let mut listed = Vec::new();
    for (location, id) in own_place.chain(locations) {
        let frame = capital.then(&script.placement_of(id));
        for (slice, weight) in &entries {
            for scene in scenes_of(source, slice, &frame, *weight, SCENE_DEPTH)? {
                if let Some(location) = location {
                    choices.push(EncounterChoice {
                        scene: scene.path,
                        location,
                        percent: scene.weight,
                        mobs: scene.mobs,
                        objects: scene.objects,
                    });
                } else {
                    listed.extend(scene.mobs);
                    listed.extend(scene.objects.into_iter().flat_map(|held| held.mobs));
                }
            }
        }
    }
    Ok(Some(RandomEncounter {
        capital: position_of(capital),
        choices,
        live_count: rules.live_count,
        listed,
    }))
}

/// Whether `entity` of `script` or an entity above it in the slice holds its spawns back as
/// the level loads: it does not activate then (`IsRuntimeActive` false), or it spawns only while
/// a schedule is open (a schedule constraint that is not inverted).
fn held_by_entity(script: &SliceScript, entity: &ScriptEntity) -> bool {
    let mut at = Some(entity);
    let mut steps = 0;
    while let Some(current) = at {
        let scheduled = current
            .schedule
            .as_ref()
            .is_some_and(|schedule| !schedule.invert);
        if current.inactive_at_load || scheduled {
            return true;
        }
        steps += 1;
        if steps > script.entities.len() {
            return false;
        }
        at = current.parent.and_then(|parent| script.entity(parent));
    }
    false
}

/// Whether the slice at `path` is a random encounter scene ([`RANDOM_ENCOUNTER_DIR`]).
fn is_random_encounter_scene(path: &str) -> bool {
    path.to_lowercase().contains(RANDOM_ENCOUNTER_DIR)
}

/// The slices a walk below a spawner reads.
trait ScriptSource {
    /// The script of the slice at `path`; `None` for a path that is no slice.
    fn script(&mut self, path: &str) -> Result<Option<Arc<SliceScript>>, ToolError>;

    /// The slices `spawner` names, with their weights ([`named_slices`]).
    fn named(&mut self, spawner: &Spawner) -> Result<Vec<(String, u32)>, ToolError>;

    /// What the components of the slice at `path` say about its spawners.
    fn spawner_facts(&mut self, path: &str) -> Result<SpawnerFacts, ToolError>;
}

/// The slices of the paks, with the paths named but not in them.
struct PakScripts<'s, 'a> {
    slices: &'s mut PakSlices<'a>,
    missing: &'s mut Vec<String>,
}

impl ScriptSource for PakScripts<'_, '_> {
    fn script(&mut self, path: &str) -> Result<Option<Arc<SliceScript>>, ToolError> {
        Ok(read_script(self.slices, path, self.missing)?)
    }

    fn named(&mut self, spawner: &Spawner) -> Result<Vec<(String, u32)>, ToolError> {
        named_slices(self.slices, spawner, self.missing)
    }

    fn spawner_facts(&mut self, path: &str) -> Result<SpawnerFacts, ToolError> {
        let root = self.slices.root(path)?;
        Ok(root.map(|root| SpawnerFacts::of(&root)).unwrap_or_default())
    }
}

/// Adds to `mobs` the mobs `entity` (a spawner of `script`, placed in `frame`) may spawn: its
/// own vitals row at its place, or else the mobs of each slice it names at its own place and at
/// each of its locations, down `depth` more slices ([`slice_reach`]).
///
/// Observed (data, build 25810808): the level lists the props of a world boss master's
/// encounter slice around the master's own place (a square of 73 m), not at its locations; it
/// lists the lucky rabbit at its spawner's place, where its five locations stand too.
fn spawner_reach(
    source: &mut impl ScriptSource,
    script: &SliceScript,
    (entity, spawner): (&ScriptEntity, &Spawner),
    frame: &Transform,
    depth: usize,
    mobs: &mut Vec<SceneMob>,
) -> Result<(), ToolError> {
    if let Some(own) = scene_mob(script, entity, frame) {
        mobs.push(own);
        return Ok(());
    }
    let frames: Vec<Transform> = std::iter::once(entity.id)
        .chain(spawner.locations.iter().copied())
        .map(|at| frame.then(&script.placement_of(at)))
        .collect();
    for (slice, _) in source.named(spawner)? {
        for at in &frames {
            slice_reach(source, &slice, at, depth, mobs)?;
        }
    }
    Ok(())
}

/// Adds to `mobs` the mobs of the slice at `path` placed in `frame`: one of its own row when it
/// is a creature slice, and the mobs of each of its spawners ([`spawner_reach`]) while `depth`
/// is above 0.
fn slice_reach(
    source: &mut impl ScriptSource,
    path: &str,
    frame: &Transform,
    depth: usize,
    mobs: &mut Vec<SceneMob>,
) -> Result<(), ToolError> {
    let Some(script) = source.script(path)? else {
        return Ok(());
    };
    if let Some(row) = script.creature_vitals() {
        mobs.push(SceneMob {
            vitals_id: row.to_owned(),
            level: ROW_LEVEL,
            position: position_of(frame),
            ..SceneMob::default()
        });
    }
    let Some(depth) = depth.checked_sub(1) else {
        return Ok(());
    };
    for entity in &script.entities {
        if let Some(spawner) = &entity.spawner {
            spawner_reach(source, &script, (entity, spawner), frame, depth, mobs)?;
        }
    }
    Ok(())
}

/// The spawners of `script` placed at `capital` that hold their spawns back as the level loads
/// ([`held_by_entity`], or a spawner of a random encounter scene outside a master), each with the
/// mobs it may spawn ([`spawner_reach`]), and the spawners in the objects it places
/// ([`held_by_objects`]); a spawner of no mob is left out.
fn held_of(
    source: &mut impl ScriptSource,
    script: &SliceScript,
    capital: &Transform,
) -> Result<Vec<HeldSpawner>, ToolError> {
    let mut held = Vec::new();
    for entity in &script.entities {
        let Some(spawner) = &entity.spawner else {
            continue;
        };
        let named = source.named(spawner)?;
        let held_back = held_by_entity(script, entity)
            || named
                .iter()
                .any(|(slice, _)| is_random_encounter_scene(slice));
        if !held_back {
            held.extend(held_by_objects(source, script, entity, capital)?);
            continue;
        }
        let mut mobs = Vec::new();
        spawner_reach(
            source,
            script,
            (entity, spawner),
            capital,
            REACH_DEPTH,
            &mut mobs,
        )?;
        if !mobs.is_empty() {
            held.push(HeldSpawner {
                capital: position_of(capital),
                name: entity.name.clone(),
                mobs,
                object: None,
            });
        }
    }
    Ok(held)
}

/// Whether the slice at `path` is an object that a player can destroy and whose mob comes out
/// then: a cocoon ([`COCOON_PREFIX`]) or a scorpion nest ([`SCORPION_NEST`]).
///
/// The egg of the elite hunt (`totem_scorpion_nest_sm_elitehunt_ordealscorpioegg`) is none: it is
/// part of its hunt.
fn is_holding_object(path: &str) -> bool {
    let path = path.to_lowercase();
    path.starts_with(COCOON_PREFIX) || path == SCORPION_NEST
}

/// The spawners in the objects ([`is_holding_object`]) that the spawner `entity` of `script`,
/// placed in `capital`, spawns ([`held_by_object`]).
///
/// An area spawner stands its object at its location, not at its own place. Observed (retail
/// captures): the nests of the groups at 7411.43 8108.36 and 7428.52 8049.91 stood at their
/// locations, 2.0 m and 3.7 m from there; every nest group has one location.
fn held_by_objects(
    source: &mut impl ScriptSource,
    script: &SliceScript,
    entity: &ScriptEntity,
    capital: &Transform,
) -> Result<Vec<HeldSpawner>, ToolError> {
    let mut held = Vec::new();
    let Some(spawner) = &entity.spawner else {
        return Ok(held);
    };
    let at = |id| capital.then(&script.placement_of(id));
    let own = at(entity.id);
    let frame = spawner
        .locations
        .first()
        .map_or(own, |location| at(*location));
    let respawn_s = respawn_of(entity, &HashMap::new()).map(|respawn| respawn.range_s[0]);
    for (slice, _) in source.named(spawner)? {
        if is_holding_object(&slice) {
            let places = ObjectPlaces {
                capital: position_of(capital),
                spawner: position_of(&own),
                object: frame,
            };
            held.extend(held_by_object(source, &slice, &places, respawn_s)?);
        }
    }
    Ok(held)
}

/// Where an object that holds a spawner belongs.
struct ObjectPlaces {
    /// Its capital's, or its scene's.
    capital: Position,
    /// The own place of the spawner that spawns it.
    spawner: Position,
    /// The place of the object itself.
    object: Transform,
}

/// The mobs of a nest at `places` whose scorpion is `scorpion`: first that scorpion, then what
/// else the level lists for the nest, the nest itself among them. The level lists both at the own
/// place of the nest's spawner, which may not be the nest's place.
fn mobs_of_nest(scorpion: SceneMob, places: &ObjectPlaces) -> Vec<SceneMob> {
    let nest_at = |position| SceneMob {
        vitals_id: NEST_ROW.to_owned(),
        position,
        ..SceneMob::default()
    };
    let object = position_of(&places.object);
    let mut mobs = vec![scorpion.clone(), nest_at(object)];
    if places.spawner != object {
        mobs.push(SceneMob {
            position: places.spawner,
            ..scorpion
        });
        mobs.push(nest_at(places.spawner));
    }
    mobs
}

/// The spawners of the object slice at `path`, placed at `places` by a spawner that spawns it
/// again after `respawn_s`, that something in the slice starts: those that wait for a trigger
/// ([`ScriptEntity::waits_for_trigger`]) or are off as it loads. Each with the mobs it may spawn
/// and their chance; a spawner of no mob is left out.
///
/// A nest's `ProximityTrigger` (a volume of 1 m) starts the spawner too, but the sims do not run
/// it. Observed (retail captures): two nests stayed whole with a player 0.41 m and 0.47 m from
/// their middle.
fn held_by_object(
    source: &mut impl ScriptSource,
    path: &str,
    places: &ObjectPlaces,
    respawn_s: Option<f32>,
) -> Result<Vec<HeldSpawner>, ToolError> {
    let Some(script) = source.script(path)? else {
        return Ok(Vec::new());
    };
    let mut held = Vec::new();
    for entity in script
        .entities
        .iter()
        .filter(|entity| entity.waits_for_trigger() || entity.inactive_at_load)
    {
        let Some(spawner) = &entity.spawner else {
            continue;
        };
        let named = source.named(spawner)?;
        let whole: u32 = named.iter().map(|(_, weight)| weight).sum();
        let at = places.object.then(&script.placement_of(entity.id));
        let scorpion = scene_mob(&script, entity, &places.object)
            .filter(|_| path.eq_ignore_ascii_case(SCORPION_NEST));
        let mut mobs = Vec::new();
        if let Some(scorpion) = scorpion {
            mobs = mobs_of_nest(scorpion, places);
        } else {
            for (slice, weight) in &named {
                let mut own = Vec::new();
                slice_reach(source, slice, &at, REACH_DEPTH, &mut own)?;
                let chance = percent_of(*weight, whole);
                mobs.extend(own.into_iter().map(|mob| SceneMob {
                    luck_percent: Some(chance),
                    ..mob
                }));
            }
        }
        if !mobs.is_empty() {
            held.push(HeldSpawner {
                capital: places.capital,
                name: entity.name.clone(),
                mobs,
                object: Some(HoldingObject {
                    slice: path.to_owned(),
                    position: position_of(&places.object),
                    turn: turn_of(&places.object),
                    content_turn: turn_of(&at),
                    respawn_s,
                }),
            });
        }
    }
    Ok(held)
}

/// The turn of `place` as a quaternion x, y, z, w; none for a place without a size.
fn turn_of(place: &Transform) -> [f32; 4] {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the parts of a unit quaternion"
    )]
    let turn = place
        .quaternion()
        .map_or(NO_TURN, |turn| turn.map(|part| part as f32));
    turn
}

/// The share of `weight` in `whole`, percent; all of it when nothing has a weight.
fn percent_of(weight: u32, whole: u32) -> f32 {
    if whole == 0 {
        return CERTAIN_PERCENT;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a share of 100, where an f32 is close enough"
    )]
    let percent = (f64::from(weight) * f64::from(CERTAIN_PERCENT) / f64::from(whole)) as f32;
    percent
}

/// Gives each choice's mob that takes the level or the category postfix of its area those: the area
/// of the spawn of `vitals` nearest to it.
fn take_area_values(
    encounters: &mut [RandomEncounter],
    (levels, postfixes): (&AreaLevels, &AreaPostfixes),
    vitals: &[VitalsSpawn],
) {
    let mobs = encounters
        .iter_mut()
        .flat_map(|encounter| &mut encounter.choices)
        .flat_map(|choice| &mut choice.mobs)
        .filter(|mob| mob.takes_area_level || mob.takes_area_postfix);
    for mob in mobs {
        let areas = areas_near(vitals, &mob.position);
        if let Some(level) = levels.level(areas).filter(|_| mob.takes_area_level) {
            mob.level = level;
        }
        let category = postfixes.category(areas, &mob.category_id);
        if let Some(category) = category.filter(|_| mob.takes_area_postfix) {
            mob.category_id = category;
        }
    }
}

/// Gives each mob of level 0 of a nest in `held` the level of its vitals row (`levels`, by
/// lower-case row): the spawner in the nest names no level. Observed (retail captures): the
/// scorpions out of nests are of level 1, their row's, among scorpions of levels 60 and 61.
fn take_row_levels<'a>(
    held: impl IntoIterator<Item = &'a mut HeldSpawner>,
    levels: &HashMap<String, u32>,
) {
    let mobs = held
        .into_iter()
        .filter(|spawner| {
            let object = spawner.object.as_ref();
            object.is_some_and(|object| object.slice.eq_ignore_ascii_case(SCORPION_NEST))
        })
        .flat_map(|spawner| &mut spawner.mobs)
        .filter(|mob| mob.level == ROW_LEVEL);
    for mob in mobs {
        if let Some(level) = levels.get(&mob.vitals_id.to_lowercase()) {
            mob.level = *level;
        }
    }
}

/// Writes the random encounter file of `layout` from the paks of `index`, its content bundle and
/// its open world file.
///
/// # Errors
///
/// Returns [`ToolError`] when the bundle, the world file, a capitals file, a slice or an alias
/// asset cannot be read, or the file cannot be written.
pub fn build_random_encounters(
    index: &PakIndex,
    layout: &ContentLayout,
) -> Result<RandomEncountersReport, ToolError> {
    let tables = ContentBundle::load(layout)?.tables;
    let (levels, postfixes) = (area_levels(&tables), area_postfixes(&tables));
    let row_levels = vitals_levels(&tables);
    drop(tables);
    let vitals = WorldFile::load(layout, OPEN_WORLD_LEVEL)?.vitals;
    let mut slices = PakSlices::new(index);
    let mut report = RandomEncountersReport::default();
    let mut encounters = Vec::new();
    for (path, capital) in script_placements(index, OPEN_WORLD_LEVEL, is_master_slice)? {
        report.capitals += 1;
        let Some(script) = read_script(&mut slices, &path, &mut report.missing_slices)? else {
            report.skipped += 1;
            continue;
        };
        let mut source = PakScripts {
            slices: &mut slices,
            missing: &mut report.missing_slices,
        };
        match master_of(&mut source, &script, &capital)? {
            Some(master) if !master.choices.is_empty() => {
                report.choices += master.choices.len();
                report.mobs += master
                    .choices
                    .iter()
                    .map(|choice| choice.mobs.len())
                    .sum::<usize>();
                encounters.push(master);
            }
            _ => report.skipped += 1,
        }
    }
    take_area_values(&mut encounters, (&levels, &postfixes), &vitals);
    let mut placed: BTreeMap<String, Vec<Transform>> = BTreeMap::new();
    // A capital can name its slice without the slices folder (`placed_script`), so that only a
    // path that is there is its slice.
    for (path, capital) in script_placements(index, OPEN_WORLD_LEVEL, |path| {
        index.has(path) && !is_master_slice(path)
    })? {
        placed.entry(path).or_default().push(capital);
    }
    let paths: Vec<String> = placed.keys().cloned().collect();
    let mut held = Vec::new();
    for chunk in paths.chunks(CAPITAL_SLICES_PER_READ) {
        for (path, read) in index.read_each(chunk, |path, bytes| {
            slice_root(path, bytes).map(|root| slice_script(&root))
        }) {
            let Ok(script) = read.map_err(DungeonScriptsBuildError::from)?? else {
                report.unread_capitals += 1;
                continue;
            };
            let mut source = PakScripts {
                slices: &mut slices,
                missing: &mut report.missing_slices,
            };
            for capital in placed.get(&path).into_iter().flatten() {
                report.scanned_capitals += 1;
                held.extend(held_of(&mut source, &script, capital)?);
            }
        }
    }
    let choices = encounters.iter_mut().flat_map(|master| &mut master.choices);
    take_row_levels(
        choices
            .flat_map(|choice| &mut choice.objects)
            .chain(&mut held),
        &row_levels,
    );
    report.held = held.len();
    report.held_mobs = held.iter().map(|spawner| spawner.mobs.len()).sum();
    let table = RandomEncounters {
        level: OPEN_WORLD_LEVEL.to_owned(),
        encounters,
        held,
    };
    report.encounters = table.encounters.len();
    report.path = layout.file(RANDOM_ENCOUNTERS);
    table.write(&report.path)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    use nw_world::collision::Geometry;
    use nw_world::level_script::{
        AssetRef, ScheduleConstraint, SpawnerKind, SpawnerRules, VitalsVariant,
    };
    use nw_world::time_of_day::TimeOfDay;

    const SOLDIER: &str = "Sand_Elemental_Soldier";
    const CATEGORY: &str = "Sand_Elemental_Soldier_16BS01";
    const LEVEL: u32 = 60;
    const SPAWNER_ID: u64 = 2;
    const WAYPOINT_ID: u64 = 3;
    const OFFSET: [f64; 3] = [9.25, 0.5, 0.0];
    const CAPITAL: [f64; 3] = [100.0, 200.0, 30.0];

    fn at(translation: [f64; 3]) -> Transform {
        Transform {
            translation,
            ..Transform::default()
        }
    }

    #[test]
    fn a_master_capital_is_known_by_its_slice_file_name() {
        assert!(is_master_slice(
            "coatgen/37f5fcb/worldevent_randomencounter_spawner_master_551533534.dynamicslice"
        ));
        assert!(
            !is_master_slice(
                "coatgen/ca2ac125/worldevent_randomencounter_spawner_15ec_all_2387349255.dynamicslice"
            ),
            "retail: no mob of its scenes in 9 visits"
        );
        assert!(!is_master_slice(
            "slices/worldevents/randomencounter/scenes/randomencounter_dryad01.dynamicslice"
        ));
    }

    #[test]
    fn a_scene_mob_is_each_spawner_with_a_vitals_row_placed_in_the_frame() {
        let script = SliceScript {
            entities: vec![
                ScriptEntity {
                    id: SPAWNER_ID,
                    local: at(OFFSET),
                    spawner: Some(Spawner::default()),
                    variant: Some(VitalsVariant {
                        vitals_id: SOLDIER.to_owned(),
                        category_id: CATEGORY.to_owned(),
                        level: LEVEL,
                        ..VitalsVariant::default()
                    }),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: WAYPOINT_ID,
                    parent: Some(SPAWNER_ID),
                    local: at(OFFSET),
                    ..ScriptEntity::default()
                },
            ],
        };

        let mobs = scene_mobs(&script, &SpawnerFacts::default(), &at(CAPITAL));

        assert_eq!(
            mobs,
            vec![SceneMob {
                vitals_id: SOLDIER.to_owned(),
                category_id: CATEGORY.to_owned(),
                level: LEVEL,
                position: [109.25, 200.5, 30.0],
                ..SceneMob::default()
            }]
        );
    }

    #[test]
    fn a_scene_mob_keeps_the_luck_and_the_time_of_day_of_its_spawner() {
        const LUCK_PERCENT: f32 = 65.0;
        const NIGHT: TimeOfDay = TimeOfDay {
            night: true,
            dawn: false,
            day: false,
            dusk: false,
            despawn_on_end: true,
        };
        let mut script = rabbit_scene();
        script.entities[0].luck_percent = Some(LUCK_PERCENT);
        script.entities[0].time_of_day = Some(NIGHT);

        let mobs = scene_mobs(&script, &SpawnerFacts::default(), &at(CAPITAL));

        assert_eq!(mobs[0].luck_percent, Some(LUCK_PERCENT));
        assert_eq!(mobs[0].time_of_day, Some(NIGHT));
    }

    /// The point spawners of the scene slices respawn after 360 s (build 25810808).
    #[test]
    fn a_scene_mob_has_the_respawn_times_of_its_spawner_and_what_the_zones_do_to_it() {
        const COOLDOWN_S: [f32; 2] = [360.0, 0.0];
        let mut script = rabbit_scene();
        script.entities[0].rules = Some(SpawnerRules {
            kind: SpawnerKind::Point,
            live_count: 0,
            respawn_s: COOLDOWN_S,
            spawn_on_enable: true,
            respawn_after_death: true,
            maintain_population: false,
        });
        let facts = SpawnerFacts {
            zone_uses: HashMap::from([(SPAWNER_ID, ZoneUse::Refresh)]),
            ..SpawnerFacts::default()
        };

        let mobs = scene_mobs(&script, &facts, &at(CAPITAL));

        let respawn = mobs[0].respawn.as_ref().expect("its times");
        assert_eq!(respawn.range_s, COOLDOWN_S);
        assert_eq!(respawn.zone_use, ZoneUse::Refresh);
    }

    const RABBIT: &str = "Jackrabbit_Named_00";
    const TREE: &str = "WB_TreeSoftwoodMedium";
    const SCENE: &str =
        "slices/worldevents/zone/randomencounter/scenes/randomencounter_luckyrabbit.dynamicslice";
    const BOSS_ENCOUNTER: &str = "slices/worldboss/worldevent_enc_worldboss.dynamicslice";
    const PROP: &str = "slices/worldboss/terrainsnap_palma.dynamicslice";
    const ROOT_ID: u64 = 1;
    const LOCATION_ID: u64 = 4;
    const AMBIENT_ID: u64 = 5;
    const LOCATION: [f64; 3] = [-2.94, 0.07, -0.29];
    const PROP_OFFSET: [f64; 3] = [-28.5, -14.25, 4.0];

    /// Slice scripts by path; a spawner names its slice by path.
    struct Scripts(HashMap<String, SliceScript>);

    impl ScriptSource for Scripts {
        fn script(&mut self, path: &str) -> Result<Option<Arc<SliceScript>>, ToolError> {
            Ok(self.0.get(path).cloned().map(Arc::new))
        }

        fn named(&mut self, spawner: &Spawner) -> Result<Vec<(String, u32)>, ToolError> {
            Ok(spawner
                .slice
                .iter()
                .map(|slice| (slice.path.clone(), WHOLE_WEIGHT))
                .collect())
        }

        fn spawner_facts(&mut self, _path: &str) -> Result<SpawnerFacts, ToolError> {
            Ok(SpawnerFacts::default())
        }
    }

    fn spawner(id: u64, slice: &str) -> ScriptEntity {
        ScriptEntity {
            id,
            parent: Some(ROOT_ID),
            spawner: Some(Spawner {
                slice: Some(AssetRef {
                    path: slice.to_owned(),
                    ..AssetRef::default()
                }),
                ..Spawner::default()
            }),
            ..ScriptEntity::default()
        }
    }

    fn root() -> ScriptEntity {
        ScriptEntity {
            id: ROOT_ID,
            ..ScriptEntity::default()
        }
    }

    fn rabbit_scene() -> SliceScript {
        SliceScript {
            entities: vec![ScriptEntity {
                id: SPAWNER_ID,
                spawner: Some(Spawner::default()),
                variant: Some(VitalsVariant {
                    vitals_id: RABBIT.to_owned(),
                    category_id: RABBIT.to_owned(),
                    level: LEVEL,
                    ..VitalsVariant::default()
                }),
                ..ScriptEntity::default()
            }],
        }
    }

    fn scripts() -> Scripts {
        let prop = SliceScript {
            entities: vec![ScriptEntity {
                id: ROOT_ID,
                creature_vitals: Some(TREE.to_owned()),
                ..ScriptEntity::default()
            }],
        };
        let boss_encounter = SliceScript {
            entities: vec![root(), {
                let mut palm = spawner(SPAWNER_ID, PROP);
                palm.local = at(PROP_OFFSET);
                palm
            }],
        };
        Scripts(HashMap::from([
            (SCENE.to_owned(), rabbit_scene()),
            (BOSS_ENCOUNTER.to_owned(), boss_encounter),
            (PROP.to_owned(), prop),
        ]))
    }

    #[test]
    fn a_spawner_is_held_when_it_or_an_entity_above_it_is_inactive_at_load_or_scheduled() {
        let lone = spawner(SPAWNER_ID, PROP);
        let mut off = root();
        off.inactive_at_load = true;
        let mut own = lone.clone();
        own.inactive_at_load = true;
        let schedule = |invert| ScheduleConstraint {
            schedule: "LotusScarab".to_owned(),
            invert,
        };
        let mut scheduled = root();
        scheduled.schedule = Some(schedule(false));
        let mut inverted = root();
        inverted.schedule = Some(schedule(true));
        let held = |owner: ScriptEntity, entity: &ScriptEntity| {
            held_by_entity(
                &SliceScript {
                    entities: vec![owner, entity.clone()],
                },
                entity,
            )
        };

        assert!(!held(root(), &lone));
        assert!(held(off, &lone));
        assert!(held(root(), &own));
        assert!(held(scheduled, &lone));
        assert!(
            !held(inverted, &lone),
            "an inverted schedule spawns while it is closed"
        );
    }

    #[test]
    fn a_random_encounter_scene_is_known_by_its_folder() {
        assert!(is_random_encounter_scene(
            "slices/worldevents/zone/randomencounter/scenes/generic/randomencounter_luckyrabbit_generic.dynamicslice"
        ));
        assert!(!is_random_encounter_scene(
            "slices/worldevents/zone/randomencounter/spawngroups/worldevent_spawngroup_scorpion_nest_sm.dynamicslice"
        ));
    }

    #[test]
    fn a_held_spawner_stands_for_the_mobs_of_its_scene_at_its_place_and_locations_and_of_nested_props()
     {
        let mut lucky = spawner(SPAWNER_ID, SCENE);
        lucky.name = "WorldEvent_RandomEncounter_LuckyRabbit_Spawner".to_owned();
        if let Some(area) = &mut lucky.spawner {
            area.locations = vec![LOCATION_ID];
        }
        let mut boss = spawner(WAYPOINT_ID, BOSS_ENCOUNTER);
        boss.schedule = Some(ScheduleConstraint {
            schedule: "LotusScarab".to_owned(),
            invert: false,
        });
        let ambient = spawner(AMBIENT_ID, PROP);
        let location = ScriptEntity {
            id: LOCATION_ID,
            parent: Some(ROOT_ID),
            local: at(LOCATION),
            ..ScriptEntity::default()
        };
        let capital_script = SliceScript {
            entities: vec![root(), lucky, boss, ambient, location],
        };

        let held = held_of(&mut scripts(), &capital_script, &at(CAPITAL)).expect("walk");

        let rows: Vec<(&str, &str, [f32; 3])> = held
            .iter()
            .flat_map(|spawner| {
                spawner
                    .mobs
                    .iter()
                    .map(|mob| (spawner.name.as_str(), mob.vitals_id.as_str(), mob.position))
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                (
                    "WorldEvent_RandomEncounter_LuckyRabbit_Spawner",
                    RABBIT,
                    [100.0, 200.0, 30.0]
                ),
                (
                    "WorldEvent_RandomEncounter_LuckyRabbit_Spawner",
                    RABBIT,
                    [97.06, 200.07, 29.71]
                ),
                ("", TREE, [71.5, 185.75, 34.0]),
            ]
        );
        assert_eq!(held[1].mobs[0].level, ROW_LEVEL);
        assert!(
            held.iter()
                .all(|spawner| spawner.capital == [100.0, 200.0, 30.0])
        );
    }

    /// The content of a cocoon waits until a player destroys it: the spawner `Spawn` of
    /// `spidergimmick_cocoon_damageable_small` only spawns on its trigger (build 25810808).
    #[test]
    fn a_cocoon_holds_the_mob_of_its_triggered_spawner_and_names_itself() {
        const RAT: &str =
            "slices/dunwood/gimmicks/spider_cocoon/spidergimmick_cocoon_rat_wander.dynamicslice";
        const COCOON_RESPAWN_S: f32 = 60.0;
        let cocoon = format!("{COCOON_PREFIX}_small.dynamicslice");
        let mut waiting = spawner(SPAWNER_ID, RAT);
        waiting.name = "Spawn".to_owned();
        if let Some(rules) = &mut waiting.spawner {
            rules.on_trigger = true;
        }
        let mut standing = spawner(WAYPOINT_ID, RAT);
        if let Some(rules) = &mut standing.spawner {
            rules.on_initialize = true;
        }
        let mut scripts = Scripts(HashMap::from([
            (RAT.to_owned(), rabbit_scene()),
            (
                cocoon.clone(),
                SliceScript {
                    entities: vec![root(), waiting, standing],
                },
            ),
        ]));
        let mut place = spawner(AMBIENT_ID, &cocoon);
        place.local = at(LOCATION);
        place.rules = Some(nw_world::level_script::SpawnerRules {
            kind: nw_world::level_script::SpawnerKind::Point,
            live_count: 0,
            respawn_s: [COCOON_RESPAWN_S, COCOON_RESPAWN_S],
            spawn_on_enable: true,
            respawn_after_death: true,
            maintain_population: false,
        });
        let capital_script = SliceScript {
            entities: vec![root(), place],
        };

        let held = held_of(&mut scripts, &capital_script, &at(CAPITAL)).expect("walk");

        let [held] = held.as_slice() else {
            panic!("one held spawner: {held:?}");
        };
        assert_eq!(held.name, "Spawn");
        let object = held.object.as_ref().expect("the cocoon");
        assert_eq!(object.slice, cocoon);
        assert_eq!([object.turn, object.content_turn], [NO_TURN; 2]);
        assert_eq!(object.respawn_s, Some(COCOON_RESPAWN_S));
        let [mob] = held.mobs.as_slice() else {
            panic!("one mob: {held:?}");
        };
        assert_eq!(mob.position, object.position);
        assert_eq!(mob.luck_percent, Some(CERTAIN_PERCENT));
    }

    const SCORPION: &str = "Desert_Scorpion_Small";
    const SCORPION_CATEGORY: &str = "Desert_Small_Scorpion_16BS12";
    /// The scorpion's own slice.
    const SCORPION_SLICE: &str = "slices/test/desert_scorpion_small.dynamicslice";
    /// `m_minRespawnRange` and `m_maxRespawnRange` of `worldevent_spawngroup_scorpion_nest_sm`.
    const NEST_RESPAWN_S: f32 = 360.0;

    fn area_rules(respawn_s: f32) -> SpawnerRules {
        SpawnerRules {
            kind: SpawnerKind::Area,
            live_count: 1,
            respawn_s: [respawn_s; 2],
            spawn_on_enable: true,
            respawn_after_death: false,
            maintain_population: true,
        }
    }

    /// `totem_scorpion_nest_sm`: its `AI_Spawner` is off as it loads, and its death event
    /// activates it, so nothing says that it waits for a trigger.
    fn nest_script() -> SliceScript {
        let mut inside = spawner(SPAWNER_ID, SCORPION_SLICE);
        inside.name = "AI_Spawner".to_owned();
        inside.inactive_at_load = true;
        inside.rules = Some(area_rules(5.0));
        inside.variant = Some(VitalsVariant {
            vitals_id: SCORPION.to_owned(),
            category_id: SCORPION_CATEGORY.to_owned(),
            ..VitalsVariant::default()
        });
        SliceScript {
            entities: vec![root(), inside],
        }
    }

    fn rows_at(mobs: &[SceneMob]) -> Vec<(&str, [f32; 3])> {
        mobs.iter()
            .map(|mob| (mob.vitals_id.as_str(), mob.position))
            .collect()
    }

    /// Retail: the nest of the group at 7411.43 8108.36 stood at its location, 2.0 m from there; the
    /// level lists the nest and its scorpion at the group's own place.
    #[test]
    fn a_nest_stands_at_its_groups_location_and_holds_its_scorpion() {
        let mut scripts = Scripts(HashMap::from([(SCORPION_NEST.to_owned(), nest_script())]));
        let mut group = spawner(AMBIENT_ID, SCORPION_NEST);
        group.rules = Some(area_rules(NEST_RESPAWN_S));
        if let Some(area) = &mut group.spawner {
            area.locations = vec![LOCATION_ID];
        }
        let location = ScriptEntity {
            id: LOCATION_ID,
            parent: Some(ROOT_ID),
            local: at(LOCATION),
            ..ScriptEntity::default()
        };
        let capital_script = SliceScript {
            entities: vec![root(), group, location],
        };

        let mut held = held_of(&mut scripts, &capital_script, &at(CAPITAL)).expect("walk");
        take_row_levels(&mut held, &HashMap::from([(SCORPION.to_lowercase(), 1)]));

        let [held] = held.as_slice() else {
            panic!("one held spawner: {held:?}");
        };
        const NEST_AT: [f32; 3] = [97.06, 200.07, 29.71];
        const GROUP_AT: [f32; 3] = [100.0, 200.0, 30.0];
        let object = held.object.as_ref().expect("the nest");
        assert_eq!(object.position, NEST_AT);
        assert_eq!(object.respawn_s, Some(NEST_RESPAWN_S));
        assert_eq!(
            rows_at(&held.mobs),
            [
                (SCORPION, NEST_AT),
                (NEST_ROW, NEST_AT),
                (SCORPION, GROUP_AT),
                (NEST_ROW, GROUP_AT),
            ]
        );
        assert_eq!(held.mobs[0].level, 1, "the level of its row");
        assert_eq!(held.mobs[0].category_id, SCORPION_CATEGORY);
        assert_eq!(held.mobs[0].luck_percent, None);
    }

    /// `randomencounter_scorplings_16bs_generic`: a scorpion spawner and a prefab spawner of a nest,
    /// which has a cooldown of 15 s but no `m_respawnAfterDeath`.
    #[test]
    fn a_nest_of_a_scene_belongs_to_its_choice_and_does_not_come_again() {
        const SCORPLINGS: &str =
            "slices/worldevents/zone/randomencounter/scenes/scorplings.dynamicslice";
        const NEST_COOLDOWN_S: f32 = 15.0;
        let mut nest = spawner(AMBIENT_ID, SCORPION_NEST);
        nest.rules = Some(SpawnerRules {
            kind: SpawnerKind::Point,
            live_count: 0,
            respawn_s: [NEST_COOLDOWN_S; 2],
            spawn_on_enable: true,
            respawn_after_death: false,
            maintain_population: false,
        });
        let mut scene = rabbit_scene();
        scene.entities.extend([root(), nest]);
        let mut scripts = Scripts(HashMap::from([
            (SCORPION_NEST.to_owned(), nest_script()),
            (SCORPLINGS.to_owned(), scene),
        ]));
        let mut area = spawner(SPAWNER_ID, SCORPLINGS);
        area.rules = Some(area_rules(120.0));
        if let Some(rules) = &mut area.spawner {
            rules.locations = vec![LOCATION_ID];
        }
        let location = ScriptEntity {
            id: LOCATION_ID,
            parent: Some(ROOT_ID),
            local: at(LOCATION),
            ..ScriptEntity::default()
        };
        let master_script = SliceScript {
            entities: vec![root(), area, location],
        };

        let master = master_of(&mut scripts, &master_script, &at(CAPITAL))
            .expect("walk")
            .expect("a master");

        const SCENE_AT: [f32; 3] = [97.06, 200.07, 29.71];
        let [choice] = master.choices.as_slice() else {
            panic!("one choice: {master:?}");
        };
        assert_eq!(rows_at(&choice.mobs), [(RABBIT, SCENE_AT)]);
        let [held] = choice.objects.as_slice() else {
            panic!("one nest: {choice:?}");
        };
        let object = held.object.as_ref().expect("the nest");
        assert_eq!(object.position, SCENE_AT);
        assert_eq!(object.respawn_s, None);
        const OWN_PLACE: [f32; 3] = [100.0, 200.0, 30.0];
        assert_eq!(
            rows_at(&master.listed),
            [
                (RABBIT, OWN_PLACE),
                (SCORPION, OWN_PLACE),
                (NEST_ROW, OWN_PLACE),
            ],
            "what the level lists on the master's own place"
        );
    }

    #[test]
    fn a_cage_and_the_egg_of_the_hunt_hold_no_spawner_here() {
        assert!(is_holding_object(SCORPION_NEST));
        for path in [
            "slices/pois/brimstone/totem_scorpion_nest_sm_elitehunt_ordealscorpioegg.dynamicslice",
            "slices/dungeon/firstlight/dungeon_firstlight_01_nest_chameleon.dynamicslice",
        ] {
            assert!(!is_holding_object(path), "{path}");
        }
    }

    /// Sulfur pool 01: the box of `encounter_trigger_volume` is 2 m, scaled 1.5, on the scene's
    /// place, and its `TriggerEvent` activates the spawner. Sulfur pool 03 has its spawners on.
    #[test]
    fn a_scene_mob_waits_for_its_volume_only_when_it_is_off_as_the_scene_comes() {
        const HALF_M: f32 = 1.0;
        const SCALE: f64 = 1.5;
        let mut scene = rabbit_scene();
        scene.entities[0].inactive_at_load = true;
        scene.entities.push(ScriptEntity {
            id: WAYPOINT_ID,
            local: Transform {
                basis: [[SCALE, 0.0, 0.0], [0.0, SCALE, 0.0], [0.0, 0.0, SCALE]],
                translation: [0.0; 3],
            },
            shape: Some(Geometry::Box {
                half_extents: [HALF_M; 3],
            }),
            ..ScriptEntity::default()
        });
        let facts = SpawnerFacts {
            volumes: HashMap::from([(SPAWNER_ID, WAYPOINT_ID)]),
            ..SpawnerFacts::default()
        };

        let waits = scene_mobs(&scene, &facts, &at(CAPITAL));
        let volume = waits[0].waits_for.as_ref().expect("its volume");
        assert_eq!(volume.place_m(), [100.0, 200.0, 30.0]);
        assert!(volume.contains([101.4, 200.0, 30.0]));
        assert!(!volume.contains([101.6, 200.0, 30.0]));

        scene.entities[0].inactive_at_load = false;
        assert_eq!(scene_mobs(&scene, &facts, &at(CAPITAL))[0].waits_for, None);
        scene.entities[0].inactive_at_load = true;
        assert_eq!(
            scene_mobs(&scene, &SpawnerFacts::default(), &at(CAPITAL))[0].waits_for,
            None,
            "no volume starts it"
        );
    }

    #[test]
    fn a_share_of_a_whole_is_its_percent() {
        assert_eq!(percent_of(50, 100).to_bits(), 50.0_f32.to_bits());
        assert_eq!(percent_of(1, 4).to_bits(), 25.0_f32.to_bits());
        assert_eq!(percent_of(0, 0).to_bits(), CERTAIN_PERCENT.to_bits());
    }

    /// A master's choices stand at its locations; the level lists the same scenes' mobs at its
    /// spawner's own place, and the file keeps those places too.
    #[test]
    fn a_master_lists_its_scenes_at_each_location_and_at_its_spawners_own_place() {
        const LIVE_COUNT: u32 = 1;
        let mut area = spawner(SPAWNER_ID, SCENE);
        area.rules = Some(nw_world::level_script::SpawnerRules {
            kind: nw_world::level_script::SpawnerKind::Area,
            live_count: LIVE_COUNT,
            respawn_s: [120.0, 120.0],
            spawn_on_enable: true,
            respawn_after_death: true,
            maintain_population: false,
        });
        if let Some(rules) = &mut area.spawner {
            rules.locations = vec![LOCATION_ID];
        }
        let location = ScriptEntity {
            id: LOCATION_ID,
            parent: Some(ROOT_ID),
            local: at(LOCATION),
            ..ScriptEntity::default()
        };
        let master_script = SliceScript {
            entities: vec![root(), area, location],
        };

        let master = master_of(&mut scripts(), &master_script, &at(CAPITAL))
            .expect("walk")
            .expect("a master");

        assert_eq!(master.live_count, LIVE_COUNT);
        let choices: Vec<(usize, [f32; 3])> = master
            .choices
            .iter()
            .flat_map(|choice| {
                choice
                    .mobs
                    .iter()
                    .map(|mob| (choice.location, mob.position))
            })
            .collect();
        assert_eq!(choices, vec![(0, [97.06, 200.07, 29.71])]);
        let listed: Vec<(&str, [f32; 3])> = master
            .listed
            .iter()
            .map(|mob| (mob.vitals_id.as_str(), mob.position))
            .collect();
        assert_eq!(listed, vec![(RABBIT, [100.0, 200.0, 30.0])]);
    }

    #[test]
    fn a_choices_mob_with_a_switch_takes_the_level_and_postfix_of_the_nearest_spawns_area() {
        const AREA: u16 = 9178;
        const COYOTE: &str = "Desert_Coyote";
        const COYOTE_OF_AREA: &str = "Desert_Coyote_16BS08";
        let mob = |takes_area_level, takes_area_postfix| SceneMob {
            category_id: COYOTE.to_owned(),
            level: LEVEL,
            takes_area_level,
            takes_area_postfix,
            position: CAPITAL.map(|value| value as f32),
            ..SceneMob::default()
        };
        let mut encounters = [RandomEncounter {
            choices: vec![EncounterChoice {
                mobs: vec![mob(true, false), mob(false, true)],
                ..EncounterChoice::default()
            }],
            ..RandomEncounter::default()
        }];
        let vitals = [VitalsSpawn {
            territory_ids: vec![AREA],
            ..VitalsSpawn::default()
        }];

        take_area_values(
            &mut encounters,
            (
                &AreaLevels::of([(AREA.into(), Some(63))]),
                &AreaPostfixes::of([(AREA.into(), Some("_16BS08"))], [COYOTE_OF_AREA]),
            ),
            &vitals,
        );

        let taken: Vec<(u32, &str)> = encounters[0].choices[0]
            .mobs
            .iter()
            .map(|mob| (mob.level, mob.category_id.as_str()))
            .collect();
        assert_eq!(taken, [(63, COYOTE), (LEVEL, COYOTE_OF_AREA)]);
    }
}
