// SPDX-License-Identifier: AGPL-3.0-or-later
//! The exit tests without the game (`infra` feature), on the real PostgreSQL, Valkey and NATS:
//!
//! - M3 (M3 spec section 12): the test client logs in over HTTP through the `edge-http` routes,
//!   waits in the queue, and registers with the gateway over UDP. The same token is refused the
//!   second time.
//! - M4 (M4 spec section 1.2, criteria 3.1 to 3.5) through M5 (M5 spec section 13):
//!   `world-director` and two `sim` processes serve the world over NATS. Two clients are in the
//!   world together as light bots (`client-bot`) and see each other; the first walks across
//!   the border of the two sims and back with the forward key, which the second sees, and a
//!   client that logs in again appears at its saved position. A client of a sim that stops goes
//!   on, connected, on the other sim. The sim's own tests refuse a far move; a light bot sends
//!   only the client's keys, never a place.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use client_bot::body::{Body, Steady};
use client_bot::brain::steer;
use nw_bus::test_support::test_bus;
use nw_bus::{
    BusId, CellTable, GatewayOutput, LayerId, LayerWish, OutputBatch, SimHeartbeat, subject,
};
use nw_common::time::{unix_ms, unix_seconds};
use nw_content::map_cut::MapBlock;
use nw_db::test_db::with_test_schema;
use nw_db::{
    GLOBAL_MIGRATOR, NewCharacter, PgPool, SavedPosition, WORLD_MIGRATOR, character_position,
    insert_character, save_character_position,
};
use nw_login::config::load_edge_config;
use nw_login::install_crypto_provider;
use nw_login::queue::{EntryRecord, QueueStore};
use nw_login::test_support::{edge_app, test_valkey_url};
use nw_login::valkey::Valkey;
use nw_messages::{ClientControls, InputDevice, InputHead, WorldPosition};
use nw_reflect::{LoginToken, REGISTRATION_STATUS_AUTHORIZED, REGISTRATION_STATUS_REFUSED};
use nw_rep_client::login::{CHARACTER_CREATION_PARAMS, WalkSettings, login_token, walk};
use nw_rep_client::rep::RepClient;
use nw_rep_client::udp::{Hold, RepOutcome, run_rep, run_rep_with};
use nw_sim_core::map_cut::MapCut;
use nw_sim_core::test_support::NoGround;
use nw_sim_core::{CellGrid, Position};
use sim::combat::test_support::test_data;
use sim::config::{SimConfig, load_sim_config};
use sim::server::{Databases, LoopSettings, serve as serve_sim};
use sim::world_scope::{MetricsPage, WorldScope, follow};
use sim::worlds::{Shared, WorldGround, serve_worlds};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;
use world_director::server::{DirectorSettings, serve as serve_director};

use crate::events::EventReceiver;
use crate::registration::{Admission, Refusal};
use crate::server::tests::{
    HOLD, LIMITS, VERSION, WAIT, accepting, client, spawn_gateway, spawn_workers,
};
use crate::workers::worker_of;
use crate::world::{BusWorld, World, WorldEvent, WorldLinkSettings};

mod layers;

const EDGE_CONFIG: &str = "../../config/edge.toml";
const LOOPBACK: &str = "127.0.0.1:0";
const PASSWORD: &str = "password-ok";
const CHARACTER_NAME: &str = "Gateway";
const FIRST_CHARACTER_NAME: &str = "Pairone";
const SECOND_CHARACTER_NAME: &str = "Pairtwo";
/// Each run makes new accounts: a prefix and 12 random hex digits.
const ACCOUNT_PREFIX: &str = "e2e";
const ACCOUNT_RANDOM_DIGITS: usize = 12;
const LEVEL: &str = "newworld_vitaeeterna";
/// The sea height of that level (`terrain.json` `oceanLevel`).
const OCEAN_LEVEL_M: f32 = 40.0;
const SIM_CONFIG: &str = "../../config/sim.toml";
const LEVEL_M: f32 = 14_336.0;
const CELL_M: f32 = 2048.0;
/// The columns of the west block of the test map; the east block has the others.
const WEST_COLUMNS: usize = 3;
/// The border between the two blocks.
const BORDER_X: f32 = WEST_COLUMNS as f32 * CELL_M;
/// Where new characters appear: west of the border by more than the handoff margin.
const START: Position = Position {
    x: BORDER_X - 6.0,
    y: 7305.9,
    z: 170.0,
};
/// Below the gateway's join timeout.
const ADMIT_TIMEOUT: Duration = Duration::from_secs(1);
/// With the admit timeout, below the gateway's join timeout.
const TAKEOVER_TIMEOUT: Duration = Duration::from_millis(500);
/// No account of these tests waits for global and trade chat.
const NO_CHAT_PROBATION_HOURS: u32 = 0;
/// A saved position away from the start, inside the interest radius.
const SAVED_OFFSET_M: f32 = 25.0;
const SAVE_INTERVAL: Duration = Duration::from_secs(10);
const HEARTBEAT: Duration = Duration::from_millis(200);
const HEARTBEAT_MISSES: u32 = 3;
const JOIN_TIMEOUT: Duration = Duration::from_secs(2);
const SIM_NAMES: [&str; 2] = ["sim-a", "sim-b"];
/// One layer with two sims, one for each block. Which one has the west block depends on the order
/// of their first heartbeats ([`Servers::at_start`]).
const ONE_LAYER: Setup = Setup::Sims(&[(SIM_NAMES[0], 1), (SIM_NAMES[1], 1)]);
/// The `mob_id_block` of the first sim; each next sim takes the next block, as the director
/// gives cells only to the first of two open-map sims with one block.
const FIRST_MOB_ID_BLOCK: u16 = 1;
/// Gateway workers of the end-to-end stack (M5 load spec section 3).
const GATEWAY_WORKERS: usize = 2;
/// Resumes in flight of the end-to-end gateway.
const RESUMES_IN_FLIGHT: usize = 64;
/// Time in the world per session: the own card (1 s after the login), the walk of 28 m at the
/// run the server gives the forward key, and many bundles at 30 Hz after it.
const PAIR_HOLD: Duration = Duration::from_secs(15);
/// Time in the world of the last check: the sim sends the own spawn card 1 s after a login (its
/// `OWN_CARD_DELAY_MS`), and the own position comes with that card.
const SHORT_HOLD: Duration = Duration::from_secs(2);
/// The walk: 14 m east, past the border and the margin, and back.
const ROUTE_M: [[f32; 2]; 2] = [[14.0, 0.0], [0.0, 0.0]];
/// A player this near is in view.
const NEAR_M: f32 = 50.0;
/// How near a walk target counts as reached: a little more than one frame of a run.
const ARRIVE_M: f32 = 0.5;
/// One handoff east, one back.
const HANDOFFS: usize = 2;
/// Time in the world of the client whose sim stops.
const STOP_HOLD: Duration = Duration::from_secs(5);
/// When its sim stops, after its registration.
const STOP_AFTER: Duration = Duration::from_millis(1500);
/// The client moves this long after its registration: after the silence window and the resume.
const RESUMED_AFTER: Duration = Duration::from_millis(3500);
/// The move after the resume, east of the start.
const RESUME_STEP_M: f32 = 1.0;
/// M4 spec section 1.2 criterion 3.3.
const PATH_TOLERANCE_M: f32 = 1.0;
/// M4 spec section 1.2 criterion 3.5.
const TOLERANCE_M: f32 = 0.1;
const NO_YAW: f32 = 0.0;
/// Free player slots of the test world: more than the tests use.
const FREE_SLOTS: u32 = 100;
/// The slot count outlives every test.
const FREE_SLOTS_TTL_MS: u64 = 600_000;

/// `edge-http` on a loopback port, for one world and one gateway.
struct Edge {
    http: reqwest::Client,
    login_url: String,
    game_url: String,
}

impl Edge {
    async fn start(
        global: &PgPool,
        world_pool: &PgPool,
        valkey: Valkey,
        world_id: Uuid,
        gateway: SocketAddr,
    ) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(EDGE_CONFIG);
        let mut config = load_edge_config(&path).expect("edge config");
        config.worlds[0].id = world_id;
        config.worlds[0].rep_address = gateway.to_string();
        let config = Arc::new(config);
        valkey
            .set_free_slots(world_id, FREE_SLOTS, FREE_SLOTS_TTL_MS)
            .await
            .expect("free slots");
        let app = edge_app(Arc::clone(&config), global, world_pool, valkey);
        let listener = TcpListener::bind(LOOPBACK).await.expect("bind HTTP");
        let http_address = listener.local_addr().expect("HTTP address");
        tokio::spawn(async move { axum::serve(listener, app).await });
        let login_host = config.login_host();
        let game_host = config.game_host();
        let http = reqwest::Client::builder()
            .resolve(&login_host, http_address)
            .resolve(&game_host, http_address)
            .build()
            .expect("HTTP client");
        let port = http_address.port();
        Self {
            http,
            login_url: format!("http://{login_host}:{port}"),
            game_url: format!("http://{game_host}:{port}"),
        }
    }

    /// The settings of a new account with one character.
    fn new_account(&self, character_name: &str) -> WalkSettings {
        let random = Uuid::new_v4().simple().to_string();
        WalkSettings {
            login_url: self.login_url.clone(),
            game_url: self.game_url.clone(),
            account: format!("{ACCOUNT_PREFIX}{}", &random[..ACCOUNT_RANDOM_DIGITS]),
            password: PASSWORD.to_owned(),
            character_name: character_name.to_owned(),
            creation_params: CHARACTER_CREATION_PARAMS.to_owned(),
        }
    }
}

/// Runs `test` with migrated global and world schemas.
async fn with_schemas(test: impl AsyncFnOnce(&PgPool, &PgPool)) {
    install_crypto_provider();
    with_test_schema(async |global| {
        GLOBAL_MIGRATOR.run(global).await.expect("migrate global");
        with_test_schema(async |world| {
            WORLD_MIGRATOR.run(world).await.expect("migrate world");
            test(global, world).await;
        })
        .await;
    })
    .await;
}

async fn valkey() -> Valkey {
    Valkey::connect(&test_valkey_url())
        .await
        .expect("connect to Valkey")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_logs_in_and_registers_with_the_gateway_once() {
    with_schemas(async |global, world_pool| {
        // A new world id keeps this run's queue apart from other runs in the shared Valkey.
        let world_id = Uuid::new_v4();
        let valkey = valkey().await;
        let (world, events) = accepting();
        let gateway = spawn_gateway(valkey.clone(), world_id, LIMITS, world, events).await;
        let edge = Edge::start(global, world_pool, valkey, world_id, gateway).await;
        let admission = walk(&edge.http, &edge.new_account(CHARACTER_NAME), |_| {})
            .await
            .expect("walk");
        assert_eq!(admission.rep_address, gateway);

        let token = login_token(&admission.token);
        let outcome = run_rep(gateway, client(token.clone()), Hold::For(HOLD), WAIT)
            .await
            .expect("register");
        assert_eq!(outcome.status, Some(REGISTRATION_STATUS_AUTHORIZED));
        assert_eq!(outcome.server_version.as_deref(), Some(VERSION));
        assert!(outcome.pings > 0);
        let again = run_rep(gateway, client(token), Hold::For(HOLD), WAIT)
            .await
            .expect("register again");
        assert_eq!(again.status, Some(REGISTRATION_STATUS_REFUSED));
    })
    .await;
}

/// The committed `config/sim.toml`.
fn sim_config() -> SimConfig {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(SIM_CONFIG);
    load_sim_config(&path).expect("sim config")
}

/// The sims of a test world.
#[derive(Clone, Copy)]
enum Setup {
    /// Sims with a layer each, as programs of their own.
    Sims(&'static [(&'static str, u16)]),
    /// One program that runs a world for each of these layers.
    OneProgram(&'static [u16]),
}

impl Setup {
    /// How many sims the director sees.
    const fn count(self) -> usize {
        match self {
            Self::Sims(sims) => sims.len(),
            Self::OneProgram(layers) => layers.len(),
        }
    }
}

/// The map of the tests in two blocks, west and east of [`BORDER_X`].
fn test_cut() -> MapCut {
    let grid = CellGrid::new(LEVEL_M, LEVEL_M, CELL_M).expect("grid");
    let cells = (0..grid.cell_count())
        .map(|cell| u16::from(cell % grid.columns() as usize >= WEST_COLUMNS))
        .collect();
    let block = MapBlock {
        weight: 1,
        ..MapBlock::default()
    };
    MapCut::new(grid, cells, vec![block.clone(), block]).expect("cut")
}

/// The servers of an end-to-end world: the director, the sims of a [`Setup`], and the world link
/// of a gateway with `GATEWAY_WORKERS` workers.
struct Servers {
    /// Each stops as a crash would.
    sims: Vec<JoinHandle<()>>,
    /// The one of `sims` that runs the start on layer 1.
    at_start: usize,
    routes: nw_bus::Subscription<OutputBatch>,
    world: BusWorld,
    events: Vec<EventReceiver>,
    world_id: Uuid,
}

impl Servers {
    /// The servers with the sims of `setup`, of which each takes `max_players` on a layer.
    async fn start(
        global: &PgPool,
        world_pool: &PgPool,
        (setup, max_players): (Setup, u32),
    ) -> Self {
        let world_id = Uuid::new_v4();
        let unique = Uuid::new_v4().simple().to_string();
        let bus = test_bus().await;
        let mut tables = bus
            .subscribe::<CellTable>(subject::director_table(world_id))
            .await
            .expect("tables");
        let gateway_id = BusId::try_from(format!("gw-{unique}")).expect("id");
        let routes = bus
            .subscribe::<OutputBatch>(subject::gateway_output(world_id, &gateway_id))
            .await
            .expect("outputs");
        bus.flush().await.expect("flush");
        let director = DirectorSettings {
            world_id,
            level: LEVEL.to_owned(),
            starts: vec![START],
            cut: Arc::new(test_cut()),
            switch_wait: Duration::ZERO,
            block_moves: None,
            admit_timeout: ADMIT_TIMEOUT,
            takeover_timeout: TAKEOVER_TIMEOUT,
            chat_probation_hours: NO_CHAT_PROBATION_HOURS,
            heartbeat_interval: HEARTBEAT,
            heartbeat_misses: HEARTBEAT_MISSES,
            instances: None,
        };
        tokio::spawn(serve_director(
            director,
            test_bus().await,
            world_pool.clone(),
            None,
            valkey().await,
            std::future::pending(),
        ));
        let programs: Vec<(&str, &[u16])> = match setup {
            Setup::Sims(sims) => sims
                .iter()
                .map(|(name, layer)| (*name, std::slice::from_ref(layer)))
                .collect(),
            Setup::OneProgram(layers) => vec![(SIM_NAMES[0], layers)],
        };
        // A sim makes the players' script at its start, before its worlds run.
        sim::combat::test_support::test_scripts()
            .template()
            .expect("the players' script");
        let mut sims = Vec::new();
        let mut sim_ids = Vec::new();
        for ((name, layers), mob_id_block) in programs.into_iter().zip(FIRST_MOB_ID_BLOCK..) {
            let config = SimConfig {
                sim_id: BusId::try_from(format!("{name}-{unique}")).expect("id"),
                world_id,
                mob_id_block,
                max_players,
                layers: layers.iter().map(|layer| layer_id(*layer)).collect(),
                ..sim_config()
            };
            sims.push(start_sim(&config, global, world_pool).await);
            sim_ids.push(config.sim_id);
        }
        let all = async {
            loop {
                let table = tables.next().await.expect("open").expect("decode").message;
                if table.sims.len() == setup.count() {
                    return table;
                }
            }
        };
        let table = tokio::time::timeout(WAIT, all)
            .await
            .expect("every sim in the table");
        let start = table
            .sim_at(LayerId::FIRST, START.into())
            .expect("a sim at the start");
        // A program with several layers adds the layer to the id of each of its worlds.
        let at_start = sim_ids
            .iter()
            .position(|id| start.id.as_str().starts_with(id.as_str()))
            .expect("one of the sims");
        let (world, events) = BusWorld::start(
            test_bus().await,
            WorldLinkSettings {
                world_id,
                gateway_id,
                join_timeout: JOIN_TIMEOUT,
                heartbeat_interval: HEARTBEAT,
                max_resumes_in_flight: RESUMES_IN_FLIGHT,
            },
            GATEWAY_WORKERS,
        )
        .await
        .expect("world link");
        Self {
            sims,
            at_start,
            routes,
            world,
            events,
            world_id,
        }
    }
}

/// The world of an end-to-end test: [`Servers`] and the gateway behind the edge routes.
struct Stack {
    edge: Edge,
    gateway: SocketAddr,
    sims: Vec<JoinHandle<()>>,
    /// The one of `sims` that runs the start.
    at_start: usize,
    routes: nw_bus::Subscription<OutputBatch>,
}

impl Stack {
    async fn start(global: &PgPool, world_pool: &PgPool, setup: Setup) -> Self {
        let servers = Servers::start(global, world_pool, (setup, FREE_SLOTS)).await;
        let valkey = valkey().await;
        let gateway = spawn_workers(
            valkey.clone(),
            servers.world_id,
            LIMITS,
            servers.world,
            servers.events,
        )
        .await;
        let edge = Edge::start(global, world_pool, valkey, servers.world_id, gateway).await;
        Self {
            edge,
            gateway,
            sims: servers.sims,
            at_start: servers.at_start,
            routes: servers.routes,
        }
    }

    /// The sims that sent server messages to the gateway so far, in order and without repeats
    /// that follow each other.
    async fn senders(&mut self) -> Vec<BusId> {
        let mut senders = Vec::new();
        while let Ok(Some(Ok(batch))) = tokio::time::timeout(SHORT_HOLD, self.routes.next()).await {
            let messages = batch
                .message
                .outputs
                .iter()
                .any(|output| matches!(output, GatewayOutput::ServerMessages { .. }));
            if messages && senders.last() != Some(&batch.message.sim) {
                senders.push(batch.message.sim);
            }
        }
        senders
    }

    /// Whether a sim whose id starts with `name` sent server messages to the gateway.
    async fn sends_from(&mut self, name: &str) -> bool {
        self.senders()
            .await
            .iter()
            .any(|sim| sim.as_str().starts_with(name))
    }

    /// The route messages that reached the gateway so far.
    async fn handoffs(&mut self) -> usize {
        let mut count = 0;
        while let Ok(Some(Ok(batch))) = tokio::time::timeout(SHORT_HOLD, self.routes.next()).await {
            count += batch
                .message
                .outputs
                .iter()
                .filter(|output| matches!(output, GatewayOutput::Route { .. }))
                .count();
        }
        count
    }
}

/// Starts the sim program of `config` on the global and world databases and waits for the first
/// heartbeat of each of its worlds. The handle stops a program with one world as a crash would,
/// with no last save; one with more lives as long as its handle runs.
async fn start_sim(config: &SimConfig, global: &PgPool, world_pool: &PgPool) -> JoinHandle<()> {
    let bus = test_bus().await;
    let worlds = config.worlds().expect("worlds");
    let mut beats = Vec::new();
    for world in &worlds {
        beats.push(
            bus.subscribe::<SimHeartbeat>(subject::sim_heartbeat(config.world_id, &world.sim_id))
                .await
                .expect("subscribe"),
        );
    }
    bus.flush().await.expect("flush");
    let bounds = CellGrid::new(LEVEL_M, LEVEL_M, CELL_M)
        .expect("grid")
        .bounds();
    let settings = LoopSettings {
        sim_id: config.sim_id.clone(),
        world_id: config.world_id,
        level: LEVEL.to_owned(),
        world: config
            .world_settings(
                bounds,
                OCEAN_LEVEL_M,
                &nw_content::instances::InstanceCatalog::default(),
            )
            .expect("world settings"),
        load_gate: config.load_gate,
        handoff_timeout: Duration::from_millis(config.handoff_timeout_ms),
        forward_ttl_ms: config.forward_ttl_ms,
        save_interval: SAVE_INTERVAL,
        heartbeat_interval: HEARTBEAT,
        heartbeat_misses: HEARTBEAT_MISSES,
        combat: config.combat_settings(
            Arc::new(test_data()),
            Arc::from([]),
            Arc::new(sim::mob_ai::MobAi::empty()),
            sim::combat::test_support::test_scripts(),
        ),
        content: Arc::default(),
        snapshot_interval: None,
        tail_trace: None,
        mob_ai: Arc::from([]),
        design: Arc::default(),
        leaderboard_calendar: config.leaderboard_calendar().expect("calendar"),
        maintenance_marks_s: config.maintenance_marks_s.clone(),
        path_threads: 1,
    };
    let databases = Databases {
        world: world_pool.clone(),
        global: global.clone(),
    };
    let page: MetricsPage = Arc::new(metrics::NoopRecorder);
    // A serve error ends the sim like a crash; the tests see it as a silent sim.
    let sim = if worlds.len() == 1 {
        let served = serve_sim(
            settings,
            no_ground(),
            bus,
            databases,
            std::future::pending(),
        );
        // Each sim has its own entity ids, as in a program of its own.
        let scope = WorldScope::new(config.layer(), page);
        let served = scope.enter(|| follow(served));
        tokio::spawn(async move {
            let _ = served.await;
        })
    } else {
        let shared = Shared {
            databases,
            bus,
            page,
            settings,
            ground: Box::new(no_ground),
        };
        tokio::spawn(async move {
            let (_stop, stopped) = watch::channel(false);
            let _ = serve_worlds(worlds, shared, &stopped).await;
        })
    };
    for beats in &mut beats {
        tokio::time::timeout(WAIT, beats.next())
            .await
            .expect("sim heartbeat in time")
            .expect("open")
            .expect("decode");
    }
    sim
}

/// A world's ground with no ground on it.
fn no_ground() -> WorldGround {
    WorldGround {
        ground: Arc::new(NoGround),
        mob_ground: Arc::new(NoGround),
        mob_solids: Arc::default(),
        entity_states: Arc::default(),
        stated_ground: None,
    }
}

/// The layer with this number.
fn layer_id(number: u16) -> LayerId {
    LayerId::try_from(number).expect("a layer number")
}

/// One light bot session (`client-bot`): its body reads the server and sends what the client
/// sends; `each_tick` steers it from what it knows, `since` the registration.
async fn light_session(
    gateway: SocketAddr,
    rep: RepClient,
    hold: Duration,
    mut each_tick: impl FnMut(&mut Body, Duration),
) -> (RepOutcome, Body) {
    talking_session(gateway, rep, hold, |body, _, since| each_tick(body, since)).await
}

/// [`light_session`] whose `each_tick` also has the client, so that the body can talk.
async fn talking_session(
    gateway: SocketAddr,
    rep: RepClient,
    hold: Duration,
    mut each_tick: impl FnMut(&mut Body, &mut RepClient, Duration),
) -> (RepOutcome, Body) {
    let mut body = Body::new(InputDevice::Keys, InputHead::default());
    let outcome = run_rep_with(
        gateway,
        rep,
        Hold::For(hold),
        WAIT,
        |client, outcome, since| {
            for received in outcome.messages.drain(..) {
                body.receive(client, &received)?;
            }
            each_tick(&mut body, client, since);
            body.tick(client, u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
        },
    )
    .await
    .expect("session");
    (outcome, body)
}

/// Steers `body` to the first of `targets` (east and north, m) and drops each target it
/// reaches; it stands once none is left.
fn walk_targets(body: &mut Body, targets: &mut VecDeque<[f32; 2]>) {
    let Some(place) = body.world().own_place() else {
        return;
    };
    while let Some(target) = targets.front() {
        if let Some(steady) = steer([place.x, place.y], *target, ARRIVE_M, body) {
            body.steer(steady);
            return;
        }
        targets.pop_front();
    }
    let view = body.steady().view;
    body.steer(Steady {
        controls: ClientControls::new(body.device()),
        view,
    });
}

/// The places of the other players that `body` sees near it now. The world entity, which every
/// client has, stands in the middle of the map.
fn players_near(body: &Body) -> impl Iterator<Item = WorldPosition> {
    let world = body.world();
    world.own_place().into_iter().flat_map(move |own| {
        world
            .entities()
            .values()
            .filter(|seen| !seen.mob)
            .filter_map(|seen| seen.place)
            .filter(move |place| (place.x - own.x).hypot(place.y - own.y) <= NEAR_M)
    })
}

/// The login token of a new session of `account`.
async fn token_of(http: &reqwest::Client, account: &WalkSettings) -> LoginToken {
    let admission = walk(http, account, |_| {}).await.expect("walk");
    login_token(&admission.token)
}

#[tokio::test(flavor = "multi_thread")]
async fn two_light_bots_see_each_other_across_the_border_and_a_saved_position_returns() {
    with_schemas(async |global, world_pool| {
        let mut stack = Stack::start(global, world_pool, ONE_LAYER).await;
        let first = stack.edge.new_account(FIRST_CHARACTER_NAME);
        let second = stack.edge.new_account(SECOND_CHARACTER_NAME);
        let first_token = token_of(&stack.edge.http, &first).await;
        let second_token = token_of(&stack.edge.http, &second).await;
        let mut route: VecDeque<[f32; 2]> = ROUTE_M
            .iter()
            .map(|[east, north]| [START.x + east, START.y + north])
            .collect();
        let mut seen: Vec<WorldPosition> = Vec::new();
        let ((walker, _), (watcher, _)) = tokio::join!(
            light_session(stack.gateway, client(first_token), PAIR_HOLD, |body, _| {
                walk_targets(body, &mut route);
            }),
            light_session(stack.gateway, client(second_token), PAIR_HOLD, |body, _| {
                seen.extend(players_near(body));
            }),
        );
        for outcome in [&walker, &watcher] {
            assert_eq!(outcome.status, Some(REGISTRATION_STATUS_AUTHORIZED));
            assert!(!outcome.closed_by_server, "both stay connected");
        }
        assert!(
            route.is_empty(),
            "the walker walked east and back: {route:?}"
        );
        assert!(
            seen.iter().any(|place| place.x > BORDER_X),
            "the watcher saw the walker east of the border"
        );
        let off_the_line = seen
            .iter()
            .find(|place| (place.y - START.y).abs() > PATH_TOLERANCE_M);
        assert_eq!(off_the_line, None, "the watcher saw the walker on its line");
        assert!(stack.handoffs().await >= HANDOFFS, "east and back");

        // The second bot left before the first one's second session, so its last save is done.
        // A position written now is what its next login must show.
        let token = token_of(&stack.edge.http, &second).await;
        let character = String::from_utf8(token.character_id.clone()).expect("text");
        let character = Uuid::parse_str(&character).expect("character id");
        let saved = SavedPosition {
            level: LEVEL.to_owned(),
            x: f64::from(START.x + SAVED_OFFSET_M),
            y: f64::from(START.y),
            z: f64::from(START.z),
            yaw: NO_YAW,
            saved_at_ms: unix_ms(),
        };
        save_character_position(world_pool, character, &saved)
            .await
            .expect("save");
        let (_, back) = light_session(stack.gateway, client(token), SHORT_HOLD, |_, _| {}).await;
        let own = back.world().own_place().expect("own position");
        let off = (own.x - (START.x + SAVED_OFFSET_M)).hypot(own.y - START.y);
        assert!(off <= TOLERANCE_M, "{off} m from the saved position");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_player_of_a_stopped_sim_continues_on_the_other() {
    with_schemas(async |global, world_pool| {
        let mut stack = Stack::start(global, world_pool, ONE_LAYER).await;
        let account = stack.edge.new_account(FIRST_CHARACTER_NAME);
        let token = token_of(&stack.edge.http, &account).await;
        let at_start = stack.at_start;
        let has_player = &stack.sims[at_start];
        let mut stopped = false;
        let mut resume_step: VecDeque<[f32; 2]> =
            VecDeque::from([[START.x + RESUME_STEP_M, START.y]]);
        let (outcome, body) =
            light_session(stack.gateway, client(token), STOP_HOLD, |body, since| {
                if since >= STOP_AFTER && !stopped {
                    has_player.abort();
                    stopped = true;
                }
                if since >= RESUMED_AFTER {
                    walk_targets(body, &mut resume_step);
                }
            })
            .await;
        assert_eq!(outcome.status, Some(REGISTRATION_STATUS_AUTHORIZED));
        assert!(!outcome.closed_by_server, "the player stays connected");
        assert!(
            resume_step.is_empty(),
            "the same entity moves after the resume"
        );
        let own = body.world().own_place().expect("own position");
        assert!(
            (own.x - (START.x + RESUME_STEP_M)).abs() <= ARRIVE_M + PATH_TOLERANCE_M,
            "it stands at the step: {}",
            own.x
        );
        assert!(
            stack.sends_from(SIM_NAMES[1 - at_start]).await,
            "bundles come from the other sim"
        );
    })
    .await;
}

/// The connection of a character's first login.
const FIRST_CONNECTION: u64 = 1;
/// The connection of its second login, while the first session still plays.
const SECOND_CONNECTION: u64 = 2;
/// How much older than the session the saved place of the takeover tests is: a save round that
/// ran before the player's last move.
const STALE_SAVE_MS: u64 = 60_000;
/// A place in the east block ("sim-b").
const EAST: Position = Position {
    x: BORDER_X + 2.0 * CELL_M,
    y: START.y,
    z: START.z,
};
/// A place in the west block ("sim-a") away from the start.
const WEST_OF_START: Position = Position {
    x: START.x - SAVED_OFFSET_M,
    y: START.y,
    z: START.z,
};
/// Seconds an entry record of the takeover tests stays good.
const ENTRY_LIFE_S: i64 = 600;

/// What became of a character's first session after its second login.
struct Takeover {
    /// The first session's connection was closed.
    closed: bool,
    /// The sim that sends to the second session.
    sender: Option<BusId>,
}

impl Servers {
    /// Logs in `character` of `account` on `connection`, as the gateway does with a checked
    /// ticket.
    async fn login(
        &self,
        connection: u64,
        account: Uuid,
        character: Uuid,
    ) -> Result<Admission, Refusal> {
        self.login_with(connection, (account, character), LayerWish::default())
            .await
    }

    /// [`Self::login`] of a player whose launcher sent `wish`.
    async fn login_with(
        &self,
        connection: u64,
        (account, character): (Uuid, Uuid),
        wish: LayerWish,
    ) -> Result<Admission, Refusal> {
        let record = EntryRecord {
            ticket_id: Uuid::new_v4().to_string(),
            account_id: account,
            world_id: self.world_id,
            character_id: character,
            expires_at: unix_seconds() + ENTRY_LIFE_S,
        };
        self.world.join(connection, &record, wish).await
    }

    /// The sim that sends to `connection` first.
    async fn sender_to(&mut self, connection: u64) -> BusId {
        let events = &mut self.events[worker_of(connection)];
        let found = async {
            loop {
                if let Some(WorldEvent::Messages {
                    sim,
                    connection: to,
                    ..
                }) = events.recv().await
                    && to == connection
                {
                    return sim;
                }
            }
        };
        tokio::time::timeout(WAIT, found)
            .await
            .expect("messages in time")
    }

    /// Waits at most [`WAIT`] for the close of `old` and the first sim that sends to `new`
    /// (both of one worker).
    async fn takeover(&mut self, old: u64, new: u64) -> Takeover {
        let worker = worker_of(old);
        assert_eq!(worker, worker_of(new), "one worker");
        let events = &mut self.events[worker];
        let mut takeover = Takeover {
            closed: false,
            sender: None,
        };
        let deadline = tokio::time::Instant::now() + WAIT;
        while !(takeover.closed && takeover.sender.is_some()) {
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Ok(Some(WorldEvent::Close { connection })) if connection == old => {
                    takeover.closed = true;
                }
                Ok(Some(WorldEvent::Messages {
                    sim, connection, ..
                })) if connection == new && takeover.sender.is_none() => {
                    takeover.sender = Some(sim);
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        takeover
    }
}

/// A character of a new account in the world database: (account, character).
async fn new_character(world_pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let account = Uuid::new_v4();
    let character = insert_character(
        world_pool,
        &NewCharacter {
            id: Uuid::new_v4(),
            account_id: account,
            name: name.to_owned(),
            appearance: Default::default(),
        },
    )
    .await
    .expect("character");
    (account, character.id)
}

/// Saves `place` for `character` as a save round older than its session wrote it.
async fn save_stale_place(world_pool: &PgPool, character: Uuid, place: Position) {
    let stale = SavedPosition {
        level: LEVEL.to_owned(),
        x: f64::from(place.x),
        y: f64::from(place.y),
        z: f64::from(place.z),
        yaw: NO_YAW,
        saved_at_ms: unix_ms() - STALE_SAVE_MS,
    };
    save_character_position(world_pool, character, &stale)
        .await
        .expect("save");
}

/// The saved place of `character` is `place`, on the ground.
async fn saved_at(world_pool: &PgPool, character: Uuid, place: Position) {
    let saved = character_position(world_pool, character)
        .await
        .expect("read")
        .expect("saved");
    let off_x = (saved.x - f64::from(place.x)).abs();
    let off_y = (saved.y - f64::from(place.y)).abs();
    assert!(
        off_x <= f64::from(TOLERANCE_M) && off_y <= f64::from(TOLERANCE_M),
        "saved at {saved:?}, wanted {place:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_login_waits_for_the_save_of_the_session_on_the_other_sim() {
    with_schemas(async |global, world_pool| {
        let mut servers = Servers::start(global, world_pool, (ONE_LAYER, FREE_SLOTS)).await;
        let (account, character) = new_character(world_pool, FIRST_CHARACTER_NAME).await;
        servers
            .login(FIRST_CONNECTION, account, character)
            .await
            .expect("first login");
        let first = servers.sender_to(FIRST_CONNECTION).await;
        // The database still holds a place of the east sim from before the player's last move.
        save_stale_place(world_pool, character, EAST).await;
        servers
            .login(SECOND_CONNECTION, account, character)
            .await
            .expect("second login");
        saved_at(world_pool, character, START).await;
        let takeover = servers.takeover(FIRST_CONNECTION, SECOND_CONNECTION).await;
        assert!(takeover.closed, "the first session ends");
        assert_eq!(
            takeover.sender,
            Some(first),
            "the second login starts from the first session's save, on the west sim"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_login_waits_for_the_save_of_the_session_on_the_same_sim() {
    with_schemas(async |global, world_pool| {
        let mut servers = Servers::start(global, world_pool, (ONE_LAYER, FREE_SLOTS)).await;
        let (account, character) = new_character(world_pool, SECOND_CHARACTER_NAME).await;
        servers
            .login(FIRST_CONNECTION, account, character)
            .await
            .expect("first login");
        let first = servers.sender_to(FIRST_CONNECTION).await;
        save_stale_place(world_pool, character, WEST_OF_START).await;
        servers
            .login(SECOND_CONNECTION, account, character)
            .await
            .expect("second login");
        saved_at(world_pool, character, START).await;
        let takeover = servers.takeover(FIRST_CONNECTION, SECOND_CONNECTION).await;
        assert!(takeover.closed, "the first session ends");
        assert_eq!(takeover.sender, Some(first), "the second session plays");
    })
    .await;
}
