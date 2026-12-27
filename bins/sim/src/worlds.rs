// SPDX-License-Identifier: AGPL-3.0-or-later
//! The worlds of a sim process: one for each layer it runs ([`SimConfig::worlds`]).
//!
//! Each world has its own loop on a thread of its own, its own id on the bus and its own state;
//! to the director it is one more sim. What does not change is there once and shared: the level's
//! solids, the content, the database pools, the bus connection and the kept tick threads. The
//! states that a harvest puts the solids in, and the walk map over them, are each world's own.
//!
//! A world that ends with an error or a panic takes no other with it: it starts again after
//! [`RESTART_PAUSE`], and the director brings its players to another layer. In a process with one
//! world the process ends with the error, so its keeper starts it again.

use std::sync::Arc;
use std::time::Duration;

use nw_bus::Bus;
use nw_common::logging::PLAY_TARGET;
use nw_sim_core::{Ground, StandingSolids, StatedGround};
use nw_world::collision_index::EntityStates;
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;

use crate::combat::CombatSettings;
use crate::config::SimConfig;
use crate::run::RunError;
use crate::server::{Databases, LoopSettings, serve};
use crate::world::WorldSettings;
use crate::world_scope::{MetricsPage, WorldScope};

/// The wait before a world that ended with an error starts again (our choice: the director has
/// dropped the one before by then).
const RESTART_PAUSE: Duration = Duration::from_secs(5);
/// The stack of a world's loop thread: that of a main thread, which the loop had when it was the
/// only one.
const LOOP_STACK_BYTES: usize = 8 * 1024 * 1024;

/// What one world stands on ([`crate::run::LoadedLevel::world_ground`]).
pub struct WorldGround {
    /// The players' ground of the level.
    pub ground: Arc<dyn Ground + Send + Sync>,
    /// The mobs' ground of the level.
    pub mob_ground: Arc<dyn Ground + Send + Sync>,
    /// The placed solids that stand in the mobs' ground.
    pub mob_solids: Arc<StandingSolids>,
    /// The states that the stated solids of both grounds stand by.
    pub entity_states: Arc<EntityStates>,
    /// The players' ground as one player's own is made from it; `None` for a ground without
    /// stated solids.
    pub stated_ground: Option<Arc<dyn StatedGround + Send + Sync>>,
}

/// What the worlds of a process share.
pub struct Shared {
    /// The database pools.
    pub databases: Databases,
    /// The bus connection.
    pub bus: Bus,
    /// The metrics page.
    pub page: MetricsPage,
    /// The loop settings: each world takes them with its own name, layer, dice and trace file.
    pub settings: LoopSettings,
    /// Makes the ground of a world each time one starts.
    pub ground: Box<dyn Fn() -> WorldGround + Send + Sync>,
}

impl Shared {
    /// The loop settings of the world of `config`.
    fn settings_of(&self, config: &SimConfig) -> LoopSettings {
        let settings = self.settings.clone();
        LoopSettings {
            sim_id: config.sim_id.clone(),
            world: WorldSettings {
                layer: config.layer(),
                ..settings.world
            },
            combat: CombatSettings {
                seed: config.dice_seed(),
                ..settings.combat
            },
            tail_trace: config.tail_trace.clone(),
            ..settings
        }
    }
}

/// Runs the world of each of `worlds` until `stop` turns true; then each saves its players and
/// ends.
///
/// # Errors
///
/// Returns the [`RunError`] of the only world of the process.
pub async fn serve_worlds(
    worlds: Vec<SimConfig>,
    shared: Shared,
    stop: &watch::Receiver<bool>,
) -> Result<(), RunError> {
    let alone = worlds.len() == 1;
    let shared = Arc::new(shared);
    let mut running = JoinSet::new();
    for config in worlds {
        running.spawn(keep_world(
            Arc::new(config),
            Arc::clone(&shared),
            stop.clone(),
            alone,
        ));
    }
    while let Some(ended) = running.join_next().await {
        ended.unwrap_or(Err(RunError::WorldEnded))?;
    }
    Ok(())
}

/// Runs the world of `config`, again after each failure when it is not `alone`.
async fn keep_world(
    config: Arc<SimConfig>,
    shared: Arc<Shared>,
    stop: watch::Receiver<bool>,
    alone: bool,
) -> Result<(), RunError> {
    loop {
        let Err(error) = run_world(&config, &shared, stop.clone(), alone).await else {
            return Ok(());
        };
        if alone {
            return Err(error);
        }
        tracing::error!(sim = %config.sim_id, %error, "a layer ended; it starts again");
        tokio::select! {
            () = tokio::time::sleep(RESTART_PAUSE) => {}
            () = told_to_stop(stop.clone()) => return Ok(()),
        }
    }
}

/// Runs the world of `config` once, on a thread of its own.
async fn run_world(
    config: &Arc<SimConfig>,
    shared: &Arc<Shared>,
    stop: watch::Receiver<bool>,
    alone: bool,
) -> Result<(), RunError> {
    let (config, shared) = (Arc::clone(config), Arc::clone(shared));
    let runtime = Handle::current();
    let (result, ended) = oneshot::channel();
    std::thread::Builder::new()
        .name(config.sim_id.to_string())
        .stack_size(LOOP_STACK_BYTES)
        .spawn(move || {
            // The lines of the log and the play log name the sim when several write them.
            let _span = (!alone).then(|| {
                tracing::info_span!(target: PLAY_TARGET, "sim", id = %config.sim_id).entered()
            });
            let scope = WorldScope::new(config.layer(), Arc::clone(&shared.page));
            let served = scope.enter(|| {
                runtime.block_on(serve(
                    shared.settings_of(&config),
                    (shared.ground)(),
                    shared.bus.clone(),
                    shared.databases.clone(),
                    told_to_stop(stop),
                ))
            });
            // The keeper waits for it; at the end of the process nobody does.
            let _ = result.send(served.map_err(RunError::from));
        })
        .map_err(RunError::Runtime)?;
    // The thread drops the sender without an answer when it panics.
    ended.await.unwrap_or(Err(RunError::WorldEnded))
}

/// Returns when `stop` turns true; never when nobody can turn it any more.
async fn told_to_stop(mut stop: watch::Receiver<bool>) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}
