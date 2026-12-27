// SPDX-License-Identifier: AGPL-3.0-or-later
//! Three calls on the player's `GroupsComponent` that no other list holds: the leader of a
//! listing invites a player straight into it (3517, answer 3477), and the vote to leave a match: a
//! player starts it (6305, every player gets 6303), the others answer it (6291).

use crate::facet::FacetHeader;
use crate::social::text::{read_text, write_text};
use crate::wire::{MessageError, Reader, Writer};

/// `GroupsComponentServerFacet_RequestAddMemberToGroupFinderGroup`.
pub const ADD_FINDER_MEMBER_TYPE_INDEX: u64 = 3517;
/// The answer to 3517, the header alone (3 of 3, 44 to 46 ms, `CAP-0050` 1793933036983 ms).
pub const ADD_FINDER_MEMBER_SUCCESS_TYPE_INDEX: u64 = 3477;
/// `GroupsComponentClientFacet_OnGroupFinderDeclineApplicationInvite`: the player does not come
/// into the listing. The header and the reason (`CAP-0050` 1793933037034 ms: 7, 51 ms after a 3517).
pub const FINDER_INVITE_DECLINED_TYPE_INDEX: u64 = 5294;
/// The `RequestStartAbandonGameMode` of `socialmenu.luac`.
pub const START_ABANDON_VOTE_TYPE_INDEX: u64 = 6305;
/// The `RequestCastAbandonVote` of `socialscreen.luac`.
pub const CAST_ABANDON_VOTE_TYPE_INDEX: u64 = 6291;
/// A vote to leave the match started: the header, the character id text of the player who started
/// it, and its end on the server clock, 30 s after the start (`CAP-0029` 1794131834611 ms).
pub const ABANDON_VOTE_STARTED_TYPE_INDEX: u64 = 6303;
/// `GroupsComponentClientFacet_OnAbandonGameModeResult`: the header and the result.
pub const ABANDON_RESULT_TYPE_INDEX: u64 = 6304;
/// The result of a vote that closed its match (Inferred: the one value seen, 10.0 s before the
/// match closed, `CAP-0029` 1794131846110 ms).
pub const ABANDON_VOTE_PASSED: u32 = 5;
/// The names of the results of 6304 by number: the client's `eAbandonGameModeResult`, which
/// `OnAbandonGameModeResult` of `socialscreen.luac` compares the result with.
const ABANDON_RESULT_NAMES: [&str; 6] = [
    "InProgress",
    "TooFrequent",
    "AlreadyVoted",
    "NotEnoughVotes",
    "Timeout",
    "VoteSuccess",
];

/// The client's name of the result of a 6304; `None` for a number it has no name for.
pub fn abandon_result_name(result: u32) -> Option<&'static str> {
    let index = usize::try_from(result).ok()?;
    ABANDON_RESULT_NAMES.get(index).copied()
}

/// The three calls, routed through `SocialCall::Groups`.
pub(crate) const CALL_TYPES: [u64; 3] = [
    ADD_FINDER_MEMBER_TYPE_INDEX,
    START_ABANDON_VOTE_TYPE_INDEX,
    CAST_ABANDON_VOTE_TYPE_INDEX,
];

/// One of the three calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupsCall {
    /// 3517: the leader of a listing invites a player into it (the `directInvite` button of
    /// `playerflyouthandler.luac`).
    AddFinderMember {
        /// The header.
        header: FacetHeader,
        /// The player's character id as UUID text.
        character: String,
    },
    /// 6305: a vote to leave the match starts.
    StartAbandonVote {
        /// The header.
        header: FacetHeader,
    },
    /// 6291: the vote of a player.
    CastAbandonVote {
        /// The header.
        header: FacetHeader,
        /// Whether the player wants to leave.
        leave: bool,
    },
}

impl GroupsCall {
    /// Decodes `body` when `type_index` is one of the three calls; `None` otherwise.
    pub fn decode(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        let mut reader = Reader::new(body);
        let read: fn(FacetHeader, &mut Reader<'_>) -> Result<Self, MessageError> = match type_index
        {
            ADD_FINDER_MEMBER_TYPE_INDEX => |header, reader| {
                let character = read_text(reader)?;
                Ok(Self::AddFinderMember { header, character })
            },
            START_ABANDON_VOTE_TYPE_INDEX => |header, _| Ok(Self::StartAbandonVote { header }),
            CAST_ABANDON_VOTE_TYPE_INDEX => |header, reader| {
                let leave = reader.boolean()?;
                Ok(Self::CastAbandonVote { header, leave })
            },
            _ => return None,
        };
        let call = FacetHeader::read(&mut reader).and_then(|header| {
            let call = read(header, &mut reader)?;
            reader.finish()?;
            Ok(call)
        });
        Some(call)
    }

    /// The type index of the call.
    pub const fn type_index(&self) -> u64 {
        match self {
            Self::AddFinderMember { .. } => ADD_FINDER_MEMBER_TYPE_INDEX,
            Self::StartAbandonVote { .. } => START_ABANDON_VOTE_TYPE_INDEX,
            Self::CastAbandonVote { .. } => CAST_ABANDON_VOTE_TYPE_INDEX,
        }
    }

    /// The header of the call.
    pub const fn header(&self) -> FacetHeader {
        match self {
            Self::AddFinderMember { header, .. }
            | Self::StartAbandonVote { header }
            | Self::CastAbandonVote { header, .. } => *header,
        }
    }

    /// The body bytes.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError::CountTooLarge`] for a character id that is too long.
    pub fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        match self {
            Self::AddFinderMember { header, character } => {
                header.write(&mut writer);
                write_text(&mut writer, character)?;
            }
            Self::StartAbandonVote { header } => header.write(&mut writer),
            Self::CastAbandonVote { header, leave } => {
                header.write(&mut writer);
                writer.boolean(*leave);
            }
        }
        Ok(writer.finish())
    }
}

/// The reason in `body` why a player does not come into the listing, when `type_index` is
/// [`FINDER_INVITE_DECLINED_TYPE_INDEX`]; `None` otherwise.
pub fn finder_invite_declined(type_index: u64, body: &[u8]) -> Option<Result<u8, MessageError>> {
    (type_index == FINDER_INVITE_DECLINED_TYPE_INDEX).then(|| {
        let mut reader = Reader::new(body);
        FacetHeader::read(&mut reader)?;
        let reason = reader.u8()?;
        reader.finish()?;
        Ok(reason)
    })
}

/// What the server tells every player of a vote to leave the match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbandonPush {
    /// 6303: a vote started.
    Started {
        /// The character id text of the player who started it.
        starter: String,
        /// Its end, ns on the server clock.
        end_ns: u64,
    },
    /// 6304: the vote ended, or the call was refused ([`ABANDON_VOTE_PASSED`]).
    Result(u32),
}

impl AbandonPush {
    /// The type index of the message.
    pub const fn type_index(&self) -> u64 {
        match self {
            Self::Started { .. } => ABANDON_VOTE_STARTED_TYPE_INDEX,
            Self::Result(_) => ABANDON_RESULT_TYPE_INDEX,
        }
    }

    /// Decodes `body` when `type_index` is one of the two messages; `None` otherwise.
    pub fn decode(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        let mut reader = Reader::new(body);
        let header = FacetHeader::read(&mut reader);
        let push = Self::read(type_index, &mut reader)?;
        Some(header.and(push).and_then(|push| {
            reader.finish()?;
            Ok(push)
        }))
    }

    /// Reads the arguments of the message `type_index`, after its header; `None` for another
    /// type.
    pub(crate) fn read(
        type_index: u64,
        reader: &mut Reader<'_>,
    ) -> Option<Result<Self, MessageError>> {
        Some(match type_index {
            ABANDON_VOTE_STARTED_TYPE_INDEX => read_text(reader).and_then(|starter| {
                let end_ns = reader.u64()?;
                Ok(Self::Started { starter, end_ns })
            }),
            ABANDON_RESULT_TYPE_INDEX => reader.u32().map(Self::Result),
            _ => return None,
        })
    }

    /// Writes the arguments, after the header.
    pub(crate) fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        match self {
            Self::Started { starter, end_ns } => {
                write_text(writer, starter)?;
                writer.u64(*end_ns);
            }
            Self::Result(result) => {
                writer.u32(*result);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gear::tests::hex;
    use crate::social::{SocialCall, SocialPush};

    /// Bytes of a facet header.
    const HEADER_LEN: usize = 16;

    /// The retail forms (`CAP-0050` 1793933036983 ms, `CAP-0029` 1794131834443 ms, `CAP-0092`
    /// 1794131841886 ms) with a made-up header and character.
    #[test]
    fn the_three_calls_read_and_write_back() {
        const HEADER: &str = "0102030405060708090a0b0c0d0e0f10";
        const CHARACTER: &str =
            "2431313131313131312d323232322d333333332d343434342d353535353535353535353535";
        for (type_index, args) in [
            (ADD_FINDER_MEMBER_TYPE_INDEX, CHARACTER),
            (START_ABANDON_VOTE_TYPE_INDEX, ""),
            (CAST_ABANDON_VOTE_TYPE_INDEX, "01"),
        ] {
            let body = hex(&format!("{HEADER}{args}"));
            let call = GroupsCall::decode(type_index, &body)
                .expect("a call")
                .expect("reads");
            assert_eq!(call.type_index(), type_index);
            assert_eq!(
                SocialCall::decode(type_index, &body),
                Some(Ok((call.header(), SocialCall::Groups(call.clone()))))
            );
            assert_eq!(call.encode(), Ok(body));
        }
        assert!(GroupsCall::decode(0, &[]).is_none());
    }

    #[test]
    fn a_declined_invite_reads_its_reason() {
        let body = hex("0102030405060708090a0b0c0d0e0f1007");
        assert_eq!(
            finder_invite_declined(FINDER_INVITE_DECLINED_TYPE_INDEX, &body),
            Some(Ok(7))
        );
        assert!(finder_invite_declined(0, &body).is_none());
    }

    #[test]
    fn the_two_vote_messages_read() {
        let started = hex("0102030405060708090a0b0c0d0e0f100261620bc2bc9d819d3ae7");
        assert_eq!(
            AbandonPush::decode(ABANDON_VOTE_STARTED_TYPE_INDEX, &started),
            Some(Ok(AbandonPush::Started {
                starter: "ab".to_owned(),
                end_ns: 847_447_064_569_527_015,
            }))
        );
        let result = hex("0102030405060708090a0b0c0d0e0f1000000005");
        assert_eq!(
            AbandonPush::decode(ABANDON_RESULT_TYPE_INDEX, &result),
            Some(Ok(AbandonPush::Result(ABANDON_VOTE_PASSED)))
        );
        assert_eq!(
            abandon_result_name(ABANDON_VOTE_PASSED),
            Some("VoteSuccess")
        );
        assert_eq!(abandon_result_name(ABANDON_VOTE_PASSED + 1), None);
        assert!(AbandonPush::decode(0, &[]).is_none());
        for (type_index, body) in [
            (ABANDON_VOTE_STARTED_TYPE_INDEX, started),
            (ABANDON_RESULT_TYPE_INDEX, result),
        ] {
            let (_, push) = SocialPush::decode(type_index, &body)
                .expect("a push")
                .expect("reads");
            assert_eq!(push.type_index(), type_index);
            assert_eq!(push.encode_args(), Ok(body[HEADER_LEN..].to_vec()));
        }
    }
}
