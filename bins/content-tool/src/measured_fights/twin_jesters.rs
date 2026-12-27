// SPDX-License-Identifier: AGPL-3.0-or-later
//! The fight of the raid boss `Lost_Twin_Jesters`: four attacks, each with a time of its own.
//!
//! Observed: whole recordings of three retail raids, each body by itself. The least time from the
//! end of an attack to its next play is 4.0 s for the offset swipe and its variant together (48
//! plays), 10.1 s for the heavy swipe (34), 3.1 s for the back dance (44) and 4.2 s for the front
//! dance (23).
//!
//! Observed: while the front dance waits he swipes with the back dance and a swipe ready, 33 of 33
//! times. With both swipes ready he takes one as often as the other (14 to 13). The front dance
//! starts from 2.8 to 5.8 m away (11 of 12) and opens the fight after each teleport. With the
//! front dance, the back dance and a swipe ready he plays the front dance 17 times, a swipe 15
//! times and the back dance 8 times. With none ready he strafes or idles, at any distance.
//!
//! Inferred: the most time of each attack, from the plays that come close behind the least one;
//! the shares, from the counts above; that he runs to the target from 3 m away.
//!
//! Left out: `TwinDance_Front_Finale` (in no recording), `HellRing` (5 plays, all in one raid and
//! after its first phases) and the moves that his raid orders, a teleport at each change of phase
//! among them.

use super::{MeasuredFight, attack};

/// Both offset swipes share one time.
const OFFSET: &str = "OffsetSwipe";
const OFFSET_AGAIN_S: (f32, f32) = (4.0, 6.2);

/// His fight.
pub(super) const FIGHT: MeasuredFight = MeasuredFight {
    tree: "sharedassets/ai/behaviortrees/twin_jesters/twin_jesters_basebehaviour.behaviortree",
    tag: None,
    rounds: &[],
    attacks: &[
        attack(&["HorizontalSwipeHeavy_CAGE_Task"], 0.50, 0.0, 2.4).again("Heavy", 10.1, 12.7),
        attack(&["HorizontalSwipeOffset_Variant_CAGE_Task"], 0.33, 0.0, 3.0).again(
            OFFSET,
            OFFSET_AGAIN_S.0,
            OFFSET_AGAIN_S.1,
        ),
        attack(&["HorizontalSwipeOffset_CAGE_Task"], 0.17, 0.0, 3.0).again(
            OFFSET,
            OFFSET_AGAIN_S.0,
            OFFSET_AGAIN_S.1,
        ),
        attack(&["TwinDance_Front_Start_CAGE_Task"], 0.25, 2.7, 5.8).again("FrontDance", 4.2, 11.1),
        attack(&["TwinDance_Back_Finale_CAGE_Task"], 0.05, 0.0, 4.7).again("BackDance", 3.1, 4.7),
    ],
    chained: 1.0,
    pause_s: (0.0, 0.0),
    run_m: (3.0, 1.6),
    strafe_m: Some((1.1, 2.9)),
};
