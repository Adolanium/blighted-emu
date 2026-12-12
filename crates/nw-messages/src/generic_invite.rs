// SPDX-License-Identifier: AGPL-3.0-or-later
//! Generic invites: one player asks another to an activity of `GenericInvites`
//! (`javelindata_genericinvites`: duel, trade, musical performance, shard), the other accepts or
//! declines (economy note `local-data/scratch-work/run15/economy/REPORT.md`, section 4).
//!
//! | Call | Answer |
//! |---|---|
//! | 3404 `PlayerGenericInviteComponentServerFacet_RequestSendNewInvite` (activity, forward type, target character) | the invite in the state of both players, or 2454 |
//! | 3406 `PlayerGenericInviteComponentServerFacet_RequestReplyToInvite` (accept) | the activity (a trade: 2652 to both), or 2454 |
//!
//! 2454 `PlayerGenericInviteComponentClientFacet_OnInviteFailed` carries the activity and a
//! reason. The invite itself is `Javelin::PlayerGenericInviteReplicatedState` (type 3408,
//! own player component 58): slot 0 `m_inviteId`; slot 1 `m_activityCrc`, `m_forwardType`,
//! `m_inviteParticipants` and `m_expiryTimePoint` (`FUN_1433a9ab0`). 214 states of four
//! `trading_between_players` captures read with this layout; retail sends slot 1 whole.

use crate::combat::{read_string, write_string};
use crate::facet::FacetHeader;
use crate::p2p_trade::PLAYER_REF_KIND;
use crate::slots::{read_children, read_slot_byte, write_children, write_known_children};
use crate::social::SOCIAL_CHILD;
use crate::wire::{MessageError, RAW_ID_LEN, Reader, Writer};

/// `PlayerGenericInviteComponentServerFacet_RequestSendNewInvite`.
pub const SEND_NEW_INVITE_TYPE_INDEX: u64 = 3404;
/// `PlayerGenericInviteComponentServerFacet_RequestReplyToInvite`.
pub const REPLY_TO_INVITE_TYPE_INDEX: u64 = 3406;
/// `PlayerGenericInviteComponentServerFacet_SyncDisabledOptions` (Observed: reader
/// `FUN_143387fc0`: a prefix-coded count of at most [`MAX_SYNCED_OPTIONS`], then that many
/// big-endian `u32` activity keys; the client sends it from `OnEnable` (`FUN_1433bb670`) with the
/// activities whose invite option is off, and none when all are on).
pub const SYNC_DISABLED_OPTIONS_TYPE_INDEX: u64 = 227;
/// `PlayerGenericInviteComponentServerFacet_OnOptionChanged` (Observed: reader
/// `FUN_143388a80`: a big-endian `u32` activity key and a bool, the option's new value).
pub const OPTION_CHANGED_TYPE_INDEX: u64 = 3407;
/// Most keys of one 227 (`FUN_143387fc0` refuses a count above 8).
pub const MAX_SYNCED_OPTIONS: u64 = 8;
/// `PlayerGenericInviteComponentClientFacet_OnInviteFailed`.
pub const INVITE_FAILED_TYPE_INDEX: u64 = 2454;
/// `Javelin::PlayerGenericInviteReplicatedState`.
pub const GENERIC_INVITE_STATE_TYPE_INDEX: u64 = 3408;
/// The target-id constant of the player's `PlayerGenericInviteComponent` on the social child
/// ([`SOCIAL_CHILD`]): target = (entity ^ child) + constant (Observed: every retail 3404 and 3406
/// of 4 characters, and the retail 2454).
pub const GENERIC_INVITE_COMPONENT: u64 = 0xefcb_7cf5_46b2_7eb6;

/// The header of a generic invite call or push of the player of entity number `entity_number`.
pub fn invite_header(entity_number: u64) -> FacetHeader {
    FacetHeader::of_child(GENERIC_INVITE_COMPONENT, SOCIAL_CHILD, entity_number)
}
/// The own player component of the invite state (Observed: member key 58).
pub const GENERIC_INVITE_STATE_KEY: u64 = 58;
/// The platform `u32` of a participant without platform data (as `PlayerDataView`).
pub const NO_PLATFORM: u32 = u32::MAX;

/// The reasons of 2454: `eGenericInviteEnd` (Observed: `FUN_1433be9f0` registers each name
/// with a value function that returns its number). Retail sent 1 to an accept that failed, 6 to an inviter about one
/// second after its invite, and 5 once (`trading_between_players_2` and `_3`).
pub mod end {
    /// `eGenericInviteEnd_Success`.
    pub const SUCCESS: u32 = 0;
    /// `eGenericInviteEnd_Eligibility_Failed`.
    pub const ELIGIBILITY_FAILED: u32 = 1;
    /// `eGenericInviteEnd_System_Error`.
    pub const SYSTEM_ERROR: u32 = 2;
    /// `eGenericInviteEnd_Cancelled`.
    pub const CANCELLED: u32 = 3;
    /// `eGenericInviteEnd_Participant_Blocked`.
    pub const PARTICIPANT_BLOCKED: u32 = 4;
    /// `eGenericInviteEnd_Participant_FastTravel_Channeling`.
    pub const PARTICIPANT_FAST_TRAVEL_CHANNELING: u32 = 5;
    /// `eGenericInviteEnd_Insufficient_Participants`.
    pub const INSUFFICIENT_PARTICIPANTS: u32 = 6;
}

const FIELD: &str = "generic invite";
/// The invite state has two slots.
const SLOTS: u8 = 2;
const SLOT_0: u8 = 0b01;
const SLOT_1: u8 = 0b10;
/// Slot 0 has `m_inviteId`.
const SLOT_0_CHILDREN: u8 = 1;
const INVITE_ID_CHILD: u16 = 1;
/// Slot 1 has the four other fields; retail sends all four.
const SLOT_1_CHILDREN: u8 = 4;
const ALL_DETAILS: u16 = 0b1111;
/// Most participants a state carries (retail: one, the inviter).
const MAX_PARTICIPANTS: u64 = 64;

/// One generic invite call of the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteCall {
    /// 3404: invite a character.
    Send {
        /// The header (the player's `PlayerGenericInviteComponent`).
        header: FacetHeader,
        /// The CRC-32 of the lowercase activity (`trade` for a trade).
        activity: u32,
        /// `forwardType` (retail 1).
        forward: u8,
        /// The invited character: its id as dashed lowercase UUID text.
        target: Vec<u8>,
    },
    /// 3406: answer the invite.
    Reply {
        /// The header.
        header: FacetHeader,
        /// Whether it is accepted.
        accept: bool,
    },
    /// 227: the activities whose invites the player turned off, sent once on entering the world.
    SyncDisabledOptions {
        /// The header.
        header: FacetHeader,
        /// The activity keys: the CRC-32 of the lowercase activity, as in [`Self::Send`]
        /// (Observed: the client keys its options by the `GenericInvites` `ActivityCrc`
        /// (`FUN_1445c8af0`), whose values are the CRC-32 of `duel`, `trade` and
        /// `musicalperformance`).
        activities: Vec<u32>,
    },
    /// 3407: the player turned the invites of one activity on or off.
    OptionChanged {
        /// The header.
        header: FacetHeader,
        /// The activity key ([`Self::SyncDisabledOptions`]).
        activity: u32,
        /// Whether invites of the activity are allowed now.
        enabled: bool,
    },
}

impl InviteCall {
    /// Decodes `body` when `type_index` is an invite call; `None` otherwise.
    pub fn decode(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        let read = |reader: &mut Reader<'_>| -> Result<Self, MessageError> {
            let header = FacetHeader::read(reader)?;
            Ok(match type_index {
                SEND_NEW_INVITE_TYPE_INDEX => Self::Send {
                    header,
                    activity: reader.u32()?,
                    forward: reader.u8()?,
                    target: read_string(reader)?,
                },
                SYNC_DISABLED_OPTIONS_TYPE_INDEX => {
                    let count = reader.prefixed()?;
                    if count > MAX_SYNCED_OPTIONS {
                        return Err(MessageError::CountTooLarge {
                            count,
                            limit: MAX_SYNCED_OPTIONS,
                        });
                    }
                    Self::SyncDisabledOptions {
                        header,
                        activities: (0..count).map(|_| reader.u32()).collect::<Result<_, _>>()?,
                    }
                }
                OPTION_CHANGED_TYPE_INDEX => Self::OptionChanged {
                    header,
                    activity: reader.u32()?,
                    enabled: reader.boolean()?,
                },
                _ => Self::Reply {
                    header,
                    accept: reader.boolean()?,
                },
            })
        };
        match type_index {
            SEND_NEW_INVITE_TYPE_INDEX
            | REPLY_TO_INVITE_TYPE_INDEX
            | SYNC_DISABLED_OPTIONS_TYPE_INDEX
            | OPTION_CHANGED_TYPE_INDEX => {
                let mut reader = Reader::new(body);
                Some(read(&mut reader).and_then(|call| {
                    reader.finish()?;
                    Ok(call)
                }))
            }
            _ => None,
        }
    }

    /// The header of the call.
    pub const fn header(&self) -> FacetHeader {
        match self {
            Self::Send { header, .. }
            | Self::Reply { header, .. }
            | Self::SyncDisabledOptions { header, .. }
            | Self::OptionChanged { header, .. } => *header,
        }
    }

    /// The type index of the call.
    pub const fn type_index(&self) -> u64 {
        match self {
            Self::Send { .. } => SEND_NEW_INVITE_TYPE_INDEX,
            Self::Reply { .. } => REPLY_TO_INVITE_TYPE_INDEX,
            Self::SyncDisabledOptions { .. } => SYNC_DISABLED_OPTIONS_TYPE_INDEX,
            Self::OptionChanged { .. } => OPTION_CHANGED_TYPE_INDEX,
        }
    }

    /// The body bytes.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError::CountTooLarge`] for a target text that is too long or more than
    /// [`MAX_SYNCED_OPTIONS`] activities.
    pub fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        match self {
            Self::Send {
                header,
                activity,
                forward,
                target,
            } => {
                header.write(&mut writer);
                writer.u32(*activity).u8(*forward);
                write_string(&mut writer, target)?;
            }
            Self::Reply { header, accept } => {
                header.write(&mut writer);
                writer.boolean(*accept);
            }
            Self::SyncDisabledOptions { header, activities } => {
                header.write(&mut writer);
                let count = activities.len() as u64;
                if count > MAX_SYNCED_OPTIONS {
                    return Err(MessageError::CountTooLarge {
                        count,
                        limit: MAX_SYNCED_OPTIONS,
                    });
                }
                writer.prefixed(count)?;
                for activity in activities {
                    writer.u32(*activity);
                }
            }
            Self::OptionChanged {
                header,
                activity,
                enabled,
            } => {
                header.write(&mut writer);
                writer.u32(*activity).boolean(*enabled);
            }
        }
        Ok(writer.finish())
    }
}

/// 2454: an invite failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InviteFailedMsg {
    /// The header (the player's `PlayerGenericInviteComponent`).
    pub header: FacetHeader,
    /// The CRC-32 of the lowercase activity.
    pub activity: u32,
    /// The reason ([`end`]).
    pub reason: u32,
}

impl InviteFailedMsg {
    /// The body bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::new();
        self.header.write(&mut writer);
        writer.u32(self.activity).u32(self.reason);
        writer.finish()
    }

    /// Decodes `body` when `type_index` is 2454; `None` otherwise.
    pub fn decode(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        if type_index != INVITE_FAILED_TYPE_INDEX {
            return None;
        }
        let mut reader = Reader::new(body);
        let read = |reader: &mut Reader<'_>| -> Result<Self, MessageError> {
            Ok(Self {
                header: FacetHeader::read(reader)?,
                activity: reader.u32()?,
                reason: reader.u32()?,
            })
        };
        Some(read(&mut reader).and_then(|message| {
            reader.finish()?;
            Ok(message)
        }))
    }
}

/// One participant of an invite: the inviter on both players' states (retail).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteParticipant {
    /// The character id.
    pub character: [u8; RAW_ID_LEN],
    /// The platform (retail 1 with a 17-digit platform id; [`NO_PLATFORM`] without one).
    pub platform: u32,
    /// The platform id text.
    pub platform_id: Vec<u8>,
}

/// `m_expiryTimePoint`: ten bytes, a `u16` (0 in every retail state, meaning Unknown) and the
/// time in nanoseconds since 2000-01-01 (retail: the invite plus `DurationSec`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InviteExpiry {
    /// The leading `u16`.
    pub word: u16,
    /// Nanoseconds since 2000-01-01; 0 for none.
    pub since_2000_ns: u64,
}

/// Slot 1 of the invite state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InviteDetails {
    /// `m_activityCrc`; 0 for none.
    pub activity: u32,
    /// `m_forwardType`.
    pub forward: u8,
    /// `m_inviteParticipants`.
    pub participants: Vec<InviteParticipant>,
    /// `m_expiryTimePoint`.
    pub expiry: InviteExpiry,
}

/// `Javelin::PlayerGenericInviteReplicatedState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GenericInviteState {
    /// `m_inviteId`; all zero for none.
    pub invite_id: Option<[u8; RAW_ID_LEN]>,
    /// The other fields.
    pub details: Option<InviteDetails>,
}

impl GenericInviteState {
    /// The state retail sends when an invite ends: every field zero.
    pub fn cleared() -> Self {
        Self {
            invite_id: Some([0; RAW_ID_LEN]),
            details: Some(InviteDetails::default()),
        }
    }

    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early, a slot or child is not one retail
    /// sends, or a list is too long.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let slots = read_slot_byte(reader, FIELD, SLOTS)?;
        let mut state = Self::default();
        if slots & SLOT_0 != 0 {
            read_children(reader, FIELD, SLOT_0_CHILDREN, |reader, _| {
                state.invite_id = Some(reader.raw_id()?);
                Ok(())
            })?;
        }
        if slots & SLOT_1 != 0 {
            let mut details = InviteDetails::default();
            let children = read_children(reader, FIELD, SLOT_1_CHILDREN, |reader, child| {
                match child {
                    0 => details.activity = reader.u32()?,
                    1 => details.forward = reader.u8()?,
                    2 => details.participants = read_participants(reader)?,
                    _ => {
                        details.expiry = InviteExpiry {
                            word: reader.u16()?,
                            since_2000_ns: reader.u64()?,
                        };
                    }
                }
                Ok(())
            })?;
            if children != ALL_DETAILS {
                return Err(MessageError::Unsized {
                    field: FIELD,
                    // A slot 1 without every field: no retail state has one.
                    byte: u8::try_from(children).unwrap_or(u8::MAX),
                });
            }
            state.details = Some(details);
        }
        Ok(state)
    }

    /// Writes the state for the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError::CountTooLarge`] for a platform id that is too long.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        let slots = if self.invite_id.is_some() { SLOT_0 } else { 0 }
            | if self.details.is_some() { SLOT_1 } else { 0 };
        writer.u8(slots);
        if let Some(id) = self.invite_id {
            write_known_children(writer, INVITE_ID_CHILD, SLOT_0_CHILDREN, |writer, _| {
                writer.bytes(&id);
            });
        }
        let Some(details) = &self.details else {
            return Ok(());
        };
        write_children(writer, ALL_DETAILS, SLOT_1_CHILDREN, |writer, child| {
            match child {
                0 => {
                    writer.u32(details.activity);
                }
                1 => {
                    writer.u8(details.forward);
                }
                2 => {
                    // A `usize` count fits 64 bits.
                    writer.wide_prefixed(details.participants.len() as u64);
                    for participant in &details.participants {
                        writer
                            .u8(PLAYER_REF_KIND)
                            .bytes(&participant.character)
                            .u32(participant.platform);
                        write_string(writer, &participant.platform_id)?;
                    }
                }
                _ => {
                    writer
                        .u16(details.expiry.word)
                        .u64(details.expiry.since_2000_ns);
                }
            }
            Ok(())
        })
    }
}

fn read_participants(reader: &mut Reader<'_>) -> Result<Vec<InviteParticipant>, MessageError> {
    let count = reader.wide_prefixed()?;
    if count > MAX_PARTICIPANTS {
        return Err(MessageError::CountTooLarge {
            count,
            limit: MAX_PARTICIPANTS,
        });
    }
    (0..count)
        .map(|_| {
            let kind = reader.u8()?;
            if kind != PLAYER_REF_KIND {
                return Err(MessageError::Unsized {
                    field: FIELD,
                    byte: kind,
                });
            }
            Ok(InviteParticipant {
                character: reader.raw_id()?,
                platform: reader.u32()?,
                platform_id: read_string(reader)?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::hex_bytes;

    /// The retail forms with made-up ids: a trade invite (3404: `trade`, forward type 1, the
    /// target as UUID text), an accept (3406) and a failure (2454, reason 6).
    const SEND: &str = "0a9c297a95dfb3fa2896c8c14210296e7e1a43660124\
        31313131313131312d323232322d333333332d343434342d353535353535353535353535";
    const ACCEPT: &str = "0a9c297a95dfb3fa2896c8c14210296e01";
    const FAILED: &str = "0a9c297a95dfb3fa2896c8c14210296e7e1a436600000006";
    /// A retail-form invite state (slot 0 and 1, one participant with a 17-digit platform id,
    /// the expiry ten seconds after the invite) and the cleared state, both with made-up ids.
    const INVITE_STATE: &str = "030111111111111111111111111111111111\
        0f7e1a4366010105222222222222222222222222222222220000000111\
        3730303030303030303030303030303031\
        00000b96fdb35049d83a";
    const CLEARED_STATE: &str = "030100000000000000000000000000000000\
        0f00000000000000000000000000000000";

    #[test]
    fn retail_calls_read_and_write_back() {
        for (type_index, hex) in [
            (SEND_NEW_INVITE_TYPE_INDEX, SEND),
            (REPLY_TO_INVITE_TYPE_INDEX, ACCEPT),
        ] {
            let call = InviteCall::decode(type_index, &hex_bytes(hex))
                .expect("a call")
                .expect("decodes");
            assert_eq!(call.type_index(), type_index);
            assert_eq!(call.encode().expect("encode"), hex_bytes(hex));
        }
        let Some(Ok(InviteCall::Send {
            activity, target, ..
        })) = InviteCall::decode(SEND_NEW_INVITE_TYPE_INDEX, &hex_bytes(SEND))
        else {
            panic!("send");
        };
        assert_eq!(activity, 0x7e1a_4366, "the CRC-32 of `trade`");
        assert_eq!(target, b"11111111-2222-3333-4444-555555555555");
        let failed = InviteFailedMsg::decode(INVITE_FAILED_TYPE_INDEX, &hex_bytes(FAILED))
            .expect("a failure")
            .expect("decodes");
        assert_eq!(failed.reason, end::INSUFFICIENT_PARTICIPANTS);
        assert_eq!(failed.encode(), hex_bytes(FAILED));
        assert_eq!(
            failed
                .header
                .target
                .wrapping_sub(failed.header.entity ^ SOCIAL_CHILD),
            GENERIC_INVITE_COMPONENT
        );
    }

    #[test]
    fn every_retail_invite_target_is_on_the_social_child() {
        // (entity, target) of the 3404 and 3406 headers of 4 retail characters.
        const RETAIL: [(u64, u64); 4] = [
            (0x2896_c8c1_4210_296e, 0x0a9c_297a_95df_b3fa),
            (0xe34e_14f3_44a9_74cc, 0xc0d3_edac_9046_e79c),
            (0x5ad5_e1c8_869e_39e2, 0x585f_0281_d255_a47e),
            (0x219a_51bc_68d6_5b64, 0x03a7_b2ed_ac9d_c604),
        ];
        for (entity, target) in RETAIL {
            assert_eq!(
                (entity ^ SOCIAL_CHILD).wrapping_add(GENERIC_INVITE_COMPONENT),
                target,
                "{entity:#x}"
            );
        }
        let header = invite_header(1);
        assert_eq!(
            header.target,
            (header.entity ^ SOCIAL_CHILD).wrapping_add(GENERIC_INVITE_COMPONENT)
        );
    }

    #[test]
    fn retail_states_read_and_write_back() {
        for (hex, expected_participants) in [(INVITE_STATE, 1), (CLEARED_STATE, 0)] {
            let bytes = hex_bytes(hex);
            let mut reader = Reader::new(&bytes);
            let state = GenericInviteState::read(&mut reader).expect("read");
            assert!(reader.is_empty());
            let details = state.details.clone().expect("slot 1");
            assert_eq!(details.participants.len(), expected_participants);
            let mut writer = Writer::new();
            state.write(&mut writer).expect("write");
            assert_eq!(writer.finish(), bytes);
        }
        let mut writer = Writer::new();
        GenericInviteState::cleared()
            .write(&mut writer)
            .expect("write");
        assert_eq!(writer.finish(), hex_bytes(CLEARED_STATE));
    }

    #[test]
    fn the_id_alone_is_slot_0() {
        let state = GenericInviteState {
            invite_id: Some([7; RAW_ID_LEN]),
            details: None,
        };
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        let bytes = writer.finish();
        assert_eq!(&bytes[..2], &[SLOT_0, 0x01]);
        assert_eq!(
            GenericInviteState::read(&mut Reader::new(&bytes)).expect("read"),
            state
        );
    }

    #[test]
    fn option_calls_read_and_write_back() {
        /// A 227 with the duel and trade keys and a 3407 that turns trade back on (made-up
        /// header; the layouts of the client's readers).
        const SYNC: &str = "0a9c297a95dfb3fa2896c8c14210296e029bb4a7627e1a4366";
        const CHANGED: &str = "0a9c297a95dfb3fa2896c8c14210296e7e1a436601";
        let Some(Ok(InviteCall::SyncDisabledOptions { activities, .. })) =
            InviteCall::decode(SYNC_DISABLED_OPTIONS_TYPE_INDEX, &hex_bytes(SYNC))
        else {
            panic!("sync");
        };
        assert_eq!(activities, [0x9bb4_a762, 0x7e1a_4366], "duel and trade");
        let Some(Ok(InviteCall::OptionChanged {
            activity, enabled, ..
        })) = InviteCall::decode(OPTION_CHANGED_TYPE_INDEX, &hex_bytes(CHANGED))
        else {
            panic!("changed");
        };
        assert_eq!((activity, enabled), (0x7e1a_4366, true));
        for (type_index, hex) in [
            (SYNC_DISABLED_OPTIONS_TYPE_INDEX, SYNC),
            (OPTION_CHANGED_TYPE_INDEX, CHANGED),
        ] {
            let call = InviteCall::decode(type_index, &hex_bytes(hex))
                .expect("a call")
                .expect("decodes");
            assert_eq!(call.encode().expect("encode"), hex_bytes(hex));
        }
        let mut too_many = hex_bytes(SYNC);
        too_many[RAW_ID_LEN] = 9;
        assert!(matches!(
            InviteCall::decode(SYNC_DISABLED_OPTIONS_TYPE_INDEX, &too_many),
            Some(Err(MessageError::CountTooLarge { .. }))
        ));
    }

    #[test]
    fn other_types_are_not_invite_calls() {
        assert!(InviteCall::decode(SEND_NEW_INVITE_TYPE_INDEX + 1, &[]).is_none());
        assert!(InviteFailedMsg::decode(INVITE_FAILED_TYPE_INDEX + 1, &[]).is_none());
    }
}
