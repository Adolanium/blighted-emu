// SPDX-License-Identifier: AGPL-3.0-or-later
//! The replay of a session: every track with places and the recording player's path, in one
//! little-endian binary answer that `web/replay.js` reads.
//!
//! Layout: [`REPLAY_HEADER_WORDS`] u32 (tracks, points); per track [`TRACK_WORDS`] u32 (key low
//! half, key high half, appearance, point count), the recording player first with key 0; then
//! per point [`POINT_WORDS`] words (u32 ms after the session start, f32 x, y, z), track by track.

use nw_capture::{SessionIndex, TrackPoint};

/// Words before the track table.
pub const REPLAY_HEADER_WORDS: usize = 2;
/// Words of one track row.
pub const TRACK_WORDS: usize = 4;
/// Words of one point.
pub const POINT_WORDS: usize = 4;
/// Bytes of one word.
const WORD_BYTES: usize = 4;
/// Bits in the low half of a key.
const KEY_HALF_BITS: u32 = 32;

/// One track of the replay.
struct ReplayTrack<'a> {
    key: u64,
    appearance: u32,
    points: &'a [TrackPoint],
}

fn word(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// The replay of `index`: the player path, then each track that has places.
pub fn encode_replay(index: &SessionIndex) -> Vec<u8> {
    let player = ReplayTrack {
        key: 0,
        appearance: 0,
        points: &index.player,
    };
    let tracks: Vec<ReplayTrack<'_>> = std::iter::once(player)
        .chain(
            index
                .tracks
                .iter()
                .filter(|track| !track.points.is_empty())
                .map(|track| ReplayTrack {
                    key: track.key,
                    appearance: track.appearance,
                    points: &track.points,
                }),
        )
        .collect();
    let point_count: usize = tracks.iter().map(|track| track.points.len()).sum();
    let words = REPLAY_HEADER_WORDS + tracks.len() * TRACK_WORDS + point_count * POINT_WORDS;
    let mut bytes = Vec::with_capacity(words * WORD_BYTES);
    bytes.extend_from_slice(&word(tracks.len()).to_le_bytes());
    bytes.extend_from_slice(&word(point_count).to_le_bytes());
    for track in &tracks {
        // The key is split into halves; the low half keeps the low bits by design.
        #[allow(clippy::cast_possible_truncation)]
        let low = track.key as u32;
        let high = u32::try_from(track.key >> KEY_HALF_BITS).unwrap_or(u32::MAX);
        for value in [low, high, track.appearance, word(track.points.len())] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    let start = index.summary.first_ms;
    for track in &tracks {
        for point in track.points {
            let after = u32::try_from(point.time_ms.saturating_sub(start)).unwrap_or(u32::MAX);
            bytes.extend_from_slice(&after.to_le_bytes());
            for value in [point.x, point.y, point.z] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use nw_capture::{Summary, Track};

    use super::*;

    const START_MS: u64 = 1_000;
    const TRACK_KEY: u64 = (7 << 32) | 9;

    fn point(time_ms: u64, x: f32) -> TrackPoint {
        TrackPoint {
            time_ms,
            x,
            y: x + 1.0,
            z: x + 2.0,
        }
    }

    fn words(bytes: &[u8]) -> Vec<u32> {
        bytes
            .chunks_exact(WORD_BYTES)
            .map(|chunk| u32::from_le_bytes(chunk.try_into().expect("four bytes")))
            .collect()
    }

    #[test]
    fn the_player_comes_first_and_tracks_without_places_are_left_out() {
        let index = SessionIndex {
            summary: Summary {
                first_ms: START_MS,
                ..Summary::default()
            },
            player: vec![point(START_MS + 10, 1.0)],
            tracks: vec![
                Track {
                    key: 5,
                    ..Track::default()
                },
                Track {
                    key: TRACK_KEY,
                    appearance: 2,
                    points: vec![point(START_MS + 20, 3.0), point(START_MS + 30, 4.0)],
                    ..Track::default()
                },
            ],
            ..SessionIndex::default()
        };
        let words = words(&encode_replay(&index));
        assert_eq!(&words[..REPLAY_HEADER_WORDS], &[2, 3]);
        let table = &words[REPLAY_HEADER_WORDS..REPLAY_HEADER_WORDS + 2 * TRACK_WORDS];
        assert_eq!(table, &[0, 0, 0, 1, 9, 7, 2, 2]);
        let points = &words[REPLAY_HEADER_WORDS + 2 * TRACK_WORDS..];
        assert_eq!(points.len(), 3 * POINT_WORDS);
        assert_eq!(points[0], 10);
        assert_eq!(f32::from_bits(points[1]), 1.0);
        assert_eq!(points[POINT_WORDS], 20);
        assert_eq!(f32::from_bits(points[2 * POINT_WORDS + 3]), 6.0);
    }
}
