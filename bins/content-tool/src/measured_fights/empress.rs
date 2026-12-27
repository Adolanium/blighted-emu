// SPDX-License-Identifier: AGPL-3.0-or-later
//! the trial's empress (`dynasty_empress_solo`) and her pearl pedestals
//!
//! Observed (retail): 7 fights of her in 5.0 minutes (recordings 187, 300, 534, 925 and 1021),
//! and 4 of her pedestals in 1.0 minute (187 and 534).
//!
//! - as `Boss_Phase` 1 starts she finishes her move, plays `Phase_2_Intro_Solo` once, which brings
//!   4 pedestals, and then nothing but `Phase_2_Loop_Solo` (27 plays) until the pedestals are
//!   gone and `Boss_Phase` 2 starts with `Phase_2_Outro`.
//! - `Attack_Place_Pearl_Intro` stands 0.8 s before each `Loop_Shot_Solo` (6 of 6).
//! - `Dash_F` at 6.1 to 9.3 m (8 of the 10 attacks that start there) and `Dash_L` or `Dash_R` at
//!   1.1 to 3.6 m (6): an attack follows 0.9 s later, at 1.3 to 3.4 m.
//! - a pedestal stands. It dives each 7.1 to 7.2 s, 3.2 to 3.7 s after the end of the last
//!   dive, at a player 9.5 to 31 m away. `Attack_Dragon_Round` came once, at 3.2 m.
//!
//! Inferred: that the round is for each player nearer than the dives.

use super::{MeasuredAttack, MeasuredFight, attack};

/// a move that a boss holds for one phase of its fight, and nothing else in it
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interlude {
    /// the phase key of its encounter's phase data
    pub key: &'static str,
    /// the count of ended phases of the key in which it is held
    pub during: i64,
    /// played as it starts, until it played to its end or the creatures that it calls live
    pub enter: &'static str,
    /// played again and again
    pub hold: &'static str,
    /// played once after it
    pub leave: &'static str,
}

const HER_TREE: &str = "sharedassets/ai/behaviortrees/dynasty_empress/soultrialversion/empress_solo_base_behavior.behaviortree";

/// her wait for the pedestals. retail: no one cuts its start in 5 fights. her slice gives her
/// `AI_Stun_Immunity`, and none of its moves gives `AI_Enable_Stagger`
const PEDESTALS: Interlude = Interlude {
    key: "Boss_Phase",
    during: 1,
    enter: "Phase_2_Intro_Solo_CAGE_Task",
    hold: "Phase_2_Solo_Loop_CAGE_Task",
    leave: "Phase_2_Outro_CAGE_Task",
};

/// the interlude of the creatures with the missing tree `tree`
pub fn interlude(tree: &str) -> Option<&'static Interlude> {
    (tree == HER_TREE).then_some(&PEDESTALS)
}

/// her fight: 54 attacks and 14 dashes in 7 retail fights
pub(super) const FIGHT: MeasuredFight = MeasuredFight {
    tree: HER_TREE,
    tag: None,
    rounds: &[],
    attacks: &[
        attack(&["Attack_Corruption_Blast_CAGE_Task"], 0.18, 0.5, 5.4),
        attack(&["Attack_Corruption_Wave_CAGE_Task"], 0.18, 0.5, 5.2),
        attack(
            &[
                "Attack_Place_Pearl_Intro_CAGE_Task",
                "Attack_Place_Pearl_Loop_Shot_Solo_CAGE_Task",
            ],
            0.26,
            3.4,
            15.6,
        )
        // the shot, the second part, holds `_loop_` in its name and is no run. its clip has 2.07 s,
        // and her next move starts 1.75 to 1.81 s after its start (187, 300, 534, 925, 1021)
        .stands(2.07),
        attack(&["Attack_Pearl_Sweep_R_CAGE_Task"], 0.12, 0.3, 5.1),
        attack(&["Attack_Dragon_Round_Solo_CAGE_Task"], 0.10, 0.0, 6.7),
        attack(&["Attack_Dragon_Dive_Solo_CAGE_Task"], 0.07, 0.0, 18.0),
        attack(&["Attack_Dragon_Breath_Solo_CAGE_Task"], 0.06, 0.0, 7.1),
        attack(&["Attack_Corruption_Shot_CAGE_Task"], 0.05, 0.0, 12.8),
        attack(&["Attack_Corruption_Shot_Double_CAGE_Task"], 0.08, 0.2, 3.1),
        attack(&["Attack_Pearl_Sweep_L_CAGE_Task"], 0.07, 0.1, 3.7),
        attack(&["Attack_Pearl_Combo_2_CAGE_Task"], 0.05, 1.3, 4.9),
        attack(&["Attack_Pearl_Combo_1_CAGE_Task"], 0.02, 0.9, 4.9),
        // 8 plays
        attack(&["Dash_F_CAGE_Task"], 0.80, 6.1, 9.3),
        // 5
        attack(&["Dash_L_CAGE_Task"], 0.11, 1.1, 3.6),
        // 1
        attack(&["Dash_R_CAGE_Task"], 0.02, 1.1, 3.6),
    ],
    chained: 0.47,
    pause_s: (0.64, 0.65),
    run_m: (5.4, 4.2),
    strafe_m: None,
};

/// no distance is farther: a pedestal never walks
const NEVER_RUNS_M: (f32, f32) = (f32::MAX, 0.0);
/// the nearest and the farthest dive
const DIVE_FROM_M: f32 = 9.5;
const DIVE_TO_M: f32 = 31.0;

/// the time of a pedestal's moves, from the end of one to the next
const fn pedestal_move(task: &'static [&'static str], from_m: f32, to_m: f32) -> MeasuredAttack {
    attack(task, 1.0, from_m, to_m).again("PedestalMove", 3.25, 3.35)
}

const PEDESTAL_MOVES: &[MeasuredAttack] = &[
    pedestal_move(&["Attack_Dragon_Dive_CAGE_Task"], DIVE_FROM_M, DIVE_TO_M),
    pedestal_move(&["Attack_Dragon_Round_CAGE_Task"], 0.0, DIVE_FROM_M),
];

const fn pedestal(tree: &'static str) -> MeasuredFight {
    MeasuredFight {
        tree,
        tag: None,
        rounds: &[],
        attacks: PEDESTAL_MOVES,
        chained: 1.0,
        pause_s: (0.0, 0.0),
        run_m: NEVER_RUNS_M,
        strafe_m: None,
    }
}

/// the pedestals of both kinds
pub(super) const PEDESTAL_FIGHTS: [MeasuredFight; 2] = [
    pedestal(
        "sharedassets/ai/behaviortrees/dynasty_empress/soultrialversion/pedestal_solo_combatbehavior.behaviortree",
    ),
    pedestal(
        "sharedassets/ai/behaviortrees/dynasty_empress/soultrialversion/pedestal_solo_combatbehavior_phase2.behaviortree",
    ),
];

#[cfg(test)]
mod tests {
    use super::super::measured_fight;
    use super::*;

    /// Retail (recordings 187 and 534): a pedestal stands, and 7.1 to 7.2 s after a dive it dives
    /// again, a clip of 3.87 s. Ours walked, strafed and used the breath.
    #[test]
    fn a_pedestal_stands_and_dives_in_its_retail_time() {
        const DIVE_CLIP_S: f32 = 3.87;
        const RETAIL_PERIOD_S: (f32, f32) = (7.1, 7.2);
        for fight in &PEDESTAL_FIGHTS {
            let fight = measured_fight(fight.tree, |_| false).expect("its fight");
            assert_eq!(fight.strafe_m, None);
            assert_eq!(fight.run_m.0, f32::MAX, "it never runs");
            let dive = fight.attacks[0].time.expect("its time");
            assert!(dive.again_s.0 + DIVE_CLIP_S >= RETAIL_PERIOD_S.0);
            assert!(dive.again_s.1 + DIVE_CLIP_S <= RETAIL_PERIOD_S.1 + 0.05);
            assert!(fight.attacks.iter().all(|x| !x.tasks[0].contains("Breath")));
        }
    }

    /// Retail: 8 `Dash_F` at 6.1 to 9.3 m, 6 `Dash_L` and `Dash_R` at 1.1 to 3.6 m, and the
    /// pearl intro before each of the 6 shots.
    #[test]
    fn the_empress_dashes_by_distance_and_starts_her_shot_with_its_intro() {
        let fight = measured_fight(HER_TREE, |_| false).expect("her fight");
        let range = |task: &str| {
            fight
                .attacks
                .iter()
                .find(|x| x.tasks == [task])
                .unwrap_or_else(|| panic!("{task}"))
                .range_m
        };
        assert_eq!(range("Dash_F_CAGE_Task"), (6.1, 9.3));
        assert_eq!(range("Dash_L_CAGE_Task"), (1.1, 3.6));
        assert_eq!(range("Dash_R_CAGE_Task"), (1.1, 3.6));
        assert!(fight.attacks.iter().any(|x| x.tasks
            == [
                "Attack_Place_Pearl_Intro_CAGE_Task",
                "Attack_Place_Pearl_Loop_Shot_Solo_CAGE_Task",
            ]));
        assert_eq!(interlude(HER_TREE).map(|x| x.during), Some(1));
    }
}
