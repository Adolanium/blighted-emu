// SPDX-License-Identifier: AGPL-3.0-or-later
//! The coverage routes: the rows, what to record next, where each part came from, and where
//! retail saw each type ([`super::spots`]), with the floor plan of each map that has no map
//! tiles ([`super::maps`]). The capture index and the judge runs are read again only when their
//! files change; the spots are built once per capture index version, and each floor plan once
//! per version and map.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use nw_capture::is_open_world_level;
use nw_content::layout::ContentLayout;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, OnceCell};

use super::judge::{RunList, judge_types, run_folders};
use super::maps::{LevelGrounds, PlanBox, floor_plan, load_ground};
use super::spots::{SpotJobs, SpotMap, SpotsNow, SpotsSlot, TypeSpot};
use super::{CaptureCounts, JudgeTypes, NextRecording, Row, Side, record_next, rows};
use crate::captures::Captures;
use crate::config::CoverageConfig;
use crate::live::lock;
use crate::live::state::WireTotals;
use crate::places::Place;
use crate::server::{AppState, png_response};
use crate::world::WorldLayer;

/// `GET`: the coverage view.
pub const COVERAGE_ROUTE: &str = "/api/coverage";
/// `GET`: where retail saw one type.
pub const SPOTS_ROUTE: &str = "/api/coverage/spots";
/// `GET ?level=`: the floor plan of a map that has no map tiles (PNG).
pub const PLAN_ROUTE: &str = "/api/coverage/plan";
/// The name of the open world in the map list.
const OPEN_WORLD_NAME: &str = "Open world";
const NO_PLAN: &str = "no floor plan for this map";
/// The places a "go to" line names at most.
const NEAR_LIMIT: usize = 3;
const NOT_SET: &str = "Coverage is off. On the Settings page, pick a captures folder that holds \
     a capture index (capindex of the tools repo writes it), or set [coverage] capture_index in \
     the admin config.";

/// The files coverage reads; the Settings page changes them while the site runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoveragePaths {
    /// The capture index; coverage is off without one.
    pub capture_index: Option<PathBuf>,
    /// The folder of the retail-bot run folders.
    pub judge_runs: Option<PathBuf>,
    /// The real folders a link among the runs may lead into; `None` follows every link (a
    /// folder of the admin config).
    pub judge_fence: Option<Vec<PathBuf>>,
}

/// A version of the capture index: its path and when it last changed.
pub type IndexVersion = (PathBuf, SystemTime);

/// The coverage files and what was read of them last.
#[derive(Debug, Default)]
pub struct Coverage {
    paths: RwLock<CoveragePaths>,
    index: AsyncMutex<Option<(IndexVersion, Arc<CaptureCounts>)>>,
    judges: AsyncMutex<Option<(RunList, Arc<JudgeTypes>)>>,
    spots: Arc<SpotsSlot>,
    plans: Mutex<Plans>,
}

/// A floor plan drawn once: the PNG bytes, `None` when the map could not be drawn.
type DrawnPlan = Arc<OnceCell<Option<Arc<Vec<u8>>>>>;

/// The floor plans of one capture index version, by level folder.
#[derive(Debug, Default)]
struct Plans {
    stamp: String,
    drawn: HashMap<String, DrawnPlan>,
}

/// The cache stamp of a capture index version.
fn stamp_of(version: &IndexVersion) -> String {
    let nanos = version
        .1
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{nanos}")
}

impl Coverage {
    /// Coverage of `config`, off without one; nothing is read before the first request.
    pub fn new(config: Option<&CoverageConfig>) -> Self {
        Self {
            paths: RwLock::new(CoveragePaths {
                capture_index: config.map(|config| config.capture_index.clone()),
                judge_runs: config.and_then(|config| config.judge_runs.clone()),
                judge_fence: None,
            }),
            ..Self::default()
        }
    }

    /// The files read now.
    pub fn paths(&self) -> CoveragePaths {
        self.paths
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Reads the capture index `path` from now on; `None` turns coverage off.
    pub fn set_capture_index(&self, path: Option<PathBuf>) {
        self.paths
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .capture_index = path;
    }

    /// Reads the retail-bot runs of `folder` from now on, with no link out of `fence`.
    pub fn set_judge_runs(&self, folder: PathBuf, fence: Vec<PathBuf>) {
        let mut paths = self.paths.write().unwrap_or_else(PoisonError::into_inner);
        paths.judge_runs = Some(folder);
        paths.judge_fence = Some(fence);
    }

    /// The version of the capture index read now; `None` when coverage is off, the error text
    /// when the file cannot be read.
    pub fn index_version(&self) -> Option<Result<IndexVersion, String>> {
        let path = self.paths().capture_index?;
        Some(
            std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .map(|changed| (path.clone(), changed))
                .map_err(|error| format!("{}: {error}", path.display())),
        )
    }

    /// The capture index counts of `version`, read again when the file changed.
    async fn counts(&self, version: IndexVersion) -> Result<Arc<CaptureCounts>, String> {
        let mut held = self.index.lock().await;
        if let Some((seen, counts)) = held.as_ref()
            && *seen == version
        {
            return Ok(counts.clone());
        }
        let path = version.0.clone();
        let counts = tokio::task::spawn_blocking(move || {
            std::fs::read_to_string(&path)
                .map(|text| Arc::new(CaptureCounts::parse(&text)))
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .await
        .map_err(|error| error.to_string())??;
        *held = Some((version, counts.clone()));
        Ok(counts)
    }

    /// The spots of the capture index `version`: the retail recordings of `counts` that the
    /// captures folder lists are read once, in the background, with the levels of `content`
    /// (and the open world terrain of `world`) for the paths that name no level.
    fn spots(
        &self,
        version: &IndexVersion,
        counts: &CaptureCounts,
        captures: &Captures,
        content: Option<&ContentLayout>,
        world: Arc<WorldLayer>,
    ) -> SpotsNow {
        self.spots.get(&version.0, &stamp_of(version), || {
            let sessions = captures.sessions();
            let paths: BTreeMap<&str, &PathBuf> = sessions
                .iter()
                .map(|session| (session.id.as_str(), &session.path))
                .collect();
            let open_world = is_open_world_level(&world.world().level.name).then_some(world);
            SpotJobs {
                recordings: counts
                    .recordings
                    .iter()
                    .filter_map(|id| Some((id.clone(), (*paths.get(id.as_str())?).clone())))
                    .collect(),
                grounds: content.map_or_else(LevelGrounds::default, |layout| {
                    LevelGrounds::of_content(layout, open_world)
                }),
            }
        })
    }

    /// The floor plan PNG of the level `level` of `map` (capture index version `stamp`), drawn
    /// from the collision file of `content` once; `None` when it cannot be drawn.
    async fn plan(
        &self,
        stamp: &str,
        map: Arc<SpotMap>,
        level: &str,
        content: ContentLayout,
    ) -> Option<Arc<Vec<u8>>> {
        let number = map.level_of_name(level)?;
        let plan_box = map.plan_box(number)?;
        let drawn = {
            let mut plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
            if plans.stamp != stamp {
                *plans = Plans {
                    stamp: stamp.to_owned(),
                    drawn: HashMap::new(),
                };
            }
            plans.drawn.entry(level.to_owned()).or_default().clone()
        };
        let level = level.to_owned();
        drawn
            .get_or_init(|| async move {
                tokio::task::spawn_blocking(move || {
                    let ground = load_ground(&content, None, &level)?;
                    floor_plan(&ground, &plan_box).map(Arc::new)
                })
                .await
                .ok()
                .flatten()
            })
            .await
            .clone()
    }

    /// The judge run types, read again when a run was added, removed or changed.
    async fn judges(&self) -> Arc<JudgeTypes> {
        let paths = self.paths();
        let Some(dir) = paths.judge_runs else {
            return Arc::default();
        };
        let runs = run_folders(&dir, paths.judge_fence.as_deref());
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

/// How far the spots are.
#[derive(Debug, Default, Serialize)]
struct SpotsState {
    /// True when they are read.
    ready: bool,
    /// Recordings read.
    read: u32,
    /// Recordings to read.
    total: u32,
    /// Recordings that could not be read.
    failed: u32,
}

impl SpotsState {
    fn of(now: &SpotsNow) -> Self {
        match now {
            SpotsNow::Building { read, total } => Self {
                ready: false,
                read: *read,
                total: *total,
                failed: 0,
            },
            SpotsNow::Ready(map) => {
                let total = u32::try_from(map.recordings.len()).unwrap_or(u32::MAX) + map.failed;
                Self {
                    ready: true,
                    read: total,
                    total,
                    failed: map.failed,
                }
            }
        }
    }
}

/// A place near which retail saw a type.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct NearPlace {
    name: String,
    region: String,
    count: u32,
}

/// One pin: where a spot was, and its recording and time for the replay.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Pin {
    session: String,
    at_ms: u64,
    x: f32,
    y: f32,
    /// False when the map of the spot is not known (drawn on the open-world map).
    known: bool,
}

/// One map where retail saw a type, with its pins.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct MapPins {
    /// The level folder; `None` for the open-world map (with the spots of no known map).
    level: Option<String>,
    /// Its English name, else its level folder.
    name: String,
    /// Spots on it.
    count: u32,
    pins: Vec<Pin>,
    /// The ground area of its floor plan ([`PLAN_ROUTE`]); `None` on the open-world map.
    plan: Option<PlanBox>,
}

/// Where retail saw one type.
#[derive(Debug, Default, Serialize)]
struct SpotsView {
    /// False when coverage is off or the capture index does not read.
    available: bool,
    next_step: Option<String>,
    spots: SpotsState,
    /// The open world first, then the other maps, most spots first.
    maps: Vec<MapPins>,
    near: Vec<NearPlace>,
    /// Recordings whose map was found from the ground under the player.
    guessed: u32,
}

/// The maps of `spots`: the open world (with the spots of no known map), then each other map,
/// most spots first; `name_of` names a level folder. An open world with no spot is left out.
fn maps_of(
    map: &SpotMap,
    spots: &[TypeSpot],
    name_of: impl Fn(&str) -> Option<String>,
) -> Vec<MapPins> {
    let mut open = MapPins {
        level: None,
        name: OPEN_WORLD_NAME.to_owned(),
        count: 0,
        pins: Vec::new(),
        plan: None,
    };
    let mut others: BTreeMap<u32, MapPins> = BTreeMap::new();
    for spot in spots {
        let pin = Pin {
            session: map
                .recordings
                .get(spot.recording as usize)
                .cloned()
                .unwrap_or_default(),
            at_ms: spot.at_ms,
            x: spot.x,
            y: spot.y,
            known: spot.level.is_some(),
        };
        let other = match (map.open_world(spot.level), spot.level) {
            (Some(false), Some(level)) => Some(level),
            _ => None,
        };
        let held = match other {
            Some(level) => others.entry(level).or_insert_with(|| {
                let folder = map.levels.get(level as usize).cloned().unwrap_or_default();
                MapPins {
                    name: name_of(&folder).unwrap_or_else(|| folder.clone()),
                    level: Some(folder),
                    count: 0,
                    pins: Vec::new(),
                    plan: map.plan_box(level),
                }
            }),
            None => &mut open,
        };
        held.count += 1;
        held.pins.push(pin);
    }
    let mut others: Vec<MapPins> = others.into_values().collect();
    others.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then(left.name.cmp(&right.name))
    });
    (open.count > 0)
        .then_some(open)
        .into_iter()
        .chain(others)
        .collect()
}

/// The known pins of the open-world map of `maps`.
fn open_world_pins(maps: &[MapPins]) -> Vec<&Pin> {
    maps.iter()
        .filter(|held| held.level.is_none())
        .flat_map(|held| &held.pins)
        .filter(|pin| pin.known)
        .collect()
}

/// The places nearest the most pins, [`NEAR_LIMIT`] at most.
fn near(pins: &[&Pin], places: &[Place]) -> Vec<NearPlace> {
    let mut counts: BTreeMap<usize, u32> = BTreeMap::new();
    for pin in pins {
        let nearest = places.iter().enumerate().min_by(|(_, left), (_, right)| {
            let distance = |place: &Place| (place.x - pin.x).powi(2) + (place.y - pin.y).powi(2);
            distance(left).total_cmp(&distance(right))
        });
        if let Some((at, _)) = nearest {
            *counts.entry(at).or_default() += 1;
        }
    }
    let mut near: Vec<NearPlace> = counts
        .into_iter()
        .map(|(at, count)| NearPlace {
            name: places[at].name.clone(),
            region: places[at].region.clone(),
            count,
        })
        .collect();
    near.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then(left.name.cmp(&right.name))
    });
    near.truncate(NEAR_LIMIT);
    near
}

/// "Retail saw it near ..." for the places and the other maps of `maps`; `None` when there is
/// none.
fn go_to_text(near: &[NearPlace], maps: &[MapPins]) -> Option<String> {
    let others: Vec<&MapPins> = maps.iter().filter(|held| held.level.is_some()).collect();
    let named = |items: Vec<String>| items.join(", ");
    let mut parts = Vec::new();
    if !near.is_empty() {
        parts.push(format!(
            "near {}",
            named(
                near.iter()
                    .map(|place| format!("{} ({})", place.name, place.count))
                    .collect()
            )
        ));
    }
    if !others.is_empty() {
        parts.push(format!(
            "on the map {}",
            named(
                others
                    .iter()
                    .take(NEAR_LIMIT)
                    .map(|other| format!("{} ({})", other.name, other.count))
                    .collect()
            )
        ));
    }
    (!parts.is_empty()).then(|| format!("Retail saw it {}.", parts.join(" and ")))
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
    /// How far the spots of each type are.
    spots: SpotsState,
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
            spots: SpotsState::default(),
        }
    }
}

/// The coverage routes.
pub fn coverage_routes() -> Router<AppState> {
    Router::new()
        .route(COVERAGE_ROUTE, get(view))
        .route(SPOTS_ROUTE, get(spots))
        .route(PLAN_ROUTE, get(plan))
}

/// The capture index version and counts, or what to do.
async fn counts_now(state: &AppState) -> Result<(IndexVersion, Arc<CaptureCounts>), String> {
    let Some(version) = state.coverage.index_version() else {
        return Err(NOT_SET.to_owned());
    };
    let unreadable = |error: String| {
        format!(
            "The capture index does not read ({error}). Run capindex of the tools repo, or pick \
             another captures folder on the Settings page."
        )
    };
    let version = version.map_err(unreadable)?;
    let counts = state
        .coverage
        .counts(version.clone())
        .await
        .map_err(unreadable)?;
    Ok((version, counts))
}

async fn view(State(state): State<AppState>) -> Json<CoverageView> {
    let coverage = &state.coverage;
    let (version, counts) = match counts_now(&state).await {
        Ok(read) => read,
        Err(next_step) => return Json(CoverageView::unavailable(next_step)),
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
    let mut next = record_next(&rows, &counts);
    let world = state.world.get();
    let spots = coverage.spots(
        &version,
        &counts,
        &state.captures,
        state.content.as_ref(),
        world.clone(),
    );
    if let SpotsNow::Ready(map) = &spots {
        let name_of = |folder: &str| world.map_name(folder).map(str::to_owned);
        for item in &mut next {
            let Some(found) = map.by_type.get(&(item.side, item.index)) else {
                continue;
            };
            let maps = maps_of(map, found, name_of);
            item.go_to = go_to_text(&near(&open_world_pins(&maps), world.places()), &maps);
        }
    }
    Json(CoverageView {
        available: true,
        next_step: None,
        ledgers: counts.ledgers,
        since_unix_ms: totals.since_unix_ms,
        pages: totals.pages,
        judge_runs_set: coverage.paths().judge_runs.is_some(),
        judge_runs: judges.runs,
        rows,
        next,
        spots: SpotsState::of(&spots),
    })
}

/// A type to show the spots of.
#[derive(Debug, Deserialize)]
struct SpotsQuery {
    side: Side,
    index: u64,
}

async fn spots(State(state): State<AppState>, Query(query): Query<SpotsQuery>) -> Json<SpotsView> {
    let (version, counts) = match counts_now(&state).await {
        Ok(read) => read,
        Err(next_step) => {
            return Json(SpotsView {
                next_step: Some(next_step),
                ..SpotsView::default()
            });
        }
    };
    let world = state.world.get();
    let now = state.coverage.spots(
        &version,
        &counts,
        &state.captures,
        state.content.as_ref(),
        world.clone(),
    );
    let mut view = SpotsView {
        available: true,
        spots: SpotsState::of(&now),
        ..SpotsView::default()
    };
    if let SpotsNow::Ready(map) = &now {
        view.guessed = map.guessed;
        if let Some(found) = map.by_type.get(&(query.side, query.index)) {
            view.maps = maps_of(map, found, |folder| {
                world.map_name(folder).map(str::to_owned)
            });
            view.near = near(&open_world_pins(&view.maps), world.places());
        }
    }
    Json(view)
}

/// A map to draw the floor plan of.
#[derive(Debug, Deserialize)]
struct PlanQuery {
    /// Its level folder.
    level: String,
}

/// The floor plan of a map where retail saw types; only a level the spots name is drawn.
async fn plan(State(state): State<AppState>, Query(query): Query<PlanQuery>) -> Response {
    let not_found = |text: &str| (StatusCode::NOT_FOUND, text.to_owned()).into_response();
    if is_open_world_level(&query.level) {
        return not_found(NO_PLAN);
    }
    let Some(content) = state.content.clone() else {
        return not_found("this site has no content folder");
    };
    let (version, counts) = match counts_now(&state).await {
        Ok(read) => read,
        Err(next_step) => return not_found(&next_step),
    };
    let SpotsNow::Ready(map) = state.coverage.spots(
        &version,
        &counts,
        &state.captures,
        Some(&content),
        state.world.get(),
    ) else {
        return not_found("the recordings are still being read");
    };
    match state
        .coverage
        .plan(&stamp_of(&version), map, &query.level, content)
        .await
    {
        Some(png) => png_response(png.as_ref().clone()),
        None => not_found(NO_PLAN),
    }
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
    use crate::coverage::maps::PLAN_MARGIN_M;
    use crate::guard::AdminOrigin;
    use crate::server::router;
    use crate::world::tests::test_layer;

    const CAP: usize = 5_000;
    const MOVE: u64 = 1589;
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

    async fn get_text(state: AppState, uri: &str) -> (StatusCode, String) {
        let request = Request::builder()
            .uri(uri)
            .header(header::HOST, LISTEN)
            .body(Body::empty())
            .expect("request");
        let response = router(state).oneshot(request).await.expect("answer");
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn town(name: &str, x: f32) -> Place {
        Place {
            kind: crate::places::PlaceKind::Settlement,
            name: name.to_owned(),
            region: format!("{name} region"),
            x,
            y: 0.0,
            z: 0.0,
        }
    }

    #[test]
    fn each_map_gets_its_pins_and_the_go_to_line_names_them() {
        let open = std::str::from_utf8(nw_messages::OPEN_WORLD_LEVEL.map_name).expect("utf-8");
        let mut map = SpotMap {
            recordings: vec!["a/ledger.bin".to_owned()],
            levels: vec![open.to_ascii_lowercase(), "nw_dungeon_test".to_owned()],
            ..SpotMap::default()
        };
        let spot = |at_ms, level, x| TypeSpot {
            recording: 0,
            at_ms,
            level,
            x,
            y: 0.0,
            z: 7.0,
        };
        let spots = vec![
            spot(1, Some(0), 10.0),
            spot(2, None, 95.0),
            spot(3, Some(0), 12.0),
            spot(4, Some(1), 0.0),
            spot(5, Some(1), 30.0),
        ];
        map.by_type.insert((Side::Client, MOVE), spots.clone());
        let maps = maps_of(&map, &spots, |folder| {
            (folder == "nw_dungeon_test").then(|| "Test Dungeon".to_owned())
        });
        assert_eq!(maps.len(), 2);
        assert_eq!((maps[0].name.as_str(), maps[0].count), (OPEN_WORLD_NAME, 3));
        assert!(maps[0].pins[0].known && !maps[0].pins[1].known);
        assert_eq!(maps[0].pins[1].session, "a/ledger.bin");
        assert_eq!(maps[0].plan, None);
        let dungeon = &maps[1];
        assert_eq!(
            (
                dungeon.level.as_deref(),
                dungeon.name.as_str(),
                dungeon.count
            ),
            (Some("nw_dungeon_test"), "Test Dungeon", 2)
        );
        assert_eq!(dungeon.pins[1].at_ms, 5);
        let plan = dungeon.plan.expect("a plan box");
        assert_eq!(
            (plan.min_x, plan.max_x),
            (-PLAN_MARGIN_M, 30.0 + PLAN_MARGIN_M)
        );
        let pins = open_world_pins(&maps);
        assert_eq!(pins.len(), 2, "only the known open-world pins");
        let near = near(&pins, &[town("First Town", 0.0), town("Far Town", 100.0)]);
        assert_eq!(near.len(), 1);
        assert_eq!((near[0].name.as_str(), near[0].count), ("First Town", 2));
        assert_eq!(
            go_to_text(&near, &maps).as_deref(),
            Some("Retail saw it near First Town (2) and on the map Test Dungeon (2).")
        );
        assert_eq!(go_to_text(&[], &[]), None);
    }

    #[test]
    fn a_type_seen_only_in_an_instance_has_no_open_world_map() {
        let map = SpotMap {
            recordings: vec!["a/ledger.bin".to_owned()],
            levels: vec!["nw_dungeon_test".to_owned()],
            ..SpotMap::default()
        };
        let spots = [TypeSpot {
            recording: 0,
            at_ms: 1,
            level: Some(0),
            x: 0.0,
            y: 0.0,
            z: 0.0,
        }];
        let maps = maps_of(&map, &spots, |_| None);
        assert_eq!(maps.len(), 1);
        assert_eq!(
            maps[0].name, "nw_dungeon_test",
            "the folder when the data names none"
        );
    }

    #[tokio::test]
    async fn the_plan_route_refuses_the_open_world_and_a_site_without_content() {
        let open = std::str::from_utf8(nw_messages::OPEN_WORLD_LEVEL.map_name).expect("utf-8");
        let (status, _) = get_text(state(None), &format!("{PLAN_ROUTE}?level={open}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, text) = get_text(state(None), &format!("{PLAN_ROUTE}?level=nw_x")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(text, "this site has no content folder");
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
