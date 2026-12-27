// SPDX-License-Identifier: AGPL-3.0-or-later
//! The relic of the raid boss `Lost_Thorpe`: he recalls it at a time of its own.
//!
//! Observed: 43 recalls in the four fights of three retail recordings.
//!
//! - The first one starts 8.7 to 9.8 s after his intro ends (4 of 4), a later one 26.7 to 55.8 s
//!   after the end of the one before it (36, half of them under 34.9 s; the most without the
//!   latest five is 42.3 s).
//! - He plays `Attack_RelicRecallNoBearer` or `Attack_RelicRecall` (15 to 28; the first of each
//!   fight is `NoBearer`), then the loop, then `_Fail` (32) or `_Successful` (6). The others end
//!   with a change of phase or his death. The loop of a `NoBearer` that fails lasts 5.6 to 11.9 s
//!   (11).
//!
//! Inferred: `Attack_RelicRecall` needs a player who carries the relic. Our server has no such
//! bearer, so each recall is a `NoBearer` that fails. `_Successful` casts the channel spells, the
//! third of which kills the raid (`AI_LostThorpe_RelicChannel_03`).

use super::{MeasuredRound, RoundMove};

/// His missing tree.
pub(super) const TREE: &str =
    "sharedassets/ai/behaviortrees/lost_thorpe/lost_thorpe_basebehavior.behaviortree";

/// His recall.
pub(super) const ROUNDS: [MeasuredRound; 1] = [MeasuredRound {
    again_s: (26.7, 42.3),
    first_s: Some((8.7, 9.8)),
    moves: &[RoundMove {
        tasks: &[
            "Attack_RelicRecallNoBearer_CAGE_Task",
            "Attack_RelicRecall_Loop_CAGE_Task",
            "Attack_RelicRecall_Fail_CAGE_Task",
        ],
        phase: None,
        range_m: None,
        again_s: None,
        stands_s: Some((5.6, 11.9)),
        leap_nav: None,
        then: None,
    }],
}];
