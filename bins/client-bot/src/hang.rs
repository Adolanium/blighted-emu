// SPDX-License-Identifier: AGPL-3.0-or-later
//! A body that hangs: it falls, swims, runs or is over the floor at one place and cannot leave
//! it. The bot stops there, for such a body can slow the whole layer down (live 2026-12-24
//! 08:05:12 UTC: two bodies that ran against a ruin of the tutorial took 7 and 9 ms a record, 47
//! and 63 ms after 85 s, then the gateway went silent).

use nw_messages::InputPosition;
use nw_rep_client::own_state::KeptState;

use crate::body_state::{self, FALL, JUMP, LAND, RUN, SWIM, WALK};

/// From this height of the feet over the floor (`distGround`, a byte over 10 m) a body in any
/// state hangs: 0.25 m, more than a rest on uneven ground (our choice).
pub(crate) const HANG_DISTANCE: u8 = 7;
/// How long the body stays at one place before the bot stops.
const HANG_MS: u64 = 10_000;
/// How far a body that hangs may move, m.
const HANG_ROOM_M: f32 = 0.25;
/// How far a body that runs against a wall may slide along it, m (live 2026-12-24 10:16:49 UTC: 1.9 m
/// to and fro at a closed door for 129 s; in that run of 15 min 2 m finds eight stuck places and
/// no fight or walk).
const RUN_ROOM_M: f32 = 2.0;
/// How long a body may hop at one place before the bot stops, ms: a bot that is stuck jumps to get
/// free, so its detours ([`crate::detour`]) and the unstuck after them come first.
const HOP_HANG_MS: u64 = 30_000;
/// The longest walk between two hops at one place, ms (Observed live 2026-12-26 00:49:19 UTC: one
/// frame of the walk state between the landing and the next run).
const HOP_WALK_MS: u64 = 500;
const MS_PER_S: u64 = 1_000;

/// Since when the body is at one place, and why the bot stopped.
#[derive(Debug, Default)]
pub struct Hang {
    /// Of a body that a state holds there.
    held: Stay,
    /// Of a body that runs and jumps there.
    hops: Stay,
    /// Since when the body walks, ms.
    walks_ms: Option<u64>,
    why: Option<String>,
}

impl Hang {
    /// Looks at the own state `state`: why the bot stops, once it hangs.
    pub fn look(&mut self, state: Option<&KeptState>, now_ms: u64) -> Option<&str> {
        let Some((state, place)) = state.and_then(|state| Some((state, state.place?))) else {
            self.held.end();
            self.hops.end();
            return self.why();
        };
        let held_ms = if is_held(state) {
            self.held.at(place, room_of(state), now_ms)
        } else {
            self.held.end()
        };
        let hops_ms = if self.hops_on(state, now_ms) {
            self.hops.at(place, RUN_ROOM_M, now_ms)
        } else {
            self.hops.end()
        };
        let (does, limit_ms) = if held_ms > HANG_MS {
            ("hangs", HANG_MS)
        } else if hops_ms > HOP_HANG_MS {
            ("hops", HOP_HANG_MS)
        } else {
            return self.why();
        };
        if self.why.is_none() {
            self.why = Some(format!(
                "{does} in body state {:?} at ({:.2}, {:.2}, {:.2}) for {} s",
                body_state::of(state),
                place.x,
                place.y,
                place.z(),
                limit_ms / MS_PER_S
            ));
        }
        self.why()
    }

    /// Why the bot stopped, once it did.
    pub fn why(&self) -> Option<&str> {
        self.why.as_deref()
    }

    /// Whether the body of `state` still runs or jumps: a short walk is a part of it.
    fn hops_on(&mut self, state: &KeptState, now_ms: u64) -> bool {
        let state = body_state::of(state);
        if state == Some(WALK) {
            let since_ms = *self.walks_ms.get_or_insert(now_ms);
            return now_ms.saturating_sub(since_ms) <= HOP_WALK_MS;
        }
        self.walks_ms = None;
        state.is_some_and(|state| [RUN, JUMP, FALL, LAND].contains(&state))
    }
}

/// The place a body stays at, and since when, ms.
#[derive(Debug, Default)]
struct Stay(Option<(InputPosition, u64)>);

impl Stay {
    /// The body is at `place` at `now_ms`: how long it is within `room_m` of there, ms.
    fn at(&mut self, place: InputPosition, room_m: f32, now_ms: u64) -> u64 {
        match self.0 {
            Some((at, since_ms)) if stays(at, place, room_m) => now_ms.saturating_sub(since_ms),
            _ => {
                self.0 = Some((place, now_ms));
                0
            }
        }
    }

    /// The body does something else: it stays nowhere, 0 ms.
    const fn end(&mut self) -> u64 {
        self.0 = None;
        0
    }
}

fn is_held(state: &KeptState) -> bool {
    body_state::of(state).is_some_and(|state| [SWIM, FALL, RUN].contains(&state))
        || is_over_floor(state)
}

/// Whether the body of `state` is so high over the floor that it hangs once it stays there.
pub fn is_over_floor(state: &KeptState) -> bool {
    state
        .ground_distance
        .is_some_and(|distance| distance >= HANG_DISTANCE)
}

/// How far the body of `state` may move and still hang, m.
fn room_of(state: &KeptState) -> f32 {
    if body_state::of(state) == Some(RUN) {
        RUN_ROOM_M
    } else {
        HANG_ROOM_M
    }
}

fn stays(at: InputPosition, place: InputPosition, room_m: f32) -> bool {
    [at.x - place.x, at.y - place.y, at.z() - place.z()]
        .iter()
        .all(|moved| moved.abs() <= room_m)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A swing, which no hang and no hop has.
    const SWING: u64 = 10;
    const FRAME_MS: u64 = 50;

    fn body(state: u64, ground_distance: u8, x: f32) -> KeptState {
        KeptState {
            ground_distance: Some(ground_distance),
            place: InputPosition::from_metres(x, 363.8, 24.9),
            ..body_state::kept(state)
        }
    }

    /// When a body that goes through `round`, each state for its time, again and again at one
    /// place first stops the bot, within `for_ms`.
    fn stops_after(round: &[(u64, u64)], for_ms: u64) -> Option<u64> {
        let mut hang = Hang::default();
        let states = round.iter().cycle().flat_map(|(state, time_ms)| {
            let frames = usize::try_from(time_ms / FRAME_MS).expect("small");
            std::iter::repeat_n(*state, frames)
        });
        (0..=for_ms)
            .step_by(usize::try_from(FRAME_MS).expect("small"))
            .zip(states)
            .find(|(now_ms, state)| hang.look(Some(&body(*state, 0, 1.0)), *now_ms).is_some())
            .map(|(now_ms, _)| now_ms)
    }

    #[test]
    fn a_body_that_hops_at_one_place_stops_after_its_detours() {
        let hop = [(RUN, 1_000), (JUMP, 500), (LAND, 150), (WALK, 50)];
        assert_eq!(
            stops_after(&hop, 2 * HOP_HANG_MS),
            Some(HOP_HANG_MS + FRAME_MS)
        );
    }

    #[test]
    fn a_body_that_fights_or_waits_at_one_place_does_not_hop() {
        let fight = [(RUN, 1_000), (SWING, 600)];
        assert_eq!(stops_after(&fight, 2 * HOP_HANG_MS), None);
        let wait = [(RUN, 1_000), (WALK, HOP_WALK_MS + 2 * FRAME_MS)];
        assert_eq!(stops_after(&wait, 2 * HOP_HANG_MS), None);
    }

    #[test]
    fn a_body_held_at_one_place_hangs() {
        for (state, height) in [(SWIM, 0), (FALL, 0), (RUN, 0), (SWING, HANG_DISTANCE)] {
            let mut hang = Hang::default();
            let mut look = |x, now_ms| hang.look(Some(&body(state, height, x)), now_ms).is_some();
            assert!(!look(1.0, 0));
            assert!(!look(1.1, HANG_MS));
            assert!(look(1.1, HANG_MS + 1));
        }
    }

    #[test]
    fn a_body_that_slides_along_a_wall_hangs() {
        let slides = |state, room_m| {
            let mut hang = Hang::default();
            hang.look(Some(&body(state, 0, 1.0)), 0);
            hang.look(Some(&body(state, 0, 1.0 + room_m)), HANG_MS / 2);
            hang.look(Some(&body(state, 0, 1.0)), HANG_MS + 1).is_some()
        };
        assert!(slides(RUN, RUN_ROOM_M - 0.1));
        assert!(!slides(RUN, RUN_ROOM_M + 0.1));
        assert!(!slides(SWIM, RUN_ROOM_M - 0.1));
    }

    #[test]
    fn a_body_that_moves_or_stands_does_not_hang() {
        let mut hang = Hang::default();
        let mut look = |state, x, now_ms| hang.look(Some(&body(state, 0, x)), now_ms).is_some();
        assert!(!look(SWIM, 1.0, 0));
        assert!(!look(SWIM, 2.0, HANG_MS + 1));
        assert!(!look(SWING, 2.0, HANG_MS * 2));
        assert!(!look(SWIM, 2.0, HANG_MS * 3));
    }
}
