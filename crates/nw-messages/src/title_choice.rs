// SPDX-License-Identifier: AGPL-3.0-or-later
//! The title a player shows (progression note, section 10): the client asks to show one with
//! 2474 `SocialComponentServerFacet_RequestSetTitle` (the facet header and the title, the CRC-32
//! of its lowercase `TitleID`; 0 shows none), and the server sends no facet answer: the title
//! goes out in the player's `MB::SocialReplicatedState` (type 4176, player component 55), slot
//! 0 child 0, a big-endian `u32` (Observed, Hive_Social: each of 4 calls was followed 50 ms
//! later by an own 4176 change `01 01` and the title). The pronoun type (4751) and the
//! chatting state (2507) take the same way.

use crate::facet::FacetHeader;
use crate::payload::MemberState;
use crate::social::states::SocialState;
use crate::wire::{MessageError, Reader, Writer};

/// `SocialComponentServerFacet_RequestSetTitle`.
pub const SET_TITLE_TYPE_INDEX: u64 = 2474;
/// Type index of `MB::SocialReplicatedState`.
pub const SOCIAL_TYPE_INDEX: u64 = 4176;
/// The player component of the social state.
pub const SOCIAL_COMPONENT: u64 = 55;

/// 2474: show a title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetTitleRequest {
    /// The header (the player's `SocialComponent`).
    pub header: FacetHeader,
    /// The title; 0 for none.
    pub title: u32,
}

impl SetTitleRequest {
    /// Decodes `body` when `type_index` is 2474; `None` otherwise.
    pub fn decode(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        if type_index != SET_TITLE_TYPE_INDEX {
            return None;
        }
        let mut reader = Reader::new(body);
        let read = |reader: &mut Reader<'_>| -> Result<Self, MessageError> {
            Ok(Self {
                header: FacetHeader::read(reader)?,
                title: reader.u32()?,
            })
        };
        Some(read(&mut reader).and_then(|request| {
            reader.finish()?;
            Ok(request)
        }))
    }

    /// The body bytes, as the client sends them.
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::new();
        self.header.write(&mut writer);
        writer.u32(self.title).finish()
    }
}

/// 4751 `SocialComponentServerFacet_RequestSetPronounType`: the facet header and the pronoun
/// type, one byte (Observed, one retail call: 16 header bytes and `00`). The server sends no
/// facet answer; the pronoun is slot 0 child 1 of the social state (4176), which retail sends
/// with the title in the first state of each player.
pub const SET_PRONOUN_TYPE_INDEX: u64 = 4751;
/// The pronoun types of the client's `ePronounType` (retail player data holds 0, 1 and 2).
pub const PRONOUN_TYPE_COUNT: u8 = 3;

/// 4751: choose a pronoun type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetPronounRequest {
    /// The header (the player's `SocialComponent`).
    pub header: FacetHeader,
    /// The pronoun type.
    pub pronoun: u8,
}

impl SetPronounRequest {
    /// Decodes `body` when `type_index` is 4751; `None` otherwise.
    pub fn decode(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        if type_index != SET_PRONOUN_TYPE_INDEX {
            return None;
        }
        let mut reader = Reader::new(body);
        let read = |reader: &mut Reader<'_>| -> Result<Self, MessageError> {
            Ok(Self {
                header: FacetHeader::read(reader)?,
                pronoun: reader.u8()?,
            })
        };
        Some(read(&mut reader).and_then(|request| {
            reader.finish()?;
            Ok(request)
        }))
    }

    /// The body bytes, as the client sends them.
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::new();
        self.header.write(&mut writer);
        writer.u8(self.pronoun).finish()
    }
}

/// 2507 `SocialComponentServerFacet_RequestSetChattingState`: the facet header and the chat
/// message type the player types in, a big-endian `u32` (Observed, `3v3`: 32 calls, all 1, one
/// about every 2 s while the player types). The server sends no facet answer: the value goes out
/// in slot 0 child 2 of the social state (4176) about 0.13 s later, and back to 0 about 5.15 s
/// after the last call (Observed, `3v3` 409.704 to 615.814 s: six ends 5.149 to 5.168 s after
/// the last call).
pub const SET_CHATTING_STATE_TYPE_INDEX: u64 = 2507;
/// The chatting state of a player that does not type.
pub const NOT_CHATTING: u32 = 0;

/// 2507: the player types in a chat channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetChattingStateRequest {
    /// The header (the player's `SocialComponent`).
    pub header: FacetHeader,
    /// The chat message type it types in.
    pub state: u32,
}

impl SetChattingStateRequest {
    /// Decodes `body` when `type_index` is 2507; `None` otherwise.
    pub fn decode(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        if type_index != SET_CHATTING_STATE_TYPE_INDEX {
            return None;
        }
        let mut reader = Reader::new(body);
        let read = |reader: &mut Reader<'_>| -> Result<Self, MessageError> {
            Ok(Self {
                header: FacetHeader::read(reader)?,
                state: reader.u32()?,
            })
        };
        Some(read(&mut reader).and_then(|request| {
            reader.finish()?;
            Ok(request)
        }))
    }

    /// The body bytes, as the client sends them.
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::new();
        self.header.write(&mut writer);
        writer.u32(self.state).finish()
    }
}

/// The title, the pronoun type and the chatting state a player shows: what the card of a player
/// carries of its social state (Observed, Playthrough part 21: the first social state of each
/// other player held slot 0 children 0 and 1, the title and the pronoun type 0, 1 or 2, and
/// nothing of the owner's lists).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShownSocial {
    /// The title; 0 for none.
    pub title: u32,
    /// The pronoun type.
    pub pronoun: u8,
    /// The chatting state ([`NOT_CHATTING`] when it does not type).
    pub chatting: u32,
    /// The player typed since it came, so the chatting state was set.
    pub chatted: bool,
}

impl ShownSocial {
    /// The social state that shows all of it: the title and the pronoun type, and the chatting
    /// state once the player typed (Observed: 14,192 retail cards of other players held
    /// `chattingStateMessageType` 0; Inferred: a first state that retail sent of a player that
    /// never typed held no chatting state).
    pub fn state(self) -> MemberState {
        MemberState::Social(SocialState {
            title: Some(self.title),
            pronoun: Some(self.pronoun),
            chatting_state: (self.chatting != NOT_CHATTING || self.chatted)
                .then_some(self.chatting),
            ..SocialState::default()
        })
    }

    /// The social state change from `before`: only the children that changed (Observed, `3v3`
    /// 409.840 s: the change after a 2507 held the chatting state alone); `None` when nothing
    /// changed.
    pub fn change_from(self, before: Self) -> Option<MemberState> {
        fn changed<T: PartialEq>(now: T, then: T) -> Option<T> {
            (now != then).then_some(now)
        }
        let state = SocialState {
            title: changed(self.title, before.title),
            pronoun: changed(self.pronoun, before.pronoun),
            chatting_state: changed(self.chatting, before.chatting),
            ..SocialState::default()
        };
        (state != SocialState::default()).then_some(MemberState::Social(state))
    }
}

/// The own social state change that shows pronoun type `pronoun`.
pub fn pronoun_state(pronoun: u8) -> MemberState {
    MemberState::Social(SocialState {
        pronoun: Some(pronoun),
        ..SocialState::default()
    })
}

/// The own social state change that shows chatting state `state` (the retail change after a
/// 2507, and its end).
pub fn chatting_state(state: u32) -> MemberState {
    MemberState::Social(SocialState {
        chatting_state: Some(state),
        ..SocialState::default()
    })
}

/// The own social state change that shows `title` (the retail change after a 2474).
pub fn title_state(title: u32) -> MemberState {
    MemberState::Social(SocialState::with_title(title))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: FacetHeader = FacetHeader {
        target: 0x0102_0304_0506_0708,
        entity: 0x1112_1314_1516_1718,
    };
    /// `PlayerTitle_Stoic`, the first title of Hive_Social's 2474 calls.
    const STOIC: u32 = 0x431d_f4ea;
    /// The retail own 4176 change after it.
    const RETAIL_CHANGE: [u8; 6] = [0x01, 0x01, 0x43, 0x1d, 0xf4, 0xea];

    #[test]
    fn a_set_title_call_reads_and_its_state_is_the_retail_change() {
        let call = SetTitleRequest {
            header: HEADER,
            title: STOIC,
        };
        let body = call.encode();
        assert_eq!(
            SetTitleRequest::decode(SET_TITLE_TYPE_INDEX, &body)
                .expect("a title call")
                .expect("reads"),
            call
        );
        assert!(SetTitleRequest::decode(SET_TITLE_TYPE_INDEX + 1, &body).is_none());
        assert!(matches!(
            SetTitleRequest::decode(SET_TITLE_TYPE_INDEX, &body[..body.len() - 1]),
            Some(Err(_))
        ));
        let state = title_state(STOIC);
        assert_eq!(state.type_index(), SOCIAL_TYPE_INDEX);
        let mut writer = Writer::new();
        let MemberState::Social(social) = state else {
            panic!("a social state: {state:?}");
        };
        social.write(&mut writer).expect("writes");
        assert_eq!(writer.finish(), RETAIL_CHANGE);
    }

    /// The retail 4751 body (Playthrough part 21): the header and pronoun type 0.
    const RETAIL_PRONOUN_CALL: [u8; 17] = [
        0x51, 0x7a, 0x18, 0x01, 0x68, 0xad, 0xa7, 0x9c, 0x22, 0xfa, 0x3d, 0xe2, 0xe3, 0x97, 0x41,
        0xa4, 0x00,
    ];

    #[test]
    fn a_set_pronoun_call_reads_and_writes_the_retail_bytes() {
        let call = SetPronounRequest::decode(SET_PRONOUN_TYPE_INDEX, &RETAIL_PRONOUN_CALL)
            .expect("a pronoun call")
            .expect("reads");
        assert_eq!(call.pronoun, 0);
        assert_eq!(call.encode(), RETAIL_PRONOUN_CALL);
        assert!(SetPronounRequest::decode(SET_TITLE_TYPE_INDEX, &RETAIL_PRONOUN_CALL).is_none());
        let MemberState::Social(state) = pronoun_state(2) else {
            panic!("a social state");
        };
        assert_eq!(state.pronoun, Some(2));
        assert_eq!(state.title, None);
        let shown = ShownSocial {
            title: STOIC,
            pronoun: 1,
            chatting: NOT_CHATTING,
            chatted: false,
        };
        let MemberState::Social(card) = shown.state() else {
            panic!("a social state");
        };
        assert_eq!(
            (card.title, card.pronoun, card.chatting_state),
            (Some(STOIC), Some(1), None)
        );
        let typed = ShownSocial {
            chatted: true,
            ..shown
        };
        let MemberState::Social(card) = typed.state() else {
            panic!("a social state");
        };
        assert_eq!(
            card.chatting_state,
            Some(NOT_CHATTING),
            "a player that typed shows chatting state 0 after it"
        );
    }

    /// The retail 2507 body (`3v3` 409.704 s): the header and chat message type 1.
    const RETAIL_CHATTING_CALL: [u8; 20] = [
        0x96, 0x5f, 0x75, 0x21, 0x0e, 0xc5, 0xa6, 0x8e, 0x67, 0xe7, 0xd2, 0x82, 0x99, 0xff, 0x40,
        0xaa, 0x00, 0x00, 0x00, 0x01,
    ];
    /// The chat message type of every retail 2507.
    const RETAIL_CHATTING: u32 = 1;
    /// The own social change that shows it: slot 0, child 2, the value (the bytes of the change
    /// that the codec read as the chatting state alone, `3v3` 409.840 s).
    const CHATTING_CHANGE: [u8; 6] = [0x01, 0x04, 0x00, 0x00, 0x00, 0x01];

    #[test]
    fn a_chatting_call_reads_the_retail_bytes_and_its_change_holds_the_state_alone() {
        let call =
            SetChattingStateRequest::decode(SET_CHATTING_STATE_TYPE_INDEX, &RETAIL_CHATTING_CALL)
                .expect("a chatting call")
                .expect("reads");
        assert_eq!(call.state, RETAIL_CHATTING);
        assert_eq!(call.encode(), RETAIL_CHATTING_CALL);
        assert!(
            SetChattingStateRequest::decode(SET_TITLE_TYPE_INDEX, &RETAIL_CHATTING_CALL).is_none()
        );
        assert!(matches!(
            SetChattingStateRequest::decode(
                SET_CHATTING_STATE_TYPE_INDEX,
                &RETAIL_CHATTING_CALL[..RETAIL_CHATTING_CALL.len() - 1]
            ),
            Some(Err(_))
        ));
        let MemberState::Social(change) = chatting_state(RETAIL_CHATTING) else {
            panic!("a social state");
        };
        let mut writer = Writer::new();
        change.write(&mut writer).expect("writes");
        assert_eq!(writer.finish(), CHATTING_CHANGE);
        let read = SocialState::read(&mut Reader::new(&CHATTING_CHANGE)).expect("reads");
        assert_eq!(read, change);
    }

    #[test]
    fn a_change_holds_only_what_changed() {
        let quiet = ShownSocial {
            title: STOIC,
            pronoun: 1,
            chatting: NOT_CHATTING,
            chatted: false,
        };
        let typing = ShownSocial {
            chatting: RETAIL_CHATTING,
            ..quiet
        };
        assert_eq!(quiet.change_from(quiet), None);
        assert_eq!(
            typing.change_from(quiet),
            Some(chatting_state(RETAIL_CHATTING))
        );
        assert_eq!(
            quiet.change_from(typing),
            Some(chatting_state(NOT_CHATTING))
        );
        let MemberState::Social(card) = typing.state() else {
            panic!("a social state");
        };
        assert_eq!(card.chatting_state, Some(RETAIL_CHATTING));
    }
}
