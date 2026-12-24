// SPDX-License-Identifier: AGPL-3.0-or-later
//! The client side of one recorded connection, as the recipes read it: each client message in
//! order, and of each input (1589) its newest record as a frame (counter, time, inputs, stick,
//! frame time, view and interaction). Read with `nw-messages` only, from the bytes the client
//! sent. A recipe's proof names a stretch of these frames; [`KeyReader`] names the keys of each
//! frame by the client's key sets (`nw_messages::client_keys`).

use nw_capture::{CLIENT_TO_SERVER, RawMessage};
use nw_messages::facet::TIME_SYNC_REQUEST_TYPE_INDEX;
use nw_messages::guild_lookup::REQUEST_GET_GUILDS_TYPE_INDEX;
use nw_messages::player_data::REQUEST_GET_PLAYERS_TYPE_INDEX;
use nw_messages::social::players::PLAYER_PHASE_DATA_TYPE_INDEX;
use nw_messages::{
    Bit8, BodyCodec, ClientActivity, ClientControls, ClientInputMsg, ClientKey, InputDevice,
    InputRecord, KeySets, RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX,
};
use nw_messages::{fishing, game_mode};
use nw_rep_client::rewrite::{MessageClass, class_of, client_message};

/// Bits of one slot value.
const BITS_PER_VALUE: u32 = u64::BITS;

/// Every key the client's key sets name, in a fixed order.
pub const ALL_KEYS: [ClientKey; 24] = [
    ClientKey::Attack,
    ClientKey::Block,
    ClientKey::Jump,
    ClientKey::Dodge,
    ClientKey::Forward,
    ClientKey::Back,
    ClientKey::Left,
    ClientKey::Right,
    ClientKey::Walk,
    ClientKey::Ability1,
    ClientKey::Ability2,
    ClientKey::Ability3,
    ClientKey::Weapon1,
    ClientKey::Weapon2,
    ClientKey::SwapWeapon,
    ClientKey::Sheathe,
    ClientKey::Crouch,
    ClientKey::Prone,
    ClientKey::SummonMount,
    ClientKey::Fishing,
    ClientKey::QuickSlot1,
    ClientKey::QuickSlot2,
    ClientKey::QuickSlot3,
    ClientKey::QuickSlot4,
];

/// One client message of a recorded connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSend {
    /// The ledger record.
    pub record: u32,
    /// Unix ms of the record.
    pub time_ms: u64,
    /// The carrier channel.
    pub channel: u8,
    /// Whether it went reliable.
    pub reliable: bool,
    /// The message type.
    pub type_index: u64,
    /// The envelope body.
    pub body: Vec<u8>,
    /// The framed message as it was sent.
    pub payload: Vec<u8>,
}

/// Whether the client sends messages of `type_index` in answer to the server, from what it
/// read, and never as a part of an action: the ping echo, the level and phasing acks, the
/// throttle flag, the anti-cheat answer (`nw_rep_client::rewrite::class_of`), the time ask after
/// each level entry, the next sequence the client expects after each new fishing step (5339;
/// `nw_messages::fishing`), and the answer to a match login (5450, 10 to 25 ms after the
/// server's 5449; `nw_messages::game_mode`), and the asks for the data of the players and
/// companies the server showed (4150, 3639, 6676).
pub fn is_answer_type(type_index: u64) -> bool {
    [
        TIME_SYNC_REQUEST_TYPE_INDEX,
        fishing::STATE_RECEIVED_TYPE_INDEX,
        game_mode::MATCHMAKING_LOGIN_CONFIRMED_TYPE_INDEX,
        REQUEST_GET_PLAYERS_TYPE_INDEX,
        REQUEST_GET_GUILDS_TYPE_INDEX,
        PLAYER_PHASE_DATA_TYPE_INDEX,
    ]
    .contains(&type_index)
        || matches!(
            class_of(type_index),
            Some(MessageClass::Live | MessageClass::Echo(_) | MessageClass::Dropped)
        )
}

/// The newest record of one input (1589): one client frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// The ledger record of the input.
    pub record: u32,
    /// Unix ms of the input.
    pub time_ms: u64,
    /// The record counter.
    pub counter: u16,
    /// The input numbers the record holds, in order.
    pub inputs: Vec<u32>,
    /// The left stick (right, forward), `None` at rest.
    pub stick: Option<[f32; 2]>,
    /// The frame time (mask bit 5), s.
    pub frame_s: Option<f32>,
    /// The view's yaw and pitch (mask bit 6).
    pub view: Option<[f32; 2]>,
    /// Whether the input names an interaction (mask bit 8).
    pub interaction: bool,
    /// The object the interaction names: its kind, its id and facet entity in hex, and its
    /// name (`None` without a long body).
    pub object: Option<String>,
    /// The record flags (mask bit 0).
    pub flags: Option<u64>,
    /// The emote the frame asks for or plays ([`InputRecord::emote_id`]).
    pub emote: Option<u32>,
    /// The facet entity of the target the player is locked on (row 3 of the record).
    pub lock: Option<u64>,
}

impl Frame {
    /// The frame of the newest record of `input`.
    pub fn of(record: u32, time_ms: u64, input: &ClientInputMsg) -> Option<Self> {
        let newest = input.filled_records().into_iter().next()?;
        Some(Self {
            record,
            time_ms,
            counter: newest.u16_after_mask,
            inputs: inputs_of(&newest),
            stick: newest.left_stick(),
            frame_s: newest.bit_5,
            view: newest.bit_6,
            interaction: newest.bit_8.is_some(),
            object: newest.bit_8.as_ref().and_then(object_of),
            flags: newest.bit_0,
            emote: newest.emote_id(),
            lock: newest.row_3_id.map(|(_, facet)| facet),
        })
    }

    /// Whether the frame holds every input of `inputs`.
    pub fn holds_all(&self, inputs: &[u32]) -> bool {
        inputs
            .iter()
            .all(|input| self.inputs.binary_search(input).is_ok())
    }
}

/// The object the long interaction body `body` names, for a reader.
fn object_of(body: &Bit8) -> Option<String> {
    let request = body.interaction()?;
    let name = body.interaction_name().unwrap_or_default();
    Some(format!(
        "kind {} target {} entity {:016x} name {}",
        request.kind,
        hex(&request.target),
        request.target_entity,
        String::from_utf8_lossy(&name)
    ))
}

/// `bytes` as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The input numbers `record` holds, in order.
pub fn inputs_of(record: &InputRecord) -> Vec<u32> {
    let bits = u32::try_from(record.slots.values.len())
        .unwrap_or(u32::MAX)
        .saturating_mul(BITS_PER_VALUE);
    (0..bits)
        .filter(|number| record.input_on(*number))
        .collect()
}

/// The client messages of one connection (`messages` in ledger order) that read.
pub fn client_sends(messages: &[RawMessage]) -> Vec<ClientSend> {
    messages
        .iter()
        .filter(|message| message.direction == CLIENT_TO_SERVER)
        .filter_map(|message| {
            let (type_index, body) = client_message(&message.payload).ok()?;
            Some(ClientSend {
                record: message.record,
                time_ms: message.time_ms,
                channel: message.channel,
                reliable: message.reliable,
                type_index,
                body,
                payload: message.payload.clone(),
            })
        })
        .collect()
}

/// The frames of `sends`: the newest record of each input, each counter once (the first
/// input that carried it as its newest record).
pub fn frames(sends: &[ClientSend]) -> Vec<Frame> {
    let mut frames: Vec<Frame> = Vec::new();
    for send in sends
        .iter()
        .filter(|send| send.type_index == RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX)
    {
        let Ok(input) = ClientInputMsg::decode(&send.body) else {
            continue;
        };
        let Some(frame) = Frame::of(send.record, send.time_ms, &input) else {
            continue;
        };
        if frames
            .last()
            .is_some_and(|last| last.counter == frame.counter)
        {
            continue;
        }
        frames.push(frame);
    }
    frames
}

/// The inputs a record of `activity` holds with none of `keys` down and the stick at rest.
pub fn activity_inputs(activity: ClientActivity) -> Vec<u32> {
    let mut inputs = activity.inputs().to_vec();
    inputs.sort_unstable();
    inputs
}

/// Which keys a run of frames holds, read frame after frame by the client's key sets: a key
/// goes down in the frame that holds its whole press set, stays down while each frame holds its
/// whole hold set, and is let go in the frame that holds neither or its release set
/// ([`lets_go`]).
#[derive(Debug, Clone, Default)]
pub struct KeyReader {
    down: Vec<ClientKey>,
}

impl KeyReader {
    /// The keys down in `frame` of a client on `device`, after the frames read before.
    pub fn read(&mut self, frame: &Frame, device: InputDevice) -> Vec<ClientKey> {
        let down = ALL_KEYS
            .into_iter()
            .filter(|key| {
                let sets = key.sets(device);
                if self.down.contains(key) {
                    !lets_go(frame, &sets)
                        && (frame.holds_all(sets.hold) && !sets.hold.is_empty()
                            || frame.holds_all(sets.press))
                } else {
                    frame.holds_all(sets.press)
                }
            })
            .collect();
        self.down.clone_from(&down);
        down
    }
}

/// Whether `frame` holds the whole release set of a key that is down, and the set has an input
/// its hold set does not have: the key is let go in this frame even when its hold set is held
/// too (the crouch key, whose release set holds its hold input).
fn lets_go(frame: &Frame, sets: &KeySets) -> bool {
    sets.release.iter().any(|input| !sets.hold.contains(input)) && frame.holds_all(sets.release)
}

/// The activity whose inputs `frame` holds: the first of crafting, gathering and an
/// interaction whose whole set it holds; else none.
pub fn activity_of(frame: &Frame) -> ClientActivity {
    [
        ClientActivity::Crafting,
        ClientActivity::Gathering,
        ClientActivity::Interaction,
    ]
    .into_iter()
    .find(|activity| frame.holds_all(&activity.inputs()))
    .unwrap_or_default()
}

/// One frame as the bot reads it: the controls that explain it, and the inputs those controls
/// do not give ([`ClientControls::slots_after`]).
#[derive(Debug, Clone, PartialEq)]
pub struct FrameRead {
    /// The frame.
    pub frame: Frame,
    /// The controls of the frame: its device, keys, stick and activity.
    pub controls: ClientControls,
    /// Inputs of the frame that the controls do not give.
    pub extra: Vec<u32>,
    /// Inputs the controls give that the frame does not hold.
    pub missing: Vec<u32>,
}

impl FrameRead {
    /// Whether the controls give exactly the frame's inputs.
    pub fn exact(&self) -> bool {
        self.extra.is_empty() && self.missing.is_empty()
    }
}

/// The reads of `frames`, one after the other, each against the controls of the frame before.
pub fn read_frames(frames: &[Frame]) -> Vec<FrameRead> {
    let mut keys = KeyReader::default();
    let mut before: Option<ClientControls> = None;
    frames
        .iter()
        .map(|frame| {
            let device = device_of(frame);
            let mut controls = ClientControls::new(device)
                .with_keys(&keys.read(frame, device))
                .with_activity(activity_of(frame));
            controls.stick = frame.stick;
            let previous = before
                .replace(controls.clone())
                .unwrap_or_else(|| ClientControls::new(device).with_activity(controls.activity));
            let given = inputs_of(&InputRecord::of_controls(
                frame.counter,
                &controls,
                &previous,
            ));
            FrameRead {
                frame: frame.clone(),
                extra: difference(&frame.inputs, &given),
                missing: difference(&given, &frame.inputs),
                controls,
            }
        })
        .collect()
}

/// The numbers of the ordered `left` that the ordered `right` does not hold.
fn difference(left: &[u32], right: &[u32]) -> Vec<u32> {
    left.iter()
        .filter(|number| right.binary_search(number).is_err())
        .copied()
        .collect()
}

/// The device of a frame: a pad when its record flags hold the pad bit
/// ([`InputDevice::record_flags`]).
pub fn device_of(frame: &Frame) -> InputDevice {
    let pad = InputDevice::Pad.record_flags();
    if frame.flags.is_some_and(|flags| flags & pad == pad) {
        InputDevice::Pad
    } else {
        InputDevice::Keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_of(controls: &ClientControls, before: &ClientControls) -> Frame {
        let record = InputRecord::of_controls(1, controls, before);
        Frame {
            record: 0,
            time_ms: 0,
            counter: 1,
            inputs: inputs_of(&record),
            stick: None,
            frame_s: None,
            view: None,
            interaction: false,
            object: None,
            flags: Some(controls.device.record_flags()),
            emote: None,
            lock: None,
        }
    }

    #[test]
    fn the_reader_names_a_held_key_from_press_to_release() {
        for device in [InputDevice::Keys, InputDevice::Pad] {
            let rest = ClientControls::new(device);
            let jumping = rest.clone().with_keys(&[ClientKey::Jump]);
            let mut reader = KeyReader::default();
            let press = frame_of(&jumping, &rest);
            assert_eq!(device_of(&press), device);
            assert!(reader.read(&press, device).contains(&ClientKey::Jump));
            assert!(
                reader
                    .read(&frame_of(&jumping, &jumping), device)
                    .contains(&ClientKey::Jump)
            );
            assert!(
                !reader
                    .read(&frame_of(&rest, &jumping), device)
                    .contains(&ClientKey::Jump)
            );
        }
    }

    #[test]
    fn an_answer_to_the_server_is_no_part_of_an_action_and_a_bait_is() {
        assert!(is_answer_type(
            game_mode::MATCHMAKING_LOGIN_CONFIRMED_TYPE_INDEX
        ));
        assert!(is_answer_type(fishing::STATE_RECEIVED_TYPE_INDEX));
        assert!(!is_answer_type(fishing::APPLY_BAIT_TYPE_INDEX));
    }

    #[test]
    fn a_crouch_release_whose_set_holds_its_hold_input_lets_the_key_go() {
        let rest = ClientControls::new(InputDevice::Keys);
        let crouching = rest.clone().with_keys(&[ClientKey::Crouch]);
        let mut reader = KeyReader::default();
        reader.read(&frame_of(&crouching, &rest), InputDevice::Keys);
        reader.read(&frame_of(&crouching, &crouching), InputDevice::Keys);
        let release = frame_of(&rest, &crouching);
        assert!(
            !reader
                .read(&release, InputDevice::Keys)
                .contains(&ClientKey::Crouch)
        );
        let read = read_frames(&[
            frame_of(&crouching, &rest),
            frame_of(&crouching, &crouching),
            release,
        ]);
        assert!(read.iter().all(FrameRead::exact));
    }

    #[test]
    fn a_frame_at_rest_holds_the_rest_inputs_only() {
        let rest = ClientControls::new(InputDevice::Keys);
        assert_eq!(
            frame_of(&rest, &rest).inputs,
            activity_inputs(ClientActivity::Idle)
        );
    }
}
