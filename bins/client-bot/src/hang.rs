// SPDX-License-Identifier: AGPL-3.0-or-later
//! A body that hangs: it falls, swims, runs or is over the floor at one place and cannot leave
//! it. The bot stops there, for such a body can slow the whole layer down (live 2026-12-24
//! 08:05:12 UTC: two bodies that ran against a ruin of the tutorial took 7 and 9 ms a record, 47
//! and 63 ms after 85 s, then the gateway went silent).

use nw_messages::InputPosition;
use nw_rep_client::own_state::KeptState;

/// The own body states (layer 0) of a body in the water and of one in a fall (the first Observed in that
/// live run, in the open sea too; the second in retail, see [`nw_messages::alc`]).
const SWIM_STATE: u64 = 6;
const FALL_STATE: u64 = 13;
/// The own body state of a run (Observed in that live run: both slow bodies had it).
const RUN_STATE: u64 = 26;
/// The slayer layer of the whole body.
const BODY_LAYER: usize = 0;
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
const MS_PER_S: u64 = 1_000;

/// Since when the body is at one place, and why the bot stopped.
#[derive(Debug, Default)]
pub struct Hang {
    since: Option<(InputPosition, u64)>,
    why: Option<String>,
}

impl Hang {
    /// Looks at the own state `state`: why the bot stops, once it hangs.
    pub fn look(&mut self, state: Option<&KeptState>, now_ms: u64) -> Option<&str> {
        let held = state
            .filter(|state| is_held(state))
            .and_then(|state| Some((state.place?, state)));
        let Some((place, state)) = held else {
            self.since = None;
            return self.why();
        };
        match self.since {
            Some((at, since_ms)) if stays(at, place, room_of(state)) => {
                if now_ms.saturating_sub(since_ms) > HANG_MS && self.why.is_none() {
                    self.why = Some(format!(
                        "hangs in body state {:?} at ({:.2}, {:.2}, {:.2}) for {} s",
                        body_state(state),
                        place.x,
                        place.y,
                        place.z(),
                        HANG_MS / MS_PER_S
                    ));
                }
            }
            _ => self.since = Some((place, now_ms)),
        }
        self.why()
    }

    /// Why the bot stopped, once it did.
    pub fn why(&self) -> Option<&str> {
        self.why.as_deref()
    }
}

/// The state of the whole body, slayer layer 0.
fn body_state(state: &KeptState) -> Option<u64> {
    state.layers[BODY_LAYER].state
}

fn is_held(state: &KeptState) -> bool {
    body_state(state).is_some_and(|state| [SWIM_STATE, FALL_STATE, RUN_STATE].contains(&state))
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
    if body_state(state) == Some(RUN_STATE) {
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

    const STAND_STATE: u64 = 1;

    fn body(state: u64, ground_distance: u8, x: f32) -> KeptState {
        let mut layers = KeptState::default().layers;
        layers[BODY_LAYER].state = Some(state);
        KeptState {
            layers,
            ground_distance: Some(ground_distance),
            place: InputPosition::from_metres(x, 363.8, 24.9),
            ..KeptState::default()
        }
    }

    #[test]
    fn a_body_held_at_one_place_hangs() {
        for (state, height) in [
            (SWIM_STATE, 0),
            (FALL_STATE, 0),
            (RUN_STATE, 0),
            (STAND_STATE, HANG_DISTANCE),
        ] {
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
        assert!(slides(RUN_STATE, RUN_ROOM_M - 0.1));
        assert!(!slides(RUN_STATE, RUN_ROOM_M + 0.1));
        assert!(!slides(SWIM_STATE, RUN_ROOM_M - 0.1));
    }

    #[test]
    fn a_body_that_moves_or_stands_does_not_hang() {
        let mut hang = Hang::default();
        let mut look = |state, x, now_ms| hang.look(Some(&body(state, 0, x)), now_ms).is_some();
        assert!(!look(SWIM_STATE, 1.0, 0));
        assert!(!look(SWIM_STATE, 2.0, HANG_MS + 1));
        assert!(!look(STAND_STATE, 2.0, HANG_MS * 2));
        assert!(!look(SWIM_STATE, 2.0, HANG_MS * 3));
    }
}
