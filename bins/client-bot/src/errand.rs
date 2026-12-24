// SPDX-License-Identifier: AGPL-3.0-or-later
//! Errands: how a bot gets an item or uses an object of the level, as a player finds out from
//! the client's own data ([`QuestGuide`]).
//!
//! An object is named by the id of its spawn card in view ([`crate::world::Seen::id`]): the card
//! whose id starts with the object's GDE id, or else the nearest object card at its place. With
//! no card the bot names the GDE id and 8 zero bytes, the form of an object the level has itself.
//! An object the bot used stays out of its choice for [`OBJECT_AGAIN_MS`], and so does one whose
//! state in view says that it is spent.
//!
//! An item comes from its sources in their order ([`GuideSource`]): a source that gives nothing
//! for [`SOURCE_WAIT_MS`], or that the bot cannot work, is left for the next one. What counts is
//! the own bag, as the server sends it.

use std::collections::BTreeMap;
use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{
    GuideGatherable, GuideNpc, GuideObject, GuideRecipe, GuideService, GuideSource, GuideStation,
    QuestGuide, ServiceKind, station_type,
};
use nw_messages::client_input::{
    Bit8, CRAFTING_STATION_KIND, GATHER_KIND, InteractionRequest, LOOT_KIND,
    OPEN_DUNGEON_MENU_KIND, TALK_KIND, TOWN_BOARD_KIND, TRIGGER_KIND,
};
use nw_messages::contracts::SEARCH_CONTRACTS_TYPE_INDEX;
use nw_messages::facet::{
    ACCEPT_OBJECTIVE_TYPE_INDEX, CANCEL_CRAFTING_TYPE_INDEX, CANCEL_INTERACTION_TYPE_INDEX,
    COMPLETE_OBJECTIVE_TYPE_INDEX, CraftIngredient, INGREDIENT_ITEM,
    LOOKING_THROUGH_LOADOUT_TYPE_INDEX, SET_CRAFTING_DETAILS_TYPE_INDEX, TAKE_ALL_ITEMS_TYPE_INDEX,
    UI_SCREEN_OPENED_TYPE_INDEX, UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX,
};
use nw_messages::shop::PURCHASE_ITEM_TYPE_INDEX;
use nw_messages::{RAW_ID_LEN, facet_of_raw_id};

use crate::brain::distance;
use crate::quest::{KILL_AREA_M, KILL_WAIT_MS, QuestNext, TALK_RECIPE, flat};
use crate::rng::Rng;
use crate::sends::{Choices, Fill, ObjectRef};
use crate::world::World;

/// The recipe of a use of an object by hand.
pub const USE_OBJECT_RECIPE: &str = "use_object";
/// The recipe of a gather with a tool in hand.
pub const GATHER_TOOL_RECIPE: &str = "gather_tool";
/// The recipe of a craft at a station.
pub const CRAFT_RECIPE: &str = "craft";
/// The messages of [`CRAFT_RECIPE`] that a use of the station with no craft leaves out.
const CRAFT_MESSAGES: [u64; 3] = [
    SET_CRAFTING_DETAILS_TYPE_INDEX,
    CANCEL_CRAFTING_TYPE_INDEX,
    LOOKING_THROUGH_LOADOUT_TYPE_INDEX,
];
/// The recipe of the use of an instance's door.
pub const USE_DOOR_RECIPE: &str = "use_door";
/// The recipe of a screen the player opens with its key and closes again.
pub const OPEN_SCREEN_RECIPE: &str = "open_screen";
/// The recipe of an inn, from the use to the closed screen.
pub const INN_RECIPE: &str = "use_inn";
/// The recipe that uses a storage shed.
pub const STORAGE_RECIPE: &str = "use_storage";
/// The recipes that leave the storage, the town board or the trading post open.
const STORAGE_OPEN_RECIPE: &str = "storage_open";
const TOWN_BOARD_OPEN_RECIPE: &str = "town_board_open";
const TRADING_POST_OPEN_RECIPE: &str = "trading_post_open";
/// The recipe, the interaction kind and the name of the purchase of a house (proof in the
/// recipe).
const HOUSE_BUY_RECIPE: &str = "house_buy";
const HOUSE_BUY_KIND: u8 = 57;
const HOUSE_NAME: &str = "@ui_housing";
/// The recipe that uses a town board.
pub const TOWN_BOARD_RECIPE: &str = "use_town_board";
/// The recipe that uses a trading post.
pub const TRADING_POST_RECIPE: &str = "use_trading_post";
/// The recipes of a faction's mission board: its opening after the talk with the representative,
/// and the way out of it.
pub const FACTION_BOARD_RECIPE: &str = "faction_board_open";
/// The recipes that close a board and a storage.
pub const BOARD_CLOSE_RECIPE: &str = "board_close";
const STORAGE_CLOSE_RECIPE: &str = "storage_close";
/// How long the bot waits for the missions of a board it opened, ms (retail sent them 50 ms
/// after the use; the rest is the time a player looks).
const BOARD_ANSWER_MS: u64 = 2_000;
/// The recipe of a purchase from an NPC's shop.
pub const SHOP_RECIPE: &str = "shop_buy";
/// The satchel on the beach of the tutorial: the level id at the start of its card id, the name
/// its interaction carries, and what its container's facet target adds to its entity (retail
/// `newchar-retail-2026-09-18` 1792695863085; the same in 23 takes of 11 characters).
const SATCHEL_ID: u64 = 0xd598_2801_6500_b42f;
/// Where a player stands who takes it: its card names no place (retail: 721.26, 356.64 in
/// `newchar-linux-2026-09-12` 1792415231187, 721.29, 356.76 in `newchar-retail-2026-09-18`).
const SATCHEL_PLACE: [f32; 3] = [721.28, 356.7, 20.04];
const SATCHEL_NAME: &str = "@FTUE_Satchel_DisplayName";
const SATCHEL_CONTAINER: u64 = 0xf04e_76c6_5f6a_b498;
/// The recipe that takes every item of a container.
const TAKE_ALL_RECIPE: &str = "take_all";
/// The interaction kinds of a storage and of a trading post (retail
/// `12a_msq_03_vaulttutorial`, 56.562 s and 50.246 s).
const STORAGE_KIND: u8 = 26;
const TRADING_POST_KIND: u8 = 21;
/// The slice asset that every retail card of a settlement's trading post names (932 cards of 13
/// settlements); the level has no object of it.
const TRADING_POST_ASSET: [u8; RAW_ID_LEN] = [
    0xd0, 0xb3, 0x6b, 0xdd, 0x2d, 0x6d, 0x55, 0x01, 0x8b, 0xba, 0x77, 0xd9, 0x7f, 0x35, 0xb3, 0xee,
];
/// The interaction kind of an innkeeper's screen, which follows the talk with that innkeeper.
const INN_KIND: u8 = 70;
/// The messages of [`TALK_RECIPE`] that a talk about no objective leaves out.
const OBJECTIVE_MESSAGES: [u64; 3] = [
    UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX,
    ACCEPT_OBJECTIVE_TYPE_INDEX,
    COMPLETE_OBJECTIVE_TYPE_INDEX,
];
/// The name that the use of a settlement's trading post carries (retail: 21 of 26 uses).
const TRADING_POST_NAME: &str = "@TradingPostT5_MasterName";
/// The lowercase `UIScreenTag`s of the screens a town service opens; the others open with a key.
const INN_SCREEN: &str = "inninteractmenu";
const TRADING_POST_SCREEN: &str = "contracts";
const TOWN_BOARD_SCREEN: &str = "townprojects";
const FACTION_BOARD_SCREEN: &str = "owmissionboard";
/// The screen a player opens and closes to be back in the game view, and that view.
const ANY_SCREEN: &str = "inventory";
const GAME_VIEW: &str = "hud";
/// The names that the use of a solo trial's door and of an expedition's carry (retail: 5 and 14
/// ledgers of the capture index).
const SOLO_DOOR_NAME: &str = " @arena_solo_enter";
const DUNGEON_DOOR_NAME: &str = " @dungeon_enter";
/// The team capacity of a solo trial.
const SOLO_CAPACITY: u32 = 1;
/// How near an object the bot stands to use it, m (Inferred: within the client's interact reach,
/// as [`crate::loot::LOOT_REACH_M`]).
pub const USE_REACH_M: f32 = 1.5;
/// A card this near the place of a guide object is that object, m.
pub const OBJECT_MATCH_M: f32 = 2.0;
/// How long an object the bot used stays out of its choice, ms.
pub const OBJECT_AGAIN_MS: u64 = 15_000;
/// How long a source may give nothing before the bot tries the next one, ms.
pub const SOURCE_WAIT_MS: u64 = 300_000;
/// How long a source that gave nothing stays out, ms.
pub const SOURCE_AGAIN_MS: u64 = 900_000;
/// An object this near one of the task's places is preferred to one elsewhere, m.
pub const TASK_AREA_M: f32 = 120.0;
/// The share of a recipe's fee a station takes: one of this many parts ([`station_fee`]).
const STATION_FEE_SHARE: u32 = 2;
/// The least a craft of a recipe with a fee costs, coins.
const LEAST_FEE: u32 = 1;
/// How deep a craft may ask for crafted ingredients.
const MAX_CRAFT_DEPTH: usize = 6;
/// Marks the key of a step beside the keys of the items.
const STEP_KEY: char = '#';
/// The bytes of a GDE id at the start of an object id.
const GDE_ID_LEN: usize = 8;

/// The places of one step, tried one after the other.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rounds {
    /// The indexes of the places tried.
    tried: Vec<usize>,
    /// Since when the bot stands at the current place, ms.
    arrived_ms: Option<u64>,
}

/// How [`Rounds`] goes through its places.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundRule {
    /// How near a place counts as there, m.
    pub reach_m: f32,
    /// The wait at a place with no progress before the next one, ms.
    pub wait_ms: u64,
    /// Nearest place first and again from the start after the last one (enemies spawn again);
    /// else in order and once.
    pub roam: bool,
}

/// The rule of a place where enemies spawn.
pub const KILL_ROUNDS: RoundRule = RoundRule {
    reach_m: KILL_AREA_M,
    wait_ms: KILL_WAIT_MS,
    roam: true,
};

impl Rounds {
    /// The step made progress: the wait at the current place starts over.
    pub fn progress(&mut self) {
        self.arrived_ms = None;
    }

    /// The place of `places` the bot tries at `now_ms`, standing at `here`; `None` once each was
    /// tried.
    pub fn next(
        &mut self,
        places: &[[f32; 2]],
        rule: RoundRule,
        here: [f32; 2],
        now_ms: u64,
    ) -> Option<[f32; 2]> {
        if rule.roam && self.tried.len() >= places.len() {
            self.tried.clear();
        }
        let untried = (0..places.len()).filter(|index| !self.tried.contains(index));
        let index = if rule.roam {
            untried.min_by(|a, b| distance(here, places[*a]).total_cmp(&distance(here, places[*b])))
        } else {
            untried.min()
        }?;
        let place = places[index];
        if distance(here, place) > rule.reach_m {
            self.arrived_ms = None;
        } else if now_ms.saturating_sub(*self.arrived_ms.get_or_insert(now_ms)) >= rule.wait_ms {
            self.tried.push(index);
            self.arrived_ms = None;
        }
        Some(place)
    }
}

/// Where and when the bot runs its errand, and for which task.
#[derive(Debug, Clone, Copy)]
pub struct Scene<'a> {
    /// What the bot knows of the world.
    pub world: &'a World,
    /// Its place, east and north, m.
    pub here: [f32; 2],
    /// The time since the bot started, ms.
    pub now_ms: u64,
    /// The places of the task the errand is for, east and north, m.
    pub near: &'a [[f32; 2]],
}

/// An interaction of the bot with an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectUse<'a> {
    /// The recipe that plays it.
    pub recipe: &'static str,
    /// The interaction kind.
    pub kind: u8,
    /// The name the interaction carries.
    pub name: &'a str,
    /// The `GatherableID` of a gather.
    pub gatherable: Option<&'a str>,
    /// How long the interaction holds, ms.
    pub hold_ms: u64,
}

impl ObjectUse<'_> {
    /// The bot's values of a use of `target` with the id `interaction`: the interaction names
    /// the target, and its end names the same interaction; `more` are the other values of the
    /// recipe's messages.
    pub fn choices(
        self,
        target: [u8; RAW_ID_LEN],
        interaction: u64,
        more: Vec<(u64, Fill)>,
    ) -> Choices {
        let target_entity = facet_of_raw_id(&target);
        let request = InteractionRequest {
            target,
            target_entity,
            interaction,
            kind: self.kind,
            gatherable: self.gatherable.map(lowercase_crc32),
        };
        let mut fills = more;
        fills.push((
            CANCEL_INTERACTION_TYPE_INDEX,
            Fill::InteractionEnd {
                target,
                target_entity,
                interaction,
            },
        ));
        Choices {
            interaction: Bit8::of_interaction(request, self.name.as_bytes()).ok(),
            fills,
            ..Choices::default()
        }
    }
}

/// What the bot tries for one item or step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Attempt {
    /// The index of the source it tries.
    source: usize,
    /// How many of the item it had when the source gave some last.
    have: u32,
    /// Since when, ms.
    since_ms: u64,
}

/// Something a player opens in the world and works in until it closes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counter {
    /// A service of a town.
    Service(ServiceKind),
    /// A trading post.
    TradingPost,
}

/// A counter the bot has open.
#[derive(Debug, Clone, PartialEq)]
struct OpenBoard {
    /// Which one it is.
    counter: Counter,
    /// What ends its interaction.
    end: Fill,
    /// Since when, ms.
    since_ms: u64,
    /// Whether the step in hand uses it.
    in_use: bool,
}

/// The errands of one bot.
#[derive(Debug, Clone)]
pub struct Errands {
    guide: Arc<QuestGuide>,
    rng: Rng,
    /// The objects the bot used, by the bits of their east and north, and until when each stays
    /// out, ms.
    used: BTreeMap<[u32; 2], u64>,
    /// What the bot tries for each item, by lowercase id, and for each step, by [`STEP_KEY`] and
    /// its lowercase id.
    attempts: BTreeMap<String, Attempt>,
    /// The sources that gave nothing, by lowercase item id and source index, and until when
    /// each stays out, ms.
    dry: BTreeMap<(String, usize), u64>,
    /// The game mode whose door the bot used last.
    door: Option<String>,
    /// The service whose keeper the bot talked with last.
    talked: Option<ServiceKind>,
    /// The mission board the bot has open.
    board: Option<OpenBoard>,
    /// The rounds of the kill places, by lowercase kill type.
    rounds: BTreeMap<String, Rounds>,
}

impl Errands {
    /// The errands in the level of `guide`; interaction ids from the seed `seed`.
    #[must_use]
    pub const fn new(guide: Arc<QuestGuide>, seed: u64) -> Self {
        Self {
            guide,
            rng: Rng::new(seed),
            used: BTreeMap::new(),
            attempts: BTreeMap::new(),
            dry: BTreeMap::new(),
            door: None,
            talked: None,
            board: None,
            rounds: BTreeMap::new(),
        }
    }

    /// The errands go on in the level of `guide`: what the bot tried in the last one is over.
    pub fn enter_level(&mut self, guide: Arc<QuestGuide>) {
        self.guide = guide;
        self.used.clear();
        self.attempts.clear();
        self.dry.clear();
        self.door = None;
        self.talked = None;
        self.board = None;
        self.rounds.clear();
    }

    /// The guide of the level the bot is in.
    pub const fn guide(&self) -> &Arc<QuestGuide> {
        &self.guide
    }

    /// The next interaction id.
    pub fn interaction_id(&mut self) -> u64 {
        self.rng.next()
    }

    /// The walk to `object` and its use `how`: the interaction names the object, and its end
    /// names the same interaction; `more` are the other values of the recipe's messages.
    pub fn use_object(
        &mut self,
        scene: &Scene<'_>,
        object: &GuideObject,
        how: ObjectUse<'_>,
        more: Vec<(u64, Fill)>,
    ) -> Result<QuestNext, String> {
        let place = flat(object.place);
        if distance(scene.here, place) > USE_REACH_M {
            return Ok(QuestNext::Walk {
                to: place,
                arrive_m: USE_REACH_M,
            });
        }
        self.used
            .insert(place.map(f32::to_bits), scene.now_ms + OBJECT_AGAIN_MS);
        let target = object_raw_id(scene.world, object.id, object.place)
            .ok_or_else(|| format!("no object is in view at {place:?} and the data has no id"))?;
        Ok(QuestNext::Play {
            recipe: how.recipe,
            choices: self.choices(target, how, more),
            face: place,
            hold_ms: Some(how.hold_ms).filter(|hold_ms| *hold_ms > 0),
        })
    }

    /// The choices of the use `how` of the object `target`.
    fn choices(
        &mut self,
        target: [u8; RAW_ID_LEN],
        how: ObjectUse<'_>,
        more: Vec<(u64, Fill)>,
    ) -> Choices {
        how.choices(target, self.interaction_id(), more)
    }

    /// Whether the bot may use `object` now: it did not use it a moment ago, and its state in
    /// view does not say that it is spent.
    pub fn may_use(&self, scene: &Scene<'_>, object: &GuideObject) -> bool {
        self.used
            .get(&flat(object.place).map(f32::to_bits))
            .is_none_or(|until| scene.now_ms >= *until)
            && !scene.world.spent_at(object.place, OBJECT_MATCH_M)
    }

    /// The nearest of `objects` the bot can use now: one near the task's places before one
    /// elsewhere, none that it used a moment ago or that is spent.
    fn pick<'o>(
        &self,
        scene: &Scene<'_>,
        objects: impl IntoIterator<Item = &'o GuideObject>,
    ) -> Option<&'o GuideObject> {
        let far_from_task = |object: &GuideObject| {
            !scene.near.is_empty()
                && scene
                    .near
                    .iter()
                    .all(|place| distance(*place, flat(object.place)) > TASK_AREA_M)
        };
        objects
            .into_iter()
            .filter(|object| self.may_use(scene, object))
            .map(|object| {
                let away = distance(scene.here, flat(object.place));
                (far_from_task(object), away, object)
            })
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .map(|(_, _, object)| object)
    }

    /// The gather of an object of gatherable `id`, one that carries `tag` when some do.
    pub fn gather(
        &mut self,
        scene: &Scene<'_>,
        id: &str,
        tag: Option<&str>,
        depth: usize,
    ) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let gatherable = guide
            .gatherable(id)
            .ok_or_else(|| format!("gatherable {id} is not in the guide"))?;
        let carries = |object: &&GuideObject| {
            tag.is_some_and(|tag| object.tags.iter().any(|own| own.eq_ignore_ascii_case(tag)))
        };
        let tagged = gatherable.objects.iter().any(|object| carries(&object));
        let objects = gatherable
            .objects
            .iter()
            .filter(|object| !tagged || carries(object));
        self.gather_of(scene, gatherable, objects, depth)
    }

    /// The gather of the object of gatherable `id` at `place`, with the key it asks for.
    ///
    /// # Errors
    ///
    /// Returns the reason when the guide does not know the gatherable or no source gives the key.
    pub fn gather_at(
        &mut self,
        scene: &Scene<'_>,
        id: &str,
        place: [f32; 3],
    ) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let gatherable = guide
            .gatherable(id)
            .or_else(|| guide.elite_chest(id))
            .ok_or_else(|| format!("gatherable {id} is not in the guide"))?;
        let object = GuideObject {
            place,
            ..GuideObject::default()
        };
        self.gather_of(scene, gatherable, std::iter::once(&object), 0)
    }

    /// The gather of one of `objects`, which are of `gatherable`.
    fn gather_of<'o>(
        &mut self,
        scene: &Scene<'_>,
        gatherable: &GuideGatherable,
        objects: impl Iterator<Item = &'o GuideObject>,
        depth: usize,
    ) -> Result<QuestNext, String> {
        if let Some((item, count)) = &gatherable.needs
            && let Some(next) = self.obtain(scene, item, *count, &[], depth + 1)?
        {
            return Ok(next);
        }
        if gatherable.tool
            && let Some(next) = self.tool_for(scene, gatherable, depth)?
        {
            return Ok(next);
        }
        let mut objects = objects.peekable();
        if objects.peek().is_none() {
            return Err(format!("{} has no object in the level", gatherable.id));
        }
        let Some(object) = self.pick(scene, objects) else {
            return Ok(QuestNext::Stand);
        };
        if gatherable.strike {
            return Ok(QuestNext::Strike {
                at: flat(object.place),
            });
        }
        self.use_object(scene, object, gather_use(gatherable), Vec::new())
    }

    /// Gets the tool `gatherable` needs, while the bot wears none of its tradeskill.
    fn tool_for(
        &mut self,
        scene: &Scene<'_>,
        gatherable: &GuideGatherable,
        depth: usize,
    ) -> Result<Option<QuestNext>, String> {
        let guide = Arc::clone(&self.guide);
        let Some(tool) = gatherable
            .tradeskill
            .as_deref()
            .and_then(|tradeskill| guide.tool(tradeskill))
        else {
            return Ok(None);
        };
        if tool.indexes.iter().any(|index| scene.world.wears(*index)) {
            return Ok(None);
        }
        if tool.indexes.iter().any(|index| scene.world.owns(*index)) {
            // The wardrobe puts it on.
            return Ok(Some(QuestNext::Stand));
        }
        self.obtain(scene, &tool.item, 1, &[], depth + 1)
    }

    /// The use of a loot container near the task's places.
    fn open_chest(&mut self, scene: &Scene<'_>) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let near = |object: &&GuideObject| {
            let place = flat(object.place);
            scene.near.is_empty()
                || scene
                    .near
                    .iter()
                    .any(|at| distance(*at, place) <= TASK_AREA_M)
        };
        let all = guide.containers.iter().flat_map(|container| {
            container
                .objects
                .iter()
                .filter(near)
                .map(move |object| (container, object))
        });
        let mut by_place: Vec<(&GuideGatherable, &GuideObject)> = all.collect();
        by_place.retain(|(container, _)| container.needs.is_none());
        if by_place.is_empty() {
            return Err("no loot container is near the task's places".to_owned());
        }
        let Some(object) = self.pick(scene, by_place.iter().map(|(_, object)| *object)) else {
            return Ok(QuestNext::Stand);
        };
        let container = by_place
            .iter()
            .find(|(_, known)| std::ptr::eq(*known, object))
            .map(|(container, _)| *container)
            .ok_or("no loot container is near the task's places")?;
        self.use_object(scene, object, gather_use(container), Vec::new())
    }

    /// The fight with the enemies of kill type `enemy`, which spawn at `places`.
    fn kill(
        &mut self,
        scene: &Scene<'_>,
        enemy: &str,
        places: &[[f32; 2]],
    ) -> Result<QuestNext, String> {
        self.rounds
            .entry(enemy.to_lowercase())
            .or_default()
            .next(places, KILL_ROUNDS, scene.here, scene.now_ms)
            .map(|at| QuestNext::Fight { at })
            .ok_or_else(|| format!("{enemy} has no spawn place in the data"))
    }

    /// The way into game mode `id`: through its door when the level has one, as a player walks up to
    /// it, else from afar.
    pub fn enter(&mut self, scene: &Scene<'_>, id: &str) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let mode = guide
            .mode(id)
            .ok_or_else(|| format!("game mode {id} is not in the guide"))?;
        if mode.matched {
            return Err(format!("game mode {id} is entered through its queue"));
        }
        let Some(door) = &mode.door else {
            return if mode.remote_entry {
                Ok(QuestNext::Enter {
                    mode: mode.id.clone(),
                    at_door: false,
                    grouped: false,
                })
            } else {
                Err(format!("game mode {id} has no door in the level"))
            };
        };
        if self.door.take_if(|used| used == &mode.id).is_some() {
            return Ok(QuestNext::Enter {
                mode: mode.id.clone(),
                at_door: true,
                grouped: false,
            });
        }
        let name = if mode.capacity == SOLO_CAPACITY {
            SOLO_DOOR_NAME
        } else {
            DUNGEON_DOOR_NAME
        };
        let next = self.use_object(
            scene,
            door,
            ObjectUse {
                recipe: USE_DOOR_RECIPE,
                kind: OPEN_DUNGEON_MENU_KIND,
                name,
                gatherable: None,
                hold_ms: 0,
            },
            Vec::new(),
        )?;
        if matches!(next, QuestNext::Play { .. }) {
            self.door = Some(mode.id.clone());
        }
        Ok(next)
    }

    /// The way to the nearest town service of kind `kind` and its use.
    /// `stays`: it stays open for the bot's next steps.
    fn service(
        &mut self,
        scene: &Scene<'_>,
        kind: ServiceKind,
        stays: bool,
    ) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let service: &GuideService = guide
            .services
            .iter()
            .filter(|service| {
                service.kind == kind
                    && service
                        .faction
                        .is_none_or(|faction| faction == scene.world.faction())
            })
            .min_by(|a, b| {
                distance(scene.here, flat(a.object.place))
                    .total_cmp(&distance(scene.here, flat(b.object.place)))
            })
            .ok_or_else(|| format!("the level has no {kind:?}"))?;
        // A player talks with a keeper before its screen comes.
        let talks = matches!(kind, ServiceKind::Inn | ServiceKind::FactionBoard)
            && self.talked != Some(kind);
        let (recipe, interaction) = match kind {
            ServiceKind::Inn | ServiceKind::FactionBoard if talks => (TALK_RECIPE, TALK_KIND),
            ServiceKind::Inn => (INN_RECIPE, INN_KIND),
            ServiceKind::Storage if stays => (STORAGE_OPEN_RECIPE, STORAGE_KIND),
            ServiceKind::Storage => (STORAGE_RECIPE, STORAGE_KIND),
            ServiceKind::TownBoard if stays => (TOWN_BOARD_OPEN_RECIPE, TOWN_BOARD_KIND),
            ServiceKind::TownBoard => (TOWN_BOARD_RECIPE, TOWN_BOARD_KIND),
            ServiceKind::FactionBoard => (FACTION_BOARD_RECIPE, TOWN_BOARD_KIND),
        };
        let mut next = self.use_object(
            scene,
            &service.object,
            ObjectUse {
                recipe,
                kind: interaction,
                name: &service.name,
                gatherable: None,
                hold_ms: 0,
            },
            Vec::new(),
        )?;
        if let QuestNext::Play { choices, .. } = &mut next {
            if talks {
                choices.left_out = OBJECTIVE_MESSAGES.to_vec();
            } else if stays || kind == ServiceKind::FactionBoard {
                self.keep_open(Counter::Service(kind), choices, scene.now_ms)?;
            }
            self.talked = talks.then_some(kind);
        }
        Ok(next)
    }

    /// Keeps the counter `counter` open after its use with `choices`: its interaction ends with
    /// [`BOARD_CLOSE_RECIPE`].
    fn keep_open(
        &mut self,
        counter: Counter,
        choices: &mut Choices,
        now_ms: u64,
    ) -> Result<(), String> {
        let end = choices
            .fills
            .iter()
            .position(|(message, _)| *message == CANCEL_INTERACTION_TYPE_INDEX)
            .ok_or("the use of the counter has no end")?;
        self.board = Some(OpenBoard {
            counter,
            end: choices.fills.remove(end).1,
            since_ms: now_ms,
            in_use: true,
        });
        Ok(())
    }

    /// The way to the nearest `counter` and its use; `None` once it is open and what it shows
    /// had the time to come.
    pub fn open(
        &mut self,
        scene: &Scene<'_>,
        counter: Counter,
    ) -> Result<Option<QuestNext>, String> {
        if let Some(board) = self.board.as_mut().filter(|board| board.counter == counter) {
            board.in_use = true;
            let waits = scene.now_ms.saturating_sub(board.since_ms) < BOARD_ANSWER_MS;
            return Ok(waits.then_some(QuestNext::Stand));
        }
        match counter {
            Counter::Service(kind) => self.service(scene, kind, true),
            Counter::TradingPost => self.trading_post(scene, true),
        }
        .map(Some)
    }

    /// The way to a house the bot can pay and its purchase. The standing it needs in the
    /// territory is not checked here: the server's answer says it.
    pub fn buy_house(&mut self, scene: &Scene<'_>) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let cheapest = guide.houses.first().ok_or("the level has no house")?;
        let coins = scene.world.coins();
        let house = guide
            .houses
            .iter()
            .filter(|house| house.cost <= coins && house.standing <= cheapest.standing)
            .min_by(|a, b| {
                distance(scene.here, flat(a.object.place))
                    .total_cmp(&distance(scene.here, flat(b.object.place)))
            })
            .ok_or_else(|| {
                format!(
                    "the cheapest house costs {}, and the bot has {coins}",
                    cheapest.cost
                )
            })?;
        self.use_object(
            scene,
            &house.object,
            ObjectUse {
                recipe: HOUSE_BUY_RECIPE,
                kind: HOUSE_BUY_KIND,
                name: HOUSE_NAME,
                gatherable: None,
                hold_ms: 0,
            },
            Vec::new(),
        )
    }

    /// The step that closes the board the last step did not use any more.
    pub fn leave_board(&mut self, here: [f32; 2]) -> Option<QuestNext> {
        let board = self.board.as_mut()?;
        if std::mem::take(&mut board.in_use) {
            return None;
        }
        let board = self.board.take()?;
        Some(QuestNext::Play {
            recipe: match board.counter {
                Counter::Service(ServiceKind::Storage) => STORAGE_CLOSE_RECIPE,
                Counter::Service(_) | Counter::TradingPost => BOARD_CLOSE_RECIPE,
            },
            choices: Choices {
                fills: vec![(CANCEL_INTERACTION_TYPE_INDEX, board.end)],
                ..Choices::default()
            },
            face: here,
            hold_ms: None,
        })
    }

    /// The way to the satchel of the tutorial's beach and the take of all its items.
    pub fn take_satchel(&mut self, scene: &Scene<'_>) -> Result<QuestNext, String> {
        let object = GuideObject {
            place: SATCHEL_PLACE,
            id: Some(SATCHEL_ID),
            tags: Vec::new(),
        };
        let place = flat(object.place);
        if distance(scene.here, place) > USE_REACH_M {
            return Ok(QuestNext::Walk {
                to: place,
                arrive_m: USE_REACH_M,
            });
        }
        let id = scene
            .world
            .card_with_prefix(&SATCHEL_ID.to_le_bytes())
            .ok_or("the satchel is not in view at its place")?;
        let entity = facet_of_raw_id(&id);
        let take = Fill::Object(ObjectRef {
            id,
            entity,
            target: entity.wrapping_add(SATCHEL_CONTAINER),
        });
        self.use_object(
            scene,
            &object,
            ObjectUse {
                recipe: TAKE_ALL_RECIPE,
                kind: LOOT_KIND,
                name: SATCHEL_NAME,
                gatherable: None,
                hold_ms: 0,
            },
            vec![(TAKE_ALL_ITEMS_TYPE_INDEX, take)],
        )
    }

    /// The way to the nearest station of type `station` and its use, with no craft.
    fn station(&mut self, scene: &Scene<'_>, station: &str) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        let (found, name) =
            nearest_station(&guide, scene.here, |kind| station_type(kind) == station)
                .ok_or_else(|| format!("the level has no {station} station"))?;
        let mut next = self.use_object(scene, &found.object, station_use(name), Vec::new())?;
        if let QuestNext::Play { choices, .. } = &mut next {
            choices.left_out = CRAFT_MESSAGES.to_vec();
        }
        Ok(next)
    }

    /// The way to the trading post near the task's places and its use. The level has no object of
    /// it: the bot looks for its card.
    fn trading_post(&mut self, scene: &Scene<'_>, stays: bool) -> Result<QuestNext, String> {
        if let Some(object) = scene.world.nearest_of_asset(TRADING_POST_ASSET, scene.here) {
            let mut next = self.use_object(
                scene,
                &object,
                ObjectUse {
                    recipe: if stays {
                        TRADING_POST_OPEN_RECIPE
                    } else {
                        TRADING_POST_RECIPE
                    },
                    kind: TRADING_POST_KIND,
                    name: TRADING_POST_NAME,
                    gatherable: None,
                    hold_ms: 0,
                },
                Vec::new(),
            )?;
            if let QuestNext::Play { choices, .. } = &mut next {
                choices.left_out.push(SEARCH_CONTRACTS_TYPE_INDEX);
                if stays {
                    self.keep_open(Counter::TradingPost, choices, scene.now_ms)?;
                }
            }
            return Ok(next);
        }
        let to = scene
            .near
            .iter()
            .min_by(|a, b| distance(scene.here, **a).total_cmp(&distance(scene.here, **b)))
            .ok_or("no trading post is in view and the task has no place")?;
        if distance(scene.here, *to) <= USE_REACH_M {
            return Err("no trading post is in view at the task's place".to_owned());
        }
        Ok(QuestNext::Walk {
            to: *to,
            arrive_m: USE_REACH_M,
        })
    }

    /// The way to the nearest of `sellers` and `times` purchases of `offer`, each of `coins`.
    fn buy(
        &mut self,
        scene: &Scene<'_>,
        offer: &str,
        coins: u64,
        times: u32,
        sellers: &[GuideNpc],
    ) -> Result<QuestNext, String> {
        let price = coins.saturating_mul(u64::from(times));
        if scene.world.coins() < price {
            return Err(format!(
                "{times} times {offer} costs {price}, and the bot has {}",
                scene.world.coins()
            ));
        }
        let seller = sellers
            .iter()
            .min_by(|a, b| {
                distance(scene.here, flat(a.place)).total_cmp(&distance(scene.here, flat(b.place)))
            })
            .ok_or_else(|| format!("no NPC sells {offer}"))?;
        self.use_object(
            scene,
            &GuideObject {
                place: seller.place,
                id: seller.actor,
                tags: Vec::new(),
            },
            ObjectUse {
                recipe: SHOP_RECIPE,
                kind: TALK_KIND,
                name: &seller.name,
                gatherable: None,
                hold_ms: 0,
            },
            vec![(
                PURCHASE_ITEM_TYPE_INDEX,
                Fill::ShopBuy {
                    conversion: lowercase_crc32(offer),
                    count: times,
                },
            )],
        )
    }

    /// The step that opens the screen `screen` (`UIScreenTag`).
    pub fn screen(&mut self, scene: &Scene<'_>, screen: &str) -> Result<QuestNext, String> {
        let screen = screen.to_lowercase();
        match screen.as_str() {
            INN_SCREEN => self.service(scene, ServiceKind::Inn, false),
            TOWN_BOARD_SCREEN => self.service(scene, ServiceKind::TownBoard, false),
            TRADING_POST_SCREEN => self.trading_post(scene, false),
            FACTION_BOARD_SCREEN => self.service(scene, ServiceKind::FactionBoard, false),
            _ => {
                let opened = if screen == GAME_VIEW {
                    ANY_SCREEN
                } else {
                    &screen
                };
                Ok(QuestNext::Play {
                    recipe: OPEN_SCREEN_RECIPE,
                    choices: Choices {
                        fills: vec![(
                            UI_SCREEN_OPENED_TYPE_INDEX,
                            Fill::Screen(lowercase_crc32(opened)),
                        )],
                        ..Choices::default()
                    },
                    face: scene.here,
                    hold_ms: None,
                })
            }
        }
    }

    /// The work of one source: a step toward what it gives. `count`: how many are missing.
    pub fn work(
        &mut self,
        scene: &Scene<'_>,
        source: &GuideSource,
        count: u32,
        depth: usize,
    ) -> Result<QuestNext, String> {
        match source {
            GuideSource::Kill { enemy, places } => self.kill(scene, enemy, places),
            GuideSource::Skin {
                enemy,
                gatherable,
                places,
            } => {
                let guide = Arc::clone(&self.guide);
                let remains = guide
                    .gatherable(gatherable)
                    .ok_or_else(|| format!("gatherable {gatherable} is not in the guide"))?;
                if let Some(next) = self.tool_for(scene, remains, depth)? {
                    return Ok(next);
                }
                let bodies: Vec<GuideObject> = scene
                    .world
                    .remains()
                    .filter(|place| distance(scene.here, flat(*place)) <= KILL_AREA_M)
                    .map(|place| GuideObject {
                        place,
                        ..GuideObject::default()
                    })
                    .collect();
                match self.pick(scene, &bodies) {
                    Some(body) => self.use_object(scene, body, gather_use(remains), Vec::new()),
                    None => self.kill(scene, enemy, places),
                }
            }
            GuideSource::Gather { gatherable, tag } => {
                self.gather(scene, gatherable, tag.as_deref(), depth)
            }
            GuideSource::Use { object } => {
                if self.pick(scene, [object]).is_none() {
                    return Ok(QuestNext::Stand);
                }
                self.use_object(
                    scene,
                    object,
                    ObjectUse {
                        recipe: USE_OBJECT_RECIPE,
                        kind: TRIGGER_KIND,
                        name: "",
                        gatherable: None,
                        hold_ms: 0,
                    },
                    Vec::new(),
                )
            }
            GuideSource::Service { kind } => self.service(scene, *kind, false),
            GuideSource::Station { station } => self.station(scene, station),
            GuideSource::Craft { recipe } => {
                let guide = Arc::clone(&self.guide);
                let recipe = guide
                    .recipe(recipe)
                    .ok_or_else(|| format!("recipe {recipe} is not in the guide"))?;
                self.craft(scene, recipe, count, depth)
            }
            GuideSource::Buy {
                offer,
                coins,
                quantity,
                sellers,
            } => self.buy(
                scene,
                offer,
                *coins,
                count.div_ceil((*quantity).max(1)),
                sellers,
            ),
            GuideSource::Chest => self.open_chest(scene),
            GuideSource::Play { mode } => self.enter(scene, mode),
        }
    }

    /// The work of one of `sources` for the step `step`, of which `progress` counted and `count`
    /// are missing: the first one that gives something ([`SOURCE_WAIT_MS`]).
    pub fn work_any(
        &mut self,
        scene: &Scene<'_>,
        step: &str,
        progress: u32,
        sources: &[GuideSource],
        count: u32,
    ) -> Result<QuestNext, String> {
        self.first_working(
            scene,
            &format!("{STEP_KEY}{}", step.to_lowercase()),
            progress,
            sources.iter(),
            count,
            0,
        )
    }

    /// The next step toward `count` of item `item` in the bag; `None` once they are there. `own`:
    /// sources before those the guide has for the item.
    pub fn obtain(
        &mut self,
        scene: &Scene<'_>,
        item: &str,
        count: u32,
        own: &[GuideSource],
        depth: usize,
    ) -> Result<Option<QuestNext>, String> {
        let guide = Arc::clone(&self.guide);
        let index = guide
            .item_index(item)
            .ok_or_else(|| format!("item {item} has no client item index"))?;
        let have = scene.world.count_of(index);
        if have >= count {
            return Ok(None);
        }
        if depth > MAX_CRAFT_DEPTH {
            return Err(format!("item {item} needs too long a chain of crafts"));
        }
        self.first_working(
            scene,
            &item.to_lowercase(),
            have,
            own.iter().chain(guide.item_sources(item)),
            count - have,
            depth,
        )
        .map(Some)
    }

    /// The work of the first of `sources` for `key` that gives something: `have` counts what
    /// they gave so far. One that gives nothing for [`SOURCE_WAIT_MS`], or that the bot cannot
    /// work, stays out for [`SOURCE_AGAIN_MS`].
    fn first_working<'s>(
        &mut self,
        scene: &Scene<'_>,
        key: &str,
        have: u32,
        sources: impl Iterator<Item = &'s GuideSource>,
        count: u32,
        depth: usize,
    ) -> Result<QuestNext, String> {
        let mut why = format!("the data names no source of {key}");
        for (index, source) in sources.enumerate() {
            let dry_key = (key.to_owned(), index);
            if self
                .dry
                .get(&dry_key)
                .is_some_and(|until| scene.now_ms < *until)
            {
                continue;
            }
            let fresh = Attempt {
                source: index,
                have,
                since_ms: scene.now_ms,
            };
            let attempt = self
                .attempts
                .entry(key.to_owned())
                .and_modify(|attempt| {
                    if attempt.source != index || attempt.have != have {
                        *attempt = fresh;
                    }
                })
                .or_insert(fresh);
            let waited = scene.now_ms.saturating_sub(attempt.since_ms);
            // The ingredients of a craft take as long as they take: each has its own wait.
            let worked = if waited >= SOURCE_WAIT_MS && !is_craft(source) {
                Err(format!("a source of {key} gave none"))
            } else {
                self.work(scene, source, count, depth)
            };
            match worked {
                Ok(next) => return Ok(next),
                Err(reason) => {
                    why = reason;
                    self.dry.insert(dry_key, scene.now_ms + SOURCE_AGAIN_MS);
                    // The next try of this source has its whole wait again.
                    self.attempts.remove(key);
                }
            }
        }
        Err(why)
    }

    /// The craft of `recipe` until it gives `count`: its missing ingredients first, then the walk
    /// to the nearest fitting station and the craft there.
    pub fn craft(
        &mut self,
        scene: &Scene<'_>,
        recipe: &GuideRecipe,
        count: u32,
        depth: usize,
    ) -> Result<QuestNext, String> {
        let crafts = count.div_ceil(recipe.quantity.max(1)).max(1);
        let guide = Arc::clone(&self.guide);
        let mut taken: Vec<CraftIngredient> = Vec::new();
        for ingredient in &recipe.ingredients {
            let needed = ingredient.quantity * crafts;
            let indexed = || {
                ingredient
                    .items
                    .iter()
                    .filter_map(|item| Some((item, guide.item_index(item)?)))
            };
            if let Some((item, _)) =
                indexed().find(|(_, index)| scene.world.count_of(*index) >= needed)
            {
                taken.push(CraftIngredient {
                    kind: INGREDIENT_ITEM,
                    quantity: ingredient.quantity,
                    item: lowercase_crc32(item),
                });
                continue;
            }
            let mut why = format!("recipe {} has an ingredient with no item", recipe.id);
            for (item, _) in indexed() {
                match self.obtain(scene, item, needed, &[], depth + 1) {
                    Ok(Some(next)) => return Ok(next),
                    Ok(None) => {}
                    Err(reason) => why = reason,
                }
            }
            return Err(why);
        }
        let made_at = |kind: &str| {
            recipe
                .stations
                .iter()
                .any(|wanted| wanted.eq_ignore_ascii_case(kind))
        };
        let (station, name) = nearest_station(&guide, scene.here, made_at)
            .ok_or_else(|| format!("no station of recipe {} is in the level", recipe.id))?;
        self.use_object(
            scene,
            &station.object,
            station_use(name),
            vec![(
                SET_CRAFTING_DETAILS_TYPE_INDEX,
                Fill::Craft {
                    recipe: lowercase_crc32(&recipe.id),
                    quantity: crafts,
                    fee: station_fee(recipe.fee, crafts),
                    gear_score: recipe.gear_score,
                    ingredients: taken,
                },
            )],
        )
    }
}

/// The coins the client shows for `crafts` crafts of a recipe of the fee `fee`: half of it,
/// rounded down, and at least [`LEAST_FEE`] when the recipe has one (Observed: every retail 2997
/// of the capture index with a recipe fee, 211 crafts, less the player's standing discount, whose
/// size is Unknown).
fn station_fee(fee: u32, crafts: u32) -> u32 {
    let full = fee.saturating_mul(crafts);
    if full == 0 {
        return 0;
    }
    (full / STATION_FEE_SHARE).max(LEAST_FEE)
}

/// Whether `source` is a craft.
const fn is_craft(source: &GuideSource) -> bool {
    matches!(source, GuideSource::Craft { .. })
}

/// The use of an object of `gatherable`.
fn gather_use(gatherable: &GuideGatherable) -> ObjectUse<'_> {
    ObjectUse {
        recipe: if gatherable.tool {
            GATHER_TOOL_RECIPE
        } else {
            USE_OBJECT_RECIPE
        },
        kind: GATHER_KIND,
        name: gatherable.name.as_deref().unwrap_or_default(),
        gatherable: Some(&gatherable.id),
        hold_ms: gatherable.gather_ms,
    }
}

/// The use of the crafting station of the name `name`.
const fn station_use(name: &str) -> ObjectUse<'_> {
    ObjectUse {
        recipe: CRAFT_RECIPE,
        kind: CRAFTING_STATION_KIND,
        name,
        gatherable: None,
        hold_ms: 0,
    }
}

/// The nearest station of `guide` of a kind that `wanted` takes, with the name of that kind.
fn nearest_station(
    guide: &QuestGuide,
    here: [f32; 2],
    wanted: impl Fn(&str) -> bool,
) -> Option<(&GuideStation, &str)> {
    guide
        .stations
        .iter()
        .filter_map(|station| {
            let index = station.kinds.iter().position(|kind| wanted(kind))?;
            Some((station, station.names.get(index)?.as_str()))
        })
        .min_by(|(a, _), (b, _)| {
            distance(here, flat(a.object.place)).total_cmp(&distance(here, flat(b.object.place)))
        })
}

/// The id an interaction names the object at `place` by, with the GDE id `id`: that of its card
/// in view, or else the GDE id's little-endian bytes and 8 zero bytes; `None` with neither.
pub fn object_raw_id(world: &World, id: Option<u64>, place: [f32; 3]) -> Option<[u8; RAW_ID_LEN]> {
    let own = id.map(|id| {
        let mut raw = [0; RAW_ID_LEN];
        raw[..GDE_ID_LEN].copy_from_slice(&id.to_le_bytes());
        raw
    });
    let of_card = own.and_then(|raw| world.card_with_prefix(&raw[..GDE_ID_LEN]));
    of_card
        .or_else(|| {
            own.is_none()
                .then(|| world.object_at(place, OBJECT_MATCH_M))
                .flatten()
        })
        .or(own)
}

#[cfg(test)]
mod tests {
    use nw_formats::quest_guide::{GuideIngredient, GuideItem, GuideMode};
    use nw_messages::ItemRecord;

    use super::*;

    const ORE: &str = "OreT1";
    const ORE_INDEX: u32 = 11;
    const INGOT: &str = "IngotT1";
    const INGOT_INDEX: u32 = 12;
    const VEIN_PLACE: [f32; 3] = [100.0, 0.0, 5.0];
    const VEIN_ID: u64 = 0x0102_0304_0506_0708;
    const SMELTER_PLACE: [f32; 3] = [0.0, 50.0, 5.0];
    const DOOR_PLACE: [f32; 3] = [-30.0, 0.0, 0.0];
    const TRIAL: &str = "QuestTrial";
    const FEE: u32 = 5;

    fn guide() -> Arc<QuestGuide> {
        let source = |id: &str, index, source| GuideItem {
            id: id.to_owned(),
            index: Some(index),
            sources: vec![source],
        };
        Arc::new(QuestGuide {
            gatherables: vec![GuideGatherable {
                id: "Vein".to_owned(),
                gather_ms: 3_000,
                objects: vec![GuideObject {
                    place: VEIN_PLACE,
                    id: Some(VEIN_ID),
                    tags: Vec::new(),
                }],
                ..GuideGatherable::default()
            }],
            items: vec![
                source(
                    INGOT,
                    INGOT_INDEX,
                    GuideSource::Craft {
                        recipe: "Smelt".to_owned(),
                    },
                ),
                source(
                    ORE,
                    ORE_INDEX,
                    GuideSource::Gather {
                        gatherable: "Vein".to_owned(),
                        tag: None,
                    },
                ),
            ],
            recipes: vec![GuideRecipe {
                id: "Smelt".to_owned(),
                item: INGOT.to_owned(),
                quantity: 1,
                fee: FEE,
                stations: vec!["smelting1".to_owned()],
                ingredients: vec![GuideIngredient {
                    items: vec![ORE.to_owned()],
                    quantity: 4,
                }],
                ..GuideRecipe::default()
            }],
            stations: vec![GuideStation {
                kinds: vec!["smelting1".to_owned()],
                names: vec!["@Smelter".to_owned()],
                object: GuideObject {
                    place: SMELTER_PLACE,
                    id: Some(1),
                    tags: Vec::new(),
                },
            }],
            modes: vec![GuideMode {
                id: TRIAL.to_owned(),
                capacity: SOLO_CAPACITY,
                door: Some(GuideObject {
                    place: DOOR_PLACE,
                    id: Some(2),
                    tags: Vec::new(),
                }),
                ..GuideMode::default()
            }],
            ..QuestGuide::default()
        })
    }

    fn world(ore: u32) -> World {
        World::with_items(
            [],
            vec![ItemRecord {
                quantity: ore,
                item_index: ORE_INDEX,
                ..ItemRecord::EMPTY_SLOT
            }],
        )
    }

    fn scene(world: &World, place: [f32; 3], now_ms: u64) -> Scene<'_> {
        Scene {
            world,
            here: flat(place),
            now_ms,
            near: &[],
        }
    }

    fn obtain(errands: &mut Errands, scene: &Scene<'_>) -> Result<Option<QuestNext>, String> {
        errands.obtain(scene, INGOT, 2, &[], 0)
    }

    #[test]
    fn a_craft_gathers_its_ingredient_first_and_then_goes_to_the_station() {
        let mut errands = Errands::new(guide(), 1);
        let empty = world(0);
        assert_eq!(
            obtain(&mut errands, &scene(&empty, SMELTER_PLACE, 0)),
            Ok(Some(QuestNext::Walk {
                to: flat(VEIN_PLACE),
                arrive_m: USE_REACH_M
            }))
        );
        let Ok(Some(QuestNext::Play {
            recipe,
            choices,
            hold_ms,
            ..
        })) = obtain(&mut errands, &scene(&empty, VEIN_PLACE, 1))
        else {
            panic!("the bot gathers");
        };
        assert_eq!((recipe, hold_ms), (USE_OBJECT_RECIPE, Some(3_000)));
        let named = choices
            .interaction
            .as_ref()
            .and_then(Bit8::interaction)
            .expect("the gather names the vein");
        assert_eq!(named.target[..GDE_ID_LEN], VEIN_ID.to_le_bytes());
        assert_eq!(named.gatherable, Some(lowercase_crc32("Vein")));
        assert_eq!(
            obtain(&mut errands, &scene(&empty, VEIN_PLACE, 2)),
            Ok(Some(QuestNext::Stand)),
            "the one vein was used a moment ago"
        );
        let full = world(8);
        let Ok(Some(QuestNext::Play {
            recipe, choices, ..
        })) = obtain(&mut errands, &scene(&full, SMELTER_PLACE, 3))
        else {
            panic!("the bot crafts");
        };
        assert_eq!(recipe, CRAFT_RECIPE);
        assert_eq!(
            choices.fill(SET_CRAFTING_DETAILS_TYPE_INDEX),
            Some(&Fill::Craft {
                recipe: lowercase_crc32("Smelt"),
                quantity: 2,
                fee: FEE,
                gear_score: 0,
                ingredients: vec![CraftIngredient {
                    kind: INGREDIENT_ITEM,
                    quantity: 4,
                    item: lowercase_crc32(ORE),
                }],
            })
        );
    }

    #[test]
    fn a_source_that_gives_nothing_is_left() {
        let mut errands = Errands::new(guide(), 1);
        let empty = world(0);
        let ask = |errands: &mut Errands, now_ms| {
            errands.obtain(&scene(&empty, SMELTER_PLACE, now_ms), ORE, 1, &[], 0)
        };
        assert!(ask(&mut errands, 0).is_ok());
        assert!(ask(&mut errands, SOURCE_WAIT_MS - 1).is_ok());
        assert!(ask(&mut errands, SOURCE_WAIT_MS).is_err());
        assert!(
            ask(&mut errands, SOURCE_WAIT_MS + SOURCE_AGAIN_MS).is_ok(),
            "and tried again later"
        );
    }

    #[test]
    fn a_solo_trial_is_entered_through_its_door() {
        let mut errands = Errands::new(guide(), 1);
        let world = World::default();
        assert_eq!(
            errands.enter(&scene(&world, VEIN_PLACE, 0), TRIAL),
            Ok(QuestNext::Walk {
                to: flat(DOOR_PLACE),
                arrive_m: USE_REACH_M
            })
        );
        let Ok(QuestNext::Play { recipe, .. }) =
            errands.enter(&scene(&world, DOOR_PLACE, 1), TRIAL)
        else {
            panic!("the bot uses the door");
        };
        assert_eq!(recipe, USE_DOOR_RECIPE);
        assert_eq!(
            errands.enter(&scene(&world, DOOR_PLACE, 2), TRIAL),
            Ok(QuestNext::Enter {
                mode: TRIAL.to_owned(),
                at_door: true,
                grouped: false,
            })
        );
    }

    #[test]
    fn the_fee_is_the_one_the_client_shows() {
        assert_eq!(station_fee(0, 3), 0);
        assert_eq!(station_fee(1, 1), 1);
        assert_eq!(station_fee(5, 1), 2);
        assert_eq!(station_fee(5, 10), 25);
    }
    #[test]
    fn the_satchel_is_taken_at_its_place_though_its_card_names_none() {
        let mut errands = Errands::new(guide(), 1);
        let empty = World::default();
        let far = [SATCHEL_PLACE[0] + 50.0, SATCHEL_PLACE[1], 0.0];
        assert!(matches!(
            errands.take_satchel(&scene(&empty, far, 0)),
            Ok(QuestNext::Walk { to, .. }) if to == flat(SATCHEL_PLACE)
        ));
        assert!(
            errands
                .take_satchel(&scene(&empty, SATCHEL_PLACE, 0))
                .is_err()
        );
        let mut id = [9; RAW_ID_LEN];
        id[..GDE_ID_LEN].copy_from_slice(&SATCHEL_ID.to_le_bytes());
        let no_place = [f32::NAN; 3];
        let world = World::with_target(id, no_place, false);
        let next = errands.take_satchel(&scene(&world, SATCHEL_PLACE, 0));
        let Ok(QuestNext::Play {
            recipe, choices, ..
        }) = next
        else {
            panic!("no take: {next:?}");
        };
        assert_eq!(recipe, TAKE_ALL_RECIPE);
        assert!(choices.fills.iter().any(|(message, fill)| {
            *message == TAKE_ALL_ITEMS_TYPE_INDEX
                && matches!(fill, Fill::Object(object) if object.id == id)
        }));
    }
}
