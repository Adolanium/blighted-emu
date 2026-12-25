// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool random-encounters`: the random encounter file ([`nw_world::random_encounters`])
//! from the game paks: each open world capital of a master slice ([`is_master_slice`]), with each scene its
//! area spawner may spawn (through its alias of category slices, whose spawners name scene
//! slices) at each of its locations, and the world place and vitals row of each mob of the
//! scene there.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use nw_content::ContentBundle;
use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, RANDOM_ENCOUNTERS};
use nw_world::area_levels::{AreaLevels, AreaPostfixes, areas_near};
use nw_world::level_script::{ScriptEntity, SliceScript, Spawner, Transform, slice_script};
use nw_world::random_encounters::{
    EncounterChoice, HeldSpawner, HoldingObject, RandomEncounter, RandomEncounters, SceneMob,
    is_master_slice,
};
use nw_world::records::{VitalsSpawn, WorldFile};
use nw_world::refresh_zones::{ZoneUse, zone_uses};
use nw_world::spawner_mobs::respawn_of;

use crate::collision::PakIndex;
use crate::dungeon_scripts::{
    DungeonScriptsBuildError, PakSlices, SliceSource, position_of, read_alias, read_script,
    script_placements, slice_root,
};
use crate::error::ToolError;
use crate::seasonal_spawns::area_spawner;
use crate::world::{area_levels, area_postfixes};

/// The most slices from a master's spawner to a scene's: the master names a category, whose
/// spawner names a scene (Observed: `randomencounter_category_16bs_sandelemental`), with one
/// more for a scene nested once more.
const SCENE_DEPTH: usize = 3;

/// The level of the mob of a creature slice spawned with its own row: the level of its row's
/// spawns ([`SceneMob::level`]).
const CREATURE_ROW_LEVEL: u32 = 0;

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

/// The mobs of `script` (a scene slice) placed in `frame`: each spawner entity with a vitals row,
/// with its respawn times. The refresh zones use its spawners as `uses` says ([`zone_uses`]).
pub fn scene_mobs(
    script: &SliceScript,
    uses: &HashMap<u64, ZoneUse>,
    frame: &Transform,
) -> Vec<SceneMob> {
    script
        .entities
        .iter()
        .filter_map(|entity| {
            Some(SceneMob {
                respawn: respawn_of(entity, uses),
                ..scene_mob(script, entity, frame)?
            })
        })
        .collect()
}

/// The mob of `entity` of `script` placed in `frame`: its vitals row at its place, when it is a
/// spawner with one.
fn scene_mob(script: &SliceScript, entity: &ScriptEntity, frame: &Transform) -> Option<SceneMob> {
    entity.spawner.as_ref()?;
    let variant = entity.variant.as_ref()?;
    Some(SceneMob {
        vitals_id: variant.vitals_id.clone(),
        category_id: variant.category_id.clone(),
        level: variant.level,
        takes_area_level: variant.takes_area_level,
        takes_area_postfix: variant.takes_area_postfix,
        position: position_of(&frame.then(&script.placement_of(entity.id))),
        luck_percent: entity.luck_percent,
        time_of_day: entity.time_of_day,
        respawn: None,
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

/// A scene found under a master's spawner: its path, weight and mobs.
type Scene = (String, u32, Vec<SceneMob>);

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
    let mobs = scene_mobs(&script, &source.zone_uses(path)?, frame);
    if !mobs.is_empty() {
        return Ok(vec![(path.to_owned(), percent, mobs)]);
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
            for (scene, percent, mobs) in scenes_of(source, slice, &frame, *weight, SCENE_DEPTH)? {
                match location {
                    Some(location) => choices.push(EncounterChoice {
                        scene,
                        location,
                        percent,
                        mobs,
                    }),
                    None => listed.extend(mobs),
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

    /// What the refresh zones do to the spawners of the slice at `path` ([`zone_uses`]).
    fn zone_uses(&mut self, path: &str) -> Result<HashMap<u64, ZoneUse>, ToolError>;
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

    fn zone_uses(&mut self, path: &str) -> Result<HashMap<u64, ZoneUse>, ToolError> {
        let root = self.slices.root(path)?;
        Ok(root.map(|root| zone_uses(&root)).unwrap_or_default())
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
            level: CREATURE_ROW_LEVEL,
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
/// mobs it may spawn ([`spawner_reach`]), and the spawners of the cocoons it places
/// ([`held_by_cocoon`]); a spawner of no mob is left out.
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
            let frame = capital.then(&script.placement_of(entity.id));
            let respawn_s = entity.rules.map_or(0.0, |rules| rules.respawn_s[0]);
            for (slice, _) in named.iter().filter(|(slice, _)| is_cocoon(slice)) {
                held.extend(held_by_cocoon(source, slice, (&frame, respawn_s), capital)?);
            }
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

/// Whether the slice at `path` is a cocoon that a player can destroy ([`COCOON_PREFIX`]).
fn is_cocoon(path: &str) -> bool {
    path.to_lowercase().starts_with(COCOON_PREFIX)
}

/// The spawners of the cocoon slice at `path`, placed in `frame` by a spawner of `capital` that
/// spawns it again after `respawn_s`, that wait for a trigger ([`ScriptEntity::waits_for_trigger`]), each with the mobs it may spawn and their
/// chance; a spawner of no mob is left out.
fn held_by_cocoon(
    source: &mut impl ScriptSource,
    path: &str,
    (frame, respawn_s): (&Transform, f32),
    capital: &Transform,
) -> Result<Vec<HeldSpawner>, ToolError> {
    let Some(script) = source.script(path)? else {
        return Ok(Vec::new());
    };
    let mut held = Vec::new();
    for entity in script
        .entities
        .iter()
        .filter(|entity| entity.waits_for_trigger())
    {
        let Some(spawner) = &entity.spawner else {
            continue;
        };
        let named = source.named(spawner)?;
        let whole: u32 = named.iter().map(|(_, weight)| weight).sum();
        let at = frame.then(&script.placement_of(entity.id));
        let mut mobs = Vec::new();
        for (slice, weight) in &named {
            let mut own = Vec::new();
            slice_reach(source, slice, &at, REACH_DEPTH, &mut own)?;
            let chance = percent_of(*weight, whole);
            mobs.extend(own.into_iter().map(|mob| SceneMob {
                luck_percent: Some(chance),
                ..mob
            }));
        }
        if !mobs.is_empty() {
            held.push(HeldSpawner {
                capital: position_of(capital),
                name: entity.name.clone(),
                mobs,
                object: Some(HoldingObject {
                    slice: path.to_owned(),
                    position: position_of(frame),
                    turn: turn_of(frame),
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
        assert!(is_master_slice(
            "coatgen/ca2ac125/worldevent_randomencounter_spawner_15ec_all_2387349255.dynamicslice"
        ));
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

        let mobs = scene_mobs(&script, &HashMap::new(), &at(CAPITAL));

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

        let mobs = scene_mobs(&script, &HashMap::new(), &at(CAPITAL));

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
        let uses = HashMap::from([(SPAWNER_ID, ZoneUse::Refresh)]);

        let mobs = scene_mobs(&script, &uses, &at(CAPITAL));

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

        fn zone_uses(&mut self, _path: &str) -> Result<HashMap<u64, ZoneUse>, ToolError> {
            Ok(HashMap::new())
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
        assert_eq!(held[1].mobs[0].level, CREATURE_ROW_LEVEL);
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
        assert_eq!(object.respawn_s.to_bits(), COCOON_RESPAWN_S.to_bits());
        let [mob] = held.mobs.as_slice() else {
            panic!("one mob: {held:?}");
        };
        assert_eq!(mob.position, object.position);
        assert_eq!(mob.luck_percent, Some(CERTAIN_PERCENT));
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
        /// `m_liveCount` of the master of Ebonscale Reach.
        const LIVE_COUNT: u32 = 5;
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
