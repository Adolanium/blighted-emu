// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layers of a world at the login. The launcher shows the live layers, which
//! `world-director` reports here ([`LayerStore::set_layers`]), measures the way to each and sends
//! its times and the player's choice before it starts the game ([`layers_router`]). The wish waits
//! here until the game client enters the world: `rep-gateway` takes it and the director chooses by
//! it.
//!
//! A world whose layers run on machines of their own names a gateway for each
//! ([`crate::config::LayerConfig`]). The queue answer then asks the director which layer the
//! character will get ([`gateway_address`]), so the client connects to the machine it plays on.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use nw_bus::{
    Bus, LayerAnswer, LayerAsk, LayerId, LayerIdError, LayerPing, LayerWish, MAX_LAYERS, subject,
};
use nw_protocol::launcher_api::{
    LAYERS_PATH, LayerInfo, LayerWishes, LayersReply, WorldLayers, WorldWish,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{EdgeConfig, WorldConfig};
use crate::contact_keys::ContactKeys;
use crate::error::{ApiError, parse_json};
use crate::launcher::session_account;
use crate::store::{AccountStore, StoreError};

/// How long a wish waits for the game client: a player may stay in the character select for
/// hours.
pub const WISH_SECONDS: u64 = 24 * 60 * 60;
/// The longest wait for the director's word on a layer: the client waits for the queue answer.
const DIRECTOR_TIMEOUT: Duration = Duration::from_secs(1);

/// One live layer, as `world-director` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerReport {
    /// The layer.
    pub layer: LayerId,
    /// Its players.
    pub players: u32,
    /// Whether it takes no new players now.
    pub full: bool,
}

/// The live layers of the worlds and the players' wishes for them.
pub trait LayerStore: Clone + Send + Sync + 'static {
    /// Reports the live layers of `world`; the report ends after `ttl_ms` without a new one.
    fn set_layers(
        &self,
        world: Uuid,
        layers: &[LayerReport],
        ttl_ms: u64,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The live layers of `world`; none without a report.
    fn layers(
        &self,
        world: Uuid,
    ) -> impl Future<Output = Result<Vec<LayerReport>, StoreError>> + Send;

    /// Keeps the wish of `account` for `world`, in place of an older one, for [`WISH_SECONDS`].
    fn set_wish(
        &self,
        world: Uuid,
        account: Uuid,
        wish: &LayerWish,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// The wish of `account` for `world`; an empty one when it has none.
    fn wish(
        &self,
        world: Uuid,
        account: Uuid,
    ) -> impl Future<Output = Result<LayerWish, StoreError>> + Send;

    /// The wish of `account` for `world` as it enters the world. The layer asked for by hand
    /// counts for one login; the measured times stay.
    fn take_wish(
        &self,
        world: Uuid,
        account: Uuid,
    ) -> impl Future<Output = Result<LayerWish, StoreError>> + Send;
}

/// What the layer routes need.
#[derive(Clone)]
pub struct LayersState<A, L> {
    /// Server configuration.
    pub config: Arc<EdgeConfig>,
    /// Accounts and launcher sessions.
    pub accounts: A,
    /// The machine's contact key: makes the ban key of the client address.
    pub contact_keys: ContactKeys,
    /// The live layers and the wishes.
    pub layers: L,
}

/// The layer routes of the launcher, on `login.<domain>`.
pub fn layers_router<A: AccountStore, L: LayerStore>(state: LayersState<A, L>) -> Router {
    Router::new()
        .route(LAYERS_PATH, get(list::<A, L>).post(wish::<A, L>))
        .with_state(state)
}

/// `GET /launcher/layers`: open to every launcher, like the server's name.
async fn list<A, L: LayerStore>(
    State(state): State<LayersState<A, L>>,
) -> Result<Json<LayersReply>, ApiError> {
    let mut worlds = Vec::with_capacity(state.config.worlds.len());
    for world in &state.config.worlds {
        worlds.push(world_layers(world, &state.layers.layers(world.id).await?));
    }
    Ok(Json(LayersReply { worlds }))
}

/// `POST /launcher/layers`: keeps the account's wish for each world it names.
async fn wish<A: AccountStore, L: LayerStore>(
    State(state): State<LayersState<A, L>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let account = session_account(
        &state.accounts,
        &state.config,
        &state.contact_keys,
        &headers,
        peer.ip(),
    )
    .await?;
    let wishes: LayerWishes = parse_json(&body)?;
    for world in &state.config.worlds {
        let wish = wish_for(&wishes, world.id).map_err(|_| ApiError::BadRequest)?;
        state.layers.set_wish(world.id, account.id, &wish).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The layers of `world` for the launcher, from the director's `reports`. The launcher measures
/// the way to the machine of each layer, or to this server when the layer names none.
fn world_layers(world: &WorldConfig, reports: &[LayerReport]) -> WorldLayers {
    WorldLayers {
        world_id: world.id.to_string(),
        name: world.name.clone(),
        layers: reports
            .iter()
            .map(|report| LayerInfo {
                layer: report.layer.number(),
                players: report.players,
                full: report.full,
                ping_address: world
                    .layer(report.layer)
                    .map(|layer| layer.ping_address.clone()),
            })
            .collect(),
    }
}

/// The wish for `world` among a launcher's `wishes`; an empty one when it names none for it. A
/// number that is no layer is an error.
fn wish_for(wishes: &LayerWishes, world: Uuid) -> Result<LayerWish, LayerIdError> {
    let id = world.to_string();
    let Some(WorldWish { layer, pings, .. }) =
        wishes.worlds.iter().find(|wish| wish.world_id == id)
    else {
        return Ok(LayerWish::default());
    };
    Ok(LayerWish {
        layer: layer.map(LayerId::try_from).transpose()?,
        pings: pings
            .iter()
            .take(usize::from(MAX_LAYERS))
            .map(|ping| {
                Ok(LayerPing {
                    layer: LayerId::try_from(ping.layer)?,
                    ping_ms: ping.ping_ms,
                })
            })
            .collect::<Result<_, LayerIdError>>()?,
    })
}

/// The gateway `character` with `wish` connects to: the one of the layer the director will give
/// it. The gateway of the world when the layer names none, or when the director does not say:
/// each gateway serves every layer, only on a longer way.
pub async fn gateway_address(
    bus: Option<&Bus>,
    world: &WorldConfig,
    character: Uuid,
    wish: LayerWish,
) -> String {
    let of_world = || world.rep_address.clone();
    let Some(bus) = bus.filter(|_| !world.layers.is_empty()) else {
        return of_world();
    };
    let ask = LayerAsk { character, wish };
    let answer = bus
        .request::<LayerAsk, LayerAnswer>(subject::director_layer(world.id), &ask, DIRECTOR_TIMEOUT)
        .await;
    match answer {
        Ok(LayerAnswer::Layer(layer)) => world
            .layer(layer)
            .map_or_else(of_world, |layer| layer.rep_address.clone()),
        Ok(LayerAnswer::NoLayer) => of_world(),
        Err(error) => {
            tracing::warn!(%character, %error, "no word on the layer; the world's gateway serves it");
            of_world()
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::extract::connect_info::MockConnectInfo;
    use nw_protocol::launcher_api::{AuthMode, LayerTime};

    use super::*;
    use crate::config::tests::layered_world;
    use crate::launcher::tests::{app, register_ok, send, state};
    use crate::memory::MemoryQueue;

    fn layer(number: u16) -> LayerId {
        LayerId::try_from(number).expect("a layer")
    }

    #[test]
    fn the_launcher_sees_each_live_layer_with_the_place_to_ping() {
        let world = layered_world();
        let report = |number, players, full| LayerReport {
            layer: layer(number),
            players,
            full,
        };
        let shown = world_layers(&world, &[report(1, 10, false), report(2, 90, true)]);
        assert_eq!(shown.world_id, world.id.to_string());
        assert_eq!(shown.layers.len(), 2);
        assert_eq!(shown.layers[0].ping_address, None, "this server");
        assert_eq!(
            shown.layers[1],
            LayerInfo {
                layer: 2,
                players: 90,
                full: true,
                ping_address: Some(world.layers[0].ping_address.clone()),
            }
        );
    }

    #[test]
    fn a_wish_counts_for_its_world_only() {
        let world = Uuid::from_u128(1);
        let wishes = LayerWishes {
            worlds: vec![WorldWish {
                world_id: world.to_string(),
                layer: Some(2),
                pings: vec![LayerTime {
                    layer: 1,
                    ping_ms: 30,
                }],
            }],
        };
        let wish = wish_for(&wishes, world).expect("a wish");
        assert_eq!(wish.layer, Some(layer(2)));
        assert_eq!(
            wish.pings,
            [LayerPing {
                layer: layer(1),
                ping_ms: 30
            }]
        );
        let other = wish_for(&wishes, Uuid::from_u128(2));
        assert_eq!(other, Ok(LayerWish::default()));
        let mut bad = wishes;
        bad.worlds[0].layer = Some(0);
        assert_eq!(wish_for(&bad, world), Err(LayerIdError(0)));
    }

    #[tokio::test]
    async fn the_launcher_reads_the_layers_and_leaves_its_wish() {
        const REPORT_MS: u64 = 60_000;
        let launcher = state(AuthMode::Password);
        let world = launcher.config.worlds[0].id;
        let session = register_ok(&app(launcher.clone())).await;
        let store = MemoryQueue::default();
        let routes = layers_router(LayersState {
            config: Arc::clone(&launcher.config),
            accounts: launcher.accounts.clone(),
            contact_keys: launcher.contact_keys.clone(),
            layers: store.clone(),
        })
        .layer(MockConnectInfo(crate::test_support::random_peer()));
        let report = LayerReport {
            layer: layer(2),
            players: 5,
            full: false,
        };
        store
            .set_layers(world, &[report], REPORT_MS)
            .await
            .expect("report");
        let (status, body) = send(&routes, "GET", LAYERS_PATH, None, "").await;
        assert_eq!(status, StatusCode::OK);
        let reply: LayersReply = serde_json::from_slice(&body).expect("layers");
        assert_eq!(reply.worlds[0].world_id, world.to_string());
        assert_eq!(reply.worlds[0].layers[0].layer, 2);

        let wishes = serde_json::to_string(&LayerWishes {
            worlds: vec![WorldWish {
                world_id: world.to_string(),
                layer: Some(2),
                pings: Vec::new(),
            }],
        })
        .expect("json");
        let (status, _) = send(&routes, "POST", LAYERS_PATH, None, &wishes).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "only with a session");
        let token = Some(session.launcher_token.as_str());
        let (status, _) = send(&routes, "POST", LAYERS_PATH, token, &wishes).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let account = launcher
            .accounts
            .launcher_session_account(crate::keys::token_hash(&session.launcher_token))
            .await
            .expect("store")
            .expect("account");
        let kept = store.wish(world, account.id).await.expect("wish");
        assert_eq!(kept.layer, Some(layer(2)));
        let (status, _) = send(&routes, "POST", LAYERS_PATH, token, "[]").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_world_without_the_bus_or_layer_gateways_has_one_gateway() {
        let world = layered_world();
        let address = gateway_address(None, &world, Uuid::nil(), LayerWish::default()).await;
        assert_eq!(address, world.rep_address);
    }
}
