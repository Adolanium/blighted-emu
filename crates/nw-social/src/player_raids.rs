// SPDX-License-Identifier: AGPL-3.0-or-later
//! Players' raids (raid type 4): a group that grows into a raid of four groups by the
//! convert-to-raid vote, its leader and assistants, its invites, moves, swaps and leaves.
//!
//! Observed, the raid (`raid_group_influence_race`, `Playthrough_Part_18`, `WURM`,
//! `Hive gorgon raid third boss`, `arvaysa_gorgon_raid`, `Gorgon`, `Hatchery`, the elite beasts
//! quest ledger; findings `2026-11-12-wars-and-sieges.md`, "Raids - sixth pass"):
//!
//! - A member's own groups state (1994) names its raid group as `groupId`, the raid id, `raidType`
//!   4 and `createSource` [`PLAYER_RAID_CREATE_SOURCE`] (8 of 8 ledgers); the raid entity (28)
//!   has `lifetime` 0, four group ids and up to 20 members (`WURM`, `Playthrough_Part_18`: 0x14).
//!   After the raid the fields are zero, the create source too (`Playthrough_Part_18`
//!   6612.115 s).
//! - The raid's group entities carry the raid group index, the icon and the colour index; the
//!   member flags mark the raid leader (`0x02`) and its assistants (`0x04`)
//!   ([`nw_messages::social::group_data`]).
//! - A raid invite (`Playthrough_Part_18` 1868.823 s) is a group invite whose group is the
//!   inviter's chosen raid group and whose raid is the raid id, with the inviter named; the
//!   accept (3495, 1877.425 s) ends it with the 1677 of a group invite, and the invitee came into
//!   the raid's last group (index 3, 1877.509 s): the named group 0 and groups 1 and 2 held five
//!   each.
//! - A raid move (3501) puts a member into another raid group (`raid_group_influence_race`
//!   43.292 s to 65.476 s, by the player after its block gained the assistant bit at 39.778 s).
//! - The permission call (2422) to make a member the leader (`Hive gorgon raid third boss`
//!   230.534 s) gave that member the leader bit and the old leader the assistant bit 54 ms later.
//!
//! Observed, the client (no ledger holds the vote: 5308 to 5311, 5317 and 5318 are in none):
//! the wire forms of [`nw_messages::social::groups`]; `socialmenu.luac` offers "Convert to Raid"
//! to every member of a group outside a raid (not in an arena or an expedition) and sends 5317;
//! `socialscreen.luac` shows the vote of 5311 to the others with "Accept (Default)" and "Deny"
//! until the vote's end time, sends their choice with 5318, and shows the 5308, 5309 and 5310
//! errors; `playerflyouthandler.luac` gives the promote and demote choices to the raid leader
//! only, a promote one step up (`Normal`, `Assistant`, `Leader`). Localization: the player that
//! starts the vote becomes the raid's leader; a raid holds `maxRaidSize` players (the menu's
//! `raidGroupMaxMemberCount` 20).
//!
//! Inferred (no capture or client value): a vote converts the group when every member accepted,
//! or at its end when no member denied ("Accept (Default)"); one deny ends it with
//! [`CONVERT_TO_RAID_NOT_CONVERTED`]; a vote lasts [`RAID_VOTE_MS`] and a group starts one at
//! most every [`RAID_VOTE_COOLDOWN_MS`] (the client's `javelin.convert-to-raid-cooldown-ms` has
//! no value in the retail remote config). The converted group's members fill raid group 0, whose
//! id is the group's id; the group ends (its row is deleted, its open invites end). The leader
//! and assistants invite (a member's invite names the raid group to fill; another raid group
//! or none means the inviter's own), move and swap; an invitee fills the named group, or else
//! the first group with room; a move into a full group is refused (the client swaps then). The
//! leader sets permissions: a new leader makes the old one an assistant (Observed above), a leader
//! that leaves hands the raid to its first assistant or first member, and the raid ends when one
//! member is left. A players' raid keeps an offline member (a group does) and is stored at each
//! change (world migration 0044), so it stays across a restart of the service as a group does.
//! Raid ids count from [`PLAYER_RAID_ID_BASE`], or from the highest stored one.
//!
//! The raid kick (3500, Observed form in [`nw_messages::social::groups`]): the leader or an
//! assistant removes a member whose permission is below its own (Observed: the client offers
//! `@ui_raid_kick` only then, `playerflyouthandler.luac`); the member and its raid group get a
//! 5283 with [`REMOVED_KICKED`]. Inferred: the service checks the same rule.
//!
//! The leader's AFK demotion (the client knows `javelin.enable-raid-group-leader-afk-demotion-
//! telemetry`, a server rule; its time is in no client file or remote config): Inferred, a
//! leader that has not moved [`RAID_LEADER_AFK_MOVE_M`] for [`RAID_LEADER_AFK_MS`] (online or
//! not) hands the raid to its first assistant that moved within that time, or else to the first
//! such member, and becomes an assistant (as a leader that hands the raid on with 2422, Observed
//! above); with no such member the raid keeps its leader.

use std::collections::HashMap;

use nw_bus::RaidSpec;
use nw_db::PlayerRaidRecord;
use nw_messages::social::groups::{
    CONVERT_TO_RAID_ALREADY_VOTED, CONVERT_TO_RAID_CONVERTED, CONVERT_TO_RAID_NOT_CONVERTED,
    CONVERT_TO_RAID_TOO_FREQUENT, CONVERT_TO_RAID_VOTE_IN_PROGRESS,
    CONVERT_TO_RAID_VOTE_NOT_IN_PROGRESS, INVITE_ENDED_ACCEPTED, RAID_PERMISSION_ASSISTANT,
    RAID_PERMISSION_LEADER, RAID_PERMISSION_NORMAL, REMOVED_KICKED,
};
use nw_messages::social::raid_data::{PLAYER_RAID_GROUPS, RAID_TYPE_PLAYER};
use nw_messages::social::{CharacterRef, GroupPush, SocialPush};
use nw_messages::{NS_PER_MS, SERVER_EPOCH_UNIX_MS, as_dynamic_raw_id};
use uuid::Uuid;

use crate::effects::{Effect, StoreOp};
use crate::groups::GROUP_MEMBER_LIMIT;
use crate::raids::Raid;
use crate::voice::new_group_channel;
use crate::world::{GroupInvite, METRIC_CALLS, Person, REFUSED, RESULT_LABEL, SocialWorld};

/// The groups state's `createSource` of a players' raid member (Observed in 8 of 8 ledgers,
/// module doc).
pub(crate) const PLAYER_RAID_CREATE_SOURCE: u8 = 2;
/// The first raid id of a players' raid. Inferred: retail's numbers (819 to 7004) are counters of
/// its servers; this range stays apart from the sims' raids, which count from `0x200`.
pub(crate) const PLAYER_RAID_ID_BASE: u64 = 0x1_0000;
/// How long a convert-to-raid vote stays open (Inferred, module doc).
pub(crate) const RAID_VOTE_MS: u64 = 30_000;
/// The shortest time between two vote starts of one group (Inferred, module doc).
pub(crate) const RAID_VOTE_COOLDOWN_MS: u64 = 60_000;
/// The most members of a players' raid: four groups of five (Observed, module doc).
pub(crate) const PLAYER_RAID_SIZE: usize = PLAYER_RAID_GROUPS * GROUP_MEMBER_LIMIT;
/// The opposing raid of a players' raid: none.
const NO_OPPOSING_RAID: u64 = 0;
/// The raid group a converted group fills, and the member of a raid of one.
const CONVERTED_GROUP: u8 = 0;
/// How long a players' raid leader may stand still before it loses the lead (Inferred, module
/// doc): the `DisconnectSeconds` 300 of the `Expedition` AFK row (`javelindata_afkmodes`), the
/// AFK time of retail group content.
pub(crate) const RAID_LEADER_AFK_MS: u64 = 300_000;
/// The distance that counts as a move for [`RAID_LEADER_AFK_MS`] (Inferred): the `ResetMinMove`
/// 1.0 m of the same row.
pub(crate) const RAID_LEADER_AFK_MOVE_M: f32 = 1.0;

/// An open convert-to-raid vote of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RaidVote {
    /// The member that started it: the raid's leader.
    pub(crate) initiator: Uuid,
    /// When it ends, Unix milliseconds.
    pub(crate) ends_ms: u64,
    /// Each member's vote so far (`true` accepts); the initiator's is an accept.
    pub(crate) votes: HashMap<Uuid, bool>,
}

/// Unix ms `unix_ms` as a client `TimePoint`: server nanoseconds since 2000-01-01 (the unit of
/// a vote's end, [`GroupPush::ConvertToRaidVoteInitiated`]).
pub(crate) const fn server_time_ns(unix_ms: u64) -> u64 {
    unix_ms
        .saturating_sub(SERVER_EPOCH_UNIX_MS)
        .saturating_mul(NS_PER_MS)
}

/// The permission `member` has in `raid`.
fn permission_of(raid: &Raid, member: Uuid) -> u8 {
    if raid.leader == Some(member) {
        RAID_PERMISSION_LEADER
    } else if raid.assistants.contains(&member) {
        RAID_PERMISSION_ASSISTANT
    } else {
        RAID_PERMISSION_NORMAL
    }
}

pub(crate) fn refused() {
    metrics::counter!(METRIC_CALLS, RESULT_LABEL => REFUSED).increment(1);
}

/// The stored players' raids of `records` as the service keeps them, each member's raid set in
/// `people`, and the raid id of the next players' raid: one above the highest stored, or
/// [`PLAYER_RAID_ID_BASE`]. A record without four raid groups is left out; a member the world does
/// not know is left out of its raid.
pub(crate) fn stored_player_raids(
    records: Vec<PlayerRaidRecord>,
    people: &mut HashMap<Uuid, Person>,
) -> (HashMap<[u8; 16], Raid>, u64) {
    let mut raids = HashMap::new();
    let mut next = PLAYER_RAID_ID_BASE;
    for record in records {
        if record.groups.len() != PLAYER_RAID_GROUPS {
            continue;
        }
        let entity = *record.entity.as_bytes();
        let seats: Vec<(Uuid, u8)> = record
            .seats
            .into_iter()
            .filter(|(member, group)| {
                usize::from(*group) < PLAYER_RAID_GROUPS && people.contains_key(member)
            })
            .collect();
        for (member, _) in &seats {
            if let Some(person) = people.get_mut(member) {
                person.raid = Some(entity);
            }
        }
        next = next.max(record.raid.saturating_add(1));
        let seated = |member: &Uuid| seats.iter().any(|(known, _)| known == member);
        let leader = record.leader.filter(seated);
        let assistants = record.assistants.into_iter().filter(seated).collect();
        raids.insert(
            entity,
            Raid {
                spec: RaidSpec {
                    raid: record.raid,
                    kind: RAID_TYPE_PLAYER,
                    opposing: NO_OPPOSING_RAID,
                    entity,
                    groups: record.groups,
                },
                shown_seats: seats.clone(),
                seats,
                leader,
                assistants,
                voice_channel: record.voice_channel,
                leads: Vec::new(),
            },
        );
    }
    (raids, next)
}

impl SocialWorld {
    /// The raid entity id of the players' raid of `character`; `None` outside one.
    pub(crate) fn player_raid_of(&self, character: Uuid) -> Option<[u8; 16]> {
        let (raid, _) = self.raid_seat(character)?;
        (raid.spec.kind == RAID_TYPE_PLAYER).then_some(raid.spec.entity)
    }

    /// The group of `character` and its members, when it is in one.
    pub(crate) fn group_members(&self, character: Uuid) -> Option<(Uuid, Vec<Uuid>)> {
        let group = self.people.get(&character)?.group?;
        let members = self.groups.get(&group)?.members.clone();
        members.contains(&character).then_some((group, members))
    }

    /// 5317: `character` starts the vote to turn its group into a raid (module doc). A vote
    /// already open gets a 5308 [`CONVERT_TO_RAID_VOTE_IN_PROGRESS`], a start within
    /// [`RAID_VOTE_COOLDOWN_MS`] of the group's last one a 5308 [`CONVERT_TO_RAID_TOO_FREQUENT`];
    /// a character in no group is refused.
    pub(crate) fn initiate_convert_to_raid(&mut self, character: Uuid, now_ms: u64) {
        let Some((group, members)) = self.group_members(character) else {
            refused();
            return;
        };
        let error = if self.raid_votes.contains_key(&group) {
            Some(CONVERT_TO_RAID_VOTE_IN_PROGRESS)
        } else if self
            .raid_vote_starts
            .get(&group)
            .is_some_and(|last| now_ms < last.saturating_add(RAID_VOTE_COOLDOWN_MS))
        {
            Some(CONVERT_TO_RAID_TOO_FREQUENT)
        } else {
            None
        };
        if let Some(error) = error {
            let push = GroupPush::InitiateConvertToRaidFailed { error };
            self.push(&[character], SocialPush::Group(push));
            return;
        }
        self.raid_vote_starts.insert(group, now_ms);
        let ends_ms = now_ms.saturating_add(RAID_VOTE_MS);
        self.raid_votes.insert(
            group,
            RaidVote {
                initiator: character,
                ends_ms,
                votes: HashMap::from([(character, true)]),
            },
        );
        let push = GroupPush::ConvertToRaidVoteInitiated {
            initiator: CharacterRef(Some(*character.as_bytes())),
            ends_ns: server_time_ns(ends_ms),
        };
        self.push(&members, SocialPush::Group(push));
        self.settle_raid_vote(group, false);
    }

    /// 5318: the vote `accept` of `character` (module doc). No open vote of its group gets a
    /// 5310 [`CONVERT_TO_RAID_VOTE_NOT_IN_PROGRESS`], a second vote a 5310
    /// [`CONVERT_TO_RAID_ALREADY_VOTED`].
    pub(crate) fn vote_convert_to_raid(&mut self, character: Uuid, accept: bool, now_ms: u64) {
        let group = self.group_members(character).map(|(group, _)| group);
        let error = match group.and_then(|group| self.raid_votes.get_mut(&group)) {
            None => Some(CONVERT_TO_RAID_VOTE_NOT_IN_PROGRESS),
            Some(vote) if now_ms >= vote.ends_ms => Some(CONVERT_TO_RAID_VOTE_NOT_IN_PROGRESS),
            Some(vote) if vote.votes.contains_key(&character) => {
                Some(CONVERT_TO_RAID_ALREADY_VOTED)
            }
            Some(vote) => {
                vote.votes.insert(character, accept);
                None
            }
        };
        match (error, group) {
            (Some(error), _) => {
                let push = GroupPush::SubmitConvertToRaidVoteFailed { error };
                self.push(&[character], SocialPush::Group(push));
            }
            (None, Some(group)) => self.settle_raid_vote(group, false),
            (None, None) => {}
        }
    }

    /// Ends the convert-to-raid votes (module doc: no deny converts), the kick votes
    /// ([`crate::kick_votes`]) and the votes to leave a match ([`crate::abandon_votes`]) whose
    /// time ran out at Unix ms `now_ms`; the effects of the ends.
    pub fn end_due_votes(&mut self, now_ms: u64) -> Vec<Effect> {
        let due: Vec<Uuid> = self
            .raid_votes
            .iter()
            .filter(|(_, vote)| now_ms >= vote.ends_ms)
            .map(|(group, _)| *group)
            .collect();
        for group in due {
            self.settle_raid_vote(group, true);
        }
        self.end_due_kick_votes(now_ms);
        self.end_due_abandon_votes(now_ms);
        self.refresh_views(now_ms);
        std::mem::take(&mut self.out)
    }

    /// Ends the vote of `group` when a member denied, every member accepted, or its time ran out
    /// (`timed_out`): the members get the 5309 and a converting group becomes a raid. A vote of a
    /// group that ended goes without a word.
    fn settle_raid_vote(&mut self, group: Uuid, timed_out: bool) {
        let Some(vote) = self.raid_votes.get(&group) else {
            return;
        };
        let Some(members) = self.groups.get(&group).map(|group| group.members.clone()) else {
            self.raid_votes.remove(&group);
            return;
        };
        let denied = members
            .iter()
            .any(|member| vote.votes.get(member) == Some(&false));
        let all_accepted = members
            .iter()
            .all(|member| vote.votes.get(member) == Some(&true));
        if !denied && !all_accepted && !timed_out {
            return;
        }
        let initiator = vote.initiator;
        self.raid_votes.remove(&group);
        let result = if denied {
            CONVERT_TO_RAID_NOT_CONVERTED
        } else {
            CONVERT_TO_RAID_CONVERTED
        };
        let push = GroupPush::ConvertToRaidVoteEnded { result };
        self.push(&members, SocialPush::Group(push));
        if !denied {
            self.convert_group_to_raid(group, initiator);
        }
    }

    /// Turns `group` into a players' raid led by `initiator` (or by the group's leader when the
    /// initiator left it): the members fill raid group 0 in their group order (module doc).
    fn convert_group_to_raid(&mut self, group: Uuid, initiator: Uuid) {
        let Some(known) = self.groups.remove(&group) else {
            return;
        };
        self.store(StoreOp::DeleteGroup(group));
        let leader = if known.members.contains(&initiator) {
            initiator
        } else {
            known.leader
        };
        for member in &known.members {
            // The group became a raid; no reason fits, and accepted shows no text.
            self.drop_group_invites_of(*member, INVITE_ENDED_ACCEPTED);
            if let Some(person) = self.people.get_mut(member) {
                person.group = None;
            }
        }
        let spec = self.new_player_raid(leader, group, known.voice_channel);
        for member in known.members {
            self.join_raid(member, spec.clone(), CONVERTED_GROUP);
        }
    }

    /// Makes a players' raid of `character` alone, led by it ([`nw_bus::SocialInput::SoloRaid`]);
    /// a character in a group or a raid, or one the service does not know, is refused. The raid
    /// goes on as every players' raid: its leader may invite others.
    pub(crate) fn make_solo_raid(&mut self, character: Uuid) {
        let free = self
            .people
            .get(&character)
            .is_some_and(|person| person.group.is_none() && person.raid.is_none());
        if !free {
            refused();
            return;
        }
        let spec = self.new_player_raid(character, Uuid::new_v4(), new_group_channel());
        self.join_raid(character, spec, CONVERTED_GROUP);
    }

    /// A new players' raid without members, led by `leader`, whose raid group 0 is `group`.
    fn new_player_raid(&mut self, leader: Uuid, group: Uuid, voice_channel: String) -> RaidSpec {
        let raid = self.next_player_raid;
        self.next_player_raid = self.next_player_raid.saturating_add(1);
        let entity = as_dynamic_raw_id(*Uuid::new_v4().as_bytes());
        let spec = RaidSpec {
            raid,
            kind: RAID_TYPE_PLAYER,
            opposing: NO_OPPOSING_RAID,
            entity,
            groups: std::iter::once(group)
                .chain((1..PLAYER_RAID_GROUPS).map(|_| Uuid::new_v4()))
                .collect(),
        };
        self.raids.insert(
            entity,
            Raid {
                spec: spec.clone(),
                seats: Vec::new(),
                leader: Some(leader),
                assistants: Vec::new(),
                voice_channel,
                shown_seats: Vec::new(),
                leads: Vec::new(),
            },
        );
        spec
    }

    /// Invites `invitee` into the players' raid of `inviter`, to fill the raid group of id
    /// `group` first (module doc). An inviter without the permission, an invitee that blocks the
    /// inviter or is in a group or a raid, and a full raid get the 3453.
    pub(crate) fn invite_to_player_raid(
        &mut self,
        inviter: Uuid,
        invitee: Uuid,
        group: [u8; 16],
        now_ms: u64,
    ) {
        let Some((raid, own)) = self.raid_seat(inviter) else {
            return;
        };
        let may = permission_of(raid, inviter) >= RAID_PERMISSION_ASSISTANT;
        let full = raid.seats.len() >= PLAYER_RAID_SIZE;
        let fill = raid
            .spec
            .groups
            .iter()
            .position(|id| id.as_bytes() == &group)
            .and_then(|index| u8::try_from(index).ok())
            .unwrap_or(own);
        let busy = self
            .people
            .get(&invitee)
            .is_none_or(|person| person.group.is_some() || person.raid.is_some());
        let blocked = self
            .people
            .get(&invitee)
            .is_some_and(|person| person.blocks.contains(&inviter));
        if !may || full || busy || blocked {
            refused();
            self.refuse_group(inviter, invitee);
            return;
        }
        let mut id = [0; 16];
        id.copy_from_slice(Uuid::new_v4().as_bytes());
        self.group_invites.insert(
            id,
            GroupInvite {
                inviter,
                invitee,
                created_ms: now_ms,
                raid_group: Some(fill),
            },
        );
        self.touch(inviter);
        self.touch(invitee);
    }

    /// The accepted raid invite of `inviter`: `invitee` joins its players' raid in raid group
    /// `fill`, or else in the first group with room (module doc). A full raid, an inviter that
    /// left its raid and an invitee that joined a group or a raid meanwhile get the 3453.
    pub(crate) fn join_player_raid(&mut self, inviter: Uuid, invitee: Uuid, fill: u8) {
        let busy = self
            .people
            .get(&invitee)
            .is_none_or(|person| person.group.is_some() || person.raid.is_some());
        let seat = self
            .player_raid_of(inviter)
            .and_then(|entity| self.raids.get(&entity))
            .filter(|raid| !busy && raid.seats.len() < PLAYER_RAID_SIZE)
            .and_then(|raid| {
                let room = |index: u8| raid.members_of(index).len() < GROUP_MEMBER_LIMIT;
                let groups =
                    (0..raid.spec.groups.len()).filter_map(|index| u8::try_from(index).ok());
                let group = std::iter::once(fill)
                    .chain(groups)
                    .find(|index| usize::from(*index) < raid.spec.groups.len() && room(*index))?;
                Some((raid.spec.clone(), group))
            });
        let Some((spec, group)) = seat else {
            refused();
            self.refuse_group(invitee, inviter);
            return;
        };
        self.join_raid(invitee, spec, group);
    }

    /// 2252 of a players' raid member: it leaves the raid ([`Self::leave_raid`]).
    pub(crate) fn leave_player_raid(&mut self, character: Uuid) {
        if let Some(entity) = self.player_raid_of(character) {
            self.leave_raid(character, entity);
        }
    }

    /// The players' raid of `character` when it may arrange the raid (its leader or an
    /// assistant), and `member`'s seat index in it.
    fn arranged_seat(&self, character: Uuid, member: Uuid) -> Option<([u8; 16], usize)> {
        let entity = self.player_raid_of(character)?;
        let raid = self.raids.get(&entity)?;
        if permission_of(raid, character) < RAID_PERMISSION_ASSISTANT {
            return None;
        }
        let at = raid.seats.iter().position(|(known, _)| *known == member)?;
        Some((entity, at))
    }

    /// Tells every member of players' raid `entity` that the raid changed, and stores it.
    fn touch_raid(&mut self, entity: [u8; 16]) {
        let members: Vec<Uuid> = self
            .raids
            .get(&entity)
            .map(|raid| raid.seats.iter().map(|(member, _)| *member).collect())
            .unwrap_or_default();
        for member in members {
            self.touch(member);
        }
        self.store_player_raid(entity);
    }

    /// Stores players' raid `entity` as it is now, or deletes it when it ended.
    pub(crate) fn store_player_raid(&mut self, entity: [u8; 16]) {
        let id = Uuid::from_bytes(entity);
        let op = match self.raids.get(&entity) {
            Some(raid) => StoreOp::SavePlayerRaid(PlayerRaidRecord {
                entity: id,
                raid: raid.spec.raid,
                groups: raid.spec.groups.clone(),
                voice_channel: raid.voice_channel.clone(),
                seats: raid.seats.clone(),
                leader: raid.leader,
                assistants: raid.assistants.clone(),
            }),
            None => StoreOp::DeletePlayerRaid(id),
        };
        self.store(op);
    }

    /// 3500: `character` removes `member` from its players' raid (module doc). A caller that is
    /// no leader or assistant, a member the raid lacks, the caller itself or a member whose
    /// permission is not below the caller's: refused.
    pub(crate) fn remove_raid_member(&mut self, character: Uuid, member: &str) {
        let target = Uuid::parse_str(member)
            .ok()
            .filter(|member| *member != character);
        let allowed = self
            .player_raid_of(character)
            .zip(target)
            .and_then(|(entity, member)| {
                let raid = self.raids.get(&entity)?;
                let own = permission_of(raid, character);
                let fits = own >= RAID_PERMISSION_ASSISTANT
                    && raid.seats.iter().any(|(known, _)| *known == member)
                    && permission_of(raid, member) < own;
                fits.then_some((entity, member))
            });
        let Some((entity, member)) = allowed else {
            refused();
            return;
        };
        self.remove_from_raid(member, entity, REMOVED_KICKED);
    }

    /// The players' raid leaders that stood still for [`RAID_LEADER_AFK_MS`] at Unix ms `now_ms`
    /// hand the raid on (module doc); the members see the new marks.
    pub fn demote_afk_raid_leaders(&mut self, now_ms: u64) -> Vec<Effect> {
        let active = |world: &SocialWorld, member: Uuid| {
            world
                .people
                .get(&member)
                .is_some_and(|person| now_ms.saturating_sub(person.moved_ms) < RAID_LEADER_AFK_MS)
        };
        let demoted: Vec<([u8; 16], Uuid, Uuid)> = self
            .raids
            .values()
            .filter(|raid| raid.spec.kind == RAID_TYPE_PLAYER)
            .filter_map(|raid| {
                let leader = raid.leader?;
                if active(self, leader) {
                    return None;
                }
                let next = raid
                    .assistants
                    .iter()
                    .copied()
                    .chain(raid.seats.iter().map(|(member, _)| *member))
                    .find(|member| *member != leader && active(self, *member))?;
                Some((raid.spec.entity, leader, next))
            })
            .collect();
        for (entity, leader, next) in demoted {
            if let Some(raid) = self.raids.get_mut(&entity) {
                raid.assistants.retain(|assistant| *assistant != next);
                raid.assistants.push(leader);
                raid.leader = Some(next);
            }
            self.touch_raid(entity);
        }
        self.refresh_views(now_ms);
        std::mem::take(&mut self.out)
    }

    /// 3501: `character` moves `member` to the end of raid group `group` (module doc). Without
    /// the permission, for a member or a group the raid lacks, or into a full group: refused.
    pub(crate) fn move_raid_member(&mut self, character: Uuid, member: &str, group: u8) {
        let seat = Uuid::parse_str(member)
            .ok()
            .and_then(|member| self.arranged_seat(character, member));
        let Some((entity, at)) = seat else {
            refused();
            return;
        };
        let Some(raid) = self.raids.get_mut(&entity) else {
            return;
        };
        let fits = usize::from(group) < raid.spec.groups.len()
            && raid.seats[at].1 != group
            && raid.members_of(group).len() < GROUP_MEMBER_LIMIT;
        if !fits {
            refused();
            return;
        }
        let (moved, _) = raid.seats.remove(at);
        raid.seats.push((moved, group));
        self.touch_raid(entity);
    }

    /// 541: `character` swaps the places of two members of its players' raid (module doc).
    /// Without the permission or for a member the raid lacks: refused.
    pub(crate) fn swap_raid_members(&mut self, character: Uuid, first: &str, second: &str) {
        let seats = Uuid::parse_str(first)
            .ok()
            .zip(Uuid::parse_str(second).ok())
            .and_then(|(first, second)| {
                let (entity, one) = self.arranged_seat(character, first)?;
                let (_, two) = self.arranged_seat(character, second)?;
                Some((entity, one, two))
            });
        let Some((entity, one, two)) = seats else {
            refused();
            return;
        };
        let Some(raid) = self.raids.get_mut(&entity) else {
            return;
        };
        let (group_one, group_two) = (raid.seats[one].1, raid.seats[two].1);
        raid.seats.swap(one, two);
        raid.seats[one].1 = group_one;
        raid.seats[two].1 = group_two;
        self.touch_raid(entity);
    }

    /// 2422: the raid leader `character` gives `member` the permission `permission` (module
    /// doc). Another caller, the leader itself, a member the raid lacks or an unknown permission:
    /// refused.
    pub(crate) fn set_raid_permission(&mut self, character: Uuid, member: &str, permission: u8) {
        let entity = self.player_raid_of(character);
        let target = Uuid::parse_str(member)
            .ok()
            .filter(|member| *member != character);
        let raid = entity.and_then(|entity| self.raids.get_mut(&entity));
        let (Some(raid), Some(member)) = (raid, target) else {
            refused();
            return;
        };
        let fits = raid.leader == Some(character)
            && raid.seats.iter().any(|(known, _)| *known == member)
            && permission <= RAID_PERMISSION_LEADER;
        if !fits {
            refused();
            return;
        }
        raid.assistants.retain(|assistant| *assistant != member);
        match permission {
            RAID_PERMISSION_LEADER => {
                raid.leader = Some(member);
                raid.assistants.push(character);
            }
            RAID_PERMISSION_ASSISTANT => raid.assistants.push(member),
            _ => {}
        }
        let entity = raid.spec.entity;
        self.touch_raid(entity);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use nw_bus::{GroupAnswer, SocialPlayer};
    use nw_bus::{LeaveReason, SocialInput, SocialStateKind};
    use nw_db::SocialRecords;
    use nw_messages::payload::MemberState;
    use nw_messages::social::group_data::{
        FLAG_CONNECTED, FLAG_LEADER, FLAG_RAID_ASSISTANT, FLAG_RAID_LEADER,
    };
    use nw_messages::social::groups::{
        CONVERT_TO_RAID_VOTE_ENDED_TYPE_INDEX, CONVERT_TO_RAID_VOTE_INITIATED_TYPE_INDEX,
        CONVERT_TO_RAID_VOTE_TYPE_INDEX, GROUP_ERROR_TYPE_INDEX, GROUP_INVITE_TYPE_INDEX,
        INITIATE_CONVERT_TO_RAID_FAILED_TYPE_INDEX, INITIATE_CONVERT_TO_RAID_TYPE_INDEX,
        LEAVE_GROUP_TYPE_INDEX, LEAVE_VALUE, MEMBER_REMOVED_TYPE_INDEX,
        MOVE_RAID_MEMBER_TYPE_INDEX, REMOVE_RAID_MEMBER_TYPE_INDEX, REPLY_ACCEPT,
        REPLY_TO_INVITE_TYPE_INDEX, SET_RAID_PERMISSION_TYPE_INDEX,
        SUBMIT_CONVERT_TO_RAID_VOTE_FAILED_TYPE_INDEX, SWAP_RAID_MEMBERS_TYPE_INDEX,
    };
    use nw_messages::social::raid_data::{PLAYER_RAID_LIFETIME, RAID_DATA_TYPE_INDEX};
    use nw_messages::social::states::{GROUPS_STATE_TYPE_INDEX, GroupsState};
    use nw_messages::social::voice::{
        GROUP_CHANNEL_TYPE_INDEX, GROUP_CHANNEL_URI_TYPE_INDEX, VoicePush,
    };

    use super::*;
    use crate::groups::tests::invite_args;
    use crate::raids::RAID_GROUP_LEAD_SHOWN_MS;
    use crate::world::tests::{NOW_MS, call, character, join, pushes, sim, text, world};

    const ON: &str = "sim-a";
    /// Members of a raid of four full groups.
    const FULL_RAID: u128 = PLAYER_RAID_SIZE as u128;

    pub(crate) fn send(
        world: &mut SocialWorld,
        from: u128,
        type_index: u64,
        args: &[u8],
    ) -> Vec<Effect> {
        call(world, from, ON, type_index, args, NOW_MS)
    }

    fn accept_last_invite(world: &mut SocialWorld, invitee: u128) -> Vec<Effect> {
        let invite = *world
            .group_invites
            .iter()
            .find(|(_, open)| open.invitee == character(invitee))
            .expect("an open invite")
            .0;
        let mut reply = invite.to_vec();
        reply.extend(REPLY_ACCEPT.to_be_bytes());
        send(world, invitee, REPLY_TO_INVITE_TYPE_INDEX, &reply)
    }

    /// A world with characters 1 to `count` online and 1 to `grouped` in the group of 1.
    pub(crate) fn grouped(count: u128, grouped: u128) -> SocialWorld {
        let mut world = world();
        for number in 1..=count {
            join(&mut world, number, &format!("P{number}"), ON);
        }
        for invitee in 2..=grouped {
            send(
                &mut world,
                1,
                GROUP_INVITE_TYPE_INDEX,
                &invite_args(invitee),
            );
            accept_last_invite(&mut world, invitee);
        }
        world
    }

    fn vote(world: &mut SocialWorld, from: u128, accept: bool) -> Vec<Effect> {
        send(
            world,
            from,
            CONVERT_TO_RAID_VOTE_TYPE_INDEX,
            &[u8::from(accept)],
        )
    }

    /// Characters 1 to `members` in a players' raid led by 1 (converted from a group of three,
    /// the rest invited by 1 into group 0).
    fn raid_of(members: u128) -> (SocialWorld, [u8; 16]) {
        let mut world = grouped(members, 3);
        send(&mut world, 1, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        vote(&mut world, 2, true);
        vote(&mut world, 3, true);
        let entity = world.player_raid_of(character(1)).expect("a raid");
        for invitee in 4..=members {
            send(
                &mut world,
                1,
                GROUP_INVITE_TYPE_INDEX,
                &invite_args(invitee),
            );
            accept_last_invite(&mut world, invitee);
        }
        (world, entity)
    }

    /// A raid trial (`RaidCutlassKeys00`: 10 players, at least 5) opens for a players' raid:
    /// the director's group query answers with the raid and all its members.
    #[test]
    fn a_players_raid_answers_the_instance_group_query_with_all_its_members() {
        const MEMBERS: u128 = 8;
        let (world, entity) = raid_of(MEMBERS);
        let answer = world.group_of(character(5));
        let GroupAnswer::Group {
            group,
            leader,
            members,
        } = answer
        else {
            panic!("a raid member is in a group: {answer:?}");
        };
        assert_eq!(group, Uuid::from_bytes(entity));
        assert_eq!(leader, character(1));
        assert_eq!(members.len(), usize::try_from(MEMBERS).expect("members"));
    }

    pub(crate) fn groups_state(effects: &[Effect], to: Uuid) -> Option<GroupsState> {
        effects.iter().rev().find_map(|effect| match effect {
            Effect::OwnState { delivery, .. }
                if delivery.character == to && delivery.kind == SocialStateKind::Groups =>
            {
                match MemberState::decode(GROUPS_STATE_TYPE_INDEX, &delivery.body) {
                    Ok(MemberState::Groups(state)) => Some(state),
                    _ => None,
                }
            }
            _ => None,
        })
    }

    pub(crate) fn group_push(effects: &[Effect], type_index: u64) -> Vec<(Vec<Uuid>, GroupPush)> {
        pushes(effects, type_index)
            .into_iter()
            .filter_map(|(to, push)| match push {
                SocialPush::Group(push) => Some((to, push)),
                _ => None,
            })
            .collect()
    }

    fn seat_of(world: &SocialWorld, member: u128) -> u8 {
        world.raid_seat(character(member)).expect("a seat").1
    }

    #[test]
    fn a_player_in_no_group_gets_a_raid_of_one_that_it_leads_and_leaves() {
        let mut world = grouped(3, 2);
        let solo = |world: &mut SocialWorld, number| {
            let input = nw_bus::SocialInput::SoloRaid {
                character: character(number),
            };
            world.input(&sim(ON), input, NOW_MS)
        };
        solo(&mut world, 1);
        assert!(world.raids.is_empty(), "a group converts by its vote");
        let effects = solo(&mut world, 3);
        let state = groups_state(&effects, character(3)).expect("groups state");
        assert_eq!(state.raid_type, Some(RAID_TYPE_PLAYER));
        assert_eq!(state.raid_id, Some(PLAYER_RAID_ID_BASE));
        let entity = world.player_raid_of(character(3)).expect("a players' raid");
        assert_eq!(world.raids[&entity].leader, Some(character(3)));
        let view = world.raid_view(character(3)).expect("raid entity");
        assert_eq!(view.state.members, Some(1));
        solo(&mut world, 3);
        assert_eq!(world.player_raid_of(character(3)), Some(entity), "kept");
        world.leave_raid(character(3), entity);
        assert!(world.raids.is_empty());
    }

    #[test]
    fn a_vote_that_every_member_accepts_turns_the_group_into_a_players_raid() {
        let mut world = grouped(3, 3);
        let group = world.people[&character(1)].group.expect("a group");
        let effects = send(&mut world, 2, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        let started = group_push(&effects, CONVERT_TO_RAID_VOTE_INITIATED_TYPE_INDEX);
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].0, [character(1), character(2), character(3)]);
        assert_eq!(
            started[0].1,
            GroupPush::ConvertToRaidVoteInitiated {
                initiator: CharacterRef(Some(*character(2).as_bytes())),
                ends_ns: (NOW_MS + RAID_VOTE_MS - SERVER_EPOCH_UNIX_MS) * NS_PER_MS,
            }
        );
        assert!(
            world.player_raid_of(character(1)).is_none(),
            "the vote is open"
        );
        vote(&mut world, 1, true);
        let effects = vote(&mut world, 3, true);
        let ended = group_push(&effects, CONVERT_TO_RAID_VOTE_ENDED_TYPE_INDEX);
        assert_eq!(
            ended,
            vec![(
                vec![character(1), character(2), character(3)],
                GroupPush::ConvertToRaidVoteEnded {
                    result: CONVERT_TO_RAID_CONVERTED
                }
            )]
        );
        assert!(world.groups.is_empty(), "the group became the raid");
        let entity = world.player_raid_of(character(3)).expect("a players' raid");
        let raid = &world.raids[&entity];
        assert_eq!(raid.leader, Some(character(2)), "the starter leads");
        assert_eq!(raid.spec.groups.len(), PLAYER_RAID_GROUPS);
        assert_eq!(raid.spec.groups[0], group, "raid group 0 is the group");
        assert_eq!(raid.spec.raid, PLAYER_RAID_ID_BASE);
        let state = groups_state(&effects, character(1)).expect("groups state");
        assert_eq!(state.group_id, Some(*group.as_bytes()));
        assert_eq!(state.raid_id, Some(PLAYER_RAID_ID_BASE));
        assert_eq!(state.raid_type, Some(RAID_TYPE_PLAYER));
        assert_eq!(state.create_source, Some(PLAYER_RAID_CREATE_SOURCE));
        let view = world.raid_view(character(1)).expect("raid entity");
        assert_eq!(view.state.lifetime, Some(PLAYER_RAID_LIFETIME));
        assert_eq!(view.state.members, Some(3));
        assert_eq!(view.groups.len(), PLAYER_RAID_GROUPS - 1);
        let (_, entity_state) = world
            .own_raid_group_entity(character(1))
            .expect("group entity");
        assert_eq!(
            entity_state.members[1].flags,
            Some([FLAG_CONNECTED | FLAG_LEADER | FLAG_RAID_LEADER, 0]),
            "the raid leader leads raid group 0 (retail 0x13)"
        );
        assert_eq!(entity_state.members[0].flags, Some([FLAG_CONNECTED, 0]));
        world.end_due_raid_group_leads(NOW_MS + RAID_GROUP_LEAD_SHOWN_MS);
        let (_, entity_state) = world
            .own_raid_group_entity(character(1))
            .expect("group entity");
        assert_eq!(
            entity_state.members[1].flags,
            Some([FLAG_CONNECTED | FLAG_RAID_LEADER, 0]),
            "the lead's bit cleared, the raid leader's kept"
        );
        assert!(
            deliveries_of_class(&effects, RAID_DATA_TYPE_INDEX),
            "the raid entity went out"
        );
    }

    /// Whether `effects` deliver a raid entity whose body reads as class `class`.
    fn deliveries_of_class(effects: &[Effect], class: u64) -> bool {
        effects.iter().any(|effect| match effect {
            Effect::RaidEntity { delivery, .. } => delivery.view.as_ref().is_some_and(|view| {
                matches!(
                    MemberState::decode(class, &view.body),
                    Ok(MemberState::RaidData(_))
                )
            }),
            _ => false,
        })
    }

    #[test]
    fn a_deny_ends_the_vote_and_the_errors_answer_wrong_steps() {
        let mut world = grouped(3, 3);
        let effects = send(&mut world, 1, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        assert_eq!(
            group_push(&effects, CONVERT_TO_RAID_VOTE_INITIATED_TYPE_INDEX).len(),
            1
        );
        let effects = send(&mut world, 2, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        assert_eq!(
            group_push(&effects, INITIATE_CONVERT_TO_RAID_FAILED_TYPE_INDEX),
            vec![(
                vec![character(2)],
                GroupPush::InitiateConvertToRaidFailed {
                    error: CONVERT_TO_RAID_VOTE_IN_PROGRESS
                }
            )]
        );
        let effects = vote(&mut world, 1, true);
        assert_eq!(
            group_push(&effects, SUBMIT_CONVERT_TO_RAID_VOTE_FAILED_TYPE_INDEX)[0].1,
            GroupPush::SubmitConvertToRaidVoteFailed {
                error: CONVERT_TO_RAID_ALREADY_VOTED
            },
            "the starter voted with its start"
        );
        let effects = vote(&mut world, 2, false);
        assert_eq!(
            group_push(&effects, CONVERT_TO_RAID_VOTE_ENDED_TYPE_INDEX)[0].1,
            GroupPush::ConvertToRaidVoteEnded {
                result: CONVERT_TO_RAID_NOT_CONVERTED
            }
        );
        assert!(world.player_raid_of(character(1)).is_none());
        assert_eq!(world.groups.len(), 1, "the group stays");
        let effects = vote(&mut world, 3, true);
        assert_eq!(
            group_push(&effects, SUBMIT_CONVERT_TO_RAID_VOTE_FAILED_TYPE_INDEX)[0].1,
            GroupPush::SubmitConvertToRaidVoteFailed {
                error: CONVERT_TO_RAID_VOTE_NOT_IN_PROGRESS
            }
        );
        let effects = send(&mut world, 3, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        assert_eq!(
            group_push(&effects, INITIATE_CONVERT_TO_RAID_FAILED_TYPE_INDEX)[0].1,
            GroupPush::InitiateConvertToRaidFailed {
                error: CONVERT_TO_RAID_TOO_FREQUENT
            }
        );
        let effects = call(
            &mut world,
            3,
            ON,
            INITIATE_CONVERT_TO_RAID_TYPE_INDEX,
            &[],
            NOW_MS + RAID_VOTE_COOLDOWN_MS,
        );
        assert_eq!(
            group_push(&effects, CONVERT_TO_RAID_VOTE_INITIATED_TYPE_INDEX).len(),
            1,
            "after the cooldown"
        );
    }

    #[test]
    fn a_vote_without_a_deny_converts_at_its_end_and_a_lone_player_cannot_start_one() {
        let mut world = grouped(4, 3);
        let effects = send(&mut world, 4, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        assert!(
            group_push(&effects, CONVERT_TO_RAID_VOTE_INITIATED_TYPE_INDEX).is_empty(),
            "no group"
        );
        send(&mut world, 1, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        vote(&mut world, 2, true);
        let effects = world.end_due_votes(NOW_MS + RAID_VOTE_MS - 1);
        assert!(group_push(&effects, CONVERT_TO_RAID_VOTE_ENDED_TYPE_INDEX).is_empty());
        let effects = world.end_due_votes(NOW_MS + RAID_VOTE_MS);
        assert_eq!(
            group_push(&effects, CONVERT_TO_RAID_VOTE_ENDED_TYPE_INDEX)[0].1,
            GroupPush::ConvertToRaidVoteEnded {
                result: CONVERT_TO_RAID_CONVERTED
            },
            "Accept is the default"
        );
        assert!(world.player_raid_of(character(3)).is_some());
        assert!(world.raid_votes.is_empty());
    }

    #[test]
    fn raid_invites_fill_the_named_group_then_the_first_with_room_up_to_twenty() {
        let (mut world, entity) = raid_of(5);
        assert!((1..=5).all(|member| seat_of(&world, member) == 0));
        join(&mut world, 6, "P6", ON);
        let group_two = world.raids[&entity].spec.groups[2];
        let mut args = text(&character(6).hyphenated().to_string());
        args.extend(group_two.as_bytes());
        args.push(0);
        let effects = send(&mut world, 1, GROUP_INVITE_TYPE_INDEX, &args);
        let state = groups_state(&effects, character(6)).expect("groups state");
        let invite = &state.inbound_invites.expect("inbound").elements[0];
        assert_eq!(invite.group, *group_two.as_bytes());
        assert_eq!(invite.raid, PLAYER_RAID_ID_BASE);
        assert_eq!(invite.inviter, CharacterRef(Some(*character(1).as_bytes())));
        accept_last_invite(&mut world, 6);
        assert_eq!(seat_of(&world, 6), 2, "the named group");
        join(&mut world, 7, "P7", ON);
        send(&mut world, 1, GROUP_INVITE_TYPE_INDEX, &invite_args(7));
        accept_last_invite(&mut world, 7);
        assert_eq!(
            seat_of(&world, 7),
            1,
            "group 0 is full: the first with room"
        );
        for number in 8..=FULL_RAID {
            join(&mut world, number, &format!("P{number}"), ON);
            send(&mut world, 1, GROUP_INVITE_TYPE_INDEX, &invite_args(number));
            accept_last_invite(&mut world, number);
        }
        assert_eq!(world.raids[&entity].seats.len(), PLAYER_RAID_SIZE);
        join(&mut world, FULL_RAID + 1, "Late", ON);
        let effects = send(
            &mut world,
            1,
            GROUP_INVITE_TYPE_INDEX,
            &invite_args(FULL_RAID + 1),
        );
        assert_eq!(
            group_push(&effects, GROUP_ERROR_TYPE_INDEX).len(),
            1,
            "a full raid"
        );
        let effects = send(
            &mut world,
            2,
            GROUP_INVITE_TYPE_INDEX,
            &invite_args(FULL_RAID + 1),
        );
        assert_eq!(
            group_push(&effects, GROUP_ERROR_TYPE_INDEX).len(),
            1,
            "a member without the permission"
        );
    }

    #[test]
    fn the_leader_sets_permissions_and_assistants_move_and_swap_members() {
        let (mut world, entity) = raid_of(5);
        let mut move_args = text(&character(5).hyphenated().to_string());
        move_args.push(1);
        send(&mut world, 2, MOVE_RAID_MEMBER_TYPE_INDEX, &move_args);
        assert_eq!(seat_of(&world, 5), 0, "a normal member may not move");
        let mut promote = text(&character(2).hyphenated().to_string());
        promote.push(RAID_PERMISSION_ASSISTANT);
        send(&mut world, 3, SET_RAID_PERMISSION_TYPE_INDEX, &promote);
        assert!(
            world.raids[&entity].assistants.is_empty(),
            "only the leader"
        );
        send(&mut world, 1, SET_RAID_PERMISSION_TYPE_INDEX, &promote);
        assert_eq!(world.raids[&entity].assistants, [character(2)]);
        send(&mut world, 2, MOVE_RAID_MEMBER_TYPE_INDEX, &move_args);
        assert_eq!(seat_of(&world, 5), 1, "the assistant moved it");
        let (_, state) = world
            .own_raid_group_entity(character(2))
            .expect("group entity");
        assert_eq!(
            state.members[1].flags,
            Some([FLAG_CONNECTED | FLAG_RAID_ASSISTANT, 0])
        );
        let swap = [
            text(&character(5).hyphenated().to_string()),
            text(&character(3).hyphenated().to_string()),
        ]
        .concat();
        send(&mut world, 2, SWAP_RAID_MEMBERS_TYPE_INDEX, &swap);
        assert_eq!((seat_of(&world, 5), seat_of(&world, 3)), (0, 1));
        let mut lead = text(&character(4).hyphenated().to_string());
        lead.push(RAID_PERMISSION_LEADER);
        send(&mut world, 1, SET_RAID_PERMISSION_TYPE_INDEX, &lead);
        let raid = &world.raids[&entity];
        assert_eq!(raid.leader, Some(character(4)));
        assert_eq!(
            raid.assistants,
            [character(2), character(1)],
            "the old leader is an assistant"
        );
        let mut demote = text(&character(2).hyphenated().to_string());
        demote.push(RAID_PERMISSION_NORMAL);
        send(&mut world, 4, SET_RAID_PERMISSION_TYPE_INDEX, &demote);
        assert_eq!(world.raids[&entity].assistants, [character(1)]);
        let mut past = text(&character(5).hyphenated().to_string());
        past.push(u8::try_from(PLAYER_RAID_GROUPS).expect("small"));
        send(&mut world, 4, MOVE_RAID_MEMBER_TYPE_INDEX, &past);
        assert_eq!(seat_of(&world, 5), 0, "a group the raid lacks");
    }

    #[test]
    fn leaving_hands_on_the_lead_and_the_raid_ends_with_one_member_left() {
        let (mut world, entity) = raid_of(3);
        let mut promote = text(&character(3).hyphenated().to_string());
        promote.push(RAID_PERMISSION_ASSISTANT);
        send(&mut world, 1, SET_RAID_PERMISSION_TYPE_INDEX, &promote);
        let leave = LEAVE_VALUE.to_be_bytes();
        send(&mut world, 1, LEAVE_GROUP_TYPE_INDEX, &leave);
        assert_eq!(
            world.raids[&entity].leader,
            Some(character(3)),
            "the first assistant"
        );
        assert!(world.raids[&entity].assistants.is_empty());
        let effects = send(&mut world, 3, LEAVE_GROUP_TYPE_INDEX, &leave);
        assert!(world.raids.is_empty(), "one member left ends the raid");
        assert!(world.player_raid_of(character(2)).is_none());
        let state = groups_state(&effects, character(2)).expect("groups state");
        assert_eq!(state.raid_id, Some(0));
        assert_eq!(state.raid_type, Some(0));
        assert_eq!(
            state.create_source,
            Some(0),
            "the retail zeros after a raid"
        );
    }

    #[test]
    fn an_offline_member_stays_in_its_players_raid() {
        let (mut world, entity) = raid_of(3);
        world.input(
            &crate::world::tests::sim(ON),
            SocialInput::Left {
                character: character(2),
                reason: LeaveReason::Logout,
            },
            NOW_MS,
        );
        assert_eq!(world.raids[&entity].seats.len(), 3);
        let (_, state) = world
            .own_raid_group_entity(character(1))
            .expect("group entity");
        assert_eq!(state.members[1].flags, Some([0, 0]), "offline");
        assert!(world.people[&character(2)].group.is_none());
    }

    fn kick(world: &mut SocialWorld, from: u128, member: u128) -> Vec<Effect> {
        send(
            world,
            from,
            REMOVE_RAID_MEMBER_TYPE_INDEX,
            &text(&character(member).to_string()),
        )
    }

    fn promote(world: &mut SocialWorld, member: u128, permission: u8) {
        let mut args = text(&character(member).to_string());
        args.push(permission);
        send(world, 1, SET_RAID_PERMISSION_TYPE_INDEX, &args);
    }

    #[test]
    fn the_leader_and_assistants_kick_members_below_them_who_hear_it() {
        let (mut world, entity) = raid_of(5);
        promote(&mut world, 2, RAID_PERMISSION_ASSISTANT);
        promote(&mut world, 3, RAID_PERMISSION_ASSISTANT);
        for (from, member, why) in [
            (4, 5, "a normal member"),
            (2, 1, "an assistant and the leader"),
            (2, 3, "an assistant and another assistant"),
            (1, 1, "the leader itself"),
        ] {
            let effects = kick(&mut world, from, member);
            assert!(
                group_push(&effects, MEMBER_REMOVED_TYPE_INDEX).is_empty(),
                "{why}"
            );
            assert_eq!(world.raids[&entity].seats.len(), 5, "{why}");
        }

        let effects = kick(&mut world, 2, 4);
        let removed = group_push(&effects, MEMBER_REMOVED_TYPE_INDEX);
        let [
            (
                to,
                GroupPush::MemberRemoved {
                    character: gone,
                    reason,
                },
            ),
        ]: [_; 1] = removed.try_into().expect("one 5283")
        else {
            panic!("a member removed push");
        };
        assert_eq!(reason, REMOVED_KICKED);
        assert_eq!(gone, CharacterRef(Some(*character(4).as_bytes())));
        for member in [1, 2, 3, 4, 5] {
            assert!(to.contains(&character(member)), "member {member} hears it");
        }
        assert!(world.player_raid_of(character(4)).is_none());
        assert_eq!(world.raids[&entity].seats.len(), 4);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Store(StoreOp::SavePlayerRaid(raid)) if raid.seats.len() == 4
        )));

        let effects = kick(&mut world, 1, 3);
        assert_eq!(group_push(&effects, MEMBER_REMOVED_TYPE_INDEX).len(), 1);
        assert!(
            !world.raids[&entity].assistants.contains(&character(3)),
            "the leader kicks an assistant"
        );
    }

    #[test]
    fn a_players_raid_is_stored_at_each_change_and_deleted_at_its_end() {
        let mut world = grouped(3, 3);
        send(&mut world, 1, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        vote(&mut world, 2, true);
        let effects = vote(&mut world, 3, true);
        let entity = world.player_raid_of(character(1)).expect("a raid");
        let saved = effects.iter().rev().find_map(|effect| match effect {
            Effect::Store(StoreOp::SavePlayerRaid(raid)) => Some(raid.clone()),
            _ => None,
        });
        let raid = &world.raids[&entity];
        assert_eq!(
            saved,
            Some(PlayerRaidRecord {
                entity: Uuid::from_bytes(entity),
                raid: raid.spec.raid,
                groups: raid.spec.groups.clone(),
                voice_channel: raid.voice_channel.clone(),
                seats: raid.seats.clone(),
                leader: Some(character(1)),
                assistants: Vec::new(),
            }),
            "the whole raid"
        );
        let leave = LEAVE_VALUE.to_be_bytes();
        send(&mut world, 3, LEAVE_GROUP_TYPE_INDEX, &leave);
        let effects = send(&mut world, 2, LEAVE_GROUP_TYPE_INDEX, &leave);
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::Store(StoreOp::DeletePlayerRaid(id)) if *id == Uuid::from_bytes(entity)
            )),
            "the raid ended with one member"
        );
    }

    #[test]
    fn a_stored_players_raid_comes_back_with_its_members_and_raid_ids_go_on() {
        let groups: Vec<Uuid> = (0..PLAYER_RAID_GROUPS)
            .map(|index| Uuid::from_u128(500 + index as u128))
            .collect();
        let record = PlayerRaidRecord {
            entity: Uuid::from_u128(0x2828),
            raid: PLAYER_RAID_ID_BASE + 6,
            groups,
            voice_channel: "stored-raid".to_owned(),
            seats: vec![(character(1), 0), (character(2), 1), (character(3), 1)],
            leader: Some(character(1)),
            assistants: vec![character(3)],
        };
        let mut world = crate::world::tests::world_of(SocialRecords {
            characters: crate::world::tests::characters(),
            player_raids: vec![record],
            ..SocialRecords::default()
        });
        let entity = *Uuid::from_u128(0x2828).as_bytes();
        assert_eq!(world.player_raid_of(character(2)), Some(entity));
        assert_eq!(seat_of(&world, 3), 1);
        assert_eq!(world.raids[&entity].leader, Some(character(1)));
        assert_eq!(world.raids[&entity].assistants, vec![character(3)]);
        assert_eq!(world.next_player_raid, PLAYER_RAID_ID_BASE + 7);
        assert_eq!(
            world.own_voice_channel(character(3)),
            Some("stored-raid".to_owned())
        );
        join(&mut world, 1, "Ann", ON);
        join(&mut world, 2, "Bob", ON);
        assert!(
            world.raids[&entity].leads.is_empty(),
            "a stored raid shows no new lead"
        );
        let effects = kick(&mut world, 1, 3);
        let removed = group_push(&effects, MEMBER_REMOVED_TYPE_INDEX);
        assert_eq!(removed.len(), 1);
        assert_eq!(
            removed[0].0,
            vec![character(2)],
            "its online raid group mate"
        );
    }

    /// Character `number` reports position `at` at Unix ms `now_ms`.
    fn moved(world: &mut SocialWorld, number: u128, at: [f32; 2], now_ms: u64) {
        let player = SocialPlayer {
            position: at,
            ..crate::world::tests::player(number, &format!("P{number}"), ON)
        };
        world.input(
            &crate::world::tests::sim(ON),
            SocialInput::Updated(player),
            now_ms,
        );
    }

    #[test]
    fn a_still_leader_hands_the_raid_to_the_first_moving_assistant_or_member() {
        let (mut world, entity) = raid_of(3);
        promote(&mut world, 3, RAID_PERMISSION_ASSISTANT);
        let late = NOW_MS + RAID_LEADER_AFK_MS / 2;
        moved(&mut world, 1, [100.5, 100.0], late);
        moved(&mut world, 2, [150.0, 100.0], late);
        world.demote_afk_raid_leaders(late);
        assert_eq!(
            world.raids[&entity].leader,
            Some(character(1)),
            "half a metre is no move: the time runs from the join"
        );

        let effects = world.demote_afk_raid_leaders(NOW_MS + RAID_LEADER_AFK_MS);
        let raid = &world.raids[&entity];
        assert_eq!(
            raid.leader,
            Some(character(2)),
            "the assistant stood still too: the moving member leads"
        );
        assert_eq!(raid.assistants, vec![character(3), character(1)]);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::Store(StoreOp::SavePlayerRaid(saved)) if saved.leader == Some(character(2))
        )));

        let later = late + RAID_LEADER_AFK_MS;
        let effects = world.demote_afk_raid_leaders(later);
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Store(StoreOp::SavePlayerRaid(_)))),
            "nobody moved since: the raid keeps its leader"
        );
        assert_eq!(world.raids[&entity].leader, Some(character(2)));
    }

    #[test]
    fn every_group_of_a_raid_hears_the_raids_voice_channel() {
        let mut world = grouped(6, 3);
        let group = world.people[&character(1)].group.expect("a group");
        let group_channel = world.groups[&group].voice_channel.clone();
        world.rules.voice = Some(crate::voice::VoiceService {
            api_url: "https://voice.example/api2/".to_owned(),
            issuer: "made-up".to_owned(),
            domain: "voice.example".to_owned(),
            key: b"key".to_vec(),
            channel_suffix: "S".to_owned(),
            cell_size_m: 512.0,
        });
        send(&mut world, 1, INITIATE_CONVERT_TO_RAID_TYPE_INDEX, &[]);
        vote(&mut world, 2, true);
        vote(&mut world, 3, true);
        for invitee in 4..=6 {
            send(
                &mut world,
                1,
                GROUP_INVITE_TYPE_INDEX,
                &invite_args(invitee),
            );
            accept_last_invite(&mut world, invitee);
        }
        let mut args = text(&character(6).to_string());
        args.push(1);
        send(&mut world, 1, MOVE_RAID_MEMBER_TYPE_INDEX, &args);
        assert_eq!(seat_of(&world, 6), 1);
        for member in [1, 4, 6] {
            let effects = send(&mut world, member, GROUP_CHANNEL_TYPE_INDEX, &[]);
            let [(_, SocialPush::Voice(VoicePush::GroupChannel { channel, .. }))]: [_; 1] =
                pushes(&effects, GROUP_CHANNEL_URI_TYPE_INDEX)
                    .try_into()
                    .expect("one answer")
            else {
                panic!("a group channel");
            };
            assert_eq!(
                channel, group_channel,
                "member {member}: the converted group's channel"
            );
        }
    }
}
