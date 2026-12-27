// SPDX-License-Identifier: AGPL-3.0-or-later
//! The client messages of the recipes besides the input (plan hard rule 2: only retail
//! messages): each is the retail message of the recipe's proof, sent with the bot's own entity
//! and target (R1 of `nw_rep_client::rewrite`) and nothing else changed. A message is sent only
//! when every field of it is known: its type is one the rewrite sends as recorded
//! (`rewrite::RECORDED_TYPES`), or a reader of `nw-messages` (the facet, option, invite and
//! social calls, the travel, war sign-up, mount, matchmaking, title and transmog calls, the
//! respawn request) reads its body and
//! writes the same bytes back ([`FieldsKnown::Decoded`]). A send of another type keeps its recipe unknown.
//!
//! A message that names the other player ([`Need`]) goes out only once the bot knows that one:
//! a duel challenge (3404) and a group invite (3492) name the partner bot's character id, a
//! group accept (3495) names the invite id of the own groups state, and a duel answer (3406)
//! follows an invite in the own generic invite state. The field takes the bot's value; every
//! other field stays the retail one.
//!
//! A message that carries the bot's own choice ([`Need::Own`]: an item, an object, a quest, a
//! place, an amount) goes out only with the value the bot set ([`Prepared::with_fill`],
//! [`Choices`]); a course never plays it. Each variant of [`Fill`] names the message types whose
//! field it holds.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Instant;

use nw_capture::{ConnectionId, connection_messages};
use nw_messages::appearance::{self, PlayerLook};
use nw_messages::arena::{ArenaClientMsg, REQUEST_REMOTE_INTERACT_TYPE_INDEX};
use nw_messages::client_input::Bit8;
use nw_messages::contracts::{self, ContractCall, CreateOrder, Participant};
use nw_messages::conversation_client::{
    self, ConversationClientMsg, FINISHED_TOPICS_TYPE_INDEX, ObjectiveInteractorClientMsg,
    REQUEST_TOPIC_TYPE_INDEX,
};
use nw_messages::facet::{
    self, ACCEPT_OBJECTIVE_TYPE_INDEX, CANCEL_INTERACTION_TYPE_INDEX,
    COMPLETE_OBJECTIVE_TYPE_INDEX, CraftIngredient, EQUIP_ITEM_TYPE_INDEX,
    SET_CRAFTING_DETAILS_TYPE_INDEX, SET_REPLICATE_STORAGE_TYPE_INDEX,
    UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX,
};
use nw_messages::fishing::{self, FishingClientMsg};
use nw_messages::game_mode::{self, CATACOMBS_ACTIVITY, GameModeClientMsg};
use nw_messages::generic_invite::{
    InviteCall, OPTION_CHANGED_TYPE_INDEX, REPLY_TO_INVITE_TYPE_INDEX as DUEL_REPLY_TYPE_INDEX,
    SEND_NEW_INVITE_TYPE_INDEX,
};
use nw_messages::item_calls::DropEntry;
use nw_messages::item_descriptor::ShortItemDescriptor;
use nw_messages::meta_achievements::MetaAchievementRequest;
use nw_messages::mount::{self, DYE_CHANNELS, MountClientMsg};
use nw_messages::music::{self, MusicClientMsg};
use nw_messages::p2p_trade::{self, OfferedStack, TradeCall};
use nw_messages::points_client::{
    self, ASSIGN_POOL_POINTS_TYPE_INDEX, CHANGE_MAPPED_ABILITY_TYPE_INDEX,
    SPEND_ATTRIBUTE_POINTS_TYPE_INDEX,
};
use nw_messages::quest_calls::{self, QuestCall};
use nw_messages::seasons::{self, SQUARE_LEN, SeasonsCall};
use nw_messages::social::group_calls::{self, GroupsCall};
use nw_messages::social::groups::{
    self, GROUP_INVITE_TYPE_INDEX, GroupCall, REPLY_TO_INVITE_TYPE_INDEX as GROUP_REPLY_TYPE_INDEX,
};
use nw_messages::social::guilds::{self, GuildCall};
use nw_messages::social::{SocialCall, chat, group_finder, players, war_requests};
use nw_messages::spreadshot::{SPREADSHOT_REQUEST_TYPE_INDEX, SpreadshotRequestMsg};
use nw_messages::store::{self, StoreCall, StorePurchase};
use nw_messages::territory_upkeep::{self, PayUpkeepCostMsg};
use nw_messages::title_choice::{self, SetChattingStateRequest, SetPronounRequest};
use nw_messages::transmog::{self, DyeEntry};
use nw_messages::travel::{self, ItemPlacement, LandmarkRef, TravelClientMsg};
use nw_messages::turrets::{
    self, BuildDefensiveStructureMsg, TurretAim, TurretClientMsg, gde_ref_of,
};
use nw_messages::war_signup::{self, RosterPlace, SetBackfillMsg, WarPlayer, WarSignupClientMsg};
use nw_messages::{
    BodyCodec, ClientFacetMsg, ClientOptionMsg, ContainerRef, EconomyCall, FacetHeader,
    ItemCallMsg, ItemRef, ItemRepairMsg, LookupRequest, MessageError, PointsClientMsg, RAW_ID_LEN,
    Reader, RequestRespawnMsg, SetTitleRequest, TitleRequest, TransmogClientMsg, WarClientMsg,
    Writer, item_calls, item_repair, lookups, shop,
};
use nw_rep_client::rep::{RepClient, RepError};
use nw_rep_client::rewrite::{
    Identity, MessageClass, class_of, client_message, own_entity, rewrite_own_entity,
};
use thiserror::Error;

use crate::recipe::{MADE_CALL_CARRIER, MadeCall, Recipe};
use crate::scan::{ClientSend, client_sends};
use crate::spread::{ShotPlan, SpreadShot, View};
use crate::world::World;

/// The flag of 502 for a player who leaves the tutorial before its end (Inferred: the client sends
/// the argument of `ProceedToNewWorld`, true for the button of its menu; `FUN_146918aa0`).
const SKIPS_TUTORIAL: u8 = 1;

/// How the fields of a retail message are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldsKnown {
    /// The rewrite sends the type as recorded: its fields name nothing of the retail world but
    /// the own entity.
    Recorded,
    /// `nw-messages` reads the body and writes the same bytes back.
    Decoded,
    /// Made from the item call of its retail stretch: the shape is the packet catalog's, not from
    /// a retail capture.
    Catalog(MadeCall),
}

/// One retail message, ready to send with another entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// The framed retail message.
    pub payload: Vec<u8>,
    /// Its carrier channel.
    pub channel: u8,
    /// Its reliable flag.
    pub reliable: bool,
    /// The retail own entity of its connection.
    pub retail_entity: u64,
    /// How its fields are known.
    pub known: FieldsKnown,
    /// What it needs from the bot's world before it goes out.
    pub need: Option<Need>,
    /// The bot's value of the field that names the other player, once [`Prepared::filled`] set
    /// it.
    pub fill: Option<Fill>,
}

/// What a message needs from the bot's world before it goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// A duel challenge (3404) or a group invite (3492): the partner bot's character id.
    PartnerCharacter,
    /// A group accept (3495): the invite id of the own groups state.
    GroupInvite,
    /// A duel answer (3406): an invite in the own generic invite state (no field names it).
    GenericInvite,
    /// A message whose field holds the bot's own choice ([`Fill`]).
    Own,
}

impl Need {
    /// The need of a message of type `type_index`; `None` for a message that names no other
    /// player.
    pub const fn of(type_index: u64) -> Option<Self> {
        match type_index {
            SEND_NEW_INVITE_TYPE_INDEX | GROUP_INVITE_TYPE_INDEX => Some(Self::PartnerCharacter),
            GROUP_REPLY_TYPE_INDEX => Some(Self::GroupInvite),
            DUEL_REPLY_TYPE_INDEX => Some(Self::GenericInvite),
            EQUIP_ITEM_TYPE_INDEX
            | ASSIGN_POOL_POINTS_TYPE_INDEX
            | CHANGE_MAPPED_ABILITY_TYPE_INDEX
            | SPEND_ATTRIBUTE_POINTS_TYPE_INDEX
            | REQUEST_REMOTE_INTERACT_TYPE_INDEX
            | SET_REPLICATE_STORAGE_TYPE_INDEX
            | CANCEL_INTERACTION_TYPE_INDEX
            | ACCEPT_OBJECTIVE_TYPE_INDEX
            | COMPLETE_OBJECTIVE_TYPE_INDEX
            | REQUEST_TOPIC_TYPE_INDEX
            | FINISHED_TOPICS_TYPE_INDEX
            | SET_CRAFTING_DETAILS_TYPE_INDEX
            | item_calls::USE_ITEM_TYPE_INDEX
            | item_calls::DROP_INVENTORY_ITEMS_TYPE_INDEX
            | item_calls::DROP_INVENTORY_ITEMS_BY_CLASS_TYPE_INDEX
            | item_calls::DROP_PAPERDOLL_ITEM_TYPE_INDEX
            | item_calls::SET_LOCK_STATE_TYPE_INDEX
            | item_calls::SLOT_ITEM_WITH_CHARM_TYPE_INDEX
            | item_calls::ADD_ITEM_TO_LOADOUTS_TYPE_INDEX
            | item_calls::REMOVE_ITEM_FROM_LOADOUT_TYPE_INDEX
            | item_calls::REMOVE_ITEM_FROM_ALL_LOADOUTS_TYPE_INDEX
            | item_calls::REQUEST_SEARCH_STORAGE_TYPE_INDEX
            | item_calls::TRADE_EQUIP_ITEM_TYPE_INDEX
            | item_calls::TRADE_UNEQUIP_ITEM_TYPE_INDEX
            | item_repair::UPGRADE_GEAR_SCORE_TYPE_INDEX
            | transmog::ENABLE_ITEM_SKIN_TYPE_INDEX
            | transmog::DISABLE_ITEM_SKIN_TYPE_INDEX
            | transmog::SET_HIDING_SKIN_ON_SLOT_TYPE_INDEX
            | transmog::PAPERDOLL_DYE_TYPE_INDEX
            | mount::MOUNT_DYE_TYPE_INDEX
            | appearance::PURCHASE_APPEARANCE_CHANGE_TYPE_INDEX
            | facet::ABANDON_SINGLE_OBJECTIVE_TYPE_INDEX
            | quest_calls::RESET_OBJECTIVE_TYPE_INDEX
            | group_calls::ADD_FINDER_MEMBER_TYPE_INDEX
            | quest_calls::ADD_OBJECTIVE_FROM_RECIPE_TYPE_INDEX
            | item_calls::GIVE_ITEM_TYPE_INDEX
            | item_calls::TAKE_ITEM_TYPE_INDEX
            | item_calls::GIVE_ITEMS_BY_CLASS_TYPE_INDEX
            | item_calls::TAKE_ITEMS_BY_CLASS_TYPE_INDEX
            | item_calls::UPDATE_STORAGE_SESSION_TYPE_INDEX
            | item_calls::SWITCH_TO_LOADOUT_TYPE_INDEX
            | item_calls::SAVE_PAPERDOLL_TO_LOADOUT_TYPE_INDEX
            | item_calls::REMOVE_ALL_ITEMS_FROM_LOADOUT_TYPE_INDEX
            | item_calls::RENAME_LOADOUT_TYPE_INDEX
            | facet::INITIATE_SALVAGE_TYPE_INDEX
            | facet::SALVAGE_ITEMS_TYPE_INDEX
            | facet::SALVAGE_BY_CLASS_TYPE_INDEX
            | facet::CINEMATIC_STARTED_TYPE_INDEX
            | facet::CINEMATIC_ENDED_TYPE_INDEX
            | facet::REQUEST_CUTSCENE_TYPE_INDEX
            | facet::CUTSCENE_STARTED_TYPE_INDEX
            | facet::QTE_COMPLETED_TYPE_INDEX
            | facet::TRIGGER_AREA_PASSTHROUGH_TYPE_INDEX
            | facet::TAKE_ALL_ITEMS_TYPE_INDEX
            | facet::TERRITORY_EXITED_TYPE_INDEX
            | facet::ENTERED_TERRITORY_FALLBACK_TYPE_INDEX
            | facet::EXITED_TERRITORY_FALLBACK_TYPE_INDEX
            | facet::SET_FACTION_TYPE_INDEX
            | facet::UNEQUIP_ITEM_TYPE_INDEX
            | facet::SWAP_ITEMS_TYPE_INDEX
            | item_repair::INITIATE_REPAIR_TYPE_INDEX
            | item_repair::REPAIR_ALL_ITEM_CLASS_TYPE_INDEX
            | travel::FAST_TRAVEL_LANDMARK_TYPE_INDEX
            | travel::FAST_TRAVEL_HOME_TYPE_INDEX
            | travel::PAY_TAXES_TYPE_INDEX
            | travel::TAXES_DUE_REQUEST_TYPE_INDEX
            | travel::RESET_COOLDOWN_TYPE_INDEX
            | title_choice::SET_TITLE_TYPE_INDEX
            | title_choice::SET_PRONOUN_TYPE_INDEX
            | travel::EXIT_PLOT_TYPE_INDEX
            | travel::ENTER_PLOT_TYPE_INDEX
            | travel::PLACE_ITEM_TYPE_INDEX
            | travel::MOVE_ITEM_TYPE_INDEX
            | travel::REMOVE_ITEM_TYPE_INDEX
            | travel::INTERACT_HOUSING_ITEM_TYPE_INDEX
            | game_mode::LEAVE_GAME_MODE_TYPE_INDEX
            | travel::SET_CAMP_SKIN_TYPE_INDEX
            | travel::PLACE_STRUCTURE_TYPE_INDEX
            | travel::SET_WAYPOINT_TYPE_INDEX
            | war_signup::REQUEST_LEAVE_TYPE_INDEX
            | territory_upkeep::PAY_UPKEEP_COST_TYPE_INDEX
            | war_requests::DECLARE_WAR_TYPE_INDEX
            | war_signup::REQUEST_ADD_TO_ROSTER_TYPE_INDEX
            | war_signup::REQUEST_KICK_PLAYER_TYPE_INDEX
            | war_signup::REQUEST_MOVE_PLAYER_TYPE_INDEX
            | war_signup::REQUEST_REMOVE_FROM_ROSTER_TYPE_INDEX
            | war_signup::REQUEST_SET_BACKFILL_TYPE_INDEX
            | war_signup::REQUEST_SET_PERMISSIONS_TYPE_INDEX
            | war_signup::REQUEST_SWAP_PLAYERS_TYPE_INDEX
            | war_signup::REQUEST_SIGNUP_TYPE_INDEX
            | war_signup::REQUEST_SIGNUP_LIST_TYPE_INDEX
            | conversation_client::SELECT_OBJECTIVE_TYPE_INDEX
            | conversation_client::SELECT_PVP_MISSION_TYPE_INDEX
            | conversation_client::SELECT_COMMUNITY_GOAL_TYPE_INDEX
            | conversation_client::COMPLETE_OBJECTIVE_TYPE_INDEX
            | shop::PURCHASE_ITEM_TYPE_INDEX
            | contracts::SEARCH_CONTRACTS_TYPE_INDEX
            | contracts::LOOKUP_CONTRACTS_TYPE_INDEX
            | contracts::CREATE_CONTRACT_TYPE_INDEX
            | contracts::COMPLETE_CONTRACT_TYPE_INDEX
            | lookups::LOOKUP_CONTRACTS_TYPE_INDEX
            | points_client::MASTERY_TREE_RESPEC_TYPE_INDEX
            | points_client::SPEND_TERRITORY_STANDING_POINT_TYPE_INDEX
            | fishing::APPLY_BAIT_TYPE_INDEX
            | music::SET_SONG_TYPE_INDEX
            | music::SET_SHEET_TYPE_INDEX
            | music::START_PERFORMANCE_TYPE_INDEX
            | music::VALIDATE_INPUT_TYPE_INDEX
            | music::SET_REWARD_TYPE_INDEX
            | mount::CHANGE_MOUNT_TYPE_INDEX
            | mount::RENAME_MOUNT_TYPE_INDEX
            | p2p_trade::UPDATE_OFFERED_ITEMS_TYPE_INDEX
            | p2p_trade::UPDATE_OFFERED_COIN_TYPE_INDEX
            | game_mode::ACCEPT_MATCHMAKING_MATCH_TYPE_INDEX
            | game_mode::SET_READIED_UP_STATUS_TYPE_INDEX
            | game_mode::LEAVE_QUEUE_FOR_GAME_MODE_TYPE_INDEX
            | seasons::STAMP_SQUARE_TYPE_INDEX
            | seasons::REDEEM_REWARD_TYPE_INDEX
            | store::PURCHASE_REWARD_TYPE_INDEX
            | store::REQUEST_TOKEN_DEBIT_TYPE_INDEX
            | store::INITIALIZE_TRANSACTION_TYPE_INDEX
            | chat::SEND_CHAT_MESSAGE_TYPE_INDEX
            | groups::GROUP_PING_TYPE_INDEX
            | groups::MOVE_RAID_MEMBER_TYPE_INDEX
            | groups::REMOVE_RAID_MEMBER_TYPE_INDEX
            | groups::SWAP_RAID_MEMBERS_TYPE_INDEX
            | groups::SET_RAID_PERMISSION_TYPE_INDEX
            | groups::CHOOSE_ROLE_TYPE_INDEX
            | groups::KICK_VOTE_TYPE_INDEX
            | players::SET_SOCIAL_BLOCK_TYPE_INDEX
            | players::CLEAR_SOCIAL_BLOCK_TYPE_INDEX
            | players::SEARCH_PLAYERS_TYPE_INDEX
            | players::STREAMER_MODE_SYNC_TYPE_INDEX
            | OPTION_CHANGED_TYPE_INDEX
            | chat::SET_CHAT_MUTE_TYPE_INDEX
            | chat::CLEAR_CHAT_MUTE_TYPE_INDEX
            | players::FRIEND_STATUS_CHANGE_TYPE_INDEX
            | group_finder::CREATE_GROUP_TYPE_INDEX
            | group_finder::SUBMIT_APPLICATION_TYPE_INDEX
            | group_finder::ACCEPT_APPLICATION_TYPE_INDEX
            | group_finder::GET_GROUP_LIST_TYPE_INDEX
            | group_finder::GET_GROUP_TYPE_INDEX
            | group_finder::CONFIRM_APPLICATION_INVITE_TYPE_INDEX
            | group_finder::DECLINE_APPLICATION_INVITE_TYPE_INDEX
            | group_finder::REJECT_APPLICATION_TYPE_INDEX
            | group_finder::REMOVE_APPLICATION_TYPE_INDEX
            | group_finder::UPDATE_MEMBER_TYPE_INDEX
            | group_finder::REMOVE_MEMBER_TYPE_INDEX
            | group_finder::UPDATE_GROUP_TYPE_INDEX
            | guilds::CREATE_GUILD_TYPE_INDEX
            | guilds::CREATE_INVITE_TYPE_INDEX
            | guilds::RESPOND_TO_INVITE_TYPE_INDEX
            | guilds::SET_MEMBER_RANK_TYPE_INDEX
            | guilds::REMOVE_MEMBER_TYPE_INDEX
            | guilds::DEPOSIT_TYPE_INDEX
            | guilds::WITHDRAW_TYPE_INDEX
            | guilds::EDIT_MOTD_TYPE_INDEX
            | guilds::NAME_AVAILABILITY_TYPE_INDEX
            | guilds::LIST_BY_NAME_TYPE_INDEX
            | guilds::LIST_BY_MEMBERS_TYPE_INDEX
            | guilds::LIST_BY_CLAIMS_TYPE_INDEX
            | SPREADSHOT_REQUEST_TYPE_INDEX
            | turrets::TURRET_INPUT_TYPE_INDEX
            | turrets::TURRET_FIRE_PROJECTILE_TYPE_INDEX
            | turrets::TURRET_REPEATER_INPUT_TYPE_INDEX
            | turrets::BUILD_DEFENSIVE_STRUCTURE_TYPE_INDEX
            | UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX => Some(Self::Own),
            _ => None,
        }
    }
}

/// The screen of the game view (2617, CRC-32 of `hud`): a client names it when a screen closes.
const GAME_VIEW: u32 = 0xa112_6b78;

/// What the bot knows of the other player, for the [`Need`]s of its messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Known {
    /// The partner bot's character id as UUID text, once the partner logged in.
    pub partner_character: Option<String>,
    /// The first invite id of the own groups state.
    pub group_invite: Option<[u8; RAW_ID_LEN]>,
    /// Whether the own generic invite state names an invite.
    pub generic_invite: bool,
}

/// One message of the bot's own choice ([`crate::body::Body::play_own`]): its type and, for a
/// [`Need::Own`] type, the bot's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnSend {
    /// The message type.
    pub type_index: u64,
    /// The bot's value; `None` for a type with no field to fill (an apply, 2857).
    pub fill: Option<Fill>,
}

/// An object of the world as the calls name it: its entity id, its facet entity and the facet
/// target of the component the call is for (the entity plus that component's constant), all three
/// as the server showed them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ObjectRef {
    /// The entity id.
    pub id: [u8; RAW_ID_LEN],
    /// Its facet entity.
    pub entity: u64,
    /// The facet target of its component.
    pub target: u64,
}

/// The server clock of a client: the time of the last time synch (335) plus the time since it
/// came (Observed: the time of 581 retail turret calls is that sum to 26 ms or less).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncedClock {
    /// The time of the synch, ns since 2000-01-01.
    time_ns: u64,
    /// When it came.
    read_at: Instant,
}

impl SyncedClock {
    /// The clock of a synch of time `time_ns` that comes now.
    pub fn synched(time_ns: u64) -> Self {
        Self {
            time_ns,
            read_at: Instant::now(),
        }
    }

    /// The server time now, ns since 2000-01-01.
    pub fn now_ns(&self) -> u64 {
        let passed = u64::try_from(self.read_at.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.time_ns.saturating_add(passed)
    }
}

/// The bot's value of a field of one message.
#[derive(Debug, Clone, PartialEq)]
pub enum Fill {
    /// The invitee: the partner's character id as UUID text.
    Character(String),
    /// The invite the accept answers.
    GroupInvite([u8; RAW_ID_LEN]),
    /// Whether the player takes invites to an activity (3407).
    InviteOption {
        /// The CRC-32 of the lowercase activity.
        activity: u32,
        /// Whether they are let through.
        enabled: bool,
    },
    /// An equip (3895): the item's bag slot, units and instance and the paperdoll slot.
    Equip {
        /// The bag slot.
        bag_slot: u32,
        /// The paperdoll slot.
        equip_slot: u32,
        /// The units: the whole stack (Observed: retail put on 2 of its 2 potions).
        quantity: u32,
        /// The item instance id.
        instance: [u8; RAW_ID_LEN],
    },
    /// A weapon point (1112): the pool and the progression point (CRC-32 of each lowercase id).
    Point {
        /// The pool.
        pool: u32,
        /// The progression point.
        point: u32,
    },
    /// A mapped ability (2701): the table's place in the own ability state, the slot and the
    /// ability (CRC-32 of its lowercase id).
    Mapped {
        /// The table.
        table: u16,
        /// The slot.
        slot: u32,
        /// The ability.
        ability: u32,
    },
    /// An attribute spend (1502): each attribute (`CharacterAttributeType`) and its points.
    Attributes {
        /// The attributes.
        attributes: Vec<u32>,
        /// The points of each.
        points: Vec<u32>,
    },
    /// A remote dungeon ask (5039): the game mode (CRC-32 of its lowercase id).
    GameMode(u32),
    /// The mutation difficulty of a remote dungeon entry (5037); 0: a normal run. Observed: the
    /// client's `dungeonenterscreen.luac` calls `RequestRemoteEnterDungeon` with the difficulty
    /// the player selected.
    MutationDifficulty(u8),
    /// A spread shot (2719) the bot means to fire: [`Prepared::in_frame`] makes it a
    /// [`Fill::SpreadShot`].
    ShotPlan(ShotPlan),
    /// A spread shot (2719).
    SpreadShot(Box<SpreadShot>),
    /// Whether the whole group joins the queue (6254); the activity stays. Observed (16 of 16
    /// retail joins, arena-3v3-flow findings): extra 1 and flag 0 alone, extra 0 and flag 1 for a
    /// group.
    QueueAsGroup(bool),
    /// The side and the territory of a war sign-up (2762). The sign-up counts (2771) that follow
    /// ask for both sides in every retail sign-up, so they take no fill.
    WarSide {
        /// The side (`nw_messages::war_signup::SIDE_ATTACKER` or `SIDE_DEFENDER`).
        side: u32,
        /// The territory.
        territory: u16,
    },
    /// A storage ask (387): the storage, a loot bag's id.
    Storage([u8; RAW_ID_LEN]),
    /// An interaction end (2473): the object, its facet entity and the interaction id.
    InteractionEnd {
        /// The object's entity id.
        target: [u8; RAW_ID_LEN],
        /// Its facet entity.
        target_entity: u64,
        /// The interaction id.
        interaction: u64,
    },
    /// A quest accept (3772) or hand-in (794): the objective (CRC-32 of its lowercase id).
    Objective(u32),
    /// A topic pick (3158) or the topics a talk finished (5397): the topic (CRC-32 of its
    /// lowercase `ConversationTopicID`).
    Topic(u32),
    /// A craft at the station in use (2997), with no perk item.
    Craft {
        /// The recipe (CRC-32 of its lowercase id).
        recipe: u32,
        /// How many to craft.
        quantity: u32,
        /// The coins the craft costs: the recipe's `CraftingFee` after the station's tax.
        fee: u32,
        /// The gear score asked for; 0 for an item without one.
        gear_score: u16,
        /// The ingredients, in the order of the recipe.
        ingredients: Vec<CraftIngredient>,
    },
    /// A use of a bag item (2917).
    UseItem {
        /// The bag slot.
        bag_slot: u32,
    },
    /// A salvage of one bag item (1733).
    Salvage {
        /// The bag slot.
        bag_slot: u32,
        /// The item instance id.
        instance: [u8; RAW_ID_LEN],
        /// How many of the stack.
        quantity: u32,
    },
    /// The bag stacks to drop (1838).
    DropStacks(Vec<DropEntry>),
    /// A worn item to drop (826).
    DropWorn {
        /// The paperdoll slot.
        slot: u32,
        /// How many.
        quantity: u32,
    },
    /// A worn item that goes into the open container (2950), or an item of it that the player
    /// wears at once (1461).
    WornMove {
        /// The open container.
        container: ContainerRef,
        /// The paperdoll slot.
        slot: u32,
        /// The item.
        instance: [u8; RAW_ID_LEN],
        /// How many.
        quantity: u32,
    },
    /// An item to lock or to unlock (2549).
    Lock {
        /// The item.
        item: ItemRef,
        /// Whether it is locked after the call.
        locked: bool,
    },
    /// A gear score to raise (3008).
    GearScore {
        /// The item.
        item: ItemRef,
        /// The gear score it has.
        from: u16,
        /// The gear score it gets.
        to: u16,
    },
    /// A gem or charm for a perk slot of an item (6983).
    Charm {
        /// The item that takes it.
        target: ItemRef,
        /// The gem or charm.
        charm: ItemRef,
        /// The place of the empty perk in the item's perks.
        perk_index: u32,
    },
    /// An item for gear sets (5579).
    LoadoutItem {
        /// The item.
        item: ItemRef,
        /// The paperdoll slot.
        slot: u32,
        /// The gear sets.
        loadouts: Vec<u8>,
    },
    /// An item that leaves one gear set (5430).
    LoadoutLeave {
        /// The gear set.
        loadout: u8,
        /// The item's owned-items key.
        key: u16,
        /// The paperdoll slot.
        slot: u32,
    },
    /// An item that leaves every gear set (5443): its owned-items key.
    OwnedKey(u16),
    /// A search of the storages for a station (7044).
    StationSearch {
        /// The search id the answer repeats.
        search: [u8; RAW_ID_LEN],
        /// CRC-32 of the station type's lowercase name without its tier digits.
        station: u32,
    },
    /// A skin for a worn slot (5692).
    Skin {
        /// The paperdoll slot.
        slot: u32,
        /// The skin (CRC-32 of its lowercase appearance id).
        skin: u32,
    },
    /// The worn slot whose skin comes off (5693).
    SkinOff(u32),
    /// A worn slot whose skin is hidden or shown (5978).
    SkinHidden {
        /// The paperdoll slot.
        slot: u32,
        /// Whether the skin is hidden.
        hide: bool,
    },
    /// A dye of the worn items (2224).
    Dye {
        /// The slots of the dye screen, each with its colors.
        entries: Vec<DyeEntry>,
        /// The bag slots of the dyes.
        bag_slots: Vec<u32>,
    },
    /// A change of one player of the war roster (2779, 2781, 2782, 1676, 1892): each call takes
    /// the parts it has.
    RosterChange {
        /// The player.
        player: WarPlayer,
        /// Its place.
        place: RosterPlace,
        /// The group it goes to.
        group: u32,
        /// Its new permission.
        permission: u8,
    },
    /// Two players of the war roster that change places (1871).
    RosterSwap {
        /// The first player and its place.
        first: (WarPlayer, RosterPlace),
        /// The second player and its place.
        second: (WarPlayer, RosterPlace),
    },
    /// Whether standby players take a free place of the army (2775).
    Backfill(bool),
    /// The upkeep of a territory (2738).
    Upkeep {
        /// The territory.
        territory: u16,
        /// The cost, hundredths of a coin.
        cost: u64,
    },
    /// The token to spend (5818): its entitlement alias.
    Token(&'static str),
    /// A purchase in the store (898), and the token it gives.
    Purchase {
        /// The purchase.
        purchase: Box<StorePurchase>,
        /// The entitlement alias of the token.
        token: String,
    },
    /// A quest of the journal that starts again (5600): its instance.
    QuestReset(u64),
    /// A quest from a recipe (1814).
    RecipeQuest {
        /// The `RecipeID`, as the table writes it.
        recipe: Vec<u8>,
        /// The chosen ingredients (CRC-32 of the lowercase `ItemID`).
        ingredients: Vec<u32>,
    },
    /// The own pronoun type (4751).
    Pronoun(u8),
    /// A dye of a mount (6026).
    MountDye {
        /// The mount.
        mount: u32,
        /// The color of each channel.
        dye: [u8; DYE_CHANNELS],
    },
    /// The new look of the character (6420).
    Look(PlayerLook),
    /// A salvage of several bag slots (6188).
    SalvageSlots(Vec<u32>),
    /// A salvage of every bag item of one UI item class (6024).
    SalvageClass {
        /// The class (`eItemClass`).
        class: u64,
        /// The rarities it takes, bit `n` for rarity `n`.
        rarities: u8,
    },
    /// The item of a repair (3003).
    RepairItem(ItemRef),
    /// The UI item class of a repair (2079) or of a drop (3938).
    ItemClass(u64),
    /// A screen the bot opens (2617; CRC-32 of its lowercase name). A recorded return to the
    /// game view ([`GAME_VIEW`]) stays as it is.
    Screen(u32),
    /// A cinematic (6606, 6542) or cutscene (6703, 6706), CRC-32 of its lowercase name.
    Scene(u32),
    /// A finished tutorial key prompt (6638; CRC-32 of the lowercase name of its sequence).
    Prompt(u32),
    /// The way out of the tutorial before its end (502): the recorded flag is that of its end.
    SkipTutorial,
    /// The object of a trigger area (560) or of a take of every item (2939), or the plot of a
    /// house call (3712, 3716, 3081, 1998, 2149).
    Object(ObjectRef),
    /// The area the bot left (6416).
    Area {
        /// The area object.
        object: ObjectRef,
        /// Its territory.
        territory: u16,
    },
    /// The territory of an entry or exit (6733, 6734) or of a war signup the bot leaves (2784).
    Territory(u16),
    /// A town board mission (3816): its place in the offer.
    Mission(u8),
    /// A faction mission (3818; CRC-32 of its lowercase id).
    PvpMission(u32),
    /// A town project mission (3819).
    TownProject {
        /// The mission (CRC-32 of its lowercase id).
        mission: u32,
        /// The project (CRC-32 of its lowercase id).
        project: u32,
    },
    /// The pinned quests (1458): their instances of the own objectives state, in order.
    Tracked(Vec<u64>),
    /// The mission handed in at a board (2461) or the quest given up (3836): its instance of the
    /// own objectives state.
    MissionInstance(u64),
    /// A faction (3161).
    Faction(u8),
    /// A shop purchase (3741).
    ShopBuy {
        /// The shop's offer (CRC-32 of its lowercase conversion id).
        conversion: u32,
        /// How many.
        count: u32,
    },
    /// A stack put into (2801) or taken from (2942) the open container.
    MoveStack {
        /// The container named.
        container: ContainerRef,
        /// The stack's instance id.
        instance: [u8; RAW_ID_LEN],
        /// How many.
        quantity: u32,
    },
    /// The stacks of one UI item class put into (2946) or taken from (2945) the open container.
    MoveClass {
        /// The container named.
        container: ContainerRef,
        /// The class (`eItemClass`).
        class: u64,
    },
    /// A trading post search for one item (832).
    MarketSearch {
        /// The item id; empty for any.
        item: Vec<u8>,
        /// The outposts, as the hex digits of their ids.
        outposts: Vec<Vec<u8>>,
        /// The lookup id the answer repeats.
        lookup: [u8; RAW_ID_LEN],
    },
    /// Trading post contracts by id (2975).
    Contracts {
        /// The contract ids.
        ids: Vec<[u8; RAW_ID_LEN]>,
        /// The lookup id the answer repeats.
        lookup: [u8; RAW_ID_LEN],
    },
    /// The own contracts (2556).
    OwnContracts {
        /// The own character.
        participant: Participant,
        /// The lookup id the answer repeats.
        lookup: [u8; RAW_ID_LEN],
    },
    /// A new contract (2972).
    Order {
        /// The order.
        order: CreateOrder,
        /// The request id the answer repeats.
        request: [u8; RAW_ID_LEN],
    },
    /// A completion or a cancel of a contract (2212).
    Deal {
        /// The contract.
        contract: [u8; RAW_ID_LEN],
        /// The request id the answer repeats.
        request: [u8; RAW_ID_LEN],
        /// Its `ContractType`.
        kind: u32,
        /// How many units.
        count: u32,
        /// `nw_messages::contracts::reason`.
        reason: u32,
        /// The item the bot brings or takes.
        item: ShortItemDescriptor,
    },
    /// An unequip (3896).
    Unequip {
        /// The paperdoll slot.
        slot: u32,
        /// The bag slot it goes to; `u32::MAX` for any.
        bag_slot: u32,
        /// How many.
        quantity: u32,
    },
    /// A swap of two worn items (3900).
    Swap {
        /// The two paperdoll slots.
        slots: [u32; 2],
        /// The instance in each.
        instances: [[u8; RAW_ID_LEN]; 2],
    },
    /// A loadout to put on (5442), save (5542) or empty (5427).
    Loadout(u8),
    /// A new loadout name (5487).
    LoadoutName {
        /// The loadout.
        loadout: u8,
        /// The name.
        name: String,
    },
    /// The ability table a mastery reset names (186): its place in the own ability state.
    AbilityTable(u16),
    /// A territory standing point (4040).
    StandingPoint {
        /// The territory standing (CRC-32 of its lowercase id).
        standing: u32,
        /// The bonus (CRC-32 of its lowercase id).
        point: u32,
    },
    /// A camp skin (742).
    CampSkin(u32),
    /// A structure placement (2236): a camp, or the structure of an item in a quick slot.
    Structure {
        /// The place, metres.
        place: [f32; 3],
        /// The rotation.
        rotation: [f32; 4],
        /// The camp skin, or the item (CRC-32 of its lowercase id).
        what: u32,
        /// The quick slot of the item (11 of 11 retail item placements: the slot of the 3895
        /// before it); `None` for a camp, whose number stays as recorded.
        slot: Option<u32>,
        /// The own player's entity id (`ClientAddEntryMsg::entry_id`): the first id of the body.
        /// The second one is the header with its halves swapped (22 of 22 retail bodies).
        own_id: [u8; RAW_ID_LEN],
    },
    /// A bait (2309; CRC-32 of its lowercase item id).
    Bait(u32),
    /// The song of a performance (4867; CRC-32 of its lowercase id).
    Song(u32),
    /// The sheet of a performance (4879; CRC-32 of its lowercase id).
    Sheet(u32),
    /// The length of the song, seconds (4865).
    SongLength(f32),
    /// One played note (4892).
    Note {
        /// The note of the sheet.
        note: u32,
        /// The key.
        key: u8,
        /// When, seconds into the song.
        time_s: f32,
    },
    /// The reward of a performance (5022).
    SongReward(u32),
    /// A mount (5619; CRC-32 of its lowercase id).
    Mount(u32),
    /// The title to show (2474; CRC-32 of its lowercase id).
    Title(u32),
    /// A new mount name (5972).
    MountName {
        /// The mount.
        mount: u32,
        /// The name.
        name: String,
    },
    /// A new piece of furniture (3277).
    PlaceFurniture {
        /// The client index of the item, as in the bag.
        item: u32,
        /// Where it goes, in the home's frame.
        placement: ItemPlacement,
    },
    /// A placed piece of furniture and its new place (3723).
    MoveFurniture {
        /// Its item index.
        index: u16,
        /// Where it goes, in the home's frame.
        placement: ItemPlacement,
    },
    /// The item index of a placed piece of furniture: to pick up (1435), to use (3730).
    Furniture(u16),
    /// The settlement, shrine, outpost or inn of a fast travel (3713).
    Landmark(LandmarkRef),
    /// The map marker (2728), metres.
    Place([f32; 3]),
    /// The stacks of a trade offer (1437).
    TradeItems(Vec<OfferedStack>),
    /// The coins of a trade offer (122).
    Coins(u64),
    /// A match to accept (5741).
    Match(String),
    /// A page of the war signup list (2767).
    Page(u32),
    /// A square of a season card (5645).
    CardSquare {
        /// The card.
        card: u32,
        /// The square.
        square: [u8; SQUARE_LEN],
    },
    /// A season reward (5611).
    SeasonReward(u64),
    /// A reward of the player-against-player track (4932).
    TrackReward {
        /// The reward slot.
        slot: u8,
        /// The item (CRC-32 of its lowercase id).
        item: u32,
        /// Its cost.
        cost: u32,
    },
    /// The aim, the shot or the trigger of a turret in use (4273, 4274, 4145): the time in the
    /// call is the server clock when the message goes out.
    Turret {
        /// The turret, with the facet target of its `TurretComponent`.
        turret: ObjectRef,
        /// The yaw from the turret's facing, radians.
        yaw: f32,
        /// The pitch, radians; negative looks down.
        pitch: f32,
        /// The bot's server clock.
        clock: SyncedClock,
        /// The bot's frame time, seconds (4145 only).
        frame_s: f32,
        /// The number of the shot (4274 only): 1 for each shot of a cannon, 1 to 4 and again 1 of
        /// a ballista (Observed: 34 of 34 retail shots; the name of the field is Unknown).
        shot: u8,
    },
    /// A weapon that a defender builds in the place of a structure of its fort (2646).
    SiegeBuild {
        /// The structure, with the facet target of its `DefensiveStructureInteractionComponent`.
        structure: ObjectRef,
        /// The weapon (`turrets::siege_weapon`).
        weapon: u32,
    },
    /// A company, group, raid, group finder, ping or chat (1291) call: every argument is the bot's own.
    Social(SocialCall),
}

/// The bot's choices for one play of a recipe ([`crate::body::Body::play`]): the object its
/// interaction frames name, its value of each [`Need::Own`] message by type, and the types it
/// leaves out (a talk that only hands in sends no accept), the emote of its emote frames, and the
/// target of its lock frames.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    /// The object the interaction frames name (mask bit 8).
    pub interaction: Option<Bit8>,
    /// The bot's value of each message type.
    pub fills: Vec<(u64, Fill)>,
    /// The message types that do not go out.
    pub left_out: Vec<u64>,
    /// The emote the emote frames name (CRC-32 of its lowercase `UniqueTagID`).
    pub emote: Option<u32>,
    /// The raw id of the target the new lock frames name.
    pub lock: Option<[u8; RAW_ID_LEN]>,
}

impl Choices {
    /// The bot's value for a message of type `type_index`.
    pub fn fill(&self, type_index: u64) -> Option<&Fill> {
        self.fills
            .iter()
            .find(|(filled, _)| *filled == type_index)
            .map(|(_, fill)| fill)
    }

    /// Whether a message of type `type_index` goes out.
    pub fn sends(&self, type_index: u64) -> bool {
        !self.left_out.contains(&type_index)
    }
}

/// The call families [`rewritten`] knows.
const READER_COUNT: usize = 32;

/// Every fill holds places, angles and lengths the bot worked out, never a NaN.
impl Eq for Fill {}

impl Fill {
    /// The body `body` of message `type_index` with this value in its field.
    fn apply(&self, type_index: u64, body: &[u8]) -> Result<Vec<u8>, SendError> {
        rewritten(type_index, body, Some(self)).ok_or(SendError::Fill { type_index })?
    }
}

/// One family of client calls that `nw-messages` reads and writes back.
trait ClientCall: Sized {
    /// The call in `body` when `type_index` is one of the family; `None` otherwise.
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>>;
    /// The body bytes.
    fn written(&self) -> Result<Vec<u8>, MessageError>;
    /// Puts the bot's value in its field; `false` when the call has no field for it.
    fn put(&mut self, _fill: &Fill) -> bool {
        false
    }
}

/// The body `body` read as a `C` and written again, with the value of `fill` in its field when
/// given; `None` when `type_index` is not a `C`.
fn rewritten_as<C: ClientCall>(
    type_index: u64,
    body: &[u8],
    fill: Option<&Fill>,
) -> Option<Result<Vec<u8>, SendError>> {
    let failed = |error: MessageError| SendError::Rewrite(error.to_string());
    let mut call = match C::read(type_index, body)? {
        Ok(call) => call,
        Err(error) => return Some(Err(failed(error))),
    };
    if fill.is_some_and(|fill| !call.put(fill)) {
        return Some(Err(SendError::Fill { type_index }));
    }
    Some(call.written().map_err(failed))
}

/// The body `body` of message `type_index` read and written again by the reader of its family,
/// with the value of `fill` in its field when given; `None` when no reader knows the type.
fn rewritten(
    type_index: u64,
    body: &[u8],
    fill: Option<&Fill>,
) -> Option<Result<Vec<u8>, SendError>> {
    type Reader = fn(u64, &[u8], Option<&Fill>) -> Option<Result<Vec<u8>, SendError>>;
    const READERS: [Reader; READER_COUNT] = [
        rewritten_as::<ConversationClientMsg>,
        rewritten_as::<ObjectiveInteractorClientMsg>,
        rewritten_as::<ArenaClientMsg>,
        rewritten_as::<PointsClientMsg>,
        rewritten_as::<EconomyCall>,
        rewritten_as::<LookupRequest>,
        rewritten_as::<ItemCallMsg>,
        rewritten_as::<ItemRepairMsg>,
        rewritten_as::<ClientFacetMsg>,
        rewritten_as::<ClientOptionMsg>,
        rewritten_as::<TravelClientMsg>,
        rewritten_as::<WarSignupClientMsg>,
        rewritten_as::<WarClientMsg>,
        rewritten_as::<TurretClientMsg>,
        rewritten_as::<BuildDefensiveStructureMsg>,
        rewritten_as::<MountClientMsg>,
        rewritten_as::<GameModeClientMsg>,
        rewritten_as::<FishingClientMsg>,
        rewritten_as::<MusicClientMsg>,
        rewritten_as::<(FacetHeader, SocialCall)>,
        rewritten_as::<RequestRespawnMsg>,
        rewritten_as::<TitleRequest>,
        rewritten_as::<SetTitleRequest>,
        rewritten_as::<SetPronounRequest>,
        rewritten_as::<SetChattingStateRequest>,
        rewritten_as::<MetaAchievementRequest>,
        rewritten_as::<HeaderCall>,
        rewritten_as::<QuestCall>,
        rewritten_as::<SetBackfillMsg>,
        rewritten_as::<PayUpkeepCostMsg>,
        rewritten_as::<TransmogClientMsg>,
        rewritten_as::<SpreadshotRequestMsg>,
    ];
    READERS.iter().find_map(|read| read(type_index, body, fill))
}

impl ClientCall for ConversationClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Topic(value), Self::RequestTopic { topic, .. }) => *topic = *value,
            (Fill::Topic(value), Self::FinishedTopics { topics, .. }) => *topics = vec![*value],
            _ => return false,
        }
        true
    }
}

impl ClientCall for ObjectiveInteractorClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Mission(value), Self::SelectObjective { index, .. }) => *index = *value,
            (Fill::PvpMission(value), Self::SelectPvpMission { mission, .. }) => *mission = *value,
            (
                Fill::TownProject {
                    mission: value,
                    project: of,
                },
                Self::SelectCommunityGoal {
                    mission, project, ..
                },
            ) => {
                *mission = *value;
                *project = *of;
            }
            (Fill::MissionInstance(value), Self::CompleteObjective { instance, .. }) => {
                *instance = *value
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for ArenaClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::GameMode(value), Self::RequestRemoteInteract { game_mode, .. }) => {
                *game_mode = *value
            }
            (Fill::MutationDifficulty(value), Self::RequestRemoteEnterDungeon { flag, .. }) => {
                *flag = *value
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for PointsClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (
                Fill::Point {
                    pool: of,
                    point: value,
                },
                Self::AssignPoolPoints { pool, point, .. },
            ) => {
                *pool = *of;
                *point = *value;
            }
            (
                Fill::Mapped {
                    table: of,
                    slot: at,
                    ability: value,
                },
                Self::ChangeMappedAbility {
                    table,
                    slot,
                    ability,
                    ..
                },
            ) => {
                *table = *of;
                *slot = *at;
                *ability = *value;
            }
            (
                Fill::Attributes {
                    attributes: wanted,
                    points: spent,
                },
                Self::SpendAttributePoints {
                    attributes, points, ..
                },
            ) => {
                attributes.clone_from(wanted);
                points.clone_from(spent);
            }
            (
                Fill::StandingPoint {
                    standing: of,
                    point: value,
                },
                Self::SpendTerritoryStandingPoint {
                    standing, point, ..
                },
            ) => {
                *standing = *of;
                *point = *value;
            }
            (Fill::AbilityTable(value), Self::MasteryTreeRespec { table, .. }) => *table = *value,
            _ => return false,
        }
        true
    }
}

impl ClientCall for EconomyCall {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Character(character), Self::Invite(InviteCall::Send { target, .. })) => {
                *target = character.clone().into_bytes();
            }
            (
                Fill::InviteOption {
                    activity: of,
                    enabled: state,
                },
                Self::Invite(InviteCall::OptionChanged {
                    activity, enabled, ..
                }),
            ) => {
                *activity = *of;
                *enabled = *state;
            }
            (Fill::ShopBuy { conversion, count }, Self::Shop(call)) => {
                call.conversion = *conversion;
                call.count = *count;
            }
            (Fill::TradeItems(offered), Self::Trade(TradeCall::UpdateItems { stacks, .. })) => {
                stacks.clone_from(offered)
            }
            (Fill::Coins(value), Self::Trade(TradeCall::UpdateCoin { coin, .. })) => *coin = *value,
            (
                Fill::Order {
                    order: wanted,
                    request: id,
                },
                Self::Contract(ContractCall::Create { order, request, .. }),
            ) => {
                order.clone_from(wanted);
                *request = *id;
            }
            (
                Fill::Deal {
                    contract: named,
                    request: id,
                    kind: of,
                    count: units,
                    reason: why,
                    item: brought,
                },
                Self::Contract(ContractCall::Complete {
                    contract,
                    request,
                    kind,
                    count,
                    reason,
                    item,
                    ..
                }),
            ) => {
                *contract = *named;
                *request = *id;
                *kind = *of;
                *count = *units;
                *reason = *why;
                item.clone_from(brought);
            }
            (
                Fill::Contracts {
                    ids: named,
                    lookup: id,
                },
                Self::Contract(ContractCall::Lookup { ids, lookup, .. }),
            ) => {
                ids.clone_from(named);
                *lookup = *id;
            }
            (
                Fill::MarketSearch {
                    item,
                    outposts,
                    lookup: id,
                },
                Self::Contract(ContractCall::Search { query, lookup, .. }),
            ) => {
                query.item.clone_from(item);
                query.outposts.clone_from(outposts);
                *lookup = *id;
            }
            (
                Fill::CardSquare {
                    card: of,
                    square: value,
                },
                Self::Seasons(SeasonsCall::StampSquare { card, square, .. }),
            ) => {
                *card = *of;
                *square = *value;
            }
            (Fill::SeasonReward(value), Self::Seasons(SeasonsCall::Redeem { reward, .. })) => {
                *reward = *value
            }
            (
                Fill::TrackReward {
                    slot: at,
                    item: value,
                    cost: price,
                },
                Self::Store(StoreCall::PurchaseReward {
                    slot, item, cost, ..
                }),
            ) => {
                *slot = *at;
                *item = *value;
                *cost = *price;
            }
            (Fill::Token(value), Self::Store(StoreCall::TokenDebit { entitlement, .. })) => {
                *entitlement = value.as_bytes().to_vec();
            }
            (
                Fill::Purchase { purchase, .. },
                Self::Store(StoreCall::Purchase { purchase: own, .. }),
            ) => {
                own.clone_from(purchase);
            }
            (Fill::Look(value), Self::Store(StoreCall::AppearanceChange(request))) => {
                request.look = *value;
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for LookupRequest {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (
                Fill::OwnContracts {
                    participant: own,
                    lookup: id,
                },
                Self::Contracts { query, lookup, .. },
            ) => {
                query.participant = *own;
                *lookup = *id;
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for ItemCallMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::UseItem { bag_slot: at }, Self::UseItem { bag_slot, .. }) => *bag_slot = *at,
            (Fill::DropStacks(stacks), Self::DropInventoryItems { entries, .. }) => {
                entries.clone_from(stacks);
            }
            (Fill::ItemClass(value), Self::DropItemsByClass { class, .. }) => *class = *value,
            (
                Fill::DropWorn {
                    slot: at,
                    quantity: units,
                },
                Self::DropPaperdollItem { slot, quantity, .. },
            ) => {
                *slot = *at;
                *quantity = *units;
            }
            (
                Fill::Lock {
                    item: of,
                    locked: state,
                },
                Self::SetLockState { item, locked, .. },
            ) => {
                *item = *of;
                *locked = *state;
            }
            (
                Fill::Charm {
                    target: of,
                    charm: gem,
                    perk_index: at,
                },
                Self::SlotItemWithCharm {
                    target,
                    charm,
                    perk_index,
                    ..
                },
            ) => {
                *target = *of;
                *charm = *gem;
                *perk_index = *at;
            }
            (
                Fill::LoadoutItem {
                    item: of,
                    slot: at,
                    loadouts: sets,
                },
                Self::AddItemToLoadouts {
                    item,
                    slot,
                    loadouts,
                    ..
                },
            ) => {
                *item = *of;
                *slot = *at;
                loadouts.clone_from(sets);
            }
            (
                Fill::LoadoutLeave {
                    loadout: set,
                    key: of,
                    slot: at,
                },
                Self::RemoveItemFromLoadout {
                    loadout, key, slot, ..
                },
            ) => {
                *loadout = *set;
                *key = *of;
                *slot = *at;
            }
            (
                Fill::WornMove {
                    container: at,
                    slot: worn,
                    instance: id,
                    quantity: units,
                },
                Self::TradeEquipItem {
                    container,
                    slot,
                    instance,
                    quantity,
                    ..
                }
                | Self::TradeUnequipItem {
                    container,
                    slot,
                    instance,
                    quantity,
                    ..
                },
            ) => {
                *container = *at;
                *slot = *worn;
                *instance = *id;
                *quantity = *units;
            }
            (Fill::OwnedKey(value), Self::RemoveItemFromAllLoadouts { key, .. }) => *key = *value,
            (
                Fill::StationSearch {
                    search: id,
                    station: kind,
                },
                Self::SearchStorage {
                    search, station, ..
                },
            ) => {
                *search = *id;
                *station = *kind;
            }
            (Fill::Storage(value), Self::UpdateStorageSession { storage, .. }) => *storage = *value,
            (
                Fill::MoveStack {
                    container: of,
                    instance: stack,
                    quantity: units,
                },
                Self::GiveItem {
                    container,
                    instance,
                    quantity,
                    ..
                }
                | Self::TakeItem {
                    container,
                    instance,
                    quantity,
                    ..
                },
            ) => {
                *container = *of;
                *instance = *stack;
                *quantity = *units;
            }
            (
                Fill::MoveClass {
                    container: of,
                    class: value,
                },
                Self::GiveItemsByClass {
                    container, class, ..
                }
                | Self::TakeItemsByClass {
                    container, class, ..
                },
            ) => {
                *container = *of;
                *class = *value;
            }
            (
                Fill::Loadout(value),
                Self::SwitchToLoadout { loadout, .. }
                | Self::SavePaperdollToLoadout { loadout, .. }
                | Self::RemoveAllItemsFromLoadout { loadout, .. },
            ) => *loadout = *value,
            (
                Fill::LoadoutName {
                    loadout: of,
                    name: text,
                },
                Self::RenameLoadout { loadout, name, .. },
            ) => {
                *loadout = *of;
                *name = text.clone().into_bytes();
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for ItemRepairMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::RepairItem(value), Self::InitiateRepair { item, .. }) => *item = *value,
            (
                Fill::GearScore {
                    item: of,
                    from: has,
                    to: gets,
                },
                Self::UpgradeGearScore { item, from, to, .. },
            ) => {
                *item = *of;
                *from = *has;
                *to = *gets;
            }
            (Fill::ItemClass(value), Self::RepairAllItemClass { item_class, .. }) => {
                *item_class = *value
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for ClientFacetMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (
                Fill::Equip {
                    bag_slot: from,
                    equip_slot: to,
                    quantity: units,
                    instance: item,
                },
                Self::EquipItem {
                    bag_slot,
                    equip_slot,
                    quantity,
                    instance,
                    ..
                },
            ) => {
                *bag_slot = *from;
                *equip_slot = *to;
                *quantity = *units;
                *instance = *item;
            }
            (
                Fill::Unequip {
                    slot: from,
                    bag_slot: to,
                    quantity: units,
                },
                Self::UnequipItem {
                    slot,
                    bag_slot,
                    quantity,
                    ..
                },
            ) => {
                *slot = *from;
                *bag_slot = *to;
                *quantity = *units;
            }
            (
                Fill::Swap { slots, instances },
                Self::SwapItems {
                    slot_a,
                    slot_b,
                    instance_a,
                    instance_b,
                    ..
                },
            ) => {
                [*slot_a, *slot_b] = *slots;
                [*instance_a, *instance_b] = *instances;
            }
            (Fill::Storage(value), Self::SetReplicateStorage { storage, .. }) => *storage = *value,
            (
                Fill::InteractionEnd {
                    target: object,
                    target_entity: facet,
                    interaction: id,
                },
                Self::CancelInteraction {
                    target,
                    target_entity,
                    interaction,
                    ..
                },
            ) => {
                *target = *object;
                *target_entity = *facet;
                *interaction = *id;
            }
            (
                Fill::Objective(value),
                Self::AcceptObjective { objective, .. } | Self::CompleteObjective { objective, .. },
            ) => *objective = *value,
            (
                Fill::Craft {
                    recipe: wanted,
                    quantity: crafts,
                    fee: coins,
                    gear_score: score,
                    ingredients: taken,
                },
                Self::SetCraftingDetails {
                    recipe,
                    quantity,
                    fee,
                    gear_score,
                    perk_items,
                    ingredients,
                    ..
                },
            ) => {
                *recipe = *wanted;
                *quantity = *crafts;
                *fee = *coins;
                *gear_score = *score;
                perk_items.clear();
                ingredients.clone_from(taken);
            }
            (
                Fill::Salvage {
                    bag_slot: at,
                    instance: item,
                    quantity: units,
                },
                Self::InitiateSalvage {
                    bag_slot,
                    instance,
                    quantity,
                    ..
                },
            ) => {
                *bag_slot = *at;
                *instance = *item;
                *quantity = *units;
            }
            (Fill::SalvageSlots(slots), Self::SalvageItems { bag_slots, .. }) => {
                bag_slots.clone_from(slots)
            }
            (
                Fill::SalvageClass {
                    class: value,
                    rarities: taken,
                },
                Self::SalvageByClass {
                    class, rarities, ..
                },
            ) => {
                *class = *value;
                *rarities = *taken;
            }
            (Fill::Screen(value), Self::UiScreenOpened { screen, .. }) => {
                if *screen != GAME_VIEW {
                    *screen = *value;
                }
            }
            (
                Fill::Scene(value),
                Self::CinematicStarted {
                    cinematic: scene, ..
                }
                | Self::CinematicEnded {
                    cinematic: scene, ..
                }
                | Self::RequestCutscene {
                    cutscene: scene, ..
                }
                | Self::CutsceneStarted {
                    cutscene: scene, ..
                },
            ) => *scene = *value,
            (Fill::Prompt(value), Self::QteCompleted { sequence, .. }) => *sequence = *value,
            (Fill::SkipTutorial, Self::ReturnToMainWorld { flag, .. }) => *flag = SKIPS_TUTORIAL,
            (
                Fill::Object(of),
                Self::TriggerAreaPassthrough {
                    entity: id,
                    entity_facet: entity,
                    extra: target,
                    ..
                }
                | Self::TakeAllItems {
                    container: id,
                    container_entity: entity,
                    extra: target,
                    ..
                },
            ) => {
                *id = of.id;
                *entity = of.entity;
                *target = of.target;
            }
            (
                Fill::Area {
                    object,
                    territory: value,
                },
                Self::TerritoryExited {
                    area,
                    area_entity,
                    extra,
                    territory,
                    ..
                },
            ) => {
                *area = object.id;
                *area_entity = object.entity;
                *extra = object.target;
                *territory = *value;
            }
            (
                Fill::Territory(value),
                Self::EnteredTerritoryFallback { territory, .. }
                | Self::ExitedTerritoryFallback { territory, .. },
            ) => *territory = *value,
            (Fill::Tracked(value), Self::UpdateTrackedObjectives { objectives, .. }) => {
                objectives.clone_from(value)
            }
            (Fill::Faction(value), Self::SetFaction { faction, .. }) => *faction = *value,
            (Fill::MissionInstance(value), Self::AbandonObjective { instance, .. }) => {
                *instance = *value;
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for ClientOptionMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }
}

impl ClientCall for TravelClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Place(value), Self::SetWaypoint { position, .. }) => *position = *value,
            (Fill::Landmark(value), Self::FastTravelLandmark { landmark, .. }) => {
                *landmark = *value
            }
            (Fill::CampSkin(value), Self::SetCampSkin { skin, .. }) => *skin = *value,
            (
                Fill::Structure {
                    place,
                    rotation,
                    what,
                    slot,
                    own_id,
                },
                Self::PlaceStructure { header, placement },
            ) => {
                placement.position = *place;
                placement.rotation = *rotation;
                placement.skin = *what;
                placement.value = slot.unwrap_or(placement.value);
                placement.structure = *own_id;
                let (entity, target) = placement.owner.split_at_mut(size_of::<u64>());
                entity.copy_from_slice(&header.entity.to_be_bytes());
                target.copy_from_slice(&header.target.to_be_bytes());
            }
            (
                Fill::Object(of),
                Self::ExitPlot { plot, .. }
                | Self::FastTravelHome { plot, .. }
                | Self::ResetCooldown { plot, .. }
                | Self::PayTaxes { plot, .. }
                | Self::TaxesDue { plot, .. },
            ) => {
                plot.id = of.id;
                plot.facet = of.entity;
                plot.extra = of.target;
            }
            (Fill::Object(of), Self::EnterPlot { id, facet, .. }) => {
                *id = of.id;
                *facet = of.entity;
            }
            (
                Fill::PlaceFurniture {
                    item: value,
                    placement: to,
                },
                Self::PlaceItem {
                    item, placement, ..
                },
            ) => {
                *item = *value;
                *placement = *to;
            }
            (
                Fill::MoveFurniture {
                    index: value,
                    placement: to,
                },
                Self::MoveItem {
                    index, placement, ..
                },
            ) => {
                *index = *value;
                *placement = *to;
            }
            (
                Fill::Furniture(value),
                Self::RemoveItem { index, .. } | Self::InteractHousingItem { index, .. },
            ) => *index = *value,
            _ => return false,
        }
        true
    }
}

impl ClientCall for WarSignupClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Territory(value), Self::RequestLeave { territory, .. }) => *territory = *value,
            (
                Fill::WarSide {
                    side: of,
                    territory: value,
                },
                Self::RequestSignup {
                    side, territory, ..
                },
            ) => {
                *side = *of;
                *territory = *value;
            }
            (Fill::Page(value), Self::RequestSignupList { page, .. }) => *page = *value,
            (
                Fill::RosterChange {
                    player: of,
                    group: to,
                    ..
                },
                Self::AddToRoster { player, group, .. },
            ) => {
                player.clone_from(of);
                *group = *to;
            }
            (
                Fill::RosterChange {
                    player: of,
                    place: at,
                    ..
                },
                Self::RemoveFromRoster { player, place, .. },
            ) => {
                player.clone_from(of);
                *place = *at;
            }
            (
                Fill::RosterChange {
                    player: of,
                    place: at,
                    permission: right,
                    ..
                },
                Self::SetPermissions {
                    player,
                    place,
                    permission,
                    ..
                },
            ) => {
                player.clone_from(of);
                *place = *at;
                *permission = *right;
            }
            (
                Fill::RosterChange {
                    player: of,
                    place: at,
                    group: to,
                    ..
                },
                Self::MovePlayer {
                    player,
                    place,
                    group,
                    ..
                },
            ) => {
                player.clone_from(of);
                *place = *at;
                *group = *to;
            }
            (Fill::RosterChange { player: of, .. }, Self::KickPlayer { player, .. }) => {
                player.clone_from(of);
            }
            (
                Fill::RosterSwap {
                    first: one,
                    second: other,
                },
                Self::SwapPlayers { first, second, .. },
            ) => {
                first.clone_from(one);
                second.clone_from(other);
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for SpreadshotRequestMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        (type_index == Self::TYPE_INDEX).then(|| Self::decode(body))
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        let Fill::SpreadShot(shot) = fill else {
            return false;
        };
        self.frame = shot.frame;
        [_, self.seed] = shot.frame.to_be_bytes();
        self.origin = shot.origin;
        self.direction = shot.direction;
        self.pellets.clone_from(&shot.pellets);
        self.hits.clone_from(&shot.hits);
        self.times.clone_from(&shot.times);
        true
    }
}

impl ClientCall for PayUpkeepCostMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        let Fill::Upkeep { territory, cost } = fill else {
            return false;
        };
        self.territory = *territory;
        self.cost = *cost;
        true
    }
}

impl ClientCall for SetBackfillMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        let Fill::Backfill(value) = fill else {
            return false;
        };
        self.on = *value;
        true
    }
}

impl ClientCall for WarClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }
}

impl ClientCall for TurretClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        let Fill::Turret {
            turret,
            yaw,
            pitch,
            clock,
            frame_s: frame,
            shot,
        } = fill
        else {
            return false;
        };
        let bot_aim = TurretAim {
            turret: gde_ref_of(turret.id, turret.entity),
            turret_facet: turret.target,
            time_ns: clock.now_ns(),
            yaw: *yaw,
            pitch: *pitch,
        };
        match self {
            Self::Input { aim, .. } => *aim = bot_aim,
            Self::FireProjectile { aim, tail, .. } => {
                *aim = bot_aim;
                let [_, number] = tail;
                *number = *shot;
            }
            Self::RepeaterInput { aim, frame_s, .. } => {
                *aim = bot_aim;
                *frame_s = *frame;
            }
        }
        true
    }
}

impl ClientCall for BuildDefensiveStructureMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        let Fill::SiegeBuild { structure, weapon } = fill else {
            return false;
        };
        self.structure = gde_ref_of(structure.id, structure.entity);
        self.facet = structure.target;
        self.choice = *weapon;
        true
    }
}

impl ClientCall for MountClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Mount(value), Self::ChangeMount { mount_id, .. }) => *mount_id = *value,
            (
                Fill::MountDye {
                    mount: of,
                    dye: colors,
                },
                Self::MountDye { mount_id, dye, .. },
            ) => {
                *mount_id = *of;
                *dye = *colors;
            }
            (
                Fill::MountName {
                    mount: of,
                    name: text,
                },
                Self::RenameMount { mount_id, name, .. },
            ) => {
                *mount_id = *of;
                *name = text.clone().into_bytes();
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for GameModeClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Object(of), Self::LeaveGameMode { first, second, .. }) => {
                *first = of.id;
                let (entity, target) = second.split_at_mut(size_of::<u64>());
                entity.copy_from_slice(&of.entity.to_be_bytes());
                target.copy_from_slice(&of.target.to_be_bytes());
            }
            (Fill::QueueAsGroup(group), Self::JoinQueueForActivities { activities, .. }) => {
                for activity in activities {
                    // `CATACOMBS6` 1790419943030 ms: a group joins the catacombs with 1 too
                    if activity.activity != CATACOMBS_ACTIVITY {
                        activity.extra = u16::from(!*group);
                    }
                    activity.flag = u8::from(*group);
                }
            }
            // `OnRandomButton`: the second value is whether the player is in a group
            (Fill::QueueAsGroup(group), Self::JoinQueueForRandomActivities { difficulty, .. }) => {
                *difficulty = u8::from(*group);
            }
            (Fill::Match(value), Self::AcceptMatch { match_id, .. }) => match_id.clone_from(value),
            (
                Fill::GameMode(value),
                Self::SetReadiedUpStatus { game_mode, .. }
                | Self::LeaveQueueForGameMode { game_mode, .. },
            ) => *game_mode = *value,
            _ => return false,
        }
        true
    }
}

impl ClientCall for FishingClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Bait(value), Self::ApplyBait { bait, .. }) => *bait = *value,
            _ => return false,
        }
        true
    }
}

impl ClientCall for MusicClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Song(value), Self::SetSong { song, .. }) => *song = *value,
            (Fill::Sheet(value), Self::SetSheet { sheet, .. }) => *sheet = *value,
            (Fill::SongLength(value), Self::StartPerformance { duration_s, .. }) => {
                *duration_s = *value
            }
            (
                Fill::Note {
                    note: of,
                    key: press,
                    time_s: at,
                },
                Self::ValidateInput {
                    note, key, time_s, ..
                },
            ) => {
                *note = *of;
                *key = *press;
                *time_s = *at;
            }
            (Fill::SongReward(value), Self::SetReward { reward, .. }) => *reward = *value,
            _ => return false,
        }
        true
    }
}

impl ClientCall for (FacetHeader, SocialCall) {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        SocialCall::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.1.encode(self.0)
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, &mut self.1) {
            (
                Fill::Character(value),
                SocialCall::Group(
                    GroupCall::Invite { character, .. } | GroupCall::RemoveRaidMember { character },
                )
                | SocialCall::Guild(
                    GuildCall::Invite { character } | GuildCall::RemoveMember { character },
                )
                | SocialCall::Groups(GroupsCall::AddFinderMember { character, .. }),
            ) => character.clone_from(value),
            (Fill::GroupInvite(value), SocialCall::Group(GroupCall::Reply { invite, .. })) => {
                *invite = *value;
            }
            (Fill::Social(call), own) if call.type_index() == own.type_index() => {
                own.clone_from(call);
            }
            _ => return false,
        }
        true
    }
}

impl ClientCall for RequestRespawnMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        (type_index == Self::TYPE_INDEX).then(|| Self::decode(body))
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }
}

impl ClientCall for TitleRequest {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }
}

impl ClientCall for SetTitleRequest {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        let Fill::Title(value) = fill else {
            return false;
        };
        self.title = *value;
        true
    }
}

impl ClientCall for SetPronounRequest {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }

    fn put(&mut self, fill: &Fill) -> bool {
        let Fill::Pronoun(value) = fill else {
            return false;
        };
        self.pronoun = *value;
        true
    }
}

impl ClientCall for SetChattingStateRequest {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }
}

impl ClientCall for QuestCall {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::QuestReset(value), Self::Reset { instance, .. }) => *instance = *value,
            (
                Fill::RecipeQuest {
                    recipe: of,
                    ingredients: chosen,
                },
                Self::FromRecipe {
                    recipe,
                    ingredients,
                    ..
                },
            ) => {
                recipe.clone_from(of);
                ingredients.clone_from(chosen);
            }
            _ => return false,
        }
        true
    }
}

/// A call whose body is the header alone.
struct HeaderCall(FacetHeader);

impl ClientCall for HeaderCall {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        /// The client asks for the achievements whose reward waits (Observed: the target of the
        /// achievements component and nothing after it, 5 retail characters).
        const PENDING_ACHIEVEMENTS_TYPE_INDEX: u64 = 843;
        if type_index != PENDING_ACHIEVEMENTS_TYPE_INDEX {
            return None;
        }
        let mut reader = Reader::new(body);
        let header = FacetHeader::read(&mut reader);
        Some(header.and_then(|header| reader.finish().map(|()| Self(header))))
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        self.0.write(&mut writer);
        Ok(writer.finish())
    }
}

impl ClientCall for MetaAchievementRequest {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        Ok(self.encode())
    }
}

impl ClientCall for TransmogClientMsg {
    fn read(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        Self::decode(type_index, body)
    }

    fn written(&self) -> Result<Vec<u8>, MessageError> {
        self.encode()
    }

    fn put(&mut self, fill: &Fill) -> bool {
        match (fill, self) {
            (Fill::Skin { slot: at, skin: of }, Self::EnableItemSkin { slot, skin, .. }) => {
                *slot = *at;
                *skin = *of;
            }
            (Fill::SkinOff(at), Self::DisableItemSkin { slot, .. }) => *slot = *at,
            (
                Fill::SkinHidden {
                    slot: at,
                    hide: state,
                },
                Self::SetHidingSkinOnSlot { slot, hide, .. },
            ) => {
                *slot = *at;
                *hide = *state;
            }
            (
                Fill::Dye {
                    entries: slots,
                    bag_slots: dyes,
                },
                Self::PaperdollDye {
                    entries, bag_slots, ..
                },
            ) => {
                entries.clone_from(slots);
                bag_slots.clone_from(dyes);
            }
            _ => return false,
        }
        true
    }
}

impl Prepared {
    /// This message with the bot's values of `known` in its field; `None` while the bot does
    /// not know what it [`Need`]s.
    pub fn filled(&self, known: &Known) -> Option<Self> {
        let fill = match self.need {
            None => None,
            Some(Need::PartnerCharacter) => Some(Fill::Character(known.partner_character.clone()?)),
            Some(Need::GroupInvite) => Some(Fill::GroupInvite(known.group_invite?)),
            Some(Need::GenericInvite) => known.generic_invite.then_some(None)?,
            Some(Need::Own) => return None,
        };
        Some(Self {
            fill,
            ..self.clone()
        })
    }

    /// This message with the bot's own value `fill` in its field ([`Need::Own`]).
    #[must_use]
    pub fn with_fill(&self, fill: Fill) -> Self {
        Self {
            fill: Some(fill),
            ..self.clone()
        }
    }

    /// This message as it goes out in the frame `view`: a planned shot is fired at what `world`
    /// shows now.
    #[must_use]
    pub fn in_frame(self, view: View, world: &World) -> Self {
        match &self.fill {
            Some(Fill::ShotPlan(plan)) => {
                self.with_fill(Fill::SpreadShot(Box::new(plan.fire(view, world))))
            }
            _ => self,
        }
    }

    /// Sends the message as `own_entity` on `client`.
    ///
    /// # Errors
    ///
    /// Returns [`SendError`] when the rewrite or the send fails, or the message names the
    /// other player and was not [`Prepared::filled`].
    pub fn send(&self, client: &mut RepClient, own_entity: u64) -> Result<(), SendError> {
        let payload = rewrite_own_entity(
            &self.payload,
            Identity {
                from: self.retail_entity,
                to: own_entity,
            },
        )
        .map_err(|error| SendError::Rewrite(error.to_string()))?;
        let made = match self.known {
            FieldsKnown::Catalog(call) => Some(call),
            FieldsKnown::Recorded | FieldsKnown::Decoded => None,
        };
        match (&self.fill, self.need) {
            (None, None | Some(Need::GenericInvite)) if made.is_none() => {
                return Ok(client.send_raw(self.channel, self.reliable, &payload)?);
            }
            (None, Some(need)) => return Err(SendError::Unfilled(need)),
            _ => {}
        }
        let (mut type_index, mut body) =
            client_message(&payload).map_err(|error| SendError::Rewrite(error.to_string()))?;
        if let Some(call) = made {
            body = made_body(call, &body)?;
            type_index = call.type_index();
        }
        if let Some(fill) = &self.fill {
            body = fill.apply(type_index, &body)?;
        }
        Ok(client.send_message(self.channel, self.reliable, type_index, body)?)
    }
}

/// A message that cannot go out.
#[derive(Debug, Error)]
pub enum SendError {
    /// The rewrite failed.
    #[error("rewrite: {0}")]
    Rewrite(String),
    /// The message names the other player and the bot has no value for it.
    #[error("message needs {0:?}")]
    Unfilled(Need),
    /// The value does not fit the message's field.
    #[error("message {type_index} has no field for the value")]
    Fill {
        /// The message type.
        type_index: u64,
    },
    /// The client side failed.
    #[error(transparent)]
    Rep(#[from] RepError),
}

/// The body of `call` with the header of the retail item call `carrier` ([`MADE_CALL_CARRIER`]).
fn made_body(call: MadeCall, carrier: &[u8]) -> Result<Vec<u8>, SendError> {
    let header = FacetHeader::read(&mut Reader::new(carrier))
        .map_err(|error| SendError::Rewrite(error.to_string()))?;
    Ok(call.body(header))
}

/// How the fields of the retail message `send` are known; `None` when a field is Unknown.
pub fn fields_known(send: &ClientSend) -> Option<FieldsKnown> {
    if class_of(send.type_index) == Some(MessageClass::Recorded) {
        return Some(FieldsKnown::Recorded);
    }
    rewritten(send.type_index, &send.body, None)?
        .is_ok_and(|written| written == send.body)
        .then_some(FieldsKnown::Decoded)
}

/// The key of a recipe send: the ledger, the record and the type.
pub type SendKey = (String, u32, u64);

/// The prepared sends of the built recipes, by [`SendKey`].
#[derive(Debug, Clone, Default)]
pub struct PreparedSends {
    by_key: HashMap<SendKey, Prepared>,
}

impl PreparedSends {
    /// The send of `recipe`'s ledger at `record` of `type_index`.
    pub fn get(&self, recipe: &Recipe, record: u32, type_index: u64) -> Option<&Prepared> {
        self.by_key
            .get(&(recipe.proof.ledger.clone(), record, type_index))
    }

    /// Whether the bot knows what every message of `recipe` [`Need`]s (`known`).
    pub fn ready(&self, recipe: &Recipe, known: &Known) -> bool {
        recipe.sends().into_iter().all(|(type_index, record, _)| {
            self.get(recipe, record, type_index)
                .is_some_and(|prepared| prepared.filled(known).is_some())
        })
    }

    /// Whether a message of `recipe` [`Need`]s `need`.
    pub fn needs(&self, recipe: &Recipe, need: Need) -> bool {
        recipe.sends().into_iter().any(|(type_index, record, _)| {
            self.get(recipe, record, type_index)
                .is_some_and(|prepared| prepared.need == Some(need))
        })
    }

    /// Reads the retail message of every send of every built recipe of `recipes` from the
    /// captures folder `captures`.
    ///
    /// # Errors
    ///
    /// Returns the reason when a ledger does not read, a send's message is not in it, a field of
    /// one is Unknown ([`fields_known`]), or its own entity cannot be rewritten (an unknown target
    /// form): a bot would stop at that send.
    pub fn prepare(recipes: &[Recipe], captures: &Path) -> Result<Self, String> {
        let mut by_key = HashMap::new();
        // One ledger at a time: all of them take some gigabytes.
        let mut of_ledger: BTreeMap<&str, Vec<&Recipe>> = BTreeMap::new();
        for recipe in recipes.iter().filter(|recipe| recipe.status.plays()) {
            if !recipe.sends().is_empty() {
                let ledger = of_ledger.entry(&recipe.proof.ledger).or_default();
                ledger.push(recipe);
            }
        }
        for (ledger, recipes) in of_ledger {
            by_key.extend(prepare_of(ledger, &recipes, captures)?);
        }
        Ok(Self { by_key })
    }
}

/// The retail message of every send of `recipes`, which all have the ledger `ledger` of the
/// captures folder `captures` as their proof.
fn prepare_of(
    ledger: &str,
    recipes: &[&Recipe],
    captures: &Path,
) -> Result<HashMap<SendKey, Prepared>, String> {
    let path = captures.join(ledger);
    let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut by_key = HashMap::new();
    let mut connections: HashMap<ConnectionId, (Vec<ClientSend>, u64)> = HashMap::new();
    for recipe in recipes {
        let id = recipe
            .proof
            .connection_id()
            .map_err(|error| error.to_string())?;
        let (client, retail_entity) = match connections.entry(id) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => {
                let messages = connection_messages(&bytes, id)
                    .map_err(|error| format!("{ledger}: {error}"))?
                    .messages;
                let entity = own_entity(&messages).map_err(|error| format!("{ledger}: {error}"))?;
                new.insert((client_sends(&messages), entity))
            }
        };
        for (type_index, record, _) in recipe.sends() {
            let made = recipe.made_at(record);
            let retail_type = made.map_or(type_index, |_| MADE_CALL_CARRIER);
            let send = client
                .iter()
                .find(|send| send.record == record && send.type_index == retail_type)
                .ok_or_else(|| {
                    format!(
                        "recipe {}: no message {type_index} at record {record}",
                        recipe.name
                    )
                })?;
            let known = fields_known(send).ok_or_else(|| {
                format!(
                    "recipe {}: message {type_index} at record {record} has Unknown fields",
                    recipe.name
                )
            })?;
            rewrite_own_entity(
                &send.payload,
                Identity {
                    from: *retail_entity,
                    to: *retail_entity,
                },
            )
            .map_err(|error| {
                format!(
                    "recipe {}: message {type_index} at record {record}: {error}",
                    recipe.name
                )
            })?;
            by_key.insert(
                (ledger.to_owned(), record, type_index),
                Prepared {
                    payload: send.payload.clone(),
                    channel: send.channel,
                    reliable: send.reliable,
                    retail_entity: *retail_entity,
                    known: made.map_or(known, FieldsKnown::Catalog),
                    need: Need::of(type_index),
                    fill: None,
                },
            );
        }
    }
    Ok(by_key)
}

#[cfg(test)]
mod tests {
    use nw_messages::arena::REQUEST_REMOTE_ENTER_DUNGEON_TYPE_INDEX;
    use nw_messages::social::chat::ChatCall;
    use nw_messages::social::players::PlayerCall;
    use nw_messages::spreadshot::SpreadHit;

    use super::*;
    use nw_messages::facet::component;
    use nw_messages::game_mode::QueueActivity;
    use nw_messages::social::SocialFacet;

    const PARTNER: &str = "0a1b2c3d-0000-4000-8000-000000000001";
    const INVITE: [u8; RAW_ID_LEN] = [9; RAW_ID_LEN];

    fn prepared_of(type_index: u64) -> Prepared {
        Prepared {
            payload: Vec::new(),
            channel: 0,
            reliable: true,
            retail_entity: 0,
            known: FieldsKnown::Decoded,
            need: Need::of(type_index),
            fill: None,
        }
    }

    fn send_of(type_index: u64, body: Vec<u8>) -> ClientSend {
        ClientSend {
            record: 1,
            time_ms: 0,
            channel: 0,
            reliable: true,
            type_index,
            body,
            payload: Vec::new(),
        }
    }

    #[test]
    fn a_call_that_reads_and_writes_back_is_known_and_a_strange_type_is_not() {
        let call = ClientFacetMsg::TimeSyncRequest {
            header: FacetHeader::of(component::TIME, 7),
        };
        let body = call.encode().expect("encodes");
        assert_eq!(
            fields_known(&send_of(call.type_index(), body)),
            Some(FieldsKnown::Decoded)
        );
        assert_eq!(
            fields_known(&send_of(u64::from(u32::MAX), vec![1, 2, 3])),
            None
        );
    }

    #[test]
    fn a_respawn_request_that_writes_back_is_known_and_a_cut_one_is_not() {
        let request = RequestRespawnMsg {
            payload: b"[7]0".to_vec(),
            ..RequestRespawnMsg::default()
        };
        let body = request.encode().expect("encodes");
        let cut = body[..body.len() - 1].to_vec();
        assert_eq!(
            fields_known(&send_of(RequestRespawnMsg::TYPE_INDEX, body)),
            Some(FieldsKnown::Decoded)
        );
        assert_eq!(
            fields_known(&send_of(RequestRespawnMsg::TYPE_INDEX, cut)),
            None
        );
    }

    #[test]
    fn a_message_that_names_the_other_player_waits_for_what_the_bot_knows() {
        let known = Known {
            partner_character: Some(PARTNER.to_owned()),
            group_invite: Some(INVITE),
            generic_invite: true,
        };
        for type_index in [
            SEND_NEW_INVITE_TYPE_INDEX,
            GROUP_INVITE_TYPE_INDEX,
            GROUP_REPLY_TYPE_INDEX,
            DUEL_REPLY_TYPE_INDEX,
        ] {
            let prepared = prepared_of(type_index);
            assert!(prepared.need.is_some(), "{type_index}");
            assert_eq!(prepared.filled(&Known::default()), None, "{type_index}");
            assert!(prepared.filled(&known).is_some(), "{type_index}");
        }
        assert_eq!(Need::of(RequestRespawnMsg::TYPE_INDEX), None);
        let respawn = prepared_of(RequestRespawnMsg::TYPE_INDEX);
        assert_eq!(respawn.filled(&Known::default()), Some(respawn));
    }

    #[test]
    fn an_own_choice_goes_out_only_with_the_bot_value_and_keeps_the_retail_header() {
        const RETAIL_HEADER: FacetHeader = FacetHeader {
            target: 12_344_522_775_171_595_500,
            entity: 16_379_051_929_854_637_260,
        };
        const POOL: u32 = 477_741_255;
        const POINT: u32 = 504_452_061;
        for type_index in [
            EQUIP_ITEM_TYPE_INDEX,
            ASSIGN_POOL_POINTS_TYPE_INDEX,
            CHANGE_MAPPED_ABILITY_TYPE_INDEX,
            SPEND_ATTRIBUTE_POINTS_TYPE_INDEX,
        ] {
            assert_eq!(Need::of(type_index), Some(Need::Own));
            assert_eq!(prepared_of(type_index).filled(&Known::default()), None);
        }
        let retail_point = PointsClientMsg::AssignPoolPoints {
            header: RETAIL_HEADER,
            pool: 1,
            point: 2,
            points: 1,
        };
        let filled = Fill::Point {
            pool: POOL,
            point: POINT,
        }
        .apply(ASSIGN_POOL_POINTS_TYPE_INDEX, &retail_point.encode())
        .expect("fills");
        let expected = PointsClientMsg::AssignPoolPoints {
            header: RETAIL_HEADER,
            pool: POOL,
            point: POINT,
            points: 1,
        };
        assert_eq!(filled, expected.encode());
        let retail_spend = PointsClientMsg::SpendAttributePoints {
            header: RETAIL_HEADER,
            attributes: vec![0, 3],
            points: vec![3, 6],
        };
        let filled = Fill::Attributes {
            attributes: vec![2],
            points: vec![9],
        }
        .apply(SPEND_ATTRIBUTE_POINTS_TYPE_INDEX, &retail_spend.encode())
        .expect("fills");
        let expected = PointsClientMsg::SpendAttributePoints {
            header: RETAIL_HEADER,
            attributes: vec![2],
            points: vec![9],
        };
        assert_eq!(filled, expected.encode());
        let retail_equip = ClientFacetMsg::EquipItem {
            header: RETAIL_HEADER,
            bag_slot: 169,
            equip_slot: 25,
            quantity: 1,
            instance: [1; RAW_ID_LEN],
            flag: 0,
        };
        let filled = Fill::Equip {
            bag_slot: 3,
            equip_slot: 0,
            quantity: 2,
            instance: INVITE,
        }
        .apply(
            EQUIP_ITEM_TYPE_INDEX,
            &retail_equip.encode().expect("encodes"),
        )
        .expect("fills");
        let expected = ClientFacetMsg::EquipItem {
            header: RETAIL_HEADER,
            bag_slot: 3,
            equip_slot: 0,
            quantity: 2,
            instance: INVITE,
            flag: 0,
        };
        assert_eq!(filled, expected.encode().expect("encodes"));
        assert!(matches!(
            Fill::Point { pool: 1, point: 2 }
                .apply(SPEND_ATTRIBUTE_POINTS_TYPE_INDEX, &retail_spend.encode()),
            Err(SendError::Fill { .. })
        ));
    }

    /// A made repair keeps the header of the retail item call it is made from.
    #[test]
    fn a_made_repair_has_the_header_of_its_carrier() {
        let header = FacetHeader::of_child(component::ITEM_REPAIR, component::CRAFTING_CHILD, 7);
        let item = ItemRef {
            location: item_calls::LOCATION_BAG,
            slot: 3,
            instance: INVITE,
            extra: 0,
        };
        let carrier = ItemCallMsg::SetLockState {
            header,
            item,
            locked: true,
        }
        .encode()
        .expect("encodes");
        for (call, use_kit) in [
            (MadeCall::RepairItem, false),
            (MadeCall::RepairWithKit, true),
        ] {
            let body = made_body(call, &carrier).expect("makes");
            assert_eq!(
                Fill::RepairItem(item).apply(call.type_index(), &body).ok(),
                Some(
                    ItemRepairMsg::InitiateRepair {
                        header,
                        item,
                        use_kit
                    }
                    .encode()
                )
            );
        }
        assert_eq!(
            made_body(MadeCall::RepairAll, &carrier).ok(),
            Some(ItemRepairMsg::RepairAllEquipment { header }.encode())
        );
        let class = made_body(MadeCall::RepairClass, &carrier).expect("makes");
        assert_eq!(
            Fill::ItemClass(71)
                .apply(MadeCall::RepairClass.type_index(), &class)
                .ok(),
            Some(
                ItemRepairMsg::RepairAllItemClass {
                    header,
                    item_class: 71
                }
                .encode()
            )
        );
    }

    #[test]
    fn a_craft_fill_names_the_recipe_and_its_ingredients_without_a_perk_item() {
        const HEADER: FacetHeader = FacetHeader {
            target: 1,
            entity: 2,
        };
        const RECORDED_BYTE: u8 = 0;
        const RECIPE: u32 = 0x5241_c221;
        const QUANTITY: u32 = 5;
        const FEE: u32 = 12;
        const GEAR_SCORE: u16 = 100;
        let ingredients = vec![
            CraftIngredient {
                kind: 1,
                quantity: 2,
                item: 3,
            },
            CraftIngredient {
                kind: 1,
                quantity: 4,
                item: 5,
            },
        ];
        let retail = ClientFacetMsg::SetCraftingDetails {
            header: HEADER,
            recipe: 7,
            quantity: 1,
            fee: 0,
            gear_score: 0,
            perk_items: vec![8],
            unknown: RECORDED_BYTE,
            ingredients: Vec::new(),
        };
        let filled = Fill::Craft {
            recipe: RECIPE,
            quantity: QUANTITY,
            fee: FEE,
            gear_score: GEAR_SCORE,
            ingredients: ingredients.clone(),
        }
        .apply(
            SET_CRAFTING_DETAILS_TYPE_INDEX,
            &retail.encode().expect("encodes"),
        )
        .expect("fills");
        let expected = ClientFacetMsg::SetCraftingDetails {
            header: HEADER,
            recipe: RECIPE,
            quantity: QUANTITY,
            fee: FEE,
            gear_score: GEAR_SCORE,
            perk_items: Vec::new(),
            unknown: RECORDED_BYTE,
            ingredients,
        };
        assert_eq!(filled, expected.encode().expect("encodes"));
        assert_eq!(Need::of(SET_CRAFTING_DETAILS_TYPE_INDEX), Some(Need::Own));
    }

    #[test]
    fn a_social_fill_replaces_only_a_call_of_its_type() {
        let header = SocialFacet::Groups.header(5);
        let of = |character: &str| {
            let character = character.to_owned();
            [
                SocialCall::Group(GroupCall::KickVote {
                    character: character.clone(),
                }),
                SocialCall::Player(PlayerCall::Block {
                    character: character.clone(),
                }),
                SocialCall::Player(PlayerCall::Unblock {
                    character: character.clone(),
                }),
                SocialCall::Chat(ChatCall::SetMute {
                    character: character.clone(),
                    flag: 0,
                }),
                SocialCall::Chat(ChatCall::ClearMute {
                    character: character.clone(),
                    flag: 0,
                }),
                SocialCall::Player(PlayerCall::Search {
                    request: [1; RAW_ID_LEN],
                    name: character.clone(),
                    limit: 25,
                }),
                SocialCall::Player(PlayerCall::Friend {
                    request: 1,
                    character,
                }),
                SocialCall::Player(PlayerCall::StreamerMode {
                    settings: [0x10, 0],
                }),
            ]
        };
        for (retail, own) in of("retail").iter().zip(of(PARTNER)) {
            let type_index = own.type_index();
            let body = retail.encode(header).expect("encodes");
            let expected = own.encode(header).expect("encodes");
            assert_eq!(Need::of(type_index), Some(Need::Own), "{type_index}");
            assert_eq!(
                Fill::Social(own).apply(type_index, &body).expect("fills"),
                expected
            );
            let other = SocialCall::Group(GroupCall::ChooseRole { role: 2 });
            assert!(Fill::Social(other).apply(type_index, &body).is_err());
        }
    }

    #[test]
    fn a_fill_puts_the_bot_value_in_the_field_and_keeps_the_rest() {
        let header = SocialFacet::Groups.header(5);
        let retail_invite = SocialCall::Group(GroupCall::Invite {
            character: "retail".to_owned(),
            extra: [0; RAW_ID_LEN],
            flag: 0,
        });
        let body = retail_invite.encode(header).expect("encodes");
        let filled = Fill::Character(PARTNER.to_owned())
            .apply(GROUP_INVITE_TYPE_INDEX, &body)
            .expect("fills");
        let expected = SocialCall::Group(GroupCall::Invite {
            character: PARTNER.to_owned(),
            extra: [0; RAW_ID_LEN],
            flag: 0,
        });
        assert_eq!(filled, expected.encode(header).expect("encodes"));
        let accept = SocialCall::Group(GroupCall::Reply {
            invite: [1; RAW_ID_LEN],
            answer: 1,
        });
        let filled = Fill::GroupInvite(INVITE)
            .apply(
                GROUP_REPLY_TYPE_INDEX,
                &accept.encode(header).expect("encodes"),
            )
            .expect("fills");
        let expected = SocialCall::Group(GroupCall::Reply {
            invite: INVITE,
            answer: 1,
        });
        assert_eq!(filled, expected.encode(header).expect("encodes"));
        let option = |activity, enabled| InviteCall::OptionChanged {
            header: FacetHeader::of(component::TIME, 7),
            activity,
            enabled,
        };
        let own = Fill::InviteOption {
            activity: 4,
            enabled: true,
        };
        let retail = option(3, false).encode().expect("encodes");
        assert_eq!(
            own.apply(OPTION_CHANGED_TYPE_INDEX, &retail)
                .expect("fills"),
            option(4, true).encode().expect("encodes")
        );
        let challenge = InviteCall::Send {
            header: FacetHeader::of(component::TIME, 7),
            activity: 3,
            forward: 1,
            target: b"retail".to_vec(),
        };
        let filled = Fill::Character(PARTNER.to_owned())
            .apply(
                SEND_NEW_INVITE_TYPE_INDEX,
                &challenge.encode().expect("encodes"),
            )
            .expect("fills");
        let InviteCall::Send { target, .. } =
            InviteCall::decode(SEND_NEW_INVITE_TYPE_INDEX, &filled)
                .expect("an invite call")
                .expect("reads")
        else {
            panic!("a challenge");
        };
        assert_eq!(target, PARTNER.as_bytes());
        assert!(matches!(
            Fill::GroupInvite(INVITE).apply(
                SEND_NEW_INVITE_TYPE_INDEX,
                &challenge.encode().expect("encodes")
            ),
            Err(SendError::Fill { .. })
        ));
    }

    #[test]
    fn a_group_queue_for_a_random_expedition_says_so() {
        let join = |group| {
            GameModeClientMsg::JoinQueueForRandomActivities {
                header: FacetHeader::of(component::GAME_MODE_PARTICIPANT, 7),
                activity_type: game_mode::RANDOM_DUNGEON_ACTIVITY_TYPE,
                difficulty: group,
                fill: true,
            }
            .encode()
            .expect("encodes")
        };
        let filled = |as_group, body: &[u8]| {
            Fill::QueueAsGroup(as_group)
                .apply(game_mode::JOIN_QUEUE_FOR_RANDOM_ACTIVITIES_TYPE_INDEX, body)
                .expect("fills")
        };
        assert_eq!(filled(true, &join(0)), join(1));
        assert_eq!(filled(false, &join(1)), join(0));
    }

    #[test]
    fn a_group_queue_changes_the_two_values_beside_the_activity() {
        let join = |extra, flag| {
            GameModeClientMsg::JoinQueueForActivities {
                header: FacetHeader::of(component::GAME_MODE_PARTICIPANT, 7),
                activities: vec![QueueActivity {
                    activity: game_mode::ARENA_ACTIVITY,
                    extra,
                    flag,
                }],
            }
            .encode()
            .expect("encodes")
        };
        let (alone, group) = (join(1, 0), join(0, 1));
        let filled = |as_group, body: &[u8]| {
            Fill::QueueAsGroup(as_group)
                .apply(game_mode::JOIN_QUEUE_FOR_ACTIVITIES_TYPE_INDEX, body)
                .expect("fills")
        };
        assert_eq!(filled(true, &alone), group);
        assert_eq!(filled(false, &group), alone);
    }

    #[test]
    fn a_group_queue_for_the_catacombs_keeps_its_first_value() {
        let join = |flag| {
            GameModeClientMsg::JoinQueueForActivities {
                header: FacetHeader::of(component::GAME_MODE_PARTICIPANT, 7),
                activities: vec![QueueActivity {
                    activity: CATACOMBS_ACTIVITY,
                    extra: 1,
                    flag,
                }],
            }
            .encode()
            .expect("encodes")
        };
        let filled = Fill::QueueAsGroup(true)
            .apply(game_mode::JOIN_QUEUE_FOR_ACTIVITIES_TYPE_INDEX, &join(0))
            .expect("fills");
        assert_eq!(filled, join(1));
    }

    /// The longest body of zeros [`blank_body`] tries.
    const LONGEST_BLANK: usize = 400;
    const ID: [u8; RAW_ID_LEN] = [0x99; RAW_ID_LEN];
    const LOOKUP: [u8; RAW_ID_LEN] = [0x77; RAW_ID_LEN];
    const CRC: u32 = 0xa1a2_a3a4;
    const OTHER_CRC: u32 = 0xb1b2_b3b4;
    const COUNT: u32 = 0xc1c2_c3c4;
    const OBJECT: ObjectRef = ObjectRef {
        id: ID,
        entity: 0xe1e2_e3e4_e5e6_e7e8,
        target: 0xf1f2_f3f4_f5f6_f7f8,
    };
    const CONTAINER: ContainerRef = ContainerRef {
        id: OBJECT.id,
        entity: OBJECT.entity,
        extra: OBJECT.target,
    };

    /// The shortest body of zeros that reads as `type_index` and writes back: a call with every
    /// field empty.
    fn blank_body(type_index: u64) -> Option<Vec<u8>> {
        (0..=LONGEST_BLANK)
            .map(|length| vec![0; length])
            .find(|body| {
                rewritten(type_index, body, None)
                    .is_some_and(|written| written.is_ok_and(|written| written == *body))
            })
    }

    /// The bytes `fill` puts in the empty call `type_index`, in order.
    fn bytes_put(type_index: u64, fill: &Fill) -> String {
        let Some(blank) = blank_body(type_index) else {
            return "no empty body reads".to_owned();
        };
        match fill.apply(type_index, &blank) {
            Ok(filled)
                if rewritten(type_index, &filled, None)
                    .is_some_and(|again| again.is_ok_and(|again| again == filled)) =>
            {
                filled
                    .iter()
                    .filter(|byte| **byte != 0)
                    .map(|byte| format!("{byte:02x}"))
                    .collect()
            }
            Ok(_) => "does not write back".to_owned(),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn a_fill_changes_only_the_bytes_of_its_field() {
        let id = "99".repeat(RAW_ID_LEN);
        let lookup = "77".repeat(RAW_ID_LEN);
        let object = format!("{id}e1e2e3e4e5e6e7e8f1f2f3f4f5f6f7f8");
        let placement = ItemPlacement {
            position: [2.0, 3.0, 0.0],
            rotation: [0.0; 4],
        };
        let worn_move = Fill::WornMove {
            container: CONTAINER,
            slot: 3,
            instance: ID,
            quantity: 0x21,
        };
        let player = WarPlayer {
            character: "ab".to_owned(),
            name: "c".to_owned(),
            kind: war_signup::WAR_PLAYER_KIND,
        };
        let place = RosterPlace { group: 5, slot: 6 };
        let roster_change = Fill::RosterChange {
            player: player.clone(),
            place,
            group: 4,
            permission: 7,
        };
        let cases: Vec<(u64, Fill, String)> = vec![
            (
                travel::ENTER_PLOT_TYPE_INDEX,
                Fill::Object(OBJECT),
                format!("{id}e1e2e3e4e5e6e7e8"),
            ),
            (
                game_mode::LEAVE_GAME_MODE_TYPE_INDEX,
                Fill::Object(OBJECT),
                object.clone(),
            ),
            (
                travel::PLACE_ITEM_TYPE_INDEX,
                Fill::PlaceFurniture {
                    item: CRC,
                    placement,
                },
                "a1a2a3a4404040".to_owned(),
            ),
            (
                travel::MOVE_ITEM_TYPE_INDEX,
                Fill::MoveFurniture {
                    index: 0x1112,
                    placement,
                },
                "1112404040".to_owned(),
            ),
            (
                travel::REMOVE_ITEM_TYPE_INDEX,
                Fill::Furniture(0x1112),
                "1112".to_owned(),
            ),
            (
                travel::INTERACT_HOUSING_ITEM_TYPE_INDEX,
                Fill::Furniture(0x1112),
                "1112".to_owned(),
            ),
            (
                SPREADSHOT_REQUEST_TYPE_INDEX,
                Fill::SpreadShot(Box::new(SpreadShot {
                    frame: 0x1112,
                    origin: [2.0, 3.0, 0.0],
                    direction: [0x21; 6],
                    pellets: vec![[0x31, 0x32]],
                    hits: vec![SpreadHit {
                        raw_id: ID,
                        facet_entity: 0x41,
                        extra: 0x42,
                    }],
                    times: vec![0x51],
                })),
                // The frame, its low byte as the seed, the place, the aim, and a count before
                // the pellets, the hits and the times.
                format!("11121240404021212121212101313201{id}41420151"),
            ),
            (
                war_signup::REQUEST_SIGNUP_TYPE_INDEX,
                Fill::WarSide {
                    side: COUNT,
                    territory: 0x1112,
                },
                "c1c2c3c41112".to_owned(),
            ),
            (
                travel::FAST_TRAVEL_LANDMARK_TYPE_INDEX,
                Fill::Landmark(LandmarkRef {
                    territory: 0x1112,
                    landmark_type: 3,
                    position: [2.0, 3.0, 0.0],
                }),
                "111203404040".to_owned(),
            ),
            (
                UPDATE_TRACKED_OBJECTIVES_TYPE_INDEX,
                Fill::Tracked(vec![OBJECT.entity]),
                "01e1e2e3e4e5e6e7e8".to_owned(),
            ),
            (
                item_calls::GIVE_ITEM_TYPE_INDEX,
                Fill::MoveStack {
                    container: CONTAINER,
                    instance: LOOKUP,
                    quantity: COUNT,
                },
                format!("{object}{lookup}c1c2c3c4"),
            ),
            (
                item_calls::TAKE_ITEM_TYPE_INDEX,
                Fill::MoveStack {
                    container: CONTAINER,
                    instance: LOOKUP,
                    quantity: COUNT,
                },
                format!("{object}{lookup}c1c2c3c4"),
            ),
            (
                item_calls::GIVE_ITEMS_BY_CLASS_TYPE_INDEX,
                Fill::MoveClass {
                    container: CONTAINER,
                    class: 0x21,
                },
                format!("{object}21"),
            ),
            (
                item_calls::TAKE_ITEMS_BY_CLASS_TYPE_INDEX,
                Fill::MoveClass {
                    container: CONTAINER,
                    class: 0x21,
                },
                format!("{object}21"),
            ),
            (
                item_calls::USE_ITEM_TYPE_INDEX,
                Fill::UseItem { bag_slot: CRC },
                "a1a2a3a4".to_owned(),
            ),
            (
                item_calls::UPDATE_STORAGE_SESSION_TYPE_INDEX,
                Fill::Storage(ID),
                id.clone(),
            ),
            (
                item_calls::SWITCH_TO_LOADOUT_TYPE_INDEX,
                Fill::Loadout(5),
                "05".to_owned(),
            ),
            (
                item_calls::SAVE_PAPERDOLL_TO_LOADOUT_TYPE_INDEX,
                Fill::Loadout(5),
                "05".to_owned(),
            ),
            (
                item_calls::REMOVE_ALL_ITEMS_FROM_LOADOUT_TYPE_INDEX,
                Fill::Loadout(5),
                "05".to_owned(),
            ),
            (
                item_calls::RENAME_LOADOUT_TYPE_INDEX,
                Fill::LoadoutName {
                    loadout: 5,
                    name: "ab".to_owned(),
                },
                "05026162".to_owned(),
            ),
            (
                facet::INITIATE_SALVAGE_TYPE_INDEX,
                Fill::Salvage {
                    bag_slot: CRC,
                    instance: ID,
                    quantity: COUNT,
                },
                format!("a1a2a3a4{id}c1c2c3c4"),
            ),
            (
                facet::SALVAGE_ITEMS_TYPE_INDEX,
                Fill::SalvageSlots(vec![CRC]),
                "01a1a2a3a4".to_owned(),
            ),
            (
                facet::SALVAGE_BY_CLASS_TYPE_INDEX,
                Fill::SalvageClass {
                    class: 0x21,
                    rarities: 3,
                },
                "2103".to_owned(),
            ),
            (
                item_repair::INITIATE_REPAIR_TYPE_INDEX,
                Fill::RepairItem(ItemRef {
                    location: 1,
                    slot: CRC,
                    instance: ID,
                    extra: 0,
                }),
                format!("01a1a2a3a4{id}"),
            ),
            (
                item_repair::REPAIR_ALL_ITEM_CLASS_TYPE_INDEX,
                Fill::ItemClass(0x21),
                "21".to_owned(),
            ),
            (
                facet::UI_SCREEN_OPENED_TYPE_INDEX,
                Fill::Screen(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                facet::CINEMATIC_STARTED_TYPE_INDEX,
                Fill::Scene(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                facet::CINEMATIC_ENDED_TYPE_INDEX,
                Fill::Scene(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                facet::REQUEST_CUTSCENE_TYPE_INDEX,
                Fill::Scene(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                facet::CUTSCENE_STARTED_TYPE_INDEX,
                Fill::Scene(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                facet::QTE_COMPLETED_TYPE_INDEX,
                Fill::Prompt(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                facet::RETURN_TO_MAIN_WORLD_TYPE_INDEX,
                Fill::SkipTutorial,
                "01".to_owned(),
            ),
            (
                facet::TRIGGER_AREA_PASSTHROUGH_TYPE_INDEX,
                Fill::Object(OBJECT),
                object.clone(),
            ),
            (
                facet::TAKE_ALL_ITEMS_TYPE_INDEX,
                Fill::Object(OBJECT),
                object.clone(),
            ),
            (
                travel::FAST_TRAVEL_HOME_TYPE_INDEX,
                Fill::Object(OBJECT),
                object.clone(),
            ),
            (
                travel::PAY_TAXES_TYPE_INDEX,
                Fill::Object(OBJECT),
                object.clone(),
            ),
            (
                travel::TAXES_DUE_REQUEST_TYPE_INDEX,
                Fill::Object(OBJECT),
                object.clone(),
            ),
            (
                travel::RESET_COOLDOWN_TYPE_INDEX,
                Fill::Object(OBJECT),
                object.clone(),
            ),
            (
                travel::EXIT_PLOT_TYPE_INDEX,
                Fill::Object(OBJECT),
                object.clone(),
            ),
            (
                facet::TERRITORY_EXITED_TYPE_INDEX,
                Fill::Area {
                    object: OBJECT,
                    territory: 0x1112,
                },
                format!("{object}1112"),
            ),
            (
                facet::ENTERED_TERRITORY_FALLBACK_TYPE_INDEX,
                Fill::Territory(0x1112),
                "1112".to_owned(),
            ),
            (
                facet::EXITED_TERRITORY_FALLBACK_TYPE_INDEX,
                Fill::Territory(0x1112),
                "1112".to_owned(),
            ),
            (
                war_signup::REQUEST_LEAVE_TYPE_INDEX,
                Fill::Territory(0x1112),
                "1112".to_owned(),
            ),
            (
                facet::SET_FACTION_TYPE_INDEX,
                Fill::Faction(3),
                "03".to_owned(),
            ),
            (
                facet::UNEQUIP_ITEM_TYPE_INDEX,
                Fill::Unequip {
                    slot: CRC,
                    bag_slot: OTHER_CRC,
                    quantity: COUNT,
                },
                "a1a2a3a4b1b2b3b4c1c2c3c4".to_owned(),
            ),
            (
                facet::SWAP_ITEMS_TYPE_INDEX,
                Fill::Swap {
                    slots: [CRC, OTHER_CRC],
                    instances: [ID, LOOKUP],
                },
                format!("a1a2a3a4b1b2b3b4{id}{lookup}"),
            ),
            (
                title_choice::SET_TITLE_TYPE_INDEX,
                Fill::Title(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                travel::SET_CAMP_SKIN_TYPE_INDEX,
                Fill::CampSkin(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                travel::PLACE_STRUCTURE_TYPE_INDEX,
                Fill::Structure {
                    place: [2.0, 3.0, 4.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    what: CRC,
                    slot: Some(COUNT),
                    own_id: ID,
                },
                format!("40404040803f80a1a2a3a4{id}c1c2c3c4"),
            ),
            (
                travel::SET_WAYPOINT_TYPE_INDEX,
                Fill::Place([2.0, 3.0, 4.0]),
                "4040404080".to_owned(),
            ),
            (
                war_signup::REQUEST_SIGNUP_LIST_TYPE_INDEX,
                Fill::Page(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                conversation_client::SELECT_OBJECTIVE_TYPE_INDEX,
                Fill::Mission(3),
                "03".to_owned(),
            ),
            (
                conversation_client::SELECT_PVP_MISSION_TYPE_INDEX,
                Fill::PvpMission(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                conversation_client::SELECT_COMMUNITY_GOAL_TYPE_INDEX,
                Fill::TownProject {
                    mission: CRC,
                    project: OTHER_CRC,
                },
                "a1a2a3a4b1b2b3b4".to_owned(),
            ),
            (
                conversation_client::COMPLETE_OBJECTIVE_TYPE_INDEX,
                Fill::MissionInstance(OBJECT.entity),
                "e1e2e3e4e5e6e7e8".to_owned(),
            ),
            (
                shop::PURCHASE_ITEM_TYPE_INDEX,
                Fill::ShopBuy {
                    conversion: CRC,
                    count: COUNT,
                },
                "a1a2a3a4c1c2c3c4".to_owned(),
            ),
            (
                contracts::LOOKUP_CONTRACTS_TYPE_INDEX,
                Fill::Contracts {
                    ids: vec![ID],
                    lookup: LOOKUP,
                },
                format!("01{id}{lookup}"),
            ),
            (
                points_client::MASTERY_TREE_RESPEC_TYPE_INDEX,
                Fill::AbilityTable(0x1112),
                "1112".to_owned(),
            ),
            (
                points_client::SPEND_TERRITORY_STANDING_POINT_TYPE_INDEX,
                Fill::StandingPoint {
                    standing: CRC,
                    point: OTHER_CRC,
                },
                "a1a2a3a4b1b2b3b4".to_owned(),
            ),
            (
                fishing::APPLY_BAIT_TYPE_INDEX,
                Fill::Bait(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                music::SET_SONG_TYPE_INDEX,
                Fill::Song(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                music::SET_SHEET_TYPE_INDEX,
                Fill::Sheet(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                music::START_PERFORMANCE_TYPE_INDEX,
                Fill::SongLength(3.0),
                "4040".to_owned(),
            ),
            (
                music::VALIDATE_INPUT_TYPE_INDEX,
                Fill::Note {
                    note: CRC,
                    key: 3,
                    time_s: 3.0,
                },
                "a1a2a3a4034040".to_owned(),
            ),
            (
                music::SET_REWARD_TYPE_INDEX,
                Fill::SongReward(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                mount::CHANGE_MOUNT_TYPE_INDEX,
                Fill::Mount(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                mount::RENAME_MOUNT_TYPE_INDEX,
                Fill::MountName {
                    mount: CRC,
                    name: "ab".to_owned(),
                },
                "a1a2a3a4026162".to_owned(),
            ),
            (
                p2p_trade::UPDATE_OFFERED_ITEMS_TYPE_INDEX,
                Fill::TradeItems(vec![OfferedStack {
                    instance: ID,
                    quantity: 0x21,
                }]),
                format!("01{id}21"),
            ),
            (
                p2p_trade::UPDATE_OFFERED_COIN_TYPE_INDEX,
                Fill::Coins(0x21),
                "21".to_owned(),
            ),
            (
                game_mode::ACCEPT_MATCHMAKING_MATCH_TYPE_INDEX,
                Fill::Match("ab".to_owned()),
                "026162".to_owned(),
            ),
            (
                game_mode::SET_READIED_UP_STATUS_TYPE_INDEX,
                Fill::GameMode(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                game_mode::LEAVE_QUEUE_FOR_GAME_MODE_TYPE_INDEX,
                Fill::GameMode(CRC),
                "a1a2a3a4".to_owned(),
            ),
            (
                seasons::STAMP_SQUARE_TYPE_INDEX,
                Fill::CardSquare {
                    card: CRC,
                    square: [0x55; SQUARE_LEN],
                },
                format!("a1a2a3a4{}", "55".repeat(SQUARE_LEN)),
            ),
            (
                seasons::REDEEM_REWARD_TYPE_INDEX,
                Fill::SeasonReward(0x21),
                "21".to_owned(),
            ),
            (
                store::PURCHASE_REWARD_TYPE_INDEX,
                Fill::TrackReward {
                    slot: 3,
                    item: CRC,
                    cost: COUNT,
                },
                "03a1a2a3a4c1c2c3c4".to_owned(),
            ),
            (
                territory_upkeep::PAY_UPKEEP_COST_TYPE_INDEX,
                Fill::Upkeep {
                    territory: 0x1112,
                    cost: 0x21,
                },
                "111221".to_owned(),
            ),
            (
                turrets::BUILD_DEFENSIVE_STRUCTURE_TYPE_INDEX,
                Fill::SiegeBuild {
                    structure: OBJECT,
                    weapon: COUNT,
                },
                format!("{object}c1c2c3c4"),
            ),
            (
                item_calls::TRADE_EQUIP_ITEM_TYPE_INDEX,
                worn_move.clone(),
                format!("{object}03{id}21"),
            ),
            (
                item_calls::TRADE_UNEQUIP_ITEM_TYPE_INDEX,
                worn_move,
                format!("{object}03{id}21"),
            ),
            (
                store::REQUEST_TOKEN_DEBIT_TYPE_INDEX,
                Fill::Token("ab"),
                "026162".to_owned(),
            ),
            (
                store::INITIALIZE_TRANSACTION_TYPE_INDEX,
                Fill::Purchase {
                    purchase: Box::new(StorePurchase {
                        language: b"en".to_vec(),
                        currency: b"USD".to_vec(),
                        country: b"US".to_vec(),
                        word_a: 1,
                        transaction: [5; RAW_ID_LEN],
                        offer: b"o".to_vec(),
                        offer_again: b"o".to_vec(),
                        byte_b: 0,
                        product: b"M".to_vec(),
                        price: 9,
                        byte_c: 1,
                    }),
                    token: String::new(),
                },
                format!(
                    "02656e0355534402555301{}016f016f014d0901",
                    "05".repeat(RAW_ID_LEN)
                ),
            ),
            (
                title_choice::SET_PRONOUN_TYPE_INDEX,
                Fill::Pronoun(3),
                "03".to_owned(),
            ),
            (
                group_calls::ADD_FINDER_MEMBER_TYPE_INDEX,
                Fill::Character("ab".to_owned()),
                "026162".to_owned(),
            ),
            (
                quest_calls::RESET_OBJECTIVE_TYPE_INDEX,
                Fill::QuestReset(OBJECT.entity),
                "e1e2e3e4e5e6e7e8".to_owned(),
            ),
            (
                quest_calls::ADD_OBJECTIVE_FROM_RECIPE_TYPE_INDEX,
                Fill::RecipeQuest {
                    recipe: b"ab".to_vec(),
                    ingredients: vec![CRC],
                },
                "02616201a1a2a3a4".to_owned(),
            ),
            (
                war_signup::REQUEST_SET_BACKFILL_TYPE_INDEX,
                Fill::Backfill(true),
                "01".to_owned(),
            ),
            (
                war_signup::REQUEST_ADD_TO_ROSTER_TYPE_INDEX,
                roster_change.clone(),
                "02616201630204".to_owned(),
            ),
            (
                war_signup::REQUEST_REMOVE_FROM_ROSTER_TYPE_INDEX,
                roster_change.clone(),
                "0261620163020506".to_owned(),
            ),
            (
                war_signup::REQUEST_MOVE_PLAYER_TYPE_INDEX,
                roster_change.clone(),
                "026162016302050604".to_owned(),
            ),
            (
                war_signup::REQUEST_SET_PERMISSIONS_TYPE_INDEX,
                roster_change.clone(),
                "026162016302050607".to_owned(),
            ),
            (
                war_signup::REQUEST_KICK_PLAYER_TYPE_INDEX,
                roster_change,
                "026162016302".to_owned(),
            ),
            (
                war_signup::REQUEST_SWAP_PLAYERS_TYPE_INDEX,
                Fill::RosterSwap {
                    first: (player.clone(), place),
                    second: (player, place),
                },
                "02616201630205060261620163020506".to_owned(),
            ),
        ];
        let expected: Vec<_> = cases
            .iter()
            .map(|(type_index, _, bytes)| (*type_index, bytes.clone()))
            .collect();
        let put: Vec<_> = cases
            .iter()
            .map(|(type_index, fill, _)| (*type_index, bytes_put(*type_index, fill)))
            .collect();
        assert_eq!(put, expected);
        assert!(cases.iter().all(|(type_index, ..)| {
            Need::of(*type_index) == Some(Need::Own)
                || [
                    facet::UI_SCREEN_OPENED_TYPE_INDEX,
                    facet::RETURN_TO_MAIN_WORLD_TYPE_INDEX,
                ]
                .contains(type_index)
        }));
    }

    #[test]
    fn a_remote_entry_names_its_mutation_difficulty() {
        assert_eq!(
            bytes_put(
                REQUEST_REMOTE_ENTER_DUNGEON_TYPE_INDEX,
                &Fill::MutationDifficulty(3)
            ),
            "03"
        );
    }

    #[test]
    fn a_screen_fill_leaves_the_return_to_the_game_view() {
        let screen_of = |screen| {
            ClientFacetMsg::UiScreenOpened {
                header: FacetHeader::of(component::TIME, 7),
                screen,
            }
            .encode()
            .expect("encodes")
        };
        let filled = |screen| {
            Fill::Screen(CRC)
                .apply(facet::UI_SCREEN_OPENED_TYPE_INDEX, &screen_of(screen))
                .expect("fills")
        };
        assert_eq!(filled(OTHER_CRC), screen_of(CRC));
        assert_eq!(filled(GAME_VIEW), screen_of(GAME_VIEW));
    }
}
