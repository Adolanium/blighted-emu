// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool war-forts`: the forts of the territory wars, their siege structures and what
//! each siege slice does ([`nw_content::war_forts`]), from the game paks and the content bundle.
//!
//! - **Forts**: each fort is a capital of the open world level (`siege_fort_*`), with its war camp
//!   (`siege_warcamp_*`) in the same 512 m square of the ground, the frame of the war's instance.
//!   Its fort component lists in `m_fortSpawns`, and the camp's in `m_warCampSpawns`, a spawner
//!   for each point and structure; the fort's rows say when it stands ([`rows::StructureRow`]:
//!   `upgrade`, `required_level`, `levels`, `condition`). `m_fortSpawnId` numbers the points and
//!   the gates. Unknown: what sets a war camp's tier (`m_warCampTierSliceOverrides`; no message,
//!   table or name of the client gives one), so a camp stands at
//!   its first.
//! - **Arrivals**: a respawn point of type [`WAR_RESPAWN`]; one that has child points and uses
//!   them for respawns stands for those. The fort's are the defenders', the camp's the attackers'.
//! - **Structures**: the first state of each replicated component comes from the slice
//!   ([`slice_states::rest_state`]), a built structure's buildable state, health and cost from its
//!   blueprint row (`m_structureName`: `HP`, `StructureCost_Ingredient1`, `StructureCost_Qty1`).
//!   The states a completed structure enters (`m_completionStates`) turn entities off; an
//!   interaction on one of those starts disabled.
//! - **Shots, drops, areas**: a spawner's shot is the slice its `m_ammoId` names, its place in the
//!   ranged attack database and its row of [`STRUCTURE_DAMAGE_TABLE`]; the area a slice opens is
//!   the slice `<name>_aoe`, or its shot's (Observed: the barrel of `dropper_t1_firebarrel` opened
//!   `dropper_t1_firebarrel_aoe` where it landed).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, WAR_FORTS};
use nw_content::service_table;
use nw_content::war_forts::rows::{
    AreaRow, ArrivalRow, DamageRow, DropRow, FacetRow, FortRow, GateRow, KindRow, LevelDropperRow,
    PointRow, ProjectileRow, SiegeRow, StructureKindRow, StructureRow, TableFile, TimerRow,
    WeaponRow,
};
use nw_content::war_forts::{SIDE_ATTACKER, SIDE_DEFENDER, SIEGE_SUPPLY, StructureRole};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::buildables::committed_resource;
use nw_messages::keyed_list::KeyedList;
use nw_messages::turrets::{ITEM_GENERATION_TYPE_INDEX, ItemGenerationState};
use nw_messages::war_states::{
    CAPTURE_POINT_LOCKED, CAPTURE_POINT_OPEN, GDE_REF_LEN, PackedTurn, TurretState,
};
use nw_messages::{
    BuildableControllerState, InteractState, MemberState, VitalsData, VitalsSlot0, VitalsState,
};
use nw_world::camps::{POSITION, VITALS};
use nw_world::capitals::{capital_asset, capital_id};
use nw_world::level_script::{
    AssetRef, PROJECTILE_COMPONENT_TYPE, SliceScript, Transform, asset, slice_script,
};
use nw_world::prefab_slices::{DELAYED_EVENT, PROJECTILE_SPAWNER};
use nw_world::records::WorldFile;
use nw_world::slice_components::{
    ReplicatedComponent, SlicePart, entity_ref, replicated_components, slice_parts,
};
use nw_world::stations::OWNERSHIP;
use nw_world::territory_areas::LevelTerritoryAreas;

use crate::collision::PakIndex;
use crate::dungeon_scripts::{
    DungeonScriptsBuildError, ScriptCapital, position_of, script_capitals, slice_root,
};
use crate::error::ToolError;
use crate::player_attacks::{RANGED_ATTACK_DATABASE, RangedShot, ranged_attacks};
use crate::slice_states::{
    BUILDABLE_CONTROLLER, BUILT, CONTAINER, FIRST_LIST_VERSION, INTERACT, member, rest_state,
};
use crate::town_stations::{entry_root, place_member, settlement_territory};

/// The folder of the siege slices, that of the siege data slice and that of the Outpost Rush
/// structures.
const SIEGE_FOLDER: &str = "slices/structures/siege/";
const SIEGE_DATA_FOLDER: &str = "slices/siege/";
pub(crate) const OUTPOST_FOLDER: &str = "slices/outpostrush/structures/";
/// The Outpost Rush slices that work as a siege turret, and as a siege dropper.
const OUTPOST_TURRETS: [&str; 3] = ["or_turretrepeater", "or_turretballista", "or_turretcannon"];
const OUTPOST_DROPPERS: [&str; 2] = ["or_turretfire", "or_turretfire_trench"];
/// The turrets an encounter spawns, each with the effect that one of its shots costs.
///
/// Inferred: no table names the cost of the ballista's `AddAmmo` option; the bolts of its room
/// (`IoN_Balista_Bolt`) give the player this effect.
const ENCOUNTER_TURRETS: [(&str, &str); 1] = [(
    "slices/characters/expeditions/isleofnight/ion_ballista.dynamicslice",
    "Raid_IoN_Balista_Bolt",
)];
/// What the file names of the capitals start with: a fort, a war camp, and a fire dropper that
/// stands in the level.
pub(crate) const FORT_PREFIX: &str = "siege_fort_";
const WAR_CAMP_PREFIX: &str = "siege_warcamp_";
const LEVEL_DROPPER_PREFIX: &str = "dropper_fire_poi_";
/// The names of the capture point slices.
const POINT_SLICES: [&str; 2] = ["siege_capturepoint", "siege_claim"];
const DYNAMIC_SLICE: &str = ".dynamicslice";
/// The ends of the names of a slice's area, of its shot and of a placed weapon that is built.
const AREA_SUFFIX: &str = "_aoe";
const SHOT_SUFFIX: &str = "_projectile";
const BUILT_PLATFORM_SUFFIX: &str = "_autobuild";
/// The height in a place.
const HEIGHT: usize = 2;
/// The side of the square of the ground that a war's instance frames, metres.
const FRAME_M: f32 = 512.0;
/// The respawn type (`m_respawnType`) of a war's arrivals.
const WAR_RESPAWN: u32 = 4;
/// The damage table of the siege structures.
const STRUCTURE_DAMAGE_TABLE: &str = "DamageTable_Structures";
/// The table and the row fields of a damage reference (`m_damageData`), by name CRC.
const DAMAGE_TABLE_FIELD: u32 = 0x75d4_12f9;
const DAMAGE_ROW_FIELD: u32 = 0xa8dc_00cf;
/// The entities whose timers pour a dropper's barrel, blow a horn and start a gate's repair.
const POUR_ENTITY: &str = "ProjectileSpawnDelay";
const BLOW_ENTITY: &str = "BlowDelay";
const REPAIR_ENTITY: &str = "RepairDelay";
/// The interaction options that drop a barrel and that pass a gate's door (its start).
const DROP_OPTION: &str = "DropFlameBarrel";
const DOOR_OPTION: &str = "TeleportToOtherSideOfDoor";
/// The types of a buildable state's event that turn an entity on and off.
const TURNS_ON: u32 = 2;
const TURNS_OFF: u32 = 3;
/// The upgrade category of a spawn that follows none.
const NO_UPGRADE: u32 = u32::MAX;
/// The component number of every card.
pub(crate) const CARD_COMPONENT: u64 = 0;
/// The spawn number of a point or structure with none.
const NO_SPAWN_NUMBER: u32 = 0;
/// The most stamina of a structure (it has none to spend).
const STRUCTURE_STAMINA_MAX: f32 = 1.0;
/// The invulnerability of a structure before the war's start.
const INVULNERABLE: u8 = 1;
/// The bytes of a turret's `interactorGDERef` while nobody uses it: no id and no slot.
const NO_INTERACTOR_SLOT: [u8; 4] = [0xff; 4];

const fn uuid(value: u128) -> [u8; 16] {
    value.to_be_bytes()
}

/// The component with `m_orientToTerrain` and `m_maxRotationAngle`: its slice stands on the
/// ground, not at its spawner's height (Observed for the capture points of nine forts).
const SNAP_TO_TERRAIN: [u8; 16] = uuid(0x861f_0d51_7058_4f27_acdb_5eb5_a9a9_bca8);
pub(crate) const TURRET: [u8; 16] = uuid(0x19e7_311e_d60b_4049_a589_c519_d868_80c3);
const ITEM_GENERATOR: [u8; 16] = uuid(0x9a4e_9675_05b6_41a5_8cc9_fd42_bc16_eeb0);
pub(crate) const EXPLOSION: [u8; 16] = uuid(0x7c72_56b3_cad2_4782_a5fd_7edf_e8d9_e311);
pub(crate) const DAMAGE_VOLUME: [u8; 16] = nw_world::level_script::PULSE_VOLUME_TYPE;
pub(crate) const SPHERE_SHAPE: [u8; 16] = uuid(0xe24c_bff0_2531_4f8d_a8ab_47af_4d54_bcd2);
const AREA_CAST: [u8; 16] = uuid(0x41bc_3bb3_ef30_41e4_b751_12c4_eab9_7c0e);

/// What `war-forts` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WarFortsReport {
    /// The file.
    pub path: PathBuf,
    /// The territories of the forts.
    pub territories: Vec<u16>,
    /// The structure rows of all of them.
    pub structures: usize,
    /// The kinds of siege structures.
    pub structure_kinds: usize,
    /// The turret kinds.
    pub turret_kinds: usize,
    /// The fire droppers that stand in the level.
    pub level_droppers: usize,
}

/// Writes the war fort table of `layout` from the paks of `index` and the rows of `tables`.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read, a slice lacks a part that every slice of
/// its kind has, or the file cannot be written.
pub fn build_war_forts(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<WarFortsReport, ToolError> {
    let areas = LevelTerritoryAreas::load(layout, OPEN_WORLD_LEVEL)?;
    let ground = WorldFile::load(layout, OPEN_WORLD_LEVEL)?;
    let slices = SiegeSlices::read(index, tables)?;
    let capitals = script_capitals(index, OPEN_WORLD_LEVEL, |path| {
        index.has(path)
            && [FORT_PREFIX, WAR_CAMP_PREFIX, LEVEL_DROPPER_PREFIX]
                .iter()
                .any(|prefix| file_of(path).starts_with(prefix))
    })?;
    let of_prefix = |prefix: &'static str| {
        capitals
            .iter()
            .filter(move |capital| file_of(&capital.script).starts_with(prefix))
    };
    let mut forts = Vec::new();
    for fort in of_prefix(FORT_PREFIX) {
        let mut row = slices.fort(index, &ground, fort)?;
        let [x, y, ..] = row.frame;
        let in_frame = |camp: &&ScriptCapital| {
            let [at_x, at_y, _] = position_of(&camp.place);
            frame_of(at_x, at_y) == [x, y, FRAME_M, FRAME_M]
        };
        for camp in of_prefix(WAR_CAMP_PREFIX).filter(in_frame) {
            slices.war_camp(index, camp, &mut row)?;
        }
        for side in [SIDE_ATTACKER, SIDE_DEFENDER] {
            if !row.arrivals.iter().any(|arrival| arrival.side == side) {
                return Err(lacks(&fort.script, "arrival of a side"));
            }
        }
        let claim = row
            .points
            .iter()
            .find(|point| point.kind == CAPTURE_POINT_LOCKED)
            .ok_or_else(|| lacks(&fort.script, "claim point"))?;
        let [x, y, _] = claim.place;
        row.territory = settlement_territory(&areas.areas, x, y)
            .ok_or(ToolError::SettlementTerritory { x, y })?;
        forts.push(row);
    }
    forts.sort_by_key(|fort| fort.territory);
    let mut level_droppers = of_prefix(LEVEL_DROPPER_PREFIX)
        .map(|capital| slices.level_dropper(index, capital))
        .collect::<Result<Vec<_>, _>>()?;
    level_droppers.sort_by(|one, other| one.capital.cmp(&other.capital));
    let file = TableFile {
        forts,
        turret_kinds: slices.turret_kinds()?,
        structure_kinds: slices.structure_kinds()?,
        level_droppers,
        encounter_turrets: ENCOUNTER_TURRETS
            .iter()
            .map(|(path, _)| slices.structure(path, &Transform::default()))
            .collect::<Result<Vec<_>, _>>()?,
    };
    let report = WarFortsReport {
        path: layout.file(WAR_FORTS),
        territories: file.forts.iter().map(|fort| fort.territory).collect(),
        structures: file.forts.iter().map(|fort| fort.structures.len()).sum(),
        structure_kinds: file.structure_kinds.len(),
        turret_kinds: file.turret_kinds.len(),
        level_droppers: file.level_droppers.len(),
    };
    service_table::write(&file, &report.path)?;
    Ok(report)
}

/// The name of the slice at `path`: its file name with no extension.
pub(crate) fn file_of(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.strip_suffix(DYNAMIC_SLICE).unwrap_or(file)
}

fn lacks(path: &str, part: &'static str) -> ToolError {
    ToolError::SiegeSlice {
        path: path.to_owned(),
        part,
    }
}

/// The square of the ground around `x`, `y` that a war's instance frames.
fn frame_of(x: f32, y: f32) -> [f32; 4] {
    let corner = |at: f32| (at / FRAME_M).floor() * FRAME_M;
    [corner(x), corner(y), FRAME_M, FRAME_M]
}

/// A slice's root with what the maker looks up in it.
pub(crate) struct Slice {
    pub(crate) path: String,
    pub(crate) root: Element,
    pub(crate) script: SliceScript,
}

impl Slice {
    pub(crate) fn read(path: &str, bytes: Vec<u8>) -> Result<Self, DungeonScriptsBuildError> {
        let root = slice_root(path, bytes)?;
        let script = slice_script(&root).map_err(|source| DungeonScriptsBuildError::Script {
            path: path.to_owned(),
            source,
        })?;
        Ok(Self {
            path: path.to_owned(),
            root,
            script,
        })
    }

    pub(crate) fn entry(index: &PakIndex, path: &str) -> Result<Self, ToolError> {
        index
            .read_each(&[path.to_owned()], Self::read)
            .pop()
            .ok_or_else(|| ToolError::MissingEntry(path.to_owned()))?
            .1?
            .map_err(ToolError::from)
    }

    pub(crate) fn lacks(&self, part: &'static str) -> ToolError {
        lacks(&self.path, part)
    }

    pub(crate) fn parts(&self) -> Vec<SlicePart<'_>> {
        slice_parts(&self.root)
    }

    /// The component that has the field `field`, which `part` names in an error.
    pub(crate) fn part_with(
        &self,
        field: &str,
        part: &'static str,
    ) -> Result<SlicePart<'_>, ToolError> {
        self.parts()
            .into_iter()
            .find(|component| component.field(field).is_some())
            .ok_or_else(|| self.lacks(part))
    }

    /// The main entity: the first one, below the slice's own wrapper.
    pub(crate) fn main_entity(&self) -> Result<u64, ToolError> {
        self.parts()
            .first()
            .map(|part| part.entity_id)
            .ok_or_else(|| self.lacks("main entity"))
    }

    /// The facet rule of `part`: the facet of an entity is the entity XOR `xor`, plus the
    /// component id.
    fn facet(&self, part: &SlicePart) -> Result<FacetRow, ToolError> {
        let component = part
            .component_id()
            .ok_or_else(|| self.lacks("component id"))?;
        Ok(FacetRow {
            xor: hex64(self.main_entity()? ^ part.entity_id),
            component: hex64(component),
        })
    }

    /// The timers of the entities named `entity`, or of every one.
    fn timers(&self, entity: Option<&str>) -> Vec<TimerRow> {
        replicated_components(&self.root)
            .iter()
            .filter(|component| component.class == DELAYED_EVENT)
            .filter(|component| entity.is_none_or(|name| component.entity == name))
            .filter_map(|component| {
                Some(TimerRow {
                    component: u64::from(component.index),
                    delay_s: component.float("m_timeDelaySeconds")?,
                    on_open: component.flag("m_startDelayOnInit"),
                })
            })
            .collect()
    }

    /// Its weapon entry in the siege data (its `m_siegeWeaponType`).
    fn weapon(&self) -> Result<Option<WeaponRow>, ToolError> {
        let Ok(part) = self.part_with("m_siegeWeaponType", "siege weapon") else {
            return Ok(None);
        };
        Ok(Some(WeaponRow {
            kind: part
                .number("m_siegeWeaponType")
                .ok_or_else(|| self.lacks("siege weapon type"))?,
            xor: hex64(self.main_entity()? ^ part.entity_id),
        }))
    }

    /// The invasion lanes of entity `id`, bit 0 for lane A; none without a lane component.
    pub(crate) fn lanes(&self, id: u64) -> u8 {
        self.parts()
            .iter()
            .filter(|part| part.entity_id == id)
            .find_map(|part| part.field("Lanes"))
            .into_iter()
            .flat_map(|lanes| &lanes.children)
            .enumerate()
            .filter(|(_, lane)| lane.as_bool() == Ok(true))
            .fold(0, |mask, (lane, _)| mask | 1 << lane)
    }

    /// Whether entity `id` or one it hangs on is in `entities`.
    pub(crate) fn hangs_on(&self, id: u64, entities: &HashSet<u64>) -> bool {
        entities
            .iter()
            .any(|entity| self.script.is_under(id, *entity))
    }

    /// When entity `id` is on, seconds from the slice's start: from its load or the first timer
    /// that turns it on, until the first timer that turns it or one it hangs on off; `None` when it
    /// never comes on.
    pub(crate) fn time_on(&self, id: u64) -> Option<(f32, Option<f32>)> {
        let first = |wanted: u32| {
            self.parts()
                .iter()
                .filter(|part| part.class == DELAYED_EVENT && part.flag("m_startDelayOnInit"))
                .filter(|part| part.number("m_type") == Some(wanted))
                .filter(|part| {
                    part.entity_ref("m_entityRef").is_some_and(|entity| {
                        entity == id
                            || part.flag("m_applyRecursively")
                                && self.hangs_on(id, &HashSet::from([entity]))
                    })
                })
                .filter_map(|part| part.float("m_timeDelaySeconds"))
                .min_by(f32::total_cmp)
        };
        let waits = self.script.entity(id)?.inactive_at_load;
        let from_s = if waits { first(TURNS_ON)? } else { 0.0 };
        Some((from_s, first(TURNS_OFF)))
    }

    /// The entities that its completion turns off.
    pub(crate) fn turned_off(&self) -> HashSet<u64> {
        self.completion_events()
            .iter()
            .filter(|event| !event.turns_on)
            .map(|event| event.entity)
            .collect()
    }

    /// What its completion turns on and off, in order.
    pub(crate) fn completion_events(&self) -> Vec<StateEvent> {
        self.controller_field("m_completionStates")
            .map(state_events)
            .unwrap_or_default()
    }

    /// What it turns on and off as a foundation with no resource given, in order.
    pub(crate) fn foundation_events(&self) -> Vec<StateEvent> {
        self.controller_field("m_foundationStates")
            .into_iter()
            .flat_map(|states| &states.children)
            .filter(|state| {
                state
                    .child(lowercase_crc32("percentComplete"))
                    .is_some_and(|percent| percent.as_f32() == Ok(0.0))
            })
            .filter_map(|state| state.child(lowercase_crc32("Events")))
            .flat_map(state_events)
            .collect()
    }

    fn controller_field(&self, name: &str) -> Option<&Element> {
        self.parts()
            .iter()
            .filter(|part| part.class == BUILDABLE_CONTROLLER)
            .find_map(|part| part.field(name))
    }
}

/// One event of a buildable state that turns an entity on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StateEvent {
    pub(crate) entity: u64,
    pub(crate) turns_on: bool,
    /// The entities below it turn too.
    pub(crate) recursive: bool,
}

fn state_events(events: &Element) -> Vec<StateEvent> {
    events
        .children
        .iter()
        .filter_map(|event| {
            let kind = event.child(lowercase_crc32("m_type"))?.as_u32().ok()?;
            Some(StateEvent {
                entity: entity_ref(event.child(lowercase_crc32("m_entityRef"))?)?,
                turns_on: match kind {
                    TURNS_ON => true,
                    TURNS_OFF => false,
                    _ => return None,
                },
                recursive: event
                    .child(lowercase_crc32("m_applyRecursively"))
                    .is_some_and(|flag| flag.as_bool() == Ok(true)),
            })
        })
        .collect()
}

fn hex64(value: u64) -> String {
    format!("{value:016x}")
}

/// Whether `element` or one under it holds a text that starts with `text`.
fn holds_text(element: &Element, text: &str) -> bool {
    element.value.starts_with(text.as_bytes())
        || element.children.iter().any(|child| holds_text(child, text))
}

/// The component number of the first component of class `class`.
pub(crate) fn index_of(components: &[ReplicatedComponent], class: [u8; 16]) -> Option<u64> {
    components
        .iter()
        .find(|component| component.class == class)
        .map(|component| u64::from(component.index))
}

/// The table and the row that a damage reference (`m_damageData` of `part`) names.
pub(crate) fn damage_of<'a>(part: &SlicePart<'a>) -> Option<(&'a str, &'a str)> {
    let data = part.field("m_damageData")?;
    Some((
        data.child(DAMAGE_TABLE_FIELD)?.as_string().ok()?,
        data.child(DAMAGE_ROW_FIELD)?.as_string().ok()?,
    ))
}

/// What a siege structure's blueprint says.
#[derive(Debug, Clone, Copy)]
struct Blueprint {
    health: f32,
    supply: u32,
}

/// Every siege slice, and what their rows name in the tables.
pub(crate) struct SiegeSlices {
    /// By pak path.
    pub(crate) slices: BTreeMap<String, Slice>,
    /// The asset of each slice of the catalog, by pak path.
    assets: HashMap<String, String>,
    /// The pak path of each asset.
    paths: HashMap<String, String>,
    /// The ranged attacks by (profile, attack).
    ranged: HashMap<(String, String), RangedShot>,
    /// The rows of [`STRUCTURE_DAMAGE_TABLE`], in lower case.
    damage_rows: HashMap<String, u16>,
    /// By lower-case blueprint id.
    blueprints: HashMap<String, Blueprint>,
}

impl SiegeSlices {
    pub(crate) fn read(index: &PakIndex, tables: &Tables) -> Result<Self, ToolError> {
        let assets: HashMap<String, String> = index
            .slice_assets(nw_formats::asset_catalog::SLICES_FOLDER)?
            .into_iter()
            .map(|(path, (guid, _))| (path, hex::encode(guid)))
            .collect();
        let wanted: Vec<String> = assets
            .keys()
            .filter(|path| {
                let name = file_of(path);
                let siege = path.starts_with(SIEGE_FOLDER)
                    && !name.starts_with(FORT_PREFIX)
                    && !(name.starts_with(WAR_CAMP_PREFIX)
                        && StructureRole::of_slice(path).is_none());
                let outpost = path.starts_with(OUTPOST_FOLDER)
                    && (OUTPOST_TURRETS.contains(&name) || OUTPOST_DROPPERS.contains(&name));
                siege
                    || path.starts_with(SIEGE_DATA_FOLDER)
                    || outpost
                    || ENCOUNTER_TURRETS.iter().any(|(turret, _)| turret == path)
            })
            .filter(|path| index.has(path))
            .cloned()
            .collect();
        let mut slices = BTreeMap::new();
        for (path, slice) in index.read_each(&wanted, Slice::read) {
            slices.insert(path, slice??);
        }
        let ranged = ranged_attacks(&entry_root(index, RANGED_ATTACK_DATABASE)?);
        Ok(Self {
            slices,
            paths: assets
                .iter()
                .map(|(path, asset)| (asset.clone(), path.clone()))
                .collect(),
            assets,
            ranged,
            damage_rows: tables
                .damage_data
                .iter()
                .filter(|table| table.unique_id == STRUCTURE_DAMAGE_TABLE)
                .flat_map(|table| &table.rows)
                .zip(0_u16..)
                .map(|(row, index)| (row.damage_id.to_lowercase(), index))
                .collect(),
            blueprints: tables
                .blueprint_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let supply = row
                        .structure_cost_ingredient1
                        .as_deref()
                        .is_some_and(|item| item == SIEGE_SUPPLY)
                        .then_some(row.structure_cost_qty1)??;
                    Some((
                        row.blueprint_id.to_lowercase(),
                        Blueprint {
                            health: row.hp.unwrap_or_default() as f32,
                            supply: u32::try_from(supply).ok()?,
                        },
                    ))
                })
                .collect(),
        })
    }

    pub(crate) fn slice(&self, path: &str) -> Result<&Slice, ToolError> {
        self.slices
            .get(path)
            .ok_or_else(|| ToolError::MissingEntry(path.to_owned()))
    }

    pub(crate) fn asset(&self, path: &str) -> Result<String, ToolError> {
        self.assets
            .get(path)
            .cloned()
            .ok_or_else(|| ToolError::MissingEntry(path.to_owned()))
    }

    /// The pak path of the slice `named`: the catalog's path of its id, else the one it names.
    pub(crate) fn path_of(&self, named: &AssetRef) -> String {
        self.paths
            .get(&hex::encode(named.guid))
            .unwrap_or(&named.path)
            .clone()
    }

    /// The slice that the spawner entity `entity` of `holder` spawns, and its place in the level
    /// where `holder` stands at `place`.
    fn spawned(
        &self,
        holder: &Slice,
        place: &Transform,
        entity: u64,
    ) -> Result<(String, Transform), ToolError> {
        let named = holder
            .script
            .entity(entity)
            .and_then(|entity| entity.spawner.as_ref()?.slice.as_ref())
            .ok_or_else(|| holder.lacks("spawner of a spawn"))?;
        Ok((
            self.path_of(named),
            place.then(&holder.script.placement_of(entity)),
        ))
    }

    /// The spawns that the list `list` of `holder`, at `place`, names: each row with its spawner's
    /// slice and place, and its spawn number (`m_fortSpawnId`).
    fn spawns<'a>(
        &self,
        holder: &'a Slice,
        place: &Transform,
        list: &'static str,
    ) -> Result<Vec<Spawn<'a>>, ToolError> {
        let parts = holder.parts();
        let numbers: HashMap<u64, u32> = parts
            .iter()
            .filter_map(|part| Some((part.entity_id, part.number("m_fortSpawnId")?)))
            .collect();
        let rows = holder
            .part_with(list, list)?
            .field(list)
            .ok_or_else(|| holder.lacks(list))?;
        rows.children
            .iter()
            .map(|row| {
                let entity = row
                    .child(lowercase_crc32("m_prefabSpawner"))
                    .and_then(entity_ref)
                    .ok_or_else(|| holder.lacks("spawner of a spawn"))?;
                let (path, at) = self.spawned(holder, place, entity)?;
                Ok(Spawn {
                    row,
                    path,
                    at,
                    number: numbers.get(&entity).copied().unwrap_or(NO_SPAWN_NUMBER),
                    lanes: holder.lanes(entity),
                })
            })
            .collect()
    }

    /// The row of the fort at `capital`, without its territory and its war camp.
    fn fort(
        &self,
        index: &PakIndex,
        ground: &WorldFile,
        capital: &ScriptCapital,
    ) -> Result<FortRow, ToolError> {
        let holder = Slice::entry(index, &capital.script)?;
        let mut row = FortRow {
            siege: self.siege(&holder)?,
            arrivals: arrivals(&holder, &capital.place, SIDE_DEFENDER),
            ..FortRow::default()
        };
        for spawn in self.spawns(&holder, &capital.place, "m_fortSpawns")? {
            if POINT_SLICES.contains(&file_of(&spawn.path)) {
                row.points.push(self.point(&spawn, ground)?);
            } else if StructureRole::of_slice(&spawn.path).is_some() {
                row.structures.push(self.fort_structure(&holder, &spawn)?);
            }
        }
        row.points.sort_by_key(|point| point.number);
        let [x, y, _] = position_of(&capital.place);
        row.frame = frame_of(x, y);
        Ok(row)
    }

    /// Adds the war camp at `capital` to the fort `fort` of its frame.
    fn war_camp(
        &self,
        index: &PakIndex,
        capital: &ScriptCapital,
        fort: &mut FortRow,
    ) -> Result<(), ToolError> {
        let holder = Slice::entry(index, &capital.script)?;
        fort.arrivals
            .extend(arrivals(&holder, &capital.place, SIDE_ATTACKER));
        for spawn in self.spawns(&holder, &capital.place, "m_warCampSpawns")? {
            if StructureRole::of_slice(&spawn.path).is_some() {
                fort.structures.push(StructureRow {
                    side: Some(SIDE_ATTACKER),
                    levels: spawn.levels(&holder, "m_warCampTierSliceOverrides")?,
                    ..self.structure(&spawn.path, &spawn.at)?
                });
            }
        }
        Ok(())
    }

    /// The siege data entity that the fort `holder` names.
    fn siege(&self, holder: &Slice) -> Result<SiegeRow, ToolError> {
        const FIELD: &str = "m_siegeWarfareDataSliceAsset";
        let named = asset(holder.part_with(FIELD, FIELD)?.field(FIELD))
            .map_err(|source| ToolError::StationSlice {
                path: holder.path.clone(),
                source,
            })?
            .ok_or_else(|| holder.lacks(FIELD))?;
        let asset = hex::encode(named.guid);
        let path = self
            .paths
            .get(&asset)
            .ok_or_else(|| ToolError::MissingEntry(named.path))?;
        let slice = self.slice(path)?;
        let state = replicated_components(&slice.root)
            .iter()
            .find(|component| component.class != POSITION)
            .map(|component| u64::from(component.index))
            .ok_or_else(|| slice.lacks("siege data component"))?;
        Ok(SiegeRow {
            asset,
            gde_ref: None,
            card_component: CARD_COMPONENT,
            state_component: state,
        })
    }

    /// The capture point of `spawn`. A point that needs others taken first
    /// (`m_siegeCapturePointsRequiredToUnlock`) starts locked, the others open.
    fn point(&self, spawn: &Spawn, ground: &WorldFile) -> Result<PointRow, ToolError> {
        const UNLOCKED_BY: &str = "m_siegeCapturePointsRequiredToUnlock";
        let slice = self.slice(&spawn.path)?;
        let components = replicated_components(&slice.root);
        let index_of = |class, part| {
            components
                .iter()
                .find(|component| component.class == class)
                .map(|component| component.index)
                .ok_or_else(|| slice.lacks(part))
        };
        let state = components
            .iter()
            .find(|component| component.field(UNLOCKED_BY).is_some())
            .ok_or_else(|| slice.lacks("capture point component"))?;
        let locked = state
            .field(UNLOCKED_BY)
            .is_some_and(|points| !points.children.is_empty());
        let position = index_of(POSITION, "position component")?;
        let mut at = spawn.at;
        if slice
            .parts()
            .iter()
            .any(|part| part.class == SNAP_TO_TERRAIN)
        {
            let [x, y, _] = position_of(&at);
            at.translation[HEIGHT] = ground
                .height_at(x, y)
                .ok_or_else(|| slice.lacks("ground under it"))?
                .into();
        }
        Ok(PointRow {
            number: spawn.number,
            asset: self.asset(&spawn.path)?,
            gde_ref: None,
            facet: slice.facet(state)?,
            place: position_of(&at),
            kind: if locked {
                CAPTURE_POINT_LOCKED
            } else {
                CAPTURE_POINT_OPEN
            },
            position: place_member(position, &at)
                .ok_or_else(|| slice.lacks("place in the level"))?,
            card_component: CARD_COMPONENT,
            position_component: u64::from(position),
            ownership_component: u64::from(index_of(OWNERSHIP, "ownership component")?),
            point_component: u64::from(state.index),
        })
    }

    /// The structure of `spawn` of the fort `holder`, with when it stands and as which slice.
    fn fort_structure(&self, holder: &Slice, spawn: &Spawn) -> Result<StructureRow, ToolError> {
        let number = |name: &str| {
            spawn
                .row
                .child(lowercase_crc32(name))
                .and_then(|field| field.as_u32().ok())
        };
        let byte = |value: u32, part| u8::try_from(value).map_err(|_| holder.lacks(part));
        Ok(StructureRow {
            side: Some(SIDE_DEFENDER),
            major: (spawn.number != NO_SPAWN_NUMBER).then_some(spawn.number),
            upgrade: number("m_settlementProgressionCategory")
                .filter(|category| *category != NO_UPGRADE)
                .map(|category| byte(category, "upgrade category"))
                .transpose()?,
            required_level: byte(
                number("m_settlementProgressionRequiredLevel").unwrap_or_default(),
                "upgrade level",
            )?,
            levels: spawn.levels(holder, "m_settlementProgressionLevelSliceOverrides")?,
            condition: number("m_activeCondition").ok_or_else(|| holder.lacks("condition"))?,
            lanes: spawn.lanes,
            ..self.structure(&spawn.path, &spawn.at)?
        })
    }

    /// The structure that the slice at `path` makes at `at`: whole, at rest.
    pub(crate) fn structure(&self, path: &str, at: &Transform) -> Result<StructureRow, ToolError> {
        self.structure_of(self.slice(path)?, &self.asset(path)?, at)
    }

    fn structure_of(
        &self,
        slice: &Slice,
        asset: &str,
        at: &Transform,
    ) -> Result<StructureRow, ToolError> {
        let components = replicated_components(&slice.root);
        let blueprint = components
            .iter()
            .find_map(|component| component.text("m_structureName"))
            .and_then(|name| self.blueprints.get(&name.to_lowercase()));
        let off = slice.turned_off();
        let yaw = yaw_of(at);
        let mut members = Vec::new();
        for component in &components {
            if component.class == POSITION {
                members.push(
                    place_member(component.index, at)
                        .ok_or_else(|| slice.lacks("place in the level"))?,
                );
                continue;
            }
            let state = match component.class {
                OWNERSHIP => None,
                VITALS => vitals(
                    component,
                    blueprint.map(|row| row.health),
                    Some(INVULNERABLE),
                ),
                BUILDABLE_CONTROLLER => Some(MemberState::BuildableController(built(
                    blueprint
                        .map(|row| (SIEGE_SUPPLY.to_owned(), row.supply))
                        .as_slice(),
                ))),
                INTERACT if slice.hangs_on(component.entity_id, &off) => {
                    Some(MemberState::Interact(InteractState {
                        enabled: Some(false),
                        has_interactors: None,
                    }))
                }
                TURRET => Some(MemberState::Turret(resting_turret(yaw))),
                ITEM_GENERATOR => Some(MemberState::Recorded {
                    class: ITEM_GENERATION_TYPE_INDEX,
                    body: ItemGenerationState {
                        active: Some(false),
                        generation_time_ns: Some(0),
                    }
                    .encode(),
                }),
                _ => rest_state(component),
            };
            if let Some(state) = state {
                members.push(hex::encode(member(component, state).encode()?));
            }
        }
        let interact = components
            .iter()
            .filter(|component| component.class == INTERACT)
            .find(|component| !slice.hangs_on(component.entity_id, &off))
            .map(|component| u64::from(component.index));
        let is_gate = matches!(
            StructureRole::of_slice(&slice.path),
            Some((StructureRole::FortGate | StructureRole::WarCampGate, _))
        );
        Ok(StructureRow {
            asset: asset.to_owned(),
            place: position_of(at),
            yaw,
            card_component: CARD_COMPONENT,
            turret_component: index_of(&components, TURRET),
            interact_component: interact.filter(|_| !is_gate),
            spawner_component: index_of(&components, PROJECTILE_SPAWNER),
            ownership_component: index_of(&components, OWNERSHIP),
            generator_component: index_of(&components, ITEM_GENERATOR),
            container_component: index_of(&components, CONTAINER),
            members,
            ..StructureRow::default()
        })
    }

    /// The shot of the projectile spawner `spawner`, with its slice's name and ownership
    /// component; `None` for a spawner that names no slice of a shot.
    fn shot(&self, spawner: &SlicePart) -> Option<(ProjectileRow, &Slice)> {
        let ammo = spawner.text("m_ammoId")?.to_lowercase();
        let (path, slice) = self.slices.iter().find(|(path, _)| file_of(path) == ammo)?;
        let attack = (
            spawner.text("m_rangedAttackProfile")?.to_owned(),
            spawner.text("m_rangedAttackName")?.to_owned(),
        );
        let (_, row) = damage_of(spawner)?;
        Some((
            ProjectileRow {
                asset: self.assets.get(path)?.clone(),
                component: index_of(
                    &replicated_components(&slice.root),
                    PROJECTILE_COMPONENT_TYPE,
                )?,
                ranged_attack: self.ranged.get(&attack)?.index,
                damage_table_crc: lowercase_crc32(STRUCTURE_DAMAGE_TABLE),
                row_index: *self.damage_rows.get(&row.to_lowercase())?,
            },
            slice,
        ))
    }

    /// The area that the slice at `path` opens: its own, else its shot's ([`AREA_SUFFIX`]).
    fn area(&self, path: &str, shot: Option<&Slice>) -> Option<AreaRow> {
        let area_of = |path: &str| {
            let base = path.strip_suffix(DYNAMIC_SLICE)?;
            let base = base.strip_suffix(SHOT_SUFFIX).unwrap_or(base);
            let path = format!("{base}{AREA_SUFFIX}{DYNAMIC_SLICE}");
            Some(area_row(
                self.slices.get(&path)?,
                self.assets.get(&path)?.clone(),
            ))
        };
        area_of(path).or_else(|| area_of(&shot?.path))
    }

    /// What a use of the dropper or horn `slice` does, into `row`.
    fn use_parts(&self, slice: &Slice, row: &mut StructureKindRow) -> Result<(), ToolError> {
        row.trigger = slice
            .parts()
            .iter()
            .find(|part| part.field("m_triggerName").is_some())
            .map(|part| slice.facet(part))
            .transpose()?;
        row.use_timers = Some(slice.timers(Some(BLOW_ENTITY)));
        let components = replicated_components(&slice.root);
        let spawner = components
            .iter()
            .find(|component| component.class == PROJECTILE_SPAWNER);
        let shot = spawner.and_then(|spawner| Some((spawner, self.shot(spawner)?)));
        row.area = self.area(&slice.path, shot.as_ref().map(|(_, (_, slice))| *slice));
        if let Some((spawner, (projectile, shot_slice))) = shot {
            row.drop = Some(DropRow {
                projectile,
                ownership_component: index_of(&replicated_components(&shot_slice.root), OWNERSHIP),
                gravity_mps2: spawner
                    .float("m_projectileGravity")
                    .ok_or_else(|| slice.lacks("gravity of a shot"))?,
                spawner_facet: slice.facet(spawner)?,
                pour: slice
                    .timers(Some(POUR_ENTITY))
                    .pop()
                    .ok_or_else(|| slice.lacks("pour timer"))?,
            });
        }
        row.use_interact = components
            .iter()
            .find(|component| {
                component.class == INTERACT && holds_text(component.element, DROP_OPTION)
            })
            .map(|component| u64::from(component.index));
        row.weapon = slice.weapon()?;
        Ok(())
    }

    fn structure_kinds(&self) -> Result<Vec<StructureKindRow>, ToolError> {
        self.slices
            .values()
            .filter_map(|slice| Some((slice, StructureRole::of_slice(&slice.path)?)))
            .filter(|(slice, _)| {
                let name = file_of(&slice.path);
                !name.ends_with(AREA_SUFFIX) && !name.ends_with(SHOT_SUFFIX)
            })
            .map(|(slice, (role, _))| {
                let war = slice.path.starts_with(SIEGE_FOLDER);
                let template = war
                    && (role != StructureRole::Platform
                        || file_of(&slice.path).ends_with(BUILT_PLATFORM_SUFFIX));
                let mut row = StructureKindRow {
                    asset: self.asset(&slice.path)?,
                    slice: slice.path.clone(),
                    template: template
                        .then(|| self.structure(&slice.path, &Transform::default()))
                        .transpose()?,
                    ..StructureKindRow::default()
                };
                match role {
                    StructureRole::FortGate | StructureRole::WarCampGate => {
                        row.gate = Some(gate_row(slice));
                    }
                    StructureRole::FireBarrelDropper | StructureRole::HornOfResilience => {
                        self.use_parts(slice, &mut row)?;
                    }
                    _ => {}
                }
                Ok(row)
            })
            .collect()
    }

    fn turret_kinds(&self) -> Result<Vec<KindRow>, ToolError> {
        self.slices
            .values()
            .filter(|slice| {
                slice.parts().iter().any(|part| part.class == TURRET)
                    && slice
                        .parts()
                        .iter()
                        .any(|part| part.class == PROJECTILE_SPAWNER)
            })
            .map(|slice| self.turret_kind(slice))
            .collect()
    }

    fn turret_kind(&self, slice: &Slice) -> Result<KindRow, ToolError> {
        let parts = slice.parts();
        let part_of = |class, name| {
            parts
                .iter()
                .find(|part| part.class == class)
                .ok_or_else(|| slice.lacks(name))
        };
        let turret = part_of(TURRET, "turret component")?;
        let spawner = part_of(PROJECTILE_SPAWNER, "projectile spawner")?;
        let float = |part: &SlicePart, name: &'static str| {
            part.float(name).ok_or_else(|| slice.lacks(name))
        };
        let attack = (
            spawner
                .text("m_rangedAttackProfile")
                .unwrap_or_default()
                .to_owned(),
            spawner
                .text("m_rangedAttackName")
                .unwrap_or_default()
                .to_owned(),
        );
        let ranged = self
            .ranged
            .get(&attack)
            .ok_or_else(|| slice.lacks("ranged attack"))?;
        let (damage_table, damage_row) =
            damage_of(spawner).ok_or_else(|| slice.lacks("damage row"))?;
        let short = |value: u32, name| u16::try_from(value).map_err(|_| slice.lacks(name));
        // the cannon of outpost rush has no option that adds ammo
        let ammo_refill = parts
            .iter()
            .find_map(|part| part.number("m_ammoAmount"))
            .map(|amount| short(amount, "ammo of a refill"))
            .transpose()?;
        let hold_to_fire = turret.flag("m_holdToFireRepeatedly");
        let shot = self.shot(spawner);
        Ok(KindRow {
            asset: self.asset(&slice.path)?,
            slice: slice.path.clone(),
            hold_to_fire,
            repeat_fire_delay_s: float(turret, "m_repeatFireDelay")?,
            fire_speed_mps: float(turret, "m_fireSpeed")?,
            yaw_max_deg: float(turret, "m_yawAngleMax")?,
            pitch_min_deg: float(turret, "m_pitchAngleMin")?,
            pitch_max_deg: float(turret, "m_pitchAngleMax")?,
            heat_capacity: float(turret, "m_heatMeterCapacity")?,
            heat_gain_per_s: float(turret, "m_heatMeterGainRate")?,
            heat_loss_per_s: float(turret, "m_heatMeterLossRate")?,
            heat_loss_delay_s: float(turret, "m_heatLossDelay")?,
            fire_cooldown_s: float(spawner, "m_fireCooldown")?,
            gravity_mps2: float(spawner, "m_projectileGravity")?,
            uses_ammo: spawner.flag("m_usesAmmo"),
            max_ammo: short(spawner.number("m_maxAmmo").unwrap_or_default(), "most ammo")?,
            ammo_refill,
            repair_health: parts
                .iter()
                .find_map(|part| part.float("m_amount"))
                .ok_or_else(|| slice.lacks("health of a repair"))?,
            damage_table: damage_table.to_owned(),
            damage_row: damage_row.to_owned(),
            range_m: ranged.range_m,
            radius_m: ranged.radius_m,
            turret_facet: slice.facet(turret)?,
            spawner_facet: slice.facet(spawner)?,
            area: self.area(&slice.path, None),
            projectile: shot
                .map(|(projectile, _)| projectile)
                .filter(|_| !hold_to_fire),
            ammo_effect: ENCOUNTER_TURRETS
                .iter()
                .find(|(turret, _)| *turret == slice.path)
                .map(|(_, effect)| (*effect).to_owned()),
            weapon: slice.weapon()?,
        })
    }

    /// The fire dropper that stands in the level at `capital`: its entity is the capital's, and
    /// its card names no place, the client has it.
    fn level_dropper(
        &self,
        index: &PakIndex,
        capital: &ScriptCapital,
    ) -> Result<LevelDropperRow, ToolError> {
        let slice = Slice::entry(index, &capital.script)?;
        // a level's own slices are not in the asset catalog
        let asset = capital_asset(&capital.asset)
            .map(|(guid, _)| hex::encode(guid))
            .ok_or_else(|| slice.lacks("asset id"))?;
        let id = capital_id(&capital.guid).ok_or_else(|| slice.lacks("capital id"))?;
        let mut kind = StructureKindRow {
            asset: asset.clone(),
            slice: capital.script.clone(),
            ..StructureKindRow::default()
        };
        self.use_parts(&slice, &mut kind)?;
        let place = replicated_components(&slice.root)
            .iter()
            .find(|component| component.class == POSITION)
            .and_then(|component| place_member(component.index, &capital.place));
        let mut structure = self.structure_of(&slice, &asset, &capital.place)?;
        structure
            .members
            .retain(|member| Some(member) != place.as_ref());
        structure.gde_ref = Some(hex::encode(level_ref(id)));
        Ok(LevelDropperRow {
            capital: capital.guid.clone(),
            structure,
            kind,
        })
    }
}

/// One spawn of a fort or a war camp.
struct Spawn<'a> {
    row: &'a Element,
    /// The pak path of its spawner's slice.
    path: String,
    /// Its place in the level.
    at: Transform,
    /// Its `m_fortSpawnId`.
    number: u32,
    /// The lanes of its spawner.
    lanes: u8,
}

impl Spawn<'_> {
    /// The slice asset at each level in the list `field` of its row in `holder`.
    fn levels(&self, holder: &Slice, field: &str) -> Result<Vec<String>, ToolError> {
        self.row
            .child(lowercase_crc32(field))
            .into_iter()
            .flat_map(|levels| &levels.children)
            .map(|level| {
                asset(Some(level))
                    .map_err(|source| ToolError::StationSlice {
                        path: holder.path.clone(),
                        source,
                    })?
                    .map(|named| hex::encode(named.guid))
                    .ok_or_else(|| holder.lacks("slice of a level"))
            })
            .collect()
    }
}

/// The `GdeRef` of the entity of the capital `id`: the id and no place.
fn level_ref(id: u64) -> [u8; 16] {
    u128::from(id).to_le_bytes()
}

/// The facing of `at`, radians.
#[allow(clippy::cast_possible_truncation, reason = "an angle")]
pub(crate) fn yaw_of(at: &Transform) -> f32 {
    at.yaw_degrees().to_radians() as f32
}

/// The arrivals of the players of `side` in `holder` at `place` (module doc).
fn arrivals(holder: &Slice, place: &Transform, side: u8) -> Vec<ArrivalRow> {
    holder
        .parts()
        .iter()
        .filter(|part| part.number("m_respawnType") == Some(WAR_RESPAWN))
        .flat_map(|part| {
            let children: Vec<u64> = part
                .field("m_childSpawnPoints")
                .filter(|_| part.flag("m_usingChildSpawnPointsForRespawns"))
                .into_iter()
                .flat_map(|points| &points.children)
                .filter_map(entity_ref)
                .collect();
            if children.is_empty() {
                vec![part.entity_id]
            } else {
                children
            }
        })
        .map(|entity| ArrivalRow {
            side,
            position: position_of(&place.then(&holder.script.placement_of(entity))),
        })
        .collect()
}

/// The first vitals of a structure: whole, with the health `health` of its blueprint; `None` for
/// one with no health (a war camp gate).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the low bits of a health, as the state has them"
)]
pub(crate) fn vitals(
    component: &ReplicatedComponent,
    health: Option<f32>,
    invulnerability: Option<u8>,
) -> Option<MemberState> {
    let health = health.filter(|health| *health > 0.0)?;
    let row = component.text("m_rowReference")?;
    Some(MemberState::Vitals(VitalsState {
        slot_0: Some(VitalsSlot0 {
            health_amount: Some(health),
            stamina_amount: Some(0.0),
            vitals_data: Some(VitalsData::alive_since(0)),
            health_change_flags: Some(0),
            health_max: Some(health),
            health_tick_rate: Some(0),
            stamina_max: Some(STRUCTURE_STAMINA_MAX),
            stamina_tick_rate: Some(0),
            vitals_id: Some(lowercase_crc32(row)),
            invulnerability,
            max_health: Some(health as u32 as u16),
            ..VitalsSlot0::default()
        }),
        slot_1: None,
    }))
}

/// The buildable state of a whole structure: its `cost` (item, quantity) is given, in the order
/// of the item CRCs (Observed).
pub(crate) fn built(cost: &[(String, u32)]) -> BuildableControllerState {
    let mut given: Vec<_> = cost
        .iter()
        .map(|(item, quantity)| (lowercase_crc32(item), item, *quantity))
        .collect();
    given.sort_unstable();
    let given = given
        .into_iter()
        .map(|(crc, item, quantity)| committed_resource(item, crc, quantity))
        .collect();
    BuildableControllerState {
        current_state: Some(BUILT),
        check_foundation_events: Some(false),
        committed_resources: Some(KeyedList::full(FIRST_LIST_VERSION, given)),
        ..BuildableControllerState::default()
    }
}

/// The state of a turret that faces `yaw` and that nobody uses.
pub(crate) fn resting_turret(yaw: f32) -> TurretState {
    let mut interactor = [0; GDE_REF_LEN];
    interactor[GDE_REF_LEN - NO_INTERACTOR_SLOT.len()..].copy_from_slice(&NO_INTERACTOR_SLOT);
    TurretState {
        yaw: Some(0),
        pitch: Some(0),
        heat: Some(0),
        orientation: Some(PackedTurn::of_yaw(yaw)),
        interactor: Some(interactor),
        overheated: Some(false),
        blocked: Some(false),
    }
}

/// What the gate `slice` does.
fn gate_row(slice: &Slice) -> GateRow {
    GateRow {
        physical_radius_m: slice
            .parts()
            .iter()
            .find_map(|part| part.float("m_slicePhysicalGridRadius")),
        repair_delay: slice.timers(Some(REPAIR_ENTITY)).into_iter().next(),
        door_interact: replicated_components(&slice.root)
            .iter()
            .find(|component| {
                component.class == INTERACT && holds_text(component.element, DOOR_OPTION)
            })
            .map(|component| u64::from(component.index)),
    }
}

/// What the area slice `slice` does. An explosion hits once in its `m_radius`; a damage volume
/// hits every `m_damageRate` in the sphere on its entity; an area cast gives the slice's status
/// effects in its `m_radius`.
fn area_row(slice: &Slice, asset: String) -> AreaRow {
    let parts = slice.parts();
    let of_class = |class| parts.iter().find(|part| part.class == class);
    let (once, radius_m, damage) = if let Some(explosion) = of_class(EXPLOSION) {
        (
            true,
            explosion.float("m_radius"),
            area_damage(slice, explosion),
        )
    } else if let Some(volume) = of_class(DAMAGE_VOLUME) {
        let sphere = parts
            .iter()
            .find(|part| part.class == SPHERE_SHAPE && part.entity_id == volume.entity_id);
        (
            false,
            sphere.and_then(|sphere| sphere.float("radius")),
            area_damage(slice, volume),
        )
    } else {
        let cast = parts
            .iter()
            .filter(|part| part.class == AREA_CAST)
            .find_map(|part| part.float("m_radius"));
        (true, cast, None)
    };
    let components = replicated_components(&slice.root);
    let effect = lowercase_crc32("m_effectId");
    AreaRow {
        asset,
        ownership_component: index_of(&components, OWNERSHIP),
        position_component: index_of(&components, POSITION),
        timers: slice.timers(None),
        radius_m,
        once,
        damage,
        effects: nw_world::travel_slices::descendants(&slice.root)
            .into_iter()
            .filter(|element| element.name_crc == Some(effect))
            .filter_map(|element| element.as_string().ok())
            .filter(|effect| !effect.is_empty())
            .map(str::to_owned)
            .collect(),
    }
}

fn area_damage(slice: &Slice, part: &SlicePart) -> Option<DamageRow> {
    let (table, row) = damage_of(part).filter(|(_, row)| !row.is_empty())?;
    Some(DamageRow {
        table: table.to_owned(),
        row: row.to_owned(),
        base_damage: part.number("m_baseDamage")?,
        rate_s: part.float("m_damageRate")?,
        until_s: slice.time_on(part.entity_id)?.1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_is_the_square_of_the_ground_that_holds_the_place() {
        assert_eq!(frame_of(1030.0, 500.0), [1024.0, 0.0, FRAME_M, FRAME_M]);
        assert_eq!(frame_of(1024.0, 512.0), [1024.0, 512.0, FRAME_M, FRAME_M]);
    }

    #[test]
    fn a_level_entity_is_its_capital_with_no_place() {
        let id = level_ref(0x0102_0304_0506_0708);
        assert_eq!(id[..8], [8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(id[8..], [0; 8]);
    }

    #[test]
    fn a_whole_structure_has_the_cost_of_its_blueprint() {
        let state = built(&[(SIEGE_SUPPLY.to_owned(), 7)]);
        let Some(KeyedList::Full(list)) = state.committed_resources else {
            panic!("a full list");
        };
        assert_eq!(list.elements.len(), 1);
        assert_eq!(list.elements[0].1.quantity, 7);
        assert_eq!(state.current_state, Some(BUILT));
    }
}
