// SPDX-License-Identifier: AGPL-3.0-or-later
//! The result of each action a bot plays: what the client shows after it, held against what the
//! action must bring ([`Expect`]). The expected results come from the retail captures of the
//! recipes and from the client's own data, never from a server rule. An action whose result no
//! capture shows is [`Verdict::Unknown`]: the report names it, it never counts as passed.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use nw_formats::objectstream::lowercase_crc32;
use nw_messages::RAW_ID_LEN;
use nw_messages::appearance::PlayerLook;
use nw_messages::arena::PLAYER_ARENA_TYPE_INDEX;
use nw_messages::combat_effects::{
    AUTHORITATIVE_PROJECTILE_TYPE_INDEX, TURRET_HITSCAN_RESULT_TYPE_INDEX,
};
use nw_messages::contracts::{
    CONTRACT_CREATED_TYPE_INDEX, CONTRACT_RESOLVED_TYPE_INDEX, CONTRACTS_FOUND_TYPE_INDEX, reason,
};
use nw_messages::facet::{
    ACCEPT_OBJECTIVE_TYPE_INDEX, CUTSCENE_END_FINALIZED_TYPE_INDEX,
    RECEIVE_STORAGE_SEARCH_ITEMS_TYPE_INDEX,
};
use nw_messages::faction_state::FACTION_TYPE_INDEX;
use nw_messages::fishing::FISHING_TYPE_INDEX;
use nw_messages::game_mode::{
    ROLE_SELECTION_CANCELED_TYPE_INDEX, START_MATCHMAKING_ROLE_SELECTION_TYPE_INDEX,
};
use nw_messages::generic_invite::INVITE_FAILED_TYPE_INDEX;
use nw_messages::interactor::INTERACTOR_TYPE_INDEX;
use nw_messages::item_calls::REMOVE_ALL_ITEMS_FROM_LOADOUT_TYPE_INDEX;
use nw_messages::items::ITEM_LOCKED;
use nw_messages::lookups::{CONTRACTS_LOOKED_UP_TYPE_INDEX, LOBBY_COUNTS_TYPE_INDEX};
use nw_messages::loot::GLOBAL_STORAGE_TYPE_INDEX;
use nw_messages::meta_achievements::{CATEGORY_PROGRESS_TYPE_INDEX, SUMMARY_TYPE_INDEX};
use nw_messages::mount::DYE_CHANNELS;
use nw_messages::music::PerformanceStage;
use nw_messages::objectives::{OBJECTIVES_TYPE_INDEX, TaskEntry};
use nw_messages::p2p_trade::{ITEMS_RESPONSE_TYPE_INDEX, OfferedStack};
use nw_messages::reward_track::REWARD_TRACK_TYPE_INDEX;
use nw_messages::seasons::SEASONS_REWARDS_TYPE_INDEX;
use nw_messages::social::SocialCall;
use nw_messages::social::chat::ChatCall;
use nw_messages::social::group_calls::ADD_FINDER_MEMBER_SUCCESS_TYPE_INDEX;
use nw_messages::social::group_data::{FLAG_RAID_ASSISTANT, FLAG_RAID_LEADER};
use nw_messages::social::group_finder::{
    ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX, CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX,
    DECLINE_APPLICATION_INVITE_SUCCESS_TYPE_INDEX, GET_GROUP_LIST_SUCCESS_TYPE_INDEX,
    GET_GROUP_SUCCESS_TYPE_INDEX, GroupFinderCall, REJECT_APPLICATION_SUCCESS_TYPE_INDEX,
    REMOVE_APPLICATION_SUCCESS_TYPE_INDEX, REMOVE_MEMBER_SUCCESS_TYPE_INDEX,
    SUBMIT_APPLICATION_SUCCESS_TYPE_INDEX, UPDATE_GROUP_SUCCESS_TYPE_INDEX,
    UPDATE_MEMBER_SUCCESS_TYPE_INDEX,
};
use nw_messages::social::groups::{GroupCall, RAID_PERMISSION_ASSISTANT, RAID_PERMISSION_LEADER};
use nw_messages::social::guilds::{
    GUILD_DATA_UPDATED_TYPE_INDEX, GuildCall, NAME_AVAILABLE_TYPE_INDEX, ORDERED_GUILDS_TYPE_INDEX,
};
use nw_messages::social::players::PlayerCall;
use nw_messages::spreadshot::SPREADSHOT_PROCESSED_TYPE_INDEX;
use nw_messages::title_choice::SOCIAL_TYPE_INDEX;
use nw_messages::titles::RECEIVE_AVAILABLE_TITLES_TYPE_INDEX;
use nw_messages::transmog::{ENABLE_SKIN_SUCCESS_TYPE_INDEX, SKIN_DYE_TYPE_INDEX};
use nw_messages::travel::{
    MOVE_ITEM_RESULT_TYPE_INDEX, PLACE_ITEM_RESULT_TYPE_INDEX, TAXES_DUE_TYPE_INDEX,
    UNSTUCK_ACCEPTED_TYPE_INDEX, WAYPOINTS_TYPE_INDEX,
};
use nw_messages::travel_states::OwnedHouse;
use nw_messages::war_signup::{
    REQUEST_KICK_PLAYER_TYPE_INDEX, REQUEST_LEAVE_TYPE_INDEX,
    REQUEST_REMOVE_FROM_ROSTER_TYPE_INDEX, REQUEST_SET_PERMISSIONS_TYPE_INDEX,
    SET_ROSTER_RESPONSE_RECEIVED_TYPE_INDEX, SIGNUP_COUNT_RECEIVED_TYPE_INDEX, WarPlayer,
};

use crate::body_state;
use crate::brain::{
    CATACOMB_QUEUE, DISMOUNT, EXPEDITION_LEAVE, EXPEDITION_QUEUE, RESPAWN, SUMMON, USE_CONSUMABLE,
    distance,
};
use crate::deaths_door::GIVE_UP_RECIPE;
use crate::duet::{DUEL_MODE, FRIEND_ACCEPT};
use crate::errand::GATHER_TOOL_RECIPE;
use crate::fish::POLE_RECIPE;
use crate::growth::Progress;
use crate::holdings::Sign;
use crate::loot::LOOT_RECIPE;
use crate::quest::{EMOTE_RECIPE, SKIP_TUTORIAL_RECIPE};
use crate::recipe::{MadeCall, NOT_FROM_RETAIL, Recipe, RecipeStatus};
use crate::rescue::REVIVE_RECIPE;
use crate::sends::Fill;
use crate::spread::SPREAD_SHOT_RECIPE;
use crate::tour::{DESK_RECIPE, desk_access};
use crate::turret_slices::TURRET_SLICES;
use crate::wardrobe::POTION_SLOT;
use crate::world::{TurretUser, World};

/// How long the bot waits for the result of an action, ms (Inferred: the retail answers come
/// within a second; a craft of many items and a lost datagram take longer).
const RESULT_MS: u64 = 10_000;
/// How long it waits for the arrival of a fast travel or in another world, ms: the channel, the
/// film and the loading screen.
const ARRIVAL_MS: u64 = 60_000;
/// How near the landmark a fast travel ends, m.
const ARRIVAL_M: f32 = 150.0;
/// The name of a new login in the report.
const LOGIN_AGAIN: &str = "login_again";
/// The packed sheet columns of a performance with no sheet chosen.
const NO_SHEET: u16 = 0;
/// The recipe of a purchase at a horse shop.
const HORSE_SHOP_RECIPE: &str = "horse_shop_buy";
/// The own state of the spectator view (`Javelin::PvPSpectatorCamControllerReplicatedState`): its
/// second value is 1 while the view is on and 0 after it.
const SPECTATOR_CAM_TYPE_INDEX: u64 = 6817;
/// The recipes that watch a scene of a quest: the last message of each says that it is over.
const SCENE_RECIPES: [&str; 3] = [
    "watch_cinematic",
    "watch_cutscene",
    "watch_object_cinematic",
];
const SECONDS_PER_MINUTE: u64 = 60;
const MINUTES_PER_HOUR: u64 = 60;
const HOURS_PER_DAY: u64 = 24;

/// What an action must bring, with what the bot had before it.
#[derive(Debug, Clone, PartialEq)]
enum Expect {
    /// This item instance is worn in this paperdoll slot.
    Worn { slot: u32, instance: Vec<u8> },
    /// The bag holds at most this many of this item.
    AtMost { item: u32, count: u32 },
    /// The bag holds more of some item than it did, or the bot has more coins or repair parts.
    Gain {
        items: BTreeMap<u32, u32>,
        coins: u64,
        parts: (u16, u64),
    },
    /// The bot has exactly this many coins.
    Coins(u64),
    /// An objective of this template is in the journal.
    Quest(u32),
    /// No objective of this template is in the journal.
    NoQuest(u32),
    /// A mission of this id is in the journal.
    Mission(u32),
    /// The open board shows that the bot took the mission of this id.
    Taken(u32),
    /// The objective of this instance left the journal.
    InstanceGone(u64),
    /// The own faction.
    Faction(u8),
    /// Whether the bot rides.
    Mounted(bool),
    /// The states of the own objectives' tasks are not these any more.
    TasksMoved(Vec<TaskEntry>),
    /// The bot stands near this place.
    Near([f32; 2]),
    /// The bot lives.
    Alive,
    /// The bot does not lie at death's door any more.
    OffDeathsDoor,
    /// The own body is in this state ([`crate::body_state`]).
    Body(u64),
    /// The player of this facet entity, who was down, lives.
    Raised(u64),
    /// This point of this pool holds a point.
    Point { pool: u32, point: u32 },
    /// This many attribute points are left.
    AttributesLeft(u32),
    /// The worn stack in this paperdoll slot is smaller than this.
    WornFewer { slot: u32, count: u32 },
    /// The bag holds exactly these counts of items.
    Bag(BTreeMap<u32, u32>),
    /// The character level.
    Level(u32),
    /// The templates of the objectives in the journal.
    Journal(BTreeSet<u32>),
    /// The bag item of this instance has its full durability.
    Repaired(Vec<u8>),
    /// The worn items have their full durability.
    WornRepaired,
    /// The bag items lack less durability than this.
    BagDamageBelow(u32),
    /// The bot has fewer repair parts (rank and points) than this.
    PartsBelow((u16, u64)),
    /// The bot has fewer coins than this.
    CoinsBelow(u64),
    /// The bag holds fewer repair kits than this.
    KitsBelow(u32),
    /// The bot has more coins than this.
    CoinsAbove(u64),
    /// This item instance is not worn.
    NotWorn { slot: u32, instance: Vec<u8> },
    /// The bag holds fewer of some item than it did.
    Loss(BTreeMap<u32, u32>),
    /// The mount in use.
    Mount(u32),
    /// The title the bot shows.
    Title(u32),
    /// The camp skin in use.
    CampSkin(u32),
    /// A camp of the bot stands.
    Camped,
    /// The own contract of this id is not open any more.
    OrderGone([u8; RAW_ID_LEN]),
    /// The points of this ability pool are all given back.
    PoolEmpty(u32),
    /// The attribute points are all given back.
    AttributesFree,
    /// This square of the season card has its stamp.
    Stamped([u8; 2]),
    /// The reward at this slot of the reward track is taken.
    TrackRewardTaken(u8),
    /// The bot drew more new season tasks than this.
    RerollsAbove(u8),
    /// The bot filled more season cards than this.
    CardsAbove(u16),
    /// The bot has this many houses.
    Houses(usize),
    /// Whether the bot is in a house plot.
    InPlot(bool),
    /// The bot picked up the furniture it placed.
    PickedUp,
    /// Whether the bot is in a company.
    InCompany(bool),
    /// Whether the bot is in a group.
    InGroup(bool),
    /// Whether the bot trades with another player.
    Trading(bool),
    /// The own offer of the open trade holds these counts of items.
    Offered(BTreeMap<u32, u32>),
    /// The own offer of the open trade holds this many coins.
    OfferedCoins(u64),
    /// The own offer of the open trade is locked.
    OfferLocked,
    /// Whether a generic invite (a trade, a duel) of the bot or to it is open.
    Invited(bool),
    /// The company has more open invites than this, or this character is a member already.
    CompanyAsked { character: String, above: u64 },
    /// Whether this character is a member of the company.
    CompanyMember { character: String, member: bool },
    /// This member of the company has this rank.
    CompanyRank { character: String, rank: u16 },
    /// The message of the company.
    CompanyNote(String),
    /// The daily withdrawal limit of the company treasury, hundredths of a coin.
    WithdrawalLimit(u64),
    /// The hour the sieges of the company start.
    SiegeHour(f32),
    /// The bot has more open group invites than this, or is in a group.
    GroupAsked(usize),
    /// The own group is one of a raid.
    InRaid,
    /// The group shows this role at this character.
    Role { character: String, role: u8 },
    /// The group shows this flag at this character.
    Right { character: String, flag: u8 },
    /// The group shows another count of pings than this at this character.
    Pinged { character: String, was: u8 },
    /// This character is in another group of the raid than in this one.
    Moved { character: String, was: Option<u64> },
    /// Whether the bot has a listing in the Group Finder.
    Listed(bool),
    /// The Group Finder answer of this type came more often than this.
    Answered { answer: u64, above: u32 },
    /// The own line came back in this channel, after this line number.
    Said {
        character: String,
        channel: u32,
        body: String,
        after: u64,
    },
    /// This character is a friend.
    Friend(String),
    /// Whether the bot blocks this character.
    Blocks { character: String, blocked: bool },
    /// Whether the bot mutes the chat of this character.
    Mutes { character: String, muted: bool },
    /// This player search found this character.
    Found {
        request: [u8; RAW_ID_LEN],
        character: String,
    },
    /// The bot is in the game mode of this id (CRC-32).
    Mode(u32),
    /// This sign came more often than this.
    Came { sign: Sign, above: u32 },
    /// Whether the bot has a performance.
    Performing(bool),
    /// The stage of the own performance.
    Stage(PerformanceStage),
    /// The song of the own performance (CRC-32 of its id).
    Song(u32),
    /// Whether the bot is in a queue for a game mode.
    InQueue(bool),
    /// The bot entered a world more often than this.
    EntriesAbove(u32),
    /// Whether the bot is signed up for the war of this territory.
    WarSignup { territory: u16, signed: bool },
    /// Whether the bot uses a siege turret.
    Gunning(bool),
    /// The reward chosen in the own performance (CRC-32 of its id).
    Reward(u32),
    /// A sheet is chosen in the own performance.
    SheetChosen,
    /// The match shows that the bot is ready.
    Ready,
    /// The own gear set of this number has this name.
    LoadoutName { loadout: u8, name: String },
    /// The own gear set of this number holds no item.
    LoadoutEmpty(u8),
    /// A trade skill has more points than here.
    SkillAbove(BTreeMap<u32, Progress>),
    /// The own mount of this id (CRC-32) has this name.
    MountName { mount: u32, name: String },
    /// Whether the own gear set of this number holds an item for this paperdoll slot.
    LoadoutSlot { loadout: u8, slot: u32, held: bool },
    /// No own gear set holds the item of this owned-items key.
    KeyFree(u16),
    /// Whether the bag item of this instance is locked.
    Locked { instance: Vec<u8>, locked: bool },
    /// The bag item of this instance has this gear score.
    GearScore { instance: Vec<u8>, score: u32 },
    /// The own mount of this id (CRC-32) has these colors.
    MountDye { mount: u32, dye: [u8; DYE_CHANNELS] },
    /// The own look.
    Look(PlayerLook),
    /// The own pronoun type.
    Pronoun(u8),
    /// The company treasury has less than this, hundredths of a coin.
    TreasuryBelow(u64),
    /// This character is in this group of the war roster and has this right.
    OnRoster {
        character: String,
        group: Option<u32>,
        permission: Option<u8>,
    },
    /// This character is not on the war roster.
    OffRoster(String),
    /// Whether standby players take a free place of the army.
    Backfill(bool),
    /// The account has fewer tokens of this entitlement than this.
    TokensBelow { token: &'static str, count: u32 },
    /// The account has more tokens of this entitlement than this.
    TokensAbove { token: String, count: u32 },
    /// The perk of this place of the worn item in this slot is another one than this.
    PerkFilled { slot: u32, at: usize, was: u32 },
}

impl Expect {
    /// Whether `world` shows it.
    fn met(&self, world: &World) -> bool {
        let social = world.social();
        match self {
            Self::Worn { slot, instance } => world
                .worn(*slot)
                .is_some_and(|item| item.instance.as_slice() == instance.as_slice()),
            Self::AtMost { item, count } => world.count_of(*item) <= *count,
            Self::Gain {
                items,
                coins,
                parts,
            } => {
                world.coins() > *coins
                    || world.repair_parts() > *parts
                    || world
                        .held_items()
                        .iter()
                        .any(|(item, count)| *count > items.get(item).copied().unwrap_or_default())
            }
            Self::Coins(coins) => world.coins() == *coins,
            Self::Quest(id) => has_quest(world, *id),
            Self::NoQuest(id) => !has_quest(world, *id),
            Self::Mission(id) => world
                .own_objectives()
                .iter()
                .any(|record| record.mission == *id),
            Self::Taken(id) => world
                .board_offers()
                .iter()
                .any(|offer| offer.mission == *id && offer.taken_at_ns != 0),
            Self::InstanceGone(instance) => world
                .own_objectives()
                .iter()
                .all(|record| record.instance != *instance),
            Self::Faction(faction) => world.faction() == *faction,
            Self::Mounted(mounted) => world.mounted() == *mounted,
            Self::TasksMoved(tasks) => world.own_tasks() != tasks.as_slice(),
            Self::Near(place) => world
                .own_place()
                .is_some_and(|here| distance([here.x, here.y], *place) <= ARRIVAL_M),
            Self::Alive => world.own_dead() == Some(false),
            Self::OffDeathsDoor => !world.own_downed(),
            Self::Body(state) => world.own_state().and_then(body_state::of) == Some(*state),
            Self::Raised(player) => world.lives(*player),
            Self::Point { pool, point } => world.owns_point(*pool, *point),
            Self::AttributesLeft(points) => world.unspent_attributes() == Some(*points),
            Self::WornFewer { slot, count } => {
                world.worn(*slot).map_or(0, |item| item.quantity) < *count
            }
            Self::Bag(items) => world.held_items() == *items,
            Self::Level(level) => world.level() == *level,
            Self::Journal(quests) => journal(world) == *quests,
            Self::Repaired(instance) => world.bag().iter().any(|item| {
                item.instance.as_slice() == instance.as_slice()
                    && item.durability == item.max_durability
            }),
            Self::WornRepaired => world.worn_damage() == 0,
            Self::BagDamageBelow(damage) => world.bag_damage() < *damage,
            Self::PartsBelow(parts) => world.repair_parts() < *parts,
            Self::CoinsBelow(coins) => world.coins() < *coins,
            Self::KitsBelow(kits) => kits_of(world) < *kits,
            Self::CoinsAbove(coins) => world.coins() > *coins,
            Self::NotWorn { slot, instance } => world
                .worn(*slot)
                .is_none_or(|item| item.instance.as_slice() != instance.as_slice()),
            Self::Loss(items) => {
                let now = world.held_items();
                items
                    .iter()
                    .any(|(item, count)| now.get(item).copied().unwrap_or_default() < *count)
            }
            Self::Mount(mount) => world.own_mount() == Some(*mount),
            Self::Title(title) => world.holdings().title() == Some(*title),
            Self::CampSkin(skin) => world.holdings().camp_skin() == Some(*skin),
            Self::Camped => world.holdings().camped(),
            Self::OrderGone(id) => world.holdings().orders().iter().all(|own| own.id != *id),
            Self::PoolEmpty(pool) => world.spent_points(*pool) == 0,
            Self::AttributesFree => !world.holdings().spent_attributes(),
            Self::Stamped(square) => world.holdings().season().is_stamped(*square),
            Self::RerollsAbove(rerolls) => world.holdings().season().rerolls() > *rerolls,
            Self::CardsAbove(cards) => world.holdings().season().cards_done() > *cards,
            Self::Houses(count) => world.holdings().houses().len() == *count,
            Self::InPlot(inside) => world.holdings().inside().is_some() == *inside,
            Self::PickedUp => world.holdings().furniture().is_none(),
            Self::InCompany(member) => world.holdings().in_company() == *member,
            Self::InGroup(member) => world.own_group().is_some() == *member,
            Self::Trading(open) => social.trade().open == *open,
            Self::Offered(items) => social.trade().own.items == *items,
            Self::OfferedCoins(coins) => social.trade().own.coins == *coins,
            Self::OfferLocked => social.trade().own.locked,
            Self::Invited(open) => world.generic_invite() == *open,
            Self::CompanyAsked { character, above } => {
                social.company().open_invites() > *above || social.company().has(character)
            }
            Self::CompanyMember { character, member } => social.company().has(character) == *member,
            Self::CompanyRank { character, rank } => {
                social.company().rank_of(character) == Some(*rank)
            }
            Self::CompanyNote(note) => social.company().note() == note,
            Self::WithdrawalLimit(limit) => social.company().withdrawal_limit() == Some(*limit),
            Self::SiegeHour(hour) => social.company().sieges_start_at(*hour),
            Self::GroupAsked(above) => social.invites_out() > *above || world.own_group().is_some(),
            Self::InRaid => world.group_raid().is_some(),
            Self::Role { character, role } => social
                .fellow(character)
                .is_some_and(|(_, fellow)| fellow.role == *role),
            Self::Right { character, flag } => social
                .fellow(character)
                .is_some_and(|(_, fellow)| fellow.flags & flag == *flag),
            Self::Pinged { character, was } => social
                .fellow(character)
                .is_some_and(|(_, fellow)| fellow.pings != *was),
            Self::Moved { character, was } => social
                .fellow(character)
                .is_some_and(|(entity, _)| Some(entity) != *was),
            Self::Listed(listed) => social.finder().listing().is_some() == *listed,
            Self::Answered { answer, above } => social.finder().answers(*answer) > *above,
            Self::Said {
                character,
                channel,
                body,
                after,
            } => social.heard(character, *channel, body, *after),
            Self::Friend(character) => social.is_friend(character),
            Self::Blocks { character, blocked } => social.blocks(character) == *blocked,
            Self::Mutes { character, muted } => social.mutes(character) == *muted,
            Self::Found { request, character } => social.found(request, character),
            Self::Mode(mode) => world.running_mode() == Some(*mode),
            Self::Came { sign, above } => world.holdings().signs(*sign) > *above,
            Self::Performing(performs) => world.own_performance().is_some() == *performs,
            Self::Stage(stage) => world
                .own_performance()
                .is_some_and(|performance| performance.stage == Some(*stage)),
            Self::Song(song) => world
                .own_performance()
                .is_some_and(|performance| performance.song == Some(*song)),
            Self::InQueue(waits) => world.holdings().queues().is_empty() != *waits,
            Self::EntriesAbove(entries) => world.entries() > *entries,
            Self::WarSignup { territory, signed } => {
                world.holdings().signups().contains_key(territory) == *signed
            }
            Self::Gunning(uses) => {
                world
                    .turrets(TURRET_SLICES)
                    .iter()
                    .any(|turret| turret.user == TurretUser::Own)
                    == *uses
            }
            Self::Reward(reward) => world
                .own_performance()
                .is_some_and(|performance| performance.reward == Some(*reward)),
            Self::SheetChosen => world
                .own_performance()
                .and_then(|performance| performance.sheets)
                .is_some_and(|sheets| sheets != NO_SHEET),
            Self::TrackRewardTaken(slot) => world.holdings().reward_track().took(*slot),
            Self::Ready => world.own_ready(),
            Self::LoadoutName { loadout, name } => world
                .holdings()
                .loadout(*loadout)
                .is_some_and(|set| set.name == name.as_bytes()),
            Self::LoadoutEmpty(loadout) => world
                .holdings()
                .loadout(*loadout)
                .is_some_and(|set| set.slots.is_empty()),
            Self::SkillAbove(skills) => world
                .growth()
                .skills()
                .iter()
                .any(|(skill, now)| *now > skills.get(skill).copied().unwrap_or_default()),
            Self::MountName { mount, name } => {
                world.holdings().mount_name(*mount) == Some(name.as_bytes())
            }
            Self::LoadoutSlot {
                loadout,
                slot,
                held,
            } => world.holdings().loadout_key(*loadout, *slot).is_some() == *held,
            Self::KeyFree(key) => !world.holdings().loadouts_hold(*key),
            Self::Locked { instance, locked } => world.bag().iter().any(|item| {
                item.instance.as_slice() == instance.as_slice()
                    && (item.flags & ITEM_LOCKED != 0) == *locked
            }),
            Self::GearScore { instance, score } => world.bag().iter().any(|item| {
                item.instance.as_slice() == instance.as_slice() && item.gear_score == *score
            }),
            Self::MountDye { mount, dye } => world.holdings().mount_dye(*mount) == *dye,
            Self::Look(look) => world.holdings().look() == Some(*look),
            Self::TokensBelow { token, count } => world.holdings().entitlement(token) < *count,
            Self::TokensAbove { token, count } => world.holdings().entitlement(token) > *count,
            Self::OnRoster {
                character,
                group,
                permission,
            } => world
                .holdings()
                .roster_place(character)
                .is_some_and(|(place, own)| {
                    group.is_none_or(|group| group == place.group)
                        && permission.is_none_or(|right| right == own.permission)
                }),
            Self::OffRoster(character) => world.holdings().roster_place(character).is_none(),
            Self::Backfill(on) => world.holdings().backfill() == Some(*on),
            Self::TreasuryBelow(before) => world.holdings().treasury() < *before,
            Self::Pronoun(pronoun) => world.holdings().pronoun() == Some(*pronoun),
            Self::PerkFilled { slot, at, was } => world
                .worn(*slot)
                .and_then(|item| item.perks.get(*at))
                .is_some_and(|perk| perk != was),
        }
    }

    /// Why this result may miss though the action worked; `None` when it must come.
    const fn doubt(&self) -> Option<&'static str> {
        match self {
            Self::SkillAbove(_) => {
                Some("a quest node or a recipe with no trade skill gives no points")
            }
            _ => None,
        }
    }

    /// How long the result may take, ms.
    const fn wait_ms(&self) -> u64 {
        match self {
            Self::Near(_) | Self::EntriesAbove(_) => ARRIVAL_MS,
            _ => RESULT_MS,
        }
    }
}

impl fmt::Display for Expect {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Worn { slot, .. } => write!(out, "the item is worn in slot {slot}"),
            Self::AtMost { item, count } => {
                write!(out, "the bag holds at most {count} of item {item}")
            }
            Self::Gain { .. } => write!(out, "the bag, the coins or the repair parts grow"),
            Self::Coins(coins) => write!(out, "the bot has {coins} coins (hundredths)"),
            Self::Quest(id) => write!(out, "objective {id} is in the journal"),
            Self::NoQuest(id) => write!(out, "objective {id} left the journal"),
            Self::Mission(id) => write!(out, "mission {id} is in the journal"),
            Self::Taken(id) => write!(out, "the board shows mission {id} as taken"),
            Self::InstanceGone(instance) => {
                write!(out, "objective instance {instance} left the journal")
            }
            Self::Faction(faction) => write!(out, "the faction is {faction}"),
            Self::Mounted(true) => write!(out, "the bot rides"),
            Self::Mounted(false) => write!(out, "the bot walks"),
            Self::TasksMoved(_) => write!(out, "a task of the journal moves on"),
            Self::Near([x, y]) => write!(out, "the bot stands near {x:.0}, {y:.0}"),
            Self::Alive => write!(out, "the bot lives"),
            Self::OffDeathsDoor => write!(out, "the bot is not at death's door any more"),
            Self::Body(state) => write!(out, "the own body is in state {state}"),
            Self::Raised(player) => write!(out, "player {player:016x} lives again"),
            Self::Point { pool, point } => write!(out, "pool {pool} holds point {point}"),
            Self::AttributesLeft(points) => write!(out, "{points} attribute points are left"),
            Self::WornFewer { slot, count } => {
                write!(out, "slot {slot} holds fewer than {count}")
            }
            Self::Bag(items) => {
                write!(out, "the bag holds the same {} kinds of items", items.len())
            }
            Self::Level(level) => write!(out, "the level is {level}"),
            Self::Journal(quests) => {
                write!(
                    out,
                    "the journal holds the same {} objectives",
                    quests.len()
                )
            }
            Self::Repaired(_) => write!(out, "the item has its full durability"),
            Self::WornRepaired => write!(out, "the worn items have their full durability"),
            Self::BagDamageBelow(damage) => {
                write!(out, "the bag items lack less than {damage} durability")
            }
            Self::PartsBelow((rank, points)) => {
                write!(out, "fewer repair parts than rank {rank} with {points}")
            }
            Self::CoinsBelow(coins) => write!(
                out,
                "fewer than {coins} coins (hundredths; a tier 1 item costs none)"
            ),
            Self::KitsBelow(kits) => write!(out, "the bag holds fewer than {kits} repair kits"),
            Self::CoinsAbove(coins) => write!(out, "more than {coins} coins (hundredths)"),
            Self::NotWorn { slot, .. } => write!(out, "the item left slot {slot}"),
            Self::Loss(_) => write!(out, "the bag holds less of some item"),
            Self::Mount(mount) => write!(out, "the mount is {mount:08x}"),
            Self::Title(title) => write!(out, "the title is {title:08x}"),
            Self::CampSkin(skin) => write!(out, "the camp skin is {skin:08x}"),
            Self::Camped => write!(out, "the camp stands"),
            Self::OrderGone(_) => write!(out, "the order is not open any more"),
            Self::PoolEmpty(pool) => write!(out, "pool {pool} holds no spent point"),
            Self::AttributesFree => write!(out, "no attribute point is spent"),
            Self::Stamped([row, column]) => write!(out, "square {row}, {column} has its stamp"),
            Self::RerollsAbove(rerolls) => write!(out, "more than {rerolls} season rerolls"),
            Self::CardsAbove(cards) => write!(out, "more than {cards} filled season cards"),
            Self::Houses(count) => write!(out, "the bot has {count} houses"),
            Self::InPlot(inside) => write!(out, "in a house plot: {inside}"),
            Self::PickedUp => write!(out, "the furniture is out of the house"),
            Self::InCompany(member) => write!(out, "in a company: {member}"),
            Self::InGroup(member) => write!(out, "in a group: {member}"),
            Self::Trading(open) => write!(out, "a trade is open: {open}"),
            Self::Offered(items) => {
                write!(out, "the own offer holds {} kinds of items", items.len())
            }
            Self::OfferedCoins(coins) => {
                write!(out, "the own offer holds {coins} coins (hundredths)")
            }
            Self::OfferLocked => write!(out, "the own offer is locked"),
            Self::Invited(open) => write!(out, "a trade or duel invite is open: {open}"),
            Self::CompanyAsked { .. } => write!(out, "the company has one more open invite"),
            Self::CompanyMember { member, .. } => {
                write!(out, "the other player is in the company: {member}")
            }
            Self::CompanyRank { rank, .. } => write!(out, "the company rank is {rank}"),
            Self::CompanyNote(_) => write!(out, "the company shows the message"),
            Self::WithdrawalLimit(limit) => write!(out, "the withdrawal limit is {limit}"),
            Self::SiegeHour(hour) => write!(out, "the sieges start at {hour}"),
            Self::GroupAsked(_) => write!(out, "one more group invite is open"),
            Self::InRaid => write!(out, "the group is one of a raid"),
            Self::Role { role, .. } => write!(out, "the group shows the role {role}"),
            Self::Right { flag, .. } => write!(out, "the group shows the flag {flag:#04x}"),
            Self::Pinged { .. } => write!(out, "the group shows the ping"),
            Self::Moved { .. } => write!(out, "the member is in the other group of the raid"),
            Self::Listed(listed) => write!(out, "the bot has a listing: {listed}"),
            Self::Answered { answer, .. } => write!(out, "the answer {answer} came"),
            Self::Said { channel, .. } => {
                write!(out, "the own line came back in the channel {channel}")
            }
            Self::Friend(_) => write!(out, "the other player is a friend"),
            Self::Blocks { blocked, .. } => {
                write!(out, "the other player is blocked: {blocked}")
            }
            Self::Mutes { muted, .. } => {
                write!(out, "the chat of the other player is muted: {muted}")
            }
            Self::Found { .. } => write!(out, "the search found the other player"),
            Self::Mode(mode) => write!(out, "the game mode is {mode:08x}"),
            Self::Came { sign, .. } => write!(out, "the server sent {sign:?}"),
            Self::Performing(performs) => write!(out, "in a performance: {performs}"),
            Self::Stage(stage) => write!(out, "the performance is at {stage:?}"),
            Self::Song(song) => write!(out, "the song is {song:08x}"),
            Self::InQueue(waits) => write!(out, "in a queue: {waits}"),
            Self::EntriesAbove(entries) => write!(out, "more than {entries} entries"),
            Self::WarSignup { territory, signed } => {
                write!(
                    out,
                    "signed up for the war of territory {territory}: {signed}"
                )
            }
            Self::Gunning(uses) => write!(out, "the bot uses a turret: {uses}"),
            Self::Reward(reward) => write!(out, "the reward is {reward:08x}"),
            Self::TrackRewardTaken(slot) => {
                write!(out, "the reward at slot {slot} of the track is taken")
            }
            Self::SheetChosen => write!(out, "a sheet of the song is chosen"),
            Self::Ready => write!(out, "the match shows the bot as ready"),
            Self::LoadoutName { loadout, name } => {
                write!(out, "the gear set {loadout} has the name {name}")
            }
            Self::LoadoutEmpty(loadout) => write!(out, "the gear set {loadout} is empty"),
            Self::SkillAbove(_) => write!(out, "a trade skill grows"),
            Self::MountName { name, .. } => write!(out, "the mount has the name {name}"),
            Self::LoadoutSlot {
                loadout,
                slot,
                held,
            } => write!(
                out,
                "the gear set {loadout} holds an item for the slot {slot}: {held}"
            ),
            Self::KeyFree(key) => write!(out, "no gear set holds the item {key}"),
            Self::Locked { locked, .. } => write!(out, "the bag item is locked: {locked}"),
            Self::GearScore { score, .. } => write!(out, "the bag item has the gear score {score}"),
            Self::MountDye { dye, .. } => write!(out, "the mount has the colors {dye:?}"),
            Self::Look(_) => write!(out, "the character has the new look"),
            Self::TokensAbove { token, count } => {
                write!(out, "the account has more than {count} of {token}")
            }
            Self::TokensBelow { token, count } => {
                write!(out, "the account has fewer than {count} of {token}")
            }
            Self::OnRoster {
                group, permission, ..
            } => write!(
                out,
                "the player is on the war roster (group {group:?}, permission {permission:?})"
            ),
            Self::OffRoster(_) => write!(out, "the player is not on the war roster"),
            Self::Backfill(on) => write!(out, "the backfill of the army is {on}"),
            Self::TreasuryBelow(before) => {
                write!(out, "the company treasury falls below {before}")
            }
            Self::Pronoun(pronoun) => write!(out, "the pronoun type is {pronoun}"),
            Self::PerkFilled { slot, at, .. } => {
                write!(out, "the worn item in the slot {slot} has a new perk {at}")
            }
        }
    }
}

/// Whether an objective of the template `id` is in the own journal.
fn has_quest(world: &World, id: u32) -> bool {
    world
        .own_objectives()
        .iter()
        .any(|record| record.objective == id)
}

/// The templates of the objectives in the own journal.
fn journal(world: &World) -> BTreeSet<u32> {
    world
        .own_objectives()
        .iter()
        .map(|record| record.objective)
        .collect()
}

/// How many repair kits the own bag holds, of every tier.
fn kits_of(world: &World) -> u32 {
    world.repair_kits().map(|(_, count)| count).sum()
}

/// What the roster call `type_index` must bring for `player`: the own roster state shows each one.
fn roster_result(type_index: u64, player: &WarPlayer, group: u32, permission: u8) -> Expect {
    let character = player.character.clone();
    match type_index {
        REQUEST_REMOVE_FROM_ROSTER_TYPE_INDEX | REQUEST_KICK_PLAYER_TYPE_INDEX => {
            Expect::OffRoster(character)
        }
        REQUEST_SET_PERMISSIONS_TYPE_INDEX => Expect::OnRoster {
            character,
            group: None,
            permission: Some(permission),
        },
        _ => Expect::OnRoster {
            character,
            group: Some(group),
            permission: None,
        },
    }
}

/// What `fill` must bring in `world`.
fn of_fill(fill: &Fill, world: &World) -> Vec<Expect> {
    let fewer = |bag_slot: u32, by: u32| {
        usize::try_from(bag_slot)
            .ok()
            .and_then(|slot| world.bag().get(slot))
            .map(|item| Expect::AtMost {
                item: item.item_index,
                count: world.count_of(item.item_index).saturating_sub(by),
            })
    };
    match fill {
        Fill::Equip {
            equip_slot,
            instance,
            ..
        } => vec![Expect::Worn {
            slot: *equip_slot,
            instance: instance.to_vec(),
        }],
        Fill::Point { pool, point } => vec![Expect::Point {
            pool: *pool,
            point: *point,
        }],
        Fill::Attributes { points, .. } => world
            .unspent_attributes()
            .map(|left| Expect::AttributesLeft(left.saturating_sub(points.iter().sum())))
            .into_iter()
            .collect(),
        Fill::UseItem { bag_slot } => fewer(*bag_slot, 1).into_iter().collect(),
        Fill::Salvage {
            bag_slot, quantity, ..
        } => fewer(*bag_slot, *quantity)
            .into_iter()
            .chain([gain(world)])
            .collect(),
        Fill::Craft { fee, .. } => {
            // `craft_one_and_batch_craft` 1781363484797 ms, 31 of 40 crafts, 1.1 s
            let mut expects = vec![gain(world), skill_growth(world)];
            if *fee > 0 {
                expects.push(Expect::Coins(world.coins().saturating_sub(u64::from(*fee))));
            }
            expects
        }
        Fill::ShopBuy { .. } => vec![gain(world)],
        // `arvaysa_equip_unequip_sickle` 1783458270636 ms: the worn items 49 ms later.
        Fill::Unequip { slot, .. } => world
            .worn(*slot)
            .map(|item| Expect::NotWorn {
                slot: *slot,
                instance: item.instance.to_vec(),
            })
            .into_iter()
            .collect(),
        // `Playthrough_Part_11` 1793288253648 ms, 41 ms: each item in the slot of the other.
        Fill::Swap { slots, instances } => {
            let [first, second] = *slots;
            let [of_first, of_second] = instances;
            vec![
                Expect::Worn {
                    slot: first,
                    instance: of_second.to_vec(),
                },
                Expect::Worn {
                    slot: second,
                    instance: of_first.to_vec(),
                },
            ]
        }
        // `Hive_mounts` 1782812300734 ms, 32 ms.
        Fill::Mount(mount) => vec![Expect::Mount(*mount)],
        // `mounts_operation` 1783362189943 ms, 135 ms.
        Fill::MountName { mount, name } => vec![Expect::MountName {
            mount: *mount,
            name: name.clone(),
        }],
        // CAP-0190 1793872379431 ms, 7 of 7, 87 ms: the set of the number in the call.
        Fill::LoadoutName { loadout, name } => vec![Expect::LoadoutName {
            loadout: *loadout,
            name: name.clone(),
        }],
        // `Playthrough_Part_04` 1792778799311 ms, 36 ms.
        Fill::Title(title) => vec![Expect::Title(*title)],
        // `Hive_camping` 1782809426561 ms, 63 ms.
        Fill::CampSkin(skin) => vec![Expect::CampSkin(*skin)],
        // `02-monarchs-bluffs` 1790520028299 ms, 250 ms.
        Fill::Structure { slot: None, .. } => vec![Expect::Camped],
        // `opr_match_4` 1782163711005, 1782163718990 and 1782164264148 ms, 82-101 ms, 3 of 3: the
        // placed item leaves its quick slot
        Fill::Structure {
            slot: Some(slot), ..
        } => world
            .worn(*slot)
            .map(|item| Expect::WornFewer {
                slot: *slot,
                count: item.quantity,
            })
            .into_iter()
            .collect(),
        // `buy_house_in_corinth_diff_character` 1781392403130 ms, 67 ms.
        Fill::StandingPoint { standing, point } => vec![Expect::Point {
            pool: *standing,
            point: *point,
        }],
        // `20261003-212544-492` 1791055566720 ms, 50 ms: the pool of the table.
        Fill::AbilityTable(table) => world
            .spent_ability_table()
            .filter(|(_, spent)| spent == table)
            .map(|(pool, _)| Expect::PoolEmpty(pool))
            .into_iter()
            .collect(),
        // `Hive_Seasons_Rewards` 1782814206336 ms, 49 ms: the bit of row 1, column 0.
        Fill::CardSquare {
            square: [_, row, column, _],
            ..
        } => vec![Expect::Stamped([*row, *column])],
        // `tradepost_post_sell_cancel_buyorder_sellorder` 1781362259099 ms, both 20 of 20 orders
        // (to buy and to sell), 84 and 126 ms.
        Fill::Order { .. } => vec![
            Expect::CoinsBelow(world.coins()),
            more_of(Sign::Message(CONTRACT_CREATED_TYPE_INDEX), world),
        ],
        // `tradepost_post_sell_cancel_buyorder_sellorder` 87.406 s: a cancel ends the order.
        Fill::Deal {
            contract, reason, ..
        } if *reason == reason::CANCELED => vec![Expect::OrderGone(*contract)],
        // CAP-0030 1793488651427 ms, 60 of 60, 1166 ms.
        Fill::Deal { .. } => vec![more_of(Sign::Message(CONTRACT_RESOLVED_TYPE_INDEX), world)],
        // `army-management` 1782934973919 ms, 15 of the 15 sign-ups that were not refused, 101 ms.
        Fill::WarSide { territory, .. } => vec![Expect::WarSignup {
            territory: *territory,
            signed: true,
        }],
        // `08_07_2026_03_52_44` 1783471535648 ms, 10 of 10, 66 ms.
        Fill::SongReward(reward) => vec![Expect::Reward(*reward)],
        // `pvp_track_unlocked` 1781926409151 ms: 7 of 7, 47 to 176 ms.
        Fill::TrackReward { slot, .. } => vec![Expect::TrackRewardTaken(*slot)],
        // `20261008-145727-200` 1791465016210 ms, 34 ms; `20261002-184508-050` 1790964298641
        // ms, 50 ms.
        Fill::SalvageSlots(_) | Fill::SalvageClass { .. } => vec![Expect::Loss(world.held_items())],
        // `20261004-195344-677` 1791139855613 ms: 6 of 6, 34 to 203 ms.
        Fill::Song(song) => vec![Expect::Song(*song)],
        // `20261010-113829-464` 1791625277453 ms: 14 of 14, 34 to 185 ms, from 0 to a column.
        Fill::Sheet(_) => vec![Expect::SheetChosen],
        Fill::RepairItem(item) => vec![Expect::Repaired(item.instance.to_vec())],
        Fill::MissionInstance(instance) => vec![Expect::InstanceGone(*instance)],
        Fill::DropStacks(stacks) => stacks
            .iter()
            .filter_map(|stack| fewer(stack.bag_slot, stack.quantity))
            .collect(),
        Fill::DropWorn { slot, quantity } => world
            .worn(*slot)
            .map(|item| Expect::WornFewer {
                slot: *slot,
                count: (item.quantity + 1).saturating_sub(*quantity),
            })
            .into_iter()
            .collect(),
        // Into the container while the bot wears it, out of it when not
        Fill::WornMove { slot, instance, .. } => {
            let instance = instance.to_vec();
            let worn = world
                .worn(*slot)
                .is_some_and(|item| item.instance.as_slice() == instance.as_slice());
            vec![if worn {
                Expect::NotWorn {
                    slot: *slot,
                    instance,
                }
            } else {
                Expect::Worn {
                    slot: *slot,
                    instance,
                }
            }]
        }
        Fill::Lock { item, locked } => vec![Expect::Locked {
            instance: item.instance.to_vec(),
            locked: *locked,
        }],
        // `Playthrough_Part_15`, 9 of 9: the named slot of the item's perks held the empty perk
        // and took the perk of the gem, and one gem left the bag
        Fill::Charm {
            target,
            charm,
            perk_index,
        } => {
            let at = usize::try_from(*perk_index).unwrap_or(usize::MAX);
            let filled = world
                .worn(target.slot)
                .and_then(|item| item.perks.get(at))
                .map(|was| Expect::PerkFilled {
                    slot: target.slot,
                    at,
                    was: *was,
                });
            fewer(charm.slot, 1).into_iter().chain(filled).collect()
        }
        Fill::GearScore { item, to, .. } => vec![Expect::GearScore {
            instance: item.instance.to_vec(),
            score: u32::from(*to),
        }],
        // `Hive_Transmog`: 5985 after each skin that goes on or comes off
        Fill::Skin { .. } | Fill::SkinOff(_) => {
            vec![more_of(
                Sign::Message(ENABLE_SKIN_SUCCESS_TYPE_INDEX),
                world,
            )]
        }
        // `Hive_Transmog`: the hidden skins of the own paperdoll after each call
        Fill::SkinHidden { .. } => vec![more_of(Sign::HiddenSkins, world)],
        // `Hive_Dye`: 6147 for each dyed skin, 1.2 to 3.6 s
        Fill::Dye { bag_slots, .. } => bag_slots
            .iter()
            .filter_map(|bag_slot| fewer(*bag_slot, 1))
            .chain([more_of(Sign::Message(SKIN_DYE_TYPE_INDEX), world)])
            .collect(),
        Fill::MountDye { mount, dye } => vec![Expect::MountDye {
            mount: *mount,
            dye: *dye,
        }],
        // `buy_barbertoken_and_change_style`, ten calls: the own look changes
        Fill::Look(look) => vec![Expect::Look(*look)],
        // Playthrough_Part_02 1792686628775 ms: the 1285 has the token's new count
        Fill::Token(token) => vec![Expect::TokensBelow {
            token,
            count: world.holdings().entitlement(token),
        }],
        // `HiveChangeSkins` 1781418768300 ms, 14 of 14, 422 ms: the own entitlements change
        Fill::Purchase { token, .. } => vec![Expect::TokensAbove {
            token: token.clone(),
            count: world.holdings().entitlement(token),
        }],
        // craft_one_and_batch_craft 1781363530093 ms: the journal gets the quest of the recipe
        Fill::RecipeQuest { recipe, .. } => {
            vec![Expect::Quest(lowercase_crc32(&String::from_utf8_lossy(
                recipe,
            )))]
        }
        Fill::RosterSwap { first, second } => [(first, second.1), (second, first.1)]
            .map(|((player, _), place)| Expect::OnRoster {
                character: player.character.clone(),
                group: Some(place.group),
                permission: None,
            })
            .to_vec(),
        Fill::Backfill(on) => vec![Expect::Backfill(*on)],
        // `pay-territory-tax` 1783335287110 ms, 136 ms.
        Fill::Upkeep { .. } => vec![Expect::TreasuryBelow(world.holdings().treasury())],
        // the social state carries the pronoun (slot 0 child 1)
        Fill::Pronoun(pronoun) => vec![Expect::Pronoun(*pronoun)],
        // `Hiveloadouts`: the status 11 (`EquipUpdate_Success`) after each call
        Fill::LoadoutItem { slot, loadouts, .. } => loadouts
            .iter()
            .map(|loadout| Expect::LoadoutSlot {
                loadout: *loadout,
                slot: *slot,
                held: true,
            })
            .collect(),
        Fill::LoadoutLeave { loadout, slot, .. } => vec![Expect::LoadoutSlot {
            loadout: *loadout,
            slot: *slot,
            held: false,
        }],
        Fill::OwnedKey(key) => vec![Expect::KeyFree(*key)],
        Fill::Mission(place) => world
            .board_offers()
            .get(usize::from(*place))
            .map(|offer| Expect::Mission(offer.mission))
            .into_iter()
            .collect(),
        // CAP-0038 1793772076610 ms, 27 of 27 retail calls, 34 to 78 ms.
        Fill::PvpMission(mission) => vec![Expect::Taken(*mission)],
        Fill::TownProject { mission, .. } => vec![Expect::Mission(*mission)],
        Fill::Faction(faction) => vec![Expect::Faction(*faction)],
        Fill::Landmark(landmark) => {
            let [x, y, _] = landmark.position;
            vec![Expect::Near([x, y])]
        }
        // `trading_between_players`: the own offer in the trade state. An empty offer (the open
        // window) changes nothing: Unknown.
        Fill::TradeItems(stacks) if !stacks.is_empty() => {
            vec![Expect::Offered(offer_of(stacks, world))]
        }
        Fill::Coins(coins) => vec![Expect::OfferedCoins(*coins)],
        Fill::Social(call) => of_social(call, world),
        _ => Vec::new(),
    }
}

/// How many of each item the stacks `stacks` of the bag of `world` hold.
fn offer_of(stacks: &[OfferedStack], world: &World) -> BTreeMap<u32, u32> {
    let mut items = BTreeMap::new();
    for stack in stacks {
        let item = world
            .bag()
            .iter()
            .find(|item| item.instance.as_slice() == stack.instance.as_slice());
        if let Some(item) = item {
            *items.entry(item.item_index).or_default() +=
                u32::try_from(stack.quantity).unwrap_or(u32::MAX);
        }
    }
    items
}

/// What the call `call` to the social systems must bring in `world`.
fn of_social(call: &SocialCall, world: &World) -> Vec<Expect> {
    let social = world.social();
    let answered = |answer: u64| Expect::Answered {
        answer,
        above: social.finder().answers(answer),
    };
    let expect = match call {
        // The own line comes back in every channel seen, 96 to 293 ms: area (`3v3`), whisper
        // (CAP-0049), company (CAP-0088), group, raid (`Reekwater_Invasion`), global (CAP-0196).
        SocialCall::Chat(ChatCall::Send { channel, body, .. }) => {
            let Some(own) = social.own() else {
                return Vec::new();
            };
            Expect::Said {
                character: own.to_owned(),
                channel: *channel,
                body: body.clone(),
                after: social.line_count(),
            }
        }
        // `Hive_Social`, 40 ms and 36 ms.
        SocialCall::Player(PlayerCall::Block { character }) => Expect::Blocks {
            character: character.clone(),
            blocked: true,
        },
        SocialCall::Player(PlayerCall::Unblock { character }) => Expect::Blocks {
            character: character.clone(),
            blocked: false,
        },
        // `Hive_Social` 1782818028541 ms, 37 ms and 38 ms.
        SocialCall::Chat(ChatCall::SetMute { character, .. }) => Expect::Mutes {
            character: character.clone(),
            muted: true,
        },
        SocialCall::Chat(ChatCall::ClearMute { character, .. }) => Expect::Mutes {
            character: character.clone(),
            muted: false,
        },
        // CAP-0028 1794129582563 ms, 441 ms.
        SocialCall::Player(PlayerCall::Search { request, name, .. }) => {
            let Some(character) = social.character_of(name) else {
                return Vec::new();
            };
            Expect::Found {
                request: *request,
                character: character.to_owned(),
            }
        }
        SocialCall::Guild(call) => match call {
            // 135 ms: `outstanding_invites` of the own state.
            GuildCall::Invite { character } => Expect::CompanyAsked {
                character: character.clone(),
                above: social.company().open_invites(),
            },
            // 84 ms.
            GuildCall::RespondToInvite { accept: true, .. } => Expect::InCompany(true),
            // 147 ms.
            GuildCall::SetRank { character, rank } => Expect::CompanyRank {
                character: character.clone(),
                rank: u16::from(*rank),
            },
            // 335 ms and 1331 ms.
            GuildCall::RemoveMember { character } => Expect::CompanyMember {
                character: character.clone(),
                member: false,
            },
            // 251 ms.
            GuildCall::EditMotd { text } => Expect::CompanyNote(text.clone()),
            // `company_actions` 1782860750499 ms, 3 of 3, 150 to 158 ms.
            GuildCall::SetWithdrawalLimit { limit } => Expect::WithdrawalLimit(*limit),
            // `company_actions` 1782860742603 ms, 100 ms.
            GuildCall::SetSiegeWindow { hour } => Expect::SiegeHour(*hour),
            // The company data came anew: names 753 and 916 ms (`company_actions` 1782860727454
            // ms), crests 150 and 166 ms (CAP-0016 1793777158149 ms).
            GuildCall::EditName { .. } | GuildCall::EditCrest { .. } => {
                more_of(Sign::Message(GUILD_DATA_UPDATED_TYPE_INDEX), world)
            }
            _ => return Vec::new(),
        },
        SocialCall::Group(call) => match call {
            // CAP-0044: the group of two ends.
            GroupCall::KickVote { .. } => Expect::InGroup(false),
            // 48 to 851 ms.
            GroupCall::ChooseRole { role } => {
                let Some(own) = social.own() else {
                    return Vec::new();
                };
                Expect::Role {
                    character: own.to_owned(),
                    role: *role,
                }
            }
            GroupCall::Ping { .. } => {
                let Some((own, (_, fellow))) = social
                    .own()
                    .and_then(|own| Some((own, social.fellow(own)?)))
                else {
                    return Vec::new();
                };
                Expect::Pinged {
                    character: own.to_owned(),
                    was: fellow.pings,
                }
            }
            GroupCall::MoveRaidMember { character, .. } => Expect::Moved {
                character: character.clone(),
                was: social.fellow(character).map(|(entity, _)| entity),
            },
            // 39 ms.
            GroupCall::SwapRaidMembers { first, .. } => Expect::Moved {
                character: first.clone(),
                was: social.fellow(first).map(|(entity, _)| entity),
            },
            GroupCall::SetRaidPermission {
                character,
                permission,
            } => Expect::Right {
                character: character.clone(),
                flag: match *permission {
                    RAID_PERMISSION_ASSISTANT => FLAG_RAID_ASSISTANT,
                    RAID_PERMISSION_LEADER => FLAG_RAID_LEADER,
                    _ => return Vec::new(),
                },
            },
            _ => return Vec::new(),
        },
        // The answers of CAP-0043 to CAP-0046 (a listing: 55 to 131 ms).
        SocialCall::GroupFinder(call) => match call {
            GroupFinderCall::CreateGroup { .. } => Expect::Listed(true),
            GroupFinderCall::RemoveMember { character_id }
                if Some(character_id.as_str()) == social.own() =>
            {
                Expect::Listed(false)
            }
            GroupFinderCall::RemoveMember { .. } => answered(REMOVE_MEMBER_SUCCESS_TYPE_INDEX),
            GroupFinderCall::UpdateGroup { .. } => answered(UPDATE_GROUP_SUCCESS_TYPE_INDEX),
            GroupFinderCall::UpdateMember { .. } => answered(UPDATE_MEMBER_SUCCESS_TYPE_INDEX),
            GroupFinderCall::GetGroupList { .. } => answered(GET_GROUP_LIST_SUCCESS_TYPE_INDEX),
            GroupFinderCall::GetGroup { .. } => answered(GET_GROUP_SUCCESS_TYPE_INDEX),
            GroupFinderCall::SubmitApplication { .. } => {
                answered(SUBMIT_APPLICATION_SUCCESS_TYPE_INDEX)
            }
            GroupFinderCall::AcceptApplication { .. } => {
                answered(ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX)
            }
            GroupFinderCall::RejectApplication { .. } => {
                answered(REJECT_APPLICATION_SUCCESS_TYPE_INDEX)
            }
            GroupFinderCall::RemoveApplication { .. } => {
                answered(REMOVE_APPLICATION_SUCCESS_TYPE_INDEX)
            }
            GroupFinderCall::ConfirmApplicationInvite { .. } => {
                answered(CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX)
            }
            GroupFinderCall::DeclineApplicationInvite { .. } => {
                answered(DECLINE_APPLICATION_INVITE_SUCCESS_TYPE_INDEX)
            }
            _ => return Vec::new(),
        },
        // The asker sees no change until the other player answers.
        SocialCall::Player(PlayerCall::Friend { request, character })
            if *request == FRIEND_ACCEPT =>
        {
            Expect::Friend(character.clone())
        }
        _ => return Vec::new(),
    };
    vec![expect]
}

/// `sign` comes once more than it did in `world`.
fn more_of(sign: Sign, world: &World) -> Expect {
    Expect::Came {
        sign,
        above: world.holdings().signs(sign),
    }
}

/// The bag, the coins or the repair parts of `world` grow.
fn gain(world: &World) -> Expect {
    Expect::Gain {
        items: world.held_items(),
        coins: world.coins(),
        parts: world.repair_parts(),
    }
}

/// A trade skill of `world` grows.
fn skill_growth(world: &World) -> Expect {
    Expect::SkillAbove(world.growth().skills())
}

/// What the repair `call` must take in `world`: a kit, or parts and coins (the client's check
/// `FUN_142eb1190`; `nw_messages::item_repair`).
fn cost_of(call: MadeCall, world: &World) -> Vec<Expect> {
    match call {
        MadeCall::RepairWithKit => vec![Expect::KitsBelow(kits_of(world))],
        MadeCall::RepairItem | MadeCall::RepairAll | MadeCall::RepairClass => vec![
            Expect::PartsBelow(world.repair_parts()),
            Expect::CoinsBelow(world.coins()),
        ],
    }
}

/// What `recipe` must bring in `world`, whatever value of its own the bot sends.
fn of_recipe(recipe: &Recipe, world: &World) -> Vec<Expect> {
    if recipe.name == LOOT_RECIPE {
        return vec![gain(world)];
    }
    // `gather_node_20260912_233136` 1789248439904 ms, 28 of 30 nodes, 33 ms
    if recipe.name == GATHER_TOOL_RECIPE {
        return vec![gain(world), skill_growth(world)];
    }
    if let Some((_, call)) = recipe.made().next() {
        let mut expects = cost_of(call, world);
        match call {
            MadeCall::RepairAll => expects.push(Expect::WornRepaired),
            MadeCall::RepairClass => expects.push(Expect::BagDamageBelow(world.bag_damage())),
            // The item is in the call ([`Fill::RepairItem`]).
            MadeCall::RepairItem | MadeCall::RepairWithKit => {}
        }
        return expects;
    }
    let held_things = world.holdings();
    let came = |sign| vec![more_of(sign, world)];
    match recipe.name.as_str() {
        // Each count below: how many of the retail calls read show it.
        // `Playthrough_Part_13` 1793307893237 ms, 14 of 14, 36 ms.
        "loadout_save" => return came(Sign::Loadouts),
        // `gearsets2` 1781575031716 ms, 14 of 14, 67 ms.
        "loadout_use" => return came(Sign::WornItems),
        // `Open World` 1784559712918 ms, 13 of 14, 48 ms.
        "waypoint" => return came(Sign::State(WAYPOINTS_TYPE_INDEX)),
        // `HiveChangeSkins` 1781418733250 ms, 14 of 14, 48 ms.
        "pvp_flag" => return came(Sign::State(FACTION_TYPE_INDEX)),
        // `learning_a_recipe` 1781378373120 ms, 14 of 14, 83 ms.
        "season_reward" => return came(Sign::State(SEASONS_REWARDS_TYPE_INDEX)),
        // `sitting_and_lying_down` 1781748169948 ms, 14 of 14, 75 ms.
        "house_travel" => return came(Sign::HomeTravel),
        // `Hive_house_plot` 1782814989389 ms, 13 of 13, 39 ms.
        "house_travel_reset" => return came(Sign::HomePoints),
        // `Hive_house_plot` 1782815127544 ms, 3 of 3, 163 ms: the furniture is in the storage.
        "house_strip" => return came(Sign::State(GLOBAL_STORAGE_TYPE_INDEX)),
        // CAP-0121 1793844270537 ms, 10 of 10, 39 ms.
        "house_item_place" => return came(Sign::Message(PLACE_ITEM_RESULT_TYPE_INDEX)),
        // `20261010-125035-658` 1791629647458 ms, 2 of 2, 25 ms.
        "house_item_move" => return came(Sign::Message(MOVE_ITEM_RESULT_TYPE_INDEX)),
        // `Hive_house_plot` 1782814942888 ms, 12 of 12, 44 ms.
        "house_taxes_due" => return came(Sign::Message(TAXES_DUE_TYPE_INDEX)),
        // `20261005-172122-036` 1791215335756 ms, 13 of 14, 51 ms.
        "storage_open_other" => return came(Sign::State(GLOBAL_STORAGE_TYPE_INDEX)),
        // `unstuck` 1781926757971 ms, 6 of 6, 38 ms.
        "unstuck" => return came(Sign::Message(UNSTUCK_ACCEPTED_TYPE_INDEX)),
        // CAP-0030 1793488649660 ms, 14 of 14, 70 ms.
        "market_lookup" => return came(Sign::Message(CONTRACTS_FOUND_TYPE_INDEX)),
        // Each call of the achievements window has its answer (menus-linux, Hive_achievements)
        // `Hive_join_yellow_faction_quest` 1782053712409 ms, 2 of 2, 31 ms: the tasks start again.
        "quest_reset" => return came(Sign::State(OBJECTIVES_TYPE_INDEX)),
        // `opr_match_2` 1782151309784 ms, 2 of 2, 56 ms.
        "track_reset" => return came(Sign::State(REWARD_TRACK_TYPE_INDEX)),
        "deeds_summary" => return came(Sign::Message(SUMMARY_TYPE_INDEX)),
        "deeds_category" => return came(Sign::Message(CATEGORY_PROGRESS_TYPE_INDEX)),
        // `3v3` 409.704 to 615.814 s, 32 of 32: the own social state 0.13 s later
        "chatting" => return came(Sign::State(SOCIAL_TYPE_INDEX)),
        // `join_covenant` 1781379985989 ms, both 14 of 14, 68 and 42 ms.
        "market_own" => return came(Sign::Message(CONTRACTS_LOOKED_UP_TYPE_INDEX)),
        "titles_ask" => return came(Sign::Message(RECEIVE_AVAILABLE_TITLES_TYPE_INDEX)),
        // The key takes the pole out (`Fishing` 1782652224871 ms) and puts it away
        // ([`crate::tour`]): the fishing state changes. A bait: `c91_fq_05_gildedtombs`
        // 1792766112618 ms, 14 of 14, 71 ms.
        POLE_RECIPE | "fish_bait" => return came(Sign::State(FISHING_TYPE_INDEX)),
        // `20261004-195344-677` 1791139846548 ms, 13 of 14, 50 ms.
        "song_create" => return vec![Expect::Performing(true)],
        // 1791139860247 ms, 6 of 6, 147 to 454 ms.
        "song_start" => return vec![Expect::Stage(PerformanceStage::Playing)],
        // 1791139928259 ms, 5 of 5, 84 to 203 ms; `20261010-113829-464` 1791625365183 ms, 3 of
        // 3, 51 to 66 ms.
        "song_end" | "song_abort" => return vec![Expect::Stage(PerformanceStage::PreShow)],
        // 1791139932994 ms, 10 of 10 with an open performance, 19 to 202 ms.
        "song_leave" => return vec![Expect::Performing(false)],
        // CAP-0190 1793872439182 ms, 11 of 11 with no group, 0.3 to 3.6 s. In a group the queue
        // waits for the others.
        "queue_role" if world.own_group().is_none() => return vec![Expect::InQueue(true)],
        // CAP-0190 1793872439182 ms, 14 of 14, 53 ms: the role screen of the queue opens.
        "arena_queue" | "opr_queue" | "ctf_queue" | CATACOMB_QUEUE => {
            return came(Sign::Message(START_MATCHMAKING_ROLE_SELECTION_TYPE_INDEX));
        }
        // CAP-0009 1793933374501 ms, 13 of 14, 184 ms.
        // `ledger-626852fecd022451` 1788982859791 ms, 1 of 1, 28 ms.
        EXPEDITION_QUEUE => {
            return came(Sign::Message(START_MATCHMAKING_ROLE_SELECTION_TYPE_INDEX));
        }
        "war_roster_fill" => return came(Sign::Message(SET_ROSTER_RESPONSE_RECEIVED_TYPE_INDEX)),
        // `Hive 3v3 group` 1781893482808 ms, 4 of 5, 97 ms: the role screen closes.
        "queue_role_cancel" => {
            return came(Sign::Message(ROLE_SELECTION_CANCELED_TYPE_INDEX));
        }
        // CAP-0050 1793933036983 ms, 3 of 3, 44 to 46 ms.
        "finder_add" => return came(Sign::Message(ADD_FINDER_MEMBER_SUCCESS_TYPE_INDEX)),
        "queue_leave" | "queue_leave_all" => return vec![Expect::InQueue(false)],
        // `99a_msq_15` 1790416574000 ms, 14 of 14, 434 ms; CAP-0196 1793962031892 ms, 13 of 13,
        // 451 ms; the end of the tutorial, 13 of 13 after its film of 3 to 51 s; its skip asks for the
        // same.
        "dungeon_leave" | EXPEDITION_LEAVE | "match_exit" | "leave_tutorial"
        | SKIP_TUTORIAL_RECIPE => {
            return vec![Expect::EntriesAbove(world.entries())];
        }
        // CAP-0093 1794667584409 ms, 14 of 14, 201 ms.
        "dungeon_ask" => return came(Sign::State(PLAYER_ARENA_TYPE_INDEX)),
        // `99a_msq_15` 1790416408041 ms, 14 of 14, 488 ms.
        "dungeon_activate" | "dungeon_teleport" => return came(Sign::GroupActivity),
        // CAP-0033 1793676372519 ms, 50 ms; `storagecapture` 1786898190267 ms, 52 ms.
        "storage_put" | "storage_put_class" => return vec![Expect::Loss(world.held_items())],
        "drop_class" => return vec![Expect::Loss(world.held_items())],
        // `drop_equipped_item` 1783362638251 ms, 138 ms; `20261008-121226-868` 1791455586805
        // ms, 84 ms.
        "storage_take" | "storage_take_class" => return vec![gain(world)],
        // `20261010-120640-945` 16.57 s, 37 ms.
        "respec_attributes" => return vec![Expect::AttributesFree],
        // `Hive_Seasons_Rewards` 1782814222884 ms, 50 ms.
        "season_reroll" => return vec![Expect::RerollsAbove(held_things.season().rerolls())],
        // `20261010-110909-222` 1791623745481 ms, 47 ms.
        "season_new_card" => return vec![Expect::CardsAbove(held_things.season().cards_done())],
        // `multiple_captures` 1781382040893 ms, 102 ms.
        "house_buy" => {
            return vec![
                Expect::Houses(held_things.houses().len() + 1),
                Expect::CoinsBelow(world.coins()),
            ];
        }
        // `Hive_house_plot` 1782815139291 ms, 68 ms.
        "house_abandon" => {
            return vec![Expect::Houses(held_things.houses().len().saturating_sub(1))];
        }
        // `entering_disabled_house` 1783297310243 ms, 102 ms.
        "house_pay_taxes" => return vec![Expect::CoinsBelow(world.coins())],
        // `Hive_house_plot` 1782815047040 ms; CAP-0142 1793851512201 ms, 300 ms.
        "house_enter" => return vec![Expect::InPlot(true)],
        "house_leave" => return vec![Expect::InPlot(false)],
        // 4 of 4 retail companies made, 1986 to 2468 ms (CAP-0049 1793929729158 ms).
        "company_create" => return vec![Expect::InCompany(true)],
        // 4 of 4 retail leaves, 318 to 902 ms (`creating_a_company` 1781656421573 ms).
        "company_leave" => return vec![Expect::InCompany(false)],
        // `company_actions` 1782860763754 ms, 50 ms.
        "company_deposit" => return vec![Expect::CoinsBelow(world.coins())],
        // `leaving_a_company` 1781655276481 ms, 152 ms.
        "company_withdraw" => return vec![Expect::CoinsAbove(world.coins())],
        // `3v3_arena_group_2` 1781893204743 ms, 101 ms, and 1781893531005 ms, 100 ms.
        "group_accept" => return vec![Expect::InGroup(true)],
        "group_leave" => return vec![Expect::InGroup(false)],
        // 68 ms: `outbound_invites` of the own state.
        "group_invite_and_accept" => {
            return vec![Expect::GroupAsked(world.social().invites_out())];
        }
        // CAP-0058, 185 ms, a group of two.
        "raid_convert" => return vec![Expect::InRaid],
        // CAP-0046: the leader asks, the member answers, then both are in a group.
        "finder_convert" | "finder_convert_confirm" => return vec![Expect::InGroup(true)],
        // The own invite state names the invite of the player who asks too: 13 of 13 retail
        // trades, 64 to 102 ms, and the duel of `duel_capture`, 84 ms.
        "trade_invite" | "duel" => return vec![Expect::Invited(true)],
        // `trading_between_players`: 2652 to both sides after the answer, 2179 with 17 to both
        // sides after a cancel; the refused invite is gone after 50 ms.
        "trade_ask_blocked" => return came(Sign::Message(INVITE_FAILED_TYPE_INDEX)),
        "trade_accept" => return vec![Expect::Trading(true)],
        "trade_refuse" => return vec![Expect::Invited(false)],
        "trade_lock" => return vec![Expect::OfferLocked],
        "trade_confirm" => {
            let (items, coins) = world.after_trade();
            return vec![Expect::Bag(items), Expect::Coins(coins)];
        }
        "trade_cancel" => {
            return vec![
                Expect::Trading(false),
                Expect::Bag(world.held_items()),
                Expect::Coins(world.coins()),
            ];
        }
        // 69 ms: the own participant state.
        "duel_accept" => return vec![Expect::Mode(*DUEL_MODE)],
        // The server takes the interaction (3743 with the status 1), by its kind:
        // 63 `EXP-The-Original-Guardian` 1792006108551 ms, 40 of 40, 26 ms;
        // 70 `fast_travel_discover_shrine` 1781366244458 ms, 23 of 23, 33 ms;
        // 14 `Arcana-Card-18` 1793365916492 ms, 20 of 20, 24 ms;
        // 16 `12a_msq_12_camptutorial` 1790520029897 ms, 37 of 39, 563 ms;
        // 26 `drop_equipped_item` 1783362622973 ms, 40 of 40, 41 ms;
        // 51 `join_covenant` 1781380002788 ms, 37 of 40, 35 ms;
        // 21 CAP-0030 1793488632408 ms, 40 of 40, 38 ms;
        // 55 CAP-0139 1793850408220 ms, 5 of 5, 65 ms;
        // 79 `Hive_camping` 1782809420244 ms, 4 of 4, 35 ms;
        // 50 `fast_travel_discover_shrine` 1781366325877 ms, 40 of 40, 25 ms;
        // 47 `Arcana-Card-18` 1793365921857 ms, 40 of 40, 40 ms;
        // 54 CAP-0089 1793943093445 ms, 3 of 3, 167 ms ([`desk_access`]);
        // 76 `opr_match_4` 1782163742406 ms, 1 of 1, 46 ms;
        // 53 with a stone, the same circle, 1782163744274 ms, 1 of 1;
        // 62 `fort-equipements-territory` 1782906268416 ms, 17 of 17, 34 ms.
        "interact" | "talk" | "talk_topic" | "use_inn" | "use_object" | "give_resources"
        | "storage_open" | "use_storage" | "town_board_open" | "use_town_board"
        | "faction_board_open" | "trading_post_open" | "use_trading_post" | "territory_board"
        | "camp_edit" | "add_to_journal" | "read_lore" | "summoning_circle" | "summoning_call"
        | "siege_build" | DESK_RECIPE => {
            return came(Sign::Interaction);
        }
        // `99a_msq_15` 1790416404307 ms, 34 of 34, 36 ms; the lobby counts: `join_covenant`
        // 1781379987656 ms, 40 of 40, 48 ms.
        "use_door" => {
            return vec![
                more_of(Sign::Interaction, world),
                more_of(Sign::Message(LOBBY_COUNTS_TYPE_INDEX), world),
            ];
        }
        // CAP-0089 1793942736061 ms, 11 of 11, 51 ms; the sign-up counts: `army-management`
        // 1782934970650 ms, 38 of 40, 107 ms.
        "war_board" => {
            return vec![
                more_of(Sign::Interaction, world),
                more_of(Sign::Message(SIGNUP_COUNT_RECEIVED_TYPE_INDEX), world),
            ];
        }
        // CAP-0067 1793893990762 ms, 39 of 40, 66 ms.
        "take_all" => return vec![gain(world)],
        // CAP-0067 1793893933065 ms, 37 of 40, 91 ms.
        "storage_close" => {
            return came(Sign::Message(RECEIVE_STORAGE_SEARCH_ITEMS_TYPE_INDEX));
        }
        // The answer to the 6705 of the close: `EXP-The-Original-Guardian` 1792006113939 ms, 40 of
        // 40, 26 ms.
        "board_close" => return came(Sign::Message(CUTSCENE_END_FINALIZED_TYPE_INDEX)),
        // CAP-0067 1793894022511 ms, 38 of 38, 44 ms.
        "trade_open" => return came(Sign::Message(ITEMS_RESPONSE_TYPE_INDEX)),
        // `company_actions` 1782860710657 ms, 19 of 19, 364 ms.
        "company_name_check" => return came(Sign::Message(NAME_AVAILABLE_TYPE_INDEX)),
        // `company_actions`, by name 1782860883414 ms, 4 of 4, 330 ms; by members 1782860876013
        // ms, 4 of 4, 613 ms; by claims 1782860787604 ms, 9 of 9, 754 ms.
        "company_list_name" | "company_list_members" | "company_list_claims" => {
            return came(Sign::Message(ORDERED_GUILDS_TYPE_INDEX));
        }
        // `M2-TEMPEST-HEART` 1790962964807 ms, 23 of 25, 53 ms.
        "turret_use" | "repeater_use" => return vec![Expect::Gunning(true)],
        // `Hive Sheeds Revenge` 1781616002700 ms, 11 of 11, 102 ms; `M2-TEMPEST-HEART`
        // 1790962972045 ms, 11 of 11, 120 ms.
        "turret_leave" | "repeater_leave" => return vec![Expect::Gunning(false)],
        // `Hive Sheeds Revenge` 1781615927255 ms, 21 of 21, 46 ms.
        "turret_fire" => return came(Sign::Message(AUTHORITATIVE_PROJECTILE_TYPE_INDEX)),
        // `joining_defending_war_2` 1781982110847 ms, 10 of 11, 640 ms.
        "repeater_fire" => return came(Sign::Message(TURRET_HITSCAN_RESULT_TYPE_INDEX)),
        // `WEAPON-CODEX` 1789546459230 ms, 40 ms: 3,941 of 3,966 shots.
        SPREAD_SHOT_RECIPE => return came(Sign::Message(SPREADSHOT_PROCESSED_TYPE_INDEX)),
        // CAP-0009 1793933633793 ms, 19 of 19, 68 ms.
        "match_ready" => return vec![Expect::Ready],
        // `newchar-retail-2026-09-18` 1792695766317 ms, 45 ms; `newchar-linux-2026-09-12`, 42 ms.
        "tutorial_lesson" => return came(Sign::Encounter),
        // `gorgon_arva_2` 1782932618726 ms, 26 of 26, 29 to 152 ms.
        "spectate_stop" => return came(Sign::State(SPECTATOR_CAM_TYPE_INDEX)),
        // `MSQ22-lv67` 1789827970381 ms, 4 of 4, 134 ms: the own interactions work again.
        "camp_cancel" => return came(Sign::State(INTERACTOR_TYPE_INDEX)),
        // `furniture` 1782304232379 ms, 21 ms: the result 3046.
        "house_item_remove" => return vec![Expect::PickedUp],
        // `Mount-quest` 1789833485568 ms, 44 ms: a mount is no bag item.
        HORSE_SHOP_RECIPE => return vec![Expect::CoinsBelow(world.coins())],
        _ => {}
    }
    match recipe.action.as_str() {
        SUMMON => vec![Expect::Mounted(true)],
        DISMOUNT | "mount_dismiss" => vec![Expect::Mounted(false)],
        RESPAWN => vec![Expect::Alive],
        // CAP-0136, 0.09 s: the dead block comes.
        GIVE_UP_RECIPE => vec![Expect::OffDeathsDoor],
        EMOTE_RECIPE => vec![Expect::Body(body_state::EMOTE)],
        USE_CONSUMABLE => world
            .worn(POTION_SLOT)
            .map(|potion| Expect::WornFewer {
                slot: POTION_SLOT,
                count: potion.quantity,
            })
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// Why a missing result of `recipe` in `world` is no fault of the server; `None` when it is one.
fn doubt_of(recipe: &Recipe, expects: &[Expect], world: &World) -> Option<String> {
    if recipe.status == RecipeStatus::Catalog {
        return Some(NOT_FROM_RETAIL.to_owned());
    }
    if recipe.name == SKIP_TUTORIAL_RECIPE {
        return Some("no retail capture holds a skip of the tutorial".to_owned());
    }
    let gains = || {
        expects
            .iter()
            .any(|expect| matches!(expect, Expect::Gain { .. }))
    };
    let due = |of: fn(&OwnedHouse) -> u64| {
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        world
            .holdings()
            .houses()
            .iter()
            .any(|house| u128::from(of(house)) > now_ns)
    };
    let doubt = match recipe.name.as_str() {
        DESK_RECIPE => return desk_access(world).err(),
        "take_all" => "an empty container gives nothing",
        "trade_ask_blocked" => "no capture shows the answer to a blocked invite",
        "storage_put_class" | "storage_take_class" => "nothing of the class may be there",
        // `taxes_due_ns` is 7 days after the purchase or the last payment
        "house_pay_taxes" if due(|house| house.taxes_due_ns) => "no tax may be due yet",
        "house_travel_reset" if !due(|house| house.fast_travel_ready_ns) => {
            "the travel home is ready already"
        }
        _ if gains() && world.bag_full() => "the bag is full",
        _ => return None,
    };
    Some(doubt.to_owned())
}

/// An action the bot played, with what it must bring.
#[derive(Debug, Clone, PartialEq)]
pub struct Played {
    recipe: String,
    expects: Vec<Expect>,
    /// Why a missing result is Unknown and not a failure, when it is.
    doubt: Option<String>,
    /// How long the action takes to its last message, ms: the wait for a result starts there.
    last_message_ms: u64,
}

impl Played {
    /// A new login of the character of `world`: it must have what it had.
    pub fn login_again(world: &World) -> Self {
        Self {
            recipe: LOGIN_AGAIN.to_owned(),
            expects: vec![
                Expect::Bag(world.held_items()),
                Expect::Coins(world.coins()),
                Expect::Level(world.level()),
                Expect::Faction(world.faction()),
                Expect::Journal(journal(world)),
            ],
            doubt: None,
            last_message_ms: 0,
        }
    }

    /// This action, whose last message goes out `last_message_ms` after its start.
    pub const fn lasting(mut self, last_message_ms: u64) -> Self {
        self.last_message_ms = last_message_ms;
        self
    }

    /// Whether the result of `recipe` counts from its last message on ([`Self::scene_over`]): the
    /// first message of a scene can move a task too.
    pub fn is_scene(recipe: &Recipe) -> bool {
        SCENE_RECIPES.contains(&recipe.name.as_str())
    }

    /// The end of the quest scene that `recipe` watched, in `world` as it was before the end went
    /// out. Observed: the own objectives changed after 37 of 37 films (6542) and 119 of 119
    /// cutscenes (6705) that the quest data names, 9 to 116 ms in the ones read
    /// (`newchar-retail-2026-09-18` 1792695741640 ms, 72 ms; 1792695838226 ms, 116 ms).
    pub fn scene_over(recipe: String, world: &World) -> Self {
        Self {
            recipe,
            expects: vec![Expect::TasksMoved(world.own_tasks().to_vec())],
            doubt: None,
            last_message_ms: 0,
        }
    }

    /// The play of `recipe` with the bot's own values `fills` (of the message types sent) in
    /// `world`; `None` for one that sends no message and has no expected result (a step, a
    /// swing).
    pub fn of<'a>(
        recipe: &Recipe,
        fills: impl IntoIterator<Item = (u64, &'a Fill)>,
        world: &World,
    ) -> Option<Self> {
        let mut expects = of_recipe(recipe, world);
        for (type_index, fill) in fills {
            expects.extend(match fill {
                Fill::Objective(objective) if type_index == ACCEPT_OBJECTIVE_TYPE_INDEX => {
                    vec![Expect::Quest(*objective)]
                }
                Fill::Objective(objective) => vec![Expect::NoQuest(*objective)],
                Fill::InteractionEnd { target_entity, .. } if recipe.name == REVIVE_RECIPE => {
                    vec![Expect::Raised(*target_entity)]
                }
                Fill::ShopBuy { .. } if recipe.name == HORSE_SHOP_RECIPE => Vec::new(),
                // CAP-0190 1793872396348 ms, 10 of 11, 49 ms.
                Fill::Loadout(loadout)
                    if type_index == REMOVE_ALL_ITEMS_FROM_LOADOUT_TYPE_INDEX =>
                {
                    vec![Expect::LoadoutEmpty(*loadout)]
                }
                // `army-management` 1782935041829 ms, 10 of 10, 100 ms.
                Fill::Territory(territory) if type_index == REQUEST_LEAVE_TYPE_INDEX => {
                    vec![Expect::WarSignup {
                        territory: *territory,
                        signed: false,
                    }]
                }
                Fill::RosterChange {
                    player,
                    group,
                    permission,
                    ..
                } => vec![roster_result(type_index, player, *group, *permission)],
                _ => of_fill(fill, world),
            });
        }
        let judged = !expects.is_empty();
        // a result that was there before the action proves nothing
        expects.retain(|expect| !expect.met(world));
        (judged || !recipe.sends().is_empty()).then(|| Self {
            recipe: recipe.name.clone(),
            doubt: doubt_of(recipe, &expects, world),
            expects,
            last_message_ms: 0,
        })
    }
}

/// How an action ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// Every expected result came.
    Pass,
    /// An expected result did not come in time.
    Fail,
    /// No expected result is known, the run ended before it could come, or it did not come for an
    /// action that may have none ([`doubt_of`]).
    Unknown,
}

/// The counts of the verdicts of one recipe.
pub type Counts = BTreeMap<Verdict, u32>;

#[derive(Debug)]
struct Open {
    played: Played,
    from_ms: u64,
    at: SystemTime,
}

/// The results of the actions of one bot.
#[derive(Debug, Default)]
pub struct Judge {
    open: VecDeque<Open>,
    counts: BTreeMap<String, Counts>,
    failures: Vec<String>,
}

impl Judge {
    /// Takes the actions `played` since the last look and holds the open ones against `world` at
    /// `now_ms`.
    pub fn look(&mut self, played: impl IntoIterator<Item = Played>, world: &World, now_ms: u64) {
        for played in played {
            if played.expects.is_empty() {
                self.count(&played.recipe, Verdict::Unknown);
            } else {
                self.open.push_back(Open {
                    played,
                    from_ms: now_ms,
                    at: SystemTime::now(),
                });
            }
        }
        for mut open in std::mem::take(&mut self.open) {
            // Each expected result counts once it was seen: a later action may undo it.
            open.played.expects.retain(|expect| !expect.met(world));
            let waited_ms = now_ms
                .saturating_sub(open.from_ms)
                .saturating_sub(open.played.last_message_ms);
            let late = open
                .played
                .expects
                .iter()
                .find(|expect| waited_ms >= expect.wait_ms());
            if let Some(late) = late {
                let doubt = open.played.doubt.as_deref().or_else(|| late.doubt());
                let (verdict, side) = match doubt {
                    Some(doubt) => (Verdict::Unknown, format!(" ({doubt})")),
                    None => (Verdict::Fail, String::new()),
                };
                self.failures.push(format!(
                    "{} UTC {}: not seen: {late}{side}",
                    clock(open.at),
                    open.played.recipe
                ));
                self.count(&open.played.recipe, verdict);
            } else if open.played.expects.is_empty() {
                self.count(&open.played.recipe, Verdict::Pass);
            } else {
                self.open.push_back(open);
            }
        }
    }

    /// The connection ended: the results still open cannot be seen any more.
    pub fn cut(&mut self) {
        for open in std::mem::take(&mut self.open) {
            self.count(&open.played.recipe, Verdict::Unknown);
        }
    }

    fn count(&mut self, recipe: &str, verdict: Verdict) {
        *self
            .counts
            .entry(recipe.to_owned())
            .or_default()
            .entry(verdict)
            .or_default() += 1;
    }

    /// One line for each recipe with its counts, then one for each failure with its time.
    pub fn lines(&self) -> Vec<String> {
        let mut counts = self.counts.clone();
        for open in &self.open {
            *counts
                .entry(open.played.recipe.clone())
                .or_default()
                .entry(Verdict::Unknown)
                .or_default() += 1;
        }
        counts
            .iter()
            .map(|(recipe, counts)| {
                let of = |verdict| counts.get(&verdict).copied().unwrap_or_default();
                format!(
                    "{recipe}: pass {} fail {} unknown {}",
                    of(Verdict::Pass),
                    of(Verdict::Fail),
                    of(Verdict::Unknown)
                )
            })
            .chain(self.failures.iter().cloned())
            .collect()
    }
}

/// The UTC time of day of `at`, as the server logs write it.
fn clock(at: SystemTime) -> String {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let minutes = seconds / SECONDS_PER_MINUTE;
    let hours = minutes / MINUTES_PER_HOUR;
    format!(
        "{:02}:{:02}:{:02}",
        hours % HOURS_PER_DAY,
        minutes % MINUTES_PER_HOUR,
        seconds % SECONDS_PER_MINUTE
    )
}

#[cfg(test)]
mod tests {
    use nw_messages::items::FullList;
    use nw_messages::mount::{MountCustomization, MountState, RENAME_MOUNT_TYPE_INDEX};
    use nw_messages::objective_interactor::MissionParams;
    use nw_messages::objectives::{ObjectiveRecord, TaskWireState};
    use nw_messages::p2p_trade::P2PTradeState;
    use nw_messages::territory_upkeep::{ACCESS_OF_A_MEMBER, ACCESS_OF_NO_MEMBER};
    use nw_messages::war_signup::{REQUEST_SIGNUP_TYPE_INDEX, SIDE_DEFENDER};
    use nw_messages::{ItemRecord, MemberState};

    use super::*;
    use crate::holdings::Holdings;
    use crate::recipe::{RECIPE_EXTENSION, RECIPES_DIR};
    use crate::social::Social;
    use crate::tour::DESK_TERRITORY;

    const OTHER: &str = "07070707-0707-0707-0707-070707070707";
    const QUEST: u32 = 11;
    const INSTANCE: u64 = 5;

    fn accept() -> Played {
        Played {
            recipe: "talk".to_owned(),
            expects: vec![Expect::Quest(QUEST)],
            doubt: None,
            last_message_ms: 0,
        }
    }

    #[test]
    fn an_action_passes_when_its_result_comes_and_fails_when_it_does_not() {
        let without = World::default();
        let with = World::with_objectives(
            vec![ObjectiveRecord::available(QUEST, INSTANCE)],
            Vec::new(),
        );
        let mut judge = Judge::default();
        judge.look([accept()], &without, 0);
        judge.look([], &with, RESULT_MS - 1);
        assert_eq!(judge.lines(), ["talk: pass 1 fail 0 unknown 0"]);
        judge.look([accept()], &without, RESULT_MS);
        judge.look([], &without, 2 * RESULT_MS);
        let lines = judge.lines();
        assert_eq!(lines[0], "talk: pass 1 fail 1 unknown 0");
        assert!(lines[1].ends_with("talk: not seen: objective 11 is in the journal"));
    }

    #[test]
    fn an_emote_shows_at_the_own_body_and_a_given_up_stay_ends() {
        let emote = Expect::Body(body_state::EMOTE);
        assert!(!emote.met(&World::default()));
        assert!(!emote.met(&World::default().in_body_state(body_state::IDLE)));
        assert!(emote.met(&World::default().in_body_state(body_state::EMOTE)));
        assert!(Expect::OffDeathsDoor.met(&World::default()));
        assert!(!Expect::OffDeathsDoor.met(&World::default().at_deaths_door()));
    }

    #[test]
    fn the_wait_for_a_result_starts_at_the_last_message() {
        const LAST_MESSAGE_MS: u64 = 14_000;
        let without = World::default();
        let mut judge = Judge::default();
        judge.look([accept().lasting(LAST_MESSAGE_MS)], &without, 0);
        judge.look([], &without, LAST_MESSAGE_MS + RESULT_MS - 1);
        assert_eq!(judge.lines(), ["talk: pass 0 fail 0 unknown 1"]);
        judge.look([], &without, LAST_MESSAGE_MS + RESULT_MS);
        assert_eq!(judge.lines()[0], "talk: pass 0 fail 1 unknown 0");
    }

    #[test]
    fn a_scene_passes_when_a_task_moves_after_its_end() {
        let entry = |index| TaskEntry {
            instance: INSTANCE,
            index,
            task: QUEST,
            progress: 1,
            state: TaskWireState::Complete,
        };
        let world = |tasks| World::with_objectives(Vec::new(), tasks);
        let started = world(vec![entry(0)]);
        let over = || Played::scene_over(SCENE_RECIPES[0].to_owned(), &started);
        let mut judge = Judge::default();
        judge.look([over()], &started, 0);
        judge.look([], &world(vec![entry(0), entry(1)]), 1);
        judge.look([over()], &started, 1);
        judge.look([], &started, 1 + RESULT_MS);
        let lines = judge.lines();
        assert_eq!(lines[0], "watch_cinematic: pass 1 fail 1 unknown 0");
        assert!(lines[1].ends_with("not seen: a task of the journal moves on"));
    }

    #[test]
    fn an_action_with_no_known_result_or_a_cut_one_is_unknown() {
        let world = World::default();
        let mut judge = Judge::default();
        let silent = Played {
            recipe: "open_screen".to_owned(),
            expects: Vec::new(),
            doubt: None,
            last_message_ms: 0,
        };
        judge.look([silent, accept()], &world, 0);
        judge.cut();
        assert_eq!(
            judge.lines(),
            [
                "open_screen: pass 0 fail 0 unknown 1",
                "talk: pass 0 fail 0 unknown 1"
            ]
        );
    }

    #[test]
    fn a_missing_result_of_a_catalog_recipe_is_unknown_and_no_fault() {
        let world = World::default();
        let mut judge = Judge::default();
        let repair = Played {
            recipe: "repair_kit".to_owned(),
            expects: vec![Expect::KitsBelow(1), Expect::Repaired(vec![7])],
            doubt: Some(NOT_FROM_RETAIL.to_owned()),
            last_message_ms: 0,
        };
        judge.look([repair], &world, 0);
        judge.look([], &world, RESULT_MS);
        let lines = judge.lines();
        assert_eq!(lines[0], "repair_kit: pass 0 fail 0 unknown 1");
        assert!(lines[1].contains(NOT_FROM_RETAIL), "{}", lines[1]);
    }

    #[test]
    fn a_gather_with_no_skill_points_is_unknown() {
        let world = World::default();
        let mut judge = Judge::default();
        let gather = Played {
            recipe: "gather_tool".to_owned(),
            expects: vec![Expect::SkillAbove(BTreeMap::new())],
            doubt: None,
            last_message_ms: 0,
        };
        judge.look([gather], &world, 0);
        judge.look([], &world, RESULT_MS);
        assert_eq!(judge.lines()[0], "gather_tool: pass 0 fail 0 unknown 1");
    }

    #[test]
    fn an_unequip_expects_a_free_slot_only_for_a_worn_item() {
        let unequip = Fill::Unequip {
            slot: 1,
            bag_slot: u32::MAX,
            quantity: 1,
        };
        assert!(of_fill(&unequip, &World::default()).is_empty());
    }

    #[test]
    fn a_swap_expects_each_item_in_the_slot_of_the_other() {
        let swap = Fill::Swap {
            slots: [24, 25],
            instances: [[1; RAW_ID_LEN], [2; RAW_ID_LEN]],
        };
        assert_eq!(
            of_fill(&swap, &World::default()),
            [
                Expect::Worn {
                    slot: 24,
                    instance: vec![2; RAW_ID_LEN],
                },
                Expect::Worn {
                    slot: 25,
                    instance: vec![1; RAW_ID_LEN],
                },
            ]
        );
    }

    #[test]
    fn a_result_that_did_not_come_is_not_met() {
        let world = World::default();
        for missing in [
            Expect::CoinsAbove(0),
            Expect::Mount(1),
            Expect::Title(1),
            Expect::CampSkin(1),
            Expect::Camped,
            Expect::Stamped([1, 0]),
            Expect::TrackRewardTaken(1),
            Expect::RerollsAbove(0),
            Expect::CardsAbove(0),
            Expect::Houses(1),
            Expect::InPlot(true),
            Expect::InCompany(true),
            Expect::InGroup(true),
            Expect::Loss(BTreeMap::from([(1, 0)])),
            Expect::Trading(true),
            Expect::Invited(true),
            Expect::OfferedCoins(1),
            Expect::OfferLocked,
            Expect::CompanyNote("Welcome".to_owned()),
            Expect::WithdrawalLimit(1),
            Expect::SiegeHour(18.0),
            Expect::GroupAsked(0),
            Expect::InRaid,
            Expect::Listed(true),
            Expect::Friend(OTHER.to_owned()),
            Expect::Mode(1),
            Expect::Taken(1),
            Expect::Came {
                sign: Sign::Loadouts,
                above: 0,
            },
            Expect::Performing(true),
            Expect::Stage(PerformanceStage::PreShow),
            Expect::Song(1),
            Expect::InQueue(true),
            Expect::EntriesAbove(0),
            Expect::WarSignup {
                territory: 1,
                signed: true,
            },
            Expect::Gunning(true),
            Expect::Reward(1),
            Expect::SheetChosen,
            Expect::Ready,
        ] {
            assert!(!missing.met(&world), "{missing}");
        }
    }

    /// The recipe `name` of the folder.
    fn recipe(name: &str) -> Recipe {
        let path = format!("{RECIPES_DIR}/{name}.{RECIPE_EXTENSION}");
        Recipe::read(std::path::Path::new(&path)).expect("the recipe reads")
    }

    /// An answer passes only when it came after the action.
    #[test]
    fn an_answer_counts_from_the_action_on() {
        let mut held = Holdings::default();
        held.read_message(RECEIVE_AVAILABLE_TITLES_TYPE_INDEX);
        let expects = |held: &Holdings| Expect::Came {
            sign: Sign::Message(RECEIVE_AVAILABLE_TITLES_TYPE_INDEX),
            above: held.signs(Sign::Message(RECEIVE_AVAILABLE_TITLES_TYPE_INDEX)),
        };
        assert_eq!(
            expects(&held),
            Expect::Came {
                sign: Sign::Message(RECEIVE_AVAILABLE_TITLES_TYPE_INDEX),
                above: 1
            }
        );
        assert_eq!(
            of_recipe(&recipe("titles_ask"), &World::default()),
            [expects(&Holdings::default())]
        );
    }

    #[test]
    fn a_result_that_was_there_before_the_action_proves_nothing() {
        const MOUNT: u32 = 7;
        let name = |name: &str| Fill::MountName {
            mount: MOUNT,
            name: name.to_owned(),
        };
        let named = MountCustomization {
            mount_id: MOUNT,
            dye: Default::default(),
            name: b"Scout".to_vec(),
        };
        let state = MemberState::Mount(MountState {
            persistent: Some(FullList::first(vec![named])),
            ..MountState::default()
        });
        let world = World::with_own_states([1; RAW_ID_LEN], &[state]);
        let of = |fill: &Fill| {
            Played::of(
                &recipe("mount_rename"),
                [(RENAME_MOUNT_TYPE_INDEX, fill)],
                &world,
            )
            .expect("it sends a message")
            .expects
        };
        assert!(of(&name("Scout")).is_empty());
        assert_eq!(of(&name("Star")).len(), 1);
    }

    #[test]
    fn a_result_that_may_not_come_is_unknown_and_no_fault() {
        let world = World::default();
        for name in ["take_all", "storage_put_class", "house_travel_reset"] {
            let mut judge = Judge::default();
            judge.look(Played::of(&recipe(name), [], &world), &world, 0);
            judge.look([], &world, RESULT_MS);
            assert_eq!(judge.lines()[0], format!("{name}: pass 0 fail 0 unknown 1"));
        }
    }

    /// The leave of a war must take the sign-up away, and a new sign-up must bring it back.
    #[test]
    fn a_war_sign_up_is_in_the_own_state_until_the_leave() {
        const TERRITORY: u16 = 15;
        let without = World::default();
        let with = World::signed_up_for(TERRITORY, 0);
        let leave = Fill::Territory(TERRITORY);
        let join = Fill::WarSide {
            side: SIDE_DEFENDER,
            territory: TERRITORY,
        };
        let of = |name, type_index, fill, before| {
            Played::of(&recipe(name), [(type_index, fill)], before).expect("it sends a message")
        };
        let left = of("war_signup_leave", REQUEST_LEAVE_TYPE_INDEX, &leave, &with).expects;
        let joined = of("war_join", REQUEST_SIGNUP_TYPE_INDEX, &join, &without).expects;
        for (expects, met, not_met) in [(left, &without, &with), (joined, &with, &without)] {
            assert_eq!(expects.len(), 1);
            assert!(expects[0].met(met), "{}", expects[0]);
            assert!(!expects[0].met(not_met), "{}", expects[0]);
        }
    }

    /// The desk may stay closed to a player whose access is not that of a member.
    #[test]
    fn a_closed_desk_is_unknown_with_the_access_and_a_fault_for_a_member() {
        let desk = recipe(DESK_RECIPE);
        for (access, line) in [
            (ACCESS_OF_NO_MEMBER, "pass 0 fail 0 unknown 1"),
            (ACCESS_OF_A_MEMBER, "pass 0 fail 1 unknown 0"),
        ] {
            let world = World::with_access(DESK_TERRITORY, access);
            let mut judge = Judge::default();
            judge.look(Played::of(&desk, [], &world), &world, 0);
            judge.look([], &world, RESULT_MS);
            let lines = judge.lines();
            assert_eq!(lines[0], format!("{DESK_RECIPE}: {line}"));
            let named = lines[1].contains(&format!("is {access}"));
            assert_eq!(named, access != ACCESS_OF_A_MEMBER, "{}", lines[1]);
        }
    }

    /// An offer that the bot did not take shows no time.
    #[test]
    fn a_taken_mission_has_its_time_on_the_board() {
        const MISSION: u32 = 7;
        let board = |taken_at_ns| {
            let offer = MissionParams {
                mission: MISSION,
                taken_at_ns,
                ..MissionParams::default()
            };
            World::at_board(1, vec![offer], Vec::new())
        };
        let expects = of_fill(&Fill::PvpMission(MISSION), &board(0));
        assert_eq!(expects, [Expect::Taken(MISSION)]);
        assert!(!expects[0].met(&board(0)));
        assert!(expects[0].met(&board(1)));
    }

    /// In a group the queue waits for the roles of the others: no result is known.
    #[test]
    fn a_role_choice_expects_a_queue_only_with_no_group() {
        let role = recipe("queue_role");
        assert_eq!(of_recipe(&role, &World::default()), [Expect::InQueue(true)]);
        let grouped = World::in_group_at([1; RAW_ID_LEN], [0.0, 0.0]);
        assert!(of_recipe(&role, &grouped).is_empty());
    }

    /// The item and the coins of both offers change hands, and a cancelled trade moves nothing.
    #[test]
    fn a_confirmed_trade_expects_both_offers_to_change_hands() {
        const OWN_ITEM: u32 = 5;
        const OTHER_ITEM: u32 = 6;
        let stack = |item_index, quantity| ItemRecord {
            quantity,
            item_index,
            ..ItemRecord::EMPTY_SLOT
        };
        let mut social = Social::default();
        social.read_own(&MemberState::P2PTrade(P2PTradeState {
            own_items: Some(FullList::first(vec![stack(OWN_ITEM, 3)])),
            other_items: Some(FullList::first(vec![stack(OTHER_ITEM, 2)])),
            other_coin: Some(100),
            ..P2PTradeState::default()
        }));
        let world = World::with_social(vec![stack(OWN_ITEM, 3)], social);
        assert_eq!(
            world.after_trade(),
            (BTreeMap::from([(OTHER_ITEM, 2)]), 100)
        );
        assert_eq!(world.held_items(), BTreeMap::from([(OWN_ITEM, 3)]));
    }

    #[test]
    fn a_social_call_expects_what_the_other_systems_show() {
        let world = World::default();
        let character = OTHER.to_owned();
        let of = |call| of_fill(&Fill::Social(call), &world);
        assert_eq!(
            of(SocialCall::Guild(GuildCall::SetRank {
                character: character.clone(),
                rank: 2
            })),
            [Expect::CompanyRank {
                character: character.clone(),
                rank: 2
            }]
        );
        assert_eq!(
            of(SocialCall::Group(GroupCall::SetRaidPermission {
                character: character.clone(),
                permission: RAID_PERMISSION_LEADER
            })),
            [Expect::Right {
                character: character.clone(),
                flag: FLAG_RAID_LEADER
            }]
        );
        let friend = |request| {
            of(SocialCall::Player(PlayerCall::Friend {
                request,
                character: character.clone(),
            }))
        };
        assert_eq!(friend(FRIEND_ACCEPT), [Expect::Friend(character.clone())]);
        assert!(friend(1).is_empty(), "the asker sees nothing yet");
    }

    #[test]
    fn a_new_login_must_bring_back_the_quests_the_character_had() {
        let had = World::with_objectives(
            vec![ObjectiveRecord::available(QUEST, INSTANCE)],
            Vec::new(),
        );
        let mut judge = Judge::default();
        judge.look([Played::login_again(&had)], &had, 0);
        judge.look([Played::login_again(&had)], &World::default(), 0);
        judge.look([], &World::default(), RESULT_MS);
        let lines = judge.lines();
        assert_eq!(lines[0], "login_again: pass 1 fail 1 unknown 0");
        assert!(lines[1].ends_with("the journal holds the same 1 objectives"));
    }

    #[test]
    fn the_time_of_a_failure_is_the_utc_time_of_day() {
        const AT_S: u64 = 86_400 + 3 * 3_600 + 4 * 60 + 5;
        let at = UNIX_EPOCH + std::time::Duration::from_secs(AT_S);
        assert_eq!(clock(at), "03:04:05");
    }
}
