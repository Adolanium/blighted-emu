// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tour of a bot: the systems of the game that no quest asks for, one stop after the other
//! ([`STOPS`]). A stop is a list of acts, each one built recipe with the bot's own values, played
//! in the open world or at a counter of a town that stays open for them.
//!
//! An act that the bot cannot do yet (no item for it, too few coins) puts its stop off for
//! [`AGAIN_MS`]; the report says why. What an act must bring is checked as for every recipe
//! ([`crate::verdict`]).

use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::player_builds::{ArmorSlot, GearSlot, PlayerBuilds};
use nw_formats::quest_guide::{GuideObject, GuideSheet, GuideSong, QuestGuide, ServiceKind};
use nw_messages::appearance::PURCHASE_APPEARANCE_CHANGE_TYPE_INDEX;
use nw_messages::buildables::GuildCrest;
use nw_messages::contracts::{
    CHARACTER_PARTICIPANT_TYPE, COMPLETE_CONTRACT_TYPE_INDEX, CREATE_CONTRACT_TYPE_INDEX,
    CREATE_ITEM_BLOCK_LEN, ContractKind, CreateOrder,
    LOOKUP_CONTRACTS_TYPE_INDEX as LOOKUP_BY_ID_TYPE_INDEX, Participant, reason,
};
use nw_messages::conversation_client::SELECT_PVP_MISSION_TYPE_INDEX;
use nw_messages::facet::{
    ABANDON_SINGLE_OBJECTIVE_TYPE_INDEX, ENTERED_TERRITORY_FALLBACK_TYPE_INDEX,
    EQUIP_ITEM_TYPE_INDEX, INITIATE_SALVAGE_TYPE_INDEX, SALVAGE_BY_CLASS_TYPE_INDEX,
    SALVAGE_ITEMS_TYPE_INDEX, SWAP_ITEMS_TYPE_INDEX, TERRITORY_EXITED_TYPE_INDEX,
};
use nw_messages::fishing::APPLY_BAIT_TYPE_INDEX;
use nw_messages::game_mode::{
    JOIN_QUEUE_FOR_ACTIVITIES_TYPE_INDEX, LEAVE_QUEUE_FOR_GAME_MODE_TYPE_INDEX,
};
use nw_messages::item_calls::{
    ADD_ITEM_TO_LOADOUTS_TYPE_INDEX, DROP_INVENTORY_ITEMS_BY_CLASS_TYPE_INDEX,
    DROP_INVENTORY_ITEMS_TYPE_INDEX, DROP_PAPERDOLL_ITEM_TYPE_INDEX, DropEntry,
    GIVE_ITEM_TYPE_INDEX, GIVE_ITEMS_BY_CLASS_TYPE_INDEX, ItemRef, LOCATION_BAG,
    LOCATION_PAPERDOLL_SLOT, REMOVE_ALL_ITEMS_FROM_LOADOUT_TYPE_INDEX,
    REMOVE_ITEM_FROM_ALL_LOADOUTS_TYPE_INDEX, REMOVE_ITEM_FROM_LOADOUT_TYPE_INDEX,
    RENAME_LOADOUT_TYPE_INDEX, SAVE_PAPERDOLL_TO_LOADOUT_TYPE_INDEX, SET_LOCK_STATE_TYPE_INDEX,
    SLOT_ITEM_WITH_CHARM_TYPE_INDEX, SWITCH_TO_LOADOUT_TYPE_INDEX, TAKE_ITEM_TYPE_INDEX,
    TAKE_ITEMS_BY_CLASS_TYPE_INDEX, TRADE_EQUIP_ITEM_TYPE_INDEX, TRADE_UNEQUIP_ITEM_TYPE_INDEX,
    UPDATE_STORAGE_SESSION_TYPE_INDEX,
};
use nw_messages::item_descriptor::ShortItemDescriptor;
use nw_messages::item_repair::{
    INITIATE_REPAIR_TYPE_INDEX, REPAIR_ALL_ITEM_CLASS_TYPE_INDEX, UPGRADE_GEAR_SCORE_TYPE_INDEX,
};
use nw_messages::lookups::LOOKUP_CONTRACTS_TYPE_INDEX as LOOKUP_OWN_TYPE_INDEX;
use nw_messages::mount::{CHANGE_MOUNT_TYPE_INDEX, MOUNT_DYE_TYPE_INDEX, RENAME_MOUNT_TYPE_INDEX};
use nw_messages::music::{
    PerformanceStage, SET_SHEET_TYPE_INDEX, SET_SONG_TYPE_INDEX, START_PERFORMANCE_TYPE_INDEX,
};
use nw_messages::paperdoll::slot;
use nw_messages::points_client::{
    MASTERY_TREE_RESPEC_TYPE_INDEX, SPEND_TERRITORY_STANDING_POINT_TYPE_INDEX,
};
use nw_messages::quest_calls::RESET_OBJECTIVE_TYPE_INDEX;
use nw_messages::seasons::{REDEEM_REWARD_TYPE_INDEX, STAMP_SQUARE_TYPE_INDEX};
use nw_messages::shop::PURCHASE_ITEM_TYPE_INDEX;
use nw_messages::social::SocialCall;
use nw_messages::social::chat::SEND_CHAT_MESSAGE_TYPE_INDEX;
use nw_messages::social::guilds::{
    CREATE_GUILD_TYPE_INDEX, DEPOSIT_TYPE_INDEX, EDIT_ICON_TYPE_INDEX, EDIT_MOTD_TYPE_INDEX,
    EDIT_NAME_TYPE_INDEX, GuildCall, LIST_BY_CLAIMS_TYPE_INDEX, LIST_BY_MEMBERS_TYPE_INDEX,
    LIST_BY_NAME_TYPE_INDEX, ListOrder, NAME_AVAILABILITY_TYPE_INDEX, SET_SIEGE_WINDOW_TYPE_INDEX,
    SET_WITHDRAWAL_LIMIT_TYPE_INDEX, WITHDRAW_TYPE_INDEX,
};
use nw_messages::store::{
    INITIALIZE_TRANSACTION_TYPE_INDEX, PURCHASE_REWARD_TYPE_INDEX, REQUEST_TOKEN_DEBIT_TYPE_INDEX,
};
use nw_messages::territory_upkeep::ACCESS_OF_A_MEMBER;
use nw_messages::title_choice::{PRONOUN_TYPE_COUNT, SET_PRONOUN_TYPE_INDEX, SET_TITLE_TYPE_INDEX};
use nw_messages::transmog::{
    DISABLE_ITEM_SKIN_TYPE_INDEX, DyeEntry, ENABLE_ITEM_SKIN_TYPE_INDEX, PAPERDOLL_DYE_TYPE_INDEX,
    SET_HIDING_SKIN_ON_SLOT_TYPE_INDEX,
};
use nw_messages::travel::{
    ENTER_PLOT_TYPE_INDEX, EXIT_PLOT_TYPE_INDEX, FAST_TRAVEL_HOME_TYPE_INDEX, ItemPlacement,
    MOVE_ITEM_TYPE_INDEX, PAY_TAXES_TYPE_INDEX, PLACE_ITEM_TYPE_INDEX, REMOVE_ITEM_TYPE_INDEX,
    RESET_COOLDOWN_TYPE_INDEX, SET_CAMP_SKIN_TYPE_INDEX, SET_WAYPOINT_TYPE_INDEX,
    TAXES_DUE_REQUEST_TYPE_INDEX,
};
use nw_messages::travel_states::OwnedHouse;
use nw_messages::war_signup::{
    REQUEST_LEAVE_TYPE_INDEX, REQUEST_SIGNUP_LIST_TYPE_INDEX, REQUEST_SIGNUP_TYPE_INDEX,
};
use nw_messages::{Bit8, ItemRecord, RAW_ID_LEN, facet_of_raw_id};

use crate::army;
use crate::brain::{SUMMON, distance};
use crate::camp;
use crate::duet::DuetNotes;
use crate::errand::{
    self, Counter, Errands, ObjectUse, Scene, UNEQUIP_RECIPE, USE_REACH_M, object_raw_id,
};
use crate::fish::{self, POLE_RECIPE};
use crate::governor;
use crate::hang::is_over_floor;
use crate::quest::{ItemAct, MAIN_STORY_KIND, QuestNext, flat};
use crate::rng::Rng;
use crate::sends::{Choices, Fill, ObjectRef};
use crate::wardrobe::POTION_SLOT;
use crate::world::{WEAPON_SLOTS, World};

/// The time between two acts of a stop, ms: the answer of the first one must come.
const ACT_PAUSE_MS: u64 = 3_000;
/// The time before the bot plays the way to a stop again, ms: the server must take it into the
/// house or out of it first.
const WAY_AGAIN_MS: u64 = 10_000;
/// How long a stop the bot cannot do yet is put off, ms.
const AGAIN_MS: u64 = 300_000;

/// What an act plays.
#[derive(Debug, Clone, PartialEq)]
pub struct Act {
    /// The recipe.
    pub recipe: &'static str,
    /// The bot's own values in it.
    pub choices: Choices,
    /// Of a move: the place it goes to (east and north, m) and how long its run holds, ms
    /// (`None`: as retail played it).
    pub toward: Option<([f32; 2], Option<u64>)>,
}

/// What an act does next.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Doing {
    /// It plays a recipe and is over.
    Play(Act),
    /// It walks to this place (east and north, m) until within the distance, m, and goes on.
    Walk([f32; 2], f32),
    /// It fights the enemies near this place (east and north, m) and goes on.
    Fight([f32; 2]),
    /// It waits for the server.
    Wait,
    /// The world shows its result: it is over.
    Seen,
    /// The world does not show its result: it is over, and the report says why.
    Failed(String),
}

/// What an act leaves for the acts after it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Notes {
    /// What the client's tables say of each item a character can wear.
    items: Option<Arc<PlayerBuilds>>,
    /// The guide of the level the bot is in.
    guide: Option<Arc<QuestGuide>>,
    /// The own place and health when a swim or a fall started, and the time, ms.
    start: Option<([f32; 3], f32, u64)>,
    /// The worn item the bot took off: its slot and its instance.
    taken_off: Option<(u32, [u8; RAW_ID_LEN])>,
    /// What ends the use of the governor desk the bot has open.
    pub(crate) desk_end: Option<Fill>,
    /// The player the bot added to the roster of its army.
    pub(crate) recruit: Option<String>,
    /// The worn slot of the bot's new skin.
    skinned: Option<u32>,
    /// The item whose stack the bot put into the storage.
    stored: Option<u32>,
    /// When the last recipe started, ms.
    pub(crate) played_ms: u64,
    /// The time before which the bot plays no recipe, ms.
    pub(crate) from_ms: u64,
    /// What the acts of a play with the partner bot know of it and leave for each other.
    pub(crate) duet: DuetNotes,
    /// The title the bot asked for.
    title: Option<u32>,
    /// The ability pool the bot reset.
    pool: Option<u32>,
    /// The square of the season card the bot stamped, and the rerolls and the filled cards
    /// before its last season call.
    square: Option<[u8; 2]>,
    rerolls: u8,
    cards_done: u16,
    /// The furniture the bot placed last before its last placement.
    furniture: Option<u16>,
    /// The war the bot left: its territory and the own side.
    left_war: Option<(u16, u32)>,
}

impl Notes {
    /// The notes of a play with the partner bot, of which `duet` is known.
    pub(crate) fn of_duet(duet: DuetNotes) -> Self {
        Self {
            duet,
            ..Self::default()
        }
    }
}

/// What an act plays in a scene, or why the bot cannot do it now.
pub(crate) type ActOf = fn(&Scene<'_>, &mut Notes) -> Result<Doing, String>;

/// Where the acts of a stop are played.
#[derive(Debug, Clone, Copy)]
enum At {
    /// Anywhere.
    Anywhere,
    /// At a counter that stays open for them.
    Counter(Counter),
    /// Anywhere, once the bot has a house: it buys one first.
    HouseOwner,
    /// In the bot's first house. It goes in for an item of its bag that the test takes, or for
    /// nothing in its bag.
    InHouse(Option<fn(u32) -> bool>),
    /// At this place, east and north, m.
    Place([f32; 2]),
    /// On [`OPEN_GROUND`], and back there before each act, for recorded moves that run far.
    Open,
    /// At a refining station of this type, once a craft there gave its item and its points.
    Refinery(&'static str),
    /// At a crafting station, once a quest from one of its recipes is in the journal.
    RecipeQuest,
    /// Anywhere, with the instrument of a song of the guide in use.
    WithInstrument,
}

/// One stop.
#[derive(Debug, Clone, Copy)]
struct Stop {
    name: &'static str,
    at: At,
    acts: &'static [ActOf],
}

/// The emote of the stop (free for every player in the client's emote table).
const WAVE: &str = "Emote_Wave";
/// How far east of the bot its map marker goes, m.
const WAYPOINT_EAST_M: f32 = 40.0;
/// The name the bot gives its mount.
const MOUNT_NAME: &str = "Scout";
/// The gear set the bot works with (retail used the sets 1 to 6) and its name.
const LOADOUT: u8 = 1;
const LOADOUT_NAME: &str = "Tour";
/// The worn slots of which the bot takes one off and wears it again.
const ARMOR_SLOTS: [u32; 5] = [slot::HEAD, slot::CHEST, slot::HANDS, slot::LEGS, slot::FEET];
/// The worn slots a gem or a charm goes into: the armor and the two weapons.
const SOCKET_SLOTS: [u32; 7] = [
    slot::HEAD,
    slot::CHEST,
    slot::HANDS,
    slot::LEGS,
    slot::FEET,
    slot::MAIN_HAND_OPTION_1,
    slot::MAIN_HAND_OPTION_2,
];
/// The last number of an item reference (Observed: 0 in every retail lock and charm).
const NO_EXTRA: u32 = 0;
const NO_SKIN: &str = "the bot put no skin on";
/// How many units of a stack the bot drops.
const DROPPED_UNITS: u32 = 1;
/// The UI item class of armor (`eItemClass_UI_Armor`).
const ARMOR_CLASS: u64 = 72;
/// The rarities a salvage of a class takes: the first five (Observed: 29 of 31 retail 6024).
const SALVAGED_RARITIES: u8 = 0x1f;
/// The bag slots a salvage of several slots names.
const SALVAGED_SLOTS: usize = 2;
/// The UI item class that goes into the storage and back (Observed: the most frequent class of
/// the retail 2945 and 2946; its name is Unknown).
const STORED_CLASS: u64 = 92;
/// The item, the units, the price (hundredths of a coin) and the days of the bot's buy order.
const ORDER_ITEM: &str = "WoodT1";
const ORDER_COUNT: u32 = 1;
const ORDER_PRICE: u64 = 1;
const ORDER_DAYS: u32 = 1;
/// The most contracts of a search the bot reads again.
const MOST_READ: usize = 10;
/// The territory ids whose standing the bot looks for a point in: a standing is the CRC-32 of the
/// id's digits (Observed: the retail 4040 name the territories 2 to 17 this way).
const TERRITORIES: std::ops::RangeInclusive<u32> = 2..=20;
/// The standing bonus the bot takes (Observed: 20 of 177 retail picks).
const STANDING_BONUS: &str = "TB_GainXP";
/// How far north of the bot its camp goes, m.
pub(crate) const STRUCTURE_NORTH_M: f32 = 2.0;
/// The rotation of the camp: none.
pub(crate) const STRUCTURE_ROTATION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// The interaction kind of the own camp (its interaction carries no name:
/// `Hive_camping` 1782809458123 ms).
const CAMP_KIND: u8 = 79;
/// A company name: these words, then letters of the bot's own.
const COMPANY_NAME: &str = "The Tour";
/// The name the company gets later, with the same letters.
const COMPANY_NEW_NAME: &str = "Our Tour";
const COMPANY_NAME_LETTERS: usize = 5;
const LETTERS: u64 = 26;
pub(crate) const COMPANY_NOTE: &str = "Welcome";
/// The coins the bot pays into the company and takes out again, hundredths.
const TREASURY_COINS: u64 = 100;
/// The daily withdrawal limit the bot sets, hundredths (retail: 100 and 0).
const WITHDRAWAL_LIMIT: u64 = 100;
/// The hour the bot lets the sieges start (retail: 18).
const SIEGE_HOUR: f32 = 18.0;
/// The companies of one page of a list (retail: 20 in every list call).
const COMPANIES_PER_PAGE: u16 = 20;

/// The travel to a house is over this near the house, m.
const HOUSE_ARRIVAL_M: f32 = 150.0;
/// The longest wait for it, ms: the channel and the loading screen.
const HOUSE_ARRIVAL_MS: u64 = 60_000;
/// The game mode whose queue the bot joins and leaves.
const QUEUED_MODE: &str = "Arena3v3";
/// The bait the bot puts on (Observed: a retail 2309 names it).
const BAIT: &str = "BaitFreshFireflyT3";
/// The tradeskill of a fishing pole.
const FISHING: &str = "Fishing";
/// The currency of the player-against-player track (`pvpCurrencyId`).
const TRACK_CURRENCY: &str = "AzothSalt_Currency";
/// The progression whose rank and points are the place on that track (CRC-32 2001662686 in
/// `pvptrack.luac`).
const TRACK_PROGRESSION: &str = "PvP_XP";

/// The two boards of Brightwood that show the territory and its war
/// (CAP-0089 1793942736061 ms): the level id, the place of the player, the interaction kind and
/// the name of each.
const TERRITORY_BOARD: LevelObject = LevelObject {
    id: u64::from_le_bytes([0x3f, 0x53, 0x69, 0x0d, 0x99, 0x05, 0x7a, 0x12]),
    place: [9547.33, 6409.58],
    kind: 55,
    name: "@ui_territory_board_territory_planning",
};
const WAR_BOARD: LevelObject = LevelObject {
    id: u64::from_le_bytes([0xf7, 0x50, 0x49, 0xff, 0x18, 0x02, 0x72, 0xed]),
    place: [9540.26, 6398.01],
    kind: 61,
    name: "@ui_territory_board_war",
};
/// The planning board and the governor desk of the town of territory 14 (CAP-0089
/// 1793943093445 ms).
const DESK_BOARD: LevelObject = LevelObject {
    id: u64::from_le_bytes([0xa7, 0xa2, 0x6a, 0xa5, 0x9e, 0x6c, 0x59, 0x12]),
    place: [10_890.0, 7_847.96],
    ..TERRITORY_BOARD
};
pub(crate) const GOVERNOR_DESK: LevelObject = LevelObject {
    id: u64::from_le_bytes([0x77, 0xa2, 0xaa, 0xac, 0x9e, 0x6c, 0xc1, 0xaf]),
    place: [10_889.37, 7_851.14],
    kind: 54,
    name: "@ui_governorsdesk",
};
pub(crate) const DESK_TERRITORY: u16 = 14;
/// The recipe of the use of a governor desk.
pub(crate) const DESK_RECIPE: &str = "governor_desk";
/// The first page of the war signup list (the retail opening of `war_board` asks for it).
const FIRST_PAGE: u32 = 1;
/// A lore note of Everfall (`20261004-195344-677` 1791139460001 ms, and one more ledger). It has
/// one kind while it is not in the journal and another one after that.
const LORE_TO_TAKE: LevelObject = LevelObject {
    id: u64::from_le_bytes([0x0b, 0xe6, 0x92, 0x18, 0x88, 0xd1, 0x42, 0x23]),
    place: [8711.35, 5313.82],
    kind: 50,
    name: "@04_Everfall_Title_11_01",
};
const LORE_TO_READ: LevelObject = LevelObject {
    kind: 47,
    ..LORE_TO_TAKE
};
/// The horse trader of `Mount-quest` 1789833474871 ms, its offer and what it cost there,
/// hundredths of a coin.
const HORSE_TRADER: LevelObject = LevelObject {
    id: u64::from_le_bytes([0x23, 0xca, 0x6f, 0x27, 0x55, 0xa1, 0x12, 0x07]),
    place: [8952.55, 5227.04],
    kind: 85,
    name: "@9401_Horse",
};
const HORSE_OFFER: u32 = 0x87c0_53c5;
const HORSE_PRICE: u64 = 1_000_000;
/// An area that retail clients say they left at this place (CAP-0130 1793847739756 ms; 35 calls
/// of 30 ledgers), with the facet target of its component and its territory.
const LEFT_AREA: u64 = u64::from_le_bytes([0x0b, 0x56, 0xc4, 0xaa, 0x8d, 0xf1, 0x0d, 0xa0]);
const LEFT_AREA_TARGET: u64 = 0xefbe_1336_18bc_0485;
const LEFT_AREA_TERRITORY: u16 = 0x2337;
const LEFT_AREA_PLACE: [f32; 2] = [9134.94, 2799.69];
/// A territory that retail clients say they entered at this place (`12a_msq_12_camptutorial`
/// 1790519883421 ms; 3 ledgers).
const ENTERED_TERRITORY: u16 = 0x2329;
const ENTERED_PLACE: [f32; 2] = [7597.62, 3897.08];

/// How far the bot goes for a stop at a place, and how near counts as there, m.
const MOST_WAY_M: f32 = 1_500.0;
const NEAR_PLACE_M: f32 = 25.0;
const ARRIVE_M: f32 = 1.5;
/// Flat ground where the recorded moves run free, east and north, m: the way map has no wall, edge
/// or water from it to 62 m north, 36 m west and 8 m east (live 2026-12-26 05:39:50 UTC: at the
/// town's shrine a bot ran against a wall for 10 s, and the stop rule ended the session).
const OPEN_GROUND: [f32; 2] = [7181.0, 3793.0];
const OPEN_GROUND_NEAR_M: f32 = 3.0;
/// How near the bot goes to the floor it stood on before it plays an act, m.
const FLOOR_ARRIVE_M: f32 = 0.3;
/// How far ahead its goal is on that walk, m: near enough for the bot to go there with no search.
const STRAIGHT_M: f32 = 2.5;
/// How long it tries, ms: shorter than the stop rule waits.
const OFF_A_THING_MS: u64 = 5_000;
/// How long after its last step a stop still counts as going on, ms: longer than a recipe plays
/// (live 2026-12-26 02:22:48 UTC: the wardrobe put a helmet on again 0.3 s after the tour took it
/// off).
const ACTING_MS: u64 = 5_000;
/// The recipe that walks on straight.
const WALK_RECIPE: &str = "walk_forward";
/// The pool of the retail swim capture (`Swimming-53e93f2e030af49a` 83.0 to 103.0 s): its bank,
/// the place in the water where the player came down, the far side it swam to, the edge where
/// it climbed out and the place behind the edge; east and north, m.
const POOL_BANK: [f32; 2] = [2331.3, 4288.3];
const POOL_WATER: [f32; 2] = [2327.2, 4284.4];
const POOL_FAR_SIDE: [f32; 2] = [2318.0, 4281.0];
const POOL_EDGE: [f32; 2] = [2326.8, 4292.2];
const POOL_BEHIND_EDGE: [f32; 2] = [2321.0, 4291.2];
/// The height of a player who swims in it, m (Observed: 38.59 in the middle, 38.53 at the edge),
/// how far the bot's may be from it, and how much higher the land is (Observed: 40.50).
const POOL_HEIGHT_M: f32 = 38.59;
const SWIM_TOLERANCE_M: f32 = 0.3;
const CLIMB_M: f32 = 1.5;
/// How long the bot swims, ms, and how far it must come, m (Observed: 2 to 3 m a second).
const SWIM_MS: u64 = 4_000;
const SWIM_M: f32 = 4.0;
/// The time the walk into the water takes, ms.
const INTO_WATER_MS: u64 = 1_500;
/// The ledge of a retail fall (`gather_node_20260912_233949` 631.4 to 633.0 s: the player ran
/// off it at height 74.5 and landed at 62.2, and the 3601 of the fall took 302.7 of its
/// health, 2.9 %): the place before it and the foot, east and north, m.
const LEDGE_TOP: [f32; 2] = [7081.6, 2488.1];
const LEDGE_FOOT: [f32; 2] = [7071.0, 2499.9];
/// How long the bot walks to go over it, ms, and how much lower it must be then, m.
const LEDGE_WALK_MS: u64 = 3_500;
const LEDGE_DROP_M: f32 = 11.0;
/// The longest wait for the loss of health after it, ms.
const FALL_RESULT_MS: u64 = 10_000;
/// The longest wait for the result of an act, ms (Observed: 30 to 70 ms after each of these calls).
const RESULT_MS: u64 = 10_000;
/// The season of the client data, its first reward and that reward's index: the reward of level
/// 0, which needs no season experience (`JavelinData_SeasonPassData_Season10`; Observed: a
/// player took it at 756.2 s of `3v3-dca09bb2aac4aa87`).
const SEASON: &str = "Season10";
const SEASON_REWARD: &str = "S10_BattlePass_Free_00";
const SEASON_REWARD_INDEX: usize = 0;
/// The task and the wild flag of a stamp that uses a wild stamp (Observed in each of the retail
/// 5645 bodies whose stamp became a wild one: the task 0, the row, the column, 1).
const WILD_TASK: u8 = 0;
const WILD_STAMP: u8 = 1;
/// The recipes of the way into an own house and out of it, and the interaction kind and the name
/// of the way in (proof in the recipes).
const HOUSE_ENTER_RECIPE: &str = "house_enter";
const HOUSE_LEAVE_RECIPE: &str = "house_leave";
const HOUSE_ENTER_KIND: u8 = 58;
const HOUSE_NAME: &str = "@ui_housing";
/// The client item index of the first and the last row of the housing item tables.
const HOUSE_ITEMS: std::ops::RangeInclusive<u32> = 45_539..=46_639;
const NO_HOUSE_ITEM: &str = "the bag has no such housing item";
/// The client item indexes of the housing items with a `HousingStatusEffect`: the trophies.
const TROPHIES: [std::ops::RangeInclusive<u32>; 6] = [
    45_776..=45_835,
    46_601..=46_601,
    46_608..=46_609,
    46_614..=46_616,
    46_620..=46_620,
    46_622..=46_622,
];
/// Two places of furniture on the floor of the two types of house where retail players placed
/// some, in the frame of the house: 27.20 and 39.10 s of `furniture-a53abde9112ed32a`, 248.96 and
/// 259.56 s of `20261010-125035-658-1c978e6f6f069083`. That a house of the same type in another
/// town has the same floor is Inferred.
const FLOOR_PLACES: [(&str, [ItemPlacement; 2]); 2] = [
    (
        "HouseTypeTier1",
        [
            floor_place([-0.255_859, -1.217_041, 5.754_593], [0.967_460, 0.255_766]),
            floor_place([-2.019_531, 1.572_998, 5.753_906], [0.977_553, 0.212_956]),
        ],
    ),
    (
        "HouseTypeTier4",
        [
            floor_place([-3.539_551, 2.041_504, -0.190_262], [0.933_592, -0.359_458]),
            floor_place([-4.918_457, 3.583_008, -0.189_728], [0.933_592, -0.359_458]),
        ],
    ),
];

/// A placement at `position` that turns around the vertical axis by the quaternion's `turn` (z
/// and w).
const fn floor_place(position: [f32; 3], turn: [f32; 2]) -> ItemPlacement {
    let [z, w] = turn;
    ItemPlacement {
        position,
        rotation: [0.0, 0.0, z, w],
    }
}

/// An object of the level that a retail player used.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LevelObject {
    id: u64,
    /// Where the player stood, east and north, m.
    place: [f32; 2],
    /// The interaction kind and name.
    kind: u8,
    name: &'static str,
}

/// The stops, in the order the bot does them.
const STOPS: &[Stop] = &[
    Stop {
        name: "emote",
        at: At::Anywhere,
        acts: &[wave],
    },
    Stop {
        name: "moves",
        at: At::Open,
        acts: &[
            |_, _| Ok(play("stand", Vec::new())),
            |_, _| Ok(play("sprint", Vec::new())),
            |_, _| Ok(play("jump", Vec::new())),
            |_, _| Ok(play("walk_left", Vec::new())),
            |_, _| Ok(play("walk_right", Vec::new())),
            |_, _| Ok(play("walk_back", Vec::new())),
            |_, _| Ok(play("walk_back_left", Vec::new())),
            |_, _| Ok(play("walk_back_right", Vec::new())),
            |_, _| Ok(play("walk_forward_left", Vec::new())),
            |_, _| Ok(play("walk_forward_right", Vec::new())),
            crouch,
            crouch,
            |_, _| Ok(play("turn_and_look", Vec::new())),
            |_, _| Ok(play("sheathe_and_draw", Vec::new())),
        ],
    },
    Stop {
        name: "waypoint",
        at: At::Anywhere,
        acts: &[waypoint],
    },
    Stop {
        name: "mount",
        at: At::Anywhere,
        acts: &[mount_pick, mount_rename, mount_dye],
    },
    Stop {
        name: "store",
        at: At::Anywhere,
        acts: &[store_open, store_buy, |_, _| {
            Ok(play("store_close", Vec::new()))
        }],
    },
    Stop {
        name: "look",
        at: At::Anywhere,
        acts: &[skin_on, skin_hide, skin_show, worn_dye, skin_off, barber],
    },
    Stop {
        name: "gear",
        at: At::Anywhere,
        acts: &[take_off, wear_again, swap_weapons],
    },
    Stop {
        name: "loadout",
        at: At::Anywhere,
        acts: &[
            loadout_save,
            loadout_rename,
            loadout_leave,
            take_off,
            loadout_put,
            loadout_use,
            loadout_leave_all,
            loadout_clear,
        ],
    },
    Stop {
        name: "item lock",
        at: At::Anywhere,
        acts: &[take_off, lock_item, unlock_item, wear_again],
    },
    Stop {
        name: "gear score",
        at: At::Anywhere,
        acts: &[take_off, gear_upgrade, wear_again],
    },
    Stop {
        name: "gem",
        at: At::Anywhere,
        acts: &[charm, |_, _| Ok(play("charm_clear", Vec::new()))],
    },
    Stop {
        name: "drop",
        at: At::Anywhere,
        acts: &[drop_stack, drop_worn, drop_class],
    },
    Stop {
        name: "salvage",
        at: At::Anywhere,
        acts: &[salvage, salvage_slots, salvage_class],
    },
    Stop {
        name: "repair item",
        at: At::Anywhere,
        acts: &[take_off_damaged, repair_item, wear_again],
    },
    Stop {
        name: "repair kit",
        at: At::Anywhere,
        acts: &[take_off_for_kit, repair_kit, wear_again],
    },
    Stop {
        name: "repair class",
        at: At::Anywhere,
        acts: &[take_off_damaged, repair_class, wear_again],
    },
    Stop {
        name: "repair worn",
        at: At::Anywhere,
        acts: &[repair_worn],
    },
    Stop {
        name: "standing",
        at: At::Anywhere,
        acts: &[standing_point],
    },
    Stop {
        name: "storage",
        at: At::Counter(Counter::Service(ServiceKind::Storage)),
        acts: &[
            store,
            take_back,
            store_class,
            take_class_back,
            store_worn,
            wear_stored,
            other_storage,
        ],
    },
    Stop {
        name: "trading post",
        at: At::Counter(Counter::TradingPost),
        acts: &[read_contracts, post_order, own_contracts, cancel_order],
    },
    Stop {
        name: "pvp flag",
        at: At::Anywhere,
        acts: &[pvp_flag, pvp_flag],
    },
    Stop {
        name: "camp",
        at: At::Anywhere,
        acts: &[place_camp, camp_edit, camp_skin, camp_cancel],
    },
    Stop {
        name: "company",
        at: At::Anywhere,
        acts: &[
            company_name_check,
            company_create,
            company_refresh,
            company_message,
            company_crest,
            company_new_name_check,
            company_rename,
            company_limit,
            company_siege_window,
            company_list_name,
            company_list_members,
            company_list_claims,
            company_deposit,
            company_withdraw,
            company_leave,
        ],
    },
    Stop {
        name: "house",
        at: At::HouseOwner,
        acts: &[
            house_residents,
            house_taxes_due,
            house_pay_taxes,
            house_travel,
            house_arrived,
            house_travel_reset,
        ],
    },
    Stop {
        name: "faction board",
        at: At::Counter(Counter::Service(ServiceKind::FactionBoard)),
        acts: &[pvp_mission],
    },
    Stop {
        name: "reward track",
        at: At::Anywhere,
        acts: &[track_reward, track_reset],
    },
    Stop {
        name: "queue",
        at: At::Anywhere,
        acts: &[queue_join, queue_role, queue_seen, queue_leave],
    },
    Stop {
        name: "queue role",
        at: At::Anywhere,
        acts: &[queue_join, |_, _| Ok(play("queue_role_cancel", Vec::new()))],
    },
    Stop {
        name: "every queue",
        at: At::Anywhere,
        acts: &[queue_join, queue_role, queue_seen, |_, _| {
            Ok(play("queue_leave_all", Vec::new()))
        }],
    },
    Stop {
        name: "bait",
        at: At::Anywhere,
        acts: &[pole_out, bait, pole_away, pole_gone],
    },
    Stop {
        name: "music",
        at: At::WithInstrument,
        acts: &[
            song_create,
            song_pick,
            song_sheet,
            song_start,
            song_abort,
            song_leave,
        ],
    },
    Stop {
        name: "territory boards",
        at: At::Place(TERRITORY_BOARD.place),
        acts: &[territory_board, war_board],
    },
    Stop {
        name: "governor desk",
        at: At::Place(DESK_BOARD.place),
        acts: &[
            desk_board,
            governor_desk,
            governor::upkeep_pay,
            governor::desk_leave,
        ],
    },
    Stop {
        name: "war declaration",
        at: At::Anywhere,
        acts: &[
            governor::war_declare,
            governor::war_answered,
            governor::war_declare_again,
            governor::war_declared,
        ],
    },
    Stop {
        name: "war sign-up",
        at: At::Anywhere,
        acts: &[war_leave, war_left, war_join_again, war_joined],
    },
    Stop {
        name: "war army",
        at: At::Anywhere,
        acts: &[
            |_, _| Ok(play("war_roster", vec![signup_page()])),
            army::roster_add,
            army::roster_added,
            army::roster_officer,
            army::roster_member,
            army::roster_move,
            army::roster_swap,
            army::roster_remove,
            army::roster_fill,
            army::roster_backfill,
            army::roster_add,
            army::roster_added,
            army::roster_kick,
        ],
    },
    Stop {
        name: "lore",
        at: At::Place(LORE_TO_TAKE.place),
        acts: &[
            |scene, _| use_level_object(scene, "add_to_journal", LORE_TO_TAKE, Vec::new()),
            |scene, _| use_level_object(scene, "read_lore", LORE_TO_READ, Vec::new()),
        ],
    },
    Stop {
        name: "horse trader",
        at: At::Place(HORSE_TRADER.place),
        acts: &[buy_horse],
    },
    Stop {
        name: "left area",
        at: At::Place(LEFT_AREA_PLACE),
        acts: &[leave_area],
    },
    Stop {
        name: "entered territory",
        at: At::Place(ENTERED_PLACE),
        acts: &[enter_territory],
    },
    Stop {
        name: "title",
        at: At::Anywhere,
        acts: &[
            titles_ask,
            |_, _| Ok(play("titles_seen", Vec::new())),
            title_set,
            title_seen,
            pronoun,
        ],
    },
    Stop {
        name: "deeds",
        at: At::Anywhere,
        acts: &[
            |_, _| Ok(play("deeds_summary", Vec::new())),
            |_, _| Ok(play("deeds_pending", Vec::new())),
            |_, _| Ok(play("deeds_clear", Vec::new())),
            |_, _| Ok(play("deeds_category", Vec::new())),
            |_, _| Ok(play("milestone", Vec::new())),
        ],
    },
    Stop {
        name: "chat typing",
        at: At::Anywhere,
        acts: &[|_, _| Ok(play("chatting", Vec::new()))],
    },
    Stop {
        name: "ride",
        at: At::Anywhere,
        acts: &[ride, ride_seen, |_, _| {
            Ok(play("mount_dismiss", Vec::new()))
        }],
    },
    Stop {
        name: "mastery respec",
        at: At::Anywhere,
        acts: &[respec_mastery, mastery_seen],
    },
    Stop {
        name: "attribute respec",
        at: At::Anywhere,
        acts: &[respec_attributes, attributes_seen],
    },
    Stop {
        name: "season reward",
        at: At::Anywhere,
        acts: &[season_reward, season_reward_seen],
    },
    Stop {
        name: "season stamp",
        at: At::Anywhere,
        acts: &[season_stamp, season_stamp_seen],
    },
    Stop {
        name: "season reroll",
        at: At::Anywhere,
        acts: &[season_reroll, season_reroll_seen],
    },
    Stop {
        name: "season card",
        at: At::Anywhere,
        acts: &[season_card, season_card_seen],
    },
    Stop {
        name: "furniture",
        at: At::InHouse(Some(is_furniture)),
        acts: &[
            furniture_place,
            placed_seen,
            furniture_move,
            furniture_remove,
            removed_seen,
        ],
    },
    Stop {
        name: "trophy",
        at: At::InHouse(Some(is_trophy)),
        acts: &[trophy_place, placed_seen, house_strip],
    },
    Stop {
        name: "refine smelting",
        at: At::Refinery("smelting"),
        acts: &[seen_on_the_way],
    },
    Stop {
        name: "refine masonry",
        at: At::Refinery("masonry"),
        acts: &[seen_on_the_way],
    },
    Stop {
        name: "refine tanning",
        at: At::Refinery("tanning"),
        acts: &[seen_on_the_way],
    },
    Stop {
        name: "refine carpentry",
        at: At::Refinery("carpentry"),
        acts: &[seen_on_the_way],
    },
    Stop {
        name: "refine weaving",
        at: At::Refinery("weaving"),
        acts: &[seen_on_the_way],
    },
    Stop {
        name: "effect token",
        at: At::Anywhere,
        acts: &[token_use],
    },
    Stop {
        name: "quest from recipe",
        at: At::RecipeQuest,
        acts: &[seen_on_the_way],
    },
    Stop {
        name: "swim",
        at: At::Place(POOL_BANK),
        acts: &[
            into_water, swim, swim_seen, swim_dash, to_edge, climb_out, climb_seen,
        ],
    },
    Stop {
        name: "fall",
        at: At::Place(LEDGE_TOP),
        acts: &[to_ledge, over_ledge, fall_seen],
    },
    Stop {
        name: "quest abandon",
        at: At::Anywhere,
        acts: &[quest_reset, quest_abandon],
    },
    Stop {
        name: "house end",
        at: At::InHouse(None),
        acts: &[house_abandon, house_gone],
    },
];

/// The way to the stop ends with its result: the craft of a refinery, the quest of a recipe.
fn seen_on_the_way(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(Doing::Seen)
}

/// The play of `recipe` with the bot's own values `fills`.
pub(crate) fn play(recipe: &'static str, fills: Vec<(u64, Fill)>) -> Doing {
    Doing::Play(Act {
        recipe,
        choices: Choices {
            fills,
            ..Choices::default()
        },
        toward: None,
    })
}

/// The play of `recipe` toward `to` for `hold_ms`.
fn move_on(recipe: &'static str, to: [f32; 2], hold_ms: Option<u64>) -> Doing {
    Doing::Play(Act {
        recipe,
        choices: Choices::default(),
        toward: Some((to, hold_ms)),
    })
}

/// A new id of a request; the answer repeats it.
pub(crate) fn request_id(scene: &Scene<'_>) -> Result<[u8; RAW_ID_LEN], String> {
    let mut rng = Rng::new(own_entity(scene)? ^ scene.now_ms);
    let mut id = [0; RAW_ID_LEN];
    for half in id.chunks_mut(size_of::<u64>()) {
        half.copy_from_slice(&rng.next().to_be_bytes());
    }
    Ok(id)
}

pub(crate) fn own_id(scene: &Scene<'_>) -> Result<[u8; RAW_ID_LEN], String> {
    scene
        .world
        .holdings()
        .own_id()
        .ok_or_else(|| "the own entity is not known".to_owned())
}

fn own_entity(scene: &Scene<'_>) -> Result<u64, String> {
    own_id(scene).map(|id| facet_of_raw_id(&id))
}

/// The own place, m.
pub(crate) fn own_place(scene: &Scene<'_>) -> Result<[f32; 3], String> {
    scene
        .world
        .own_place()
        .map(|place| [place.x, place.y, place.z()])
        .ok_or_else(|| "the own place is not known".to_owned())
}

/// The first stack of the bag that `wanted` takes, with its bag slot.
pub(crate) fn bag_stack<'a>(
    scene: &Scene<'a>,
    wanted: impl Fn(&ItemRecord) -> bool,
) -> Option<(u32, &'a ItemRecord)> {
    scene
        .world
        .bag()
        .iter()
        .enumerate()
        .find(|(_, item)| item.quantity > 0 && wanted(item))
        .and_then(|(at, item)| Some((u32::try_from(at).ok()?, item)))
}

fn wave(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(Doing::Play(Act {
        recipe: "emote",
        choices: Choices {
            emote: Some(lowercase_crc32(WAVE)),
            // The chat line holds the localized text of the emote.
            left_out: vec![SEND_CHAT_MESSAGE_TYPE_INDEX],
            ..Choices::default()
        },
        toward: None,
    }))
}

fn waypoint(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let [x, y, z] = own_place(scene)?;
    let marker = Fill::Place([x + WAYPOINT_EAST_M, y, z]);
    Ok(play("waypoint", vec![(SET_WAYPOINT_TYPE_INDEX, marker)]))
}

fn own_mount(scene: &Scene<'_>) -> Result<u32, String> {
    let mount = scene.world.own_mount();
    mount.ok_or_else(|| "the bot has no mount".to_owned())
}

fn mount_pick(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let mount = Fill::Mount(own_mount(scene)?);
    Ok(play("mount_pick", vec![(CHANGE_MOUNT_TYPE_INDEX, mount)]))
}

fn mount_rename(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let name = Fill::MountName {
        mount: own_mount(scene)?,
        name: MOUNT_NAME.to_owned(),
    };
    Ok(play("mount_rename", vec![(RENAME_MOUNT_TYPE_INDEX, name)]))
}

fn take_off(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    take_off_armor(scene, notes, |_, _| true, "the bot wears no armor")
}

/// Puts the first worn armor whose slot `wanted` takes into the bag, or fails with `missing`.
fn take_off_armor(
    scene: &Scene<'_>,
    notes: &mut Notes,
    wanted: impl Fn(u32, &ItemRecord) -> bool,
    missing: &str,
) -> Result<Doing, String> {
    if scene.world.bag_full() {
        return Err("the bag is full".to_owned());
    }
    let (slot, item) = ARMOR_SLOTS
        .into_iter()
        .filter_map(|slot| Some((slot, scene.world.worn(slot)?)))
        .find(|(slot, item)| wanted(*slot, item))
        .ok_or(missing)?;
    notes.taken_off = Some((slot, item.instance));
    Ok(play(
        UNEQUIP_RECIPE,
        vec![errand::take_off(slot, item.quantity)],
    ))
}

fn wear_again(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (equip_slot, instance) = notes.taken_off.ok_or("the bot took nothing off")?;
    let (bag_slot, item) = bag_stack(scene, |item| item.instance == instance)
        .ok_or("the item the bot took off is not in the bag")?;
    let equip = Fill::Equip {
        bag_slot,
        equip_slot,
        quantity: item.quantity,
        instance,
    };
    Ok(play("equip_item", vec![(EQUIP_ITEM_TYPE_INDEX, equip)]))
}

/// Fails while the bot has no repair parts or no coins: the client then sends no repair.
fn may_pay_repair(scene: &Scene<'_>) -> Result<(), String> {
    if scene.world.repair_parts() == (0, 0) {
        Err("the bot has no repair parts".to_owned())
    } else if scene.world.coins() == 0 {
        Err("the bot has no coins".to_owned())
    } else {
        Ok(())
    }
}

/// Whether play damaged the worn item in paperdoll slot `slot`.
fn is_damaged(scene: &Scene<'_>, slot: u32) -> bool {
    let durability = scene.world.worn_durability(slot);
    durability.is_some_and(|(now, full)| now < full)
}

/// Puts a worn armor that play damaged into the bag: retail names only bag items in the item
/// calls of this component (2549, 26 of 26 bodies).
fn take_off_damaged(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    may_pay_repair(scene)?;
    let damaged = |slot, _: &ItemRecord| is_damaged(scene, slot);
    take_off_armor(scene, notes, damaged, "no worn armor is damaged yet")
}

/// Puts a damaged worn armor into the bag whose tier has a repair kit there: a kit repairs an
/// item of its own tier (the client's check `FUN_142eb1190`).
fn take_off_for_kit(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let items = notes
        .items
        .clone()
        .ok_or("the bot has no item table with the tiers")?;
    let fits = |slot, item: &ItemRecord| {
        let tier = items.gear.get(&item.item_index).map(|gear| gear.tier);
        is_damaged(scene, slot) && scene.world.repair_kits().any(|(kit, _)| Some(kit) == tier)
    };
    take_off_armor(
        scene,
        notes,
        fits,
        "no worn armor is damaged and has a repair kit of its tier in the bag",
    )
}

/// The repair `recipe` of the item the bot took off.
fn repair_taken_off(
    scene: &Scene<'_>,
    notes: &Notes,
    recipe: &'static str,
) -> Result<Doing, String> {
    let item = Fill::RepairItem(taken_off_item(scene, notes)?);
    Ok(play(recipe, vec![(INITIATE_REPAIR_TYPE_INDEX, item)]))
}

/// The bag item that the bot took off, as an item call names it.
fn taken_off_item(scene: &Scene<'_>, notes: &Notes) -> Result<ItemRef, String> {
    let (_, instance) = notes.taken_off.ok_or("the bot took nothing off")?;
    let (slot, _) = bag_stack(scene, |item| item.instance == instance)
        .ok_or("the item the bot took off is not in the bag")?;
    Ok(ItemRef {
        location: LOCATION_BAG,
        slot,
        instance,
        extra: NO_EXTRA,
    })
}

fn repair_item(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    repair_taken_off(scene, notes, "repair_item")
}

fn repair_kit(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    repair_taken_off(scene, notes, "repair_kit")
}

/// The repair of the bag's armor: the item the bot took off is one.
fn repair_class(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let class = Fill::ItemClass(ARMOR_CLASS);
    Ok(play(
        "repair_class",
        vec![(REPAIR_ALL_ITEM_CLASS_TYPE_INDEX, class)],
    ))
}

fn repair_worn(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    may_pay_repair(scene)?;
    if scene.world.worn_damage() == 0 {
        return Err("no worn item is damaged yet".to_owned());
    }
    Ok(play("repair_all", Vec::new()))
}

fn swap_weapons(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let worn = |slot| {
        let item = scene.world.worn(slot).map(|item| item.instance);
        item.ok_or("the bot does not wear two weapons")
    };
    let [first, second] = WEAPON_SLOTS;
    let swap = Fill::Swap {
        slots: WEAPON_SLOTS,
        instances: [worn(first)?, worn(second)?],
    };
    Ok(play("swap_items", vec![(SWAP_ITEMS_TYPE_INDEX, swap)]))
}

fn loadout_save(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let saved = (SAVE_PAPERDOLL_TO_LOADOUT_TYPE_INDEX, Fill::Loadout(LOADOUT));
    Ok(play("loadout_save", vec![saved]))
}

fn loadout_rename(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let name = Fill::LoadoutName {
        loadout: LOADOUT,
        name: LOADOUT_NAME.to_owned(),
    };
    Ok(play(
        "loadout_rename",
        vec![(RENAME_LOADOUT_TYPE_INDEX, name)],
    ))
}

fn loadout_use(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let worn = (SWITCH_TO_LOADOUT_TYPE_INDEX, Fill::Loadout(LOADOUT));
    Ok(play("loadout_use", vec![worn]))
}

fn loadout_clear(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let cleared = (
        REMOVE_ALL_ITEMS_FROM_LOADOUT_TYPE_INDEX,
        Fill::Loadout(LOADOUT),
    );
    Ok(play("loadout_clear", vec![cleared]))
}

/// The first worn armor slot, the one [`take_off`] empties, with the item's key in the gear set
/// [`LOADOUT`].
fn loadout_armor(scene: &Scene<'_>, slots: &[u32]) -> Result<(u32, u16), String> {
    slots
        .iter()
        .find_map(|slot| Some((*slot, scene.world.holdings().loadout_key(LOADOUT, *slot)?)))
        .ok_or_else(|| "the gear set holds no armor".to_owned())
}

fn loadout_leave(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let worn: Vec<u32> = ARMOR_SLOTS
        .into_iter()
        .filter(|slot| scene.world.worn(*slot).is_some())
        .take(1)
        .collect();
    let (slot, key) = loadout_armor(scene, &worn)?;
    let leave = Fill::LoadoutLeave {
        loadout: LOADOUT,
        key,
        slot,
    };
    Ok(play(
        "loadout_remove",
        vec![(REMOVE_ITEM_FROM_LOADOUT_TYPE_INDEX, leave)],
    ))
}

/// Puts the armor the bot took off into the gear set from the bag.
fn loadout_put(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (slot, _) = notes.taken_off.ok_or("the bot took nothing off")?;
    let put = Fill::LoadoutItem {
        item: taken_off_item(scene, notes)?,
        slot,
        loadouts: vec![LOADOUT],
    };
    Ok(play(
        "loadout_add",
        vec![(ADD_ITEM_TO_LOADOUTS_TYPE_INDEX, put)],
    ))
}

fn loadout_leave_all(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let (_, key) = loadout_armor(scene, &ARMOR_SLOTS)?;
    Ok(play(
        "loadout_remove_all",
        vec![(
            REMOVE_ITEM_FROM_ALL_LOADOUTS_TYPE_INDEX,
            Fill::OwnedKey(key),
        )],
    ))
}

fn set_lock(scene: &Scene<'_>, notes: &Notes, locked: bool) -> Result<Doing, String> {
    let lock = Fill::Lock {
        item: taken_off_item(scene, notes)?,
        locked,
    };
    Ok(play("item_lock", vec![(SET_LOCK_STATE_TYPE_INDEX, lock)]))
}

fn lock_item(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    set_lock(scene, notes, true)
}

fn unlock_item(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    set_lock(scene, notes, false)
}

/// Takes a reward of the player-against-player track: one the bot can pay, of a stage that it
/// took none of.
fn track_reward(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let (_, salt) = scene.world.progression(TRACK_CURRENCY);
    let cost_of = |reward: u32| {
        let mut rewards = guide.track_rewards.iter();
        rewards
            .find(|(id, _)| lowercase_crc32(id) == reward)
            .map(|(_, cost)| *cost)
    };
    let (slot, item, cost) = scene
        .world
        .holdings()
        .reward_track()
        .open_rewards()
        .filter_map(|(slot, item)| Some((slot, item, cost_of(item)?)))
        .find(|(_, _, cost)| u64::from(*cost) <= salt)
        .ok_or("the track offers no reward that the bot can pay")?;
    Ok(play(
        "track_reward",
        vec![(
            PURCHASE_REWARD_TYPE_INDEX,
            Fill::TrackReward { slot, item, cost },
        )],
    ))
}

/// Starts the next player-against-player track once the points of this one are full, as the
/// `NextTrack` button does (`pvptrack.luac` line 414).
fn track_reset(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let (rank, points) = scene.world.progression(TRACK_PROGRESSION);
    let full = guide
        .track_points
        .get(&rank)
        .ok_or_else(|| format!("the guide has no track of rank {rank}"))?;
    if points < *full {
        return Err(format!("the track has {points} of {full} points"));
    }
    Ok(play("track_reset", Vec::new()))
}

/// Raises the item the bot took off by one gear score.
fn gear_upgrade(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let item = taken_off_item(scene, notes)?;
    let items = item_table(notes)?;
    let (_, own) = bag_stack(scene, |own| own.instance == item.instance)
        .ok_or("the item the bot took off is not in the bag")?;
    let price = items
        .score_upgrades
        .get(&own.gear_score)
        .ok_or("the gear score of the armor is not one a player can raise")?;
    let (_, points) = scene.world.progression(&price.currency);
    if points < price.quantity {
        return Err(format!("the bot has too few {}", price.currency));
    }
    let from = u16::try_from(own.gear_score).map_err(|error| error.to_string())?;
    let upgrade = Fill::GearScore {
        item,
        from,
        to: from + 1,
    };
    Ok(play(
        "gear_upgrade",
        vec![(UPGRADE_GEAR_SCORE_TYPE_INDEX, upgrade)],
    ))
}

/// Gives up the last mission of the journal: a quest of the story stays.
fn quest_abandon(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    const NO_MISSION: u32 = 0;
    let mission = scene
        .world
        .own_objectives()
        .iter()
        .rfind(|record| record.mission != NO_MISSION)
        .ok_or("the journal has no mission to give up")?;
    Ok(play(
        "quest_abandon",
        vec![(
            ABANDON_SINGLE_OBJECTIVE_TYPE_INDEX,
            Fill::MissionInstance(mission.instance),
        )],
    ))
}

/// Starts again the newest quest of the journal that the player cannot give up, but none of the
/// main story. The journal shows the reset button only where it shows no abandon button
/// (`journal/objective.luac`); Inferred: `CanBeAbandoned` false, as for the retail reset of
/// `factionintro_covenant_02` (`Hive_join_yellow_faction_quest` 1782053712409 ms).
fn quest_reset(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let quest = scene
        .world
        .own_objectives()
        .iter()
        .rfind(|record| {
            guide
                .objective_of_crc(record.objective)
                .is_some_and(|quest| {
                    quest.can_be_abandoned == Some(false) && quest.kind != MAIN_STORY_KIND
                })
        })
        .ok_or("the journal has no quest to start again")?;
    Ok(play(
        "quest_reset",
        vec![(RESET_OBJECTIVE_TYPE_INDEX, Fill::QuestReset(quest.instance))],
    ))
}

/// Puts a skin of the account's collection on a worn armor.
fn skin_on(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let items = item_table(notes)?;
    let held = scene.world.holdings();
    let look = held.look().ok_or("the own look is not known")?;
    let (slot, skin) = held
        .skins()
        .iter()
        .find_map(|skin| {
            let known = items.armor_skins.get(skin)?;
            let (_, slot) = ArmorSlot::ALL
                .into_iter()
                .zip(ARMOR_SLOTS)
                .find(|(kind, _)| *kind == known.slot)?;
            let gendered = known.looks[usize::from(look.is_female())];
            let worn = scene.world.worn(slot)?;
            (worn.transmog != gendered && worn.transmog != *skin).then_some((slot, gendered))
        })
        .ok_or("the collection has no skin for a worn armor")?;
    notes.skinned = Some(slot);
    Ok(play(
        "skin_on",
        vec![(ENABLE_ITEM_SKIN_TYPE_INDEX, Fill::Skin { slot, skin })],
    ))
}

fn set_skin_hidden(notes: &Notes, hide: bool) -> Result<Doing, String> {
    let slot = notes.skinned.ok_or(NO_SKIN)?;
    let hidden = Fill::SkinHidden { slot, hide };
    Ok(play(
        "skin_hide",
        vec![(SET_HIDING_SKIN_ON_SLOT_TYPE_INDEX, hidden)],
    ))
}

fn skin_hide(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    set_skin_hidden(notes, true)
}

fn skin_show(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    set_skin_hidden(notes, false)
}

fn skin_off(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let slot = notes.skinned.ok_or(NO_SKIN)?;
    Ok(play(
        "skin_off",
        vec![(DISABLE_ITEM_SKIN_TYPE_INDEX, Fill::SkinOff(slot))],
    ))
}

/// Dyes the skin the bot put on with a dye of the bag: the call names every worn armor with its
/// colors.
fn worn_dye(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let slot = notes.skinned.ok_or(NO_SKIN)?;
    let items = item_table(notes)?;
    let (bag_slot, dye) = bag_stack(scene, |item| items.dyes.contains_key(&item.item_index))
        .ok_or("the bag has no dye")?;
    let color = items.dyes[&dye.item_index];
    let entries = ARMOR_SLOTS
        .into_iter()
        .filter_map(|at| {
            let worn = scene.world.worn(at)?;
            let skin = (worn.transmog != 0).then_some(worn.transmog);
            let mut dye = skin.map_or(worn.dye, |_| worn.transmog_dye);
            if at == slot {
                dye[0] = color;
            }
            Some(DyeEntry {
                slot: at,
                dye,
                skin,
            })
        })
        .collect();
    let dye = Fill::Dye {
        entries,
        bag_slots: vec![bag_slot],
    };
    Ok(play("worn_dye", vec![(PAPERDOLL_DYE_TYPE_INDEX, dye)]))
}

/// Gives the first channel of the own mount that takes a color another one.
fn mount_dye(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let mount = own_mount(scene)?;
    let items = item_table(notes)?;
    let off = items.undyed_channels.get(&mount).copied();
    let channel = off
        .unwrap_or_default()
        .iter()
        .position(|off| !off)
        .ok_or("the own mount takes no color")?;
    let mut dye = scene.world.holdings().mount_dye(mount);
    dye[channel] = items
        .mount_dyes
        .iter()
        .copied()
        .find(|color| *color != dye[channel])
        .ok_or("the item table has no mount dye")?;
    Ok(play(
        "mount_dye",
        vec![(MOUNT_DYE_TYPE_INDEX, Fill::MountDye { mount, dye })],
    ))
}

/// Changes the hairstyle for one token of the barber.
fn barber(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    /// The token of the barber.
    const TOKEN: &str = "Ent_Barbershop_Token";
    /// The first two hairstyles.
    const HAIRSTYLES: [u8; 2] = [0, 1];
    let held = scene.world.holdings();
    if held.entitlement(TOKEN) == 0 {
        return Err("the account has no token of the barber".to_owned());
    }
    let mut look = held.look().ok_or("the own look is not known")?;
    let [first, second] = HAIRSTYLES;
    look.hairstyle = if look.hairstyle == first {
        second
    } else {
        first
    };
    Ok(play(
        "barber",
        vec![(PURCHASE_APPEARANCE_CHANGE_TYPE_INDEX, Fill::Look(look))],
    ))
}

/// The purchase of the cheapest token of the store.
fn store_purchase(scene: &Scene<'_>) -> Result<Fill, String> {
    let held = scene.world.holdings();
    let store = scene.world.store()?;
    let (purchase, token) = store.token_purchase(held, request_id(scene)?)?;
    Ok(Fill::Purchase {
        purchase: Box::new(purchase),
        token,
    })
}

/// Opens the store when the bot can buy there.
fn store_open(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    store_purchase(scene)?;
    Ok(play("store_open", Vec::new()))
}

fn store_buy(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let purchase = store_purchase(scene)?;
    Ok(play(
        "store_buy",
        vec![(INITIALIZE_TRANSACTION_TYPE_INDEX, purchase)],
    ))
}

/// Spends a token that gives a status effect.
fn token_use(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    /// The tokens of the retail uses.
    const TOKENS: [&str; 4] = [
        "Ent_StatusEffect_Token_Weapon_1",
        "Ent_StatusEffect_Token_Proficiency_1",
        "Ent_StatusEffect_Token_Territory_1",
        "Ent_StatusEffect_Token_Gather_1",
    ];
    let held = scene.world.holdings();
    let token = TOKENS
        .into_iter()
        .find(|token| held.entitlement(token) > 0)
        .ok_or("the account has no token of a status effect")?;
    Ok(play(
        "token_use",
        vec![(REQUEST_TOKEN_DEBIT_TYPE_INDEX, Fill::Token(token))],
    ))
}

/// What the client's tables say of the items.
fn item_table(notes: &Notes) -> Result<Arc<PlayerBuilds>, String> {
    notes
        .items
        .clone()
        .ok_or_else(|| "the bot has no item table with the kinds of gear".to_owned())
}

/// The first gem or charm of the bag that a worn item has the empty perk for. Retail names both
/// items by their places alone.
fn charm(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let items = item_table(notes)?;
    let at_place = |location: u32, slot: u32| ItemRef {
        location,
        slot,
        instance: [0; RAW_ID_LEN],
        extra: NO_EXTRA,
    };
    let fit = (0..)
        .zip(scene.world.bag())
        .filter(|(_, item)| item.quantity > 0)
        .find_map(|(bag_slot, item)| {
            let empty = items.charms.get(&item.item_index)?;
            let (slot, perk) = SOCKET_SLOTS.into_iter().find_map(|slot| {
                let perks = &scene.world.worn(slot)?.perks;
                Some((slot, perks.iter().position(|perk| perk == empty)?))
            })?;
            Some((bag_slot, slot, u32::try_from(perk).ok()?))
        });
    let (bag_slot, slot, perk_index) =
        fit.ok_or("the bag has no gem or charm that a worn item has an empty place for")?;
    let charm = Fill::Charm {
        target: at_place(LOCATION_PAPERDOLL_SLOT, slot),
        charm: at_place(LOCATION_BAG, bag_slot),
        perk_index,
    };
    Ok(play(
        "charm",
        vec![(SLOT_ITEM_WITH_CHARM_TYPE_INDEX, charm)],
    ))
}

/// Drops one unit of the first bag stack that has more than one.
fn drop_stack(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    /// The last number of a dropped stack (Observed: all bits set in every retail body).
    const DROP_EXTRA: u32 = u32::MAX;
    let (bag_slot, item) = bag_stack(scene, |item| item.quantity > DROPPED_UNITS)
        .ok_or("the bag has no stack of more than one")?;
    let stack = DropEntry {
        bag_slot,
        instance: item.instance,
        extra: DROP_EXTRA,
        quantity: DROPPED_UNITS,
    };
    Ok(play(
        "drop_items",
        vec![(
            DROP_INVENTORY_ITEMS_TYPE_INDEX,
            Fill::DropStacks(vec![stack]),
        )],
    ))
}

/// Drops one unit of the worn potions.
fn drop_worn(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    scene
        .world
        .worn(POTION_SLOT)
        .ok_or("the bot has no potion in its quick slot")?;
    let worn = Fill::DropWorn {
        slot: POTION_SLOT,
        quantity: DROPPED_UNITS,
    };
    Ok(play(
        "drop_worn",
        vec![(DROP_PAPERDOLL_ITEM_TYPE_INDEX, worn)],
    ))
}

/// Drops all the armor of the bag, when it is worse than what the bot wears.
fn drop_class(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let items = salvage_table(scene, notes)?;
    bag_stack(scene, |item| armor_slot(&items, item).is_some())
        .ok_or("the bag has no armor to drop")?;
    Ok(play(
        "drop_class",
        vec![(
            DROP_INVENTORY_ITEMS_BY_CLASS_TYPE_INDEX,
            Fill::ItemClass(ARMOR_CLASS),
        )],
    ))
}

/// The paperdoll slot of the armor `item`; `None` for an item that is no armor.
fn armor_slot(items: &PlayerBuilds, item: &ItemRecord) -> Option<u32> {
    let gear = items.gear.get(&item.item_index)?;
    ArmorSlot::ALL
        .into_iter()
        .zip(ARMOR_SLOTS)
        .find_map(|(kind, slot)| (gear.slot == GearSlot::Armor(kind)).then_some(slot))
}

/// The item table, when the bot may salvage gear of its bag, which is lost: only while it wears
/// the armor it took off, and no armor of the bag is better than what it wears.
fn salvage_table(scene: &Scene<'_>, notes: &Notes) -> Result<Arc<PlayerBuilds>, String> {
    let items = item_table(notes)?;
    let world = scene.world;
    if let Some((slot, instance)) = notes.taken_off
        && world
            .worn(slot)
            .is_none_or(|item| item.instance != instance)
    {
        return Err("the bot does not wear the item it took off".to_owned());
    }
    let better = |item: &ItemRecord| {
        armor_slot(&items, item).is_some_and(|slot| {
            world
                .worn(slot)
                .is_none_or(|worn| worn.gear_score < item.gear_score)
        })
    };
    if bag_stack(scene, better).is_some() {
        return Err("the bag has better armor than the bot wears".to_owned());
    }
    Ok(items)
}

/// The salvage of the bag's gear of the lowest gear score.
fn salvage(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    salvage_table(scene, notes)?;
    let gear = |item: &ItemRecord| item.max_durability > 0;
    let lowest = scene
        .world
        .bag()
        .iter()
        .filter(|item| item.quantity > 0 && gear(item))
        .map(|item| item.gear_score)
        .min()
        .ok_or("the bag has no gear to salvage")?;
    let (bag_slot, item) = bag_stack(scene, |item| gear(item) && item.gear_score == lowest)
        .ok_or("the bag has no gear to salvage")?;
    let salvage = Fill::Salvage {
        bag_slot,
        instance: item.instance,
        quantity: item.quantity,
    };
    Ok(play(
        "salvage",
        vec![(INITIATE_SALVAGE_TYPE_INDEX, salvage)],
    ))
}

/// The salvage of the bag slots of the gear of the lowest gear scores.
fn salvage_slots(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    salvage_table(scene, notes)?;
    let mut gear: Vec<(u32, u32)> = (0..)
        .zip(scene.world.bag())
        .filter(|(_, item)| item.quantity > 0 && item.max_durability > 0)
        .map(|(slot, item)| (item.gear_score, slot))
        .collect();
    gear.sort_unstable();
    let slots: Vec<u32> = gear
        .into_iter()
        .take(SALVAGED_SLOTS)
        .map(|(_, slot)| slot)
        .collect();
    if slots.is_empty() {
        return Err("the bag has no gear to salvage".to_owned());
    }
    let slots = (SALVAGE_ITEMS_TYPE_INDEX, Fill::SalvageSlots(slots));
    Ok(play("salvage_slots", vec![slots]))
}

/// The salvage of all the armor of the bag.
fn salvage_class(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let items = salvage_table(scene, notes)?;
    bag_stack(scene, |item| armor_slot(&items, item).is_some())
        .ok_or("the bag has no armor to salvage")?;
    let class = Fill::SalvageClass {
        class: ARMOR_CLASS,
        rarities: SALVAGED_RARITIES,
    };
    Ok(play(
        "salvage_class",
        vec![(SALVAGE_BY_CLASS_TYPE_INDEX, class)],
    ))
}

fn standing_point(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let standing = TERRITORIES
        .map(|territory| lowercase_crc32(&territory.to_string()))
        .find(|standing| {
            scene
                .world
                .pool_points(*standing)
                .is_some_and(|points| points > 0)
        })
        .ok_or("no territory has an unspent standing point")?;
    let point = Fill::StandingPoint {
        standing,
        point: lowercase_crc32(STANDING_BONUS),
    };
    Ok(play(
        "spend_standing_point",
        vec![(SPEND_TERRITORY_STANDING_POINT_TYPE_INDEX, point)],
    ))
}

/// The own storage, as the storage calls name it.
fn storage(scene: &Scene<'_>) -> Result<nw_messages::ContainerRef, String> {
    let storage = scene.world.holdings().storage_ref();
    storage.ok_or_else(|| "the own entity is not known".to_owned())
}

/// Puts one whole stack of something that is not gear into the storage.
fn store(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (_, item) =
        bag_stack(scene, |item| item.max_durability == 0).ok_or("the bag has no stack to store")?;
    notes.stored = Some(item.item_index);
    let stack = Fill::MoveStack {
        container: storage(scene)?,
        instance: item.instance,
        quantity: item.quantity,
    };
    Ok(play("storage_put", vec![(GIVE_ITEM_TYPE_INDEX, stack)]))
}

/// Takes the stack back. It has another instance in the storage (Observed:
/// `storage_open_deposit_withdraw_transfer` 19.6 s, each stack with no durability).
fn take_back(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let index = notes.stored.ok_or("the bot stored nothing")?;
    let item = scene
        .world
        .holdings()
        .stored_of(index)
        .ok_or("the stored stack is not in the storage list")?;
    let stack = Fill::MoveStack {
        container: storage(scene)?,
        instance: item.instance,
        quantity: item.quantity,
    };
    Ok(play("storage_take", vec![(TAKE_ITEM_TYPE_INDEX, stack)]))
}

/// Takes a worn armor off into the open storage.
fn store_worn(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (slot, item) = ARMOR_SLOTS
        .into_iter()
        .find_map(|slot| Some((slot, scene.world.worn(slot)?)))
        .ok_or("the bot wears no armor")?;
    let worn = Fill::WornMove {
        container: storage(scene)?,
        slot,
        instance: item.instance,
        quantity: item.quantity,
    };
    notes.taken_off = Some((slot, item.instance));
    Ok(play(
        "trade_unequip",
        vec![(TRADE_UNEQUIP_ITEM_TYPE_INDEX, worn)],
    ))
}

/// Wears the armor again, out of the open storage.
fn wear_stored(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (slot, instance) = notes.taken_off.ok_or("the bot took nothing off")?;
    let item = scene
        .world
        .holdings()
        .stored(&instance)
        .ok_or("the armor is not in the storage list")?;
    let worn = Fill::WornMove {
        container: storage(scene)?,
        slot,
        instance,
        quantity: item.quantity,
    };
    Ok(play(
        "trade_equip",
        vec![(TRADE_EQUIP_ITEM_TYPE_INDEX, worn)],
    ))
}

fn stored_class(scene: &Scene<'_>) -> Result<Fill, String> {
    Ok(Fill::MoveClass {
        container: storage(scene)?,
        class: STORED_CLASS,
    })
}

fn store_class(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let class = (GIVE_ITEMS_BY_CLASS_TYPE_INDEX, stored_class(scene)?);
    Ok(play("storage_put_class", vec![class]))
}

fn take_class_back(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let class = (TAKE_ITEMS_BY_CLASS_TYPE_INDEX, stored_class(scene)?);
    Ok(play("storage_take_class", vec![class]))
}

/// Turns the open storage's screen to the storage of another town the bot found: the nearest one.
/// Retail names it by its level id (14 of 20 storages of the retail 1512).
fn other_storage(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let away = |object: &GuideObject| distance(scene.here, flat(object.place));
    let mut storages: Vec<&GuideObject> = guide
        .services
        .iter()
        .filter(|service| service.kind == ServiceKind::Storage)
        .map(|service| &service.object)
        .collect();
    storages.sort_by(|a, b| away(a).total_cmp(&away(b)));
    let open = storages.first().ok_or("the level has no storage")?.id;
    let found = |object: &GuideObject| {
        let far = |place: [f32; 3]| distance(flat(object.place), flat(place));
        guide
            .landmarks
            .iter()
            .min_by(|a, b| far(a.place).total_cmp(&far(b.place)))
            .is_some_and(|town| scene.world.has_achievement(town.discovered))
    };
    let other = storages
        .into_iter()
        .filter(|object| object.id.is_some() && object.id != open)
        .find(|object| found(object))
        .ok_or("the bot found no other town with a storage yet")?;
    let id = object_raw_id(scene.world, other.id, other.place)
        .ok_or("the other storage has no id in the data")?;
    Ok(play(
        "storage_open_other",
        vec![(UPDATE_STORAGE_SESSION_TYPE_INDEX, Fill::Storage(id))],
    ))
}

/// Reads the first contracts of the search again, as the client does for the ones it shows.
fn read_contracts(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let found = scene.world.holdings().found();
    if found.is_empty() {
        return Err("the trading post showed no contract".to_owned());
    }
    let ids = Fill::Contracts {
        ids: found.iter().take(MOST_READ).copied().collect(),
        lookup: request_id(scene)?,
    };
    Ok(play("market_lookup", vec![(LOOKUP_BY_ID_TYPE_INDEX, ids)]))
}

fn own_contracts(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let own = Fill::OwnContracts {
        participant: Participant {
            id: own_id(scene)?,
            kind: CHARACTER_PARTICIPANT_TYPE,
        },
        lookup: request_id(scene)?,
    };
    Ok(play("market_own", vec![(LOOKUP_OWN_TYPE_INDEX, own)]))
}

fn post_order(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let order = Fill::Order {
        order: CreateOrder {
            kind: ContractKind::Buy.value(),
            price: ORDER_PRICE,
            count: ORDER_COUNT,
            days: ORDER_DAYS,
            item_crc: lowercase_crc32(ORDER_ITEM),
            item_block: [0; CREATE_ITEM_BLOCK_LEN],
        },
        request: request_id(scene)?,
    };
    Ok(play(
        "market_order",
        vec![(CREATE_CONTRACT_TYPE_INDEX, order)],
    ))
}

fn cancel_order(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let order = scene
        .world
        .holdings()
        .orders()
        .first()
        .ok_or("the bot has no open order")?;
    let cancel = Fill::Deal {
        contract: order.id,
        request: request_id(scene)?,
        kind: order.kind.value(),
        count: order.quantity,
        reason: reason::CANCELED,
        // A cancel names no item (5 of 5 retail cancels).
        item: ShortItemDescriptor {
            item_crc: 0,
            quantity: 1,
            gear_score: 0,
            perks: Vec::new(),
        },
    };
    Ok(play(
        "market_deal",
        vec![(COMPLETE_CONTRACT_TYPE_INDEX, cancel)],
    ))
}

fn pvp_flag(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    faction_member(scene)?;
    Ok(play("pvp_flag", Vec::new()))
}

/// Whether the bot has a faction, which the flag and a company need.
fn faction_member(scene: &Scene<'_>) -> Result<(), String> {
    if scene.world.faction() == 0 {
        return Err("the bot has no faction".to_owned());
    }
    Ok(())
}

fn place_camp(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let placement = camp::placement(&guide, scene)?;
    Ok(play(camp::CAMP_RECIPE, vec![placement]))
}

/// Opens the skin screen of the own camp.
fn camp_edit(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let camp = scene.world.holdings().camp().ok_or("the bot has no camp")?;
    let edit = ObjectUse {
        recipe: "camp_edit",
        kind: CAMP_KIND,
        name: "",
        gatherable: None,
        hold_ms: 0,
    };
    let [x, y] = scene.here;
    Ok(Doing::Play(Act {
        recipe: edit.recipe,
        choices: edit.choices(camp, interaction_id(scene)?, Vec::new()),
        toward: Some(([x, y + STRUCTURE_NORTH_M], None)),
    }))
}

fn camp_skin(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    if !scene.world.holdings().camped() {
        return Err("the bot has no camp".to_owned());
    }
    let guide = guide_of(notes)?;
    let skin = Fill::CampSkin(camp::skin(&guide, scene.world)?);
    Ok(play("camp_skin", vec![(SET_CAMP_SKIN_TYPE_INDEX, skin)]))
}

fn camp_cancel(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(play("camp_cancel", Vec::new()))
}

/// The name `words` of the bot's company with the bot's own letters: the same for each act.
fn company_name(scene: &Scene<'_>, words: &str) -> Result<String, String> {
    let mut rest = own_entity(scene)?;
    let mut name = format!("{words} ");
    for at in 0..COMPANY_NAME_LETTERS {
        let letter = u8::try_from(rest % LETTERS).unwrap_or_default();
        rest /= LETTERS;
        name.push(char::from(if at == 0 { b'A' } else { b'a' } + letter));
    }
    Ok(name)
}

/// The play of `recipe` with the company call `call`.
pub(crate) fn company(recipe: &'static str, type_index: u64, call: GuildCall) -> Doing {
    play(
        recipe,
        vec![(type_index, Fill::Social(SocialCall::Guild(call)))],
    )
}

/// Whether the bot is in a company.
fn company_member(scene: &Scene<'_>) -> Result<(), String> {
    if !scene.world.holdings().in_company() {
        return Err("the bot is in no company".to_owned());
    }
    Ok(())
}

fn company_name_check(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    check_name(scene, COMPANY_NAME)
}

fn company_new_name_check(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    check_name(scene, COMPANY_NEW_NAME)
}

/// The question whether the company name of `words` is free.
fn check_name(scene: &Scene<'_>, words: &str) -> Result<Doing, String> {
    let call = GuildCall::NameAvailability {
        request: request_id(scene)?,
        name: company_name(scene, words)?,
    };
    Ok(company(
        "company_name_check",
        NAME_AVAILABILITY_TYPE_INDEX,
        call,
    ))
}

pub(crate) fn company_create(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    faction_member(scene)?;
    if scene.world.holdings().in_company() {
        return Err("the bot is in a company".to_owned());
    }
    let call = GuildCall::Create {
        name: company_name(scene, COMPANY_NAME)?,
        crest: GuildCrest::NONE,
    };
    Ok(company("company_create", CREATE_GUILD_TYPE_INDEX, call))
}

pub(crate) fn company_message(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    let call = GuildCall::EditMotd {
        text: COMPANY_NOTE.to_owned(),
    };
    Ok(company("company_message", EDIT_MOTD_TYPE_INDEX, call))
}

fn company_refresh(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    Ok(play("company_refresh", Vec::new()))
}

fn company_crest(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    let call = GuildCall::EditCrest {
        crest: GuildCrest::COMPANY_DEFAULT,
    };
    Ok(company("company_crest", EDIT_ICON_TYPE_INDEX, call))
}

fn company_rename(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    let call = GuildCall::EditName {
        name: company_name(scene, COMPANY_NEW_NAME)?,
    };
    Ok(company("company_rename", EDIT_NAME_TYPE_INDEX, call))
}

fn company_limit(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    let call = GuildCall::SetWithdrawalLimit {
        limit: WITHDRAWAL_LIMIT,
    };
    Ok(company(
        "company_limit",
        SET_WITHDRAWAL_LIMIT_TYPE_INDEX,
        call,
    ))
}

fn company_siege_window(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    let call = GuildCall::SetSiegeWindow { hour: SIEGE_HOUR };
    Ok(company(
        "company_siege_window",
        SET_SIEGE_WINDOW_TYPE_INDEX,
        call,
    ))
}

/// The first page of the list of the companies by `order`.
fn company_page(
    scene: &Scene<'_>,
    order: ListOrder,
    descending: bool,
) -> Result<GuildCall, String> {
    Ok(GuildCall::List {
        order,
        request: request_id(scene)?,
        descending,
        page_size: COMPANIES_PER_PAGE,
        token: String::new(),
    })
}

fn company_list_name(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let call = company_page(scene, ListOrder::Name, false)?;
    Ok(company("company_list_name", LIST_BY_NAME_TYPE_INDEX, call))
}

fn company_list_members(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let call = company_page(scene, ListOrder::Members, true)?;
    Ok(company(
        "company_list_members",
        LIST_BY_MEMBERS_TYPE_INDEX,
        call,
    ))
}

fn company_list_claims(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let call = company_page(scene, ListOrder::Claims, true)?;
    Ok(company(
        "company_list_claims",
        LIST_BY_CLAIMS_TYPE_INDEX,
        call,
    ))
}

pub(crate) fn company_deposit(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    if scene.world.coins() < TREASURY_COINS {
        return Err("the bot has too few coins".to_owned());
    }
    let call = GuildCall::Deposit {
        amount: TREASURY_COINS,
    };
    Ok(company("company_deposit", DEPOSIT_TYPE_INDEX, call))
}

pub(crate) fn company_withdraw(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    if scene.world.holdings().treasury() < TREASURY_COINS {
        return Err("the treasury has too few coins".to_owned());
    }
    let call = GuildCall::Withdraw {
        amount: TREASURY_COINS,
    };
    Ok(company("company_withdraw", WITHDRAW_TYPE_INDEX, call))
}

pub(crate) fn company_leave(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    company_member(scene)?;
    Ok(play("company_leave", Vec::new()))
}

fn own_house<'a>(scene: &Scene<'a>) -> Result<&'a OwnedHouse, String> {
    let house = scene.world.holdings().houses().first();
    house.ok_or_else(|| "the bot has no house".to_owned())
}

/// The plot of the bot's first house.
fn own_plot(scene: &Scene<'_>) -> Result<Fill, String> {
    let plot = own_house(scene)?.plot;
    Ok(Fill::Object(ObjectRef {
        id: plot.id,
        entity: plot.facet,
        target: plot.extra,
    }))
}

fn house_residents(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(play("house_residents", Vec::new()))
}

fn house_taxes_due(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let plot = (TAXES_DUE_REQUEST_TYPE_INDEX, own_plot(scene)?);
    Ok(play("house_taxes_due", vec![plot]))
}

fn house_pay_taxes(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let plot = (PAY_TAXES_TYPE_INDEX, own_plot(scene)?);
    Ok(play("house_pay_taxes", vec![plot]))
}

fn house_travel(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let plot = (FAST_TRAVEL_HOME_TYPE_INDEX, own_plot(scene)?);
    Ok(play("house_travel", vec![plot]))
}

/// Waits until the bot stands at its house.
fn house_arrived(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let house = own_house(scene)?;
    let near = distance(scene.here, flat(house.position)) <= HOUSE_ARRIVAL_M;
    Ok(if near && !scene.world.holdings().travels_home() {
        Doing::Seen
    } else if scene.now_ms < notes.played_ms + HOUSE_ARRIVAL_MS {
        Doing::Wait
    } else {
        Doing::Failed("the bot did not come to its house".to_owned())
    })
}

fn house_travel_reset(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let plot = (RESET_COOLDOWN_TYPE_INDEX, own_plot(scene)?);
    Ok(play("house_travel_reset", vec![plot]))
}

/// The guide of the level the bot is in.
fn guide_of(notes: &Notes) -> Result<Arc<QuestGuide>, String> {
    let guide = notes.guide.clone();
    guide.ok_or_else(|| "the bot has no quest guide".to_owned())
}

/// A new id of an interaction.
fn interaction_id(scene: &Scene<'_>) -> Result<u64, String> {
    Ok(Rng::new(own_entity(scene)? ^ scene.now_ms).next())
}

/// The walk to `object` and its use with `recipe`; `more` are the other values of its messages.
pub(crate) fn use_level_object(
    scene: &Scene<'_>,
    recipe: &'static str,
    object: LevelObject,
    more: Vec<(u64, Fill)>,
) -> Result<Doing, String> {
    let LevelObject {
        id,
        place,
        kind,
        name,
    } = object;
    if distance(scene.here, place) > USE_REACH_M {
        return Ok(Doing::Walk(place, USE_REACH_M));
    }
    let how = ObjectUse {
        recipe,
        kind,
        name,
        gatherable: None,
        hold_ms: 0,
    };
    Ok(Doing::Play(Act {
        recipe,
        choices: how.choices(raw_id_of_level(id), interaction_id(scene)?, more),
        toward: Some((place, None)),
    }))
}

/// The id of the level's own object `id`: retail names each object of this file so.
fn raw_id_of_level(id: u64) -> [u8; RAW_ID_LEN] {
    u128::from(id).to_le_bytes()
}

/// Presses the crouch key: the first press goes down, the second one up (Inferred).
fn crouch(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(play("crouch", Vec::new()))
}

/// Takes the first mission against players that the open board offers. Observed: the offers hold
/// them, and a taken one gets its time there (27 of 27 retail calls, CAP-0038 1793772076610 ms).
fn pvp_mission(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let mission = scene
        .world
        .board_offers()
        .iter()
        .filter(|offer| offer.available)
        .map(|offer| offer.mission)
        .find(|mission| {
            guide
                .mission_of_crc(*mission)
                .is_some_and(|mission| mission.pvp)
        })
        .ok_or("the board offers no mission against players")?;
    Ok(play(
        "pvp_mission_take",
        vec![(SELECT_PVP_MISSION_TYPE_INDEX, Fill::PvpMission(mission))],
    ))
}

fn queue_join(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let mode = guide
        .mode(QUEUED_MODE)
        .ok_or_else(|| format!("{QUEUED_MODE} is not in the guide"))?;
    let needed = mode.required_level.unwrap_or_default();
    if scene.world.level() < needed {
        return Err(format!("{QUEUED_MODE} needs level {needed}"));
    }
    if scene.world.own_group().is_some() {
        return Err("the bot is in a group: its leader joins the queue".to_owned());
    }
    Ok(play(
        "arena_queue",
        vec![(
            JOIN_QUEUE_FOR_ACTIVITIES_TYPE_INDEX,
            Fill::QueueAsGroup(false),
        )],
    ))
}

/// Takes the next pronoun. The screen sends the title with it (`Playthrough_Part_21`
/// 1793814810179 ms), and the bot keeps its own.
fn pronoun(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let held = scene.world.holdings();
    let own = held.pronoun().unwrap_or_default();
    let next = Fill::Pronoun((own + 1) % PRONOUN_TYPE_COUNT);
    let title = Fill::Title(held.title().unwrap_or_default());
    Ok(play(
        "pronoun",
        vec![
            (SET_TITLE_TYPE_INDEX, title),
            (SET_PRONOUN_TYPE_INDEX, next),
        ],
    ))
}

fn ride(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    own_mount(scene)?;
    Ok(play(SUMMON, Vec::new()))
}

/// Waits until the bot rides.
fn ride_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(result(
        scene,
        notes,
        scene.world.mounted(),
        "the bot does not ride",
    ))
}

fn queue_role(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(play("queue_role", Vec::new()))
}

fn queue_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let queues = scene.world.holdings().queues();
    let seen = queues.contains(&lowercase_crc32(QUEUED_MODE));
    Ok(result(scene, notes, seen, "the bot is in no queue"))
}

fn queue_leave(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let mode = Fill::GameMode(lowercase_crc32(QUEUED_MODE));
    Ok(play(
        "queue_leave",
        vec![(LEAVE_QUEUE_FOR_GAME_MODE_TYPE_INDEX, mode)],
    ))
}

/// Whether the fishing pole is in the hand.
fn holds_pole(scene: &Scene<'_>) -> bool {
    fish::put_away(scene.world.fishing()).is_some()
}

fn pole_out(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let index = guide
        .item_index(BAIT)
        .ok_or_else(|| format!("{BAIT} has no client item index"))?;
    if scene.world.count_of(index) == 0 {
        return Err("the bag has no bait".to_owned());
    }
    let worn = guide
        .tool(FISHING)
        .is_some_and(|pole| pole.indexes.iter().any(|index| scene.world.wears(*index)));
    if !worn {
        return Err("the bot wears no fishing pole".to_owned());
    }
    Ok(if holds_pole(scene) {
        Doing::Seen
    } else {
        play(POLE_RECIPE, Vec::new())
    })
}

fn bait(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    if !holds_pole(scene) {
        return Ok(result(scene, notes, false, "the pole is not in the hand"));
    }
    let bait = Fill::Bait(lowercase_crc32(BAIT));
    Ok(play("fish_bait", vec![(APPLY_BAIT_TYPE_INDEX, bait)]))
}

fn pole_away(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let recipe = fish::put_away(scene.world.fishing());
    Ok(recipe.map_or(Doing::Seen, |recipe| play(recipe, Vec::new())))
}

fn pole_gone(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let gone = !holds_pole(scene);
    Ok(result(scene, notes, gone, "the pole is still in the hand"))
}

/// The first song and part of `guide` whose instrument `has` takes.
fn part_with(guide: &QuestGuide, has: impl Fn(u32) -> bool) -> Option<(&GuideSong, &GuideSheet)> {
    guide
        .songs
        .iter()
        .flat_map(|song| song.sheets.iter().map(move |sheet| (song, sheet)))
        .find(|(_, sheet)| sheet.instrument.indexes.iter().any(|index| has(*index)))
}

/// The step that puts on an instrument of the bag; `None` once the bot wears one.
fn wear_instrument(errands: &Errands, scene: &Scene<'_>) -> Result<Option<QuestNext>, String> {
    let guide = errands.guide();
    if part_with(guide, |index| scene.world.wears(index)).is_some() {
        return Ok(None);
    }
    let (_, sheet) = part_with(guide, |index| scene.world.owns(index))
        .ok_or("the bot has no instrument of a song")?;
    let owned = |index: &&u32| scene.world.owns(**index);
    Ok(sheet
        .instrument
        .indexes
        .iter()
        .find(owned)
        .map(|index| QuestNext::Item {
            act: ItemAct::Wear,
            index: *index,
        }))
}

/// The own part and song.
fn own_part<'g>(
    guide: &'g QuestGuide,
    scene: &Scene<'_>,
) -> Result<(&'g GuideSong, &'g GuideSheet), String> {
    part_with(guide, |index| scene.world.wears(index))
        .ok_or_else(|| "the bot wears no instrument of a song".to_owned())
}

/// `next` once the own performance is at `stage`: the bot waits for it.
fn at_stage(scene: &Scene<'_>, notes: &Notes, stage: PerformanceStage, next: Doing) -> Doing {
    let performance = scene.world.own_performance();
    if performance.and_then(|performance| performance.stage) == Some(stage) {
        next
    } else {
        result(
            scene,
            notes,
            false,
            "the performance is not at the stage of the act",
        )
    }
}

fn song_create(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    if scene.world.own_performance().is_some() {
        return Err("the bot is in a performance".to_owned());
    }
    Ok(play("song_create", Vec::new()))
}

fn song_pick(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let (song, _) = own_part(&guide, scene)?;
    let song = (SET_SONG_TYPE_INDEX, Fill::Song(lowercase_crc32(&song.id)));
    let pick = play("song_pick", vec![song]);
    Ok(at_stage(scene, notes, PerformanceStage::PreShow, pick))
}

fn song_sheet(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let (_, sheet) = own_part(&guide, scene)?;
    let sheet = (
        SET_SHEET_TYPE_INDEX,
        Fill::Sheet(lowercase_crc32(&sheet.id)),
    );
    let pick = play("song_sheet", vec![sheet]);
    Ok(at_stage(scene, notes, PerformanceStage::PreShow, pick))
}

fn song_start(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let guide = guide_of(notes)?;
    let (song, _) = own_part(&guide, scene)?;
    let length = (
        START_PERFORMANCE_TYPE_INDEX,
        Fill::SongLength(song.duration_s),
    );
    let start = play("song_start", vec![length]);
    Ok(at_stage(scene, notes, PerformanceStage::PreShow, start))
}

/// Stops the song while it plays.
fn song_abort(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let abort = play("song_abort", Vec::new());
    Ok(at_stage(scene, notes, PerformanceStage::Playing, abort))
}

fn song_leave(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(if scene.world.own_performance().is_some() {
        play("song_leave", Vec::new())
    } else {
        Doing::Failed("the bot is in no performance".to_owned())
    })
}

fn territory_board(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    use_level_object(scene, "territory_board", TERRITORY_BOARD, Vec::new())
}

/// The use of the planning board of the desk's town: the server names the access to its territory.
fn desk_board(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    use_level_object(scene, "territory_board", DESK_BOARD, Vec::new())
}

/// Whether the character may open the governor desk. Inferred: retail players opened one with the
/// access 2 only (3 uses, CAP-0089 1793943093445 ms), and 2 players in no company had the access 0
/// at the board (CAP-0139 1793850408220 ms, CAP-0196 1793962391305 ms).
pub(crate) fn desk_access(world: &World) -> Result<(), String> {
    match world.holdings().access(DESK_TERRITORY) {
        Some(ACCESS_OF_A_MEMBER) => Ok(()),
        Some(access) => Err(format!(
            "the access to territory {DESK_TERRITORY} is {access}; the desk opens with \
             {ACCESS_OF_A_MEMBER} (Inferred)"
        )),
        None => Err(format!(
            "the server named no access to territory {DESK_TERRITORY}"
        )),
    }
}

fn governor_desk(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    desk_access(scene.world)?;
    use_level_object(scene, DESK_RECIPE, GOVERNOR_DESK, Vec::new())
}

/// Takes the own sign-up for a war back. A player on the roster stays signed up, to keep its place
/// in the war.
fn war_leave(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (territory, signup) = scene
        .world
        .holdings()
        .signups()
        .first_key_value()
        .ok_or("the bot is signed up for no war")?;
    if signup.on_roster != 0 {
        return Err("the bot is on the roster of its war".to_owned());
    }
    notes.left_war = Some((*territory, signup.side));
    let leave = (REQUEST_LEAVE_TYPE_INDEX, Fill::Territory(*territory));
    Ok(play("war_signup_leave", vec![leave]))
}

/// Whether the bot is signed up for the war it left.
fn signed_up(scene: &Scene<'_>, notes: &Notes) -> Result<bool, String> {
    let (territory, _) = notes.left_war.ok_or("the bot left no war")?;
    Ok(scene.world.holdings().signups().contains_key(&territory))
}

fn war_left(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let left = !signed_up(scene, notes)?;
    Ok(result(scene, notes, left, "the war sign-up stays"))
}

/// Signs up for the same side again, as retail players do (CAP-0088 1793941081115 ms, 7 s after the
/// leave): the war of the bot goes on.
fn war_join_again(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (territory, side) = notes.left_war.ok_or("the bot left no war")?;
    let join = (REQUEST_SIGNUP_TYPE_INDEX, Fill::WarSide { side, territory });
    Ok(play("war_join", vec![join]))
}

fn war_joined(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let joined = signed_up(scene, notes)?;
    Ok(result(scene, notes, joined, "the war sign-up did not come"))
}

/// The first page of the war's signup list, which each war screen asks for.
fn signup_page() -> (u64, Fill) {
    (REQUEST_SIGNUP_LIST_TYPE_INDEX, Fill::Page(FIRST_PAGE))
}

fn war_board(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    use_level_object(scene, "war_board", WAR_BOARD, vec![signup_page()])
}

fn buy_horse(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let coins = scene.world.coins();
    if coins < HORSE_PRICE {
        return Err(format!(
            "the horse costs {HORSE_PRICE}, and the bot has {coins}"
        ));
    }
    let offer = Fill::ShopBuy {
        conversion: HORSE_OFFER,
        count: 1,
    };
    let offer = (PURCHASE_ITEM_TYPE_INDEX, offer);
    use_level_object(scene, "horse_shop_buy", HORSE_TRADER, vec![offer])
}

/// The area with the level id `id` whose component has the facet target `target`.
fn area(id: u64, target: u64) -> ObjectRef {
    let id = raw_id_of_level(id);
    ObjectRef {
        id,
        entity: facet_of_raw_id(&id),
        target,
    }
}

fn leave_area(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let left = Fill::Area {
        object: area(LEFT_AREA, LEFT_AREA_TARGET),
        territory: LEFT_AREA_TERRITORY,
    };
    Ok(play(
        "territory_exit",
        vec![(TERRITORY_EXITED_TYPE_INDEX, left)],
    ))
}

fn enter_territory(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let entered = Fill::Territory(ENTERED_TERRITORY);
    Ok(play(
        "territory_enter_fallback",
        vec![(ENTERED_TERRITORY_FALLBACK_TYPE_INDEX, entered)],
    ))
}

/// The end of an act whose result is `seen` or not yet: the bot waits for it for [`RESULT_MS`]
/// and then fails with `missing`.
pub(crate) fn result(scene: &Scene<'_>, notes: &Notes, seen: bool, missing: &str) -> Doing {
    if seen {
        Doing::Seen
    } else if scene.now_ms < notes.played_ms + RESULT_MS {
        Doing::Wait
    } else {
        Doing::Failed(missing.to_owned())
    }
}

fn titles_ask(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(play("titles_ask", Vec::new()))
}

/// Shows a title of the character that it does not show now.
fn title_set(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let held = scene.world.holdings();
    let title = held
        .titles()
        .iter()
        .copied()
        .find(|title| held.title() != Some(*title))
        .ok_or("the bot has no other title")?;
    notes.title = Some(title);
    let title = (SET_TITLE_TYPE_INDEX, Fill::Title(title));
    Ok(play("title_set", vec![title]))
}

fn title_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.holdings().title() == notes.title;
    Ok(result(scene, notes, seen, "the title did not change"))
}

fn respec_mastery(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (pool, table) = scene
        .world
        .spent_ability_table()
        .ok_or("the bot spent no weapon mastery point")?;
    notes.pool = Some(pool);
    let table = (MASTERY_TREE_RESPEC_TYPE_INDEX, Fill::AbilityTable(table));
    Ok(play("respec_mastery", vec![table]))
}

fn mastery_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let pool = notes.pool.ok_or("the bot reset no ability pool")?;
    let seen = scene.world.spent_points(pool) == 0;
    Ok(result(scene, notes, seen, "the pool still holds points"))
}

fn respec_attributes(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    if !scene.world.holdings().spent_attributes() {
        return Err("the bot spent no attribute point".to_owned());
    }
    Ok(play("respec_attributes", Vec::new()))
}

fn attributes_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = !scene.world.holdings().spent_attributes();
    Ok(result(
        scene,
        notes,
        seen,
        "the attribute points are still spent",
    ))
}

/// Whether the character took [`SEASON_REWARD`].
fn took_season_reward(scene: &Scene<'_>) -> Result<bool, String> {
    let season = scene.world.holdings().season();
    season
        .took_reward(lowercase_crc32(SEASON), SEASON_REWARD_INDEX)
        .ok_or_else(|| format!("the bot has no {SEASON}"))
}

fn season_reward(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    if took_season_reward(scene)? {
        return Err("the bot has the first season reward".to_owned());
    }
    // The reward's CRC-32, then that of its season (Observed: 6 of 6 retail 5611 bodies read).
    let reward =
        u64::from(lowercase_crc32(SEASON_REWARD)) << u32::BITS | u64::from(lowercase_crc32(SEASON));
    let reward = (REDEEM_REWARD_TYPE_INDEX, Fill::SeasonReward(reward));
    Ok(play("season_reward", vec![reward]))
}

/// What a season call did not bring, with the server's refusal.
fn season_missing(scene: &Scene<'_>, missing: &str) -> String {
    match scene.world.holdings().season().refusal() {
        Some(refusal) => format!("{missing}: the server answered {refusal}"),
        None => missing.to_owned(),
    }
}

fn season_reward_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let missing = season_missing(scene, "the reward is not taken");
    Ok(result(scene, notes, took_season_reward(scene)?, &missing))
}

/// Puts a wild stamp on the first free square of the season card.
fn season_stamp(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let season = scene.world.holdings().season();
    if season.wild_stamps() == 0 {
        return Err("the bot has no wild stamp".to_owned());
    }
    let square = season.free_square().ok_or("the season card is full")?;
    notes.square = Some(square);
    let [row, column] = square;
    let stamp = Fill::CardSquare {
        card: season.card_number(),
        square: [WILD_TASK, row, column, WILD_STAMP],
    };
    Ok(play("season_stamp", vec![(STAMP_SQUARE_TYPE_INDEX, stamp)]))
}

fn season_stamp_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let square = notes.square.ok_or("the bot stamped no square")?;
    let seen = scene.world.holdings().season().is_stamped(square);
    let missing = season_missing(scene, "the square has no stamp");
    Ok(result(scene, notes, seen, &missing))
}

fn season_reroll(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    notes.rerolls = scene.world.holdings().season().rerolls();
    Ok(play("season_reroll", Vec::new()))
}

fn season_reroll_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.holdings().season().rerolls() > notes.rerolls;
    let missing = season_missing(scene, "the card has the same tasks");
    Ok(result(scene, notes, seen, &missing))
}

fn season_card(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let season = scene.world.holdings().season();
    if season.free_square().is_some() {
        return Err("the season card is not full".to_owned());
    }
    notes.cards_done = season.cards_done();
    Ok(play("season_new_card", Vec::new()))
}

fn season_card_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.holdings().season().cards_done() > notes.cards_done;
    let missing = season_missing(scene, "the bot has no new card");
    Ok(result(scene, notes, seen, &missing))
}

/// The play of `recipe` in the housing view, whose inputs hold an interaction with no object
/// (Observed: `furniture-a53abde9112ed32a` 46.2 to 48.6 s, `Hive_house_plot` 220.7 s).
fn housing_play(recipe: &'static str, fills: Vec<(u64, Fill)>) -> Doing {
    Doing::Play(Act {
        recipe,
        choices: Choices {
            interaction: Some(Bit8::Empty),
            fills,
            ..Choices::default()
        },
        toward: None,
    })
}

/// The floor places in the bot's first house.
fn floor_places(scene: &Scene<'_>) -> Result<[ItemPlacement; 2], String> {
    let house_type = own_house(scene)?.house_type;
    FLOOR_PLACES
        .into_iter()
        .find(|(known, _)| lowercase_crc32(known) == house_type)
        .map(|(_, places)| places)
        .ok_or_else(|| format!("no retail floor place is known in the house type {house_type:08x}"))
}

/// Places one item of the bag that `wanted` takes at the floor place `at`. Every retail placement
/// and pick-up left the bag as it was (14 of 14 and 1 of 1), 9 of the placements and the pick-up
/// changed the storage: whether retail takes an item of the bag is Unknown.
fn place_in_house(
    scene: &Scene<'_>,
    notes: &mut Notes,
    at: usize,
    wanted: fn(u32) -> bool,
) -> Result<Doing, String> {
    let placement = floor_places(scene)?[at];
    let (_, item) = bag_stack(scene, |item| wanted(item.item_index)).ok_or(NO_HOUSE_ITEM)?;
    let item = item.item_index;
    notes.furniture = scene.world.holdings().furniture();
    let placed = (
        PLACE_ITEM_TYPE_INDEX,
        Fill::PlaceFurniture { item, placement },
    );
    Ok(play("house_item_place", vec![placed]))
}

fn is_furniture(item: u32) -> bool {
    HOUSE_ITEMS.contains(&item) && !is_trophy(item)
}

fn is_trophy(item: u32) -> bool {
    TROPHIES.iter().any(|indexes| indexes.contains(&item))
}

fn furniture_place(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    place_in_house(scene, notes, 0, is_furniture)
}

/// Places a trophy. No retail capture shows its effect after the placement: the one retail
/// placement (`20261010-125035-658-1c978e6f6f069083` 259.56 s) was followed by the result 3691
/// alone.
fn trophy_place(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    place_in_house(scene, notes, 1, is_trophy)
}

fn placed_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let placed = scene.world.holdings().furniture();
    let seen = placed.is_some() && placed != notes.furniture;
    Ok(result(
        scene,
        notes,
        seen,
        "the item is not placed (no retail capture shows a placement from the bag)",
    ))
}

/// The furniture the bot placed.
fn own_furniture(scene: &Scene<'_>) -> Result<u16, String> {
    let furniture = scene.world.holdings().furniture();
    furniture.ok_or_else(|| "the bot placed no furniture".to_owned())
}

fn furniture_move(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let [_, placement] = floor_places(scene)?;
    let to = Fill::MoveFurniture {
        index: own_furniture(scene)?,
        placement,
    };
    Ok(housing_play(
        "house_item_move",
        vec![(MOVE_ITEM_TYPE_INDEX, to)],
    ))
}

fn furniture_remove(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let furniture = Fill::Furniture(own_furniture(scene)?);
    Ok(housing_play(
        "house_item_remove",
        vec![(REMOVE_ITEM_TYPE_INDEX, furniture)],
    ))
}

fn removed_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.holdings().furniture().is_none();
    Ok(result(scene, notes, seen, "the item is still in the house"))
}

/// Takes every piece of furniture out of the house.
fn house_strip(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(housing_play("house_strip", Vec::new()))
}

fn house_abandon(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(housing_play("house_abandon", Vec::new()))
}

fn house_gone(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.holdings().houses().is_empty();
    Ok(result(scene, notes, seen, "the bot still has its house"))
}

/// The way into the bot's first house, with an item of the bag that `item` takes; `None` in it.
fn into_house(
    errands: &mut Errands,
    scene: &Scene<'_>,
    item: Option<fn(u32) -> bool>,
) -> Result<Option<QuestNext>, String> {
    let house = own_house(scene)?;
    if scene.world.holdings().inside() == Some(house.plot.facet) {
        return Ok(None);
    }
    if let Some(wanted) = item {
        bag_stack(scene, |record| wanted(record.item_index)).ok_or(NO_HOUSE_ITEM)?;
    }
    let id = house.plot.id.first_chunk().copied().map(u64::from_le_bytes);
    let object = GuideObject {
        id,
        place: house.position,
        ..GuideObject::default()
    };
    let entry = Fill::Object(ObjectRef {
        id: house.house_data.id,
        entity: house.house_data.facet,
        target: 0,
    });
    errands
        .use_object(
            scene,
            &object,
            ObjectUse {
                recipe: HOUSE_ENTER_RECIPE,
                kind: HOUSE_ENTER_KIND,
                name: HOUSE_NAME,
                gatherable: None,
                hold_ms: 0,
            },
            vec![(ENTER_PLOT_TYPE_INDEX, entry)],
        )
        .map(Some)
}

/// The step out of the house the bot is in; `None` outside.
fn out_of_house(scene: &Scene<'_>) -> Option<QuestNext> {
    let inside = scene.world.holdings().inside()?;
    let own = scene.world.holdings().houses();
    let plot = own.iter().find(|house| house.plot.facet == inside)?.plot;
    Some(QuestNext::Play {
        recipe: HOUSE_LEAVE_RECIPE,
        choices: Choices {
            fills: vec![(
                EXIT_PLOT_TYPE_INDEX,
                Fill::Object(ObjectRef {
                    id: plot.id,
                    entity: plot.facet,
                    target: plot.extra,
                }),
            )],
            ..Choices::default()
        },
        face: scene.here,
        hold_ms: None,
    })
}

/// The start of a move: the own place and health, and the time.
fn note_start(scene: &Scene<'_>, notes: &mut Notes) -> Result<(), String> {
    let health = scene
        .world
        .own_health()
        .ok_or("the own health is not known")?;
    notes.start = Some((own_place(scene)?, health, scene.now_ms));
    Ok(())
}

/// Whether the bot is at the height of a swimmer in the pool.
fn swims(height: f32) -> bool {
    (height - POOL_HEIGHT_M).abs() <= SWIM_TOLERANCE_M
}

fn into_water(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    if distance(scene.here, POOL_BANK) > ARRIVE_M {
        return Ok(Doing::Walk(POOL_BANK, ARRIVE_M));
    }
    Ok(move_on(WALK_RECIPE, POOL_WATER, Some(INTO_WATER_MS)))
}

fn swim(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let [_, _, height] = own_place(scene)?;
    if !swims(height) {
        return Ok(Doing::Failed(format!(
            "the bot is not in the water: height {height:.2}"
        )));
    }
    note_start(scene, notes)?;
    Ok(move_on("swim", POOL_FAR_SIDE, Some(SWIM_MS)))
}

/// Whether the bot came on through the water and stays at its surface.
fn swim_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let ([x, y, _], _, from_ms) = notes.start.ok_or("the bot did not swim")?;
    if scene.now_ms < from_ms + SWIM_MS {
        return Ok(Doing::Wait);
    }
    let [_, _, height] = own_place(scene)?;
    let way = distance([x, y], scene.here);
    Ok(if swims(height) && way >= SWIM_M {
        Doing::Seen
    } else {
        Doing::Failed(format!("the bot swam {way:.1} m to height {height:.2}"))
    })
}

/// Swims back with the dodge key held.
fn swim_dash(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(move_on("swim_dash", POOL_EDGE, None))
}

fn to_edge(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(if distance(scene.here, POOL_EDGE) > ARRIVE_M {
        Doing::Walk(POOL_EDGE, ARRIVE_M)
    } else {
        Doing::Seen
    })
}

fn climb_out(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(move_on("swim_climb_out", POOL_BEHIND_EDGE, None))
}

fn climb_seen(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let [_, _, height] = own_place(scene)?;
    Ok(if height >= POOL_HEIGHT_M + CLIMB_M {
        Doing::Seen
    } else {
        Doing::Failed(format!("the bot is still at height {height:.2}"))
    })
}

fn to_ledge(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(if distance(scene.here, LEDGE_TOP) > ARRIVE_M {
        Doing::Walk(LEDGE_TOP, ARRIVE_M)
    } else {
        Doing::Seen
    })
}

fn over_ledge(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    note_start(scene, notes)?;
    Ok(move_on(WALK_RECIPE, LEDGE_FOOT, Some(LEDGE_WALK_MS)))
}

/// Whether the bot is at the foot of the ledge with less health.
fn fall_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let ([_, _, top], before, from_ms) = notes.start.ok_or("the bot did not fall")?;
    let [_, _, height] = own_place(scene)?;
    let health = scene
        .world
        .own_health()
        .ok_or("the own health is not known")?;
    Ok(if top - height >= LEDGE_DROP_M && health < before {
        Doing::Seen
    } else if scene.now_ms < from_ms + FALL_RESULT_MS {
        Doing::Wait
    } else {
        Doing::Failed(format!(
            "after a drop of {:.1} m the health is {health:.0} of {before:.0}",
            top - height
        ))
    })
}

impl At {
    /// The next step to the place; `None` there.
    fn way(self, errands: &mut Errands, scene: &Scene<'_>) -> Result<Option<QuestNext>, String> {
        match self {
            Self::Counter(counter) => errands.open(scene, counter),
            Self::HouseOwner if scene.world.holdings().houses().is_empty() => {
                errands.buy_house(scene).map(Some)
            }
            Self::InHouse(item) => into_house(errands, scene, item),
            Self::WithInstrument => wear_instrument(errands, scene),
            Self::Refinery(station) => errands.refine(scene, station),
            Self::RecipeQuest => errands.recipe_quest(scene),
            Self::Place(place) => match distance(scene.here, place) {
                near if near <= NEAR_PLACE_M => Ok(None),
                way if way <= MOST_WAY_M => Ok(Some(QuestNext::Walk {
                    to: place.into(),
                    arrive_m: ARRIVE_M,
                })),
                way => Err(format!("its place is {way:.0} m away")),
            },
            Self::Open => {
                let way = Self::Place(OPEN_GROUND).way(errands, scene)?;
                let left_m = distance(scene.here, OPEN_GROUND);
                Ok(way.or_else(|| {
                    (left_m > OPEN_GROUND_NEAR_M).then_some(QuestNext::Walk {
                        to: OPEN_GROUND.into(),
                        arrive_m: ARRIVE_M,
                    })
                }))
            }
            Self::Anywhere | Self::HouseOwner => Ok(None),
        }
    }
}

/// How far the bot is with one stop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Visit {
    /// How many of its acts were played.
    pub(crate) played: usize,
    /// Why the bot could not do the next one, and from when it tries again, ms.
    pub(crate) put_off: Option<(String, u64)>,
    /// The results the world did not show.
    pub(crate) failed: Vec<String>,
}

impl Visit {
    /// Plays `act`, the next one of the visit; a recipe waits for [`Notes::from_ms`].
    ///
    /// # Errors
    ///
    /// Returns why the bot cannot do it now.
    pub(crate) fn play(
        &mut self,
        act: ActOf,
        scene: &Scene<'_>,
        notes: &mut Notes,
    ) -> Result<QuestNext, String> {
        Ok(match act(scene, notes)? {
            Doing::Play(_) if scene.now_ms < notes.from_ms => QuestNext::Stand,
            Doing::Play(act) => {
                self.played += 1;
                notes.from_ms = scene.now_ms + ACT_PAUSE_MS;
                notes.played_ms = scene.now_ms;
                let (face, hold_ms) = act.toward.unwrap_or((scene.here, None));
                QuestNext::Play {
                    recipe: act.recipe,
                    choices: act.choices,
                    face,
                    hold_ms,
                }
            }
            Doing::Walk(to, arrive_m) => QuestNext::Walk {
                to: to.into(),
                arrive_m,
            },
            Doing::Fight(at) => QuestNext::Fight { at },
            Doing::Wait => QuestNext::Stand,
            Doing::Seen => {
                self.played += 1;
                QuestNext::Stand
            }
            Doing::Failed(why) => {
                self.played += 1;
                self.failed.push(why);
                QuestNext::Stand
            }
        })
    }

    /// The report line of the visit to the stop `name` with `acts` acts.
    pub(crate) fn line(&self, name: &str, acts: usize) -> String {
        let mut line = format!("{name}: {} of {acts} acts", self.played);
        if let Some((why, _)) = &self.put_off {
            line.push_str(&format!(", then: {why}"));
        }
        for why in &self.failed {
            line.push_str(&format!("; failed: {why}"));
        }
        line
    }
}

/// The tour of one bot.
#[derive(Debug, Clone, PartialEq)]
pub struct Tour {
    visits: Vec<Visit>,
    notes: Notes,
    /// The time before which it plays no way to a stop, ms.
    way_from_ms: u64,
    /// When it was last between two acts of one stop, ms.
    acting_ms: Option<u64>,
    /// Where it last stood on the floor.
    floor: Option<[f32; 2]>,
    /// Since when it goes back there, ms.
    off_since_ms: Option<u64>,
}

impl Default for Tour {
    fn default() -> Self {
        Self {
            visits: vec![Visit::default(); STOPS.len()],
            notes: Notes::default(),
            way_from_ms: 0,
            acting_ms: None,
            floor: None,
            off_since_ms: None,
        }
    }
}

impl Tour {
    /// The tour of a bot that knows the items of `items`.
    pub fn new(items: Option<Arc<PlayerBuilds>>) -> Self {
        Self {
            notes: Notes {
                items,
                ..Notes::default()
            },
            ..Self::default()
        }
    }

    /// The way back to the floor of a bot that stands on a thing over it (live 2026-12-26
    /// 02:50:40 UTC: it stood still on a leaning beam, and the stop rule ended the session). It
    /// goes straight there, for the way finder knows no floor beside such a thing.
    fn off_a_thing(&mut self, scene: &Scene<'_>) -> Option<QuestNext> {
        let over_floor = scene.world.own_state().is_some_and(is_over_floor)
            && !scene.world.swims()
            && !scene.world.mounted();
        if !over_floor && self.off_since_ms.is_none() {
            self.floor = Some(scene.here);
            return None;
        }
        let since_ms = *self.off_since_ms.get_or_insert(scene.now_ms);
        let left = self
            .floor
            .map(|floor| (floor, distance(scene.here, floor)))
            .filter(|(_, left_m)| *left_m > FLOOR_ARRIVE_M);
        // out of time it goes on, and tries again only after it was on the floor
        let gives_up = scene.now_ms.saturating_sub(since_ms) >= OFF_A_THING_MS;
        if left.is_none() || gives_up && !over_floor {
            self.off_since_ms = None;
        }
        let (floor, left_m) = left.filter(|_| !gives_up)?;
        let part = (STRAIGHT_M / left_m).min(1.0);
        let [x, y] = scene.here;
        let to = [x + (floor[0] - x) * part, y + (floor[1] - y) * part];
        Some(QuestNext::Walk {
            to: to.into(),
            arrive_m: FLOOR_ARRIVE_M,
        })
    }

    /// The next step of the tour; `None` when no stop is due.
    pub fn step(&mut self, errands: &mut Errands, scene: &Scene<'_>) -> Option<QuestNext> {
        self.notes.guide = Some(Arc::clone(errands.guide()));
        let off = self.off_a_thing(scene);
        for (stop, visit) in STOPS.iter().zip(&mut self.visits) {
            let Some(act) = stop.acts.get(visit.played) else {
                continue;
            };
            if visit
                .put_off
                .as_ref()
                .is_some_and(|(_, again_ms)| scene.now_ms < *again_ms)
            {
                continue;
            }
            let way = match stop.at {
                At::InHouse(_) => stop.at.way(errands, scene),
                _ => match out_of_house(scene) {
                    Some(out) => Ok(Some(out)),
                    None => stop.at.way(errands, scene),
                },
            };
            let next = match way {
                // the errands pace their own plays
                Ok(Some(next)) if matches!(stop.at, At::Refinery(_) | At::RecipeQuest) => Ok(next),
                Ok(Some(QuestNext::Play { .. })) if scene.now_ms < self.way_from_ms => {
                    Ok(QuestNext::Stand)
                }
                Ok(Some(next)) => {
                    if matches!(next, QuestNext::Play { .. }) {
                        self.way_from_ms = scene.now_ms + WAY_AGAIN_MS;
                    }
                    Ok(next)
                }
                Ok(None) if off.is_some() && matches!(stop.at, At::Anywhere) => {
                    return off;
                }
                Ok(None) if scene.now_ms < self.notes.from_ms => Ok(QuestNext::Stand),
                Ok(None) => visit.play(*act, scene, &mut self.notes),
                Err(why) => Err(why),
            };
            match next {
                Ok(next) => {
                    visit.put_off = None;
                    self.acting_ms = (1..stop.acts.len())
                        .contains(&visit.played)
                        .then_some(scene.now_ms);
                    return Some(next);
                }
                Err(why) => visit.put_off = Some((why, scene.now_ms + AGAIN_MS)),
            }
        }
        // No stop is due: the bot does not stay in its house.
        let out = out_of_house(scene)?;
        if scene.now_ms < self.way_from_ms {
            return Some(QuestNext::Stand);
        }
        self.way_from_ms = scene.now_ms + WAY_AGAIN_MS;
        Some(out)
    }

    /// Whether the bot is between two acts of a stop, which its other chores would undo.
    pub fn acts(&self, now_ms: u64) -> bool {
        self.acting_ms
            .is_some_and(|acting_ms| now_ms.saturating_sub(acting_ms) <= ACTING_MS)
    }

    /// One report line for each stop.
    pub fn lines(&self) -> Vec<String> {
        STOPS
            .iter()
            .zip(&self.visits)
            .map(|(stop, visit)| visit.line(stop.name, stop.acts.len()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use nw_formats::player_builds::GearItem;
    use nw_formats::quest_guide::{
        GuideItem, GuideLandmark, GuideMission, GuideMode, GuideObjective, GuideService, GuideTool,
    };
    use nw_messages::MemberState;
    use nw_messages::facet::CANCEL_INTERACTION_TYPE_INDEX;
    use nw_messages::items::FullList;
    use nw_messages::objective_interactor::MissionParams;
    use nw_messages::objectives::ObjectiveRecord;
    use nw_messages::territory_upkeep::ACCESS_OF_NO_MEMBER;
    use nw_messages::travel::PlotRef;
    use nw_messages::travel_states::{CampRef, CampingState, HouseDataRef, PlayerHousingState};
    use nw_messages::war_signup::SIDE_DEFENDER;

    use crate::hang::HANG_DISTANCE;
    use crate::sends::Need;

    use super::*;
    use crate::brain::ACTIONS;
    use crate::recipe::{RECIPES_DIR, read_recipes};

    /// The trophies are housing items: 68 of them have a status effect in the client's tables.
    #[test]
    fn a_trophy_is_a_housing_item_and_no_furniture() {
        const TROPHY_COUNT: usize = 68;
        let trophies = HOUSE_ITEMS.filter(|item| is_trophy(*item));
        assert_eq!(trophies.count(), TROPHY_COUNT);
        assert!(!is_furniture(*TROPHIES[0].start()));
        assert!(is_furniture(*HOUSE_ITEMS.start()));
    }

    const HELMET: u32 = 9;
    const FULL: u32 = 375;

    /// The helmet with the durability `durability`.
    fn helmet(durability: u32) -> ItemRecord {
        ItemRecord {
            quantity: 1,
            item_index: HELMET,
            durability,
            max_durability: FULL,
            instance: [3; RAW_ID_LEN],
            ..ItemRecord::EMPTY_SLOT
        }
    }

    /// The item table with the helmet, of tier 3.
    fn helmet_table() -> PlayerBuilds {
        let gear = GearItem {
            item: "Helmet".to_owned(),
            slot: GearSlot::Armor(ArmorSlot::Head),
            level: 0,
            tier: 3,
            weight: None,
            mastery: None,
        };
        PlayerBuilds {
            gear: [(HELMET, gear)].into(),
            ..PlayerBuilds::default()
        }
    }

    /// `act` in a bot that shows `world`.
    fn act_in(act: ActOf, world: &World, notes: &mut Notes) -> Result<Doing, String> {
        let scene = Scene {
            world,
            here: [0.0, 0.0],
            now_ms: 0,
            near: &[],
        };
        act(&scene, notes)
    }

    /// The call names the item the bot took off by its bag slot; with no parts nothing is asked.
    #[test]
    fn a_damaged_armor_is_repaired_from_the_bag() {
        let mut notes = Notes {
            taken_off: Some((slot::HEAD, helmet(0).instance)),
            ..Notes::default()
        };
        let in_bag = World::with_items([], vec![ItemRecord::EMPTY_SLOT, helmet(FULL - 1)]);
        assert_eq!(in_bag.bag_damage(), 1);
        assert_eq!(
            act_in(take_off_damaged, &in_bag, &mut notes),
            Err("the bot has no repair parts".to_owned())
        );
        let Ok(Doing::Play(played)) = act_in(repair_item, &in_bag, &mut notes) else {
            panic!("the repair plays");
        };
        assert_eq!(
            played.choices.fill(INITIATE_REPAIR_TYPE_INDEX),
            Some(&Fill::RepairItem(ItemRef {
                location: LOCATION_BAG,
                slot: 1,
                instance: helmet(0).instance,
                extra: 0,
            }))
        );
    }

    /// A kit repairs an armor of its own tier only.
    #[test]
    fn a_repair_kit_of_another_tier_is_not_used() {
        const KIT_T2: u32 = 38_611;
        const KIT_T3: u32 = 38_612;
        let with = |kit, durability| {
            let kit = ItemRecord {
                quantity: 1,
                item_index: kit,
                ..ItemRecord::EMPTY_SLOT
            };
            World::with_items(
                [(slot::HEAD, helmet(durability))],
                vec![kit, ItemRecord::EMPTY_SLOT],
            )
        };
        let mut notes = Notes::default();
        assert_eq!(
            act_in(take_off_for_kit, &with(KIT_T3, 1), &mut notes),
            Err("the bot has no item table with the tiers".to_owned())
        );
        notes.items = Some(Arc::new(helmet_table()));
        for (kit, durability) in [(KIT_T2, 1), (KIT_T3, FULL)] {
            assert_eq!(
                act_in(take_off_for_kit, &with(kit, durability), &mut notes),
                Err(
                    "no worn armor is damaged and has a repair kit of its tier in the bag"
                        .to_owned()
                )
            );
        }
        assert!(matches!(
            act_in(take_off_for_kit, &with(KIT_T3, 1), &mut notes),
            Ok(Doing::Play(played)) if played.recipe == UNEQUIP_RECIPE
        ));
    }

    const NO_ITEM_TABLE: &str = "the bot has no item table with the kinds of gear";

    /// The helmet of the instance `instance` with the gear score `gear_score`.
    fn scored(instance: u8, gear_score: u32) -> ItemRecord {
        ItemRecord {
            gear_score,
            instance: [instance; RAW_ID_LEN],
            ..helmet(FULL)
        }
    }

    /// Notes with the item table of the helmet and the item `taken_off`.
    fn salvage_notes(taken_off: Option<(u32, [u8; RAW_ID_LEN])>) -> Notes {
        Notes {
            items: Some(Arc::new(helmet_table())),
            taken_off,
            ..Notes::default()
        }
    }

    /// The acts that salvage gear of the bag, with their recipes.
    const SALVAGES: [(ActOf, &str); 3] = [
        (salvage, "salvage"),
        (salvage_slots, "salvage_slots"),
        (salvage_class, "salvage_class"),
    ];

    #[test]
    fn worse_armor_is_salvaged_while_the_own_armor_is_back_on() {
        let own = scored(1, 500);
        let world = World::with_items([(slot::HEAD, own)], vec![scored(2, 500)]);
        for (act, recipe) in SALVAGES {
            let mut notes = salvage_notes(Some((slot::HEAD, own.instance)));
            assert!(matches!(
                act_in(act, &world, &mut notes),
                Ok(Doing::Play(played)) if played.recipe == recipe
            ));
            assert_eq!(
                act_in(act, &world, &mut Notes::default()),
                Err(NO_ITEM_TABLE.to_owned())
            );
        }
    }

    #[test]
    fn no_armor_is_salvaged_while_the_own_armor_is_off() {
        let own = scored(1, 500);
        let not_worn = Err("the bot does not wear the item it took off".to_owned());
        for worn in [vec![], vec![(slot::HEAD, scored(3, 600))]] {
            let world = World::with_items(worn, vec![own]);
            for (act, _) in SALVAGES {
                let mut notes = salvage_notes(Some((slot::HEAD, own.instance)));
                assert_eq!(act_in(act, &world, &mut notes), not_worn);
            }
        }
    }

    #[test]
    fn no_armor_is_salvaged_while_the_bag_has_a_better_one() {
        let better = Err("the bag has better armor than the bot wears".to_owned());
        for worn in [vec![], vec![(slot::HEAD, scored(1, 500))]] {
            let world = World::with_items(worn, vec![scored(3, 400), scored(2, 501)]);
            for (act, _) in SALVAGES {
                assert_eq!(act_in(act, &world, &mut salvage_notes(None)), better);
            }
        }
        let empty = World::with_items([], vec![ItemRecord::EMPTY_SLOT]);
        assert_eq!(
            act_in(salvage_class, &empty, &mut salvage_notes(None)),
            Err("the bag has no armor to salvage".to_owned())
        );
    }

    #[test]
    fn the_salvage_of_slots_takes_the_gear_of_the_lowest_scores() {
        let no_gear = ItemRecord {
            max_durability: 0,
            ..scored(9, 0)
        };
        let bag = vec![no_gear, scored(1, 500), scored(2, 100), scored(3, 300)];
        let world = World::with_items([(slot::HEAD, scored(4, 500))], bag);
        let Ok(Doing::Play(played)) = act_in(salvage_slots, &world, &mut salvage_notes(None))
        else {
            panic!("the salvage plays");
        };
        assert_eq!(
            played.choices.fill(SALVAGE_ITEMS_TYPE_INDEX),
            Some(&Fill::SalvageSlots(vec![2, 3]))
        );
    }

    /// The desk is used only with the access of a member, and the reason names another access.
    #[test]
    fn the_governor_desk_needs_the_access_of_a_member() {
        let desk = |world: &World| act_in(governor_desk, world, &mut Notes::default());
        let none = desk(&World::default()).expect_err("no access is known");
        assert!(none.contains("named no access"), "{none}");
        let refused = desk(&World::with_access(DESK_TERRITORY, ACCESS_OF_NO_MEMBER));
        let refused = refused.expect_err("the access of no member");
        assert!(refused.contains("is 0;"), "{refused}");
        assert_eq!(
            desk(&World::with_access(DESK_TERRITORY, ACCESS_OF_A_MEMBER)),
            Ok(Doing::Walk(GOVERNOR_DESK.place, USE_REACH_M))
        );
    }

    /// The bot leaves the war of its sign-up and signs up for the same side again.
    #[test]
    fn a_war_sign_up_is_taken_back_and_made_again() {
        const TERRITORY: u16 = 15;
        let without = World::default();
        let with = World::signed_up_for(TERRITORY, 0);
        let mut notes = Notes::default();
        assert_eq!(
            act_in(war_leave, &without, &mut notes),
            Err("the bot is signed up for no war".to_owned())
        );
        assert_eq!(
            act_in(war_leave, &World::signed_up_for(TERRITORY, 1), &mut notes),
            Err("the bot is on the roster of its war".to_owned())
        );
        assert_eq!(
            act_in(war_leave, &with, &mut notes),
            Ok(play(
                "war_signup_leave",
                vec![(REQUEST_LEAVE_TYPE_INDEX, Fill::Territory(TERRITORY))]
            ))
        );
        assert_eq!(act_in(war_left, &with, &mut notes), Ok(Doing::Wait));
        assert_eq!(act_in(war_left, &without, &mut notes), Ok(Doing::Seen));
        let side = Fill::WarSide {
            side: SIDE_DEFENDER,
            territory: TERRITORY,
        };
        assert_eq!(
            act_in(war_join_again, &without, &mut notes),
            Ok(play("war_join", vec![(REQUEST_SIGNUP_TYPE_INDEX, side)]))
        );
        assert_eq!(act_in(war_joined, &with, &mut notes), Ok(Doing::Seen));
    }

    /// Notes with the guide `guide`.
    fn guided(guide: QuestGuide) -> Notes {
        Notes {
            guide: Some(Arc::new(guide)),
            ..Notes::default()
        }
    }

    /// The storage the bot stands at is no other one, and it must have found the other's town.
    #[test]
    fn the_storage_of_the_nearest_found_town_is_opened() {
        const FOUND: u32 = 9;
        const NOT_FOUND: u32 = 10;
        let places = [[0.0; 3], [100.0, 0.0, 0.0], [200.0, 0.0, 0.0]];
        let guide = QuestGuide {
            services: (1..)
                .zip(places)
                .map(|(id, place)| GuideService {
                    kind: ServiceKind::Storage,
                    name: String::new(),
                    object: GuideObject {
                        place,
                        id: Some(id),
                        ..GuideObject::default()
                    },
                    faction: None,
                })
                .collect(),
            landmarks: [FOUND, NOT_FOUND, FOUND]
                .into_iter()
                .zip(places)
                .map(|(discovered, place)| GuideLandmark {
                    place,
                    discovered,
                    ..GuideLandmark::default()
                })
                .collect(),
            ..QuestGuide::default()
        };
        let mut notes = guided(guide);
        let world = World::with_progress(1, &[FOUND]);
        let Ok(Doing::Play(played)) = act_in(other_storage, &world, &mut notes) else {
            panic!("the other storage opens");
        };
        assert_eq!(
            played.choices.fill(UPDATE_STORAGE_SESSION_TYPE_INDEX),
            Some(&Fill::Storage(raw_id_of_level(3)))
        );
        assert_eq!(
            act_in(other_storage, &World::default(), &mut notes),
            Err("the bot found no other town with a storage yet".to_owned())
        );
    }

    #[test]
    fn only_an_offered_mission_against_players_is_taken() {
        let mission = |id: &str, pvp| GuideMission {
            id: id.to_owned(),
            pvp,
            ..GuideMission::default()
        };
        let mut notes = guided(QuestGuide {
            missions: vec![
                mission("craft", false),
                mission("fight", true),
                mission("raid", true),
            ],
            ..QuestGuide::default()
        });
        let offer = |id: &str, available| MissionParams {
            mission: lowercase_crc32(id),
            available,
            ..MissionParams::default()
        };
        let board = |offers| World::at_board(1, offers, Vec::new());
        let offers = vec![
            offer("craft", true),
            offer("fight", false),
            offer("raid", true),
        ];
        let Ok(Doing::Play(played)) = act_in(pvp_mission, &board(offers), &mut notes) else {
            panic!("the mission is taken");
        };
        assert_eq!(
            played.choices.fill(SELECT_PVP_MISSION_TYPE_INDEX),
            Some(&Fill::PvpMission(lowercase_crc32("raid")))
        );
        assert_eq!(
            act_in(pvp_mission, &board(vec![offer("craft", true)]), &mut notes),
            Err("the board offers no mission against players".to_owned())
        );
    }

    #[test]
    fn a_track_reward_is_one_the_bot_can_pay() {
        const DEAR: &str = "Dear";
        const FREE: &str = "Free";
        let mut notes = guided(QuestGuide {
            track_rewards: [(DEAR.to_owned(), 500), (FREE.to_owned(), 0)].into(),
            ..QuestGuide::default()
        });
        let (dear, free) = (lowercase_crc32(DEAR), lowercase_crc32(FREE));
        let track = |taken: &[u8]| World::with_reward_track(&[(dear, 1), (free, 1)], taken);
        let Ok(Doing::Play(played)) = act_in(track_reward, &track(&[]), &mut notes) else {
            panic!("the reward is taken");
        };
        assert_eq!(
            played.choices.fill(PURCHASE_REWARD_TYPE_INDEX),
            Some(&Fill::TrackReward {
                slot: 1,
                item: free,
                cost: 0
            })
        );
        assert!(act_in(track_reward, &track(&[0]), &mut notes).is_err());
    }

    #[test]
    fn the_next_track_starts_only_when_the_points_are_full() {
        const POINTS: u64 = 900;
        let track = |rank: u16, points: u64| {
            let mut notes = guided(QuestGuide {
                track_points: [(rank, points)].into(),
                ..QuestGuide::default()
            });
            act_in(track_reset, &World::default(), &mut notes)
        };
        assert!(matches!(track(0, 0), Ok(Doing::Play(_))));
        assert!(track(0, POINTS).is_err());
        assert!(track(1, 0).is_err());
    }

    #[test]
    fn only_a_quest_that_cannot_be_given_up_starts_again() {
        const INSTANCE: u64 = 7;
        const QUEST: &str = "FactionIntro_Covenant_02";
        let quest = ObjectiveRecord::available(lowercase_crc32(QUEST), INSTANCE);
        let world = World::with_objectives(vec![quest], Vec::new());
        let reset = |can_be_abandoned, kind: &str| {
            let mut notes = guided(QuestGuide {
                objectives: vec![GuideObjective {
                    id: QUEST.to_owned(),
                    kind: kind.to_owned(),
                    can_be_abandoned,
                    ..GuideObjective::default()
                }],
                ..QuestGuide::default()
            });
            act_in(quest_reset, &world, &mut notes)
        };
        assert!(reset(Some(true), "Journey").is_err());
        assert!(reset(None, "Journey").is_err());
        assert!(reset(Some(false), MAIN_STORY_KIND).is_err());
        let Ok(Doing::Play(played)) = reset(Some(false), "Journey") else {
            panic!("the quest starts again");
        };
        assert_eq!(
            played.choices.fill(RESET_OBJECTIVE_TYPE_INDEX),
            Some(&Fill::QuestReset(INSTANCE))
        );
    }

    #[test]
    fn a_queue_needs_the_level_and_no_group() {
        const LEVEL: u32 = 20;
        let guide = |required_level| QuestGuide {
            modes: vec![GuideMode {
                id: QUEUED_MODE.to_owned(),
                required_level,
                ..GuideMode::default()
            }],
            ..QuestGuide::default()
        };
        let mut notes = guided(guide(Some(LEVEL)));
        let at_level = |level| World::with_progress(level, &[]);
        assert_eq!(
            act_in(queue_join, &at_level(LEVEL - 1), &mut notes),
            Err(format!("{QUEUED_MODE} needs level {LEVEL}"))
        );
        assert!(matches!(
            act_in(queue_join, &at_level(LEVEL), &mut notes),
            Ok(Doing::Play(played)) if played.recipe == "arena_queue"
        ));
        let grouped = World::in_group_at([1; RAW_ID_LEN], [0.0, 0.0]);
        assert_eq!(
            act_in(queue_join, &grouped, &mut guided(guide(None))),
            Err("the bot is in a group: its leader joins the queue".to_owned())
        );
    }

    #[test]
    fn a_bait_needs_a_worn_pole() {
        const BAIT_INDEX: u32 = 20;
        const POLE_INDEX: u32 = 21;
        const POLE_SLOT: u32 = 33;
        let mut notes = guided(QuestGuide {
            items: vec![GuideItem {
                id: BAIT.to_owned(),
                index: Some(BAIT_INDEX),
                ..GuideItem::default()
            }],
            tools: vec![GuideTool {
                tradeskill: FISHING.to_owned(),
                item: String::new(),
                indexes: vec![POLE_INDEX],
            }],
            ..QuestGuide::default()
        });
        let item = |item_index| ItemRecord {
            quantity: 1,
            item_index,
            ..ItemRecord::EMPTY_SLOT
        };
        let pole = || [(POLE_SLOT, item(POLE_INDEX))];
        assert_eq!(
            act_in(pole_out, &World::with_items(pole(), Vec::new()), &mut notes),
            Err("the bag has no bait".to_owned())
        );
        let no_pole = World::with_items([], vec![item(BAIT_INDEX)]);
        assert_eq!(
            act_in(pole_out, &no_pole, &mut notes),
            Err("the bot wears no fishing pole".to_owned())
        );
        let ready = World::with_items(pole(), vec![item(BAIT_INDEX)]);
        assert!(matches!(
            act_in(pole_out, &ready, &mut notes),
            Ok(Doing::Play(played)) if played.recipe == POLE_RECIPE
        ));
        // With no pole in the hand no bait goes on it, and there is none to put away.
        assert_eq!(act_in(bait, &ready, &mut notes), Ok(Doing::Wait));
        assert_eq!(act_in(pole_away, &ready, &mut notes), Ok(Doing::Seen));
        assert_eq!(act_in(pole_gone, &ready, &mut notes), Ok(Doing::Seen));
    }

    #[test]
    fn the_part_of_the_own_instrument_is_played() {
        const FLUTE: u32 = 30;
        const GUITAR: u32 = 31;
        const INSTRUMENT_SLOT: u32 = 50;
        let sheet = |id: &str, index| GuideSheet {
            id: id.to_owned(),
            instrument: GuideTool {
                indexes: vec![index],
                ..GuideTool::default()
            },
            notes: Vec::new(),
        };
        let guide = QuestGuide {
            songs: vec![GuideSong {
                id: "Song".to_owned(),
                duration_s: 60.0,
                sheets: vec![sheet("Flute", FLUTE), sheet("Guitar", GUITAR)],
            }],
            ..QuestGuide::default()
        };
        let (_, own) = part_with(&guide, |index| index == GUITAR).expect("a part");
        assert_eq!(own.id, "Guitar");
        let errands = Errands::new(Arc::new(guide), 7);
        let guitar = ItemRecord {
            quantity: 1,
            item_index: GUITAR,
            ..ItemRecord::EMPTY_SLOT
        };
        let wear = |world: &World| {
            let scene = Scene {
                world,
                here: [0.0, 0.0],
                now_ms: 0,
                near: &[],
            };
            wear_instrument(&errands, &scene)
        };
        let in_bag = World::with_items([], vec![guitar]);
        assert_eq!(
            wear(&in_bag),
            Ok(Some(QuestNext::Item {
                act: ItemAct::Wear,
                index: GUITAR,
            }))
        );
        let worn = World::with_items([(INSTRUMENT_SLOT, guitar)], Vec::new());
        assert_eq!(wear(&worn), Ok(None));
        assert_eq!(
            wear(&World::default()),
            Err("the bot has no instrument of a song".to_owned())
        );
    }

    /// An act of a performance waits for its stage, then fails.
    #[test]
    fn an_act_of_a_song_waits_for_its_stage() {
        let world = World::default();
        let notes = Notes::default();
        let at = |now_ms| {
            let scene = Scene {
                world: &world,
                here: [0.0, 0.0],
                now_ms,
                near: &[],
            };
            let next = play("song_abort", Vec::new());
            at_stage(&scene, &notes, PerformanceStage::Playing, next)
        };
        assert_eq!(at(0), Doing::Wait);
        assert!(matches!(at(RESULT_MS), Doing::Failed(_)));
    }

    const OWN: [u8; RAW_ID_LEN] = [5; RAW_ID_LEN];

    #[test]
    fn the_own_camp_is_edited() {
        const CAMP: [u8; RAW_ID_LEN] = [6; RAW_ID_LEN];
        let camped = |id| {
            let camping = CampingState {
                current_camp: Some(CampRef {
                    id,
                    facet: facet_of_raw_id(&id),
                }),
                ..CampingState::default()
            };
            World::with_own_states(OWN, &[MemberState::Camping(camping)])
        };
        let edit = |world: &World| act_in(camp_edit, world, &mut Notes::default());
        assert_eq!(
            edit(&camped([0; RAW_ID_LEN])),
            Err("the bot has no camp".to_owned())
        );
        let Ok(Doing::Play(played)) = edit(&camped(CAMP)) else {
            panic!("the camp screen opens");
        };
        assert!(matches!(
            played.choices.fill(CANCEL_INTERACTION_TYPE_INDEX),
            Some(Fill::InteractionEnd { target, .. }) if *target == CAMP
        ));
    }

    #[test]
    fn a_travel_home_ends_at_the_house() {
        const FAR_M: f32 = 2.0 * HOUSE_ARRIVAL_M;
        let house = OwnedHouse {
            plot: PlotRef {
                id: [7; RAW_ID_LEN],
                facet: 7,
                extra: 0,
            },
            house_data: HouseDataRef::default(),
            position: [0.0; 3],
            taxes_due_ns: 0,
            purchased_ns: 0,
            territory: 0,
            buff_items_active: false,
            trophies: Vec::new(),
            decoration_score: 0.0,
            flag: false,
            handshake: false,
            fast_travel_ready_ns: 0,
            house_type: 0,
        };
        let owner = |travels| {
            let housing = PlayerHousingState {
                owned_houses: Some(FullList::first(vec![house.clone()])),
                is_fast_travel_channeling: Some(travels),
                ..PlayerHousingState::default()
            };
            World::with_own_states(OWN, &[MemberState::PlayerHousing(housing)])
        };
        let at = |world: &World, east, now_ms| {
            let scene = Scene {
                world,
                here: [east, 0.0],
                now_ms,
                near: &[],
            };
            house_arrived(&scene, &mut Notes::default())
        };
        assert_eq!(at(&owner(true), 0.0, 0), Ok(Doing::Wait));
        assert_eq!(at(&owner(false), FAR_M, 0), Ok(Doing::Wait));
        assert_eq!(at(&owner(false), 0.0, 0), Ok(Doing::Seen));
        assert!(matches!(
            at(&owner(false), FAR_M, HOUSE_ARRIVAL_MS),
            Ok(Doing::Failed(_))
        ));
        assert!(at(&World::default(), 0.0, 0).is_err(), "it has no house");
    }

    #[test]
    fn a_far_object_of_the_level_is_walked_to_first() {
        let world = World::default();
        assert_eq!(
            act_in(territory_board, &world, &mut Notes::default()),
            Ok(Doing::Walk(TERRITORY_BOARD.place, USE_REACH_M))
        );
    }

    #[test]
    fn a_horse_the_bot_cannot_pay_is_not_bought() {
        assert_eq!(
            act_in(buy_horse, &World::default(), &mut Notes::default()),
            Err(format!("the horse costs {HORSE_PRICE}, and the bot has 0"))
        );
    }

    /// Recipes that only a course plays: the bot plays the same messages from the recipe named.
    const COURSE_ONLY: &[(&str, &str)] = &[
        ("container_take_all", "as take_all"),
        ("finish_prompt", "as tutorial_lesson"),
        ("house_view", "as house_enter"),
        ("mount_and_dismount", "as mount, then dismount"),
        ("open_container", "as use_object"),
        ("press_object", "as pass_door"),
        ("siege_item_use", "as use_object"),
        ("trial_door", "as use_door"),
        ("trial_leave", "as dungeon_leave"),
        ("trigger_area", "the bot reports each area by itself"),
        ("use_device", "as pass_door"),
        ("war_signup_list", "as war_board"),
    ];

    /// Recipes the bot cannot play yet, with the fact that is missing.
    const NO_CALLER: &[(&str, &str)] = &[
        (
            "furniture_storage",
            "how the client makes the object id of placed furniture is Unknown",
        ),
        (
            "furniture_use",
            "how the client makes the object id of placed furniture is Unknown",
        ),
        (
            "project_take",
            "how the client draws the missions of a project from the seed is Unknown",
        ),
    ];

    /// The judge names recipes and plays none.
    const JUDGE_FILE: &str = "verdict.rs";
    /// The parts of `brain.rs` that name actions and play none, by their first and last text.
    const LISTS_FILE: &str = "brain.rs";
    const LISTS: [(&str, &str); 4] = [
        ("pub const ACTIONS:", "];"),
        ("const FIGHT:", "];"),
        ("const MOVE:", "];"),
        ("pub fn actions(self)", "\n    }\n"),
    ];

    /// The name of the text constant that `line` defines.
    fn constant_of(line: &str) -> Option<&str> {
        let line = line.trim_start();
        let line = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        let (name, _) = line.strip_prefix("const ")?.split_once(": &str = ")?;
        Some(name)
    }

    /// The code lines of the bot with no tests, comments, imports and lists of actions.
    fn code_lines() -> Vec<String> {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut lines = Vec::new();
        for entry in std::fs::read_dir(folder).expect("the sources") {
            let path = entry.expect("a source").path();
            if path.ends_with(JUDGE_FILE) {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("the source reads");
            let mut code = text
                .split("mod tests {")
                .next()
                .unwrap_or_default()
                .to_owned();
            if path.ends_with(LISTS_FILE) {
                for (first, last) in LISTS {
                    let from = code.find(first).expect(first);
                    let len = code[from..].find(last).expect(last) + last.len();
                    code.replace_range(from..from + len, "");
                }
            }
            let mut import = false;
            for line in code.lines() {
                import |= line.starts_with("use ") || line.starts_with("pub use ");
                if !import && !line.trim_start().starts_with("//") {
                    lines.push(line.to_owned());
                }
                import &= !line.ends_with(';');
            }
        }
        lines
    }

    /// A new recipe needs a caller, or a line above that says why it has none; a recipe that got
    /// a caller leaves the lists.
    #[test]
    fn each_recipe_has_a_caller_or_a_reason() {
        let lines = code_lines();
        let words: BTreeSet<&str> = lines
            .iter()
            .filter(|line| constant_of(line).is_none())
            .flat_map(|line| line.split(|letter: char| !letter.is_alphanumeric() && letter != '_'))
            .collect();
        let is_called = |name: &str| {
            let quoted = format!("\"{name}\"");
            lines
                .iter()
                .filter(|line| line.contains(&quoted))
                .any(|line| constant_of(line).is_none_or(|constant| words.contains(constant)))
        };
        let recipes = read_recipes(Path::new(RECIPES_DIR)).expect("the recipes read");
        for action in ACTIONS {
            let has_recipe = recipes.iter().any(|recipe| recipe.action == action);
            assert!(has_recipe, "the action {action} has no recipe");
        }
        let listed = |name: &str| {
            let of_name = |(listed, _): &&(&str, &str)| *listed == name;
            COURSE_ONLY.iter().chain(NO_CALLER).filter(of_name).count()
        };
        for (name, _) in COURSE_ONLY.iter().chain(NO_CALLER) {
            let known = recipes.iter().any(|recipe| recipe.name == *name);
            assert!(known, "{name} is listed and no recipe");
        }
        for recipe in recipes.iter().filter(|recipe| recipe.status.plays()) {
            let name = recipe.name.as_str();
            match (is_called(name), listed(name)) {
                (true, 0) | (false, 1) => {}
                (true, _) => panic!("{name} has a caller now: take it off the list"),
                (false, 0) => panic!("{name} has no caller and no reason"),
                (false, _) => panic!("{name} is listed more than once"),
            }
        }
    }

    /// Live 2026-12-26 02:23:41 UTC: a recipe with no value for its message ended the session.
    #[test]
    fn an_act_gives_each_value_that_its_recipe_needs() {
        let recipes = read_recipes(Path::new(RECIPES_DIR)).expect("the recipes read");
        let world = World::default();
        let mut played = 0;
        for act in STOPS.iter().flat_map(|stop| stop.acts) {
            let Ok(Doing::Play(play)) = act_in(*act, &world, &mut Notes::default()) else {
                continue;
            };
            played += 1;
            let recipe = recipes
                .iter()
                .find(|recipe| recipe.name == play.recipe)
                .expect("a recipe");
            for (type_index, ..) in recipe.sends() {
                let given = !play.choices.sends(type_index)
                    || play.choices.fill(type_index).is_some()
                    || Need::of(type_index) != Some(Need::Own);
                assert!(given, "{}: {type_index} has no value", recipe.name);
            }
        }
        assert!(played > 1);
    }

    #[test]
    fn a_bot_goes_back_to_the_floor_before_an_act() {
        const FLOOR: [f32; 2] = [5.0, 5.0];
        const BEAM: [f32; 2] = [9.0, 5.0];
        const HALF_WAY: [f32; 2] = [7.0, 5.0];
        let on_floor = World::default().over_floor(HANG_DISTANCE - 1);
        let on_beam = World::default().over_floor(HANG_DISTANCE);
        let steps = |walk: &[(&World, [f32; 2], u64)]| {
            let mut errands = Errands::new(Arc::new(QuestGuide::default()), 7);
            let mut tour = Tour::default();
            let mut step = |(world, here, now_ms): (&World, [f32; 2], u64)| {
                let scene = Scene {
                    world,
                    here,
                    now_ms,
                    near: &[],
                };
                match tour.step(&mut errands, &scene) {
                    Some(QuestNext::Walk { to, .. }) => Some(to.place),
                    Some(QuestNext::Play { .. }) => None,
                    next => panic!("neither a walk nor an act: {next:?}"),
                }
            };
            walk.iter().map(|at| step(*at)).collect::<Vec<_>>()
        };
        let then = ACT_PAUSE_MS;
        assert_eq!(
            steps(&[
                (&on_floor, FLOOR, 0),
                (&on_beam, BEAM, then),
                (&on_floor, HALF_WAY, then + 1),
                (&on_floor, FLOOR, then + 2),
            ]),
            [
                None,
                Some([BEAM[0] - STRAIGHT_M, BEAM[1]]),
                Some(FLOOR),
                None
            ],
            "a flat place on the way does not end the walk"
        );
        assert_eq!(
            steps(&[
                (&on_floor, FLOOR, 0),
                (&on_beam, BEAM, then),
                (&on_beam, BEAM, then + OFF_A_THING_MS),
            ])[2],
            None,
            "it goes on where it cannot get off"
        );
        let mut tour = Tour::default();
        let late = then + OFF_A_THING_MS;
        let mut walks = |world: &World, here: [f32; 2], now_ms: u64| {
            let scene = Scene {
                world,
                here,
                now_ms,
                near: &[],
            };
            tour.off_a_thing(&scene).is_some()
        };
        assert!(!walks(&on_floor, FLOOR, 0));
        assert!(walks(&on_beam, BEAM, then));
        assert!(!walks(&on_beam, BEAM, late));
        assert!(!walks(&on_beam, BEAM, late + 1), "no new try from there");
        assert!(!walks(&on_floor, FLOOR, late + 2));
        assert!(walks(&on_beam, BEAM, late + 3), "it was on the floor");
    }

    #[test]
    fn a_bot_goes_back_to_the_open_ground_before_each_move() {
        const FAR_M: f32 = 60.0;
        let world = World::default();
        let mut errands = Errands::new(Arc::new(QuestGuide::default()), 7);
        let mut tour = Tour::default();
        let [east, north] = OPEN_GROUND;
        for (now_ms, off_m) in [(0, 0.0), (1, FAR_M), (2, NEAR_PLACE_M - 1.0), (3, ARRIVE_M)] {
            let scene = Scene {
                world: &world,
                here: [east, north + off_m],
                now_ms: now_ms * ACT_PAUSE_MS,
                near: &[],
            };
            let next = tour.step(&mut errands, &scene);
            if off_m > OPEN_GROUND_NEAR_M {
                let Some(QuestNext::Walk { to, .. }) = next else {
                    panic!("no walk back from {off_m} m: {next:?}");
                };
                assert_eq!(to.place, OPEN_GROUND);
            } else {
                assert!(matches!(next, Some(QuestNext::Play { .. })), "{next:?}");
            }
        }
    }

    #[test]
    fn no_other_chore_comes_between_two_acts_of_a_stop() {
        let world = World::default();
        let mut errands = Errands::new(Arc::new(QuestGuide::default()), 7);
        let mut tour = Tour::default();
        let mut acts = Vec::new();
        let mut now_ms = 0;
        while acts.len() < 2 {
            let scene = Scene {
                world: &world,
                here: OPEN_GROUND,
                now_ms,
                near: &[],
            };
            if let Some(QuestNext::Play { .. }) = tour.step(&mut errands, &scene) {
                acts.push(tour.acts(now_ms));
            }
            now_ms += ACT_PAUSE_MS;
        }
        assert_eq!(
            acts,
            [false, true],
            "the emote is one act, the moves are more"
        );
        assert!(!tour.acts(now_ms + ACTING_MS));
    }

    #[test]
    fn a_bot_goes_through_its_stops_once() {
        let world = World::default();
        let mut errands = Errands::new(Arc::new(QuestGuide::default()), 7);
        let mut tour = Tour::default();
        let here = [0.0, 0.0];
        let mut played = 0;
        for turn in 0..u64::try_from(STOPS.len()).unwrap_or(u64::MAX) * 8 {
            let scene = Scene {
                world: &world,
                here,
                now_ms: turn * ACT_PAUSE_MS,
                near: &[],
            };
            match tour.step(&mut errands, &scene) {
                Some(QuestNext::Play { .. }) => played += 1,
                Some(_) => {}
                None => break,
            }
        }
        assert!(played > 0, "the first stop needs nothing");
        assert_eq!(tour.lines().len(), STOPS.len());
    }
}
