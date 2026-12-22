// SPDX-License-Identifier: AGPL-3.0-or-later
//! Groups: invites, answers, leaving, the leader, and the group's voice channel, across sims.
//!
//! The retail flow of the captures (see `nw_messages::social::groups`): an invite of an offline
//! player gets a 3453; when an invite ends, the inviter and the invitee each get a 1677; a
//! member who leaves gets a 5283 for each other member and each other member one for it. A group
//! of one member ends. An invite ends when its inviter or invitee goes offline.
//!
//! The client shows a group from the `GroupsComponentReplicatedState` (`groupId`,
//! `inboundGroupInvites`, `outboundGroupInvites`) and the group entity
//! (`GroupDataComponentReplicatedState`), which [`crate::views`] sends. The kick vote (3498,
//! 3499) is in [`crate::kick_votes`].
//!
//! A ping (2407) becomes the player's last ping in its member slot of the group entity, its count
//! one more ([`nw_messages::social::group_data::GroupMemberPing`]); every member sees it there.
//! A cancel (3486) is an all-zero ping, its count one more: the state of an all-zero 2407, the
//! only ping retail sends with no type, place or shout (Observed in the ping's doc; what retail
//! does on a 3486 is in no capture, Inferred). A target ping (3490) becomes the player's ping
//! target in the same slot, its count one more
//! ([`nw_messages::social::group_data::GroupMemberPingTarget`], Inferred).
//! Retail sends no 2407 to a client (0 server 2407 in the captures): the call is a server-facet
//! call only.
//!
//! A withdraw (3471) ends every group invite the player sent; the client sends it before a PvP
//! flag change and waits for its outbound invites to be removed.
//!
//! A role choice (5390) sets the role child of the player's member block in its group entity
//! (Observed, `raid_group_influence_race` 71.624 s and 75.675 s). A group grows into a players'
//! raid by the convert-to-raid vote (5317, 5318); the raid calls (moves 3501, swaps 541,
//! permissions 2422, kicks 3500), a raid member's invites and leave are
//! [`crate::player_raids`]; a plain group refuses the raid calls. The raids of wars and matches
//! are [`crate::raids`].

use std::collections::BTreeMap;

use nw_bus::{Companions, GroupAnswer, LayerCount, LayerId};
use nw_db::SocialGroup;
use nw_messages::social::group_data::{CHOOSABLE_ROLES, GroupMemberPings, PingData};
use nw_messages::social::groups::{
    ERROR_INVITEE_OFFLINE, INVITE_ENDED_ACCEPTED, INVITE_ENDED_REJECTED,
    INVITE_ENDED_STREAMER_BLOCK, INVITE_ENDED_WITHDRAWN, REMOVED_KICKED, REMOVED_LEFT,
    REPLY_ACCEPT,
};
use nw_messages::social::players::STREAMER_MODE_GROUP;
use nw_messages::social::{CharacterRef, GroupCall, GroupPush, SocialPush};
use uuid::Uuid;

use crate::effects::StoreOp;
use crate::voice::new_group_channel;
use crate::world::{GroupInvite, METRIC_CALLS, REFUSED, RESULT_LABEL, SocialWorld};

/// Most members of a group: the client's `Hud.LocalPlayer.Group.MaxMembers` (Observed: 5, set in
/// `FUN_14344f6c0` beside `Hud.LocalPlayer.Raid.MaxGroups` 10) and the five member blocks of the
/// group entity.
pub(crate) const GROUP_MEMBER_LIMIT: usize = 5;
/// The last byte of every retail 1677.
pub(crate) const INVITE_REMOVED_FLAG: u8 = 0;
/// The 3453 error of an invite that the rules refuse (the invitee blocks the inviter, is in a
/// group, or the group is full) and of an accepted invite whose group filled up. Inferred: the
/// only retail 3453 error of the captures is [`ERROR_INVITEE_OFFLINE`], and the client's other
/// error values are Unknown; it also tells a blocked inviter nothing more than an offline
/// invitee would.
const ERROR_INVITE_REFUSED: u32 = ERROR_INVITEE_OFFLINE;

fn reference(character: Uuid) -> CharacterRef {
    CharacterRef(Some(*character.as_bytes()))
}

impl SocialWorld {
    /// The group of `character` for the director's [`nw_bus::GroupQuery`] (group expeditions):
    /// its id, leader and every member, the character included; [`GroupAnswer::Alone`] when it is
    /// in no group. A member of a players' raid answers with the raid: its id, leader and every
    /// member (a raid trial takes up to 10, `RaidCutlassKeys00` `TeamCapacity`; the converted
    /// group ends, so the raid is the only group its members have, `crate::player_raids`).
    pub fn group_of(&self, character: Uuid) -> GroupAnswer {
        if let Some(entity) = self.player_raid_of(character)
            && let Some(raid) = self.raids.get(&entity)
        {
            return GroupAnswer::Group {
                group: Uuid::from_bytes(entity),
                leader: raid.leader.unwrap_or(character),
                members: raid.seats.iter().map(|(member, _)| *member).collect(),
            };
        }
        self.people
            .get(&character)
            .and_then(|person| person.group)
            .and_then(|group| self.groups.get(&group))
            .filter(|group| group.members.contains(&character))
            .map_or(GroupAnswer::Alone, |group| GroupAnswer::Group {
                group: group.id,
                leader: group.leader,
                members: group.members.clone(),
            })
    }

    /// On which layers the online members of `character`'s group and its online friends play, for
    /// the director's choice of its layer ([`nw_bus::CompanionsQuery`]).
    #[must_use]
    pub fn companions_of(&self, character: Uuid) -> Companions {
        let group = match self.group_of(character) {
            GroupAnswer::Group { members, .. } => members,
            GroupAnswer::Alone => Vec::new(),
        };
        let friends = self
            .people
            .get(&character)
            .map(|person| person.friends.iter().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        Companions {
            group: self.layers_of(character, &group),
            friends: self.layers_of(character, &friends),
        }
    }

    /// The layers of the online characters of `others`, without `character` itself.
    fn layers_of(&self, character: Uuid, others: &[Uuid]) -> Vec<LayerCount> {
        let mut players: BTreeMap<LayerId, u32> = BTreeMap::new();
        for online in others
            .iter()
            .filter(|other| **other != character)
            .filter_map(|other| self.people.get(other)?.online.as_ref())
        {
            *players.entry(online.layer).or_default() += 1;
        }
        players
            .into_iter()
            .map(|(layer, players)| LayerCount { layer, players })
            .collect()
    }

    pub(crate) fn group_call(&mut self, character: Uuid, call: GroupCall, now_ms: u64) {
        match call {
            GroupCall::Invite {
                character: invitee,
                extra,
                ..
            } => self.invite_to_group(character, &invitee, extra, now_ms),
            GroupCall::Reply { invite, answer } => self.reply_to_group(character, invite, answer),
            GroupCall::Leave { .. } => {
                if self.player_raid_of(character).is_some() {
                    self.leave_player_raid(character);
                } else {
                    self.leave_group(character);
                }
            }
            GroupCall::SetLeader { character: leader } => self.set_leader(character, &leader),
            GroupCall::KickVote { character: target } => {
                self.initiate_kick_vote(character, &target, now_ms);
            }
            GroupCall::Ping { ping } => {
                self.change_group_pings(character, |pings| GroupMemberPings {
                    ping: pings.ping.next(ping),
                    ..pings
                })
            }
            GroupCall::CancelPing => self.change_group_pings(character, |pings| GroupMemberPings {
                ping: pings.ping.next(PingData::default()),
                ..pings
            }),
            GroupCall::TargetPing { target } => {
                self.change_group_pings(character, |pings| GroupMemberPings {
                    target: Some(pings.target.unwrap_or_default().next(target)),
                    ..pings
                });
            }
            GroupCall::MoveRaidMember {
                character: member,
                group,
            } => {
                self.move_raid_member(character, &member, group);
            }
            GroupCall::RemoveRaidMember { character: member } => {
                self.remove_raid_member(character, &member);
            }
            GroupCall::SwapRaidMembers { first, second } => {
                self.swap_raid_members(character, &first, &second);
            }
            GroupCall::ChooseRole { role } => self.choose_role(character, role),
            GroupCall::SetRaidPermission {
                character: member,
                permission,
            } => self.set_raid_permission(character, &member, permission),
            GroupCall::InitiateConvertToRaid => self.initiate_convert_to_raid(character, now_ms),
            GroupCall::WithdrawInvites => {
                self.end_group_invites(INVITE_ENDED_WITHDRAWN, |invite| {
                    invite.inviter == character
                });
            }
            GroupCall::ConvertToRaidVote { accept } => {
                self.vote_convert_to_raid(character, accept, now_ms);
            }
            GroupCall::KickVoteAnswer { accept } => self.vote_kick(character, accept, now_ms),
        }
    }

    /// Sets the role `role` of `character`; its group's entity shows it. A role outside
    /// [`CHOOSABLE_ROLES`] is refused.
    fn choose_role(&mut self, character: Uuid, role: u8) {
        let Some(person) = self
            .people
            .get_mut(&character)
            .filter(|_| CHOOSABLE_ROLES.contains(&role))
        else {
            metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
            return;
        };
        person.group_role = role;
        // Its group's members see the new role in their group entity.
        self.touch(character);
    }

    /// The pings of `character` after `change` (module doc); its group entity (its raid group's
    /// in a raid) shows them to every member. A ping becomes its last ping, its count one more.
    /// Retail (Observed, `raid_group_influence_race`): the 2407 at 1776.235 s set the player's own
    /// member slot ping child to its type, place and shout with count 13 from 1776.919 s; the one
    /// at 2497.279 s to count 19 at 2497.563 s; the all-zero calls between raised the count with
    /// zero data (slot 2 counts 2, 3 and 4 at 160.279 s, 311.239 s and 465.447 s).
    fn change_group_pings(
        &mut self,
        character: Uuid,
        change: impl FnOnce(GroupMemberPings) -> GroupMemberPings,
    ) {
        let Some(person) = self.people.get_mut(&character) else {
            metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
            return;
        };
        person.group_pings = change(person.group_pings);
        self.touch(character);
    }

    /// The invite of `inviter` to the player of id text `invitee`; `raid_group` is the raid group
    /// id a players' raid member's invite names ([`GroupCall::Invite`]).
    fn invite_to_group(&mut self, inviter: Uuid, invitee: &str, raid_group: [u8; 16], now_ms: u64) {
        let Some(target) = self.known(invitee).filter(|target| *target != inviter) else {
            metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
            return;
        };
        if !self.is_online(target) {
            let push = GroupPush::Error {
                error: ERROR_INVITEE_OFFLINE,
                character: reference(target),
            };
            self.push(&[inviter], SocialPush::Group(push));
            return;
        }
        if self.streamer_blocks(target, STREAMER_MODE_GROUP) {
            // Retail ends it as blocked by streamer mode; the client shows the inviter alone a
            // text ([`INVITE_ENDED_STREAMER_BLOCK`]).
            metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
            let push = invite_removed(
                *Uuid::new_v4().as_bytes(),
                target,
                INVITE_ENDED_STREAMER_BLOCK,
                true,
            );
            self.push(&[inviter], push);
            return;
        }
        if self.player_raid_of(inviter).is_some() {
            self.invite_to_player_raid(inviter, target, raid_group, now_ms);
            return;
        }
        let blocked = self
            .people
            .get(&target)
            .is_some_and(|person| person.blocks.contains(&inviter));
        let target_grouped = self
            .people
            .get(&target)
            .is_some_and(|person| person.group.is_some());
        let full = self
            .people
            .get(&inviter)
            .and_then(|person| person.group)
            .and_then(|group| self.groups.get(&group))
            .is_some_and(|group| {
                group.leader != inviter || group.members.len() >= GROUP_MEMBER_LIMIT
            });
        // A raid member takes no group invite and sends none ([`crate::raids`]).
        let in_raid = self.raid_seat(inviter).is_some() || self.raid_seat(target).is_some();
        if blocked || target_grouped || full || in_raid {
            metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
            self.refuse_group(inviter, target);
            return;
        }
        let mut id = [0; 16];
        id.copy_from_slice(Uuid::new_v4().as_bytes());
        self.group_invites.insert(
            id,
            GroupInvite {
                inviter,
                invitee: target,
                created_ms: now_ms,
                raid_group: None,
            },
        );
        // Both see it in their groups state: the invitee's popup, the inviter's sent invites.
        self.touch(inviter);
        self.touch(target);
    }

    fn reply_to_group(&mut self, invitee: Uuid, invite: [u8; 16], answer: u32) {
        if self.reply_to_raid(invitee, invite, answer) {
            return;
        }
        let Some(open) = self
            .group_invites
            .get(&invite)
            .copied()
            .filter(|open| open.invitee == invitee)
        else {
            metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
            return;
        };
        let kind = if answer == REPLY_ACCEPT {
            INVITE_ENDED_ACCEPTED
        } else {
            INVITE_ENDED_REJECTED
        };
        self.end_group_invite(invite, open, kind);
        if answer == REPLY_ACCEPT {
            match open.raid_group {
                Some(group) => self.join_player_raid(open.inviter, invitee, group),
                None => self.join_group(open.inviter, invitee),
            }
        }
    }

    /// Ends invite `id` for reason `kind`: both sides get the retail 1677.
    fn end_group_invite(&mut self, id: [u8; 16], invite: GroupInvite, kind: u32) {
        self.group_invites.remove(&id);
        self.touch(invite.inviter);
        self.touch(invite.invitee);
        for (told, other, outbound) in [
            (invite.inviter, invite.invitee, true),
            (invite.invitee, invite.inviter, false),
        ] {
            self.push(&[told], invite_removed(id, other, kind, outbound));
        }
    }

    /// Ends the open invites of `character` for reason `kind`.
    pub(crate) fn drop_group_invites_of(&mut self, character: Uuid, kind: u32) {
        self.end_group_invites(kind, |invite| {
            invite.inviter == character || invite.invitee == character
        });
    }

    /// Ends every open invite that `ends` picks, for reason `kind`.
    fn end_group_invites(&mut self, kind: u32, ends: impl Fn(&GroupInvite) -> bool) {
        let ended: Vec<([u8; 16], GroupInvite)> = self
            .group_invites
            .iter()
            .filter(|(_, invite)| ends(invite))
            .map(|(id, invite)| (*id, *invite))
            .collect();
        for (id, invite) in ended {
            self.end_group_invite(id, invite, kind);
        }
    }

    /// Tells `told` that its group step with `other` was refused (3453).
    pub(crate) fn refuse_group(&mut self, told: Uuid, other: Uuid) {
        let push = GroupPush::Error {
            error: ERROR_INVITE_REFUSED,
            character: reference(other),
        };
        self.push(&[told], SocialPush::Group(push));
    }

    fn join_group(&mut self, inviter: Uuid, invitee: Uuid) {
        let invitee_grouped = self
            .people
            .get(&invitee)
            .is_some_and(|person| person.group.is_some());
        let inviter_group_full = self
            .people
            .get(&inviter)
            .and_then(|person| person.group)
            .and_then(|group| self.groups.get(&group))
            .is_some_and(|group| group.members.len() >= GROUP_MEMBER_LIMIT);
        let in_raid = self.raid_seat(inviter).is_some() || self.raid_seat(invitee).is_some();
        if invitee_grouped || inviter_group_full || in_raid {
            metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
            self.refuse_group(invitee, inviter);
            return;
        }
        let group_id = match self.people.get(&inviter).and_then(|person| person.group) {
            Some(group) => group,
            None => {
                let group = SocialGroup {
                    id: Uuid::new_v4(),
                    leader: inviter,
                    voice_channel: new_group_channel(),
                    members: vec![inviter],
                };
                let id = group.id;
                self.groups.insert(id, group);
                if let Some(person) = self.people.get_mut(&inviter) {
                    person.group = Some(id);
                }
                id
            }
        };
        let Some(group) = self.groups.get_mut(&group_id) else {
            return;
        };
        group.members.push(invitee);
        let saved = group.clone();
        if let Some(person) = self.people.get_mut(&invitee) {
            person.group = Some(group_id);
        }
        self.store(StoreOp::SaveGroup(saved));
    }

    pub(crate) fn leave_group(&mut self, character: Uuid) {
        self.remove_from_group(character, REMOVED_LEFT);
    }

    /// `character` leaves its group for `reason`: one that left ([`REMOVED_LEFT`]) gets a 5283
    /// for each other member and they one for it; a kicked one ([`REMOVED_KICKED`]) and the
    /// others get one 5283 naming it (the form of the raid kick, `crate::player_raids`). A group
    /// left with one member ends.
    pub(crate) fn remove_from_group(&mut self, character: Uuid, reason: u32) {
        let Some(group_id) = self.people.get(&character).and_then(|person| person.group) else {
            return;
        };
        let Some(group) = self.groups.get_mut(&group_id) else {
            return;
        };
        group.members.retain(|member| *member != character);
        let others = group.members.clone();
        if group.leader == character
            && let Some(next) = others.first()
        {
            group.leader = *next;
        }
        let saved = group.clone();
        if let Some(person) = self.people.get_mut(&character) {
            person.group = None;
        }
        // Its group entity goes and its group id clears.
        self.touch(character);
        let gone = GroupPush::MemberRemoved {
            character: reference(character),
            reason,
        };
        if reason == REMOVED_KICKED {
            let everyone: Vec<Uuid> = others.iter().copied().chain([character]).collect();
            self.push(&everyone, SocialPush::Group(gone));
        } else {
            for other in &others {
                let push = GroupPush::MemberRemoved {
                    character: reference(*other),
                    reason,
                };
                self.push(&[character], SocialPush::Group(push));
            }
            self.push(&others, SocialPush::Group(gone));
        }
        if others.len() <= 1 {
            for other in &others {
                if let Some(person) = self.people.get_mut(other) {
                    person.group = None;
                }
                self.touch(*other);
            }
            self.groups.remove(&group_id);
            self.store(StoreOp::DeleteGroup(group_id));
        } else {
            self.store(StoreOp::SaveGroup(saved));
        }
    }

    fn set_leader(&mut self, character: Uuid, leader: &str) {
        let Some(leader) = Uuid::parse_str(leader).ok() else {
            return;
        };
        let Some(group) = self
            .people
            .get(&character)
            .and_then(|person| person.group)
            .and_then(|group| self.groups.get_mut(&group))
            .filter(|group| group.leader == character && group.members.contains(&leader))
        else {
            metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
            return;
        };
        group.leader = leader;
        let saved = group.clone();
        self.store(StoreOp::SaveGroup(saved));
    }
}

/// The 1677 that tells a player of invite `id` with `other` that it ended for reason `kind`;
/// `outbound` for the inviter.
fn invite_removed(id: [u8; 16], other: Uuid, kind: u32, outbound: bool) -> SocialPush {
    SocialPush::Group(GroupPush::InviteRemoved {
        invite: id,
        other: reference(other),
        kind,
        second: CharacterRef(None),
        outbound,
        flag: INVITE_REMOVED_FLAG,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use nw_messages::social::ChatChannel;
    use nw_messages::social::chat::{
        RECEIVE_BATCHED_CHAT_MESSAGES_TYPE_INDEX, SEND_CHAT_MESSAGE_TYPE_INDEX,
    };
    use nw_messages::social::groups::{
        GROUP_ERROR_TYPE_INDEX, GROUP_INVITE_TYPE_INDEX, INVITE_REMOVED_TYPE_INDEX,
        LEAVE_GROUP_TYPE_INDEX, MEMBER_REMOVED_TYPE_INDEX, REPLY_TO_INVITE_TYPE_INDEX,
    };

    use super::*;
    use crate::Effect;
    use crate::world::tests::{
        NOW_MS, call, character, join, join_layer, layer, pushes, text, world,
    };

    pub(crate) fn invite_args(number: u128) -> Vec<u8> {
        let mut args = text(&character(number).hyphenated().to_string());
        args.extend([0; 17]);
        args
    }

    #[test]
    fn the_companions_of_a_player_are_counted_per_layer_and_offline_ones_are_not() {
        let mut world = world();
        world
            .people
            .get_mut(&character(1))
            .expect("Ann")
            .friends
            .extend([character(2), character(3)]);
        assert_eq!(world.companions_of(character(1)), Companions::default());
        join_layer(&mut world, (1, "Ann"), "sim-a", layer(1));
        join_layer(&mut world, (2, "Bob"), "sim-b", layer(2));
        assert_eq!(
            world.companions_of(character(1)),
            Companions {
                group: Vec::new(),
                friends: vec![LayerCount {
                    layer: layer(2),
                    players: 1
                }],
            }
        );
    }

    #[test]
    fn an_accepted_invite_makes_a_group_across_sims_and_leaving_ends_it() {
        let mut world = world();
        let effects = {
            join(&mut world, 1, "Ann", "sim-a");
            call(
                &mut world,
                1,
                "sim-a",
                GROUP_INVITE_TYPE_INDEX,
                &invite_args(2),
                NOW_MS,
            )
        };
        assert_eq!(
            pushes(&effects, GROUP_ERROR_TYPE_INDEX).len(),
            1,
            "Bob is offline"
        );
        join(&mut world, 2, "Bob", "sim-b");
        call(
            &mut world,
            1,
            "sim-a",
            GROUP_INVITE_TYPE_INDEX,
            &invite_args(2),
            NOW_MS,
        );
        let invite = *world.group_invites.keys().next().expect("an open invite");
        let mut reply = invite.to_vec();
        reply.extend(REPLY_ACCEPT.to_be_bytes());
        let effects = call(
            &mut world,
            2,
            "sim-b",
            REPLY_TO_INVITE_TYPE_INDEX,
            &reply,
            NOW_MS,
        );
        assert_eq!(pushes(&effects, INVITE_REMOVED_TYPE_INDEX).len(), 2);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Store(StoreOp::SaveGroup(_))))
        );
        let group = world.people[&character(2)].group.expect("Bob's group");
        assert_eq!(world.people[&character(1)].group, Some(group));
        let mut line = ChatChannel::Group.wire().to_be_bytes().to_vec();
        line.extend(text("hi"));
        line.extend(text(""));
        line.push(0);
        let heard = call(
            &mut world,
            1,
            "sim-a",
            SEND_CHAT_MESSAGE_TYPE_INDEX,
            &line,
            NOW_MS,
        );
        assert_eq!(
            pushes(&heard, RECEIVE_BATCHED_CHAT_MESSAGES_TYPE_INDEX).len(),
            2,
            "two sims"
        );
        let effects = call(
            &mut world,
            2,
            "sim-b",
            LEAVE_GROUP_TYPE_INDEX,
            &[0; 4],
            NOW_MS,
        );
        assert_eq!(pushes(&effects, MEMBER_REMOVED_TYPE_INDEX).len(), 2);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Store(StoreOp::DeleteGroup(_))))
        );
        assert!(world.groups.is_empty());
        assert_eq!(world.people[&character(1)].group, None);
    }

    fn group_error(effects: &[Effect]) -> Vec<(Vec<Uuid>, SocialPush)> {
        pushes(effects, GROUP_ERROR_TYPE_INDEX)
    }

    fn refused(to: u128, other: u128) -> (Vec<Uuid>, SocialPush) {
        (
            vec![character(to)],
            SocialPush::Group(GroupPush::Error {
                error: ERROR_INVITE_REFUSED,
                character: reference(character(other)),
            }),
        )
    }

    #[test]
    fn a_refused_invite_and_an_accept_into_a_full_group_are_answered() {
        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-a");
        join(&mut world, 3, "Cid", "sim-a");
        let invite = |world: &mut SocialWorld, from: u128, to: u128| {
            call(
                world,
                from,
                "sim-a",
                GROUP_INVITE_TYPE_INDEX,
                &invite_args(to),
                NOW_MS,
            )
        };
        world
            .people
            .get_mut(&character(2))
            .expect("Bob")
            .blocks
            .insert(character(1));
        assert_eq!(
            group_error(&invite(&mut world, 1, 2)),
            [refused(1, 2)],
            "blocked"
        );
        assert!(world.group_invites.is_empty());
        // Cid invites Ann; Bob's own group (Bob and Cid's) fills up before Ann answers.
        invite(&mut world, 3, 1);
        let open = *world.group_invites.keys().next().expect("an open invite");
        let full = SocialGroup {
            id: Uuid::from_u128(900),
            leader: character(3),
            voice_channel: String::new(),
            members: (3..3 + GROUP_MEMBER_LIMIT as u128).map(character).collect(),
        };
        for member in &full.members {
            if let Some(person) = world.people.get_mut(member) {
                person.group = Some(full.id);
            }
        }
        world.groups.insert(full.id, full);
        let mut reply = open.to_vec();
        reply.extend(REPLY_ACCEPT.to_be_bytes());
        let effects = call(
            &mut world,
            1,
            "sim-a",
            REPLY_TO_INVITE_TYPE_INDEX,
            &reply,
            NOW_MS,
        );
        assert_eq!(group_error(&effects), [refused(1, 3)], "the group is full");
        assert_eq!(world.people[&character(1)].group, None, "no silent join");
        assert_eq!(
            group_error(&invite(&mut world, 1, 3)),
            [refused(1, 3)],
            "Cid is in a group"
        );
    }

    #[test]
    fn the_group_query_names_the_group_its_leader_and_every_member() {
        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-b");
        assert_eq!(world.group_of(character(1)), GroupAnswer::Alone);
        call(
            &mut world,
            1,
            "sim-a",
            GROUP_INVITE_TYPE_INDEX,
            &invite_args(2),
            NOW_MS,
        );
        let invite = *world.group_invites.keys().next().expect("an open invite");
        let mut reply = invite.to_vec();
        reply.extend(REPLY_ACCEPT.to_be_bytes());
        call(
            &mut world,
            2,
            "sim-b",
            REPLY_TO_INVITE_TYPE_INDEX,
            &reply,
            NOW_MS,
        );
        let group = world.people[&character(2)].group.expect("Bob's group");
        let expected = GroupAnswer::Group {
            group,
            leader: character(1),
            members: vec![character(1), character(2)],
        };
        assert_eq!(world.group_of(character(1)), expected);
        assert_eq!(world.group_of(character(2)), expected);
        assert_eq!(world.group_of(character(3)), GroupAnswer::Alone);
    }

    #[test]
    fn a_ping_shows_in_every_members_group_entity_and_a_plain_group_refuses_raid_moves() {
        use nw_messages::payload::MemberState;
        use nw_messages::social::group_data::{
            GROUP_DATA_TYPE_INDEX, GroupMemberPing, GroupMemberPingTarget,
        };
        use nw_messages::social::groups::{
            CANCEL_PING_TYPE_INDEX, GROUP_PING_TYPE_INDEX, MOVE_RAID_MEMBER_TYPE_INDEX,
            SWAP_RAID_MEMBERS_TYPE_INDEX, TARGET_PING_TYPE_INDEX,
        };
        use nw_messages::wire::Reader;

        /// Retail `raid_group_influence_race` 1776.235 s: the 2407 after its header (type 2,
        /// a world position, no shout).
        const RETAIL_PING: [u8; 14] = [
            0x02, 0x45, 0xe7, 0xc8, 0xa4, 0x44, 0x49, 0x33, 0x73, 0x42, 0x24, 0x0c, 0x1e, 0x00,
        ];

        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-a");
        join(&mut world, 3, "Cid", "sim-a");
        for invitee in [2, 3] {
            call(
                &mut world,
                1,
                "sim-a",
                GROUP_INVITE_TYPE_INDEX,
                &invite_args(invitee),
                NOW_MS,
            );
            let invite = *world.group_invites.keys().next().expect("an open invite");
            let mut reply = invite.to_vec();
            reply.extend(REPLY_ACCEPT.to_be_bytes());
            call(
                &mut world,
                invitee,
                "sim-a",
                REPLY_TO_INVITE_TYPE_INDEX,
                &reply,
                NOW_MS,
            );
        }
        let group = world.people[&character(1)].group.expect("a group");
        assert_eq!(
            world.groups[&group].members,
            [character(1), character(2), character(3)]
        );
        let effects = call(
            &mut world,
            1,
            "sim-a",
            GROUP_PING_TYPE_INDEX,
            &RETAIL_PING,
            NOW_MS,
        );
        assert!(
            pushes(&effects, GROUP_PING_TYPE_INDEX).is_empty(),
            "retail sends no 2407 to a client"
        );
        let ping = PingData::read(&mut Reader::new(&RETAIL_PING)).expect("a retail ping");
        let expected = GroupMemberPing {
            data: ping,
            count: 1,
        };
        let mut seen: Vec<Uuid> = effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::GroupEntity { delivery, .. } => {
                    let view = delivery.view.as_ref()?;
                    match MemberState::decode(GROUP_DATA_TYPE_INDEX, &view.body).expect("reads") {
                        MemberState::GroupData(state) => {
                            assert_eq!(state.places[0].ping, Some(expected), "the pinger's slot");
                            // Slots by join order: Ann 0, Bob 1, Cid 2.
                            let (own, other) = if delivery.character == character(2) {
                                (1, 2)
                            } else {
                                (2, 1)
                            };
                            assert_eq!(state.places[own].ping, None, "no ping in its own slot");
                            assert_eq!(
                                state.places[other].ping,
                                Some(GroupMemberPing::default()),
                                "a member that never pinged"
                            );
                            Some(delivery.character)
                        }
                        other => panic!("group data: {other:?}"),
                    }
                }
                _ => None,
            })
            .collect();
        seen.sort();
        assert_eq!(
            seen,
            [character(2), character(3)],
            "the other members; the pinger's own entity does not change"
        );
        call(
            &mut world,
            1,
            "sim-a",
            GROUP_PING_TYPE_INDEX,
            &[0; RETAIL_PING.len()],
            NOW_MS,
        );
        assert_eq!(
            world.people[&character(1)].group_pings.ping,
            GroupMemberPing {
                data: PingData::default(),
                count: 2
            },
            "an all-zero call is a ping too"
        );
        call(
            &mut world,
            1,
            "sim-a",
            GROUP_PING_TYPE_INDEX,
            &RETAIL_PING,
            NOW_MS,
        );
        call(&mut world, 1, "sim-a", CANCEL_PING_TYPE_INDEX, &[], NOW_MS);
        assert_eq!(
            world.people[&character(1)].group_pings.ping,
            GroupMemberPing {
                data: PingData::default(),
                count: 4
            },
            "a cancel is an all-zero ping"
        );
        const TARGET: u64 = 0x0102_0304_0506_0708;
        let effects = call(
            &mut world,
            1,
            "sim-a",
            TARGET_PING_TYPE_INDEX,
            &TARGET.to_be_bytes(),
            NOW_MS,
        );
        let expected_target = GroupMemberPingTarget {
            target: TARGET,
            count: 1,
        };
        assert_eq!(
            world.people[&character(1)].group_pings.target,
            Some(expected_target)
        );
        let targets: Vec<_> = effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::GroupEntity { delivery, .. } => {
                    let view = delivery.view.as_ref()?;
                    match MemberState::decode(GROUP_DATA_TYPE_INDEX, &view.body).expect("reads") {
                        MemberState::GroupData(state) => Some(state.places[0].ping_target),
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            targets,
            [Some(expected_target); 2],
            "both other members see the pinger's target"
        );
        let swap = [
            text(&character(2).hyphenated().to_string()),
            text(&character(3).hyphenated().to_string()),
        ]
        .concat();
        call(
            &mut world,
            1,
            "sim-a",
            SWAP_RAID_MEMBERS_TYPE_INDEX,
            &swap,
            NOW_MS,
        );
        let mut move_args = text(&character(3).hyphenated().to_string());
        move_args.push(0);
        call(
            &mut world,
            1,
            "sim-a",
            MOVE_RAID_MEMBER_TYPE_INDEX,
            &move_args,
            NOW_MS,
        );
        assert_eq!(
            world.groups[&group].members,
            [character(1), character(2), character(3)],
            "a plain group refuses the raid calls"
        );
    }

    #[test]
    fn a_chosen_role_shows_in_the_group_entity_and_an_unknown_role_is_refused() {
        use nw_messages::payload::MemberState;
        use nw_messages::social::group_data::{GROUP_DATA_TYPE_INDEX, ROLE_NONE};
        use nw_messages::social::groups::CHOOSE_ROLE_TYPE_INDEX;

        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-a");
        call(
            &mut world,
            1,
            "sim-a",
            GROUP_INVITE_TYPE_INDEX,
            &invite_args(2),
            NOW_MS,
        );
        let invite = *world.group_invites.keys().next().expect("an open invite");
        let mut reply = invite.to_vec();
        reply.extend(REPLY_ACCEPT.to_be_bytes());
        call(
            &mut world,
            2,
            "sim-a",
            REPLY_TO_INVITE_TYPE_INDEX,
            &reply,
            NOW_MS,
        );
        let tank = *CHOOSABLE_ROLES.start();
        let effects = call(
            &mut world,
            2,
            "sim-a",
            CHOOSE_ROLE_TYPE_INDEX,
            &[tank],
            NOW_MS,
        );
        assert_eq!(world.people[&character(2)].group_role, tank);
        let roles: Vec<Option<u8>> = effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::GroupEntity { delivery, .. } if delivery.character == character(1) => {
                    delivery.view.as_ref()
                }
                _ => None,
            })
            .map(|view| {
                match MemberState::decode(GROUP_DATA_TYPE_INDEX, &view.body).expect("reads") {
                    MemberState::GroupData(state) => state.members[1].role,
                    other => panic!("group data: {other:?}"),
                }
            })
            .collect();
        assert_eq!(roles, [Some(tank)], "the other member sees the role");
        let past = *CHOOSABLE_ROLES.end() + 1;
        call(
            &mut world,
            2,
            "sim-a",
            CHOOSE_ROLE_TYPE_INDEX,
            &[past],
            NOW_MS,
        );
        assert_eq!(world.people[&character(2)].group_role, tank, "refused");
        call(
            &mut world,
            1,
            "sim-a",
            CHOOSE_ROLE_TYPE_INDEX,
            &[ROLE_NONE],
            NOW_MS,
        );
        assert_eq!(world.people[&character(1)].group_role, ROLE_NONE, "refused");
    }

    #[test]
    fn a_withdraw_ends_only_the_invites_the_player_sent() {
        use nw_messages::social::groups::WITHDRAW_INVITES_TYPE_INDEX;

        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-a");
        join(&mut world, 3, "Cid", "sim-a");
        for (inviter, invitee) in [(1, 2), (3, 1)] {
            call(
                &mut world,
                inviter,
                "sim-a",
                GROUP_INVITE_TYPE_INDEX,
                &invite_args(invitee),
                NOW_MS,
            );
        }
        assert_eq!(world.group_invites.len(), 2);
        let effects = call(
            &mut world,
            1,
            "sim-a",
            WITHDRAW_INVITES_TYPE_INDEX,
            &[],
            NOW_MS,
        );
        let removed = pushes(&effects, INVITE_REMOVED_TYPE_INDEX);
        let mut told: Vec<Uuid> = removed.iter().flat_map(|(to, _)| to.clone()).collect();
        told.sort();
        assert_eq!(
            told,
            [character(1), character(2)],
            "both sides of its invite"
        );
        assert_eq!(removed_kinds(&effects), [INVITE_ENDED_WITHDRAWN; 2]);
        let left: Vec<(Uuid, Uuid)> = world
            .group_invites
            .values()
            .map(|invite| (invite.inviter, invite.invitee))
            .collect();
        assert_eq!(
            left,
            [(character(3), character(1))],
            "the invite it got stays"
        );
    }

    /// The `kind` of every 1677 in `effects`.
    fn removed_kinds(effects: &[Effect]) -> Vec<u32> {
        pushes(effects, INVITE_REMOVED_TYPE_INDEX)
            .into_iter()
            .filter_map(|(_, push)| match push {
                SocialPush::Group(GroupPush::InviteRemoved { kind, .. }) => Some(kind),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn streamer_mode_with_the_group_bit_ends_an_invite_for_the_inviter_alone() {
        use nw_messages::social::groups::INVITE_ENDED_STREAMER_BLOCK;
        use nw_messages::social::players::{STREAMER_MODE_GROUP, STREAMER_MODE_MAIN};

        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-a");
        world
            .people
            .get_mut(&character(2))
            .expect("Bob")
            .settings
            .streamer_mode = (STREAMER_MODE_MAIN | STREAMER_MODE_GROUP).to_le_bytes();
        let effects = call(
            &mut world,
            1,
            "sim-a",
            GROUP_INVITE_TYPE_INDEX,
            &invite_args(2),
            NOW_MS,
        );
        assert!(world.group_invites.is_empty());
        let removed = pushes(&effects, INVITE_REMOVED_TYPE_INDEX);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].0, [character(1)]);
        assert_eq!(removed_kinds(&effects), [INVITE_ENDED_STREAMER_BLOCK]);
    }

    #[test]
    fn a_declined_invite_ends_as_rejected_and_an_offline_one_as_disconnected() {
        use nw_messages::social::groups::{INVITE_ENDED_DISCONNECTED, INVITE_ENDED_REJECTED};
        /// The retail 3495 answer of a decline (`MSQ22-lv67`).
        const REPLY_DECLINE: u32 = 1;

        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-a");
        let invite = |world: &mut SocialWorld| {
            call(
                world,
                1,
                "sim-a",
                GROUP_INVITE_TYPE_INDEX,
                &invite_args(2),
                NOW_MS,
            );
            *world.group_invites.keys().next().expect("an open invite")
        };
        let open = invite(&mut world);
        let mut reply = open.to_vec();
        reply.extend(REPLY_DECLINE.to_be_bytes());
        let effects = call(
            &mut world,
            2,
            "sim-a",
            REPLY_TO_INVITE_TYPE_INDEX,
            &reply,
            NOW_MS,
        );
        assert_eq!(removed_kinds(&effects), [INVITE_ENDED_REJECTED; 2]);
        assert!(world.people[&character(1)].group.is_none(), "no group");
        invite(&mut world);
        let effects = world.sim_lost(&crate::world::tests::sim("sim-a"), NOW_MS);
        assert!(
            removed_kinds(&effects)
                .iter()
                .all(|kind| *kind == INVITE_ENDED_DISCONNECTED)
        );
    }

    #[test]
    fn an_invite_ends_when_its_invitee_goes_offline() {
        let mut world = world();
        join(&mut world, 1, "Ann", "sim-a");
        join(&mut world, 2, "Bob", "sim-a");
        call(
            &mut world,
            1,
            "sim-a",
            GROUP_INVITE_TYPE_INDEX,
            &invite_args(2),
            NOW_MS,
        );
        let effects = world.sim_lost(&crate::world::tests::sim("sim-a"), NOW_MS);
        assert!(world.group_invites.is_empty());
        assert!(pushes(&effects, INVITE_REMOVED_TYPE_INDEX).len() <= 2);
    }
}
