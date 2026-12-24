// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the sim needs of each expedition that its level script does not tell
//! ([`super::expedition_mode`], [`super::level_scripts`]): the measured numbers of its run, its last
//! boss, and whether it keeps a score. The tasks, what ends them and the run's end come from the
//! compiled script itself.
//!
//! **Observed** (retail expedition ledgers): a mutated run's normal kill points and kills for
//! bonus are the score's rise at each `f963dc0c` step and the count that set `6974d92c` (Empyrean
//! run 16, Tempest runs 20 and 34). The client's script data holds other values
//! (`pointsPerEnemy` 50, Starstone 20; `enemyMultBonus` 60, Starstone 100; the time to beat 2400
//! for all but four): the server's own data differs, so the ledgers rule. **Inferred**: the ten
//! expeditions with no mutated capture score a normal kill as Tempest does
//! ([`nw_content::measured`]), the values the client's Starstone data holds too.
//!
//! **Observed** (batch E2, `gwrun.sh` and `gathertie.py`: the gatherable states of 14 runs
//! beside each rise of `gatherablesCollected`, `8f3d2f0e`): every rise comes 0.00 to 0.04 s
//! after a resource node (`slices/gatherables/master_alchemy`, `_minerals`, `_plants`,
//! `_tree`) went to its depleted state (8), by any player; no chest, switch or door counts. The
//! score rises by [`ExpeditionRun::gatherable_points`] at each one (`pointsPerGatherable`;
//! the eleventh in run 18 too: no cap at the client's `numGatherablesForScore` 10, and no
//! multiplier change).

use nw_content::measured::{
    AMRINE_EXCAVATION_RUN, BARNACLES_AND_BLACK_POWDER_RUN, DEPTHS_RUN, DYNASTY_SHIPYARD_RUN,
    EMPYREAN_FORGE_RUN, ENNEAD_RUN, ExpeditionRun, GARDEN_OF_GENESIS_RUN, GLACIAL_TARN_RUN,
    LAZARUS_INSTRUMENTALITY_RUN, SAVAGE_DIVIDE_RUN, STARSTONE_BARROWS_RUN, TEMPESTS_HEART_RUN,
};

/// One expedition's values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ExpeditionScript {
    /// The game mode id.
    pub(super) game_mode: &'static str,
    /// The numbers of its run that no client file gives.
    pub(super) measured: ExpeditionRun,
    /// The file name of the slice of its last boss's encounter, whose end lets the level script
    /// win the run (Observed: the local test of [`super::level_scripts`] walks each script).
    pub(super) last_boss: &'static str,
    /// The script keeps the run's score and times (Observed: Amrine sent no value change in 4
    /// runs, every other expedition did; its script alone starts no clock).
    pub(super) scored: bool,
}

/// The values of the twelve expeditions of build 25810808.
pub(super) const EXPEDITION_SCRIPTS: [ExpeditionScript; 12] = [
    // Amrine Excavation.
    ExpeditionScript {
        game_mode: "DungeonAmrine",
        measured: AMRINE_EXCAVATION_RUN,
        last_boss: "dg_enc_windsward_00_boss",
        scored: false,
    },
    // The Starstone Barrows.
    ExpeditionScript {
        game_mode: "DungeonShatteredObelisk",
        measured: STARSTONE_BARROWS_RUN,
        last_boss: "dg_enc_everfall_00_ancientheavyboss",
        scored: true,
    },
    // The Depths.
    ExpeditionScript {
        game_mode: "DungeonRestlessShores01",
        measured: DEPTHS_RUN,
        last_boss: "dg_enc_restlessshores_01_boss_00",
        scored: true,
    },
    // Dynasty Shipyard.
    ExpeditionScript {
        game_mode: "DungeonEbonscale00",
        measured: DYNASTY_SHIPYARD_RUN,
        last_boss: "dg_enc_ebonscale_00_empress",
        scored: true,
    },
    // Garden of Genesis.
    ExpeditionScript {
        game_mode: "DungeonEdengrove00",
        measured: GARDEN_OF_GENESIS_RUN,
        last_boss: "dg_enc_edengrove_00_nagaangryearth",
        scored: true,
    },
    // Lazarus Instrumentality.
    ExpeditionScript {
        game_mode: "DungeonReekwater00",
        measured: LAZARUS_INSTRUMENTALITY_RUN,
        last_boss: "dg_enc_reekwater_00_torso_boss",
        scored: true,
    },
    // Barnacles and Black Powder.
    ExpeditionScript {
        game_mode: "DungeonCutlassKeys00",
        measured: BARNACLES_AND_BLACK_POWDER_RUN,
        last_boss: "dg_enc_cutlasskeys_00_dryadsiren",
        scored: true,
    },
    // Empyrean Forge.
    ExpeditionScript {
        game_mode: "DungeonGreatCleave01",
        measured: EMPYREAN_FORGE_RUN,
        last_boss: "dg_enc_greatcleave_01_evil_knight_fire_champion",
        scored: true,
    },
    // Tempest's Heart.
    ExpeditionScript {
        game_mode: "DungeonShatterMtn00",
        measured: TEMPESTS_HEART_RUN,
        last_boss: "dg_enc_shattermtn_00_isabella_throne",
        scored: true,
    },
    // The Ennead.
    ExpeditionScript {
        game_mode: "DungeonBrimstoneSands00",
        measured: ENNEAD_RUN,
        last_boss: "dg_brimstone_00_goliathsencounter",
        scored: true,
    },
    // Savage Divide.
    ExpeditionScript {
        game_mode: "DungeonFirstLight01",
        measured: SAVAGE_DIVIDE_RUN,
        last_boss: "dg_enc_firstlight_01_mammoth_boss",
        scored: true,
    },
    // Glacial Tarn.
    ExpeditionScript {
        game_mode: "DungeonGreatCleave00",
        measured: GLACIAL_TARN_RUN,
        last_boss: "dg_greatcleave_00_icetorsoencounter",
        scored: true,
    },
];

/// The script values of game mode `game_mode` (any case); `None` for a game mode that is no
/// expedition of the table.
pub(super) fn expedition_script(game_mode: &str) -> Option<&'static ExpeditionScript> {
    EXPEDITION_SCRIPTS
        .iter()
        .find(|script| script.game_mode.eq_ignore_ascii_case(game_mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Retail `gatherablesCollected` rises: 400 a node in the Depths (run 4: 90.635 and
    /// 513.635 s), 350 in Savage Divide (run 18, eleven), 225 in Tempest's Heart (run 12), none
    /// in Starstone (runs 3 and 30) and Amrine.
    #[test]
    fn the_gatherable_points_are_the_retail_ones() {
        let points = |mode: &str| {
            expedition_script(mode)
                .expect("script")
                .measured
                .gatherable_points
        };
        assert_eq!(points("DungeonRestlessShores01"), 400);
        assert_eq!(points("DungeonFirstLight01"), 350);
        assert_eq!(points("DungeonShatterMtn00"), 225);
        assert_eq!(points("DungeonShatteredObelisk"), 0);
        assert_eq!(points("DungeonAmrine"), 0);
    }

    /// Retail mutated runs: Empyrean (run 16) scores +24 a kill up to 85, Tempest (runs 20 and
    /// 34) +20 up to 100.
    #[test]
    fn the_mutated_kill_scores_are_the_retail_ones() {
        let score = |mode: &str| {
            let script = expedition_script(mode).expect("script");
            (script.measured.kill_points, script.measured.kills_for_bonus)
        };
        assert_eq!(score("DungeonGreatCleave01"), (24, 85));
        assert_eq!(score("DungeonShatterMtn00"), (20, 100));
    }

    #[test]
    fn a_game_mode_without_a_retail_run_has_no_values() {
        assert!(expedition_script("dungeonshatteredobelisk").is_some());
        assert!(expedition_script("DungeonDunwood02").is_none());
    }
}
