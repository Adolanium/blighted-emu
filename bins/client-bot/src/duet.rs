// SPDX-License-Identifier: AGPL-3.0-or-later
//! The play of two bots with each other: trades, a company, a group, the Group Finder, friends,
//! blocks, chat and a duel, one stop after the other ([`STOPS`]). Each stop has a list of acts
//! for the first bot of the pair and one for the second bot, played as the acts of the tour
//! ([`crate::tour`]): an act picks its values from the bot's world and from what the partner
//! told of itself ([`Post`]).
//!
//! The hand-over: both bots begin a stop together. In a stop an act waits until the bot's own
//! world shows what the partner did, or, where the server tells the bot nothing of it, until the
//! partner says that it played the recipe. The bot looks for these at each step, but it keeps the
//! pause of the tour between two recipes. A bot that waits for too long gives the stop up, and
//! its partner then gives it up too.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use nw_formats::objectstream::lowercase_crc32;
use nw_messages::RAW_ID_LEN;
use nw_messages::generic_invite::OPTION_CHANGED_TYPE_INDEX;
use nw_messages::items::{ITEM_BOUND, ITEM_LOCKED};
use nw_messages::p2p_trade::{
    OfferedStack, UPDATE_OFFERED_COIN_TYPE_INDEX, UPDATE_OFFERED_ITEMS_TYPE_INDEX, failure,
};
use nw_messages::social::SocialCall;
use nw_messages::social::chat::{
    CLEAR_CHAT_MUTE_TYPE_INDEX, ChatCall, ChatChannel, SEND_CHAT_MESSAGE_TYPE_INDEX,
    SET_CHAT_MUTE_TYPE_INDEX,
};
use nw_messages::social::group_calls::ADD_FINDER_MEMBER_TYPE_INDEX;
use nw_messages::social::group_data::{
    CHOOSABLE_ROLES, FLAG_RAID_ASSISTANT, FLAG_RAID_LEADER, PingData,
};
use nw_messages::social::group_finder::{
    ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX, ACCEPT_APPLICATION_TYPE_INDEX,
    APPLICATION_REJECTED_TYPE_INDEX, CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX,
    CONFIRM_APPLICATION_INVITE_TYPE_INDEX, CREATE_GROUP_TYPE_INDEX,
    DECLINE_APPLICATION_INVITE_SUCCESS_TYPE_INDEX, DECLINE_APPLICATION_INVITE_TYPE_INDEX,
    GET_GROUP_LIST_TYPE_INDEX, GET_GROUP_SUCCESS_TYPE_INDEX, GET_GROUP_TYPE_INDEX, GroupFinderCall,
    GroupFinderGroupMetadata, REJECT_APPLICATION_SUCCESS_TYPE_INDEX, REJECT_APPLICATION_TYPE_INDEX,
    REMOVE_APPLICATION_SUCCESS_TYPE_INDEX, REMOVE_APPLICATION_TYPE_INDEX, REMOVE_MEMBER_TYPE_INDEX,
    SUBMIT_APPLICATION_SUCCESS_TYPE_INDEX, SUBMIT_APPLICATION_TYPE_INDEX,
    UPDATE_GROUP_SUCCESS_TYPE_INDEX, UPDATE_GROUP_TYPE_INDEX, UPDATE_MEMBER_TYPE_INDEX,
    decline_reason_name,
};
use nw_messages::social::groups::{
    CHOOSE_ROLE_TYPE_INDEX, GROUP_PING_TYPE_INDEX, GroupCall, KICK_VOTE_TYPE_INDEX,
    MOVE_RAID_MEMBER_TYPE_INDEX, RAID_PERMISSION_ASSISTANT, RAID_PERMISSION_LEADER,
    SET_RAID_PERMISSION_TYPE_INDEX, SWAP_RAID_MEMBERS_TYPE_INDEX,
};
use nw_messages::social::guilds::{
    CREATE_INVITE_TYPE_INDEX, GuildCall, REMOVE_MEMBER_TYPE_INDEX as REMOVE_COMPANY_MEMBER,
    RESPOND_TO_INVITE_TYPE_INDEX, SET_MEMBER_RANK_TYPE_INDEX,
};
use nw_messages::social::players::{
    CLEAR_SOCIAL_BLOCK_TYPE_INDEX, FRIEND_STATUS_CHANGE_TYPE_INDEX, PlayerCall,
    SEARCH_PLAYERS_TYPE_INDEX, SET_SOCIAL_BLOCK_TYPE_INDEX, STREAMER_MODE_SYNC_TYPE_INDEX,
    STREAMER_MODE_TRADE,
};

use crate::brain::distance;
use crate::errand::Scene;
use crate::pairs::{Partner, Post};
use crate::quest::QuestNext;
use crate::sends::Fill;
use crate::social::{Finder, with_name};
use crate::tour::{
    ActOf, COMPANY_NOTE, Doing, Notes, Visit, bag_stack, company, company_create, company_deposit,
    company_leave, company_message, company_withdraw, own_place, play, request_id, result,
};
use crate::world::World;

/// How long a bot waits for the partner at the begin of a stop or for the walk of the two to
/// each other, ms: the partner may still play its course.
const PARTNER_COMES_MS: u64 = 600_000;
/// How long an act waits for what the partner does, ms.
const PARTNER_ACTS_MS: u64 = 60_000;
/// How long the duel may take, ms.
const DUEL_MS: u64 = 180_000;
/// How near the partner the second bot walks, and how near the two then are, m.
const WALK_UP_M: f32 = 2.0;
const NEAR_M: f32 = 4.0;
/// The coins one bot gives the other, hundredths.
const TRADE_COINS: u64 = 100;
/// How many of an item it gives.
const TRADE_COUNT: u32 = 1;
/// The company ranks of a member who goes one rank up and down again (0 governor, 1 consul, 2
/// officer, 3 settler; `ranks-rights-compagny`).
const OFFICER: u8 = 2;
const SETTLER: u8 = 3;
/// The chat line of the bots.
const CHAT_LINE: &str = "Hello";
const AREA: u32 = ChatChannel::Area as u32;
const GLOBAL: u32 = ChatChannel::Global as u32;
const COMPANY: u32 = ChatChannel::Guild as u32;
const GROUP: u32 = ChatChannel::Group as u32;
const RAID: u32 = ChatChannel::Raid as u32;
const WHISPER: u32 = ChatChannel::Whisper as u32;
const RECRUITMENT: u32 = ChatChannel::Recruitment as u32;
/// The kind of the ping (Observed: 4 of the 7 retail pings that name a place; the empty one of
/// each login has 0).
const PING_KIND: u8 = 2;
/// The first two groups of a raid.
const FIRST_GROUP: u8 = 0;
const SECOND_GROUP: u8 = 1;
/// The expedition of the listing (Observed: 9 of 10 retail listings, 48 of 50 list calls).
const FINDER_MODE: &str = "DungeonAmrine";
/// The two titles of the listing.
const FINDER_TITLE: &str = "Two of us";
const FINDER_NEW_TITLE: &str = "Still two of us";
/// The role in the listing (Observed: 3 in every retail listing, application and confirm), and
/// the one the leader changes to.
const FINDER_ROLE: u8 = 3;
const FINDER_NEW_ROLE: u8 = 2;
/// The bytes of a listing whose meaning is Unknown (Observed: the first three in 10 of 10 retail
/// listings, the last three in 9 of 10; one has `00 08 00`).
const FINDER_FLAGS: [u8; 3] = [1, 0, 0];
const FINDER_TAIL_FLAGS: [u8; 3] = [0, 0x1c, 0];
/// The filter flag, the page and the reason byte of the finder calls (Observed: these in every
/// retail 1960 and 3245).
const FINDER_FILTER: u8 = 1;
const FIRST_PAGE: u16 = 0;
const DECLINE_REASON: u8 = 0;
/// The requests of 6533.
const FRIEND_INVITE: u32 = 1;
pub(crate) const FRIEND_ACCEPT: u32 = 2;
/// The game mode of a duel (CRC-32 of its lowercase id).
pub(crate) static DUEL_MODE: LazyLock<u32> = LazyLock::new(|| lowercase_crc32("duel"));

/// What the acts of a stop know of the partner and leave for each other.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DuetNotes {
    partner: Partner,
    /// Whether the bot is the first one of the pair.
    first: bool,
    /// The stop the bot plays.
    stop: usize,
    /// When the current act came up, ms.
    act_ms: u64,
    /// How many chat lines the bot had at the begin of the stop.
    line_count: u64,
    /// The bag and the coins before a trade.
    before: (BTreeMap<u32, u32>, u64),
    /// The bag and the coins after it.
    after: (BTreeMap<u32, u32>, u64),
    /// The group entities of the bot and of the partner before a move.
    groups: [Option<u64>; 2],
    /// The Group Finder before the last call.
    finder: Finder,
    /// Whether an invite came while the bot blocked them.
    invited: bool,
}

/// One stop of the two bots.
#[derive(Debug, Clone, Copy)]
struct Stop {
    name: &'static str,
    first: &'static [ActOf],
    second: &'static [ActOf],
}

/// Both bots leave what an earlier stop or run left them in.
const ALONE: &[ActOf] = &[
    trade_out,
    finder_out,
    group_quit,
    group_left,
    company_out,
    company_left,
];
/// A trade in which the bot asks, gives an item and coins and gets nothing.
const GIVE: &[ActOf] = &[
    trade_out,
    near,
    trade_ask,
    trade_opened,
    trade_open,
    offer_item,
    offer_coins,
    offered,
    trade_lock,
    both_locked,
    trade_confirm,
    traded,
];
/// The other side of [`GIVE`].
const TAKE: &[ActOf] = &[
    trade_out,
    near,
    trade_accept,
    trade_opened,
    trade_open,
    offer_seen,
    trade_lock,
    both_locked,
    trade_confirm,
    traded,
];

/// The stops, in the order the bots do them.
const STOPS: &[Stop] = &[
    Stop {
        name: "alone",
        first: ALONE,
        second: ALONE,
    },
    Stop {
        name: "trade",
        first: GIVE,
        second: TAKE,
    },
    Stop {
        name: "trade back",
        first: TAKE,
        second: GIVE,
    },
    Stop {
        name: "trade cancelled",
        first: &[
            trade_out,
            near,
            trade_ask,
            trade_opened,
            trade_open,
            offer_item,
            offer_coins,
            offered,
            trade_cancel,
            nothing_moved,
        ],
        second: &[
            trade_out,
            near,
            trade_accept,
            trade_opened,
            trade_open,
            offer_seen,
            nothing_moved,
        ],
    },
    Stop {
        name: "trade refused",
        first: &[near, trade_ask, trade_refused],
        second: &[near, trade_refuse, invite_gone],
    },
    Stop {
        name: "trade blocked",
        first: &[
            near,
            partner_played::<INVITE_OPTION, 1>,
            trade_ask_blocked,
            partner_played::<INVITE_OPTION, 2>,
        ],
        second: &[
            near,
            trade_block,
            partner_played::<ASK_BLOCKED, 1>,
            watch_invites,
            trade_allow,
            never_invited,
        ],
    },
    Stop {
        name: "company",
        first: &[
            company_create,
            in_company,
            company_ask,
            company_joined,
            rank_up,
            partner_officer,
            rank_down,
            partner_settler,
            company_message,
            company_noted,
            say::<COMPANY>,
            heard::<COMPANY>,
            company_deposit,
            company_withdraw,
            company_kick,
            company_parted,
            company_ask,
            company_joined,
            company_parted,
            company_leave,
            company_left,
        ],
        second: &[
            company_accept,
            in_company,
            own_officer,
            own_settler,
            company_noted,
            say::<COMPANY>,
            heard::<COMPANY>,
            company_lost,
            company_accept,
            in_company,
            company_leave,
            company_left,
        ],
    },
    Stop {
        name: "alone after the company",
        first: ALONE,
        second: ALONE,
    },
    Stop {
        name: "group",
        first: &[
            group_ask,
            in_group,
            say::<GROUP>,
            heard::<GROUP>,
            choose_role,
            role_seen,
            ping,
            ping_seen,
            group_kick,
            group_lost,
            group_ask,
            in_group,
            group_quit,
            group_left,
        ],
        second: &[
            group_accept,
            in_group,
            say::<GROUP>,
            heard::<GROUP>,
            choose_role,
            role_seen,
            group_lost,
            group_accept,
            in_group,
            partner_out,
            group_quit,
            group_left,
        ],
    },
    Stop {
        name: "alone after the group",
        first: ALONE,
        second: ALONE,
    },
    Stop {
        name: "raid",
        first: &[
            group_ask,
            in_group,
            raid_convert,
            in_raid,
            say::<RAID>,
            heard::<RAID>,
            raid_assistant,
            partner_assistant,
            raid_move,
            raid_moved,
            raid_swap,
            raid_swapped,
            raid_lead,
            partner_leads,
            together,
            partner_out,
            group_quit,
            group_left,
        ],
        second: &[
            group_accept,
            in_group,
            in_raid,
            say::<RAID>,
            heard::<RAID>,
            own_assistant,
            own_lead,
            raid_move_back,
            together,
            group_quit,
            group_left,
        ],
    },
    Stop {
        name: "alone after the raid",
        first: ALONE,
        second: ALONE,
    },
    Stop {
        name: "group finder",
        first: &[
            finder_create,
            finder_listed,
            finder_subscribe,
            finder_update,
            finder_answered::<UPDATE_GROUP_SUCCESS_TYPE_INDEX>,
            partner_played::<APPLY, 2>,
            finder_reject,
            finder_answered::<REJECT_APPLICATION_SUCCESS_TYPE_INDEX>,
            partner_played::<APPLY, 3>,
            finder_accept,
            finder_answered::<ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX>,
            partner_played::<APPLY, 4>,
            finder_accept,
            finder_answered::<ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX>,
            partner_played::<CONFIRM, 1>,
            finder_convert,
            in_group,
            partner_out,
            group_quit,
            group_left,
        ],
        second: &[
            partner_played::<UPDATE, 1>,
            finder_list,
            finder_found,
            finder_read,
            finder_answered::<GET_GROUP_SUCCESS_TYPE_INDEX>,
            finder_apply,
            finder_answered::<SUBMIT_APPLICATION_SUCCESS_TYPE_INDEX>,
            finder_withdraw,
            finder_answered::<REMOVE_APPLICATION_SUCCESS_TYPE_INDEX>,
            finder_apply,
            finder_told::<APPLICATION_REJECTED_TYPE_INDEX>,
            finder_apply,
            finder_accepted,
            finder_decline,
            finder_answered::<DECLINE_APPLICATION_INVITE_SUCCESS_TYPE_INDEX>,
            finder_apply,
            finder_accepted,
            finder_confirm,
            finder_answered::<CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX>,
            partner_played::<CONVERT, 1>,
            finder_convert_confirm,
            in_group,
            group_quit,
            group_left,
        ],
    },
    Stop {
        name: "alone after the group finder",
        first: ALONE,
        second: ALONE,
    },
    Stop {
        name: "listing invite",
        first: &[
            finder_create,
            finder_listed,
            finder_add,
            finder_joined,
            finder_out,
        ],
        second: &[
            finder_accepted,
            finder_confirm,
            finder_answered::<CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX>,
        ],
    },
    Stop {
        name: "alone after the listing invite",
        first: ALONE,
        second: ALONE,
    },
    Stop {
        name: "block",
        first: &[block, blocked, unblock, unblocked],
        second: &[],
    },
    Stop {
        name: "mute",
        first: &[mute, muted, unmute, unmuted],
        second: &[],
    },
    Stop {
        name: "friends",
        first: &[friend_ask, friends],
        second: &[friend_accept, friends],
    },
    Stop {
        name: "chat",
        first: CHAT,
        second: CHAT,
    },
    Stop {
        name: "player search",
        first: &[search],
        second: &[search],
    },
    Stop {
        name: "duel",
        first: &[near, duel_ask, duel_on, duel_fight],
        second: &[near, duel_accept, duel_on, duel_fight],
    },
];

/// The last byte of a mute and of its end (retail: 0 in all 3 calls).
const MUTE_FLAG: u8 = 0;
/// The most players a search asks for (retail: 25 in 16 of 20 searches, 1 in the others).
const SEARCH_LIMIT: u32 = 25;

/// The lines both bots say and hear.
const CHAT: &[ActOf] = &[
    near,
    say::<AREA>,
    heard::<AREA>,
    say::<GLOBAL>,
    heard::<GLOBAL>,
    say::<RECRUITMENT>,
    heard::<RECRUITMENT>,
    whisper,
    heard::<WHISPER>,
];

/// The recipes one bot waits for that the server tells it nothing of, as [`partner_played`]
/// names them.
const TOLD_RECIPES: [&str; 6] = [
    "finder_apply",
    "finder_confirm",
    "finder_convert",
    "finder_update",
    "invite_option",
    "trade_ask_blocked",
];
const APPLY: usize = 0;
const CONFIRM: usize = 1;
const CONVERT: usize = 2;
const UPDATE: usize = 3;
const INVITE_OPTION: usize = 4;
const ASK_BLOCKED: usize = 5;
/// How long the bot looks for an invite it blocked, ms (retail invites show after 64 to 102 ms).
const BLOCKED_INVITE_MS: u64 = 3_000;
/// The activity of a trade invite (CRC-32 of its lowercase name).
static TRADE_ACTIVITY: LazyLock<u32> = LazyLock::new(|| lowercase_crc32("trade"));

/// The partner's character id.
fn partner(notes: &Notes) -> Result<String, String> {
    let character = notes.duet.partner.character.clone();
    character.ok_or_else(|| "the partner is not known".to_owned())
}

/// The own character id.
fn own(scene: &Scene<'_>) -> Result<String, String> {
    let own = scene.world.social().own();
    own.map(str::to_owned)
        .ok_or_else(|| "the own character id is not known".to_owned())
}

/// The end of an act that waits for `seen`, which the partner brings: the bot waits for it for
/// [`PARTNER_ACTS_MS`] and then fails with `missing`.
fn until(scene: &Scene<'_>, notes: &Notes, seen: bool, missing: &str) -> Doing {
    if seen {
        Doing::Seen
    } else if scene.now_ms < notes.duet.act_ms + PARTNER_ACTS_MS {
        Doing::Wait
    } else {
        Doing::Failed(missing.to_owned())
    }
}

/// The play of `recipe` once `ready`, for which the partner must do something first.
fn once(
    scene: &Scene<'_>,
    notes: &Notes,
    ready: bool,
    recipe: &'static str,
    missing: &str,
) -> Doing {
    match until(scene, notes, ready, missing) {
        Doing::Seen => play(recipe, Vec::new()),
        waits => waits,
    }
}

/// The play of `recipe` when `needed`; else the act is over.
fn when(needed: bool, recipe: &'static str) -> Doing {
    if needed {
        play(recipe, Vec::new())
    } else {
        Doing::Seen
    }
}

/// The play of `recipe` with the social call `call`.
fn social(recipe: &'static str, type_index: u64, call: SocialCall) -> Doing {
    play(recipe, vec![(type_index, Fill::Social(call))])
}

/// The bag and the coins.
fn belongings(world: &World) -> (BTreeMap<u32, u32>, u64) {
    (world.held_items(), world.coins())
}

/// The second bot walks to the first one.
fn near(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let post = notes.duet.partner.post.as_ref();
    let post = post.ok_or("the place of the partner is not known")?;
    if post.level != scene.world.level_folder() {
        return Ok(until(
            scene,
            notes,
            false,
            "the partner is in another level",
        ));
    }
    let far_m = distance(scene.here, post.place);
    let has_time = scene.now_ms < notes.duet.act_ms + PARTNER_COMES_MS;
    if !notes.duet.first && far_m > WALK_UP_M && has_time {
        return Ok(Doing::Walk(post.place, WALK_UP_M));
    }
    Ok(if far_m <= NEAR_M {
        Doing::Seen
    } else if has_time {
        // The second bot is on its way.
        Doing::Wait
    } else {
        Doing::Failed("the partner did not come near".to_owned())
    })
}

/// The partner played the recipe `TOLD_RECIPES[RECIPE]` `TIMES` times in this stop.
fn partner_played<const RECIPE: usize, const TIMES: usize>(
    scene: &Scene<'_>,
    notes: &mut Notes,
) -> Result<Doing, String> {
    let recipe = TOLD_RECIPES[RECIPE];
    let seen = notes.duet.partner.post.as_ref().is_some_and(|post| {
        let played = post.played.iter().filter(|played| **played == recipe);
        post.stop > notes.duet.stop || played.count() >= TIMES
    });
    Ok(until(
        scene,
        notes,
        seen,
        &format!("the partner did not play {recipe} {TIMES} times"),
    ))
}

fn trade_out(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(when(scene.world.social().trade().open, "trade_cancel"))
}

fn trade_ask(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    partner(notes)?;
    notes.duet.before = belongings(scene.world);
    Ok(play("trade_invite", Vec::new()))
}

fn trade_accept(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    notes.duet.before = belongings(scene.world);
    Ok(once(
        scene,
        notes,
        scene.world.generic_invite(),
        "trade_accept",
        "no invite to a trade came",
    ))
}

fn trade_opened(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let open = scene.world.social().trade().open;
    Ok(until(scene, notes, open, "the trade did not open"))
}

/// The trade window opens: the first offer is empty.
fn trade_open(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let offer = Fill::TradeItems(Vec::new());
    Ok(play(
        "trade_open",
        vec![(UPDATE_OFFERED_ITEMS_TYPE_INDEX, offer)],
    ))
}

fn offer_item(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let (_, item) = bag_stack(scene, |item| item.flags & (ITEM_BOUND | ITEM_LOCKED) == 0)
        .ok_or("no item of the bag may go to another player")?;
    let offer = Fill::TradeItems(vec![OfferedStack {
        instance: item.instance,
        quantity: u64::from(TRADE_COUNT),
    }]);
    Ok(play(
        "trade_items",
        vec![(UPDATE_OFFERED_ITEMS_TYPE_INDEX, offer)],
    ))
}

fn offer_coins(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    if scene.world.coins() < TRADE_COINS {
        return Err("the bot has too few coins".to_owned());
    }
    let offer = Fill::Coins(TRADE_COINS);
    Ok(play(
        "trade_coins",
        vec![(UPDATE_OFFERED_COIN_TYPE_INDEX, offer)],
    ))
}

fn offered(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let own = &scene.world.social().trade().own;
    let seen = !own.items.is_empty() && own.coins == TRADE_COINS;
    Ok(result(
        scene,
        notes,
        seen,
        "the own offer does not show the item and the coins",
    ))
}

fn offer_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let other = &scene.world.social().trade().other;
    let seen = !other.items.is_empty() && other.coins == TRADE_COINS;
    Ok(until(
        scene,
        notes,
        seen,
        "the offer of the partner does not show the item and the coins",
    ))
}

fn trade_lock(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(play("trade_lock", Vec::new()))
}

fn both_locked(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let trade = scene.world.social().trade();
    let seen = trade.own.locked && trade.other.locked;
    Ok(until(scene, notes, seen, "the two offers are not locked"))
}

fn trade_confirm(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    notes.duet.after = scene.world.after_trade();
    Ok(play("trade_confirm", Vec::new()))
}

/// Each side has what the locked offers say.
fn traded(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let trade = scene.world.social().trade();
    if let Some(reason) = trade.ended.filter(|reason| *reason != failure::NONE) {
        return Ok(Doing::Failed(format!("the trade ended with {reason}")));
    }
    let seen = !trade.open && belongings(scene.world) == notes.duet.after;
    Ok(until(
        scene,
        notes,
        seen,
        "the item and the coins did not change hands",
    ))
}

fn trade_cancel(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(play("trade_cancel", Vec::new()))
}

/// The trade is over and each side has what it had.
fn nothing_moved(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let trade = scene.world.social().trade();
    let over = !trade.open && trade.ended == Some(failure::TRADE_CANCELED);
    if over && belongings(scene.world) != notes.duet.before {
        return Ok(Doing::Failed(
            "the cancelled trade changed the bag or the coins".to_owned(),
        ));
    }
    Ok(until(
        scene,
        notes,
        over,
        "the trade did not end as cancelled",
    ))
}

fn trade_refuse(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(once(
        scene,
        notes,
        scene.world.generic_invite(),
        "trade_refuse",
        "no invite to a trade came",
    ))
}

/// The switch "block trade invites": the streamer settings and the invite option in one frame
/// (CAP-0058, 1794066174173 ms).
fn trade_switch(blocked: bool) -> Doing {
    let bits = if blocked { STREAMER_MODE_TRADE } else { 0 };
    let settings = SocialCall::Player(PlayerCall::StreamerMode {
        settings: bits.to_le_bytes(),
    });
    let option = Fill::InviteOption {
        activity: *TRADE_ACTIVITY,
        enabled: !blocked,
    };
    play(
        "invite_option",
        vec![
            (STREAMER_MODE_SYNC_TYPE_INDEX, Fill::Social(settings)),
            (OPTION_CHANGED_TYPE_INDEX, option),
        ],
    )
}

fn trade_block(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    notes.duet.invited = false;
    Ok(trade_switch(true))
}

fn trade_allow(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(trade_switch(false))
}

fn trade_ask_blocked(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    partner(notes)?;
    Ok(play("trade_ask_blocked", Vec::new()))
}

/// The bot looks for an invite for a moment; [`never_invited`] judges once they are let through
/// again.
fn watch_invites(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    notes.duet.invited |= scene.world.generic_invite();
    Ok(if scene.now_ms < notes.duet.act_ms + BLOCKED_INVITE_MS {
        Doing::Wait
    } else {
        Doing::Seen
    })
}

fn never_invited(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(if notes.duet.invited {
        Doing::Failed("a blocked trade invite came".to_owned())
    } else {
        Doing::Seen
    })
}

fn invite_gone(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let gone = !scene.world.generic_invite();
    Ok(result(scene, notes, gone, "the refused invite stays"))
}

/// The partner is through with the refusal, the invite is gone and no trade is open.
fn trade_refused(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    if scene.world.social().trade().open {
        return Ok(Doing::Failed("the refused trade opened".to_owned()));
    }
    let post = notes.duet.partner.post.as_ref();
    let over =
        post.is_some_and(|post| post.stop > notes.duet.stop) && !scene.world.generic_invite();
    Ok(until(
        scene,
        notes,
        over,
        "the partner did not refuse the trade",
    ))
}

fn company_out(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(when(scene.world.holdings().in_company(), "company_leave"))
}

fn company_left(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let left = !scene.world.holdings().in_company();
    Ok(result(scene, notes, left, "the bot is still in a company"))
}

fn in_company(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let member = scene.world.holdings().in_company();
    Ok(result(scene, notes, member, "the bot is in no company"))
}

fn company_ask(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let character = partner(notes)?;
    let post = notes.duet.partner.post.as_ref();
    if post.is_none_or(|post| post.faction != scene.world.faction()) {
        return Err("the partner is of another faction".to_owned());
    }
    let call = GuildCall::Invite { character };
    Ok(company("company_invite", CREATE_INVITE_TYPE_INDEX, call))
}

fn company_accept(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let invite = scene.world.social().company().invite_of(&partner(notes)?);
    let Some(guild) = invite else {
        return Ok(until(scene, notes, false, "no company invite came"));
    };
    let call = GuildCall::RespondToInvite {
        guild,
        accept: true,
    };
    Ok(company(
        "company_answer",
        RESPOND_TO_INVITE_TYPE_INDEX,
        call,
    ))
}

fn company_joined(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let member = scene.world.social().company().has(&partner(notes)?);
    Ok(until(
        scene,
        notes,
        member,
        "the partner is not in the company",
    ))
}

fn company_parted(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let gone = !scene.world.social().company().has(&partner(notes)?);
    Ok(until(
        scene,
        notes,
        gone,
        "the partner is still in the company",
    ))
}

fn give_rank(notes: &Notes, rank: u8) -> Result<Doing, String> {
    let call = GuildCall::SetRank {
        character: partner(notes)?,
        rank,
    };
    Ok(company("company_rank", SET_MEMBER_RANK_TYPE_INDEX, call))
}

fn rank_up(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    give_rank(notes, OFFICER)
}

fn rank_down(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    give_rank(notes, SETTLER)
}

/// The member `character` has the rank `rank`.
fn has_rank(scene: &Scene<'_>, notes: &Notes, character: &str, rank: u8) -> Doing {
    let seen = scene.world.social().company().rank_of(character) == Some(u16::from(rank));
    until(
        scene,
        notes,
        seen,
        &format!("the company rank is not {rank}"),
    )
}

fn partner_officer(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(has_rank(scene, notes, &partner(notes)?, OFFICER))
}

fn partner_settler(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(has_rank(scene, notes, &partner(notes)?, SETTLER))
}

fn own_officer(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(has_rank(scene, notes, &own(scene)?, OFFICER))
}

fn own_settler(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(has_rank(scene, notes, &own(scene)?, SETTLER))
}

fn company_noted(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.social().company().note() == COMPANY_NOTE;
    Ok(until(
        scene,
        notes,
        seen,
        "the message of the company did not come",
    ))
}

fn company_kick(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let character = partner(notes)?;
    let call = GuildCall::RemoveMember { character };
    Ok(company("company_kick", REMOVE_COMPANY_MEMBER, call))
}

/// The partner removes the bot.
fn company_lost(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let gone = !scene.world.holdings().in_company();
    Ok(until(scene, notes, gone, "the bot was not removed"))
}

/// The bot leaves its group, when it is in one.
fn group_quit(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(when(scene.world.own_group().is_some(), "group_leave"))
}

fn group_left(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let left = scene.world.own_group().is_none();
    Ok(result(scene, notes, left, "the bot is still in a group"))
}

/// The partner left the group, or the group ended with that.
fn partner_out(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let [_, partner] = group_entities(scene, notes)?;
    let gone = scene.world.own_group().is_none() || partner.is_none();
    Ok(until(
        scene,
        notes,
        gone,
        "the partner did not leave the group",
    ))
}

/// The group ends by what the partner does.
fn group_lost(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let gone = scene.world.own_group().is_none();
    Ok(until(scene, notes, gone, "the group did not end"))
}

fn group_ask(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    partner(notes)?;
    Ok(play("group_invite_and_accept", Vec::new()))
}

fn group_accept(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(once(
        scene,
        notes,
        scene.world.group_invite().is_some(),
        "group_accept",
        "no group invite came",
    ))
}

fn in_group(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let member = scene.world.own_group().is_some();
    Ok(until(scene, notes, member, "the bot is in no group"))
}

/// The role of the bot: the two differ.
fn own_role(notes: &Notes) -> u8 {
    if notes.duet.first {
        *CHOOSABLE_ROLES.start()
    } else {
        *CHOOSABLE_ROLES.end()
    }
}

fn choose_role(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let role = own_role(notes);
    let call = SocialCall::Group(GroupCall::ChooseRole { role });
    Ok(social("group_role", CHOOSE_ROLE_TYPE_INDEX, call))
}

fn role_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let own = own(scene)?;
    let fellow = scene.world.social().fellow(&own);
    let seen = fellow.is_some_and(|(_, fellow)| fellow.role == own_role(notes));
    Ok(result(
        scene,
        notes,
        seen,
        "the group does not show the role",
    ))
}

fn ping(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    let ping = PingData {
        kind: PING_KIND,
        position_bits: own_place(scene)?.map(f32::to_bits),
        shout: false,
    };
    let call = SocialCall::Group(GroupCall::Ping { ping });
    Ok(social("group_ping", GROUP_PING_TYPE_INDEX, call))
}

fn ping_seen(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let own = own(scene)?;
    let fellow = scene.world.social().fellow(&own);
    let seen = fellow.is_some_and(|(_, fellow)| fellow.pings > 0);
    Ok(result(
        scene,
        notes,
        seen,
        "the group does not show the ping",
    ))
}

fn group_kick(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let character = partner(notes)?;
    let call = SocialCall::Group(GroupCall::KickVote { character });
    Ok(social("group_kick", KICK_VOTE_TYPE_INDEX, call))
}

fn raid_convert(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(play("raid_convert", Vec::new()))
}

fn in_raid(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let member = scene.world.group_raid().is_some();
    Ok(until(scene, notes, member, "the group is no raid"))
}

fn give_right(notes: &Notes, permission: u8) -> Result<Doing, String> {
    let call = SocialCall::Group(GroupCall::SetRaidPermission {
        character: partner(notes)?,
        permission,
    });
    Ok(social(
        "raid_permission",
        SET_RAID_PERMISSION_TYPE_INDEX,
        call,
    ))
}

fn raid_assistant(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    give_right(notes, RAID_PERMISSION_ASSISTANT)
}

fn raid_lead(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    give_right(notes, RAID_PERMISSION_LEADER)
}

/// The group shows the flag `flag` at `character`.
fn has_flag(scene: &Scene<'_>, notes: &Notes, character: &str, flag: u8, missing: &str) -> Doing {
    let fellow = scene.world.social().fellow(character);
    let seen = fellow.is_some_and(|(_, fellow)| fellow.flags & flag == flag);
    until(scene, notes, seen, missing)
}

const NO_ASSISTANT: &str = "the group shows no raid assistant";
const NO_RAID_LEADER: &str = "the raid did not change its leader";

fn partner_assistant(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let partner = partner(notes)?;
    Ok(has_flag(
        scene,
        notes,
        &partner,
        FLAG_RAID_ASSISTANT,
        NO_ASSISTANT,
    ))
}

fn own_assistant(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(has_flag(
        scene,
        notes,
        &own(scene)?,
        FLAG_RAID_ASSISTANT,
        NO_ASSISTANT,
    ))
}

fn partner_leads(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let partner = partner(notes)?;
    Ok(has_flag(
        scene,
        notes,
        &partner,
        FLAG_RAID_LEADER,
        NO_RAID_LEADER,
    ))
}

fn own_lead(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(has_flag(
        scene,
        notes,
        &own(scene)?,
        FLAG_RAID_LEADER,
        NO_RAID_LEADER,
    ))
}

/// The group entities of the bot and of the partner.
fn group_entities(scene: &Scene<'_>, notes: &Notes) -> Result<[Option<u64>; 2], String> {
    let of = |character: &str| {
        let fellow = scene.world.social().fellow(character);
        fellow.map(|(entity, _)| entity)
    };
    Ok([of(&own(scene)?), of(&partner(notes)?)])
}

fn move_partner(notes: &Notes, group: u8) -> Result<Doing, String> {
    let call = SocialCall::Group(GroupCall::MoveRaidMember {
        character: partner(notes)?,
        group,
    });
    Ok(social("raid_move", MOVE_RAID_MEMBER_TYPE_INDEX, call))
}

fn raid_move(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    notes.duet.groups = group_entities(scene, notes)?;
    move_partner(notes, SECOND_GROUP)
}

fn raid_moved(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let [_, now] = group_entities(scene, notes)?;
    let [_, was] = notes.duet.groups;
    Ok(result(
        scene,
        notes,
        now != was,
        "the partner is in the same group of the raid",
    ))
}

fn raid_swap(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    notes.duet.groups = group_entities(scene, notes)?;
    let call = SocialCall::Group(GroupCall::SwapRaidMembers {
        first: own(scene)?,
        second: partner(notes)?,
    });
    Ok(social("raid_swap", SWAP_RAID_MEMBERS_TYPE_INDEX, call))
}

fn raid_swapped(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let [now, _] = group_entities(scene, notes)?;
    let [was, _] = notes.duet.groups;
    Ok(result(
        scene,
        notes,
        now.is_some() && now != was,
        "the bot is in the same group of the raid",
    ))
}

/// The new leader brings the first bot back into its own group: only a leader can.
fn raid_move_back(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    move_partner(notes, FIRST_GROUP)
}

fn together(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let [own, partner] = group_entities(scene, notes)?;
    Ok(until(
        scene,
        notes,
        own.is_some() && own == partner,
        "the two bots are in two groups of the raid",
    ))
}

/// The play of `recipe` with the Group Finder calls `calls`.
fn finder(
    scene: &Scene<'_>,
    notes: &mut Notes,
    recipe: &'static str,
    calls: Vec<(u64, GroupFinderCall)>,
) -> Doing {
    notes.duet.finder = scene.world.social().finder().clone();
    let fills = calls
        .into_iter()
        .map(|(type_index, call)| (type_index, Fill::Social(SocialCall::GroupFinder(call))))
        .collect();
    play(recipe, fills)
}

/// How often the answer `type_index` came since the last call.
fn new_answers(scene: &Scene<'_>, notes: &Notes, type_index: u64) -> u32 {
    let now = scene.world.social().finder().answers(type_index);
    now.saturating_sub(notes.duet.finder.answers(type_index))
}

/// The answer `ANSWER` to the last call of the bot.
fn finder_answered<const ANSWER: u64>(
    scene: &Scene<'_>,
    notes: &mut Notes,
) -> Result<Doing, String> {
    let seen = new_answers(scene, notes, ANSWER) > 0;
    let missing = format!("the answer {ANSWER} did not come");
    Ok(result(scene, notes, seen, &missing))
}

/// The message `ANSWER` that the act of the partner brings.
fn finder_told<const ANSWER: u64>(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = new_answers(scene, notes, ANSWER) > 0;
    let missing = format!("the message {ANSWER} did not come");
    Ok(until(scene, notes, seen, &missing))
}

fn listing_data(title: &str) -> GroupFinderGroupMetadata {
    GroupFinderGroupMetadata {
        flags: FINDER_FLAGS,
        game_mode_crc: lowercase_crc32(FINDER_MODE),
        mutator_crc: 0,
        min_level: 0,
        min_gear_score: 0,
        tail_flags: FINDER_TAIL_FLAGS,
        title: title.as_bytes().to_vec(),
        created_ns: 0,
    }
}

/// The listing of the partner.
fn partner_listing(scene: &Scene<'_>, notes: &Notes) -> Result<[u8; RAW_ID_LEN], String> {
    let listing = scene.world.social().finder().listing_of(&partner(notes)?);
    listing.ok_or_else(|| "the listing of the partner is not on the page".to_owned())
}

/// The own listing.
fn own_listing(scene: &Scene<'_>) -> Result<[u8; RAW_ID_LEN], String> {
    let listing = scene.world.social().finder().listing();
    listing.ok_or_else(|| "the bot has no listing".to_owned())
}

/// The bot leaves its listing: the one of a leader ends.
fn finder_out(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    if own_listing(scene).is_err() {
        return Ok(Doing::Seen);
    }
    let call = GroupFinderCall::RemoveMember {
        character_id: own(scene)?,
    };
    Ok(finder(
        scene,
        notes,
        "finder_remove",
        vec![(REMOVE_MEMBER_TYPE_INDEX, call)],
    ))
}

fn finder_create(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::CreateGroup {
        metadata: listing_data(FINDER_TITLE),
        role: FINDER_ROLE,
        role_sets: Vec::new(),
    };
    Ok(finder(
        scene,
        notes,
        "finder_create",
        vec![(CREATE_GROUP_TYPE_INDEX, call)],
    ))
}

fn finder_listed(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = own_listing(scene).is_ok();
    Ok(result(scene, notes, seen, "the listing was not made"))
}

/// The leader invites the partner straight into its listing (`directInvite` of
/// `playerflyouthandler.luac`).
fn finder_add(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let member = Fill::Character(partner(notes)?);
    Ok(play(
        "finder_add",
        vec![(ADD_FINDER_MEMBER_TYPE_INDEX, member)],
    ))
}

/// The partner took the invite. The server confirms the call also when it declines the invite right
/// after (CAP-0050 1793933037034 ms).
fn finder_joined(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    match scene.world.social().finder().declined() {
        Some(reason) => {
            let named = with_name(u32::from(reason), decline_reason_name(reason));
            Err(format!(
                "the listing invite was declined for reason {named}"
            ))
        }
        None => partner_played::<CONFIRM, 1>(scene, notes),
    }
}

fn finder_subscribe(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(finder(scene, notes, "finder_subscribe", Vec::new()))
}

fn finder_update(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let role = GroupFinderCall::UpdateMember {
        role: FINDER_NEW_ROLE,
    };
    let data = GroupFinderCall::UpdateGroup {
        metadata: listing_data(FINDER_NEW_TITLE),
    };
    Ok(finder(
        scene,
        notes,
        "finder_update",
        vec![
            (UPDATE_MEMBER_TYPE_INDEX, role),
            (UPDATE_GROUP_TYPE_INDEX, data),
        ],
    ))
}

/// The application of the partner to the own listing: its id is the character id of the player
/// who applies (Observed: one id in the withdrawal, the accept, the confirm and the decline of
/// three applications of one player, CAP-0044).
fn finder_reject(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::RejectApplication {
        group_id: own_listing(scene)?,
        application_id: partner(notes)?,
    };
    Ok(finder(
        scene,
        notes,
        "finder_reject",
        vec![(REJECT_APPLICATION_TYPE_INDEX, call)],
    ))
}

fn finder_accept(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::AcceptApplication {
        group_id: own_listing(scene)?,
        application_id: partner(notes)?,
    };
    Ok(finder(
        scene,
        notes,
        "finder_accept",
        vec![(ACCEPT_APPLICATION_TYPE_INDEX, call)],
    ))
}

fn finder_convert(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(finder(scene, notes, "finder_convert", Vec::new()))
}

fn finder_convert_confirm(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(finder(scene, notes, "finder_convert_confirm", Vec::new()))
}

fn finder_list(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::GetGroupList {
        filter_flag: FINDER_FILTER,
        game_mode_crc: lowercase_crc32(FINDER_MODE),
        page: FIRST_PAGE,
    };
    Ok(finder(
        scene,
        notes,
        "finder_list",
        vec![(GET_GROUP_LIST_TYPE_INDEX, call)],
    ))
}

fn finder_found(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(match partner_listing(scene, notes) {
        Ok(_) => Doing::Seen,
        Err(missing) => result(scene, notes, false, &missing),
    })
}

fn finder_read(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::GetGroup {
        group_id: partner_listing(scene, notes)?,
    };
    Ok(finder(
        scene,
        notes,
        "finder_read",
        vec![(GET_GROUP_TYPE_INDEX, call)],
    ))
}

fn finder_apply(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::SubmitApplication {
        group_id: partner_listing(scene, notes)?,
        role: FINDER_ROLE,
    };
    Ok(finder(
        scene,
        notes,
        "finder_apply",
        vec![(SUBMIT_APPLICATION_TYPE_INDEX, call)],
    ))
}

fn finder_withdraw(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::RemoveApplication {
        group_id: partner_listing(scene, notes)?,
        application_id: own(scene)?,
    };
    Ok(finder(
        scene,
        notes,
        "finder_withdraw",
        vec![(REMOVE_APPLICATION_TYPE_INDEX, call)],
    ))
}

const NOT_ACCEPTED: &str = "the partner did not take the application";

fn finder_accepted(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.social().finder().accepted().is_some();
    Ok(until(scene, notes, seen, NOT_ACCEPTED))
}

fn finder_decline(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::DeclineApplicationInvite {
        group_id: scene
            .world
            .social()
            .finder()
            .accepted()
            .ok_or(NOT_ACCEPTED)?,
        application_id: own(scene)?,
        reason: DECLINE_REASON,
    };
    Ok(finder(
        scene,
        notes,
        "finder_decline",
        vec![(DECLINE_APPLICATION_INVITE_TYPE_INDEX, call)],
    ))
}

fn finder_confirm(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = GroupFinderCall::ConfirmApplicationInvite {
        group_id: scene
            .world
            .social()
            .finder()
            .accepted()
            .ok_or(NOT_ACCEPTED)?,
        application_id: own(scene)?,
        role: FINDER_ROLE,
    };
    Ok(finder(
        scene,
        notes,
        "finder_confirm",
        vec![(CONFIRM_APPLICATION_INVITE_TYPE_INDEX, call)],
    ))
}

fn block(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let character = partner(notes)?;
    let call = SocialCall::Player(PlayerCall::Block { character });
    Ok(social("player_block", SET_SOCIAL_BLOCK_TYPE_INDEX, call))
}

fn blocked(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.social().blocks(&partner(notes)?);
    Ok(result(scene, notes, seen, "the partner is not blocked"))
}

fn unblock(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let character = partner(notes)?;
    let call = SocialCall::Player(PlayerCall::Unblock { character });
    Ok(social(
        "player_unblock",
        CLEAR_SOCIAL_BLOCK_TYPE_INDEX,
        call,
    ))
}

fn unblocked(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = !scene.world.social().blocks(&partner(notes)?);
    Ok(result(scene, notes, seen, "the partner is still blocked"))
}

fn mute(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = SocialCall::Chat(ChatCall::SetMute {
        character: partner(notes)?,
        flag: MUTE_FLAG,
    });
    Ok(social("player_mute", SET_CHAT_MUTE_TYPE_INDEX, call))
}

fn muted(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.social().mutes(&partner(notes)?);
    Ok(result(scene, notes, seen, "the partner is not muted"))
}

fn unmute(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let call = SocialCall::Chat(ChatCall::ClearMute {
        character: partner(notes)?,
        flag: MUTE_FLAG,
    });
    Ok(social("player_unmute", CLEAR_CHAT_MUTE_TYPE_INDEX, call))
}

fn unmuted(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = !scene.world.social().mutes(&partner(notes)?);
    Ok(result(scene, notes, seen, "the partner is still muted"))
}

/// The bot searches the partner by its name; the judge wants the partner in the answer.
fn search(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let name = partner_name(scene, notes)?;
    let call = SocialCall::Player(PlayerCall::Search {
        request: request_id(scene)?,
        name,
        limit: SEARCH_LIMIT,
    });
    Ok(social("player_search", SEARCH_PLAYERS_TYPE_INDEX, call))
}

/// The friend request `request` about the partner.
fn friend(notes: &Notes, recipe: &'static str, request: u32) -> Result<Doing, String> {
    let call = SocialCall::Player(PlayerCall::Friend {
        request,
        character: partner(notes)?,
    });
    Ok(social(recipe, FRIEND_STATUS_CHANGE_TYPE_INDEX, call))
}

fn friend_ask(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    if scene.world.social().is_friend(&partner(notes)?) {
        return Ok(Doing::Seen);
    }
    friend(notes, "friend_request", FRIEND_INVITE)
}

fn friend_accept(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let partner = partner(notes)?;
    let known = scene.world.social();
    if known.is_friend(&partner) {
        Ok(Doing::Seen)
    } else if known.asks_friend(&partner) {
        friend(notes, "friend_accept", FRIEND_ACCEPT)
    } else {
        Ok(until(scene, notes, false, "no friend invite came"))
    }
}

fn friends(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let seen = scene.world.social().is_friend(&partner(notes)?);
    Ok(until(scene, notes, seen, "the partner is no friend"))
}

/// The bot says [`CHAT_LINE`] in the channel `channel`, to the player `to` for a whisper.
fn say_in(channel: u32, to: String) -> Doing {
    let call = SocialCall::Chat(ChatCall::Send {
        channel,
        body: CHAT_LINE.to_owned(),
        recipient_name: to,
        links: Vec::new(),
    });
    social("chat_line", SEND_CHAT_MESSAGE_TYPE_INDEX, call)
}

fn say<const CHANNEL: u32>(_: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    Ok(say_in(CHANNEL, String::new()))
}

/// The name of the partner, as its own lines give it.
fn partner_name(scene: &Scene<'_>, notes: &Notes) -> Result<String, String> {
    let name = scene.world.social().name_of(&partner(notes)?);
    Ok(name
        .ok_or("the name of the partner is not known")?
        .to_owned())
}

fn whisper(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(say_in(WHISPER, partner_name(scene, notes)?))
}

/// The line of the partner in the channel `CHANNEL` came in this stop.
fn heard<const CHANNEL: u32>(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let known = scene.world.social();
    let seen = known.heard(&partner(notes)?, CHANNEL, CHAT_LINE, notes.duet.line_count);
    let missing = format!("the line of the partner in the channel {CHANNEL} did not come");
    Ok(until(scene, notes, seen, &missing))
}

fn duel_ask(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    partner(notes)?;
    Ok(play("duel", Vec::new()))
}

fn duel_accept(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(once(
        scene,
        notes,
        scene.world.generic_invite(),
        "duel_accept",
        "no challenge to a duel came",
    ))
}

fn in_duel(scene: &Scene<'_>) -> bool {
    scene.world.running_mode() == Some(*DUEL_MODE)
}

fn duel_on(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    Ok(until(
        scene,
        notes,
        in_duel(scene),
        "the duel did not start",
    ))
}

/// The bots fight until the server ends the duel.
fn duel_fight(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    if !in_duel(scene) {
        return Ok(Doing::Seen);
    }
    if scene.now_ms >= notes.duet.act_ms + DUEL_MS {
        return Ok(Doing::Failed("the duel did not end".to_owned()));
    }
    let post = notes.duet.partner.post.as_ref();
    Ok(Doing::Fight(post.map_or(scene.here, |post| post.place)))
}

/// The play of one bot of a pair with its partner.
#[derive(Debug, Clone, PartialEq)]
pub struct Duet {
    visits: Vec<Visit>,
    notes: Notes,
    /// Since when the bot waits to begin its stop, ms; `None` once it began.
    waits: Option<u64>,
    /// Whether the bot waits to begin its stop.
    begins: bool,
    /// The recipes played in this stop whose answer had its time.
    played: Vec<&'static str>,
    /// The recipe whose answer has its time now.
    fresh: Option<&'static str>,
    gave_up: BTreeSet<usize>,
}

impl Duet {
    /// The play of the first bot of a pair (`first`) or of the second one.
    pub fn new(first: bool) -> Self {
        Self {
            visits: vec![Visit::default(); STOPS.len()],
            notes: Notes::of_duet(DuetNotes {
                first,
                ..DuetNotes::default()
            }),
            waits: None,
            begins: true,
            played: Vec::new(),
            fresh: None,
            gave_up: BTreeSet::new(),
        }
    }

    /// Takes what is known of the partner now.
    pub fn know(&mut self, partner: Partner) {
        self.notes.duet.partner = partner;
    }

    /// What the bot of `world` tells its partner.
    pub fn post(&self, world: &World) -> Post {
        Post {
            stop: self.notes.duet.stop,
            played: self.played.clone(),
            gave_up: self.gave_up.clone(),
            place: world
                .own_place()
                .map(|place| [place.x, place.y])
                .unwrap_or_default(),
            level: world.level_folder(),
            faction: world.faction(),
        }
    }

    /// The next step.
    pub fn step(&mut self, scene: &Scene<'_>) -> QuestNext {
        let at = self.notes.duet.stop;
        let (Some(stop), Some(visit)) = (STOPS.get(at), self.visits.get_mut(at)) else {
            return QuestNext::Stand;
        };
        if scene.now_ms >= self.notes.from_ms {
            self.played.extend(self.fresh.take());
        }
        let post = self.notes.duet.partner.post.as_ref();
        if self.begins {
            if post.is_some_and(|post| post.stop >= at) {
                self.begins = false;
                self.waits = None;
                self.notes.duet.act_ms = scene.now_ms;
                self.notes.played_ms = scene.now_ms;
                self.notes.duet.line_count = scene.world.social().line_count();
            } else if scene.now_ms >= *self.waits.get_or_insert(scene.now_ms) + PARTNER_COMES_MS {
                visit.failed.push("the partner did not come".to_owned());
                self.notes.duet.stop = STOPS.len();
            }
            return QuestNext::Stand;
        }
        if post.is_some_and(|post| post.gave_up.contains(&at)) {
            visit.failed.push("the partner gave up".to_owned());
            self.leave(true);
            return QuestNext::Stand;
        }
        let acts = stop.acts(self.notes.duet.first);
        let Some(act) = acts.get(visit.played) else {
            self.leave(false);
            return QuestNext::Stand;
        };
        let before = visit.played;
        let next = visit.play(*act, scene, &mut self.notes);
        if visit.played > before {
            self.notes.duet.act_ms = scene.now_ms;
        }
        match next {
            Ok(next) if visit.failed.is_empty() => {
                if let QuestNext::Play { recipe, .. } = &next {
                    self.fresh = Some(*recipe);
                }
                next
            }
            Ok(_) => {
                self.leave(true);
                QuestNext::Stand
            }
            Err(why) => {
                visit.failed.push(why);
                self.leave(true);
                QuestNext::Stand
            }
        }
    }

    /// The bot goes on to its next stop.
    fn leave(&mut self, gave_up: bool) {
        if gave_up {
            self.gave_up.insert(self.notes.duet.stop);
        }
        self.notes.duet.stop += 1;
        self.played.clear();
        self.fresh = None;
        self.begins = true;
    }

    /// Whether every stop is over.
    pub fn over(&self) -> bool {
        self.notes.duet.stop >= STOPS.len()
    }

    /// Whether each stop was played to its end.
    pub fn played_all(&self) -> bool {
        self.over() && self.visits.iter().all(|visit| visit.failed.is_empty())
    }

    /// One report line with each stop.
    pub fn line(&self) -> String {
        let stops: Vec<String> = STOPS
            .iter()
            .zip(&self.visits)
            .map(|(stop, visit)| visit.line(stop.name, stop.acts(self.notes.duet.first).len()))
            .collect();
        format!("with the partner: {}", stops.join(" | "))
    }
}

impl Stop {
    /// The acts of the first bot of the pair (`first`) or of the second one.
    const fn acts(&self, first: bool) -> &'static [ActOf] {
        if first { self.first } else { self.second }
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::ItemRecord;

    use super::*;
    use crate::recipe::read_recipes;
    use crate::social::Social;

    const PARTNER: &str = "07070707-0707-0707-0707-070707070707";
    /// Longer than the pause between two acts, ms.
    const TICK_MS: u64 = 4_000;

    fn scene(world: &World, now_ms: u64) -> Scene<'_> {
        Scene {
            world,
            here: [0.0, 0.0],
            now_ms,
            near: &[],
        }
    }

    fn at_stop(name: &str) -> usize {
        STOPS
            .iter()
            .position(|stop| stop.name == name)
            .expect("a stop")
    }

    /// The bot `first` at the begin of the stop `name`.
    fn duet_at(first: bool, name: &str) -> Duet {
        let mut duet = Duet::new(first);
        duet.notes.duet.stop = at_stop(name);
        duet
    }

    fn partner_with(post: Post) -> Partner {
        Partner {
            character: Some(PARTNER.to_owned()),
            post: Some(post),
        }
    }

    #[test]
    fn a_stop_begins_only_when_both_bots_are_there() {
        let world = World::default();
        let mut first = duet_at(true, "block");
        let stop = at_stop("block");
        first.know(partner_with(Post {
            stop: stop - 1,
            ..Post::default()
        }));
        assert_eq!(first.step(&scene(&world, 0)), QuestNext::Stand);
        assert!(first.begins, "the partner still plays the stop before");
        first.know(partner_with(Post {
            stop,
            ..Post::default()
        }));
        assert_eq!(first.step(&scene(&world, 1)), QuestNext::Stand);
        assert!(matches!(
            first.step(&scene(&world, 2)),
            QuestNext::Play {
                recipe: "player_block",
                ..
            }
        ));
    }

    /// Two bots that read each other's posts: both end the first stop, then the first one asks
    /// for the trade and the second one waits for the invite.
    #[test]
    fn two_bots_go_from_stop_to_stop_together() {
        const STEPS: u64 = 40;
        let world = World::default();
        let mut bots = [Duet::new(true), Duet::new(false)];
        let mut played = [Vec::new(), Vec::new()];
        for step in 0..STEPS {
            for bot in 0..bots.len() {
                let post = bots[1 - bot].post(&world);
                bots[bot].know(partner_with(post));
                if let QuestNext::Play { recipe, .. } = bots[bot].step(&scene(&world, step)) {
                    played[bot].push(recipe);
                }
            }
            let [first, second] = &bots;
            let apart = first.notes.duet.stop.abs_diff(second.notes.duet.stop);
            assert!(apart <= 1, "no bot is a whole stop ahead");
        }
        let trade = at_stop("trade");
        assert!(bots.iter().all(|bot| bot.post(&world).stop == trade));
        assert_eq!(played, [vec!["trade_invite"], Vec::new()]);
    }

    #[test]
    fn a_bot_whose_partner_never_comes_ends_its_play() {
        let world = World::default();
        let mut first = duet_at(true, "alone");
        first.step(&scene(&world, 5));
        assert!(!first.over());
        first.step(&scene(&world, 5 + PARTNER_COMES_MS));
        assert!(first.over() && !first.played_all());
        assert!(first.line().contains("the partner did not come"));
    }

    #[test]
    fn a_stop_the_partner_gave_up_ends_for_both() {
        let world = World::default();
        let stop = at_stop("group");
        let mut second = duet_at(false, "group");
        second.know(partner_with(Post {
            stop,
            ..Post::default()
        }));
        second.step(&scene(&world, 0));
        assert_eq!(second.step(&scene(&world, 1)), QuestNext::Stand);
        assert_eq!(second.post(&world).stop, stop, "it waits for the invite");
        second.know(partner_with(Post {
            stop: stop + 1,
            gave_up: BTreeSet::from([stop]),
            ..Post::default()
        }));
        second.step(&scene(&world, 2));
        let post = second.post(&world);
        assert_eq!(post.stop, stop + 1);
        assert!(post.gave_up.contains(&stop));
    }

    #[test]
    fn a_wait_for_the_partner_has_an_end() {
        let world = World::default();
        let stop = at_stop("group");
        let mut second = duet_at(false, "group");
        second.know(partner_with(Post {
            stop,
            ..Post::default()
        }));
        second.step(&scene(&world, 0));
        second.step(&scene(&world, PARTNER_ACTS_MS - 1));
        assert_eq!(second.post(&world).stop, stop);
        second.step(&scene(&world, PARTNER_ACTS_MS));
        assert!(second.post(&world).gave_up.contains(&stop));
        assert!(second.line().contains("no group invite came"));
    }

    /// The partner reads of a recipe only once its message had the time to reach the server.
    #[test]
    fn a_played_recipe_is_told_after_its_pause() {
        let world = World::default();
        let stop = at_stop("block");
        let mut first = duet_at(true, "block");
        first.know(partner_with(Post {
            stop,
            ..Post::default()
        }));
        first.step(&scene(&world, 0));
        first.step(&scene(&world, 1));
        first.step(&scene(&world, 2));
        assert!(first.post(&world).played.is_empty());
        first.step(&scene(&world, TICK_MS));
        assert_eq!(first.post(&world).played, ["player_block"]);
    }

    #[test]
    fn an_act_waits_until_the_partner_played_often_enough() {
        let world = World::default();
        let mut notes = Notes::default();
        notes.duet.stop = 3;
        let mut with = |stop, times| {
            notes.duet.partner = partner_with(Post {
                stop,
                played: vec![TOLD_RECIPES[APPLY]; times],
                ..Post::default()
            });
            partner_played::<APPLY, 2>(&scene(&world, 0), &mut notes)
        };
        assert_eq!(with(3, 1), Ok(Doing::Wait));
        assert_eq!(with(3, 2), Ok(Doing::Seen));
        assert_eq!(with(4, 0), Ok(Doing::Seen), "the partner is through");
    }

    #[test]
    fn a_bound_item_is_not_offered() {
        let bag = |flags| {
            let item = ItemRecord {
                quantity: 3,
                item_index: 5,
                instance: [9; RAW_ID_LEN],
                flags,
                ..ItemRecord::EMPTY_SLOT
            };
            World::with_social(vec![ItemRecord::EMPTY_SLOT, item], Social::default())
        };
        let mut notes = Notes::default();
        assert!(offer_item(&scene(&bag(ITEM_BOUND), 0), &mut notes).is_err());
        let Ok(Doing::Play(act)) = offer_item(&scene(&bag(0), 0), &mut notes) else {
            panic!("the free item is offered");
        };
        assert_eq!(
            act.choices.fill(UPDATE_OFFERED_ITEMS_TYPE_INDEX),
            Some(&Fill::TradeItems(vec![OfferedStack {
                instance: [9; RAW_ID_LEN],
                quantity: u64::from(TRADE_COUNT),
            }]))
        );
    }

    /// A channel number of an act is the wire value of the channel.
    #[test]
    fn the_channels_have_their_wire_values() {
        for (number, channel) in [
            (AREA, ChatChannel::Area),
            (GLOBAL, ChatChannel::Global),
            (COMPANY, ChatChannel::Guild),
            (GROUP, ChatChannel::Group),
            (RAID, ChatChannel::Raid),
            (WHISPER, ChatChannel::Whisper),
            (RECRUITMENT, ChatChannel::Recruitment),
        ] {
            assert_eq!(number, channel.wire());
        }
    }

    #[test]
    fn a_blocked_invite_that_comes_fails_the_stop_after_the_block_is_off() {
        let mut notes = Notes::default();
        let world = World::default();
        let end = scene(&world, BLOCKED_INVITE_MS);
        for (invited, over) in [
            (false, Doing::Seen),
            (
                true,
                Doing::Failed("a blocked trade invite came".to_owned()),
            ),
        ] {
            notes.duet.invited = invited;
            assert_eq!(
                watch_invites(&scene(&world, 0), &mut notes),
                Ok(Doing::Wait)
            );
            assert_eq!(watch_invites(&end, &mut notes), Ok(Doing::Seen));
            assert_eq!(never_invited(&end, &mut notes), Ok(over));
        }
        assert_eq!(*TRADE_ACTIVITY, 0x7e1a_4366, "the retail bytes of CAP-0058");
    }

    /// Each recipe the bots wait for is one of the folder.
    #[test]
    fn the_told_recipes_are_recipes() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/recipes");
        let recipes = read_recipes(std::path::Path::new(folder)).expect("the recipes read");
        for told in TOLD_RECIPES {
            assert!(recipes.iter().any(|recipe| recipe.name == told), "{told}");
        }
    }
}
