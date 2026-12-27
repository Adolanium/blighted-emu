// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool effect-areas`: the effect areas file ([`nw_world::effect_areas`], findings
//! `2026-11-13-catacomb-erosion.md` section C10) from the game paks and the content bundle.
//!
//! For each level read, every slice that its capitals and chunk lists place (the collision
//! build's placements) is read entity by entity, and each `PersistentAreaStatusEffect` component
//! keeps the effects of its two lists under one rule for all kinds of area ([`KeepRule`]):
//!
//! - the effect has a row in the status effect tables;
//! - the collision filter of its detection volume meets a player (5,840 of the build's 6,530
//!   areas have `OnlyPlayerTarget`; those of `AICast` or `Structure` never touch one);
//! - its entity and its detection entity are on ([`SliceScript::is_on_at_load`]); for a slice that
//!   something casts or spawns, from and until its own events turn them on and off ([`area_plays`]);
//!   one of a level script's slice or of a gate's slice may also wait for the script, for the
//!   gate's state or for a named trigger of the gate ([`AreaPlay::WAITS`]);
//! - no rule of the server's own gives the effect ([`OWN_RULES`]), and for a spell not the row of
//!   the spell itself, which gives it to those it hits.
//!
//! What stays out is counted with its reason ([`LeftOut`]). An area keeps its rules, whom it
//! takes, and the volume of its detection entity ([`shape_of_area`]) in the world. For each
//! `SpellData` row with a `SpellPrefabPath`, the areas of its slice are kept in the slice's own
//! space (the Fulgoris gas and spew pools), with their way when a timeline moves them. An area
//! whose detection entity has no readable shape, or is not in the slice, is counted, not kept.
//!
//! The encounter stages of the placed slices ([`stage_spawns`]): each slice of a stage's spawn
//! timeline is read too, placed at each of its spawn locations (the stage's own entity when it
//! names none, Inferred), and its areas are kept by level and stage name (the corruption areas
//! of the dunwood fort's `Setup` stage, [`nw_world::effect_areas::StageAreas`]).
//!
//! The spawners of the placed slices that spawn as the level starts ([`SliceSpawns::walk_where`])
//! place their slices too, with the scale of the spawner. An encounter's slice and what a level
//! script's slice spawns are left to those who bring them. The areas of a level script's own slice
//! are kept apart ([`nw_world::effect_areas::EffectAreas::scripts`]): the script runs in one game
//! mode, and another level can have the same land.
//!
//! The encounter slices of the dungeon scripts file ([`nw_world::dungeon_scripts`], built
//! before this one) and of the catacomb tiles file ([`nw_world::catacomb_tiles`]), the slices of
//! their targets, the gameplay tiles and the gates of the dungeon gates file
//! ([`nw_content::dungeon_gates`]) and the slices that bring the mobs of an invasion's waves
//! ([`InvasionForts::spawner_slices`]) are read too: their areas are kept in the slice's own
//! space ([`nw_world::effect_areas::EffectAreas::slices`]: the darkness hazards a breach's setup
//! stage spawns, the Myrkgard portal's own hazard, the pits of the catacomb tiles, the ice vents of
//! the Great Cleave).
//!
//! The slices of the mob prefab table ([`nw_content::mob_prefabs`]) are read for the areas that
//! creatures carry ([`nw_world::effect_areas::EffectAreas::creatures`]): those their slice turns on
//! by itself, by the same rule. What a tree or a move turns on is not among them.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::dungeon_gates::{DungeonGates, DungeonGatesError};
use nw_content::invasion_forts::{InvasionForts, InvasionFortsError};
use nw_content::layout::{ContentLayout, EFFECT_AREAS};
use nw_content::mob_prefabs::{MobPrefabs, MobPrefabsError};
use nw_content::status_effects::StatusEffectRules;
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, AssetCatalogError, AssetKey, paths_of};
use nw_formats::objectstream::Element;
use nw_formats::pak::PakError;
use nw_world::catacomb_tiles::{CatacombTiles, CatacombTilesError};
use nw_world::collision::{Affine, compose, place_of};
use nw_world::dungeon_scripts::{DungeonScripts, DungeonScriptsError};
use nw_world::effect_areas::{
    AreaPlay, AreaTurn, CreatureSlice, EffectArea, EffectAreas, EffectAreasError, ScriptArea,
    SliceArea, StageAreas, TriggerTurn, slice_areas,
};
use nw_world::level_script::{
    ENCOUNTER_STAGE_TYPE, LevelScriptError, SliceScript, Transform, slice_script,
};

use crate::collision::{
    COLLISION_FILTERS_ENTRY, CollisionError, CollisionFilters, PLAYER_FILTER, PakIndex,
    level_slice_places,
};
use crate::dungeon_scripts::{affine_of, shape_of_area};
use crate::error::ToolError;
use crate::slice_spawns::SliceSpawns;
use crate::spell_slices::prefab_slice;
use crate::spell_volumes::{TimelineAssets, area_plays, area_turns, rigid_of, timeline_paths};
use crate::world::{WorldBuildError, stream_of};

/// the effects that the server gives by a rule of its own, so that an area must not give them too:
/// the camp's rest, and the armor in a gravity well (a passive ability's)
const OWN_RULES: [&str; 2] = [
    "CampRegenL0",
    "Status_Upgrade_Greataxe_GravityWell_ArmorInWell",
];
/// parts the effects of a spell row
const EFFECT_SEPARATOR: char = ',';
/// What made the file.
const SOURCE: &str = "content-tool effect-areas (game paks and content bundle)";
/// The slices [`read_slices`] parses at one time: `read_each` keeps every parsed slice of its
/// call until it returns, and all the open world's slices at once took more than 28 GB.
const SLICES_PER_READ: usize = 2048;

/// A failed build.
#[derive(Debug, thiserror::Error)]
pub enum EffectAreasBuildError {
    /// The asset catalog does not read.
    #[error("asset catalog: {0}")]
    Catalog(#[from] AssetCatalogError),
    /// The paks have no asset catalog.
    #[error("the paks have no {ASSET_CATALOG_ENTRY}")]
    NoCatalog,
    /// A pak entry cannot be read.
    #[error("{path}: {source}")]
    Pak {
        /// The entry.
        path: String,
        /// Why.
        source: PakError,
    },
    /// A level's placements cannot be read.
    #[error(transparent)]
    Placements(#[from] CollisionError),
    /// A slice does not parse.
    #[error(transparent)]
    Slice(#[from] WorldBuildError),
    /// A slice's entities do not read.
    #[error(transparent)]
    Script(#[from] LevelScriptError),
    /// An area does not read, or the file cannot be written or read back.
    #[error(transparent)]
    File(#[from] EffectAreasError),
    /// The dungeon scripts file does not read.
    #[error(transparent)]
    Scripts(#[from] DungeonScriptsError),
    /// the catacomb tiles file does not read
    #[error(transparent)]
    Tiles(#[from] CatacombTilesError),
    /// the dungeon gates file does not read
    #[error(transparent)]
    Gates(#[from] DungeonGatesError),
    /// the invasion forts file does not read
    #[error(transparent)]
    Invasions(#[from] InvasionFortsError),
    /// the mob prefab table does not read
    #[error(transparent)]
    Prefabs(#[from] MobPrefabsError),
    /// the spawners of the placed slices do not read
    #[error(transparent)]
    Spawners(#[from] Box<ToolError>),
    /// The written file reads back other than it was written.
    #[error("{0} reads back other than written")]
    Reload(PathBuf),
}

/// What a build did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectAreasReport {
    /// The file written.
    pub path: PathBuf,
    /// The slices read.
    pub slices: usize,
    /// The level areas kept, by level.
    pub level_areas: BTreeMap<String, usize>,
    /// how many of them spawners bring as the level starts, by level
    pub started_areas: BTreeMap<String, usize>,
    /// the areas of the level script slices, by slice
    pub script_areas: BTreeMap<String, usize>,
    /// the slices with areas that a gate's state turns on or off
    pub turned_slices: usize,
    /// those with areas that a named trigger of the gate turns on or off
    pub triggered_slices: usize,
    /// the creature slices whose creature carries areas
    pub creature_slices: usize,
    /// The spells with areas kept.
    pub spells: usize,
    /// The areas the encounter stages of the placed slices spawn, by level.
    pub stage_areas: BTreeMap<String, usize>,
    /// what the slices read did not give
    pub tally: Tally,
}

/// why an effect of an area is not in the file
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LeftOut {
    /// the status effect tables have no such row
    NoRow,
    /// a rule of the server's own gives it ([`OWN_RULES`])
    OwnRule,
    /// the row of the spell itself gives it
    SpellRow,
    /// the area takes no player
    NoPlayers,
    /// nothing in its slice turns the area on
    Off,
}

/// what the slices read did not give
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    /// the areas whose detection volume does not read
    pub unread_volumes: usize,
    /// how many areas name each effect that is left out, by reason
    pub left_out: BTreeMap<LeftOut, BTreeMap<String, usize>>,
}

impl Tally {
    fn leave<'a>(&mut self, why: LeftOut, effects: impl IntoIterator<Item = &'a String>) {
        let named = self.left_out.entry(why).or_default();
        for effect in effects {
            *named.entry(effect.clone()).or_default() += 1;
        }
    }
}

/// which areas and which of their effects the file keeps (module text)
struct KeepRule {
    effects: StatusEffectRules,
    filters: CollisionFilters,
}

impl KeepRule {
    fn takes_players(&self, filter: &str) -> bool {
        self.filters.blocks(PLAYER_FILTER, filter)
    }

    /// the effects of `named` that are kept
    fn kept(&self, named: Vec<String>, tally: &mut Tally) -> Vec<String> {
        let why = |effect: &String| {
            if self.effects.by_id(effect).is_none() {
                Some(LeftOut::NoRow)
            } else if OWN_RULES.iter().any(|own| own.eq_ignore_ascii_case(effect)) {
                Some(LeftOut::OwnRule)
            } else {
                None
            }
        };
        named
            .into_iter()
            .filter(|effect| match why(effect) {
                Some(why) => {
                    tally.leave(why, [effect]);
                    false
                }
                None => true,
            })
            .collect()
    }
}

/// how a slice stands
#[derive(Debug, Clone, Copy)]
enum Stands<'a> {
    /// a level places it there
    Placed(&'a Affine),
    /// in its own space, which is the frame of the spell that casts it
    Cast,
    /// in its own space, which is the place of its spawner: its root's own place does not count
    Spawned,
}

impl Stands<'_> {
    /// where entity `id` of `script` stands
    fn place_of(self, script: &SliceScript, id: u64) -> Affine {
        match self {
            Self::Placed(place) => compose(place, &affine_of(&script.placement_of(id))),
            Self::Cast => affine_of(&script.placement_of(id)),
            Self::Spawned => affine_of(&script.spawned_placement_of(id)),
        }
    }
}

/// an area that is kept, with its place in the list of its slice's areas
type Kept = (usize, EffectArea);

/// `kept` without the places
fn areas_only(kept: Vec<Kept>) -> Vec<EffectArea> {
    kept.into_iter().map(|(_, area)| area).collect()
}

/// when each of `areas` is on, for a slice that stands since its level started: all the time, or
/// not at all
fn standing_plays(script: &SliceScript, areas: &[SliceArea]) -> Vec<Option<AreaPlay>> {
    let on = |area: &SliceArea| {
        [area.entity, area.detection_entity]
            .into_iter()
            .all(|entity| script.is_on_at_load(entity))
    };
    areas
        .iter()
        .map(|area| on(area).then(AreaPlay::default))
        .collect()
}

/// The areas of the slice whose ObjectStream root is `root`, which `stands` since its level
/// started, that `keep` keeps; what it does not keep goes into `tally`.
fn standing_areas(
    root: &Element,
    stands: Stands<'_>,
    keep: &KeepRule,
    tally: &mut Tally,
) -> Result<Vec<EffectArea>, EffectAreasBuildError> {
    let areas = slice_areas(root)?;
    if areas.is_empty() {
        return Ok(Vec::new());
    }
    let script = slice_script(root)?;
    let plays = standing_plays(&script, &areas);
    let read = (areas, plays);
    Ok(areas_only(areas_of(read, &script, stands, keep, tally)))
}

/// The entities of level script slices whose areas are on as the slice loads and that the script
/// alone may turn on: the lethal plates of the sand worm trial. Its script turns them off as the
/// intro ends, 12 s after the start (`FUN_1461d49d0`), and on for the wrong use of a plate
/// (`FUN_1461d55b0`). No recording has the first 12 s (968 shows its first player on a plate at
/// 133 s, unhurt), so they wait for the wrong use: our choice.
const ONLY_THE_SCRIPT_TURNS_ON: [&str; 4] = [
    "AreaBuff01_NoAffiliation",
    "AreaBuff02_NoAffiliation",
    "AreaBuff03_NoAffiliation",
    "AreaBuff04_NoAffiliation",
];

/// the areas of the level script slice `root`, placed at `place`, that `keep` keeps, each with the
/// name of its entity
fn script_areas(
    root: &Element,
    place: &Affine,
    keep: &KeepRule,
    tally: &mut Tally,
) -> Result<Vec<ScriptArea>, EffectAreasBuildError> {
    let areas = slice_areas(root)?;
    let script = slice_script(root)?;
    let name_of = |area: &SliceArea| {
        let entity = script.entity(area.entity);
        entity.map_or_else(String::new, |entity| entity.name.clone())
    };
    let names: Vec<String> = areas.iter().map(name_of).collect();
    let plays = standing_plays(&script, &areas)
        .into_iter()
        .zip(&names)
        .map(|(play, name)| {
            let own = play.filter(|_| !ONLY_THE_SCRIPT_TURNS_ON.contains(&name.as_str()));
            Some(own.unwrap_or(AreaPlay::WAITS))
        })
        .collect();
    let kept = areas_of((areas, plays), &script, Stands::Placed(place), keep, tally);
    Ok(kept
        .into_iter()
        .map(|(area, kept)| ScriptArea {
            name: names[area].clone(),
            area: kept,
        })
        .collect())
}

/// the areas of the slice `root`, which something spawns, in its own space, that `keep` keeps, each
/// with the time it is on and its way; for a `gate`, those too that its states and named triggers
/// turn on, and what those do
fn spawned_slice_areas(
    root: &Element,
    assets: &TimelineAssets,
    gate: bool,
    keep: &KeepRule,
    tally: &mut Tally,
) -> Result<SpawnedAreas, EffectAreasBuildError> {
    let areas = slice_areas(root)?;
    let script = slice_script(root)?;
    let mut plays = area_plays(root, &script, assets, &areas);
    let (mut turns, mut trigger_turns) = if gate {
        area_turns(root, &script, assets, &areas)
    } else {
        Default::default()
    };
    let of_states = turns.iter().map(|turn| (turn.area, turn.on));
    let of_triggers = trigger_turns.iter().map(|turn| (turn.area, turn.on));
    for (area, _) in of_states.chain(of_triggers).filter(|(_, on)| *on) {
        plays[area].get_or_insert(AreaPlay::WAITS);
    }
    let kept = areas_of((areas, plays), &script, Stands::Spawned, keep, tally);
    let moves = |area: &mut usize| {
        let at = kept.iter().position(|(own, _)| own == area);
        *area = at.unwrap_or_default();
        at.is_some()
    };
    turns.retain_mut(|turn| moves(&mut turn.area));
    trigger_turns.retain_mut(|turn| moves(&mut turn.area));
    Ok(SpawnedAreas {
        areas: areas_only(kept),
        turns,
        trigger_turns,
    })
}

/// the areas of a slice that something spawns ([`spawned_slice_areas`])
struct SpawnedAreas {
    areas: Vec<EffectArea>,
    /// what the changes of state of a gate do to them
    turns: Vec<AreaTurn>,
    /// what the named triggers of a gate do to them
    trigger_turns: Vec<TriggerTurn>,
}

/// The areas of the spell slice `root`, in its own space, that `keep` keeps, each with the time it
/// is on and its way.
fn spell_areas(
    root: &Element,
    assets: &TimelineAssets,
    keep: &KeepRule,
    tally: &mut Tally,
) -> Result<Vec<EffectArea>, EffectAreasBuildError> {
    let areas = slice_areas(root)?;
    let script = slice_script(root)?;
    let plays = area_plays(root, &script, assets, &areas);
    let read = (areas, plays);
    Ok(areas_only(areas_of(
        read,
        &script,
        Stands::Cast,
        keep,
        tally,
    )))
}

/// The `areas` of `script`, a slice that `slice_stands`, that `keep` keeps; `plays`: when each is on,
/// `None` for one that nothing turns on.
fn areas_of(
    (areas, plays): (Vec<SliceArea>, Vec<Option<AreaPlay>>),
    script: &SliceScript,
    slice_stands: Stands<'_>,
    keep: &KeepRule,
    tally: &mut Tally,
) -> Vec<Kept> {
    let mut placed = Vec::new();
    for (index, (area, play)) in areas.into_iter().zip(plays).enumerate() {
        let Some(entity) = script.entity(area.detection_entity) else {
            tally.unread_volumes += 1;
            continue;
        };
        let named = || area.effects.iter().chain(&area.removes);
        if !keep.takes_players(&entity.detection_filter) {
            tally.leave(LeftOut::NoPlayers, named());
            continue;
        }
        let Some(play) = play else {
            tally.leave(LeftOut::Off, named());
            continue;
        };
        let effects = keep.kept(area.effects, tally);
        let removes = keep.kept(area.removes, tally);
        if effects.is_empty() && removes.is_empty() {
            continue;
        }
        let stands = |id: u64| slice_stands.place_of(script, id);
        // one that goes a way has its volume in the space of its entity
        let own_space = play.path.as_ref().map(|_| {
            let back = rigid_of(&stands(entity.id)).inverse();
            place_of(back.rotation, 1.0, back.translation)
        });
        let volume = shape_of_area(script, entity, |id| match &own_space {
            Some(own_space) => compose(own_space, &stands(id)),
            None => stands(id),
        });
        match volume {
            Some((volume, boxed)) => placed.push((
                index,
                EffectArea {
                    effects,
                    removes,
                    volume,
                    boxed,
                    rules: area.rules,
                    targets: area.targets,
                    plays: Some(play).filter(|play| *play != AreaPlay::default()),
                },
            )),
            None => tally.unread_volumes += 1,
        }
    }
    placed
}

/// `areas`, those of a spell slice, without the effects of `own`, which the spell's row gives.
fn without_row_effects(areas: &[EffectArea], own: &[&str], tally: &mut Tally) -> Vec<EffectArea> {
    let mut kept = Vec::new();
    for area in areas {
        let by_row = |effect: &String| own.iter().any(|own| own.eq_ignore_ascii_case(effect));
        let (row, effects): (Vec<String>, Vec<String>) =
            area.effects.iter().cloned().partition(by_row);
        tally.leave(LeftOut::SpellRow, &row);
        if !effects.is_empty() || !area.removes.is_empty() {
            kept.push(EffectArea {
                effects,
                ..area.clone()
            });
        }
    }
    kept
}

/// One slice an encounter stage of a placed slice spawns: the `Name` of the stage's entity, the
/// spawned slice's pak path and where it stands in the world.
#[derive(Debug, Clone, PartialEq)]
pub struct StageSpawn {
    /// The stage entity's `Name`.
    pub stage: String,
    /// The spawned slice's pak path.
    pub slice: String,
    /// Its place in the world.
    pub place: Affine,
}

/// The slices that the encounter stages of `script`, a slice placed at `place`, spawn: one per
/// spawn definition with a slice and per spawn location, at the location's place (module text).
pub fn stage_spawns(script: &SliceScript, place: &Affine) -> Vec<StageSpawn> {
    let mut spawns = Vec::new();
    for entity in &script.entities {
        let Some(stage) = &entity.stage else {
            continue;
        };
        for spawn in &stage.spawns {
            let Some(slice) = &spawn.slice else {
                continue;
            };
            let own = [entity.id];
            let locations = if spawn.locations.is_empty() {
                &own[..]
            } else {
                spawn.locations.as_slice()
            };
            spawns.extend(locations.iter().map(|location| StageSpawn {
                stage: entity.name.clone(),
                slice: slice.path.clone(),
                place: compose(place, &affine_of(&script.placement_of(*location))),
            }));
        }
    }
    spawns
}

/// Whether the slice `root` holds an encounter stage component anywhere (only those slices are
/// read for their stage spawns).
fn has_stage(root: &Element) -> bool {
    root.type_id == ENCOUNTER_STAGE_TYPE || root.children.iter().any(has_stage)
}

/// A spell with a slice: its lowercase `SpellID` and the effects its row gives.
struct SpellOfSlice<'a> {
    spell: String,
    row_effects: Vec<&'a str>,
}

/// The spells of each slice, by the slice's pak path.
fn spells_by_slice(tables: &Tables) -> BTreeMap<String, Vec<SpellOfSlice<'_>>> {
    let mut by_slice: BTreeMap<String, Vec<SpellOfSlice<'_>>> = BTreeMap::new();
    for row in tables.spell_data.iter().flat_map(|table| &table.rows) {
        let Some(path) = prefab_slice(row.spell_prefab_path.as_deref()) else {
            continue;
        };
        let effects = row.status_effects.as_deref().unwrap_or_default();
        by_slice.entry(path).or_default().push(SpellOfSlice {
            spell: row.spell_id.to_lowercase(),
            row_effects: effects.split(EFFECT_SEPARATOR).map(str::trim).collect(),
        });
    }
    by_slice
}

/// the slices of `paths` that have effect areas, with their paths, and the timeline assets they
/// play; how many were read goes into `report`
fn slices_with_areas(
    index: &PakIndex,
    paths: &[String],
    report: &mut EffectAreasReport,
) -> Result<(Vec<(String, Element)>, TimelineAssets), EffectAreasBuildError> {
    let mut with_areas: Vec<(String, Element)> = Vec::new();
    read_slices(index, paths, |path, root| {
        report.slices += 1;
        if !slice_areas(root)?.is_empty() {
            with_areas.push((path.to_owned(), root.clone()));
        }
        Ok(())
    })?;
    let assets = timelines_of(index, &with_areas)?;
    Ok((with_areas, assets))
}

/// The timeline assets that `slices` play.
fn timelines_of(
    index: &PakIndex,
    slices: &[(String, Element)],
) -> Result<TimelineAssets, EffectAreasBuildError> {
    let named: BTreeMap<String, String> = slices
        .iter()
        .flat_map(|(_, root)| timeline_paths(root))
        .map(|path| (path.to_lowercase(), path))
        .collect();
    let paths: Vec<String> = named.keys().cloned().collect();
    let mut assets = TimelineAssets::default();
    read_slices(index, &paths, |path, root| {
        assets.take(&named[path], root);
        Ok(())
    })?;
    Ok(assets)
}

/// The pak paths of the slices that encounters, the catacomb tiles and the waves of the invasions
/// spawn.
fn spawned_slices<'a>(
    scripts: &'a DungeonScripts,
    tiles: &'a CatacombTiles,
    invasions: &'a InvasionForts,
) -> BTreeSet<&'a str> {
    let tiles = || tiles.by_variation.values();
    let encounters = scripts
        .game_modes
        .values()
        .flat_map(|mode| &mode.encounters);
    encounters
        .chain(tiles().flat_map(|tile| tile.encounters.iter().map(|slot| &slot.encounter)))
        .flat_map(|encounter| {
            let targets = encounter.targets.iter().flat_map(|target| &target.slices);
            std::iter::once(encounter.slice.as_str())
                .chain(targets.map(|slice| slice.path.as_str()))
        })
        .chain(tiles().map(|tile| tile.gameplay.slice.as_str()))
        .chain(invasions.spawner_slices())
        .collect()
}

/// the pak paths of the slices of `gates`, and of those that the scripts give gates themselves
fn gate_slices(gates: &DungeonGates) -> BTreeSet<&str> {
    let levels = gates.levels.iter();
    levels
        .flat_map(|level| {
            level
                .gates
                .iter()
                .chain(level.script_slices.values().flatten())
        })
        .map(|gate| gate.slice.as_str())
        .collect()
}

/// Reads each slice of `paths` and gives it, with its path, to `visit`.
fn read_slices(
    index: &PakIndex,
    paths: &[String],
    mut visit: impl FnMut(&str, &Element) -> Result<(), EffectAreasBuildError>,
) -> Result<(), EffectAreasBuildError> {
    for batch in paths.chunks(SLICES_PER_READ) {
        for (path, read) in index.read_each(batch, |path, bytes| stream_of(path, &bytes)) {
            let root = read.map_err(|source| EffectAreasBuildError::Pak {
                path: path.clone(),
                source,
            })??;
            visit(&path, &root)?;
        }
    }
    Ok(())
}

/// the areas of each slice with what brings it
type BroughtAreas<'a, T> = Vec<(Vec<EffectArea>, Vec<&'a T>)>;

/// for each slice of `spawns` that has areas that `keep` keeps, those areas in its own space, with
/// what of `spawns` names it; the slices read and what is not kept go into `report`
fn brought_areas<'a, T>(
    index: &PakIndex,
    spawns: &'a [T],
    slice_of: impl Fn(&'a T) -> &'a str,
    keep: &KeepRule,
    report: &mut EffectAreasReport,
) -> Result<BroughtAreas<'a, T>, EffectAreasBuildError> {
    let mut by_slice: BTreeMap<&str, Vec<&T>> = BTreeMap::new();
    for spawn in spawns {
        by_slice.entry(slice_of(spawn)).or_default().push(spawn);
    }
    let paths: Vec<String> = by_slice.keys().map(|path| (*path).to_owned()).collect();
    let mut brought = Vec::new();
    read_slices(index, &paths, |path, root| {
        report.slices += 1;
        let areas = standing_areas(root, Stands::Spawned, keep, &mut report.tally)?;
        if !areas.is_empty() {
            brought.push((areas, by_slice.remove(path).unwrap_or_default()));
        }
        Ok(())
    })?;
    Ok(brought)
}

/// The areas of the slices of `spawns` that `keep` keeps, each at its spawn's place, by stage name
/// in the order the stages are first met; the slices read and what is not kept go into `report`.
fn spawned_areas(
    index: &PakIndex,
    spawns: &[StageSpawn],
    keep: &KeepRule,
    report: &mut EffectAreasReport,
) -> Result<Vec<StageAreas>, EffectAreasBuildError> {
    let mut stages: Vec<StageAreas> = Vec::new();
    for (areas, spawns) in brought_areas(index, spawns, |spawn| &spawn.slice, keep, report)? {
        for spawn in spawns {
            let placed = areas.iter().map(|area| area.placed(&spawn.place));
            match stages.iter_mut().find(|known| known.stage == spawn.stage) {
                Some(known) => known.areas.extend(placed),
                None => stages.push(StageAreas {
                    stage: spawn.stage.clone(),
                    areas: placed.collect(),
                }),
            }
        }
    }
    Ok(stages)
}

/// a slice that a spawner of a level's slices brings as the level starts, and its place
struct Started {
    slice: String,
    place: Affine,
}

/// what the spawners of the slices of `places` bring as their level starts, but for the slices of
/// `elsewhere`, which come in another way, and what they bring
fn started_slices(
    spawns: &SliceSpawns,
    places: &BTreeMap<&str, Vec<&Affine>>,
    elsewhere: &BTreeSet<&str>,
) -> Vec<Started> {
    let mut started = Vec::new();
    for (path, places) in places {
        spawns.walk_where(
            path,
            &Transform::default(),
            |spawner| spawner.at_start && !elsewhere.contains(spawner.slice.as_str()),
            &mut |spawner, at| {
                started.extend(places.iter().map(|place| Started {
                    slice: spawner.slice.clone(),
                    place: compose(place, &affine_of(at)),
                }));
            },
        );
    }
    started
}

/// Builds the effect areas file of `levels` and of the spells of `tables` from the paks of
/// `index` into `layout`.
///
/// # Errors
///
/// Returns [`EffectAreasBuildError`] when the catalog, the collision filters, a level's placements
/// or a slice cannot be read or parsed, or the file cannot be written or reads back other.
pub fn build_effect_areas(
    index: &PakIndex,
    tables: &Tables,
    levels: &[String],
    layout: &ContentLayout,
) -> Result<EffectAreasReport, EffectAreasBuildError> {
    let filters = stream_of(
        COLLISION_FILTERS_ENTRY,
        &index.read(COLLISION_FILTERS_ENTRY)?,
    )?;
    let keep = KeepRule {
        effects: StatusEffectRules::from_tables(tables),
        filters: CollisionFilters::of(&filters),
    };
    let (catalog_path, catalog) = index
        .read_each(&[ASSET_CATALOG_ENTRY.to_owned()], |_, bytes| bytes)
        .into_iter()
        .next()
        .ok_or(EffectAreasBuildError::NoCatalog)?;
    let catalog = catalog.map_err(|source| EffectAreasBuildError::Pak {
        path: catalog_path,
        source,
    })?;
    let mut file = EffectAreas {
        source: SOURCE.to_owned(),
        ..EffectAreas::default()
    };
    let mut report = EffectAreasReport::default();
    let gates = DungeonGates::load(layout)?;
    let script_slices: BTreeSet<String> = gates
        .levels
        .iter()
        .map(|level| level.script_slice.to_lowercase())
        .collect();
    let scripts = DungeonScripts::load(layout)?;
    let tiles = CatacombTiles::load(layout)?;
    let invasions = InvasionForts::load(layout)?;
    let brought = spawned_slices(&scripts, &tiles, &invasions);
    for level in levels {
        let places = level_slice_places(index, level)?;
        let wanted: HashSet<AssetKey> = places.iter().map(|(slice, _)| *slice).collect();
        let slices = paths_of(&catalog, &wanted)?;
        let mut places_of: BTreeMap<&str, Vec<&Affine>> = BTreeMap::new();
        for (slice, place) in &places {
            if let Some(path) = slices.get(slice) {
                places_of.entry(path.as_str()).or_default().push(place);
            }
        }
        let paths: Vec<String> = places_of.keys().map(|path| (*path).to_owned()).collect();
        let mut areas = Vec::new();
        let mut spawns = Vec::new();
        read_slices(index, &paths, |path, root| {
            report.slices += 1;
            let script = has_stage(root).then(|| slice_script(root)).transpose()?;
            let own_script = path.to_lowercase();
            for place in places_of.get(path).map_or(&[][..], Vec::as_slice) {
                if script_slices.contains(&own_script) {
                    let own = script_areas(root, place, &keep, &mut report.tally)?;
                    if !own.is_empty() {
                        *report.script_areas.entry(own_script.clone()).or_default() += own.len();
                        file.scripts
                            .entry(own_script.clone())
                            .or_default()
                            .extend(own);
                    }
                } else {
                    let stands = Stands::Placed(place);
                    areas.extend(standing_areas(root, stands, &keep, &mut report.tally)?);
                }
                if let Some(script) = &script {
                    spawns.extend(stage_spawns(script, place));
                }
            }
            Ok(())
        })?;
        // what a level script's slice spawns are its gates
        places_of.retain(|path, _| !script_slices.contains(&path.to_lowercase()));
        let starts = places_of.keys().map(|path| (*path).to_owned());
        let spawners = SliceSpawns::read(index, starts).map_err(Box::new)?;
        let started = started_slices(&spawners, &places_of, &brought);
        let mut count = 0;
        for (own, spawned) in
            brought_areas(index, &started, |spawn| &spawn.slice, &keep, &mut report)?
        {
            for spawn in spawned {
                count += own.len();
                areas.extend(own.iter().map(|area| area.placed(&spawn.place)));
            }
        }
        report.started_areas.insert(level.clone(), count);
        report.level_areas.insert(level.clone(), areas.len());
        if !areas.is_empty() {
            file.levels.insert(level.clone(), areas);
        }
        let stages = spawned_areas(index, &spawns, &keep, &mut report)?;
        report.stage_areas.insert(
            level.clone(),
            stages.iter().map(|spawned| spawned.areas.len()).sum(),
        );
        if !stages.is_empty() {
            file.stages.insert(level.clone(), stages);
        }
    }
    let by_slice = spells_by_slice(tables);
    let paths: Vec<String> = by_slice.keys().cloned().collect();
    let (with_areas, assets) = slices_with_areas(index, &paths, &mut report)?;
    for (path, root) in &with_areas {
        let placed = spell_areas(root, &assets, &keep, &mut report.tally)?;
        for own in &by_slice[path] {
            let areas = without_row_effects(&placed, &own.row_effects, &mut report.tally);
            if !areas.is_empty() {
                file.spells.insert(own.spell.clone(), areas);
            }
        }
    }
    report.spells = file.spells.len();
    let of_gates = gate_slices(&gates);
    let paths = index.paths(|path| brought.contains(path) || of_gates.contains(path));
    let (with_areas, assets) = slices_with_areas(index, &paths, &mut report)?;
    for (path, root) in with_areas {
        let gate = of_gates.contains(path.as_str());
        let own = spawned_slice_areas(&root, &assets, gate, &keep, &mut report.tally)?;
        if !own.turns.is_empty() {
            file.turns.insert(path.clone(), own.turns);
        }
        if !own.trigger_turns.is_empty() {
            file.trigger_turns.insert(path.clone(), own.trigger_turns);
        }
        if !own.areas.is_empty() {
            file.slices.insert(path, own.areas);
        }
    }
    report.turned_slices = file.turns.len();
    report.triggered_slices = file.trigger_turns.len();
    let prefabs = MobPrefabs::load(layout)?;
    let wanted: HashSet<AssetKey> = prefabs
        .iter()
        .map(|(_, prefab)| (prefab.asset, prefab.sub_id))
        .collect();
    let mut assets_of: BTreeMap<String, Vec<CreatureSlice>> = BTreeMap::new();
    for ((asset, _), path) in paths_of(&catalog, &wanted)? {
        assets_of
            .entry(path)
            .or_default()
            .push(CreatureSlice(asset));
    }
    let paths: Vec<String> = assets_of.keys().cloned().collect();
    let (with_areas, assets) = slices_with_areas(index, &paths, &mut report)?;
    for (path, root) in &with_areas {
        let own = spawned_slice_areas(root, &assets, false, &keep, &mut report.tally)?;
        if !own.areas.is_empty() {
            let creatures = assets_of[path].iter();
            file.creatures
                .extend(creatures.map(|creature| (*creature, own.areas.clone())));
        }
    }
    report.creature_slices = file.creatures.len();
    let path = layout.file(EFFECT_AREAS);
    file.write(&path)?;
    if EffectAreas::load(layout)? != file {
        return Err(EffectAreasBuildError::Reload(path));
    }
    report.path = path;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;
    use nw_world::collision::{Geometry, IDENTITY_AFFINE};
    use nw_world::level_script::AREA_STATUS_EFFECT_TYPE;

    use super::*;
    use crate::collision::filter_file;

    /// The filter of 5,840 of the build's 6,530 areas.
    const PLAYERS: &str = "OnlyPlayerTarget";
    const MOBS: &str = "AICast";

    /// The rule for tables with the rows `effects`.
    fn keep(effects: &[&str]) -> KeepRule {
        let rows = effects
            .iter()
            .map(|id| serde_json::from_value(serde_json::json!({ "status_id": id })))
            .collect::<Result<_, _>>()
            .expect("status effect rows");
        let tables = Tables {
            status_effect_data: vec![nw_content::table::Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }],
            ..Tables::default()
        };
        KeepRule {
            effects: StatusEffectRules::from_tables(&tables),
            filters: CollisionFilters::of(&filter_file(
                &["Player", "AI"],
                &[
                    (PLAYER_FILTER, &[], &["Player"], &[]),
                    (PLAYERS, &[], &[], &["Player"]),
                    (MOBS, &[], &[], &["AI"]),
                ],
            )),
        }
    }

    /// What `keep` keeps of the slice `root` in its own space, and what it leaves out.
    fn read(root: &Element, keep: &KeepRule) -> (Vec<EffectArea>, Tally) {
        let mut tally = Tally::default();
        let stands = Stands::Placed(&IDENTITY_AFFINE);
        let areas = standing_areas(root, stands, keep, &mut tally).expect("areas");
        (areas, tally)
    }

    /// `{41BC3BB3-EF30-41E4-B751-12C4EAB97C0E}` `DetectionVolumeComponent`.
    const DETECTION_VOLUME: [u8; 16] = [
        0x41, 0xbc, 0x3b, 0xb3, 0xef, 0x30, 0x41, 0xe4, 0xb7, 0x51, 0x12, 0xc4, 0xea, 0xb9, 0x7c,
        0x0e,
    ];
    /// `{7F2EF312-4089-4582-89C5-5D4156DAA7FB}`: the sphere query shape.
    const SPHERE_SHAPE: [u8; 16] = [
        0x7f, 0x2e, 0xf3, 0x12, 0x40, 0x89, 0x45, 0x82, 0x89, 0xc5, 0x5d, 0x41, 0x56, 0xda, 0xa7,
        0xfb,
    ];
    /// The entity of the `14ac14_props_32x32_static_chunk_26_40_6` area (`CorruptionComponent`).
    const ENTITY: u64 = 0xd1c1_2ca2_5525_f58f;
    /// Its sphere's radius, metres.
    const RADIUS_M: f32 = 2.0;
    /// Its place in the chunk slice (x, y, z), metres.
    const LOCAL_AT: [f32; 3] = [14.45, 1.49, -0.33];

    fn value(name: &str, bytes: &[u8]) -> Element {
        Element::with_value(lowercase_crc32(name), bytes.to_vec())
    }

    fn node(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    fn typed(type_id: [u8; 16], children: Vec<Element>) -> Element {
        let mut element = node("element", children);
        element.type_id = type_id;
        element
    }

    /// The `m_localTM` bytes of an unturned place at `at`: the 9 floats of the basis columns,
    /// then the translation.
    fn local_tm(at: [f32; 3]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for column in 0..3 {
            for row in 0..3 {
                let unit: f32 = if row == column { 1.0 } else { 0.0 };
                bytes.extend(unit.to_be_bytes());
            }
        }
        for translation in at {
            bytes.extend(translation.to_be_bytes());
        }
        bytes
    }

    /// A chunk slice of one area entity that gives `effect` and removes `removed` in a sphere
    /// of its own.
    fn chunk(effect: &str, removed: &[&str]) -> Element {
        let removes = removed
            .iter()
            .map(|effect| node("element", vec![value("m_effectId", effect.as_bytes())]))
            .collect();
        let area = typed(
            AREA_STATUS_EFFECT_TYPE,
            vec![node(
                "BaseClass1",
                vec![
                    node(
                        "m_detectionEntity",
                        vec![node("EntityId", vec![value("id", &ENTITY.to_be_bytes())])],
                    ),
                    node(
                        "m_addStatusEffects",
                        vec![node(
                            "element",
                            vec![value("m_effectId", effect.as_bytes())],
                        )],
                    ),
                    node("m_removeStatusEffects", removes),
                    value("m_removeOnExit", &[1]),
                ],
            )],
        );
        let volume = typed(
            DETECTION_VOLUME,
            vec![
                value("m_strFilter", PLAYERS.as_bytes()),
                node(
                    "m_shape",
                    vec![typed(
                        SPHERE_SHAPE,
                        vec![value("m_radius", &RADIUS_M.to_be_bytes())],
                    )],
                ),
            ],
        );
        let transform = node("element", vec![value("m_localTM", &local_tm(LOCAL_AT))]);
        let entity = typed(
            nw_world::travel_slices::ENTITY,
            vec![
                node("Id", vec![value("id", &ENTITY.to_be_bytes())]),
                node("Components", vec![transform, area, volume]),
            ],
        );
        Element::with_children(
            0,
            vec![node(
                "Components",
                vec![node("element", vec![node("Entities", vec![entity])])],
            )],
        )
    }

    #[test]
    fn a_chunk_area_of_an_affliction_effect_stands_at_its_entity_in_the_placed_chunk() {
        let mut place = IDENTITY_AFFINE;
        place[0][3] = 1_000.0;
        place[1][3] = 2_000.0;
        let mut tally = Tally::default();
        let chunk = chunk("ApplyBlight", &[]);
        let stands = Stands::Placed(&place);
        let areas = standing_areas(&chunk, stands, &keep(&["ApplyBlight"]), &mut tally);
        let areas = areas.expect("areas");
        assert_eq!(tally, Tally::default());
        let [area] = areas.as_slice() else {
            panic!("one area: {areas:?}");
        };
        assert_eq!(area.effects, vec!["ApplyBlight".to_owned()]);
        assert!(area.removes.is_empty());
        assert!(area.rules.remove_on_exit);
        assert_eq!(area.volume.shape, Geometry::Sphere { radius: RADIUS_M });
        let centre = [1_014.45, 2_001.49, -0.33];
        assert!(area.contains(centre));
        assert!(!area.contains([centre[0] + RADIUS_M + 0.1, centre[1], centre[2]]));
    }

    #[test]
    fn a_stage_spawns_its_slice_at_each_spawn_location_in_the_placed_slice() {
        use nw_world::level_script::{
            AssetRef, EncounterStage, ScriptEntity, SpawnDefinition, Transform,
        };
        /// The `Setup` stage entity and two of its spawn locations (`CorruptionArea1`, `2`).
        const STAGE: u64 = 1;
        const FIRST: u64 = 2;
        const SECOND: u64 = 3;
        const SLICE: &str = "slices/structures/siege/invasion/invasion_corruptionarea.dynamicslice";
        let at = |x: f64| Transform {
            translation: [x, 0.0, 0.0],
            ..Transform::default()
        };
        let location = |id: u64, x: f64| ScriptEntity {
            id,
            name: format!("CorruptionArea{id}"),
            local: at(x),
            ..ScriptEntity::default()
        };
        let spawn = |locations: Vec<u64>| SpawnDefinition {
            slice: Some(AssetRef {
                guid: [0; 16],
                path: SLICE.to_owned(),
            }),
            locations,
            ..SpawnDefinition::default()
        };
        let script = SliceScript {
            entities: vec![
                ScriptEntity {
                    id: STAGE,
                    name: "Setup".to_owned(),
                    local: at(5.0),
                    stage: Some(EncounterStage {
                        spawns: vec![spawn(vec![FIRST, SECOND]), spawn(Vec::new())],
                        ..EncounterStage::default()
                    }),
                    ..ScriptEntity::default()
                },
                location(FIRST, 10.0),
                location(SECOND, 20.0),
            ],
        };
        let mut place = IDENTITY_AFFINE;
        place[0][3] = 1_000.0;
        let spawns = stage_spawns(&script, &place);
        let xs: Vec<f32> = spawns.iter().map(|spawn| spawn.place[0][3]).collect();
        assert_eq!(
            xs,
            [1_010.0, 1_020.0, 1_005.0],
            "a spawn without locations stands at its stage"
        );
        assert!(
            spawns
                .iter()
                .all(|spawn| spawn.stage == "Setup" && spawn.slice == SLICE)
        );
    }

    #[test]
    fn only_a_slice_with_an_encounter_stage_is_read_for_its_spawns() {
        assert!(!has_stage(&chunk("ApplyBlight", &[])));
        let staged = node("Components", vec![typed(ENCOUNTER_STAGE_TYPE, Vec::new())]);
        assert!(has_stage(&Element::with_children(0, vec![staged])));
    }

    /// `{B0C6AA97-E754-4E33-8D32-33E267DB622F}` the engine's `CylinderShapeComponent`.
    const CYLINDER_SHAPE: [u8; 16] = [
        0xb0, 0xc6, 0xaa, 0x97, 0xe7, 0x54, 0x4e, 0x33, 0x8d, 0x32, 0x33, 0xe2, 0x67, 0xdb, 0x62,
        0x2f,
    ];
    /// The darkness hazards' cylinder (`darkness_hazard_corruption_major_l4`): 30 m round, 25 m
    /// high.
    const HAZARD_RADIUS_M: f32 = 30.0;
    const HAZARD_HEIGHT_M: f32 = 25.0;

    /// A darkness hazard slice: its area detects with an empty `DetectionVolumeComponent` and
    /// the entity's cylinder; its entity is active as the slice spawns when `active`.
    fn hazard(active: bool) -> Element {
        let mut slice = chunk("ApplyCurseL4", &[]);
        let entity = &mut slice.children[0].children[0].children[0].children[0];
        entity
            .children
            .push(value("IsRuntimeActive", &[u8::from(active)]));
        let components = &mut entity.children[1].children;
        components.retain(|component| component.type_id != DETECTION_VOLUME);
        components.push(typed(
            DETECTION_VOLUME,
            vec![
                value("m_strFilter", PLAYERS.as_bytes()),
                node("m_shape", Vec::new()),
            ],
        ));
        components.push(typed(
            CYLINDER_SHAPE,
            vec![node(
                "Configuration",
                vec![
                    value("Height", &HAZARD_HEIGHT_M.to_be_bytes()),
                    value("Radius", &HAZARD_RADIUS_M.to_be_bytes()),
                ],
            )],
        ));
        slice
    }

    #[test]
    fn a_hazard_detects_with_its_cylinder_and_only_one_that_is_on_is_kept() {
        let keep = keep(&["ApplyCurseL4"]);
        let (areas, tally) = read(&hazard(true), &keep);
        assert_eq!(tally, Tally::default());
        let [area] = areas.as_slice() else {
            panic!("one area: {areas:?}");
        };
        let [x, y, z] = LOCAL_AT;
        assert!(area.contains([x + HAZARD_RADIUS_M - 1.0, y, z]));
        assert!(!area.contains([x + HAZARD_RADIUS_M + 1.0, y, z]));
        assert!(
            !area.contains([x, y, z + HAZARD_HEIGHT_M]),
            "above its half height"
        );
        let (areas, tally) = read(&hazard(false), &keep);
        assert!(areas.is_empty());
        assert_eq!(tally.left_out[&LeftOut::Off]["ApplyCurseL4"], 1);
    }

    /// the 13 corrupted portals of the Shattered Mountain are off until the script turns one on
    #[test]
    fn a_level_scripts_areas_are_kept_by_name_and_one_that_is_off_waits() {
        let keep = keep(&["ApplyCurseL4"]);
        let named_as = |name: &str, active: bool| {
            let mut slice = hazard(active);
            let entity = &mut slice.children[0].children[0].children[0].children[0];
            entity.children.push(value("Name", name.as_bytes()));
            let mut place = IDENTITY_AFFINE;
            place[0][3] = 1_000.0;
            let mut tally = Tally::default();
            let areas = script_areas(&slice, &place, &keep, &mut tally).expect("areas");
            assert_eq!(tally, Tally::default());
            areas
        };
        let named = |active: bool| named_as("Portal01", active);
        let on = named(true);
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].name, "Portal01");
        assert_eq!(on[0].area.plays, None);
        assert!(
            on[0]
                .area
                .contains([1_000.0 + LOCAL_AT[0], LOCAL_AT[1], LOCAL_AT[2]])
        );
        assert_eq!(named(false)[0].area.plays, Some(AreaPlay::WAITS));
        let plate = named_as(ONLY_THE_SCRIPT_TURNS_ON[0], true);
        assert_eq!(plate[0].area.plays, Some(AreaPlay::WAITS));
    }

    /// the spawner's place takes the place of the root entity, scale and all
    #[test]
    fn a_spawned_slices_area_stands_at_its_spawner() {
        const SCALE: f32 = 0.5;
        let own = spawned_slice_areas(
            &chunk("ApplyBlight", &[]),
            &TimelineAssets::default(),
            true,
            &keep(&["ApplyBlight"]),
            &mut Tally::default(),
        )
        .expect("areas");
        assert!(own.turns.is_empty(), "it has no states");
        assert!(own.trigger_turns.is_empty(), "and no triggers");
        let place = place_of([0.0, 0.0, 0.0, 1.0], SCALE, [100.0, 0.0, 0.0]);
        let area = own.areas[0].placed(&place);
        let edge = RADIUS_M * SCALE;
        assert!(area.contains([100.0 + edge - 0.1, 0.0, 0.0]));
        assert!(!area.contains([100.0 + edge + 0.1, 0.0, 0.0]));
    }

    /// the guards' areas are off until their tree turns them on: a creature does not carry them
    #[test]
    fn a_creature_carries_only_what_its_slice_turns_on() {
        let carried = |active: bool| {
            let assets = TimelineAssets::default();
            let keep = keep(&["ApplyCurseL4"]);
            let mut tally = Tally::default();
            let own = spawned_slice_areas(&hazard(active), &assets, false, &keep, &mut tally);
            (own.expect("areas").areas, tally)
        };
        let (on, tally) = carried(true);
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].plays, None);
        assert_eq!(tally, Tally::default());
        let (off, tally) = carried(false);
        assert!(off.is_empty());
        assert_eq!(tally.left_out[&LeftOut::Off]["ApplyCurseL4"], 1);
    }

    #[test]
    fn an_area_that_changes_no_meter_is_kept_and_one_with_another_owner_is_not() {
        let keep = keep(&["AI_Naga_Pool", "CampRegenL0"]);
        let (areas, tally) = read(&chunk("AI_Naga_Pool", &[]), &keep);
        assert_eq!(areas.len(), 1);
        assert_eq!(areas[0].effects, ["AI_Naga_Pool"]);
        assert_eq!(tally, Tally::default());
        for (effect, why) in [
            ("CampRegenL0", LeftOut::OwnRule),
            ("No_Such_Row", LeftOut::NoRow),
        ] {
            let (areas, tally) = read(&chunk(effect, &[]), &keep);
            assert!(areas.is_empty(), "{effect}");
            assert_eq!(tally.left_out[&why][effect], 1);
        }
    }

    #[test]
    fn an_area_that_no_player_can_touch_is_left_out() {
        let mut slice = chunk("AI_Naga_Pool", &[]);
        let entity = &mut slice.children[0].children[0].children[0].children[0];
        let volume = entity.children[1]
            .children
            .iter_mut()
            .find(|component| component.type_id == DETECTION_VOLUME)
            .expect("a detection volume");
        volume.children[0] = value("m_strFilter", MOBS.as_bytes());
        let (areas, tally) = read(&slice, &keep(&["AI_Naga_Pool"]));
        assert!(areas.is_empty());
        assert_eq!(tally.left_out[&LeftOut::NoPlayers]["AI_Naga_Pool"], 1);
    }

    /// `Mut_Ice_DeathFreeze`: its row and its area both name `Mut_Ice_DeathFreeze_Slow`.
    #[test]
    fn a_spells_area_does_not_give_what_its_row_gives() {
        const SLOW: &str = "Mut_Ice_DeathFreeze_Slow";
        let keep = keep(&[SLOW, "Breath"]);
        let mut tally = Tally::default();
        let (only_slow, _) = read(&chunk(SLOW, &[]), &keep);
        assert!(
            without_row_effects(&only_slow, &["mut_ice_deathfreeze_slow"], &mut tally).is_empty()
        );
        assert_eq!(tally.left_out[&LeftOut::SpellRow][SLOW], 1);
        assert_eq!(
            without_row_effects(&only_slow, &[""], &mut tally),
            only_slow
        );
        let (removes_too, _) = read(&chunk(SLOW, &["Breath"]), &keep);
        let kept = without_row_effects(&removes_too, &[SLOW], &mut tally);
        assert!(kept[0].effects.is_empty() && kept[0].removes == ["Breath"]);
    }

    #[test]
    fn a_jump_pad_area_is_kept_at_its_pad_and_taken_back_on_exit() {
        let (areas, _) = read(&chunk("GM_JumpPad_Long", &[]), &keep(&["GM_JumpPad_Long"]));
        let [area] = areas.as_slice() else {
            panic!("one area: {areas:?}");
        };
        assert_eq!(area.effects, vec!["GM_JumpPad_Long".to_owned()]);
        assert!(area.rules.remove_on_exit);
    }

    #[test]
    fn a_coastal_damage_area_drowns_and_takes_the_breath_away() {
        let (areas, _) = read(
            &chunk("Drowning", &["Breath"]),
            &keep(&["Drowning", "Breath"]),
        );
        let [area] = areas.as_slice() else {
            panic!("one area: {areas:?}");
        };
        assert_eq!(area.effects, ["Drowning"]);
        assert_eq!(area.removes, ["Breath"]);
    }
}
