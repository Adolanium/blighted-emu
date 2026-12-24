// SPDX-License-Identifier: AGPL-3.0-or-later
//! The work of a bot in Outpost Rush between its fights: it brings wood, ore and hides from the
//! level's nodes and animals, puts them into the foundations and ruins of its own team, and buys
//! a health potion at its team's armory.

use nw_formats::quest_guide::{GuideObject, QuestGuide};
use nw_messages::RAW_ID_LEN;
use nw_messages::client_input::APPLY_ALL_RESOURCES_KIND;

use crate::armory;
use crate::brain::distance;
use crate::errand::{Errands, ObjectUse, Scene};
use crate::quest::{FIRST_DEPTH, QuestNext, flat};

/// The recipe that puts every resource of the bag into a structure.
const BUILD_RECIPE: &str = "give_resources";
/// How long its key is held, ms: the server takes a part of the resources 1.35 s after the press
/// and then one each 0.75 s, and the longest retail build took this long (`opr_match_4`
/// 642.053 s, 60 hides).
const BUILD_HOLD_MS: u64 = 5_300;
/// The slice assets of the armory a team builds, one for each tier (`or_armory_t1` to `t3`).
const ARMORY_ASSETS: [[u8; RAW_ID_LEN]; 3] = [
    [
        0x59, 0x20, 0xb6, 0x64, 0x31, 0xe1, 0x55, 0xdd, 0xb3, 0xa4, 0xdb, 0x1b, 0x26, 0xe4, 0x03,
        0xc0,
    ],
    [
        0x39, 0x9d, 0x61, 0x46, 0x7f, 0x4c, 0x58, 0x31, 0x9f, 0xf8, 0x6e, 0xbb, 0x79, 0x92, 0x0a,
        0x98,
    ],
    [
        0xfb, 0x0c, 0x61, 0xe4, 0x7d, 0x0f, 0x5b, 0x60, 0x83, 0x2f, 0xe5, 0x24, 0xb5, 0xae, 0x26,
        0x61,
    ],
];
/// The start of the ids of the armory in a base: a level entity whose card names no slice (retail
/// cards of seven Outpost Rush captures).
const BASE_ARMORY_IDS: [[u8; size_of::<u64>()]; 4] = [
    [0x2f, 0x27, 0x01, 0xd4, 0x03, 0x62, 0x10, 0x5a],
    [0xc7, 0xfb, 0xa0, 0x8d, 0x04, 0x32, 0x79, 0x5a],
    [0x57, 0x43, 0x41, 0x10, 0x2c, 0x83, 0x78, 0x5a],
    [0x1f, 0x33, 0x21, 0x04, 0xaa, 0xbf, 0x38, 0x5a],
];
/// What the bot buys there (`ConversionID`) and what it costs.
const ARMORY_OFFER: &str = "OR_PotionHealth";
const ARMORY_PRICE: u32 = 25;
const ESSENCE: &str = "OutpostRushAzothEssence";
/// The resources of the structures, and how many of each the bot carries to one: the cost of a
/// gate of the first tier in wood, an ore gate of the second in ore, an armory in hides.
const RESOURCES: [(&str, u32); 3] = [
    ("OutpostRushWood", 40),
    ("OutpostRushOre", 40),
    ("OutpostRushRawhide", 25),
];

/// The next step of the work in the match of `scene`, for the side of raid `own_raid`; `None`
/// when there is nothing the bot can do.
pub fn work(
    guide: &QuestGuide,
    errands: &mut Errands,
    scene: &Scene<'_>,
    own_raid: Option<u64>,
) -> Option<QuestNext> {
    let holds = |item: &str| {
        guide
            .item_index(item)
            .map_or(0, |index| scene.world.count_of(index))
    };
    if holds(ESSENCE) >= ARMORY_PRICE
        && let Some(next) = armory::buy(errands, scene, armory_near(scene), ARMORY_OFFER)
    {
        return Some(next);
    }
    if RESOURCES.iter().all(|(item, count)| holds(item) >= *count) {
        let structure = own_raid
            .and_then(|raid| scene.world.unbuilt_structure(raid, scene.here))
            .filter(|structure| errands.may_use(scene, structure))?;
        let how = ObjectUse {
            recipe: BUILD_RECIPE,
            kind: APPLY_ALL_RESOURCES_KIND,
            name: "",
            gatherable: None,
            hold_ms: BUILD_HOLD_MS,
        };
        return errands.use_object(scene, &structure, how, Vec::new()).ok();
    }
    RESOURCES
        .iter()
        .find_map(|(item, count)| errands.obtain(scene, item, *count, &[], FIRST_DEPTH).ok()?)
}

/// The armory in view nearest to the bot, built or in a base.
fn armory_near(scene: &Scene<'_>) -> Option<GuideObject> {
    let (world, here) = (scene.world, scene.here);
    let built = ARMORY_ASSETS
        .into_iter()
        .filter_map(|asset| world.nearest_of_asset(asset, here));
    let in_a_base = BASE_ARMORY_IDS
        .into_iter()
        .filter_map(|id| world.nearest_of_id(u64::from_le_bytes(id), here));
    built
        .chain(in_a_base)
        .min_by(|a, b| distance(here, flat(a.place)).total_cmp(&distance(here, flat(b.place))))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_formats::quest_guide::GuideItem;

    use super::*;
    use crate::world::World;

    const RAID: u64 = 0x213;

    fn guide() -> QuestGuide {
        let mut items: Vec<GuideItem> = RESOURCES
            .iter()
            .zip(1..)
            .map(|((id, _), index)| GuideItem {
                id: (*id).to_owned(),
                index: Some(index),
                ..GuideItem::default()
            })
            .collect();
        items.sort_unstable_by(|one, other| one.id.cmp(&other.id));
        QuestGuide {
            items,
            ..QuestGuide::default()
        }
    }

    #[test]
    fn a_bot_with_the_resources_builds_its_own_foundation_only() {
        let guide = guide();
        let mut errands = Errands::new(Arc::new(guide.clone()), 1);
        let bag = [(1, 40), (2, 40), (3, 25)];
        let world = World::with_foundation(RAID, [0.5, 0.0], &bag);
        let scene = Scene {
            world: &world,
            here: [0.0, 0.0],
            now_ms: 0,
            near: &[],
        };
        assert_eq!(work(&guide, &mut errands, &scene, Some(RAID + 1)), None);
        assert!(matches!(
            work(&guide, &mut errands, &scene, Some(RAID)),
            Some(QuestNext::Play {
                recipe: BUILD_RECIPE,
                ..
            })
        ));
        assert_eq!(work(&guide, &mut errands, &scene, Some(RAID)), None, "used");
    }

    #[test]
    fn a_bot_with_no_resource_and_no_source_has_no_work() {
        let guide = guide();
        let mut errands = Errands::new(Arc::new(guide.clone()), 1);
        let world = World::default();
        let scene = Scene {
            world: &world,
            here: [0.0, 0.0],
            now_ms: 0,
            near: &[],
        };
        assert_eq!(work(&guide, &mut errands, &scene, Some(RAID)), None);
    }
}
