// SPDX-License-Identifier: AGPL-3.0-or-later
//! `serve`: reads the configuration, the world file and the level collision file, connects to the
//! databases and NATS, and runs the worlds of the process until Ctrl-C ([`crate::worlds`]).

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use metrics_exporter_prometheus::{BuildError, Matcher, PrometheusBuilder};
use nw_ai::AiData;
use nw_bus::{Bus, BusError};
use nw_common::config::ConfigError;
use nw_common::logging::{LoggingError, PlayLog, init_logging_with_play_log};
use nw_content::ContentBundle;
use nw_content::client_build::load_client_build;
use nw_content::combat::{CombatData, CombatDataError};
use nw_content::container::ContainerError;
use nw_content::creature_animations::{CreatureAnimations, CreatureAnimationsError};
use nw_content::datatable_overrides::{self, DatatableOverrideError};
use nw_content::gameplay_config::GameplayConfig;
use nw_content::layout::{ContentLayout, LayoutError};
use nw_content::level_scripts::LevelScripts;
use nw_content::mob_prefabs::{MobPrefabs, minion_vitals};
use nw_content::music_charts::MusicCharts;
use nw_content::player_abilities::PlayerAbilities;
use nw_content::player_attacks::PlayerAttacks;
use nw_content::player_slayer::PlayerSlayer;
use nw_content::store::store_table;
use nw_db::{DbError, GLOBAL_MIGRATOR, WORLD_MIGRATOR, check_schema};
use nw_formats::objectstream::lowercase_crc32;
use nw_sim_core::slayer_script::components::ComponentTables;
use nw_sim_core::walk_map::{MOB_BODY, WalkMapGround};
use nw_sim_core::way_search::pool_threads;
use nw_sim_core::{LevelGround, StandingGround, StandingSolids, StatedGround, level_bounds};
use nw_world::WorldFile;
use nw_world::alias_spawners::{AliasSpawners, SpawnLooks, other_row_spawns};
use nw_world::camps::CampSlices;
use nw_world::catacomb_tiles::{CatacombSolids, CatacombTiles};
use nw_world::claim_plots::ClaimPlots;
use nw_world::cocoons::{cocoon_spawns, cocoons_of};
use nw_world::collision::{LevelCollision, QueryFilter};
use nw_world::collision_index::{CollisionIndex, NavMarkIndex};
use nw_world::dungeon_scripts::{DungeonScripts, Encounter, TargetSlice};
use nw_world::interaction_animations::{ObjectAnimations, SliceAnimations, start_fragments};
use nw_world::quest_volumes::LevelQuestVolumes;
use nw_world::quick_courses::QuickCoursePaths;
use nw_world::random_encounters::{EncounterSpawns, RandomEncounters, master_place_spawns};
use nw_world::records::VitalsSpawn;
use nw_world::roads::RoadMap;
use nw_world::script::{DesignData, LevelDesign};
use nw_world::spawner_buckets::{self, SpawnBuckets};
use nw_world::territory_areas::LevelTerritoryAreas;
use nw_world::tutorial_level::TutorialLevel;
use nw_world::water::WaterMap;

use crate::asset_solids::{AssetSolids, SliceSolids};
use crate::combat::{CombatSettings, ScriptSpawn};
use crate::config::{SimConfig, SimConfigError, SimRole, load_sim_config};
use crate::gameplay::{GameplayError, load_key_stack, load_shop};
use crate::mob_ai::{LookAssets, MobAi, SliceVitals, SpawnAi, resolve_ai, resolve_spawn_ai};
use crate::mobs::{SpawnFilter, sim_spawns, spawns_of_level};
use crate::player_content::{LevelCocoon, MobLooks, PlayerContent};
use crate::player_scripts::{PlayerScripts, ScriptSource};
use crate::random_encounters::{day_seed, keep_picked_choices};
use crate::server::{
    Databases, LATENCY_BUCKETS_SECONDS, LoopSettings, METRIC_HANDOFF_TAKE_SECONDS,
    METRIC_SNAPSHOT_SECONDS, METRIC_TICK_PART_SECONDS, ServeError,
};
use crate::world::WorldSettings;
use crate::world_scope::MetricsPage;
use crate::worlds::{Shared, WorldGround, serve_worlds};
use nw_common::sim_metrics::{METRIC_HANDOFF_SECONDS, METRIC_TICK_SECONDS};
use tokio::sync::watch;

/// Failure while starting or running `sim`.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The configuration file is missing or not valid.
    #[error(transparent)]
    Config(#[from] SimConfigError),
    /// The client build file cannot be read.
    #[error("client build file: {0}")]
    ClientBuild(#[source] ConfigError),
    /// The content folder does not open (its manifest names another build).
    #[error(transparent)]
    Content(#[from] LayoutError),
    /// The world file cannot be read.
    #[error("world file: {0}")]
    WorldFile(#[from] ContainerError),
    /// The level collision file cannot be read (`content-tool collision` writes it).
    #[error("level collision file: {0}")]
    Collision(#[source] ContainerError),
    /// The gameplay values of the remote config sets cannot be loaded.
    #[error(transparent)]
    Gameplay(#[from] GameplayError),
    /// A datasheet override of the remote config sets cannot be applied.
    #[error(transparent)]
    DatatableOverride(#[from] DatatableOverrideError),
    /// The content bundle cannot be read.
    #[error("content bundle: {0}")]
    Bundle(#[source] ContainerError),
    /// A combat row of the config is not in the bundle.
    #[error(transparent)]
    Combat(#[from] CombatDataError),
    /// The database password variable is missing or empty.
    #[error("environment variable {0} is not set")]
    MissingSecret(String),
    /// Logging could not start.
    #[error(transparent)]
    Logging(#[from] LoggingError),
    /// The quest walk report cannot be written.
    #[error("report: {0}")]
    Report(#[source] std::io::Error),
    /// The quest walk's bus id is not valid.
    #[error("quest walk id: {0}")]
    WalkId(#[source] nw_bus::BusIdError),
    /// The loop benchmark cannot run.
    #[error("loop benchmark: {0}")]
    Bench(String),
    /// The world ids cannot be made.
    #[error("world ids: {0}")]
    WorldIds(#[source] getrandom::Error),
    /// The async runtime could not start.
    #[error("runtime failed")]
    Runtime(#[source] std::io::Error),
    /// The world database cannot be reached.
    #[error("database connection failed")]
    Database(#[source] sqlx::Error),
    /// The world database schema is not current.
    #[error(transparent)]
    Schema(#[from] DbError),
    /// NATS cannot be reached.
    #[error(transparent)]
    Bus(#[from] BusError),
    /// The loop failed.
    #[error(transparent)]
    Serve(#[from] ServeError),
    /// The thread of a world ended without a result (a panic; the log has it).
    #[error("the thread of the world ended")]
    WorldEnded,
    /// The bus id of a layer's world is not valid.
    #[error("id of a layer: {0}")]
    WorldId(#[source] nw_bus::BusIdError),
    /// The kept thread pool of the tick could not start.
    #[error("tick thread pool: {0}")]
    TickPool(#[source] rayon::ThreadPoolBuildError),
    /// The Prometheus listener could not start.
    #[error("metrics listener failed: {0}")]
    Metrics(String),
    /// The poses of the mobs' hit parts cannot be read: without them no mob has a hit part.
    #[error(transparent)]
    CreaturePoses(CreatureAnimationsError),
    /// A table of the player script runner cannot be read: the sim runs every player's input
    /// through the runner, so it does not start without them.
    #[error("player script runner table: {0}")]
    RunnerTable(String),
}

/// Runs `sim` until Ctrl-C.
///
/// # Errors
///
/// Returns [`RunError`] when the configuration, the world file, a secret, the database, NATS, or
/// the loop fails.
pub fn serve(config_path: &Path) -> Result<(), RunError> {
    let config = load_sim_config(config_path)?;
    let passwords = DatabasePasswords {
        world: secret(&config.world_database_password_env)?,
        global: secret(&config.global_database_password_env)?,
    };
    let _log_flush = init_logging_with_play_log(
        &config.log_filter,
        config.play_log_dir.clone().map(|folder| PlayLog {
            folder,
            name: config.sim_id.as_str().to_owned(),
        }),
    )?;
    crate::tick_pool::start(config.tick_threads()).map_err(RunError::TickPool)?;
    let level = load_level(&config, &nw_content::layout::content_dir())?;
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(RunError::Runtime)?
        .block_on(serve_async(config, passwords, level))
}

/// The data of the level a sim serves, read once at its start.
pub struct LoadedLevel {
    /// The ground: terrain, collision, water and roads.
    pub ground: Arc<LevelGround<Arc<WorldFile>>>,
    /// The mobs' ground: the solids of their `AI` filter and the navigation marks.
    pub mob_ground: Arc<LevelGround<Arc<WorldFile>>>,
    /// The combat rows of the configured mobs and the player attack tables.
    pub combat: Arc<CombatData>,
    /// The script of every player.
    pub scripts: Arc<PlayerScripts>,
    /// The player content: kits, quests, items, places and rewards.
    pub content: Arc<PlayerContent>,
    /// The scripts and events of the level.
    pub design: LevelDesign,
    /// The mob AI data.
    pub mob_ai: Arc<MobAi>,
}

impl LoadedLevel {
    /// The ground of one world on the level, the mobs' with their walk map when `walk_map` is
    /// on. The solids are shared; the states they stand in, and the walk map over them, are
    /// this world's own (live 2026-12-23: a cannon fired on one layer opened its wall on the
    /// other layers of the process too).
    #[must_use]
    pub fn world_ground(&self, walk_map: bool) -> WorldGround {
        let entity_states = Arc::new(self.ground.collision().entity_states().fresh());
        let over_own_states = |ground: &Arc<LevelGround<Arc<WorldFile>>>| {
            Arc::new(
                (**ground)
                    .clone()
                    .with_entity_states(Arc::clone(&entity_states)),
            )
        };
        let ground = over_own_states(&self.ground);
        let mob_solids = Arc::<StandingSolids>::default();
        WorldGround {
            stated_ground: Some(Arc::clone(&ground) as Arc<dyn StatedGround + Send + Sync>),
            ground,
            mob_ground: Arc::new(WalkMapGround::new(
                StandingGround::new(over_own_states(&self.mob_ground), Arc::clone(&mob_solids)),
                MOB_BODY,
                walk_map,
            )),
            mob_solids,
            entity_states,
        }
    }
}

/// Reads the world file, the level collision, the content bundle and the side tables of the
/// level of `config` from the content folder `content_dir`
/// ([`nw_content::layout::content_dir`] for a server).
///
/// # Errors
///
/// Returns [`RunError`] when the client build file, the world file, the collision file, the
/// gameplay values, the bundle or a combat row is missing or not valid.
pub fn load_level(config: &SimConfig, content_dir: &Path) -> Result<LoadedLevel, RunError> {
    let build = load_client_build(&config.client_build_config).map_err(RunError::ClientBuild)?;
    let layout = ContentLayout::open(content_dir, &build)?;
    let SpawnedWorld {
        world_file,
        random_encounters,
        alias_spawners,
    } = world_with_encounters(&layout, &config.level)?;
    let world_file = Arc::new(world_file);
    let level_collision =
        LevelCollision::load(&layout, &config.level).map_err(RunError::Collision)?;
    log_memory("world file and level collision");
    let deferred = level_collision.deferred.clone();
    // The mobs' solids are the level's but the bodies that block only players, plus the bodies
    // that block only mobs. A level with neither has one set of solids: the mobs then use the
    // players' index, not a second copy of it (the open world's 2,146,861 bodies held about
    // 300 MB twice, measured 2026-11-28).
    let mob_only_bodies = level_collision.ai_bodies.len();
    let player_only_bodies = level_collision.player_only.len();
    let mob_bodies = (mob_only_bodies + player_only_bodies > 0)
        .then(|| level_collision.stated_bodies_for(QueryFilter::Ai));
    let nav_marks = level_collision.nav_marks.clone();
    let collision = Arc::new(CollisionIndex::new(LevelCollision {
        deferred: Vec::new(),
        ..level_collision
    }));
    let mob_collision = match mob_bodies {
        Some(bodies) => Arc::new(collision.with_stated_bodies(bodies)),
        None => Arc::clone(&collision),
    };
    let marks = Arc::new(NavMarkIndex::of(&collision, &nav_marks));
    tracing::info!(
        bodies = mob_collision.body_count(),
        mob_only_bodies,
        player_only_bodies,
        marks = marks.len(),
        closed_meshes = collision.closed_mesh_count(),
        "mob collision"
    );
    let deferred_level = LevelCollision {
        deferred,
        ..LevelCollision::default()
    };
    tracing::info!(
        bodies = collision.body_count(),
        shapes = collision.geometry_count(),
        bytes = collision.memory_bytes(),
        "level collision"
    );
    let water = match WaterMap::load(&layout, &config.level) {
        Ok(water) => {
            tracing::info!(regions = water.regions.len(), "level water");
            Some(Arc::new(water))
        }
        Err(error) => {
            tracing::warn!(%error, "no water file: the sea level is the only water");
            None
        }
    };
    let roads = match RoadMap::load(&layout, &config.level) {
        Ok(roads) => {
            tracing::info!(regions = roads.regions.len(), "level roads");
            Some(Arc::new(roads))
        }
        Err(error) => {
            tracing::warn!(%error, "no road file: no road sprint boost");
            None
        }
    };
    let ground_over = |collision: Arc<CollisionIndex>| {
        LevelGround::of_player(
            Arc::clone(&world_file),
            collision,
            water.clone(),
            roads.clone(),
        )
    };
    let ground = ground_over(Arc::clone(&collision));
    let mob_ground = ground_over(mob_collision).with_marks(marks);
    log_memory("collision indexes and ground");
    let key_stack = load_key_stack(&config.edge_config, config.world_id)?;
    let gameplay = GameplayConfig::from_stack(&key_stack).map_err(GameplayError::from)?;
    let mut bundle = ContentBundle::load(&layout).map_err(RunError::Bundle)?;
    datatable_overrides::apply(&mut bundle.tables, &gameplay.datatable_overrides)?;
    log_gameplay(&gameplay);
    log_memory("content bundle");
    let runner_table = |error: &dyn std::error::Error| RunError::RunnerTable(error.to_string());
    let player_attacks = PlayerAttacks::load(&layout).map_err(|error| runner_table(&error))?;
    tracing::info!(stances = player_attacks.len(), "player attack table");
    let player_abilities = PlayerAbilities::load(&layout).map_err(|error| runner_table(&error))?;
    tracing::info!(
        inputs = player_abilities.inputs.len(),
        hits = player_abilities.hits.len(),
        spells = player_abilities.spells.len(),
        "player ability table"
    );
    let player_slayer =
        Arc::new(PlayerSlayer::load(&layout).map_err(|error| runner_table(&error))?);
    let scripts = Arc::new(PlayerScripts::new(ScriptSource {
        layout: layout.clone(),
        inputs: player_abilities.inputs.clone(),
        stack_config: key_stack,
        tables: Arc::new(ComponentTables::from_tables(&bundle.tables)),
    }));
    // The sim does not start without the script: it runs every input of a player.
    scripts.template().map_err(|error| runner_table(error))?;
    log_memory("player script template");
    // Only the combat rows and the player content stay; the rest of the bundle is dropped here.
    let combat = Arc::new(
        CombatData::from_tables(&bundle.tables, &config.combat.rows())?
            .with_player_attacks(player_attacks)
            .with_player_abilities(player_abilities)
            .with_player_slayer(player_slayer),
    );
    let creature_animations = creature_table(&layout)?;
    let (mob_looks, look_assets, slice_vitals, standing) = match MobPrefabs::load(&layout) {
        Ok(prefabs) => {
            let (looks, skipped) = MobLooks::of(&prefabs);
            let looks = looks
                .with_spawned_slices(creature_animations.spawned())
                .with_variants(
                    bundle
                        .tables
                        .vitals_level_variant_data
                        .iter()
                        .flat_map(|table| &table.rows)
                        .map(|row| {
                            (
                                nw_formats::objectstream::lowercase_crc32(&row.vitals_id),
                                nw_formats::objectstream::lowercase_crc32(&row.base_vitals_id),
                            )
                        }),
                );
            let borrowed = looks.spawned_assets().count();
            tracing::info!(prefabs = looks.len(), skipped, borrowed, "mob prefab table");
            let mut assets = prefabs.default_assets().collect::<LookAssets>();
            assets.extend(looks.spawned_assets());
            (
                looks,
                assets,
                // A summon of an object's slice spawns no mob.
                SliceVitals::of(
                    prefabs
                        .iter()
                        .filter(|(_, prefab)| !prefab.object)
                        .map(|((vitals_id, asset), prefab)| (vitals_id, asset, prefab.own_row)),
                    minion_vitals(&bundle.tables)
                        .into_iter()
                        .map(|(caster, minion)| {
                            (caster, nw_formats::objectstream::lowercase_crc32(minion))
                        })
                        .collect(),
                ),
                prefabs
                    .iter()
                    .filter(|(_, prefab)| prefab.stands())
                    .map(|((_, asset), _)| asset)
                    .collect::<Vec<_>>(),
            )
        }
        Err(error) => {
            tracing::warn!(%error, "no mob prefab table: mobs are not shown to clients");
            (
                MobLooks::default(),
                LookAssets::new(),
                SliceVitals::default(),
                Vec::new(),
            )
        }
    };
    let dungeon_scripts = match DungeonScripts::load(&layout) {
        Ok(scripts) => {
            tracing::info!(game_modes = scripts.game_modes.len(), "dungeon scripts");
            scripts
        }
        Err(error) => {
            tracing::warn!(%error, "no dungeon scripts: instances run without encounters");
            DungeonScripts::default()
        }
    };
    log_memory("combat tables, mob looks and dungeon scripts");
    let mob_ai = match MobAi::load(
        &layout,
        world_file
            .waypoint_tasks()
            .chain(dungeon_scripts.waypoint_tasks()),
        config.mob_ai,
        look_assets.clone(),
    ) {
        Ok(ai) => {
            let data = ai.data();
            tracing::info!(
                trees = data.trees.len(),
                archetypes = data.archetypes.len(),
                creatures = data.creatures.len(),
                "AI data"
            );
            ai
        }
        Err(error) => {
            // Live 2026-11-27: a server ran with an AI data file of an older schema, and its mobs
            // stood still; only this line said so.
            tracing::error!(
                %error,
                "no AI data: every mob stands at its spawn; make the file again with `content-tool ai-data`"
            );
            MobAi::new(AiData::default(), config.mob_ai, look_assets)
        }
    }
    .with_slice_vitals(slice_vitals)
    .with_standing(standing);
    log_memory("AI data");
    let tutorial_level = match TutorialLevel::load(&layout) {
        Ok(level) => {
            tracing::info!(
                entities = level.entities.len(),
                creatures = level.creatures.len(),
                "tutorial level"
            );
            level
        }
        Err(error) => {
            tracing::warn!(%error, "no tutorial level table: the tutorial has no fights and its level entities are not sent");
            TutorialLevel::default()
        }
    };
    let mut content = PlayerContent::new(
        &bundle.tables,
        mob_looks,
        creature_animations,
        tutorial_level,
        &world_file,
        gameplay,
        config.resets,
    );
    content.asset_solids = AssetSolids::of(
        &deferred_level,
        &collision,
        &content.tutorial_level.entities,
    );
    content.slice_solids = SliceSolids::of(&deferred_level, &collision);
    content.trading_post = config.trading_post.clone();
    content.store = store_table(&bundle.tables, &bundle.text);
    content.shop = load_shop(&config.edge_config)?;
    for entitlement in content.shop.mount_prices.keys() {
        if content.store.mount_of(entitlement).is_none() {
            tracing::warn!(
                entitlement,
                "[shop] mount_prices names no store mount: left out"
            );
        }
    }
    content.start_tools = config.start_tools()?;
    for tool in &content.start_tools {
        if content.kits.item(&tool.item).is_none() {
            tracing::warn!(item = %tool.item, "start tool is no item of the data: left out");
        }
    }
    content.dungeon_scripts = dungeon_scripts;
    content.catacomb_tiles = match CatacombTiles::load(&layout) {
        Ok(tiles) => {
            tracing::info!(variations = tiles.by_variation.len(), "catacombs tiles");
            tiles
        }
        Err(error) => {
            tracing::warn!(%error, "no catacombs tiles: a catacombs run has no tile entities");
            CatacombTiles::default()
        }
    };
    content.catacomb_solids =
        CatacombSolids::of(&deferred_level, &collision, &content.catacomb_tiles);
    if !content.catacomb_tiles.by_variation.is_empty() {
        tracing::info!(
            art_tiles = content.catacomb_solids.art_tiles(),
            "catacombs tile solids"
        );
    }
    content.camp_slices = match CampSlices::load(&layout) {
        Ok(slices) => {
            tracing::info!(
                slices = slices.len(),
                blueprints = content.camps.len(),
                "camp slices"
            );
            slices
        }
        Err(error) => {
            tracing::warn!(%error, "no camp slices: no camp can be placed");
            CampSlices::default()
        }
    };
    let slice_animations = SliceAnimations::load(&layout).map_err(|error| runner_table(&error))?;
    content.interaction_animations = ObjectAnimations::build(
        &world_file,
        &slice_animations,
        &start_fragments(&bundle.tables),
    );
    tracing::info!(
        slices = slice_animations.by_slice.len(),
        objects = content.interaction_animations.len(),
        "interaction animations: the beds, chairs, rugs and pets a player can use"
    );
    let mut spawn_looks = level_spawn_looks(
        alias_spawners.as_ref(),
        &world_file,
        random_encounters.as_ref(),
        &content.mob_looks,
    );
    if let Some(encounters) = &random_encounters {
        let indexes: Vec<usize> = (0..world_file.vitals.len()).collect();
        let stand: HashSet<usize> = spawn_looks.kept(&indexes).into_iter().collect();
        content.waiting_scenes =
            encounters.waiting_scenes(&world_file.level.name, &world_file.vitals, &stand);
        tracing::info!(
            scenes = content.waiting_scenes.len(),
            "random encounter scenes that wait for a player"
        );
        let cocoons = cocoons_of(encounters, &world_file, &stand);
        let dropped = cocoon_spawns(&cocoons, &world_file.vitals);
        tracing::info!(
            cocoons = cocoons.len(),
            dropped_spawns = dropped.len(),
            "spider cocoons and scorpion nests: objects that players break, not mobs"
        );
        spawn_looks.drop_spawns(dropped);
        content.cocoons = cocoons
            .into_iter()
            .map(|cocoon| LevelCocoon {
                mob_ai: resolve_spawn_ai(&world_file, &cocoon.ai, &mob_ai),
                cocoon,
            })
            .collect();
    }
    content.spawn_looks = Arc::new(spawn_looks);
    content.mob_groups = alias_spawners.as_ref().map_or_else(Vec::new, |spawners| {
        spawners.groups_in(&world_file.level.name).to_vec()
    });
    content.spawn_buckets = Arc::new(level_spawn_buckets(&layout, &world_file));
    content.refresh_zones = Arc::from(world_file.refresh_zones.as_slice());
    content.seasonal_spawns = match nw_world::seasonal_spawns::SeasonalSpawns::load(&layout) {
        Ok(spawns) => {
            tracing::info!(groups = spawns.groups.len(), "seasonal spawn groups");
            spawns
        }
        Err(error) => {
            tracing::warn!(%error, "no seasonal spawn groups: no seasonal object spawns");
            nw_world::seasonal_spawns::SeasonalSpawns::default()
        }
    };
    content.structure_boxes = match nw_world::structure_boxes::StructureBoxes::load(&layout) {
        Ok(boxes) => {
            tracing::info!(boxes = boxes.boxes.len(), "structure hit boxes");
            boxes
        }
        Err(error) => {
            tracing::warn!(%error, "no structure hit boxes: structures take hits at their spawn");
            nw_world::structure_boxes::StructureBoxes::default()
        }
    };
    content.claim_plots = match ClaimPlots::load(&layout) {
        Ok(plots) => {
            let placed = plots.placed(&world_file.capitals);
            tracing::info!(slices = plots.len(), placed = placed.len(), "claim plots");
            placed
        }
        Err(error) => {
            tracing::warn!(%error, "no claim plots: no land claim entity is shown");
            Vec::new()
        }
    };
    content.music_charts = match MusicCharts::load(&layout) {
        Ok(charts) => {
            tracing::info!(charts = charts.len(), "music charts");
            charts
        }
        Err(error) => {
            tracing::warn!(%error, "no music charts: each played note counts as missed");
            MusicCharts::default()
        }
    };
    content.quick_course_paths = match QuickCoursePaths::load(&layout) {
        Ok(paths) => {
            tracing::info!(courses = paths.len(), "quick course paths");
            paths
        }
        Err(error) => {
            tracing::warn!(%error, "no quick course paths: no course can be ridden");
            QuickCoursePaths::default()
        }
    };
    content.town_props =
        match nw_content::town_props::TownProps::load(&layout, nw_content::layout::TOWN_PROPS) {
            Ok(props) => {
                let props = props.of_level(&config.level);
                tracing::info!(props = props.len(), "town props of the level");
                props
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "no town props: lights, armories and house plots do not show"
                );
                nw_content::town_props::TownProps::default()
            }
        };
    content.town_stations = match nw_content::town_stations::TownStations::load(&layout) {
        Ok(stations) => {
            tracing::info!(slots = stations.slots().len(), "town stations");
            stations
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "no town stations: the settlements have no station and no trading post"
            );
            nw_content::town_stations::TownStations::default()
        }
    };
    content.station_buildings = match nw_world::station_buildings::StationBuildings::load(&layout) {
        Ok(buildings) => {
            tracing::info!(buildings = buildings.len(), "station buildings");
            buildings
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "no station buildings: the settlements' stations stand without their buildings"
            );
            nw_world::station_buildings::StationBuildings::default()
        }
    };
    content.encounter_roots =
        match nw_content::town_props::TownProps::load(&layout, nw_content::layout::ENCOUNTER_ROOTS)
        {
            Ok(roots) => {
                tracing::info!(slices = roots.len(), "encounter roots");
                roots
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "no encounter roots: the world events show no encounter states"
                );
                nw_content::town_props::TownProps::default()
            }
        };
    content.encounter_objects = match nw_content::town_props::TownProps::load(
        &layout,
        nw_content::layout::ENCOUNTER_OBJECTS,
    ) {
        Ok(objects) => {
            tracing::info!(slices = objects.len(), "encounter start objects");
            objects
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "no encounter start objects: world events that wait for one do not go on"
            );
            nw_content::town_props::TownProps::default()
        }
    };
    content.entrance_entities = match nw_content::dungeon_entrances::DungeonEntrances::load(&layout)
    {
        Ok(table) => {
            let entities = crate::player_content::entrance_entities(&world_file, &table);
            tracing::info!(
                slices = table.len(),
                entities = entities.len(),
                "dungeon entrances"
            );
            entities
        }
        Err(error) => {
            tracing::warn!(%error, "no dungeon entrances: no entrance shows its runs");
            Vec::new()
        }
    };
    content.war_boards =
        nw_world::sign_boards::sign_boards(&world_file, nw_world::sign_boards::WAR_BOARD_SLICE);
    content.town_boards =
        nw_world::sign_boards::sign_boards(&world_file, nw_world::sign_boards::TOWN_BOARD_SLICE);
    tracing::info!(
        war = content.war_boards.len(),
        town = content.town_boards.len(),
        "sign boards"
    );
    content.level_doors = match nw_content::level_doors::LevelDoors::load(&layout, &config.level) {
        Ok(doors) => {
            tracing::info!(doors = doors.len(), "level doors");
            doors
        }
        Err(error) => {
            tracing::info!(%error, "no level doors: no door capital of this level is shown");
            nw_content::level_doors::LevelDoors::default()
        }
    };
    content.level_door_frames =
        nw_world::door_frames::DoorFrames::of_level(&content.level_doors, &world_file.capitals);
    content.loot_locks = match nw_content::loot_locks::LootLocks::load(&layout, &config.level) {
        Ok(locks) => {
            tracing::info!(
                locks = locks.locks.len(),
                kinds = locks.kinds.len(),
                "loot locks"
            );
            locks
        }
        Err(error) => {
            tracing::info!(%error, "no loot locks: no locked chest of this level is shown");
            nw_content::loot_locks::LootLocks::default()
        }
    };
    content.war_forts = match nw_content::war_forts::WarForts::load(&layout) {
        Ok(forts) => {
            tracing::info!(forts = forts.len(), "war forts");
            forts
        }
        Err(error) => {
            tracing::warn!(%error, "no war forts table: no war instance runs on this sim");
            nw_content::war_forts::WarForts::default()
        }
    };
    content.outpost_structures = match nw_content::outpost_structures::OutpostStructures::load(
        &layout,
    ) {
        Ok(structures) => {
            tracing::info!(slices = structures.len(), "outpost structures");
            structures
        }
        Err(error) => {
            tracing::warn!(%error, "no outpost structures table: Outpost Rush has no structures");
            nw_content::outpost_structures::OutpostStructures::default()
        }
    };
    content.invasion_forts = match nw_content::invasion_forts::InvasionForts::load(&layout) {
        Ok(forts) => {
            tracing::info!(forts = forts.len(), "invasion forts");
            forts
        }
        Err(error) => {
            tracing::warn!(%error, "no invasion forts table: no invasion runs on this sim");
            nw_content::invasion_forts::InvasionForts::default()
        }
    };
    content.spell_slices = match nw_content::spell_slices::SpellSlices::load(&layout) {
        Ok(slices) => {
            tracing::info!(spells = slices.len(), "spell slices");
            slices
        }
        Err(error) => {
            tracing::warn!(%error, "no spell slices: a cast spell shows nothing");
            nw_content::spell_slices::SpellSlices::default()
        }
    };
    content.effect_areas = match nw_world::effect_areas::EffectAreas::load(&layout) {
        Ok(mut areas) => {
            areas.levels.retain(|level, _| *level == config.level);
            tracing::info!(
                areas = areas.len(),
                "status effect areas of the level and spells"
            );
            areas
        }
        Err(error) => {
            tracing::warn!(%error, "no status effect areas: no level area or spell gas afflicts");
            nw_world::effect_areas::EffectAreas::default()
        }
    };
    content.ability_instances =
        match nw_content::ability_instances::AbilityInstanceTable::load(&layout) {
            Ok(table) => {
                tracing::info!(slices = table.len(), "ability instance types");
                table
            }
            Err(error) => {
                tracing::warn!(%error, "no ability instance types: no placed ability is tracked");
                nw_content::ability_instances::AbilityInstanceTable::default()
            }
        };
    content.shot_entities = match nw_content::shot_entities::ShotEntities::load(&layout) {
        Ok(shots) => {
            tracing::info!(damage_rows = shots.len(), "shot entities");
            shots
        }
        Err(error) => {
            tracing::warn!(%error, "no shot entities: no player sees a shot fly");
            nw_content::shot_entities::ShotEntities::default()
        }
    };
    content.dungeon_gates = match nw_content::dungeon_gates::DungeonGates::load(&layout) {
        Ok(gates) => {
            tracing::info!(gates = gates.gate_count(), "dungeon gates");
            gates
        }
        Err(error) => {
            tracing::warn!(%error, "no dungeon gates: an instance shows no gate or door");
            nw_content::dungeon_gates::DungeonGates::default()
        }
    };
    if config.role == SimRole::Instance {
        let player_script = scripts
            .template()
            .map_err(|error| runner_table(error))?
            .script();
        content.level_scripts = match LevelScripts::load(&layout, player_script) {
            Ok(table) => {
                tracing::info!(modules = table.modules.len(), "level scripts");
                // The runners of every instance read it for the life of the process.
                Some(Box::leak(Box::new(table)))
            }
            Err(error) => {
                tracing::warn!(%error, "no level scripts: every gate is open from the start");
                None
            }
        };
    }
    tracing::info!(
        tradable_items = content.trading.len(),
        trading_tax = content.trading_post.trading_tax,
        posting_fees = content.trading_post.posting_fees.len(),
        shop_offers = content.shops.len(),
        "trading post and shop rules"
    );
    if content.trading.is_empty() {
        tracing::warn!("no tradable items in the content: the trading post takes no order");
    }
    if content.shops.is_empty() {
        tracing::warn!("no shop offers in the content: the shops sell nothing");
    }
    tracing::info!(
        assets = content.asset_solids.solid_assets(),
        "tutorial asset entities with solids"
    );
    match LevelQuestVolumes::load(&layout, &config.level) {
        Ok(file) => {
            tracing::info!(
                volumes = file.volumes.len(),
                unread = file.unread.len(),
                "level quest volumes"
            );
            content.set_quest_volumes(file.volumes);
        }
        Err(error) => tracing::warn!(
            %error,
            "no quest volumes: each trigger area waits around its location"
        ),
    }
    match LevelTerritoryAreas::load(&layout, &config.level) {
        Ok(file) => {
            tracing::info!(shapes = file.areas.len(), "level territory areas");
            content.territory_map =
                crate::territory_map::TerritoryMap::of(file.areas, &bundle.tables);
        }
        Err(error) => tracing::warn!(
            %error,
            "no territory areas: no player is in a zone, area or point of interest"
        ),
    }
    content.quest_guide = crate::quest_walk::quest_guide(&world_file, &bundle.tables, &content);
    log_memory("player content");
    let content = Arc::new(content);
    tracing::info!(
        disabled_items = content.disabled_items.len(),
        "items of the disabled item classes"
    );
    if let Some(rules) = &content.loot_limits {
        tracing::info!(
            applied = rules.limits.len(),
            unknown_reset = ?rules.limits.unknown_reset(),
            "loot limits; those of an unknown reset are not applied"
        );
    }
    tracing::info!(objects = content.quest_objects.len(), "level quest objects");
    match &content.tutorial_quest {
        Some(quest) => tracing::info!(tasks = quest.len(), "tutorial quest"),
        None => tracing::warn!("no tutorial quest: the tutorial ends at its exit"),
    }
    log_memory("all content");
    let design = match DesignData::load(&layout) {
        Ok(mut data) => data.levels.remove(&config.level).unwrap_or_default(),
        Err(error) => {
            tracing::warn!(%error, "no design data: no scripts or events");
            LevelDesign::default()
        }
    };
    tracing::info!(
        scripts = design.scripts.len(),
        events = design.events.len(),
        "design scripts and events"
    );
    Ok(LoadedLevel {
        ground: Arc::new(ground),
        mob_ground: Arc::new(mob_ground),
        combat,
        scripts,
        content,
        design,
        mob_ai: Arc::new(mob_ai),
    })
}

/// Logs the gameplay values: those the sim applies, and those kept for systems it does not
/// have yet.
/// The memory the process holds after start step `step` goes to the log, so a start shows
/// which load takes it (2026-11-27: an open world sim holds 2.2 GB at its start, and a tester's
/// PC with four of them ran out of memory). Only where the system gives the number (Linux).
fn log_memory(step: &str) {
    if let Some(resident_mb) = resident_mb() {
        tracing::info!(step, resident_mb, "memory after start step");
    }
}

/// The resident memory of this process in MB (`VmRSS` of `/proc/self/status`).
pub(crate) fn resident_mb() -> Option<u64> {
    const FIELD: &str = "VmRSS:";
    const KB_PER_MB: u64 = 1024;
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: u64 = status
        .lines()
        .find_map(|line| line.strip_prefix(FIELD))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(kb / KB_PER_MB)
}

/// Writes the remote config gameplay values in two lines: the values the sim applies, and the
/// values it only loads for systems that are not built yet. The house levels (the housing rules),
/// the schedule overrides (the schedules) and the solo entry (the expedition, raid and trial
/// gates) are applied.
fn log_gameplay(gameplay: &GameplayConfig) {
    let game_modes = &gameplay.game_modes;
    tracing::info!(
        character_xp = gameplay.xp.character,
        progression_xp = ?gameplay.xp.progression,
        disabled_item_classes = ?gameplay.disabled_item_classes,
        wallet_cap = ?gameplay.wallet_cap,
        datatable_overrides = gameplay.datatable_overrides.len(),
        house_level_reqs = ?gameplay.house_level_reqs,
        schedule_overrides = ?gameplay.schedule_overrides,
        solo_dungeons = gameplay.solo_dungeons(),
        "remote config gameplay values applied"
    );
    tracing::info!(
        paid_loadouts = ?gameplay.paid_loadouts,
        territory_entry_requirement = ?gameplay.territory_entry_requirement,
        storage_search = ?gameplay.storage_search,
        transmog_own_all = ?gameplay.transmog_own_all,
        red_button = ?gameplay.red_button,
        seasons = ?gameplay.seasons,
        dungeon_mutated_max_runs = ?game_modes.dungeon_mutated_max_runs,
        group_trial_max_refresh_seconds = ?game_modes.group_trial_max_refresh_seconds,
        mutations_seed_modifier = ?game_modes.mutations_seed_modifier,
        mutations_force_refresh = ?game_modes.mutations_force_refresh,
        scheduler_max = ?game_modes.scheduler_max,
        scheduler_cadence_seconds = ?game_modes.scheduler_cadence_seconds,
        activity_penalty_seconds = ?game_modes.activity_penalty_seconds,
        matchmaking_modes = ?game_modes.matchmaking_modes,
        company_only_war_slots = ?gameplay.company_only_war_slots,
        twitch_system = ?gameplay.twitch_system,
        "remote config gameplay values loaded for systems not built yet"
    );
}

/// The database passwords from the environment.
struct DatabasePasswords {
    world: String,
    global: String,
}

/// The value of secret variable `name`; a missing or empty one is an error.
fn secret(name: &str) -> Result<String, RunError> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RunError::MissingSecret(name.to_owned()))
}

/// The world settings, the combat settings and the design AI of the spawns of a sim.
pub type WorldParts = (WorldSettings, CombatSettings, Arc<[Option<SpawnAi>]>);

/// The world settings and the mobs of the sim of `config` on `level`: the level's spawns that
/// its role runs, with their design AI.
///
/// # Errors
///
/// Returns [`RunError`] when the world settings of `config` are not valid.
pub fn world_parts(config: &SimConfig, level: &LoadedLevel) -> Result<WorldParts, RunError> {
    let world_file = level.ground.terrain();
    let spawn_looks = &level.content.spawn_looks;
    let SimSpawns {
        spawns,
        ai: spawn_ai,
        script,
        of_level: level_spawns,
    } = level_sim_spawns(
        &config.level,
        config.role,
        world_file,
        spawn_looks,
        &level.content,
        &resolve_ai(world_file, &level.mob_ai),
    );
    tracing::info!(
        spawns = spawns.len(),
        left_out = level_spawns - spawns.len(),
        script = script.len(),
        "mob spawns; the encounter spawns the open map does not run are left out"
    );
    for (vitals_id, (count, at)) in level
        .content
        .mob_looks
        .without_look(spawns.iter(), spawn_looks)
    {
        tracing::info!(
            vitals_id,
            spawns = count,
            x = at[0],
            y = at[1],
            z = at[2],
            "mob kind without a look: a client shows its mobs as nothing"
        );
    }
    tracing::info!(
        own_state_lead = config.own_state_lead_records(),
        "own state numbers"
    );
    let world = config.world_settings(
        level_bounds(&world_file.level),
        world_file.level.ocean_level,
        &level.content.instances,
    )?;
    let mut combat = config.combat_settings(
        Arc::clone(&level.combat),
        spawns,
        Arc::clone(&level.mob_ai),
        Arc::clone(&level.scripts),
    );
    combat.script_spawns = script;
    combat.world_mobs_respawn = config.world_mobs_respawn(&level.content.instances);
    Ok((world, combat, spawn_ai))
}

/// The world file of a level with the mobs that other tables add to it, and those tables.
pub(crate) struct SpawnedWorld {
    /// The world file.
    pub(crate) world_file: WorldFile,
    /// The random encounters; `None` when their file is missing.
    pub(crate) random_encounters: Option<RandomEncounters>,
    /// The alias spawners; `None` when their file is missing.
    pub(crate) alias_spawners: Option<AliasSpawners>,
}

/// The world file of `level` with the mobs that its creatures keep around them
/// ([`AliasSpawners::stand_groups_in`]) and the random encounter scene mobs it does not list.
///
/// # Errors
///
/// Returns [`RunError`] when the world file is missing or not valid.
pub(crate) fn world_with_encounters(
    layout: &ContentLayout,
    level: &str,
) -> Result<SpawnedWorld, RunError> {
    let mut world_file = WorldFile::load(layout, level)?;
    let alias_spawners = match AliasSpawners::load(layout) {
        Ok(spawners) => {
            let added = spawners.stand_groups_in(&mut world_file);
            tracing::info!(
                groups = spawners.groups.len(),
                added_spawns = added,
                "alias spawners: the mobs that a creature keeps around it"
            );
            Some(spawners)
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "no alias spawners: such a spawner spawns one mob per alias entry, all of one look; make the file with `content-tool alias-spawners`"
            );
            None
        }
    };
    let random_encounters = match RandomEncounters::load(layout) {
        Ok(encounters) => {
            let added = encounters.add_unlisted_spawns(&mut world_file);
            tracing::info!(
                added_spawns = added,
                "random encounters: the scene mobs the level does not list"
            );
            Some(encounters)
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "no random encounters: such a master stands the mobs of all its listed scenes; make the file with `content-tool random-encounters`"
            );
            None
        }
    };
    Ok(SpawnedWorld {
        world_file,
        random_encounters,
        alias_spawners,
    })
}

/// The buff buckets that the point spawners of `world_file` give its vitals spawns; none, with a
/// warning, without the spawner bucket file.
fn level_spawn_buckets(layout: &ContentLayout, world_file: &WorldFile) -> SpawnBuckets {
    match spawner_buckets::load(layout) {
        Ok(spawners) => {
            let buckets = SpawnBuckets::of(
                &spawners,
                &world_file.vitals,
                &world_file.capitals,
                &world_file.child_slices,
            );
            tracing::info!(
                spawners = spawners.len(),
                spawns = buckets.len(),
                "spawner buff buckets"
            );
            buckets
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "no spawner buff buckets: a mob gets the buffs of its vitals row alone; make the file with `content-tool spawner-buckets`"
            );
            SpawnBuckets::default()
        }
    }
}

/// The looks of the vitals spawns of `world_file` and the spawns that do not stand: the alias
/// spawners, the other rows on a spawner's place, the random encounter scenes not picked today
/// (of `random_encounters`) and held at load, the slices placed on a spawn that `mob_looks`
/// shows, and the objects that no slice of their own shows ([`MobLooks::is_lone_object`]).
pub(crate) fn level_spawn_looks(
    alias_spawners: Option<&AliasSpawners>,
    world_file: &WorldFile,
    random_encounters: Option<&RandomEncounters>,
    mob_looks: &MobLooks,
) -> SpawnLooks {
    let mut spawn_looks = match alias_spawners {
        Some(spawners) => {
            let mut looks = SpawnLooks::of(spawners, &world_file.level.name, &world_file.vitals);
            tracing::info!(
                spawners = looks.merged(),
                extra_spawns = looks.dropped(),
                unmatched = looks.unmatched(),
                "alias spawners: one mob each, of a look picked at each spawn"
            );
            let other_rows = other_row_spawns(spawners, &world_file.level.name, &world_file.vitals);
            tracing::info!(
                spawners = spawners.row_spawners.len(),
                dropped_spawns = other_rows.len(),
                "point spawners: another row the level lists beside a spawner's own row on its place does not stand"
            );
            looks.drop_spawns(other_rows);
            looks
        }
        None => SpawnLooks::default(),
    };
    if let Some(encounters) = random_encounters {
        let (masters, unmatched) =
            EncounterSpawns::of(encounters, &world_file.level.name, &world_file.vitals);
        let dropped = keep_picked_choices(&mut spawn_looks, &masters, day_seed());
        tracing::info!(
            masters = masters.len(),
            dropped_spawns = dropped,
            unmatched_choices = unmatched,
            "random encounters: one scene each, picked by weight"
        );
        let held = encounters.held_spawns(&world_file.level.name, &world_file.vitals);
        tracing::info!(
            spawners = encounters.held.len(),
            dropped_spawns = held.len(),
            "spawners held at load (inactive, behind a schedule or of a random encounter scene): their mobs do not stand from the start"
        );
        spawn_looks.drop_spawns(held);
        let on_master_places = master_place_spawns(world_file, &masters);
        tracing::info!(
            dropped_spawns = on_master_places.len(),
            "random encounter masters: the spawns the level lists on a master's own place do not stand"
        );
        spawn_looks.drop_spawns(on_master_places);
    }
    let placed_looks = spawn_looks.add_placed_looks(
        &world_file.vitals,
        &world_file.capitals,
        &world_file.child_slices,
        |vitals_id, asset| mob_looks.shows(vitals_id, asset),
    );
    tracing::info!(
        spawns = placed_looks,
        "placed slices: a spawn on a capital's slice, or on a slice it places, shows that slice"
    );
    let lone_objects: Vec<usize> = world_file
        .vitals
        .iter()
        .enumerate()
        .filter(|(_, spawn)| mob_looks.is_lone_object(spawn, &spawn_looks))
        .map(|(index, _)| index)
        .collect();
    tracing::info!(
        dropped_spawns = lone_objects.len(),
        "objects without a slice of their own: retail stands no such object"
    );
    spawn_looks.drop_spawns(lone_objects);
    spawn_looks
}

/// The vitals spawns of a sim ([`level_sim_spawns`]).
pub(crate) struct SimSpawns {
    /// Those it stands.
    pub(crate) spawns: Arc<[VitalsSpawn]>,
    /// The AI of each.
    pub(crate) ai: Arc<[Option<SpawnAi>]>,
    /// Those the level script makes itself.
    pub(crate) script: Arc<[ScriptSpawn]>,
    /// The number of the level's spawns before any is left out.
    pub(crate) of_level: usize,
}

/// How near a level spawn stands to the gate of the level script that is its creature, metres
/// (our engineering limit for the rounding of the level file).
const SCRIPT_SPAWN_M: f32 = 1.0;

/// Takes the spawns that a gate of a script on `level` makes itself
/// ([`nw_content::dungeon_gates::Gate::vitals`]) out of `spawns` and their overrides `ai`; gives
/// them. Observed (build 25810808): the level file lists the three void destroyers of
/// `DungeonShatterMtn00` and the five levers players strike in `DungeonCutlassKeys00`, which
/// their scripts spawn in the course of the run.
fn take_script_spawns(
    gates: &nw_content::dungeon_gates::DungeonGates,
    level: &str,
    spawns: &mut Vec<VitalsSpawn>,
    ai: &mut Vec<Option<SpawnAi>>,
) -> Arc<[ScriptSpawn]> {
    let made: Vec<(u32, [f32; 3])> = gates
        .levels
        .iter()
        .filter(|gates| gates.level.eq_ignore_ascii_case(level))
        .flat_map(|gates| &gates.gates)
        .filter_map(|gate| Some((lowercase_crc32(gate.vitals()?), gate.position)))
        .collect();
    let held = std::mem::take(spawns).into_iter().zip(std::mem::take(ai));
    let (script, rest): (Vec<_>, Vec<_>) = held.partition(|(spawn, _)| {
        let near = |at: &[f32; 3]| {
            let away = spawn.position.iter().zip(at).map(|(a, b)| (a - b).powi(2));
            away.sum::<f32>().sqrt() <= SCRIPT_SPAWN_M
        };
        made.iter()
            .any(|(vitals, at)| *vitals == spawn.vitals_id && near(at))
    });
    (*spawns, *ai) = rest.into_iter().unzip();
    script.into()
}

/// The spawns that a sim of role `role` on level `level` stands ([`SimSpawns`]), of
/// `world_file` laid over by `spawn_looks`, with `ai` one per vitals spawn of `world_file`.
pub(crate) fn level_sim_spawns(
    level: &str,
    role: SimRole,
    world_file: &WorldFile,
    spawn_looks: &SpawnLooks,
    content: &PlayerContent,
    ai: &[Option<SpawnAi>],
) -> SimSpawns {
    let level_spawns = spawns_of_level(level, &spawn_looks.kept(&world_file.vitals));
    let scripted_at = if role == SimRole::OpenMap {
        script_encounter_places(&content.dungeon_scripts, level)
    } else {
        Vec::new()
    };
    let scripted = role == SimRole::Instance && content.dungeon_scripts.has_level(level);
    let all_ai = spawn_looks.kept(ai);
    let (mut script_spawns, mut script_ai) = if scripted {
        without_script_mob_copies(
            &level_spawns,
            &all_ai,
            content
                .dungeon_scripts
                .game_modes
                .values()
                .filter(|script| script.level == level)
                .flat_map(|script| &script.encounters),
        )
    } else {
        (level_spawns.to_vec(), all_ai)
    };
    let script = if role == SimRole::Instance {
        take_script_spawns(
            &content.dungeon_gates,
            level,
            &mut script_spawns,
            &mut script_ai,
        )
    } else {
        Arc::default()
    };
    let (spawns, spawn_ai) = sim_spawns(
        &script_spawns,
        &script_ai,
        SpawnFilter {
            scripted,
            open_map: role == SimRole::OpenMap,
            kill_types: &content.kill_types,
            scripted_at: &scripted_at,
        },
    );
    SimSpawns {
        spawns,
        ai: spawn_ai,
        script,
        of_level: level_spawns.len(),
    }
}

/// The places of the encounters of every script on `level`: the level's own script (the open
/// map runs it and spawns their mobs) and the scripts of the instances on the same level (an
/// instance sim runs them). The open map leaves the encounter spawns of their groups out.
/// Observed (retail `12a_msq_24_defeatgawain` ledger): `Lost_Monarch`, the boss of the
/// `QuestGawain` encounter at 6856.2 2932.4, shows only inside the trial (139.9 to 312.4 s);
/// before and after it only `Lost_Knight_Bow_12MB05` and `Lost_Knight_Tank_12MB05` stand there.
/// Live 2026-12-08: the open map spawned the trial's two Lost Monarchs at its door, and they hit
/// players outside it.
fn script_encounter_places(scripts: &DungeonScripts, level: &str) -> Vec<[f32; 3]> {
    scripts
        .game_modes
        .values()
        .filter(|script| script.level == level)
        .flat_map(|script| &script.encounters)
        .map(|encounter| encounter.position)
        .collect()
}

/// How near a script encounter a plain level spawn (not `IsEncounter`) of a mob of that
/// encounter stands when it is a copy of it, m. Observed: `nw_dungeon_greatcleave_00` holds two
/// plain spawns of `Evil_Knight_Heavy_CommanderLoth_Boss` at 876.58 866.99, 2.8 m from the
/// `LothBoss` encounter (873.92 867.95). Inferred: a little more than that distance.
const SCRIPT_MOB_COPY_M: f32 = 5.0;

/// The spawns of `spawns` (with their overrides `ai`, in spawn order) without the plain spawns
/// of a mob of one of `encounters` near that encounter ([`SCRIPT_MOB_COPY_M`]): the script
/// spawns that mob itself. Observed: every retail run of Glacial Tarn's last encounter shows one
/// Commander Loth beside the ice torso (`Glacial-964a...` 822.8 s; `dungeon_great_cleave-springs`
/// 1835.4, 1999.3, 2742.1 s after each reset), where an instance sim with the plain spawns had
/// three (live 2026-11-25 13:41Z: bots killed two copies of 586,328 health that ended nothing).
fn without_script_mob_copies<'a>(
    spawns: &[VitalsSpawn],
    ai: &[Option<SpawnAi>],
    encounters: impl Iterator<Item = &'a Encounter>,
) -> (Vec<VitalsSpawn>, Vec<Option<SpawnAi>>) {
    let script_mobs: Vec<(u32, [f32; 3])> = encounters
        .flat_map(|encounter| {
            encounter
                .targets
                .iter()
                .flat_map(|target| &target.slices)
                .flat_map(TargetSlice::mobs)
                .map(|mob| (lowercase_crc32(&mob.vitals_id), encounter.position))
        })
        .collect();
    spawns
        .iter()
        .enumerate()
        .filter(|(_, spawn)| {
            spawn.is_encounter
                || !script_mobs.iter().any(|(vitals, at)| {
                    *vitals == spawn.vitals_id
                        && (spawn.position[0] - at[0]).hypot(spawn.position[1] - at[1])
                            <= SCRIPT_MOB_COPY_M
                })
        })
        .map(|(index, spawn)| (spawn.clone(), ai.get(index).cloned().flatten()))
        .unzip()
}

async fn serve_async(
    config: SimConfig,
    passwords: DatabasePasswords,
    level: LoadedLevel,
) -> Result<(), RunError> {
    let db = nw_db::connect(&config.world_database, &passwords.world)
        .await
        .map_err(RunError::Database)?;
    check_schema(&db, &WORLD_MIGRATOR).await?;
    let global = nw_db::connect(&config.global_database, &passwords.global)
        .await
        .map_err(RunError::Database)?;
    check_schema(&global, &GLOBAL_MIGRATOR).await?;
    let bus = Bus::connect(&config.nats_url).await?;
    let page = metrics_page(config.metrics_listen)?;
    let worlds = config.worlds().map_err(RunError::WorldId)?;
    let (stop, stopped) = watch::channel(false);
    tokio::spawn(async move {
        match nw_common::shutdown::stop_signal().await {
            Ok(()) => stop.send_replace(true),
            Err(error) => {
                tracing::error!(%error, "no stop signal: the sim runs until it is killed");
                false
            }
        }
    });
    for world in &worlds {
        tracing::info!(sim = %world.sim_id, world = %world.world_id, level = %world.level, "serving");
    }
    tracing::info!(on = config.mob_walk_map, "mob walk map");
    let (world, combat, spawn_ai) = world_parts(&config, &level)?;
    let settings = LoopSettings {
        sim_id: config.sim_id.clone(),
        world_id: config.world_id,
        level: config.level.clone(),
        world,
        load_gate: config.load_gate,
        handoff_timeout: std::time::Duration::from_millis(config.handoff_timeout_ms),
        forward_ttl_ms: config.forward_ttl_ms,
        save_interval: std::time::Duration::from_millis(config.save_interval_ms),
        heartbeat_interval: std::time::Duration::from_millis(config.heartbeat_interval_ms),
        heartbeat_misses: config.heartbeat_misses,
        mob_ai: spawn_ai,
        combat,
        design: Arc::new(level.design.clone()),
        leaderboard_calendar: config.leaderboard_calendar()?,
        content: Arc::clone(&level.content),
        snapshot_interval: (config.admin.snapshot_interval_ms != 0)
            .then(|| std::time::Duration::from_millis(config.admin.snapshot_interval_ms)),
        tail_trace: config.tail_trace.clone(),
        maintenance_marks_s: config.maintenance_marks_s.clone(),
        path_threads: pool_threads(config.tick_threads(), worlds.len()),
    };
    let shared = Shared {
        databases: Databases { world: db, global },
        bus,
        page,
        settings,
        ground: Box::new(move || level.world_ground(config.mob_walk_map)),
    };
    serve_worlds(worlds, shared, &stopped).await
}

/// Starts the metrics page of the process on `listen`: every world's lines go there, each with
/// its layer ([`crate::world_scope`]).
fn metrics_page(listen: SocketAddr) -> Result<MetricsPage, RunError> {
    let failed = |error: BuildError| RunError::Metrics(error.to_string());
    let mut builder = PrometheusBuilder::new().with_http_listener(listen);
    for metric in [
        METRIC_HANDOFF_SECONDS,
        METRIC_HANDOFF_TAKE_SECONDS,
        METRIC_TICK_SECONDS,
        METRIC_TICK_PART_SECONDS,
        METRIC_SNAPSHOT_SECONDS,
    ] {
        builder = builder
            .set_buckets_for_metric(Matcher::Full(metric.to_owned()), &LATENCY_BUCKETS_SECONDS)
            .map_err(failed)?;
    }
    let (recorder, exporter) = builder.build().map_err(failed)?;
    tokio::spawn(exporter);
    let page: MetricsPage = Arc::new(recorder);
    metrics::set_global_recorder(Arc::clone(&page))
        .map_err(|error| RunError::Metrics(error.to_string()))?;
    Ok(page)
}

/// The creature animation table of `layout`; an empty one when it has none.
///
/// # Errors
///
/// Returns [`RunError::CreaturePoses`] when the pose table of its hit parts is missing or old.
fn creature_table(layout: &ContentLayout) -> Result<CreatureAnimations, RunError> {
    match CreatureAnimations::load(layout) {
        Ok(table) => {
            tracing::info!(creatures = table.len(), "creature animation table");
            Ok(table)
        }
        Err(error @ CreatureAnimationsError::Poses(_)) => Err(RunError::CreaturePoses(error)),
        Err(error) => {
            tracing::warn!(%error, "no creature animation table: mobs move without animations");
            Ok(CreatureAnimations::default())
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_world::dungeon_scripts::{Target, TargetMob};

    use super::*;

    #[test]
    fn the_sim_does_not_start_without_the_poses_of_the_hit_parts() {
        use nw_content::creature_animations::{CreatureRow, HitVolume, VolumeForm};
        use nw_content::layout::{CREATURE_ANIMATIONS, CREATURE_POSES};

        /// a table of the format before this one
        const OLD_POSES: &[u8] = b"NWPOSE02";
        let folder = std::env::temp_dir().join(format!("sim-poses-{}", uuid::Uuid::new_v4()));
        let layout = ContentLayout::new(&folder, "1");
        assert_eq!(creature_table(&layout).expect("no table").len(), 0);
        let row = CreatureRow {
            asset: "db96d765b50459d98c9e04adaa9c9485".to_owned(),
            hit_volumes: vec![HitVolume {
                name: "Head".to_owned(),
                from_mm: [0; 3],
                to_mm: [0; 3],
                radius_mm: 1,
                form: VolumeForm::Round,
                headshot: true,
                legshot: false,
            }],
            ..CreatureRow::default()
        };
        let table = layout.file(CREATURE_ANIMATIONS);
        std::fs::create_dir_all(table.parent().expect("a folder")).expect("folder");
        std::fs::write(table, serde_json::to_string(&[row]).expect("rows")).expect("table");
        for poses in [None, Some(OLD_POSES)] {
            if let Some(poses) = poses {
                std::fs::write(layout.file(CREATURE_POSES), poses).expect("poses");
            }
            let error = creature_table(&layout).expect_err("the sim does not start");
            assert!(matches!(error, RunError::CreaturePoses(_)), "{error:?}");
            assert!(
                error
                    .to_string()
                    .contains("content-tool creature-animations"),
                "{error}"
            );
        }
        std::fs::remove_dir_all(folder).expect("the test folder");
    }

    /// Retail `12a_msq_24_defeatgawain` (see [`script_encounter_places`]): the open map leaves
    /// out the `QuestGawain` trial's Lost Monarchs at its altar and keeps the Lost Knights that
    /// stand there in the open world.
    #[cfg(feature = "local-data")]
    #[test]
    fn the_open_map_leaves_the_soul_trial_boss_to_its_instance() {
        use nw_world::dungeon_scripts::OPEN_WORLD_LEVEL;
        /// The `QuestGawain` encounters' place (data, build 25810808).
        const GAWAIN_ALTAR: [f32; 2] = [6_856.175, 2_932.424_3];
        /// The reach of the retail ledger's mob list around the altar.
        const NEAR_M: f32 = 40.0;
        /// The vitals of both encounters' boss (`lost_monarch_instance` and its daily form).
        const LOST_MONARCHS: [&str; 1] = ["Lost_Monarch"];
        const LOST_KNIGHTS: [&str; 2] = ["Lost_Knight_Bow_12MB05", "Lost_Knight_Tank_12MB05"];
        let layout = nw_content::layout::repo_layout();
        let scripts = DungeonScripts::load(&layout).expect("dungeon scripts file");
        let world = nw_world::WorldFile::load(&layout, OPEN_WORLD_LEVEL).expect("world file");
        let places = script_encounter_places(&scripts, OPEN_WORLD_LEVEL);
        let near: Vec<&VitalsSpawn> = world
            .vitals
            .iter()
            .filter(|spawn| {
                (spawn.position[0] - GAWAIN_ALTAR[0]).hypot(spawn.position[1] - GAWAIN_ALTAR[1])
                    <= NEAR_M
            })
            .collect();
        let kept = |names: &[&str]| -> (usize, usize) {
            let crcs: Vec<u32> = names.iter().map(|name| lowercase_crc32(name)).collect();
            let of_names: Vec<&&VitalsSpawn> = near
                .iter()
                .filter(|spawn| crcs.contains(&spawn.vitals_id))
                .collect();
            let kept = of_names
                .iter()
                .filter(|spawn| !crate::mobs::in_scripted_group(spawn, &places))
                .count();
            (of_names.len(), kept)
        };
        let (monarchs, monarchs_kept) = kept(&LOST_MONARCHS);
        assert!(
            monarchs > 0,
            "the level spawns the trial's boss at its altar"
        );
        assert_eq!(monarchs_kept, 0, "no Lost Monarch stands in the open world");
        let (knights, knights_kept) = kept(&LOST_KNIGHTS);
        assert!(knights > 0, "the Lost Knights stand near the altar");
        assert_eq!(knights_kept, knights, "every Lost Knight stays");
    }

    /// Glacial Tarn's `LothBoss` (data, build 25810808): the encounter at 873.92 867.95 spawns
    /// Commander Loth; the level also holds two plain spawns of him 2.8 m from it, which go, and
    /// its encounter spawn and a plain spawn of another row stay.
    #[test]
    fn a_plain_level_copy_of_a_script_encounter_s_mob_is_left_out() {
        const LOTH: &str = "Evil_Knight_Heavy_CommanderLoth_Boss";
        const OTHER: &str = "AncientGuardian_Reaver";
        let encounter = Encounter {
            position: [873.92, 867.95, 253.76],
            targets: vec![Target {
                name: LOTH.to_owned(),
                slices: vec![TargetSlice {
                    mob: Some(TargetMob {
                        vitals_id: LOTH.to_owned(),
                        ..TargetMob::default()
                    }),
                    ..TargetSlice::default()
                }],
            }],
            ..Encounter::default()
        };
        let spawn = |vitals: &str, position: [f32; 3], is_encounter: bool| VitalsSpawn {
            vitals_id: lowercase_crc32(vitals),
            position,
            is_encounter,
            ..VitalsSpawn::default()
        };
        let copy = [876.58, 866.99, 240.52];
        let spawns = [
            spawn(LOTH, copy, false),
            spawn(LOTH, encounter.position, true),
            spawn(OTHER, copy, false),
            spawn(LOTH, copy, false),
            spawn(LOTH, [976.58, 866.99, 240.52], false),
        ];
        let ai = vec![None; spawns.len()];
        let (kept, kept_ai) = without_script_mob_copies(&spawns, &ai, std::iter::once(&encounter));
        assert_eq!(
            kept,
            [spawns[1].clone(), spawns[2].clone(), spawns[4].clone()]
        );
        assert_eq!(kept_ai.len(), kept.len());
    }

    /// The house levels, the schedule overrides and the solo entry are on the line of the applied
    /// values, not on the line of the systems that are not built yet (VM log of 2026-12-30
    /// 00:26:57: `house_level_reqs=[15, 35, 55, 55, 55]` and the schedule overrides on the second
    /// line, while `travel_rules` and the schedules read them).
    #[test]
    fn the_applied_remote_values_are_on_the_applied_line() {
        use nw_content::gameplay_config::{GameModes, ScheduleOverride};

        const APPLIED: &str = "message=remote config gameplay values applied";
        const NOT_BUILT: &str =
            "message=remote config gameplay values loaded for systems not built yet";
        const APPLIED_FIELDS: [&str; 3] = [
            "house_level_reqs=",
            "schedule_overrides=",
            "solo_dungeons=true",
        ];
        let gameplay = GameplayConfig {
            house_level_reqs: vec![15, 35],
            schedule_overrides: vec![ScheduleOverride {
                id: "Mammoth".to_owned(),
                start: "2026-02-17T17:00:00".to_owned(),
                end: "2026-02-24T17:00:00".to_owned(),
            }],
            game_modes: GameModes {
                easy_dungeon_testing: Some(true),
                ..GameModes::default()
            },
            ..GameplayConfig::default()
        };
        let lines = Arc::new(crate::log_lines::Lines::default());
        tracing::subscriber::with_default(Arc::clone(&lines), || log_gameplay(&gameplay));
        let taken = lines.taken();
        let line = |message: &str| {
            taken
                .iter()
                .find(|line| line.contains(message))
                .cloned()
                .unwrap_or_else(|| panic!("no line {message}: {taken:?}"))
        };
        let (applied, not_built) = (line(APPLIED), line(NOT_BUILT));
        for field in APPLIED_FIELDS {
            assert!(applied.contains(field), "{field} applied: {applied}");
            let name = field.split('=').next().expect("a name");
            assert!(
                !not_built.contains(&format!(" {name}=")),
                "{name} not built: {not_built}"
            );
        }
    }
}
