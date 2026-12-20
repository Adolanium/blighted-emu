// SPDX-License-Identifier: AGPL-3.0-or-later
//! The folder routes of the Settings page. Every route needs the game master rank: the folder
//! names of the server are not for every staff user. A pick is checked again on the server,
//! saved in the global database, written to the audit log, and used at once.

use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::{Extension, Router};
use nw_db::FolderKind;
use serde::{Deserialize, Serialize};

use super::{COUNT_LIMIT, FolderError, Holds, LISTED_COUNT_LIMIT, Roots, holds};
use crate::access::session::Actor;
use crate::gm::api::{GM_RANK, gm};
use crate::server::AppState;

/// `GET`: the folders used now; `POST`: picks one.
pub const FOLDERS_ROUTE: &str = "/api/settings/folders";
/// `GET`: the folders inside one folder, or the allowed roots.
pub const BROWSE_ROUTE: &str = "/api/settings/browse";
/// The audit command of a pick.
const PICK_COMMAND: &str = "pick_folder";
const PICKER_OFF: &str = "The folder picker is off. Set [folders] roots in the admin config to \
     the folders it may pick from, then restart the admin site.";
const NO_DATABASE: &str = "A picked folder is kept in the global database. Set [access] \
     global_database in the admin config to save a pick.";

/// The folder routes.
pub fn settings_routes() -> Router<AppState> {
    Router::new()
        .route(FOLDERS_ROUTE, get(folders).post(pick))
        .route(BROWSE_ROUTE, get(browse))
}

/// One folder the site uses.
#[derive(Debug, Serialize)]
struct UsedFolder {
    kind: FolderKind,
    /// The folder; `None` when none is set.
    path: Option<String>,
    /// What it holds.
    holds: Option<Holds>,
    /// Who picked it on the Settings page; `None` when it comes from the admin config.
    changed_by: Option<String>,
    changed_at_unix_ms: Option<i64>,
}

/// What the Settings page gets.
#[derive(Debug, Serialize)]
struct FoldersView {
    /// True when `[folders]` names roots.
    picker_on: bool,
    /// True when a pick can be saved.
    can_save: bool,
    /// Why a pick cannot be made or saved, and what to do.
    next_step: Option<String>,
    folders: Vec<UsedFolder>,
}

/// One listed folder.
#[derive(Debug, Serialize)]
struct ListedFolder {
    name: String,
    path: String,
    holds: Holds,
}

/// What a browse gets.
#[derive(Debug, Serialize)]
struct BrowseView {
    /// The folder shown; `None` for the list of roots.
    path: Option<String>,
    /// The folder above, when it is allowed.
    parent: Option<String>,
    /// What the folder shown holds.
    holds: Option<Holds>,
    folders: Vec<ListedFolder>,
}

/// A browse.
#[derive(Debug, Deserialize)]
struct BrowseQuery {
    kind: FolderKind,
    /// The folder to open; the roots without one.
    path: Option<String>,
}

/// A pick.
#[derive(Debug, Serialize, Deserialize)]
pub struct PickRequest {
    /// What the folder is for.
    pub kind: FolderKind,
    /// The folder.
    pub path: String,
}

fn text_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The folder of `kind` the site uses now.
fn used_folder(state: &AppState, kind: FolderKind) -> Option<PathBuf> {
    match kind {
        FolderKind::Captures => {
            Some(state.captures.folder()).filter(|dir| !dir.as_os_str().is_empty())
        }
        FolderKind::JudgeRuns => state.coverage.paths().judge_runs,
    }
}

/// Uses `folder` for `kind` from now on, with no link out of `roots` (it reads the disk: call
/// it off the request threads).
fn apply(state: &AppState, roots: &Roots, kind: FolderKind, folder: &Path, found: &Holds) {
    match kind {
        FolderKind::Captures => {
            state.captures.rescan(folder, roots.fence());
            state
                .coverage
                .set_capture_index(found.capture_index.clone());
        }
        FolderKind::JudgeRuns => state
            .coverage
            .set_judge_runs(folder.to_path_buf(), roots.paths().to_vec()),
    }
}

/// Runs `work` off the request threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work)
        .await
        .inspect_err(|error| tracing::warn!(%error, "folder work stopped"))
        .ok()
}

async fn folders_view(state: &AppState) -> FoldersView {
    let picked = match state.access.store() {
        Some(store) => store.picked_folders().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "picked folders");
            Vec::new()
        }),
        None => Vec::new(),
    };
    let mut folders = Vec::new();
    for kind in FolderKind::ALL {
        let path = used_folder(state, kind);
        let counted = path.clone();
        let found = match counted {
            Some(dir) => {
                let roots = state.folder_roots.clone();
                blocking(move || {
                    holds(
                        kind,
                        &dir,
                        roots.as_deref().and_then(Roots::fence),
                        COUNT_LIMIT,
                    )
                })
                .await
            }
            None => None,
        };
        let saved = picked
            .iter()
            .find(|folder| folder.kind == kind && path.as_deref() == Some(Path::new(&folder.path)));
        folders.push(UsedFolder {
            kind,
            path: path.as_deref().map(text_of),
            holds: found,
            changed_by: saved.map(|folder| folder.changed_by.clone()),
            changed_at_unix_ms: saved.map(|folder| folder.changed_at_unix_ms),
        });
    }
    let picker_on = state.folder_roots.is_some();
    let can_save = picker_on && state.access.store().is_some();
    let next_step = if !picker_on {
        Some(PICKER_OFF)
    } else if !can_save {
        Some(NO_DATABASE)
    } else {
        None
    };
    FoldersView {
        picker_on,
        can_save,
        next_step: next_step.map(str::to_owned),
        folders,
    }
}

async fn folders(State(state): State<AppState>, Extension(actor): Extension<Actor>) -> Response {
    let gm = gm(&state, &actor, "read_folders", String::new(), ());
    if let Some(refused) = gm.refused(GM_RANK).await {
        return refused;
    }
    Json(folders_view(&state).await).into_response()
}

fn listed(roots: &Roots, kind: FolderKind, dirs: Vec<PathBuf>) -> Vec<ListedFolder> {
    dirs.into_iter()
        .map(|dir| ListedFolder {
            name: dir
                .file_name()
                .map_or_else(|| text_of(&dir), |name| name.to_string_lossy().into_owned()),
            holds: holds(kind, &dir, roots.fence(), LISTED_COUNT_LIMIT),
            path: text_of(&dir),
        })
        .collect()
}

fn browse_view(
    roots: &Roots,
    kind: FolderKind,
    wanted: Option<&str>,
) -> Result<BrowseView, FolderError> {
    let Some(wanted) = wanted else {
        return Ok(BrowseView {
            path: None,
            parent: None,
            holds: None,
            folders: listed(roots, kind, roots.paths().to_vec()),
        });
    };
    let folder = roots.check(wanted)?;
    Ok(BrowseView {
        path: Some(text_of(&folder)),
        parent: roots.parent(&folder).as_deref().map(text_of),
        holds: Some(holds(kind, &folder, roots.fence(), COUNT_LIMIT)),
        folders: listed(roots, kind, roots.children(&folder)),
    })
}

async fn browse(
    State(state): State<AppState>,
    Extension(actor): Extension<Actor>,
    Query(query): Query<BrowseQuery>,
) -> Response {
    let gm = gm(&state, &actor, "browse_folders", String::new(), ());
    if let Some(refused) = gm.refused(GM_RANK).await {
        return refused;
    }
    let Some(roots) = state.folder_roots.clone() else {
        return (StatusCode::NOT_FOUND, PICKER_OFF).into_response();
    };
    let answer = blocking(move || browse_view(&roots, query.kind, query.path.as_deref())).await;
    match answer {
        Some(Ok(view)) => Json(view).into_response(),
        Some(Err(error)) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn pick(
    State(state): State<AppState>,
    Extension(actor): Extension<Actor>,
    Json(request): Json<PickRequest>,
) -> Response {
    let gm = gm(
        &state,
        &actor,
        PICK_COMMAND,
        request.kind.name().to_owned(),
        &request,
    );
    if let Some(refused) = gm.refused(GM_RANK).await {
        return refused;
    }
    let Some(roots) = state.folder_roots.clone() else {
        gm.audit("refused: picker off").await;
        return (StatusCode::NOT_FOUND, PICKER_OFF).into_response();
    };
    let Some(store) = state.access.store() else {
        gm.audit("refused: no database").await;
        return (StatusCode::NOT_FOUND, NO_DATABASE).into_response();
    };
    let kind = request.kind;
    let wanted = request.path.clone();
    let checking = roots.clone();
    let checked = blocking(move || {
        checking.check(&wanted).map(|folder| {
            let found = holds(kind, &folder, checking.fence(), COUNT_LIMIT);
            (folder, found)
        })
    })
    .await;
    let (folder, found) = match checked {
        Some(Ok(checked)) => checked,
        Some(Err(error)) => {
            let result = error.to_string();
            gm.audit(&format!("refused: {result}")).await;
            return (StatusCode::BAD_REQUEST, result).into_response();
        }
        None => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    if !found.usable {
        let result = format!("This folder holds nothing to use here: {}", found.text);
        gm.audit(&format!("refused: {result}")).await;
        return (StatusCode::BAD_REQUEST, result).into_response();
    }
    if let Err(error) = store
        .pick_folder(kind, &text_of(&folder), &actor.username)
        .await
    {
        let result = format!("failed: {error}");
        gm.audit(&result).await;
        return (StatusCode::INTERNAL_SERVER_ERROR, result).into_response();
    }
    let applied = state.clone();
    let used = folder.clone();
    blocking(move || apply(&applied, &roots, kind, &used, &found)).await;
    gm.audit(&format!("done: {}", text_of(&folder))).await;
    Json(folders_view(&state).await).into_response()
}

/// Uses the saved folders that still pass every check (the site start calls it).
pub async fn apply_saved(state: AppState) {
    let (Some(roots), Some(store)) = (state.folder_roots.clone(), state.access.store()) else {
        return;
    };
    let picked = match store.picked_folders().await {
        Ok(picked) => picked,
        Err(error) => {
            tracing::warn!(%error, "picked folders not read: the admin config folders are used");
            return;
        }
    };
    for saved in picked {
        let roots = roots.clone();
        let applied = state.clone();
        blocking(move || match roots.check(&saved.path) {
            Ok(folder) => {
                let found = holds(saved.kind, &folder, roots.fence(), COUNT_LIMIT);
                if found.usable {
                    apply(&applied, &roots, saved.kind, &folder, &found);
                } else {
                    tracing::warn!(folder = %saved.path, "picked folder holds nothing now: left out");
                }
            }
            Err(error) => {
                tracing::warn!(folder = %saved.path, %error, "picked folder left out");
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::body::Body;
    use axum::http::{Method, Request, header};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;
    use uuid::Uuid;

    use super::*;
    use crate::access::store::Store;
    use crate::access::store::memory::{MemoryStore, lock as lock_store};
    use crate::access::{Access, AccessMode};
    use crate::captures::Captures;
    use crate::captures::catalog::LEDGER_FILE;
    use crate::guard::{ADMIN_HEADER, ADMIN_HEADER_VALUE, AdminOrigin};
    use crate::settings::CAPTURE_INDEX_FILE;
    use crate::staff::{GAME_MASTER, MODERATOR};
    use crate::world::tests::test_layer;

    const CAP: usize = 5_000;
    const LISTEN: &str = "127.0.0.1:9180";

    struct Site {
        _dir: tempfile::TempDir,
        root: PathBuf,
        store: Arc<Mutex<MemoryStore>>,
        state: AppState,
    }

    /// root/rec/a/ledger.bin with a capture index, root/empty, and a memory store.
    fn site() -> Site {
        let dir = tempfile::tempdir().expect("dir");
        let root = std::fs::canonicalize(dir.path())
            .expect("real")
            .join("root");
        let recordings = root.join("rec");
        std::fs::create_dir_all(recordings.join("a")).expect("rec/a");
        std::fs::write(recordings.join("a").join(LEDGER_FILE), b"x").expect("ledger");
        std::fs::write(recordings.join(CAPTURE_INDEX_FILE), b"x").expect("index");
        std::fs::create_dir_all(root.join("empty")).expect("empty");
        let store = Arc::new(Mutex::new(MemoryStore::default()));
        let state = AppState::new(
            test_layer(CAP),
            std::env::temp_dir(),
            AdminOrigin::of(LISTEN.parse().expect("address")),
            Captures::default(),
            None,
        )
        .with_access(Access::new(
            AccessMode::Local,
            Some(Store::Memory(store.clone())),
            None,
        ))
        .with_folder_roots(Roots::new(std::slice::from_ref(&root)));
        Site {
            _dir: dir,
            root,
            store,
            state,
        }
    }

    fn request(method: Method, uri: &str, body: Option<&Value>) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, LISTEN)
            .header(ADMIN_HEADER, ADMIN_HEADER_VALUE)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("request")
    }

    /// The answer of the settings routes to `request` of an actor of `rank`.
    async fn send_as(
        site: &Site,
        rank: nw_db::AdminRank,
        request: Request<Body>,
    ) -> (StatusCode, Value) {
        let actor = Actor {
            account: Some(Uuid::from_u128(0x900)),
            username: "staffer".to_owned(),
            rank,
        };
        let response = settings_routes()
            .layer(Extension(actor))
            .with_state(site.state.clone())
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn pick_body(kind: &str, path: &Path) -> Value {
        json!({ "kind": kind, "path": path.to_str().expect("utf-8") })
    }

    fn results(site: &Site) -> Vec<String> {
        lock_store(&site.store)
            .audit
            .iter()
            .map(|entry| entry.result.clone())
            .collect()
    }

    #[tokio::test]
    async fn a_rank_below_game_master_is_refused_and_audited() {
        let site = site();
        let browse = format!("{BROWSE_ROUTE}?kind=captures");
        for request in [
            request(Method::GET, FOLDERS_ROUTE, None),
            request(Method::GET, &browse, None),
            request(
                Method::POST,
                FOLDERS_ROUTE,
                Some(&pick_body("captures", &site.root.join("rec"))),
            ),
        ] {
            assert_eq!(
                send_as(&site, MODERATOR, request).await.0,
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(results(&site), ["refused: rank"; 3]);
        assert!(lock_store(&site.store).folders.is_empty());
        let (status, view) = send_as(&site, GAME_MASTER, request(Method::GET, &browse, None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(view["folders"][0]["name"], "root");
    }

    #[tokio::test]
    async fn a_pick_inside_the_roots_is_saved_audited_and_used_at_once() {
        let site = site();
        let recordings = site.root.join("rec");
        let (status, view) = send_as(
            &site,
            GAME_MASTER,
            request(
                Method::POST,
                FOLDERS_ROUTE,
                Some(&pick_body("captures", &recordings)),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(site.state.captures.folder(), recordings);
        assert_eq!(site.state.captures.sessions().len(), 1);
        assert_eq!(
            site.state.coverage.paths().capture_index,
            Some(recordings.join(CAPTURE_INDEX_FILE))
        );
        assert_eq!(view["folders"][0]["changed_by"], "staffer");
        assert_eq!(
            view["folders"][0]["holds"]["text"],
            "1 recording, capture index found."
        );
        let saved = lock_store(&site.store).folders.clone();
        assert_eq!(saved.len(), 1);
        assert_eq!(Path::new(&saved[0].path), recordings);
        assert_eq!(results(&site), [format!("done: {}", recordings.display())]);
    }

    #[tokio::test]
    async fn a_pick_outside_with_dots_or_of_an_empty_folder_is_refused() {
        let site = site();
        let outside = site.root.parent().expect("parent").to_path_buf();
        let dotted = site.root.join("rec").join("..").join("..");
        for (kind, path) in [
            ("captures", outside),
            ("captures", dotted),
            ("captures", site.root.join("empty")),
            ("judge_runs", site.root.join("rec")),
        ] {
            let (status, _) = send_as(
                &site,
                GAME_MASTER,
                request(Method::POST, FOLDERS_ROUTE, Some(&pick_body(kind, &path))),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{}", path.display());
        }
        assert!(lock_store(&site.store).folders.is_empty());
        assert!(
            results(&site)
                .iter()
                .all(|result| result.starts_with("refused: "))
        );
        assert_eq!(site.state.captures.folder(), PathBuf::new());
    }

    #[tokio::test]
    async fn the_saved_folders_are_used_at_start_when_they_still_pass() {
        let site = site();
        let recordings = site.root.join("rec");
        site.state
            .access
            .store()
            .expect("store")
            .pick_folder(
                FolderKind::Captures,
                recordings.to_str().expect("utf-8"),
                "gm one",
            )
            .await
            .expect("pick");
        apply_saved(site.state.clone()).await;
        assert_eq!(site.state.captures.folder(), recordings);
    }
}
