// SPDX-License-Identifier: AGPL-3.0-or-later
//! The coverage route: the rows, what to record next, and where each part came from. The
//! capture index and the judge runs are read again only when their files change.

use std::sync::Arc;
use std::time::SystemTime;

use axum::Router;
use axum::extract::State;
use axum::response::Json;
use axum::routing::get;
use serde::Serialize;
use tokio::sync::Mutex as AsyncMutex;

use super::judge::{RunList, judge_types, run_folders};
use super::{CaptureCounts, JudgeTypes, NextRecording, Row, record_next, rows};
use crate::config::CoverageConfig;
use crate::live::lock;
use crate::live::state::WireTotals;
use crate::server::AppState;

/// `GET`: the coverage view.
pub const COVERAGE_ROUTE: &str = "/api/coverage";
const NOT_SET: &str = "Coverage is off. Set [coverage] capture_index in the admin config (the \
     file capindex writes), then restart the admin site.";

/// The coverage settings and the files read last.
#[derive(Debug)]
pub struct Coverage {
    config: CoverageConfig,
    index: AsyncMutex<Option<(SystemTime, Arc<CaptureCounts>)>>,
    judges: AsyncMutex<Option<(RunList, Arc<JudgeTypes>)>>,
}

impl Coverage {
    /// Coverage from `config`; nothing is read before the first request.
    pub fn new(config: CoverageConfig) -> Self {
        Self {
            config,
            index: AsyncMutex::default(),
            judges: AsyncMutex::default(),
        }
    }

    /// The capture index counts, read again when the file changed.
    async fn counts(&self) -> Result<Arc<CaptureCounts>, String> {
        let path = self.config.capture_index.clone();
        let changed = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let mut held = self.index.lock().await;
        if let Some((at, counts)) = held.as_ref()
            && *at == changed
        {
            return Ok(counts.clone());
        }
        let counts = tokio::task::spawn_blocking(move || {
            std::fs::read_to_string(&path)
                .map(|text| Arc::new(CaptureCounts::parse(&text)))
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .await
        .map_err(|error| error.to_string())??;
        *held = Some((changed, counts.clone()));
        Ok(counts)
    }

    /// The judge run types, read again when a run was added, removed or changed.
    async fn judges(&self) -> Arc<JudgeTypes> {
        let Some(dir) = self.config.judge_runs.clone() else {
            return Arc::default();
        };
        let runs = run_folders(&dir);
        let mut held = self.judges.lock().await;
        if let Some((seen, types)) = held.as_ref()
            && *seen == runs
        {
            return types.clone();
        }
        let listed = runs.clone();
        let types = tokio::task::spawn_blocking(move || Arc::new(judge_types(&listed)))
            .await
            .unwrap_or_default();
        *held = Some((runs, types.clone()));
        types
    }
}

/// What the page gets.
#[derive(Debug, Serialize)]
struct CoverageView {
    /// False when coverage is off or the capture index does not read.
    available: bool,
    /// Why it is not available, and what to do.
    next_step: Option<String>,
    /// Retail ledgers counted.
    ledgers: u32,
    /// The earliest sim start the server counts run from.
    since_unix_ms: Option<u64>,
    /// The metrics pages the server counts came from.
    pages: Vec<String>,
    /// True when the judge runs folder is set.
    judge_runs_set: bool,
    /// Judge runs read.
    judge_runs: u32,
    rows: Vec<Row>,
    next: Vec<NextRecording>,
}

impl CoverageView {
    fn unavailable(next_step: String) -> Self {
        Self {
            available: false,
            next_step: Some(next_step),
            ledgers: 0,
            since_unix_ms: None,
            pages: Vec::new(),
            judge_runs_set: false,
            judge_runs: 0,
            rows: Vec::new(),
            next: Vec::new(),
        }
    }
}

/// The coverage route.
pub fn coverage_routes() -> Router<AppState> {
    Router::new().route(COVERAGE_ROUTE, get(view))
}

async fn view(State(state): State<AppState>) -> Json<CoverageView> {
    let Some(coverage) = state.coverage.as_ref() else {
        return Json(CoverageView::unavailable(NOT_SET.to_owned()));
    };
    let counts = match coverage.counts().await {
        Ok(counts) => counts,
        Err(error) => {
            return Json(CoverageView::unavailable(format!(
                "The capture index does not read ({error}). Run capindex of the tools repo, or \
                 fix [coverage] capture_index in the admin config."
            )));
        }
    };
    let judges = coverage.judges().await;
    let totals = state
        .live
        .as_ref()
        .map(|live| lock(live.state()).wire_totals())
        .unwrap_or_else(WireTotals::default);
    let mut rows = rows(&counts, &totals, &judges);
    for row in rows.iter_mut().filter(|row| row.name.is_none()) {
        row.name = state.captures.labels.label(row.index).name;
    }
    let next = record_next(&rows, &counts);
    Json(CoverageView {
        available: true,
        next_step: None,
        ledgers: counts.ledgers,
        since_unix_ms: totals.since_unix_ms,
        pages: totals.pages,
        judge_runs_set: coverage.config.judge_runs.is_some(),
        judge_runs: judges.runs,
        rows,
        next,
    })
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use http_body_util::BodyExt;
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;
    use crate::captures::Captures;
    use crate::guard::AdminOrigin;
    use crate::server::router;
    use crate::world::tests::test_layer;

    const CAP: usize = 5_000;
    const LISTEN: &str = "127.0.0.1:9180";
    const INDEX: &str = "ledger\tretail/a/ledger.bin\t1\t1\tc\t1\t1\t600\t\tFirst Town\tp\t2026\t\n\
                         type\tretail/a/ledger.bin\tC\t1589\tMoveMsg\t100\n";

    fn state(coverage: Option<CoverageConfig>) -> AppState {
        let state = AppState::new(
            test_layer(CAP),
            std::env::temp_dir(),
            AdminOrigin::of(LISTEN.parse().expect("address")),
            Captures::default(),
            None,
        );
        match coverage {
            Some(config) => state.with_coverage(config),
            None => state,
        }
    }

    async fn get_view(state: AppState) -> Value {
        let request = Request::builder()
            .uri(COVERAGE_ROUTE)
            .header(header::HOST, LISTEN)
            .body(Body::empty())
            .expect("request");
        let response = router(state).oneshot(request).await.expect("answer");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        serde_json::from_slice(&bytes).expect("json")
    }

    #[tokio::test]
    async fn coverage_off_says_how_to_turn_it_on() {
        let view = get_view(state(None)).await;
        assert_eq!(view["available"], false);
        assert!(
            view["next_step"]
                .as_str()
                .expect("text")
                .contains("capture_index")
        );
    }

    #[tokio::test]
    async fn a_missing_index_says_what_to_run() {
        let dir = tempfile::tempdir().expect("dir");
        let view = get_view(state(Some(CoverageConfig {
            capture_index: dir.path().join("missing.tsv"),
            judge_runs: None,
        })))
        .await;
        assert_eq!(view["available"], false);
        assert!(
            view["next_step"]
                .as_str()
                .expect("text")
                .contains("capindex")
        );
    }

    #[tokio::test]
    async fn rows_without_sims_or_judge_runs_are_marked_not_read_and_not_judged() {
        let dir = tempfile::tempdir().expect("dir");
        let index = dir.path().join("capture-index.tsv");
        std::fs::write(&index, INDEX).expect("index");
        let view = get_view(state(Some(CoverageConfig {
            capture_index: index,
            judge_runs: Some(dir.path().join("runs")),
        })))
        .await;
        assert_eq!(view["available"], true);
        assert_eq!(view["ledgers"], 1);
        assert_eq!(view["pages"], serde_json::json!([]));
        assert_eq!(view["judge_runs_set"], true);
        let row = &view["rows"][0];
        assert_eq!(row["side"], "client");
        assert_eq!(row["class"], "server_not_read");
        assert_eq!(row["judge"], "not_judged");
        assert!(
            view["next"][0]["steps"]
                .as_str()
                .expect("steps")
                .contains("First Town")
        );
    }
}
