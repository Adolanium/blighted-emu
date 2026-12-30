// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool encounter-slices`: the first states of the encounters' root entities and of the
//! objects that encounters, seasonal groups and catacomb tiles spawn
//! ([`nw_content::town_props`]), from the game paks.
//!
//! - **Roots.** One row for each encounter slice of the level scripts and of the catacomb
//!   tiles. The manager waits and each stage has the history of a waiting stage; the sim writes
//!   the live states over them.
//! - **Objects.** One row for each slice that a target, a tile slot, a seasonal group or a held
//!   spawner ([`nw_world::random_encounters::HoldingObject`], with its loot container) names
//!   or that stands with an encounter ([`nw_world::dungeon_scripts::StandingMark`]),
//!   and for each slice that these spawn or that a signal of a tree or an event of a stage brings out
//!   ([`crate::spell_volumes::signals`]), and for the things of [`BROUGHT_THINGS`], when it has a
//!   place component and no ALC (a slice with one is a mob, `mob-prefabs`). A target slice that
//!   only spawns a mob is no object; one that runs an encounter of its own is (Observed:
//!   `dg_enc_restlessshores_01_corruptedpriest_monolith`, whose root holds the manager, the place
//!   and the client's beam). An object that is itself an encounter which activates at once runs its
//!   first stage (Observed: the four `enc_worldevent_brazier_off_to_on` slices). So is the lore
//!   page that gathering a level object brings out ([`GatheredSpawn`]), with its place.
//! - **Creatures.** in the object file: what the own triggers of the creatures of `mob-prefabs` do
//!   on the server ([`nw_content::town_props::CreatureSignals`]).
//!
//! Every other component has its rest state ([`crate::slice_states`]). A variation component
//! names the row of its variant in the variation table of this build; a vitals component has the
//! health of its vitals row at the row's own level, or at the level that the spawner of its gimmick
//! group gives it. Observed (retail): the barrel `gimmick_static_pirate_explosive_barrel_10_12mb06`
//! had 48 health at level 10, its spawner's `m_vitalsLevel`, and `..._6_12mb01` 30 at level 6.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::combat::{CombatData, CombatRows};
use nw_content::layout::{ContentLayout, ENCOUNTER_OBJECTS, ENCOUNTER_ROOTS, OPEN_WORLD_LEVEL};
use nw_content::mob_prefabs::MobPrefabs;
use nw_content::service_table;
use nw_content::slice_signals::StageSignals;
use nw_content::town_props::{CreatureSignals, GatheredSpawn, TownPropRow, TownPropsFile};
use nw_content::tree_things::{BROUGHT_THINGS, is_brought_thing};
use nw_content::variation_rows::VariationRows;
use nw_formats::asset_catalog::{
    ASSET_CATALOG_ENTRY, DYNAMIC_SLICE_EXTENSION, SLICES_FOLDER, paths_of,
};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::encounter_state::{
    History, MANAGER_CLASS, NO_SPAWN_TAG, SPAWN_TAG_CLASS, STAGE_CLASS, STATUS_IN_PROGRESS,
    STATUS_NOT_STARTED, manager_body, spawn_tag_body,
};
use nw_messages::position::{PositionInTheWorldReplicatedState, Rotation, WorldPosition};
use nw_messages::vitals::NO_CATEGORY_ID;
use nw_messages::{BundleMember, MemberState, VitalsData, VitalsState};
use nw_sim_core::combat::{first_vitals, mob_max_health};
use nw_world::WorldFile;
use nw_world::camps::{POSITION, VITALS};
use nw_world::capitals::{capital_asset, capital_id};
use nw_world::catacomb_tiles::CatacombTiles;
use nw_world::cocoons::container_of;
use nw_world::dungeon_scripts::{DungeonScripts, Encounter, TargetSlice};
use nw_world::level_script::{SPAWNER_SETTINGS_TYPE, Transform, VARIATION_DATA_TYPE};
use nw_world::prefab_slices::ALC;
use nw_world::random_encounters::RandomEncounters;
use nw_world::seasonal_spawns::{ROW_LEVEL, SeasonalSpawns};
use nw_world::slice_components::{ReplicatedComponent, replicated_components, slice_parts};
use nw_world::stations::INTERACT_NAME;

use crate::ai_data::launchers::metres;
use crate::ai_data::nw_tags;
use crate::collision::{AssetKey, CollisionError, PakIndex};
use crate::creature_animations::{AssetId, CreatureAnimationsError};
use crate::dungeon_scripts::{DungeonScriptsBuildError, PakSlices, vitals_levels};
use crate::error::ToolError;
use crate::loot_locks::brought_when_depleted;
use crate::roads::without_azcs;
use crate::slice_events::{EventSlice, SliceTimelines};
use crate::slice_spawns::SliceSpawns;
use crate::slice_states::{
    ENCOUNTER_MANAGER, ENCOUNTER_STAGE, READING_INTERACTION, member, rest_state, variation,
};
use crate::spell_slices::spawn_marks;
use crate::spell_spawns::brought_by_spells;
use crate::spell_volumes::signals::{
    SignalsBySlice, StagesBySlice, brought_by, brought_out, creature_signals, stage_signals,
    tagged_signals, whole_signals,
};
use crate::war_forts::Slice;

/// a tag this near to the middle of its slice is at the middle
const AT_MIDDLE_M: f32 = 0.001;
/// the field of a gatherable component: a slice without it is not gathered
const GATHERABLE_FIELD: &str = "m_gatherableEntryId";
/// the scale of a capital that names none
const UNSCALED: f32 = 1.0;
/// A quaternion that turns nothing.
const NO_TURN: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// What `encounter-slices` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EncounterSlicesReport {
    /// The root and object files.
    pub paths: [PathBuf; 2],
    /// Their rows.
    pub rows: [usize; 2],
    /// the creatures whose own triggers do something on the server
    pub creatures: usize,
    /// Slices named but not in the paks.
    pub missing: BTreeSet<String>,
}

/// The slices the servers name.
#[derive(Debug, Default)]
struct Named {
    /// The encounters, and whether each runs at a difficulty.
    encounters: BTreeMap<String, bool>,
    objects: BTreeSet<String>,
    /// The target slices that spawn a mob.
    mobs: BTreeSet<String>,
    /// The level that a spawner gives each object it names one for.
    levels: BTreeMap<String, u32>,
}

impl Named {
    fn encounter(&mut self, encounter: &Encounter) {
        // A key arena's root is a capital of the level, not a spawned slice.
        if encounter.arena.is_none() {
            *self.encounters.entry(encounter.slice.clone()).or_default() |=
                encounter.difficulty.is_some() || encounter.level_difficulty.is_some();
        }
        for slice in encounter.targets.iter().flat_map(|target| &target.slices) {
            self.target(slice);
        }
        self.objects
            .extend(encounter.marks.iter().map(|mark| mark.slice.clone()));
    }

    fn target(&mut self, slice: &TargetSlice) {
        if slice.mob.is_some() {
            self.mobs.insert(slice.path.clone());
        }
        self.objects.insert(slice.path.clone());
        self.objects.extend(slice.spawned_slices.iter().cloned());
        self.objects
            .extend(slice.hazard.iter().map(|hazard| hazard.slice.clone()));
    }

    fn of(layout: &ContentLayout) -> Result<Self, ToolError> {
        let mut named = Self::default();
        for script in DungeonScripts::load(layout)?.game_modes.values() {
            script
                .encounters
                .iter()
                .for_each(|encounter| named.encounter(encounter));
        }
        for tile in CatacombTiles::load(layout)?.by_variation.values() {
            tile.encounters
                .iter()
                .for_each(|room| named.encounter(&room.encounter));
            named
                .objects
                .extend(tile.props.iter().map(|prop| prop.piece.slice.clone()));
        }
        let seasonal = SeasonalSpawns::load(layout)?;
        named.objects.extend(
            seasonal
                .groups
                .iter()
                .chain(seasonal.gimmicks.iter().map(|gimmick| &gimmick.spawns))
                .chain(&seasonal.ffa_chests)
                .map(|group| group.slice.clone()),
        );
        named.levels.extend(
            seasonal
                .gimmicks
                .iter()
                .filter(|gimmick| gimmick.level != ROW_LEVEL)
                .map(|gimmick| (gimmick.spawns.slice.clone(), gimmick.level)),
        );
        for object in RandomEncounters::load(layout)?
            .held
            .into_iter()
            .filter_map(|held| held.object)
        {
            named
                .objects
                .extend(container_of(&object.slice).map(str::to_owned));
            named.objects.insert(object.slice);
        }
        Ok(named)
    }
}

/// The vitals of an object of each vitals row, by lower-case id.
pub(crate) type RowVitals = HashMap<String, VitalsState>;

/// The rows a first state is made with.
struct Rows {
    variants: VariationRows,
    /// The vitals of an object of each vitals row at the row's own level, by lower-case id.
    vitals: RowVitals,
    /// The same at the level that its spawner gives it, by object slice.
    level_vitals: BTreeMap<String, RowVitals>,
    /// The encounters that run at a difficulty.
    graded: BTreeSet<String>,
    /// The target slices that spawn a mob, and that no stage brings as a thing.
    mobs: BTreeSet<String>,
}

/// Writes the encounter root and object files of `layout` from the paks of `index` and the rows
/// of `tables`.
///
/// # Errors
///
/// Returns [`ToolError`] when an input table or a slice cannot be read, or a file cannot be
/// written.
pub fn build_encounter_slices(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<EncounterSlicesReport, ToolError> {
    let mut named = Named::of(layout)?;
    let gathered = gathered_pages(index, &WorldFile::load(layout, OPEN_WORLD_LEVEL)?)?;
    named
        .objects
        .extend(gathered.iter().map(|page| page.slice.clone()));
    let roots: Vec<String> = named.encounters.keys().cloned().collect();
    let of_roots = SliceSpawns::of_starts(index, roots.iter().cloned())?;
    let root_signals = tagged_signals(index, &of_roots, &roots)?;
    let stages = stage_signals(index, &of_roots, &roots)?;
    let assets = index.slice_assets(SLICES_FOLDER)?;
    let creatures = creature_slices(layout, &assets)?;
    let of_creatures = SliceSpawns::of_starts(index, creatures.iter().cloned())?;
    let creature_signals = creature_signals(index, &of_creatures, &creatures)?;
    let mut brought = brought_out(&root_signals);
    let by_stages = brought_by(stages.values().flat_map(StageSignals::all_deeds));
    brought.extend(by_stages.iter().cloned());
    brought.extend(brought_out(&creature_signals));
    brought.extend(BROUGHT_THINGS.map(str::to_owned));
    brought.extend(brought_by_spells(index, tables)?);
    named.objects.extend(brought.iter().cloned());
    let spawns = SliceSpawns::read(index, named.objects.iter().cloned())?;
    let objects: Vec<String> = spawns.paths().map(str::to_owned).collect();
    let mut object_signals = tagged_signals(index, &spawns, &objects)?;
    let starts = &brought | &brought_out(&object_signals);
    object_signals.extend(whole_signals(index, &spawns, starts)?);
    let rows = Rows {
        variants: VariationRows::from_tables(tables),
        vitals: object_vitals(tables, None)?,
        level_vitals: named
            .levels
            .into_iter()
            .map(|(path, level)| Ok((path, object_vitals(tables, Some(level))?)))
            .collect::<Result<_, ToolError>>()?,
        graded: named
            .encounters
            .iter()
            .filter(|(_, graded)| **graded)
            .map(|(path, _)| path.clone())
            .collect(),
        // the spawner of a cultist of Isabella is a pillar too
        mobs: &named.mobs - &by_stages,
    };
    let table = |paths: Vec<String>,
                 of: SliceMembers,
                 mut signals: SignalsBySlice,
                 mut stages: StagesBySlice|
     -> Result<TownPropsFile, ToolError> {
        let mut file = TownPropsFile::default();
        for (path, slice) in index.read_each(&paths, Slice::read) {
            let slice = slice??;
            let (Some(members), Some((asset, _))) = (of(&slice, &rows), assets.get(&path)) else {
                continue;
            };
            file.props.push(TownPropRow {
                asset: hex::encode(asset),
                signals: signals.remove(&path).unwrap_or_default(),
                stages: stages.remove(&path).unwrap_or_default(),
                marks: if is_brought_thing(&path) {
                    spawn_marks(&slice.root).map_err(|source| ToolError::SliceScript {
                        path: path.clone(),
                        source,
                    })?
                } else {
                    Vec::new()
                },
                slice: Some(path),
                members: members
                    .iter()
                    .map(|member| Ok(hex::encode(member.encode()?)))
                    .collect::<Result<_, ToolError>>()?,
                lore_title: lore_title(&slice),
                nw_tags: nw_tags(&slice.root),
                tag_off: tag_off(&slice),
                ..TownPropRow::default()
            });
        }
        file.props.sort_by(|a, b| a.slice.cmp(&b.slice));
        Ok(file)
    };
    let mut missing = spawns.missing.clone();
    // a slice of an alias that no slice names itself has no row
    missing.extend(
        brought_out(&object_signals)
            .into_iter()
            .filter(|path| !objects.contains(path)),
    );
    missing.extend(
        named
            .encounters
            .keys()
            .filter(|path| !index.has(path))
            .cloned(),
    );
    let mut report = EncounterSlicesReport {
        missing,
        ..EncounterSlicesReport::default()
    };
    let creatures: Vec<CreatureSignals> = creature_signals
        .into_iter()
        .filter_map(|(slice, signals)| {
            Some(CreatureSignals {
                asset: assets.get(&slice)?.0,
                slice,
                signals,
            })
        })
        .collect();
    report.creatures = creatures.len();
    let files: [(_, _, SliceMembers, _, _, _, _); 2] = [
        (
            ENCOUNTER_ROOTS,
            roots,
            root_members,
            root_signals,
            stages,
            Vec::new(),
            Vec::new(),
        ),
        (
            ENCOUNTER_OBJECTS,
            objects,
            object_members,
            object_signals,
            StagesBySlice::new(),
            creatures,
            gathered,
        ),
    ];
    for (place, (file, paths, of, signals, stages, creatures, gathered)) in
        files.into_iter().enumerate()
    {
        let table = TownPropsFile {
            creatures,
            gathered,
            ..table(paths, of, signals, stages)?
        };
        report.paths[place] = layout.file(file);
        report.rows[place] = table.props.len();
        service_table::write(&table, &report.paths[place])?;
    }
    Ok(report)
}

/// the lore pages that gathering a level object of `world` brings out, with their places
///
/// Observed (build 25810808, `Mount-quest` 130.9 s): the harvest of the beast glyph lock of
/// `lore_tales_of_elysian_wilds_01_01` brought the page `..._01_01_alt` to the lock's place.
/// Observed (`unseal_ancient_glyph` 1781651955782 ms): the unseal of a Brimstone Sands glyph
/// lock brought its page through events for the gatherer alone, so those count here. Observed
/// (the same capture): the page `lore_tales_of_brimstone_sands_13_04` went 9.779 s after its
/// card, as its slice's delayed event (10 s, `m_startDelayOnInit`) triggers its `Destroy`
/// entity; the read that was still open ended with it (3746 14 ms before the delay's end).
fn gathered_pages(index: &PakIndex, world: &WorldFile) -> Result<Vec<GatheredSpawn>, ToolError> {
    let assets = world
        .capitals
        .iter()
        .filter_map(|capital| capital_asset(&capital.slice_asset_id))
        .collect();
    let catalog = index.read(ASSET_CATALOG_ENTRY)?;
    let paths = paths_of(&catalog, &assets).map_err(CollisionError::from)?;
    let wanted: Vec<String> = paths
        .values()
        .filter(|path| path.ends_with(DYNAMIC_SLICE_EXTENSION))
        .cloned()
        .collect();
    let field = lowercase_crc32(GATHERABLE_FIELD).to_be_bytes();
    let gatherables = index.read_each(&wanted, |path, bytes| {
        let bytes = without_azcs(bytes).map_err(|source| DungeonScriptsBuildError::Azcs {
            path: path.to_owned(),
            source,
        })?;
        bytes
            .windows(field.len())
            .any(|window| window == field)
            .then(|| Slice::read(path, bytes))
            .transpose()
    });
    let mut timelines = SliceTimelines::new(PakSlices::new(index));
    let mut slices = PakSlices::new(index);
    // the pages of each gathered slice, with their places in it and when each removes itself
    let mut pages: HashMap<String, Vec<(String, Transform, Option<f32>)>> = HashMap::new();
    for (path, read) in gatherables {
        let Some(slice) = read?? else {
            continue;
        };
        timelines.read(&slice.script)?;
        for (page, _, place) in brought_when_depleted(&slice, &timelines, &mut slices, true)? {
            if !index.has(&page) {
                continue;
            }
            let read_page = Slice::entry(index, &page)?;
            if lore_title(&read_page).is_none() {
                continue;
            }
            timelines.read(&read_page.script)?;
            let gone_s = EventSlice::new(&read_page.root, &read_page.script, &timelines.layers)
                .load_removal_s();
            pages
                .entry(path.clone())
                .or_default()
                .push((page, place, gone_s));
        }
    }
    let mut gathered = Vec::new();
    for capital in &world.capitals {
        let own = capital_asset(&capital.slice_asset_id)
            .and_then(|key| pages.get(paths.get(&key)?.as_str()));
        let (Some(own), Some(id)) = (own, capital_id(&capital.id)) else {
            continue;
        };
        let stands = Transform::placed(
            capital.position,
            capital.rotation,
            capital.scale.unwrap_or(UNSCALED),
        );
        for (page, place, gone_s) in own {
            let at = stands.then(place);
            let Some(turn) = at.quaternion() else {
                continue;
            };
            #[allow(clippy::cast_possible_truncation, reason = "a place and a turn")]
            gathered.push(GatheredSpawn {
                capital: id,
                slice: page.clone(),
                at: at.translation.map(|value| value as f32),
                turn: turn.map(|value| value as f32),
                gone_s: *gone_s,
            });
        }
    }
    gathered.sort_by(|a, b| (a.capital, &a.slice).cmp(&(b.capital, &b.slice)));
    Ok(gathered)
}

/// the pak paths of the creatures of `layout`, whose assets `assets` names, in order
fn creature_slices(
    layout: &ContentLayout,
    assets: &HashMap<String, AssetKey>,
) -> Result<Vec<String>, ToolError> {
    let prefabs = MobPrefabs::load(layout).map_err(CreatureAnimationsError::from)?;
    let shown: HashSet<AssetId> = prefabs
        .iter()
        .filter(|(_, prefab)| !prefab.object)
        .map(|((_, asset), _)| asset)
        .collect();
    let mut paths: Vec<String> = assets
        .iter()
        .filter(|(_, (asset, _))| shown.contains(asset))
        .map(|(path, _)| path.clone())
        .collect();
    paths.sort_unstable();
    Ok(paths)
}

/// where the tagged entity of `slice` stands off its middle; none when it is at the middle or there
/// is none. each of the 278 tagged slices of build 25810808 has one tagged entity; that of
/// `enc_gruntmaster` is 10 m up, that of the hercyne echidna 8 m to the side
fn tag_off(slice: &Slice) -> Option<[f32; 3]> {
    let tagged = slice
        .parts()
        .into_iter()
        .find(|part| !nw_tags(part.element).is_empty())?;
    let off = metres(
        slice
            .script
            .spawned_placement_of(tagged.entity_id)
            .translation,
    );
    off.iter().any(|m| m.abs() > AT_MIDDLE_M).then_some(off)
}

/// The title of the lore note that a player reads on `slice`: its name, as `LoreData` and the
/// client's read request write it.
fn lore_title(slice: &Slice) -> Option<String> {
    let parts = slice_parts(&slice.root);
    parts
        .iter()
        .find(|part| part.class == READING_INTERACTION)?;
    parts
        .iter()
        .filter(|part| part.class == INTERACT_NAME)
        .find_map(|part| part.text("m_name"))
        .map(str::to_owned)
}

/// The first members of a slice; `None` for a slice the table leaves out.
type SliceMembers = fn(&Slice, &Rows) -> Option<Vec<BundleMember>>;

/// The first members of an encounter's root; `None` for a slice without a manager. The root of
/// an encounter that runs at a difficulty has its spawn tag (Observed: no other root sends one);
/// the sim writes the difficulty over it.
fn root_members(slice: &Slice, rows: &Rows) -> Option<Vec<BundleMember>> {
    let components = replicated_components(&slice.root);
    if !components
        .iter()
        .any(|component| component.class == ENCOUNTER_MANAGER)
    {
        return None;
    }
    let tag = components
        .iter()
        .find(|component| component.class == SPAWNER_SETTINGS_TYPE)
        .filter(|_| rows.graded.contains(&slice.path))
        .map(|component| {
            let state = MemberState::Recorded {
                class: SPAWN_TAG_CLASS,
                body: spawn_tag_body(NO_SPAWN_TAG),
            };
            member(component, state)
        });
    let mut members = first_members(&components, None, rows, &rows.vitals);
    members.extend(tag);
    Some(members)
}

/// The first members of a spawned object; `None` for a slice without a place, for a mob and for
/// a mob's spawner (a mob target without vitals or an encounter of its own).
fn object_members(slice: &Slice, rows: &Rows) -> Option<Vec<BundleMember>> {
    let components = replicated_components(&slice.root);
    let has = |class| components.iter().any(|component| component.class == class);
    let spawns_a_mob = rows.mobs.contains(&slice.path) && !has(VITALS) && !has(ENCOUNTER_MANAGER);
    if !has(POSITION) || has(ALC) || spawns_a_mob {
        return None;
    }
    let running = slice.script.entities.iter().find_map(|entity| {
        let manager = entity.manager.as_ref()?;
        (manager.auto_activate && manager.auto_activate_delay_ms == 0)
            .then(|| manager.stages.first().copied())?
    });
    let vitals = rows.level_vitals.get(&slice.path).unwrap_or(&rows.vitals);
    Some(first_members(&components, running, rows, vitals))
}

/// The first members of `components`, whose encounter runs the stage of entity `running` and
/// whose vitals are of `vitals`.
fn first_members(
    components: &[ReplicatedComponent],
    running: Option<u64>,
    rows: &Rows,
    vitals: &RowVitals,
) -> Vec<BundleMember> {
    components
        .iter()
        .filter_map(|component| {
            let state = first_state(component, running, rows, vitals)?;
            Some(member(component, state))
        })
        .collect()
}

fn first_state(
    component: &ReplicatedComponent,
    running: Option<u64>,
    rows: &Rows,
    vitals: &RowVitals,
) -> Option<MemberState> {
    let recorded = |class, body| Some(MemberState::Recorded { class, body });
    match component.class {
        POSITION => Some(MemberState::Position(PositionInTheWorldReplicatedState {
            position: WorldPosition::from_metres(0.0, 0.0, 0.0),
            rotation: Some(Rotation::of_quaternion(NO_TURN)),
            scale: None,
        })),
        ENCOUNTER_MANAGER => recorded(
            MANAGER_CLASS,
            manager_body(running.map_or(STATUS_NOT_STARTED, |_| STATUS_IN_PROGRESS)),
        ),
        ENCOUNTER_STAGE => {
            let mut history = History::default();
            if running == Some(component.entity_id) {
                history.set(STATUS_IN_PROGRESS);
            }
            recorded(STAGE_CLASS, history.body())
        }
        VARIATION_DATA_TYPE => variation(component, &rows.variants),
        VITALS => vitals
            .get(&component.text("m_rowReference")?.to_lowercase())
            .cloned()
            .map(MemberState::Vitals),
        _ => rest_state(component),
    }
}

/// The vitals of an object of each vitals row at `level`, or at the row's own level.
pub(crate) fn object_vitals(tables: &Tables, level: Option<u32>) -> Result<RowVitals, ToolError> {
    let combat = CombatData::from_tables(tables, &CombatRows::default())?;
    let of_row = |row: &str, level: u32| {
        let vitals_id = lowercase_crc32(row);
        let kind = combat.mob_type(vitals_id)?;
        let health = mob_max_health(
            combat.level(level)?.base_max_health,
            kind.health_mod,
            kind.category_health_mod,
        );
        Some(first_vitals(
            VitalsState::creature(health, health, vitals_id, NO_CATEGORY_ID, level),
            VitalsData::alive_since(0),
            kind.card_vitals,
        ))
    };
    Ok(vitals_levels(tables)
        .into_iter()
        .filter_map(|(row, own_level)| {
            let vitals = of_row(&row, level.unwrap_or(own_level))?;
            Some((row, vitals))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::Element;
    use nw_world::dungeon_scripts::StandingMark;
    use nw_world::level_script::{EncounterManager, ScriptEntity, SliceScript, Transform};

    use super::*;
    use crate::ai_data::tests::tag_facet;
    use crate::slice_states::tests::{component, slice};

    const PATH: &str = "slices/test/enc_test.dynamicslice";
    /// The entity id that [`slice`] gives its entity.
    const ENTITY_ID: u64 = 1;

    fn rows(graded: &[&str]) -> Rows {
        let tables = Tables::default();
        Rows {
            variants: VariationRows::from_tables(&tables),
            vitals: RowVitals::new(),
            level_vitals: BTreeMap::new(),
            graded: graded.iter().map(|path| (*path).to_owned()).collect(),
            mobs: BTreeSet::new(),
        }
    }

    fn read(components: Vec<Element>, entities: Vec<ScriptEntity>) -> Slice {
        Slice {
            path: PATH.to_owned(),
            root: slice(true, components),
            script: SliceScript { entities },
        }
    }

    fn encounter() -> Vec<Element> {
        vec![
            component(SPAWNER_SETTINGS_TYPE, 1, Vec::new()),
            component(ENCOUNTER_MANAGER, 2, Vec::new()),
            component(POSITION, 3, Vec::new()),
            component(ENCOUNTER_STAGE, 4, Vec::new()),
        ]
    }

    fn body(members: &[BundleMember], of: u64) -> Option<Vec<u8>> {
        members.iter().find_map(|member| match &member.state {
            MemberState::Recorded { class, body } if *class == of => Some(body.clone()),
            _ => None,
        })
    }

    #[test]
    fn a_tag_off_the_middle_of_its_slice_keeps_its_place() {
        const ROOT: u64 = 9;
        const OUTER: [u8; 16] = [0x5b; 16];
        let of = |fields, off| {
            let entities = vec![
                ScriptEntity {
                    id: ROOT,
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: ENTITY_ID,
                    parent: Some(ROOT),
                    local: Transform {
                        translation: off,
                        ..Transform::default()
                    },
                    ..ScriptEntity::default()
                },
            ];
            tag_off(&read(vec![component(OUTER, 1, fields)], entities))
        };
        let echidna = [0.0, 8.0, 0.0];
        // the game holds the tags in a facet inside the component
        let tagged = || vec![tag_facet("CenterTarget")];
        assert_eq!(of(tagged(), echidna), Some(metres(echidna)));
        assert_eq!(of(tagged(), [0.0; 3]), None);
        assert_eq!(of(Vec::new(), echidna), None);
    }

    // build 25810808
    #[cfg(feature = "local-data")]
    #[test]
    fn the_install_has_the_gruntmaster_s_target_ten_metres_up() {
        const GRUNTMASTER: &str = "slices/encounters/season1/enc_gruntmaster.dynamicslice";
        let index = PakIndex::open(&nw_formats::local_data::game_dir()).expect("paks");
        let slice = Slice::entry(&index, GRUNTMASTER).expect("slice");
        assert_eq!(tag_off(&slice), Some([0.0, 0.0, 10.0]));
    }

    #[test]
    fn the_marks_of_an_encounter_get_rows() {
        const MARK: &str = "slices/test/gm_land.dynamicslice";
        let mut named = Named::default();
        named.encounter(&Encounter {
            slice: PATH.to_owned(),
            marks: vec![StandingMark {
                slice: MARK.to_owned(),
                ..StandingMark::default()
            }],
            ..Encounter::default()
        });
        assert!(named.objects.contains(MARK));
        assert!(named.encounters.contains_key(PATH));
    }

    #[test]
    fn a_root_waits_and_only_a_graded_one_has_a_spawn_tag() {
        let root = read(encounter(), Vec::new());
        let plain = root_members(&root, &rows(&[])).expect("a root");
        assert_eq!(plain.len(), 3);
        assert_eq!(
            body(&plain, MANAGER_CLASS),
            Some(manager_body(STATUS_NOT_STARTED))
        );
        assert_eq!(body(&plain, STAGE_CLASS), Some(History::default().body()));
        let graded = root_members(&root, &rows(&[PATH])).expect("a root");
        assert_eq!(
            body(&graded, SPAWN_TAG_CLASS),
            Some(spawn_tag_body(NO_SPAWN_TAG))
        );
        let no_manager = read(vec![component(POSITION, 3, Vec::new())], Vec::new());
        assert_eq!(root_members(&no_manager, &rows(&[])), None);
    }

    #[test]
    fn an_object_that_activates_at_once_runs_its_first_stage() {
        let manager = |delay| ScriptEntity {
            manager: Some(EncounterManager {
                auto_activate: true,
                auto_activate_delay_ms: delay,
                stages: vec![ENTITY_ID],
                ..EncounterManager::default()
            }),
            ..ScriptEntity::default()
        };
        let status = |delay| {
            let object = read(encounter(), vec![manager(delay)]);
            let members = object_members(&object, &rows(&[])).expect("an object");
            (body(&members, MANAGER_CLASS), body(&members, STAGE_CLASS))
        };
        let mut running = History::default();
        running.set(STATUS_IN_PROGRESS);
        assert_eq!(
            status(0),
            (Some(manager_body(STATUS_IN_PROGRESS)), Some(running.body()))
        );
        assert_eq!(
            status(1),
            (
                Some(manager_body(STATUS_NOT_STARTED)),
                Some(History::default().body())
            )
        );
    }

    #[test]
    fn an_object_has_the_vitals_of_its_spawner_s_level() {
        const ROW: &str = "Test_Barrel";
        const OWN_HEALTH: u32 = 100;
        const LEVEL_HEALTH: u32 = 48;
        let of_health =
            |health| RowVitals::from([(ROW.to_lowercase(), VitalsState::creature_health(health))]);
        let barrel = read(
            vec![
                component(POSITION, 1, Vec::new()),
                component(
                    VITALS,
                    2,
                    vec![Element::with_value(
                        lowercase_crc32("m_rowReference"),
                        ROW.as_bytes().to_vec(),
                    )],
                ),
            ],
            Vec::new(),
        );
        let vitals = |rows: &Rows| {
            object_members(&barrel, rows)
                .expect("an object")
                .into_iter()
                .find_map(|member| match member.state {
                    MemberState::Vitals(vitals) => Some(vitals),
                    _ => None,
                })
        };
        let mut rows = rows(&[]);
        rows.vitals = of_health(OWN_HEALTH);
        assert_eq!(
            vitals(&rows),
            Some(VitalsState::creature_health(OWN_HEALTH))
        );
        rows.level_vitals
            .insert(PATH.to_owned(), of_health(LEVEL_HEALTH));
        assert_eq!(
            vitals(&rows),
            Some(VitalsState::creature_health(LEVEL_HEALTH))
        );
    }

    #[test]
    fn a_mob_and_a_slice_without_a_place_are_no_objects() {
        let place = || component(POSITION, 1, Vec::new());
        let mob = read(vec![place(), component(ALC, 2, Vec::new())], Vec::new());
        assert_eq!(object_members(&mob, &rows(&[])), None);
        let placeless = read(vec![component(ENCOUNTER_STAGE, 2, Vec::new())], Vec::new());
        assert_eq!(object_members(&placeless, &rows(&[])), None);
        let placed = read(vec![place()], Vec::new());
        assert!(object_members(&placed, &rows(&[])).is_some());
        let spawner_rows = Rows {
            mobs: BTreeSet::from([PATH.to_owned()]),
            ..rows(&[])
        };
        assert_eq!(object_members(&placed, &spawner_rows), None);
        let nested = read(
            vec![place(), component(ENCOUNTER_MANAGER, 2, Vec::new())],
            Vec::new(),
        );
        assert!(object_members(&nested, &spawner_rows).is_some());
    }

    /// The note of tarot card 10, which only an encounter leaves.
    #[test]
    fn a_slice_with_a_reading_interaction_names_its_lore_note() {
        const TITLE: &str = "@Topic_17_Nighthaven_Title_03_10";
        let name = || {
            let title = Element::with_value(lowercase_crc32("m_name"), TITLE.as_bytes().to_vec());
            component(INTERACT_NAME, 0, vec![title])
        };
        let note = read(
            vec![name(), component(READING_INTERACTION, 0, Vec::new())],
            Vec::new(),
        );
        assert_eq!(lore_title(&note).as_deref(), Some(TITLE));
        let chest = read(vec![name()], Vec::new());
        assert_eq!(lore_title(&chest), None);
    }
}
