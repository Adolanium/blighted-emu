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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{
    GuideGatherable, GuideNpc, GuideObject, GuideRecipe, GuideService, GuideSource, GuideStation,
    QuestGuide, ServiceKind, station_type,
};
use nw_messages::client_input::{
    ADD_TO_JOURNAL_KIND, Bit8, CRAFTING_STATION_KIND, GATHER_KIND, InteractionRequest, LOOT_KIND,
    OPEN_DUNGEON_MENU_KIND, TALK_KIND, TOWN_BOARD_KIND, TRIGGER_KIND,
};
use nw_messages::contracts::SEARCH_CONTRACTS_TYPE_INDEX;
use nw_messages::facet::{
    ACCEPT_OBJECTIVE_TYPE_INDEX, CANCEL_CRAFTING_TYPE_INDEX, CANCEL_INTERACTION_TYPE_INDEX,
    COMPLETE_OBJECTIVE_TYPE_INDEX, CraftIngredient, INGREDIENT_ITEM,
    LOOKING_THROUGH_LOADOUT_TYPE_INDEX, SET_CRAFTING_DETAILS_TYPE_INDEX, TAKE_ALL_ITEMS_TYPE_INDEX,
    UI_SCREEN_OPENED_TYPE_INDEX, UNEQUIP_ITEM_TYPE_INDEX, UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX,
};
use nw_messages::item_calls::REQUEST_SEARCH_STORAGE_TYPE_INDEX;
use nw_messages::paperdoll::SLOT_BITS_BYTES;
use nw_messages::quest_calls::ADD_OBJECTIVE_FROM_RECIPE_TYPE_INDEX;
use nw_messages::shop::PURCHASE_ITEM_TYPE_INDEX;
use nw_messages::{RAW_ID_LEN, facet_of_raw_id};

use crate::brain::distance;
use crate::camp;
use crate::dungeon::WayIn;
use crate::growth::Progress;
use crate::pairs::ALONE;
use crate::quest::{
    CINEMATIC_MESSAGES, FIRST_DEPTH, KILL_AREA_M, KILL_WAIT_MS, QuestNext, TALK_RECIPE, flat,
};
use crate::rng::Rng;
use crate::sends::{Choices, Fill, ObjectRef};
use crate::ways::Goal;
use crate::world::World;

/// The recipe of a use of an object by hand.
pub const USE_OBJECT_RECIPE: &str = "use_object";
/// The recipe of a gather with a tool in hand.
pub const GATHER_TOOL_RECIPE: &str = "gather_tool";
/// The recipe of a craft at a station.
pub const CRAFT_RECIPE: &str = "craft";
/// The quest from a recipe at an open station.
const RECIPE_QUEST_RECIPE: &str = "quest_from_recipe";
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
/// The recipe that puts a lore note into the journal (Observed: 10 of 10 quest notes of
/// `99c_msq_01_periville`, `99d_msq_03_thorpebackstory` and `1126_0103_amateuradventurer`).
const LORE_RECIPE: &str = "add_to_journal";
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
/// The recipe and the interaction kind of an object that plays a film.
const FILM_RECIPE: &str = "watch_object_cinematic";
const FILM_KIND: u8 = 81;
/// The film of each such object, by `GatherableID`: the `PlayCinematicVideo` of its slice and the
/// `CinematicVideoId` beside it. Observed: the 6606 of 22 of 22 retail uses, of 12 objects, names
/// this film; no use was a gather. `MSQ_HeadStatue` has two films and is not here.
const OBJECT_FILMS: [(&str, &str); 18] = [
    ("0726_BookOfIsabella", "TempestReckoning"),
    ("09A_M15_Cine_ArtemisDefeat", "FL_ShadowAwakens"),
    ("09A_M2_Cine_OakesMemory", "FL_NewEden"),
    ("09A_M8_Drum", "FL_BeastLords"),
    ("10A_M2_Chair", "MSQ_LaEsperanza"),
    ("1624_1001_ArtemisCrystal", "BS_TheHuntress"),
    ("1625_0202_ImhotepScroll", "BS_LegacyofAncients"),
    ("1666_0101_CharmionScroll", "BS_LegacyofRome"),
    ("99B_MSQ_02_GalahadJournal", "BW_GalahadsRegret"),
    ("99B_MSQ_08_AzothTree", "BW_AzothTree"),
    ("99B_MSQ_11_BrightwatchHistory", "BW_CorpseCrone"),
    ("99C_MorgainesTruth_CinematicStart", "WF_MorgainesTruth"),
    ("99D_MSQ_Thorpe_CinematicStart", "GC_DarkCommand"),
    ("99E_MSQ_01_Cine_AncientMural", "EG_BonesEarth"),
    ("99E_MSQ_10_Cine_BrokenPole", "EG_CaerDun"),
    ("99F_MSQ_02_Meditate", "ER_WiseMan"),
    ("99F_MSQ_07_EmpressPoetry", "ER_MothersHope"),
    ("99G_MSQ_SM_FreePrisoner_Journal", "SM_FallenAngel"),
];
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
/// How near a player uses a big object that its own body keeps them off, m (Observed: the
/// `InteractionRadius` of the navigator's altar in `VariationData`).
const BIG_OBJECT_M: f32 = 3.25;
/// How long a bot that near on the floor of an object tries to come nearer, ms (our choice: a run
/// of that length takes 0.6 s).
const BIG_OBJECT_MS: u64 = 2_000;
/// How long the bot looks for the way to an object on the floor over or under it before it uses it
/// from there, ms (our choice, less than the wait of the stop rule, [`crate::hang`]).
const OTHER_FLOOR_MS: u64 = 5_000;
/// How long an object the bot used stays out of its choice, ms.
pub const OBJECT_AGAIN_MS: u64 = 15_000;
/// How much farther an object counts for each try the bot made at it within [`TRIED_FOR_MS`], m:
/// the bot goes on to a fresh one, and a lone object is no worse off (live 2026-12-26 01:59:59
/// UTC: a bot went 24 times to two crates it had opened, and more stood behind them).
const TRY_COSTS_M: f32 = 100.0;
/// How long the bot keeps such a try in mind, ms.
const TRIED_FOR_MS: u64 = 300_000;
/// How long the bot strikes at an object that does not break before it leaves it alone, ms, and
/// how near it stands then, m (live 2026-12-26 01:58:16 UTC: a bot struck 5 minutes at an anchor
/// that was gone).
const STRIKE_FOR_MS: u64 = 30_000;
const STRIKE_NEAR_M: f32 = 5.0;
/// How long a spent object stays out after the bot saw it so, ms: the bot goes on to others that
/// are farther than its view (retail's flint grows back in 60 to 90 s, a wall cannon in 31 s).
const SPENT_AGAIN_MS: u64 = 30_000;
/// How long a source may give nothing before the bot tries the next one, ms.
pub const SOURCE_WAIT_MS: u64 = 300_000;
/// How long a source that gave nothing stays out, ms.
pub const SOURCE_AGAIN_MS: u64 = 900_000;
/// How long a held item may take to count for its task before the bot gets it again, ms.
pub const HELD_COUNT_MS: u64 = 5_000;
/// An object this near one of the task's places is preferred to one elsewhere, m.
pub const TASK_AREA_M: f32 = 120.0;
/// The share of a recipe's fee a station takes: one of this many parts ([`station_fee`]).
const STATION_FEE_SHARE: u32 = 2;
/// The least a craft of a recipe with a fee costs, coins.
const LEAST_FEE: u32 = 1;
/// The station that upgrades artifacts. It takes the whole fee
/// (`upgrade_artifact_at_gypsum_kiln` 1782068203079 ms: 100000 of 100000).
const ARTIFACT_STATION: &str = "gypsumstation1";
/// The count a craft call gives each ingredient, however many the recipe takes (Observed: 705 of
/// 705 ingredients of the retail 2997).
const INGREDIENT_COUNT: u32 = 1;
/// The recipe that takes a worn item off.
pub const UNEQUIP_RECIPE: &str = "unequip_item";
/// "Any bag slot" of an unequip (retail: `0xffffffff` in each unequip to the bag).
const ANY_BAG_SLOT: u32 = u32::MAX;
/// How deep a craft may ask for crafted ingredients.
const MAX_CRAFT_DEPTH: usize = 6;
/// How long a tool may stay in the bag before it counts as one the bot cannot use, ms (Inferred:
/// the wardrobe looks every [`crate::wardrobe::LOOK_EVERY_MS`]).
const TOOL_WEAR_MS: u64 = 30_000;
/// How long the result of a refining may take, ms: the craft plays, and its item and its points
/// come 1.1 s after its call (Observed: 30 of 30 retail refinings).
const REFINE_RESULT_MS: u64 = 20_000;
/// Another place must be this much nearer than the one the bot goes to before the bot turns to it,
/// m (our choice; live 2026-12-26 02:40:03 to 02:40:50 UTC: a bot turned to and fro between two
/// stations, each 104 m off).
const KEEPS_M: f32 = 30.0;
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
    /// When the first place was tried with no progress, ms.
    missed_ms: Option<u64>,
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
            self.missed_ms.get_or_insert(now_ms);
        }
        Some(place)
    }

    /// How long ago the first place was tried with no progress, ms; `None` when none was yet.
    pub fn missed_for(&self, now_ms: u64) -> Option<u64> {
        self.missed_ms
            .map(|missed_ms| now_ms.saturating_sub(missed_ms))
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

/// How much nearer a bot must come to the place it walks to for its walk to count as progress, m.
pub const APPROACH_M: f32 = 25.0;

/// The walk of a bot to one place, for a wait that does not run while the bot still comes nearer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Approach {
    /// The place, east and north, m.
    to: [f32; 2],
    /// The least distance to it that counted, m.
    best_m: f32,
}

impl Approach {
    /// Whether the bot at `here`, whose next step is `next`, came [`APPROACH_M`] nearer to the
    /// place of the walk `kept` since the last time this was so; `kept` follows the walk.
    pub fn nears(kept: &mut Option<Self>, next: &QuestNext, here: [f32; 2]) -> bool {
        let QuestNext::Walk { to, .. } = next else {
            return false;
        };
        let away_m = distance(here, to.place);
        let same = kept.filter(|walk| walk.to == to.place);
        if same.is_some_and(|walk| away_m > walk.best_m - APPROACH_M) {
            return false;
        }
        *kept = Some(Self {
            to: to.place,
            best_m: away_m,
        });
        same.is_some()
    }
}

/// What the bot tries for one item or step.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Attempt {
    /// The index of the source it tries.
    source: usize,
    /// How many of the item it had when the source gave some last.
    have: u32,
    /// Since when, ms; the bot's approach to its place starts it over.
    since_ms: u64,
    /// That approach.
    approach: Option<Approach>,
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

/// A craft of the bot at a refining station, whose result it waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Refining {
    recipe: String,
    /// The item index of what it makes, and how many the bag had.
    item: u32,
    have: u32,
    /// Its trade skill and the own progress in it before; `None` for a craft that gives none.
    skill: Option<(String, Progress)>,
    /// Whether it is the craft of the station, not the one of an ingredient of it.
    of_station: bool,
    /// Since when, ms.
    since_ms: u64,
}

/// The errands of one bot.
#[derive(Debug, Clone)]
pub struct Errands {
    guide: Arc<QuestGuide>,
    rng: Rng,
    /// The objects the bot used, by the bits of their east and north, and until when each stays
    /// out, ms.
    used: BTreeMap<[u32; 2], u64>,
    /// How many times the bot tried the object at a place, and when it did last, ms.
    tries: BTreeMap<[u32; 2], (u16, u64)>,
    /// What the bot tries for each item, by lowercase id, and for each step, by [`STEP_KEY`] and
    /// its lowercase id.
    attempts: BTreeMap<String, Attempt>,
    /// The step whose item is in the bag and does not count yet, and since when, ms.
    held: Option<(String, u64)>,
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
    /// Since when a tool of each lowercase trade skill waits in the bag, ms.
    tool_waits: BTreeMap<String, u64>,
    /// The craft at a refining station in hand, and the station types that gave their result.
    refining: Option<Refining>,
    /// The quest from a recipe the bot asked for (its objective), and when, ms.
    recipe_quest: Option<(u32, u64)>,
    refined: BTreeSet<String>,
    /// When the bot last did a part of the work at its camp ([`camp::build`]), ms.
    camp_ms: Option<u64>,
    /// The object the bot is near and has not reached, and since when it is that near, ms.
    beside: Option<([f32; 3], u64)>,
    /// The place of the object the bot goes to or is at, east and north, m.
    bound: Option<[f32; 2]>,
    /// The place of the object the bot strikes, east and north, m.
    struck: Option<[f32; 2]>,
    /// The object the bot stands at and strikes, and since when, ms.
    striking: Option<([f32; 2], u64)>,
    /// The nodes and recipes the bot turned down, each with why.
    turned_down: BTreeMap<String, String>,
}

impl Errands {
    /// The errands in the level of `guide`; interaction ids from the seed `seed`.
    #[must_use]
    pub const fn new(guide: Arc<QuestGuide>, seed: u64) -> Self {
        Self {
            guide,
            rng: Rng::new(seed),
            used: BTreeMap::new(),
            tries: BTreeMap::new(),
            attempts: BTreeMap::new(),
            held: None,
            dry: BTreeMap::new(),
            door: None,
            talked: None,
            board: None,
            rounds: BTreeMap::new(),
            tool_waits: BTreeMap::new(),
            refining: None,
            recipe_quest: None,
            refined: BTreeSet::new(),
            camp_ms: None,
            beside: None,
            bound: None,
            struck: None,
            striking: None,
            turned_down: BTreeMap::new(),
        }
    }

    /// One report line for each node and recipe the bot turned down for its trade skill or tool.
    pub fn lines(&self) -> impl Iterator<Item = String> + '_ {
        self.turned_down
            .iter()
            .map(|(what, why)| format!("turned down {what}: {why}"))
    }

    /// Checks that the own rank in `skill` is `needed` or more for the node or recipe `what`.
    ///
    /// # Errors
    ///
    /// Returns the rank that is missing.
    fn check_rank(
        &mut self,
        scene: &Scene<'_>,
        what: &str,
        skill: Option<&str>,
        needed: u32,
    ) -> Result<(), String> {
        let Some(skill) = skill else { return Ok(()) };
        let (rank, _) = scene.world.growth().skill(skill);
        if u32::from(rank) >= needed {
            return Ok(());
        }
        Err(self.turn_down(
            what,
            format!("it needs {skill} {needed}, and the bot has {rank}"),
        ))
    }

    /// Notes why the bot does not take `what`, and returns it.
    fn turn_down(&mut self, what: &str, why: String) -> String {
        self.turned_down.insert(what.to_owned(), why.clone());
        format!("{what}: {why}")
    }

    /// The errands go on in the level of `guide`: what the bot tried in the last one is over.
    pub fn enter_level(&mut self, guide: Arc<QuestGuide>) {
        self.guide = guide;
        self.used.clear();
        self.tries.clear();
        self.attempts.clear();
        self.held = None;
        self.dry.clear();
        self.door = None;
        self.talked = None;
        self.board = None;
        self.rounds.clear();
        self.tool_waits.clear();
        self.refining = None;
        self.recipe_quest = None;
        self.camp_ms = None;
        self.beside = None;
        self.struck = None;
        self.striking = None;
    }

    /// The guide of the level the bot is in.
    pub const fn guide(&self) -> &Arc<QuestGuide> {
        &self.guide
    }

    /// The next interaction id.
    pub fn interaction_id(&mut self) -> u64 {
        self.rng.next()
    }

    /// Whether the bot at `here` is within `reach_m` of `place`, on its floor. When it comes no
    /// nearer, it is there after [`BIG_OBJECT_MS`] within [`BIG_OBJECT_M`], and on another floor
    /// after [`OTHER_FLOOR_MS`]: then no way led on.
    pub fn reached(
        &mut self,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
        place: [f32; 3],
        reach_m: f32,
    ) -> bool {
        self.bound = Some(flat(place));
        let away_m = distance(here, flat(place));
        let on_floor = world
            .own_place()
            .is_none_or(|own| Goal::from(place).is_on_floor(own.z()));
        let (near_m, wait_ms) = if on_floor {
            (reach_m.max(BIG_OBJECT_M), BIG_OBJECT_MS)
        } else {
            (reach_m, OTHER_FLOOR_MS)
        };
        if away_m > near_m || on_floor && away_m <= reach_m {
            self.beside = None;
            return away_m <= near_m;
        }
        let known = self.beside.filter(|(known, _)| *known == place);
        let (_, since_ms) = *self.beside.insert(known.unwrap_or((place, now_ms)));
        now_ms.saturating_sub(since_ms) >= wait_ms
    }

    /// How far `place` is from `here` for a choice among places, m: the one the bot goes to already
    /// counts as nearer ([`KEEPS_M`]).
    fn way_m(&self, here: [f32; 2], place: [f32; 3]) -> f32 {
        let place = flat(place);
        let kept_m = if self.bound == Some(place) {
            KEEPS_M
        } else {
            0.0
        };
        distance(here, place) - kept_m
    }

    /// The nearest station of `guide` of a kind that `wanted` takes, with the name of that kind
    /// and the kind.
    fn nearest_station<'g>(
        &self,
        guide: &'g QuestGuide,
        here: [f32; 2],
        wanted: impl Fn(&str) -> bool,
    ) -> Option<(&'g GuideStation, &'g str, &'g str)> {
        guide
            .stations
            .iter()
            .filter_map(|station| {
                let index = station.kinds.iter().position(|kind| wanted(kind))?;
                let name = station.names.get(index)?.as_str();
                Some((station, name, station.kinds[index].as_str()))
            })
            .min_by(|(a, ..), (b, ..)| {
                self.way_m(here, a.object.place)
                    .total_cmp(&self.way_m(here, b.object.place))
            })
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
        if !self.reached(
            scene.world,
            scene.here,
            scene.now_ms,
            object.place,
            USE_REACH_M,
        ) {
            return Ok(QuestNext::Walk {
                to: object.place.into(),
                arrive_m: USE_REACH_M,
            });
        }
        let place = flat(object.place);
        self.leave_alone(place, scene.now_ms);
        let target = object_raw_id(scene.world, object.id, object.place)
            .ok_or_else(|| format!("no object is in view at {place:?} and the data has no id"))?;
        Ok(QuestNext::Play {
            recipe: how.recipe,
            choices: self.choices(target, how, more),
            face: place,
            hold_ms: Some(how.hold_ms).filter(|hold_ms| *hold_ms > 0),
        })
    }

    /// Keeps the object at `place`, which the bot tried now, out of the choice for
    /// [`OBJECT_AGAIN_MS`].
    pub fn leave_alone(&mut self, place: [f32; 2], now_ms: u64) {
        self.leave_out(place, now_ms + OBJECT_AGAIN_MS);
        let times = self.tries_at(place, now_ms).saturating_add(1);
        self.tries.insert(place.map(f32::to_bits), (times, now_ms));
    }

    /// How many times the bot tried the object at `place` in the last [`TRIED_FOR_MS`].
    fn tries_at(&self, place: [f32; 2], now_ms: u64) -> u16 {
        self.tries
            .get(&place.map(f32::to_bits))
            .filter(|(_, last_ms)| now_ms.saturating_sub(*last_ms) <= TRIED_FOR_MS)
            .map_or(0, |(times, _)| *times)
    }

    /// Keeps the object at `place` out of the choice until `until_ms`.
    fn leave_out(&mut self, place: [f32; 2], until_ms: u64) {
        self.used.insert(place.map(f32::to_bits), until_ms);
    }

    /// The task counted: the object the bot strikes broke, and the bot goes on to the next one.
    pub fn counted(&mut self, now_ms: u64) {
        if let Some(place) = self.struck.take() {
            self.leave_alone(place, now_ms);
        }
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
            && !scene.world.is_spent(object, OBJECT_MATCH_M)
    }

    /// The nearest of `objects` the bot can use now: one near the task's places before one
    /// elsewhere, none that it used a moment ago or that is spent, and a fresh one before one that
    /// it tried ([`TRY_COSTS_M`]).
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
                let place = flat(object.place);
                let tried_m = f32::from(self.tries_at(place, scene.now_ms)) * TRY_COSTS_M;
                let away = self.way_m(scene.here, object.place) + tried_m;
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
        self.gather_object(scene, gatherable, place)
    }

    /// The gather of the object of `gatherable` at `place`.
    ///
    /// # Errors
    ///
    /// Returns why the bot cannot gather it.
    pub fn gather_object(
        &mut self,
        scene: &Scene<'_>,
        gatherable: &GuideGatherable,
        place: [f32; 3],
    ) -> Result<QuestNext, String> {
        let object = GuideObject {
            place,
            ..GuideObject::default()
        };
        self.gather_of(scene, gatherable, std::iter::once(&object), 0)
    }

    /// The object the bot strikes for [`STRIKE_FOR_MS`] now, and it still did not break.
    fn strikes_in_vain(&mut self, scene: &Scene<'_>) -> Option<[f32; 2]> {
        let at = self
            .struck
            .filter(|at| distance(scene.here, *at) <= STRIKE_NEAR_M);
        let known = self.striking.filter(|(known, _)| Some(*known) == at);
        self.striking = at.map(|at| known.unwrap_or((at, scene.now_ms)));
        let (at, since_ms) = self.striking?;
        if scene.now_ms.saturating_sub(since_ms) < STRIKE_FOR_MS {
            return None;
        }
        self.struck = None;
        self.striking = None;
        Some(at)
    }

    /// The gather of one of `objects`, which are of `gatherable`.
    fn gather_of<'o>(
        &mut self,
        scene: &Scene<'_>,
        gatherable: &GuideGatherable,
        objects: impl Iterator<Item = &'o GuideObject>,
        depth: usize,
    ) -> Result<QuestNext, String> {
        self.check_rank(
            scene,
            &gatherable.id,
            gatherable.tradeskill.as_deref(),
            gatherable.required_rank,
        )?;
        if let Some((item, count)) = &gatherable.needs
            && let Some(next) = self.obtain(scene, item, *count, &[], depth + 1)?
        {
            return Ok(next);
        }
        if let Some(tradeskill) = gatherable.tool.as_deref()
            && let Some(next) = self.tool_for(scene, gatherable, tradeskill, depth)?
        {
            return Ok(next);
        }
        let objects: Vec<&GuideObject> = objects.collect();
        if objects.is_empty() {
            return Err(format!("{} has no object in the level", gatherable.id));
        }
        for object in &objects {
            let place = flat(object.place);
            if distance(scene.here, place) <= TASK_AREA_M
                && scene.world.is_spent(object, OBJECT_MATCH_M)
            {
                self.leave_out(place, scene.now_ms + SPENT_AGAIN_MS);
            }
        }
        if let Some(at) = self.strikes_in_vain(scene) {
            self.leave_alone(at, scene.now_ms);
        }
        let Some(object) = self.pick(scene, objects) else {
            return Ok(QuestNext::Stand);
        };
        if gatherable.strike {
            let at = flat(object.place);
            self.struck = Some(at);
            return Ok(QuestNext::Strike { at });
        }
        let (how, films) =
            object_film(&gatherable.id).unwrap_or_else(|| (gather_use(gatherable), Vec::new()));
        self.use_object(scene, object, how, films)
    }

    /// Gets the tool of `tradeskill` that `gatherable` needs, while the bot wears none. The node is
    /// turned down when nothing gives the tool (the azoth staff before the story gives it).
    fn tool_for(
        &mut self,
        scene: &Scene<'_>,
        gatherable: &GuideGatherable,
        tradeskill: &str,
        depth: usize,
    ) -> Result<Option<QuestNext>, String> {
        let guide = Arc::clone(&self.guide);
        let Some(tool) = guide.tool(tradeskill) else {
            let why = format!("the guide has no tool of {tradeskill}");
            return Err(self.turn_down(&gatherable.id, why));
        };
        let waits = tradeskill.to_lowercase();
        if tool.indexes.iter().any(|index| scene.world.wears(*index)) {
            self.tool_waits.remove(&waits);
            return Ok(None);
        }
        if tool.indexes.iter().any(|index| scene.world.owns(*index)) {
            let since = *self.tool_waits.entry(waits).or_insert(scene.now_ms);
            if scene.now_ms.saturating_sub(since) < TOOL_WEAR_MS {
                // the wardrobe puts it on
                return Ok(Some(QuestNext::Stand));
            }
        }
        // a tool of a too high level stays in the bag: the first one is free of it
        self.obtain(scene, &tool.item, 1, &[], depth + 1)?
            .map(Some)
            .ok_or_else(|| {
                let why = format!("the {tradeskill} tool of the bag does not go on");
                self.turn_down(&gatherable.id, why)
            })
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
    fn kill(&mut self, scene: &Scene<'_>, enemy: &str) -> Result<QuestNext, String> {
        let guide = Arc::clone(&self.guide);
        self.rounds
            .entry(enemy.to_lowercase())
            .or_default()
            .next(
                guide.spawns_of(enemy),
                KILL_ROUNDS,
                scene.here,
                scene.now_ms,
            )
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
                    way_in: WayIn::Afar,
                    group_size: ALONE,
                })
            } else {
                Err(format!("game mode {id} has no door in the level"))
            };
        };
        if self.door.take_if(|used| used == &mode.id).is_some() {
            return Ok(QuestNext::Enter {
                mode: mode.id.clone(),
                way_in: WayIn::Door,
                group_size: ALONE,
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
                self.way_m(scene.here, a.object.place)
                    .total_cmp(&self.way_m(scene.here, b.object.place))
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
                self.way_m(scene.here, a.object.place)
                    .total_cmp(&self.way_m(scene.here, b.object.place))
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
                to: place.into(),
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
        let (found, name, _) = self
            .nearest_station(&guide, scene.here, |kind| station_type(kind) == station)
            .ok_or_else(|| format!("the level has no {station} station"))?;
        let search = self.station_search(station);
        let mut next = self.use_object(scene, &found.object, station_use(name), vec![search])?;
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
            to: (*to).into(),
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
                self.way_m(scene.here, a.place)
                    .total_cmp(&self.way_m(scene.here, b.place))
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
            GuideSource::Kill { enemy } => self.kill(scene, enemy),
            GuideSource::Skin { enemy, gatherable } => {
                let guide = Arc::clone(&self.guide);
                let remains = guide
                    .gatherable(gatherable)
                    .ok_or_else(|| format!("gatherable {gatherable} is not in the guide"))?;
                self.check_rank(
                    scene,
                    &remains.id,
                    remains.tradeskill.as_deref(),
                    remains.required_rank,
                )?;
                if let Some(tradeskill) = remains.tool.as_deref()
                    && let Some(next) = self.tool_for(scene, remains, tradeskill, depth)?
                {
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
                    None => self.kill(scene, enemy),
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
            GuideSource::Lore { name, object } => {
                if !self.may_use(scene, object) {
                    return Ok(QuestNext::Stand);
                }
                self.use_object(
                    scene,
                    object,
                    ObjectUse {
                        recipe: LORE_RECIPE,
                        kind: ADD_TO_JOURNAL_KIND,
                        name,
                        gatherable: None,
                        hold_ms: 0,
                    },
                    Vec::new(),
                )
            }
            GuideSource::Camp => {
                let guide = Arc::clone(&self.guide);
                let mut acted_ms = self.camp_ms;
                let next = camp::build(&guide, self, scene, &mut acted_ms);
                self.camp_ms = acted_ms;
                next
            }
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
        let guide = Arc::clone(&self.guide);
        let sources = near_first(&guide, scene.near, sources);
        self.first_working(
            scene,
            &step_key(step),
            progress,
            sources.into_iter(),
            count,
            FIRST_DEPTH,
        )
    }

    /// The next step of the step `step` that wants `count` of item `item`, of which `progress`
    /// counted. A gather task counts what the player gets, not what the bag held before it
    /// (`TaskGatherItems`): the bot gets those again.
    pub fn collect(
        &mut self,
        scene: &Scene<'_>,
        (step, progress): (&str, u32),
        (item, count): (&str, u32),
        own: &[GuideSource],
    ) -> Result<QuestNext, String> {
        if let Some(next) = self.obtain(scene, item, count, own, FIRST_DEPTH)? {
            self.held = None;
            return Ok(next);
        }
        let since_ms = match &self.held {
            Some((held, since_ms)) if held == step => *since_ms,
            _ => {
                self.held = Some((step.to_owned(), scene.now_ms));
                scene.now_ms
            }
        };
        if scene.now_ms.saturating_sub(since_ms) < HELD_COUNT_MS {
            return Ok(QuestNext::Stand);
        }
        let guide = Arc::clone(&self.guide);
        self.first_working(
            scene,
            &step_key(step),
            progress,
            own.iter().chain(guide.item_sources(item)),
            count.saturating_sub(progress).max(1),
            FIRST_DEPTH,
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
                approach: None,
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
                Ok(next) => {
                    if let Some(attempt) = self.attempts.get_mut(key)
                        && Approach::nears(&mut attempt.approach, &next, scene.here)
                    {
                        attempt.since_ms = scene.now_ms;
                    }
                    return Ok(next);
                }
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

    /// The next step to a quest that collects the ingredients of a recipe, asked for at an open
    /// station of the recipe; `None` once it is in the journal.
    ///
    /// # Errors
    ///
    /// Returns why no recipe works, or that the quest did not come.
    pub fn recipe_quest(&mut self, scene: &Scene<'_>) -> Result<Option<QuestNext>, String> {
        let in_journal = |objective: u32| {
            scene
                .world
                .own_objectives()
                .iter()
                .any(|record| record.objective == objective)
        };
        if let Some((objective, since_ms)) = self.recipe_quest {
            if in_journal(objective) {
                return Ok(None);
            }
            if scene.now_ms.saturating_sub(since_ms) < REFINE_RESULT_MS {
                return Ok(Some(QuestNext::Stand));
            }
            self.recipe_quest = None;
            return Err("the quest of the recipe did not come".to_owned());
        }
        let guide = Arc::clone(&self.guide);
        // the quest is the crc of the lowercase recipe id, craft_one_and_batch_craft 1781363530093
        let (recipe, station, name, ingredients) = guide
            .recipes
            .iter()
            .filter(|recipe| !in_journal(lowercase_crc32(&recipe.id)))
            .filter_map(|recipe| {
                let ingredients: Vec<u32> = recipe
                    .ingredients
                    .iter()
                    .map(|ingredient| ingredient.items.first().map(|item| lowercase_crc32(item)))
                    .collect::<Option<_>>()?;
                let (station, name, _) = self.nearest_station(&guide, scene.here, |kind| {
                    recipe
                        .stations
                        .iter()
                        .any(|own| station_type(own) == station_type(kind))
                })?;
                Some((recipe, station, name, ingredients))
            })
            .min_by_key(|(recipe, ..)| recipe.level)
            .ok_or("no recipe of the guide has a station here")?;
        let mut next = self.use_object(
            scene,
            &station.object,
            ObjectUse {
                recipe: RECIPE_QUEST_RECIPE,
                ..station_use(name)
            },
            vec![(
                ADD_OBJECTIVE_FROM_RECIPE_TYPE_INDEX,
                Fill::RecipeQuest {
                    recipe: recipe.id.clone().into_bytes(),
                    ingredients,
                },
            )],
        )?;
        if let QuestNext::Play { choices, .. } = &mut next {
            // it names the instance of the new quest, which the bot has not yet
            choices.left_out.push(UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX);
            self.recipe_quest = Some((lowercase_crc32(&recipe.id), scene.now_ms));
        }
        Ok(Some(next))
    }

    /// The next step to one craft at a refining station of the type `station` (lowercase, no
    /// tier); `None` once the bag has its item and its trade skill grew. A recipe whose
    /// ingredients are in the bag comes first, the highest level of them, else the lowest one.
    ///
    /// # Errors
    ///
    /// Returns why no recipe of the station works, or which result did not come.
    pub fn refine(
        &mut self,
        scene: &Scene<'_>,
        station: &str,
    ) -> Result<Option<QuestNext>, String> {
        if self.refined.contains(station) {
            return Ok(None);
        }
        if let Some(craft) = &self.refining {
            let made = scene.world.count_of(craft.item) > craft.have;
            let grew = craft
                .skill
                .as_ref()
                .is_none_or(|(skill, before)| scene.world.growth().skill(skill) > *before);
            if made && grew {
                let of_station = craft.of_station;
                self.refining = None;
                if of_station {
                    self.refined.insert(station.to_owned());
                    return Ok(None);
                }
            } else if scene.now_ms.saturating_sub(craft.since_ms) < REFINE_RESULT_MS {
                return Ok(Some(QuestNext::Stand));
            } else {
                let missing = match &craft.skill {
                    Some((skill, _)) if made => format!("gave no {skill} points"),
                    _ => "gave no item".to_owned(),
                };
                let why = format!("the craft of {} {missing}", craft.recipe);
                self.refining = None;
                return Err(why);
            }
        }
        let guide = Arc::clone(&self.guide);
        let holds = |recipe: &GuideRecipe| {
            recipe.ingredients.iter().all(|ingredient| {
                ingredient
                    .items
                    .iter()
                    .filter_map(|item| guide.item_index(item))
                    .any(|index| scene.world.count_of(index) >= ingredient.quantity)
            })
        };
        let (recipe, _) = guide
            .recipes
            .iter()
            .filter(|recipe| {
                recipe
                    .stations
                    .iter()
                    .any(|own| station_type(own) == station)
            })
            .filter_map(|recipe| Some((recipe, open_skill(recipe, scene.world)?)))
            .min_by_key(|(recipe, _)| {
                if holds(recipe) {
                    (false, u32::MAX - recipe.level)
                } else {
                    (true, recipe.level)
                }
            })
            .ok_or_else(|| format!("no recipe of the {station} station is open to the bot"))?;
        let next = self.craft(scene, recipe, 1, FIRST_DEPTH)?;
        // the step can be the craft of a missing ingredient
        if let Some(played) = crafted(&guide, &next) {
            let item = guide
                .item_index(&played.item)
                .ok_or_else(|| format!("item {} has no client item index", played.item))?;
            self.refining = Some(Refining {
                recipe: played.id.clone(),
                item,
                have: scene.world.count_of(item),
                skill: open_skill(played, scene.world)
                    .map(|(skill, progress)| (skill.to_owned(), progress)),
                of_station: played.id == recipe.id,
                since_ms: scene.now_ms,
            });
        }
        Ok(Some(next))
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
        self.check_rank(
            scene,
            &recipe.id,
            recipe.tradeskill.as_deref(),
            recipe.level,
        )?;
        let crafts = count.div_ceil(recipe.quantity.max(1)).max(1);
        let guide = Arc::clone(&self.guide);
        let mut taken: Vec<CraftIngredient> = Vec::new();
        let mut worn = None;
        for ingredient in &recipe.ingredients {
            let needed = ingredient.quantity * crafts;
            let indexed = || {
                ingredient
                    .items
                    .iter()
                    .filter_map(|item| Some((item, guide.item_index(item)?)))
            };
            // an upgrade takes the item it makes, and the bot wears it until it is at the station
            let own = indexed()
                .filter(|(item, _)| item.eq_ignore_ascii_case(&recipe.item))
                .find_map(|(item, index)| Some((item, worn_slot(scene.world, index)?)));
            worn = worn.or(own.map(|(_, slot)| slot));
            let held = indexed()
                .find(|(_, index)| scene.world.count_of(*index) >= needed)
                .map(|(item, _)| item);
            if let Some(item) = held.or(own.map(|(item, _)| item)) {
                taken.push(CraftIngredient {
                    kind: INGREDIENT_ITEM,
                    quantity: INGREDIENT_COUNT,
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
        let made_at = |kind: &str| recipe.stations.iter().any(|wanted| makes(kind, wanted));
        let (station, name, kind) = self
            .nearest_station(&guide, scene.here, made_at)
            .ok_or_else(|| format!("no station of recipe {} is in the level", recipe.id))?;
        if let Some(slot) = worn
            && distance(scene.here, flat(station.object.place)) <= USE_REACH_M
        {
            return Ok(QuestNext::Play {
                recipe: UNEQUIP_RECIPE,
                choices: Choices {
                    fills: vec![take_off(slot, 1)],
                    ..Choices::default()
                },
                face: flat(station.object.place),
                hold_ms: None,
            });
        }
        let search = self.station_search(&station_type(kind));
        let craft = Fill::Craft {
            recipe: lowercase_crc32(&recipe.id),
            quantity: crafts,
            fee: station_fee(recipe, crafts),
            gear_score: recipe.gear_score,
            ingredients: taken,
        };
        self.use_object(
            scene,
            &station.object,
            station_use(name),
            vec![search, (SET_CRAFTING_DETAILS_TYPE_INDEX, craft)],
        )
    }

    /// The search of the storages that the client asks for when a station of type `station` opens.
    fn station_search(&mut self, station: &str) -> (u64, Fill) {
        let mut search = [0; RAW_ID_LEN];
        for half in search.chunks_mut(size_of::<u64>()) {
            half.copy_from_slice(&self.rng.next().to_be_bytes());
        }
        let station = lowercase_crc32(station);
        (
            REQUEST_SEARCH_STORAGE_TYPE_INDEX,
            Fill::StationSearch { search, station },
        )
    }
}

/// `sources` in their order, but the gathers and notes with no object near `places` last when
/// another one has one there (the two cannons of `12A_MSQ_08_DestroyRune`: 5 m and 670 m from its
/// place).
fn near_first<'s>(
    guide: &QuestGuide,
    places: &[[f32; 2]],
    sources: &'s [GuideSource],
) -> Vec<&'s GuideSource> {
    let is_there = |object: &GuideObject| {
        places
            .iter()
            .any(|place| distance(*place, flat(object.place)) <= TASK_AREA_M)
    };
    let is_near = |source: &GuideSource| match source {
        GuideSource::Gather { gatherable, .. } => guide
            .gatherable(gatherable)
            .is_some_and(|gatherable| gatherable.objects.iter().any(is_there)),
        GuideSource::Lore { object, .. } => is_there(object),
        _ => false,
    };
    let mut ordered: Vec<_> = sources.iter().collect();
    if sources.iter().any(is_near) {
        ordered.sort_by_key(|source| {
            matches!(
                source,
                GuideSource::Gather { .. } | GuideSource::Lore { .. }
            ) && !is_near(source)
        });
    }
    ordered
}

/// The key of step `step` in [`Errands::attempts`].
fn step_key(step: &str) -> String {
    format!("{STEP_KEY}{}", step.to_lowercase())
}

/// The recipe the step `next` crafts; `None` for a step that crafts nothing.
fn crafted<'g>(guide: &'g QuestGuide, next: &QuestNext) -> Option<&'g GuideRecipe> {
    let QuestNext::Play { choices, .. } = next else {
        return None;
    };
    let Some(Fill::Craft { recipe, .. }) = choices.fill(SET_CRAFTING_DETAILS_TYPE_INDEX) else {
        return None;
    };
    guide
        .recipes
        .iter()
        .find(|own| lowercase_crc32(&own.id) == *recipe)
}

/// The paperdoll slot of the item of client item index `index` the bot wears.
fn worn_slot(world: &World, index: u32) -> Option<u32> {
    let slots = u32::try_from(SLOT_BITS_BYTES).unwrap_or_default() * u8::BITS;
    (0..slots).find(|slot| {
        world
            .worn(*slot)
            .is_some_and(|worn| worn.item_index == index)
    })
}

/// The message that puts `quantity` of the item worn in `slot` into the bag.
pub const fn take_off(slot: u32, quantity: u32) -> (u64, Fill) {
    (
        UNEQUIP_ITEM_TYPE_INDEX,
        Fill::Unequip {
            slot,
            bag_slot: ANY_BAG_SLOT,
            quantity,
        },
    )
}

/// The coins the client shows for `crafts` crafts of `recipe`: half of its fee,
/// rounded down, and at least [`LEAST_FEE`] when the recipe has one (Observed: every retail 2997
/// of the capture index with a recipe fee, 211 crafts, less the player's standing discount, whose
/// size is Unknown). An upgrade at the [`ARTIFACT_STATION`] costs all of it.
fn station_fee(recipe: &GuideRecipe, crafts: u32) -> u32 {
    let full = recipe.fee.saturating_mul(crafts);
    let whole = |station: &String| station.eq_ignore_ascii_case(ARTIFACT_STATION);
    if full == 0 || recipe.stations.iter().any(whole) {
        return full;
    }
    (full / STATION_FEE_SHARE).max(LEAST_FEE)
}

/// The trade skill of `recipe` and the own progress in it; `None` below the recipe's level or
/// with no trade skill.
fn open_skill<'r>(recipe: &'r GuideRecipe, world: &World) -> Option<(&'r str, Progress)> {
    let skill = recipe.tradeskill.as_deref()?;
    let progress = world.growth().skill(skill);
    (u32::from(progress.0) >= recipe.level).then_some((skill, progress))
}

/// Whether a station of the kind `kind` makes a recipe of the station `wanted`: the same type, and
/// its tier or a higher one (Observed: retail refined `IngotT2` of `smelting2` at
/// `SmeltingT5_MasterName` and at `SmeltingT3_MasterName`; the open world has no `Smelting2`).
fn makes(kind: &str, wanted: &str) -> bool {
    let tier = |name: &str| {
        name[station_type(name).len()..]
            .parse::<u32>()
            .unwrap_or_default()
    };
    station_type(kind) == station_type(wanted) && tier(kind) >= tier(wanted)
}

/// Whether `source` is a craft.
const fn is_craft(source: &GuideSource) -> bool {
    matches!(source, GuideSource::Craft { .. })
}

/// The use of the object of the gatherable `id` that plays a film, and the film of its messages.
fn object_film(id: &str) -> Option<(ObjectUse<'static>, Vec<(u64, Fill)>)> {
    let (_, film) = OBJECT_FILMS
        .iter()
        .find(|(object, _)| object.eq_ignore_ascii_case(id))?;
    let how = ObjectUse {
        recipe: FILM_RECIPE,
        kind: FILM_KIND,
        name: "",
        gatherable: None,
        hold_ms: 0,
    };
    let film = lowercase_crc32(film);
    let fills = CINEMATIC_MESSAGES.map(|message| (message, Fill::Scene(film)));
    Some((how, fills.into()))
}

/// The use of an object of `gatherable`.
fn gather_use(gatherable: &GuideGatherable) -> ObjectUse<'_> {
    ObjectUse {
        recipe: if gatherable.tool.is_some() {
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
    use nw_formats::quest_guide::{GuideIngredient, GuideItem, GuideMode, GuideTool};
    use nw_messages::ItemRecord;

    use super::*;

    const ORE: &str = "OreT1";
    const ORE_INDEX: u32 = 11;
    const INGOT: &str = "IngotT1";
    const INGOT_INDEX: u32 = 12;
    const PLATE: &str = "Plate";
    const PLATE_INDEX: u32 = 13;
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
    fn a_bot_on_its_way_to_one_of_two_stations_does_not_turn_to_the_other() {
        const OTHER_PLACE: [f32; 3] = [200.0, 50.0, 5.0];
        let one = guide();
        let mut other = one.stations[0].clone();
        other.object.place = OTHER_PLACE;
        let both = Arc::new(QuestGuide {
            stations: vec![one.stations[0].clone(), other],
            ..QuestGuide::clone(&one)
        });
        let mut errands = Errands::new(both, 1);
        let world = World::default();
        let middle = f32::midpoint(SMELTER_PLACE[0], OTHER_PLACE[0]);
        let mut goes_to = |off_m: f32| {
            let at = [middle + off_m, SMELTER_PLACE[1], SMELTER_PLACE[2]];
            match errands.station(&scene(&world, at, 0), "smelting") {
                Ok(QuestNext::Walk { to, .. }) => to.place,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(goes_to(-1.0), flat(SMELTER_PLACE));
        assert_eq!(goes_to(1.0), flat(SMELTER_PLACE), "it keeps on");
        assert_eq!(goes_to(KEEPS_M), flat(OTHER_PLACE), "far nearer");
    }

    /// Live 2026-12-26 00:37:45 UTC: a bot pulled nine times at two used bushes.
    #[test]
    fn a_used_plant_stays_out_though_its_card_has_no_place() {
        const PLANT_ID: u64 = 505_070_105;
        let plant = GuideObject {
            place: VEIN_PLACE,
            id: Some(PLANT_ID),
            tags: Vec::new(),
        };
        let gatherable = GuideGatherable {
            id: "BushSmall".to_owned(),
            ..GuideGatherable::default()
        };
        let mut errands = Errands::new(guide(), 1);
        let mut gather = |world: &World, now_ms| {
            let scene = scene(world, VEIN_PLACE, now_ms);
            errands.gather_of(&scene, &gatherable, std::iter::once(&plant), 0)
        };
        let (used, out_of_view) = (World::with_used_plant(PLANT_ID), World::default());
        assert_eq!(gather(&used, 0), Ok(QuestNext::Stand));
        assert_eq!(
            gather(&out_of_view, SPENT_AGAIN_MS - 1),
            Ok(QuestNext::Stand),
            "the bot remembers it"
        );
        assert!(matches!(
            gather(&out_of_view, SPENT_AGAIN_MS),
            Ok(QuestNext::Play { .. })
        ));
    }

    #[test]
    fn a_source_the_bot_still_walks_to_is_not_given_up() {
        const FAR_M: f32 = 2_000.0;
        const STEP_MS: u64 = SOURCE_WAIT_MS / 2;
        let empty = world(0);
        let mut errands = Errands::new(guide(), 1);
        let mut from = |away_m: f32, now_ms| {
            let place = [VEIN_PLACE[0] + away_m, VEIN_PLACE[1], VEIN_PLACE[2]];
            errands.obtain(&scene(&empty, place, now_ms), ORE, 1, &[], FIRST_DEPTH)
        };
        for step in 0..4_u8 {
            let next = from(
                FAR_M - APPROACH_M * f32::from(step),
                STEP_MS * u64::from(step),
            );
            assert!(matches!(next, Ok(Some(QuestNext::Walk { .. }))), "{next:?}");
        }
        let held_m = FAR_M - APPROACH_M * 3.0;
        assert!(from(held_m, STEP_MS * 3 + SOURCE_WAIT_MS).is_err());
    }

    #[test]
    fn a_gather_near_the_task_comes_before_one_far_away() {
        const FAR_VEIN: &str = "FarVein";
        const FAR_PLACE: [f32; 3] = [900.0, 0.0, 5.0];
        let mut with_far = (*guide()).clone();
        with_far.gatherables.push(GuideGatherable {
            id: FAR_VEIN.to_owned(),
            objects: vec![GuideObject {
                place: FAR_PLACE,
                ..GuideObject::default()
            }],
            ..GuideGatherable::default()
        });
        let gather = |id: &str| GuideSource::Gather {
            gatherable: id.to_owned(),
            tag: None,
        };
        let sources = [gather(FAR_VEIN), gather("Vein")];
        let order = |place: [f32; 3]| -> Vec<GuideSource> {
            near_first(&with_far, &[flat(place)], &sources)
                .into_iter()
                .cloned()
                .collect()
        };
        assert_eq!(order(VEIN_PLACE), [gather("Vein"), gather(FAR_VEIN)]);
        assert_eq!(order(FAR_PLACE), sources);
        assert_eq!(order([5000.0, 0.0, 0.0]), sources, "none is near");
    }

    /// Live 2026-12-25 21:34:44 UTC: a bot with the flag of a quest it took again stood 5 minutes.
    #[test]
    fn an_item_the_bag_held_before_its_gather_step_is_got_again() {
        const STEP: &str = "Gather_Ore";
        let held = world(1);
        let mut errands = Errands::new(guide(), 1);
        let mut collect = |now_ms| {
            errands.collect(
                &scene(&held, SMELTER_PLACE, now_ms),
                (STEP, 0),
                (ORE, 1),
                &[],
            )
        };
        assert_eq!(collect(0), Ok(QuestNext::Stand));
        assert_eq!(collect(HELD_COUNT_MS - 1), Ok(QuestNext::Stand));
        assert_ne!(collect(HELD_COUNT_MS), Ok(QuestNext::Stand));
    }

    #[test]
    fn an_object_on_the_deck_above_is_not_reached_from_below() {
        const DECK_M: f32 = 4.0;
        let place = [10.0, 0.0, DECK_M];
        let mut errands = Errands::new(guide(), 1);
        let mut reached = |height_m, now_ms| {
            let world = World::default().in_instance("a", 0, [10.0, 0.0, height_m]);
            errands.reached(&world, flat(place), now_ms, place, USE_REACH_M)
        };
        assert!(reached(DECK_M, 0));
        assert!(!reached(0.0, 0), "it is over the bot");
        assert!(!reached(0.0, OTHER_FLOOR_MS - 1));
        assert!(reached(0.0, OTHER_FLOOR_MS), "no way led up");
        assert!(reached(DECK_M, OTHER_FLOOR_MS + 1));
        assert!(!reached(0.0, OTHER_FLOOR_MS + 2), "the wait starts over");
    }

    /// The wheel of a shipwreck kept a bot 2.6 m off (live 2026-12-25 19:26:50 UTC).
    #[test]
    fn a_big_object_that_keeps_the_bot_off_is_used_from_there() {
        const OFF_M: f32 = 2.6;
        let place = [10.0, 0.0, 0.0];
        let world = World::default().in_instance("a", 0, place);
        let mut errands = Errands::new(guide(), 1);
        let mut reached = |off_m, now_ms| {
            errands.reached(&world, [10.0 + off_m, 0.0], now_ms, place, USE_REACH_M)
        };
        assert!(!reached(OFF_M, 0), "it may come nearer");
        assert!(!reached(OFF_M, BIG_OBJECT_MS - 1));
        assert!(reached(OFF_M, BIG_OBJECT_MS));
        assert!(!reached(BIG_OBJECT_M + 0.1, BIG_OBJECT_MS));
        assert!(!reached(OFF_M, BIG_OBJECT_MS + 1), "the wait starts over");
        assert!(reached(USE_REACH_M, BIG_OBJECT_MS + 2));
    }

    #[test]
    fn an_object_with_a_film_is_watched_and_not_gathered() {
        const TEMPEST_RECKONING: u32 = 0x0e13_08e1;
        let id = "0726_BookOfIsabella";
        let guide = QuestGuide {
            gatherables: vec![GuideGatherable {
                id: id.to_owned(),
                objects: vec![GuideObject {
                    id: Some(1),
                    ..GuideObject::default()
                }],
                ..GuideGatherable::default()
            }],
            ..QuestGuide::default()
        };
        let mut errands = Errands::new(Arc::new(guide), 1);
        let world = World::default();
        let scene = Scene {
            world: &world,
            here: [0.0, 0.0],
            now_ms: 0,
            near: &[],
        };
        let next = errands.gather(&scene, id, None, FIRST_DEPTH);
        let Ok(QuestNext::Play {
            recipe, choices, ..
        }) = next
        else {
            panic!("the film plays: {next:?}");
        };
        assert_eq!(recipe, FILM_RECIPE);
        for message in CINEMATIC_MESSAGES {
            assert_eq!(choices.fill(message), Some(&Fill::Scene(TEMPEST_RECKONING)));
        }
    }

    #[test]
    fn a_lore_note_goes_into_the_journal_by_its_title() {
        const TITLE: &str = "@13_WeaversFen_Title_11_01";
        let source = GuideSource::Lore {
            name: TITLE.to_owned(),
            object: GuideObject {
                place: VEIN_PLACE,
                id: Some(VEIN_ID),
                ..GuideObject::default()
            },
        };
        let mut errands = Errands::new(guide(), 1);
        let world = world(0);
        let mut work = |place, now_ms| {
            let scene = scene(&world, place, now_ms);
            errands.work(&scene, &source, 1, FIRST_DEPTH)
        };
        assert!(matches!(
            work(DOOR_PLACE, 0),
            Ok(QuestNext::Walk { to, .. }) if to == VEIN_PLACE.into()
        ));
        assert!(matches!(
            work(VEIN_PLACE, 1),
            Ok(QuestNext::Play { recipe: LORE_RECIPE, choices, .. }) if choices.interaction.is_some()
        ));
        assert_eq!(work(VEIN_PLACE, 2), Ok(QuestNext::Stand), "read");
    }

    #[test]
    fn a_craft_gathers_its_ingredient_first_and_then_goes_to_the_station() {
        let mut errands = Errands::new(guide(), 1);
        let empty = world(0);
        assert_eq!(
            obtain(&mut errands, &scene(&empty, SMELTER_PLACE, 0)),
            Ok(Some(QuestNext::Walk {
                to: VEIN_PLACE.into(),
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
                    quantity: INGREDIENT_COUNT,
                    item: lowercase_crc32(ORE),
                }],
            })
        );
    }

    /// The guide with a recipe of the forge that takes an ingot, which is a craft of its own.
    fn forge_guide() -> Arc<QuestGuide> {
        let mut guide = Arc::unwrap_or_clone(guide());
        guide.items.push(GuideItem {
            id: PLATE.to_owned(),
            index: Some(PLATE_INDEX),
            sources: Vec::new(),
        });
        guide.recipes.push(GuideRecipe {
            id: "Stamp".to_owned(),
            item: PLATE.to_owned(),
            quantity: 1,
            tradeskill: Some("Smelting".to_owned()),
            stations: vec!["forge1".to_owned()],
            ingredients: vec![GuideIngredient {
                items: vec![INGOT.to_owned()],
                quantity: 1,
            }],
            ..GuideRecipe::default()
        });
        Arc::new(guide)
    }

    #[test]
    fn a_refining_waits_for_the_craft_of_its_ingredient_and_goes_on() {
        let mut errands = Errands::new(forge_guide(), 1);
        let ore = world(4);
        let next = errands.refine(&scene(&ore, SMELTER_PLACE, 0), "forge");
        assert!(
            matches!(next, Ok(Some(QuestNext::Play { recipe, .. })) if recipe == CRAFT_RECIPE),
            "{next:?}"
        );
        let craft = errands.refining.clone().expect("it waits for the craft");
        assert_eq!((craft.recipe.as_str(), craft.item), ("Smelt", INGOT_INDEX));
        assert!(!craft.of_station);
        let ingot = World::with_items(
            [],
            vec![ItemRecord {
                quantity: 1,
                item_index: INGOT_INDEX,
                ..ItemRecord::EMPTY_SLOT
            }],
        );
        let next = errands.refine(&scene(&ingot, SMELTER_PLACE, REFINE_RESULT_MS), "forge");
        assert_eq!(
            next,
            Err("no station of recipe Stamp is in the level".to_owned()),
            "the ingot came, so the bot goes on with the recipe of the forge"
        );
        assert_eq!(errands.refining, None);
        assert!(errands.refined.is_empty(), "the forge gave nothing yet");
    }

    #[test]
    fn a_refining_with_no_item_is_waited_for_and_then_fails() {
        let mut errands = Errands::new(guide(), 1);
        errands.refining = Some(Refining {
            recipe: "Smelt".to_owned(),
            item: INGOT_INDEX,
            have: 0,
            skill: Some(("Smelting".to_owned(), Progress::default())),
            of_station: true,
            since_ms: 0,
        });
        let empty = world(0);
        let mut refine = |now_ms| errands.refine(&scene(&empty, SMELTER_PLACE, now_ms), "smelting");
        assert_eq!(refine(REFINE_RESULT_MS - 1), Ok(Some(QuestNext::Stand)));
        assert_eq!(
            refine(REFINE_RESULT_MS),
            Err("the craft of Smelt gave no item".to_owned())
        );
    }

    #[test]
    fn a_station_makes_the_recipes_of_its_tier_and_of_lower_ones() {
        assert!(makes("Smelting5", "smelting2"));
        assert!(makes("GypsumStation1", "gypsumstation1"));
        assert!(!makes("Smelting2", "smelting3"));
        assert!(!makes("Blacksmith5", "smelting2"));
    }

    const SKILL: &str = "Mining";
    const PICK_INDEX: u32 = 13;

    /// The guide whose vein needs the rank `rank` in [`SKILL`] and its tool, and whose only pick
    /// has no source.
    fn mining_guide(rank: u32) -> Arc<QuestGuide> {
        let mut guide = QuestGuide::clone(&guide());
        let vein = &mut guide.gatherables[0];
        vein.tradeskill = Some(SKILL.to_owned());
        vein.required_rank = rank;
        vein.tool = Some(SKILL.to_owned());
        guide.tools.push(GuideTool {
            tradeskill: SKILL.to_owned(),
            item: "Pick".to_owned(),
            indexes: vec![PICK_INDEX],
        });
        guide.items.push(GuideItem {
            id: "Pick".to_owned(),
            index: Some(PICK_INDEX),
            sources: Vec::new(),
        });
        Arc::new(guide)
    }

    #[test]
    fn a_node_above_the_own_rank_is_turned_down_with_the_reason() {
        const RANK: u32 = 50;
        let mut errands = Errands::new(mining_guide(RANK), 1);
        let empty = world(0);
        let next = errands.gather(&scene(&empty, VEIN_PLACE, 0), "Vein", None, 0);
        assert_eq!(
            next,
            Err("Vein: it needs Mining 50, and the bot has 0".to_owned())
        );
        assert_eq!(errands.lines().count(), 1);
    }

    /// Live 2026-12-25 18:38:44 UTC: a bot broke one growth four times, with half a minute until it
    /// stood again each time, and three more stood beside it.
    #[test]
    fn a_growth_that_broke_leads_to_the_next_one() {
        const NEAR: [f32; 3] = [1.0, 0.0, 0.0];
        const NEXT: [f32; 3] = [5.0, 0.0, 0.0];
        let growth = |place| GuideObject {
            place,
            ..GuideObject::default()
        };
        let guide = QuestGuide {
            gatherables: vec![GuideGatherable {
                id: "Growth".to_owned(),
                strike: true,
                objects: vec![growth(NEAR), growth(NEXT)],
                ..GuideGatherable::default()
            }],
            ..QuestGuide::default()
        };
        let mut errands = Errands::new(Arc::new(guide), 1);
        let world = World::default();
        let strike = |errands: &mut Errands, now_ms| {
            errands.gather(
                &scene(&world, [0.0; 3], now_ms),
                "Growth",
                None,
                FIRST_DEPTH,
            )
        };
        let at = |place| Ok(QuestNext::Strike { at: flat(place) });
        assert_eq!(strike(&mut errands, 0), at(NEAR));
        assert_eq!(strike(&mut errands, 1), at(NEAR), "it still stands");
        errands.counted(2);
        assert_eq!(strike(&mut errands, 3), at(NEXT));
        errands.counted(4);
        assert_eq!(strike(&mut errands, 5), Ok(QuestNext::Stand));
        assert_eq!(strike(&mut errands, 2 + OBJECT_AGAIN_MS), at(NEAR));
    }

    /// Live 2026-12-26 01:57:51 UTC: two anchors were broken and did not come back, and the third
    /// stood 74 m on.
    #[test]
    fn a_bot_goes_on_to_an_object_that_it_did_not_try() {
        const NEAR: [f32; 3] = [1.0, 0.0, 0.0];
        const FRESH: [f32; 3] = [70.0, 0.0, 0.0];
        let anchor = |place| GuideObject {
            place,
            ..GuideObject::default()
        };
        let (both, alone) = ([anchor(NEAR), anchor(FRESH)], [anchor(NEAR)]);
        let gatherable = GuideGatherable {
            id: "Anchor".to_owned(),
            strike: true,
            ..GuideGatherable::default()
        };
        let world = World::default();
        let strike = |errands: &mut Errands, objects: &[GuideObject], now_ms| {
            let scene = scene(&world, [0.0; 3], now_ms);
            errands.gather_of(&scene, &gatherable, objects.iter(), FIRST_DEPTH)
        };
        let at = |place| Ok(QuestNext::Strike { at: flat(place) });
        let mut errands = Errands::new(guide(), 1);
        assert_eq!(strike(&mut errands, &both, 0), at(NEAR));
        errands.counted(1);
        assert_eq!(strike(&mut errands, &both, 2 + OBJECT_AGAIN_MS), at(FRESH));
        assert_eq!(strike(&mut errands, &alone, 2 + OBJECT_AGAIN_MS), at(NEAR));

        let mut errands = Errands::new(guide(), 1);
        assert_eq!(strike(&mut errands, &both, 0), at(NEAR));
        assert_eq!(strike(&mut errands, &both, 1), at(NEAR));
        assert_eq!(
            strike(&mut errands, &both, 1 + STRIKE_FOR_MS),
            at(FRESH),
            "it does not break"
        );
    }

    #[test]
    fn a_tool_that_does_not_go_on_ends_the_wait_for_it() {
        let mut errands = Errands::new(mining_guide(0), 1);
        let pick = ItemRecord {
            quantity: 1,
            item_index: PICK_INDEX,
            ..ItemRecord::EMPTY_SLOT
        };
        let bagged = World::with_items([], vec![pick]);
        let mut gather =
            |now_ms| errands.gather(&scene(&bagged, VEIN_PLACE, now_ms), "Vein", None, 0);
        assert_eq!(gather(0), Ok(QuestNext::Stand));
        assert_eq!(gather(TOOL_WEAR_MS - 1), Ok(QuestNext::Stand));
        assert_eq!(
            gather(TOOL_WEAR_MS),
            Err("Vein: the Mining tool of the bag does not go on".to_owned())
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
                to: DOOR_PLACE.into(),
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
                way_in: WayIn::Door,
                group_size: ALONE,
            })
        );
    }

    #[test]
    fn the_fee_is_the_one_the_client_shows() {
        let of = |fee, station: &str| GuideRecipe {
            fee,
            stations: vec![station.to_owned()],
            ..GuideRecipe::default()
        };
        assert_eq!(station_fee(&of(0, "smelting1"), 3), 0);
        assert_eq!(station_fee(&of(1, "smelting1"), 1), 1);
        assert_eq!(station_fee(&of(5, "smelting1"), 1), 2);
        assert_eq!(station_fee(&of(5, "smelting1"), 10), 25);
        assert_eq!(station_fee(&of(100_000, ARTIFACT_STATION), 1), 100_000);
    }

    #[test]
    fn an_upgrade_takes_the_worn_item_off_at_the_station_and_then_crafts() {
        const BLADE: &str = "Blade";
        const BLADE_INDEX: u32 = 30;
        const HAND: u32 = 24;
        let mut guide = Arc::unwrap_or_clone(guide());
        guide.items.insert(
            0,
            GuideItem {
                id: BLADE.to_owned(),
                index: Some(BLADE_INDEX),
                sources: Vec::new(),
            },
        );
        let upgrade = GuideRecipe {
            id: BLADE.to_owned(),
            item: BLADE.to_owned(),
            ingredients: vec![GuideIngredient {
                items: vec![BLADE.to_owned()],
                quantity: 1,
            }],
            ..guide.recipes[0].clone()
        };
        let mut errands = Errands::new(Arc::new(guide), 1);
        let blade = ItemRecord {
            quantity: 1,
            item_index: BLADE_INDEX,
            ..ItemRecord::EMPTY_SLOT
        };
        let mut craft = |world: &World, place| {
            errands
                .craft(&scene(world, place, 0), &upgrade, 1, FIRST_DEPTH)
                .expect("the upgrade works")
        };
        let worn = World::with_items([(HAND, blade)], Vec::new());
        assert!(matches!(
            craft(&worn, VEIN_PLACE),
            QuestNext::Walk { to, .. } if to == SMELTER_PLACE.into()
        ));
        let QuestNext::Play {
            recipe, choices, ..
        } = craft(&worn, SMELTER_PLACE)
        else {
            panic!("the bot takes it off");
        };
        assert_eq!(recipe, UNEQUIP_RECIPE);
        assert_eq!(choices.fills, [take_off(HAND, 1)]);
        let held = World::with_items([], vec![blade]);
        assert!(matches!(
            craft(&held, SMELTER_PLACE),
            QuestNext::Play { recipe, .. } if recipe == CRAFT_RECIPE
        ));
    }

    #[test]
    fn the_satchel_is_taken_at_its_place_though_its_card_names_none() {
        let mut errands = Errands::new(guide(), 1);
        let empty = World::default();
        let far = [SATCHEL_PLACE[0] + 50.0, SATCHEL_PLACE[1], 0.0];
        assert!(matches!(
            errands.take_satchel(&scene(&empty, far, 0)),
            Ok(QuestNext::Walk { to, .. }) if to.place == flat(SATCHEL_PLACE)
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
