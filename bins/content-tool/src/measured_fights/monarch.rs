// SPDX-License-Identifier: AGPL-3.0-or-later
//! The big slam of the elite monarch of the Isle of Night (`ion_lost_monarch_elite_chapter2`).
//!
//! Observed: the trees of its kin in Server.pak that hold `Attack_SwingSlamSpin` have it behind a
//! cooldown of 9 to 15 s, from 2.5 to 5.5 m (`dynastyheavy_2hweapon`) or 1.5 to 4.5 m
//! (`corruptionheavy_2hweapon_dt5`). Three retail recordings show 82 other attacks and no slam, but
//! the player stood in that range for 13 s of 226 s only.
//! Inferred: its own missing tree has the same time and the range that both have.

use super::{MeasuredRound, RoundMove};

/// Its missing tree.
pub(super) const TREE: &str =
    "sharedassets/ai/behaviortrees/isle_of_night/ion_lost_monarch_basebehavior.behaviortree";

/// Its slam.
pub(super) const ROUNDS: [MeasuredRound; 1] = [MeasuredRound {
    again_s: (9.0, 15.0),
    first_s: None,
    moves: &[RoundMove {
        tasks: &["Attack_SwingSlamSpin_CAGE_Task"],
        phase: None,
        range_m: Some((2.5, 4.5)),
        again_s: None,
        stands_s: None,
        leap_nav: None,
        then: None,
    }],
}];
