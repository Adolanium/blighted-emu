// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layers of the world, end to end, in every setup the configuration can choose:
//!
//! - A: one layer with one sim for the whole map.
//! - B: one layer with several sims: the tests of [`super`].
//! - C: several layers in one sim program.
//! - D: several layers with sims of their own.
//!
//! The clients are light bots over UDP, or logins at the world link of the gateway where only the
//! choice of the layer counts.

use nw_bus::{
    AdminAction, AdminCommand, AdminReply, Companions, CompanionsQuery, LayerCount, LayerPing,
};

use super::*;

/// One program with one layer, as setup A.
const ONE_SIM: Setup = Setup::OneProgram(&[1]);
/// One program with two layers, as setup C.
const TWO_LAYERS_ONE_PROGRAM: Setup = Setup::OneProgram(&[1, 2]);
/// Two layers with two sims each, as setup D. Which sim of a layer has the west block depends on
/// the order of their first heartbeats.
const TWO_LAYERS_FOUR_SIMS: Setup =
    Setup::Sims(&[("sim-a", 1), ("sim-b", 1), ("sim-c", 2), ("sim-d", 2)]);
/// Three layers with a sim each.
const THREE_LAYERS: Setup = Setup::Sims(&[("sim-a", 1), ("sim-b", 2), ("sim-c", 3)]);
/// When a bot asks for another layer, after its registration: it stands in the world by then.
const SWITCH_AFTER: Duration = Duration::from_secs(4);
/// When a bot is on the new layer: after the empty phasing, the handoff and the loading.
const SWITCHED_AFTER: Duration = Duration::from_secs(9);
/// A lost sim shows after its silence window, and the resume takes a moment more.
const RESUME_WAIT: Duration = Duration::from_secs(4);

/// The measured pings of a launcher: the layers with their milliseconds.
fn pings<const N: usize>(pings: [(u16, u32); N]) -> LayerWish {
    LayerWish {
        layer: None,
        pings: pings
            .into_iter()
            .map(|(layer, ping_ms)| LayerPing {
                layer: layer_id(layer),
                ping_ms,
            })
            .collect(),
    }
}

/// The wish of a player that chose layer `layer` by hand.
fn by_hand(layer: u16) -> LayerWish {
    LayerWish {
        layer: Some(layer_id(layer)),
        pings: Vec::new(),
    }
}

/// The last sim that sends to `connection` in the time `wait`; panics when the gateway is told
/// to close it.
async fn last_sender_to(servers: &mut Servers, connection: u64, wait: Duration) -> Option<BusId> {
    let events = &mut servers.events[worker_of(connection)];
    let until = tokio::time::Instant::now() + wait;
    let mut last = None;
    while let Ok(Some(event)) = tokio::time::timeout_at(until, events.recv()).await {
        match event {
            WorldEvent::Messages {
                sim,
                connection: to,
                ..
            } if to == connection => last = Some(sim),
            WorldEvent::Close { connection: closed } => {
                assert_ne!(closed, connection, "the player stays connected");
            }
            _ => {}
        }
    }
    last
}

/// Logs a new character in on `connection` with `wish`; the sim that has it.
async fn sim_of_login(
    servers: &mut Servers,
    world_pool: &PgPool,
    connection: u64,
    (name, wish): (&str, LayerWish),
) -> BusId {
    let who = new_character(world_pool, name).await;
    servers
        .login_with(connection, who, wish)
        .await
        .expect("login");
    servers.sender_to(connection).await
}

fn assert_on(sim: &BusId, name: &str) {
    assert!(sim.as_str().starts_with(name), "{sim} is not {name}");
}

/// Setup A: the one sim has both sides of the map.
#[tokio::test(flavor = "multi_thread")]
async fn one_sim_runs_the_whole_map() {
    with_schemas(async |global, world_pool| {
        let mut servers = Servers::start(global, world_pool, (ONE_SIM, FREE_SLOTS)).await;
        let west = (FIRST_CHARACTER_NAME, LayerWish::default());
        let first = sim_of_login(&mut servers, world_pool, FIRST_CONNECTION, west).await;
        let (account, character) = new_character(world_pool, SECOND_CHARACTER_NAME).await;
        save_stale_place(world_pool, character, EAST).await;
        servers
            .login(SECOND_CONNECTION, account, character)
            .await
            .expect("login");
        assert_eq!(servers.sender_to(SECOND_CONNECTION).await, first);
    })
    .await;
}

/// Setup C: two players stand at one place of one program. On one layer they see each other; one
/// goes to the other layer by hand, keeps its character and its place, and they see each other
/// no more.
#[tokio::test(flavor = "multi_thread")]
async fn two_layers_of_one_program_never_meet_and_a_switch_keeps_the_character() {
    with_schemas(async |global, world_pool| {
        let mut stack = Stack::start(global, world_pool, TWO_LAYERS_ONE_PROGRAM).await;
        let first = stack.edge.new_account(FIRST_CHARACTER_NAME);
        let second = stack.edge.new_account(SECOND_CHARACTER_NAME);
        let first_token = token_of(&stack.edge.http, &first).await;
        let second_token = token_of(&stack.edge.http, &second).await;
        let mut together = [0, 0];
        let mut apart = [0, 0];
        let mut asked = false;
        let mut left = None;
        let [first_together, second_together] = &mut together;
        let [first_apart, second_apart] = &mut apart;
        let ((stayed, _), (moved, mover)) = tokio::join!(
            light_session(
                stack.gateway,
                client(first_token),
                PAIR_HOLD,
                |body, since| {
                    if since < SWITCH_AFTER {
                        *first_together = players_near(body).count().max(*first_together);
                    } else if since > SWITCHED_AFTER {
                        *first_apart = players_near(body).count().max(*first_apart);
                    }
                }
            ),
            talking_session(
                stack.gateway,
                client(second_token),
                PAIR_HOLD,
                |body, client, since| {
                    if since < SWITCH_AFTER {
                        *second_together = players_near(body).count().max(*second_together);
                    } else if !asked {
                        left = body.world().own_place();
                        asked = body.say(client, "!layer 2").expect("the line goes out");
                    } else if since > SWITCHED_AFTER {
                        *second_apart = players_near(body).count().max(*second_apart);
                    }
                }
            ),
        );
        for outcome in [&stayed, &moved] {
            assert_eq!(outcome.status, Some(REGISTRATION_STATUS_AUTHORIZED));
            assert!(!outcome.closed_by_server, "both stay connected");
        }
        assert_eq!(together, [1, 1], "on one layer they see each other");
        assert_eq!(apart, [0, 0], "on two layers they do not");
        let left = left.expect("a place before the move");
        let own = mover.world().own_place().expect("a place after the move");
        assert!(
            (own.x - left.x).hypot(own.y - left.y) <= PATH_TOLERANCE_M,
            "the same place: {left:?}, then {own:?}"
        );
        let senders = stack.senders().await;
        assert!(
            senders[0].as_str().ends_with("-l1"),
            "both start on layer 1: {senders:?}"
        );
        assert!(
            senders.iter().any(|sim| sim.as_str().ends_with("-l2")),
            "the world of layer 2 has the mover: {senders:?}"
        );
        assert_eq!(mover.world().entries(), 2, "one level change");
    })
    .await;
}

/// Setup D: a player on layer 2 walks over the border and back. It goes to the other sim of its
/// layer and never to one of layer 1.
#[tokio::test(flavor = "multi_thread")]
async fn a_border_walk_stays_on_its_layer() {
    with_schemas(async |global, world_pool| {
        let mut stack = Stack::start(global, world_pool, TWO_LAYERS_FOUR_SIMS).await;
        let account = stack.edge.new_account(FIRST_CHARACTER_NAME);
        let token = token_of(&stack.edge.http, &account).await;
        let mut asked = false;
        let mut route: VecDeque<[f32; 2]> = ROUTE_M
            .iter()
            .map(|[east, north]| [START.x + east, START.y + north])
            .collect();
        let (outcome, _) = talking_session(
            stack.gateway,
            client(token),
            SWITCHED_AFTER + PAIR_HOLD,
            |body, client, since| {
                if since > SWITCH_AFTER && !asked {
                    asked = body.say(client, "!layer 2").expect("the line goes out");
                } else if since > SWITCHED_AFTER {
                    walk_targets(body, &mut route);
                }
            },
        )
        .await;
        assert!(!outcome.closed_by_server, "the player stays connected");
        assert!(route.is_empty(), "it walked east and back: {route:?}");
        let senders = stack.senders().await;
        let named = |name: &str| senders.iter().any(|sim| sim.as_str().starts_with(name));
        assert!(
            named("sim-a") != named("sim-b"),
            "the login is on one sim of layer 1: {senders:?}"
        );
        assert!(
            named("sim-c") && named("sim-d"),
            "both of layer 2: {senders:?}"
        );
    })
    .await;
}

/// The login takes the closest layer, a full one gives the next closest, and the choice by hand
/// goes before the ping.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_layer_sends_a_new_player_to_the_next_closest() {
    with_schemas(async |global, world_pool| {
        const ONE_PLAYER: u32 = 1;
        let mut servers = Servers::start(global, world_pool, (THREE_LAYERS, ONE_PLAYER)).await;
        let wish = pings([(1, 40), (2, 10), (3, 25)]);
        for (connection, name, sim) in [
            (FIRST_CONNECTION, FIRST_CHARACTER_NAME, "sim-b"),
            (SECOND_CONNECTION, SECOND_CHARACTER_NAME, "sim-c"),
        ] {
            let login = (name, wish.clone());
            let has = sim_of_login(&mut servers, world_pool, connection, login).await;
            assert_on(&has, sim);
        }
        const THIRD_CONNECTION: u64 = 3;
        let login = (CHARACTER_NAME, by_hand(1));
        let has = sim_of_login(&mut servers, world_pool, THIRD_CONNECTION, login).await;
        assert_on(&has, "sim-a");
    })
    .await;
}

/// A login goes to the layer of an online friend before the closest one.
#[tokio::test(flavor = "multi_thread")]
async fn friends_come_together() {
    with_schemas(async |global, world_pool| {
        let mut servers = Servers::start(global, world_pool, (THREE_LAYERS, FREE_SLOTS)).await;
        let bus = test_bus().await;
        let mut asked = bus
            .subscribe::<CompanionsQuery>(subject::social_companions(servers.world_id))
            .await
            .expect("subscribe");
        bus.flush().await.expect("flush");
        // The social service of this test: a friend plays on layer 3.
        tokio::spawn(async move {
            while let Some(Ok(query)) = asked.next().await {
                let companions = Companions {
                    group: Vec::new(),
                    friends: vec![LayerCount {
                        layer: layer_id(3),
                        players: 1,
                    }],
                };
                let _ = bus.reply(&query, &companions).await;
            }
        });
        let login = (FIRST_CHARACTER_NAME, pings([(1, 10), (2, 20), (3, 90)]));
        let has = sim_of_login(&mut servers, world_pool, FIRST_CONNECTION, login).await;
        assert_on(&has, "sim-c");
    })
    .await;
}

/// The players of a dead layer go on, connected, on the next closest one; the players of the
/// other layers do not notice.
#[tokio::test(flavor = "multi_thread")]
async fn the_players_of_a_dead_layer_go_to_the_next_closest() {
    with_schemas(async |global, world_pool| {
        let mut servers = Servers::start(global, world_pool, (THREE_LAYERS, FREE_SLOTS)).await;
        let login = (FIRST_CHARACTER_NAME, pings([(1, 40), (2, 10), (3, 25)]));
        let has = sim_of_login(&mut servers, world_pool, FIRST_CONNECTION, login).await;
        assert_on(&has, "sim-b");
        let login = (SECOND_CHARACTER_NAME, by_hand(1));
        let other = sim_of_login(&mut servers, world_pool, SECOND_CONNECTION, login).await;
        servers.sims[1].abort();
        let now = last_sender_to(&mut servers, FIRST_CONNECTION, RESUME_WAIT).await;
        assert_on(&now.expect("the player plays on"), "sim-c");
        // The panic of a close is in the wait; a login without a client hears no more than that.
        let still = last_sender_to(&mut servers, SECOND_CONNECTION, HEARTBEAT).await;
        assert!(still.is_none_or(|sim| sim == other), "layer 1 goes on");
    })
    .await;
}

/// A block goes to the other sim of its layer while a player is in it: the player goes with it
/// and stays connected.
#[tokio::test(flavor = "multi_thread")]
async fn a_block_moves_with_the_player_in_it() {
    with_schemas(async |global, world_pool| {
        const WEST_BLOCK: u16 = 0;
        let mut servers = Servers::start(global, world_pool, (ONE_LAYER, FREE_SLOTS)).await;
        let login = (FIRST_CHARACTER_NAME, LayerWish::default());
        let has = sim_of_login(&mut servers, world_pool, FIRST_CONNECTION, login).await;
        let [first, second] = SIM_NAMES;
        let (name, other) = if has.as_str().starts_with(first) {
            (first, second)
        } else {
            (second, first)
        };
        let to = BusId::try_from(has.as_str().replacen(name, other, 1)).expect("id");
        let command = AdminCommand {
            request: Uuid::new_v4(),
            actor: None,
            action: AdminAction::MoveBlock {
                layer: LayerId::FIRST,
                block: WEST_BLOCK,
                to: to.clone(),
            },
        };
        let reply: AdminReply = test_bus()
            .await
            .request(subject::director_admin(servers.world_id), &command, WAIT)
            .await
            .expect("answer");
        assert_eq!(reply, AdminReply::Done);
        let now = last_sender_to(&mut servers, FIRST_CONNECTION, RESUME_WAIT).await;
        assert_eq!(now, Some(to), "the player went with its block");
    })
    .await;
}
