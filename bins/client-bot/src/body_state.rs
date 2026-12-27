// SPDX-License-Identifier: AGPL-3.0-or-later
//! The state of the own body as the server sends it: slayer layer 0 of the own state. The wire
//! number is the number of the client's player script plus one (Observed 2026-12-26 02:51:15 UTC:
//! script state 0 went out as 1 and script state 9 as 10).

use nw_rep_client::own_state::KeptState;

/// The slayer layer of the whole body.
pub const BODY_LAYER: usize = 0;
/// In the water (Observed live 2026-12-24, in the open sea too).
pub const SWIM: u64 = 6;
/// The landing after a jump or a fall (script state 11, `FUN_1423f8010`).
pub const LAND: u64 = 12;
/// In a fall (script state 12, `FUN_1423eff80`; retail: [`nw_messages::alc`]).
pub const FALL: u64 = 13;
/// In a jump (Observed live 2026-12-26 00:49:21 UTC: each hop went run, 14, landing, run).
pub const JUMP: u64 = 14;
/// In a run (script state 25, `FUN_142402bb0`).
pub const RUN: u64 = 26;
/// In a walk, and in the stop that ends a run (script state 26, `FUN_1423fd8e0`).
pub const WALK: u64 = 27;
/// In an emote (retail `Emotes-afdae23e7559c6fe`: all 144 went from rest to this state).
pub const EMOTE: u64 = 29;
/// At rest (script state 30, `FUN_1423f22d0`).
pub const IDLE: u64 = 31;

/// The state of the whole body in `state`.
pub fn of(state: &KeptState) -> Option<u64> {
    state.layers[BODY_LAYER].state
}

/// Whether the body of `state` has its hands free for an item of a quick slot: it runs, walks or
/// rests. The key does nothing in a swing, a hit or a dodge (live 2026-12-26 00:34 to 00:51 UTC:
/// the 3 drinks pressed in these states went through, the 5 pressed in others did not).
pub fn is_free(state: &KeptState) -> bool {
    of(state).is_some_and(|state| [RUN, WALK, IDLE].contains(&state))
}

/// A kept state whose body is in the state `state`.
#[cfg(test)]
pub fn kept(state: u64) -> KeptState {
    let mut kept = KeptState::default();
    kept.layers[BODY_LAYER].state = Some(state);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_body_that_runs_walks_or_rests_is_free() {
        const SWING: u64 = 10;
        for state in [RUN, WALK, IDLE] {
            assert!(is_free(&kept(state)));
        }
        for state in [SWIM, LAND, FALL, JUMP, SWING] {
            assert!(!is_free(&kept(state)));
        }
        assert!(!is_free(&KeptState::default()), "no state came yet");
    }
}
