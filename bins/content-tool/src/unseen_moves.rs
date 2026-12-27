// SPDX-License-Identifier: AGPL-3.0-or-later
//! Moves of a creature's grid that the retail creature never plays.
//!
//! A grid holds the actions of a whole family, so a tree of ours that takes each attack of the
//! grid plays some that the creature does not have.
//!
//! Observed (1,476 whole recordings, findings `2026-12-26-mob-trees-against-the-client.md`,
//! section 34): each creature here makes 100 or more plays of its other attacks and none of these.
//! It goes by the creature, not by its tree or its tags: the plague rat plays `Attack_PlagueBurst`
//! in 50 of 490 attacks, its variant `_nogatherable` with the same tree and tags in none of 189.
//!
//! A creature that has no other attack from some distance keeps such a move: `werebear_rabid` its
//! `Attack_Overhead_Slam_Close` and `Attack_Frenzy_Crusher`, `ion_lost_feral_ghoul_encounter` its
//! `Attack_Screech`. `spider` has no web shot: 101 times it stood 5.2 to 20 m from a player with no
//! move running, and it never shot (`spider_ranged` 47 of 64). it runs in and bites.

/// Each creature (the file name of its slice) with the tasks it never picks.
const UNSEEN_MOVES: [(&str, &[&str]); 15] = [
    ("wildlife_rat_hercynerat", &["Attack_BigBite_CAGE_Task"]),
    (
        "wildlife_rat_plaguerat_nogatherable",
        &["Attack_PlagueBurst_CAGE_Task"],
    ),
    ("undead_cryptkeeper", &[TOMBSTONE_FINISHER]),
    ("ion_lost_undead_cryptkeeper", &[TOMBSTONE_FINISHER]),
    (
        "spider",
        &["Attack_LeapingBite_CAGE_Task", "Attack_WebShot_CAGE_Task"],
    ),
    ("wereraven_nohover", &["Take_Flight_Start_CAGE_Task"]),
    ("wereraven_caster", &["Attack_Feather_Rain_CAGE_Task"]),
    (
        "upyr_thrall_soul_hunter",
        &["Fire_Rifle_PowerShot_CAGE_Task"],
    ),
    (
        "upyr_thrall_aggressor",
        &[
            "Attack_Close_1H_ShieldBash_CAGE_Task",
            "Attack_Far_1H_Axe_01_CAGE_Task",
        ],
    ),
    (
        "werebear_rabid",
        &[
            "Attack_Bite_CAGE_Task",
            "Attack_Frenzy_CAGE_Task",
            "Attack_Swipe_CAGE_Task",
            "Attack_Uppercut_CAGE_Task",
        ],
    ),
    (
        "werebear_crusher",
        &[
            "Attack_Bite_CAGE_Task",
            "Attack_Frenzy_CAGE_Task",
            "Attack_Rabid_Bite_CAGE_Task",
            "Attack_Swipe_CAGE_Task",
            "Attack_Uppercut_CAGE_Task",
        ],
    ),
    ("hercyne_typhon", &["Typhon_FromTheShadow_CAGE_Task"]),
    ("lost_heiress", &["Attack_AbyssMark_Counter_CAGE_Task"]),
    // the evil knight's flamekeeper boss plays them each 4 to 36 s in its phases; this one plays
    // none in two fights down to 5 % and 15 % of its health
    (
        "season_02_flamekeeper_boss_q12",
        &[
            "Flamekeeper_Heavy_Swipe_CAGE_Task",
            "Flamekeeper_Kindling_CAGE_Task",
            "Flamekeeper_Living_Bomb_CAGE_Task",
            "Flamekeeper_Roving_Meteor_shower_CAGE_Task",
            "Flamekeeper_Stop_Drop_And_Roll_CAGE_Task",
        ],
    ),
    // it has a time of its own (`measured_fights::monarch`)
    (
        "ion_lost_monarch_elite_chapter2",
        &["Attack_SwingSlamSpin_CAGE_Task"],
    ),
];

const TOMBSTONE_FINISHER: &str = "Cryptkeeper_Tombstone_Finisher_CAGE_Task";

const SLICE_SUFFIX: &str = ".dynamicslice";

/// Whether the creature of the slice at `slice` never picks the task named `task`.
pub(crate) fn never_picked(slice: &str, task: &str) -> bool {
    let file = slice.rsplit('/').next().unwrap_or(slice);
    let creature = file.strip_suffix(SLICE_SUFFIX).unwrap_or(file);
    UNSEEN_MOVES
        .iter()
        .any(|(known, tasks)| known.eq_ignore_ascii_case(creature) && tasks.contains(&task))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_is_unseen_for_the_creature_not_for_its_family() {
        const BURST: &str = "Attack_PlagueBurst_CAGE_Task";
        let picks = |creature: &str, task| {
            !never_picked(&format!("slices/characters/{creature}.dynamicslice"), task)
        };
        assert!(!picks("wildlife_rat_plaguerat_nogatherable", BURST));
        assert!(picks("wildlife_rat_plaguerat", BURST));
        assert!(picks(
            "wildlife_rat_plaguerat_nogatherable",
            "Attack_BigBite_CAGE_Task"
        ));
        assert!(!picks("spider", "Attack_WebShot_CAGE_Task"));
        assert!(picks("spider_ranged", "Attack_WebShot_CAGE_Task"));
    }
}
