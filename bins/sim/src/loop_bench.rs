// SPDX-License-Identifier: AGPL-3.0-or-later
//! `sim loop-bench`: where the time of the loop thread goes on the real level, in this process
//! alone (no database, no bus). A crowd runs in one town and single players run at mob camps all
//! over the map, so many mobs are awake; every player's client sends its input records as the
//! game does. The world runs its ticks back to back, and the report gives the time of each part
//! of the loop thread's work per tick, in milliseconds. The same options give the same crowd and
//! the same camps, so two builds compare.

use std::path::Path;
use std::time::{Duration, Instant};

use nw_bus::{CellTable, ConnectionRef};
use nw_common::logging::init_logging;
use nw_messages::client_input::ClientInputMsg;
use nw_messages::{ClientControls, ClientKey, InputDevice, InputPosition, InputRecord};
use nw_sim_core::way_search::pool_threads;
use nw_sim_core::{CellGrid, Ground, MobState, Position, level_bounds};

use crate::config::{SimConfig, TICK_MS, load_sim_config};
use crate::offline::{OFFLINE_ENTITY, offline_admit, offline_gateway};
use crate::quest_walk::{START_MS, offline_slot, offline_world};
use crate::run::{LoadedLevel, RunError, load_level, resident_mb};
use crate::server::SERVER_EPOCH_UNIX_MS;
use crate::world::SimWorld;

/// The log filter of the benchmark: the world's own lines stay quiet.
const BENCH_LOG_FILTER: &str = "warn";
/// The Unix time the bench world starts at (2026-12-01, milliseconds).
const BENCH_UNIX_MS: u64 = 1_796_083_200_000;
/// Places of the crowd in one row, and the metres between two.
const CROWD_ROW: usize = 20;
const CROWD_SPACING_M: f32 = 3.0;
/// The least distance between two camps, in metres: each has its own awake mobs.
const CAMP_SPACING_M: f32 = 200.0;
/// How far above the highest ground a floor is looked for, in metres.
const FLOOR_SEARCH_M: f32 = 1_000.0;
/// The client's camera behind and above its body, in metres.
const CAMERA_BACK_M: f32 = 4.0;
const CAMERA_UP_M: f32 = 1.8;
/// The view of every bench client: north, a little down (yaw, pitch).
const VIEW: [f32; 2] = [0.0, 0.3];
/// Ticks before the measure: the players spawn and the mobs near them wake.
const WARM_UP_TICKS: u64 = 60;
const MS_PER_SECOND: f64 = 1_000.0;
/// The share of the ticks below the high value of the report.
const HIGH_SHARE: f64 = 0.99;

/// The bench stops itself above this resident memory, in MB: the open world loads into about
/// 2,500 MB, and a run that grows far above that would take the whole PC down.
const MAX_RESIDENT_MB: u64 = 8_192;

/// What a run measures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BenchLoad {
    /// Players in the town.
    pub town_players: u32,
    /// Where the town is: east and north, in metres.
    pub town: [f32; 2],
    /// Players at mob camps, one at each.
    pub camp_players: u32,
    /// The camp of the first of them, in the order of the level: a few players at a time can
    /// visit every camp.
    pub first_camp: u32,
    /// Layers in the process. The crowd is on the first; the others stand with the mobs of the
    /// whole map and show what one more layer takes.
    pub layers: u32,
    /// Ticks measured.
    pub ticks: u32,
}

/// One part of the loop thread's work.
#[derive(Debug, Clone, Copy)]
enum Part {
    Inputs,
    Ghosts,
    Mobs,
    Gameplay,
    Cards,
    Bundles,
    Tick,
    Half,
}

impl Part {
    const ALL: [(Self, &'static str); 8] = [
        (Self::Inputs, "inputs"),
        (Self::Ghosts, "tick: ghosts"),
        (Self::Mobs, "tick: mobs"),
        (Self::Gameplay, "tick: gameplay"),
        (Self::Cards, "tick: cards"),
        (Self::Bundles, "tick: bundles"),
        (Self::Tick, "tick, all parts"),
        (Self::Half, "half tick"),
    ];
}

/// The seconds of each part in every measured tick.
#[derive(Debug, Default)]
struct Samples([Vec<f64>; Part::ALL.len()]);

impl Samples {
    fn add(&mut self, part: Part, seconds: f64) {
        self.0[part as usize].push(seconds);
    }

    /// The mean and the high value ([`HIGH_SHARE`]) of `part`, in milliseconds.
    fn mean_and_high_ms(&self, part: Part) -> (f64, f64) {
        let mut sorted = self.0[part as usize].clone();
        if sorted.is_empty() {
            return (0.0, 0.0);
        }
        sorted.sort_by(f64::total_cmp);
        let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
        // The share is below 1, so the index is below the length.
        let high = sorted[(sorted.len() as f64 * HIGH_SHARE) as usize];
        (mean * MS_PER_SECOND, high * MS_PER_SECOND)
    }
}

/// One bench client: its connection, where its body is and its last record.
struct Client {
    connection: ConnectionRef,
    at: Position,
    last: Option<InputRecord>,
}

/// Runs the level of the sim configuration at `config_path` under `load` and prints the time of
/// each part.
///
/// # Errors
///
/// Returns [`RunError`] when the configuration or the level data cannot be read, or the world
/// refuses the bench's players.
#[allow(clippy::print_stdout, reason = "the report of a command line tool")]
pub fn run(config_path: &Path, load: &BenchLoad) -> Result<(), RunError> {
    let config = SimConfig {
        max_players: load.town_players.saturating_add(load.camp_players),
        ..load_sim_config(config_path)?
    };
    let _log_flush = init_logging(BENCH_LOG_FILTER)?;
    crate::tick_pool::start(config.tick_threads()).map_err(RunError::TickPool)?;
    let level = load_level(&config, &nw_content::layout::content_dir())?;
    report_memory("the level")?;
    let layers = load.layers.max(1);
    let path_threads = pool_threads(config.tick_threads(), layers as usize);
    let make_layer = |number: u32| -> Result<SimWorld, RunError> {
        // The mobs walk and search their ways as on a live sim.
        let mut world = offline_world(&config, &level, config.mob_walk_map)?;
        world
            .search_paths_off_tick(path_threads)
            .map_err(RunError::Runtime)?;
        own_every_cell(&mut world, &level)?;
        report_memory(&format!("layer {number} with the mobs of the whole map"))?;
        Ok(world)
    };
    let mut world = make_layer(1)?;
    let _others = (2..=layers)
        .map(make_layer)
        .collect::<Result<Vec<_>, _>>()?;
    let mut clients = admit_players(&mut world, &level, load)?;
    report_memory("the players")?;
    let (samples, members) = measure(&mut world, &mut clients, u64::from(load.ticks))?;
    report_memory("the ticks")?;
    println!(
        "{} town players, {} camp players, {} mobs awake, {} helper threads, {} ticks, {} bundle members a tick",
        load.town_players,
        load.camp_players,
        world
            .mob_counts()
            .iter()
            .filter(|(state, _)| *state != MobState::Asleep)
            .map(|(_, mobs)| mobs)
            .sum::<usize>(),
        config.tick_threads(),
        load.ticks,
        members / u64::from(load.ticks).max(1),
    );
    println!("{:<18}{:>10}{:>10}", "part", "mean ms", "p99 ms");
    for (part, name) in Part::ALL {
        let (mean, high) = samples.mean_and_high_ms(part);
        println!("{name:<18}{mean:>10.2}{high:>10.2}");
    }
    Ok(())
}

/// The resident memory after `step`, in MB.
///
/// # Errors
///
/// Returns [`RunError::Bench`] above [`MAX_RESIDENT_MB`].
fn check_memory(step: &str) -> Result<u64, RunError> {
    let resident = resident_mb().unwrap_or_default();
    if resident > MAX_RESIDENT_MB {
        return Err(RunError::Bench(format!(
            "{resident} MB of memory after {step}; the bench stops above {MAX_RESIDENT_MB} MB"
        )));
    }
    Ok(resident)
}

/// Prints the resident memory after `step` ([`check_memory`]).
#[allow(clippy::print_stdout, reason = "the report of a command line tool")]
fn report_memory(step: &str) -> Result<(), RunError> {
    println!("{:>6} MB after {step}", check_memory(step)?);
    Ok(())
}

/// Gives `world` every cell of its level, so its mobs stand.
fn own_every_cell(world: &mut SimWorld, level: &LoadedLevel) -> Result<(), RunError> {
    let bounds = level_bounds(&level.ground.terrain().level);
    let whole = bounds.max_x.max(bounds.max_y);
    let grid =
        CellGrid::new(bounds.max_x, bounds.max_y, whole).map_err(|error| bench_error(&error))?;
    let table = CellTable::one_sim(offline_slot()?, (grid.columns(), grid.rows()), whole);
    world
        .set_table(&table)
        .map_err(|error| bench_error(&error))?;
    Ok(())
}

fn bench_error(error: &dyn std::fmt::Display) -> RunError {
    RunError::Bench(error.to_string())
}

/// Admits the players of `load`: the crowd in the town, the others at camps.
fn admit_players(
    world: &mut SimWorld,
    level: &LoadedLevel,
    load: &BenchLoad,
) -> Result<Vec<Client>, RunError> {
    let crowd = (0..load.town_players as usize).map(|index| {
        [
            load.town[0] + (index % CROWD_ROW) as f32 * CROWD_SPACING_M,
            load.town[1] + (index / CROWD_ROW) as f32 * CROWD_SPACING_M,
            FLOOR_SEARCH_M,
        ]
    });
    let first_camp = load.first_camp as usize;
    let camps = camps(level, first_camp + load.camp_players as usize);
    let places = crowd.chain(camps.into_iter().skip(first_camp));
    let gateway = offline_gateway()?;
    let mut clients = Vec::new();
    for ([x, y, over], entity) in places.zip(OFFLINE_ENTITY..) {
        let z = level.ground.floor_at(x, y, over).unwrap_or_default();
        let at = Position { x, y, z };
        let connection = ConnectionRef {
            gateway: gateway.clone(),
            connection: entity,
        };
        let admit = offline_admit(connection.clone(), entity, at);
        world
            .admit(&admit, START_MS, server_ms(START_MS))
            .map_err(|error| bench_error(&error))?;
        clients.push(Client {
            connection,
            at,
            last: None,
        });
        check_memory(&format!("player {}", clients.len()))?;
    }
    Ok(clients)
}

/// The places of `count` mob camps: spawns of the level in its order, each at least
/// [`CAMP_SPACING_M`] from the others. the height too: a camp can be in a cave
fn camps(level: &LoadedLevel, count: usize) -> Vec<[f32; 3]> {
    let mut camps: Vec<[f32; 3]> = Vec::with_capacity(count);
    for spawn in &level.ground.terrain().vitals {
        if camps.len() == count {
            break;
        }
        let [x, y, z] = spawn.position;
        if camps
            .iter()
            .all(|camp| (camp[0] - x).hypot(camp[1] - y) >= CAMP_SPACING_M)
        {
            camps.push([x, y, z]);
        }
    }
    camps
}

const fn server_ms(now_ms: u64) -> u64 {
    BENCH_UNIX_MS + now_ms - START_MS - SERVER_EPOCH_UNIX_MS
}

/// Runs the warm-up and `ticks` measured ticks; returns the times and the bundle members sent.
fn measure(
    world: &mut SimWorld,
    clients: &mut [Client],
    ticks: u64,
) -> Result<(Samples, u64), RunError> {
    let still = ClientControls::new(InputDevice::Keys);
    let forward = still.clone().with_keys(&[ClientKey::Forward]);
    let frame_s = Duration::from_millis(TICK_MS).as_secs_f32();
    let mut samples = Samples::default();
    let mut members = 0;
    for tick in 1..=WARM_UP_TICKS + ticks {
        let now_ms = START_MS + tick * TICK_MS;
        let measured = tick > WARM_UP_TICKS;
        // The input counter of the client wraps, as the game's 16-bit one does.
        let counter = tick as u16;
        let mut sent = Vec::with_capacity(clients.len());
        for client in clients.iter_mut() {
            let camera = InputPosition::from_metres(
                client.at.x,
                client.at.y - CAMERA_BACK_M,
                client.at.z + CAMERA_UP_M,
            )
            .ok_or_else(|| bench_error(&"a player left the map"))?;
            let before = if client.last.is_some() {
                &forward
            } else {
                &still
            };
            let record = InputRecord::frame(counter, frame_s, VIEW, camera, &forward, before);
            let records: Vec<InputRecord> = std::iter::once(record.clone())
                .chain(client.last.replace(record))
                .collect();
            sent.push(ClientInputMsg {
                records,
                ..ClientInputMsg::default()
            });
        }
        let at_once = world.inputs_at_once();
        let inputs_started = Instant::now();
        for (clients, sent) in clients.chunks_mut(at_once).zip(sent.chunks(at_once)) {
            let inputs: Vec<_> = clients
                .iter()
                .zip(sent)
                .map(|(client, input)| (&client.connection, input))
                .collect();
            let outcomes = world.client_inputs(&inputs, now_ms);
            for (client, outcome) in clients.iter_mut().zip(outcomes) {
                if let Some((_, next)) = outcome.moved {
                    client.at = next;
                }
            }
            if !measured {
                check_memory(&format!("the inputs of tick {tick}"))?;
            }
        }
        let inputs = inputs_started.elapsed();
        let tick_started = Instant::now();
        let output = world
            .tick(now_ms, server_ms(now_ms))
            .map_err(|error| bench_error(&error))?;
        let whole = tick_started.elapsed();
        let half_started = Instant::now();
        let half = world
            .states_now(now_ms + TICK_MS / 2)
            .map_err(|error| bench_error(&error))?;
        let half_took = half_started.elapsed();
        drop(half);
        check_memory(&format!("tick {tick}"))?;
        if measured {
            let parts = &output.parts;
            samples.add(Part::Inputs, inputs.as_secs_f64());
            samples.add(Part::Ghosts, parts.ghosts);
            samples.add(Part::Mobs, parts.mobs);
            samples.add(Part::Gameplay, parts.gameplay);
            samples.add(Part::Cards, parts.cards);
            samples.add(Part::Bundles, parts.bundles);
            samples.add(Part::Tick, whole.as_secs_f64());
            samples.add(Part::Half, half_took.as_secs_f64());
            members += output.bundle_members;
        } else {
            for client in clients.iter() {
                world.heard_from(&client.connection);
            }
        }
    }
    Ok((samples, members))
}
