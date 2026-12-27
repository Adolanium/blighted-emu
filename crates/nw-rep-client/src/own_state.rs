// SPDX-License-Identifier: AGPL-3.0-or-later
//! The own states of one connection: each `ALCReplicatedState` (class 11) of the group of
//! interest [`LOCAL_PLAYER_INTEREST`] in a replication bundle (type 8) from the server, read with
//! `nw-messages` only ([`AlcState::slot0_fields`]).
//!
//! Kept-value rule (the wire rule: the client keeps a value until a state sends a new one): a
//! child a state does not send keeps that side's last value. The place is the state's `pos10`,
//! or the last `pos10`, plus its offset ([`AlcState::place`]); a state that sends neither keeps
//! the last place. The state number is the low byte of this state (child 0) and the last high
//! byte (child 25); a state without child 0, or before any child 25, has no number.

use nw_capture::{RawMessage, SERVER_TO_CLIENT};
use nw_messages::alc::Slot1Footing;
use nw_messages::{
    AlcState, Anchor, BodyCodec, BundleMember, InputPosition, LOCAL_PLAYER_INTEREST, LayerChange,
    MemberState, REPLICATED_STATE_BUNDLE_TYPE_INDEX, ReplicatedStateBundle, SLAYER_LAYERS,
    Slot0Fields, SlotRead,
};
use nw_reflect::{Envelope, decode_server_messages};

/// Slot-0 child of the movement flags, `dataBits` (`nw_messages::alc`, its private
/// `DATA_BITS_CHILD`: child 41).
const DATA_BITS_CHILD: usize = 41;
/// The bit of `dataBits` that asks the client to throttle its input (`nw_messages::alc`: bit 5;
/// the client sends 998 `SetInputsThrottled` when it changes, all 27 retail toggles).
pub const THROTTLE_BIT: u8 = 1 << 5;

/// What a side has after one own state, by the kept-value rule.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeptState {
    /// The state number.
    pub number: Option<u16>,
    /// The slayer layers, each child kept on its own.
    pub layers: [LayerChange; SLAYER_LAYERS],
    /// The facing bytes (child 11).
    pub rotation: Option<Vec<u8>>,
    /// The teleport number (child 31).
    pub teleport: Option<u8>,
    /// The place.
    pub place: Option<InputPosition>,
    /// The movement flags (child 41, `dataBits`).
    pub data_bits: Option<u8>,
    /// The height of the feet over the floor, a byte over 0 to 10 m (slot 1, `distGround`).
    pub ground_distance: Option<u8>,
    /// How deep the water at the feet is (slot 1, `waterDepth`: 0 none to 3 deep).
    pub water_depth: Option<u8>,
}

impl KeptState {
    /// Whether the server asks the client to throttle its input ([`THROTTLE_BIT`]); `None`
    /// before any state sent the flags.
    pub fn throttled(&self) -> Option<bool> {
        self.data_bits.map(|bits| bits & THROTTLE_BIT != 0)
    }
}

/// One own state.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnState {
    /// Record number in the ledger.
    pub record: u32,
    /// Unix milliseconds of the record.
    pub time_ms: u64,
    /// What the state sent.
    pub fields: Slot0Fields,
    /// What the side has after it.
    pub kept: KeptState,
}

/// A server message whose own states could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// Record number in the ledger.
    pub record: u32,
    /// Why.
    pub reason: String,
}

/// The own states of a connection, in order, and the messages that did not read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnStates {
    /// The own states.
    pub states: Vec<OwnState>,
    /// The server messages that did not read; their own states, if any, are missing.
    pub unread: Vec<Unread>,
}

/// The last values of one side.
#[derive(Debug, Default)]
struct Kept {
    number_high: Option<u8>,
    anchor: Option<Anchor>,
    state: KeptState,
}

impl Kept {
    /// The side after `alc`, whose slot-0 children are `fields`, whose `dataBits` byte is
    /// `data_bits` when it sends one and whose ground and water are `footing`.
    fn after(
        &mut self,
        alc: &AlcState,
        fields: &Slot0Fields,
        data_bits: Option<u8>,
        footing: Slot1Footing,
    ) -> KeptState {
        self.number_high = fields.number_high.or(self.number_high);
        let state = &mut self.state;
        state.number = fields
            .number_low
            .zip(self.number_high)
            .map(|(low, high)| u16::from_be_bytes([high, low]));
        for (kept, sent) in state.layers.iter_mut().zip(&fields.layers) {
            if let Some(sent) = sent {
                kept.state = sent.state.or(kept.state);
                kept.started = sent.started.or(kept.started);
                kept.sequence = sent.sequence.or(kept.sequence);
            }
        }
        if fields.rotation.is_some() {
            state.rotation.clone_from(&fields.rotation);
        }
        state.teleport = fields.teleport.or(state.teleport);
        state.data_bits = data_bits.or(state.data_bits);
        state.ground_distance = footing.ground_distance.or(state.ground_distance);
        state.water_depth = footing.water_depth.or(state.water_depth);
        if let Some(place) = alc.place(self.anchor) {
            state.place = Some(place);
        }
        self.anchor = alc.anchor(self.anchor);
        state.clone()
    }
}

/// Reads the own states of one side, one server envelope at a time: the ledgers and the live
/// run share it.
#[derive(Debug, Default)]
pub struct OwnStateReader {
    kept: Kept,
    states: Vec<OwnState>,
}

impl OwnStateReader {
    /// Adds the own states of `envelope`, of ledger record `record` at `time_ms`.
    ///
    /// # Errors
    ///
    /// Returns the reason when the envelope is a bundle that does not read.
    pub fn add(&mut self, record: u32, time_ms: u64, envelope: &Envelope) -> Result<(), String> {
        self.add_members(record, time_ms, &own_members(envelope)?)
    }

    /// Adds the own states among `members`, the own player's members of one bundle
    /// ([`own_members`]).
    ///
    /// # Errors
    ///
    /// Returns the reason when an own state does not walk.
    pub fn add_members(
        &mut self,
        record: u32,
        time_ms: u64,
        members: &[BundleMember],
    ) -> Result<(), String> {
        for member in members {
            let MemberState::Alc(alc) = &member.state else {
                continue;
            };
            let fields = alc.slot0_fields().map_err(|error| error.to_string())?;
            let data_bits = alc
                .slot0_children()
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|(child, _)| *child == DATA_BITS_CHILD)
                .and_then(|(_, bytes)| bytes.first().copied());
            let footing = alc.slot1_footing().map_err(|error| error.to_string())?;
            self.states.push(OwnState {
                record,
                time_ms,
                kept: self.kept.after(alc, &fields, data_bits, footing),
                fields,
            });
        }
        Ok(())
    }

    /// The own states read so far, in order.
    pub fn states(&self) -> &[OwnState] {
        &self.states
    }

    /// Takes the own states read since the last take, in order: a reader of a long live run
    /// keeps none of them. The kept values stay for the next state.
    pub fn take_states(&mut self) -> Vec<OwnState> {
        std::mem::take(&mut self.states)
    }
}

/// The envelopes of one server payload.
///
/// # Errors
///
/// Returns the reason when the payload or an envelope does not read.
pub fn server_envelopes(payload: &[u8]) -> Result<Vec<Envelope>, String> {
    decode_server_messages(payload)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|bytes| Envelope::decode(bytes).map_err(|error| error.to_string()))
        .collect()
}

/// The members of the own player's group ([`LOCAL_PLAYER_INTEREST`]) of a replication bundle
/// (type 8); none for another type.
///
/// # Errors
///
/// Returns the reason when the bundle does not read.
pub fn own_members(envelope: &Envelope) -> Result<Vec<BundleMember>, String> {
    if envelope.type_index() != Some(REPLICATED_STATE_BUNDLE_TYPE_INDEX) {
        return Ok(Vec::new());
    }
    let bundle =
        ReplicatedStateBundle::decode(&envelope.body).map_err(|error| error.to_string())?;
    let read = SlotRead::of(&bundle).map_err(|error| error.to_string())?;
    Ok(read
        .updates
        .into_iter()
        .filter(|update| update.interest == LOCAL_PLAYER_INTEREST)
        .flat_map(|update| update.members)
        .collect())
}

/// The own states of `messages` (one connection, in ledger order).
pub fn own_states(messages: &[RawMessage]) -> OwnStates {
    let mut reader = OwnStateReader::default();
    let mut unread = Vec::new();
    for message in messages
        .iter()
        .filter(|message| message.direction == SERVER_TO_CLIENT)
    {
        let read = server_envelopes(&message.payload).and_then(|envelopes| {
            envelopes
                .iter()
                .try_for_each(|envelope| reader.add(message.record, message.time_ms, envelope))
        });
        if let Err(reason) = read {
            unread.push(Unread {
                record: message.record,
                reason,
            });
        }
    }
    OwnStates {
        states: reader.states,
        unread,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_data::{OwnAlc, own_states_of};

    const FIRST_LOW: u8 = 0x10;
    const HIGH: u8 = 0x02;
    const WALK: u64 = 26;
    const RUN: u64 = 27;

    #[test]
    fn a_child_that_is_not_sent_keeps_the_last_value() {
        let read = own_states_of(&[
            OwnAlc {
                number_low: Some(FIRST_LOW),
                number_high: Some(HIGH),
                body_state: Some(WALK),
                ..OwnAlc::default()
            },
            OwnAlc {
                number_low: Some(FIRST_LOW + 1),
                ..OwnAlc::default()
            },
            OwnAlc {
                body_state: Some(RUN),
                ..OwnAlc::default()
            },
        ]);
        assert!(read.unread.is_empty());
        let kept: Vec<_> = read.states.iter().map(|state| &state.kept).collect();
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[0].number, Some(u16::from_be_bytes([HIGH, FIRST_LOW])));
        assert_eq!(
            kept[1].number,
            Some(u16::from_be_bytes([HIGH, FIRST_LOW + 1]))
        );
        assert_eq!(kept[2].number, None, "no child 0: no number");
        assert_eq!(kept[1].layers[0].state, Some(WALK), "kept");
        assert_eq!(kept[2].layers[0].state, Some(RUN));
        assert_eq!(read.states[1].fields.layers[0], None, "not sent");
    }

    #[test]
    fn the_throttle_bit_is_kept_until_a_state_sends_the_flags_again() {
        /// `dataBits` with and without the throttle bit.
        const THROTTLED: u8 = 0xf3;
        const FREE: u8 = THROTTLED & !THROTTLE_BIT;
        let read = own_states_of(&[
            OwnAlc {
                number_low: Some(FIRST_LOW),
                ..OwnAlc::default()
            },
            OwnAlc {
                data_bits: Some(THROTTLED),
                ..OwnAlc::default()
            },
            OwnAlc {
                number_low: Some(FIRST_LOW + 1),
                ..OwnAlc::default()
            },
            OwnAlc {
                data_bits: Some(FREE),
                ..OwnAlc::default()
            },
        ]);
        let throttled: Vec<Option<bool>> = read
            .states
            .iter()
            .map(|state| state.kept.throttled())
            .collect();
        assert_eq!(throttled, [None, Some(true), Some(true), Some(false)]);
    }

    #[test]
    fn the_ground_and_the_water_are_kept_each_on_its_own() {
        const SWIM_DISTANCE: u8 = 0xc1;
        const RISEN_DISTANCE: u8 = 0xc2;
        const SHALLOW: u8 = 2;
        let mut reader = OwnStateReader::default();
        let mut after = |ground_distance, water_depth| {
            let state = OwnAlc {
                number_low: Some(FIRST_LOW),
                ..OwnAlc::default()
            }
            .state()
            .with_footing(ground_distance, water_depth);
            let member = BundleMember {
                component: 0,
                state: MemberState::Alc(state),
            };
            reader.add_members(0, 0, &[member]).expect("walks");
            let kept = reader.take_states().pop().expect("one state").kept;
            (kept.ground_distance, kept.water_depth)
        };
        assert_eq!(after(None, None), (None, None), "not told yet");
        assert_eq!(
            after(Some(SWIM_DISTANCE), Some(SHALLOW)),
            (Some(SWIM_DISTANCE), Some(SHALLOW))
        );
        assert_eq!(
            after(Some(RISEN_DISTANCE), None),
            (Some(RISEN_DISTANCE), Some(SHALLOW))
        );
        assert_eq!(after(None, None), (Some(RISEN_DISTANCE), Some(SHALLOW)));
    }

    #[test]
    fn a_low_byte_before_any_high_byte_has_no_number() {
        let read = own_states_of(&[OwnAlc {
            number_low: Some(FIRST_LOW),
            ..OwnAlc::default()
        }]);
        assert_eq!(read.states[0].kept.number, None);
    }

    #[test]
    fn a_server_message_that_does_not_read_is_listed() {
        let message = RawMessage {
            record: 4,
            time_ms: 0,
            direction: SERVER_TO_CLIENT,
            channel: 0,
            reliable: true,
            payload: vec![0xff],
        };
        let read = own_states(&[message]);
        assert!(read.states.is_empty());
        assert_eq!(read.unread.len(), 1);
        assert_eq!(read.unread[0].record, 4);
    }
}
