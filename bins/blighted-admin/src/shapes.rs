// SPDX-License-Identifier: AGPL-3.0-or-later
//! The placed solids of the level (rocks, buildings, props) for the 3D page: the level collision
//! file that the sims read, loaded the first time a page asks for it, and its triangles around a
//! point (`GET /api/world/shapes?x=&y=&half=&max=`), sent as little-endian binary: three `u32`
//! (corner count, triangle count, 1 when complete), then x, y, z of each corner as `f32`, then
//! the three corner indices of each triangle as `u32`.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use nw_content::layout::{COLLISION, ContentLayout};
use nw_world::collision::LevelCollision;
use nw_world::collision_index::CollisionIndex;
use nw_world::collision_index::WorldTriangles;
use serde::Deserialize;
use tokio::sync::OnceCell;

use crate::server::AppState;

/// The route of the triangles around a point.
pub const SHAPES_ROUTE: &str = "/api/world/shapes";
/// Largest half side of the asked square, metres (our choice: the 3D page's view distance).
pub const SHAPES_MAX_HALF_M: f32 = 512.0;
/// Most triangles of one answer, and the budget when the page names none (our choice: a few
/// megabytes). Past it the largest bodies are kept, so a smaller budget keeps the rocks and
/// buildings and drops the small props first.
pub const SHAPES_MAX_TRIANGLES: usize = 200_000;
/// The binary answer's content type.
const BINARY: &str = "application/octet-stream";
/// Words (`u32`) of the binary answer's header.
pub const SHAPES_HEADER_WORDS: usize = 3;
/// Bytes of one `u32` or `f32`.
const WORD_BYTES: usize = 4;

/// The level collision file, read once on first use.
#[derive(Debug, Clone)]
pub struct LevelShapes {
    /// The content folder and the level of the collision file; `None` for an index already made.
    source: Option<(ContentLayout, String)>,
    index: Arc<OnceCell<Option<CollisionIndex>>>,
}

impl LevelShapes {
    /// The collision file of `level` in `layout`; nothing is read yet.
    pub fn new(layout: ContentLayout, level: String) -> Self {
        Self {
            source: Some((layout, level)),
            index: Arc::new(OnceCell::new()),
        }
    }

    /// The same shapes from an index already made (tests).
    pub fn of_index(index: CollisionIndex) -> Self {
        Self {
            source: None,
            index: Arc::new(OnceCell::new_with(Some(Some(index)))),
        }
    }

    /// The index, read from the file off the async threads the first time; `None` when the file
    /// cannot be read (logged once).
    async fn index(&self) -> Option<&CollisionIndex> {
        self.index
            .get_or_init(|| {
                let source = self.source.clone();
                async move {
                    let loaded = tokio::task::spawn_blocking(move || {
                        let (layout, level) = source.ok_or("no collision file")?;
                        LevelCollision::load(&layout, &level)
                            .map(CollisionIndex::new)
                            .map_err(|error| {
                                let path = layout.level_file(COLLISION, &level);
                                format!("{}: {error}", path.display())
                            })
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|read| read);
                    loaded
                        .inspect_err(|error| {
                            tracing::warn!(%error, "level collision file for the 3D page");
                        })
                        .ok()
                }
            })
            .await
            .as_ref()
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ShapeParams {
    x: f32,
    y: f32,
    half: f32,
    /// Most triangles of the answer; [`SHAPES_MAX_TRIANGLES`] when absent.
    max: Option<usize>,
}

/// The binary answer of `found` (see the module text).
pub fn encode_shapes(found: &WorldTriangles) -> Vec<u8> {
    let words = SHAPES_HEADER_WORDS + 3 * found.points.len() + 3 * found.triangles.len();
    let mut bytes = Vec::with_capacity(words * WORD_BYTES);
    let count = |length: usize| u32::try_from(length).unwrap_or(u32::MAX);
    bytes.extend_from_slice(&count(found.points.len()).to_le_bytes());
    bytes.extend_from_slice(&count(found.triangles.len()).to_le_bytes());
    bytes.extend_from_slice(&u32::from(found.complete).to_le_bytes());
    for value in found.points.iter().flatten() {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    for corner in found.triangles.iter().flatten() {
        bytes.extend_from_slice(&corner.to_le_bytes());
    }
    bytes
}

/// `GET`: the triangles of the solids that meet the square of half side `half` around (`x`, `y`),
/// at most `max`. A bad square or budget is a 400; a site without the collision file is a 404.
pub(crate) async fn shapes(
    State(state): State<AppState>,
    Query(params): Query<ShapeParams>,
) -> Response {
    if ![params.x, params.y, params.half]
        .iter()
        .all(|value| value.is_finite())
    {
        return (StatusCode::BAD_REQUEST, "x, y and half must be finite").into_response();
    }
    if params.half <= 0.0 || params.half > SHAPES_MAX_HALF_M {
        return (
            StatusCode::BAD_REQUEST,
            format!("half must be above 0 and at most {SHAPES_MAX_HALF_M} metres"),
        )
            .into_response();
    }
    let budget = params.max.unwrap_or(SHAPES_MAX_TRIANGLES);
    if budget == 0 || budget > SHAPES_MAX_TRIANGLES {
        return (
            StatusCode::BAD_REQUEST,
            format!("max must be above 0 and at most {SHAPES_MAX_TRIANGLES}"),
        )
            .into_response();
    }
    let Some(shapes) = &state.shapes else {
        return (StatusCode::NOT_FOUND, "this site serves no level shapes").into_response();
    };
    let Some(index) = shapes.index().await else {
        return (
            StatusCode::NOT_FOUND,
            "the level collision file cannot be read (content-tool collision writes it)",
        )
            .into_response();
    };
    let found = index.triangles_in(
        [params.x - params.half, params.y - params.half],
        [params.x + params.half, params.y + params.half],
        budget,
    );
    ([(header::CONTENT_TYPE, BINARY)], encode_shapes(&found)).into_response()
}
