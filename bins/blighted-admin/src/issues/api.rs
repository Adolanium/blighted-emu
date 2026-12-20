// SPDX-License-Identifier: AGPL-3.0-or-later
//! The issue routes: the list, a new issue, a change, the import of the outside list and of one
//! GitHub issue. The list lives in the global database: a site without one answers that.

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post, put};
use nw_db::{IssueFields, IssueRow, IssueStatus};
use serde::{Deserialize, Serialize};

use crate::issues::github::parse_issue_url;
use crate::issues::{fetch_outside, is_web_link};
use crate::server::AppState;

/// `GET`: the list; `POST`: a new issue.
pub const ISSUES_ROUTE: &str = "/api/issues";
/// `PUT`: changes one issue.
pub const ISSUE_ROUTE: &str = "/api/issues/{id}";
/// `POST`: imports the outside list of `[issues]`.
pub const IMPORT_ROUTE: &str = "/api/issues/import";
/// `POST`: imports one GitHub issue by its web address.
pub const GITHUB_ROUTE: &str = "/api/issues/github";
/// The source name of a GitHub issue.
const GITHUB_SOURCE: &str = "github";
const NO_DATABASE: &str = "the issue list needs the global database: set \
     [access] global_database in the admin config";
const NO_TITLE: &str = "an issue needs a title";
const BAD_LINK: &str = "a link must start with https:// or http://";
const NO_ISSUE: &str = "no such issue";
const NO_IMPORT: &str = "no outside list: set [issues] import_url in the admin config";
const NO_GITHUB: &str = "the GitHub import needs the [studio] section of the admin config";
const BAD_ISSUE_URL: &str =
    "not a GitHub issue address (https://github.com/<owner>/<repo>/issues/<number>)";

/// The issue routes; every change needs the admin header (the guard).
pub fn issue_routes() -> Router<AppState> {
    Router::new()
        .route(ISSUES_ROUTE, get(list).post(add))
        .route(ISSUE_ROUTE, put(change))
        .route(IMPORT_ROUTE, post(import))
        .route(GITHUB_ROUTE, post(github))
}

/// The list and what this site can do with it.
#[derive(Debug, Serialize)]
struct ListView {
    /// False on a site without the global database.
    available: bool,
    /// The name of the outside list, when `[issues]` is set.
    import_source: Option<String>,
    /// True when one GitHub issue can be imported.
    github: bool,
    issues: Vec<IssueRow>,
}

/// What the page sends for a new issue or a change.
#[derive(Debug, Deserialize)]
struct IssueForm {
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default = "new_status")]
    status: IssueStatus,
    #[serde(default)]
    taken_by: Option<String>,
    #[serde(default)]
    links: Vec<String>,
}

const fn new_status() -> IssueStatus {
    IssueStatus::New
}

/// The issue to import from GitHub.
#[derive(Debug, Deserialize)]
struct GitHubRequest {
    url: String,
}

/// The checked fields of a form, or the reason it is refused.
fn checked(form: IssueForm) -> Result<IssueFields, &'static str> {
    let title = form.title.trim();
    if title.is_empty() {
        return Err(NO_TITLE);
    }
    let links: Vec<String> = form
        .links
        .iter()
        .map(|link| link.trim().to_owned())
        .filter(|link| !link.is_empty())
        .collect();
    if !links.iter().all(|link| is_web_link(link)) {
        return Err(BAD_LINK);
    }
    Ok(IssueFields {
        title: title.to_owned(),
        body: form.body.trim().to_owned(),
        status: form.status,
        taken_by: form
            .taken_by
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty()),
        links,
    })
}

fn failed(error: impl ToString) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
}

fn no_database() -> Response {
    (StatusCode::NOT_FOUND, NO_DATABASE).into_response()
}

/// The list view of the site, read again after a change.
async fn view(state: &AppState) -> Response {
    let Some(store) = state.access.store() else {
        return Json(ListView {
            available: false,
            import_source: None,
            github: false,
            issues: Vec::new(),
        })
        .into_response();
    };
    match store.issues().await {
        Ok(issues) => Json(ListView {
            available: true,
            import_source: state
                .issues
                .as_ref()
                .map(|config| config.import_name.clone()),
            github: state.studio.is_some(),
            issues,
        })
        .into_response(),
        Err(error) => failed(error),
    }
}

async fn list(State(state): State<AppState>) -> Response {
    view(&state).await
}

async fn add(State(state): State<AppState>, Json(form): Json<IssueForm>) -> Response {
    let Some(store) = state.access.store() else {
        return no_database();
    };
    let fields = match checked(form) {
        Ok(fields) => fields,
        Err(reason) => return (StatusCode::BAD_REQUEST, reason).into_response(),
    };
    match store.create_issue(&fields).await {
        Ok(_) => view(&state).await,
        Err(error) => failed(error),
    }
}

async fn change(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<i64>,
    Json(form): Json<IssueForm>,
) -> Response {
    let Some(store) = state.access.store() else {
        return no_database();
    };
    let fields = match checked(form) {
        Ok(fields) => fields,
        Err(reason) => return (StatusCode::BAD_REQUEST, reason).into_response(),
    };
    match store.update_issue(id, &fields).await {
        Ok(true) => view(&state).await,
        Ok(false) => (StatusCode::NOT_FOUND, NO_ISSUE).into_response(),
        Err(error) => failed(error),
    }
}

async fn import(State(state): State<AppState>) -> Response {
    let Some(store) = state.access.store() else {
        return no_database();
    };
    let Some(config) = state.issues.as_ref() else {
        return (StatusCode::NOT_FOUND, NO_IMPORT).into_response();
    };
    let rows = match fetch_outside(&config.import_url).await {
        Ok(rows) => rows,
        Err(error) => return (StatusCode::BAD_GATEWAY, error).into_response(),
    };
    for row in &rows {
        let (Some(source_id), Some(fields)) = (row.source_id(), row.fields()) else {
            continue;
        };
        if let Err(error) = store
            .import_issue(&config.import_name, &source_id, &fields)
            .await
        {
            return failed(error);
        }
    }
    view(&state).await
}

async fn github(State(state): State<AppState>, Json(request): Json<GitHubRequest>) -> Response {
    let Some(store) = state.access.store() else {
        return no_database();
    };
    let Some(studio) = state.studio.as_ref() else {
        return (StatusCode::NOT_FOUND, NO_GITHUB).into_response();
    };
    let Some(issue) = parse_issue_url(&request.url) else {
        return (StatusCode::BAD_REQUEST, BAD_ISSUE_URL).into_response();
    };
    let read = match studio.github.issue(&issue).await {
        Ok(read) => read,
        Err(error) => return (StatusCode::BAD_GATEWAY, error).into_response(),
    };
    let fields = IssueFields {
        title: read.title,
        body: read.body.unwrap_or_default(),
        status: IssueStatus::New,
        taken_by: None,
        links: vec![read.html_url]
            .into_iter()
            .filter(|link| is_web_link(link))
            .collect(),
    };
    let source_id = format!("{}/{}#{}", issue.owner, issue.repo, issue.number);
    match store.import_issue(GITHUB_SOURCE, &source_id, &fields).await {
        Ok(_) => view(&state).await,
        Err(error) => failed(error),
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

    use super::*;
    use crate::access::store::Store;
    use crate::access::store::memory::MemoryStore;
    use crate::access::{Access, AccessMode};
    use crate::captures::Captures;
    use crate::config::IssuesConfig;
    use crate::guard::{ADMIN_HEADER, ADMIN_HEADER_VALUE, AdminOrigin};
    use crate::server::router;
    use crate::world::tests::test_layer;

    const CAP: usize = 5_000;
    const LISTEN: &str = "127.0.0.1:9180";
    const SOURCE: &str = "triage";

    fn state(with_store: bool, issues: Option<IssuesConfig>) -> AppState {
        let store = with_store.then(|| Store::Memory(Arc::new(Mutex::new(MemoryStore::default()))));
        let state = AppState::new(
            test_layer(CAP),
            std::env::temp_dir(),
            AdminOrigin::of(LISTEN.parse().expect("address")),
            Captures::default(),
            None,
        )
        .with_access(Access::new(AccessMode::Local, store, None));
        match issues {
            Some(config) => state.with_issues(config),
            None => state,
        }
    }

    async fn call(state: &AppState, method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, LISTEN)
            .header(ADMIN_HEADER, ADMIN_HEADER_VALUE)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        let response = router(state.clone())
            .oneshot(request)
            .await
            .expect("answer");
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

    #[tokio::test]
    async fn issues_are_added_taken_and_fixed() {
        let state = state(true, None);
        let (status, empty) = call(&state, Method::GET, ISSUES_ROUTE, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(empty["available"], true);
        assert_eq!(empty["issues"], json!([]));
        let (status, added) = call(
            &state,
            Method::POST,
            ISSUES_ROUTE,
            json!({ "title": " doors stick ", "links": ["https://example.test/1"] }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let first = &added["issues"][0];
        assert_eq!(first["title"], "doors stick");
        assert_eq!(first["status"], "new");
        let uri = ISSUE_ROUTE.replace("{id}", &first["id"].to_string());
        let (status, taken) = call(
            &state,
            Method::PUT,
            &uri,
            json!({ "title": "doors stick", "status": "fixing", "taken_by": "gm one" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(taken["issues"][0]["status"], "fixing");
        assert_eq!(taken["issues"][0]["taken_by"], "gm one");
        let (status, _) = call(
            &state,
            Method::PUT,
            &ISSUE_ROUTE.replace("{id}", "99"),
            json!({ "title": "x" }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn an_issue_needs_a_title_and_web_links() {
        let state = state(true, None);
        for body in [
            json!({ "title": "  " }),
            json!({ "title": "t", "links": ["javascript:alert(1)"] }),
        ] {
            let (status, _) = call(&state, Method::POST, ISSUES_ROUTE, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn a_site_without_the_database_says_so() {
        let state = state(false, None);
        let (status, view) = call(&state, Method::GET, ISSUES_ROUTE, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(view["available"], false);
        let (status, _) = call(&state, Method::POST, ISSUES_ROUTE, json!({ "title": "t" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_import_is_off_without_its_section() {
        let state = state(true, None);
        let (status, _) = call(&state, Method::POST, IMPORT_ROUTE, Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, view) = call(&state, Method::GET, ISSUES_ROUTE, Value::Null).await;
        assert_eq!(view["import_source"], Value::Null);
        let (status, _) = call(
            &state,
            Method::POST,
            GITHUB_ROUTE,
            json!({ "url": "https://github.com/owner/repo/issues/1" }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// Serves `rows` as the outside list; its address.
    async fn outside_list(rows: Value) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let app = Router::new().route("/list", get(move || async move { Json(rows) }));
        tokio::spawn(async move { axum::serve(listener, app).await });
        format!("http://{address}/list")
    }

    #[tokio::test]
    async fn the_outside_list_is_imported_once_and_keeps_who_took_it() {
        let url = outside_list(json!([
            { "id": 7, "title": "fall damage", "status": "commented",
              "link": "https://example.test/7", "updated": "2026-12-19" },
            { "id": "no-title", "title": "" }
        ]))
        .await;
        let state = state(
            true,
            Some(IssuesConfig {
                import_url: url,
                import_name: SOURCE.to_owned(),
            }),
        );
        let (status, first) = call(&state, Method::POST, IMPORT_ROUTE, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["import_source"], SOURCE);
        let issues = first["issues"].as_array().expect("issues");
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["status"], "confirmed");
        assert_eq!(issues[0]["source"]["id"], "7");
        let uri = ISSUE_ROUTE.replace("{id}", &issues[0]["id"].to_string());
        call(
            &state,
            Method::PUT,
            &uri,
            json!({ "title": "fall damage", "status": "fixing", "taken_by": "gm one" }),
        )
        .await;
        let (_, again) = call(&state, Method::POST, IMPORT_ROUTE, Value::Null).await;
        let issues = again["issues"].as_array().expect("issues");
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["status"], "confirmed");
        assert_eq!(issues[0]["taken_by"], "gm one");
    }
}
