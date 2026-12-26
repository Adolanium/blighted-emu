// SPDX-License-Identifier: AGPL-3.0-or-later
//! The group entity (run 15 social2 study): `Javelin::GroupDataComponentReplicatedState` (type
//! 3451, component 1) and the group's spawn card (component 0, asset [`GROUP_ENTITY_ASSET`]).
//! Every member of a group has the group as one more entity of its own; the client's group
//! panel reads the members from it.
//!
//! Layout (constructor `FUN_1433d9c40`, child read functions at vtable `+0x30`; checked on
//! 9,033 to 20,537 retail bodies per session): slot 0 holds 49 children, slots 1 to 5 one member
//! each with 9 children.
//!
//! - Slot 0: the leader's two positions (0, 1); per member `k` (0 to 4) its role, matchmaking role,
//!   health and mana (one byte each, health and mana in percent) and flags (two bytes) as
//!   children `2 + 5k` to `6 + 5k`; the leader's ping (27); five raid positions (28 to 32, three
//!   half floats); five member cards (33 to 37: character reference, name, `PlayerIconData`);
//!   the group id (38, 16 bytes); the dungeon time (39, `u64`); eight one-byte indexes (40 to
//!   47: raid group, name, icon, colour, objective, dungeon state, game mode, difficulty) and the
//!   join-queue throttle (48, a boolean).
//! - Slots 1 to 5: the member's two positions (0, 1), game-mode index (2, optional byte),
//!   faction (3), level (4), waypoint (5), ping (6), ping target (7) and houses (8).
//!
//! The flag bits: the client reads the two bytes as one word, the first byte low (Observed,
//! `FUN_1433e2ae0` with `FUN_1433e41d0`: each member's word goes to the group notification
//! bus): bit 0 (`0x01` of the first byte) is the member's leader status
//! (`OnMemberLeaderStatusChanged`, `FUN_145c69c80`), bit 1 the raid leader and else bit 2 the
//! raid assistant (`OnMemberRaidPermissionChanged`, `FUN_145c53660`), bit 3 its death's door
//! status (`OnMemberDeathsDoorStatusChanged`, `FUN_145c679e0`), bit 4 its online status
//! (`OnMemberOnlineStatusChanged`, `FUN_145c6a790`), bits 7 to 9 its dungeon, mutated dungeon
//! and group trial limits (`Hud.LocalPlayer.Group.Members.%i.IsAt...Limit`) and bit 12 (`0x10`
//! of the second byte) its pristine status (`OnMemberPristineStatusChanged`, `FUN_145c6a820`,
//! only with `javelin.groups-enable-sync-pristine`). Observed in the captures: `0x10` is set on
//! every connected member and cleared when it disconnects; `0x08` with its deaths in the raid
//! sessions (this server sets it while the member is dead); `0x01` on the member that leads (the
//! inviter of `HiveDynastiHealer`, `OPR_TEST3` and `opr_match_2`). In a players' raid `0x02`
//! marks the raid leader and `0x04` its assistants (`Hive gorgon raid third boss`, the 2422 that
//! made a member the leader at 230.534 s moved `0x02` to that member and gave the old leader
//! `0x04` at 230.588 s; `raid_group_influence_race` one member with `0x02` all along, the
//! player's own block gained `0x04` at 39.778 s before its raid moves from 43.292 s). In a raid
//! group the leader bit marks the group's lead: the member that took a seat in the empty group,
//! or the next one when it leaves; a game mode team keeps it, a war's, an invasion's and a
//! players' raid's group clears it again about 0.8 s later (Observed over the 122 ledgers with
//! the class; `nw_social` raids module doc). The other bits seen (`0x40` of the first byte,
//! `0x04` and `0x08` of the second) are not sent.
//!
//! A member's ping (member slot child 6, `groupMemberPingData`, [`GroupMemberPing`]) is its
//! last 2407 ([`PingData`]) and a count (Observed, see [`GroupMemberPing`]); its ping target
//! (child 7, `groupMemberPingTargetPosition`, [`GroupMemberPingTarget`]) is its last 3490 and a
//! count.
//!
//! A member's place (member slot children 0 and 1, `groupMemberWorldPositionRelative` and
//! `groupMemberWorldPositionAbsolute`, [`GroupPlace`]) uses an absolute position followed by
//! offsets from it (Observed, see [`GroupPlace`]).
//!
//! The leader's positions, the leader's ping, waypoints and houses are not sent by this server
//! and read as [`MessageError::Unsized`].

use crate::alc::POS3_LEN;
use crate::appearance::PlayerIconData;
use crate::client_input::{INPUT_Z_MAX, INPUT_Z_MIN, InputPosition};
use crate::gde::{AssetId, GDE_ID_LEN, GdeMetadataReplicatedState};
use crate::payload::{BundleMember, MemberState};
use crate::position::height_from_raw;
use crate::slots::{read_children_64, read_slot_byte, write_children_64};
use crate::social::text::{CharacterRef, read_text, write_text};
use crate::wire::{MessageError, RAW_ID_LEN, Reader, Writer};

/// Type index of `Javelin::GroupDataComponentReplicatedState`.
pub const GROUP_DATA_TYPE_INDEX: u64 = 3451;
/// The component of the group data on the group entity (every retail group entity).
pub const GROUP_DATA_COMPONENT: u64 = 1;
/// The component of the group entity's spawn card.
pub const GROUP_CARD_COMPONENT: u64 = 0;
/// The group entity's asset: the same in all 5,042 group cards of 19 retail sessions.
pub const GROUP_ENTITY_ASSET: AssetId = AssetId {
    id: [
        0xb4, 0x42, 0x44, 0x2b, 0x49, 0xee, 0x52, 0x4e, 0x8c, 0x5f, 0xcc, 0xe5, 0x55, 0x0e, 0xdd,
        0xad,
    ],
    sub_id: 2,
};
/// Members of a group: five member blocks in slot 0 and five member slots.
pub const GROUP_SIZE: usize = 5;
/// Flag bit (first byte): the member is connected (the client's online status, Observed).
pub const FLAG_CONNECTED: u8 = 0x10;
/// Flag bit (first byte): the member is dead (the client's death's door status, Observed; set
/// while dead: Inferred, see the module text).
pub const FLAG_DEAD: u8 = 0x08;
/// Flag bit (first byte): the member leads the group (the client's leader status, Observed, see
/// the module text).
pub const FLAG_LEADER: u8 = 0x01;
/// Flag bit (first byte): the member leads its players' raid (Observed, see the module text).
pub const FLAG_RAID_LEADER: u8 = 0x02;
/// Flag bit (first byte): the member is an assistant of its players' raid (Observed, see the
/// module text).
pub const FLAG_RAID_ASSISTANT: u8 = 0x04;
/// The matchmaking role of every member block of a retail full card, the empty ones too.
pub const MATCHMAKING_ROLE_NONE: u8 = 1;
/// The role of a member that chose none (the inviter's block of the retail join card; the
/// client's `GroupFinderRole` `Invalid`, `FUN_14345ba40`).
pub const ROLE_NONE: u8 = 0;
/// The roles a player may choose with 5390: the client's `GroupFinderRole` values 2 and 3 (two
/// short names) and 4 (`Healer`) of `FUN_14345ba40`, below `Count` (5); 0 is `Invalid` and 1
/// `Pending`. The retail calls chose 2, 3 and 4 (Observed); which of 2 and 3 is the tank is
/// Unknown.
pub const CHOOSABLE_ROLES: core::ops::RangeInclusive<u8> = 2..=4;
/// The icon and colour index of a group without one (retail join card: `ff` both).
pub const NO_GROUP_INDEX: u8 = u8::MAX;
/// Health or mana in full, in percent.
pub const FULL_PERCENT: u8 = 100;

/// Slots: slot 0 and one per member.
const SLOTS: u8 = 6;
/// Children of slot 0.
const SLOT_0_CHILDREN: u8 = 49;
/// Children of a member slot.
const MEMBER_SLOT_CHILDREN: u8 = 9;
/// The first member child of slot 0.
const FIRST_MEMBER_CHILD: u8 = 2;
/// Children per member block of slot 0.
const MEMBER_BLOCK: u8 = 5;
const ROLE: u8 = 0;
const MATCHMAKING_ROLE: u8 = 1;
const HEALTH: u8 = 2;
const MANA: u8 = 3;
const FLAGS: u8 = 4;
/// The first member card of slot 0.
const FIRST_MEMBER_CARD: u8 = 33;
const GROUP_ID: u8 = 38;
const DUNGEON_TIME: u8 = 39;
/// The first of the eight one-byte indexes.
const FIRST_INDEX: u8 = 40;
/// The one-byte indexes.
const INDEXES: usize = 8;
/// Index of the raid group among the indexes.
const RAID_GROUP_INDEX: usize = 0;
/// Index of the icon among the indexes.
const ICON_INDEX: usize = 2;
/// Index of the colour among the indexes.
const COLOR_INDEX: usize = 3;
const JOIN_QUEUE_THROTTLE: u8 = 48;
/// Member slot children.
const MEMBER_PLACE_RELATIVE: u8 = 0;
const MEMBER_PLACE_ABSOLUTE: u8 = 1;
const MEMBER_FACTION: u8 = 3;
const MEMBER_LEVEL: u8 = 4;
const MEMBER_PING: u8 = 6;
const MEMBER_PING_TARGET: u8 = 7;
const FIELD: &str = "GroupDataComponentReplicatedState";

/// A member card (`groupMemberBaseData`, `FUN_145ce7c40`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupMemberCard {
    /// The member; none for an empty block.
    pub character: CharacterRef,
    /// Its name.
    pub name: String,
    /// Its icon.
    pub icon: PlayerIconData,
}

/// One member block of slot 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupMemberBlock {
    /// `groupMemberRole`.
    pub role: Option<u8>,
    /// `groupMemberMatchmakingRole`.
    pub matchmaking_role: Option<u8>,
    /// `groupMemberHealth`, percent.
    pub health: Option<u8>,
    /// `groupMemberMana`, percent.
    pub mana: Option<u8>,
    /// `groupMemberFlags`, as on the wire.
    pub flags: Option<[u8; 2]>,
    /// `groupMemberBaseData`.
    pub card: Option<GroupMemberCard>,
}

/// A ping as the client sends it (the 14 bytes after the header of a 2407) and as the group
/// data holds it: the client's debug print `FUN_1433dd860` (Observed) prints `PingType` (byte at
/// `+0x10`), `WorldPos` (`+0x20`) and `Shout?` (bool at `+0x30`) in this order. Retail 2407
/// bodies with data (Observed): `opr_match_4` 874.784 s type 6, `genesis_and_lazarus`
/// 721.288 s type 2, `nightaven` 5705.742 s type 1, each a big-endian `f32` world position and
/// shout 0. Every other retail 2407 is all zero (Observed: 573 of 580 in the owned captures).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PingData {
    /// `PingType`.
    pub kind: u8,
    /// The `f32` bits of `WorldPos` (east, north, up), so the state compares by its bytes.
    pub position_bits: [u32; 3],
    /// `Shout?`.
    pub shout: bool,
}

impl PingData {
    /// The world position in metres (east, north, up).
    #[must_use]
    pub fn position(&self) -> [f32; 3] {
        self.position_bits.map(f32::from_bits)
    }

    /// Reads a ping.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the bytes end early or the shout byte is not a boolean.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let kind = reader.u8()?;
        let mut position_bits = [0; 3];
        for bits in &mut position_bits {
            *bits = reader.f32()?.to_bits();
        }
        Ok(Self {
            kind,
            position_bits,
            shout: reader.boolean()?,
        })
    }

    /// Writes the ping.
    pub fn write(&self, writer: &mut Writer) {
        writer.u8(self.kind);
        for bits in self.position_bits {
            writer.f32(f32::from_bits(bits));
        }
        writer.boolean(self.shout);
    }
}

/// `groupMemberPingData` (member slot child 6, 15 bytes): the member's last ping, then its
/// `Count` byte (`FUN_1433dd860` prints it after `Shout?`, byte at `+0x40`, Observed).
///
/// Retail (Observed, every 3451 body of `raid_group_influence_race`, `genesis_and_lazarus`
/// and `dungeon_great_cleave-springs`): a member's count rises by one with each of its 2407
/// calls, an all-zero call included, and the data is the call's (`raid_group_influence_race`
/// slot 2: counts 2, 3 and 4 at 160.279 s, 311.239 s and 465.447 s after the calls of
/// 159.315 s, 310.636 s and 464.875 s; the call of 1776.235 s with data gives count 13 at
/// 1776.919 s, the next all-zero call count 14 at 1839.921 s). The last ping stays with no
/// clear (`genesis_and_lazarus` slot 1: type 5 at count 21 from 155.092 s to 370.251 s).
/// A member that never pinged shows zeros and count 0 (`raid_group_influence_race` 160.279 s).
/// The count of `dungeon_great_cleave-springs` slot 3 fell from 4 (487.124 s) to 1
/// (696.844 s): why is Unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupMemberPing {
    /// The ping.
    pub data: PingData,
    /// `Count`: the member's pings so far, wrapping at 256 (Inferred: a byte).
    pub count: u8,
}

impl GroupMemberPing {
    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            data: PingData::read(reader)?,
            count: reader.u8()?,
        })
    }

    fn write(&self, writer: &mut Writer) {
        self.data.write(writer);
        writer.u8(self.count);
    }

    /// The ping after `data`: this data, the count one more.
    #[must_use]
    pub fn next(self, data: PingData) -> Self {
        Self {
            data,
            count: self.count.wrapping_add(1),
        }
    }
}

/// `groupMemberPingTargetPosition` (member slot child 7, 9 bytes): the member's last ping
/// target, then a count. Observed: the client's reader `FUN_145ce8ce0` (slot 6 of the child's
/// vtable `0x1481cf4c0`, via `FUN_1433f6260`) reads a big-endian `u64`, then one byte, the same
/// form as [`GroupMemberPing`] (data, then a count byte). No retail 3451 body read for
/// [`GroupMemberPing`] sets the child. Inferred: the `u64` is the 3490's and the count rises by
/// one with each 3490, as the ping's with each 2407; a member that never sent a 3490 sends no
/// child.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupMemberPingTarget {
    /// The target of the member's last 3490.
    pub target: u64,
    /// The member's ping targets so far, wrapping at 256.
    pub count: u8,
}

impl GroupMemberPingTarget {
    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            target: reader.u64()?,
            count: reader.u8()?,
        })
    }

    fn write(&self, writer: &mut Writer) {
        writer.u64(self.target).u8(self.count);
    }

    /// The ping target after `target`: this target, the count one more.
    #[must_use]
    pub fn next(self, target: u64) -> Self {
        Self {
            target,
            count: self.count.wrapping_add(1),
        }
    }
}

/// What a member's slot shows of its pings: its ping and, once it sent a 3490, its ping target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupMemberPings {
    /// `groupMemberPingData`.
    pub ping: GroupMemberPing,
    /// `groupMemberPingTargetPosition`.
    pub target: Option<GroupMemberPingTarget>,
}

/// A member's place on the group entity (`groupMemberWorldPositionRelative` and
/// `groupMemberWorldPositionAbsolute`). The absolute part is the field kind of the own player's
/// `worldPosAbs` (Observed: vtable `PTR_FUN_148100618` in both constructors, `FUN_1433d9c40` and
/// `FUN_142a36d50`), the relative part 3 bytes (client layout table, class 3451).
///
/// Retail (Observed, `raid_group_influence_race`, 17,070 group data bodies): every member slot
/// of the player's own group, its own slot too, gets places; a member's place changes about
/// every 0.83 s; a body with the absolute part has the relative part `7f7f7f` (no offset, 575 of
/// 575). Otherwise only the relative part changes. [`Self::moved_to`] keeps that rule.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GroupPlace {
    /// `groupMemberWorldPositionRelative`: the offset from the absolute part.
    pub relative: Option<[u8; POS3_LEN]>,
    /// `groupMemberWorldPositionAbsolute`: x, y and the raw height, as `pos10`.
    pub absolute: Option<InputPosition>,
}

/// Group member positions use 7f on each unchanged axis. Keep the group's
/// inferred 4/255 m steps and height rounding independent of the ALC codec.
fn group_offset(anchor: InputPosition, at: InputPosition) -> Option<[u8; POS3_LEN]> {
    const ZERO: u8 = 0x7f;
    const STEP_M: f32 = 4.0 / 255.0;
    let step = |from: f32, to: f32| {
        let steps = ((to - from) / STEP_M).round();
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked to 127 steps either way"
        )]
        (steps.abs() <= f32::from(ZERO)).then(|| (f32::from(ZERO) + steps) as u8)
    };
    let height = |pos: InputPosition| height_from_raw(pos.z_raw, INPUT_Z_MIN, INPUT_Z_MAX);
    Some([
        step(anchor.x, at.x)?,
        step(anchor.y, at.y)?,
        step(height(anchor), height(at))?,
    ])
}

impl GroupPlace {
    /// The place at `at` after this one: the same absolute part with the offset to `at` while
    /// `at` is in reach of it, else `at` as the new absolute part with no offset.
    #[must_use]
    pub fn moved_to(self, at: InputPosition) -> Self {
        let kept = self.absolute.and_then(|anchor| {
            Some(Self {
                relative: Some(group_offset(anchor, at)?),
                absolute: Some(anchor),
            })
        });
        kept.unwrap_or(Self {
            relative: group_offset(at, at),
            absolute: Some(at),
        })
    }

    /// The change from `sent` to this place: both parts after a new absolute part (retail sends
    /// them together, see the type doc), else the relative part when it changed.
    fn change_from(self, sent: Self) -> Self {
        if self.absolute == sent.absolute {
            Self {
                relative: changed(&self.relative, &sent.relative),
                absolute: None,
            }
        } else {
            self
        }
    }

    /// The member slot children it sets.
    fn children(self) -> u64 {
        u64::from(self.relative.is_some()) << MEMBER_PLACE_RELATIVE
            | u64::from(self.absolute.is_some()) << MEMBER_PLACE_ABSOLUTE
    }
}

/// `now` when it differs from `sent`, else `None`: one child of a change.
fn changed<T: Clone + PartialEq>(now: &Option<T>, sent: &Option<T>) -> Option<T> {
    now.as_ref().filter(|_| now != sent).cloned()
}

/// One member slot (slots 1 to 5): the children this server sends.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GroupMemberPlace {
    /// `groupMemberWorldPositionRelative` and `groupMemberWorldPositionAbsolute`.
    pub place: GroupPlace,
    /// `groupMemberFaction`.
    pub faction: Option<u8>,
    /// `groupMemberLevel`.
    pub level: Option<u8>,
    /// `groupMemberPingData`.
    pub ping: Option<GroupMemberPing>,
    /// `groupMemberPingTargetPosition`.
    pub ping_target: Option<GroupMemberPingTarget>,
}

/// `Javelin::GroupDataComponentReplicatedState`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroupDataState {
    /// The member blocks of slot 0.
    pub members: [GroupMemberBlock; GROUP_SIZE],
    /// The member slots.
    pub places: [GroupMemberPlace; GROUP_SIZE],
    /// `groupId`.
    pub group_id: Option<[u8; RAW_ID_LEN]>,
    /// `groupDungeonTime`, Unix nanoseconds.
    pub dungeon_time_ns: Option<u64>,
    /// The eight one-byte indexes, children 40 to 47.
    pub indexes: [Option<u8>; INDEXES],
    /// `joinQueueThrottleActive`.
    pub join_queue_throttle: Option<bool>,
}

/// What the group entity shows of one member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMemberView {
    /// The character id.
    pub character: [u8; RAW_ID_LEN],
    /// Its name.
    pub name: String,
    /// Its icon.
    pub icon: PlayerIconData,
    /// Its role ([`ROLE_NONE`] or one of [`CHOOSABLE_ROLES`]).
    pub role: u8,
    /// Health in percent.
    pub health: u8,
    /// Mana in percent.
    pub mana: u8,
    /// Connected.
    pub connected: bool,
    /// Dead.
    pub dead: bool,
    /// Leads the group.
    pub leader: bool,
    /// Leads its players' raid.
    pub raid_leader: bool,
    /// Is an assistant of its players' raid.
    pub raid_assistant: bool,
    /// The faction (0 none).
    pub faction: u8,
    /// The level as the client's player data shows it.
    pub level: u8,
}

impl GroupMemberView {
    fn flags(&self) -> [u8; 2] {
        let mut first = 0;
        for (set, bit) in [
            (self.connected, FLAG_CONNECTED),
            (self.dead, FLAG_DEAD),
            (self.leader, FLAG_LEADER),
            (self.raid_leader, FLAG_RAID_LEADER),
            (self.raid_assistant, FLAG_RAID_ASSISTANT),
        ] {
            if set {
                first |= bit;
            }
        }
        [first, 0]
    }
}

impl GroupDataState {
    /// The whole state of group `group` with `members` in join order (at most [`GROUP_SIZE`];
    /// more are left out): every block is set, an empty one with no member, no flags and the
    /// matchmaking role of retail's empty blocks, so a member who left is cleared.
    pub fn whole(group: [u8; RAW_ID_LEN], members: &[GroupMemberView]) -> Self {
        let mut state = Self {
            group_id: Some(group),
            ..Self::default()
        };
        state.indexes[ICON_INDEX] = Some(NO_GROUP_INDEX);
        state.indexes[COLOR_INDEX] = Some(NO_GROUP_INDEX);
        for (index, block) in state.members.iter_mut().enumerate() {
            *block = match members.get(index) {
                Some(member) => GroupMemberBlock {
                    role: Some(member.role),
                    matchmaking_role: Some(MATCHMAKING_ROLE_NONE),
                    health: Some(member.health),
                    mana: Some(member.mana),
                    flags: Some(member.flags()),
                    card: Some(GroupMemberCard {
                        character: CharacterRef(Some(member.character)),
                        name: member.name.clone(),
                        icon: member.icon,
                    }),
                },
                None => GroupMemberBlock {
                    matchmaking_role: Some(MATCHMAKING_ROLE_NONE),
                    flags: Some([0; 2]),
                    card: Some(GroupMemberCard::default()),
                    ..GroupMemberBlock::default()
                },
            };
        }
        for (place, member) in state.places.iter_mut().zip(members) {
            *place = GroupMemberPlace {
                faction: Some(member.faction),
                level: Some(member.level),
                ..GroupMemberPlace::default()
            };
        }
        state
    }

    /// The state of group `index` of a raid (from 0): its raid group, icon and colour indexes
    /// are `index` (Observed: the ten group entities of the war raid of
    /// `arvaysa_ES_attacker_war_45vs45` 27.039 s carry their place in the raid's group list in
    /// all three; group 0 sends no icon and colour, the client's default 0).
    #[must_use]
    pub fn in_raid_group(mut self, index: u8) -> Self {
        for child in [RAID_GROUP_INDEX, ICON_INDEX, COLOR_INDEX] {
            self.indexes[child] = Some(index);
        }
        self
    }

    /// The state with the members' pings `pings`, in the order of [`Self::whole`]'s members:
    /// one per member slot that holds a member (its level is set), `None` for a slot without
    /// its ping children; more are left out. A member slot sends its ping, one that never pinged
    /// zeros with count 0 (Observed:
    /// `raid_group_influence_race` 160.279 s sends slots 1 and 3 so), and a ping that did not
    /// change may be sent again (Observed: `genesis_and_lazarus` slot 1 at 156.494 s and
    /// 306.733 s).
    #[must_use]
    pub fn with_pings(mut self, pings: &[Option<GroupMemberPings>]) -> Self {
        let members = self.places.iter_mut().filter(|place| place.level.is_some());
        for (place, pings) in members.zip(pings) {
            place.ping = pings.map(|pings| pings.ping);
            place.ping_target = pings.and_then(|pings| pings.target);
        }
        self
    }

    /// The state with the members' places: each member slot whose block names a character gets
    /// `place_of` it.
    #[must_use]
    pub fn with_places(mut self, place_of: impl Fn([u8; RAW_ID_LEN]) -> GroupPlace) -> Self {
        for (block, slot) in self.members.iter().zip(&mut self.places) {
            if let Some(character) = block.card.as_ref().and_then(|card| card.character.0) {
                slot.place = place_of(character);
            }
        }
        self
    }

    /// The change from `sent` (what the client has) to `self`: each child whose value differs,
    /// a member's places as [`GroupPlace`] sends them; `None` when nothing changed (Observed:
    /// retail bodies after the first carry the changed children alone, as the health and flag
    /// changes of the tests).
    pub fn change_from(&self, sent: &Self) -> Option<Self> {
        let mut change = Self::default();
        for ((block, now), was) in change
            .members
            .iter_mut()
            .zip(&self.members)
            .zip(&sent.members)
        {
            *block = GroupMemberBlock {
                role: changed(&now.role, &was.role),
                matchmaking_role: changed(&now.matchmaking_role, &was.matchmaking_role),
                health: changed(&now.health, &was.health),
                mana: changed(&now.mana, &was.mana),
                flags: changed(&now.flags, &was.flags),
                card: changed(&now.card, &was.card),
            };
        }
        for ((slot, now), was) in change.places.iter_mut().zip(&self.places).zip(&sent.places) {
            *slot = GroupMemberPlace {
                place: now.place.change_from(was.place),
                faction: changed(&now.faction, &was.faction),
                level: changed(&now.level, &was.level),
                ping: changed(&now.ping, &was.ping),
                ping_target: changed(&now.ping_target, &was.ping_target),
            };
        }
        change.group_id = changed(&self.group_id, &sent.group_id);
        change.dungeon_time_ns = changed(&self.dungeon_time_ns, &sent.dungeon_time_ns);
        for ((index, now), was) in change
            .indexes
            .iter_mut()
            .zip(&self.indexes)
            .zip(&sent.indexes)
        {
            *index = changed(now, was);
        }
        change.join_queue_throttle = changed(&self.join_queue_throttle, &sent.join_queue_throttle);
        (change != Self::default()).then_some(change)
    }

    /// Reads the state.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or sets a child not sized here.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let slots = read_slot_byte(reader, FIELD, SLOTS)?;
        let mut state = Self::default();
        if slots & 1 != 0 {
            read_children_64(reader, FIELD, SLOT_0_CHILDREN, |reader, child| {
                state.read_slot_0_child(reader, child)
            })?;
        }
        for (index, place) in state.places.iter_mut().enumerate() {
            if slots & 1 << (index + 1) == 0 {
                continue;
            }
            read_children_64(reader, FIELD, MEMBER_SLOT_CHILDREN, |reader, child| {
                match child {
                    MEMBER_PLACE_RELATIVE => place.place.relative = Some(reader.array()?),
                    MEMBER_PLACE_ABSOLUTE => {
                        place.place.absolute = Some(InputPosition::read(reader)?);
                    }
                    MEMBER_FACTION => place.faction = Some(reader.u8()?),
                    MEMBER_LEVEL => place.level = Some(reader.u8()?),
                    MEMBER_PING => place.ping = Some(GroupMemberPing::read(reader)?),
                    MEMBER_PING_TARGET => {
                        place.ping_target = Some(GroupMemberPingTarget::read(reader)?);
                    }
                    _ => {
                        return Err(MessageError::Unsized {
                            field: FIELD,
                            byte: child,
                        });
                    }
                }
                Ok(())
            })?;
        }
        Ok(state)
    }

    fn read_slot_0_child(
        &mut self,
        reader: &mut Reader<'_>,
        child: u8,
    ) -> Result<(), MessageError> {
        let unsized_child = MessageError::Unsized {
            field: FIELD,
            byte: child,
        };
        let member_end = FIRST_MEMBER_CHILD + MEMBER_BLOCK * GROUP_SIZE as u8;
        if (FIRST_MEMBER_CHILD..member_end).contains(&child) {
            let offset = child - FIRST_MEMBER_CHILD;
            let block = &mut self.members[usize::from(offset / MEMBER_BLOCK)];
            match offset % MEMBER_BLOCK {
                ROLE => block.role = Some(reader.u8()?),
                MATCHMAKING_ROLE => block.matchmaking_role = Some(reader.u8()?),
                HEALTH => block.health = Some(reader.u8()?),
                MANA => block.mana = Some(reader.u8()?),
                FLAGS => block.flags = Some(reader.array()?),
                _ => return Err(unsized_child),
            }
            return Ok(());
        }
        let cards_end = FIRST_MEMBER_CARD + GROUP_SIZE as u8;
        if (FIRST_MEMBER_CARD..cards_end).contains(&child) {
            self.members[usize::from(child - FIRST_MEMBER_CARD)].card = Some(GroupMemberCard {
                character: CharacterRef::read(reader)?,
                name: read_text(reader)?,
                icon: PlayerIconData::read(reader)?,
            });
            return Ok(());
        }
        let indexes_end = FIRST_INDEX + INDEXES as u8;
        if (FIRST_INDEX..indexes_end).contains(&child) {
            self.indexes[usize::from(child - FIRST_INDEX)] = Some(reader.u8()?);
            return Ok(());
        }
        match child {
            GROUP_ID => self.group_id = Some(reader.raw_id()?),
            DUNGEON_TIME => self.dungeon_time_ns = Some(reader.u64()?),
            JOIN_QUEUE_THROTTLE => self.join_queue_throttle = Some(reader.boolean()?),
            _ => return Err(unsized_child),
        }
        Ok(())
    }

    fn slot_0_children(&self) -> u64 {
        let mut children = 0_u64;
        for (index, block) in self.members.iter().enumerate() {
            // Five blocks: the index fits a byte.
            let first = FIRST_MEMBER_CHILD + MEMBER_BLOCK * index as u8;
            for (offset, present) in [
                block.role.is_some(),
                block.matchmaking_role.is_some(),
                block.health.is_some(),
                block.mana.is_some(),
                block.flags.is_some(),
            ]
            .into_iter()
            .enumerate()
            {
                if present {
                    children |= 1 << (u64::from(first) + offset as u64);
                }
            }
            if block.card.is_some() {
                children |= 1 << (u64::from(FIRST_MEMBER_CARD) + index as u64);
            }
        }
        for (present, child) in [
            (self.group_id.is_some(), GROUP_ID),
            (self.dungeon_time_ns.is_some(), DUNGEON_TIME),
            (self.join_queue_throttle.is_some(), JOIN_QUEUE_THROTTLE),
        ] {
            if present {
                children |= 1 << child;
            }
        }
        for (index, value) in self.indexes.iter().enumerate() {
            if value.is_some() {
                children |= 1 << (u64::from(FIRST_INDEX) + index as u64);
            }
        }
        children
    }

    fn write_slot_0_child(&self, writer: &mut Writer, child: u8) -> Result<(), MessageError> {
        let member_end = FIRST_MEMBER_CHILD + MEMBER_BLOCK * GROUP_SIZE as u8;
        if (FIRST_MEMBER_CHILD..member_end).contains(&child) {
            let offset = child - FIRST_MEMBER_CHILD;
            let block = &self.members[usize::from(offset / MEMBER_BLOCK)];
            let byte = match offset % MEMBER_BLOCK {
                ROLE => block.role,
                MATCHMAKING_ROLE => block.matchmaking_role,
                HEALTH => block.health,
                MANA => block.mana,
                FLAGS => {
                    block.flags.map(|flags| writer.bytes(&flags));
                    return Ok(());
                }
                _ => {
                    return Err(MessageError::Unsized {
                        field: FIELD,
                        byte: child,
                    });
                }
            };
            byte.map(|byte| writer.u8(byte));
            return Ok(());
        }
        let cards_end = FIRST_MEMBER_CARD + GROUP_SIZE as u8;
        if (FIRST_MEMBER_CARD..cards_end).contains(&child) {
            if let Some(card) = &self.members[usize::from(child - FIRST_MEMBER_CARD)].card {
                card.character.write(writer);
                write_text(writer, &card.name)?;
                card.icon.write(writer);
            }
            return Ok(());
        }
        let indexes_end = FIRST_INDEX + INDEXES as u8;
        if (FIRST_INDEX..indexes_end).contains(&child) {
            self.indexes[usize::from(child - FIRST_INDEX)].map(|value| writer.u8(value));
            return Ok(());
        }
        match child {
            GROUP_ID => {
                self.group_id.map(|id| writer.bytes(&id));
            }
            DUNGEON_TIME => {
                self.dungeon_time_ns.map(|time| writer.u64(time));
            }
            _ => {
                self.join_queue_throttle.map(|value| writer.boolean(value));
            }
        }
        Ok(())
    }

    /// Writes the state.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when a name is too long.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        let slot_0 = self.slot_0_children();
        let places: Vec<u64> = self
            .places
            .iter()
            .map(|place| {
                place.place.children()
                    | u64::from(place.faction.is_some()) << MEMBER_FACTION
                    | u64::from(place.level.is_some()) << MEMBER_LEVEL
                    | u64::from(place.ping.is_some()) << MEMBER_PING
                    | u64::from(place.ping_target.is_some()) << MEMBER_PING_TARGET
            })
            .collect();
        let mut slots = u8::from(slot_0 != 0);
        for (index, children) in places.iter().enumerate() {
            if *children != 0 {
                slots |= 1 << (index + 1);
            }
        }
        writer.u8(slots);
        if slot_0 != 0 {
            write_children_64(writer, slot_0, SLOT_0_CHILDREN, |writer, child| {
                self.write_slot_0_child(writer, child)
            })?;
        }
        for (place, children) in self.places.iter().zip(places) {
            if children == 0 {
                continue;
            }
            write_children_64::<MessageError>(
                writer,
                children,
                MEMBER_SLOT_CHILDREN,
                |writer, child| {
                    match child {
                        MEMBER_PLACE_RELATIVE => {
                            place.place.relative.map(|offset| writer.bytes(&offset));
                        }
                        MEMBER_PLACE_ABSOLUTE => {
                            if let Some(position) = place.place.absolute {
                                position.write(writer);
                            }
                        }
                        MEMBER_FACTION => {
                            place.faction.map(|value| writer.u8(value));
                        }
                        MEMBER_LEVEL => {
                            place.level.map(|value| writer.u8(value));
                        }
                        MEMBER_PING => {
                            if let Some(ping) = place.ping {
                                ping.write(writer);
                            }
                        }
                        _ => {
                            if let Some(target) = place.ping_target {
                                target.write(writer);
                            }
                        }
                    }
                    Ok(())
                },
            )?;
        }
        Ok(())
    }
}

/// The members of the group entity of group `group` with state `state`: the group data, then,
/// with `carded`, the spawn card whose entity reference is the group id (retail order: the data
/// first, the card after it).
pub fn group_entity_members(
    group: [u8; GDE_ID_LEN],
    state: GroupDataState,
    carded: bool,
) -> Vec<BundleMember> {
    let mut members = vec![BundleMember {
        component: GROUP_DATA_COMPONENT,
        state: MemberState::GroupData(Box::new(state)),
    }];
    if carded {
        members.push(BundleMember {
            component: GROUP_CARD_COMPONENT,
            state: MemberState::GdeMetadata(GdeMetadataReplicatedState {
                asset: Some(GROUP_ENTITY_ASSET),
                gde_ref: Some(group),
            }),
        });
    }
    members
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gear::tests::hex;

    /// The retail card of a group of three after its third member joined (HiveDynastiHealer,
    /// slot 0 only; names and ids replaced, the third member's level and faction of its slot).
    const RETAIL_JOIN_CARD: &str = concat!(
        "01",
        "f8016464",
        "1104",
        "df02016464",
        "1000",
        "00",
        "97646410",
        "0001",
        "8401",
        "e0",
        "05c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1",
        "03416e6e",
        "011b0331000018",
        "0000",
        "05c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2",
        "03426f62",
        "001a0028180318",
        "0000",
        "89",
        "05c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3",
        "03436964",
        "00170306100110",
        "0000",
        "a1a2a3a4a5a6a7a8a9aaabacadaeafb0",
        "03",
        "ffff",
    );

    #[test]
    fn a_retail_group_card_reads_and_writes_back() {
        let bytes = hex(RETAIL_JOIN_CARD);
        let mut reader = Reader::new(&bytes);
        let state = GroupDataState::read(&mut reader).expect("reads");
        reader.finish().expect("whole body");
        assert_eq!(state.members[0].flags, Some([0x11, 0x04]));
        assert_eq!(state.members[1].role, Some(2));
        assert_eq!(state.members[2].health, Some(FULL_PERCENT));
        assert_eq!(
            state.members[2]
                .card
                .as_ref()
                .map(|card| card.name.as_str()),
            Some("Cid")
        );
        assert_eq!(state.indexes[ICON_INDEX], Some(NO_GROUP_INDEX));
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        assert_eq!(writer.finish(), bytes);
    }

    #[test]
    fn retail_health_and_flag_changes_read_and_write_back() {
        // Raid session changes: member 2 health and mana, member 4 health and mana; member 3
        // health, member 3 flags (dead) and member 4 health.
        for body in ["01808083635218611c", "018080a0000918005d"] {
            let bytes = hex(body);
            let mut reader = Reader::new(&bytes);
            let state = GroupDataState::read(&mut reader).expect("reads");
            reader.finish().expect("whole body");
            let mut writer = Writer::new();
            state.write(&mut writer).expect("writes");
            assert_eq!(writer.finish(), bytes, "{body}");
        }
    }

    /// Retail `raid_group_influence_race` 1776.919 s: member slot 2 (slot byte `04`) with its
    /// relative position (child 0) and its ping (child 6), 0.684 s after the player's 2407 of
    /// 1776.235 s (`0245e7c8a44449337342240c1e00`).
    const RETAIL_PING_BODY: &str = "0441ba4f7c0245e7c8a44449337342240c1e000d";
    /// The same body without the position child, which this server does not send: child byte
    /// `40` (child 6 only) and the retail ping child.
    const RETAIL_PING_CHILD_BODY: &str = "04400245e7c8a44449337342240c1e000d";

    #[test]
    fn a_retail_member_ping_reads_and_writes_back() {
        let bytes = hex(RETAIL_PING_CHILD_BODY);
        let mut reader = Reader::new(&bytes);
        let state = GroupDataState::read(&mut reader).expect("reads");
        reader.finish().expect("whole body");
        let ping = state.places[1].ping.expect("slot 2 ping");
        assert_eq!(ping.count, 13);
        assert_eq!(ping.data.kind, 2);
        assert!(!ping.data.shout);
        assert_eq!(
            ping.data.position(),
            [
                f32::from_be_bytes([0x45, 0xe7, 0xc8, 0xa4]),
                f32::from_be_bytes([0x44, 0x49, 0x33, 0x73]),
                f32::from_be_bytes([0x42, 0x24, 0x0c, 0x1e]),
            ]
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        assert_eq!(writer.finish(), bytes);
        assert!(
            RETAIL_PING_BODY.ends_with(&RETAIL_PING_CHILD_BODY[4..]),
            "the ping child is the retail one"
        );
        let next = ping.next(PingData::default());
        assert_eq!((next.data, next.count), (PingData::default(), 14));
        let last = GroupMemberPing {
            count: u8::MAX,
            ..ping
        };
        assert_eq!(last.next(ping.data).count, 0, "the count byte wraps");
    }

    #[test]
    fn a_retail_member_place_with_its_ping_reads_and_writes_back() {
        /// The relative place of [`RETAIL_PING_BODY`].
        const RETAIL_RELATIVE: [u8; POS3_LEN] = [0xba, 0x4f, 0x7c];
        let bytes = hex(RETAIL_PING_BODY);
        let mut reader = Reader::new(&bytes);
        let state = GroupDataState::read(&mut reader).expect("reads");
        reader.finish().expect("whole body");
        assert_eq!(
            state.places[1].place,
            GroupPlace {
                relative: Some(RETAIL_RELATIVE),
                absolute: None,
            }
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        assert_eq!(writer.finish(), bytes);
    }

    /// A test place in metres.
    fn test_position(x: f32, y: f32) -> InputPosition {
        /// A test height in metres.
        const HEIGHT_M: f32 = 30.0;
        InputPosition::from_metres(x, y, HEIGHT_M).expect("finite")
    }

    #[test]
    fn a_place_keeps_its_absolute_part_while_in_reach() {
        /// Metres of a step in reach of the absolute part.
        const NEAR_M: f32 = 1.0;
        /// Metres of a step out of reach of the absolute part.
        const FAR_M: f32 = 3.0;
        let start = test_position(100.0, 200.0);
        let first = GroupPlace::default().moved_to(start);
        let zero = [0x7f; POS3_LEN];
        assert_eq!(
            first,
            GroupPlace {
                relative: Some(zero),
                absolute: Some(start),
            }
        );
        let near = test_position(100.0 + NEAR_M, 200.0);
        let walked = first.moved_to(near);
        assert_eq!(walked.absolute, Some(start), "the same absolute part");
        assert_eq!(walked.relative, Some([0xbf, 0x7f, 0x7f]));
        let change = walked.change_from(first);
        assert_eq!(change.absolute, None, "the relative part alone");
        assert_eq!(change.relative, walked.relative);
        let far = test_position(100.0 + FAR_M, 200.0);
        let jumped = walked.moved_to(far);
        assert_eq!(jumped.absolute, Some(far), "a new absolute part");
        assert_eq!(jumped.relative, Some(zero));
        assert_eq!(jumped.change_from(walked), jumped, "both parts together");
        assert_eq!(walked.change_from(walked), GroupPlace::default());
    }

    #[test]
    fn group_offsets_keep_their_signed_steps_and_height_rounding() {
        let start = InputPosition {
            x: 0.0,
            y: 0.0,
            z_raw: 39_552,
        };
        let first = GroupPlace::default().moved_to(start);
        // The two raw heights straddle a rounding boundary for the ALC decoder.
        let moved = first.moved_to(InputPosition {
            x: -1.99,
            y: 1.99,
            z_raw: 39_659,
        });
        assert_eq!(moved.absolute, Some(start));
        assert_eq!(moved.relative, Some([0x00, 0xfe, 0xf1]));
    }

    #[test]
    fn member_places_round_trip_and_the_leader_places_stay_unsized() {
        let member = |id: u8| GroupMemberView {
            character: [id; RAW_ID_LEN],
            name: format!("M{id}"),
            icon: PlayerIconData::default(),
            role: ROLE_NONE,
            health: FULL_PERCENT,
            mana: FULL_PERCENT,
            connected: true,
            dead: false,
            leader: id == 1,
            raid_leader: false,
            raid_assistant: false,
            faction: 0,
            level: 5,
        };
        let first = GroupPlace::default().moved_to(test_position(10.0, 20.0));
        let second = GroupPlace::default().moved_to(test_position(-30.0, 40.0));
        let state = GroupDataState::whole([9; RAW_ID_LEN], &[member(1), member(2)]).with_places(
            |character| {
                if character == [1; RAW_ID_LEN] {
                    first
                } else {
                    second
                }
            },
        );
        assert_eq!(state.places[0].place, first);
        assert_eq!(state.places[1].place, second);
        assert_eq!(
            state.places[2].place,
            GroupPlace::default(),
            "no member, no place"
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        let bytes = writer.finish();
        let mut reader = Reader::new(&bytes);
        assert_eq!(GroupDataState::read(&mut reader).expect("reads"), state);
        reader.finish().expect("whole body");
        // Slot 0 (slot byte 01) with child 0 or child 1 alone: the leader's places.
        for body in ["0101", "0102"] {
            let bytes = hex(body);
            assert!(
                matches!(
                    GroupDataState::read(&mut Reader::new(&bytes)),
                    Err(MessageError::Unsized { .. })
                ),
                "{body}"
            );
        }
    }

    #[test]
    fn a_change_carries_only_the_children_that_changed() {
        let member = GroupMemberView {
            character: [1; RAW_ID_LEN],
            name: "M1".to_owned(),
            icon: PlayerIconData::default(),
            role: ROLE_NONE,
            health: FULL_PERCENT,
            mana: FULL_PERCENT,
            connected: true,
            dead: false,
            leader: true,
            raid_leader: false,
            raid_assistant: false,
            faction: 0,
            level: 5,
        };
        let start = test_position(10.0, 20.0);
        let place = GroupPlace::default().moved_to(start);
        let sent = GroupDataState::whole([9; RAW_ID_LEN], std::slice::from_ref(&member))
            .with_places(|_| place);
        assert_eq!(sent.change_from(&sent), None, "nothing changed");
        let walked = place.moved_to(test_position(10.5, 20.0));
        let now = GroupDataState::whole(
            [9; RAW_ID_LEN],
            &[GroupMemberView {
                health: FULL_PERCENT / 2,
                ..member
            }],
        )
        .with_places(|_| walked);
        let change = now.change_from(&sent).expect("a change");
        let mut expected = GroupDataState::default();
        expected.members[0].health = Some(FULL_PERCENT / 2);
        expected.places[0].place.relative = walked.relative;
        assert_eq!(change, expected);
    }

    #[test]
    fn pings_go_to_the_member_slots_in_order() {
        let member = GroupMemberView {
            character: [1; RAW_ID_LEN],
            name: "M1".to_owned(),
            icon: PlayerIconData::default(),
            role: ROLE_NONE,
            health: FULL_PERCENT,
            mana: FULL_PERCENT,
            connected: true,
            dead: false,
            leader: true,
            raid_leader: false,
            raid_assistant: false,
            faction: 0,
            level: 5,
        };
        let ping = GroupMemberPing {
            data: PingData {
                kind: 2,
                ..PingData::default()
            },
            count: 1,
        };
        let target = GroupMemberPingTarget::default().next(0x0102_0304_0506_0708);
        let pings = GroupMemberPings {
            ping,
            target: Some(target),
        };
        let state = GroupDataState::whole([9; RAW_ID_LEN], &[member])
            .with_pings(&[Some(pings), Some(pings)]);
        assert_eq!(state.places[0].ping, Some(ping));
        assert_eq!(state.places[0].ping_target, Some(target));
        assert_eq!(target.count, 1, "the first ping target counts one");
        assert_eq!(state.places[1].ping, None, "no member, no ping");
        assert_eq!(
            state.places[1].ping_target, None,
            "no member, no ping target"
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        let bytes = writer.finish();
        let mut reader = Reader::new(&bytes);
        assert_eq!(GroupDataState::read(&mut reader).expect("reads"), state);
        reader.finish().expect("whole body");
    }

    #[test]
    fn a_whole_state_sets_every_block_and_clears_the_empty_ones() {
        let member = |id: u8, leader: bool| GroupMemberView {
            character: [id; RAW_ID_LEN],
            name: format!("M{id}"),
            icon: PlayerIconData::default(),
            role: if leader {
                ROLE_NONE
            } else {
                *CHOOSABLE_ROLES.end()
            },
            health: FULL_PERCENT,
            mana: FULL_PERCENT,
            connected: true,
            dead: false,
            leader,
            raid_leader: false,
            raid_assistant: false,
            faction: 0,
            level: 5,
        };
        let group = [9; RAW_ID_LEN];
        let raid_assistant = GroupMemberView {
            raid_assistant: true,
            ..member(3, false)
        };
        let raid_leader = GroupMemberView {
            raid_leader: true,
            ..member(4, false)
        };
        let state = GroupDataState::whole(group, &[member(1, true), member(2, false)]);
        let raid = GroupDataState::whole(group, &[raid_leader, raid_assistant]);
        assert_eq!(
            raid.members[0].flags,
            Some([FLAG_CONNECTED | FLAG_RAID_LEADER, 0])
        );
        assert_eq!(
            raid.members[1].flags,
            Some([FLAG_CONNECTED | FLAG_RAID_ASSISTANT, 0])
        );
        assert_eq!(
            state.members[0].flags,
            Some([FLAG_CONNECTED | FLAG_LEADER, 0])
        );
        assert_eq!(state.members[1].flags, Some([FLAG_CONNECTED, 0]));
        assert_eq!(state.members[0].role, Some(ROLE_NONE));
        assert_eq!(state.members[1].role, Some(*CHOOSABLE_ROLES.end()));
        assert_eq!(state.members[2].role, None, "an empty block sends no role");
        assert_eq!(state.members[2].flags, Some([0, 0]));
        assert_eq!(state.members[2].card, Some(GroupMemberCard::default()));
        assert_eq!(state.places[1].level, Some(5));
        assert_eq!(state.places[2], GroupMemberPlace::default());
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        let bytes = writer.finish();
        let mut reader = Reader::new(&bytes);
        assert_eq!(GroupDataState::read(&mut reader).expect("reads"), state);
        reader.finish().expect("whole body");
        let members = group_entity_members(group, state, true);
        assert_eq!(members.len(), 2);
        assert_eq!(members[1].component, GROUP_CARD_COMPONENT);
    }
}
