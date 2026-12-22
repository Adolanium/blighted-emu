// SPDX-License-Identifier: GPL-3.0-or-later
//! The layers of the connected server's worlds: copies of the same open world, each with its own
//! players. The launcher measures the way to each and tells the server the times, and the layer
//! the player chose, just before the game starts ([`LayerWishes`]). A server with one layer, and
//! an older server that knows none, asks the player nothing.

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddrV4;
use std::time::{Duration, Instant};

use nw_protocol::aws_mirror::{PING_PATH, is_dynamodb_host};
use nw_protocol::launcher_api::{LauncherInfo, LayerTime, LayerWishes, WorldLayers, WorldWish};
use reqwest::blocking::Client;
use reqwest::header::HOST;
use serde::Serialize;

use crate::api::{ApiError, LauncherApi};

/// The longest wait for one ping.
const PING_TIMEOUT: Duration = Duration::from_secs(1);
/// Timed pings of one address; the shortest counts. One more goes first and opens the
/// connection.
const TIMED_PINGS: usize = 3;

/// The layers the player chose by hand, by world id.
pub type Choices = HashMap<String, u16>;

/// One layer with the time to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerView {
    /// Its number, from 1.
    pub layer: u16,
    /// Its players.
    pub players: u32,
    /// Whether it takes no new players now.
    pub full: bool,
    /// Milliseconds there and back; none when it did not answer.
    pub ping_ms: Option<u32>,
}

/// The layers of one world that has more than one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldView {
    /// The world id.
    pub world_id: String,
    /// Its name.
    pub name: String,
    /// Its layers, by number.
    pub layers: Vec<LayerView>,
}

/// Reads the layers of the server behind `api` and measures the way to each.
///
/// # Errors
/// The server did not answer the list.
pub fn read(api: &LauncherApi, info: &LauncherInfo) -> Result<Vec<WorldView>, ApiError> {
    let mut worlds = api.layers()?.worlds;
    worlds.retain(|world| world.layers.len() > 1);
    let own_address = format!("{}:{}", api.host_name(), info.aws_mirror.ping_port);
    let times = measure(&worlds, &own_address, info)?;
    Ok(worlds
        .into_iter()
        .map(|world| WorldView {
            layers: world
                .layers
                .into_iter()
                .map(|layer| LayerView {
                    layer: layer.layer,
                    players: layer.players,
                    full: layer.full,
                    ping_ms: times
                        .get(layer.ping_address.as_deref().unwrap_or(&own_address))
                        .copied(),
                })
                .collect(),
            world_id: world.world_id,
            name: world.name,
        })
        .collect())
}

/// The time to each address of `worlds`, all at the same time. A layer without an address of its
/// own is at `own_address`. An address that does not answer has no time.
fn measure(
    worlds: &[WorldLayers],
    own_address: &str,
    info: &LauncherInfo,
) -> Result<HashMap<String, u32>, ApiError> {
    let hosts = &info.aws_mirror.hosts;
    let Some(ping_host) = hosts.iter().find(|host| is_dynamodb_host(host)) else {
        return Ok(HashMap::new());
    };
    let addresses: BTreeSet<&str> = worlds
        .iter()
        .flat_map(|world| &world.layers)
        .filter_map(|layer| match layer.ping_address.as_deref() {
            Some(address) => address.parse::<SocketAddrV4>().is_ok().then_some(address),
            None => Some(own_address),
        })
        .collect();
    if addresses.is_empty() {
        return Ok(HashMap::new());
    }
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(PING_TIMEOUT)
        .build()
        .map_err(ApiError::Unreachable)?;
    Ok(std::thread::scope(|scope| {
        let pings: Vec<_> = addresses
            .into_iter()
            .map(|address| {
                let client = &client;
                (
                    address,
                    scope.spawn(move || time_to(client, address, ping_host)),
                )
            })
            .collect();
        pings
            .into_iter()
            .filter_map(|(address, ping)| Some((address.to_owned(), ping.join().ok()??)))
            .collect()
    }))
}

/// Milliseconds to `address` and back, or none when a ping fails.
fn time_to(client: &Client, address: &str, ping_host: &str) -> Option<u32> {
    let ping = || {
        let started = Instant::now();
        let reply = client
            .get(format!("http://{address}{PING_PATH}"))
            .header(HOST, ping_host)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::bytes);
        reply.is_ok().then(|| started.elapsed())
    };
    ping()?;
    let shortest = (0..TIMED_PINGS)
        .map(|_| ping())
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .min()?;
    u32::try_from(shortest.as_millis()).ok()
}

/// What the player wants of `worlds`: the `choices` made by hand and the measured times.
pub fn wishes(worlds: &[WorldView], choices: &Choices) -> LayerWishes {
    LayerWishes {
        worlds: worlds
            .iter()
            .map(|world| WorldWish {
                world_id: world.world_id.clone(),
                layer: choices.get(&world.world_id).copied(),
                pings: world
                    .layers
                    .iter()
                    .filter_map(|layer| {
                        Some(LayerTime {
                            layer: layer.layer,
                            ping_ms: layer.ping_ms?,
                        })
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// Tells the server the player's wish, then gets the game session key for one client start.
///
/// # Errors
/// The server refused a call or did not answer.
pub fn session_key(
    api: &LauncherApi,
    info: &LauncherInfo,
    token: &str,
    choices: &Choices,
) -> Result<String, ApiError> {
    let worlds = read(api, info)?;
    if !worlds.is_empty() {
        api.wish_layers(token, &wishes(&worlds, choices))?;
    }
    Ok(api.play(token)?.game_session_key)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex};

    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use nw_protocol::aws_mirror::{AwsMirror, CLIENT_PING_PORT, dynamodb_host};
    use nw_protocol::launcher_api::{
        AuthMode, LAYERS_PATH, LayerInfo, LayersReply, PLAY_PATH, PlayReply,
    };

    use super::*;
    use crate::test_server::serve;

    const WORLD: &str = "world";
    const OTHER_WORLD: &str = "other world";
    const KEY: &str = "game-session-key";
    const TOKEN: &str = "launcher-token";
    /// A port of this computer where nothing listens.
    const SILENT_ADDRESS: &str = "127.0.0.1:9";

    pub(crate) fn info() -> LauncherInfo {
        LauncherInfo {
            server_name: "Test world".to_owned(),
            auth_mode: AuthMode::Password,
            allow_registration: true,
            launch_arguments: Vec::new(),
            aws_mirror: AwsMirror {
                hosts: vec![dynamodb_host("us-east-1")],
                certificate_pem: String::new(),
                ping_port: CLIENT_PING_PORT,
            },
        }
    }

    /// World `world_id` with a layer at each of `addresses`.
    fn world(world_id: &str, addresses: &[&str]) -> WorldLayers {
        WorldLayers {
            world_id: world_id.to_owned(),
            name: world_id.to_owned(),
            layers: (1..)
                .zip(addresses)
                .map(|(layer, address)| LayerInfo {
                    layer,
                    players: 0,
                    full: false,
                    ping_address: Some((*address).to_owned()),
                })
                .collect(),
        }
    }

    /// The address of a machine that answers the region ping, and only that.
    fn ping_machine() -> String {
        let ping = |headers: HeaderMap| async move {
            let host = headers.get("host").and_then(|host| host.to_str().ok());
            if host.is_some_and(is_dynamodb_host) {
                StatusCode::OK
            } else {
                StatusCode::MISDIRECTED_REQUEST
            }
        };
        let base = serve(Router::new().route(PING_PATH, get(ping)));
        base.trim_start_matches("http://").to_owned()
    }

    /// The wishes a server got.
    type Told = Arc<Mutex<Vec<LayerWishes>>>;

    /// A server with `worlds`; it keeps the wishes in `told`.
    fn server(worlds: Vec<WorldLayers>, told: &Told) -> LauncherApi {
        crate::install_crypto_provider();
        let told = told.clone();
        let wish = move |Json(wishes): Json<LayerWishes>| async move {
            told.lock().expect("wishes").push(wishes);
            StatusCode::NO_CONTENT
        };
        let list = move || async move { Json(LayersReply { worlds }) };
        let play = || async {
            Json(PlayReply {
                game_session_key: KEY.to_owned(),
            })
        };
        let router = Router::new()
            .route(LAYERS_PATH, get(list).post(wish))
            .route(PLAY_PATH, post(play));
        LauncherApi::new(serve(router)).expect("client")
    }

    #[test]
    fn the_start_tells_the_server_the_times_and_the_choice() {
        let near = ping_machine();
        let told = Told::default();
        let api = server(
            vec![
                world(WORLD, &[&near, SILENT_ADDRESS]),
                world(OTHER_WORLD, &[&near]),
            ],
            &told,
        );
        let worlds = read(&api, &info()).expect("layers");
        assert_eq!(worlds.len(), 1, "a world with one layer has no choice");
        let answered: Vec<bool> = worlds[0]
            .layers
            .iter()
            .map(|layer| layer.ping_ms.is_some())
            .collect();
        assert_eq!(answered, [true, false]);
        let choices = Choices::from([(WORLD.to_owned(), 2)]);
        let key = session_key(&api, &info(), TOKEN, &choices).expect("key");
        assert_eq!(key, KEY);
        let told = told.lock().expect("wishes");
        let [wishes] = told.as_slice() else {
            panic!("one wish: {told:?}");
        };
        let [wish] = wishes.worlds.as_slice() else {
            panic!("one world: {wishes:?}");
        };
        assert_eq!((wish.world_id.as_str(), wish.layer), (WORLD, Some(2)));
        let timed: Vec<u16> = wish.pings.iter().map(|time| time.layer).collect();
        assert_eq!(timed, [1]);
    }

    #[test]
    fn a_server_with_one_layer_or_none_is_told_nothing() {
        let told = Told::default();
        let one = server(vec![world(WORLD, &[SILENT_ADDRESS])], &told);
        let play = post(|| async {
            Json(PlayReply {
                game_session_key: KEY.to_owned(),
            })
        });
        let older = serve(Router::new().route(PLAY_PATH, play));
        let older = LauncherApi::new(older).expect("client");
        for api in [one, older] {
            assert_eq!(read(&api, &info()).expect("layers"), []);
            let key = session_key(&api, &info(), TOKEN, &Choices::new()).expect("key");
            assert_eq!(key, KEY);
        }
        assert!(told.lock().expect("wishes").is_empty());
    }
}
