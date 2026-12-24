// SPDX-License-Identifier: AGPL-3.0-or-later
//! The replicated social states of each online player (run 15 social2 study): the groups state
//! (its group and the group invites it got or sent), the social state (friends, friend invites,
//! blocks), the company state (its company, members, ranks and the company invites it got),
//! the chat state (its mutes) and its group entity (the members' cards, health, mana, flags,
//! faction, level, pings, and in a raid the places).
//!
//! The client shows the group panel, the friend list, the own company panel and the invite
//! popups from these states alone (`nw_messages::social::states`, `group_data`). After every
//! input the service works out the states of the players it touched and of their group and
//! company, and sends each state that changed since the last one it sent the player; a player
//! that arrives on a sim (a login or a handoff: the sim sent it a new card) gets them all again.
//! Lists go whole, each with a version above the last one sent in this stay.

use std::collections::BTreeSet;

use nw_bus::{
    GroupEntityDelivery, GroupEntityView, GroupFinderEntityDelivery, GroupFinderEntityView,
    OwnStateDelivery, RaidEntityDelivery, RaidEntityView, SocialStateKind,
};
use nw_messages::FullList;
use nw_messages::client_input::InputPosition;
use nw_messages::items::FIRST_VERSION;
use nw_messages::social::group_data::{
    GroupDataState, GroupMemberPings, GroupMemberView, GroupPlace,
};
use nw_messages::social::group_finder::GroupFinderGroupDataState;
use nw_messages::social::states::{
    ChatState, GroupInviteData, GroupsState, GuildInviteData, GuildsState, NO_GUILD_RANK,
    SocialState,
};
use nw_messages::social::{CharacterRef, crest_of_bytes, icon_of_bytes};
use nw_messages::wire::{MessageError, Writer};
use uuid::Uuid;

use crate::effects::{Effect, StoreOp};
use crate::raids::{RaidFields, RaidView};
use crate::world::SocialWorld;

/// Nanoseconds per millisecond: the states carry Unix nanoseconds.
const NANOS_PER_MS: u64 = 1_000_000;
/// A member's online status in the company lists.
const ONLINE: u8 = 1;
/// A member's offline status in the company lists.
const OFFLINE: u8 = 0;
/// The last-online time of a member that is online (retail: 0 for the online members).
const ONLINE_LAST_SEEN: u64 = 0;
/// The id of no group or company.
const NO_ID: [u8; 16] = [0; 16];
/// The raid id of a plain group invite (Observed: 0 in every retail one).
const NO_RAID: u64 = 0;
/// The create source of the groups state after a players' raid (Observed: 0 with the zero raid
/// fields, `Playthrough_Part_18` 6612.115 s, `WURM` 1379.165 s).
const LEFT_RAID_CREATE_SOURCE: u8 = 0;

/// What the group of a player shows of it: health and mana in percent, and its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GroupVitals {
    pub(crate) health_percent: u8,
    pub(crate) mana_percent: u8,
    pub(crate) dead: bool,
}

impl Default for GroupVitals {
    /// A player whose sim sent no vitals yet: full and alive.
    fn default() -> Self {
        Self {
            health_percent: nw_messages::social::group_data::FULL_PERCENT,
            mana_percent: nw_messages::social::group_data::FULL_PERCENT,
            dead: false,
        }
    }
}

/// The groups state's content, without its list versions.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupsView {
    group: [u8; 16],
    /// The raid fields of a raid member ([`crate::raids`]).
    raid: Option<RaidFields>,
    /// The Group Finder lobby id (`[0; 16]` when none).
    group_finder_group_id: [u8; 16],
    /// Whether the player created its Group Finder lobby.
    group_finder_creator: bool,
    /// When the player may start its next vote to leave a match ([`crate::abandon_votes`]).
    next_abandon_vote_ns: Option<u64>,
    inbound: Vec<GroupInviteData>,
    outbound: Vec<GroupInviteData>,
}

/// The social state's lists.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SocialView {
    friends: Vec<String>,
    friend_invites: Vec<String>,
    blocks: Vec<String>,
}

/// The states last sent to one player in its stay on its sim.
#[derive(Debug, Default)]
pub(crate) struct SentViews {
    /// The last list version used.
    version: u64,
    groups: Option<GroupsView>,
    social: Option<SocialView>,
    guilds: Option<GuildsState>,
    chat: Option<Vec<String>>,
    group_entity: Option<Option<(Uuid, GroupDataState)>>,
    group_finder_entity: Option<Option<(Uuid, GroupFinderGroupDataState)>>,
    raid: Option<Option<RaidView>>,
}

impl SentViews {
    fn next_version(&mut self) -> u64 {
        self.version = self.version.max(FIRST_VERSION) + 1;
        self.version
    }
}

fn text_of(id: &Uuid) -> String {
    id.hyphenated().to_string()
}

fn texts(ids: &BTreeSet<Uuid>) -> Vec<String> {
    ids.iter().map(text_of).collect()
}

fn encode(write: impl FnOnce(&mut Writer) -> Result<(), MessageError>) -> Option<Vec<u8>> {
    let mut writer = Writer::new();
    match write(&mut writer) {
        Ok(()) => Some(writer.finish()),
        Err(error) => {
            tracing::warn!(%error, "social state not encoded");
            None
        }
    }
}

impl SocialWorld {
    /// Marks `character` for a state check after this input.
    pub(crate) fn touch(&mut self, character: Uuid) {
        self.touched.insert(character);
    }

    /// Forgets what `character` was sent: it arrived on a sim with a new card, or left.
    pub(crate) fn forget_views(&mut self, character: Uuid) {
        self.sent.remove(&character);
        self.touch(character);
    }

    /// The characters whose states an effect changes.
    fn touched_by(&self, effect: &Effect) -> Vec<Uuid> {
        match effect {
            Effect::Store(op) => match op {
                StoreOp::AddLink {
                    character, other, ..
                }
                | StoreOp::RemoveLink {
                    character, other, ..
                } => vec![*character, *other],
                StoreOp::CreateCompany { founder, .. } => vec![*founder],
                StoreOp::UpdateCompany(company) => self.members_of_company(company.id),
                StoreOp::SetMember(member) => vec![member.character],
                StoreOp::RemoveMember { character, .. } => vec![*character],
                StoreOp::AddInvite(invite) => vec![invite.character, invite.inviter],
                StoreOp::RemoveInvite { company, character } => {
                    let mut touched = self.members_of_company(*company);
                    touched.push(*character);
                    touched
                }
                StoreOp::SaveGroup(group) => group.members.clone(),
                StoreOp::SavePlayerRaid(raid) => {
                    raid.seats.iter().map(|(member, _)| *member).collect()
                }
                StoreOp::Settings { .. }
                | StoreOp::Report(_)
                | StoreOp::AddCoinReturn(_)
                | StoreOp::RemoveCoinReturn(_)
                | StoreOp::DeleteCompany(_)
                | StoreOp::DeleteGroup(_)
                | StoreOp::DeletePlayerRaid(_) => Vec::new(),
            },
            // The treasury changes when its change is stored (`treasury_changed` touches, and
            // `war_declared` for a declaration).
            Effect::Treasury { .. }
            | Effect::DeclareWar { .. }
            | Effect::StartTownProject { .. }
            | Effect::CancelTownProject { .. }
            | Effect::TownProjectAnswered { .. }
            | Effect::CompanyAnswered { .. }
            | Effect::FindAccount { .. }
            | Effect::Report(_)
            | Effect::Deliver { .. }
            | Effect::MoveCoins { .. }
            | Effect::OwnState { .. }
            | Effect::GroupEntity { .. }
            | Effect::GroupFinderEntity { .. }
            | Effect::RaidEntity { .. }
            | Effect::UpkeepAnswered { .. }
            | Effect::RaidInviteAnswered { .. }
            | Effect::RunAbandoned { .. } => Vec::new(),
        }
    }

    fn members_of_company(&self, company: Uuid) -> Vec<Uuid> {
        self.companies
            .get(&company)
            .map(|company| company.members.clone())
            .unwrap_or_default()
    }

    /// Sends every state that changed of the players this input touched, their group and
    /// company included.
    pub(crate) fn refresh_views(&mut self, now_ms: u64) {
        self.update_raid_group_leads(now_ms);
        let from_effects: Vec<Uuid> = self
            .out
            .iter()
            .flat_map(|effect| self.touched_by(effect))
            .collect();
        let mut touched = std::mem::take(&mut self.touched);
        touched.extend(from_effects);
        let mut circle: BTreeSet<Uuid> = BTreeSet::new();
        for character in &touched {
            circle.insert(*character);
            let Some(person) = self.people.get(character) else {
                continue;
            };
            if let Some(group) = person.group.and_then(|group| self.groups.get(&group)) {
                circle.extend(group.members.iter().copied());
            }
            if let Some(raid) = person.raid.and_then(|raid| self.raids.get(&raid)) {
                circle.extend(raid.seats.iter().map(|(member, _)| *member));
            }
            if let Some((company, _)) = person.company {
                circle.extend(self.members_of_company(company));
            }
        }
        for character in circle {
            self.refresh_one(character, now_ms);
        }
    }

    fn refresh_one(&mut self, character: Uuid, now_ms: u64) {
        let Some(sim) = self
            .people
            .get(&character)
            .and_then(|person| person.online.as_ref())
            .map(|online| online.sim.clone())
        else {
            return;
        };
        let groups = self.groups_view(character);
        let social = self.social_view(character);
        let guilds = self.guilds_view(character, now_ms);
        let chat = self.chat_view(character);
        let entity = self.group_entity_view(character);
        let group_finder = self.group_finder_entity_view(character);
        let raid = self.raid_view(character);
        let mut sent = self.sent.remove(&character).unwrap_or_default();
        let mut out = Vec::new();
        if sent.groups.as_ref() != Some(&groups) {
            let version = sent.next_version();
            // A raid member's fields, and zeros once it left (Observed, `crate::raids` and
            // `crate::player_raids`).
            let left = sent.groups.as_ref().and_then(|sent| sent.raid);
            let fields = groups.raid.or_else(|| {
                left.map(|left| RaidFields {
                    raid: 0,
                    opposing: 0,
                    kind: 0,
                    create_source: left.create_source.map(|_| LEFT_RAID_CREATE_SOURCE),
                })
            });
            let gf_changed = sent.groups.as_ref().is_some_and(|prev| {
                prev.group_finder_group_id != groups.group_finder_group_id
                    || prev.group_finder_creator != groups.group_finder_creator
            }) || groups.group_finder_group_id != NO_ID
                || groups.group_finder_creator;
            let state = GroupsState {
                group_id: Some(groups.group),
                raid_id: fields.map(|fields| fields.raid),
                opposing_raid_id: fields.map(|fields| fields.opposing),
                raid_type: fields.map(|fields| fields.kind),
                group_finder_group_id: gf_changed.then_some(groups.group_finder_group_id),
                group_finder_creator: gf_changed.then_some(groups.group_finder_creator),
                create_source: fields.and_then(|fields| fields.create_source),
                inbound_invites: Some(FullList {
                    version: Some(version),
                    elements: groups.inbound.clone(),
                }),
                outbound_invites: Some(FullList {
                    version: Some(version),
                    elements: groups.outbound.clone(),
                }),
                next_abandon_vote_ns: groups.next_abandon_vote_ns,
                ..GroupsState::default()
            };
            out.extend(own(character, SocialStateKind::Groups, |w| state.write(w)));
            sent.groups = Some(groups);
        }
        if sent.social.as_ref() != Some(&social) {
            let version = Some(sent.next_version());
            let list = |elements: &[String]| FullList {
                version,
                elements: elements.to_vec(),
            };
            let state = SocialState {
                friends: Some(list(&social.friends)),
                friend_invites: Some(list(&social.friend_invites)),
                social_blocks: Some(list(&social.blocks)),
                ..SocialState::default()
            };
            out.extend(own(character, SocialStateKind::Social, |w| state.write(w)));
            sent.social = Some(social);
        }
        if sent.guilds.as_ref() != Some(&guilds) {
            let state = with_versions(guilds.clone(), sent.next_version());
            out.extend(own(character, SocialStateKind::Guilds, |w| state.write(w)));
            sent.guilds = Some(guilds);
        }
        if sent.chat.as_ref() != Some(&chat) {
            let state = ChatState {
                mutes: Some(FullList {
                    version: Some(sent.next_version()),
                    elements: chat.clone(),
                }),
            };
            out.extend(own(character, SocialStateKind::Chat, |w| state.write(w)));
            sent.chat = Some(chat);
        }
        let entity_out = group_entity_change(character, &mut sent, entity);
        let gf_entity_out = if sent.group_finder_entity.as_ref() == Some(&group_finder) {
            None
        } else {
            let view = match &group_finder {
                Some((group, state)) => encode(|w| state.write(w)).map(|body| {
                    Some(GroupFinderEntityView {
                        group: *group,
                        body,
                    })
                }),
                None => Some(None),
            };
            sent.group_finder_entity = Some(group_finder);
            view.map(|view| GroupFinderEntityDelivery { character, view })
        };
        let raid_out = if sent.raid.as_ref() == Some(&raid) {
            None
        } else {
            let view = match &raid {
                Some(raid) => raid_entity_view(raid).map(Some),
                None => Some(None),
            };
            sent.raid = Some(raid);
            view.map(|view| RaidEntityDelivery { character, view })
        };
        self.sent.insert(character, sent);
        for delivery in out {
            self.out.push(Effect::OwnState {
                sim: sim.clone(),
                delivery,
            });
        }
        if let Some(delivery) = entity_out {
            self.out.push(Effect::GroupEntity {
                sim: sim.clone(),
                delivery,
            });
        }
        if let Some(delivery) = gf_entity_out {
            self.out.push(Effect::GroupFinderEntity {
                sim: sim.clone(),
                delivery,
            });
        }
        if let Some(delivery) = raid_out {
            self.out.push(Effect::RaidEntity { sim, delivery });
        }
    }

    /// Takes the place of `place`'s player: when its group's map shows it elsewhere now, the
    /// group entities of the members that see it go again. A move touches no other state, so
    /// only those entities are worked out, not every state of the group, raid and company.
    pub(crate) fn player_moved(&mut self, place: &nw_bus::PlayerPlace) {
        let [east, north, up] = place.position;
        let Some(at) = InputPosition::from_metres(east, north, up) else {
            return;
        };
        let Some(person) = self.people.get_mut(&place.character) else {
            return;
        };
        let moved = person.group_place.moved_to(at);
        if moved == person.group_place {
            return;
        }
        person.group_place = moved;
        for viewer in self.group_entity_viewers(place.character) {
            self.refresh_group_entity(viewer);
        }
    }

    /// The members whose group entity holds the place of `character`: its raid group's in a
    /// raid, none outside one. Retail (Observed): open-world raids send every member's place
    /// (`raid_group_influence_race`, 17,070 group bodies), plain open-world groups none (73,600
    /// group bodies of two playthroughs); the rule that starts them is Unknown.
    fn group_entity_viewers(&self, character: Uuid) -> Vec<Uuid> {
        self.raid_seat(character)
            .map(|(raid, group)| raid.members_of(group))
            .unwrap_or_default()
    }

    /// Sends the group entity of `character` when it changed. A player whose states were not
    /// sent in this stay is left to [`Self::refresh_views`], which sends them all.
    fn refresh_group_entity(&mut self, character: Uuid) {
        let Some(sim) = self
            .people
            .get(&character)
            .and_then(|person| person.online.as_ref())
            .map(|online| online.sim.clone())
        else {
            return;
        };
        let entity = self.group_entity_view(character);
        let Some(sent) = self.sent.get_mut(&character) else {
            return;
        };
        if let Some(delivery) = group_entity_change(character, sent, entity) {
            self.out.push(Effect::GroupEntity { sim, delivery });
        }
    }

    /// The place of `character` on its group's map.
    pub(crate) fn group_place_of(&self, character: [u8; 16]) -> GroupPlace {
        self.people
            .get(&Uuid::from_bytes(character))
            .map(|person| person.group_place)
            .unwrap_or_default()
    }

    /// The entry of group invite `id`: a players' raid invite names the raid group the invitee
    /// fills first and the raid id ([`crate::player_raids`]), a plain one the inviter's group.
    fn invite_data(&self, id: [u8; 16], invite: crate::world::GroupInvite) -> GroupInviteData {
        let raid_group = invite.raid_group.and_then(|index| {
            let (raid, _) = self.raid_seat(invite.inviter)?;
            Some((*raid.spec.groups.get(usize::from(index))?, raid.spec.raid))
        });
        let group = raid_group
            .map(|(group, _)| group)
            .or_else(|| {
                self.people
                    .get(&invite.inviter)
                    .and_then(|person| person.group)
            })
            .map_or(NO_ID, |group| *group.as_bytes());
        GroupInviteData {
            raid: raid_group.map_or(NO_RAID, |(_, raid)| raid),
            ..GroupInviteData::plain(
                id,
                group,
                CharacterRef(Some(*invite.inviter.as_bytes())),
                CharacterRef(Some(*invite.invitee.as_bytes())),
                invite.created_ms.saturating_mul(NANOS_PER_MS),
            )
        }
    }

    fn groups_view(&self, character: Uuid) -> GroupsView {
        let raid_group = self
            .own_raid_group_entity(character)
            .map(|(group, _)| group);
        let group = raid_group
            .or_else(|| self.people.get(&character).and_then(|person| person.group))
            .map_or(NO_ID, |group| *group.as_bytes());
        let mut invites: Vec<(&[u8; 16], &crate::world::GroupInvite)> =
            self.group_invites.iter().collect();
        invites.sort_by_key(|(id, invite)| (invite.created_ms, **id));
        let pick = |inbound: bool| -> Vec<GroupInviteData> {
            invites
                .iter()
                .filter(|(_, invite)| {
                    if inbound {
                        invite.invitee == character
                    } else {
                        invite.inviter == character
                    }
                })
                .map(|(id, invite)| self.invite_data(**id, **invite))
                .collect()
        };
        // A raid invite is an inbound invite too ([`crate::raids`]).
        let mut raid_invites: Vec<(&[u8; 16], &crate::raids::RaidInvite)> = self
            .raid_invites
            .iter()
            .filter(|(_, invite)| invite.invitee == character)
            .collect();
        raid_invites.sort_by_key(|(id, invite)| (invite.created_ms, **id));
        let mut inbound = pick(true);
        inbound.extend(
            raid_invites
                .into_iter()
                .map(|(id, invite)| invite.data(*id)),
        );
        GroupsView {
            group,
            raid: self.raid_fields(character),
            group_finder_group_id: self
                .group_finder_lobby_of(character)
                .map_or(NO_ID, |id| *id.as_bytes()),
            group_finder_creator: self.is_group_finder_creator(character),
            next_abandon_vote_ns: self.next_abandon_vote_ns(character),
            inbound,
            outbound: pick(false),
        }
    }

    fn social_view(&self, character: Uuid) -> SocialView {
        self.people.get(&character).map_or(
            SocialView {
                friends: Vec::new(),
                friend_invites: Vec::new(),
                blocks: Vec::new(),
            },
            |person| SocialView {
                friends: texts(&person.friends),
                friend_invites: texts(&person.invites_in),
                blocks: texts(&person.blocks),
            },
        )
    }

    fn chat_view(&self, character: Uuid) -> Vec<String> {
        self.people
            .get(&character)
            .map(|person| texts(&person.mutes))
            .unwrap_or_default()
    }

    /// The company invites `character` got.
    fn company_invites_of(&self, character: Uuid, now_ms: u64) -> Vec<GuildInviteData> {
        let mut invites: Vec<GuildInviteData> = self
            .companies
            .values()
            .filter_map(|company| {
                let inviter = company.invites.get(&character)?;
                let created_ms = self
                    .company_invite_ms
                    .get(&(company.record.id, character))
                    .copied()
                    .unwrap_or(now_ms);
                let (inviter_platform, inviter_platform_id) = self.platform_account_of(*inviter);
                Some(GuildInviteData {
                    guild: *company.record.id.as_bytes(),
                    name: company.record.name.clone(),
                    crest: crest_of_bytes(&company.record.crest),
                    inviter: text_of(inviter),
                    inviter_platform,
                    inviter_platform_id,
                    created_ns: created_ms.saturating_mul(NANOS_PER_MS),
                })
            })
            .collect();
        invites.sort_by(|left, right| {
            (left.created_ns, left.guild).cmp(&(right.created_ns, right.guild))
        });
        invites
    }

    fn guilds_view(&self, character: Uuid, now_ms: u64) -> GuildsState {
        let Some(person) = self.people.get(&character) else {
            return GuildsState::new_character();
        };
        let last_leave_ns = person
            .settings
            .company_left_at_ms
            .map_or(0, |at_ms| at_ms.saturating_mul(NANOS_PER_MS));
        let invites = Some(FullList {
            version: None,
            elements: self.company_invites_of(character, now_ms),
        });
        fn empty_list<T>() -> Option<FullList<T>> {
            Some(FullList {
                version: None,
                elements: Vec::new(),
            })
        }
        let Some((company, rank)) = person
            .company
            .and_then(|(id, rank)| self.companies.get(&id).map(|company| (company, rank)))
        else {
            return GuildsState {
                guild_id: Some(NO_ID),
                rank: Some(NO_GUILD_RANK),
                last_leave_ns: Some(last_leave_ns),
                member_ids: empty_list(),
                member_ranks: empty_list(),
                member_online: empty_list(),
                member_last_online_ns: empty_list(),
                invites,
                ..GuildsState::default()
            };
        };
        let record = &company.record;
        let members = &company.members;
        let member = |character: &Uuid| self.people.get(character);
        GuildsState {
            guild_id: Some(*record.id.as_bytes()),
            rank: Some(u16::from(rank)),
            using_gm_commands: Some(false),
            forced_rename: Some(false),
            motd: Some(record.motd.clone()),
            motd_author: Some(CharacterRef(
                record.motd_author.map(|author| *author.as_bytes()),
            )),
            motd_time_ns: Some(record.motd_at_ms.unwrap_or(0).saturating_mul(NANOS_PER_MS)),
            siege_hour: Some(record.siege_hour),
            treasury: Some(record.treasury),
            withdrawal_limit: record.withdrawal_limit,
            last_leave_ns: Some(last_leave_ns),
            withdrawn_today: Some(self.withdrawn_today(character, now_ms)),
            seat_overthrowable: Some(false),
            seat_vacant: Some(false),
            member_ids: Some(FullList {
                version: None,
                elements: members.iter().map(text_of).collect(),
            }),
            member_ranks: Some(FullList {
                version: None,
                elements: members
                    .iter()
                    .map(|character| {
                        member(character)
                            .and_then(|person| person.company)
                            .map_or(NO_GUILD_RANK, |(_, rank)| u16::from(rank))
                    })
                    .collect(),
            }),
            member_online: Some(FullList {
                version: None,
                elements: members
                    .iter()
                    .map(|character| {
                        if member(character).is_some_and(|person| person.online.is_some()) {
                            ONLINE
                        } else {
                            OFFLINE
                        }
                    })
                    .collect(),
            }),
            member_last_online_ns: Some(FullList {
                version: None,
                elements: members
                    .iter()
                    .map(|character| {
                        member(character).map_or(ONLINE_LAST_SEEN, |person| {
                            if person.online.is_some() {
                                ONLINE_LAST_SEEN
                            } else {
                                person
                                    .settings
                                    .last_online_ms
                                    .unwrap_or(0)
                                    .saturating_mul(NANOS_PER_MS)
                            }
                        })
                    })
                    .collect(),
            }),
            invites,
            outstanding_invites: Some(company.invites.len() as u64),
            ..GuildsState::default()
        }
    }

    /// What the group entity shows of `member`; `leader` sets its leader flag.
    pub(crate) fn member_view(&self, member: Uuid, leader: bool) -> Option<GroupMemberView> {
        let person = self.people.get(&member)?;
        Some(GroupMemberView {
            character: *member.as_bytes(),
            name: person.name.clone(),
            icon: person
                .settings
                .icon
                .map(|icon| icon_of_bytes(&icon))
                .unwrap_or_default(),
            role: person.group_role,
            health: person.vitals.health_percent,
            mana: person.vitals.mana_percent,
            connected: person.online.is_some(),
            dead: person.vitals.dead,
            leader,
            raid_leader: false,
            raid_assistant: false,
            faction: person.settings.faction,
            level: u8::try_from(person.settings.level).unwrap_or(u8::MAX),
        })
    }

    /// The last ping and ping target of each member of `members` in their order, as `viewer`
    /// gets them: its own slot carries none. Retail (Observed): the player's own 2407 calls never set a ping child
    /// in its own group entity in `genesis_and_lazarus` (calls at 155.632 s, 306.030 s,
    /// 721.288 s with data and 12 more; member slot 2 never carries one, the other members'
    /// slots change with their own calls, slot 5 at 106.809 s and 261.004 s),
    /// `dungeon_great_cleave-springs` (23 calls, 1735.752 s with data) and `opr_match_4`
    /// (874.784 s and 893.267 s with data: no server body holds their place).
    pub(crate) fn pings_seen_by(
        &self,
        viewer: Uuid,
        members: &[GroupMemberView],
    ) -> Vec<Option<GroupMemberPings>> {
        members
            .iter()
            .map(|member| {
                let member = Uuid::from_bytes(member.character);
                (member != viewer).then(|| {
                    self.people
                        .get(&member)
                        .map(|person| person.group_pings)
                        .unwrap_or_default()
                })
            })
            .collect()
    }

    /// The group entity of `character`: its raid group's in a raid ([`crate::raids`]), else its
    /// group's.
    fn group_entity_view(&self, character: Uuid) -> Option<(Uuid, GroupDataState)> {
        if let Some(raid_group) = self.own_raid_group_entity(character) {
            return Some(raid_group);
        }
        let group = self
            .people
            .get(&character)
            .and_then(|person| person.group)
            .and_then(|group| self.groups.get(&group))?;
        let members: Vec<GroupMemberView> = group
            .members
            .iter()
            .filter_map(|member| self.member_view(*member, *member == group.leader))
            .collect();
        Some((
            group.id,
            GroupDataState::whole(*group.id.as_bytes(), &members)
                .with_pings(&self.pings_seen_by(character, &members)),
        ))
    }
}

/// The delivery of `entity`, the group entity of `character`, when it differs from the one
/// `sent` holds; `sent` takes it.
fn group_entity_change(
    character: Uuid,
    sent: &mut SentViews,
    entity: Option<(Uuid, GroupDataState)>,
) -> Option<GroupEntityDelivery> {
    if sent.group_entity.as_ref() == Some(&entity) {
        return None;
    }
    let view = match &entity {
        Some((group, state)) => encode(|w| state.write(w)).map(|body| {
            Some(GroupEntityView {
                group: *group,
                body,
            })
        }),
        None => Some(None),
    };
    sent.group_entity = Some(entity);
    view.map(|view| GroupEntityDelivery { character, view })
}

/// The encoded form of a raid member's raid entity and its raid's other groups.
fn raid_entity_view(raid: &RaidView) -> Option<RaidEntityView> {
    let body = encode(|writer| raid.state.write(writer))?;
    let groups = raid
        .groups
        .iter()
        .map(|(group, state)| {
            encode(|writer| state.write(writer)).map(|body| GroupEntityView {
                group: *group,
                body,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(RaidEntityView {
        entity: raid.entity,
        body,
        groups,
    })
}

/// The company state with `version` on each of its lists.
fn with_versions(mut state: GuildsState, version: u64) -> GuildsState {
    let version = Some(version);
    if let Some(list) = &mut state.member_ids {
        list.version = version;
    }
    if let Some(list) = &mut state.member_ranks {
        list.version = version;
    }
    if let Some(list) = &mut state.member_online {
        list.version = version;
    }
    if let Some(list) = &mut state.member_last_online_ns {
        list.version = version;
    }
    if let Some(list) = &mut state.invites {
        list.version = version;
    }
    state
}

fn own(
    character: Uuid,
    kind: SocialStateKind,
    write: impl FnOnce(&mut Writer) -> Result<(), MessageError>,
) -> Option<OwnStateDelivery> {
    encode(write).map(|body| OwnStateDelivery {
        character,
        kind,
        body,
    })
}

/// The group vitals of one input.
pub(crate) fn vitals_of(input: &nw_bus::PlayerVitals) -> GroupVitals {
    GroupVitals {
        health_percent: input.health_percent,
        mana_percent: input.mana_percent,
        dead: input.dead,
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::offset_from;
    use nw_messages::payload::MemberState;
    use nw_messages::social::group_data::{FLAG_CONNECTED, FLAG_LEADER, GROUP_DATA_TYPE_INDEX};
    use nw_messages::social::groups::{
        GROUP_INVITE_TYPE_INDEX, REPLY_ACCEPT, REPLY_TO_INVITE_TYPE_INDEX,
    };
    use nw_messages::social::raid_data::RAID_TYPE_WAR;
    use nw_messages::social::states::GROUPS_STATE_TYPE_INDEX;

    use super::*;
    use crate::raids::tests::raid_spec;
    use crate::world::tests::{NOW_MS, call, character, join, text, world};

    fn own_states(effects: &[Effect], to: Uuid, kind: SocialStateKind) -> Vec<Vec<u8>> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::OwnState { delivery, .. }
                    if delivery.character == to && delivery.kind == kind =>
                {
                    Some(delivery.body.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn entities(effects: &[Effect], to: Uuid) -> Vec<Option<GroupEntityView>> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::GroupEntity { delivery, .. } if delivery.character == to => {
                    Some(delivery.view.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn groups_state(body: &[u8]) -> GroupsState {
        match MemberState::decode(GROUPS_STATE_TYPE_INDEX, body).expect("decodes") {
            MemberState::Groups(state) => state,
            other => panic!("a groups state: {other:?}"),
        }
    }

    #[test]
    fn a_login_sends_every_state_once_and_then_only_changes() {
        let mut world = world();
        let effects = join(&mut world, 1, "Ann", "sim-a");
        for kind in [
            SocialStateKind::Groups,
            SocialStateKind::Social,
            SocialStateKind::Guilds,
            SocialStateKind::Chat,
        ] {
            assert_eq!(
                own_states(&effects, character(1), kind).len(),
                1,
                "{kind:?}"
            );
        }
        assert_eq!(entities(&effects, character(1)), [None], "no group");
        let again = world.input(
            &crate::world::tests::sim("sim-a"),
            nw_bus::SocialInput::Updated(crate::world::tests::player(1, "Ann", "sim-a")),
            NOW_MS,
        );
        assert!(
            again
                .iter()
                .all(|effect| !matches!(effect, Effect::OwnState { .. })),
            "nothing changed"
        );
    }

    #[test]
    fn an_invite_shows_to_both_and_a_join_makes_the_group_entity() {
        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-b");
        let mut args = text(&character(2).hyphenated().to_string());
        args.extend([0; 17]);
        let effects = call(
            &mut world,
            1,
            "sim-a",
            GROUP_INVITE_TYPE_INDEX,
            &args,
            NOW_MS,
        );
        let inbound = own_states(&effects, character(2), SocialStateKind::Groups);
        let [inbound] = inbound.as_slice() else {
            panic!("one groups state for the invitee: {inbound:?}");
        };
        let state = groups_state(inbound);
        let invites = state.inbound_invites.expect("inbound").elements;
        assert_eq!(invites.len(), 1);
        assert_eq!(
            invites[0].inviter,
            CharacterRef(Some(*character(1).as_bytes()))
        );
        assert_eq!(invites[0].created_ns, NOW_MS * NANOS_PER_MS);
        let outbound = own_states(&effects, character(1), SocialStateKind::Groups);
        assert_eq!(
            groups_state(&outbound[0])
                .outbound_invites
                .expect("outbound")
                .elements
                .len(),
            1
        );
        let mut reply = invites[0].invite.to_vec();
        reply.extend(REPLY_ACCEPT.to_be_bytes());
        let effects = call(
            &mut world,
            2,
            "sim-b",
            REPLY_TO_INVITE_TYPE_INDEX,
            &reply,
            NOW_MS,
        );
        let group = world.people[&character(2)].group.expect("a group");
        let joined = groups_state(&own_states(&effects, character(2), SocialStateKind::Groups)[0]);
        assert_eq!(joined.group_id, Some(*group.as_bytes()));
        assert_eq!(joined.inbound_invites.expect("inbound").elements.len(), 0);
        for member in [character(1), character(2)] {
            let views = entities(&effects, member);
            let [Some(view)] = views.as_slice() else {
                panic!("one group entity: {views:?}");
            };
            assert_eq!(view.group, group);
            let MemberState::GroupData(state) =
                MemberState::decode(GROUP_DATA_TYPE_INDEX, &view.body).expect("decodes")
            else {
                panic!("group data");
            };
            assert_eq!(
                state.members[0].flags,
                Some([FLAG_CONNECTED | FLAG_LEADER, 0])
            );
            assert_eq!(state.members[1].flags, Some([FLAG_CONNECTED, 0]));
        }
    }

    /// A world with characters 1 on sim `first` and 2 on sim `second` in one group that 1
    /// leads.
    fn group_of_two(first: &str, second: &str) -> SocialWorld {
        let mut world = world();
        join(&mut world, 1, "Ann", first);
        join(&mut world, 2, "Bob", second);
        let mut args = text(&character(2).hyphenated().to_string());
        args.extend([0; 17]);
        call(&mut world, 1, first, GROUP_INVITE_TYPE_INDEX, &args, NOW_MS);
        let invite = *world.group_invites.keys().next().expect("invite");
        let mut reply = invite.to_vec();
        reply.extend(REPLY_ACCEPT.to_be_bytes());
        call(
            &mut world,
            2,
            second,
            REPLY_TO_INVITE_TYPE_INDEX,
            &reply,
            NOW_MS,
        );
        world
    }

    /// A world with characters 1 on sim `first` and 2 on sim `second` in raid group 0 of one
    /// war raid.
    fn raid_of_two(first: &str, second: &str) -> SocialWorld {
        let mut world = world();
        for (number, name, on) in [(1, "Ann", first), (2, "Bob", second)] {
            join(&mut world, number, name, on);
            world.input(
                &crate::world::tests::sim(on),
                nw_bus::SocialInput::RaidJoin {
                    character: character(number),
                    raid: raid_spec(RAID_TYPE_WAR),
                    group: 0,
                },
                NOW_MS,
            );
        }
        world
    }

    #[test]
    fn group_vitals_change_the_group_entity_of_every_member() {
        let mut world = group_of_two("sim-a", "sim-a");
        let effects = world.input(
            &crate::world::tests::sim("sim-a"),
            nw_bus::SocialInput::Vitals(nw_bus::PlayerVitals {
                character: character(2),
                health_percent: 40,
                mana_percent: 100,
                dead: false,
            }),
            NOW_MS,
        );
        for member in [character(1), character(2)] {
            assert_eq!(entities(&effects, member).len(), 1, "{member}");
        }
    }

    /// A test height in metres.
    const HEIGHT_M: f32 = 30.0;
    /// Metres of a move in reach of the absolute place.
    const NEAR_M: f32 = 1.0;
    /// Metres of a move out of reach of the absolute place.
    const FAR_M: f32 = 3.0;
    /// A test place, metres east and north.
    const START: [f32; 2] = [1000.0, 2000.0];

    /// The place `east` metres east of [`START`].
    fn east_of_start(east: f32) -> [f32; 3] {
        [START[0] + east, START[1], HEIGHT_M]
    }

    fn position(at: [f32; 3]) -> InputPosition {
        InputPosition::from_metres(at[0], at[1], at[2]).expect("finite")
    }

    /// Character `number` on sim `on` tells its place `at`.
    fn moved(world: &mut SocialWorld, number: u128, on: &str, at: [f32; 3]) -> Vec<Effect> {
        world.input(
            &crate::world::tests::sim(on),
            nw_bus::SocialInput::Place(nw_bus::PlayerPlace {
                character: character(number),
                position: at,
            }),
            NOW_MS,
        )
    }

    /// The group entity states `effects` send to `to`, with the sim of each.
    fn entity_states(effects: &[Effect], to: Uuid) -> Vec<(String, GroupDataState)> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::GroupEntity { sim, delivery } if delivery.character == to => {
                    let view = delivery.view.as_ref().expect("a group entity");
                    let MemberState::GroupData(state) =
                        MemberState::decode(GROUP_DATA_TYPE_INDEX, &view.body).expect("decodes")
                    else {
                        panic!("group data");
                    };
                    Some((sim.to_string(), *state))
                }
                _ => None,
            })
            .collect()
    }

    /// The one group entity state `effects` send to `to`.
    fn one_state(effects: &[Effect], to: Uuid) -> GroupDataState {
        let states = entity_states(effects, to);
        let [(_, state)] = states.as_slice() else {
            panic!("one group entity for {to}: {states:?}");
        };
        state.clone()
    }

    #[test]
    fn a_first_place_is_absolute_with_no_offset_for_every_member() {
        let mut world = raid_of_two("sim-a", "sim-a");
        let effects = moved(&mut world, 2, "sim-a", east_of_start(0.0));
        let at = position(east_of_start(0.0));
        for member in [character(1), character(2)] {
            let state = one_state(&effects, member);
            assert_eq!(
                state.places[1].place,
                GroupPlace {
                    relative: offset_from(at, at),
                    absolute: Some(at),
                },
                "{member}"
            );
            assert_eq!(state.places[0].place, GroupPlace::default(), "no place yet");
        }
        assert!(
            effects
                .iter()
                .all(|effect| matches!(effect, Effect::GroupEntity { .. })),
            "a move sends the group entities alone"
        );
    }

    #[test]
    fn a_move_in_reach_changes_the_relative_place_alone() {
        let mut world = raid_of_two("sim-a", "sim-a");
        let before = one_state(
            &moved(&mut world, 2, "sim-a", east_of_start(0.0)),
            character(1),
        );
        let after = one_state(
            &moved(&mut world, 2, "sim-a", east_of_start(NEAR_M)),
            character(1),
        );
        let anchor = position(east_of_start(0.0));
        assert_eq!(after.places[1].place.absolute, Some(anchor));
        assert_eq!(
            after.places[1].place.relative,
            offset_from(anchor, position(east_of_start(NEAR_M)))
        );
        let mut expected = GroupDataState::default();
        expected.places[1].place.relative = after.places[1].place.relative;
        assert_eq!(after.change_from(&before), Some(expected));
    }

    #[test]
    fn a_move_out_of_reach_sends_a_new_absolute_place() {
        let mut world = raid_of_two("sim-a", "sim-a");
        moved(&mut world, 2, "sim-a", east_of_start(0.0));
        let effects = moved(&mut world, 2, "sim-a", east_of_start(FAR_M));
        let far = position(east_of_start(FAR_M));
        let state = one_state(&effects, character(1));
        assert_eq!(
            state.places[1].place,
            GroupPlace {
                relative: offset_from(far, far),
                absolute: Some(far),
            }
        );
    }

    #[test]
    fn a_plain_group_member_place_sends_nothing() {
        let mut world = group_of_two("sim-a", "sim-a");
        assert!(moved(&mut world, 2, "sim-a", east_of_start(0.0)).is_empty());
        let (_, state) = world
            .group_entity_view(character(1))
            .expect("a group entity");
        assert!(
            state
                .places
                .iter()
                .all(|slot| slot.place == GroupPlace::default()),
            "a plain group holds no places"
        );
    }

    #[test]
    fn an_unchanged_place_sends_nothing() {
        let mut world = raid_of_two("sim-a", "sim-a");
        moved(&mut world, 2, "sim-a", east_of_start(0.0));
        assert!(moved(&mut world, 2, "sim-a", east_of_start(0.0)).is_empty());
    }

    #[test]
    fn a_member_on_another_sim_sees_the_place() {
        let mut world = raid_of_two("sim-a", "sim-b");
        let effects = moved(&mut world, 2, "sim-b", east_of_start(0.0));
        let to_first = entity_states(&effects, character(1));
        let [(sim, state)] = to_first.as_slice() else {
            panic!("one group entity: {to_first:?}");
        };
        assert_eq!(sim, "sim-a", "the sim of the member that sees it");
        assert!(state.places[1].place.absolute.is_some());
    }

    #[test]
    fn a_handoff_keeps_the_absolute_place() {
        let mut world = raid_of_two("sim-a", "sim-b");
        moved(&mut world, 2, "sim-b", east_of_start(0.0));
        world.input(
            &crate::world::tests::sim("sim-b"),
            nw_bus::SocialInput::Left {
                character: character(2),
                reason: nw_bus::LeaveReason::Handoff,
            },
            NOW_MS,
        );
        join(&mut world, 2, "Bob", "sim-c");
        let effects = moved(&mut world, 2, "sim-c", east_of_start(NEAR_M));
        let state = one_state(&effects, character(1));
        assert_eq!(
            state.places[1].place.absolute,
            Some(position(east_of_start(0.0))),
            "the absolute place of the first sim"
        );
        assert_eq!(
            entity_states(&effects, character(2))[0].0,
            "sim-c",
            "the moved member's new sim"
        );
    }
}
