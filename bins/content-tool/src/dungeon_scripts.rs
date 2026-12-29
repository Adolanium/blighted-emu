// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool dungeon-scripts`: the dungeon script file ([`nw_world::dungeon_scripts`],
//! dungeon2 study, run 15) from the game paks and the content bundle.
//!
//! For each instance game mode (`InstanceCatalog`) with a `SlicePath`, its level script slice
//! (`slices/<SlicePath>.dynamicslice`) is placed where a capital of its level names it (the
//! level's `dungeon_script` layer: `slices/dungeon/levelscripts/amrinedungeon` at 780, 674, 134
//! in `nw_dungeon_windsward_00`). Each spawner of the level script that spawns an encounter slice
//! (a slice with an `EncounterManagerComponent`) is an encounter; each that spawns a loot
//! container (a slice with a loot table) is a chest. Every spawn and tracked target of an
//! encounter is resolved to its slices (an alias asset to its entries) and each slice to the mob
//! its spawner slice names (`AIVariantProviderComponent`), whose level 0 is the level of the
//! vitals row (`VitalsLevelVariantData`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use nw_content::Tables;
use nw_content::dungeon_gates::object_child;
use nw_content::instances::InstanceCatalog;
use nw_content::layout::{ContentLayout, DUNGEON_SCRIPTS};
use nw_content::mob_prefabs::{ASSET_ID_LEN, MobPrefabs};
use nw_formats::asset_catalog::{
    ASSET_CATALOG_ENTRY, AssetCatalogError, paths_of, slice_assets_in,
};
use nw_formats::azcs::AzcsError;
use nw_formats::objectstream::{Element, ObjectStreamError, lowercase_crc32, parse_object_stream};
use nw_formats::pak::PakError;
use nw_formats::rigid::{add, scale, sub};
use nw_world::area_levels::{AreaLevels, AreaPostfixes};
use nw_world::camps::{POSITION, VITALS};
use nw_world::capitals::{capital_id, parse_capitals};
use nw_world::collision::{Affine, Geometry, transform_point};
use nw_world::collision_index::shape_bounds;
use nw_world::dungeon_scripts::{
    AliasMob, AreaChoice, AreaRefill, Arena, Chest, Detector, DungeonScripts, DungeonScriptsError,
    EffectArea, Encounter, HazardObject, LevelScript, OPEN_WORLD_LEVEL, ObjectiveSpec,
    RandomizerChoice, Spawn, SpawnRandomizer, SpawnerMember, Stage, StageAction, StageObjective,
    StandingMark, Target, TargetMob, TargetSlice, TimedMob, TriggerArea,
};
use nw_world::effect_areas::prism_mesh;
use nw_world::level_script::{
    Action, AliasSlice, ArenaParts, AssetRef, BossPhaseConfig, DYNAMIC_SLICE_SUFFIX,
    LevelScriptError, ObjectiveKind, ReplicatedKind, ScriptEntity, SliceScript, Spawner,
    SpawnerKind, Transform, VitalsVariant, alias_slices, pak_path, slice_script,
    timeline_asset_layers,
};
use nw_world::metadata::{MetadataRecords, SkipCounts, read_metadata};
use nw_world::prefab_slices::{ALC, GATHERABLE_CONTROLLER};
use nw_world::records::{Capital, PatrolPath};
use nw_world::slice_components::replicated_components;
use nw_world::slice_data::MAX_SPAWN_DEPTH;
use nw_world::slice_triggers::TriggerEvent;
use nw_world::spawner_slices::SpawnerSlice;
use nw_world::territory_areas::LevelTerritoryAreas;

use crate::ai_data::nw_tags;
use crate::boss_marks::BossMark;
use crate::breach_difficulty::{BreachDifficulties, difficulty_cap};
use crate::collision::{PakIndex, detector_volume};
use crate::dungeon_gates::listed_encounters;
use crate::object_scripts::object_encounters;
use crate::random_encounters::held_by_entity;
use crate::roads::without_azcs;
use crate::slice_events::{EventSlice, Happening, event_value};
use crate::spell_volumes::signals::{comes_out, sent_by};
use crate::world::{area_levels, area_postfixes};

const HALF: f32 = 0.5;
/// The pak folder of the catacombs gameplay tiles.
const CATACOMB_TILE_FOLDER: &str = "slices/catacombs/gameplay/tiles/";
/// The folder of the levels' data in the paks.
const COATLICUE_DIR: &str = "sharedassets/coatlicue";
/// The catalog folder that holds every slice (the empty prefix).
const ANY_FOLDER: &str = "";
/// The suffix of a capitals file.
const CAPITALS_SUFFIX: &str = ".capitals.json";
/// The folder of a slice path of the game mode table.
const SLICES_DIR: &str = "slices";
/// The suffix of an alias asset.
const ALIAS_SUFFIX: &str = ".aliasasset";
/// The sub id of an alias asset in the asset catalog (Observed: all 480 of the build).
const ALIAS_SUB_ID: u32 = 0;
/// The marks of a slice's difficulty at the end of its file name (`corruption_swarmer_dt3`,
/// `darkness_hazard_corruption_minor_l2`; Observed in the corrupted breaches' aliases).
const DIFFICULTY_MARKS: [&str; 2] = ["dt", "l"];
/// The mark of a vitals row's difficulty at the end of its id (`Corruption_Swarmer_DT3`).
const ROW_DIFFICULTY_MARK: &str = "_DT";
/// The difficulties of a corrupted breach (Observed: the reward lists name `DT1` to `DT6`).
const FIRST_DIFFICULTY: u32 = 1;
const LAST_DIFFICULTY: u32 = 6;
/// The scale of a capital without one.
const UNIT_SCALE: f32 = 1.0;
/// The suffix of a metadata file.
const METADATA_SUFFIX: &str = ".metadata";
/// The folder of creature slices; spell and targeting slices under it are no creatures.
const CREATURE_DIR: &str = "slices/characters/";
const NOT_CREATURE_DIRS: [&str; 2] = ["/spellslices/", "/targeting/"];
/// Metres within which a level's encounter spawn point (`IsEncounter` in its metadata) is an
/// encounter's: the export writes it at the encounter's place (Observed: the 25 points of
/// `nw_dungeon_windsward_00` lie at 0.0 m from its 5 encounters; best guess for the margin).
const ENCOUNTER_POINT_MATCH_M: f32 = 1.0;
/// The shortest name word [`name_words`] keeps (`bow`, `axe`; two letters such as `dg` or `wb`
/// name a place or an event, no creature).
const MIN_NAME_WORD: usize = 3;
/// Name words of the events, ranks and modes a creature appears in, which many creatures share
/// (`Season_02_EventBoss`, `..._Named`, `..._Trial_Group`): no match of a slice to a point
/// (Inferred).
const EVENT_WORDS: [&str; 13] = [
    "season", "event", "named", "boss", "minion", "spawner", "trial", "quest", "group", "solo",
    "plus", "loc", "elite",
];

/// Failure while building the dungeon script file or the gates file.
#[derive(Debug, thiserror::Error)]
pub enum DungeonScriptsBuildError {
    /// A pak cannot be read.
    #[error(transparent)]
    Pak(#[from] PakError),
    /// An AZCS wrapper cannot be decoded.
    #[error("{path}: {source}")]
    Azcs {
        /// The entry.
        path: String,
        /// Why.
        source: AzcsError,
    },
    /// A slice is not a readable ObjectStream.
    #[error("{path}: {source}")]
    ObjectStream {
        /// The entry.
        path: String,
        /// Why.
        source: ObjectStreamError,
    },
    /// A slice's script cannot be read.
    #[error("{path}: {source}")]
    Script {
        /// The entry.
        path: String,
        /// Why.
        source: LevelScriptError,
    },
    /// The asset catalog cannot be read.
    #[error(transparent)]
    Catalog(#[from] AssetCatalogError),
    /// A metadata file cannot be read.
    #[error("{path}: {source}")]
    Metadata {
        /// The entry.
        path: String,
        /// Why.
        source: nw_world::metadata::MetadataError,
    },
    /// A capitals file is not JSON.
    #[error("{path}: {source}")]
    Capitals {
        /// The entry.
        path: String,
        /// Why.
        source: serde_json::Error,
    },
    /// The file cannot be written or read back.
    #[error(transparent)]
    File(#[from] DungeonScriptsError),
    /// The gates file cannot be written or read back.
    #[error(transparent)]
    Gates(#[from] nw_content::dungeon_gates::DungeonGatesError),
    /// The territory areas file cannot be read.
    #[error(transparent)]
    Areas(#[from] nw_world::territory_areas::TerritoryAreasError),
    /// A pak entry of a zone lacks a part.
    #[error("{path}: the zone has not {part}")]
    Zone {
        /// The entry.
        path: String,
        /// What it lacks.
        part: &'static str,
    },
    /// A data table does not parse.
    #[error("{path}: {source}")]
    Datasheet {
        /// The entry.
        path: String,
        /// Why.
        source: nw_formats::datasheet::DatasheetError,
    },
    /// The file read back is not the one written.
    #[error("{0}: the file read back differs from the one written")]
    Reload(PathBuf),
}

/// The slices a build reads: by pak path, the ObjectStream root (`None` for a path that is no
/// pak entry).
pub trait SliceSource {
    /// The root of the slice or alias asset at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`DungeonScriptsBuildError`] when the entry cannot be read or decoded.
    fn root(&mut self, path: &str) -> Result<Option<Arc<Element>>, DungeonScriptsBuildError>;

    /// The script of the slice at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`DungeonScriptsBuildError`] when the entry cannot be read or decoded.
    fn script(&mut self, path: &str) -> Result<Option<Arc<SliceScript>>, DungeonScriptsBuildError> {
        parsed_script(self, path)
    }

    /// The catalog path of each dynamic slice GUID, when the source has an asset catalog.
    ///
    /// # Errors
    ///
    /// Returns [`DungeonScriptsBuildError`] when the catalog cannot be read.
    fn slice_catalog(
        &mut self,
    ) -> Result<Option<&HashMap<[u8; ASSET_ID_LEN], String>>, DungeonScriptsBuildError> {
        Ok(None)
    }

    /// The pak path of the slice `asset` names: its stored path when that is an entry (or
    /// empty), else the catalog's path of its GUID, else the stored path.
    ///
    /// Observed: a spawner's stored path can be out of date while its GUID is right
    /// (`WorldEvent_SpawnGroup_Single_Master_448598026` names
    /// `slices/pois/ancient/design/enc_worldevent_holdout_setup.dynamicslice`, whose entry is in
    /// the `holdout` folder below it; retail spawned the GUID's asset `a8cf2442...` in
    /// `99a_msq_01b_learnsoulwardens` 180.442 s).
    ///
    /// # Errors
    ///
    /// Returns [`DungeonScriptsBuildError`] when the entry or the catalog cannot be read.
    fn asset_path(&mut self, asset: &AssetRef) -> Result<String, DungeonScriptsBuildError> {
        if asset.path.is_empty() || self.root(&asset.path)?.is_some() {
            return Ok(asset.path.clone());
        }
        Ok(self
            .slice_catalog()?
            .and_then(|catalog| catalog.get(&asset.guid))
            .cloned()
            .unwrap_or_else(|| asset.path.clone()))
    }

    /// The pak path of the alias asset `asset` names: its stored path when that is an entry, else
    /// the catalog's path of its GUID, else the stored path.
    ///
    /// Observed: the hunt master `worldevent_randomencounter_spawner_master_3926997818` stores
    /// `alias_randomencounter_darknesshunt_09fl.aliasasset` without its folder; the other five
    /// masters of the alias store the whole path. Retail stood hunts of it
    /// (`20261202-153729-574`, 8996 1339).
    ///
    /// # Errors
    ///
    /// Returns [`DungeonScriptsBuildError`] when the entry or the catalog cannot be read.
    fn alias_path(&mut self, asset: &AssetRef) -> Result<String, DungeonScriptsBuildError> {
        if self.root(&asset.path)?.is_some() {
            return Ok(asset.path.clone());
        }
        Ok(self
            .alias_of(&asset.guid)?
            .unwrap_or_else(|| asset.path.clone()))
    }

    /// The catalog path of the alias asset `guid`; `None` for a source without an asset catalog.
    ///
    /// # Errors
    ///
    /// Returns [`DungeonScriptsBuildError`] when the catalog cannot be read.
    fn alias_of(
        &mut self,
        _guid: &[u8; ASSET_ID_LEN],
    ) -> Result<Option<String>, DungeonScriptsBuildError> {
        Ok(None)
    }

    /// The mob level of the area at `place` of the level that is built; `None` where no area
    /// gives one.
    fn area_level(&self, _place: [f32; 3]) -> Option<u32> {
        None
    }
}

/// The script of the slice at `path` of `source`, parsed from its root.
fn parsed_script(
    source: &mut (impl SliceSource + ?Sized),
    path: &str,
) -> Result<Option<Arc<SliceScript>>, DungeonScriptsBuildError> {
    let Some(root) = source.root(path)? else {
        return Ok(None);
    };
    slice_script(&root)
        .map(|script| Some(Arc::new(script)))
        .map_err(|source| DungeonScriptsBuildError::Script {
            path: path.to_owned(),
            source,
        })
}

/// The pak entries, read and parsed once each.
pub struct PakSlices<'a> {
    index: &'a PakIndex,
    read: HashMap<String, Option<Arc<Element>>>,
    scripts: HashMap<String, Option<Arc<SliceScript>>>,
    /// The catalog path of each dynamic slice GUID, read at the first stored path that is no
    /// entry.
    catalog: Option<HashMap<[u8; ASSET_ID_LEN], String>>,
    /// The areas of the level that is built and their mob levels; none for an instance.
    areas: Option<(LevelTerritoryAreas, AreaLevels)>,
}

impl<'a> PakSlices<'a> {
    /// The slices of `index`.
    pub fn new(index: &'a PakIndex) -> Self {
        Self {
            index,
            read: HashMap::new(),
            scripts: HashMap::new(),
            catalog: None,
            areas: None,
        }
    }

    /// The catalog path of each dynamic slice GUID (sub id 2) of the paks' asset catalog.
    fn catalog(
        &mut self,
    ) -> Result<&HashMap<[u8; ASSET_ID_LEN], String>, DungeonScriptsBuildError> {
        if self.catalog.is_none() {
            let mut by_guid = HashMap::new();
            for (_, bytes) in self
                .index
                .read_each(&[ASSET_CATALOG_ENTRY.to_owned()], |_, bytes| bytes)
            {
                for (path, (guid, _)) in slice_assets_in(&bytes?, ANY_FOLDER)? {
                    by_guid.insert(guid, path);
                }
            }
            self.catalog = Some(by_guid);
        }
        Ok(self.catalog.get_or_insert_default())
    }
}

impl SliceSource for PakSlices<'_> {
    fn root(&mut self, path: &str) -> Result<Option<Arc<Element>>, DungeonScriptsBuildError> {
        if let Some(known) = self.read.get(path) {
            return Ok(known.clone());
        }
        let mut root = None;
        for (entry, bytes) in self.index.read_each(&[path.to_owned()], |_, bytes| bytes) {
            root = Some(Arc::new(slice_root(&entry, bytes?)?));
        }
        self.read.insert(path.to_owned(), root.clone());
        Ok(root)
    }

    fn script(&mut self, path: &str) -> Result<Option<Arc<SliceScript>>, DungeonScriptsBuildError> {
        if let Some(known) = self.scripts.get(path) {
            return Ok(known.clone());
        }
        let script = parsed_script(self, path)?;
        self.scripts.insert(path.to_owned(), script.clone());
        Ok(script)
    }

    fn slice_catalog(
        &mut self,
    ) -> Result<Option<&HashMap<[u8; ASSET_ID_LEN], String>>, DungeonScriptsBuildError> {
        self.catalog().map(Some)
    }

    fn area_level(&self, place: [f32; 3]) -> Option<u32> {
        let (areas, levels) = self.areas.as_ref()?;
        let [x, y, _] = place;
        levels.level_at(&areas.areas, x, y)
    }

    fn alias_of(
        &mut self,
        guid: &[u8; ASSET_ID_LEN],
    ) -> Result<Option<String>, DungeonScriptsBuildError> {
        let key = (*guid, ALIAS_SUB_ID);
        let mut path = None;
        for (_, bytes) in self
            .index
            .read_each(&[ASSET_CATALOG_ENTRY.to_owned()], |_, bytes| bytes)
        {
            path = paths_of(&bytes?, &HashSet::from([key]))?.remove(&key);
        }
        Ok(path)
    }
}

/// The ObjectStream root of the pak entry `path` of `bytes`.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when the entry is not a readable ObjectStream.
pub(crate) fn slice_root(path: &str, bytes: Vec<u8>) -> Result<Element, DungeonScriptsBuildError> {
    let bytes = without_azcs(bytes).map_err(|source| DungeonScriptsBuildError::Azcs {
        path: path.to_owned(),
        source,
    })?;
    parse_object_stream(&bytes).map_err(|source| DungeonScriptsBuildError::ObjectStream {
        path: path.to_owned(),
        source,
    })
}

/// What a build found and left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DungeonScriptsReport {
    /// Level scripts written (one per script slice; game modes may share one).
    pub levels: usize,
    /// Encounters written.
    pub encounters: usize,
    /// Stages written.
    pub stages: usize,
    /// Spawns written.
    pub spawns: usize,
    /// Chests written.
    pub chests: usize,
    /// Encounters of the open world's spawn groups, of [`Self::encounters`].
    pub open_world_encounters: usize,
    /// Encounters whose spawner entity has spawn rules (an area or a point spawner).
    pub encounters_with_spawner_rules: usize,
    /// Encounters whose spawner entity has a schedule constraint.
    pub encounters_with_schedule: usize,
    /// Encounters of an alias spawner (one per alias slice and spawn point), of
    /// [`Self::encounters`].
    pub grouped_encounters: usize,
    /// Encounters that are choices of an area spawner with players at its locations
    /// ([`AreaChoice`]).
    pub area_encounters: usize,
    /// Mobs of grouped encounters' difficulties that come from a sibling difficulty's row.
    pub sibling_mobs: usize,
    /// Grouped encounters of the open world whose difficulty follows their territory's level.
    pub level_difficulties: usize,
    /// Encounters with a detection volume of a shape this reader places.
    pub detectors: usize,
    /// Encounters whose detection volume's shape is of a kind not read (they keep its radius).
    pub unread_detectors: usize,
    /// Target slices with a mob from their spawner slice.
    pub spawner_mobs: usize,
    /// Target slices without one (creature slices: the sim's prefab table; props).
    pub other_slices: usize,
    /// Spawner mobs whose level is in neither the spawner nor the vitals tables.
    pub levelless_mobs: usize,
    /// Game modes left out: no slice path, no capital of it, or no slice in the paks.
    pub skipped_modes: Vec<String>,
    /// Slice paths named but not in the paks.
    pub missing_slices: Vec<String>,
    /// The file written.
    pub path: PathBuf,
}

/// How deep a spawned slice is followed to its mob: a spawn of an encounter may be a spawner
/// slice that spawns a nested encounter slice whose stage spawns the mob's spawner slice (the
/// storm priest's `..._spawn_minionspawn`, then `..._minionspawn`, then `worldevent_ai_..._minion`).
const NESTED_DEPTH: u32 = 4;
/// The mobs of one spawn of a mob's own spawner slice.
const ONE_MOB: u32 = 1;
/// The weight of a spawner's own slice beside its alias's entries (as an alias entry without a
/// `Percent`).
const DIRECT_SLICE_PERCENT: u32 = 0;
/// The weight of the one slice of an area spawner without an alias.
const WHOLE_PERCENT: u32 = 100;
/// The rotation quaternion (x, y, z, w) of no rotation.
const NO_ROTATION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// The separator of a pak path, and the doubled one of a generated capital's slice name.
const PATH_SEPARATOR: &str = "/";
/// The collision filter of a volume that only a thrown or cast attack meets (Observed: of the
/// level scripts' volumes only the `Target1` of each piece of the season 4 trials' opening
/// puzzle has it).
const ATTACK_FILTER: &str = "AIBossSpellCast";
const DOUBLED_SEPARATOR: &str = "//";
/// The file names of the corrupted breaches' spawn groups start with this (lower case:
/// `Darkness_SpawnGroup_Minor_Master`, `_Major_Master` and their `_Special_` kinds).
const BREACH_GROUP_PREFIX: &str = "darkness_spawngroup_";
/// The file names of the darkness events' spawn slices start with this (lower case): the five
/// Myrkgard events of Shattered Mountain (`Enc_Darkness_Major_Portal_SM_01_Spawn` and the others,
/// placed by the `07sm06_myrkgard_ai_*` capitals), each an area spawner of one event slice of
/// `slices/darkness/events/pois/` (findings `2026-11-13-catacomb-erosion.md` section E2).
const DARKNESS_EVENT_PREFIX: &str = "enc_darkness_";
/// The difficulty of a darkness event (Observed: both Myrkgard portals stood with the core
/// `darkness_core_major_portal_dt6`, `Playthrough_Part_18` near 9767, 9614 and 9869, 9416).
const DARKNESS_EVENT_DIFFICULTY: u32 = 6;
/// The spawn group of Overseer Zane's fight (lower case), the one world event group with this name
/// ending: its spawner spawns `enc_worldevent_overseerzane` (Observed: retail shows Zane at
/// 8608.92, 5314.84).
const OVERSEER_ZANE_GROUP: &str = "enc_worldevent_overseerzane_base_";
/// The file names of the open world's spawn group slices start with one of these (lower case).
const SPAWN_GROUP_PREFIXES: [&str; 6] = [
    "worldevent_",
    "dynamicevent_spawngroup_",
    "worldboss_",
    BREACH_GROUP_PREFIX,
    DARKNESS_EVENT_PREFIX,
    OVERSEER_ZANE_GROUP,
];
/// The file names of the generated point spawner slices start with this (lower case). Observed
/// (build 25810808): of the open world's point spawner capitals, three have a spawner that spawns
/// an encounter slice (one with a manager) itself, and retail runs each as an encounter:
/// - `pointspawner_1wp_stand_2089856656` spawns `enc_worldevent_imhotep`: in recording 658 its
///   root, its four places and its trigger came at 4808, 9364, the place of the capital, and the
///   fight came again 43 s after its end.
/// - `pointspawner_1wp_stand_named_remnant_1992009678` spawns `ai_ef_the_remnant_encounter`: in
///   recording 629 (unix ms 1790527705156) the boss came at 8598.09, 4282.11 and its seven
///   `Inert_Remnant` each at its own `InertSpawn` location, 12.8 to 26.7 m from the boss, and all
///   seven died 66 to 183 ms after the boss (the same places in 11 more recordings). Without the
///   encounter its eight mobs stood as plain mobs on the capital's place (game VM 2026-12-29
///   19:23:15: one hit killed the seven).
/// - `pointspawner_3wp_path_819425903` spawns `ai_ef_ezra_msq2_encounter`: recordings 383, 464,
///   965, 973 and 1014 show its boss at 9514.96, 3989.51, the capital's place.
const POINT_SPAWNER_PREFIX: &str = "pointspawner_";

/// The wanted script path that capital slice name `slice_name` places, if any. A story
/// instance's capital names its script without the slices folder
/// (`Dungeon/MedeaWindsward/MedeaScript` in the open world's `06sw_medea_script` capitals), so
/// the name is tried as it is and under that folder.
fn placed_script(slice_name: &str, wanted: impl Fn(&str) -> bool) -> Option<String> {
    let bare = capital_script_path(slice_name);
    let in_slices = format!("{SLICES_DIR}/{bare}");
    [bare, in_slices].into_iter().find(|script| wanted(script))
}

/// The pak path of the slice a capital names: a level script capital names it without its
/// extension (`Dungeon/LevelScripts/AmrineDungeon`), a generated one with it and with a doubled
/// separator (`CoatGen\\\\efc337e6\\WorldEvent_SpawnGroup_Single_Master_3815808514.dynamicslice`).
fn capital_script_path(slice_name: &str) -> String {
    let path = pak_path(slice_name).replace(DOUBLED_SEPARATOR, PATH_SEPARATOR);
    if path.ends_with(DYNAMIC_SLICE_SUFFIX) {
        path
    } else {
        format!("{path}{DYNAMIC_SLICE_SUFFIX}")
    }
}

/// Whether the slice at `path` is a corrupted breach spawn group: the only spawn groups whose
/// alias spawner's encounters the file holds (the alias spawners of other levels and world
/// events are left out: no retail capture of theirs was studied).
fn is_breach_group(path: &str) -> bool {
    file_name(path).starts_with(BREACH_GROUP_PREFIX)
}

/// Whether the slice at `path` spawns a darkness event ([`DARKNESS_EVENT_PREFIX`]).
fn is_darkness_event(path: &str) -> bool {
    file_name(path).starts_with(DARKNESS_EVENT_PREFIX)
}

/// Whether `path` is a catacombs gameplay tile: its alias slots (`EncounterNamedEnemy`,
/// `EncounterBoss`, `EncounterHazard`, `Hallway`) spawn one of their entries per run (Observed:
/// `CATACOMBS2` shows `dg_enc_catacombs_namedenemy_werebeast` and `_warden`, two entries of
/// `catacombs_gameplay_tile_namedenemy.aliasasset`, in two named rooms) at the slot's
/// own place (Observed: the ten catacombs captures hold 273 mobs of `tile1_c`, `tile2_c`,
/// `tile3_c` and their `a` variants, whose slots stand 8 to 12 m beside the middle of the tile;
/// none starts within 2 m of that middle).
fn is_catacomb_tile(path: &str) -> bool {
    path.starts_with(CATACOMB_TILE_FOLDER)
}

/// The file name of the pak path `path`.
pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether the slice at `path` is a generated point spawner ([`POINT_SPAWNER_PREFIX`]).
fn is_point_spawner(path: &str) -> bool {
    file_name(path).starts_with(POINT_SPAWNER_PREFIX)
}

/// Whether a spawner of the slice at `path` spawns an encounter slice (one with a manager) itself.
/// A slice that is not in `source` spawns none, and is not counted as missing: of the point
/// spawner capitals most name no slice of the paks.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a slice cannot be read.
fn spawns_encounter(
    source: &mut impl SliceSource,
    path: &str,
) -> Result<bool, DungeonScriptsBuildError> {
    let Some(script) = source.script(path)? else {
        return Ok(false);
    };
    for spawned in script
        .entities
        .iter()
        .filter_map(|entity| entity.spawner.as_ref()?.slice.as_ref())
    {
        let spawned_path = source.asset_path(spawned)?;
        if source
            .script(&spawned_path)?
            .is_some_and(|spawned_script| spawned_script.manager().is_some())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The place of every group capital of the open world, as (slice path, placement): each spawn
/// group ([`is_spawn_group`]) and each point spawner that spawns an encounter
/// ([`POINT_SPAWNER_PREFIX`]).
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a capitals file or a slice cannot be read.
pub(crate) fn open_world_groups(
    index: &PakIndex,
    source: &mut impl SliceSource,
) -> Result<Vec<(String, Transform)>, DungeonScriptsBuildError> {
    let mut groups = Vec::new();
    let candidates = script_placements(index, OPEN_WORLD_LEVEL, |path| {
        is_spawn_group(path) || is_point_spawner(path)
    })?;
    for (path, placement) in candidates {
        if is_spawn_group(&path) || spawns_encounter(source, &path)? {
            groups.push((path, placement));
        }
    }
    Ok(groups)
}

/// The file names of the open world's named world event spawn groups start and end so (lower
/// case): `Enc_WorldEvent_LakesideFarm_LostAttack_SpawnGroup`, the Preiddeu Farms defence event
/// "Sneed's Revenge" (Observed, build 25810808: of the open world's capitals, eight kinds start
/// with `Enc_WorldEvent_`; this and [`OVERSEER_ZANE_GROUP`] are the spawn groups among them).
/// Without it the event never ran, and its spawn group's encounter spawns stood as plain mobs:
/// Farmer Sneed came back at his spawn 62 s after each kill (game VM 2026-11-29 21:42:20 and
/// 21:43:22), where no retail capture shows a mob at that spawn. Its capital names it without the
/// slices folder, where the slice is (`slices/worldevents/monarchsbluffs/lakesidefarm/`).
const NAMED_EVENT_GROUP_PREFIX: &str = "enc_worldevent_";
const NAMED_EVENT_GROUP_SUFFIX: &str = "_spawngroup.dynamicslice";

/// The folders below [`SLICES_DIR`] of the event spawners that wait for players at locations of
/// their own: the loot goblins (15, 10 of them named without the slices folder by their capital),
/// Stinky and the mega turkeys. Observed (retail captures): the goblins stood on their locations
/// only (0.0 to 1.2 m at 7488 3876, 6242 7526, 11498 2952 and 12889 7151, 4.9 m at 9690 9192). In
/// 25 visits within 40 m of the own place of 7 spawners none stood there; the spawner at 6242 7526
/// has a location on its own place, and there one did.
const WAITING_EVENT_FOLDERS: [&str; 2] = [
    "worldevents/rewardingexploration/",
    "worldevents/holiday/turkeyterror/",
];

/// Whether the slice at `path` is a spawn group of the open world.
pub(crate) fn is_spawn_group(path: &str) -> bool {
    let file = file_name(path);
    let named_event = file.starts_with(NAMED_EVENT_GROUP_PREFIX)
        && file.ends_with(NAMED_EVENT_GROUP_SUFFIX)
        && is_in_slices(path);
    let without_folder = WAITING_EVENT_FOLDERS
        .iter()
        .any(|folder| path.starts_with(folder));
    named_event
        || (!without_folder
            && SPAWN_GROUP_PREFIXES
                .iter()
                .any(|prefix| file.starts_with(prefix)))
}

/// The file name start of a key arena of the open world. Observed: the world file holds two
/// capitals of such a slice, both `enc_arena_angryearth_spriggan_00_c`.
const ARENA_PREFIX: &str = "enc_arena_";

/// Whether the slice at `path` is a key arena.
fn is_arena(path: &str) -> bool {
    file_name(path).starts_with(ARENA_PREFIX)
}

/// The file name starts of the open world encounters that a capital places by themselves, with no
/// spawn group round them, and that retail runs. Observed for the fungi round a lost memory: the
/// world file places one at (2471.29, 4581.92), and 5 of 1,476 retail recordings hold its six
/// fungi there, each within 0.05 m of its spawn location in the slice.
const LONE_ENCOUNTER_PREFIXES: [&str; 1] = ["enc_worldevent_sporepuff"];

/// Whether `path` is in the slices folder. A capital may name a slice without that folder, where no
/// file is.
fn is_in_slices(path: &str) -> bool {
    path.strip_prefix(SLICES_DIR)
        .is_some_and(|rest| rest.starts_with(PATH_SEPARATOR))
}

/// Whether the slice at `path` is an encounter that a capital places by itself.
fn is_lone_encounter(path: &str) -> bool {
    let file = file_name(path);
    is_in_slices(path)
        && LONE_ENCOUNTER_PREFIXES
            .iter()
            .any(|prefix| file.starts_with(prefix))
}

/// The pak path of a game mode's `SlicePath` (`Dungeon/LevelScripts/AmrineDungeon`).
pub fn script_slice_path(slice_path: &str) -> String {
    pak_path(&format!("{SLICES_DIR}/{slice_path}{DYNAMIC_SLICE_SUFFIX}"))
}

/// Whether `path` is a capitals file of level `folder`.
fn is_capitals_of(path: &str, folder: &str) -> bool {
    path.starts_with(&format!("{COATLICUE_DIR}/{folder}/")) && path.ends_with(CAPITALS_SUFFIX)
}

/// A capital of a level whose slice is a level script.
pub(crate) struct ScriptCapital {
    /// The pak path of its slice.
    pub(crate) script: String,
    /// Its GUID text.
    pub(crate) guid: String,
    /// Its slice asset id text.
    pub(crate) asset: String,
    /// Its place.
    pub(crate) place: Transform,
}

/// The folders of the levels that have capitals.
pub(crate) fn capital_levels(index: &PakIndex) -> BTreeSet<String> {
    let levels = format!("{COATLICUE_DIR}/");
    index
        .paths(|path| path.starts_with(&levels) && path.ends_with(CAPITALS_SUFFIX))
        .iter()
        .filter_map(|path| path.strip_prefix(&levels)?.split_once(PATH_SEPARATOR))
        .map(|(folder, _)| folder.to_owned())
        .collect()
}

/// The place of every capital of level `folder` whose slice is a level script of `wanted`, as
/// (script path, placement).
pub(crate) fn script_placements(
    index: &PakIndex,
    folder: &str,
    wanted: impl Fn(&str) -> bool,
) -> Result<Vec<(String, Transform)>, DungeonScriptsBuildError> {
    Ok(script_capitals(index, folder, wanted)?
        .into_iter()
        .map(|capital| (capital.script, capital.place))
        .collect())
}

/// The capitals of level `folder` whose slice is a level script of `wanted`.
pub(crate) fn script_capitals(
    index: &PakIndex,
    folder: &str,
    wanted: impl Fn(&str) -> bool,
) -> Result<Vec<ScriptCapital>, DungeonScriptsBuildError> {
    let paths = index.paths(|path| is_capitals_of(path, folder));
    let mut found = Vec::new();
    for (path, bytes) in index.read_each(&paths, |_, bytes| bytes) {
        let bytes = without_azcs(bytes?).map_err(|source| DungeonScriptsBuildError::Azcs {
            path: path.clone(),
            source,
        })?;
        let capitals = parse_capitals(&bytes)
            .map_err(|source| DungeonScriptsBuildError::Capitals { path, source })?;
        for capital in capitals {
            if let Some(script) = placed_script(&capital.slice_name, &wanted) {
                found.push(ScriptCapital {
                    script,
                    guid: capital.id,
                    asset: capital.slice_asset_id,
                    place: Transform::placed(
                        capital.position,
                        capital.rotation,
                        capital.scale.unwrap_or(UNIT_SCALE),
                    ),
                });
            }
        }
    }
    Ok(found)
}

/// An open world encounter slice that no spawn group and no capital places by itself, at the place
/// of its retail root.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RetailPlacement {
    /// The name the encounter takes (its slice's root entity).
    name: &'static str,
    /// The slice's pak path.
    slice: &'static str,
    /// The retail root's place (world metres).
    position: [f32; 3],
    /// The retail root's yaw (degrees counter-clockwise).
    yaw_deg: f32,
}

/// The retail-placed encounters (Observed): the stronghold siren's root group came at 4558.190 s
/// of `Playthrough_Part_18` with a dynamic `GdeRef` at x 11490.633, y 2738.5813 and the raw height
/// 4606 (47.594 m), with no rotation (yaw 0). A capital places a siren spawner at that very place;
/// it spawns `enc_worldevent_siege_siren_container`, and that spawns this encounter. The spawner's
/// file name starts with `rw_worldevent_`, which is no spawn group ([`is_spawn_group`]).
const RETAIL_PLACED_ENCOUNTERS: [RetailPlacement; 1] = [RetailPlacement {
    name: "Enc_WorldEvent_Stronghold_Siren",
    slice: "slices/worldevents/elite_stronghold_siege/siren/enc_worldevent_stronghold_siren.dynamicslice",
    position: [11_490.633, 2_738.581_3, 47.594],
    yaw_deg: 0.0,
}];

/// The encounter of `placement`; `None` when its slice is not in the paks or holds no
/// encounter manager.
fn retail_placed_encounter(
    source: &mut impl SliceSource,
    placement: &RetailPlacement,
    mobs: MobSources<'_>,
    points: &[EncounterPoint],
    report: &mut DungeonScriptsReport,
) -> Result<Option<Encounter>, DungeonScriptsBuildError> {
    let Some(script) = read_script(source, placement.slice, &mut report.missing_slices)? else {
        return Ok(None);
    };
    if script.manager().is_none() {
        return Ok(None);
    }
    let half_yaw = placement.yaw_deg.to_radians() / 2.0;
    let placed = Transform::placed(
        placement.position,
        [0.0, 0.0, half_yaw.sin(), half_yaw.cos()],
        UNIT_SCALE,
    );
    let spawned = (placement.name, placement.slice, &*script, placed);
    lone_encounter(source, spawned, mobs, points, report).map(Some)
}

/// The encounter of `script` (the slice at the given path) at a place, under a name, that no
/// spawner of a level script spawns.
fn lone_encounter(
    source: &mut impl SliceSource,
    (name, slice, script, placed): (&str, &str, &SliceScript, Transform),
    mobs: MobSources<'_>,
    points: &[EncounterPoint],
    report: &mut DungeonScriptsReport,
) -> Result<Encounter, DungeonScriptsBuildError> {
    let entity = ScriptEntity {
        name: name.to_owned(),
        ..ScriptEntity::default()
    };
    build_encounter(
        source,
        mobs,
        report,
        (&entity, slice, script, placed),
        points,
    )
}

/// The encounter that `capital` places by itself; `None` when its slice is not in the paks or holds
/// no encounter manager.
fn capital_encounter(
    source: &mut impl SliceSource,
    capital: &ScriptCapital,
    mobs: MobSources<'_>,
    points: &[EncounterPoint],
    report: &mut DungeonScriptsReport,
) -> Result<Option<Encounter>, DungeonScriptsBuildError> {
    let Some(script) = read_script(source, &capital.script, &mut report.missing_slices)? else {
        return Ok(None);
    };
    let Some((root, _)) = script.manager() else {
        return Ok(None);
    };
    let spawned = (
        root.name.as_str(),
        capital.script.as_str(),
        &*script,
        capital.place,
    );
    lone_encounter(source, spawned, mobs, points, report).map(Some)
}

/// The key arena of `capital`; `None` when its slice is not in the paks or holds no whole arena.
fn arena_encounter(
    source: &mut impl SliceSource,
    capital: &ScriptCapital,
    mobs: MobSources<'_>,
    points: &[EncounterPoint],
    report: &mut DungeonScriptsReport,
) -> Result<Option<Encounter>, DungeonScriptsBuildError> {
    let Some(script) = read_script(source, &capital.script, &mut report.missing_slices)? else {
        return Ok(None);
    };
    let Some(arena) = arena_of(&script, capital) else {
        return Ok(None);
    };
    let name = script
        .entity(arena.main_entity)
        .map_or("", |root| root.name.as_str());
    let spawned = (name, capital.script.as_str(), &*script, capital.place);
    let encounter = lone_encounter(source, spawned, mobs, points, report)?;
    Ok(Some(Encounter {
        arena: Some(arena),
        ..encounter
    }))
}

/// The key arena part of `script` where `capital` places it.
fn arena_of(script: &SliceScript, capital: &ScriptCapital) -> Option<Arena> {
    let (root, _) = script.manager()?;
    let ArenaParts {
        component_id,
        interact,
        key_wait,
        bounds,
        activation,
        exit,
    } = root.arena?;
    let place = |entity: u64| capital.place.then(&script.placement_of(entity));
    let volume = |entity: u64| {
        Some(Detector {
            shape: script.entity(entity)?.shape.clone()?,
            place: affine_of(&place(entity)),
        })
    };
    let exit = place(exit);
    #[allow(clippy::cast_possible_truncation, reason = "degrees")]
    let exit_yaw_deg = exit.yaw_degrees() as f32;
    Some(Arena {
        capital: capital_id(&capital.guid)?,
        main_entity: root.id,
        component_id,
        component: root.component_of(&ReplicatedKind::Arena)?,
        manager: root.component_of(&ReplicatedKind::Manager)?,
        stages: script
            .entities
            .iter()
            .filter(|entity| entity.stage.is_some())
            .map(|entity| entity.component_of(&ReplicatedKind::Stage))
            .collect::<Option<Vec<_>>>()?,
        key_wait,
        interact: position_of(&place(interact)),
        interact_component: script
            .entity(interact)?
            .component_of(&ReplicatedKind::Interact)?,
        bounds: volume(bounds)?,
        activation: volume(activation)?,
        exit: position_of(&exit),
        exit_yaw_deg,
    })
}

/// The level of each vitals row (`VitalsLevelVariantData`), by lower-case id.
pub fn vitals_levels(tables: &Tables) -> HashMap<String, u32> {
    tables
        .vitals_level_variant_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let level = u32::try_from(row.level?).ok()?;
            Some((row.vitals_id.to_lowercase(), level))
        })
        .collect()
}

/// The `Family` of each `VitalsBaseData` row that names one, by lower-case vitals id.
pub fn vitals_families(tables: &Tables) -> HashMap<String, String> {
    tables
        .vitals_base_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let family = row.family.as_ref().filter(|family| !family.is_empty())?;
            Some((row.vitals_id.to_lowercase(), family.clone()))
        })
        .collect()
}

/// A mob that a level's metadata lists for an encounter (`IsEncounter`): the export resolves the
/// encounters' creature slices to their vitals rows there.
#[derive(Debug, Clone, PartialEq)]
pub struct EncounterPoint {
    /// The vitals row id.
    pub vitals_id: String,
    /// The level.
    pub level: u32,
    /// The encounter's place.
    pub position: [f32; 3],
}

/// The vitals row id of each lower-case id CRC.
fn vitals_names(tables: &Tables) -> HashMap<u32, String> {
    let base = tables
        .vitals_base_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| row.vitals_id.clone());
    let variants = tables
        .vitals_level_variant_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| row.vitals_id.clone());
    base.chain(variants)
        .map(|id| (lowercase_crc32(&id), id))
        .collect()
}

/// The encounter mobs of the metadata files of level `folder`, once each.
fn encounter_points(
    index: &PakIndex,
    folder: &str,
    names: &HashMap<u32, String>,
) -> Result<Vec<EncounterPoint>, DungeonScriptsBuildError> {
    let paths = index.paths(|path| {
        path.starts_with(&format!("{COATLICUE_DIR}/{folder}/")) && path.ends_with(METADATA_SUFFIX)
    });
    let mut records = MetadataRecords::default();
    let mut skipped = SkipCounts::default();
    for (path, bytes) in index.read_each(&paths, |_, bytes| bytes) {
        let bytes = without_azcs(bytes?).map_err(|source| DungeonScriptsBuildError::Azcs {
            path: path.clone(),
            source,
        })?;
        let root = parse_object_stream(&bytes).map_err(|source| {
            DungeonScriptsBuildError::ObjectStream {
                path: path.clone(),
                source,
            }
        })?;
        read_metadata(&root, &mut records, &mut skipped)
            .map_err(|source| DungeonScriptsBuildError::Metadata { path, source })?;
    }
    let mut points: Vec<EncounterPoint> = Vec::new();
    for spawn in records.vitals.iter().filter(|spawn| spawn.is_encounter) {
        let Some(vitals_id) = names.get(&spawn.vitals_id) else {
            continue;
        };
        let point = EncounterPoint {
            vitals_id: vitals_id.clone(),
            level: spawn.level,
            position: spawn.position,
        };
        if !points.contains(&point) {
            points.push(point);
        }
    }
    Ok(points)
}

/// Gives the creature slices of `encounter` without a mob the free encounter points of its place
/// (those whose vitals rows none of its spawner slices name) by their names: each pair of a
/// slice and a point scores the weights of the name words they share ([`name_words`]; a word
/// weighs one over the number of free points that hold it, so a word of one point counts most),
/// over the point's word count; the best pairs go first, each slice and point once, and a slice
/// that shares no word with a free point gets none. Observed: the export writes one point per
/// directly spawned creature with its vitals row only, no slice, and a pick in target order
/// gave open world alias entries the row of a neighbour entry or of another encounter at the
/// same place (`corrupted_legion_sagittarii_crassus` as `WB_Dynasty_Empress`,
/// `wb_evil_knight_great_axe_firevariant` as `WB_Brute_Cutlass_AdmiralBrute_BerserkerMinion`).
/// Inferred: the match by name words (no retail capture shows these assets).
///
/// A creature slice with a vitals row of its own that no point of the place names takes a free
/// point too, when the mob prefab file holds that slice with the point's row. Observed: a
/// Reekwater encounter spawns the slice of the row `Skeleton_Archer`, and the level lists
/// `Skeleton_Archer_DG_Reekwater_00` at its place.
///
/// Only a slice that can make a creature takes a point: a slice with neither a creature vitals
/// component nor a spawner is a place marker (`stag_spawn_loc`, `staff_barrier_spawn_loc`,
/// `isabella_dynastyshipyard_stage2_mark`, `mammoth_open_world_force_remover`,
/// `bossspawner_pg_bow`: one entity with only its transform), and the points that went to them
/// were their neighbours' rows.
fn assign_creatures(encounter: &mut Encounter, points: &[EncounterPoint], bodies: &SliceBodies) {
    let named: Vec<String> = encounter
        .targets
        .iter()
        .flat_map(|target| &target.slices)
        .filter_map(|slice| slice.mob.as_ref())
        .map(|mob| mob.vitals_id.to_lowercase())
        .collect();
    let place = encounter.position;
    let here: Vec<&EncounterPoint> = points
        .iter()
        .filter(|point| {
            point
                .position
                .iter()
                .zip(place)
                .all(|(a, b)| (a - b).abs() <= ENCOUNTER_POINT_MATCH_M)
        })
        .collect();
    let near: HashSet<String> = here
        .iter()
        .map(|point| point.vitals_id.to_lowercase())
        .collect();
    let free: Vec<(&EncounterPoint, Vec<String>)> = here
        .into_iter()
        .filter(|point| !named.contains(&point.vitals_id.to_lowercase()))
        .map(|point| (point, name_words(&point.vitals_id)))
        .collect();
    let holders = |word: &String| {
        free.iter()
            .filter(|(_, words)| words.contains(word))
            .count()
    };
    let mut slices: Vec<&mut TargetSlice> = encounter
        .targets
        .iter_mut()
        .flat_map(|target| &mut target.slices)
        .filter(|slice| {
            let open = slice.mob.as_ref().is_none_or(|mob| {
                bodies.own_rows.contains_key(&slice.path)
                    && !near.contains(&mob.vitals_id.to_lowercase())
            });
            open && is_creature(&slice.path) && bodies.can_spawn.contains(&slice.path)
        })
        .collect();
    let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
    for (slice_index, slice) in slices.iter().enumerate() {
        let stem = slice
            .path
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_suffix(DYNAMIC_SLICE_SUFFIX))
            .unwrap_or_default();
        let words = name_words(stem);
        let own_rows = slice
            .mob
            .as_ref()
            .and_then(|_| bodies.own_rows.get(&slice.path));
        for (point_index, (point, point_words)) in free.iter().enumerate() {
            if own_rows.is_some_and(|rows| !rows.contains(&lowercase_crc32(&point.vitals_id))) {
                continue;
            }
            let shared: f64 = point_words
                .iter()
                .filter(|word| words.contains(word))
                .map(|word| 1.0 / f64::from(u32::try_from(holders(word)).unwrap_or(u32::MAX)))
                .sum();
            if shared > 0.0 {
                let count = f64::from(u32::try_from(point_words.len()).unwrap_or(u32::MAX));
                pairs.push((shared / count, slice_index, point_index));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut slice_done = vec![false; slices.len()];
    let mut point_done = vec![false; free.len()];
    for (_, slice_index, point_index) in pairs {
        if slice_done[slice_index] || point_done[point_index] {
            continue;
        }
        slice_done[slice_index] = true;
        point_done[point_index] = true;
        let point = free[point_index].0;
        slices[slice_index].mob = Some(TargetMob {
            vitals_id: point.vitals_id.clone(),
            category_id: String::new(),
            level: point.level,
            buckets: None,
        });
    }
}

/// The words of a slice file name or vitals id that can tell two creatures apart: its parts
/// between `_`, `-` and a lower to upper case change (`AdmiralBrute`), and a part of more than
/// one such piece also whole (`MegaTurkey` is also `megaturkey`, the slice `megaturkey`'s one
/// word), of at least [`MIN_NAME_WORD`] letters, in lower case, without digits, once each and
/// none of [`EVENT_WORDS`].
fn name_words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for part in name.split(['_', '-']) {
        let mut word = String::new();
        let mut last_lower = false;
        let mut pieces = 0_usize;
        for c in part.chars() {
            if c.is_ascii_uppercase() && last_lower && !word.is_empty() {
                words.push(std::mem::take(&mut word));
                pieces += 1;
            }
            last_lower = c.is_ascii_lowercase();
            word.push(c.to_ascii_lowercase());
        }
        words.push(word);
        if pieces > 0 {
            words.push(part.to_ascii_lowercase());
        }
    }
    let mut seen = HashSet::new();
    words.retain(|word| seen.insert(word.clone()));
    words.retain(|word| {
        word.len() >= MIN_NAME_WORD
            && !word.chars().any(|c| c.is_ascii_digit())
            && !EVENT_WORDS.contains(&word.as_str())
    });
    words
}

/// Whether `path` is a creature slice.
fn is_creature(path: &str) -> bool {
    path.starts_with(CREATURE_DIR) && !NOT_CREATURE_DIRS.iter().any(|dir| path.contains(dir))
}

/// One instance level script placed in its level.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedScript {
    /// The level folder.
    pub(crate) folder: String,
    /// The level script's pak path.
    pub(crate) script: String,
    /// Where a capital of the level places it.
    pub(crate) placement: Transform,
    /// The GUID text of that capital.
    pub(crate) capital: String,
    /// The game modes that run it.
    pub(crate) modes: Vec<String>,
}

/// The level script of every instance game mode of `tables` (`InstanceCatalog`, its
/// `SlicePath`) that a capital of its level places, once per script; the modes without a slice
/// path or a capital go to `skipped`.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a capitals file cannot be read.
pub(crate) fn placed_scripts(
    index: &PakIndex,
    tables: &Tables,
    skipped: &mut Vec<String>,
) -> Result<Vec<PlacedScript>, DungeonScriptsBuildError> {
    let catalog = InstanceCatalog::from_tables(tables);
    let slice_paths: HashMap<&str, &str> = tables
        .game_mode_map_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| Some((row.game_mode_id.as_str(), row.slice_path.as_deref()?)))
        .collect();
    // Level folder → script path → game modes.
    let mut wanted: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for mode in catalog.modes() {
        match slice_paths.get(mode.id.as_str()) {
            Some(slice) => wanted
                .entry(mode.map.folder.clone())
                .or_default()
                .entry(script_slice_path(slice))
                .or_default()
                .push(mode.id.clone()),
            None => skipped.push(mode.id.clone()),
        }
    }
    let mut placed = Vec::new();
    for (folder, by_script) in wanted {
        let scripts_here: Vec<String> = by_script.keys().cloned().collect();
        let capitals = script_capitals(index, &folder, |script| {
            scripts_here.iter().any(|known| known == script)
        })?;
        for (script, modes) in by_script {
            match capitals.iter().find(|capital| capital.script == script) {
                Some(capital) => placed.push(PlacedScript {
                    folder: folder.clone(),
                    script,
                    placement: capital.place,
                    capital: capital.guid.clone(),
                    modes,
                }),
                None => skipped.extend(modes),
            }
        }
    }
    Ok(placed)
}

/// Builds the dungeon script file of `tables` from the paks of `index` into `layout`.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a pak entry cannot be read or decoded, or the file
/// cannot be written or reads back other.
pub fn build_dungeon_scripts(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<DungeonScriptsReport, DungeonScriptsBuildError> {
    let tables_of_mobs = mob_tables(tables, layout);
    let levels = &tables_of_mobs.levels;
    let names = vitals_names(tables);
    let mobs = tables_of_mobs.sources();
    let mut report = DungeonScriptsReport::default();
    let mut slices = PakSlices::new(index);
    let mut scripts = DungeonScripts::default();
    let mut points_of: HashMap<String, Vec<EncounterPoint>> = HashMap::new();
    for placed in placed_scripts(index, tables, &mut report.skipped_modes)? {
        if !points_of.contains_key(&placed.folder) {
            let points = encounter_points(index, &placed.folder, &names)?;
            points_of.insert(placed.folder.clone(), points);
        }
        let points = points_of.get(&placed.folder).map_or(&[][..], Vec::as_slice);
        let Some(mut level) = build_level(
            &mut slices,
            &placed.script,
            placed.placement,
            mobs,
            points,
            &mut report,
        )?
        else {
            report.skipped_modes.extend(placed.modes);
            continue;
        };
        level.level.clone_from(&placed.folder);
        report.levels += 1;
        for mode in placed.modes {
            scripts.game_modes.insert(mode, level.clone());
        }
    }
    let points = encounter_points(index, OPEN_WORLD_LEVEL, &names)?;
    let difficulties = BreachDifficulties::read(index, &mut slices, layout)?;
    slices.areas = Some((
        LevelTerritoryAreas::load(layout, OPEN_WORLD_LEVEL)?,
        area_levels(tables),
    ));
    let mut open_world = LevelScript {
        level: OPEN_WORLD_LEVEL.to_owned(),
        ..LevelScript::default()
    };
    for (script, placement) in open_world_groups(index, &mut slices)? {
        let Some(mut group) =
            build_level(&mut slices, &script, placement, mobs, &points, &mut report)?
        else {
            continue;
        };
        if is_darkness_event(&script) {
            for encounter in &mut group.encounters {
                encounter.difficulty = Some(DARKNESS_EVENT_DIFFICULTY);
            }
        }
        if is_breach_group(&script) {
            let cap = slices.root(&script)?.as_deref().and_then(difficulty_cap);
            for encounter in &mut group.encounters {
                encounter.level_difficulty = difficulties.of(encounter.position, cap);
                report.level_difficulties += usize::from(encounter.level_difficulty.is_some());
            }
        }
        open_world.encounters.extend(group.encounters);
        open_world.chests.extend(group.chests);
    }
    for placement in &RETAIL_PLACED_ENCOUNTERS {
        let placed = open_world
            .encounters
            .iter()
            .any(|encounter| encounter.slice == placement.slice);
        if placed {
            continue;
        }
        if let Some(encounter) =
            retail_placed_encounter(&mut slices, placement, mobs, &points, &mut report)?
        {
            open_world.encounters.push(encounter);
        }
    }
    for capital in script_capitals(index, OPEN_WORLD_LEVEL, is_arena)? {
        if let Some(arena) = arena_encounter(&mut slices, &capital, mobs, &points, &mut report)? {
            open_world.encounters.push(arena);
        }
    }
    for capital in script_capitals(index, OPEN_WORLD_LEVEL, is_lone_encounter)? {
        if let Some(encounter) =
            capital_encounter(&mut slices, &capital, mobs, &points, &mut report)?
        {
            open_world.encounters.push(encounter);
        }
    }
    fill_grouped_encounters(&mut open_world.encounters, levels, &mut report);
    report.open_world_encounters = open_world.encounters.len();
    scripts
        .game_modes
        .insert(OPEN_WORLD_LEVEL.to_owned(), open_world);
    let path = layout.file(DUNGEON_SCRIPTS);
    scripts.write(&path)?;
    if DungeonScripts::load(layout)? != scripts {
        return Err(DungeonScriptsBuildError::Reload(path));
    }
    report.path = path;
    Ok(report)
}

/// The vitals ids that each creature slice asset shows.
pub type CreatureRows = HashMap<[u8; ASSET_ID_LEN], HashSet<u32>>;

/// The tables a [`MobSources`] borrows ([`mob_tables`]).
#[derive(Debug, Clone, Default)]
pub struct MobTables {
    /// The level of each vitals row ([`vitals_levels`]).
    pub levels: HashMap<String, u32>,
    /// The family of each vitals row ([`vitals_families`]).
    pub families: HashMap<String, String>,
    /// The creature slices of the mob prefab file, objects left out
    /// ([`nw_content::mob_prefabs::MobPrefab::object`]).
    pub creatures: CreatureRows,
    /// The `GatherableEntryID` of each variation row, by lower-case table id and variant id
    /// ([`crate::plant_gatherables::variation_gatherables`]): a slice's selected variant names
    /// its gatherable before its own controller does.
    pub variants: HashMap<(String, String), String>,
    /// The vitals categories that there are: a mob whose category is not one of them has none
    /// ([`AreaPostfixes::has`]).
    pub categories: AreaPostfixes,
}

impl MobTables {
    /// The sources of these tables.
    pub fn sources(&self) -> MobSources<'_> {
        MobSources {
            levels: &self.levels,
            families: &self.families,
            creatures: &self.creatures,
            variants: &self.variants,
            categories: &self.categories,
        }
    }
}

/// The mob tables of `tables` and of the mob prefab file of `layout` (no creatures without the
/// file).
pub fn mob_tables(tables: &Tables, layout: &ContentLayout) -> MobTables {
    let table = MobPrefabs::load(layout).unwrap_or_default();
    let mut creatures = CreatureRows::new();
    for ((vitals_id, asset), prefab) in table.iter() {
        if !prefab.object {
            creatures.entry(asset).or_default().insert(vitals_id);
        }
    }
    MobTables {
        levels: vitals_levels(tables),
        families: vitals_families(tables),
        creatures,
        variants: crate::plant_gatherables::variation_gatherables(tables)
            .map(|(table, variant, entry)| {
                (
                    (table.to_lowercase(), variant.to_lowercase()),
                    entry.to_owned(),
                )
            })
            .collect(),
        categories: area_postfixes(tables),
    }
}

/// The volume of the area `entity` of `script`, whose entities stand where `place_of` says: its
/// shape ([`shape_of_area`]), or the box around it when that is what counts.
pub(crate) fn area_volume(
    script: &SliceScript,
    entity: &ScriptEntity,
    place_of: impl Fn(u64) -> Affine,
) -> Option<Detector> {
    let (shape, boxed) = shape_of_area(script, entity, place_of)?;
    Some(if boxed { box_around(&shape) } else { shape })
}

/// The shape of the area `entity` of `script`, whose entities stand where `place_of` says, and
/// whether the box around it along the world's axes counts in its place: the engine shape of the
/// entity that its detection volume names, else its own detection shape, else its own engine
/// shape (a polygon prism too).
///
/// Observed (client `FUN_141733fb0`): a detection volume that names a shape entity drops its own
/// query shape; `FUN_141711a80` then asks that entity for its shape. The saved query shape is only
/// the box around it, sometimes an old one. Observed (client `FUN_14177e700`): the debug view
/// draws each detection volume with its box along the world's axes.
///
/// Observed (retail, the players in and near the standing areas of all levels): with
/// `m_enableLyShapeDetection` the shape itself counts (in its box alone 1 of 196 balls and 180 of
/// 2,144 prisms held). Without it a ball stays a ball (30 of 1,422 held in the box alone); a
/// turned box, cylinder or capsule counts as the box around its turned local box, a named shape
/// (218 of 228 held) and an own one (27 of 28) alike. Observed (retail, the entry times that
/// the server sends of the tutorial's volumes, 5 recordings): the arena's wall, 1 m thin and
/// turned by 16 degrees, took the player 3.1 to 4.3 m before its middle, its box 3.8 m; the
/// balls of 10 m took the player 9.3 to 10.4 m from theirs. An engine shape without a detection
/// volume (the music, sound and mark triggers of the scripts and encounters) counts as it is: it
/// has no such flag, and no recording tells.
///
/// Observed (retail, the lightning field of the open world, whose volume has `m_ignoreHeight`): in
/// 4 recordings the player got its effect 4.2 to 4.8 m under the foot of its prism, and held it
/// under the foot in 60 of 106 samples; outside its polygon in 3 of 864.
pub(crate) fn shape_of_area(
    script: &SliceScript,
    entity: &ScriptEntity,
    place_of: impl Fn(u64) -> Affine,
) -> Option<(Detector, bool)> {
    let engine_shape = |of: &ScriptEntity| {
        let prism = of.prism.as_ref();
        let shape = of
            .shape
            .clone()
            .or_else(|| prism.and_then(|outline| prism_mesh(&outline.corners, outline.height)))?;
        Some(Detector {
            shape,
            place: place_of(of.id),
        })
    };
    let named = entity
        .detection_shape_entity
        .and_then(|id| script.entity(id))
        .and_then(engine_shape);
    let own = || {
        let own = entity.detection_shape.as_ref();
        own.and_then(|(shape, offset)| detector_volume(shape, *offset, &place_of(entity.id)))
    };
    let shape = named.or_else(own).or_else(|| engine_shape(entity))?;
    let ball = matches!(shape.shape, Geometry::Sphere { .. });
    let shape = if entity.detects_any_height {
        at_any_height(&shape)
    } else {
        shape
    };
    Some((
        shape,
        entity.detects && !entity.detects_exact_shape && !ball,
    ))
}

/// so far over and under its place an area that ignores the height reaches, metres: the half height
/// of the boxes that the slices themselves give such prisms
const ANY_HEIGHT_M: f32 = 500.0;

/// The area of `volume` that ignores the height: the ground plan of the volume as it stands,
/// upright whatever way its entity leans. A lean would else push the far ends of a column over the
/// ground beside it (9 m for each degree at 500 m).
fn at_any_height(volume: &Detector) -> Detector {
    let place = &volume.place;
    let centre = transform_point(place, [0.0; 3]);
    let column = |foot: [f32; 3], radius: f32| {
        let [x, y, _] = sub(transform_point(place, foot), centre);
        let across = sub(transform_point(place, [radius, 0.0, 0.0]), centre);
        Geometry::Cylinder {
            from: [x, y, -ANY_HEIGHT_M],
            to: [x, y, ANY_HEIGHT_M],
            radius: across
                .into_iter()
                .map(|side| side * side)
                .sum::<f32>()
                .sqrt(),
        }
    };
    let [x, y, z] = centre;
    let upright = [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]];
    let (shape, place) = match &volume.shape {
        Geometry::Sphere { radius } => (column([0.0; 3], *radius), upright),
        Geometry::Capsule { from, radius, .. } | Geometry::Cylinder { from, radius, .. } => {
            (column(*from, *radius), upright)
        }
        Geometry::Box {
            half_extents: [half_x, half_y, _],
        } => {
            let [x_x, x_y, _] = sub(transform_point(place, [*half_x, 0.0, 0.0]), centre);
            let [y_x, y_y, _] = sub(transform_point(place, [0.0, *half_y, 0.0]), centre);
            let (sin, cos) = x_y.atan2(x_x).sin_cos();
            let half_extents = [x_x.hypot(x_y), y_x.hypot(y_y), ANY_HEIGHT_M];
            (
                Geometry::Box { half_extents },
                [[cos, -sin, 0.0, x], [sin, cos, 0.0, y], [0.0, 0.0, 1.0, z]],
            )
        }
        // a prism: its foot is at 0
        Geometry::Mesh { points, triangles } => {
            let points = points.iter().map(|[x, y, z]| {
                let [x, y, _] = sub(transform_point(place, [*x, *y, 0.0]), centre);
                [x, y, ANY_HEIGHT_M.copysign(*z - f32::EPSILON)]
            });
            (
                Geometry::Mesh {
                    points: points.collect(),
                    triangles: triangles.clone(),
                },
                upright,
            )
        }
        _ => return volume.clone(),
    };
    Detector { shape, place }
}

/// The box around `volume` along the axes of its space.
fn box_around(volume: &Detector) -> Detector {
    let bounds = shape_bounds(&volume.shape, &volume.place);
    let half_extents = scale(sub(bounds.max(), bounds.min()), HALF);
    let [x, y, z] = add(bounds.min(), half_extents);
    Detector {
        shape: Geometry::Box { half_extents },
        place: [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]],
    }
}

/// The script of the level script slice `script` placed at `placement`; `None` when the slice
/// is not in `source`.
///
/// # Errors
///
/// Returns [`DungeonScriptsBuildError`] when a slice cannot be read.
pub fn build_level(
    source: &mut impl SliceSource,
    script: &str,
    placement: Transform,
    mobs: MobSources<'_>,
    points: &[EncounterPoint],
    report: &mut DungeonScriptsReport,
) -> Result<Option<LevelScript>, DungeonScriptsBuildError> {
    let Some(level_script) = read_script(source, script, &mut report.missing_slices)? else {
        return Ok(None);
    };
    let mut level = LevelScript {
        script_slice: script.to_owned(),
        ..LevelScript::default()
    };
    let scripts = level_script.scripts();
    let given = listed_encounters(source, script, &scripts, &mut report.missing_slices)?;
    for entity in &level_script.entities {
        if entity.trigger_area || entity.detects {
            let place_of = |id: u64| affine_of(&placement.then(&level_script.placement_of(id)));
            if let Some(volume) = area_volume(&level_script, entity, place_of) {
                level.trigger_areas.push(TriggerArea {
                    name: entity.name.clone(),
                    volume,
                    off: entity.stays_inactive,
                    script: level_script.script_of(&scripts, entity.id),
                    struck: entity.detection_filter == ATTACK_FILTER,
                });
            } else {
                report.unread_detectors += 1;
            }
        }
        let Some(spawner) = entity.spawner.as_ref() else {
            continue;
        };
        let own_place = placement.then(&level_script.placement_of(entity.id));
        if let Some(spawned) = &spawner.slice {
            let spawned_path = source.asset_path(spawned)?;
            let Some(spawned_script) =
                read_script(source, &spawned_path, &mut report.missing_slices)?
            else {
                continue;
            };
            if spawned_script.manager().is_some() {
                // With one location the spawner's own place is that location (Observed: Stinky's
                // night spawner and the one of Yonas's retreat).
                let places = player_locations(&level_script, entity, placement);
                if is_spawn_group(script) && places.len() > 1 {
                    let whole = AliasSlice {
                        slice: spawned.clone(),
                        percent: WHOLE_PERCENT,
                    };
                    let group = area_group(script, entity);
                    let choices =
                        area_choices(source, mobs, report, (entity, &group), &[whole], &places)?;
                    level.encounters.extend(choices);
                    continue;
                }
                let encounter = build_encounter(
                    source,
                    mobs,
                    report,
                    (entity, &spawned_path, &spawned_script, own_place),
                    points,
                )?;
                level.encounters.push(encounter);
                continue;
            }
            for (spawner, path, encounter) in
                object_encounters(source, &spawned_script, &mut report.missing_slices)?
            {
                let place = own_place.then(&spawned_script.placement_of(spawner.id));
                let named = ScriptEntity {
                    name: object_child(&entity.name, &spawner.name),
                    ..spawner.clone()
                };
                let of = (&named, path.as_str(), &*encounter, place);
                let encounter = build_encounter(source, mobs, report, of, points)?;
                level.encounters.push(encounter);
            }
            if let Some(table) = spawned_script.loot_table() {
                report.chests += 1;
                level.chests.push(Chest {
                    name: entity.name.clone(),
                    slice: spawned_path,
                    position: position_of(&own_place),
                    loot_table: table.to_owned(),
                });
            }
        } else if let Some(alias) = spawner.alias.as_ref().filter(|alias| {
            (is_breach_group(script) || is_catacomb_tile(script))
                && alias.path.ends_with(ALIAS_SUFFIX)
        }) {
            // a tile's slot has no spawn points, the tile's other entities are not its places
            let mut places = Vec::new();
            if is_breach_group(script) {
                places.extend(
                    spawn_points(&level_script, entity.id)
                        .map(|point| placement.then(&level_script.placement_of(point))),
                );
            }
            if places.is_empty() {
                places.push(own_place);
            }
            let group = area_group(script, entity);
            for choice in read_alias(source, &alias.path, &mut report.missing_slices)? {
                let path = source.asset_path(&choice.slice)?;
                let Some(spawned_script) = read_script(source, &path, &mut report.missing_slices)?
                else {
                    continue;
                };
                if spawned_script.manager().is_none() {
                    continue;
                }
                for place in &places {
                    // The level's encounter points are no help here: the metadata lists every
                    // difficulty's mob of every breach kind at a group's place, so the mobs of a
                    // grouped encounter come from the mob prefab table
                    // ([`fill_grouped_encounters`]).
                    let mut encounter = build_encounter(
                        source,
                        mobs,
                        report,
                        (entity, &path, &spawned_script, *place),
                        &[],
                    )?;
                    encounter.spawn_group = Some(group.clone());
                    report.grouped_encounters += 1;
                    level.encounters.push(encounter);
                }
            }
        } else if let Some(alias) = &spawner.alias {
            let places = player_locations(&level_script, entity, placement);
            if is_spawn_group(script) && !places.is_empty() && alias.path.ends_with(ALIAS_SUFFIX) {
                let alias = source.alias_path(alias)?;
                let entries = read_alias(source, &alias, &mut report.missing_slices)?;
                let group = area_group(script, entity);
                let choices =
                    area_choices(source, mobs, report, (entity, &group), &entries, &places)?;
                level.encounters.extend(choices);
            }
        } else {
            for (slice, spawned_script) in &given {
                let encounter = build_encounter(
                    source,
                    mobs,
                    report,
                    (entity, &slice.path, spawned_script, own_place),
                    points,
                )?;
                level.encounters.push(Encounter {
                    given: Some(slice.guid),
                    ..encounter
                });
            }
        }
    }
    Ok(Some(level))
}

/// The name of the group that the encounters of spawner entity `entity` of the slice at `script`
/// are the choices of.
fn area_group(script: &str, entity: &ScriptEntity) -> String {
    format!("{script}#{}", entity.id)
}

/// A location of an area spawner that waits for players: its place and what a choice there takes
/// from it.
type PlayerLocation = (Transform, AreaChoice);

/// The locations of the area spawner `entity` of `script` (placed at `placement`), when each of
/// them stands its spawn only near a player; none for another spawner.
fn player_locations(
    script: &SliceScript,
    entity: &ScriptEntity,
    placement: Transform,
) -> Vec<PlayerLocation> {
    entity
        .spawner
        .iter()
        .filter(|_| {
            entity
                .rules
                .is_some_and(|rules| rules.kind == SpawnerKind::Area)
        })
        .flat_map(|spawner| spawner.locations.iter().enumerate())
        .map(|(location, id)| {
            let point = script.entity(*id)?;
            Some((
                placement.then(&script.placement_of(*id)),
                AreaChoice {
                    location,
                    location_share: point.location_share?,
                    radius_m: point.detection_radius_m?,
                    empty_s: point.empty_despawn_s?,
                    ..AreaChoice::default()
                },
            ))
        })
        .collect::<Option<_>>()
        .unwrap_or_default()
}

/// The encounters of the area spawner `entity` (`group`): each of `entries` (the entries of its
/// alias, or its one slice) at each of `places`. None when an entry is no fight that the server
/// runs ([`is_fight`]): without it the shares of the others would be wrong. Observed: the mimics
/// of First Light (16 masters) wait for a player's gather of the statue or tree that is the
/// encounter's own entity, and the sandworm sightings (6) spawn blasts and no mob.
fn area_choices(
    source: &mut impl SliceSource,
    mobs: MobSources<'_>,
    report: &mut DungeonScriptsReport,
    (entity, group): (&ScriptEntity, &str),
    entries: &[AliasSlice],
    places: &[PlayerLocation],
) -> Result<Vec<Encounter>, DungeonScriptsBuildError> {
    let mut scripts = Vec::new();
    for entry in entries {
        let path = source.asset_path(&entry.slice)?;
        match read_script(source, &path, &mut report.missing_slices)? {
            Some(script) if is_fight(&script) => scripts.push((path, script, entry.percent)),
            _ => return Ok(Vec::new()),
        }
    }
    let mut encounters = Vec::with_capacity(scripts.len() * places.len());
    for (path, script, percent) in &scripts {
        for (place, choice) in places {
            // The level lists the mobs at the spawner's own place, not at its locations.
            let encounter =
                build_encounter(source, mobs, report, (entity, path, script, *place), &[])?;
            encounters.push(Encounter {
                area_choice: Some(AreaChoice {
                    spawner: group.to_owned(),
                    percent: *percent,
                    ..choice.clone()
                }),
                ..encounter
            });
        }
    }
    report.area_encounters += encounters.len();
    Ok(encounters)
}

/// Whether the encounter of `script` is a fight: a stage waits for the deaths of its spawns, and
/// none for a player's work on an entity of the slice.
fn is_fight(script: &SliceScript) -> bool {
    let kinds = || {
        script
            .entities
            .iter()
            .filter_map(|entity| entity.stage.as_ref())
            .flat_map(|stage| &stage.objectives)
            .map(|objective| &objective.kind)
    };
    script.manager().is_some()
        && kinds().any(|kind| matches!(kind, ObjectiveKind::SliceDestroyed { .. }))
        && !kinds().any(|kind| matches!(kind, ObjectiveKind::EntityActiveState { .. }))
}

/// The encounter of `spawned_script` (the slice at `path`), spawned by the level script entity
/// `entity` at `placed`, with the encounter points `points` of its level.
fn build_encounter(
    source: &mut impl SliceSource,
    mobs: MobSources<'_>,
    report: &mut DungeonScriptsReport,
    (entity, path, spawned_script, placed): (&ScriptEntity, &str, &SliceScript, Transform),
    points: &[EncounterPoint],
) -> Result<Encounter, DungeonScriptsBuildError> {
    let mut builder = EncounterBuilder::new(source, mobs, report);
    let mut encounter = builder.encounter(&entity.name, path, spawned_script, placed)?;
    let bodies = std::mem::take(&mut builder.bodies);
    encounter.spawner = entity.rules;
    encounter.schedule.clone_from(&entity.schedule);
    encounter.time_of_day = entity.time_of_day;
    encounter.luck = entity.spawn_luck();
    if entity.schedule.is_some() {
        report.encounters_with_schedule += 1;
    }
    encounter.rewards = spawned_script.rewards().cloned();
    encounter.participant_tracker = spawned_script.participant_tracker().cloned();
    encounter.map_type = spawned_script.territory();
    if entity.rules.is_some() {
        report.encounters_with_spawner_rules += 1;
    }
    assign_creatures(&mut encounter, points, &bodies);
    report.encounters += 1;
    report.stages += encounter.stages.len();
    report.spawns += encounter
        .stages
        .iter()
        .map(|stage| stage.spawns.len())
        .sum::<usize>();
    Ok(encounter)
}

/// The spawn points of the alias spawner entity `spawner` of `script`: the script's entities
/// with no spawner, encounter, stage or mob of their own (Observed: the corrupted breaches'
/// `Darkness_SpawnGroup_Minor_Master` holds `sp01` to `sp07`, 70 to 320 m from the group, and the
/// retail minor breaches stood at such points; `Darkness_SpawnGroup_Major_Master` holds `sp01`
/// at the group's own place, where the retail major breaches stood).
fn spawn_points(script: &SliceScript, spawner: u64) -> impl Iterator<Item = u64> + '_ {
    script
        .entities
        .iter()
        .filter(move |entity| {
            entity.id != spawner
                && entity.spawner.is_none()
                && entity.manager.is_none()
                && entity.stage.is_none()
                && entity.variant.is_none()
        })
        .map(|entity| entity.id)
}

/// The entries of the alias asset at `path`; none (and the path noted in `missing`) when it is
/// not there.
pub(crate) fn read_alias(
    source: &mut impl SliceSource,
    path: &str,
    missing: &mut Vec<String>,
) -> Result<Vec<AliasSlice>, DungeonScriptsBuildError> {
    let Some(root) = source.root(path)? else {
        if !missing.iter().any(|known| known == path) {
            missing.push(path.to_owned());
        }
        return Ok(Vec::new());
    };
    alias_slices(&root).map_err(|source| DungeonScriptsBuildError::Script {
        path: path.to_owned(),
        source,
    })
}

/// The script of the slice at `path`; `None` (and the path noted in `missing`) when it is not
/// there.
pub(crate) fn read_script(
    source: &mut impl SliceSource,
    path: &str,
    missing: &mut Vec<String>,
) -> Result<Option<Arc<SliceScript>>, DungeonScriptsBuildError> {
    let script = source.script(path)?;
    if script.is_none() && !missing.iter().any(|known| known == path) {
        missing.push(path.to_owned());
    }
    Ok(script)
}

/// whether the tagged slice `root` is only a place: no mob, nothing that breaks and nothing that a
/// player gathers
fn is_mark(root: &Element) -> bool {
    const WORKING: [[u8; ASSET_ID_LEN]; 3] = [ALC, VITALS, GATHERABLE_CONTROLLER];
    has_component(root, POSITION) && !WORKING.iter().any(|class| has_component(root, *class))
}

/// whether the slice `root` sends a component of `class`
fn has_component(root: &Element, class: [u8; ASSET_ID_LEN]) -> bool {
    replicated_components(root)
        .iter()
        .any(|component| component.class == class)
}

/// The turn of the yaw `yaw_deg` from `from`'s yaw, degrees counter-clockwise (Observed: the holdout's
/// one-way door faced its `sp03 - Entrance` location's way, `99a_msq_01b_learnsoulwardens`
/// 245.635 s).
#[allow(clippy::cast_possible_truncation, reason = "degrees")]
fn turn_deg(yaw_deg: f64, from: &Transform) -> f32 {
    (yaw_deg - from.yaw_degrees()) as f32
}

/// World metres of a transform's translation.
#[allow(clippy::cast_possible_truncation, reason = "world metres")]
pub(crate) fn position_of(transform: &Transform) -> [f32; 3] {
    transform.translation.map(|value| value as f32)
}

/// `transform` as a collision place: its basis rows and its translation. The effect areas
/// build ([`crate::effect_areas`]) places its detection volumes with it too.
#[allow(
    clippy::cast_possible_truncation,
    reason = "world metres and unit factors"
)]
pub(crate) fn affine_of(transform: &Transform) -> Affine {
    let mut place = [[0.0; 4]; 3];
    for (row, out) in place.iter_mut().enumerate() {
        for (column, value) in out.iter_mut().take(3).enumerate() {
            *value = transform.basis[row][column] as f32;
        }
        out[3] = transform.translation[row] as f32;
    }
    place
}

/// Builds one encounter, resolving its targets once each.
struct EncounterBuilder<'a, S> {
    source: &'a mut S,
    mobs: MobSources<'a>,
    report: &'a mut DungeonScriptsReport,
    targets: Vec<Target>,
    /// Target index by (slice path, alias path).
    target_index: HashMap<(String, String), usize>,
    /// What [`assign_creatures`] needs of each target slice read.
    bodies: SliceBodies,
    /// The level of the area at the encounter's place ([`SliceSource::area_level`]).
    area_level: Option<u32>,
}

/// What the builder read of the target slices for [`assign_creatures`].
#[derive(Debug, Clone, Default)]
struct SliceBodies {
    /// The paths of the target slices that can make a creature: a creature vitals component
    /// ([`SliceScript::has_vitals`]) or a spawner.
    can_spawn: HashSet<String>,
    /// The vitals ids that each creature slice with a vitals row of its own shows, by path.
    own_rows: HashMap<String, HashSet<u32>>,
}

impl<'a, S: SliceSource> EncounterBuilder<'a, S> {
    fn new(source: &'a mut S, mobs: MobSources<'a>, report: &'a mut DungeonScriptsReport) -> Self {
        Self {
            source,
            mobs,
            report,
            targets: Vec::new(),
            target_index: HashMap::new(),
            bodies: SliceBodies::default(),
            area_level: None,
        }
    }

    fn encounter(
        &mut self,
        name: &str,
        path: &str,
        script: &SliceScript,
        placed: Transform,
    ) -> Result<Encounter, DungeonScriptsBuildError> {
        let Some((root, manager)) = script.manager() else {
            return Ok(Encounter::default());
        };
        self.area_level = self.source.area_level(position_of(&placed));
        // Stage index of each stage entity, in stream order.
        let stage_ids: Vec<u64> = script
            .entities
            .iter()
            .filter(|entity| entity.stage.is_some())
            .map(|entity| entity.id)
            .collect();
        let index_of = |id: &u64| stage_ids.iter().position(|known| known == id);
        let slice_root = self.source.root(path)?;
        // the spawners of creatures wait for no timeline
        let layers = HashMap::new();
        let events = slice_root
            .as_deref()
            .map(|root| EventSlice::new(root, script, &layers));
        let mut stages = Vec::with_capacity(stage_ids.len());
        for entity in script
            .entities
            .iter()
            .filter(|entity| entity.stage.is_some())
        {
            let Some(stage) = &entity.stage else {
                continue;
            };
            let mut spawns = Vec::new();
            for definition in &stage.spawns {
                let Some(target) =
                    self.target(definition.slice.as_ref(), definition.alias.as_ref())?
                else {
                    continue;
                };
                let places: Vec<Transform> = definition
                    .locations
                    .iter()
                    .map(|location| placed.then(&script.placement_of(*location)))
                    .collect();
                let mark = BossMark::of(&self.targets[target].name);
                spawns.push(Spawn {
                    target,
                    delay_s: definition.delay_s,
                    count: definition.count,
                    locations: places.iter().map(position_of).collect(),
                    turns_deg: places
                        .iter()
                        .map(|place| {
                            let yaw_deg =
                                mark.map_or_else(|| place.yaw_degrees(), |mark| mark.yaw_deg);
                            turn_deg(yaw_deg, &placed)
                        })
                        .collect(),
                });
            }
            if let Some(events) = &events {
                spawns.extend(self.creatures_of(&stage.start_actions, events, script, &placed)?);
            }
            let mut objectives = Vec::new();
            for objective in &stage.objectives {
                let kind = match &objective.kind {
                    ObjectiveKind::SliceDestroyed {
                        slice,
                        alias,
                        required,
                    } => ObjectiveSpec::SliceDestroyed {
                        target: self.target(slice.as_ref(), alias.as_ref())?,
                        required: *required,
                    },
                    ObjectiveKind::BossPhase {
                        slice,
                        alias,
                        phase,
                    } => ObjectiveSpec::BossPhase {
                        target: self.target(slice.as_ref(), alias.as_ref())?,
                        phase: *phase,
                    },
                    ObjectiveKind::EncounterEvent { event } => ObjectiveSpec::EncounterEvent {
                        event: event.clone(),
                    },
                    ObjectiveKind::EntityActiveState {
                        entity,
                        on_activated,
                        on_deactivated,
                    } => ObjectiveSpec::EntityActiveState {
                        entity: *entity,
                        on_activated: *on_activated,
                        on_deactivated: *on_deactivated,
                    },
                    ObjectiveKind::CutsceneFinished { cutscene } => {
                        ObjectiveSpec::CutsceneFinished {
                            cutscene: cutscene.clone(),
                        }
                    }
                    // only the tutorial has one, and its own table holds it
                    ObjectiveKind::TimelineFinished { .. } => continue,
                    ObjectiveKind::WaitForParent => ObjectiveSpec::WaitForParent,
                    ObjectiveKind::InvasionWave => ObjectiveSpec::InvasionWave,
                    ObjectiveKind::TeamWipe => ObjectiveSpec::TeamWipe,
                    ObjectiveKind::SliceSpawned {
                        slice,
                        alias,
                        required,
                    } => ObjectiveSpec::SliceSpawned {
                        target: self.target(slice.as_ref(), alias.as_ref())?,
                        required: *required,
                    },
                };
                objectives.push(StageObjective {
                    time_limit_s: objective.time_limit_s,
                    succeed_on_timeout: objective.succeed_on_timeout,
                    failure: objective.failure,
                    kind,
                });
            }
            stages.push(Stage {
                name: entity.name.clone(),
                entity: entity.id,
                child_stages_optional: stage.child_stages_optional,
                user_wave: stage.user_wave,
                children: stage.stages.iter().filter_map(index_of).collect(),
                spawns,
                objectives,
                start_actions: self.actions(&stage.start_actions, script, &placed)?,
                end_actions: self.actions(&stage.end_actions, script, &placed)?,
            });
        }
        #[allow(clippy::cast_possible_truncation, reason = "degrees")]
        let yaw_deg = placed.yaw_degrees() as f32;
        let root_place = placed.then(&script.placement_of(root.id));
        let detects = root.detection_shape.is_some() || root.detection_shape_entity.is_some();
        let detector = detects
            .then(|| {
                area_volume(script, root, |id| {
                    affine_of(&placed.then(&script.placement_of(id)))
                })
            })
            .flatten();
        if detector.is_some() {
            self.report.detectors += 1;
        } else if detects {
            self.report.unread_detectors += 1;
        }
        let marks = self.marks(script, &placed)?;
        Ok(Encounter {
            name: name.to_owned(),
            slice: path.to_owned(),
            position: position_of(&root_place),
            yaw_deg,
            auto_activate: manager.auto_activate,
            auto_activate_delay_ms: manager.auto_activate_delay_ms,
            grace_period_s: manager.grace_period_s,
            reset_event: manager.reset_event.clone(),
            detection_radius_m: root.detection_radius_m,
            detector,
            top_stages: manager.stages.iter().filter_map(index_of).collect(),
            stages,
            targets: std::mem::take(&mut self.targets),
            spawner: None,
            spawn_group: None,
            area_choice: None,
            difficulty: None,
            level_difficulty: None,
            rewards: None,
            participant_tracker: None,
            map_type: None,
            objectives_component: root.objectives_component.map(u64::from),
            schedule: None,
            time_of_day: None,
            luck: None,
            arena: None,
            given: None,
            marks,
        })
    }

    /// the creatures of the spawners that the events of `actions` of a stage trigger or turn on, in
    /// `script`, which stands at `placed`. the things that they bring are signals of the root
    /// ([`crate::spell_volumes::signals::stage_signals`]).
    ///
    /// Observed (retail, 643): the six cultists of Isabella stand with their spawners from the start
    /// of the fight, whose first stage triggers these
    fn creatures_of(
        &mut self,
        actions: &[Action],
        events: &EventSlice<'_>,
        script: &SliceScript,
        placed: &Transform,
    ) -> Result<Vec<Spawn>, DungeonScriptsBuildError> {
        let mut spawns = Vec::new();
        // two events of a stage to one spawner bring its creatures one time
        let mut seen = HashSet::new();
        for sent in actions.iter().filter_map(sent_by) {
            for (what, delay_s) in events.happens(sent) {
                let Happening::Reached { entity, kind } = what else {
                    continue;
                };
                let own = script.entity(entity).filter(|own| comes_out(own, kind));
                let Some((own, spawner)) = own.and_then(|own| Some((own, own.spawner.as_ref()?)))
                else {
                    continue;
                };
                let (slice, alias) = (spawner.slice.as_ref(), spawner.alias.as_ref());
                if spawner.client_spawned
                    || !self.is_of_creatures(slice, alias)?
                    || !seen.insert(entity)
                {
                    continue;
                }
                let Some(target) = self.target(slice, alias)? else {
                    continue;
                };
                let keeps = own
                    .rules
                    .filter(|rules| rules.kind == SpawnerKind::Area)
                    .map_or(ONE_MOB, |rules| rules.live_count.max(ONE_MOB));
                let ids = if spawner.locations.is_empty() {
                    std::slice::from_ref(&own.id)
                } else {
                    &spawner.locations[..]
                };
                let places: Vec<Transform> = ids
                    .iter()
                    .map(|id| placed.then(&script.placement_of(*id)))
                    .collect();
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a few whole seconds"
                )]
                let delay_s = delay_s.round() as u32;
                spawns.push(Spawn {
                    target,
                    delay_s,
                    count: keeps,
                    locations: places.iter().map(position_of).collect(),
                    turns_deg: places
                        .iter()
                        .map(|place| turn_deg(place.yaw_degrees(), placed))
                        .collect(),
                });
            }
        }
        Ok(spawns)
    }

    /// whether `slice`, or a slice of `alias`, is a creature or leads to one
    fn is_of_creatures(
        &mut self,
        slice: Option<&AssetRef>,
        alias: Option<&AssetRef>,
    ) -> Result<bool, DungeonScriptsBuildError> {
        let mut slices: Vec<AssetRef> = slice.cloned().into_iter().collect();
        if let Some(alias) = alias.filter(|alias| alias.path.ends_with(ALIAS_SUFFIX)) {
            slices.extend(
                self.alias(&alias.path)?
                    .into_iter()
                    .map(|entry| entry.slice),
            );
        }
        for slice in &slices {
            if self.mob_of(slice, NESTED_DEPTH)?.variant.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// the tagged things that `script`, placed at `placed`, sets up as it starts
    /// ([`StandingMark`]), its own and those of the untagged slices it sets up (the arrays of the
    /// ritual targets of Mordred). a thing that breaks or that a player gathers is no mark
    fn marks(
        &mut self,
        script: &SliceScript,
        placed: &Transform,
    ) -> Result<Vec<StandingMark>, DungeonScriptsBuildError> {
        let mut marks = Vec::new();
        let mut above = Vec::new();
        self.add_marks(script, placed, &mut above, &mut marks)?;
        Ok(marks)
    }

    /// [`Self::marks`] of a slice below the slices `above`
    fn add_marks(
        &mut self,
        script: &SliceScript,
        placed: &Transform,
        above: &mut Vec<String>,
        marks: &mut Vec<StandingMark>,
    ) -> Result<(), DungeonScriptsBuildError> {
        for entity in &script.entities {
            let Some(spawner) = &entity.spawner else {
                continue;
            };
            let sets_up = spawner.on_initialize
                && !spawner.client_spawned
                && spawner.locations.is_empty()
                && !held_by_entity(script, entity);
            let Some(asset) = spawner.slice.as_ref().filter(|_| sets_up) else {
                continue;
            };
            let path = self.source.asset_path(asset)?;
            let Some(root) = self.source.root(&path)? else {
                continue;
            };
            // the root of a spawned slice has the spawner's place
            let own = if above.is_empty() {
                script.placement_of(entity.id)
            } else {
                script.spawned_placement_of(entity.id)
            };
            let place = placed.then(&own);
            if nw_tags(&root).is_empty() {
                let is_new = !has_component(&root, ALC)
                    && above.len() < MAX_SPAWN_DEPTH
                    && !above.contains(&path);
                if let Some(nested) = self.source.script(&path)?.filter(|_| is_new) {
                    above.push(path);
                    self.add_marks(&nested, &place, above, marks)?;
                    above.pop();
                }
            } else if is_mark(&root) {
                #[allow(clippy::cast_possible_truncation, reason = "degrees")]
                marks.push(StandingMark {
                    slice: path,
                    position: position_of(&place),
                    yaw_deg: place.yaw_degrees() as f32,
                });
            }
        }
        Ok(())
    }

    /// The actions `actions` of a stage of `script`, whose slice stands at `placed`.
    fn actions(
        &mut self,
        actions: &[Action],
        script: &SliceScript,
        placed: &Transform,
    ) -> Result<Vec<StageAction>, DungeonScriptsBuildError> {
        let mut built = Vec::with_capacity(actions.len());
        for action in actions {
            built.push(match action {
                Action::EntityEvent {
                    entity,
                    event,
                    recursive,
                    local_player_only,
                } => StageAction::EntityEvent {
                    entity: *entity,
                    event: event_value(*event),
                    recursive: *recursive,
                    local_player_only: *local_player_only,
                },
                Action::DestroySlice { slice, alias } => StageAction::DestroySlice {
                    target: self.target(slice.as_ref(), alias.as_ref())?,
                },
                Action::KillSpawns => StageAction::KillSpawns,
                Action::Teleport { to } => {
                    let place = placed.then(&script.placement_of(*to));
                    #[allow(clippy::cast_possible_truncation, reason = "degrees")]
                    let yaw_deg = place.yaw_degrees() as f32;
                    StageAction::Teleport {
                        at: position_of(&place),
                        yaw_deg,
                    }
                }
            });
        }
        Ok(built)
    }

    /// The index of the target of `slice` and `alias`; `None` when both are empty.
    fn target(
        &mut self,
        slice: Option<&AssetRef>,
        alias: Option<&AssetRef>,
    ) -> Result<Option<usize>, DungeonScriptsBuildError> {
        if slice.is_none() && alias.is_none() {
            return Ok(None);
        }
        // A spawn and an action may name one slice by an old and a new path (the holdout's
        // `Wave_01 - Interact` spawns `.../design/worldevent_object_holdout_door_solid` and
        // destroys `.../design/holdout/worldevent_object_holdout_door_solid`): one target.
        let slice = match slice {
            Some(asset) => Some(AssetRef {
                path: self.source.asset_path(asset)?,
                guid: asset.guid,
            }),
            None => None,
        };
        let slice = slice.as_ref();
        let key = (
            slice.map(|asset| asset.path.clone()).unwrap_or_default(),
            alias.map(|asset| asset.path.clone()).unwrap_or_default(),
        );
        if let Some(index) = self.target_index.get(&key) {
            return Ok(Some(*index));
        }
        let mut target = Target {
            name: if key.0.is_empty() {
                key.1.clone()
            } else {
                key.0.clone()
            },
            slices: Vec::new(),
        };
        if let Some(slice) = slice {
            target.slices.push(self.target_slice(slice, 0)?);
        }
        if let Some(alias) = alias
            && alias.path.ends_with(ALIAS_SUFFIX)
        {
            // The creatures of a mixed alias that are no mobs keep their own rows
            // ([`Self::alias_creature_rows`]): the target of the world boss adds
            // (`alias_worldboss_admiralbrute_adds01`) names the same four slices as the adds'
            // area spawner spawns.
            let entries = self.alias(&alias.path)?;
            let own_rows = self.alias_creature_rows(&entries)?;
            for (index, AliasSlice { slice, percent }) in entries.into_iter().enumerate() {
                let mut entry = self.target_slice(&slice, percent)?;
                if entry.mob.is_none()
                    && let Some((variant, _)) = own_rows.as_ref().and_then(|rows| rows.get(index))
                {
                    let level = self
                        .mobs
                        .levels
                        .get(&variant.vitals_id.to_lowercase())
                        .copied()
                        .unwrap_or_default();
                    entry.mob = Some(TargetMob {
                        vitals_id: variant.vitals_id.clone(),
                        category_id: String::new(),
                        level,
                        buckets: None,
                    });
                }
                target.slices.push(entry);
            }
        }
        let index = self.targets.len();
        self.targets.push(target);
        self.target_index.insert(key, index);
        Ok(Some(index))
    }

    fn alias(&mut self, path: &str) -> Result<Vec<AliasSlice>, DungeonScriptsBuildError> {
        read_alias(&mut *self.source, path, &mut self.report.missing_slices)
    }

    fn target_slice(
        &mut self,
        slice: &AssetRef,
        percent: u32,
    ) -> Result<TargetSlice, DungeonScriptsBuildError> {
        let path = self.source.asset_path(slice)?;
        let slice = &BossMark::of(&path).map_or(
            AssetRef {
                path,
                guid: slice.guid,
            },
            BossMark::creature,
        );
        let script = read_script(
            &mut *self.source,
            &slice.path,
            &mut self.report.missing_slices,
        )?;
        let kept_hazard = match &script {
            Some(script) => self.hazard(script)?,
            None => None,
        };
        let found = match kept_hazard {
            Some(_) => SliceMobs::default(),
            None => self.mob_of(slice, NESTED_DEPTH)?,
        };
        let mobs_per_spawn = found.count;
        if let Some(script) = &script {
            let has_spawner = script
                .entities
                .iter()
                .any(|entity| entity.spawner.is_some());
            if script.has_vitals() || has_spawner {
                self.bodies.can_spawn.insert(slice.path.clone());
            }
        }
        let spawned_slices = match &script {
            Some(script) => self.spawned_slices(script)?,
            None => Vec::new(),
        };
        let (timed, lifetime_s) = match &script {
            Some(script) => self.timed(script)?,
            None => (Vec::new(), None),
        };
        let (picks, choices, gathered) = match &script {
            Some(script) => (
                script
                    .entities
                    .iter()
                    .find_map(|entity| entity.randomizer.filter(|rules| rules.on_startup)),
                self.randomizer_choices(script)?,
                self.gather_mobs(script)?,
            ),
            None => (None, Vec::new(), Vec::new()),
        };
        let detectable_radius_m = script.as_ref().and_then(|script| {
            script
                .entities
                .iter()
                .find_map(|entity| entity.detectable_radius_m)
        });
        let level_of = |vitals_id: &str| {
            self.mobs
                .levels
                .get(&vitals_id.to_lowercase())
                .copied()
                .unwrap_or_default()
        };
        let difficulty_mobs = found
            .by_difficulty
            .iter()
            .map(|(difficulty, vitals_id)| {
                (
                    *difficulty,
                    TargetMob {
                        vitals_id: vitals_id.clone(),
                        category_id: String::new(),
                        level: level_of(vitals_id),
                        buckets: None,
                    },
                )
            })
            .collect();
        let area_level = self.area_level;
        let categories = self.mobs.categories;
        // Observed (retail captures): the two loot goblins whose spawner takes the level of its
        // area came with it (8 at 7487.8 3876.3 and 46 at 12889.4 7151.3; the row's level is 25).
        let mut target_mob = |variant: VitalsVariant| {
            let level = area_level
                .filter(|_| variant.takes_area_level)
                .unwrap_or_else(|| match variant.level {
                    0 => level_of(&variant.vitals_id),
                    level => level,
                });
            if level == 0 {
                self.report.levelless_mobs += 1;
            }
            TargetMob {
                vitals_id: variant.vitals_id,
                category_id: Some(variant.category_id)
                    .filter(|category| categories.has(category))
                    .unwrap_or_default(),
                level,
                buckets: variant.buckets,
            }
        };
        let mob = found.variant.map(&mut target_mob);
        let timed_mobs = timed
            .into_iter()
            .map(|(delay_s, offset, variant)| TimedMob {
                delay_s,
                offset,
                mob: target_mob(variant),
            })
            .collect();
        let gather_mobs = gathered
            .into_iter()
            .map(|(delay_s, offset, variant)| TimedMob {
                delay_s,
                offset,
                mob: target_mob(variant),
            })
            .collect();
        let randomizer = picks
            .filter(|_| !choices.is_empty())
            .map(|rules| SpawnRandomizer {
                picks: rules.picks,
                choices: choices
                    .into_iter()
                    .map(|choice| RandomizerChoice {
                        mob: target_mob(choice.variant),
                        offset: choice.offset,
                        respawn_s: choice.respawn_s,
                        stop_radius_m: choice.stop_radius_m,
                    })
                    .collect(),
            });
        let family = mob
            .as_ref()
            .and_then(|mob: &TargetMob| self.mobs.families.get(&mob.vitals_id.to_lowercase()))
            .cloned()
            .unwrap_or_default();
        let alias_mobs = found
            .alias_mobs
            .into_iter()
            .map(|(variant, percent)| AliasMob {
                mob: target_mob(variant),
                percent,
            })
            .collect();
        let members = found
            .members
            .into_iter()
            .map(|member| SpawnerMember {
                mob: target_mob(member.variant),
                offset: member.offset,
                slices: member.slices,
                waypoints: member.waypoints,
            })
            .collect();
        if mob.is_some() {
            self.report.spawner_mobs += 1;
        } else {
            self.report.other_slices += 1;
        }
        let (mobs_per_spawn, refill, hazard) = match kept_hazard {
            Some((live, refill, hazard)) => (live, Some(refill), Some(hazard)),
            None => (mobs_per_spawn, found.refill, None),
        };
        let gatherable = script
            .as_ref()
            .and_then(|script| self.gatherable_of(script));
        Ok(TargetSlice {
            path: slice.path.clone(),
            guid: slice.guid,
            percent,
            mob,
            boss_phases: found.boss_phases,
            mobs_per_spawn: mobs_per_spawn.max(ONE_MOB),
            waypoints: self.waypoints(&slice.path)?,
            difficulty: slice_difficulty(&slice.path),
            difficulty_mobs,
            refill,
            alias_mobs,
            spawned_slices,
            gatherable,
            family,
            timed_mobs,
            mob_delays_s: found.delays_s,
            lifetime_s,
            hazard,
            randomizer,
            detectable_radius_m,
            gather_mobs,
            members,
        })
    }

    /// The gatherable of slice script `script`: its selected variant's row in its variation table
    /// ([`MobSources::variants`]), else its gatherable controller's own. Observed: the breach
    /// core `darkness_core_major_portal_dt1` selects `CorruptionCore_Major_Portal_DT1` of
    /// `Gatherable_Darkness` while its controller names `DarknessMinorMonolithDT1`, and the
    /// retail client gathered `DarknessMajorPortalDT1` (`Corrupted-Breaches-Portal-Big-lvl25`
    /// 170.1 s); the same rule as the plants' ([`crate::plant_gatherables`]).
    fn gatherable_of(&self, script: &SliceScript) -> Option<String> {
        script
            .selected_variant()
            .and_then(|(table, variant)| {
                self.mobs
                    .variants
                    .get(&(table.to_lowercase(), variant.to_lowercase()))
            })
            .map(String::as_str)
            .or_else(|| script.gatherable())
            .map(str::to_owned)
    }

    /// The spawners the prefab spawn randomizer of `script` picks from ([`SpawnRandomizer`]):
    /// the entities under the randomizer's entity whose spawner waits for a trigger, each with
    /// the mob of the slice it spawns and that slice's point spawner's comeback and detection
    /// volume; empty for a slice without a randomizer.
    fn randomizer_choices(
        &mut self,
        script: &SliceScript,
    ) -> Result<Vec<PickedSpawner>, DungeonScriptsBuildError> {
        let mut choices = Vec::new();
        for owner in script
            .entities
            .iter()
            .filter(|entity| entity.randomizer.is_some())
        {
            for child in script
                .entities
                .iter()
                .filter(|entity| entity.parent == Some(owner.id) && entity.waits_for_trigger())
            {
                let Some(slice) = child
                    .spawner
                    .as_ref()
                    .and_then(|spawner| named(spawner.slice.as_ref()))
                else {
                    continue;
                };
                let slice = AssetRef {
                    path: self.source.asset_path(&slice)?,
                    guid: slice.guid,
                };
                let Some(variant) = self.mob_of(&slice, NESTED_DEPTH)?.variant else {
                    continue;
                };
                let nested = read_script(
                    &mut *self.source,
                    &slice.path,
                    &mut self.report.missing_slices,
                )?;
                let point = nested.as_ref().and_then(|nested| {
                    nested
                        .entities
                        .iter()
                        .find(|entity| entity.variant.is_some() && entity.spawner.is_some())
                });
                choices.push(PickedSpawner {
                    variant,
                    offset: position_of(&script.placement_of(child.id)),
                    respawn_s: point
                        .and_then(|point| point.rules)
                        .filter(|rules| rules.respawn_after_death)
                        .map(|rules| rules.respawn_s[0]),
                    stop_radius_m: point.and_then(|point| point.detection_radius_m),
                });
            }
        }
        Ok(choices)
    }

    /// The mobs the timeline of `script` spawns while a player gathers it
    /// ([`TargetSlice::gather_mobs`]): the timeline that its gatherable's gathering start event
    /// triggers, each clip start of each layer whose entity is a spawner that waits for a
    /// trigger, with the mob of that spawner's slice at the spawner's place (in the order of the
    /// times on the timeline).
    #[allow(
        clippy::type_complexity,
        reason = "time, place and mob of each timeline spawn"
    )]
    fn gather_mobs(
        &mut self,
        script: &SliceScript,
    ) -> Result<Vec<(f32, [f32; 3], VitalsVariant)>, DungeonScriptsBuildError> {
        let mut mobs = Vec::new();
        for (id, event) in script
            .entities
            .iter()
            .filter_map(|entity| entity.gathering_start)
        {
            let Some(timeline) = script.entity(id).filter(|_| event == TriggerEvent::Trigger)
            else {
                continue;
            };
            let Some(asset) =
                timeline
                    .replicated
                    .iter()
                    .find_map(|component| match &component.kind {
                        ReplicatedKind::Timeline {
                            asset: Some(asset), ..
                        } => Some(asset.path.clone()),
                        _ => None,
                    })
            else {
                continue;
            };
            let Some(root) = self.source.root(&asset)? else {
                if !self.report.missing_slices.contains(&asset) {
                    self.report.missing_slices.push(asset);
                }
                continue;
            };
            let layers = timeline_asset_layers(&root).map_err(|source| {
                DungeonScriptsBuildError::Script {
                    path: asset.clone(),
                    source,
                }
            })?;
            for (layer, entity) in &timeline.timeline_layers {
                let Some(known) = layers.iter().find(|known| known.id == *layer) else {
                    continue;
                };
                let Some(slice) = script
                    .entity(*entity)
                    .filter(|spawner| spawner.waits_for_trigger())
                    .and_then(|spawner| named(spawner.spawner.as_ref()?.slice.as_ref()))
                else {
                    continue;
                };
                let slice = AssetRef {
                    path: self.source.asset_path(&slice)?,
                    guid: slice.guid,
                };
                let Some(variant) = self.mob_of(&slice, NESTED_DEPTH)?.variant else {
                    continue;
                };
                let offset = position_of(&script.placement_of(*entity));
                mobs.extend(
                    known
                        .clips
                        .iter()
                        .map(|clip| (clip.start_s, offset, variant.clone())),
                );
            }
        }
        mobs.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(mobs)
    }

    /// The hazard object the area spawner of `script` keeps standing, with the spawner's live
    /// count and refill rule ([`HazardObject`]): an area spawner that spawns with its stage and
    /// keeps its population, whose slice has a creature vitals component and a timer of its own
    /// that removes it (no mob, whatever row it has); `None` for another slice.
    fn hazard(
        &mut self,
        script: &SliceScript,
    ) -> Result<Option<(u32, AreaRefill, HazardObject)>, DungeonScriptsBuildError> {
        for entity in script
            .entities
            .iter()
            .filter(|entity| !entity.waits_for_trigger())
        {
            let (Some(spawner), Some(rules)) = (&entity.spawner, entity.rules) else {
                continue;
            };
            let (Some(refill), Some(object)) = (
                area_refill(script, entity, spawner),
                named(spawner.slice.as_ref()),
            ) else {
                continue;
            };
            let object = AssetRef {
                path: self.source.asset_path(&object)?,
                guid: object.guid,
            };
            let Some(object_script) = read_script(
                &mut *self.source,
                &object.path,
                &mut self.report.missing_slices,
            )?
            else {
                continue;
            };
            let (_, life_s) = self.timed(&object_script)?;
            let Some(life_s) = life_s.filter(|_| object_script.has_vitals()) else {
                continue;
            };
            let hazard = HazardObject {
                slice: object.path,
                life_s,
                areas: effect_areas(&object_script),
            };
            return Ok(Some((rules.live_count.max(ONE_MOB), refill, hazard)));
        }
        Ok(None)
    }

    /// The slices the first spawner entity of `script` spawns ([`TargetSlice::spawned_slices`]):
    /// its `m_sliceAsset`, else its alias's entries.
    fn spawned_slices(
        &mut self,
        script: &SliceScript,
    ) -> Result<Vec<String>, DungeonScriptsBuildError> {
        match script
            .entities
            .iter()
            .find_map(|entity| entity.spawner.as_ref())
        {
            Some(spawner) => self.spawner_slices(spawner),
            None => Ok(Vec::new()),
        }
    }

    /// The slices spawner `spawner` spawns: its `m_sliceAsset`, else the entries of its
    /// `m_aliasAsset`; empty when it names neither.
    fn spawner_slices(
        &mut self,
        spawner: &Spawner,
    ) -> Result<Vec<String>, DungeonScriptsBuildError> {
        if let Some(slice) = named(spawner.slice.as_ref()) {
            return Ok(vec![self.source.asset_path(&slice)?]);
        }
        let Some(alias) =
            named(spawner.alias.as_ref()).filter(|alias| alias.path.ends_with(ALIAS_SUFFIX))
        else {
            return Ok(Vec::new());
        };
        let mut paths = Vec::new();
        for entry in self.alias(&alias.path)? {
            paths.push(self.source.asset_path(&entry.slice)?);
        }
        Ok(paths)
    }

    /// The mobs the delayed events of `script` spawn and the time its own delayed event
    /// removes it ([`TimedMob`], [`TargetSlice::lifetime_s`]): each event that starts with the
    /// slice and triggers one of its spawners that waits for a trigger spawns that spawner's
    /// mob at its place (in the order of their delays), and the first one that triggers a
    /// `DestroyGDEComponent` entity ends it.
    #[allow(
        clippy::type_complexity,
        reason = "delay, place and mob of each timed spawn"
    )]
    fn timed(
        &mut self,
        script: &SliceScript,
    ) -> Result<(Vec<(f32, [f32; 3], VitalsVariant)>, Option<f32>), DungeonScriptsBuildError> {
        let mut mobs = Vec::new();
        for (delay_s, id, event) in script.timed_events() {
            let Some(target) = script.entity(id).filter(|_| event == TriggerEvent::Trigger) else {
                continue;
            };
            let Some(spawned) = target
                .spawner
                .as_ref()
                .filter(|_| target.waits_for_trigger())
                .and_then(|spawner| named(spawner.slice.as_ref()))
            else {
                continue;
            };
            let spawned = AssetRef {
                path: self.source.asset_path(&spawned)?,
                guid: spawned.guid,
            };
            if let Some(variant) = self.mob_of(&spawned, NESTED_DEPTH)?.variant {
                mobs.push((delay_s, position_of(&script.placement_of(id)), variant));
            }
        }
        mobs.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok((mobs, script.lifetime_s()))
    }

    /// The waypoints of the spawner slice at `path`, from the spawner's own place.
    fn waypoints(&mut self, path: &str) -> Result<Option<PatrolPath>, DungeonScriptsBuildError> {
        let origin = Capital {
            rotation: NO_ROTATION,
            ..Capital::default()
        };
        Ok(self
            .source
            .root(path)?
            .and_then(|root| SpawnerSlice::of(&root))
            .map(|spawner| spawner.at(&origin)))
    }

    /// The members of the spawner slice at `path` ([`TargetSlice::members`]): each of its
    /// point spawner entities `spawners` with its vitals row, its place in the slice, the
    /// creature slice it spawns and its own waypoints, when they name more than one vitals row;
    /// empty when they all name one.
    fn spawner_members(
        &mut self,
        path: &str,
        script: &SliceScript,
        spawners: &[&ScriptEntity],
    ) -> Result<Vec<Member>, DungeonScriptsBuildError> {
        let mixed = spawners
            .iter()
            .filter_map(|entity| entity.variant.as_ref())
            .any(|variant| {
                spawners
                    .first()
                    .and_then(|first| first.variant.as_ref())
                    .is_some_and(|first| !first.vitals_id.eq_ignore_ascii_case(&variant.vitals_id))
            });
        if !mixed {
            return Ok(Vec::new());
        }
        let waypoints = self
            .source
            .root(path)?
            .and_then(|root| SpawnerSlice::of(&root));
        let mut members = Vec::with_capacity(spawners.len());
        for entity in spawners {
            let Some(variant) = entity.variant.clone() else {
                continue;
            };
            let offset = position_of(&script.placement_of(entity.id));
            let slices = match entity.spawner.as_ref() {
                Some(spawner) => self.spawner_slices(spawner)?,
                None => Vec::new(),
            };
            let own_waypoints = waypoints.as_ref().and_then(|waypoints| {
                waypoints.path_of(|waypoint| script.is_under(waypoint, entity.id), offset)
            });
            members.push(Member {
                variant,
                offset,
                slices,
                waypoints: own_waypoints,
            });
        }
        Ok(members)
    }

    /// The mob the slice `slice` spawns and how many of it one spawn makes: the creature row of a
    /// creature slice, else its own vitals row (a spawner slice's), or the mobs of the slices its
    /// spawners and its stages spawn, at most `depth` slices down (each open world spawn group
    /// spawns its encounter slice, which may spawn a nested one). No mob for a slice that leads to
    /// none. The mobs of the nested slices of one difficulty each (`_dt<n>`) are kept by
    /// difficulty.
    ///
    /// Observed for the creature row: `catacombs_ancientguardianheavy_boss` holds the vitals
    /// row `AncientGuardian_Heavy_Boss_Named_DG_Everfall_00` and the creature row
    /// `AncientGuardian_Heavy_Boss_Catacombs`, and the retail boss had the creature row. A slice
    /// without a place component or with a place and no damage receiver is no creature: a boss
    /// attack object that carries the boss's row
    /// (`catacombs_dryad_siren_boss_lightning_spear_planted`).
    fn mob_of(
        &mut self,
        slice: &AssetRef,
        depth: u32,
    ) -> Result<SliceMobs, DungeonScriptsBuildError> {
        let path = self.source.asset_path(slice)?;
        let Some(script) = read_script(&mut *self.source, &path, &mut self.report.missing_slices)?
        else {
            return Ok(SliceMobs::default());
        };
        let creature_row = script
            .creature_vitals()
            .zip(self.mobs.creatures.get(&slice.guid));
        if let Some((vitals_id, rows)) = creature_row {
            self.bodies.own_rows.insert(path.clone(), rows.clone());
            return Ok(SliceMobs::one(vitals_id, &path).with_boss_phases(&script));
        }
        if let Some(variant) = script.variant() {
            // A spawner slice with more than one spawner entity makes one mob for each (the
            // storm priest's `worldevent_ai_cultist_chaplain_minion`).
            let spawners: Vec<&ScriptEntity> = script
                .entities
                .iter()
                .filter(|entity| entity.variant.is_some())
                .collect();
            let members = self.spawner_members(&path, &script, &spawners)?;
            let mut variant = variant.clone();
            let spawned = self.spawned_creature(&script)?;
            if variant.vitals_id.is_empty()
                && let Some((row, _)) = &spawned
            {
                variant.vitals_id.clone_from(row);
            }
            return Ok(SliceMobs {
                variant: Some(variant),
                count: u32::try_from(spawners.len()).unwrap_or(ONE_MOB),
                delays_s: spawner_delays(&script, &spawners),
                by_difficulty: BTreeMap::new(),
                refill: None,
                alias_mobs: Vec::new(),
                members,
                boss_phases: spawned.map(|(_, phases)| phases).unwrap_or_default(),
            });
        }
        if depth == 0 {
            return Ok(SliceMobs::default());
        }
        // Each spawn: its slice, else its alias (the first slice of the alias that is a mob).
        // An area spawner makes its live count at its points (and refills them when it keeps
        // its population); a spawner that waits for a trigger spawns for its owner's AI or
        // timeline, not with the slice ([`ScriptEntity::waits_for_trigger`]).
        let spawned: Vec<SpawnedSlice> = script
            .entities
            .iter()
            .filter(|entity| !entity.waits_for_trigger())
            .flat_map(|entity| match &entity.stage {
                Some(stage) => stage
                    .spawns
                    .iter()
                    .map(|spawn| {
                        (
                            named(spawn.slice.as_ref()),
                            named(spawn.alias.as_ref()),
                            spawn.count,
                            None,
                            0.0,
                        )
                    })
                    .collect::<Vec<_>>(),
                None => entity
                    .spawner
                    .iter()
                    .map(|spawner| {
                        let area = area_refill(&script, entity, spawner);
                        let count = entity
                            .rules
                            .filter(|rules| rules.kind == SpawnerKind::Area)
                            .map_or(ONE_MOB, |rules| rules.live_count.max(ONE_MOB));
                        (
                            named(spawner.slice.as_ref()),
                            named(spawner.alias.as_ref()),
                            count,
                            area,
                            spawner_delay_s(&script, entity),
                        )
                    })
                    .collect(),
            })
            .collect();
        let mut found = SliceMobs::default();
        for (slice, alias, count, area, own_s) in spawned {
            let mut candidates: Vec<AliasSlice> = slice
                .into_iter()
                .map(|slice| AliasSlice {
                    slice,
                    percent: DIRECT_SLICE_PERCENT,
                })
                .collect();
            if let Some(alias) = alias.filter(|alias| alias.path.ends_with(ALIAS_SUFFIX)) {
                candidates.extend(self.alias(&alias.path)?);
            }
            let mut by_difficulty = BTreeMap::new();
            let mut first = None;
            let mut alias_mobs = Vec::new();
            for nested in &candidates {
                let mobs = self.mob_of(&nested.slice, depth - 1)?;
                for (difficulty, vitals_id) in &mobs.by_difficulty {
                    by_difficulty
                        .entry(*difficulty)
                        .or_insert_with(|| vitals_id.clone());
                }
                if let Some(variant) = &mobs.variant {
                    alias_mobs.push((variant.clone(), nested.percent));
                }
                if first.is_none() && mobs.variant.is_some() {
                    first = Some(mobs);
                }
            }
            if first.is_none()
                && let Some(mixed) = self.alias_creature_rows(&candidates)?
            {
                first = mixed.first().map(|(variant, _)| SliceMobs {
                    variant: Some(variant.clone()),
                    count: ONE_MOB,
                    ..SliceMobs::default()
                });
                alias_mobs = mixed;
            }
            if let Some(mobs) = first {
                // a refill comes by its own clock, not again after the event that turned its
                // spawner on
                let own_s = if area.is_some() { 0.0 } else { own_s };
                if found.delays_s.len() + mobs.delays_s.len() > 0 || own_s > 0.0 {
                    found.delays_s.resize(found.count as usize, 0.0);
                    let mut one_spawn = mobs.delays_s;
                    one_spawn.resize(mobs.count as usize, 0.0);
                    for delay_s in &mut one_spawn {
                        *delay_s += own_s;
                    }
                    found
                        .delays_s
                        .extend((0..count).flat_map(|_| one_spawn.iter().copied()));
                }
                found.count += count * mobs.count;
                found.variant = mobs.variant;
                // A mixed alias (more than one mob, none of one difficulty) keeps every mob.
                found.alias_mobs =
                    if alias_mobs.len() > ONE_MOB as usize && by_difficulty.is_empty() {
                        alias_mobs
                    } else {
                        mobs.alias_mobs
                    };
                found.by_difficulty = by_difficulty;
                found.refill = area.or(mobs.refill);
                found.boss_phases = mobs.boss_phases;
            }
        }
        // A creature slice whose own spawners spawn mobs is a body that calls its adds: its mob
        // is its own row, not the row of the first add. Observed (game paks, build 25810808):
        // `undead_admiral_brute_worldboss` holds the creature row `WB_Brute_Cutlass_AdmiralBrute`
        // and spawns `undead_shaman_admiral_worldboss`, whose row is
        // `WB_Brute_Cutlass_AdmiralBrute_ShamanMinion`; before this the boss slice got the
        // shaman's row.
        if found.variant.is_some()
            && let Some(row) = script.creature_vitals()
        {
            return Ok(SliceMobs::one(row, &path).with_boss_phases(&script));
        }
        Ok(found)
    }

    /// The mobs of a spawner's mixed alias `candidates`: each entry's own creature row with its weight, when the alias has more than one entry,
    /// every entry is a creature slice of no difficulty and no two have one row; else `None` (one slice with a
    /// creature row can be a boss's attack object, which is no mob). Observed (game paks, build
    /// 25810808): the area spawner of `admiral_brute_worldboss_addsintro` names no row and
    /// spawns the alias `alias_worldboss_admiralbrute_adds01`, whose four creature slices hold
    /// the rows `WB_Brute_Cutlass_AdmiralBrute_AlligatorMinion`, `..._GrenadierMinion`,
    /// `..._BloatedCorpseMinion` and `..._SailorSwordMinion`. Bug before: such a spawner slice
    /// had no mob here and then got a row of a sibling by its name (`..._OfficerMinion`).
    fn alias_creature_rows(
        &mut self,
        candidates: &[AliasSlice],
    ) -> Result<Option<Vec<(VitalsVariant, u32)>>, DungeonScriptsBuildError> {
        if candidates.len() <= ONE_MOB as usize {
            return Ok(None);
        }
        let mut rows: Vec<(VitalsVariant, u32)> = Vec::new();
        for candidate in candidates {
            let path = self.source.asset_path(&candidate.slice)?;
            // An alias of one creature per difficulty is no mix (the corrupted breaches).
            if slice_difficulty(&path).is_some() {
                return Ok(None);
            }
            let script = read_script(&mut *self.source, &path, &mut self.report.missing_slices)?;
            let Some(row) = script.as_deref().and_then(SliceScript::creature_vitals) else {
                return Ok(None);
            };
            if rows.iter().any(|(known, _)| known.vitals_id == row) {
                return Ok(None);
            }
            rows.push((
                VitalsVariant {
                    vitals_id: row.to_owned(),
                    ..VitalsVariant::default()
                },
                candidate.percent,
            ));
        }
        Ok(Some(rows))
    }

    /// The creature row and boss phases of the slice that the first spawner of `script` spawns
    /// ([`Self::spawned_slices`]): a point spawner whose `AIVariantProviderComponent` names no
    /// row spawns its creature slice with that slice's own row. Observed (game paks, build
    /// 25810808): `pointspawner_1wp_angryearth_sandworm_00` names no row and spawns
    /// `slices/characters/sandworm`, whose creature row is `Sandworm`, the row of the retail
    /// mob of that slice (mob prefab table); the world boss point spawners
    /// (`pointspawner_1wp_worldboss_admiralbrute`) are the same.
    fn spawned_creature(
        &mut self,
        script: &SliceScript,
    ) -> Result<Option<(String, Vec<BossPhaseConfig>)>, DungeonScriptsBuildError> {
        for path in self.spawned_slices(script)? {
            let spawned = read_script(&mut *self.source, &path, &mut self.report.missing_slices)?;
            if let Some(spawned) = &spawned
                && let Some(row) = spawned.creature_vitals()
            {
                return Ok(Some((row.to_owned(), spawned.boss_phases().to_vec())));
            }
        }
        Ok(None)
    }
}

/// One spawn of a slice's entity ([`EncounterBuilder::mob_of`]): its slice, its alias, how many
/// one spawn makes, its area spawner's refill rule, and when it comes ([`spawner_delay_s`]).
type SpawnedSlice = (
    Option<AssetRef>,
    Option<AssetRef>,
    u32,
    Option<AreaRefill>,
    f32,
);

/// One spawner a prefab spawn randomizer picks from, as read ([`RandomizerChoice`]).
#[derive(Debug)]
struct PickedSpawner {
    /// The mob of the slice it spawns.
    variant: VitalsVariant,
    /// Its place in the slice.
    offset: [f32; 3],
    /// Its point spawner's comeback after a death, seconds.
    respawn_s: Option<f32>,
    /// Its point spawner's detection volume radius, metres.
    stop_radius_m: Option<f32>,
}

/// The mobs a slice leads to ([`EncounterBuilder::mob_of`]).
#[derive(Debug, Default)]
struct SliceMobs {
    /// Its mob.
    variant: Option<VitalsVariant>,
    /// How many mobs one spawn makes.
    count: u32,
    /// When each of them comes, seconds after the spawn ([`TargetSlice::mob_delays_s`]); empty
    /// when all come with it.
    delays_s: Vec<f32>,
    /// The vitals row of each difficulty, when its nested slices hold one per difficulty.
    by_difficulty: BTreeMap<u32, String>,
    /// The refill rule of its area spawner, when it has one.
    refill: Option<AreaRefill>,
    /// Every mob of its spawner's mixed alias with its weight ([`TargetSlice::alias_mobs`]).
    alias_mobs: Vec<(VitalsVariant, u32)>,
    /// Each point spawner of a spawner slice with mixed mobs ([`TargetSlice::members`]).
    members: Vec<Member>,
    /// The boss phases of its mob's creature slice ([`TargetSlice::boss_phases`]).
    boss_phases: Vec<BossPhaseConfig>,
}

/// When the mob of spawner entity `spawner` of `script` comes, seconds after the slice: by the
/// first delayed event that triggers a spawner that waits for a trigger, or that turns on one that
/// is off at the load; 0 for another spawner.
fn spawner_delay_s(script: &SliceScript, spawner: &ScriptEntity) -> f32 {
    let waits = spawner.waits_for_trigger();
    if !waits && !spawner.inactive_at_load {
        return 0.0;
    }
    script
        .timed_events()
        .filter(|(_, target, event)| {
            if waits {
                *event == TriggerEvent::Trigger && *target == spawner.id
            } else {
                *event == TriggerEvent::Activate && script.is_under(spawner.id, *target)
            }
        })
        .map(|(delay_s, ..)| delay_s)
        .min_by(f32::total_cmp)
        .unwrap_or_default()
}

/// [`spawner_delay_s`] of each of `spawners`; empty when all are 0.
fn spawner_delays(script: &SliceScript, spawners: &[&ScriptEntity]) -> Vec<f32> {
    let delays: Vec<f32> = spawners
        .iter()
        .map(|spawner| spawner_delay_s(script, spawner))
        .collect();
    if delays.iter().all(|delay_s| *delay_s <= 0.0) {
        return Vec::new();
    }
    delays
}

/// One point spawner of a spawner slice with mixed mobs, as read ([`SpawnerMember`]).
#[derive(Debug)]
struct Member {
    /// Its mob.
    variant: VitalsVariant,
    /// Its place in the slice.
    offset: [f32; 3],
    /// The creature slices it spawns.
    slices: Vec<String>,
    /// Its own waypoints, from its place.
    waypoints: Option<PatrolPath>,
}

impl SliceMobs {
    /// One mob of vitals row `vitals_id` for the slice at `path` (kept by its difficulty when
    /// the slice names one).
    fn one(vitals_id: &str, path: &str) -> Self {
        Self {
            variant: Some(VitalsVariant {
                vitals_id: vitals_id.to_owned(),
                ..VitalsVariant::default()
            }),
            count: ONE_MOB,
            delays_s: Vec::new(),
            by_difficulty: slice_difficulty(path)
                .map(|difficulty| BTreeMap::from([(difficulty, vitals_id.to_owned())]))
                .unwrap_or_default(),
            refill: None,
            alias_mobs: Vec::new(),
            members: Vec::new(),
            boss_phases: Vec::new(),
        }
    }

    /// It with the boss phases of creature slice `script` ([`SliceScript::boss_phases`]).
    fn with_boss_phases(self, script: &SliceScript) -> Self {
        Self {
            boss_phases: script.boss_phases().to_vec(),
            ..self
        }
    }
}

/// The refill rule of the area spawner `spawner` of `entity` in `script`: its respawn range and
/// the places of its `m_locations` entities in the slice; `None` for a spawner that names no
/// locations, has no area rules or does not keep its population (`m_maintainPopulation`; the
/// survive wave's area spawners keep it, and retail brought its mobs back, `CATACOMBS5`
/// 1604.9 s), or that destroys its spawns when it is turned off (the holdout's area spawners
/// keep their population too but brought no dead back:
/// [`Spawner::destroys_spawns_on_deactivate`]; Inferred: that field is what stops the
/// comebacks, being the one spawner field the holdout and the refilling spawners do not share)
/// ([`AreaRefill`]).
fn area_refill(
    script: &SliceScript,
    entity: &ScriptEntity,
    spawner: &Spawner,
) -> Option<AreaRefill> {
    let rules = entity
        .rules
        .filter(|rules| rules.kind == SpawnerKind::Area && rules.maintain_population)?;
    if spawner.locations.is_empty() || spawner.destroys_spawns_on_deactivate {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, reason = "metres of a slice")]
    let points = spawner
        .locations
        .iter()
        .filter_map(|id| script.entities.iter().find(|point| point.id == *id))
        .map(|point| {
            let place = point.world.unwrap_or(point.local).translation;
            [place[0] as f32, place[1] as f32, place[2] as f32]
        })
        .collect();
    Some(AreaRefill {
        respawn_s: rules.respawn_s,
        points,
    })
}

/// The effect areas of the hazard object slice `script` ([`EffectArea`]): each entity with an
/// area status effect and a detection sphere that its own delayed events turn on and off.
fn effect_areas(script: &SliceScript) -> Vec<EffectArea> {
    let event_at = |id: u64, wanted: TriggerEvent| {
        script
            .timed_events()
            .find(|(_, entity, event)| *entity == id && *event == wanted)
            .map(|(delay_s, _, _)| delay_s)
    };
    script
        .entities
        .iter()
        .filter(|entity| !entity.area_effects.is_empty())
        .filter_map(|entity| {
            Some(EffectArea {
                effects: entity.area_effects.clone(),
                radius_m: entity.detection_radius_m?,
                on_s: event_at(entity.id, TriggerEvent::Activate)?,
                off_s: event_at(entity.id, TriggerEvent::Deactivate)?,
            })
        })
        .collect()
}

/// What the builder knows of the mobs.
#[derive(Debug, Clone, Copy)]
pub struct MobSources<'a> {
    /// The level of each vitals row, by lower-case id ([`vitals_levels`]).
    pub levels: &'a HashMap<String, u32>,
    /// The `Family` of each vitals row, by lower-case id ([`vitals_families`]).
    pub families: &'a HashMap<String, String>,
    /// The creature slices that are mobs ([`MobTables::creatures`]): one spawns with its own
    /// creature row ([`EncounterBuilder::mob_of`]).
    pub creatures: &'a CreatureRows,
    /// The `GatherableEntryID` of each variation row, by lower-case table id and variant id
    /// ([`MobTables::variants`]).
    pub variants: &'a HashMap<(String, String), String>,
    /// The vitals categories that there are ([`MobTables::categories`]).
    pub categories: &'a AreaPostfixes,
}

/// `asset` when it names a pak path.
pub(crate) fn named(asset: Option<&AssetRef>) -> Option<AssetRef> {
    asset.filter(|asset| !asset.path.is_empty()).cloned()
}

/// The difficulty of the slice at `path` (its file name ends in `_dt<n>` or `_l<n>`).
fn slice_difficulty(path: &str) -> Option<u32> {
    let stem = path
        .rsplit('/')
        .next()?
        .strip_suffix(DYNAMIC_SLICE_SUFFIX)?;
    let (_, last) = stem.rsplit_once('_')?;
    DIFFICULTY_MARKS
        .iter()
        .find_map(|mark| last.strip_prefix(mark))
        .and_then(|number| number.parse().ok())
}

/// Gives the grouped encounters (the corrupted breaches) the mobs of the difficulties their
/// slices name none for: a slice or nested slice of a difficulty without a mob
/// takes the row of a sibling difficulty's with that difficulty's mark (`Corruption_Impaler_DT2`
/// gives `Corruption_Impaler_DT5` when the vitals table has it; Inferred from the rows' names).
fn fill_grouped_encounters(
    encounters: &mut [Encounter],
    levels: &HashMap<String, u32>,
    report: &mut DungeonScriptsReport,
) {
    for encounter in encounters
        .iter_mut()
        .filter(|encounter| encounter.spawn_group.is_some())
    {
        for target in &mut encounter.targets {
            fill_sibling_mobs(target, levels, report);
        }
    }
}

/// Gives the difficulty slices of `target` without a mob, and the missing difficulties of the
/// nested slices' mobs, a sibling difficulty's row with their mark (see
/// [`fill_grouped_encounters`]).
fn fill_sibling_mobs(
    target: &mut Target,
    levels: &HashMap<String, u32>,
    report: &mut DungeonScriptsReport,
) {
    let siblings: Vec<(u32, String)> = target
        .slices
        .iter()
        .filter_map(|slice| Some((slice.difficulty?, slice.mob.as_ref()?.vitals_id.clone())))
        .collect();
    for slice in &mut target.slices {
        if slice.mob.is_none()
            && let Some(difficulty) = slice.difficulty
            && let Some(mob) = sibling_mob(&siblings, difficulty, levels)
        {
            slice.mob = Some(mob);
            report.sibling_mobs += 1;
        }
        if slice.difficulty_mobs.is_empty() {
            continue;
        }
        let nested: Vec<(u32, String)> = slice
            .difficulty_mobs
            .iter()
            .map(|(difficulty, mob)| (*difficulty, mob.vitals_id.clone()))
            .collect();
        for difficulty in FIRST_DIFFICULTY..=LAST_DIFFICULTY {
            if slice.difficulty_mobs.contains_key(&difficulty) {
                continue;
            }
            if let Some(mob) = sibling_mob(&nested, difficulty, levels) {
                slice.difficulty_mobs.insert(difficulty, mob);
                report.sibling_mobs += 1;
            }
        }
    }
}

/// The mob of `difficulty` from the rows `siblings` of other difficulties: a row whose id ends
/// in its difficulty's mark, with the mark of `difficulty`, when the vitals table has that row.
fn sibling_mob(
    siblings: &[(u32, String)],
    difficulty: u32,
    levels: &HashMap<String, u32>,
) -> Option<TargetMob> {
    siblings.iter().find_map(|(known, vitals)| {
        let mark = format!("{ROW_DIFFICULTY_MARK}{known}");
        let base = vitals
            .len()
            .checked_sub(mark.len())
            .filter(|&at| vitals.is_char_boundary(at) && vitals[at..].eq_ignore_ascii_case(&mark))
            .map(|at| &vitals[..at])?;
        let vitals_id = format!("{base}{ROW_DIFFICULTY_MARK}{difficulty}");
        let level = *levels.get(&vitals_id.to_lowercase())?;
        Some(TargetMob {
            vitals_id,
            category_id: String::new(),
            level,
            buckets: None,
        })
    })
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::UUID_SIZE;
    use nw_world::level_script::{
        AREA_SPAWNER_TYPE, AREA_STATUS_EFFECT_TYPE, CLIP_END_NAME, CLIP_START_NAME,
        DETECTABLE_OBJECT_TYPE, DETECTION_VOLUME_TYPE, LAYER_ASSIGNMENTS_NAME, LAYER_ID_NAME,
        PLAYERS_CONSTRAINT_TYPE, POINT_LOCATION_TYPE, PREFAB_SPAWN_RANDOMIZER_TYPE,
        SPAWNER_SETTINGS_TYPE, TIMELINE_CLIPS_NAME, TIMELINE_LAYERS_NAME, TIMELINE_TYPE,
    };
    use nw_world::level_script::{
        CREATURE_VITALS_NAME, CREATURE_VITALS_TYPE, DELAYED_EVENT_TYPE, DESTROY_GDE_TYPE,
        ENCOUNTER_MANAGER_TYPE, ENCOUNTER_STAGE_TYPE, GATHERABLE_CONTROLLER_TYPE,
        POINT_SPAWNER_TYPE, PREFAB_SPAWNER_TYPE, VARIANT_PROVIDER_TYPE, objective_type,
    };
    use nw_world::level_script::{
        EncounterManager, EncounterStage, GATHERABLE_ENTRY_NAME, ReplicatedComponent,
        SELECTED_VARIANT_NAME, SpawnDefinition, VARIATION_DATA_TYPE, VARIATION_TABLE_NAME,
    };

    use super::*;

    /// No variation rows: the slices' own gatherables.
    static NO_VARIANTS: std::sync::LazyLock<HashMap<(String, String), String>> =
        std::sync::LazyLock::new(HashMap::new);
    /// The vitals categories of the tests' tables.
    static CATEGORIES: std::sync::LazyLock<AreaPostfixes> =
        std::sync::LazyLock::new(|| AreaPostfixes::of([], [VITALS]));

    const SCRIPT: &str = "slices/dungeon/levelscripts/testdungeon.dynamicslice";
    const ENCOUNTER: &str = "slices/dungeon_eventmanager/encounters/dg_enc_test_boss.dynamicslice";
    const SPAWNER: &str = "slices/dungeon_eventmanager/spawners/dg_test_boss.dynamicslice";
    const CREATURE: &str = "slices/characters/test_add.dynamicslice";
    const ALIAS: &str = "sharedassets/genericassets/aliasassets/dungeon/test.aliasasset";
    const CHEST: &str = "slices/interactobjects/dungeonlootcontainers/chest.dynamicslice";
    const SPAWNED_CHEST: &str = "coatgen/1/pointspawner_test_chest_1.dynamicslice";
    const VITALS: &str = "Undead_Brute_DG_Test";
    const NAMED_ADD: &str = "Ghost_Named_Test";
    const LEVEL: u32 = 25;
    const PLACE: [f32; 3] = [780.0, 674.0, 134.0];
    const ENCOUNTER_OFFSET: [f32; 3] = [106.0, 232.0, 7.0];

    /// A made-up arena slice: every entity its arena part names, at the place of a turned capital.
    /// The capital's id is the retail pair of `nw_world::capitals`.
    #[test]
    fn an_arena_is_the_parts_its_root_names_at_the_place_of_its_capital() {
        const ROOT: u64 = 1;
        const STAGE: u64 = 2;
        const INTERACT: u64 = 3;
        const KEY_WAIT: u64 = 4;
        const VOLUME: u64 = 5;
        const EXIT: u64 = 6;
        const RADIUS_M: f32 = 20.0;
        let part = |kind, index| ReplicatedComponent { kind, index };
        let entity = |id: u64, x: f64, replicated: Vec<ReplicatedComponent>| ScriptEntity {
            id,
            replicated,
            local: Transform {
                translation: [x, 0.0, 0.0],
                ..Transform::default()
            },
            ..ScriptEntity::default()
        };
        let mut script = SliceScript {
            entities: vec![
                ScriptEntity {
                    manager: Some(EncounterManager::default()),
                    arena: Some(ArenaParts {
                        component_id: 77,
                        interact: INTERACT,
                        key_wait: KEY_WAIT,
                        bounds: VOLUME,
                        activation: VOLUME,
                        exit: EXIT,
                    }),
                    ..entity(
                        ROOT,
                        0.0,
                        vec![
                            part(ReplicatedKind::Arena, 7),
                            part(ReplicatedKind::Manager, 8),
                        ],
                    )
                },
                ScriptEntity {
                    stage: Some(EncounterStage::default()),
                    ..entity(STAGE, 0.0, vec![part(ReplicatedKind::Stage, 9)])
                },
                entity(INTERACT, 3.0, vec![part(ReplicatedKind::Interact, 10)]),
                entity(KEY_WAIT, 0.0, Vec::new()),
                ScriptEntity {
                    shape: Some(Geometry::Sphere { radius: RADIUS_M }),
                    ..entity(VOLUME, 0.0, Vec::new())
                },
                entity(EXIT, 30.0, Vec::new()),
            ],
        };
        // A quarter turn: the slice's x is the level's y.
        let half_turn = std::f32::consts::FRAC_PI_4;
        let capital = ScriptCapital {
            script: SCRIPT.to_owned(),
            guid: "f6593b66-abc3-7460-7a4d-5afaeb8b2620".to_owned(),
            asset: String::new(),
            place: Transform::placed(
                [100.0, 200.0, 50.0],
                [0.0, 0.0, half_turn.sin(), half_turn.cos()],
                UNIT_SCALE,
            ),
        };
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        let arena = arena_of(&script, &capital).expect("arena");
        assert_eq!(Some(arena.capital), capital_id(&capital.guid));
        assert_eq!((arena.main_entity, arena.component_id), (ROOT, 77));
        assert_eq!((arena.component, arena.manager), (7, 8));
        assert_eq!((arena.stages, arena.interact_component), (vec![9], 10));
        assert_eq!(arena.key_wait, KEY_WAIT);
        assert!(near(arena.interact, [100.0, 203.0, 50.0]));
        assert!(near(arena.exit, [100.0, 230.0, 50.0]));
        assert!((arena.exit_yaw_deg - 90.0).abs() < 1e-3);
        assert_eq!(arena.bounds.shape, Geometry::Sphere { radius: RADIUS_M });
        script.entities.pop();
        script.entities[0].arena = None;
        assert_eq!(arena_of(&script, &capital), None, "no arena part");
    }

    #[test]
    fn an_area_takes_the_shape_it_names_and_only_a_ball_or_an_exact_one_has_no_box() {
        const PIT: u64 = 1;
        const SHAPE: u64 = 2;
        const RADIUS_M: f32 = 4.0;
        const HALF_M: f32 = 1.0;
        const AT: [f32; 3] = [100.0, 200.0, 50.0];
        // half of a turn of 45 degrees about the up axis
        const HALF_TURN: f32 = std::f32::consts::FRAC_PI_8;
        let radius = vec![value("m_radius", &HALF_M.to_be_bytes())];
        let own_shape = typed(
            named("element", radius),
            crate::collision::types::QUERY_SHAPE_SPHERE,
        );
        let script = |shape: Geometry, shape_entity: Option<u64>, exact: bool| SliceScript {
            entities: vec![
                ScriptEntity {
                    id: PIT,
                    detection_shape: Some((own_shape.clone(), [0.0; 3])),
                    detection_shape_entity: shape_entity,
                    detects: true,
                    detects_exact_shape: exact,
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: SHAPE,
                    shape: Some(shape),
                    ..ScriptEntity::default()
                },
            ],
        };
        let volume = |script: &SliceScript| {
            let place_of = |id: u64| {
                let at = if id == SHAPE { AT } else { [0.0; 3] };
                let turn = [0.0, 0.0, HALF_TURN.sin(), HALF_TURN.cos()];
                nw_world::collision::place_of(turn, 1.0, at)
            };
            area_volume(script, &script.entities[0], place_of).expect("a volume")
        };
        let holds =
            |volume: &Detector, side: f32| volume.contains([AT[0] + side, AT[1] + side, AT[2]]);
        let ball = Geometry::Sphere { radius: RADIUS_M };
        for exact in [true, false] {
            let volume = volume(&script(ball.clone(), Some(SHAPE), exact));
            assert_eq!(volume.shape, ball, "a ball stays a ball");
        }
        // a pole along the x axis, turned by 45 degrees
        let pole = Geometry::Box {
            half_extents: [RADIUS_M, HALF_M, HALF_M],
        };
        let half_box_m = (RADIUS_M + HALF_M) * std::f32::consts::FRAC_1_SQRT_2;
        let exact = volume(&script(pole.clone(), Some(SHAPE), true));
        assert_eq!(exact.shape, pole);
        assert!(holds(&exact, 2.0) && !exact.contains([AT[0] + 2.0, AT[1] - 2.0, AT[2]]));
        let boxed = volume(&script(pole.clone(), Some(SHAPE), false));
        assert!(boxed.contains([AT[0] + 2.0, AT[1] - 2.0, AT[2]]));
        assert!(holds(&boxed, half_box_m - 0.1) && !holds(&boxed, half_box_m + 0.1));
        let music = SliceScript {
            entities: vec![ScriptEntity {
                id: SHAPE,
                shape: Some(pole.clone()),
                trigger_area: true,
                ..ScriptEntity::default()
            }],
        };
        assert_eq!(volume(&music).shape, pole, "it has no detection volume");
        let own = volume(&script(ball, None, true));
        assert!(own.contains([0.5, 0.0, 0.0]) && !holds(&own, 0.0));
    }

    /// the tower fight of 99A names its own engine cylinder, which has its middle on the floor;
    /// the query shape beside it is an old capsule
    #[cfg(feature = "local-data")]
    #[test]
    fn the_tower_fight_holds_a_player_on_its_floor_by_its_named_cylinder() {
        const TORMENT: &str =
            "slices/worldevents/msq2_everfall/enc_quest_99a_msq_09_torment.dynamicslice";
        const FLOOR: [f32; 3] = [9534.756, 4516.8745, 153.844_07];
        const FEET_Z_M: f32 = 154.06;
        const HALF_HEIGHT_M: f32 = 5.0;
        let index = PakIndex::open(&nw_formats::local_data::game_dir()).expect("paks");
        let bytes = index.read(TORMENT).expect("the slice");
        let root = crate::world::stream_of(TORMENT, &bytes).expect("a slice");
        let script = slice_script(&root).expect("a script");
        let mut detecting = script.entities.iter().filter(|entity| entity.detects);
        let arena = detecting.next().expect("its volume");
        assert_eq!(arena.detection_shape_entity, Some(arena.id));
        let place = nw_world::collision::place_of([0.0, 0.0, 0.0, 1.0], 1.0, FLOOR);
        let volume = area_volume(&script, arena, |_| place).expect("a volume");
        let holds = |z: f32| volume.contains([FLOOR[0], FLOOR[1], z]);
        assert!(holds(FEET_Z_M), "{volume:?}");
        assert!(holds(FLOOR[2] - HALF_HEIGHT_M + 0.1) && holds(FLOOR[2] + HALF_HEIGHT_M - 0.1));
        assert!(!holds(FLOOR[2] - HALF_HEIGHT_M - 0.1) && !holds(FLOOR[2] + HALF_HEIGHT_M + 0.1));
    }

    /// the lightning field gives its effect to a player under the foot of its prism
    #[test]
    fn an_area_that_ignores_the_height_takes_what_is_over_and_under_it() {
        const SIDE_M: f32 = 4.0;
        const FAR_M: f32 = 100.0;
        let prism = nw_world::effect_areas::prism_mesh(
            &[[0.0, 0.0], [SIDE_M, 0.0], [SIDE_M, SIDE_M], [0.0, SIDE_M]],
            1.0,
        )
        .expect("a prism");
        let shapes = [
            prism,
            Geometry::Sphere { radius: SIDE_M },
            Geometry::Capsule {
                from: [0.0, 0.0, -1.0],
                to: [0.0, 0.0, 1.0],
                radius: SIDE_M,
            },
            Geometry::Box {
                half_extents: [SIDE_M; 3],
            },
        ];
        for shape in shapes {
            let holds = |any_height: bool, point: [f32; 3]| {
                let area = ScriptEntity {
                    shape: Some(shape.clone()),
                    detects_exact_shape: true,
                    detects_any_height: any_height,
                    ..ScriptEntity::default()
                };
                let script = SliceScript::default();
                let (volume, _) =
                    shape_of_area(&script, &area, |_| nw_world::collision::IDENTITY_AFFINE)
                        .expect("a volume");
                volume.contains(point)
            };
            for height in [-FAR_M, FAR_M] {
                assert!(holds(true, [2.0, 1.0, height]), "{shape:?}");
                assert!(!holds(true, [2.0, SIDE_M + 1.0, height]), "{shape:?}");
                assert!(!holds(false, [2.0, 1.0, height]), "{shape:?}");
            }
        }
    }

    /// a leaning area that ignores the height is no wider than its ground plan, with the box around
    /// it too
    #[test]
    fn a_leaning_area_that_ignores_the_height_stays_over_its_ground() {
        const SIDE_M: f32 = 4.0;
        // half of a lean of 10 degrees about the x axis
        const HALF_LEAN: f32 = std::f32::consts::PI / 36.0;
        const AT: [f32; 3] = [100.0, 200.0, 50.0];
        const FAR_M: f32 = 100.0;
        let corners = [
            [-SIDE_M, -SIDE_M],
            [SIDE_M, -SIDE_M],
            [SIDE_M, SIDE_M],
            [-SIDE_M, SIDE_M],
        ];
        let shapes = [
            prism_mesh(&corners, 1.0).expect("a prism"),
            Geometry::Box {
                half_extents: [SIDE_M; 3],
            },
            Geometry::Sphere { radius: SIDE_M },
        ];
        for shape in shapes {
            let area = ScriptEntity {
                shape: Some(shape.clone()),
                detects: true,
                detects_any_height: true,
                ..ScriptEntity::default()
            };
            let lean = [HALF_LEAN.sin(), 0.0, 0.0, HALF_LEAN.cos()];
            let volume = area_volume(&SliceScript::default(), &area, |_| {
                nw_world::collision::place_of(lean, 1.0, AT)
            })
            .expect("a volume");
            for height in [-FAR_M, 0.0, FAR_M] {
                let holds = |side: f32| volume.contains([AT[0], AT[1] + side, AT[2] + height]);
                assert!(holds(SIDE_M - 0.5) && holds(0.5 - SIDE_M), "{shape:?}");
                assert!(!holds(SIDE_M + 2.0) && !holds(-SIDE_M - 2.0), "{shape:?}");
            }
        }
    }

    /// An area spawner that keeps its population refills at its location entities in its
    /// respawn range; a point spawner, an area spawner without locations and one that does not
    /// keep its population (the soul harvester's flight spawner) hold no refill.
    #[test]
    fn an_area_spawner_refills_at_its_location_entities() {
        use nw_world::level_script::SpawnerRules;
        let rules = SpawnerRules {
            kind: SpawnerKind::Area,
            live_count: 4,
            respawn_s: [2.0, 7.0],
            spawn_on_enable: true,
            respawn_after_death: false,
            maintain_population: true,
        };
        let point = |id: u64, translation: [f64; 3]| ScriptEntity {
            id,
            name: "EnemySp".to_owned(),
            local: Transform {
                translation,
                ..Transform::default()
            },
            ..ScriptEntity::default()
        };
        let spawner = Spawner {
            locations: vec![2, 3],
            ..Spawner::default()
        };
        let group = ScriptEntity {
            id: 1,
            spawner: Some(spawner.clone()),
            rules: Some(rules),
            ..ScriptEntity::default()
        };
        let script = SliceScript {
            entities: vec![
                group.clone(),
                point(2, [-9.0, 0.0, 0.0]),
                point(3, [0.0, 7.5, 0.0]),
            ],
        };
        let refill = area_refill(&script, &group, &spawner).expect("an area spawner");
        assert_eq!(refill.respawn_s, [2.0, 7.0]);
        assert_eq!(refill.points, [[-9.0, 0.0, 0.0], [0.0, 7.5, 0.0]]);
        let point_rules = ScriptEntity {
            rules: Some(SpawnerRules {
                kind: SpawnerKind::Point,
                ..rules
            }),
            ..group.clone()
        };
        assert!(area_refill(&script, &point_rules, &spawner).is_none());
        assert!(area_refill(&script, &group, &Spawner::default()).is_none());
        let kept_population_off = ScriptEntity {
            rules: Some(SpawnerRules {
                maintain_population: false,
                ..rules
            }),
            ..group.clone()
        };
        assert!(area_refill(&script, &kept_population_off, &spawner).is_none());
        let holdout_spawner = Spawner {
            destroys_spawns_on_deactivate: true,
            ..spawner
        };
        assert!(
            area_refill(&script, &group, &holdout_spawner).is_none(),
            "a spawner that destroys its spawns when turned off brings no dead back"
        );
    }
    const LOCATION_OFFSET: [f32; 3] = [2.0, 3.0, 0.0];
    const NO_PARENT: u64 = 0xffff_ffff;
    const ASSET_HINT_LENGTH_AT: usize = 48;

    /// The slices of a test level, by path.
    struct Slices(HashMap<String, Element>);

    impl SliceSource for Slices {
        fn root(&mut self, path: &str) -> Result<Option<Arc<Element>>, DungeonScriptsBuildError> {
            Ok(self.0.get(path).cloned().map(Arc::new))
        }
    }

    fn named(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    fn value(name: &str, bytes: &[u8]) -> Element {
        Element::with_value(lowercase_crc32(name), bytes.to_vec())
    }

    fn typed(mut element: Element, type_id: [u8; UUID_SIZE]) -> Element {
        element.type_id = type_id;
        element
    }

    fn id_holder(name: &str, id: u64) -> Element {
        named(name, vec![value("Id", &id.to_be_bytes())])
    }

    fn asset(name: &str, guid: u8, hint: &str) -> Element {
        let mut bytes = vec![guid; UUID_SIZE];
        bytes.resize(ASSET_HINT_LENGTH_AT, 0);
        bytes.extend(u64::try_from(hint.len()).expect("length").to_be_bytes());
        bytes.extend(hint.as_bytes());
        value(name, &bytes)
    }

    fn transform(parent: u64, translation: [f32; 3]) -> Element {
        let mut floats = Vec::new();
        for column in [
            [1.0_f32, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            translation,
        ] {
            for cell in column {
                floats.extend(cell.to_be_bytes());
            }
        }
        named(
            "element",
            vec![value("m_localTM", &floats), id_holder("m_parentId", parent)],
        )
    }

    fn entity(id: u64, name: &str, components: Vec<Element>) -> Element {
        named(
            "element",
            vec![
                id_holder("Id", id),
                value("Name", name.as_bytes()),
                named("Components", components),
            ],
        )
    }

    fn slice(entities: Vec<Element>) -> Element {
        named(
            "root",
            vec![named(
                "Components",
                vec![named("element", vec![named("Entities", entities)])],
            )],
        )
    }

    fn spawner(path: &str) -> Element {
        typed(
            named("element", vec![asset("m_sliceAsset", 1, path)]),
            PREFAB_SPAWNER_TYPE,
        )
    }

    fn level() -> Slices {
        let script = slice(vec![
            entity(1, "Encounters", vec![transform(NO_PARENT, [0.0; 3])]),
            entity(
                2,
                "EncounterBoss",
                vec![transform(1, ENCOUNTER_OFFSET), spawner(ENCOUNTER)],
            ),
            entity(
                3,
                "LockedChest",
                vec![transform(1, [1.0; 3]), spawner(CHEST)],
            ),
        ]);
        let manager = typed(
            named(
                "element",
                vec![
                    value("m_autoActivate", &[1]),
                    named(
                        "m_stages",
                        vec![named("element", vec![id_holder("EntityId", 11)])],
                    ),
                ],
            ),
            ENCOUNTER_MANAGER_TYPE,
        );
        let wave = typed(
            named(
                "element",
                vec![
                    named("m_stages", Vec::new()),
                    named(
                        "m_spawnTimeline",
                        vec![named(
                            "element",
                            vec![
                                asset("m_sliceAsset", 2, SPAWNER),
                                asset("m_aliasAsset", 0, ""),
                                value("m_count", &1_u32.to_be_bytes()),
                                named(
                                    "m_spawnLocations",
                                    vec![named("element", vec![id_holder("EntityId", 12)])],
                                ),
                            ],
                        )],
                    ),
                    named(
                        "m_objectives",
                        vec![named(
                            "element",
                            vec![typed(
                                named(
                                    "element",
                                    vec![
                                        asset("m_trackedSlice", 0, ""),
                                        asset("m_trackedAlias", 3, ALIAS),
                                        value("m_requiredCount", &2_u32.to_be_bytes()),
                                    ],
                                ),
                                objective_type::SLICE_DESTROYED,
                            )],
                        )],
                    ),
                ],
            ),
            ENCOUNTER_STAGE_TYPE,
        );
        let encounter = slice(vec![
            entity(
                10,
                "DG_Enc_Test_Boss",
                vec![transform(NO_PARENT, [0.0; 3]), manager],
            ),
            entity(11, "Wave_01", vec![transform(10, [0.0; 3]), wave]),
            entity(12, "Location", vec![transform(10, LOCATION_OFFSET)]),
        ]);
        let variant = typed(
            named(
                "element",
                vec![
                    value("m_vitalsTableRowId", VITALS.as_bytes()),
                    value("m_vitalsCategoryTableRowId", VITALS.as_bytes()),
                    value("m_vitalsLevel", &0_u32.to_be_bytes()),
                ],
            ),
            VARIANT_PROVIDER_TYPE,
        );
        let boss_spawner = slice(vec![entity(20, "Spawner", vec![variant])]);
        // A creature prefab: its vitals component names no row (its spawner's export point does).
        let creature = slice(vec![entity(
            30,
            "Add",
            vec![typed(named("element", Vec::new()), CREATURE_VITALS_TYPE)],
        )]);
        let alias = named(
            "root",
            vec![named(
                "slices",
                vec![named(
                    "element",
                    vec![
                        asset("slice", 4, CREATURE),
                        value("Percent", &100_u32.to_be_bytes()),
                    ],
                )],
            )],
        );
        let chest = slice(vec![entity(
            40,
            "Chest",
            vec![typed(
                named("element", vec![value("m_lootTableId", b"ChestLootElite")]),
                GATHERABLE_CONTROLLER_TYPE,
            )],
        )]);
        Slices(HashMap::from([
            (SCRIPT.to_owned(), script),
            (ENCOUNTER.to_owned(), encounter),
            (SPAWNER.to_owned(), boss_spawner),
            (CREATURE.to_owned(), creature),
            (ALIAS.to_owned(), alias),
            (CHEST.to_owned(), chest),
        ]))
    }

    /// A slice whose spawner spawns an encounter slice itself is a group (the point spawners of
    /// Imhotep, the Remnant and Ezra); one whose spawners spawn only other slices, an encounter
    /// slice itself and a slice that is not there are none.
    #[test]
    fn a_slice_that_spawns_an_encounter_itself_is_a_group() {
        let mut source = level();
        assert!(spawns_encounter(&mut source, SCRIPT).expect("read"));
        assert!(!spawns_encounter(&mut source, CHEST).expect("read"));
        assert!(!spawns_encounter(&mut source, ENCOUNTER).expect("read"));
        assert!(!spawns_encounter(&mut source, "slices/not_there.dynamicslice").expect("read"));
        let only_a_chest = slice(vec![entity(
            50,
            "LockedChest",
            vec![transform(NO_PARENT, [0.0; 3]), spawner(CHEST)],
        )]);
        source.0.insert(SPAWNED_CHEST.to_owned(), only_a_chest);
        assert!(!spawns_encounter(&mut source, SPAWNED_CHEST).expect("read"));
        assert!(is_point_spawner(
            "coatgen/ca8a9c5e/pointspawner_1wp_stand_named_remnant_1992009678.dynamicslice"
        ));
        assert!(!is_point_spawner(SCRIPT));
    }

    #[test]
    fn a_story_instance_script_is_found_without_its_slices_folder() {
        let wanted = script_slice_path("Dungeon/MedeaWindsward/MedeaScript");
        assert_eq!(
            placed_script("Dungeon/MedeaWindsward/MedeaScript", |path| path == wanted).as_deref(),
            Some(wanted.as_str())
        );
        let generated =
            "CoatGen\\\\efc337e6\\WorldEvent_SpawnGroup_Single_Master_3815808514.dynamicslice";
        assert_eq!(
            placed_script(generated, is_spawn_group).as_deref(),
            Some("coatgen/efc337e6/worldevent_spawngroup_single_master_3815808514.dynamicslice")
        );
        assert_eq!(
            placed_script("Dungeon/Other/OtherScript", |path| path == wanted),
            None
        );
    }

    #[test]
    fn a_level_script_makes_its_encounters_and_chests_in_world_metres() {
        let mut source = level();
        let mut report = DungeonScriptsReport::default();
        let levels = HashMap::from([(VITALS.to_lowercase(), LEVEL)]);
        let placement = Transform::placed(PLACE, [0.0, 0.0, 0.0, 1.0], UNIT_SCALE);
        let points = [EncounterPoint {
            vitals_id: NAMED_ADD.to_owned(),
            level: LEVEL,
            position: [
                PLACE[0] + ENCOUNTER_OFFSET[0],
                PLACE[1] + ENCOUNTER_OFFSET[1],
                PLACE[2] + ENCOUNTER_OFFSET[2],
            ],
        }];
        let level = build_level(
            &mut source,
            SCRIPT,
            placement,
            MobSources {
                levels: &levels,
                families: &HashMap::new(),
                creatures: &CreatureRows::new(),
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &points,
            &mut report,
        )
        .expect("build")
        .expect("level");
        assert_eq!(level.encounters.len(), 1);
        let encounter = &level.encounters[0];
        assert_eq!(encounter.name, "EncounterBoss");
        assert!(encounter.auto_activate);
        let at = |offsets: &[[f32; 3]]| {
            let mut sum = PLACE;
            for offset in offsets {
                for (cell, add) in sum.iter_mut().zip(offset) {
                    *cell += add;
                }
            }
            sum
        };
        assert_eq!(encounter.position, at(&[ENCOUNTER_OFFSET]));
        assert_eq!(encounter.top_stages, [0]);
        let stage = &encounter.stages[0];
        assert_eq!(stage.name, "Wave_01");
        assert_eq!(
            stage.spawns[0].locations,
            [at(&[ENCOUNTER_OFFSET, LOCATION_OFFSET])]
        );
        let boss = &encounter.targets[stage.spawns[0].target];
        assert_eq!(
            boss.slices[0].mob,
            Some(TargetMob {
                vitals_id: VITALS.to_owned(),
                category_id: VITALS.to_owned(),
                level: LEVEL,
                buckets: None,
            })
        );
        let ObjectiveSpec::SliceDestroyed { target, required } = &stage.objectives[0].kind else {
            panic!("slice destroyed objective");
        };
        assert_eq!(*required, 2);
        let adds = &encounter.targets[target.expect("alias target")];
        assert_eq!(adds.name, ALIAS);
        assert_eq!(adds.slices[0].path, CREATURE);
        assert_eq!(adds.slices[0].percent, 100);
        assert_eq!(
            adds.slices[0].mob,
            Some(TargetMob {
                vitals_id: NAMED_ADD.to_owned(),
                category_id: String::new(),
                level: LEVEL,
                buckets: None,
            }),
            "the creature slice takes the encounter point its spawners do not name"
        );
        assert_eq!(level.chests.len(), 1);
        assert_eq!(level.chests[0].loot_table, "ChestLootElite");
        assert_eq!(report.encounters, 1);
        assert_eq!((report.spawner_mobs, report.other_slices), (1, 1));
    }

    /// `enc_quest_isabella_msq2` (643): the first stage triggers the spawners of the cultists. one of
    /// a thing gives no creature, and an event that sets no spawner off gives none
    #[test]
    fn a_stage_brings_the_creatures_of_the_spawners_that_it_triggers() {
        const CULTIST_ID: u64 = 13;
        const CHEST_ID: u64 = 14;
        let waits = |path: &str| {
            let fields = vec![
                asset("m_sliceAsset", 1, path),
                value("m_spawnOnInitialize", &[0]),
                value("m_spawnOnTrigger", &[1]),
            ];
            typed(named("element", fields), PREFAB_SPAWNER_TYPE)
        };
        let own = |id: u64, name: &str, at: [f32; 3], path: &str| {
            typed(
                entity(id, name, vec![transform(NO_PARENT, at), waits(path)]),
                nw_world::travel_slices::ENTITY,
            )
        };
        let root = slice(vec![
            own(CULTIST_ID, "Cultist", LOCATION_OFFSET, SPAWNER),
            own(CHEST_ID, "Chest", [1.0; 3], CHEST),
        ]);
        let script = slice_script(&root).expect("script");
        let layers = HashMap::new();
        let events = EventSlice::new(&root, &script, &layers);
        let placed = Transform::placed(PLACE, [0.0, 0.0, 0.0, 1.0], UNIT_SCALE);
        let mut source = level();
        let mut report = DungeonScriptsReport::default();
        let mobs = MobSources {
            levels: &HashMap::from([(VITALS.to_lowercase(), LEVEL)]),
            families: &HashMap::new(),
            creatures: &CreatureRows::new(),
            variants: &NO_VARIANTS,
            categories: &CATEGORIES,
        };
        let mut builder = EncounterBuilder::new(&mut source, mobs, &mut report);
        let mut spawns = |event: TriggerEvent| {
            let actions = [CULTIST_ID, CHEST_ID, CULTIST_ID].map(|entity| Action::EntityEvent {
                entity,
                event,
                recursive: false,
                local_player_only: false,
            });
            let spawns = builder.creatures_of(&actions, &events, &script, &placed);
            spawns.expect("spawns")
        };
        let came = spawns(TriggerEvent::Trigger);
        let [cultist] = came.as_slice() else {
            panic!("one creature: {came:?}");
        };
        assert_eq!((cultist.count, cultist.delay_s), (1, 0));
        let at: [f32; 3] = std::array::from_fn(|axis| PLACE[axis] + LOCATION_OFFSET[axis]);
        assert_eq!(cultist.locations, [at]);
        assert!(spawns(TriggerEvent::Deactivate).is_empty());
    }

    /// The Starstone level script's `AreaMutatorStart` (a trigger area with a 3 x 20 x 20 box at
    /// (365, 92, -26) in the slice, placed at (577, 485, 343)) gives the level's trigger area at
    /// (942, 577, 317); a box without a trigger area gives none.
    #[test]
    fn a_trigger_area_entity_gives_the_levels_trigger_area_in_world_metres() {
        const START_AT: [f32; 3] = [365.0, 92.0, -26.0];
        const START_PLACE: [f32; 3] = [577.0, 485.0, 343.0];
        let floats = |values: &[f32]| {
            values
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect::<Vec<_>>()
        };
        let start_box = typed(
            named(
                "element",
                vec![named(
                    "Configuration",
                    vec![value("Dimensions", &floats(&[3.0, 20.0, 20.0]))],
                )],
            ),
            nw_world::level_script::BOX_SHAPE_TYPE,
        );
        let trigger = typed(
            named("element", Vec::new()),
            nw_world::level_script::TRIGGER_AREA_TYPE,
        );
        let script = slice(vec![
            entity(
                1,
                nw_world::dungeon_scripts::START_AREA_ENTITY,
                vec![transform(NO_PARENT, START_AT), start_box.clone(), trigger],
            ),
            entity(
                2,
                "BoxOnly",
                vec![transform(NO_PARENT, START_AT), start_box],
            ),
        ]);
        let mut source = Slices(HashMap::from([(SCRIPT.to_owned(), script)]));
        let level = build_level(
            &mut source,
            SCRIPT,
            Transform::placed(START_PLACE, [0.0, 0.0, 0.0, 1.0], UNIT_SCALE),
            MobSources {
                levels: &HashMap::new(),
                families: &HashMap::new(),
                creatures: &CreatureRows::new(),
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &[],
            &mut DungeonScriptsReport::default(),
        )
        .expect("build")
        .expect("level");
        assert_eq!(
            level.trigger_areas.len(),
            1,
            "the box without a trigger area"
        );
        let area = level
            .trigger_area(nw_world::dungeon_scripts::START_AREA_ENTITY)
            .expect("the start area");
        assert!(area.contains([942.0, 577.0, 317.0]));
        assert!(
            area.contains([943.4, 586.0, 317.0]),
            "inside the box's edge"
        );
        assert!(
            !area.contains([944.0, 577.0, 317.0]),
            "past its 1.5 m half width"
        );
        assert!(level.encounters.is_empty());
    }

    #[test]
    fn a_missing_script_gives_no_level_and_is_noted() {
        let mut source = Slices(HashMap::new());
        let mut report = DungeonScriptsReport::default();
        let built = build_level(
            &mut source,
            SCRIPT,
            Transform::default(),
            MobSources {
                levels: &HashMap::new(),
                families: &HashMap::new(),
                creatures: &CreatureRows::new(),
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &[],
            &mut report,
        )
        .expect("build");
        assert!(built.is_none());
        assert_eq!(report.missing_slices, [SCRIPT]);
    }

    /// A test level whose spawners name slices by an out of date path, with the asset catalog
    /// that holds their GUIDs' paths.
    struct MovedSlices {
        slices: Slices,
        catalog: HashMap<[u8; ASSET_ID_LEN], String>,
    }

    impl SliceSource for MovedSlices {
        fn root(&mut self, path: &str) -> Result<Option<Arc<Element>>, DungeonScriptsBuildError> {
            self.slices.root(path)
        }

        fn slice_catalog(
            &mut self,
        ) -> Result<Option<&HashMap<[u8; ASSET_ID_LEN], String>>, DungeonScriptsBuildError>
        {
            Ok(Some(&self.catalog))
        }
    }

    #[test]
    fn a_spawner_s_out_of_date_path_reads_its_guid_s_catalog_path() {
        const STALE: &str = "slices/dungeon_eventmanager/dg_enc_test_boss.dynamicslice";
        let Slices(mut slices) = level();
        slices.insert(
            SCRIPT.to_owned(),
            slice(vec![
                entity(1, "Encounters", vec![transform(NO_PARENT, [0.0; 3])]),
                entity(
                    2,
                    "EncounterBoss",
                    vec![transform(1, ENCOUNTER_OFFSET), spawner(STALE)],
                ),
            ]),
        );
        let mut source = MovedSlices {
            slices: Slices(slices),
            catalog: HashMap::from([([1; ASSET_ID_LEN], ENCOUNTER.to_owned())]),
        };
        let levels = HashMap::new();
        let mut report = DungeonScriptsReport::default();
        let level = build_level(
            &mut source,
            SCRIPT,
            Transform::default(),
            MobSources {
                levels: &levels,
                families: &HashMap::new(),
                creatures: &CreatureRows::new(),
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &[],
            &mut report,
        )
        .expect("build")
        .expect("level");
        assert_eq!(level.encounters.len(), 1);
        assert_eq!(level.encounters[0].slice, ENCOUNTER);
        assert!(
            report.missing_slices.is_empty(),
            "{:?}",
            report.missing_slices
        );
        let Slices(mut without) = source.slices;
        without.remove(ENCOUNTER);
        let mut unknown = Slices(without);
        let mut report = DungeonScriptsReport::default();
        let level = build_level(
            &mut unknown,
            SCRIPT,
            Transform::default(),
            MobSources {
                levels: &levels,
                families: &HashMap::new(),
                creatures: &CreatureRows::new(),
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &[],
            &mut report,
        )
        .expect("build")
        .expect("level");
        assert!(level.encounters.is_empty());
        assert_eq!(report.missing_slices, [STALE]);
    }

    /// A spawner whose alias holds several mobs keeps each with its weight (the survive wave's
    /// `catacombs_extraction_sustainwave_fodder`: six kinds, 80 and 60); an alias of one slice
    /// per difficulty keeps none (its mobs go by difficulty).
    #[test]
    fn a_spawner_of_a_mixed_alias_keeps_every_mob_with_its_weight() {
        const WAVE: &str = "slices/catacombs/test_sustainwave.dynamicslice";
        const MIXED: &str = "sharedassets/genericassets/aliasassets/catacombs/mixed.aliasasset";
        const BY_DIFFICULTY: &str = "sharedassets/genericassets/aliasassets/test/dt.aliasasset";
        const TIERED: &str = "slices/catacombs/test_tiered.dynamicslice";
        const KINDS: [(&str, &str, u32); 2] = [
            (
                "slices/characters/test_bloodbeast.dynamicslice",
                "Lost_Bloodbeast_Catacombs_Extraction",
                80,
            ),
            (
                "slices/characters/test_cryptkeeper.dynamicslice",
                "Lost_Cryptkeeper_Catacombs_Extraction",
                60,
            ),
        ];
        const TIERS: [(&str, &str); 2] = [
            (
                "slices/characters/test_swarmer_dt1.dynamicslice",
                "Corruption_Swarmer_DT1",
            ),
            (
                "slices/characters/test_swarmer_dt2.dynamicslice",
                "Corruption_Swarmer_DT2",
            ),
        ];
        let alias = |entries: &[(&str, u32)]| {
            named(
                "root",
                vec![named(
                    "slices",
                    entries
                        .iter()
                        .map(|(path, percent)| {
                            named(
                                "element",
                                vec![
                                    asset("slice", ALIAS_ENTRY_GUID, path),
                                    value("Percent", &percent.to_be_bytes()),
                                ],
                            )
                        })
                        .collect(),
                )],
            )
        };
        let alias_spawner = |path: &str| {
            slice(vec![entity(
                1,
                "Spawner",
                vec![typed(
                    named(
                        "element",
                        vec![asset("m_sliceAsset", 0, ""), asset("m_aliasAsset", 5, path)],
                    ),
                    PREFAB_SPAWNER_TYPE,
                )],
            )])
        };
        let mut slices = HashMap::from([
            (WAVE.to_owned(), alias_spawner(MIXED)),
            (TIERED.to_owned(), alias_spawner(BY_DIFFICULTY)),
            (
                MIXED.to_owned(),
                alias(&KINDS.map(|(path, _, percent)| (path, percent))),
            ),
            (
                BY_DIFFICULTY.to_owned(),
                alias(&TIERS.map(|(path, _)| (path, 100))),
            ),
        ]);
        for (path, vitals) in KINDS
            .iter()
            .map(|(path, vitals, _)| (path, vitals))
            .chain(TIERS.iter().map(|(path, vitals)| (path, vitals)))
        {
            slices.insert((*path).to_owned(), creature_with_row(vitals));
        }
        let mut source = Slices(slices);
        let levels = HashMap::from(KINDS.map(|(_, vitals, _)| (vitals.to_lowercase(), 75)));
        let creatures = CreatureRows::from([([ALIAS_ENTRY_GUID; ASSET_ID_LEN], HashSet::new())]);
        let mut report = DungeonScriptsReport::default();
        let families = HashMap::new();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let wave = AssetRef {
            path: WAVE.to_owned(),
            guid: [7; ASSET_ID_LEN],
        };
        let wave = builder.target_slice(&wave, 0).expect("wave");
        let kinds: Vec<(&str, u32, u32)> = wave
            .alias_mobs
            .iter()
            .map(|entry| (entry.mob.vitals_id.as_str(), entry.mob.level, entry.percent))
            .collect();
        assert_eq!(
            kinds,
            KINDS.map(|(_, vitals, percent)| (vitals, 75, percent))
        );
        assert_eq!(
            wave.mob.map(|mob| mob.vitals_id).as_deref(),
            Some(KINDS[0].1),
            "the first kind is the slice's mob"
        );
        let tiered = AssetRef {
            path: TIERED.to_owned(),
            guid: [8; ASSET_ID_LEN],
        };
        let tiered = builder.target_slice(&tiered, 0).expect("tiered");
        assert!(tiered.alias_mobs.is_empty(), "mobs by difficulty roll none");
        assert_eq!(tiered.difficulty_mobs.len(), TIERS.len());
        // The slices are no mobs: a mixed alias still gives each
        // creature's own row, and an alias by difficulty gives none.
        let no_creatures = CreatureRows::new();
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &no_creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let wave = AssetRef {
            path: WAVE.to_owned(),
            guid: [7; ASSET_ID_LEN],
        };
        let wave = builder.target_slice(&wave, 0).expect("wave");
        let rows: Vec<(&str, u32)> = wave
            .alias_mobs
            .iter()
            .map(|entry| (entry.mob.vitals_id.as_str(), entry.percent))
            .collect();
        assert_eq!(rows, KINDS.map(|(_, vitals, percent)| (vitals, percent)));
        assert_eq!(
            wave.mob.map(|mob| mob.vitals_id).as_deref(),
            Some(KINDS[0].1)
        );
        let tiered = AssetRef {
            path: TIERED.to_owned(),
            guid: [8; ASSET_ID_LEN],
        };
        let tiered = builder.target_slice(&tiered, 0).expect("tiered");
        assert!(tiered.alias_mobs.is_empty());
        assert!(
            tiered.mob.is_none(),
            "a slice by difficulty that is no mob gives none"
        );
    }

    /// A spawner slice whose point spawners name more than one vitals row keeps each spawner's
    /// mob, place and creature slice (the Shipyard cave's five swarmers and one summoner); one
    /// whose spawners name one row keeps none.
    #[test]
    fn a_spawner_slice_of_mixed_rows_keeps_each_spawners_mob_and_place() {
        const CAVE: &str = "slices/dungeon_eventmanager/spawners/test_cave_spawn.dynamicslice";
        const PACK: &str = "slices/dungeon_eventmanager/spawners/test_pack_spawn.dynamicslice";
        const SWARMER: &str = "Corruption_Swarmer_DG_Ebonscale_00";
        const SUMMONER: &str = "Dynasty_Summoner_Named_DG_Ebonscale_00";
        const SWARMER_SLICE: &str = "slices/characters/test_swarmer.dynamicslice";
        const SUMMONER_SLICE: &str = "slices/characters/test_summoner.dynamicslice";
        const SUMMONER_AT: [f32; 3] = [-1.0, 9.0, 0.0];
        const LEVEL: u32 = 55;
        let point_spawner = |id: u64, vitals: &str, creature: &str, at: [f32; 3]| {
            let variant = typed(
                named(
                    "element",
                    vec![named(
                        "m_serverFacetPtr",
                        vec![
                            value("m_vitalsTableRowId", vitals.as_bytes()),
                            value("m_vitalsCategoryTableRowId", vitals.as_bytes()),
                            value("m_vitalsLevel", &LEVEL.to_be_bytes()),
                        ],
                    )],
                ),
                VARIANT_PROVIDER_TYPE,
            );
            entity(
                id,
                "PointSpawner_1wp_Stand",
                vec![transform(NO_PARENT, at), variant, spawner(creature)],
            )
        };
        let mut source = Slices(HashMap::from([
            (
                CAVE.to_owned(),
                slice(vec![
                    point_spawner(1, SWARMER, SWARMER_SLICE, [0.0; 3]),
                    point_spawner(2, SUMMONER, SUMMONER_SLICE, SUMMONER_AT),
                    point_spawner(3, SWARMER, SWARMER_SLICE, [4.0, 1.0, 0.0]),
                ]),
            ),
            (
                PACK.to_owned(),
                slice(vec![
                    point_spawner(1, SWARMER, SWARMER_SLICE, [0.0; 3]),
                    point_spawner(2, SWARMER, SWARMER_SLICE, [1.0; 3]),
                ]),
            ),
        ]));
        let (levels, families, creatures) = (HashMap::new(), HashMap::new(), CreatureRows::new());
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let cave = AssetRef {
            path: CAVE.to_owned(),
            guid: [1; ASSET_ID_LEN],
        };
        let cave = builder.target_slice(&cave, 0).expect("cave spawner");
        assert_eq!(cave.mobs_per_spawn, 3);
        let members: Vec<(&str, u32, [f32; 3], &str)> = cave
            .members
            .iter()
            .map(|member| {
                (
                    member.mob.vitals_id.as_str(),
                    member.mob.level,
                    member.offset,
                    member.slices.first().map_or("", String::as_str),
                )
            })
            .collect();
        assert_eq!(
            members,
            [
                (SWARMER, LEVEL, [0.0; 3], SWARMER_SLICE),
                (SUMMONER, LEVEL, SUMMONER_AT, SUMMONER_SLICE),
                (SWARMER, LEVEL, [4.0, 1.0, 0.0], SWARMER_SLICE),
            ]
        );
        assert!(
            cave.members
                .iter()
                .all(|member| member.mob.category_id.is_empty()),
            "a category name that is in no table is no category"
        );
        let pack = AssetRef {
            path: PACK.to_owned(),
            guid: [2; ASSET_ID_LEN],
        };
        let pack = builder.target_slice(&pack, 0).expect("pack spawner");
        assert!(pack.members.is_empty(), "one row: no members");
        assert_eq!(pack.mobs_per_spawn, 2);
    }

    /// The GUID byte of the alias entries of the test aliases.
    const ALIAS_ENTRY_GUID: u8 = 6;

    /// A creature slice whose creature vitals component names `vitals`.
    fn creature_with_row(vitals: &str) -> Element {
        slice(vec![entity(1, "Creature", vec![creature_vitals(vitals)])])
    }

    /// game data: the mark `bossspawner_pg_dahut` holds a name and a tag, no creature. retail put
    /// the Heiress of level 80 on it in six fights, turned the same way in each: the encounter
    /// keeps that way from its own turn, and not the turn of the place
    #[test]
    fn a_start_mark_of_a_raid_boss_brings_its_creature() {
        const MARK: &str =
            "slices/characters/expeditions/isleofnight/bossspawner_pg_dahut.dynamicslice";
        const HEIRESS: &str = "IoN_Lost_Heiress";
        const LEVEL: u32 = 80;
        const LOOKS_DEG: f32 = -80.6;
        const NEAR_DEG: f32 = 0.01;
        const STAGE: u64 = 2;
        const LOCATION: u64 = 3;
        let creature = BossMark::of(MARK).expect("a mark").creature();
        let mut source = Slices(HashMap::from([
            (
                MARK.to_owned(),
                slice(vec![entity(1, "BossSpawner_PG_Dahut", Vec::new())]),
            ),
            (creature.path.clone(), creature_with_row(HEIRESS)),
        ]));
        let quarter_turn = Transform {
            basis: [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            ..Transform::default()
        };
        let spawn = SpawnDefinition {
            slice: Some(AssetRef {
                path: MARK.to_owned(),
                guid: [9; ASSET_ID_LEN],
            }),
            count: 1,
            locations: vec![LOCATION],
            ..SpawnDefinition::default()
        };
        let script = SliceScript {
            entities: vec![
                ScriptEntity {
                    id: 1,
                    manager: Some(EncounterManager {
                        stages: vec![STAGE],
                        ..EncounterManager::default()
                    }),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: STAGE,
                    stage: Some(EncounterStage {
                        spawns: vec![spawn],
                        ..EncounterStage::default()
                    }),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: LOCATION,
                    local: quarter_turn,
                    ..ScriptEntity::default()
                },
            ],
        };
        let levels = HashMap::from([(HEIRESS.to_lowercase(), LEVEL)]);
        let creatures = CreatureRows::from([(creature.guid, HashSet::new())]);
        let families = HashMap::new();
        let mobs = MobSources {
            levels: &levels,
            families: &families,
            creatures: &creatures,
            variants: &NO_VARIANTS,
            categories: &CATEGORIES,
        };
        let mut report = DungeonScriptsReport::default();
        let encounter = EncounterBuilder::new(&mut source, mobs, &mut report)
            .encounter("Enc", ENCOUNTER, &script, quarter_turn)
            .expect("an encounter");
        let spawn = &encounter.stages[0].spawns[0];
        let spawned = &encounter.targets[spawn.target].slices[0];
        assert_eq!(spawned.path, creature.path);
        let mob = spawned.mob.as_ref().expect("a mob");
        assert_eq!((mob.vitals_id.as_str(), mob.level), (HEIRESS, LEVEL));
        let [turn_deg] = spawn.turns_deg[..] else {
            panic!("one place");
        };
        assert!((encounter.yaw_deg + turn_deg - LOOKS_DEG).abs() < NEAR_DEG);
    }

    /// A start object's gather is its selected variant's row when its variation table holds
    /// one, else its controller's own gatherable: the breach core
    /// `darkness_core_major_portal_dt1` selects `CorruptionCore_Major_Portal_DT1` and names
    /// `DarknessMinorMonolithDT1`, and the retail client gathered `DarknessMajorPortalDT1`
    /// (`Corrupted-Breaches-Portal-Big-lvl25` 170.1 s); the wolf lure names its own.
    #[test]
    fn a_start_object_gathers_its_variant_s_row_else_its_own_gatherable() {
        const CORE: &str =
            "slices/darkness/events/general/core/darkness_core_major_portal_dt1.dynamicslice";
        const LURE: &str =
            "slices/worldevents/everfall/io_worldevent_syndicate01_wolflure.dynamicslice";
        const TABLE: &str = "Gatherable_Darkness";
        const CORE_VARIANT: &str = "CorruptionCore_Major_Portal_DT1";
        const CORE_GATHERABLE: &str = "DarknessMajorPortalDT1";
        const MASTER_GATHERABLE: &str = "DarknessMinorMonolithDT1";
        const LURE_GATHERABLE: &str = "98_Syndicate_01_WolfLure";
        const LURE_TABLE: &str = "Gatherable_Quest";
        let controller = |gatherable: &str| {
            typed(
                named(
                    "element",
                    vec![Element::with_value(
                        GATHERABLE_ENTRY_NAME,
                        gatherable.as_bytes().to_vec(),
                    )],
                ),
                GATHERABLE_CONTROLLER_TYPE,
            )
        };
        let variation = |table: &str, variant: &str| {
            typed(
                named(
                    "element",
                    vec![
                        Element::with_value(VARIATION_TABLE_NAME, table.as_bytes().to_vec()),
                        Element::with_value(SELECTED_VARIANT_NAME, variant.as_bytes().to_vec()),
                    ],
                ),
                VARIATION_DATA_TYPE,
            )
        };
        let mut source = Slices(HashMap::from([
            (
                CORE.to_owned(),
                slice(vec![entity(
                    1,
                    "Core",
                    vec![
                        controller(MASTER_GATHERABLE),
                        variation(TABLE, CORE_VARIANT),
                    ],
                )]),
            ),
            (
                LURE.to_owned(),
                slice(vec![entity(
                    1,
                    "Lure",
                    vec![
                        controller(LURE_GATHERABLE),
                        variation(LURE_TABLE, LURE_GATHERABLE),
                    ],
                )]),
            ),
        ]));
        let variants = HashMap::from([(
            (TABLE.to_lowercase(), CORE_VARIANT.to_lowercase()),
            CORE_GATHERABLE.to_owned(),
        )]);
        let mut report = DungeonScriptsReport::default();
        let (levels, families, creatures) = (HashMap::new(), HashMap::new(), CreatureRows::new());
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &variants,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let gathers = |builder: &mut EncounterBuilder<'_, Slices>, path: &str| {
            let slice = AssetRef {
                path: path.to_owned(),
                guid: [3; ASSET_ID_LEN],
            };
            builder.target_slice(&slice, 0).expect("slice").gatherable
        };
        assert_eq!(
            gathers(&mut builder, CORE).as_deref(),
            Some(CORE_GATHERABLE),
            "its variant's row"
        );
        assert_eq!(
            gathers(&mut builder, LURE).as_deref(),
            Some(LURE_GATHERABLE),
            "no row of its variant: its own"
        );
    }

    /// A creature vitals component naming `vitals`.
    fn creature_vitals(vitals: &str) -> Element {
        typed(
            named(
                "element",
                vec![Element::with_value(
                    CREATURE_VITALS_NAME,
                    vitals.as_bytes().to_vec(),
                )],
            ),
            CREATURE_VITALS_TYPE,
        )
    }

    /// A creature row spawns only when the slice is a mob, and then before the slice's own vitals row (the catacombs' ancient guardian boss holds
    /// `AncientGuardian_Heavy_Boss_Named_DG_Everfall_00` and the retail boss had its creature
    /// row `AncientGuardian_Heavy_Boss_Catacombs`); a boss attack object that carries the
    /// boss's row spawns none.
    #[test]
    fn a_creature_row_spawns_only_where_the_slice_is_a_mob() {
        const BOSS: &str = "slices/characters/test_heavy_boss.dynamicslice";
        const SPEAR: &str = "slices/characters/test_siren_spear_planted.dynamicslice";
        const BOSS_GUID: u8 = 9;
        const SPEAR_GUID: u8 = 10;
        const OWN_ROW: &str = "AncientGuardian_Heavy_Boss_Catacombs";
        const VARIANT_ROW: &str = "AncientGuardian_Heavy_Boss_Named_DG_Everfall_00";
        const SIREN_ROW: &str = "AngryEarth_Dryad_Siren_Boss_Catacombs";
        let boss = slice(vec![entity(
            1,
            "Boss",
            vec![
                typed(
                    named(
                        "element",
                        vec![value("m_vitalsTableRowId", VARIANT_ROW.as_bytes())],
                    ),
                    VARIANT_PROVIDER_TYPE,
                ),
                creature_vitals(OWN_ROW),
            ],
        )]);
        let spear = creature_with_row(SIREN_ROW);
        let mut source = Slices(HashMap::from([
            (BOSS.to_owned(), boss),
            (SPEAR.to_owned(), spear),
        ]));
        let levels = HashMap::new();
        let creatures = CreatureRows::from([([BOSS_GUID; ASSET_ID_LEN], HashSet::new())]);
        let no_creatures = CreatureRows::new();
        let mob = |source: &mut Slices, creatures: &CreatureRows, path, guid| {
            let mut report = DungeonScriptsReport::default();
            let families = HashMap::new();
            let mut builder = EncounterBuilder::new(
                source,
                MobSources {
                    levels: &levels,
                    families: &families,
                    creatures,
                    variants: &NO_VARIANTS,
                    categories: &CATEGORIES,
                },
                &mut report,
            );
            let slice = AssetRef {
                path: String::from(path),
                guid: [guid; ASSET_ID_LEN],
            };
            builder
                .target_slice(&slice, 0)
                .expect("slice")
                .mob
                .map(|mob| mob.vitals_id)
        };
        assert_eq!(
            mob(&mut source, &creatures, BOSS, BOSS_GUID).as_deref(),
            Some(OWN_ROW)
        );
        assert_eq!(
            mob(&mut source, &no_creatures, BOSS, BOSS_GUID).as_deref(),
            Some(VARIANT_ROW),
            "the creature row of no mob leaves the slice's own vitals row"
        );
        assert_eq!(mob(&mut source, &creatures, SPEAR, SPEAR_GUID), None);
    }

    /// The world boss point spawner names no row: it spawns the boss's creature slice with that
    /// slice's own row; and the boss slice, which spawns its add, keeps its own row
    /// (`pointspawner_1wp_worldboss_admiralbrute`, `undead_admiral_brute_worldboss` and
    /// `undead_shaman_admiral_worldboss` of build 25810808).
    #[test]
    fn a_spawner_with_no_row_and_a_boss_that_calls_adds_take_the_boss_slice_s_own_row() {
        const POINT: &str = "slices/characters/test_pointspawner_worldboss.dynamicslice";
        const BOSS: &str = "slices/characters/test_brute_worldboss.dynamicslice";
        const ADD: &str = "slices/characters/test_shaman_worldboss.dynamicslice";
        const POINT_GUID: u8 = 21;
        const BOSS_GUID: u8 = 22;
        const ADD_GUID: u8 = 23;
        const BOSS_ROW: &str = "WB_Brute_Cutlass_AdmiralBrute";
        const ADD_ROW: &str = "WB_Brute_Cutlass_AdmiralBrute_ShamanMinion";
        let spawner_of = |guid: u8, path: &str| {
            typed(
                named(
                    "element",
                    vec![
                        asset("m_sliceAsset", guid, path),
                        value("m_spawnOnInitialize", &[1]),
                    ],
                ),
                POINT_SPAWNER_TYPE,
            )
        };
        let point = slice(vec![entity(
            1,
            "Spawner",
            vec![
                typed(
                    named("element", vec![value("m_vitalsTableRowId", b"")]),
                    VARIANT_PROVIDER_TYPE,
                ),
                spawner_of(BOSS_GUID, BOSS),
            ],
        )]);
        let boss = slice(vec![
            entity(1, "Creature", vec![creature_vitals(BOSS_ROW)]),
            entity(2, "AddSpawner", vec![spawner_of(ADD_GUID, ADD)]),
        ]);
        let add = slice(vec![entity(
            1,
            "Add",
            vec![typed(
                named(
                    "element",
                    vec![value("m_vitalsTableRowId", ADD_ROW.as_bytes())],
                ),
                VARIANT_PROVIDER_TYPE,
            )],
        )]);
        let mut source = Slices(HashMap::from([
            (POINT.to_owned(), point),
            (BOSS.to_owned(), boss),
            (ADD.to_owned(), add),
        ]));
        let levels = HashMap::new();
        let families = HashMap::new();
        let creatures = CreatureRows::new();
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let mut row_of = |path: &str, guid: u8| {
            let slice = AssetRef {
                path: path.to_owned(),
                guid: [guid; ASSET_ID_LEN],
            };
            builder
                .target_slice(&slice, 1)
                .expect("slice")
                .mob
                .map(|mob| mob.vitals_id)
        };
        assert_eq!(row_of(POINT, POINT_GUID).as_deref(), Some(BOSS_ROW));
        assert_eq!(row_of(BOSS, BOSS_GUID).as_deref(), Some(BOSS_ROW));
        assert_eq!(row_of(ADD, ADD_GUID).as_deref(), Some(ADD_ROW));
    }

    /// A nested spawner that waits for a trigger is no mob of its slice (the soul harvester's
    /// flight spawner, the lightning hazard's single spawners); one that spawns when it starts
    /// is.
    #[test]
    fn a_spawner_that_waits_for_a_trigger_spawns_no_mob_of_its_slice() {
        const FLIGHTS: &str = "slices/characters/test_flightspawner.dynamicslice";
        const FLIGHT: &str = "slices/characters/test_flight_single.dynamicslice";
        const FLIGHT_GUID: u8 = 11;
        const FLIGHT_ROW: &str = "Lost_SoulHarvester_BossMinion_Catacombs";
        const COOLDOWN_S: f32 = 15.0;
        let spawner = |on_initialize: u8| {
            slice(vec![entity(
                1,
                "SpawnArea1",
                vec![typed(
                    named(
                        "element",
                        vec![
                            asset("m_sliceAsset", FLIGHT_GUID, FLIGHT),
                            value("m_spawnOnInitialize", &[on_initialize]),
                            value("m_spawnOnTrigger", &[1]),
                            value("m_minRespawnCooldown", &COOLDOWN_S.to_be_bytes()),
                            value("m_maxRespawnCooldown", &COOLDOWN_S.to_be_bytes()),
                        ],
                    ),
                    POINT_SPAWNER_TYPE,
                )],
            )])
        };
        let flight = creature_with_row(FLIGHT_ROW);
        let levels = HashMap::new();
        let creatures = CreatureRows::from([([FLIGHT_GUID; ASSET_ID_LEN], HashSet::new())]);
        for (on_initialize, spawns) in [(0, false), (1, true)] {
            let mut source = Slices(HashMap::from([
                (FLIGHTS.to_owned(), spawner(on_initialize)),
                (FLIGHT.to_owned(), flight.clone()),
            ]));
            let mut report = DungeonScriptsReport::default();
            let families = HashMap::new();
            let mut builder = EncounterBuilder::new(
                &mut source,
                MobSources {
                    levels: &levels,
                    families: &families,
                    creatures: &creatures,
                    variants: &NO_VARIANTS,
                    categories: &CATEGORIES,
                },
                &mut report,
            );
            let slice = AssetRef {
                path: FLIGHTS.to_owned(),
                guid: [FLIGHT_GUID + 1; ASSET_ID_LEN],
            };
            let found = builder.target_slice(&slice, 0).expect("slice").mob;
            assert_eq!(
                found.is_some(),
                spawns,
                "m_spawnOnInitialize {on_initialize}"
            );
        }
    }

    /// The extraction's falling debris: an area spawner (live 3, respawn 0.1 to 7 s, keeps its
    /// population) of a slice with a vitals row and no mob, whose own delayed events turn its
    /// stun volume on at 4.0 s and off at 4.6 s and remove it at 6.5 s, keeps three hazard
    /// objects at its points with that stun area.
    #[test]
    fn an_area_spawner_of_a_timed_object_keeps_hazard_objects_with_their_effect_area() {
        const SPAWNER_SLICE: &str = "slices/catacombs/test_sustainwave_hazard.dynamicslice";
        const DEBRIS: &str = "slices/catacombs/test_falling_debris.dynamicslice";
        const DEBRIS_GUID: u8 = 31;
        const DEBRIS_ROW: &str = "Catacombs_Hazard_Debris";
        const STUN: &str = "Stunned_Afflict";
        const STUN_ID: u64 = 2;
        const DESTROY_ID: u64 = 3;
        const TRIGGER: u32 = 0;
        const ACTIVATE: u32 = 2;
        const DEACTIVATE: u32 = 3;
        const ON_S: f32 = 4.0;
        const OFF_S: f32 = 4.6;
        const LIFE_S: f32 = 6.5;
        const RADIUS_M: f32 = 1.2;
        const LIVE: u32 = 3;
        let delayed = |index: u32, delay_s: f32, to: u64, event: u32| {
            typed(
                named(
                    "element",
                    vec![
                        value("m_timeDelaySeconds", &delay_s.to_be_bytes()),
                        value("m_startDelayOnInit", &[1]),
                        named(
                            "m_eventData",
                            vec![
                                named("m_entityRef", vec![id_holder("EntityId", to)]),
                                value("m_type", &event.to_be_bytes()),
                            ],
                        ),
                        named(
                            "BaseClass1",
                            vec![value("m_replicationIndex", &index.to_be_bytes())],
                        ),
                    ],
                ),
                DELAYED_EVENT_TYPE,
            )
        };
        let stun_area = typed(
            named(
                "element",
                vec![named(
                    "m_addStatusEffects",
                    vec![named("element", vec![value("m_effectId", STUN.as_bytes())])],
                )],
            ),
            AREA_STATUS_EFFECT_TYPE,
        );
        let sphere = typed(
            named(
                "element",
                vec![named(
                    "m_shape",
                    vec![named(
                        "element",
                        vec![value("m_radius", &RADIUS_M.to_be_bytes())],
                    )],
                )],
            ),
            DETECTION_VOLUME_TYPE,
        );
        let vitals = typed(
            named(
                "element",
                vec![Element::with_value(
                    CREATURE_VITALS_NAME,
                    DEBRIS_ROW.as_bytes().to_vec(),
                )],
            ),
            CREATURE_VITALS_TYPE,
        );
        let debris = slice(vec![
            entity(1, "Catacombs_Hazard_Falling_Debris_Random", vec![vitals]),
            entity(
                4,
                "Delay",
                vec![
                    delayed(8, ON_S, STUN_ID, ACTIVATE),
                    delayed(9, OFF_S, STUN_ID, DEACTIVATE),
                    delayed(12, LIFE_S, DESTROY_ID, TRIGGER),
                ],
            ),
            entity(STUN_ID, "DamageVolumeStun", vec![stun_area, sphere]),
            entity(
                DESTROY_ID,
                "Destroy",
                vec![typed(named("element", Vec::new()), DESTROY_GDE_TYPE)],
            ),
        ]);
        let area_spawner = typed(
            named(
                "element",
                vec![named(
                    "BaseClass1",
                    vec![
                        asset("m_sliceAsset", DEBRIS_GUID, DEBRIS),
                        value("m_liveCount", &LIVE.to_be_bytes()),
                        value("m_minRespawnRange", &0.1_f64.to_be_bytes()),
                        value("m_maxRespawnRange", &7.0_f64.to_be_bytes()),
                        value("m_spawnOnEnable", &[1]),
                        value("m_maintainPopulation", &[1]),
                        named(
                            "m_locations",
                            vec![named("element", vec![id_holder("EntityId", 20)])],
                        ),
                    ],
                )],
            ),
            AREA_SPAWNER_TYPE,
        );
        let spawner_slice = slice(vec![
            entity(
                10,
                "Catacombs_Extraction_SustainWave_Hazard",
                vec![area_spawner],
            ),
            entity(20, "HazardSp", vec![transform(NO_PARENT, [3.0, 0.0, 0.0])]),
        ]);
        let mut source = Slices(HashMap::from([
            (SPAWNER_SLICE.to_owned(), spawner_slice),
            (DEBRIS.to_owned(), debris),
        ]));
        let (levels, families, creatures) = (HashMap::new(), HashMap::new(), CreatureRows::new());
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let spawner = AssetRef {
            path: SPAWNER_SLICE.to_owned(),
            guid: [1; ASSET_ID_LEN],
        };
        let target = builder.target_slice(&spawner, 0).expect("spawner slice");
        assert!(target.mob.is_none(), "the debris is no mob");
        assert_eq!(target.mobs_per_spawn, LIVE);
        let refill = target
            .refill
            .as_ref()
            .expect("its points and respawn range");
        assert_eq!(refill.points, [[3.0, 0.0, 0.0]]);
        assert_eq!(
            target.hazard,
            Some(HazardObject {
                slice: DEBRIS.to_owned(),
                life_s: LIFE_S,
                areas: vec![EffectArea {
                    effects: vec![STUN.to_owned()],
                    radius_m: RADIUS_M,
                    on_s: ON_S,
                    off_s: OFF_S,
                }],
            })
        );
    }

    /// A delayed event component of replication index `index` that triggers entity `to` `delay_s`
    /// after the slice starts.
    fn delayed(index: u32, delay_s: f32, to: u64) -> Element {
        const TRIGGER: u32 = 0;
        timer(index, (delay_s, to, TRIGGER))
    }

    /// As [`delayed`], but it turns entity `to` on.
    fn turn_on(index: u32, delay_s: f32, to: u64) -> Element {
        const ACTIVATE: u32 = 2;
        timer(index, (delay_s, to, ACTIVATE))
    }

    /// A delayed event component that sends event `kind` to entity `to` `delay_s` after the slice
    /// starts.
    fn timer(index: u32, (delay_s, to, kind): (f32, u64, u32)) -> Element {
        typed(
            named(
                "element",
                vec![
                    value("m_timeDelaySeconds", &delay_s.to_be_bytes()),
                    value("m_startDelayOnInit", &[1]),
                    named(
                        "m_eventData",
                        vec![
                            named("m_entityRef", vec![id_holder("EntityId", to)]),
                            value("m_type", &kind.to_be_bytes()),
                        ],
                    ),
                    named(
                        "BaseClass1",
                        vec![value("m_replicationIndex", &index.to_be_bytes())],
                    ),
                ],
            ),
            DELAYED_EVENT_TYPE,
        )
    }

    /// The storm priest's `worldevent_ai_cultist_chaplain_minion`: two spawners of one mob that
    /// are off until the slice's delayed events turn them on, 1.5 s and 2.8 s; and the slice that
    /// spawns it twice, the second time 1 s later.
    #[test]
    fn a_spawner_slice_keeps_the_delay_of_each_of_its_mobs() {
        const PORTAL: &str = "slices/encounters/test_minionspawn.dynamicslice";
        const MINIONS: &str = "slices/encounters/test_chaplain_minion.dynamicslice";
        const SWARMER_SLICE: &str = "slices/characters/test_swarmer.dynamicslice";
        const SWARMER: &str = "Corruption_Swarmer_Chaplain_Minion";
        const DELAYS_S: [f32; 2] = [1.5, 2.8];
        const SECOND_S: f32 = 1.0;
        let off = |mut spawner: Element| {
            spawner.children.push(value("IsRuntimeActive", &[0]));
            spawner
        };
        let waiting = |id: u64| {
            let variant = typed(
                named(
                    "element",
                    vec![named(
                        "m_serverFacetPtr",
                        vec![value("m_vitalsTableRowId", SWARMER.as_bytes())],
                    )],
                ),
                VARIANT_PROVIDER_TYPE,
            );
            let spawner = typed(
                named(
                    "element",
                    vec![
                        asset("m_sliceAsset", 1, SWARMER_SLICE),
                        value("m_spawnOnInitialize", &[1]),
                        value("m_spawnOnTrigger", &[0]),
                    ],
                ),
                POINT_SPAWNER_TYPE,
            );
            off(entity(id, "PointSpawner", vec![variant, spawner]))
        };
        let minions = slice(vec![
            entity(
                1,
                "Delay",
                vec![turn_on(2, DELAYS_S[0], 2), turn_on(3, DELAYS_S[1], 3)],
            ),
            waiting(2),
            waiting(3),
        ]);
        let mut source = Slices(HashMap::from([
            (MINIONS.to_owned(), minions),
            (
                PORTAL.to_owned(),
                slice(vec![
                    entity(1, "First", vec![spawner(MINIONS), turn_on(3, SECOND_S, 2)]),
                    off(entity(2, "Second", vec![spawner(MINIONS)])),
                ]),
            ),
        ]));
        let (levels, families, creatures) = (HashMap::new(), HashMap::new(), CreatureRows::new());
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let mut of = |path: &str| {
            let slice = AssetRef {
                path: path.to_owned(),
                guid: [1; ASSET_ID_LEN],
            };
            builder.target_slice(&slice, 0).expect("spawner slice")
        };
        let minions = of(MINIONS);
        assert_eq!(minions.mobs_per_spawn, 2);
        assert_eq!(minions.mob_delays_s, DELAYS_S);
        let portal = of(PORTAL);
        assert_eq!(portal.mobs_per_spawn, 4);
        let [first_s, second_s] = DELAYS_S;
        assert_eq!(
            portal.mob_delays_s,
            [first_s, second_s, first_s + SECOND_S, second_s + SECOND_S]
        );
    }

    /// The lightning hazard's timer chain: its `Delay` entity's delayed events that start with
    /// the slice and trigger its waiting tornado spawner make timed mobs in the order of their
    /// delays (2 and 12 s here, stored 12 then 2), the one that triggers its `Destroy` entity
    /// ends it (33 s); a spawner slice keeps the slice it spawns and its mob's family.
    #[test]
    fn a_slice_keeps_its_timed_mobs_its_end_its_spawned_slices_and_its_family() {
        const HAZARD: &str = "slices/catacombs/test_hazard_lightning.dynamicslice";
        const TORNADO: &str = "slices/catacombs/test_hazard_tornado.dynamicslice";
        const POINT: &str = "slices/catacombs/test_pointspawner_tornado.dynamicslice";
        const TORNADO_GUID: u8 = 21;
        const TORNADO_ROW: &str = "AngryEarth_Dryad_Siren_Tornado_Catacombs";
        const SPAWNER_ID: u64 = 2;
        const DESTROY_ID: u64 = 3;
        const LIFETIME_S: f32 = 33.0;
        const SPAWNER_AT: [f32; 3] = [4.0, -2.0, 0.0];
        let waiting_spawner = typed(
            named(
                "element",
                vec![
                    asset("m_sliceAsset", TORNADO_GUID, TORNADO),
                    value("m_spawnOnInitialize", &[0]),
                    value("m_spawnOnTrigger", &[1]),
                ],
            ),
            POINT_SPAWNER_TYPE,
        );
        let hazard = slice(vec![
            entity(
                1,
                "Delay",
                vec![
                    delayed(3, 12.0, SPAWNER_ID),
                    delayed(4, 2.0, SPAWNER_ID),
                    delayed(5, LIFETIME_S, DESTROY_ID),
                ],
            ),
            entity(
                SPAWNER_ID,
                "Single_Tornado",
                vec![transform(0, SPAWNER_AT), waiting_spawner],
            ),
            entity(
                DESTROY_ID,
                "Destroy",
                vec![typed(named("element", Vec::new()), DESTROY_GDE_TYPE)],
            ),
        ]);
        let point = slice(vec![entity(1, "Spawner", vec![spawner(TORNADO)])]);
        let mut source = Slices(HashMap::from([
            (HAZARD.to_owned(), hazard),
            (POINT.to_owned(), point),
            (TORNADO.to_owned(), creature_with_row(TORNADO_ROW)),
        ]));
        let levels = HashMap::new();
        let families = HashMap::from([(TORNADO_ROW.to_lowercase(), "AngryEarth".to_owned())]);
        // The tornado as the hazard names it and as the point spawner names it (`spawner`'s
        // asset 1).
        let creatures = CreatureRows::from([
            ([TORNADO_GUID; ASSET_ID_LEN], HashSet::new()),
            ([1; ASSET_ID_LEN], HashSet::new()),
        ]);
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let of = |path: &str| AssetRef {
            path: path.to_owned(),
            guid: [1; ASSET_ID_LEN],
        };
        let hazard = builder.target_slice(&of(HAZARD), 0).expect("hazard");
        assert!(
            hazard.mob.is_none(),
            "the waiting spawner is no mob of the slice"
        );
        let delays: Vec<f32> = hazard
            .timed_mobs
            .iter()
            .map(|timed| timed.delay_s)
            .collect();
        assert_eq!(delays, [2.0, 12.0]);
        assert!(
            hazard
                .timed_mobs
                .iter()
                .all(|timed| { timed.mob.vitals_id == TORNADO_ROW && timed.offset == SPAWNER_AT })
        );
        assert_eq!(hazard.lifetime_s, Some(LIFETIME_S));
        let point = builder.target_slice(&of(POINT), 0).expect("point spawner");
        assert_eq!(point.spawned_slices, [TORNADO]);
        assert_eq!(point.family, "AngryEarth");
        assert!(point.timed_mobs.is_empty() && point.lifetime_s.is_none());
    }

    /// Each creature slice without a mob takes the encounter point of its place whose vitals id
    /// shares a creature word with its name, not the next point in order; a slice that shares
    /// only an event word gets none.
    #[test]
    fn a_creature_slice_takes_the_encounter_point_of_its_name() {
        let creature = |name: &str| TargetSlice {
            path: format!("{CREATURE_DIR}test/{name}.dynamicslice"),
            percent: 100,
            ..TargetSlice::default()
        };
        let mut encounter = Encounter {
            position: PLACE,
            targets: vec![Target {
                name: ALIAS.to_owned(),
                slices: vec![
                    creature("season_01_event_dryad_soldier"),
                    creature("season_01_event_dryad_shaman"),
                    creature("season_01_spriggan"),
                ],
            }],
            ..Encounter::default()
        };
        let point = |vitals: &str| EncounterPoint {
            vitals_id: vitals.to_owned(),
            level: LEVEL,
            position: PLACE,
        };
        let points = [
            point("Season_02_EventBoss"),
            point("Season_01_Event_Dryad_Shaman"),
            point("Season_01_Event_Dryad_Soldier"),
        ];
        let bodies = SliceBodies {
            can_spawn: encounter.targets[0]
                .slices
                .iter()
                .map(|slice| slice.path.clone())
                .collect(),
            own_rows: HashMap::new(),
        };
        assign_creatures(&mut encounter, &points, &bodies);
        let rows: Vec<Option<&str>> = encounter.targets[0]
            .slices
            .iter()
            .map(|slice| slice.mob.as_ref().map(|mob| mob.vitals_id.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                Some("Season_01_Event_Dryad_Soldier"),
                Some("Season_01_Event_Dryad_Shaman"),
                None,
            ]
        );
    }

    /// A place marker (a slice with no creature vitals component and no spawner) takes no
    /// encounter point; a creature or spawner slice of the same words still does, and a vitals
    /// id in camel case (`MegaTurkey`) matches a slice name in one word (`megaturkey`).
    #[test]
    fn a_place_marker_takes_no_point_and_a_camel_case_row_matches_its_slice() {
        let creature = |name: &str| TargetSlice {
            path: format!("{CREATURE_DIR}test/{name}.dynamicslice"),
            percent: 100,
            ..TargetSlice::default()
        };
        let marker = creature("stag_spawn_loc");
        let stag = creature("elk_motherwell_stag");
        let turkey = creature("megaturkey");
        let mut encounter = Encounter {
            position: PLACE,
            targets: vec![Target {
                name: ALIAS.to_owned(),
                slices: vec![marker.clone(), stag.clone(), turkey.clone()],
            }],
            ..Encounter::default()
        };
        let point = |vitals: &str| EncounterPoint {
            vitals_id: vitals.to_owned(),
            level: LEVEL,
            position: PLACE,
        };
        let points = [point("Elk_Motherwell_Stag"), point("MegaTurkey")];
        let bodies = SliceBodies {
            can_spawn: HashSet::from([stag.path.clone(), turkey.path.clone()]),
            own_rows: HashMap::new(),
        };
        assign_creatures(&mut encounter, &points, &bodies);
        let rows: Vec<Option<&str>> = encounter.targets[0]
            .slices
            .iter()
            .map(|slice| slice.mob.as_ref().map(|mob| mob.vitals_id.as_str()))
            .collect();
        assert_eq!(
            rows,
            [None, Some("Elk_Motherwell_Stag"), Some("MegaTurkey")],
            "the marker shares 'stag' but has no body"
        );
    }

    /// A creature slice with a row of its own takes the level's row that it shows too, and keeps
    /// its own when the level lists it or lists no row that the slice shows.
    #[test]
    fn a_creature_slice_takes_the_level_s_row_that_it_shows() {
        let creature = |row: &str| TargetSlice {
            path: format!("{CREATURE_DIR}{}.dynamicslice", row.to_lowercase()),
            mob: Some(TargetMob {
                vitals_id: row.to_owned(),
                level: LEVEL,
                ..TargetMob::default()
            }),
            ..TargetSlice::default()
        };
        let slices = ["Test_Baroness", "Test_Wolf", "Test_Bear"].map(creature);
        let paths: HashSet<String> = slices.iter().map(|slice| slice.path.clone()).collect();
        let mut encounter = Encounter {
            position: PLACE,
            targets: vec![Target {
                name: ALIAS.to_owned(),
                slices: slices.to_vec(),
            }],
            ..Encounter::default()
        };
        let points = [
            "Test_Baroness_Deep",
            "Test_Wolf",
            "Test_Wolf_Deep",
            "Other_Bear",
        ]
        .map(|vitals| EncounterPoint {
            vitals_id: vitals.to_owned(),
            level: LEVEL,
            position: PLACE,
        });
        let shown = ["Test_Baroness_Deep", "Test_Wolf_Deep", "Test_Bear"];
        let bodies = SliceBodies {
            own_rows: slices
                .iter()
                .zip(shown)
                .map(|(slice, row)| (slice.path.clone(), HashSet::from([lowercase_crc32(row)])))
                .collect(),
            can_spawn: paths,
        };
        assign_creatures(&mut encounter, &points, &bodies);
        let rows: Vec<&str> = encounter.targets[0]
            .slices
            .iter()
            .filter_map(|slice| Some(slice.mob.as_ref()?.vitals_id.as_str()))
            .collect();
        assert_eq!(rows, ["Test_Baroness_Deep", "Test_Wolf", "Test_Bear"]);
    }

    #[test]
    fn an_old_and_a_new_path_of_one_slice_are_one_target() {
        const STALE: &str = "slices/characters/old_folder_test_add.dynamicslice";
        let mut source = MovedSlices {
            slices: level(),
            catalog: HashMap::from([([4; ASSET_ID_LEN], CREATURE.to_owned())]),
        };
        let levels = HashMap::new();
        let creatures = CreatureRows::new();
        let mut report = DungeonScriptsReport::default();
        let families = HashMap::new();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let fresh = AssetRef {
            guid: [4; ASSET_ID_LEN],
            path: CREATURE.to_owned(),
        };
        let stale = AssetRef {
            path: STALE.to_owned(),
            ..fresh.clone()
        };
        let first = builder.target(Some(&stale), None).expect("target");
        let second = builder.target(Some(&fresh), None).expect("target");
        assert_eq!(first, Some(0));
        assert_eq!(second, first);
        assert_eq!(builder.targets[0].slices[0].path, CREATURE);
    }

    #[test]
    fn a_retail_placed_encounter_stands_at_its_retail_root() {
        const YAW_DEG: f32 = 30.0;
        let placement = RetailPlacement {
            name: "EncounterBoss",
            slice: ENCOUNTER,
            position: PLACE,
            yaw_deg: YAW_DEG,
        };
        let mut source = level();
        let levels = HashMap::from([(VITALS.to_lowercase(), LEVEL)]);
        let mobs = MobSources {
            levels: &levels,
            families: &HashMap::new(),
            creatures: &CreatureRows::new(),
            variants: &NO_VARIANTS,
            categories: &CATEGORIES,
        };
        let mut report = DungeonScriptsReport::default();
        let encounter = retail_placed_encounter(&mut source, &placement, mobs, &[], &mut report)
            .expect("build")
            .expect("encounter");
        assert_eq!(encounter.name, placement.name);
        assert_eq!(encounter.slice, ENCOUNTER);
        for (cell, retail) in encounter.position.iter().zip(PLACE) {
            assert!((cell - retail).abs() < 1e-3, "{:?}", encounter.position);
        }
        assert!(
            (encounter.yaw_deg - YAW_DEG).abs() < 1e-3,
            "{}",
            encounter.yaw_deg
        );
        assert_eq!(encounter.stages[0].name, "Wave_01");
        let missing = RetailPlacement {
            slice: "slices/worldevents/none.dynamicslice",
            ..placement
        };
        assert!(
            retail_placed_encounter(&mut source, &missing, mobs, &[], &mut report)
                .expect("build")
                .is_none()
        );
        let chest = RetailPlacement {
            slice: CHEST,
            ..placement
        };
        assert!(
            retail_placed_encounter(&mut source, &chest, mobs, &[], &mut report)
                .expect("build")
                .is_none(),
            "a slice with no encounter manager"
        );
    }

    #[test]
    fn a_lone_encounter_stands_at_its_capital() {
        assert_eq!(
            placed_script(
                "WorldEvents/Dunwood/MemoryFragments/Enc_WorldEvent_Sporepuff",
                is_lone_encounter
            )
            .as_deref(),
            Some(
                "slices/worldevents/dunwood/memoryfragments/enc_worldevent_sporepuff.dynamicslice"
            ),
            "its capital names it without the slices folder"
        );
        assert!(!is_lone_encounter(ENCOUNTER) && !is_lone_encounter(CHEST));
        let capital = |script: &str| ScriptCapital {
            script: script.to_owned(),
            guid: String::new(),
            asset: String::new(),
            place: Transform::placed(PLACE, [0.0, 0.0, 0.0, 1.0], UNIT_SCALE),
        };
        let mut source = level();
        let levels = HashMap::from([(VITALS.to_lowercase(), LEVEL)]);
        let mobs = MobSources {
            levels: &levels,
            families: &HashMap::new(),
            creatures: &CreatureRows::new(),
            variants: &NO_VARIANTS,
            categories: &CATEGORIES,
        };
        let mut report = DungeonScriptsReport::default();
        let mut placed = |script: &str| {
            capital_encounter(&mut source, &capital(script), mobs, &[], &mut report).expect("build")
        };
        let encounter = placed(ENCOUNTER).expect("encounter");
        assert_eq!(encounter.slice, ENCOUNTER);
        assert_eq!(encounter.arena, None);
        for (cell, capital) in encounter.position.iter().zip(PLACE) {
            assert!((cell - capital).abs() < 1e-3, "{:?}", encounter.position);
        }
        assert!(placed("slices/worldevents/none.dynamicslice").is_none());
        assert!(placed(CHEST).is_none(), "a slice with no encounter manager");
    }

    #[test]
    fn a_game_mode_slice_path_is_a_pak_path() {
        assert_eq!(
            script_slice_path("Dungeon/LevelScripts/AmrineDungeon"),
            "slices/dungeon/levelscripts/amrinedungeon.dynamicslice"
        );
        assert!(is_capitals_of(
            "sharedassets/coatlicue/nw_dungeon_windsward_00/regions/r_+00_+00/capitals/dungeon_script/dungeon_script.capitals.json",
            "nw_dungeon_windsward_00"
        ));
        assert!(!is_capitals_of(
            "sharedassets/coatlicue/other/x.capitals.json",
            "nw_dungeon"
        ));
        assert!(is_creature(
            "slices/characters/undead_brute_boss.dynamicslice"
        ));
        assert!(!is_creature(
            "slices/characters/spellslices/typhon/wall.dynamicslice"
        ));
        assert!(!is_creature(
            "slices/dungeon/raids/typhon_pillar.dynamicslice"
        ));
    }

    /// The alias of [`area_group_level`], its path stored as `stored`.
    fn group_alias(stored: &str) -> Element {
        asset("m_aliasAsset", 9, stored)
    }

    /// The master slice, alias and second encounter of [`area_group_level`].
    const MASTER: &str = "coatgen/1/dynamicevent_spawngroup_randomeencounters_test.dynamicslice";
    const GROUP_ALIAS: &str = "sharedassets/genericassets/aliasassets/randomencounter/alias_randomencounter_test.aliasasset";
    const SECOND_ENCOUNTER: &str = "slices/worldevents/test/enc_worldevent_second.dynamicslice";

    /// [`level`] with an area spawner of live count 2 at two locations, each with a player volume
    /// of 100 m, that spawns `spawned` ([`group_alias`] names [`ENCOUNTER`] and `second`).
    fn area_group_level(spawned: Element, second: Element) -> Slices {
        const LIVE_COUNT: u32 = 2;
        let area = typed(
            named(
                "element",
                vec![
                    spawned,
                    value("m_liveCount", &LIVE_COUNT.to_be_bytes()),
                    value("m_minRespawnRange", &300.0_f64.to_be_bytes()),
                    value("m_maxRespawnRange", &0.0_f64.to_be_bytes()),
                    value("m_spawnOnEnable", &[1]),
                    named(
                        "m_locations",
                        vec![
                            named("element", vec![id_holder("EntityId", 2)]),
                            named("element", vec![id_holder("EntityId", 3)]),
                        ],
                    ),
                ],
            ),
            AREA_SPAWNER_TYPE,
        );
        let location = |at: [f32; 3]| {
            vec![
                transform(1, at),
                typed(
                    named(
                        "element",
                        vec![value("m_probability", &0.25_f32.to_be_bytes())],
                    ),
                    POINT_LOCATION_TYPE,
                ),
                typed(
                    named(
                        "element",
                        vec![
                            value("m_minTrackedAgents", &1_u32.to_be_bytes()),
                            value("m_despawnOnEmpty", &[1]),
                            value("m_despawnOnEmptyDelay", &60_u32.to_be_bytes()),
                        ],
                    ),
                    PLAYERS_CONSTRAINT_TYPE,
                ),
                typed(
                    named(
                        "element",
                        vec![named(
                            "m_shape",
                            vec![named(
                                "element",
                                vec![value("m_Radius", &100.0_f32.to_be_bytes())],
                            )],
                        )],
                    ),
                    DETECTION_VOLUME_TYPE,
                ),
            ]
        };
        let entry = |guid, path, percent: u32| {
            named(
                "element",
                vec![
                    asset("slice", guid, path),
                    value("Percent", &percent.to_be_bytes()),
                ],
            )
        };
        let Slices(mut slices) = level();
        slices.insert(
            MASTER.to_owned(),
            slice(vec![
                entity(1, "SpawnGroup", vec![transform(NO_PARENT, [0.0; 3]), area]),
                entity(2, "sp01", location([10.0, 0.0, 0.0])),
                entity(3, "sp02", location([0.0, 20.0, 0.0])),
            ]),
        );
        slices.insert(
            GROUP_ALIAS.to_owned(),
            named(
                "root",
                vec![named(
                    "slices",
                    vec![entry(5, ENCOUNTER, 20), entry(6, SECOND_ENCOUNTER, 14)],
                )],
            ),
        );
        slices.insert(SECOND_ENCOUNTER.to_owned(), second);
        Slices(slices)
    }

    /// The encounters of [`MASTER`] of `source`, placed at [`PLACE`].
    fn area_group_encounters(source: &mut impl SliceSource) -> Vec<Encounter> {
        encounters_of(source, MASTER)
    }

    /// The encounters of the slice `script` of `source`, placed at [`PLACE`].
    fn encounters_of(source: &mut impl SliceSource, script: &str) -> Vec<Encounter> {
        let place = Transform {
            translation: PLACE.map(f64::from),
            ..Transform::default()
        };
        build_level(
            source,
            script,
            place,
            MobSources {
                levels: &HashMap::new(),
                families: &HashMap::new(),
                creatures: &CreatureRows::new(),
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &[],
            &mut DungeonScriptsReport::default(),
        )
        .expect("build")
        .expect("level")
        .encounters
    }

    /// `tile1_c_gameplay`: its slot `Hallway` spawns an alias 8 m beside the middle of the tile.
    #[test]
    fn an_alias_slot_of_a_tile_stands_at_its_own_place() {
        const TILE: &str = "slices/catacombs/gameplay/tiles/test_gameplay.dynamicslice";
        const SLOT: [f32; 3] = [-8.0, 0.0, 0.0];
        let Slices(plain) = level();
        let Slices(mut slices) =
            area_group_level(group_alias(GROUP_ALIAS), plain[ENCOUNTER].clone());
        let slot = typed(
            named(
                "element",
                vec![asset("m_sliceAsset", 0, ""), group_alias(GROUP_ALIAS)],
            ),
            PREFAB_SPAWNER_TYPE,
        );
        slices.insert(
            TILE.to_owned(),
            slice(vec![
                entity(1, "Tile", vec![transform(NO_PARENT, [0.0; 3])]),
                entity(2, "Hallway", vec![transform(1, SLOT), slot]),
                entity(3, "Folder", vec![transform(1, [5.0; 3])]),
            ]),
        );

        let encounters = encounters_of(&mut Slices(slices), TILE);

        let places: Vec<[f32; 3]> = encounters.iter().map(|one| one.position).collect();
        let slot = [PLACE[0] + SLOT[0], PLACE[1], PLACE[2]];
        assert_eq!(places, [slot, slot], "one per alias entry, at the slot");
    }

    /// The Weaver's Fen group (`..._WeaversFen_3526710220`): each encounter of its alias at each of
    /// its locations, with the location's share, volume and delay.
    #[test]
    fn an_area_spawner_with_player_volumes_gives_each_encounter_at_each_location() {
        let Slices(plain) = level();
        let mut source = area_group_level(group_alias(GROUP_ALIAS), plain[ENCOUNTER].clone());

        let encounters = area_group_encounters(&mut source);

        let choice = |location, percent| {
            Some(AreaChoice {
                spawner: format!("{MASTER}#1"),
                location,
                location_share: 0.25,
                percent,
                radius_m: 100.0,
                empty_s: 60,
            })
        };
        let first = [PLACE[0] + 10.0, PLACE[1], PLACE[2]];
        let second = [PLACE[0], PLACE[1] + 20.0, PLACE[2]];
        let found: Vec<_> = encounters
            .iter()
            .map(|encounter| {
                (
                    encounter.slice.as_str(),
                    encounter.position,
                    encounter.area_choice.clone(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (ENCOUNTER, first, choice(0, 20)),
                (ENCOUNTER, second, choice(1, 20)),
                (SECOND_ENCOUNTER, first, choice(0, 14)),
                (SECOND_ENCOUNTER, second, choice(1, 14)),
            ]
        );
        assert!(encounters.iter().all(|encounter| {
            encounter.spawn_group.is_none()
                && encounter
                    .spawner
                    .is_some_and(|rules| rules.live_count == 2 && rules.respawn_s == [300.0, 0.0])
        }));
    }

    /// `WorldEvent_LootGoblin_Spawner_*` names its one encounter with no alias: retail goblins
    /// stood on its locations (7488 3876, 12889 7151, 6242 7526), none at the spawner's own place.
    #[test]
    fn an_area_spawner_of_one_encounter_gives_it_at_each_location() {
        let Slices(plain) = level();
        let goblin = asset("m_sliceAsset", 1, ENCOUNTER);
        let mut source = area_group_level(goblin, plain[ENCOUNTER].clone());

        let found: Vec<_> = area_group_encounters(&mut source)
            .into_iter()
            .map(|encounter| {
                let choice = encounter.area_choice.expect("a choice of an area group");
                (encounter.position, choice.location, choice.percent)
            })
            .collect();

        assert_eq!(
            found,
            [
                ([PLACE[0] + 10.0, PLACE[1], PLACE[2]], 0, WHOLE_PERCENT),
                ([PLACE[0], PLACE[1] + 20.0, PLACE[2]], 1, WHOLE_PERCENT),
            ]
        );
    }

    /// The loot goblin's spawner slice sets `m_useTerritoryLevelOverride`: retail showed a goblin
    /// of level 46 at 12889.4 7151.3, in an area of level 46.
    #[test]
    fn an_encounter_mob_takes_the_level_of_its_area_when_its_spawner_says_so() {
        const AREA_LEVEL: u32 = 46;
        const OWN_LEVEL: u32 = 25;
        struct InArea(Slices);
        impl SliceSource for InArea {
            fn root(
                &mut self,
                path: &str,
            ) -> Result<Option<Arc<Element>>, DungeonScriptsBuildError> {
                self.0.root(path)
            }

            fn area_level(&self, _place: [f32; 3]) -> Option<u32> {
                Some(AREA_LEVEL)
            }
        }
        let level_with = |takes_area_level: u8| {
            let Slices(plain) = level();
            let goblin = asset("m_sliceAsset", 1, ENCOUNTER);
            let Slices(mut slices) = area_group_level(goblin, plain[ENCOUNTER].clone());
            let variant = typed(
                named(
                    "element",
                    vec![
                        value("m_vitalsTableRowId", VITALS.as_bytes()),
                        value("m_vitalsLevel", &OWN_LEVEL.to_be_bytes()),
                        value("m_useTerritoryLevelOverride", &[takes_area_level]),
                    ],
                ),
                VARIANT_PROVIDER_TYPE,
            );
            slices.insert(
                SPAWNER.to_owned(),
                slice(vec![entity(20, "Spawner", vec![variant])]),
            );
            let encounters = area_group_encounters(&mut InArea(Slices(slices)));
            let mob = encounters[0]
                .targets
                .iter()
                .flat_map(|target| &target.slices)
                .find_map(|target| target.mob.as_ref());
            mob.expect("the spawner's mob").level
        };

        assert_eq!(level_with(1), AREA_LEVEL);
        assert_eq!(level_with(0), OWN_LEVEL);
    }

    /// The hunt master `worldevent_randomencounter_spawner_master_3926997818` stores its alias
    /// without the folder.
    #[test]
    fn an_alias_stored_without_its_folder_is_found_by_its_guid() {
        struct AliasCatalog(Slices);
        impl SliceSource for AliasCatalog {
            fn root(
                &mut self,
                path: &str,
            ) -> Result<Option<Arc<Element>>, DungeonScriptsBuildError> {
                self.0.root(path)
            }

            fn alias_of(
                &mut self,
                guid: &[u8; ASSET_ID_LEN],
            ) -> Result<Option<String>, DungeonScriptsBuildError> {
                Ok((*guid == [9; ASSET_ID_LEN]).then(|| GROUP_ALIAS.to_owned()))
            }
        }
        let Slices(plain) = level();
        let bare = file_name(GROUP_ALIAS);
        let mut source = AliasCatalog(area_group_level(
            group_alias(bare),
            plain[ENCOUNTER].clone(),
        ));

        assert_eq!(area_group_encounters(&mut source).len(), 4);
    }

    /// `enc_worldevent_mimic_statue_bear`: `Wave_01 - Objective: Interact with the Statue` waits
    /// until the statue's entity goes off.
    #[test]
    fn a_group_with_an_encounter_that_waits_for_a_player_s_work_is_left_out() {
        let statue = typed(
            named(
                "element",
                vec![named(
                    "m_objectives",
                    vec![named(
                        "element",
                        vec![typed(
                            named(
                                "element",
                                vec![
                                    id_holder("m_targetEntityId", 10),
                                    value("m_completeOnDeactivated", &[1]),
                                ],
                            ),
                            objective_type::ENTITY_ACTIVE_STATE,
                        )],
                    )],
                )],
            ),
            ENCOUNTER_STAGE_TYPE,
        );
        let Slices(plain) = level();
        let mut mimic = plain[ENCOUNTER].clone();
        let entities = &mut mimic.children[0].children[0].children[0].children;
        entities.push(entity(13, "Wave_00", vec![transform(10, [0.0; 3]), statue]));

        let encounters =
            area_group_encounters(&mut area_group_level(group_alias(GROUP_ALIAS), mimic));

        assert!(encounters.is_empty(), "{encounters:?}");
    }

    #[test]
    fn a_breach_slice_names_its_difficulty_at_the_end() {
        assert_eq!(
            slice_difficulty("slices/characters/corruption_swarmer_dt3.dynamicslice"),
            Some(3)
        );
        assert_eq!(
            slice_difficulty(
                "slices/darkness/events/general/hazards/darkness_hazard_corruption_minor_l2.dynamicslice"
            ),
            Some(2)
        );
        assert_eq!(
            slice_difficulty(
                "slices/darkness/events/general/darkness_ai_swarmer_wander_00.dynamicslice"
            ),
            None
        );
        assert!(is_breach_group(
            "coatgen/16c655c7/darkness_spawngroup_minor_master_3023200876.dynamicslice"
        ));
        assert!(!is_breach_group(
            "coatgen/efc337e6/worldevent_spawngroup_single_master_3815808514.dynamicslice"
        ));
        let myrkgard =
            "coatgen/827a175a/enc_darkness_major_portal_sm_01_spawn_169199085.dynamicslice";
        assert!(is_darkness_event(myrkgard) && is_spawn_group(myrkgard));
        assert_eq!(
            placed_script(
                "WorldEvents/MonarchsBluffs/LakesideFarm/Enc_WorldEvent_LakesideFarm_LostAttack_SpawnGroup",
                is_spawn_group
            )
            .as_deref(),
            Some(
                "slices/worldevents/monarchsbluffs/lakesidefarm/enc_worldevent_lakesidefarm_lostattack_spawngroup.dynamicslice"
            ),
            "a named world event's spawn group, in the slices folder"
        );
        assert_eq!(
            placed_script(
                r"CoatGen\\7b53567b\Enc_WorldEvent_OverseerZane_Base_1152654015.dynamicslice",
                is_spawn_group
            )
            .as_deref(),
            Some("coatgen/7b53567b/enc_worldevent_overseerzane_base_1152654015.dynamicslice"),
            "the group of a story boss"
        );
        assert_eq!(
            placed_script(
                r"CoatGen\\c9029d0e\PointSpawner_1wp_Stand_2089856656.dynamicslice",
                is_point_spawner
            )
            .as_deref(),
            Some("coatgen/c9029d0e/pointspawner_1wp_stand_2089856656.dynamicslice"),
            "the spawner of Imhotep"
        );
        assert!(
            !is_spawn_group("coatgen/c9029d0e/pointspawner_1wp_stand_2089856656.dynamicslice"),
            "a point spawner is a group by what it spawns, not by its name"
        );
        assert!(
            !is_spawn_group("coatgen/1/enc_worldevent_sporepuff.dynamicslice"),
            "a named world event that is no spawn group"
        );
        assert_eq!(
            placed_script(
                "WorldEvents/RewardingExploration/LootGoblin/WorldEvent_LootGoblin_Spawner_06SW",
                is_spawn_group
            )
            .as_deref(),
            Some(
                "slices/worldevents/rewardingexploration/lootgoblin/worldevent_lootgoblin_spawner_06sw.dynamicslice"
            ),
            "a waiting event spawner, in the slices folder"
        );
        assert!(!is_breach_group(myrkgard), "an event is no breach group");
        assert!(!is_darkness_event(
            "coatgen/16c655c7/darkness_spawngroup_minor_master_3023200876.dynamicslice"
        ));
    }

    #[test]
    fn a_missing_difficulty_takes_its_sibling_s_row_with_its_mark() {
        let levels = HashMap::from([
            ("corruption_impaler_dt2".to_owned(), 30),
            ("corruption_impaler_dt5".to_owned(), 60),
        ]);
        let siblings = [(2, "Corruption_Impaler_DT2".to_owned())];
        let mob = sibling_mob(&siblings, 5, &levels).expect("row");
        assert_eq!(
            (mob.vitals_id.as_str(), mob.level),
            ("Corruption_Impaler_DT5", 60)
        );
        assert!(sibling_mob(&siblings, 6, &levels).is_none(), "no such row");
        let other = [(6, "Corruption_Swarmer_07SM06_DARKNESS".to_owned())];
        assert!(
            sibling_mob(&other, 5, &levels).is_none(),
            "a row without the mark"
        );
    }

    /// A prefab spawn randomizer's slice keeps the spawners under it that wait for a trigger,
    /// each with its slice's mob, its point spawner's comeback and its detection volume (the
    /// Reekwater closet: 8 s, 5 m); a deactivator keeps its detectable sphere; a start object
    /// keeps the mobs its gathering timeline spawns, one per clip of each spawner layer, in the
    /// order of the timeline (the sun disk shield).
    #[test]
    fn a_randomizer_keeps_its_choices_and_a_gathered_timeline_its_mobs() {
        const CLOSET: &str = "slices/dungeon/reekwater/test_closet_randomizer.dynamicslice";
        const CRAWLER_POINT: &str = "slices/dungeon/reekwater/test_closet_crawler.dynamicslice";
        const ARCHER_POINT: &str = "slices/dungeon/reekwater/test_closet_archer.dynamicslice";
        const DEACTIVATOR: &str = "slices/dungeon/reekwater/test_deactivate_closet.dynamicslice";
        const SHIELD: &str = "slices/worldevents/test/io_worldevent_test_shield.dynamicslice";
        const ELEMENTAL: &str = "slices/worldevents/test/test_elemental_spawn.dynamicslice";
        const TIMELINE: &str = "libs/timeline/io/test_shield_spawns.timeline";
        const CRAWLER_ROW: &str = "Skeleton_Crawler_DG_Reekwater_00_Spawn";
        const ARCHER_ROW: &str = "Skeleton_Archer_DG_Reekwater_00_Spawn";
        const ELEMENTAL_ROW: &str = "Sulfur_Elemental_Entity_Spawn";
        const COMEBACK_S: f32 = 8.0;
        const VOLUME_M: f32 = 5.0;
        const DETECTABLE_M: f32 = 1.0;
        const CRAWLER_AT: [f32; 3] = [1.0, 2.0, 0.0];
        const SPAWN_AT: [f32; 3] = [-2.0, 1.0, 0.0];
        const OTHER_SPAWN_AT: [f32; 3] = [2.0, 1.0, 0.0];
        const LAYER: [u8; UUID_SIZE] = [0x1f; UUID_SIZE];
        const OTHER_LAYER: [u8; UUID_SIZE] = [0x85; UUID_SIZE];
        const CLIPS: [f32; 2] = [3.172, 15.403];
        const OTHER_CLIP: f32 = 9.57;
        const ROOT_ID: u64 = 1;
        const TIMELINE_ID: u64 = 5;
        const SPAWN_ID: u64 = 6;
        const OTHER_SPAWN_ID: u64 = 7;
        let waiting = |guid: u8, path: &str| {
            typed(
                named(
                    "element",
                    vec![
                        asset("m_sliceAsset", guid, path),
                        value("m_spawnOnInitialize", &[0]),
                        value("m_spawnOnTrigger", &[1]),
                    ],
                ),
                PREFAB_SPAWNER_TYPE,
            )
        };
        let variant = |row: &str| {
            typed(
                named(
                    "element",
                    vec![
                        value("m_vitalsTableRowId", row.as_bytes()),
                        value("m_vitalsCategoryTableRowId", row.as_bytes()),
                        value("m_vitalsLevel", &60_u32.to_be_bytes()),
                    ],
                ),
                VARIANT_PROVIDER_TYPE,
            )
        };
        let point_spawner = |respawns: bool| {
            typed(
                named(
                    "element",
                    vec![
                        value("m_spawnOnInitialize", &[1]),
                        value("m_respawnAfterDeath", &[u8::from(respawns)]),
                        value("m_minRespawnCooldown", &COMEBACK_S.to_be_bytes()),
                        value("m_maxRespawnCooldown", &0.0_f32.to_be_bytes()),
                    ],
                ),
                POINT_SPAWNER_TYPE,
            )
        };
        let sphere = |radius_m: f32, type_id| {
            typed(
                named(
                    "element",
                    vec![named(
                        "m_shape",
                        vec![named(
                            "element",
                            vec![value("m_radius", &radius_m.to_be_bytes())],
                        )],
                    )],
                ),
                type_id,
            )
        };
        let randomizer = typed(
            named(
                "element",
                vec![
                    value("m_minSpawnCount", &1_u32.to_be_bytes()),
                    value("m_maxSpawnCount", &1_u32.to_be_bytes()),
                    value("m_spawnOnStartup", &[1]),
                ],
            ),
            PREFAB_SPAWN_RANDOMIZER_TYPE,
        );
        let closet = slice(vec![
            entity(ROOT_ID, "Closet_Randomizer", vec![randomizer]),
            entity(
                2,
                "Crawler",
                vec![transform(ROOT_ID, CRAWLER_AT), waiting(31, CRAWLER_POINT)],
            ),
            entity(
                3,
                "Archer",
                vec![transform(ROOT_ID, [0.0; 3]), waiting(32, ARCHER_POINT)],
            ),
            entity(
                4,
                "Elsewhere",
                vec![transform(NO_PARENT, [0.0; 3]), waiting(31, CRAWLER_POINT)],
            ),
        ]);
        let crawler_point = slice(vec![entity(
            1,
            "PointSpawner_Closet_SkeletonCrawler",
            vec![
                variant(CRAWLER_ROW),
                point_spawner(true),
                sphere(VOLUME_M, DETECTION_VOLUME_TYPE),
            ],
        )]);
        let archer_point = slice(vec![entity(
            1,
            "PointSpawner_Closet_SkeletonArcher",
            vec![variant(ARCHER_ROW), point_spawner(false)],
        )]);
        let deactivator = slice(vec![entity(
            1,
            "Deactivate_Closet",
            vec![sphere(DETECTABLE_M, DETECTABLE_OBJECT_TYPE)],
        )]);
        let gatherable = typed(
            named(
                "element",
                vec![named(
                    "m_gatheringStartEvent",
                    vec![
                        named("m_entityRef", vec![id_holder("EntityId", TIMELINE_ID)]),
                        value("m_type", &0_u32.to_be_bytes()),
                    ],
                )],
            ),
            GATHERABLE_CONTROLLER_TYPE,
        );
        let binding = |layer: [u8; UUID_SIZE], to: u64| {
            named(
                "element",
                vec![
                    id_holder("EntityId", to),
                    Element::with_value(LAYER_ID_NAME, layer.to_vec()),
                ],
            )
        };
        let timeline = typed(
            named(
                "element",
                vec![
                    named(
                        "BaseClass1",
                        vec![value("m_replicationIndex", &7_u32.to_be_bytes())],
                    ),
                    named(
                        "m_timelines",
                        vec![named(
                            "element",
                            vec![
                                asset("TimelineAsset", 41, TIMELINE),
                                Element::with_children(
                                    LAYER_ASSIGNMENTS_NAME,
                                    vec![
                                        binding(LAYER, SPAWN_ID),
                                        binding(OTHER_LAYER, OTHER_SPAWN_ID),
                                    ],
                                ),
                            ],
                        )],
                    ),
                ],
            ),
            TIMELINE_TYPE,
        );
        let shield = slice(vec![
            entity(ROOT_ID, "IO_Test_Shield", vec![gatherable]),
            entity(
                TIMELINE_ID,
                "Timeline",
                vec![transform(ROOT_ID, [0.0; 3]), timeline],
            ),
            entity(
                SPAWN_ID,
                "Spawn1",
                vec![transform(TIMELINE_ID, SPAWN_AT), waiting(33, ELEMENTAL)],
            ),
            entity(
                OTHER_SPAWN_ID,
                "Spawn3",
                vec![
                    transform(TIMELINE_ID, OTHER_SPAWN_AT),
                    waiting(33, ELEMENTAL),
                ],
            ),
        ]);
        let clip = |start: f32| {
            named(
                "element",
                vec![named(
                    "element",
                    vec![named(
                        "BaseClass1",
                        vec![
                            Element::with_value(CLIP_START_NAME, start.to_be_bytes().to_vec()),
                            Element::with_value(CLIP_END_NAME, start.to_be_bytes().to_vec()),
                        ],
                    )],
                )],
            )
        };
        let layer = |id: [u8; UUID_SIZE], starts: &[f32]| {
            named(
                "element",
                vec![
                    Element::with_value(lowercase_crc32("Id"), id.to_vec()),
                    Element::with_children(
                        TIMELINE_CLIPS_NAME,
                        starts.iter().map(|start| clip(*start)).collect(),
                    ),
                ],
            )
        };
        let timeline_root = named(
            "root",
            vec![Element::with_children(
                TIMELINE_LAYERS_NAME,
                vec![layer(LAYER, &CLIPS), layer(OTHER_LAYER, &[OTHER_CLIP])],
            )],
        );
        let elemental = slice(vec![entity(1, "Spawner", vec![variant(ELEMENTAL_ROW)])]);
        let mut source = Slices(HashMap::from([
            (CLOSET.to_owned(), closet),
            (CRAWLER_POINT.to_owned(), crawler_point),
            (ARCHER_POINT.to_owned(), archer_point),
            (DEACTIVATOR.to_owned(), deactivator),
            (SHIELD.to_owned(), shield),
            (TIMELINE.to_owned(), timeline_root),
            (ELEMENTAL.to_owned(), elemental),
        ]));
        let (levels, families, creatures) = (HashMap::new(), HashMap::new(), CreatureRows::new());
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let of = |path: &str| AssetRef {
            path: path.to_owned(),
            guid: [1; ASSET_ID_LEN],
        };
        let closet = builder.target_slice(&of(CLOSET), 0).expect("closet");
        assert!(closet.mob.is_none(), "the closet itself is no mob");
        let randomizer = closet.randomizer.expect("the closet's randomizer");
        assert_eq!(randomizer.picks, [1, 1]);
        let rows: Vec<&str> = randomizer
            .choices
            .iter()
            .map(|choice| choice.mob.vitals_id.as_str())
            .collect();
        assert_eq!(
            rows,
            [CRAWLER_ROW, ARCHER_ROW],
            "only the spawners under it"
        );
        let crawler = &randomizer.choices[0];
        assert_eq!(crawler.offset, CRAWLER_AT);
        assert_eq!(crawler.respawn_s, Some(COMEBACK_S));
        assert_eq!(crawler.stop_radius_m, Some(VOLUME_M));
        let archer = &randomizer.choices[1];
        assert_eq!((archer.respawn_s, archer.stop_radius_m), (None, None));
        let deactivator = builder
            .target_slice(&of(DEACTIVATOR), 0)
            .expect("deactivator");
        assert_eq!(deactivator.detectable_radius_m, Some(DETECTABLE_M));
        assert!(deactivator.randomizer.is_none());
        let shield = builder.target_slice(&of(SHIELD), 0).expect("shield");
        let spawns: Vec<(f32, [f32; 3], &str)> = shield
            .gather_mobs
            .iter()
            .map(|timed| (timed.delay_s, timed.offset, timed.mob.vitals_id.as_str()))
            .collect();
        assert_eq!(
            spawns,
            [
                (CLIPS[0], SPAWN_AT, ELEMENTAL_ROW),
                (OTHER_CLIP, OTHER_SPAWN_AT, ELEMENTAL_ROW),
                (CLIPS[1], SPAWN_AT, ELEMENTAL_ROW),
            ]
        );
        assert!(shield.timed_mobs.is_empty() && shield.mob.is_none());
    }

    /// The mutated nurse: its AI's minion spawner settings name the minion slice, but a spawner
    /// settings component is no spawner, so the slices it spawns are its instanced loot
    /// spawner's, as for the other creature slices (no nurse minion in the retail catacomb
    /// ledgers).
    #[test]
    fn a_spawner_settings_component_is_no_spawner_of_its_slice() {
        const NURSE: &str = "slices/characters/lost_mutated_nurse.dynamicslice";
        const MINION: &str = "slices/characters/lost_mutated_nurse_minion.dynamicslice";
        const LOOT: &str = "slices/instanced_loot_container.dynamicslice";
        let settings = typed(
            named(
                "element",
                vec![named(
                    "m_serverFacetPtr",
                    vec![asset("m_sliceAsset", 51, MINION)],
                )],
            ),
            SPAWNER_SETTINGS_TYPE,
        );
        let loot = typed(
            named(
                "element",
                vec![
                    asset("m_sliceAsset", 52, LOOT),
                    value("m_spawnOnInitialize", &[0]),
                    value("m_spawnOnTrigger", &[0]),
                ],
            ),
            PREFAB_SPAWNER_TYPE,
        );
        let nurse = slice(vec![
            entity(1, "AI Functionality", vec![settings]),
            entity(2, "InstancedLoot", vec![loot]),
        ]);
        let mut source = Slices(HashMap::from([(NURSE.to_owned(), nurse)]));
        let (levels, families, creatures) = (HashMap::new(), HashMap::new(), CreatureRows::new());
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let nurse = builder
            .target_slice(
                &AssetRef {
                    path: NURSE.to_owned(),
                    guid: [1; ASSET_ID_LEN],
                },
                0,
            )
            .expect("nurse");
        assert_eq!(nurse.spawned_slices, [LOOT]);
    }

    /// The stronghold siren's `Wave_02` shape: a user wave whose slice spawned objective tracks
    /// a gatherable keeps its flag, its objective with its target and the root's objectives
    /// component.
    #[test]
    fn a_user_wave_keeps_its_slice_spawned_objective_and_the_root_its_objectives_component() {
        use nw_world::level_script::{EncounterManager, EncounterStage, Objective};
        const GATHERABLE: &str = "slices/worldevents/test_complete_gatherable.dynamicslice";
        const ROOT: u64 = 1;
        const WAVE: u64 = 2;
        const OBJECTIVES_INDEX: u32 = 4;
        const REQUIRED: u32 = 3;
        let mut source = Slices(HashMap::from([(
            GATHERABLE.to_owned(),
            slice(vec![entity(1, "Gatherable", Vec::new())]),
        )]));
        let levels = HashMap::new();
        let creatures = CreatureRows::new();
        let mut report = DungeonScriptsReport::default();
        let families = HashMap::new();
        let mut builder = EncounterBuilder::new(
            &mut source,
            MobSources {
                levels: &levels,
                families: &families,
                creatures: &creatures,
                variants: &NO_VARIANTS,
                categories: &CATEGORIES,
            },
            &mut report,
        );
        let tracked = AssetRef {
            guid: [9; ASSET_ID_LEN],
            path: GATHERABLE.to_owned(),
        };
        let script = SliceScript {
            entities: vec![
                ScriptEntity {
                    id: ROOT,
                    name: "Enc_Test_Siege".to_owned(),
                    manager: Some(EncounterManager {
                        stages: vec![WAVE],
                        ..EncounterManager::default()
                    }),
                    objectives_component: Some(OBJECTIVES_INDEX),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: WAVE,
                    name: "Wave_02 - Objective: Stop Cannons".to_owned(),
                    stage: Some(EncounterStage {
                        user_wave: true,
                        objectives: vec![Objective {
                            time_limit_s: 0,
                            succeed_on_timeout: false,
                            failure: false,
                            kind: ObjectiveKind::SliceSpawned {
                                slice: Some(tracked),
                                alias: None,
                                required: REQUIRED,
                            },
                        }],
                        ..EncounterStage::default()
                    }),
                    ..ScriptEntity::default()
                },
            ],
        };
        let encounter = builder
            .encounter(
                "Enc_Test_Siege",
                "slices/worldevents/test_siege.dynamicslice",
                &script,
                Transform::default(),
            )
            .expect("encounter");
        assert_eq!(
            encounter.objectives_component,
            Some(u64::from(OBJECTIVES_INDEX))
        );
        assert_eq!(encounter.top_stages, [0]);
        assert!(encounter.stages[0].user_wave);
        assert_eq!(
            encounter.stages[0].objectives[0].kind,
            ObjectiveSpec::SliceSpawned {
                target: Some(0),
                required: REQUIRED,
            }
        );
        assert_eq!(encounter.targets[0].slices[0].path, GATHERABLE);
    }

    /// as `enc_quest_season_04_mordred`: a mark of its own, and an untagged array of marks. a
    /// spawner that is off, one that waits for a signal, and a tagged thing that breaks or that a
    /// player gathers make no mark
    #[test]
    fn an_encounter_keeps_the_marks_that_its_slice_sets_up() {
        use crate::slice_states::tests as states;
        const MARK: &str = "slices/test/ritual_target_loc.dynamicslice";
        const ARRAY: &str = "slices/test/ritualtarget_array_1.dynamicslice";
        const STATUE: &str = "slices/test/statue.dynamicslice";
        const BALL: &str = "slices/test/cannonball.dynamicslice";
        const TAG: &[u8] = b"Ritual_Target";
        const ARRAY_AT: [f32; 3] = [10.0, 0.0, 0.0];
        const IN_ARRAY: [f32; 3] = [0.0, 4.0, 1.0];
        let tagged = |more: Option<[u8; ASSET_ID_LEN]>| {
            let tag = states::element("element", TAG, Vec::new());
            let mut components = vec![
                states::component(POSITION, 1, Vec::new()),
                states::component(
                    crate::ai_data::NW_TAG_COMPONENT_TYPE,
                    0,
                    vec![states::element("Tags", &[], vec![tag])],
                ),
            ];
            components.extend(more.map(|class| states::component(class, 2, Vec::new())));
            states::slice(true, components)
        };
        let sets_up = |path: &str, at_start: bool| {
            let fields = vec![
                asset("m_sliceAsset", 1, path),
                value("m_spawnOnInitialize", &[u8::from(at_start)]),
                value("m_spawnOnTrigger", &[1]),
            ];
            typed(named("element", fields), PREFAB_SPAWNER_TYPE)
        };
        let array = slice(vec![
            entity(1, "Array", vec![transform(NO_PARENT, [0.0; 3])]),
            entity(2, "Loc", vec![transform(1, IN_ARRAY), sets_up(MARK, true)]),
        ]);
        let mut off = entity(5, "Off", vec![transform(1, [0.0; 3]), sets_up(MARK, true)]);
        off.children.push(value("IsRuntimeActive", &[0]));
        let encounter = slice(vec![
            entity(
                1,
                "Enc",
                vec![
                    transform(NO_PARENT, [0.0; 3]),
                    typed(
                        named("element", vec![named("m_stages", Vec::new())]),
                        ENCOUNTER_MANAGER_TYPE,
                    ),
                ],
            ),
            entity(
                2,
                "Own",
                vec![transform(1, LOCATION_OFFSET), sets_up(MARK, true)],
            ),
            entity(
                3,
                "Array",
                vec![transform(1, ARRAY_AT), sets_up(ARRAY, true)],
            ),
            entity(
                4,
                "Waits",
                vec![transform(1, [0.0; 3]), sets_up(MARK, false)],
            ),
            off,
            entity(
                6,
                "Under",
                vec![transform(5, [0.0; 3]), sets_up(MARK, true)],
            ),
            entity(
                7,
                "Statue",
                vec![transform(1, [0.0; 3]), sets_up(STATUE, true)],
            ),
            entity(8, "Ball", vec![transform(1, [0.0; 3]), sets_up(BALL, true)]),
        ]);
        let script = slice_script(&encounter).expect("a script");
        let mut source = Slices(HashMap::from([
            (MARK.to_owned(), tagged(None)),
            (ARRAY.to_owned(), array),
            (STATUE.to_owned(), tagged(Some(nw_world::camps::VITALS))),
            (BALL.to_owned(), tagged(Some(GATHERABLE_CONTROLLER))),
        ]));
        let (levels, families, creatures) = (HashMap::new(), HashMap::new(), CreatureRows::new());
        let mobs = MobSources {
            levels: &levels,
            families: &families,
            creatures: &creatures,
            variants: &NO_VARIANTS,
            categories: &CATEGORIES,
        };
        let mut report = DungeonScriptsReport::default();
        let mut builder = EncounterBuilder::new(&mut source, mobs, &mut report);
        let placed = Transform {
            translation: PLACE.map(f64::from),
            ..Transform::default()
        };
        let marks = builder
            .encounter("Enc", ENCOUNTER, &script, placed)
            .expect("an encounter")
            .marks;
        let at = |offs: &[[f32; 3]]| {
            [0, 1, 2].map(|axis| PLACE[axis] + offs.iter().map(|off| off[axis]).sum::<f32>())
        };
        let mark = |position| StandingMark {
            slice: MARK.to_owned(),
            position,
            yaw_deg: 0.0,
        };
        assert_eq!(
            marks,
            [
                mark(at(&[LOCATION_OFFSET])),
                mark(at(&[ARRAY_AT, IN_ARRAY])),
            ]
        );
    }
}
