// SPDX-License-Identifier: AGPL-3.0-or-later
//! The work of a bot in Outpost Rush between its fights: it brings wood, ore and hides from the
//! level's nodes and animals, puts them into the foundations and ruins of its own team, buys a
//! health potion at its team's armory, and once a match a bulwark that it places and takes back,
//! a look at the summoning circle, and the call of a creature there when it holds a stone.

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{GuideObject, QuestGuide};
use nw_messages::client_input::{
    Bit8, INTERACT_WITH_ITEM_COST_KIND, InteractionAction, InteractionRequest, InteractionShape,
    PICKUP_BUILDABLE_KIND,
};
use nw_messages::facet::{CANCEL_INTERACTION_TYPE_INDEX, EQUIP_ITEM_TYPE_INDEX};
use nw_messages::paperdoll::slot;
use nw_messages::travel::PLACE_STRUCTURE_TYPE_INDEX;
use nw_messages::{RAW_ID_LEN, facet_of_raw_id};

use crate::armory;
use crate::brain::{EQUIP_ITEM, distance};
use crate::camp::GIVE_RESOURCES;
use crate::dress::bag_place;
use crate::errand::{Errands, ObjectUse, Scene, USE_REACH_M};
use crate::matches::play;
use crate::quest::{FIRST_DEPTH, QuestNext, flat};
use crate::sends::{Choices, Fill};
use crate::tour::{STRUCTURE_NORTH_M, STRUCTURE_ROTATION, own_id, own_place};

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

/// The recipes of the summoning circle: its choice opens, it takes a stone, its choice closes. All
/// three are under one interaction (`opr_match_4` 1782163742406, 1782163744274 and 1782163744439
/// ms, the one use in the captures).
const CIRCLE_RECIPE: &str = "summoning_circle";
const CIRCLE_CALL_RECIPE: &str = "summoning_call";
const CIRCLE_CLOSE_RECIPE: &str = "summoning_close";
const CIRCLE_KIND: u8 = 76;
const CIRCLE_NAME: &str = "@ui_outpost_rush_summoning_circle";
/// The team that opened it in retail, and where its player stood (`opr_match_4` 1782163742406 ms).
const CIRCLE_TEAM: u8 = 0;
const CIRCLE_PLACE: [f32; 3] = [930.04, 1061.22, 0.0];
/// How far from the circle a player may be to use it, m (`m_interactRangeSq` 36 of its slice).
const CIRCLE_RANGE_M: f32 = 6.0;
/// The level id of the object that the interaction names.
const CIRCLE_ID: u64 = 0x5818_28d4_11cf_ec1b;
/// The stones a circle takes and the interact option of each: the items of the client's
/// `outpostrushsummonpopup.lua` and the options of `gamemode_outpostrush_005_vertical` (Observed in
/// `opr_match_4`: the bear's).
const STONES: [(&str, &str); 3] = [
    ("OR_SummonStoneBear", "AddSummoningStoneBear"),
    ("OR_SummonStoneWraiths", "AddSummoningStoneWraith"),
    ("OR_SummonStoneBrute", "AddSummoningStoneBrute"),
];
/// The interact option that opens the choice; its request names the stone of the bear.
const CIRCLE_OPTION: &str = "AddSummoningStone";
/// Step 15 of the request with a stone, and of the one that opens the choice.
const CALL_STEP_15: f32 = 1.0;
const OPEN_STEP_15: f32 = 0.0;

/// What the bot does once in a match.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MatchWork {
    bulwark: Bulwark,
    circle: Circle,
}

/// The bot's use of the summoning circle in one match.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Circle {
    /// The interaction under which its choice is open.
    open: Option<CircleUse>,
    /// Whether the bot opened it.
    seen: bool,
    /// Whether it took a stone.
    called: bool,
}

impl Circle {
    /// The next step to the summoning circle: it opens once, and once more for a stone that came
    /// later; `None` when there is nothing to do there, for the other team and on another map.
    fn step(
        &mut self,
        guide: &QuestGuide,
        errands: &mut Errands,
        scene: &Scene<'_>,
    ) -> Option<QuestNext> {
        let stone = STONES.iter().filter(|_| !self.called).find(|(stone, _)| {
            guide
                .item_index(stone)
                .is_some_and(|index| scene.world.count_of(index) > 0)
        });
        if let Some(circle) = self.open {
            if let Some((stone, option)) = stone
                && distance(scene.here, flat(CIRCLE_PLACE)) <= CIRCLE_RANGE_M
            {
                self.called = true;
                return Some(circle.call(stone, option));
            }
            self.open = None;
            return Some(circle.close());
        }
        if self.called
            || self.seen && stone.is_none()
            || scene.world.own_team() != Some(CIRCLE_TEAM)
        {
            return None;
        }
        let target = scene.world.card_of(CIRCLE_ID)?;
        if !errands.reached(
            scene.world,
            scene.here,
            scene.now_ms,
            CIRCLE_PLACE,
            USE_REACH_M,
        ) {
            return Some(QuestNext::Walk {
                to: CIRCLE_PLACE.into(),
                arrive_m: USE_REACH_M,
            });
        }
        let circle = CircleUse {
            target,
            interaction: errands.interaction_id(),
        };
        self.seen = true;
        self.open = Some(circle);
        Some(circle.open())
    }
}

/// One interaction with the summoning circle.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CircleUse {
    target: [u8; RAW_ID_LEN],
    interaction: u64,
}

impl CircleUse {
    fn open(self) -> QuestNext {
        self.play(CIRCLE_RECIPE, self.choice(), Vec::new())
    }

    /// The circle takes the item `stone` by its interact option `option`.
    fn call(self, stone: &str, option: &str) -> QuestNext {
        let shape = InteractionShape {
            second_kind: CIRCLE_KIND,
            step_15: CALL_STEP_15,
            action: InteractionAction {
                item: lowercase_crc32(stone),
                count: 1,
                action: lowercase_crc32(option),
            },
        };
        let body = self.body(INTERACT_WITH_ITEM_COST_KIND, shape);
        self.play(CIRCLE_CALL_RECIPE, body, Vec::new())
    }

    fn close(self) -> QuestNext {
        let end = Fill::InteractionEnd {
            target: self.target,
            target_entity: facet_of_raw_id(&self.target),
            interaction: self.interaction,
        };
        self.play(
            CIRCLE_CLOSE_RECIPE,
            self.choice(),
            vec![(CANCEL_INTERACTION_TYPE_INDEX, end)],
        )
    }

    /// The request that holds the choice open.
    fn choice(self) -> Option<Bit8> {
        let [(bear, _), ..] = STONES;
        let shape = InteractionShape {
            second_kind: CIRCLE_KIND,
            step_15: OPEN_STEP_15,
            action: InteractionAction {
                item: lowercase_crc32(bear),
                count: 0,
                action: lowercase_crc32(CIRCLE_OPTION),
            },
        };
        self.body(CIRCLE_KIND, shape)
    }

    fn body(self, kind: u8, shape: InteractionShape) -> Option<Bit8> {
        let request = InteractionRequest {
            target: self.target,
            target_entity: facet_of_raw_id(&self.target),
            interaction: self.interaction,
            kind,
            gatherable: None,
        };
        Bit8::of_shape(request, CIRCLE_NAME.as_bytes(), shape).ok()
    }

    fn play(
        self,
        recipe: &'static str,
        interaction: Option<Bit8>,
        fills: Vec<(u64, Fill)>,
    ) -> QuestNext {
        QuestNext::Play {
            recipe,
            choices: Choices {
                interaction,
                fills,
                ..Choices::default()
            },
            face: flat(CIRCLE_PLACE),
            hold_ms: None,
        }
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
    if once.circle.open.is_some() {
        return once.circle.step(guide, errands, scene);
    }
    if let Some(next) = once.bulwark.step(guide, errands, scene, essence) {
        return Some(next);
    }
    if let Some(next) = once.circle.step(guide, errands, scene) {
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
        return errands
            .use_object(scene, &structure, GIVE_RESOURCES, Vec::new())
            .ok();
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
            circle: Circle {
                seen: true,
                ..Circle::default()
            },
        };
        work(guide, errands, scene, own_raid, &mut over)
    }

    /// The card id of the summoning circle.
    fn circle_card() -> [u8; RAW_ID_LEN] {
        let mut id = [0; RAW_ID_LEN];
        id[..size_of::<u64>()].copy_from_slice(&CIRCLE_ID.to_le_bytes());
        id
    }

    /// The step of `circle` for a bot at `here` in `world`: the recipe, the item, count and action
    /// of its interaction, and the interaction id.
    fn circle_step(
        circle: &mut Circle,
        guide: &QuestGuide,
        world: &World,
        here: [f32; 2],
    ) -> Option<(&'static str, InteractionAction, u64)> {
        let mut errands = Errands::new(Arc::new(guide.clone()), 1);
        let scene = Scene {
            world,
            here,
            now_ms: 0,
            near: &[],
        };
        match circle.step(guide, &mut errands, &scene)? {
            QuestNext::Play {
                recipe, choices, ..
            } => {
                let body = choices.interaction.expect("a body");
                Some((
                    recipe,
                    body.interaction_action().expect("an action"),
                    body.interaction().expect("a request").interaction,
                ))
            }
            next => panic!("no play: {next:?}"),
        }
    }

    /// The choice as `opr_match_4` 1782163742406 ms names it.
    const CHOICE: InteractionAction = InteractionAction {
        item: 0xe861_084d,
        count: 0,
        action: 0x6e65_2796,
    };

    #[test]
    fn the_summoning_circle_opens_and_closes_once_for_the_team_of_the_capture() {
        let guide = QuestGuide::default();
        let at = flat(CIRCLE_PLACE);
        let of_team = |team| World::with_target(circle_card(), CIRCLE_PLACE, false).on_team(team);
        let (own, other) = (of_team(CIRCLE_TEAM), of_team(CIRCLE_TEAM + 1));
        let mut circle = Circle::default();
        assert_eq!(circle_step(&mut circle, &guide, &other, at), None);
        assert_eq!(
            circle_step(&mut circle, &guide, &World::default(), at),
            None
        );
        let open = circle_step(&mut circle, &guide, &own, at).expect("it opens");
        assert_eq!((open.0, open.1), (CIRCLE_RECIPE, CHOICE));
        assert_eq!(
            circle_step(&mut circle, &guide, &own, at),
            Some((CIRCLE_CLOSE_RECIPE, CHOICE, open.2))
        );
        assert_eq!(circle_step(&mut circle, &guide, &own, at), None);
    }

    #[test]
    fn the_circle_takes_a_stone_of_the_bag_once_within_its_range() {
        const INDEX: u32 = 7;
        let guide = QuestGuide {
            items: vec![GuideItem {
                id: "OR_SummonStoneBear".to_owned(),
                index: Some(INDEX),
                ..GuideItem::default()
            }],
            ..QuestGuide::default()
        };
        let stone = ItemRecord {
            item_index: INDEX,
            quantity: 1,
            ..ItemRecord::EMPTY_SLOT
        };
        let world = World::with_items([], vec![stone]).on_team(CIRCLE_TEAM);
        let at = flat(CIRCLE_PLACE);
        let open = CircleUse {
            target: circle_card(),
            interaction: 9,
        };
        let opened = Circle {
            open: Some(open),
            seen: true,
            called: false,
        };
        // `opr_match_4` 1782163744274 ms
        let bear = InteractionAction {
            item: 0xe861_084d,
            count: 1,
            action: 0x2b33_9e09,
        };
        let mut circle = opened;
        assert_eq!(
            circle_step(&mut circle, &guide, &world, at),
            Some((CIRCLE_CALL_RECIPE, bear, open.interaction))
        );
        let close = Some((CIRCLE_CLOSE_RECIPE, CHOICE, open.interaction));
        assert_eq!(circle_step(&mut circle, &guide, &world, at), close);
        assert_eq!(circle_step(&mut circle, &guide, &world, at), None);
        let away = [at[0] + CIRCLE_RANGE_M + 1.0, at[1]];
        assert_eq!(
            circle_step(&mut { opened }, &guide, &world, away),
            close,
            "too far away to call"
        );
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
            Some(QuestNext::Play { recipe, .. }) if recipe == GIVE_RESOURCES.recipe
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
