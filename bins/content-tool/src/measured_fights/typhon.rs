// SPDX-License-Identifier: AGPL-3.0-or-later
//! the fight of the raid boss `Hercyne_Typhon`. his tree is missing, and his action list does not
//! say which delivery ends his hungry howl.
//!
//! Observed: 5 pulls in two retail raids (recordings 954 and 981, and 1018 of the same raid as
//! 954), 102 attacks. the plays of each one stand at it.
//!
//! - `Typhon_Buffing_Howl` comes 49.2 and 49.4 s after the end of his intro and 53.6 s after that of
//!   the second part of the fight. then he goes to the middle of his arena, marks one random player
//!   with `Typhon_HungryHowl_Preparation`, and 6.9 s after its start a delivery follows (5 of 5).
//! - the delivery goes by the distance to the marked one as it starts, not as the howl starts:
//!   13.4 m (6.8 m at the start) and 13.6 m (7.5 m) the middle one, 1.7 m (12.7 m) the close one.
//! - `Typhon_GroundSlam`, `Typhon_Eviscerate` and `Typhon_VisceralClaws` come only after the first
//!   part of the fight, and he goes to the middle for the slam.
//! - `Typhon_GraspingThorns` (8 of 8) and `Typhon_RiseOfThorns` go at another player than the one he
//!   fights.
//! - a swipe from the left follows 9 of 11 from the right and 6 of 6 dodges.
//!
//! Inferred: that his big moves share one length of their own times: `Typhon_RiseOfThorns` and
//! `Typhon_Eviscerate` came again 36.1 to 46.6 s after their ends, and none came again earlier.
//! no recording shows the bounds between the deliveries: the close one until the middle between
//! both distances, the middle one as far as its leap goes before its hit (35 m/s for 0.46 s, and
//! the 1.5 m that it stops before the player).
//!
//! left out: `Typhon_HungryHowl_Delivery_MiddleDirectlyReachable`, the middle one without the pillar
//! that stops it. no recording shows it.

use super::{
    AtRandomPlayer, FightPhase, Mark, MeasuredAttack, MeasuredFight, MeasuredRound, RoundMove,
    attack,
};

/// the part of the fight after its first change, by the data of his encounter: from 70 % health
const LATER: FightPhase = FightPhase {
    key: "Boss_Phase",
    ended: true,
};
/// where he stood at 6 of these moves: 3.0 to 4.3 m from it
const MIDDLE: Mark = Mark {
    tag: "Typhon_CustomTarget_ArenaCenter",
    arrival_m: 3.7,
};

const HOWL: MeasuredRound = MeasuredRound {
    // the second change of the fight falls into the longer one
    again_s: (57.7, 99.6),
    first_s: Some((49.2, 53.6)),
    moves: &[RoundMove {
        tasks: &["Typhon_Buffing_Howl_CAGE_Task"],
        phase: None,
        range_m: None,
        again_s: None,
        stands_s: None,
        leap_nav: None,
        then: Some(AtRandomPlayer {
            from_mark: MIDDLE,
            tasks: &["Typhon_HungryHowl_Preparation_CAGE_Task"],
            ends: &[
                ("Typhon_HungryHowl_Delivery_Close_CAGE_Task", 7.5),
                ("Typhon_HungryHowl_Delivery_Middle_CAGE_Task", 17.7),
                ("Typhon_HungryHowl_Delivery_Long_CAGE_Task", f32::MAX),
            ],
        }),
    }],
};

/// one of his big moves: it has a time of its own
const fn big(task: &'static [&'static str], weight: f32, most_m: f32) -> MeasuredAttack {
    attack(task, weight, 0.0, most_m).again(task[0], 36.1, 41.9)
}

pub(super) const FIGHT: MeasuredFight = MeasuredFight {
    tree: "sharedassets/ai/behaviortrees/hercyne/typhon/hercyne_typhon_base_behavior.behaviortree",
    tag: None,
    rounds: &[HOWL],
    attacks: &[
        // 9 plays
        attack(
            &[
                "Attack_Swipe_Right_CAGE_Task",
                "Attack_Swipe_Left_CAGE_Task",
            ],
            0.10,
            0.0,
            7.9,
        ),
        // 2
        attack(&["Attack_Swipe_Right_CAGE_Task"], 0.02, 0.0, 7.9),
        // 8
        attack(&["Attack_Swipe_Left_CAGE_Task"], 0.09, 0.0, 7.9),
        // 9
        attack(&["Attack_Bite_CAGE_Task"], 0.10, 0.0, 7.9),
        // 4
        attack(
            &["Typhon_Dodge_R_CAGE_Task", "Attack_Swipe_Left_CAGE_Task"],
            0.05,
            0.0,
            4.7,
        ),
        // 2
        attack(
            &["Typhon_Dodge_L_CAGE_Task", "Attack_Swipe_Left_CAGE_Task"],
            0.02,
            0.0,
            4.7,
        ),
        // 11
        big(&["Typhon_RiseOfThorns_CAGE_Task"], 0.13, 25.0).at_random(),
        // 8
        big(&["Typhon_GraspingThorns_CAGE_Task"], 0.09, 25.0).at_random(),
        // 8
        big(&["Typhon_ThornsStorm_CAGE_Task"], 0.09, 4.1),
        // 8
        big(&["Typhon_AlphaHowl_CAGE_Task"], 0.09, 14.9),
        // 7
        big(&["Typhon_ScentOfBlood_CAGE_Task"], 0.08, 6.9),
        // 4, 4 and 3 of the 40 in the later parts
        big(&["Typhon_Eviscerate_CAGE_Task"], 0.10, 7.9).in_phase(LATER),
        big(&["Typhon_GroundSlam_CAGE_Task"], 0.10, 25.0)
            .in_phase(LATER)
            .after_mark(MIDDLE),
        big(&["Typhon_VisceralClaws_CAGE_Task"], 0.08, 4.1).in_phase(LATER),
    ],
    // 52 of 90
    chained: 0.58,
    pause_s: (0.53, 1.20),
    // 8 runs from 7.9 to 15.6 m, the attack after them at 4.5 to 6.1 m
    run_m: (7.9, 5.0),
    strafe_m: Some((1.5, 4.3)),
};
