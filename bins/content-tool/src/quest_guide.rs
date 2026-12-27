// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool quest-guide`: the quest guide ([`nw_content::quest_guide`]) of the open world
//! from the content bundle and the open world's world and quest volume files, for the light
//! client bot. The ids of the plants come from the game install: a retail server sends a plant's
//! id with no place, and the client finds the place in its own level data
//! ([`crate::world::plant_ids`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::ContentBundle;
use nw_content::Tables;
use nw_content::dungeon_gates::{DungeonGates, Gate};
use nw_content::gate_openers::{Opener, openers_of};
use nw_content::gathering::CyclicGatherables;
use nw_content::instances::InstanceCatalog;
use nw_content::interact_tags::variant_tags;
use nw_content::layout::{ContentLayout, OPEN_WORLD_LEVEL, QUEST_GUIDE, TUTORIAL_LEVEL, WORLD};
use nw_content::music_charts::MusicCharts;
use nw_content::quest_guide::{
    self, CoursePath, GatherPoint, LevelObject, LevelRecords, LevelSpawn, ModeSpawn, PlacedSlice,
    STORAGE_TAG,
};
use nw_content::town_stations::{TownStationSlot, TownStations};
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{
    AreaShape, GateOpener, GateWork, GuideArea, GuideEvent, GuideGate, GuideGates, GuideGatherable,
    GuideObject, GuideService, GuideStation, QuestGuide, ServiceKind, TaskKind,
};
use nw_messages::client_input::TOWN_BOARD_NAME;
use nw_messages::{BundleMember, MemberState};
use nw_world::WorldFile;
use nw_world::area_levels::areas_near;
use nw_world::capitals::capital_id;
use nw_world::collision::Geometry;
use nw_world::dungeon_scripts::{DungeonScripts, TargetMob, TargetSlice};
use nw_world::gather_points::level_gather_points;
use nw_world::interact_tags::{TagOwner, interact_tags_of};
use nw_world::level_script::SliceScript;
use nw_world::metadata::{OUTPOST_LANDMARK_TYPE, SETTLEMENT_LANDMARK_TYPE, SHRINE_LANDMARK_TYPE};
use nw_world::quest_volumes::LevelQuestVolumes;
use nw_world::quick_courses::QuickCoursePaths;
use nw_world::records::VitalsSpawn;
use nw_world::sign_boards::TOWN_BOARD_SLICE;
use nw_world::tutorial_level::{EntityCard, TutorialEntity, TutorialLevel};

use crate::collision::{PakIndex, ReportedArea, level_quest_volumes, slice_areas};
use crate::dungeon_scripts::{
    DungeonScriptsBuildError, PakSlices, PlacedScript, SliceSource, placed_scripts, position_of,
    read_script,
};
use crate::error::ToolError;
use crate::quest_volumes::QuestVolumesBuildError;
use crate::source::GameSource;
use crate::tutorial_entities::TutorialEntitiesError;
use crate::world::plant_ids;

/// The starts of the node types of a quick course on foot.
const FOOT_COURSE_NODES: [&str; 2] = ["Foot_Race_", "Food_Race_"];
/// The number of a map event without a difficulty.
const NO_DIFFICULTY: u32 = 0;
/// The part of the slice name of a town's storage shed.
const STORAGE_SLICE: &str = "settlement_storage_geo_master";
/// The name that the use of a storage carries (retail `12a_msq_03_vaulttutorial` 56.562 s).
const STORAGE_NAME: &str = "@ui_global_storage";

/// The parts of the slice path of what opens, bars or works a way (lower case). Inferred: the 64
/// such slice kinds of the retail captures all have one, and the chests, the ore and the
/// creatures of the gates file have none.
const GATE_PARTS: [&str; 12] = [
    "interactobject",
    "gate",
    "door",
    "wall",
    "fog",
    "bridge",
    "blocker",
    "seal",
    "portalstone",
    "switch",
    "pressureplate",
    "rubble",
];

/// What `quest-guide` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestGuideReport {
    /// The file.
    pub path: PathBuf,
    /// The objectives in it.
    pub objectives: usize,
    /// Their leaf tasks.
    pub tasks: usize,
    /// The tasks with at least one place.
    pub placed_tasks: usize,
    /// The tasks that use objects, want items or count an event, and have no source and no
    /// place: the data does not say how to do them.
    pub unsourced: Vec<String>,
    /// The NPCs.
    pub npcs: usize,
    /// The gatherables and their objects.
    pub gatherables: (usize, usize),
    /// The loot containers near the places of the tasks that take from them.
    pub containers: usize,
    /// The large chests of the elite areas.
    pub elite_chests: usize,
    /// The trigger areas whose entry the client tells the server.
    pub areas: usize,
    /// The kinds of map events.
    pub events: usize,
    /// The items, and those without a source.
    pub items: (usize, usize),
    /// The recipes.
    pub recipes: usize,
    /// The crafting stations.
    pub stations: usize,
    /// The gates, and those of them that have no known opener and that no player works.
    pub gates: (usize, usize),
    /// The game modes, and those with a door in the level.
    pub modes: (usize, usize),
    /// The guide kind of the leaf tasks of each `Type`, with the number of tasks.
    pub kinds_by_type: BTreeMap<String, BTreeMap<&'static str, usize>>,
}

/// The landmark types a player travels to from the map.
const TRAVEL_LANDMARK_TYPES: [u8; 3] = [
    SETTLEMENT_LANDMARK_TYPE,
    OUTPOST_LANDMARK_TYPE,
    SHRINE_LANDMARK_TYPE,
];

/// Writes the quest guide of each of `levels` of `layout`, from its merged bundle, the level's
/// world and quest volume files, the settlement stations (the open world), and the plants and the
/// level scripts of the install (`source`, and `paks`). The open world's guide also knows the mobs of the game modes' levels that
/// the content has.
///
/// # Errors
///
/// Returns [`ToolError`] when the bundle, a level file or the install cannot be read or a guide
/// cannot be written.
pub fn write_quest_guides(
    layout: &ContentLayout,
    source: &GameSource,
    paks: &PakIndex,
    levels: &[String],
) -> Result<Vec<QuestGuideReport>, ToolError> {
    let bundle = ContentBundle::load(layout)?;
    // The modes without a placed script are in the report of `dungeon-gates`.
    let scripts = placed_scripts(paks, &bundle.tables, &mut Vec::new())?;
    let mut slices = PakSlices::new(paks);
    let known = DungeonGates::load(layout).map_err(DungeonScriptsBuildError::from)?;
    let types: HashMap<String, &str> = bundle
        .tables
        .objective_tasks
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| (row.task_id.to_lowercase(), row.r#type.as_str()))
        .collect();
    let charts = MusicCharts::load(layout)?;
    let dungeon_scripts = DungeonScripts::load(layout).map_err(DungeonScriptsBuildError::from)?;
    let courses: HashMap<String, CoursePath> = QuickCoursePaths::load(layout)?
        .by_course
        .into_iter()
        .map(|(course, path)| {
            let on_foot = path.nodes.iter().any(|node| {
                FOOT_COURSE_NODES
                    .iter()
                    .any(|kind| node.node_type.starts_with(kind))
            });
            let nodes = path.nodes.iter().map(|node| node.position).collect();
            (course, CoursePath { nodes, on_foot })
        })
        .collect();
    let slice_areas: BTreeMap<String, Vec<GuideArea>> = slice_areas(paks)?
        .iter()
        .map(|((guid, _), areas)| {
            (
                hex::encode(guid),
                areas.iter().filter_map(guide_area).collect(),
            )
        })
        .collect();
    let mut reports = Vec::with_capacity(levels.len());
    for level in levels {
        let world = WorldFile::load(layout, level)?;
        let volumes =
            LevelQuestVolumes::load(layout, level).map_err(QuestVolumesBuildError::from)?;
        let is_open_world = level == OPEN_WORLD_LEVEL;
        let towns = if is_open_world {
            Some(TownStations::load(layout)?)
        } else {
            None
        };
        let mut records = LevelRecords {
            charts: charts.clone(),
            courses: courses.clone(),
            areas: level_quest_volumes(paks, level)?
                .areas
                .iter()
                .filter_map(guide_area)
                .collect(),
            slice_areas: slice_areas.clone(),
            mode_spawns: if is_open_world {
                let mut spawns = mode_spawns(layout, &bundle.tables)?;
                add_script_mode_spawns(&dungeon_scripts, &mut spawns);
                spawns
            } else {
                Vec::new()
            },
            ..level_records(
                (level, &world),
                &volumes,
                towns.as_ref(),
                &bundle.tables,
                &plant_ids(source, level)?,
            )
        };
        if level == TUTORIAL_LEVEL {
            let sent = TutorialLevel::load(layout).map_err(TutorialEntitiesError::from)?;
            name_sent_objects(&sent, &mut records.objects);
        }
        add_events(&dungeon_scripts, level, &mut records);
        records.script_spawns = script_spawns(&dungeon_scripts, level, &world.vitals);
        for script in scripts.iter().filter(|script| script.folder == *level) {
            add_script_objects(&mut slices, script, &known, &mut records)?;
        }
        let guide = quest_guide::from_tables(&bundle.tables, &records);
        let path = layout.level_file(QUEST_GUIDE, level);
        quest_guide::write(&guide, &path)?;
        reports.push(report(path, &guide, &types));
    }
    Ok(reports)
}

/// The guide's record of the trigger area `area`; `None` for a shape that no engine shape
/// component has.
fn guide_area(area: &ReportedArea) -> Option<GuideArea> {
    let [east, north, up] = &area.place;
    // An engine shape takes one scale for all its sides.
    let scale = east[0].hypot(north[0]).hypot(up[0]);
    let shape = match &area.shape {
        Geometry::Sphere { radius } => AreaShape::Sphere {
            radius: radius * scale,
        },
        Geometry::Box { half_extents } => AreaShape::Box {
            half_extents: half_extents.map(|half| half * scale),
        },
        Geometry::Cylinder { to, radius, .. } => AreaShape::Cylinder {
            radius: radius * scale,
            half_height: to[2] * scale,
        },
        Geometry::Capsule { to, radius, .. } => AreaShape::Capsule {
            radius: radius * scale,
            half_axis: to[2] * scale,
        },
        Geometry::Mesh { .. } | Geometry::Convex { .. } => return None,
    };
    Some(GuideArea {
        id: area.entity,
        child: area.child,
        component: area.component,
        place: [east[3], north[3], up[3]],
        yaw: north[0].atan2(east[0]),
        shape,
        asleep: area.asleep,
        switches: area.switches.clone(),
        once: area.once,
    })
}

/// Adds the map events of the fights in `level` and the objects that these fights spawn and a
/// player gathers to `records`.
fn add_events(scripts: &DungeonScripts, level: &str, records: &mut LevelRecords) {
    let encounters = scripts
        .game_modes
        .values()
        .filter(|script| script.level == level)
        .flat_map(|script| &script.encounters);
    let mut events: BTreeMap<u16, GuideEvent> = BTreeMap::new();
    for encounter in encounters {
        let slices = || encounter.targets.iter().flat_map(|target| &target.slices);
        records.event_objects.extend(
            slices().filter_map(|slice| Some((hex::encode(slice.guid), slice.gatherable.clone()?))),
        );
        let Some(kind) = encounter.map_type else {
            continue;
        };
        let event = events.entry(kind).or_insert_with(|| GuideEvent {
            kind,
            ..GuideEvent::default()
        });
        let plain = slices().filter_map(|slice| Some((NO_DIFFICULTY, slice.mob.as_ref()?)));
        let graded = slices().flat_map(|slice| {
            slice
                .difficulty_mobs
                .iter()
                .map(|(difficulty, mob)| (*difficulty, mob))
        });
        for (difficulty, mob) in plain.chain(graded) {
            let level = event.levels.entry(difficulty).or_default();
            *level = (*level).max(mob.level);
        }
        for reward in encounter
            .rewards
            .iter()
            .flat_map(|rewards| rewards.events.iter().chain([&rewards.global_event]))
            .filter(|reward| !reward.is_empty())
        {
            if !event.rewards.contains(reward) {
                event.rewards.push(reward.clone());
            }
        }
    }
    records.events = events.into_values().collect();
}

/// Adds the objects that the level script of `placed` spawns to `records`: each one that a player
/// uses, with its gatherable, its variant and its interact tags, and the script's gates of
/// `known`.
fn add_script_objects(
    slices: &mut PakSlices<'_>,
    placed: &PlacedScript,
    known: &DungeonGates,
    records: &mut LevelRecords,
) -> Result<(), DungeonScriptsBuildError> {
    let mut missing = Vec::new();
    let Some(script) = read_script(slices, &placed.script, &mut missing)? else {
        return Ok(());
    };
    let mut gatherables: HashMap<u64, String> = HashMap::new();
    for entity in &script.entities {
        let Some(slice) = entity
            .spawner
            .as_ref()
            .and_then(|spawner| spawner.slice.as_ref())
        else {
            continue;
        };
        let Some(spawned) = read_script(slices, &slice.path, &mut missing)? else {
            continue;
        };
        if spawned.manager().is_some() || spawned.interact_component().is_none() {
            continue;
        }
        let place = position_of(&placed.placement.then(&script.placement_of(entity.id)));
        if let Some(gatherable) = spawned.gatherable() {
            gatherables.insert(entity.id, gatherable.to_owned());
            records.gather_points.push(GatherPoint {
                gatherable: lowercase_crc32(gatherable),
                place,
                plant: None,
            });
        }
        let tags = slices
            .root(&slice.path)?
            .map(|root| interact_tags_of(&root))
            .unwrap_or_default();
        let variant = spawned.selected_variant().map(|(_, variant)| variant);
        if variant.is_some() || !tags.is_empty() {
            records.objects.push(LevelObject {
                id: None,
                place,
                variant: variant.map(str::to_owned),
                tags,
            });
        }
    }
    records.gates.push(GuideGates {
        modes: placed.modes.clone(),
        gates: script_gates(placed, &script, known, &gatherables),
    });
    Ok(())
}

/// The gates of the level script `script` of `placed` that have a gatherable state; `gatherables`
/// are those a player gathers, by the entity that spawns each.
fn script_gates(
    placed: &PlacedScript,
    script: &SliceScript,
    known: &DungeonGates,
    gatherables: &HashMap<u64, String>,
) -> Vec<GuideGate> {
    let place_of = |name: &str| {
        let entity = script.entities.iter().find(|entity| entity.name == name)?;
        Some(position_of(
            &placed.placement.then(&script.placement_of(entity.id)),
        ))
    };
    known
        .levels
        .iter()
        .filter(|level| level.script_slice == placed.script && level.level == placed.folder)
        .flat_map(|level| &level.gates)
        .filter(|gate| is_gate(gate))
        .map(|gate| GuideGate {
            name: gate.name.clone(),
            place: gate.position,
            work: work_of(gate, gatherables.get(&gate.entity)),
            opened_by: openers(&placed.script, &gate.name, place_of),
        })
        .collect()
}

/// Whether a player steps on `gate` to work it.
fn is_plate(gate: &Gate) -> bool {
    gate.parts.iter().any(|part| part.plate_radius_m.is_some())
}

/// How a player works `gate`, whose card shows `gatherable`: a plate has one too, but nobody
/// gathers it by hand.
fn work_of(gate: &Gate, gatherable: Option<&String>) -> GateWork {
    match gatherable {
        _ if is_plate(gate) => GateWork::Step,
        Some(gatherable) => GateWork::Gather(gatherable.clone()),
        None => GateWork::None,
    }
}

/// Whether `gate` has a gatherable state and opens, bars or works a way: the gates file also
/// holds the chests, the gathering nodes and the creatures that a level script names.
fn is_gate(gate: &Gate) -> bool {
    let path = gate.slice.to_lowercase();
    is_plate(gate)
        || (!gate.parts.is_empty()
            && gate.variation.is_none()
            && gate.creature.is_none()
            && GATE_PARTS.iter().any(|part| path.contains(part)))
}

/// What opened the gate `name` of the level script `script` on retail; `place_of` gives the place
/// of an encounter by its name.
fn openers(
    script: &str,
    name: &str,
    place_of: impl Fn(&str) -> Option<[f32; 3]>,
) -> Vec<GateOpener> {
    openers_of(script, name)
        .iter()
        .filter_map(|opener| match opener {
            Opener::Gate(gate) => Some(GateOpener::Gate((*gate).to_owned())),
            Opener::Fight(encounter) => place_of(encounter).map(GateOpener::Fight),
        })
        .collect()
}

/// The mob types that the levels of the game modes of `tables` spawn, each once per mode; a level
/// without a world file in `layout` gives none.
fn mode_spawns(layout: &ContentLayout, tables: &Tables) -> Result<Vec<ModeSpawn>, ToolError> {
    let catalog = InstanceCatalog::from_tables(tables);
    let mut modes_of: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for mode in catalog.modes() {
        for map in mode.maps() {
            modes_of.entry(&map.folder).or_default().insert(&mode.id);
        }
    }
    modes_of.remove(OPEN_WORLD_LEVEL);
    let mut spawns = Vec::new();
    for (level, modes) in modes_of {
        if !layout.level_file(WORLD, level).is_file() {
            continue;
        }
        let world = WorldFile::load(layout, level)?;
        let kinds: BTreeSet<(u32, u32)> = world
            .vitals
            .iter()
            .map(|spawn| (spawn.vitals_id, spawn.category_id))
            .collect();
        for mode in modes {
            spawns.extend(kinds.iter().map(|(vitals, category)| ModeSpawn {
                mode: mode.to_owned(),
                vitals: *vitals,
                category: *category,
            }));
        }
    }
    Ok(spawns)
}

/// The place of settlement station slot `slot`: the position of its place state.
fn slot_place(slot: &TownStationSlot) -> Option<[f32; 3]> {
    match BundleMember::read_from(&slot.place).ok()?.0.state {
        MemberState::Position(place) => {
            let place = place.position?;
            Some([place.x, place.y, place.z()])
        }
        _ => None,
    }
}

/// The crafting stations of `world`, and those of the settlements, one for each slot with the
/// station types of all its tiers.
fn guide_stations(world: &WorldFile, towns: Option<&TownStations>) -> Vec<GuideStation> {
    let level = world.stations.iter().map(|station| GuideStation {
        kinds: vec![station.components.station_type.clone()],
        names: vec![station.components.name.clone()],
        object: GuideObject {
            place: station.position,
            id: Some(station.id),
            tags: Vec::new(),
        },
    });
    let settlements = towns.into_iter().flat_map(|towns| {
        towns.slots().iter().filter_map(move |slot| {
            let slices = || towns.slices_of(slot.upgrade).filter(|slice| !slice.alt);
            Some(GuideStation {
                kinds: slices().map(|slice| slice.station_type.clone()).collect(),
                names: slices().map(|slice| slice.name.clone()).collect(),
                object: GuideObject {
                    place: slot_place(slot)?,
                    ..GuideObject::default()
                },
            })
        })
    });
    level.chain(settlements).collect()
}

/// The storage sheds and the town project boards of `world`. A shed stands on its own, and its use
/// names the settlement whose slice carries the storage's tag (Observed: retail
/// `12a_msq_03_vaulttutorial` 56.562 s, the capital of Monarch's Bluffs).
fn guide_services(world: &WorldFile) -> Vec<GuideService> {
    let sheds = world
        .capitals
        .iter()
        .map(|capital| (capital.slice_name.as_str(), capital.position))
        .chain(
            world
                .spawned
                .iter()
                .map(|slice| (slice.slice.as_str(), slice.position)),
        )
        .filter(|(slice, _)| slice.to_lowercase().contains(STORAGE_SLICE));
    let settlements: Vec<(u64, [f32; 3])> = world
        .interact_tags
        .iter()
        .filter(|tagged| tagged.tags.iter().any(|tag| tag == STORAGE_TAG))
        .filter_map(|tagged| match &tagged.owner {
            TagOwner::Capital(guid) => world
                .capitals
                .iter()
                .find(|capital| capital.id == *guid)
                .and_then(|capital| Some((capital_id(&capital.id)?, capital.position))),
            TagOwner::Spawned(_) => None,
        })
        .collect();
    let storages = sheds.filter_map(|(_, place)| {
        let away = |at: &[f32; 3]| (at[0] - place[0]).hypot(at[1] - place[1]);
        let (id, _) = settlements
            .iter()
            .min_by(|left, right| away(&left.1).total_cmp(&away(&right.1)))?;
        Some(GuideService {
            kind: ServiceKind::Storage,
            name: STORAGE_NAME.to_owned(),
            object: GuideObject {
                place,
                id: Some(*id),
                tags: vec![STORAGE_TAG.to_owned()],
            },
            faction: None,
        })
    });
    let boards = world
        .spawned
        .iter()
        .filter(|slice| slice.slice == TOWN_BOARD_SLICE)
        .map(|slice| GuideService {
            kind: ServiceKind::TownBoard,
            name: String::from_utf8_lossy(TOWN_BOARD_NAME).into_owned(),
            object: GuideObject {
                place: slice.position,
                id: Some(slice.id),
                tags: Vec::new(),
            },
            faction: None,
        });
    storages.chain(boards).collect()
}

/// The capitals of `world` and the slices they spawn, with the tags of their slices and of their
/// variants in `tables`.
fn level_objects(world: &WorldFile, tables: &Tables) -> Vec<LevelObject> {
    let variants = variant_tags(tables);
    let mut capital_tags: HashMap<&str, &[String]> = HashMap::new();
    let mut spawned_tags: HashMap<u64, &[String]> = HashMap::new();
    for tagged in &world.interact_tags {
        match &tagged.owner {
            TagOwner::Capital(guid) => {
                capital_tags.insert(guid, &tagged.tags);
            }
            TagOwner::Spawned(id) => {
                spawned_tags.insert(*id, &tagged.tags);
            }
        }
    }
    let object = |id: u64, place: [f32; 3], variant: Option<&str>, own: Option<&&[String]>| {
        let mut tags = own.map_or_else(Vec::new, |tags| tags.to_vec());
        let variant_tag = variant.and_then(|variant| variants.get(&variant.to_lowercase()));
        if let Some(variant) = variant_tag
            && !tags.contains(&variant.tag)
        {
            tags.push(variant.tag.clone());
        }
        LevelObject {
            id: Some(id),
            place,
            variant: variant.map(str::to_owned),
            tags,
        }
    };
    let capitals = world.capitals.iter().filter_map(|capital| {
        Some(object(
            capital_id(&capital.id)?,
            capital.position,
            capital.variant_name.as_deref(),
            capital_tags.get(capital.id.as_str()),
        ))
    });
    let spawned = world.spawned.iter().map(|slice| {
        object(
            slice.id,
            slice.position,
            Some(&slice.variant),
            spawned_tags.get(&slice.id),
        )
    });
    capitals.chain(spawned).collect()
}

/// Gives each of `objects` whose level entity the client never gets the id of the one it gets at
/// the same place: a capital may only hold the slice a player uses (the tutorial's chest: retail
/// used the held `master_lootcontainer`, `efa5a09f`).
fn name_sent_objects(level: &TutorialLevel, objects: &mut [LevelObject]) {
    let sent = |entity: &&TutorialEntity| entity.sent;
    let id_of = |entity: &TutorialEntity| match entity.card {
        EntityCard::Level(id) => Some(id),
        EntityCard::Asset { .. } => None,
    };
    for object in objects {
        let holder = level
            .entities
            .iter()
            .find(|entity| object.id.is_some() && id_of(entity) == object.id && !entity.sent);
        if let Some(holder) = holder
            && let Some(held) = level
                .entities
                .iter()
                .filter(sent)
                .filter(|entity| entity.position == holder.position)
                .find_map(id_of)
        {
            object.id = Some(held);
        }
    }
}

/// The records of the level `level` with the world file `world`, its quest volume file `volumes`
/// and its settlement stations `towns`, with the ids `plants` of its plants, without the game modes'
/// spawns.
fn level_records(
    (level, world): (&str, &WorldFile),
    volumes: &LevelQuestVolumes,
    towns: Option<&TownStations>,
    tables: &Tables,
    plants: &HashMap<[u32; 2], Option<u64>>,
) -> LevelRecords {
    let territories = world
        .npcs
        .iter()
        .map(|npc| (npc.position, npc.territory_ids.clone()))
        .chain(
            world
                .vitals
                .iter()
                .map(|spawn| (spawn.position, spawn.territory_ids.clone())),
        )
        .chain(
            world
                .gatherables
                .iter()
                .map(|point| (point.position, point.territory_ids.clone())),
        )
        .chain(
            world
                .landmarks
                .iter()
                .map(|landmark| (landmark.position, landmark.territory_ids.clone())),
        );
    LevelRecords {
        level: level.to_owned(),
        npcs: world
            .npcs
            .iter()
            .map(|npc| (npc.npc_id, npc.position))
            .collect(),
        variant_capitals: world
            .capitals
            .iter()
            .filter_map(|capital| Some((capital.variant_name.clone()?, capital.position)))
            .collect(),
        territory_records: territories.collect(),
        volumes: volumes
            .volumes
            .iter()
            .map(|volume| (volume.tag.clone(), volume.centre()))
            .collect(),
        spawns: world
            .vitals
            .iter()
            .map(|spawn| LevelSpawn {
                vitals: spawn.vitals_id,
                category: spawn.category_id,
                place: spawn.position,
                territories: spawn.territory_ids.clone(),
            })
            .collect(),
        slices: world
            .spawned
            .iter()
            .map(|slice| PlacedSlice {
                id: slice.id,
                place: slice.position,
                variant: slice.variant.clone(),
            })
            .collect(),
        respawn_points: world
            .respawn_points
            .iter()
            .map(|point| (point.entity, point.position))
            .collect(),
        objects: level_objects(world, tables),
        gates: Vec::new(),
        areas: Vec::new(),
        slice_areas: BTreeMap::new(),
        events: Vec::new(),
        event_objects: BTreeMap::new(),
        courses: HashMap::new(),
        gather_points: level_gather_points(world, &CyclicGatherables::from_tables(tables))
            .into_iter()
            .map(|point| {
                let [x, y, _] = point.position;
                GatherPoint {
                    gatherable: point.gatherable_id,
                    place: point.position,
                    plant: plants.get(&[x, y].map(f32::to_bits)).copied().flatten(),
                }
            })
            .collect(),
        lore: world
            .lore
            .iter()
            .map(|point| (point.lore_id, point.position))
            .collect(),
        stations: guide_stations(world, towns),
        services: guide_services(world),
        landmarks: world
            .landmarks
            .iter()
            .filter(|landmark| TRAVEL_LANDMARK_TYPES.contains(&landmark.landmark_type))
            .map(|landmark| {
                (
                    landmark.landmark_type,
                    landmark.position,
                    landmark.territory_ids.clone(),
                )
            })
            .collect(),
        capital_slices: world
            .capitals
            .iter()
            .filter_map(|capital| {
                let object = GuideObject {
                    place: capital.position,
                    id: Some(capital_id(&capital.id)?),
                    tags: Vec::new(),
                };
                Some((capital.slice_name.clone(), object))
            })
            .collect(),
        mode_spawns: Vec::new(),
        plots: world
            .plots
            .iter()
            .map(|plot| {
                let object = GuideObject {
                    place: plot.position,
                    id: Some(plot.id),
                    tags: Vec::new(),
                };
                (plot.house_type.clone(), object)
            })
            .collect(),
        charts: MusicCharts::default(),
        script_spawns: Vec::new(),
    }
}

/// every mob that one spawn of `slice` can make, at any difficulty
fn slice_mobs(slice: &TargetSlice) -> impl Iterator<Item = &TargetMob> {
    slice.mobs().chain(slice.difficulty_mobs.values())
}

/// the mobs that the stages of the scripts of `level` spawn, each with its game mode and place:
/// the spawn's locations, or the encounter's place when it names none. a mob's territories are
/// those of the level's spawns `vitals` near it ([`areas_near`])
fn script_spawns(
    scripts: &DungeonScripts,
    level: &str,
    vitals: &[VitalsSpawn],
) -> Vec<(String, LevelSpawn)> {
    let mut seen = HashSet::new();
    let mut territories: HashMap<[u32; 3], Vec<u16>> = HashMap::new();
    let mut spawns = Vec::new();
    for (mode, script) in &scripts.game_modes {
        if script.level != level {
            continue;
        }
        for encounter in &script.encounters {
            for spawn in encounter.stages.iter().flat_map(|stage| &stage.spawns) {
                let Some(target) = encounter.targets.get(spawn.target) else {
                    continue;
                };
                let places = if spawn.locations.is_empty() {
                    std::slice::from_ref(&encounter.position)
                } else {
                    &spawn.locations
                };
                for mob in target.slices.iter().flat_map(slice_mobs) {
                    let kind = (
                        lowercase_crc32(&mob.vitals_id),
                        lowercase_crc32(&mob.category_id),
                    );
                    for place in places {
                        let cell = place.map(f32::to_bits);
                        if !seen.insert((mode, kind, cell)) {
                            continue;
                        }
                        let near = territories
                            .entry(cell)
                            .or_insert_with(|| areas_near(vitals, place).to_vec());
                        spawns.push((
                            mode.clone(),
                            LevelSpawn {
                                vitals: kind.0,
                                category: kind.1,
                                place: *place,
                                territories: near.clone(),
                            },
                        ));
                    }
                }
            }
        }
    }
    spawns
}

/// adds to `spawns` the mob types that only the scripts of the game modes' own levels bring
fn add_script_mode_spawns(scripts: &DungeonScripts, spawns: &mut Vec<ModeSpawn>) {
    let mut known: HashSet<ModeSpawn> = spawns.iter().cloned().collect();
    for (mode, script) in &scripts.game_modes {
        if script.level == OPEN_WORLD_LEVEL {
            continue;
        }
        let slices = script
            .encounters
            .iter()
            .flat_map(|encounter| &encounter.targets)
            .flat_map(|target| &target.slices);
        for mob in slices.flat_map(slice_mobs) {
            let spawn = ModeSpawn {
                mode: mode.clone(),
                vitals: lowercase_crc32(&mob.vitals_id),
                category: lowercase_crc32(&mob.category_id),
            };
            if known.insert(spawn.clone()) {
                spawns.push(spawn);
            }
        }
    }
}
/// How many objects the gatherables `of` have together.
fn count_objects(of: &[GuideGatherable]) -> usize {
    of.iter().map(|gatherable| gatherable.objects.len()).sum()
}

/// The report of `guide` written to `path`; `types` gives the `Type` of each task by lowercase
/// id.
fn report(path: PathBuf, guide: &QuestGuide, types: &HashMap<String, &str>) -> QuestGuideReport {
    let tasks = || {
        guide
            .objectives
            .iter()
            .flat_map(|objective| &objective.tasks)
    };
    let gates = || guide.gates.iter().flat_map(|script| &script.gates);
    let mut kinds_by_type: BTreeMap<String, BTreeMap<&'static str, usize>> = BTreeMap::new();
    for task in tasks() {
        let kind = types
            .get(&task.id.to_lowercase())
            .copied()
            .unwrap_or_default();
        *kinds_by_type
            .entry(kind.to_owned())
            .or_default()
            .entry(kind_name(&task.kind))
            .or_default() += 1;
    }
    QuestGuideReport {
        path,
        objectives: guide.objectives.len(),
        tasks: tasks().count(),
        placed_tasks: tasks().filter(|task| !task.places.is_empty()).count(),
        unsourced: tasks()
            .filter(|task| {
                matches!(
                    task.kind,
                    TaskKind::Interact { .. }
                        | TaskKind::Event { .. }
                        | TaskKind::Cyclic { .. }
                        | TaskKind::Have { .. }
                ) && task.sources.is_empty()
                    && task.places.is_empty()
                    && !matches!(&task.kind, TaskKind::Have { item: Some(item) }
                        if !guide.item_sources(item).is_empty())
            })
            .map(|task| task.id.clone())
            .collect(),
        npcs: guide.npcs.len(),
        gatherables: (guide.gatherables.len(), count_objects(&guide.gatherables)),
        containers: count_objects(&guide.containers),
        elite_chests: count_objects(&guide.elite_chests),
        areas: guide.areas.len(),
        events: guide.events.len(),
        items: (
            guide.items.len(),
            guide
                .items
                .iter()
                .filter(|item| item.sources.is_empty())
                .count(),
        ),
        recipes: guide.recipes.len(),
        stations: guide.stations.len(),
        gates: (
            gates().count(),
            gates()
                .filter(|gate| gate.opened_by.is_empty() && gate.work == GateWork::None)
                .count(),
        ),
        modes: (
            guide.modes.len(),
            guide
                .modes
                .iter()
                .filter(|mode| mode.door.is_some())
                .count(),
        ),
        kinds_by_type,
    }
}

/// The name of the guide kind `kind`.
fn kind_name(kind: &TaskKind) -> &'static str {
    match kind {
        TaskKind::Kill { .. } => "kill",
        TaskKind::Talk { .. } => "talk",
        TaskKind::Go => "go",
        TaskKind::Leave => "leave",
        TaskKind::Patrol { .. } => "patrol",
        TaskKind::Event { .. } => "event",
        TaskKind::Equip { .. } => "equip",
        TaskKind::Craft { .. } => "craft",
        TaskKind::Salvage { .. } => "salvage",
        TaskKind::UseItem { .. } => "use_item",
        TaskKind::Play => "play",
        TaskKind::Screen { .. } => "screen",
        TaskKind::Cutscene { .. } => "cutscene",
        TaskKind::CinematicStart { .. } => "cinematic_start",
        TaskKind::CinematicEnd { .. } => "cinematic_end",
        TaskKind::Level { .. } => "level",
        TaskKind::Achievement { .. } => "achievement",
        TaskKind::Cyclic { .. } => "cyclic",
        TaskKind::Fish { .. } => "fish",
        TaskKind::Song { .. } => "song",
        TaskKind::Emote { .. } => "emote",
        TaskKind::Faction { .. } => "faction",
        TaskKind::Course { .. } => "course",
        TaskKind::ControlPoint => "control_point",
        TaskKind::HouseScore => "house_score",
        TaskKind::Objective { .. } => "objective",
        TaskKind::Server { .. } => "server",
        TaskKind::Interact { .. } => "interact",
        TaskKind::Have { .. } => "have",
        TaskKind::Other { .. } => "other",
    }
}

#[cfg(test)]
mod tests {
    use nw_content::dungeon_gates::{GatePart, GateVariation};
    use nw_formats::quest_guide::{AreaSwitch, GuideObjective, GuideTask};
    use nw_messages::HEALTHY_GATHERABLE;
    use nw_world::dungeon_scripts::{Encounter, LevelScript, Spawn, Stage, Target};

    use super::*;

    fn task(id: &str, kind: TaskKind, places: Vec<[f32; 2]>) -> GuideTask {
        GuideTask {
            id: id.to_owned(),
            kind,
            count: 1,
            places,
            sources: Vec::new(),
            mode: None,
            choices: Vec::new(),
        }
    }

    /// A gate of the slice `slice` with one gatherable part, a plate of `plate_radius_m`.
    fn gate(slice: &str, plate_radius_m: Option<f32>) -> Gate {
        Gate {
            slice: format!("slices/dungeon/{slice}.dynamicslice"),
            parts: vec![GatePart {
                name: String::new(),
                position: [0.0; 3],
                component: 0,
                gatherable: None,
                first: HEALTHY_GATHERABLE,
                plays: Vec::new(),
                stops: Vec::new(),
                use_plays: Vec::new(),
                plate_radius_m,
            }],
            ..Gate::default()
        }
    }

    #[test]
    fn a_chest_and_an_ore_vein_are_no_gates() {
        const GATE: &str = "InteractObject_Gate_Ancient";
        assert!(is_gate(&gate(GATE, None)) && !is_plate(&gate(GATE, None)));
        let blocker = Gate {
            parts: Vec::new(),
            ..gate(GATE, None)
        };
        assert!(!is_gate(&blocker), "no gatherable state");
        assert!(!is_gate(&gate("treasure_chest_00", None)));
        let vein = Gate {
            variation: Some(GateVariation {
                component: 0,
                row: 0,
            }),
            ..gate(GATE, None)
        };
        assert!(!is_gate(&vein));
        let pillar = gate("sandwormarena_pillar", Some(1.0));
        assert!(is_gate(&pillar) && is_plate(&pillar));
    }

    #[test]
    fn a_chest_has_the_id_that_the_client_gets() {
        const PLACE: [f32; 3] = [663.7, 415.6, 26.6];
        const HOLDER: u64 = 0xea75_b1b0_2263_5293;
        const CHEST: u64 = 0x5870_3581_9fa0_a5ef;
        const PLATE: u64 = 7;
        let entity = |id, sent| TutorialEntity {
            slice: String::new(),
            card: EntityCard::Level(id),
            position: PLACE,
            stands: true,
            sent,
            aoi_radius_m: None,
            states: Vec::new(),
            cues: Vec::new(),
            encounter: None,
        };
        let level = TutorialLevel {
            entities: vec![entity(HOLDER, false), entity(CHEST, true)],
            creatures: Vec::new(),
        };
        let object = |id| LevelObject {
            id: Some(id),
            place: PLACE,
            variant: None,
            tags: Vec::new(),
        };
        let mut objects = [object(HOLDER), object(PLATE)];
        name_sent_objects(&level, &mut objects);
        assert_eq!(objects.map(|object| object.id), [Some(CHEST), Some(PLATE)]);
    }

    #[test]
    fn a_plate_with_a_gatherable_is_stepped_on() {
        let shown = "PressurePlate_Ancient".to_owned();
        let plate = gate("interactobject_pressure_plate", Some(1.0));
        assert_eq!(work_of(&plate, Some(&shown)), GateWork::Step);
        let lever = gate("interactobject_switch", None);
        assert_eq!(
            work_of(&lever, Some(&shown)),
            GateWork::Gather(shown.clone())
        );
        assert_eq!(work_of(&lever, None), GateWork::None);
    }

    /// Amrine's glyph door opens by its plate and by the fight in front of it.
    #[test]
    fn a_gate_names_its_lever_and_the_place_of_its_fight() {
        const AMRINE: &str = "slices/dungeon/levelscripts/amrinedungeon.dynamicslice";
        const FIGHT: [f32; 3] = [1.0, 2.0, 3.0];
        let place_of = |name: &str| (name == "EncounterVestibule").then_some(FIGHT);
        assert_eq!(
            openers(AMRINE, "VestibuleGlyphDoor", place_of),
            [
                GateOpener::Gate("PressureGlyphVestibule".to_owned()),
                GateOpener::Fight(FIGHT)
            ]
        );
        assert!(openers(AMRINE, "OtherDoor", place_of).is_empty());
    }

    /// the Reekwater dungeon's script: the torso boss comes at a location of his stage, its map
    /// icon names none and stands at the encounter's place
    #[test]
    fn a_script_s_mob_stands_at_its_location_else_at_the_encounter() {
        const LEVEL: &str = "nw_dungeon_reekwater_00";
        const MODE: &str = "DungeonReekwater00";
        const ENCOUNTER: [f32; 3] = [923.981, 805.593_75, 175.0];
        const LOCATION: [f32; 3] = [923.501_5, 806.881_8, 175.201_64];
        let target = |vitals: &str| Target {
            slices: vec![TargetSlice {
                mob: Some(TargetMob {
                    vitals_id: vitals.to_owned(),
                    ..TargetMob::default()
                }),
                ..TargetSlice::default()
            }],
            ..Target::default()
        };
        let spawn = |target: usize, locations: Vec<[f32; 3]>| Spawn {
            target,
            locations,
            ..Spawn::default()
        };
        let encounter = Encounter {
            position: ENCOUNTER,
            targets: vec![target("Torso_Boss"), target("Torso_Boss_Arcane_Orb")],
            stages: vec![Stage {
                spawns: vec![spawn(0, vec![LOCATION]), spawn(1, Vec::new())],
                ..Stage::default()
            }],
            ..Encounter::default()
        };
        let script = LevelScript {
            level: LEVEL.to_owned(),
            encounters: vec![encounter],
            ..LevelScript::default()
        };
        let scripts = DungeonScripts {
            game_modes: BTreeMap::from([(MODE.to_owned(), script)]),
        };
        let found: Vec<_> = script_spawns(&scripts, LEVEL, &[])
            .into_iter()
            .map(|(mode, spawn)| (mode, spawn.vitals, spawn.place))
            .collect();
        let expected = [
            ("Torso_Boss", LOCATION),
            ("Torso_Boss_Arcane_Orb", ENCOUNTER),
        ]
        .map(|(vitals, place)| (MODE.to_owned(), lowercase_crc32(vitals), place));
        assert_eq!(found, expected);
        assert!(script_spawns(&scripts, OPEN_WORLD_LEVEL, &[]).is_empty());
    }

    /// The tutorial's door: the sphere of 11 m of its `Trigger`, at the entity's turn and scale.
    #[test]
    fn a_reported_area_takes_the_turn_and_the_scale_of_its_entity() {
        const SCALE: f32 = 2.0;
        let mut area = ReportedArea {
            entity: 7,
            child: 8,
            component: 9,
            place: [
                [0.0, -SCALE, 0.0, 100.0],
                [SCALE, 0.0, 0.0, 200.0],
                [0.0, 0.0, SCALE, 30.0],
            ],
            shape: Geometry::Sphere { radius: 11.0 },
            asleep: true,
            switches: vec![AreaSwitch {
                needed: "FTUE_AncientRuins_Door".to_owned(),
                on: true,
                at_load: true,
                reversed: true,
            }],
            once: true,
        };
        let read = guide_area(&area).expect("a sphere");
        assert_eq!((read.id, read.child, read.component), (7, 8, 9));
        assert_eq!(read.place, [100.0, 200.0, 30.0]);
        assert_eq!(read.shape, AreaShape::Sphere { radius: 22.0 });
        assert!((read.yaw - std::f32::consts::FRAC_PI_2).abs() < f32::EPSILON);
        assert!(read.asleep && read.once);
        assert_eq!(read.switches, area.switches);
        area.shape = Geometry::Convex {
            points: Vec::new(),
            planes: Vec::new(),
        };
        assert_eq!(guide_area(&area), None);
    }

    #[test]
    fn the_report_counts_the_tasks_and_names_each_type_with_its_kinds() {
        let guide = QuestGuide {
            level: OPEN_WORLD_LEVEL.to_owned(),
            objectives: vec![GuideObjective {
                id: "01_Intro".to_owned(),
                kind: "Main".to_owned(),
                tasks: vec![
                    task("Talk_A", TaskKind::Go, vec![[1.0, 2.0]]),
                    task(
                        "Talk_B",
                        TaskKind::Other {
                            name: "TaskConversationTopic".to_owned(),
                        },
                        Vec::new(),
                    ),
                    task("Area", TaskKind::Go, Vec::new()),
                ],
                ..GuideObjective::default()
            }],
            ..QuestGuide::default()
        };
        let types = HashMap::from([
            ("talk_a".to_owned(), "TaskConversationTopic"),
            ("talk_b".to_owned(), "TaskConversationTopic"),
            ("area".to_owned(), "TaskTriggerArea"),
        ]);
        let report = report(PathBuf::from("quest-guide.json"), &guide, &types);
        assert_eq!(report.objectives, 1);
        assert_eq!(report.tasks, 3);
        assert_eq!(report.placed_tasks, 1);
        assert_eq!(report.npcs, 0);
        assert_eq!(
            report.kinds_by_type["TaskConversationTopic"],
            BTreeMap::from([("go", 1), ("other", 1)])
        );
        assert_eq!(
            report.kinds_by_type["TaskTriggerArea"],
            BTreeMap::from([("go", 1)])
        );
    }
}

#[cfg(all(test, feature = "local-data"))]
mod built_table_tests {
    use nw_content::kill_types::{KillTypes, categories_of};
    use nw_content::layout::repo_layout;

    use super::*;

    const KILL_TASK: &str = "TaskKillContribution";
    const NO_QUEST: &str = "no objective reaches its tasks";
    const NO_MISSION: &str = "no mission row hands out its objective";
    /// the enemies that nothing spawns, and why that is right
    const NEVER_SPAWNED: [(&str, &str); 11] = [
        ("Player", "a player, no spawn"),
        ("AncientGuardian_Spearman_Named_10WS04", NO_QUEST),
        ("Damned_LongSwordsman_Commander_Named_07SM06a", NO_QUEST),
        ("Destructible_Door_01_ELITE_05WC10", NO_QUEST),
        ("Destructible_Door_02_ELITE_05WC10", NO_QUEST),
        ("Destructible_Door_03_ELITE_05WC10", NO_QUEST),
        ("Undead_Officer_Named_10WS09", NO_QUEST),
        ("Withered_Swarmancer_Named_12MB05c", NO_QUEST),
        ("Plainsblot", NO_MISSION),
        ("Withered_Brute_Named_05", NO_MISSION),
        (
            "Ghost_Charred_16BS03b_Minion",
            "its tomb event is not in our tables, the chests of the quest drop the item too",
        ),
    ];

    /// the (vitals, spawner category) kinds by level folder and by game mode id, in lower case
    fn kinds_by_place(layout: &ContentLayout) -> BTreeMap<String, BTreeSet<(u32, u32)>> {
        let mut kinds: BTreeMap<String, BTreeSet<(u32, u32)>> = BTreeMap::new();
        for level in layout.levels_with(WORLD).expect("the levels") {
            let world = WorldFile::load(layout, &level).expect("the world file");
            let spawns = world.vitals.iter();
            kinds
                .entry(level.to_lowercase())
                .or_default()
                .extend(spawns.map(|spawn| (spawn.vitals_id, spawn.category_id)));
        }
        let scripts = DungeonScripts::load(layout).expect("the scripts");
        for (mode, script) in &scripts.game_modes {
            let encounters = script.encounters.iter();
            let slices = encounters
                .flat_map(|encounter| &encounter.targets)
                .flat_map(|target| &target.slices);
            let mobs = slices.flat_map(|slice| slice.mobs().chain(slice.difficulty_mobs.values()));
            kinds
                .entry(mode.to_lowercase())
                .or_default()
                .extend(mobs.map(|mob| {
                    (
                        lowercase_crc32(&mob.vitals_id),
                        lowercase_crc32(&mob.category_id),
                    )
                }));
        }
        kinds
    }

    /// whether one of the kinds of `places` counts as `enemy`
    fn counts<'a>(
        kill_types: &KillTypes,
        enemy: &str,
        places: impl Iterator<Item = &'a BTreeSet<(u32, u32)>>,
    ) -> bool {
        places
            .flatten()
            .any(|(vitals, category)| kill_types.spawn_counts(enemy, *vitals, *category))
    }

    /// a task of a game mode needs its enemy in that mode, each other task anywhere
    #[test]
    fn every_enemy_of_a_task_has_a_spawn_that_counts() {
        let layout = repo_layout();
        let tables = ContentBundle::load(&layout).expect("the bundle").tables;
        let kill_types = KillTypes::from_tables(&tables);
        let categories: BTreeSet<u32> = tables
            .vitals_category_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| lowercase_crc32(&row.vitals_category_id))
            .collect();
        // an item task also names chests and plants there
        let is_enemy = |name: &str| {
            let id = lowercase_crc32(name);
            kill_types.of(id).is_some() || categories.contains(&id)
        };
        let kinds = kinds_by_place(&layout);
        let catalog = InstanceCatalog::from_tables(&tables);
        let homes: HashMap<String, Vec<String>> = catalog
            .modes()
            .map(|mode| {
                let folders = mode.maps().map(|map| map.folder.to_lowercase());
                let id = mode.id.to_lowercase();
                (id.clone(), folders.chain([id]).collect())
            })
            .collect();
        let mut wanted: BTreeMap<(String, String), &str> = BTreeMap::new();
        for row in tables.objective_tasks.iter().flat_map(|table| &table.rows) {
            let killed = row
                .kill_enemy_type
                .iter()
                .filter(|_| row.r#type.eq_ignore_ascii_case(KILL_TASK));
            let mode = row.game_mode_id.as_deref().unwrap_or_default();
            for enemy in killed
                .chain(&row.item_drop_vc)
                .flat_map(|cell| categories_of(cell))
                .filter(|enemy| is_enemy(enemy))
            {
                wanted.insert((enemy.to_lowercase(), mode.to_lowercase()), &row.task_id);
            }
        }
        assert!(!wanted.is_empty(), "no task names an enemy");
        let never = |enemy: &str| {
            NEVER_SPAWNED
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(enemy))
        };
        let lost: Vec<_> = wanted
            .iter()
            .filter(|((enemy, _), _)| !never(enemy))
            .filter(|((enemy, mode), _)| match homes.get(mode) {
                Some(homes) => {
                    let places = homes.iter().filter_map(|home| kinds.get(home));
                    !counts(&kill_types, enemy, places)
                }
                None => !counts(&kill_types, enemy, kinds.values()),
            })
            .collect();
        assert!(lost.is_empty(), "no spawn counts for {lost:?}");
        for (enemy, reason) in NEVER_SPAWNED {
            assert!(
                !counts(&kill_types, enemy, kinds.values()),
                "{enemy} has a spawn now, it was on the list for: {reason}"
            );
        }
    }
}
