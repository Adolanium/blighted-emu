// SPDX-License-Identifier: AGPL-3.0-or-later
//! The chests of expeditions and trials: their level data names no gatherable, so each row gives
//! the slice asset of the chest and what the retail client's use of it named ([`CHEST_SLICES`]).
//! A chest is locked until its boss is dead. The bot opens each whole one near it, between fights.

use std::collections::BTreeSet;
use std::sync::Arc;

use nw_formats::quest_guide::GuideGatherable;
use nw_messages::RAW_ID_LEN;

use crate::errand::{Errands, OBJECT_MATCH_M, Scene};
use crate::quest::QuestNext;

/// How near a chest is before the bot goes to it, m: the room of the boss.
const CHEST_ROOM_M: f32 = 40.0;
/// The longest try of one chest, ms.
const CHEST_TRY_MS: u64 = 60_000;
/// `BaseGatherTime` of the large, the medium and the keyed chests, ms (retail held the key 5.02
/// to 5.17 s at the large ones).
const LARGE_MS: u64 = 5_000;
const MEDIUM_MS: u64 = 2_500;
const KEYED_MS: u64 = 1_000;

/// The chest of one slice.
#[derive(Debug)]
struct ChestSlice {
    /// The slice asset the card of the chest names.
    asset: [u8; RAW_ID_LEN],
    /// Its `GatherableID`.
    gatherable: &'static str,
    /// The name its use gives.
    name: &'static str,
    gather_ms: u64,
}

/// The chests a retail player opened in an expedition, each with its first use.
const CHEST_SLICES: &[ChestSlice] = &[
    // dg_lootcontainer_locked_chestelitet3: `01-Amrine_Excavation` 1791046823807 ms
    ChestSlice {
        asset: [
            0x4b, 0xd1, 0x96, 0x82, 0x00, 0x92, 0x5f, 0xb1, 0x97, 0xd0, 0x05, 0x7c, 0xaa, 0x2c,
            0x7e, 0x57,
        ],
        gatherable: "LootLargeT3",
        name: "@LootContainer_SuppliesLarge_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dg_lootcontainer_locked_chest_ancient_00_l: `05-Garden_of_Genesis` 1792948910295 ms
    ChestSlice {
        asset: [
            0xd8, 0x26, 0x16, 0x42, 0xf9, 0x0d, 0x58, 0xe8, 0x99, 0xad, 0xc9, 0x23, 0xb4, 0x95,
            0x3a, 0xa0,
        ],
        gatherable: "LootLargeT3",
        name: "@LootContainer_Dungeon_Large_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dg_lootcontainer_locked_chestlarge_pirate: `Barnacles` 1793389190854 ms
    ChestSlice {
        asset: [
            0x3f, 0xcd, 0xa4, 0x49, 0x31, 0x73, 0x56, 0x38, 0x82, 0x4b, 0x14, 0x03, 0xbe, 0x3e,
            0xab, 0x93,
        ],
        gatherable: "LootLargeT3",
        name: "@LootContainer_Dungeon_Large_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dg_lootcontainer_locked_chest_brimstone: `09-The_Ennead` 1792009197851 ms
    ChestSlice {
        asset: [
            0xa9, 0xf5, 0xa1, 0x42, 0x4e, 0xf8, 0x5f, 0x3c, 0xb2, 0xbb, 0x63, 0x11, 0xd0, 0x1f,
            0xc6, 0x70,
        ],
        gatherable: "LootLargeT3",
        name: "@LootContainer_Dungeon_Large_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dg_lootcontainer_locked_chest_reekwater_00_m: `Hive_Expedition_Genesis` 1782068105706 ms
    ChestSlice {
        asset: [
            0x60, 0x50, 0xa0, 0x35, 0xc1, 0xd7, 0x5c, 0x55, 0x90, 0x77, 0x62, 0x1c, 0xc9, 0x5e,
            0x21, 0xa1,
        ],
        gatherable: "LootLargeT3",
        name: "@LootContainer_Dungeon_Medium_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dg_lootcontainer_locked_chest_reekwater_00_l: `Hive_Expedition_Genesis` 1782069174666 ms
    ChestSlice {
        asset: [
            0xfb, 0xe2, 0x9b, 0x6f, 0xda, 0x71, 0x52, 0x89, 0xad, 0x74, 0xed, 0x3d, 0xfc, 0x9b,
            0xd4, 0x33,
        ],
        gatherable: "LootLargeT3",
        name: "@LootContainer_Dungeon_Large_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dg_lootcontainer_locked_chestsmall: `03-The_Dephts` 1792949380039 ms
    ChestSlice {
        asset: [
            0xfd, 0x37, 0x40, 0x4c, 0xcf, 0x7e, 0x5b, 0x14, 0xbc, 0x90, 0x8a, 0x74, 0x93, 0x24,
            0x0a, 0x88,
        ],
        gatherable: "LootLargeT3",
        name: "@LootContainer_SuppliesLarge_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dg_lootcontainer_locked_chest_restlessshores01_01: `03-The_Dephts` 1792949908789 ms
    ChestSlice {
        asset: [
            0x0e, 0xdd, 0x22, 0x19, 0x3c, 0xe7, 0x5c, 0xa8, 0xa2, 0xf1, 0xcd, 0x3b, 0x0b, 0x39,
            0xb3, 0x43,
        ],
        gatherable: "DungeonRestlessShores01_ChestKey",
        name: "@LootContainer_AncientLarge_DisplayName",
        gather_ms: KEYED_MS,
    },
    // dungeon_mutation_treasure_chest_00: `M2-TEMPEST-HEART` 1790963866553 ms
    ChestSlice {
        asset: [
            0x84, 0xb3, 0x7a, 0xf6, 0x91, 0xf5, 0x5d, 0xe6, 0xb5, 0x90, 0x2a, 0x7b, 0x89, 0x44,
            0xae, 0xa7,
        ],
        gatherable: "LootLargeT3",
        name: "@LootContainer_AncientLarge_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dungeon_mutation_treasure_chest_01: `M2-TEMPEST-HEART` 1790963873156 ms
    ChestSlice {
        asset: [
            0x7d, 0x3e, 0x71, 0x2b, 0xd2, 0x64, 0x57, 0xff, 0x98, 0xa9, 0xa9, 0xa5, 0x6a, 0x79,
            0x29, 0x5f,
        ],
        gatherable: "LootMediumT1_Outpost",
        name: "@LootContainer_SuppliesSmall_DisplayName",
        gather_ms: MEDIUM_MS,
    },
    // dungeon_mutation_treasure_chest_02: `M2-TEMPEST-HEART` 1790963829751 ms
    ChestSlice {
        asset: [
            0xb9, 0xa0, 0xb2, 0xe4, 0xea, 0xc0, 0x58, 0x15, 0xa2, 0x10, 0x4d, 0x75, 0x13, 0x64,
            0x9c, 0x9a,
        ],
        gatherable: "LootMediumT2",
        name: "@LootContainer_AncientMedium_DisplayName",
        gather_ms: MEDIUM_MS,
    },
    // dungeon_mutation_treasure_chest_03: `M2-TEMPEST-HEART` 1790963833752 ms
    ChestSlice {
        asset: [
            0x61, 0x19, 0xbd, 0xb0, 0x46, 0x7b, 0x58, 0xb8, 0x9c, 0xb2, 0xd4, 0xaf, 0xe0, 0x44,
            0x3a, 0x1a,
        ],
        gatherable: "LootLargeT2",
        name: "@LootContainer_SuppliesLarge_DisplayName",
        gather_ms: LARGE_MS,
    },
    // dungeon_mutation_treasure_chest_04: `M2-TEMPEST-HEART` 1790963814892 ms
    ChestSlice {
        asset: [
            0xdb, 0x62, 0x08, 0x79, 0xcd, 0x74, 0x51, 0xf3, 0xb4, 0x85, 0x9f, 0x06, 0x67, 0x09,
            0xed, 0xed,
        ],
        gatherable: "LootMediumT3",
        name: "@LootContainer_AncientSmall_DisplayName",
        gather_ms: MEDIUM_MS,
    },
];

/// The chest the bot goes to.
#[derive(Debug, Clone, Copy)]
struct AtChest {
    slice: &'static ChestSlice,
    place: [f32; 3],
    since_ms: u64,
    used: bool,
}

/// What a bot does at the chests of its expeditions.
#[derive(Debug)]
pub struct InstanceChests {
    errands: Errands,
    at: Option<AtChest>,
    /// The places (the bits of each metre) of the chests that did not open in this run.
    failed: BTreeSet<[u32; 3]>,
    opened: u32,
    lines: Vec<String>,
}

impl InstanceChests {
    /// Interaction ids from the seed `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            errands: Errands::new(Arc::default(), seed),
            at: None,
            failed: BTreeSet::new(),
            opened: 0,
            lines: Vec::new(),
        }
    }

    /// The bot is in no expedition: the next one starts over.
    pub fn leave(&mut self) {
        self.at = None;
        self.failed.clear();
    }

    /// The report lines: how many chests the bot opened, and why another one stayed shut.
    pub fn lines(&self) -> Vec<String> {
        let opened = (self.opened > 0).then(|| format!("opened {} chests", self.opened));
        opened
            .into_iter()
            .chain(self.lines.iter().cloned())
            .collect()
    }

    /// The next step to a chest near the bot; `None` with none to open.
    pub fn step(&mut self, scene: &Scene<'_>) -> Option<QuestNext> {
        let failed = &self.failed;
        let seen = CHEST_SLICES
            .iter()
            .filter_map(|slice| {
                let of_slice = |asset: &[u8; RAW_ID_LEN], place: [f32; 3]| {
                    (*asset == slice.asset && !failed.contains(&place.map(f32::to_bits)))
                        .then_some(slice.gatherable)
                };
                let room = (scene.here, CHEST_ROOM_M);
                let (place, _) = scene.world.whole_object_of(scene.here, room, of_slice)?;
                Some((slice, place))
            })
            .next();
        self.go_on(seen, scene)
    }

    /// The step at the chest in hand, else at `seen`.
    fn go_on(
        &mut self,
        seen: Option<(&'static ChestSlice, [f32; 3])>,
        scene: &Scene<'_>,
    ) -> Option<QuestNext> {
        let mut at = self.at.take().or_else(|| {
            let (slice, place) = seen?;
            Some(AtChest {
                slice,
                place,
                since_ms: scene.now_ms,
                used: false,
            })
        })?;
        if at.used && scene.world.spent_at(at.place, OBJECT_MATCH_M) {
            self.opened += 1;
            return Some(QuestNext::Stand);
        }
        let ChestSlice {
            gatherable,
            name,
            gather_ms,
            ..
        } = at.slice;
        let chest = GuideGatherable {
            id: (*gatherable).to_owned(),
            name: Some((*name).to_owned()),
            gather_ms: *gather_ms,
            ..GuideGatherable::default()
        };
        let next = if scene.now_ms.saturating_sub(at.since_ms) >= CHEST_TRY_MS {
            Err("it did not open".to_owned())
        } else {
            self.errands.gather_object(scene, &chest, at.place)
        };
        match next {
            Ok(next) => {
                at.used |= matches!(next, QuestNext::Play { .. });
                self.at = Some(at);
                Some(next)
            }
            Err(why) => {
                self.failed.insert(at.place.map(f32::to_bits));
                self.lines
                    .push(format!("FAILED: chest {gatherable} ({name}): {why}"));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quest::flat;
    use crate::world::World;

    const PLACE: [f32; 3] = [100.0, 0.0, 0.0];
    const HEALTHY: u8 = 4;
    const DEPLETED: u8 = 8;

    fn step(chests: &mut InstanceChests, state: u8, now_ms: u64) -> Option<QuestNext> {
        let world = World::with_gatherables(&[(PLACE, state)]);
        let scene = Scene {
            world: &world,
            here: flat(PLACE),
            now_ms,
            near: &[],
        };
        chests.go_on(Some((&CHEST_SLICES[0], PLACE)), &scene)
    }

    #[test]
    fn a_chest_is_held_open_and_counts_once_it_is_spent() {
        let mut chests = InstanceChests::new(1);
        let Some(QuestNext::Play { hold_ms, .. }) = step(&mut chests, HEALTHY, 0) else {
            panic!("the bot opens it");
        };
        assert_eq!(hold_ms, Some(LARGE_MS));
        assert_eq!(step(&mut chests, DEPLETED, 6_000), Some(QuestNext::Stand));
        assert_eq!(chests.lines(), ["opened 1 chests"]);
    }

    #[test]
    fn a_chest_that_stays_shut_is_left_for_the_run() {
        let mut chests = InstanceChests::new(1);
        step(&mut chests, HEALTHY, 0);
        assert_eq!(step(&mut chests, HEALTHY, CHEST_TRY_MS), None);
        assert!(chests.failed.contains(&PLACE.map(f32::to_bits)));
        assert!(chests.lines()[0].starts_with("FAILED"));
        chests.leave();
        assert!(chests.failed.is_empty(), "the next run tries it again");
    }

    #[test]
    fn each_slice_has_one_row() {
        let assets: BTreeSet<_> = CHEST_SLICES.iter().map(|slice| slice.asset).collect();
        assert_eq!(assets.len(), CHEST_SLICES.len());
    }
}
