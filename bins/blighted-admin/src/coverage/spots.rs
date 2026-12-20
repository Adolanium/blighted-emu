// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where retail saw each message type: for every retail recording of the capture index, the
//! place of the recording player when the type came ([`nw_capture::type_places`]), one per
//! recording and minute, on the map the last level message named, or, before the first level
//! message, on the map whose ground carries the player's path ([`super::maps`]). Built in the
//! background, then kept in a cache file next to the capture index, for that version of the
//! index only.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use nw_capture::{
    CLIENT_TO_SERVER, LedgerPlaces, SERVER_TO_CLIENT, TypePlace, evenly, is_open_world_level,
    type_places,
};

use super::Side;
use super::maps::{LevelGrounds, PlanBox};

/// The most spots one recording gives one type (evenly spread over the recording).
pub const SPOTS_PER_RECORDING: usize = 10;
/// The most spots one type keeps (evenly spread over the recordings).
pub const SPOTS_PER_TYPE: usize = 2_000;
/// The most recordings read at once: each is read whole into memory.
const MOST_WORKERS: usize = 6;
/// One worker per this many cores.
const CORES_PER_WORKER: usize = 4;
/// The first line of a cache file; the index version follows it.
const CACHE_HEAD: &str = "# blighted-admin type spots 2";
const RECORDING_LINE: &str = "recording";
const LEVEL_LINE: &str = "level";
const SPOT_LINE: &str = "spot";
const FAILED_LINE: &str = "failed";
const GUESSED_LINE: &str = "guessed";
const CLIENT_MARK: &str = "C";
const SERVER_MARK: &str = "S";
/// A spot with no level.
const NO_LEVEL: &str = "-";
/// The file name of the cache next to the capture index.
const CACHE_EXTENSION: &str = "spots.tsv";
/// The name of the cache file while it is written.
const CACHE_PART_EXTENSION: &str = "spots.tsv.part";

/// One place where a type came.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeSpot {
    /// The recording, an index into [`SpotMap::recordings`].
    pub recording: u32,
    /// Milliseconds after the recording's first record.
    pub at_ms: u64,
    /// The level, an index into [`SpotMap::levels`]; `None` when it is not known.
    pub level: Option<u32>,
    /// East, metres.
    pub x: f32,
    /// North, metres.
    pub y: f32,
    /// Height, metres.
    pub z: f32,
}

/// Where retail saw each type.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpotMap {
    /// The recordings read, by id.
    pub recordings: Vec<String>,
    /// The level names met, as level folder names (lower case).
    pub levels: Vec<String>,
    /// The spots of each side and type.
    pub by_type: BTreeMap<(Side, u64), Vec<TypeSpot>>,
    /// Recordings that could not be read.
    pub failed: u32,
    /// Recordings whose map before their first level message was found from the ground.
    pub guessed: u32,
}

/// What a build of the spots reads.
#[derive(Debug, Default)]
pub struct SpotJobs {
    /// The recordings: id and file.
    pub recordings: Vec<(String, PathBuf)>,
    /// The levels a path with no level message may be on.
    pub grounds: LevelGrounds,
}

/// One spot of one recording: its level is an index into [`RecordingSpots::levels`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct RecordingSpot {
    at_ms: u64,
    level: Option<u32>,
    x: f32,
    y: f32,
    z: f32,
}

/// The spots of one recording, before they join the map.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecordingSpots {
    levels: Vec<String>,
    by_type: BTreeMap<(Side, u64), Vec<RecordingSpot>>,
    /// The map of the places before the first level message came from the ground.
    guessed: bool,
}

fn side_of(direction: u32) -> Option<Side> {
    match direction {
        CLIENT_TO_SERVER => Some(Side::Client),
        SERVER_TO_CLIENT => Some(Side::Server),
        _ => None,
    }
}

/// The number of the level `name` in `levels` (as its folder name, lower case), added when new.
fn level_number(levels: &mut Vec<String>, name: &str) -> u32 {
    let name = name.to_ascii_lowercase();
    let at = levels
        .iter()
        .position(|known| *known == name)
        .unwrap_or_else(|| {
            levels.push(name);
            levels.len() - 1
        });
    u32::try_from(at).unwrap_or(u32::MAX)
}

/// The spots of one recording's places: [`SPOTS_PER_RECORDING`] per type at most; `guessed`
/// when the map of the places before the first level message came from the ground
/// ([`LevelGrounds::settle`]).
pub fn recording_spots(places: &LedgerPlaces, guessed: bool) -> RecordingSpots {
    let mut grouped: BTreeMap<(Side, u64), Vec<&TypePlace>> = BTreeMap::new();
    for place in &places.places {
        if let Some(side) = side_of(place.direction) {
            grouped
                .entry((side, place.type_index))
                .or_default()
                .push(place);
        }
    }
    let mut spots = RecordingSpots {
        guessed,
        ..RecordingSpots::default()
    };
    for (key, list) in grouped {
        let kept = evenly(&list, SPOTS_PER_RECORDING)
            .into_iter()
            .map(|place| RecordingSpot {
                at_ms: place.time_ms.saturating_sub(places.first_ms),
                level: place
                    .level
                    .as_deref()
                    .map(|name| level_number(&mut spots.levels, name)),
                x: place.point.x,
                y: place.point.y,
                z: place.point.z,
            })
            .collect();
        spots.by_type.insert(key, kept);
    }
    spots
}

impl SpotMap {
    /// Adds the spots of the recording `id`.
    pub fn add(&mut self, id: &str, spots: RecordingSpots) {
        let recording = u32::try_from(self.recordings.len()).unwrap_or(u32::MAX);
        self.recordings.push(id.to_owned());
        self.guessed += u32::from(spots.guessed);
        let levels: Vec<u32> = spots
            .levels
            .iter()
            .map(|name| level_number(&mut self.levels, name))
            .collect();
        for (key, list) in spots.by_type {
            self.by_type
                .entry(key)
                .or_default()
                .extend(list.into_iter().map(|spot| TypeSpot {
                    recording,
                    at_ms: spot.at_ms,
                    level: spot.level.and_then(|at| levels.get(at as usize).copied()),
                    x: spot.x,
                    y: spot.y,
                    z: spot.z,
                }));
        }
    }

    /// Keeps [`SPOTS_PER_TYPE`] spots of each type at most.
    pub fn finish(&mut self) {
        for spots in self.by_type.values_mut() {
            if spots.len() > SPOTS_PER_TYPE {
                *spots = evenly(spots, SPOTS_PER_TYPE);
            }
        }
    }

    /// The floor plan area of the level `level`: around every spot of every type on it.
    pub fn plan_box(&self, level: u32) -> Option<PlanBox> {
        PlanBox::around(
            self.by_type
                .values()
                .flatten()
                .filter(|spot| spot.level == Some(level))
                .map(|spot| [spot.x, spot.y, spot.z]),
        )
    }

    /// The number of the level `name` (a level folder name), when a spot is on it.
    pub fn level_of_name(&self, name: &str) -> Option<u32> {
        let at = self.levels.iter().position(|known| known == name)?;
        u32::try_from(at).ok()
    }

    /// True for the open world, false for another map, `None` when the map is not known.
    pub fn open_world(&self, level: Option<u32>) -> Option<bool> {
        let name = self.levels.get(level? as usize)?;
        Some(is_open_world_level(name))
    }
}

/// Reads the recordings of `jobs` and returns where each type came; `read` counts the
/// recordings done. It reads the disk for a long time: call it on its own thread.
pub fn build(jobs: &SpotJobs, read: &AtomicU32) -> SpotMap {
    let grounds = &jobs.grounds;
    let jobs = &jobs.recordings;
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<RecordingSpots>>> =
        jobs.iter().map(|_| Mutex::new(None)).collect();
    let workers = std::thread::available_parallelism()
        .map_or(1, |cores| cores.get() / CORES_PER_WORKER)
        .clamp(1, MOST_WORKERS);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some((id, path)) = jobs.get(at) else {
                        break;
                    };
                    match std::fs::read(path) {
                        Ok(ledger) => {
                            let mut places = type_places(&ledger);
                            if let Some(error) = &places.error {
                                tracing::debug!(recording = %id, %error, "recording read in part");
                            }
                            let guessed = grounds.settle(&mut places);
                            *results[at]
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                                Some(recording_spots(&places, guessed));
                        }
                        Err(error) => tracing::warn!(recording = %id, %error, "recording not read"),
                    }
                    read.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    let mut map = SpotMap::default();
    for ((id, _), result) in jobs.iter().zip(results) {
        match result
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            Some(spots) => map.add(id, spots),
            None => map.failed += 1,
        }
    }
    map.finish();
    map
}

/// What a request gets of the spots.
#[derive(Debug, Clone)]
pub enum SpotsNow {
    /// The recordings are being read.
    Building {
        /// Recordings read.
        read: u32,
        /// Recordings to read.
        total: u32,
    },
    /// The spots of the capture index asked for.
    Ready(Arc<SpotMap>),
}

#[derive(Debug)]
enum Held {
    Building { read: Arc<AtomicU32>, total: u32 },
    Ready(Arc<SpotMap>),
}

/// The spots of one capture index version, built on a thread of their own once per version.
#[derive(Debug, Default)]
pub struct SpotsSlot(Mutex<Option<(String, Held)>>);

impl SpotsSlot {
    fn held(&self) -> std::sync::MutexGuard<'_, Option<(String, Held)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The spots of the capture index `index` at version `stamp`. When none are held or built
    /// for that version, a build of the recordings `jobs` starts (from the cache file when it
    /// has that version).
    pub fn get(
        self: &Arc<Self>,
        index: &Path,
        stamp: &str,
        jobs: impl FnOnce() -> SpotJobs,
    ) -> SpotsNow {
        let mut held = self.held();
        match held.as_ref() {
            Some((seen, Held::Ready(map))) if seen == stamp => return SpotsNow::Ready(map.clone()),
            Some((seen, Held::Building { read, total })) if seen == stamp => {
                return SpotsNow::Building {
                    read: read.load(Ordering::Relaxed),
                    total: *total,
                };
            }
            _ => {}
        }
        let jobs = jobs();
        let read = Arc::new(AtomicU32::new(0));
        let total = u32::try_from(jobs.recordings.len()).unwrap_or(u32::MAX);
        *held = Some((
            stamp.to_owned(),
            Held::Building {
                read: read.clone(),
                total,
            },
        ));
        drop(held);
        let slot = self.clone();
        let index = index.to_path_buf();
        let stamp = stamp.to_owned();
        let started = std::thread::Builder::new()
            .name("type-spots".to_owned())
            .spawn(move || {
                let map = load_cache(&index, &stamp).unwrap_or_else(|| {
                    tracing::info!(
                        recordings = jobs.recordings.len(),
                        "finding where retail saw each type"
                    );
                    let map = build(&jobs, &read);
                    save_cache(&index, &map, &stamp);
                    map
                });
                let mut held = slot.held();
                if held.as_ref().is_some_and(|(seen, _)| *seen == stamp) {
                    *held = Some((stamp, Held::Ready(Arc::new(map))));
                }
            });
        if let Err(error) = started {
            tracing::warn!(%error, "type spots thread not started");
            *self.held() = None;
        }
        SpotsNow::Building { read: 0, total }
    }
}

/// The cache file of the capture index `index`.
pub fn cache_path(index: &Path) -> PathBuf {
    index.with_extension(CACHE_EXTENSION)
}

fn side_mark(side: Side) -> &'static str {
    match side {
        Side::Client => CLIENT_MARK,
        Side::Server | Side::Unknown => SERVER_MARK,
    }
}

/// The cache text of `map` for the index version `stamp`.
pub fn cache_text(map: &SpotMap, stamp: &str) -> String {
    let mut text = format!(
        "{CACHE_HEAD}\t{stamp}\n{FAILED_LINE}\t{}\n{GUESSED_LINE}\t{}\n",
        map.failed, map.guessed
    );
    for (n, id) in map.recordings.iter().enumerate() {
        let _ = writeln!(text, "{RECORDING_LINE}\t{n}\t{id}");
    }
    for (n, name) in map.levels.iter().enumerate() {
        let _ = writeln!(text, "{LEVEL_LINE}\t{n}\t{name}");
    }
    for ((side, index), spots) in &map.by_type {
        for spot in spots {
            let level = spot
                .level
                .map_or_else(|| NO_LEVEL.to_owned(), |level| level.to_string());
            let _ = writeln!(
                text,
                "{SPOT_LINE}\t{}\t{index}\t{}\t{}\t{level}\t{}\t{}\t{}",
                side_mark(*side),
                spot.recording,
                spot.at_ms,
                spot.x,
                spot.y,
                spot.z
            );
        }
    }
    text
}

/// The map of the cache text `text` when it was written for the index version `stamp`.
pub fn parse_cache(text: &str, stamp: &str) -> Option<SpotMap> {
    let mut lines = text.lines();
    if lines.next()? != format!("{CACHE_HEAD}\t{stamp}") {
        return None;
    }
    let mut map = SpotMap::default();
    for line in lines {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            [FAILED_LINE, failed] => map.failed = failed.parse().ok()?,
            [GUESSED_LINE, guessed] => map.guessed = guessed.parse().ok()?,
            [RECORDING_LINE, _, id] => map.recordings.push((*id).to_owned()),
            [LEVEL_LINE, _, name] => map.levels.push((*name).to_owned()),
            [SPOT_LINE, side, index, recording, at_ms, level, x, y, z] => {
                let side = match *side {
                    CLIENT_MARK => Side::Client,
                    _ => Side::Server,
                };
                let level = match *level {
                    NO_LEVEL => None,
                    level => Some(level.parse().ok()?),
                };
                map.by_type
                    .entry((side, index.parse().ok()?))
                    .or_default()
                    .push(TypeSpot {
                        recording: recording.parse().ok()?,
                        at_ms: at_ms.parse().ok()?,
                        level,
                        x: x.parse().ok()?,
                        y: y.parse().ok()?,
                        z: z.parse().ok()?,
                    });
            }
            _ => return None,
        }
    }
    Some(map)
}

/// Writes the cache of `map` next to the capture index `index`; a failure only loses the cache.
pub fn save_cache(index: &Path, map: &SpotMap, stamp: &str) {
    let part = index.with_extension(CACHE_PART_EXTENSION);
    let written = std::fs::write(&part, cache_text(map, stamp))
        .and_then(|()| std::fs::rename(&part, cache_path(index)));
    if let Err(error) = written {
        tracing::warn!(%error, file = %part.display(), "type spots cache not written");
    }
}

/// The cached map of the capture index `index` at version `stamp`, when there is one.
pub fn load_cache(index: &Path, stamp: &str) -> Option<SpotMap> {
    parse_cache(&std::fs::read_to_string(cache_path(index)).ok()?, stamp)
}

#[cfg(test)]
mod tests {
    use nw_capture::TrackPoint;

    use super::*;

    const MOVE: u64 = 1589;
    const MINUTE_MS: u64 = 60_000;
    const START_MS: u64 = 1_000_000;

    fn place(type_index: u64, time_ms: u64, level: Option<&str>, x: f32) -> TypePlace {
        let z = x + 0.5;
        TypePlace {
            type_index,
            direction: CLIENT_TO_SERVER,
            time_ms,
            level: level.map(str::to_owned),
            point: TrackPoint {
                time_ms,
                x,
                y: 2.0,
                z,
            },
        }
    }

    fn places(list: Vec<TypePlace>) -> LedgerPlaces {
        LedgerPlaces {
            places: list,
            first_ms: START_MS,
            unnamed_track: Vec::new(),
            error: None,
        }
    }

    #[test]
    fn a_recording_gives_each_type_ten_spots_at_most_timed_from_its_start() {
        let list = (0..30)
            .map(|minute| place(MOVE, START_MS + minute * MINUTE_MS, None, 1.0))
            .collect();
        let spots = recording_spots(&places(list), false);
        let moves = &spots.by_type[&(Side::Client, MOVE)];
        assert_eq!(moves.len(), SPOTS_PER_RECORDING);
        assert_eq!(moves[0].at_ms, 0);
        assert_eq!(moves[1].at_ms, 3 * MINUTE_MS, "evenly spread");
    }

    #[test]
    fn the_map_joins_recordings_and_shares_their_levels() {
        let open = std::str::from_utf8(nw_messages::OPEN_WORLD_LEVEL.map_name).expect("utf-8");
        let mut map = SpotMap::default();
        map.add(
            "a/ledger.bin",
            recording_spots(&places(vec![place(MOVE, START_MS, Some(open), 1.0)]), false),
        );
        map.add(
            "b/ledger.bin",
            recording_spots(
                &places(vec![
                    place(MOVE, START_MS + MINUTE_MS, Some("NW_Dungeon_Test"), 5.0),
                    place(MOVE, START_MS + 2 * MINUTE_MS, Some(open), 6.0),
                    place(MOVE, START_MS + 3 * MINUTE_MS, None, 7.0),
                ]),
                false,
            ),
        );
        map.finish();
        let moves = &map.by_type[&(Side::Client, MOVE)];
        assert_eq!(moves.len(), 4);
        assert_eq!(map.levels.len(), 2);
        assert_eq!(map.open_world(moves[0].level), Some(true));
        assert_eq!(map.open_world(moves[1].level), Some(false));
        assert_eq!(moves[2].level, moves[0].level);
        assert_eq!(map.open_world(moves[3].level), None);
        assert_eq!((moves[1].recording, moves[1].at_ms), (1, MINUTE_MS));
        assert_eq!(moves[1].z, 5.5);
        assert_eq!(map.levels[1], "nw_dungeon_test", "the level folder name");
        assert_eq!(map.guessed, 0);
    }

    #[test]
    fn a_recording_whose_map_came_from_the_ground_is_counted() {
        let mut map = SpotMap::default();
        let list = vec![place(MOVE, START_MS, Some("nw_trial_test"), 1.0)];
        map.add("a/ledger.bin", recording_spots(&places(list.clone()), true));
        map.add("b/ledger.bin", recording_spots(&places(list), false));
        assert_eq!(map.guessed, 1);
        assert_eq!(map.levels, ["nw_trial_test"]);
    }

    #[test]
    fn the_cache_reads_back_for_its_index_version_only() {
        let mut map = SpotMap::default();
        map.add(
            "a/ledger.bin",
            recording_spots(
                &places(vec![
                    place(MOVE, START_MS, Some("NW_Dungeon_Test"), 1.5),
                    place(MOVE, START_MS + MINUTE_MS, None, -2.25),
                ]),
                false,
            ),
        );
        map.failed = 2;
        map.guessed = 1;
        let text = cache_text(&map, "7");
        assert_eq!(parse_cache(&text, "7"), Some(map));
        assert_eq!(parse_cache(&text, "8"), None);
        assert_eq!(parse_cache("broken", "7"), None);
    }

    #[test]
    fn the_slot_builds_once_per_index_version_and_keeps_the_cache() {
        let dir = tempfile::tempdir().expect("dir");
        let index = dir.path().join("capture-index.tsv");
        let slot = Arc::new(SpotsSlot::default());
        let asked = AtomicU32::new(0);
        let jobs = || {
            asked.fetch_add(1, Ordering::Relaxed);
            SpotJobs {
                recordings: vec![("gone/ledger.bin".to_owned(), dir.path().join("gone"))],
                grounds: LevelGrounds::default(),
            }
        };
        let mut now = slot.get(&index, "1", jobs);
        while let SpotsNow::Building { .. } = now {
            std::thread::yield_now();
            now = slot.get(&index, "1", jobs);
        }
        let SpotsNow::Ready(map) = now else {
            unreachable!("the loop ends on ready");
        };
        assert_eq!((map.failed, asked.load(Ordering::Relaxed)), (1, 1));
        assert!(cache_path(&index).is_file());
        assert!(matches!(
            slot.get(&index, "2", jobs),
            SpotsNow::Building { total: 1, .. }
        ));
        assert_eq!(
            asked.load(Ordering::Relaxed),
            2,
            "a new version builds again"
        );
    }

    #[test]
    fn a_missing_recording_is_counted_as_failed() {
        let dir = tempfile::tempdir().expect("dir");
        let read = AtomicU32::new(0);
        let map = build(
            &SpotJobs {
                recordings: vec![("gone/ledger.bin".to_owned(), dir.path().join("gone"))],
                grounds: LevelGrounds::default(),
            },
            &read,
        );
        assert_eq!((map.failed, read.load(Ordering::Relaxed)), (1, 1));
        assert!(map.recordings.is_empty());
    }
}
