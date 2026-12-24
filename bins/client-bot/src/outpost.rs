// SPDX-License-Identifier: AGPL-3.0-or-later
//! The work of a bot in Outpost Rush between its fights: it brings wood, ore and hides from the
//! level's nodes and animals, puts them into the foundations and ruins of its own team, buys a
//! health potion at its team's armory, and once a match a bulwark that it places and takes back,
//! and a look at the summoning circle.

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{GuideObject, QuestGuide};
use nw_messages::RAW_ID_LEN;
use nw_messages::client_input::{APPLY_ALL_RESOURCES_KIND, PICKUP_BUILDABLE_KIND};
use nw_messages::facet::EQUIP_ITEM_TYPE_INDEX;
use nw_messages::paperdoll::slot;
use nw_messages::travel::PLACE_STRUCTURE_TYPE_INDEX;

use crate::armory;
use crate::brain::{EQUIP_ITEM, distance};
use crate::dress::bag_place;
use crate::errand::{Errands, ObjectUse, Scene};
use crate::matches::play;
use crate::quest::{FIRST_DEPTH, QuestNext, flat};
use crate::sends::Fill;
use crate::tour::{STRUCTURE_NORTH_M, STRUCTURE_ROTATION, own_id, own_place};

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

/// The structure the bot places (`ConversionID` and item id) and its price.
const BULWARK: &str = "OR_Bulwark";
const BULWARK_PRICE: u32 = 50;
/// Its slice asset (`opr_match_4` 1782163711057 and 1782163719091 ms).
const BULWARK_ASSET: [u8; RAW_ID_LEN] = [
    0xbf, 0x78, 0x6f, 0xf8, 0xa9, 0xee, 0x5f, 0x34, 0xb4, 0xcb, 0x7d, 0x28, 0xb5, 0xeb, 0xa8, 0x87,
];
/// The recipe that places it, and the quick slot of the key the recipe presses.
const PLACE_RECIPE: &str = "siege_place";
const BULWARK_SLOT: u32 = slot::QUICK_SLOTS[3];
/// The recipe that takes it back.
const PICK_UP_RECIPE: &str = "siege_pick_up";
/// How far from the place it was sent to it may stand, m (retail: at that place).
const BULWARK_MATCH_M: f32 = 1.0;
/// Plays the bot spends on it in one match (retail: a refused placement was sent again up to
/// three times, `nighthaven_defensive_war` 1782155751619 ms).
const BULWARK_PLAYS: u8 = 6;

/// The recipe that opens the summoning circle and closes it with no creature called: no capture
/// shows the call.
const CIRCLE_RECIPE: &str = "summoning_circle";
const CIRCLE_KIND: u8 = 76;
const CIRCLE_NAME: &str = "@ui_outpost_rush_summoning_circle";
/// The team that opened it in retail, and where its player stood (`opr_match_4` 1782163742406 ms,
/// the one use in the captures).
const CIRCLE_TEAM: u8 = 0;
const CIRCLE_PLACE: [f32; 3] = [930.04, 1061.22, 0.0];
/// The level id of the match's own entity on that map: the interaction names it as its object.
const CIRCLE_MATCH: u64 = 0x5818_28d4_11cf_ec1b;

/// What the bot does once in a match.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MatchWork {
    bulwark: Bulwark,
    /// Whether it opened the summoning circle.
    circle_opened: bool,
}

impl MatchWork {
    /// The next step to the summoning circle; `None` once it was open, for the other team and on
    /// another map.
    fn open_circle(&mut self, errands: &mut Errands, scene: &Scene<'_>) -> Option<QuestNext> {
        if self.circle_opened || scene.world.own_team() != Some(CIRCLE_TEAM) {
            return None;
        }
        scene.world.card_of(CIRCLE_MATCH)?;
        let circle = GuideObject {
            place: CIRCLE_PLACE,
            id: Some(CIRCLE_MATCH),
            ..GuideObject::default()
        };
        let how = ObjectUse {
            recipe: CIRCLE_RECIPE,
            kind: CIRCLE_KIND,
            name: CIRCLE_NAME,
            gatherable: None,
            hold_ms: 0,
        };
        let next = errands.use_object(scene, &circle, how, Vec::new()).ok()?;
        self.circle_opened = matches!(next, QuestNext::Play { .. });
        Some(next)
    }
}

/// The bulwark of the bot in one match: bought, put into its quick slot, placed and taken back.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Bulwark {
    /// Where the last placement went.
    placed: Option<[f32; 3]>,
    /// Plays so far; [`BULWARK_PLAYS`] once it is over.
    plays: u8,
}

impl Bulwark {
    /// The next step with the bulwark for a bot with `essence`; `None` when there is none now.
    fn step(
        &mut self,
        guide: &QuestGuide,
        errands: &mut Errands,
        scene: &Scene<'_>,
        essence: u32,
    ) -> Option<QuestNext> {
        if self.plays >= BULWARK_PLAYS {
            return None;
        }
        let index = guide.item_index(BULWARK)?;
        let worn = scene.world.worn(BULWARK_SLOT);
        let next = if worn.is_some_and(|item| item.item_index == index) {
            self.place(scene)
        } else if let Some(place) = self.placed {
            self.take_back(errands, scene, place)
        } else if let Some((bag_slot, item)) = bag_place(scene.world.bag(), index) {
            let equip = Fill::Equip {
                bag_slot,
                equip_slot: BULWARK_SLOT,
                quantity: item.quantity,
                instance: item.instance,
            };
            Some(play(
                EQUIP_ITEM,
                vec![(EQUIP_ITEM_TYPE_INDEX, equip)],
                scene.here,
            ))
        } else if essence >= BULWARK_PRICE {
            armory::buy(errands, scene, armory_near(scene), BULWARK)
        } else {
            None
        }?;
        if matches!(next, QuestNext::Play { .. }) {
            self.plays += 1;
        }
        Some(next)
    }

    fn place(&mut self, scene: &Scene<'_>) -> Option<QuestNext> {
        let [x, y, z] = own_place(scene).ok()?;
        let place = [x, y + STRUCTURE_NORTH_M, z];
        let structure = Fill::Structure {
            place,
            rotation: STRUCTURE_ROTATION,
            what: lowercase_crc32(BULWARK),
            slot: Some(BULWARK_SLOT),
            own_id: own_id(scene).ok()?,
        };
        self.placed = Some(place);
        Some(play(
            PLACE_RECIPE,
            vec![(PLACE_STRUCTURE_TYPE_INDEX, structure)],
            flat(place),
        ))
    }

    fn take_back(
        &mut self,
        errands: &mut Errands,
        scene: &Scene<'_>,
        place: [f32; 3],
    ) -> Option<QuestNext> {
        let bulwark = scene
            .world
            .nearest_of_asset(BULWARK_ASSET, flat(place))
            .filter(|bulwark| distance(flat(bulwark.place), flat(place)) <= BULWARK_MATCH_M)?;
        let how = ObjectUse {
            recipe: PICK_UP_RECIPE,
            kind: PICKUP_BUILDABLE_KIND,
            name: "",
            gatherable: None,
            hold_ms: 0,
        };
        let next = errands.use_object(scene, &bulwark, how, Vec::new()).ok()?;
        if matches!(next, QuestNext::Play { .. }) {
            self.plays = BULWARK_PLAYS - 1;
        }
        Some(next)
    }
}

/// The next step of the work in the match of `scene`, for the side of raid `own_raid`; `None`
/// when there is nothing the bot can do.
pub fn work(
    guide: &QuestGuide,
    errands: &mut Errands,
    scene: &Scene<'_>,
    own_raid: Option<u64>,
    once: &mut MatchWork,
) -> Option<QuestNext> {
    let holds = |item: &str| {
        guide
            .item_index(item)
            .map_or(0, |index| scene.world.count_of(index))
    };
    let essence = holds(ESSENCE);
    if let Some(next) = once.bulwark.step(guide, errands, scene, essence) {
        return Some(next);
    }
    if let Some(next) = once.open_circle(errands, scene) {
        return Some(next);
    }
    if essence >= ARMORY_PRICE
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

    use nw_messages::ItemRecord;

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

    /// The step of a bot whose bulwark is over.
    fn work_of(
        guide: &QuestGuide,
        errands: &mut Errands,
        scene: &Scene<'_>,
        own_raid: Option<u64>,
    ) -> Option<QuestNext> {
        let mut over = MatchWork {
            bulwark: Bulwark {
                plays: BULWARK_PLAYS,
                ..Bulwark::default()
            },
            circle_opened: true,
        };
        work(guide, errands, scene, own_raid, &mut over)
    }

    #[test]
    fn the_summoning_circle_opens_once_for_the_team_of_the_capture() {
        let mut errands = Errands::new(Arc::new(QuestGuide::default()), 1);
        let mut id = [0; RAW_ID_LEN];
        id[..size_of::<u64>()].copy_from_slice(&CIRCLE_MATCH.to_le_bytes());
        let of_team = |team| World::with_target(id, CIRCLE_PLACE, false).on_team(team);
        let (own, other) = (of_team(CIRCLE_TEAM), of_team(CIRCLE_TEAM + 1));
        let mut step = |once: &mut MatchWork, world: &World| {
            let scene = Scene {
                world,
                here: flat(CIRCLE_PLACE),
                now_ms: 0,
                near: &[],
            };
            once.open_circle(&mut errands, &scene)
        };
        let mut once = MatchWork::default();
        assert_eq!(step(&mut once, &other), None);
        assert_eq!(step(&mut once, &World::default()), None);
        assert!(matches!(
            step(&mut once, &own),
            Some(QuestNext::Play {
                recipe: CIRCLE_RECIPE,
                ..
            })
        ));
        assert_eq!(step(&mut once, &own), None);
    }

    #[test]
    fn a_bulwark_is_worn_then_placed_and_taken_back_once() {
        const INDEX: u32 = 11_292;
        let guide = QuestGuide {
            items: vec![GuideItem {
                id: BULWARK.to_owned(),
                index: Some(INDEX),
                ..GuideItem::default()
            }],
            ..QuestGuide::default()
        };
        let mut errands = Errands::new(Arc::new(guide.clone()), 1);
        let mut bulwark = Bulwark::default();
        let scene = |world| Scene {
            world,
            here: [0.0, 0.0],
            now_ms: 0,
            near: &[],
        };
        let recipe_of = |next| match next {
            Some(QuestNext::Play { recipe, .. }) => Some(recipe),
            _ => None,
        };
        let empty = World::default();
        assert_eq!(
            bulwark.step(&guide, &mut errands, &scene(&empty), BULWARK_PRICE),
            None,
            "no armory is in view"
        );
        let item = ItemRecord {
            item_index: INDEX,
            quantity: 1,
            ..ItemRecord::EMPTY_SLOT
        };
        let in_bag = World::with_items([], vec![item]);
        let next = bulwark.step(&guide, &mut errands, &scene(&in_bag), 0);
        assert_eq!(recipe_of(next), Some(EQUIP_ITEM));
        let entered =
            World::with_own_states([1; RAW_ID_LEN], &[]).in_instance("", 0, [0.0, 0.0, 0.0]);
        assert_eq!(
            recipe_of(bulwark.place(&scene(&entered))),
            Some(PLACE_RECIPE)
        );
        assert_eq!(
            bulwark.step(&guide, &mut errands, &scene(&empty), BULWARK_PRICE),
            None,
            "it does not stand yet, and no second one is bought"
        );
        let stands = World::with_spawned(
            Some(([2; RAW_ID_LEN], BULWARK_ASSET)),
            [0.0, STRUCTURE_NORTH_M, 0.0],
            0.0,
        );
        let at_it = Scene {
            here: [0.0, STRUCTURE_NORTH_M],
            ..scene(&stands)
        };
        let next = bulwark.step(&guide, &mut errands, &at_it, 0);
        assert_eq!(recipe_of(next), Some(PICK_UP_RECIPE));
        assert!(bulwark.plays >= BULWARK_PLAYS, "once a match");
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
        assert_eq!(work_of(&guide, &mut errands, &scene, Some(RAID + 1)), None);
        assert!(matches!(
            work_of(&guide, &mut errands, &scene, Some(RAID)),
            Some(QuestNext::Play {
                recipe: BUILD_RECIPE,
                ..
            })
        ));
        assert_eq!(
            work_of(&guide, &mut errands, &scene, Some(RAID)),
            None,
            "used"
        );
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
        assert_eq!(work_of(&guide, &mut errands, &scene, Some(RAID)), None);
    }
}
