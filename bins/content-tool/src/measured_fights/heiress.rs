// SPDX-License-Identifier: AGPL-3.0-or-later
//! the raid boss `Lost_Heiress` and the manager of her fight with the four palatine guards
//!
//! Observed (retail recordings 985, 1010 and 1025, 6 fights). A script of the sim orders each move
//! until she fights on her own feet, and the four events of the manager; this is what she picks
//! after that, in 4 fights:
//!
//! - 107 attacks: 62 of 110 follow the last one at once, the others up to 6.5 s later.
//! - `Attack_PurgingBlade` again after 9.9 to 49.8 s and `Attack_WitheringWave` after 18.4 s or
//!   more; both also from afar.
//! - the dance of death once in each fight, 78.6, 82.0 and 107.9 s after the first
//!   `Attack_RiseAgain`, with 45 and 53 % of her health left as with 1 %: a time, not her
//!   health. Eight hits 1.73 to 1.8 s apart, each at another player (her look target changes at
//!   each one), and its finisher.
//!
//! Inferred: that a second dance would not come in a longer fight.

use super::{MeasuredFight, MeasuredRound, RoundMove, attack};

const DANCE_RUN: &str = "Attack_DanceOfDeath_Loop_CAGE_Task";
const DANCE_HIT: &str = "Attack_DanceOfDeath_Delivery_CAGE_Task";
/// her run in the dance: `m_maxSpeed` 190 of this navigation config of `lost_heiress.dynamicslice`
const DANCE_NAV: &str = "DanceOfDeath";

/// from the start of her own fight, which is 16.6 s after the first `Attack_RiseAgain`
const DANCE: MeasuredRound = MeasuredRound {
    // longer than the rest of any of her fights
    again_s: (300.0, 301.0),
    first_s: Some((62.0, 91.3)),
    moves: &[RoundMove {
        tasks: &[
            "Attack_DanceOfDeath_Preparation_CAGE_Task",
            DANCE_RUN,
            DANCE_HIT,
            DANCE_RUN,
            DANCE_HIT,
            DANCE_RUN,
            DANCE_HIT,
            DANCE_RUN,
            DANCE_HIT,
            DANCE_RUN,
            DANCE_HIT,
            DANCE_RUN,
            DANCE_HIT,
            DANCE_RUN,
            DANCE_HIT,
            DANCE_RUN,
            DANCE_HIT,
            "Attack_DanceOfDeath_Finisher_CAGE_Task",
        ],
        phase: None,
        range_m: None,
        again_s: None,
        stands_s: None,
        leap_nav: Some(DANCE_NAV),
        then: None,
    }],
};

/// her fight on the ground
pub(super) const FIGHT: MeasuredFight = MeasuredFight {
    tree: "sharedassets/ai/behaviortrees/palatines_and_heiress/lost_heiress_base_behavior.behaviortree",
    tag: None,
    rounds: &[DANCE],
    attacks: &[
        attack(&["Attack_Combo_1_2_CAGE_Task"], 0.30, 0.7, 3.4),
        attack(&["Attack_Combo_3_4_5_CAGE_Task"], 0.17, 1.3, 3.0),
        attack(&["Attack_Combo_Full_CAGE_Task"], 0.15, 1.2, 3.2),
        attack(&["Combo_3_4_WW_CAGE_Task"], 0.06, 1.5, 4.6),
        attack(&["Combo_1_2_WW_CAGE_Task"], 0.04, 1.0, 3.4),
        attack(&["Attack_Combo_3_4_CAGE_Task"], 0.01, 1.0, 3.4),
        // the blade has no version without a tag: `Flying` over the arena, `Alt` on the ground
        // the last three have a time of their own, so they come soon after it is over
        attack(&["Attack_PurgingBlade_CAGE_Task"], 0.30, 1.4, 18.4)
            .again("PurgingBlade", 9.9, 49.8)
            .sets_tag("Alt"),
        attack(&["Attack_WitheringWave_CAGE_Task"], 0.30, 1.4, 14.5).again(
            "WitheringWave",
            18.4,
            101.7,
        ),
        attack(&["Dash_F_CAGE_Task"], 0.10, 1.5, 20.5).again("Dash", 17.4, 38.6),
    ],
    chained: 0.56,
    pause_s: (0.1, 6.5),
    // 14 runs from 1.2 to 12.3 m, and attacks at 1.5 m
    run_m: (2.5, 1.5),
    // 15 plays from 1.2 to 2.2 m
    strafe_m: Some((1.2, 2.2)),
};

/// the manager picks nothing: his moves are the events that the script orders
pub(super) const MANAGER: MeasuredFight = MeasuredFight {
    tree: "sharedassets/ai/behaviortrees/palatines_and_heiress/heiresspg_encmanager_periodicalactions.behaviortree",
    tag: None,
    rounds: &[],
    attacks: &[],
    chained: 0.0,
    pause_s: (1.0, 2.0),
    // he never runs
    run_m: (f32::MAX, 0.0),
    strafe_m: None,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measured_fights::measured_fight;

    #[test]
    fn the_heiress_dances_once_by_her_clock_with_eight_hits() {
        let fight = measured_fight(FIGHT.tree, |_| false).expect("her fight");
        let [dance] = fight.rounds else {
            panic!("the dance alone");
        };
        let (least_s, most_s) = dance.first_s.expect("not as her fight starts");
        // retail, from the first `Attack_RiseAgain`, less the time to her first own move
        for came_s in [78.6, 82.0, 107.9] {
            assert!((least_s..=most_s).contains(&(came_s - 16.6)), "{came_s}");
        }
        let [dance] = dance.moves else {
            panic!("one way");
        };
        let hits = dance.tasks.iter().filter(|task| **task == DANCE_HIT);
        assert_eq!(hits.count(), 8);
        assert_eq!(dance.leap_nav, Some(DANCE_NAV));
    }

    /// a play of these by chance would end or skip a part of the raid's fight
    #[test]
    fn the_events_of_the_raid_are_no_free_picks() {
        for fight in [FIGHT, MANAGER] {
            let free = fight.attacks.iter().flat_map(|attack| attack.tasks);
            for task in free {
                for event in ["EncounterEvent", "RiseAgain", "Phase_2", "Intro", "Victory"] {
                    assert!(!task.contains(event), "{task}");
                }
            }
        }
        assert!(MANAGER.attacks.is_empty());
    }
}
