// SPDX-License-Identifier: AGPL-3.0-or-later
//! `serve`: reads the configuration and the world file, connects to the world database, Valkey
//! and NATS, and runs the loop until Ctrl-C.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use metrics_exporter_prometheus::PrometheusBuilder;
use nw_bus::{Bus, BusError};
use nw_common::config::ConfigError;
use nw_common::logging::{LoggingError, init_logging};
use nw_content::client_build::load_client_build;
use nw_content::container::ContainerError;
use nw_content::layout::{ContentLayout, LayoutError, MAP_CUT, content_dir};
use nw_content::map_cut::MapCutTable;
use nw_content::war_forts::WarForts;
use nw_db::{DbError, GLOBAL_MIGRATOR, WORLD_MIGRATOR, check_schema};
use nw_login::store::StoreError;
use nw_login::valkey::Valkey;
use nw_sim_core::map_cut::MapCut;
use nw_sim_core::{CellGrid, CellGridError, level_bounds};
use nw_world::WorldFile;

use crate::config::{DirectorConfig, DirectorConfigError, InstancesConfig, load_director_config};
use crate::instances::{InstanceSettings, LaunchSettings};
use crate::matchmaking::{MatchSettings, QueueRules};
use crate::server::{DirectorSettings, ServeError, serve as serve_loop};

/// Failure while starting or running `world-director`.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The configuration file is missing or not valid.
    #[error(transparent)]
    Config(#[from] DirectorConfigError),
    /// The client build file cannot be read.
    #[error("client build file: {0}")]
    ClientBuild(#[source] ConfigError),
    /// The world file cannot be read.
    #[error("world file: {0}")]
    WorldFile(#[from] ContainerError),
    /// The content folder does not open (its manifest names another build).
    #[error(transparent)]
    Content(#[from] LayoutError),
    /// The level has no size.
    #[error("cell grid: {0}")]
    Grid(#[from] CellGridError),
    /// The database password variable is missing or empty.
    #[error("environment variable {0} is not set")]
    MissingSecret(String),
    /// Logging could not start.
    #[error(transparent)]
    Logging(#[from] LoggingError),
    /// The async runtime could not start.
    #[error("runtime failed")]
    Runtime(#[source] std::io::Error),
    /// The world database cannot be reached.
    #[error("database connection failed")]
    Database(#[source] sqlx::Error),
    /// The world database schema is not current.
    #[error(transparent)]
    Schema(#[from] DbError),
    /// Valkey cannot be reached.
    #[error("Valkey connection failed")]
    Valkey(#[source] StoreError),
    /// NATS cannot be reached.
    #[error(transparent)]
    Bus(#[from] BusError),
    /// The loop failed.
    #[error(transparent)]
    Serve(#[from] ServeError),
    /// The Prometheus listener could not start.
    #[error("metrics listener failed: {0}")]
    Metrics(String),
}

/// Longest wait for a connection of the global database (the admin ranks).
const RANK_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(250);

/// Runs `world-director` until Ctrl-C.
///
/// # Errors
///
/// Returns [`RunError`] when the configuration, the world file, the start position, a secret,
/// the database, Valkey, NATS, or the loop fails.
pub fn serve(config_path: &Path) -> Result<(), RunError> {
    let config = load_director_config(config_path)?;
    let password = std::env::var(&config.world_database_password_env)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RunError::MissingSecret(config.world_database_password_env.clone()))?;
    let _log_flush = init_logging(&config.log_filter)?;
    let build = load_client_build(&config.client_build_config).map_err(RunError::ClientBuild)?;
    let layout = ContentLayout::open(content_dir(), &build)?;
    let world_file = WorldFile::load(&layout, &config.level)?;
    let settings = DirectorSettings {
        world_id: config.world_id,
        level: config.level.clone(),
        starts: config.starts(&world_file)?,
        cut: Arc::new(map_cut(&layout, &config, &world_file)?),
        switch_wait: Duration::from_secs(config.layers.switch_wait_s),
        block_moves: config.layers.block_moves(),
        admit_timeout: Duration::from_millis(config.admit_timeout_ms),
        takeover_timeout: Duration::from_millis(config.takeover_timeout_ms),
        chat_probation_hours: config.chat_probation_hours,
        heartbeat_interval: Duration::from_millis(config.heartbeat_interval_ms),
        heartbeat_misses: config.heartbeat_misses,
        instances: config.instances.as_ref().map(|instances| {
            let mut settings = instance_settings(instances, war_forts(&layout));
            settings.invasion_territories = invasion_territories(&layout);
            settings
        }),
    };
    // The heights are needed only for the start position.
    drop(world_file);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(RunError::Runtime)?
        .block_on(serve_async(config, password, settings))
}

/// The command that makes the file of the blocks.
const MAP_CUT_COMMAND: &str = "content-tool map-cut";

/// The blocks of the level of `config` from the content of `layout`. Without a usable file the
/// whole map is one block, which one sim of each layer runs: the log names the command that
/// makes the file.
fn map_cut(
    layout: &ContentLayout,
    config: &DirectorConfig,
    world_file: &WorldFile,
) -> Result<MapCut, RunError> {
    if config.cell_size_m.is_some() {
        tracing::warn!(
            "cell_size_m in the settings does nothing now: the map is cut by the file {}",
            MAP_CUT.0.file_name
        );
    }
    let bounds = level_bounds(&world_file.level);
    let size = (bounds.max_x, bounds.max_y);
    let read = MapCutTable::load(layout)
        .map_err(|error| error.to_string())
        .and_then(|table| {
            if table.level == config.level {
                MapCut::from_table(&table, size).map_err(|error| error.to_string())
            } else {
                Err(format!("it cuts the level {}", table.level))
            }
        });
    match read {
        Ok(cut) => {
            tracing::info!(blocks = cut.blocks().len(), "map blocks");
            Ok(cut)
        }
        Err(error) => {
            tracing::error!(
                %error,
                level = %config.level,
                "no usable cut of the map: the whole map is one block, so only ONE open-world \
                 sim of each layer gets a part of the map and the others get no players; make \
                 the file with `{MAP_CUT_COMMAND}` and start the director again"
            );
            let one_cell = CellGrid::of_level(&world_file.level, size.0.max(size.1))?;
            Ok(MapCut::whole(one_cell))
        }
    }
}

/// The forts of the territory wars of the content of `layout`; none (and so no war instance)
/// when the table is missing.
fn war_forts(layout: &ContentLayout) -> WarForts {
    match WarForts::load(layout) {
        Ok(forts) => {
            tracing::info!(forts = forts.len(), "war forts");
            forts
        }
        Err(error) => {
            tracing::warn!(%error, "no war forts table: no territory war gets an instance");
            WarForts::default()
        }
    }
}

/// The territories whose fort has an invasion in the content of `layout`; none (and so no
/// darkness and no invasion) when the table is missing.
fn invasion_territories(layout: &ContentLayout) -> std::collections::BTreeSet<u16> {
    match nw_content::invasion_forts::InvasionForts::load(layout) {
        Ok(forts) => {
            tracing::info!(forts = forts.len(), "invasion forts");
            forts.territories().collect()
        }
        Err(error) => {
            tracing::warn!(%error, "no invasion forts table: no territory gets an invasion");
            std::collections::BTreeSet::new()
        }
    }
}

/// The instance rules of the `[instances]` section, with the forts of the wars `war_forts`.
fn instance_settings(config: &InstancesConfig, war_forts: WarForts) -> InstanceSettings {
    InstanceSettings {
        empty_timeout: Duration::from_millis(config.empty_timeout_ms),
        open_timeout: Duration::from_millis(config.open_timeout_ms),
        group_timeout: Duration::from_millis(config.group_timeout_ms),
        launch: config.launch.as_ref().map(|launch| LaunchSettings {
            program: launch.program.clone(),
            args: launch.args.clone(),
            spare_per_level: launch.spare_per_level,
            max_sims: launch.max_sims,
            id_prefix: launch.id_prefix.clone(),
            forget_after: Duration::from_millis(launch.forget_after_ms),
            start_wait: Duration::from_millis(launch.start_wait_ms),
        }),
        queues: QueueRules {
            arena: MatchSettings::arena(
                config.arena.match_size,
                Duration::from_millis(config.arena.accept_timeout_ms),
            ),
            outpost_rush: MatchSettings::outpost_rush(
                config.outpost_rush.match_size,
                Duration::from_millis(config.outpost_rush.accept_timeout_ms),
            ),
            capture_the_flag: MatchSettings::capture_the_flag(
                config.capture_the_flag.match_size,
                Duration::from_millis(config.capture_the_flag.accept_timeout_ms),
            ),
            catacombs: MatchSettings::catacombs(
                Duration::from_millis(config.catacombs.accept_timeout_ms),
                Duration::from_millis(config.catacombs.fill_wait_ms),
            ),
            random_dungeon: MatchSettings::random_dungeon(
                config.random_dungeon.match_size,
                Duration::from_millis(config.random_dungeon.accept_timeout_ms),
            ),
        },
        war_forts,
        invasion_territories: std::collections::BTreeSet::new(),
    }
}

async fn serve_async(
    config: DirectorConfig,
    password: String,
    settings: DirectorSettings,
) -> Result<(), RunError> {
    let db = nw_db::connect(&config.world_database, &password)
        .await
        .map_err(RunError::Database)?;
    check_schema(&db, &WORLD_MIGRATOR).await?;
    let ranks = match &config.global_database {
        Some(global) => {
            let password = std::env::var(&global.password_env)
                .ok()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| RunError::MissingSecret(global.password_env.clone()))?;
            // Lazy: the admin ranks are optional, so a global database that is down at start
            // gives no GM rights instead of stopping the world.
            let pool = nw_db::connect_lazy(&global.database, &password, RANK_ACQUIRE_TIMEOUT)
                .map_err(RunError::Database)?;
            if let Err(error) = check_schema(&pool, &GLOBAL_MIGRATOR).await {
                tracing::warn!(%error, "global database not ready; no GM rights until it is");
            }
            Some(pool)
        }
        None => None,
    };
    let store = Valkey::connect(&config.valkey_url)
        .await
        .map_err(RunError::Valkey)?;
    let bus = Bus::connect(&config.nats_url).await?;
    PrometheusBuilder::new()
        .with_http_listener(config.metrics_listen)
        .install()
        .map_err(|error| RunError::Metrics(error.to_string()))?;
    // The trading post's orders are the world's; one director expires them for every sim.
    tokio::spawn(crate::trading_post::sweep_expired_orders(
        db.clone(),
        crate::trading_post::EXPIRY_SWEEP_INTERVAL,
    ));
    // The world's daily coin and item totals; one director checks them for every sim.
    tokio::spawn(crate::economy_check::check_economy(
        db.clone(),
        crate::economy_check::ECONOMY_CHECK_INTERVAL,
    ));
    tracing::info!(world = %config.world_id, level = %config.level, "serving");
    let shutdown = async {
        // A failed signal handler means the director runs until killed.
        let _ = nw_common::shutdown::stop_signal().await;
    };
    Ok(serve_loop(settings, bus, db, ranks, store, shutdown).await?)
}
