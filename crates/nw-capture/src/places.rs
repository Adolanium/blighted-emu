// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where the recording player was when each message type came: one place per type, direction
//! and minute of a ledger. The place is the player's own track point (client input) nearest the
//! message time; the level is the one the last `LevelInfoChangedMsg` (1635) named, when one
//! came before. One light pass: bundles are not read.

use std::collections::BTreeMap;

use nw_messages::{
    BodyCodec, ClientInputMsg, LEVEL_INFO_CHANGED_MSG_TYPE_INDEX, OPEN_WORLD_LEVEL,
    RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX, level_name_of,
};

use crate::decode::Decoder;
use crate::index::TrackPoint;
use crate::ledger::{CLIENT_TO_SERVER, SERVER_TO_CLIENT, ledger_records};

/// A track point farther than this from a message's time is not where the message came.
pub const PLACE_GAP_MS: u64 = 30_000;
/// One place per type, direction and this long.
pub const PLACE_SPAN_MS: u64 = 60_000;
/// The most points of [`LedgerPlaces::unnamed_track`] (evenly spread).
pub const UNNAMED_TRACK_POINTS: usize = 64;

/// Where the recording player was when a message type came.
#[derive(Debug, Clone, PartialEq)]
pub struct TypePlace {
    /// Type index.
    pub type_index: u64,
    /// [`SERVER_TO_CLIENT`] or [`CLIENT_TO_SERVER`].
    pub direction: u32,
    /// The first message of the type in its minute (Unix milliseconds).
    pub time_ms: u64,
    /// The level the last level message named before it; `None` when none came before.
    pub level: Option<String>,
    /// The player's place.
    pub point: TrackPoint,
}

/// The places of one ledger.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LedgerPlaces {
    /// One per type, direction and minute that has a track point near enough.
    pub places: Vec<TypePlace>,
    /// The time of the first record (Unix milliseconds): a replay counts from it.
    pub first_ms: u64,
    /// The player's track before the first level message (all of it when none came), at most
    /// [`UNNAMED_TRACK_POINTS`] points evenly spread: the places whose level no message names.
    pub unnamed_track: Vec<TrackPoint>,
    /// The ledger error that ended the pass.
    pub error: Option<String>,
}

/// True when `level` (a [`TypePlace::level`] or a level folder name) is the open world.
pub fn is_open_world_level(level: &str) -> bool {
    level
        .as_bytes()
        .eq_ignore_ascii_case(OPEN_WORLD_LEVEL.map_name)
}

/// The point of `track` (sorted by time) nearest `time_ms`, when it is at most [`PLACE_GAP_MS`]
/// away.
pub fn place_at(track: &[TrackPoint], time_ms: u64) -> Option<TrackPoint> {
    let after = track.partition_point(|point| point.time_ms < time_ms);
    let before = after.checked_sub(1).map(|at| track[at]);
    [before, track.get(after).copied()]
        .into_iter()
        .flatten()
        .min_by_key(|point| point.time_ms.abs_diff(time_ms))
        .filter(|point| point.time_ms.abs_diff(time_ms) <= PLACE_GAP_MS)
}

/// At most `most` of `items`, evenly spread, in order.
pub fn evenly<T: Copy>(items: &[T], most: usize) -> Vec<T> {
    if items.len() <= most {
        return items.to_vec();
    }
    (0..most).map(|n| items[n * items.len() / most]).collect()
}

/// The level of `levels` (sorted by time) in force at `time_ms`.
fn level_at(levels: &[(u64, String)], time_ms: u64) -> Option<String> {
    let after = levels.partition_point(|(at, _)| *at <= time_ms);
    after.checked_sub(1).map(|at| levels[at].1.clone())
}

/// The places of the ledger `ledger`.
pub fn type_places(ledger: &[u8]) -> LedgerPlaces {
    let mut out = LedgerPlaces::default();
    let mut decoder = Decoder::new();
    let mut firsts: BTreeMap<(u64, u32, u64), u64> = BTreeMap::new();
    let mut track: Vec<TrackPoint> = Vec::new();
    let mut levels: Vec<(u64, String)> = Vec::new();
    for (number, record) in ledger_records(ledger).enumerate() {
        let record = match record {
            Ok(record) => record,
            Err(error) => {
                out.error = Some(error.to_string());
                break;
            }
        };
        if number == 0 {
            out.first_ms = record.time_ms;
        }
        for delivered in decoder.record(&record).envelopes {
            let Some(type_index) = delivered.envelope.type_index() else {
                continue;
            };
            let body = &delivered.envelope.body;
            match (record.direction, type_index) {
                (CLIENT_TO_SERVER, RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX) => {
                    if let Some(at) = ClientInputMsg::decode(body)
                        .ok()
                        .and_then(|input| input.newest_position())
                    {
                        let [x, y, z] = [at.x, at.y, at.z()];
                        if [x, y, z].iter().all(|value| value.is_finite()) {
                            track.push(TrackPoint {
                                time_ms: record.time_ms,
                                x,
                                y,
                                z,
                            });
                        }
                    }
                }
                (SERVER_TO_CLIENT, LEVEL_INFO_CHANGED_MSG_TYPE_INDEX) => {
                    if let Some(name) = level_name_of(body) {
                        levels.push((record.time_ms, name.to_owned()));
                    }
                }
                _ => {}
            }
            firsts
                .entry((type_index, record.direction, record.time_ms / PLACE_SPAN_MS))
                .or_insert(record.time_ms);
        }
    }
    track.sort_by_key(|point| point.time_ms);
    levels.sort_by_key(|(at, _)| *at);
    let named_from = levels.first().map_or(u64::MAX, |(at, _)| *at);
    let unnamed = &track[..track.partition_point(|point| point.time_ms < named_from)];
    out.unnamed_track = evenly(unnamed, UNNAMED_TRACK_POINTS);
    out.places = firsts
        .into_iter()
        .filter_map(|((type_index, direction, _), time_ms)| {
            Some(TypePlace {
                type_index,
                direction,
                time_ms,
                level: level_at(&levels, time_ms),
                point: place_at(&track, time_ms)?,
            })
        })
        .collect();
    out
}

#[cfg(test)]
mod tests {
    use nw_messages::InputPosition;
    use nw_reflect::PING_MSG_TYPE_INDEX;

    use super::*;
    use crate::test_support::{client_datagram, envelope, record_at, server_datagram_at};

    const START_MS: u64 = 1_700_000_040_000;
    const PING_BODY: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 7];

    fn point(time_ms: u64, x: f32) -> TrackPoint {
        TrackPoint {
            time_ms,
            x,
            y: 0.0,
            z: 0.0,
        }
    }

    #[test]
    fn only_the_open_world_level_is_the_open_world() {
        let open = std::str::from_utf8(OPEN_WORLD_LEVEL.map_name).expect("utf-8");
        assert!(is_open_world_level(open));
        assert!(
            is_open_world_level(&open.to_ascii_lowercase()),
            "the folder name"
        );
        assert!(!is_open_world_level("NW_Dungeon_Test"));
    }

    #[test]
    fn the_nearest_track_point_within_the_gap_is_the_place() {
        let track = [point(1_000, 1.0), point(5_000, 5.0), point(100_000, 9.0)];
        assert_eq!(place_at(&track, 4_000).map(|at| at.x), Some(5.0));
        assert_eq!(place_at(&track, 2_000).map(|at| at.x), Some(1.0));
        assert_eq!(place_at(&track, 0).map(|at| at.x), Some(1.0));
        assert_eq!(place_at(&track, 200_000), None, "past the gap");
        assert_eq!(place_at(&[], 1_000), None);
    }

    fn input_at(time_ms: u64, sequence: u16, x: f32, y: f32) -> Vec<u8> {
        let position = InputPosition::from_metres(x, y, 1.0).expect("finite");
        let input = nw_messages::ClientInputMsg::position(position)
            .encode()
            .expect("input");
        record_at(
            time_ms,
            CLIENT_TO_SERVER,
            &client_datagram(
                sequence,
                &[envelope(RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX, input)],
            ),
        )
    }

    fn level_body(name: &str) -> Vec<u8> {
        let mut body = vec![u8::try_from(name.len()).expect("short")];
        body.extend_from_slice(name.as_bytes());
        body
    }

    #[test]
    fn each_type_gets_the_players_place_and_level_once_a_minute() {
        let mut ledger = Vec::new();
        ledger.extend(input_at(START_MS, 10, 100.0, 200.0));
        ledger.extend(record_at(
            START_MS + 1_000,
            SERVER_TO_CLIENT,
            &server_datagram_at(0, &[envelope(PING_MSG_TYPE_INDEX, PING_BODY.to_vec())]),
        ));
        ledger.extend(record_at(
            START_MS + 2_000,
            SERVER_TO_CLIENT,
            &server_datagram_at(
                1,
                &[
                    envelope(PING_MSG_TYPE_INDEX, PING_BODY.to_vec()),
                    envelope(LEVEL_INFO_CHANGED_MSG_TYPE_INDEX, level_body("NW_Test01")),
                ],
            ),
        ));
        ledger.extend(input_at(START_MS + PLACE_SPAN_MS, 11, 300.0, 400.0));
        ledger.extend(record_at(
            START_MS + PLACE_SPAN_MS + 500,
            SERVER_TO_CLIENT,
            &server_datagram_at(2, &[envelope(PING_MSG_TYPE_INDEX, PING_BODY.to_vec())]),
        ));
        let places = type_places(&ledger);
        assert_eq!(places.error, None);
        assert_eq!(places.first_ms, START_MS);
        let pings: Vec<&TypePlace> = places
            .places
            .iter()
            .filter(|place| place.type_index == PING_MSG_TYPE_INDEX)
            .collect();
        assert_eq!(pings.len(), 2, "one place per minute");
        assert_eq!((pings[0].point.x, pings[0].point.y), (100.0, 200.0));
        assert_eq!(pings[0].level, None, "no level message came before it");
        assert_eq!((pings[1].point.x, pings[1].point.y), (300.0, 400.0));
        assert_eq!(pings[1].level.as_deref(), Some("NW_Test01"));
        assert_eq!(pings[1].direction, SERVER_TO_CLIENT);
        let unnamed: Vec<f32> = places.unnamed_track.iter().map(|at| at.x).collect();
        assert_eq!(unnamed, [100.0], "only the track before the level message");
    }

    #[test]
    fn the_unnamed_track_is_spread_evenly_and_capped() {
        let mut ledger = Vec::new();
        let count = u16::try_from(UNNAMED_TRACK_POINTS * 2).expect("small");
        for n in 0..count {
            ledger.extend(input_at(
                START_MS + u64::from(n) * 100,
                n,
                f32::from(n),
                0.0,
            ));
        }
        let places = type_places(&ledger);
        assert_eq!(places.unnamed_track.len(), UNNAMED_TRACK_POINTS);
        assert_eq!(places.unnamed_track[0].x, 0.0);
        assert_eq!(places.unnamed_track[1].x, 2.0, "every second point");
    }
}
