// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the server tells the client of the other players it deals with: the open trade, the
//! company's members and invites, the friends and the blocked players, the groups in view, the
//! Group Finder and the chat lines.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use nw_messages::p2p_trade::TradeMessage;
use nw_messages::player_data::NO_GUILD;
use nw_messages::social::SocialPush;
use nw_messages::social::chat::{
    CHAT_MUTE_CLEARED_TYPE_INDEX, CHAT_MUTE_SET_TYPE_INDEX, ChatMessage, ChatPush,
};
use nw_messages::social::group_data::{GROUP_SIZE, GroupDataState};
use nw_messages::social::group_finder::{
    ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX, APPLICATION_ACCEPTED_TYPE_INDEX,
    APPLICATION_REJECTED_TYPE_INDEX, CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX,
    CREATE_GROUP_SUCCESS_TYPE_INDEX, DECLINE_APPLICATION_INVITE_SUCCESS_TYPE_INDEX,
    GET_GROUP_LIST_SUCCESS_TYPE_INDEX, GET_GROUP_SUCCESS_TYPE_INDEX, GroupFinderPush,
    KICKED_FROM_GROUP_TYPE_INDEX, REJECT_APPLICATION_SUCCESS_TYPE_INDEX,
    REMOVE_APPLICATION_SUCCESS_TYPE_INDEX, REMOVE_GROUP_SUCCESS_TYPE_INDEX,
    REMOVE_MEMBER_SUCCESS_TYPE_INDEX, SUBMIT_APPLICATION_FAILED_TYPE_INDEX,
    SUBMIT_APPLICATION_SUCCESS_TYPE_INDEX, UPDATE_GROUP_SUCCESS_TYPE_INDEX,
    UPDATE_MEMBER_SUCCESS_TYPE_INDEX,
};
use nw_messages::social::states::GuildsState;
use nw_messages::{ItemRecord, MemberState, RAW_ID_LEN};
use uuid::Uuid;

/// The chat lines the bot remembers.
const MOST_LINES: usize = 64;

/// The pushes [`Social::read_push`] reads, besides the chat lines.
pub const PUSHES: [u64; 19] = [
    CHAT_MUTE_SET_TYPE_INDEX,
    CHAT_MUTE_CLEARED_TYPE_INDEX,
    CREATE_GROUP_SUCCESS_TYPE_INDEX,
    UPDATE_GROUP_SUCCESS_TYPE_INDEX,
    REMOVE_GROUP_SUCCESS_TYPE_INDEX,
    GET_GROUP_LIST_SUCCESS_TYPE_INDEX,
    GET_GROUP_SUCCESS_TYPE_INDEX,
    SUBMIT_APPLICATION_SUCCESS_TYPE_INDEX,
    SUBMIT_APPLICATION_FAILED_TYPE_INDEX,
    ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX,
    REJECT_APPLICATION_SUCCESS_TYPE_INDEX,
    APPLICATION_REJECTED_TYPE_INDEX,
    REMOVE_APPLICATION_SUCCESS_TYPE_INDEX,
    APPLICATION_ACCEPTED_TYPE_INDEX,
    CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX,
    DECLINE_APPLICATION_INVITE_SUCCESS_TYPE_INDEX,
    UPDATE_MEMBER_SUCCESS_TYPE_INDEX,
    REMOVE_MEMBER_SUCCESS_TYPE_INDEX,
    KICKED_FROM_GROUP_TYPE_INDEX,
];

/// The character id `id` as the calls name it.
pub fn character_text(id: &[u8; RAW_ID_LEN]) -> String {
    Uuid::from_bytes(*id).to_string()
}

/// One side of a trade.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offer {
    /// How many of each item (client item index).
    pub items: BTreeMap<u32, u32>,
    /// The coins, hundredths.
    pub coins: u64,
    /// Whether it is locked.
    pub locked: bool,
}

/// The trade of the bot with another player.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trade {
    /// Whether it is open.
    pub open: bool,
    /// What the bot offers.
    pub own: Offer,
    /// What the other player offers.
    pub other: Offer,
    /// Why the last trade ended (`nw_messages::p2p_trade::failure`).
    pub ended: Option<u32>,
}

/// How many of each item `records` hold.
pub(crate) fn counts(records: &[ItemRecord]) -> BTreeMap<u32, u32> {
    let mut items = BTreeMap::new();
    for record in records.iter().filter(|record| record.quantity > 0) {
        *items.entry(record.item_index).or_default() += record.quantity;
    }
    items
}

/// The company of the bot, as its own state tells it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Company {
    members: Vec<String>,
    ranks: Vec<u16>,
    note: String,
    /// The companies that invite the bot, each with the character id of the inviter.
    invites: Vec<([u8; RAW_ID_LEN], String)>,
    open_invites: u64,
}

impl Company {
    fn read(&mut self, state: &GuildsState) {
        if state.guild_id == Some(NO_GUILD) {
            self.members.clear();
            self.ranks.clear();
            self.note.clear();
            self.open_invites = 0;
        }
        if let Some(members) = &state.member_ids {
            self.members.clone_from(&members.elements);
        }
        if let Some(ranks) = &state.member_ranks {
            self.ranks.clone_from(&ranks.elements);
        }
        if let Some(note) = &state.motd {
            self.note.clone_from(note);
        }
        if let Some(invites) = &state.invites {
            self.invites = invites
                .elements
                .iter()
                .map(|invite| (invite.guild, invite.inviter.clone()))
                .collect();
        }
        self.open_invites = state.outstanding_invites.unwrap_or(self.open_invites);
    }

    /// Whether `character` is a member.
    pub fn has(&self, character: &str) -> bool {
        self.members.iter().any(|member| member == character)
    }

    /// The rank of the member `character` (0 governor to 3 settler).
    pub fn rank_of(&self, character: &str) -> Option<u16> {
        let place = self.members.iter().position(|member| member == character)?;
        self.ranks.get(place).copied()
    }

    /// The message of the day.
    pub fn note(&self) -> &str {
        &self.note
    }

    /// The company to which `inviter` invites the bot.
    pub fn invite_of(&self, inviter: &str) -> Option<[u8; RAW_ID_LEN]> {
        let invite = self.invites.iter().find(|(_, from)| from == inviter)?;
        Some(invite.0)
    }

    /// The invites the company has open.
    pub const fn open_invites(&self) -> u64 {
        self.open_invites
    }
}

/// A member of a group, as the group entity shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fellow {
    /// Its character id.
    pub character: Option<String>,
    /// Its name.
    pub name: String,
    /// Its role (`GroupFinderRole`).
    pub role: u8,
    /// Its flags (`nw_messages::social::group_data::FLAG_LEADER` and the others).
    pub flags: u8,
    /// How many pings it placed.
    pub pings: u8,
}

/// The Group Finder, as its answers tell it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Finder {
    /// The listing the bot is in.
    listing: Option<[u8; RAW_ID_LEN]>,
    /// The listings of the last page, each with the character ids of its members.
    page: Vec<([u8; RAW_ID_LEN], Vec<String>)>,
    /// The listing whose leader took the bot's application last.
    accepted: Option<[u8; RAW_ID_LEN]>,
    /// How often each answer came, by its type.
    answers: BTreeMap<u64, u32>,
}

impl Finder {
    fn read(&mut self, push: GroupFinderPush) {
        *self.answers.entry(push.type_index()).or_default() += 1;
        match push {
            GroupFinderPush::GetGroupListSuccess { groups, .. } => {
                self.page = groups
                    .into_iter()
                    .map(|group| {
                        let members = group.members.into_iter();
                        let members = members.map(|member| member.character_id).collect();
                        (group.group_id, members)
                    })
                    .collect();
            }
            GroupFinderPush::ApplicationAccepted { group_id, .. } => {
                self.accepted = Some(group_id);
            }
            GroupFinderPush::ConfirmApplicationInviteSuccess
            | GroupFinderPush::DeclineApplicationInviteSuccess => self.accepted = None,
            _ => {}
        }
    }

    /// The listing the bot is in.
    pub const fn listing(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.listing
    }

    /// The listing of the last page with the member `character`.
    pub fn listing_of(&self, character: &str) -> Option<[u8; RAW_ID_LEN]> {
        let mut page = self.page.iter();
        let listing = page.find(|(_, members)| members.iter().any(|member| member == character))?;
        Some(listing.0)
    }

    /// The listing whose leader took the bot's application, until the bot answers.
    pub const fn accepted(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.accepted
    }

    /// How often the answer `type_index` came.
    pub fn answers(&self, type_index: u64) -> u32 {
        self.answers.get(&type_index).copied().unwrap_or_default()
    }
}

/// A chat line of a player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Its number: the first line the bot got has 1.
    number: u64,
    /// The sender's character id.
    pub sender: String,
    /// The sender's name.
    pub name: String,
    /// The channel ([`nw_messages::social::chat::ChatChannel::wire`]).
    pub channel: u32,
    /// The text.
    pub body: String,
}

/// What one bot knows of its dealings with other players.
#[derive(Debug, Default)]
pub struct Social {
    /// The own character id, from the login answer.
    own: Option<String>,
    trade: Trade,
    company: Company,
    friends: BTreeSet<String>,
    friend_invites: BTreeSet<String>,
    blocked: BTreeSet<String>,
    /// The group invites of the bot that have no answer yet.
    invites_out: usize,
    /// The members of each group entity in view.
    groups: BTreeMap<u64, [Fellow; GROUP_SIZE]>,
    finder: Finder,
    lines: VecDeque<Line>,
    line_count: u64,
}

impl Social {
    /// The bot plays the character `own`.
    pub fn play_as(&mut self, own: String) {
        self.own = Some(own);
    }

    /// The character came into a level: the entities of the last one are gone.
    pub fn enter(&mut self) {
        self.groups.clear();
    }

    /// Reads one own state.
    pub fn read_own(&mut self, state: &MemberState) {
        match state {
            MemberState::P2PTrade(state) => {
                let sides = [
                    (
                        &mut self.trade.own,
                        &state.own_items,
                        state.own_coin,
                        state.own_locked,
                    ),
                    (
                        &mut self.trade.other,
                        &state.other_items,
                        state.other_coin,
                        state.other_locked,
                    ),
                ];
                for (offer, items, coins, locked) in sides {
                    if let Some(items) = items {
                        offer.items = counts(&items.elements);
                    }
                    offer.coins = coins.unwrap_or(offer.coins);
                    offer.locked = locked.unwrap_or(offer.locked);
                }
            }
            MemberState::Guilds(state) => self.company.read(state),
            MemberState::Social(state) => {
                for (list, kept) in [
                    (&state.friends, &mut self.friends),
                    (&state.friend_invites, &mut self.friend_invites),
                    (&state.social_blocks, &mut self.blocked),
                ] {
                    if let Some(list) = list {
                        *kept = list.elements.iter().cloned().collect();
                    }
                }
            }
            MemberState::Groups(state) => {
                if let Some(invites) = &state.outbound_invites {
                    self.invites_out = invites.elements.len();
                }
                if let Some(listing) = state.group_finder_group_id {
                    self.finder.listing = (listing != [0; RAW_ID_LEN]).then_some(listing);
                }
            }
            _ => {}
        }
    }

    /// Reads the state of the group entity `entity`.
    pub fn read_group(&mut self, entity: u64, state: &GroupDataState) {
        let fellows = self.groups.entry(entity).or_default();
        for ((fellow, block), place) in fellows.iter_mut().zip(&state.members).zip(&state.places) {
            if let Some(card) = &block.card {
                fellow.character = card.character.0.as_ref().map(character_text);
                fellow.name.clone_from(&card.name);
            }
            fellow.role = block.role.unwrap_or(fellow.role);
            if let Some([flags, _]) = block.flags {
                fellow.flags = flags;
            }
            fellow.pings = place.ping.map_or(fellow.pings, |ping| ping.count);
        }
    }

    /// The entity `entity` left the view.
    pub fn gone(&mut self, entity: u64) {
        self.groups.remove(&entity);
    }

    /// Reads one message of the own trade.
    pub fn read_trade(&mut self, message: &TradeMessage) {
        match message {
            TradeMessage::Started { .. } => {
                self.trade = Trade {
                    open: true,
                    ..Trade::default()
                };
            }
            TradeMessage::Ended { reason, .. } => {
                self.trade = Trade {
                    ended: Some(*reason),
                    ..Trade::default()
                };
            }
            TradeMessage::Response { .. } | TradeMessage::OtherConfirmed { .. } => {}
        }
    }

    /// Reads one push of [`PUSHES`].
    pub fn read_push(&mut self, push: SocialPush) {
        match push {
            SocialPush::Chat(ChatPush::MuteSet(notice)) if notice.social_block => {
                self.blocked.insert(notice.character);
            }
            SocialPush::Chat(ChatPush::MuteCleared(notice)) if notice.social_block => {
                self.blocked.remove(&notice.character);
            }
            SocialPush::GroupFinder(push) => self.finder.read(push),
            _ => {}
        }
    }

    /// Keeps the chat line `line` of a player.
    pub fn hear(&mut self, line: ChatMessage) {
        self.line_count += 1;
        self.lines.push_back(Line {
            number: self.line_count,
            sender: line.sender_id,
            name: line.sender_name,
            channel: line.channel,
            body: line.body,
        });
        if self.lines.len() > MOST_LINES {
            self.lines.pop_front();
        }
    }

    /// The own character id.
    pub fn own(&self) -> Option<&str> {
        self.own.as_deref()
    }

    /// The own trade.
    pub const fn trade(&self) -> &Trade {
        &self.trade
    }

    /// The own company.
    pub const fn company(&self) -> &Company {
        &self.company
    }

    /// Whether `character` is a friend.
    pub fn is_friend(&self, character: &str) -> bool {
        self.friends.contains(character)
    }

    /// Whether `character` asks to be a friend.
    pub fn asks_friend(&self, character: &str) -> bool {
        self.friend_invites.contains(character)
    }

    /// Whether the bot blocks `character`.
    pub fn blocks(&self, character: &str) -> bool {
        self.blocked.contains(character)
    }

    /// The group invites of the bot that have no answer yet.
    pub const fn invites_out(&self) -> usize {
        self.invites_out
    }

    /// The group entity of `character` and what it shows of it.
    pub fn fellow(&self, character: &str) -> Option<(u64, &Fellow)> {
        self.groups.iter().find_map(|(entity, fellows)| {
            let fellow = fellows
                .iter()
                .find(|fellow| fellow.character.as_deref() == Some(character))?;
            Some((*entity, fellow))
        })
    }

    /// The Group Finder.
    pub const fn finder(&self) -> &Finder {
        &self.finder
    }

    /// How many chat lines of players came.
    pub const fn line_count(&self) -> u64 {
        self.line_count
    }

    /// Whether `sender` said `body` in `channel` after the line number `after`.
    pub fn heard(&self, sender: &str, channel: u32, body: &str, after: u64) -> bool {
        self.lines.iter().any(|line| {
            line.number > after
                && line.sender == sender
                && line.channel == channel
                && line.body == body
        })
    }

    /// The name of `character`, from its group or its chat lines.
    pub fn name_of(&self, character: &str) -> Option<&str> {
        let grouped = self.fellow(character).map(|(_, fellow)| &fellow.name);
        let said = || {
            let mut lines = self.lines.iter().rev();
            let line = lines.find(|line| line.sender == character)?;
            Some(&line.name)
        };
        grouped.or_else(said).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::FacetHeader;
    use nw_messages::items::FullList;
    use nw_messages::p2p_trade::{P2PTradeState, failure};
    use nw_messages::social::chat::ChatChannel;
    use nw_messages::social::group_data::{FLAG_RAID_ASSISTANT, FULL_PERCENT, GroupMemberView};

    use super::*;

    const PARTNER: &str = "07070707-0707-0707-0707-070707070707";
    const PARTNER_ID: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];
    const ITEM: u32 = 12;
    const HEADER: FacetHeader = FacetHeader {
        entity: 1,
        target: 2,
    };

    fn stack(quantity: u32) -> ItemRecord {
        ItemRecord {
            quantity,
            item_index: ITEM,
            ..ItemRecord::EMPTY_SLOT
        }
    }

    #[test]
    fn a_trade_shows_both_offers_until_it_ends() {
        let mut social = Social::default();
        social.read_trade(&TradeMessage::Started {
            header: HEADER,
            other: PARTNER_ID,
        });
        social.read_own(&MemberState::P2PTrade(P2PTradeState {
            other_items: Some(FullList::first(vec![stack(2), stack(3)])),
            own_coin: Some(40),
            other_locked: Some(true),
            ..P2PTradeState::default()
        }));
        assert!(social.trade().open && social.trade().other.locked);
        assert_eq!(social.trade().other.items, BTreeMap::from([(ITEM, 5)]));
        assert_eq!(social.trade().own.coins, 40);
        social.read_trade(&TradeMessage::Ended {
            header: HEADER,
            reason: failure::TRADE_CANCELED,
        });
        assert_eq!(
            social.trade(),
            &Trade {
                ended: Some(failure::TRADE_CANCELED),
                ..Trade::default()
            }
        );
    }

    #[test]
    fn a_member_keeps_its_rank_until_the_bot_leaves_the_company() {
        const SETTLER: u16 = 3;
        let mut company = Company::default();
        company.read(&GuildsState {
            member_ids: Some(FullList::first(vec!["a".to_owned(), PARTNER.to_owned()])),
            member_ranks: Some(FullList::first(vec![0, SETTLER])),
            ..GuildsState::default()
        });
        assert_eq!(company.rank_of(PARTNER), Some(SETTLER));
        company.read(&GuildsState {
            guild_id: Some(NO_GUILD),
            ..GuildsState::default()
        });
        assert!(!company.has(PARTNER));
    }

    #[test]
    fn a_group_entity_names_its_members_and_their_rights() {
        let mut social = Social::default();
        let member = GroupMemberView {
            character: PARTNER_ID,
            name: "Partner".to_owned(),
            icon: Default::default(),
            role: 3,
            health: FULL_PERCENT,
            mana: FULL_PERCENT,
            connected: true,
            dead: false,
            leader: false,
            raid_leader: false,
            raid_assistant: true,
            faction: 1,
            level: 60,
        };
        social.read_group(9, &GroupDataState::whole([1; RAW_ID_LEN], &[member]));
        let (entity, fellow) = social.fellow(PARTNER).expect("a member");
        assert_eq!((entity, fellow.role), (9, 3));
        assert_eq!(fellow.flags & FLAG_RAID_ASSISTANT, FLAG_RAID_ASSISTANT);
        assert_eq!(social.name_of(PARTNER), Some("Partner"));
        social.gone(9);
        assert_eq!(social.fellow(PARTNER), None);
    }

    #[test]
    fn a_line_counts_only_after_the_one_the_bot_waits_from() {
        let area = ChatChannel::Area.wire();
        let mut social = Social::default();
        let line = ChatMessage {
            sender_id: PARTNER.to_owned(),
            sender_name: "Partner".to_owned(),
            sender_kind: 2,
            recipient_name: String::new(),
            channel: area,
            body: "Hello".to_owned(),
            filtered_body: String::new(),
            reserved: Default::default(),
            links: Vec::new(),
            platform: 1,
            platform_id: String::new(),
            flag: true,
            trailer: 3,
        };
        for _ in 0..=MOST_LINES {
            social.hear(line.clone());
        }
        let last = social.line_count();
        assert!(social.heard(PARTNER, area, "Hello", last - 1));
        assert!(!social.heard(PARTNER, area, "Hello", last));
        assert_eq!(social.lines.len(), MOST_LINES);
        assert_eq!(social.name_of(PARTNER), Some("Partner"));
    }
}
