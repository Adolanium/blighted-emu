// SPDX-License-Identifier: AGPL-3.0-or-later
//! The fight of the raid boss `Hercyne_Echidna`: big moves in turn, with attacks between them.
//!
//! Observed: four pulls in two retail raids (three recordings, two of them of the same raid), 193
//! moves in 15.7 minutes, whole recordings and not only the parts in which she fights the
//! recorded player. The count of each move stands at it.
//!
//! - Each round starts with `Attack_TremorSense`, a big move follows at once.
//! - Over half her health the pillar and the missile take turns; under it, `Attack_Detonation`
//!   with the missile straight after it and the pillar. Half her health is the end of the phase
//!   `Echidna_Phase_2` in the data of her encounter
//!   (`raid_enc_cutlasskeys00_ch01_hercyneechidna`).
//! - `Attack_RockChunk` follows each big move over half her health (11 of 11). Under it she plays it
//!   at a target 4.3 to 5.8 m away (6 of 11), and pounces at one that is nearer or farther.
//! - Under half her health the rock chunk and the right claw swipe have their `Phase2` form, never
//!   the other one, and only there she pounces.
//!
//! Inferred: that a time of each move's own keeps this order. Each time is the narrowest range that
//! every round allows. The left claw swipe is a move of the first phase as the right one is.
//!
//! In no recording, so left out: `Attack_PillarChase`, `Attack_PillarWall`, `Attack_BodySlam`,
//! `Attack_ClawBodyCombo`, `Attack_Dragon_Claw_Swipe_L_Phase2`. No encounter, spell or slice we
//! have orders them.
//!
//! The pillar: 17 times `Attack_PillarMeteor`, one tick long each time. `Attack_PillarTarget` follows
//! it in the next tick in 12 of them, never before it. In 5 it does not come: the first pillar of
//! three of the four pulls (the next big move is a pillar again, 3 of 3) and the last pillar of two
//! pulls. Unknown: why. So ours always goes on to the target.

use super::{FightPhase, MeasuredFight, MeasuredRound, RoundMove, attack};

/// Her second phase, by the data of her encounter: from half her health.
const HALF_HEALTH: &str = "Echidna_Phase_2";
pub(super) const OVER_HALF: FightPhase = FightPhase {
    key: HALF_HEALTH,
    ended: false,
};
pub(super) const UNDER_HALF: FightPhase = FightPhase {
    key: HALF_HEALTH,
    ended: true,
};

/// The big moves.
const BIG_MOVES: MeasuredRound = MeasuredRound {
    // 15 rounds
    again_s: (14.9, 16.1),
    first_s: None,
    moves: &[
        // 8 plays
        RoundMove {
            tasks: &[
                "Attack_TremorSense_CAGE_Task",
                "Attack_Detonation_CAGE_Task",
                "Attack_MissileLaunch_CAGE_Task",
            ],
            phase: Some(UNDER_HALF),
            range_m: None,
            again_s: Some((43.8, 58.2)),
            stands_s: None,
            leap_nav: None,
            then: None,
        },
        // 12 plays
        RoundMove {
            tasks: &[
                "Attack_TremorSense_CAGE_Task",
                "Attack_PillarMeteor_CAGE_Task",
                "Attack_PillarTarget_CAGE_Task",
            ],
            phase: None,
            range_m: None,
            again_s: Some((29.4, 39.7)),
            stands_s: None,
            leap_nav: None,
            then: None,
        },
        // 5 plays
        RoundMove {
            tasks: &[
                "Attack_TremorSense_CAGE_Task",
                "Attack_MissileLaunch_CAGE_Task",
            ],
            phase: Some(OVER_HALF),
            range_m: None,
            again_s: None,
            stands_s: None,
            leap_nav: None,
            then: None,
        },
    ],
};

/// Her rock chunk, 25 plays.
const ROCK_CHUNK: MeasuredRound = MeasuredRound {
    again_s: (17.4, 18.0),
    first_s: None,
    moves: &[
        RoundMove {
            tasks: &["Attack_RockChunk_CAGE_Task"],
            phase: Some(OVER_HALF),
            range_m: Some((3.8, 13.5)),
            again_s: None,
            stands_s: None,
            leap_nav: None,
            then: None,
        },
        RoundMove {
            tasks: &["Attack_RockChunk_Phase2_CAGE_Task"],
            phase: Some(UNDER_HALF),
            range_m: Some((3.8, 5.9)),
            again_s: None,
            stands_s: None,
            leap_nav: None,
            then: None,
        },
    ],
};

/// Her fight: 88 picked attacks.
pub(super) const FIGHT: MeasuredFight = MeasuredFight {
    tree: "sharedassets/ai/behaviortrees/hercyne/echidna/dragonh_base.behaviortree",
    tag: None,
    rounds: &[BIG_MOVES, ROCK_CHUNK],
    attacks: &[
        // 14 plays
        attack(&["Attack_ClawFaceCombo_CAGE_Task"], 0.28, 2.3, 7.4),
        // 14
        attack(&["Attack_Pounce_CAGE_Task"], 0.33, 0.7, 33.0).in_phase(UNDER_HALF),
        // 12
        attack(&["Attack_ClawCombo_CAGE_Task"], 0.18, 2.6, 16.0),
        // 12
        attack(&["Attack_Dragon_Bite_Close_CAGE_Task"], 0.19, 3.2, 16.0),
        // 9
        attack(&["Attack_FaceSmash_CAGE_Task"], 0.18, 2.1, 7.6),
        // 7
        attack(&["Attack_Dragon_Claw_Swipe_R_CAGE_Task"], 0.29, 3.8, 5.6).in_phase(OVER_HALF),
        // 6
        attack(&["Attack_Dragon_Claw_Stomp_CAGE_Task"], 0.15, 3.7, 5.8),
        // 5
        attack(&["Attack_TailSwipe_R_CAGE_Task"], 0.10, 3.1, 10.1),
        // 3
        attack(&["Attack_TailSwipe_L_CAGE_Task"], 0.25, 5.0, 6.3),
        // 3
        attack(&["Attack_Dragon_Claw_Swipe_L_CAGE_Task"], 0.33, 5.6, 6.9).in_phase(OVER_HALF),
        // 3
        attack(
            &["Attack_Dragon_Claw_Swipe_R_Phase2_CAGE_Task"],
            0.17,
            3.6,
            5.2,
        )
        .in_phase(UNDER_HALF),
    ],
    chained: 0.05,
    pause_s: (0.50, 0.70),
    run_m: (11.6, 11.1),
    strafe_m: None,
};
