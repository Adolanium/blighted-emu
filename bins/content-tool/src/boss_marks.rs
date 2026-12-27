// SPDX-License-Identifier: AGPL-3.0-or-later
//! the start marks of the raid fight with the Heiress and her four Palatine guards.
//!
//! game data: the encounter `EncounterCh02Boss02` of `RaidMonarchsBluffs00` spawns five slices
//! `bossspawner_pg_*` that hold a tag and no creature. Observed (retail recordings 985, 1010 and
//! 1025, six fights): 0.6 to 0.9 s after them a creature stands on each mark, always the same one,
//! turned the same way: each guard to the mark of the Heiress. Inferred: the server's own code
//! brings them, no file of the client or of Server.pak does

use nw_world::level_script::AssetRef;

const MARKS: &str = "slices/characters/expeditions/isleofnight/";
const CREATURES: &str = "slices/dungeon/raid_monarchbluff/encounter2_heiressandpg/";

/// a mark and the creature that stands on it
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BossMark {
    mark: &'static str,
    creature: &'static str,
    guid: u128,
    /// the way it looks in the world, as retail showed it
    pub(crate) yaw_deg: f64,
}

const BOSS_MARKS: [BossMark; 5] = [
    BossMark {
        mark: "bossspawner_pg_bow.dynamicslice",
        creature: "lost_palatinearcher.dynamicslice",
        guid: 0xcc58_548b_cbd2_5758_a307_0ffa_f4cf_3561,
        yaw_deg: 55.9,
    },
    BossMark {
        mark: "bossspawner_pg_halberd.dynamicslice",
        creature: "lost_palatinehalberd.dynamicslice",
        guid: 0x0969_9487_2441_5895_9ab0_1462_908b_7a7c,
        yaw_deg: 110.7,
    },
    BossMark {
        mark: "bossspawner_pg_shield.dynamicslice",
        creature: "lost_palatineshield.dynamicslice",
        guid: 0x0400_b5cf_b1eb_5c87_8009_8fa0_ffd6_32d7,
        yaw_deg: 83.0,
    },
    BossMark {
        mark: "bossspawner_pg_sword.dynamicslice",
        creature: "lost_palatineswordsman.dynamicslice",
        guid: 0xd59c_7b6e_5dbf_5f35_952f_3c75_e18c_7d95,
        yaw_deg: 139.5,
    },
    BossMark {
        mark: "bossspawner_pg_dahut.dynamicslice",
        creature: "lost_heiress.dynamicslice",
        guid: 0x0faf_2cab_d33b_57c0_a0ba_7338_d99f_58d9,
        yaw_deg: -80.6,
    },
];

impl BossMark {
    /// the mark that the slice `path` is
    pub(crate) fn of(path: &str) -> Option<&'static Self> {
        let mark = path.strip_prefix(MARKS)?;
        BOSS_MARKS.iter().find(|known| known.mark == mark)
    }

    pub(crate) fn creature(&self) -> AssetRef {
        AssetRef {
            path: format!("{CREATURES}{}", self.creature),
            guid: self.guid.to_be_bytes(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// game data: the places of the marks in the encounter's slice. a mob that looks along `yaw`
    /// looks to (-sin yaw, cos yaw)
    #[test]
    fn each_guard_looks_at_the_mark_of_the_heiress() {
        const HEIRESS: [f64; 2] = [370.951, 178.945];
        const GUARDS: [(&str, [f64; 2]); 4] = [
            ("bow", [384.938, 169.475]),
            ("halberd", [386.435, 184.926]),
            ("shield", [387.741, 177.034]),
            ("sword", [381.345, 191.179]),
        ];
        const NEAR_DEG: f64 = 1.0;
        for (weapon, [x, y]) in GUARDS {
            let path = format!("{MARKS}bossspawner_pg_{weapon}.dynamicslice");
            let mark = BossMark::of(&path).expect("a mark");
            let to_her = (x - HEIRESS[0]).atan2(HEIRESS[1] - y).to_degrees();
            assert!(
                (mark.yaw_deg - to_her).abs() < NEAR_DEG,
                "{weapon}: {to_her}"
            );
        }
    }

    #[test]
    fn another_slice_is_no_mark() {
        assert_eq!(
            BossMark::of("slices/characters/lost_heiress.dynamicslice"),
            None
        );
        assert_eq!(BossMark::of("bossspawner_pg_bow.dynamicslice"), None);
    }
}
